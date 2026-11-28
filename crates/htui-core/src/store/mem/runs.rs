//! `State`'s graph runs: create, claim, leases, stop and resume, children, steps, plans and
//! commands.

use super::*;
use crate::model::{LATEST_GRAPH_RUNS_MAX, LatestGraphRun, latest_graph_runs_too_many};

impl MemStore {
    /// [`State::latest_graph_runs`] under the read lock: `WorkerStore`'s arm, which cannot reach
    /// `MemStore::read` itself.
    pub(crate) fn read_latest_graph_runs(&self, items: &[ItemId]) -> Result<Vec<LatestGraphRun>> {
        self.read(|state| state.latest_graph_runs(items))
    }
}

impl State {
    // ---- MOD-4 milestone 1: graph runs (ANA-2 §8) --------------------------------------------
    //
    // Same discipline as the MOD-15 block above, and one more reason for it: the five writers
    // plan D6 calls transactions are single `write` closures on the arms below, so every rule
    // that can refuse one of them has to be reachable without taking the lock a second time.
    // Nothing here sets `updated_at` on a table that has none: `run_step_tree` and
    // `run_step_commit` ride their parent step's, as the mirror's cursor does (plan D9).

    /// One `run` row, or the `NotFound` every writer of it opens with (plan D14).
    pub(super) fn require_run(&self, id: RunId) -> Result<&Run> {
        self.runs.get(&id).ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: id.to_string(),
        })
    }

    /// [`State::require_run`] for a `run_step`.
    pub(super) fn require_step(&self, id: StepId) -> Result<&RunStep> {
        self.steps.get(&id).ok_or_else(|| StoreError::NotFound {
            entity: "run_step",
            id: id.to_string(),
        })
    }

    /// MOD-12 D2: `box_id`'s open `queue_batch`; `uq_queue_batch_open` keeps it at most one.
    pub(super) fn open_batch_of(&self, box_id: BoxId) -> Option<&QueueBatch> {
        self.queue_batches
            .values()
            .find(|batch| batch.box_id == box_id && batch.closed_at.is_none())
    }

    /// MOD-12 M3 D2: `box_id`'s entries in queue order: `position` first (`None` last), then the
    /// item's `priority DESC, created_at, id` (`ready_items`' order). `ItemId`'s `Ord` is uuid
    /// byte order, Postgres' uuid order.
    pub(super) fn queue_sorted(&self, box_id: BoxId) -> Vec<QueueEntry> {
        let mut rows: Vec<QueueEntry> = self
            .queue_entries
            .values()
            .filter(|entry| entry.box_id == box_id)
            .cloned()
            .collect();
        rows.sort_by_cached_key(|entry| {
            let item = self.items.get(&entry.item_id);
            (
                entry.position.is_none(),
                entry.position,
                core::cmp::Reverse(item.map_or(0, |item| item.priority)),
                item.map(|item| item.created_at),
                entry.item_id,
            )
        });
        rows
    }

    /// MOD-144 (B4): `item`'s latest graph run, newest `kind = 'graph'` and not `cancelled` by
    /// `(queued_at, id)`: what the item's state derives from.
    pub(super) fn latest_graph_run_of(&self, item: ItemId) -> Option<&Run> {
        latest_graph_run(self.runs.values().filter(|run| run.item_id == Some(item)))
    }

    /// MOD-136 M4 S2 ([`WorkerStore::latest_graph_runs`](crate::store::WorkerStore::latest_graph_runs)):
    /// each of `items`' latest graph run as `run_summaries` projects it, with its integration
    /// records, in the order asked; a repeated item is read once.
    pub(super) fn latest_graph_runs(&self, items: &[ItemId]) -> Result<Vec<LatestGraphRun>> {
        if items.len() > LATEST_GRAPH_RUNS_MAX {
            return Err(StoreError::Constraint(latest_graph_runs_too_many()));
        }
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for &item in items {
            if !seen.insert(item) {
                continue;
            }
            let Some(latest) = self.latest_graph_run_of(item).map(|run| run.id) else {
                continue;
            };
            let Some(run) = self
                .run_summaries(item)
                .into_iter()
                .find(|summary| summary.id == latest)
            else {
                continue;
            };
            rows.push(LatestGraphRun {
                item,
                integrations: self.integration_rows(latest),
                run,
            });
        }
        Ok(rows)
    }

    /// MOD-144: the status of [`State::latest_graph_run_of`].
    pub(super) fn latest_run_status(&self, item: ItemId) -> Option<RunStatus> {
        self.latest_graph_run_of(item).map(|run| run.status)
    }

    /// MOD-144 Δ2: the newest live graph run (stopped included), the one `uq_run_item_live`
    /// allows.
    pub(super) fn live_graph_run(&self, item: ItemId) -> Option<&Run> {
        latest_live_graph_run(self.runs.values().filter(|run| run.item_id == Some(item)))
    }

    /// MOD-144 R1 ([`WriteStore::block_if_idle`]): the store-side guard of a refusal at
    /// `StartRun`, under this one write lock as `PgStore` holds the item's `FOR UPDATE`. A live
    /// graph run holds `note.item_id` → `Ok(false)` and nothing written; else the note, then
    /// `open -> blocked` (another status is left as it is), `Ok(true)`.
    pub(super) fn block_if_idle(&mut self, note: NewNote, now: DateTime<Utc>) -> Result<bool> {
        let item = note.item_id;
        self.require_item(item)?;
        if self.live_graph_run(item).is_some() {
            return Ok(false);
        }
        // `add_note` checks every key before it pushes, so a refused note leaves the item as it
        // was, as Pg's transaction rolls both back.
        self.add_note(note)?;
        let row = self
            .items
            .get_mut(&item)
            .expect("require_item found it above");
        if row.status == Status::Open {
            row.status = Status::Blocked;
            row.updated_at = now;
        }
        Ok(true)
    }

    /// Released (ANA-35 §7.1, MOD-133 D7): `closed`, or latest graph run `done` with no
    /// `integration` record outside `landed | pr_merged` (none at all, every `local` run, counts
    /// as landed). A `blocked_by` edge to a released target no longer holds its source.
    pub(super) fn is_released(&self, target: &Item) -> bool {
        target.status == Status::Closed
            || self
                .latest_graph_run_of(target.id)
                .is_some_and(|run| run.status == RunStatus::Done && self.run_has_landed(run.id))
    }

    /// MOD-133 D7: whether every `integration` record of `run` is landed; `true` for none.
    pub(super) fn run_has_landed(&self, run: RunId) -> bool {
        self.integrations
            .range((run, RepoId(Uuid::nil()))..=(run, RepoId(Uuid::max())))
            .all(|(_, record)| record.row.state.is_landed())
    }

    /// MOD-133 M2 E3: the [`RunLanding`] of the records of `item`'s latest graph run (the run
    /// [`State::latest_run_status`] reads), whatever that run's status.
    pub(super) fn latest_run_landing(&self, item: ItemId) -> Option<RunLanding> {
        let run = self.latest_graph_run_of(item)?;
        RunLanding::of(
            self.integrations
                .range((run.id, RepoId(Uuid::nil()))..=(run.id, RepoId(Uuid::max())))
                .map(|(_, record)| record.row.state),
        )
    }

    /// The derived display state of `item` (MOD-144, MOD-133 M2): its status over its latest
    /// graph run and that run's landing, as every projection's `state()` reads it.
    pub(super) fn item_state(&self, item: &Item) -> ItemState {
        ItemState::of_landing(
            item.status,
            self.latest_run_status(item.id),
            self.latest_run_landing(item.id),
        )
    }

    /// The list projection of `item` with its latest graph run's status and landing filled
    /// (MOD-144, MOD-133 M2).
    pub(super) fn summary_of(&self, item: &Item) -> ItemSummary {
        ItemSummary {
            latest_run_status: self.latest_run_status(item.id),
            latest_run_landing: self.latest_run_landing(item.id),
            ..item.summary()
        }
    }

    /// MOD-12 M3 D6: `item`'s latest `kind = 'graph'` run by `(queued_at, id)`, **cancelled
    /// included** (PD6), with its target box's hostname, its driving box ([`Run::driver`],
    /// MOD-130 M3 P5) and that box's hostname, and its first `awaiting_approval` step by
    /// `(position, attempt, fanout_index)`.
    pub(super) fn latest_queue_run(&self, item: ItemId) -> Option<QueueRunFact> {
        let run = self
            .runs
            .values()
            .filter(|run| run.item_id == Some(item) && run.kind == RunKind::Graph)
            .max_by_key(|run| (run.queued_at, run.id))?;
        Some(QueueRunFact {
            id: run.id,
            status: run.status,
            mode: run.mode,
            target_box_id: run.target_box_id,
            target_hostname: self
                .boxes
                .get(&run.target_box_id)
                .map(|row| row.hostname.clone()),
            driver_box_id: run.driver(),
            driver_hostname: self
                .boxes
                .get(&run.driver())
                .map(|row| row.hostname.clone()),
            failure: run.failure.clone(),
            parked_step: self
                .steps
                .values()
                .filter(|step| step.run_id == run.id && step.status == StepStatus::AwaitingApproval)
                .min_by_key(|step| (step.position, step.attempt, step.fanout_index))
                .map(|step| step.id),
        })
    }

    /// MOD-12 M3 D6: the keys of `item`'s live `blocked_by` targets that are not released
    /// (MOD-144: closed, or latest graph run `done`), in byte order, once each:
    /// [`State::is_ready`]'s blocker rule, named.
    pub(super) fn open_blocker_keys(&self, item: ItemId) -> Vec<String> {
        let keys: BTreeSet<String> = self
            .links
            .iter()
            .filter(|link| {
                link.deleted_at.is_none()
                    && link.kind == LinkKind::BlockedBy
                    && link.from_item_id == item
            })
            .filter_map(|link| self.items.get(&link.to_item_id))
            .filter(|target| !self.is_released(target))
            .map(|target| target.key.clone())
            .collect();
        keys.into_iter().collect()
    }

    /// [`State::require_run`] for an `item`.
    pub(super) fn require_item(&self, id: ItemId) -> Result<&Item> {
        self.items.get(&id).ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: id.to_string(),
        })
    }

    /// The capability vocabulary of a box: `probed_tags ∪ declared_tags` (`R-ORCH-10`). Empty for
    /// a box this store does not hold, which is what makes every tagged item unready rather than
    /// ready for a machine nobody has described.
    pub(super) fn box_capabilities(&self, box_id: BoxId) -> HashSet<String> {
        self.boxes
            .get(&box_id)
            .map(|row| {
                row.probed_tags
                    .iter()
                    .chain(row.declared_tags.iter())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `R-ORCH-10`'s set (MOD-7 D76): the entries of `required` in neither `probed_tags` nor
    /// `declared_tags` of `box_id`, sorted by bytes and deduplicated. One helper, so
    /// `MemStore::missing_tags` and `claim_run` cannot order or dedup differently.
    pub(super) fn missing_for(&self, required: &[String], box_id: BoxId) -> Vec<String> {
        let capabilities = self.box_capabilities(box_id);
        let mut missing: Vec<String> = required
            .iter()
            .filter(|tag| !capabilities.contains(*tag))
            .cloned()
            .collect();
        missing.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
        missing.dedup();
        missing
    }

    /// `R-ORCH-9`'s three rungs: the box's own setting, else `app_setting`, else
    /// [`DEFAULT_MAX_CONCURRENT_ITEMS`]. A box whose `settings` blob does not decode falls through
    /// exactly as one that names no key does — the column is free-form JSON and a reader that
    /// refused would take the box out of service over a typo.
    pub(super) fn max_concurrent_items(&self, box_id: BoxId) -> u32 {
        self.boxes
            .get(&box_id)
            .and_then(|row| serde_json::from_value::<BoxSettings>(row.settings.clone()).ok())
            .and_then(|settings| settings.max_concurrent_items)
            .or_else(|| {
                self.app_settings
                    .get("max_concurrent_items")
                    .and_then(|(value, _)| value.as_u64())
                    .and_then(|value| u32::try_from(value).ok())
            })
            .unwrap_or(DEFAULT_MAX_CONCURRENT_ITEMS)
    }

    /// A run's steps in `(position, attempt, fanout_index)` order: the judge (`-1`) first.
    ///
    /// Named apart from [`State::run_steps`], which is the same order projected to
    /// [`RunStepSummary`] for the Runs sub-tab; this one is the seam's row read.
    pub(super) fn run_step_rows(&self, run: RunId) -> Vec<RunStep> {
        let mut rows: Vec<RunStep> = self
            .steps
            .values()
            .filter(|row| row.run_id == run)
            .cloned()
            .collect();
        rows.sort_by_key(|row| (row.position, row.attempt, row.fanout_index));
        rows
    }

    /// The step's `run_step_tree` rows; the map's key order is `repo_id` order.
    pub(super) fn step_tree_rows(&self, step: StepId) -> Vec<RunStepTree> {
        self.step_trees
            .iter()
            .filter(|((id, _), _)| *id == step)
            .map(|(_, row)| row.clone())
            .collect()
    }

    /// The step's `run_step_commit` rows, ordered as [`State::step_tree_rows`] is.
    pub(super) fn step_commit_rows(&self, step: StepId) -> Vec<RunStepCommit> {
        self.step_commits
            .iter()
            .filter(|((id, _), _)| *id == step)
            .map(|(_, row)| row.clone())
            .collect()
    }

    /// The step-produced arm's order (ANA-2 §4.2; MOD-73 plan D2), the SQL's three-armed `CASE`
    /// spelled out: this run's output 0, another run's 1, a document whose producing step is not
    /// held 2. [`State::resolve_input`] ranks only rows that have a `produced_by_step_id`; a
    /// hand-written document is the other arm and is never ranked here.
    pub(super) fn input_rank(&self, document: &Document, run: RunId) -> u8 {
        match document
            .produced_by_step_id
            .and_then(|id| self.steps.get(&id))
        {
            Some(step) if step.run_id == run => 0,
            Some(_) => 1,
            None => 2,
        }
    }

    /// One kind of ANA-2 §4.2's resolver as amended by MOD-73 (plan D2): the newer of two picks.
    ///
    /// The **step-produced** pick is the resolver as it was: rows with a `produced_by_step_id`
    /// whose step is not a fan-out loser, best [`State::input_rank`] first, then the highest
    /// version, and not a divided part's (MOD-139 D12: part documents are their integrate node's,
    /// through `{{parts}}`). The **hand-written** pick is the highest version with no producing
    /// step. The arm is keyed on the column, not on whether the step is still held (plan D3); this
    /// store never
    /// holds a document whose step is gone anyway, because only `delete_project` drops steps and
    /// it drops the project's items' documents with them. `(item, kind, version)` is unique, so
    /// the two picks never tie.
    pub(super) fn resolve_input(&self, item: ItemId, run: RunId, kind: &str) -> Option<Document> {
        let produced = self
            .documents
            .iter()
            .filter(|document| document.item_id == item && document.kind == kind)
            .filter(|document| document.produced_by_step_id.is_some())
            .filter(|document| {
                // `s.selected IS NOT FALSE`: a fan-out loser is excluded, `NULL` is not; and
                // `s.role <> 'part'` (MOD-139 D12): a part's document is no generic input.
                document
                    .produced_by_step_id
                    .and_then(|id| self.steps.get(&id))
                    .is_none_or(|step| step.selected != Some(false) && step.role != StepRole::Part)
            })
            .min_by_key(|document| {
                (
                    self.input_rank(document, run),
                    std::cmp::Reverse(document.version),
                )
            });
        let by_hand = self
            .documents
            .iter()
            .filter(|document| document.item_id == item && document.kind == kind)
            .filter(|document| document.produced_by_step_id.is_none())
            .max_by_key(|document| document.version);
        produced
            .into_iter()
            .chain(by_hand)
            .max_by_key(|document| document.version)
            .cloned()
    }

    /// ANA-2 §4.2's resolver: one entry per requested kind, in request order (plan D2).
    ///
    /// The empty-`kinds` case is [`State::documents_of_kinds`]'s — every kind the item has, in
    /// byte order — and cannot recurse the way that one had to guard against, because the kind
    /// list is resolved before the per-kind walk rather than by calling back into this function.
    pub(super) fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Vec<ResolvedInput> {
        let owned;
        let wanted = if kinds.is_empty() {
            let mut all: Vec<String> = self
                .documents
                .iter()
                .filter(|document| document.item_id == item)
                .map(|document| document.kind.clone())
                .collect();
            all.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
            all.dedup();
            owned = all;
            owned.as_slice()
        } else {
            kinds
        };
        wanted
            .iter()
            .map(|kind| ResolvedInput {
                kind: kind.clone(),
                document: self.resolve_input(item, run, kind),
            })
            .collect()
    }

    /// MOD-143 S5: a child run's link: both halves or neither (`chk_run_parent_pair`), a step
    /// that exists and is a step of `parent_run_id` (`fk_run_parent_step`), a `subgraph` step,
    /// and no run yet for `(parent_step_id, item_id)` (`uq_run_parent_step_item`).
    pub(super) fn child_run_refusal(&self, new: &NewRun) -> Result<()> {
        match (new.parent_run_id, new.parent_step_id) {
            (None, None) => Ok(()),
            (Some(parent), Some(step)) => {
                let row = self.steps.get(&step).ok_or_else(|| {
                    StoreError::Constraint(references_no_row(
                        "run.parent_step_id",
                        step,
                        "run_step",
                    ))
                })?;
                if row.run_id != parent {
                    return Err(StoreError::Constraint(child_run_step_elsewhere(
                        step, parent,
                    )));
                }
                if row.role != StepRole::Subgraph {
                    return Err(StoreError::Constraint(child_run_not_subgraph(step)));
                }
                if self
                    .runs
                    .values()
                    .any(|run| run.parent_step_id == Some(step) && run.item_id == Some(new.item_id))
                {
                    return Err(StoreError::Constraint(child_run_exists(step, new.item_id)));
                }
                Ok(())
            }
            _ => Err(StoreError::Constraint(child_run_half_linked())),
        }
    }

    /// The `run` row alone; the item is not written (MOD-144: it reads `queued` from the run).
    /// Refused unless the item is `open` with no live graph run ([`startable`], Δ8), checked in
    /// the same lock as the insert, as `PgStore` checks it under the item's `FOR UPDATE`.
    pub(super) fn create_run(&mut self, new: NewRun, now: DateTime<Utc>) -> Result<Run> {
        // Plan D14, before anything else: the row is looked up first and legality second, so a
        // request that gets the item wrong *and* something else wrong answers `NotFound` for the
        // item. `PgStore` cannot order this any other way — its `SELECT ... FOR UPDATE` on `item`
        // is the transaction's first statement — so the emulation follows it.
        let item = self.require_item(new.item_id)?;
        let holder = item.project_id;
        startable(
            &item.key,
            item.status,
            self.live_graph_run(new.item_id).map(|run| run.status),
        )?;
        // Nothing in the schema ties `run.project_id` to `item.project_id`, so without this a run
        // lands under project A for project B's item — where `delete_project`, which counts by
        // `run.project_id`, would take it with the wrong project.
        if holder != new.project_id {
            return Err(StoreError::Constraint(item_not_in_project(
                new.item_id,
                new.project_id,
            )));
        }
        // MOD-147 D8: a scope row's run carries its workspace, before the workspace FK below.
        let workspace_id = self.run_workspace(new.project_id, new.workspace_id)?;
        if self.runs.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists("run", new.id)));
        }
        if !self.projects.contains_key(&new.project_id) {
            return Err(StoreError::Constraint(references_no_row(
                "run.project_id",
                new.project_id,
                "project",
            )));
        }
        if !self.boxes.contains_key(&new.target_box_id) {
            return Err(StoreError::Constraint(references_no_row(
                "run.target_box_id",
                new.target_box_id,
                "box",
            )));
        }
        // MOD-130 M3 P6: `run.executing_box_id`'s foreign key, right after the target box's.
        if let Some(driver) = new.executing_box_id
            && !self.boxes.contains_key(&driver)
        {
            return Err(StoreError::Constraint(references_no_row(
                "run.executing_box_id",
                driver,
                "box",
            )));
        }
        // MOD-125 D3: `fk_run_workspace` (M2 D10: in the readable sentence).
        if let Some(workspace) = workspace_id
            && !self.workspaces.contains_key(&workspace)
        {
            return Err(StoreError::Constraint(workspace_gone()));
        }
        self.require_user(new.started_by, "run.started_by")?;
        // MOD-106 P4: an archived repo is refused like an unknown one.
        for repo in &new.repo_scope {
            if !self.repos.get(repo).is_some_and(Repo::is_live) {
                return Err(StoreError::Constraint(references_no_row(
                    "run.repo_scope",
                    repo,
                    "repo",
                )));
            }
        }
        // MOD-130 M2 P8: `PgStore`'s `FOR SHARE` read of the target, in the same place.
        level_target_refusal(&self.targets, "run.target_id", new.target.map(|t| t.target))?;
        // MOD-143 S5: `PgStore`'s parent-step read, in the same place.
        self.child_run_refusal(&new)?;
        // MOD-12 D7, H-6: `PgStore`'s `FOR SHARE` read of the batch, in the same place.
        if let Some(batch) = new.batch_id {
            let open = self
                .queue_batches
                .get(&batch)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "queue_batch",
                    id: batch.to_string(),
                })?
                .closed_at
                .is_none();
            if !open {
                return Err(StoreError::Constraint(batch_is_closed(batch)));
            }
        }
        let snapshot = serde_json::to_value(&new.graph_snapshot).map_err(|error| {
            StoreError::Constraint(format!("run.graph_snapshot does not serialise: {error}"))
        })?;

        let row = Run {
            workspace_id,
            id: new.id,
            project_id: new.project_id,
            item_id: Some(new.item_id),
            kind: RunKind::Graph,
            mode: new.mode,
            status: RunStatus::Queued,
            target_box_id: new.target_box_id,
            executing_box_id: new.executing_box_id,
            graph_snapshot: Some(snapshot),
            started_by: new.started_by,
            // Postgres keeps `timestamptz` to the microsecond (sqlx truncates toward zero), and
            // `(queued_at, id)` order must tie where it ties there (MOD-37 R-29).
            queued_at: new.queued_at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
            started_at: None,
            finished_at: None,
            failure: None,
            repo_scope: new.repo_scope,
            lease_box_id: None,
            lease_expires_at: None,
            updated_at: now,
            target_id: new.target.map(|t| t.target),
            target_source: new.target.map(|t| t.source),
            parent_run_id: new.parent_run_id,
            parent_step_id: new.parent_step_id,
        };
        self.runs.insert(row.id, row.clone());
        if let Some(batch) = new.batch_id {
            self.run_batches.insert(row.id, batch);
        }
        Ok(row)
    }

    /// ANA-2 §4.7's admission and `R-ORCH-10`'s claim-time check (MOD-7 milestone 3, D80), decided
    /// before any write: a refusal writes nothing, except `MissingTags`, which fails the run and
    /// blocks its item. MOD-125 D5's workspace gate sits between claimability and the tags.
    pub(super) fn claim_run(
        &mut self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
        now: DateTime<Utc>,
    ) -> Result<Claim> {
        let claimed = self.require_run(run)?.clone();
        if !self.boxes.contains_key(&box_id) {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        }
        // MOD-130 M3 (D8, P4): a run is claimable by the box that drives it, not by its target box.
        if claimed.status != RunStatus::Queued || claimed.driver() != box_id {
            return Ok(Claim::NotClaimable);
        }
        // MOD-125 D5: after claimability, before the tags, so a stopped workspace never fails a run.
        if let Some(workspace) = claimed.workspace_id
            && self.workspace_stops.contains_key(&workspace)
        {
            return Ok(Claim::WorkspaceStopped { workspace });
        }

        // R-ORCH-10 at claim (MOD-7 milestone 3, D80, D81): after claimability, before the slot
        // and the overlap, so a permanent refusal wins over a transient one. A run whose item row
        // is absent has no tags to check, as the Postgres join finds none (D94). A chat run is not
        // such a run: `start_chat_run` inserts at `running`, so it is `NotClaimable` at the status
        // half above and never reaches this check (MOD-58). The tags are the run's target box's,
        // the box the work runs on, not the driver's (MOD-130 M3, D9, P4).
        let missing = claimed
            .item_id
            .and_then(|item| self.items.get(&item))
            .map(|row| self.missing_for(&row.required_tags, claimed.target_box_id))
            .unwrap_or_default();
        if !missing.is_empty() {
            if let Some(row) = self.runs.get_mut(&run) {
                row.status = RunStatus::Failed;
                row.failure = Some(missing_tags_failure(&missing));
                row.finished_at = row.finished_at.or(Some(at));
                row.updated_at = now;
            }
            if let Some(item) = claimed.item_id
                && self
                    .items
                    .get(&item)
                    .is_some_and(|row| row.status == Status::Open)
            {
                // MOD-144: `open -> blocked`; an item already blocked (or closed) is left alone.
                self.transition(item, Status::Open, Status::Blocked, now)?;
            }
            return Ok(Claim::MissingTags { missing });
        }

        // Two predicates over two sets, which §4.7 draws apart on purpose. The slot count is
        // `status = 'running'` alone — "an `awaiting_approval` run consumes no compute and must
        // not hold a slot" — while the overlap predicate "ranges over non-terminal runs, including
        // `awaiting_approval` ones, because a parked run still owns its trees and its unmerged
        // branch" (invariant 6). A `queued` run is in neither, excluded by its status: it may
        // already name its driver in `executing_box_id` (MOD-130 M3 D8), but it has no tree.
        // A `stopped` run is in the overlap set and not the slot (MOD-125 D2), and so is a
        // `waiting` one (MOD-143 S1).
        let mut live: Vec<&Run> = self
            .runs
            .values()
            .filter(|row| {
                row.executing_box_id == Some(box_id)
                    && matches!(
                        row.status,
                        RunStatus::Running
                            | RunStatus::AwaitingApproval
                            | RunStatus::Stopped
                            | RunStatus::Waiting
                    )
            })
            .collect();
        let running = rows(
            live.iter()
                .filter(|row| row.status == RunStatus::Running)
                .count(),
        );
        let limit = self.max_concurrent_items(box_id);
        if running >= u64::from(limit) {
            return Ok(Claim::SlotFull { running, limit });
        }
        // §4.7's rules L, I, P over the rows that share a repo with the claim, the first hit in
        // `(queued_at, id)` order naming the holder (plan D83, D111). A scope-less snapshot reads
        // conservatively, so a pre-milestone-5 run overlaps on any shared repo; an empty
        // `repo_scope` shares none and is never refused for overlap (hazard H-10).
        live.sort_unstable_by_key(|row| (row.queued_at, row.id));
        let scope = |row: &Run| {
            scope_of(
                row.graph_snapshot.as_ref().unwrap_or(&Value::Null),
                &row.repo_scope,
            )
        };
        let mine = scope(&claimed);
        // MOD-143 S9: a waiting parent never refuses its own child.
        if let Some(verdict) = live
            .iter()
            .filter(|row| {
                Some(row.id) != claimed.parent_run_id
                    && row
                        .repo_scope
                        .iter()
                        .any(|repo| claimed.repo_scope.contains(repo))
            })
            .find_map(|row| {
                overlaps(&mine, &scope(row)).map(|rule| Claim::Overlaps { with: row.id, rule })
            })
        {
            return Ok(verdict);
        }

        if let Some(row) = self.runs.get_mut(&run) {
            row.status = RunStatus::Running;
            row.executing_box_id = Some(box_id);
            row.started_at = row.started_at.or(Some(at));
            row.lease_box_id = Some(box_id);
            row.lease_expires_at = Some(now + ttl);
            row.updated_at = now;
        }
        self.lease_owners.insert(run, owner);
        // MOD-144: the item is not written; it reads `running` from the run.
        Ok(Claim::Admitted)
    }

    /// ANA-2 §4.9's heartbeat: a compare-and-set on `lease_owner`, not on the expiry.
    pub(super) fn refresh_lease(
        &mut self,
        run: RunId,
        owner: Uuid,
        ttl: TimeDelta,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.require_run(run)?;
        if self.lease_owners.get(&run) != Some(&owner) {
            return Ok(false);
        }
        if let Some(row) = self.runs.get_mut(&run) {
            row.lease_expires_at = Some(now + ttl);
            row.updated_at = now;
        }
        Ok(true)
    }

    /// ANA-2 §4.9's sweep: every abandoned lease of a graph run on the box that is not already
    /// `owner`'s becomes `owner`'s (plan D88). Expiry is judged by this handle's clock (MOD-40
    /// plan D10). A chat run is never the sweep's: the engine cannot recover it, and leasing it
    /// fenced the chat's own unleased writes (MOD-24 D3b).
    ///
    /// MOD-125 D6: a candidate whose workspace is stopped is settled, not adopted: it moves
    /// `running -> stopped` with its running steps, its lease is released as
    /// [`State::release_lease`] releases it, and it is left out of the answer.
    pub(super) fn adopt_runs(
        &mut self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        now: DateTime<Utc>,
    ) -> Vec<Run> {
        let mut abandoned: Vec<(DateTime<Utc>, RunId)> = self
            .runs
            .values()
            .filter(|row| {
                row.status == RunStatus::Running
                    && row.kind == RunKind::Graph
                    && row.executing_box_id == Some(box_id)
                    && row.lease_expires_at.is_none_or(|until| until <= now)
                    // Plan D88: never this process's own lease, even an expired one.
                    && self.lease_owners.get(&row.id) != Some(&owner)
            })
            .map(|row| (row.queued_at, row.id))
            .collect();
        abandoned.sort_unstable();

        let mut adopted = Vec::with_capacity(abandoned.len());
        for (_, id) in abandoned {
            let settle = self
                .runs
                .get(&id)
                .and_then(|row| row.workspace_id)
                .is_some_and(|workspace| self.workspace_stops.contains_key(&workspace));
            if settle {
                // MOD-125 D6: a stopped workspace's abandoned run is settled, not adopted.
                self.lease_owners.remove(&id);
                if let Some(row) = self.runs.get_mut(&id) {
                    row.status = RunStatus::Stopped;
                    row.lease_expires_at = Some(now);
                    row.updated_at = now;
                }
                self.stop_running_steps(id, now);
                continue;
            }
            self.lease_owners.insert(id, owner);
            if let Some(row) = self.runs.get_mut(&id) {
                row.lease_box_id = Some(box_id);
                row.lease_expires_at = Some(now + ttl);
                row.updated_at = now;
                adopted.push(row.clone());
            }
        }
        adopted
    }

    /// Plan D87: the lease of a run that is ours or free; `false` writes nothing.
    pub(super) fn take_lease(
        &mut self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.require_run(run)?;
        let ours_or_free = self
            .lease_owners
            .get(&run)
            .is_none_or(|held| *held == owner);
        let Some(row) = self.runs.get_mut(&run) else {
            return Ok(false);
        };
        let takeable = matches!(row.status, RunStatus::Running | RunStatus::AwaitingApproval)
            && row.executing_box_id == Some(box_id)
            && (ours_or_free || row.lease_expires_at.is_none_or(|expiry| expiry <= now));
        if !takeable {
            return Ok(false);
        }
        row.lease_box_id = Some(box_id);
        row.lease_expires_at = Some(now + ttl);
        row.updated_at = now;
        self.lease_owners.insert(run, owner);
        Ok(true)
    }

    /// Plan D139: a compare-and-set on `lease_owner` that clears it; `false` writes nothing.
    pub(super) fn release_lease(
        &mut self,
        run: RunId,
        owner: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.require_run(run)?;
        if self.lease_owners.get(&run) != Some(&owner) {
            return Ok(false);
        }
        self.lease_owners.remove(&run);
        if let Some(row) = self.runs.get_mut(&run) {
            row.lease_expires_at = Some(now);
            row.updated_at = now;
        }
        Ok(true)
    }

    /// MOD-125 D7: a compare-and-set `running -> stopped` on the owner's lease. The run's
    /// `running` steps stop with it, and the lease is released as [`State::release_lease`]
    /// releases it; `false` writes nothing, as it does while a cancel of the run is pending
    /// (MOD-125 M2 R1).
    pub(super) fn stop_run(&mut self, run: RunId, owner: Uuid, now: DateTime<Utc>) -> Result<bool> {
        let status = self.require_run(run)?.status;
        if self.lease_owners.get(&run) != Some(&owner) || status != RunStatus::Running {
            return Ok(false);
        }
        // MOD-125 M2 R1 (review M-1): a pending cancel wins (D4).
        if self.cancel_pending(run) {
            return Ok(false);
        }
        self.lease_owners.remove(&run);
        if let Some(row) = self.runs.get_mut(&run) {
            row.status = RunStatus::Stopped;
            row.lease_expires_at = Some(now);
            row.updated_at = now;
        }
        self.stop_running_steps(run, now);
        Ok(true)
    }

    /// MOD-125 M3 D1: [`WriteStore::pending_resumes`]: the box's stopped runs whose workspace has
    /// no stop record (a run without a workspace has none), by `(queued_at, id)`.
    pub(super) fn pending_resumes(&self, box_id: BoxId) -> Vec<RunId> {
        let mut rows: Vec<(DateTime<Utc>, RunId)> = self
            .runs
            .values()
            .filter(|row| {
                row.status == RunStatus::Stopped
                    && row.executing_box_id == Some(box_id)
                    && row
                        .workspace_id
                        .is_none_or(|workspace| !self.workspace_stops.contains_key(&workspace))
            })
            .map(|row| (row.queued_at, row.id))
            .collect();
        rows.sort_unstable();
        rows.into_iter().map(|(_, run)| run).collect()
    }

    /// MOD-125 M3 D2: the compare-and-set `stopped -> running` that takes the lease; `false`
    /// writes nothing.
    pub(super) fn resume_run(
        &mut self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let row = self.require_run(run)?;
        let gated = row
            .workspace_id
            .is_some_and(|workspace| self.workspace_stops.contains_key(&workspace));
        if row.status != RunStatus::Stopped
            || row.executing_box_id != Some(box_id)
            || gated
            || self.cancel_pending(run)
        {
            return Ok(false);
        }
        self.lease_owners.insert(run, owner);
        if let Some(row) = self.runs.get_mut(&run) {
            row.status = RunStatus::Running;
            row.lease_box_id = Some(box_id);
            row.lease_expires_at = Some(now + ttl);
            row.updated_at = now;
        }
        Ok(true)
    }

    /// Whether a `pending` cancel of `run` exists: the hold-off of [`State::stop_run`] and
    /// [`State::resume_run`] (the cancel wins).
    pub(super) fn cancel_pending(&self, run: RunId) -> bool {
        self.run_commands.values().any(|c| {
            c.run_id == run
                && c.kind == RunCommandKind::Cancel
                && c.status == RunCommandStatus::Pending
        })
    }

    /// MOD-125 M3 D2, D6 and MOD-143 T3: the compare-and-set `from -> cancelled` of a parked,
    /// lease-less run (`stopped` or `waiting`), with the run's unsettled steps, its pending
    /// follow-ups and windows, and its pending cancel; `false` writes nothing. The one body
    /// [`WriteStore::cancel_stopped_run`] and [`WriteStore::cancel_waiting_run`] share.
    pub(super) fn cancel_parked_run(
        &mut self,
        run: RunId,
        from: RunStatus,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let row = self.require_run(run)?;
        if row.status != from || row.executing_box_id != box_id {
            return Ok(false);
        }
        if let Some(row) = self.runs.get_mut(&run) {
            row.status = RunStatus::Cancelled;
            row.finished_at = row.finished_at.or(Some(at));
            row.updated_at = now;
        }
        for step in self
            .steps
            .values_mut()
            .filter(|step| step.run_id == run && !step.status.is_terminal())
        {
            step.status = StepStatus::Cancelled;
            step.finished_at = step.finished_at.or(Some(at));
            step.updated_at = now;
        }
        // `close_dropped_follow_ups` writes for a lease owner only, and a parked run has none.
        for window in self.follow_up_windows.values_mut() {
            if window.run_id == run && window.closed_at.is_none() {
                window.closed_at = Some(now);
            }
        }
        self.refuse_follow_ups(|row, _| row.run_id == run, FOLLOW_UP_RUN_CANCELLED, now);
        for command in self.run_commands.values_mut().filter(|c| {
            c.run_id == run
                && c.kind == RunCommandKind::Cancel
                && c.status == RunCommandStatus::Pending
        }) {
            command.status = RunCommandStatus::Applied;
            command.resolution = None;
            command.resolved_at = Some(now);
        }
        Ok(true)
    }

    /// MOD-143 T3: whether a child of `run` (`parent_run_id = run`) is in a live status.
    pub(super) fn child_live(&self, run: RunId) -> bool {
        self.runs
            .values()
            .any(|row| row.parent_run_id == Some(run) && !row.status.is_terminal())
    }

    /// MOD-143 T3: [`WriteStore::item_children`]: the live `parent` links into `parent`, each
    /// child as `items()` projects it, by item id.
    pub(super) fn item_children(&self, parent: ItemId) -> Vec<ItemSummary> {
        let mut rows: Vec<ItemSummary> = self
            .links
            .iter()
            .filter(|row| {
                row.deleted_at.is_none() && row.kind == LinkKind::Parent && row.to_item_id == parent
            })
            .filter_map(|row| self.items.get(&row.from_item_id))
            .map(|child| self.summary_of(child))
            .collect();
        rows.sort_unstable_by_key(|row| row.id);
        rows
    }

    /// MOD-143 T3: [`WriteStore::child_runs`]: every run of `parent`'s, by `(queued_at, id)`.
    pub(super) fn child_runs(&self, parent: RunId) -> Vec<Run> {
        let mut rows: Vec<Run> = self
            .runs
            .values()
            .filter(|row| row.parent_run_id == Some(parent))
            .cloned()
            .collect();
        rows.sort_unstable_by_key(|row| (row.queued_at, row.id));
        rows
    }

    /// MOD-143 T3: the compare-and-set `running -> waiting` on the owner's lease, which it
    /// releases as [`State::release_lease`] does; no step moves. `false` writes nothing, as it
    /// does while a cancel of the run is pending.
    pub(super) fn wait_run(&mut self, run: RunId, owner: Uuid, now: DateTime<Utc>) -> Result<bool> {
        let status = self.require_run(run)?.status;
        if self.lease_owners.get(&run) != Some(&owner)
            || status != RunStatus::Running
            || self.cancel_pending(run)
        {
            return Ok(false);
        }
        self.lease_owners.remove(&run);
        if let Some(row) = self.runs.get_mut(&run) {
            row.status = RunStatus::Waiting;
            row.lease_expires_at = Some(now);
            row.updated_at = now;
        }
        Ok(true)
    }

    /// MOD-143 T3: [`WriteStore::pending_wakes`]: the box's waiting runs with no live child and no
    /// stop record for their workspace, by `(queued_at, id)`.
    pub(super) fn pending_wakes(&self, box_id: BoxId) -> Vec<RunId> {
        let mut rows: Vec<(DateTime<Utc>, RunId)> = self
            .runs
            .values()
            .filter(|row| {
                row.status == RunStatus::Waiting
                    && row.executing_box_id == Some(box_id)
                    && !self.child_live(row.id)
                    && row
                        .workspace_id
                        .is_none_or(|workspace| !self.workspace_stops.contains_key(&workspace))
            })
            .map(|row| (row.queued_at, row.id))
            .collect();
        rows.sort_unstable();
        rows.into_iter().map(|(_, run)| run).collect()
    }

    /// MOD-143 T3: the admission `waiting -> running` that takes the lease, decided in
    /// [`WriteStore::wake_run`]'s order; every answer but `Admitted` writes nothing.
    pub(super) fn wake_run(
        &mut self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        now: DateTime<Utc>,
    ) -> Result<Claim> {
        let row = self.require_run(run)?.clone();
        if !self.boxes.contains_key(&box_id) {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        }
        if row.status != RunStatus::Waiting
            || row.executing_box_id != Some(box_id)
            || self.child_live(run)
            || self.cancel_pending(run)
        {
            return Ok(Claim::NotClaimable);
        }
        if let Some(workspace) = row.workspace_id
            && self.workspace_stops.contains_key(&workspace)
        {
            return Ok(Claim::WorkspaceStopped { workspace });
        }
        // `claim_run`'s slot rule: `running` alone counts.
        let running = rows(
            self.runs
                .values()
                .filter(|row| {
                    row.executing_box_id == Some(box_id) && row.status == RunStatus::Running
                })
                .count(),
        );
        let limit = self.max_concurrent_items(box_id);
        if running >= u64::from(limit) {
            return Ok(Claim::SlotFull { running, limit });
        }
        self.lease_owners.insert(run, owner);
        if let Some(row) = self.runs.get_mut(&run) {
            row.status = RunStatus::Running;
            row.lease_box_id = Some(box_id);
            row.lease_expires_at = Some(now + ttl);
            row.updated_at = now;
        }
        Ok(Claim::Admitted)
    }

    /// MOD-125 D6, D7: every `running` step of `run` moves to `stopped`.
    pub(super) fn stop_running_steps(&mut self, run: RunId, now: DateTime<Utc>) {
        for step in self
            .steps
            .values_mut()
            .filter(|step| step.run_id == run && step.status == StepStatus::Running)
        {
            step.status = StepStatus::Stopped;
            step.updated_at = now;
        }
    }

    /// MOD-125 D4: the upsert that only escalates `graceful -> forced`; every other repeat keeps
    /// the stored row, its instant included.
    pub(super) fn stop_workspace(
        &mut self,
        workspace: WorkspaceId,
        mode: StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<WorkspaceStop> {
        if !self.workspaces.contains_key(&workspace) {
            return Err(StoreError::NotFound {
                entity: "workspace",
                id: workspace.to_string(),
            });
        }
        self.require_user(by, "workspace_stop.requested_by")?;
        let requested = WorkspaceStop {
            workspace_id: workspace,
            mode,
            requested_by: by,
            requested_at: at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
        };
        let stored = self
            .workspace_stops
            .entry(workspace)
            .and_modify(|row| {
                if row.mode == StopMode::Graceful && mode == StopMode::Forced {
                    *row = requested.clone();
                }
            })
            .or_insert_with(|| requested.clone());
        Ok(stored.clone())
    }

    /// MOD-125 D4: deletes the stop record; `false` when the workspace was not stopped.
    pub(super) fn resume_workspace(&mut self, workspace: WorkspaceId) -> Result<bool> {
        if !self.workspaces.contains_key(&workspace) {
            return Err(StoreError::NotFound {
                entity: "workspace",
                id: workspace.to_string(),
            });
        }
        Ok(self.workspace_stops.remove(&workspace).is_some())
    }

    /// MOD-78 D1: [`State::fence_holds`]'s predicate on a run. `lease_owners` holds a run only
    /// while its lease names an owner, so a missing entry is Postgres's `NULL`.
    pub(super) fn lease_holds(&self, run: RunId, fence: StepFence) -> Result<bool> {
        self.require_run(run)?;
        Ok(self.lease_owners.get(&run).copied() == fence.owner())
    }

    /// A `run_step` at `pending` with every settle column `NULL`.
    pub(super) fn create_step(&mut self, new: NewRunStep, now: DateTime<Utc>) -> Result<RunStep> {
        // MOD-139 D4 (blueprint P-7): the role CHECKs first, before any read, in Postgres's words.
        if let Some(refusal) = run_step_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        if self.steps.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists("run_step", new.id)));
        }
        if !self.runs.contains_key(&new.run_id) {
            return Err(StoreError::Constraint(references_no_row(
                "run_step.run_id",
                new.run_id,
                "run",
            )));
        }
        if let Some(agent) = new.agent_id
            && !self.agents.contains_key(&agent)
        {
            return Err(StoreError::Constraint(references_no_row(
                "run_step.agent_id",
                agent,
                "agent",
            )));
        }
        // A step that names itself as its parent was refused above (MOD-139 M1 R1), so the parent
        // is always another row. The key is (run_id, parent_step_id) (MOD-139 M1 F1): a step of
        // another run is no parent, in the same words as an unknown one, which is how PgStore
        // words the key's violation.
        if let Some(parent) = new.parent_step_id
            && self
                .steps
                .get(&parent)
                .is_none_or(|row| row.run_id != new.run_id)
        {
            return Err(StoreError::Constraint(references_no_row(
                "run_step.parent_step_id",
                parent,
                &format!("run_step of run {}", new.run_id),
            )));
        }
        if self.steps.values().any(|row| {
            row.run_id == new.run_id
                && row.position == new.position
                && row.attempt == new.attempt
                && row.fanout_index == new.fanout_index
        }) {
            return Err(StoreError::Constraint(step_slot_is_taken(
                new.run_id,
                new.position,
                new.attempt,
                new.fanout_index,
            )));
        }

        let row = Self::step_row(new, now);
        self.steps.insert(row.id, row.clone());
        Ok(row)
    }

    /// The `pending` row a [`NewRunStep`] is written as, every settle column `NULL`: one literal
    /// for [`State::create_step`] and [`State::admit_plan`]'s parts.
    pub(super) fn step_row(new: NewRunStep, now: DateTime<Utc>) -> RunStep {
        RunStep {
            id: new.id,
            run_id: new.run_id,
            position: new.position,
            attempt: new.attempt,
            fanout_index: new.fanout_index,
            phase_name: new.phase_name,
            agent_id: new.agent_id,
            model: new.model,
            role: new.role,
            parent_step_id: new.parent_step_id,
            node_key: new.node_key,
            status: StepStatus::Pending,
            gate_outcome: None,
            gate_note: None,
            selected: None,
            exit_code: None,
            prompt_digest: None,
            trim_record: None,
            usage: None,
            isolation_path: None,
            started_at: None,
            finished_at: None,
            verify_outcome: None,
            verify_exit_code: None,
            promoted_at: None,
            branch: None,
            updated_at: now,
        }
    }

    /// [`State::transition`]'s shape for `run.status`, with §4.3's two stamps.
    pub(super) fn transition_run(
        &mut self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let row = self
            .runs
            .get_mut(&run)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            })?;
        legal_move(from, to)?;
        if row.status != from {
            return Ok(false);
        }
        row.status = to;
        if to == RunStatus::Running {
            row.started_at = row.started_at.or(Some(at));
        }
        if to.is_terminal() {
            row.finished_at = row.finished_at.or(Some(at));
        }
        row.updated_at = now;
        Ok(true)
    }

    /// The `run_step` twin of [`State::transition_run`].
    pub(super) fn transition_step(
        &mut self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let row = self
            .steps
            .get_mut(&step)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })?;
        legal_move(from, to)?;
        if row.status != from {
            return Ok(false);
        }
        row.status = to;
        if to == StepStatus::Running {
            row.started_at = row.started_at.or(Some(at));
        }
        if to.is_terminal() {
            row.finished_at = row.finished_at.or(Some(at));
        }
        row.updated_at = now;
        Ok(true)
    }

    /// The settle columns of [`StepOutcome`] and never `status`.
    pub(super) fn finish_step(
        &mut self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let row = self
            .steps
            .get_mut(&step)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })?;
        Self::fence_holds(&self.lease_owners, row, fence)?;
        row.exit_code = outcome.exit_code;
        // The two the assembler and the usage summer own: `None` leaves the column.
        if outcome.usage.is_some() {
            row.usage = outcome.usage;
        }
        if outcome.trim_record.is_some() {
            row.trim_record = outcome.trim_record;
        }
        row.verify_outcome = outcome.verify_outcome;
        row.verify_exit_code = outcome.verify_exit_code;
        row.finished_at = Some(outcome.finished_at);
        row.updated_at = now;
        Ok(())
    }

    /// Plan D89: `running -> failed` with the note, `gate_outcome` untouched.
    pub(super) fn interrupt_step(
        &mut self,
        step: StepId,
        note: &str,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let row = self
            .steps
            .get_mut(&step)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })?;
        if row.status != StepStatus::Running {
            return Ok(false);
        }
        row.status = StepStatus::Failed;
        row.gate_note = Some(note.to_owned());
        row.finished_at = row.finished_at.or(Some(at));
        row.updated_at = now;
        Ok(true)
    }

    /// MOD-37 R-5: `running -> done` with `gate_outcome = skipped`, under `fence`. Existence,
    /// then the fence, then the status, as Postgres decides them.
    pub(super) fn pass_step(
        &mut self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let row = self
            .steps
            .get_mut(&step)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })?;
        Self::fence_holds(&self.lease_owners, row, fence)?;
        if row.status != StepStatus::Running {
            return Ok(false);
        }
        row.status = StepStatus::Done;
        row.gate_outcome = Some(GateOutcome::Skipped);
        if let Some(note) = note {
            row.gate_note = Some(note.to_owned());
        }
        row.finished_at = row.finished_at.or(Some(at));
        row.updated_at = now;
        Ok(true)
    }

    /// MOD-138 M2 D5: `branch` on a `done` step whose `branch` is unset, under `fence`. The value
    /// first (no read), then existence, then the fence, then the status, as Postgres decides them.
    pub(super) fn record_branch(
        &mut self,
        fence: StepFence,
        step: StepId,
        branch: &Value,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        if let Some(refusal) = branch_refusal(step, branch) {
            return Err(StoreError::Constraint(refusal));
        }
        let row = self
            .steps
            .get_mut(&step)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })?;
        Self::fence_holds(&self.lease_owners, row, fence)?;
        if row.status != StepStatus::Done || row.branch.is_some() {
            return Ok(false);
        }
        row.branch = Some(branch.clone());
        row.updated_at = now;
        Ok(true)
    }

    /// MOD-139 D4: [`WriteStore::insert_run_plan`] in Postgres's order (blueprint §1): the shape,
    /// the run, the fence (`lease_owners` as [`Self::fence_holds`] reads it), the planner step,
    /// the id, then the revision. One `now` stamps both columns.
    pub(super) fn insert_run_plan(
        &mut self,
        fence: StepFence,
        plan: NewRunPlan,
        now: DateTime<Utc>,
    ) -> Result<RunPlan> {
        if let Some(refusal) = run_plan_refusal(&plan) {
            return Err(StoreError::Constraint(refusal));
        }
        if !self.runs.contains_key(&plan.run_id) {
            return Err(StoreError::NotFound {
                entity: "run",
                id: plan.run_id.to_string(),
            });
        }
        if self.lease_owners.get(&plan.run_id).copied() != fence.owner() {
            return Err(StoreError::Fenced {
                step: plan.planner_step_id,
            });
        }
        if self
            .steps
            .get(&plan.planner_step_id)
            .is_none_or(|step| step.run_id != plan.run_id)
        {
            return Err(StoreError::Constraint(planner_not_in_run(
                plan.planner_step_id,
                plan.run_id,
            )));
        }
        if self.run_plans.iter().any(|row| row.id == plan.id) {
            return Err(StoreError::Constraint(already_exists("run_plan", plan.id)));
        }
        if self
            .run_plans
            .iter()
            .any(|row| row.run_id == plan.run_id && row.revision == plan.revision)
        {
            return Err(StoreError::Constraint(plan_revision_taken(
                plan.run_id,
                plan.revision,
            )));
        }
        let row = RunPlan {
            id: plan.id,
            run_id: plan.run_id,
            revision: plan.revision,
            planner_step_id: plan.planner_step_id,
            scope: plan.scope,
            status: PlanStatus::Proposed,
            base_position: plan.base_position,
            base_refs: None,
            body: plan.body,
            digest: plan.digest,
            created_at: now,
            updated_at: now,
        };
        self.run_plans.push(row.clone());
        Ok(row)
    }

    /// MOD-139 M2 D9: [`WriteStore::admit_plan`] in Postgres's order (blueprint §1.4): every
    /// refusal is decided on reads first — this store has no rollback (blueprint G-13) — then the
    /// plan, the part rows and the planner's `running -> done` are written. One `now` stamps a
    /// `New` plan's two columns, a `Proposed` plan's `updated_at` and every new row's `updated_at`.
    pub(super) fn admit_plan(
        &mut self,
        fence: StepFence,
        admission: PlanAdmission,
        now: DateTime<Utc>,
    ) -> Result<RunPlan> {
        if let Some(refusal) = plan_admission_refusal(&admission) {
            return Err(StoreError::Constraint(refusal));
        }
        let (run, planner) = (admission.run_id, admission.planner_step_id);
        if !self.runs.contains_key(&run) {
            return Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            });
        }
        if self.lease_owners.get(&run).copied() != fence.owner() {
            return Err(StoreError::Fenced { step: planner });
        }
        let planner_status = match self.steps.get(&planner) {
            Some(step) if step.run_id == run => step.status,
            _ => {
                return Err(StoreError::Constraint(planner_not_in_run(planner, run)));
            }
        };
        if planner_status != StepStatus::Running {
            return Err(StoreError::Constraint(planner_not_running(
                planner,
                planner_status,
            )));
        }
        // The proposed plan's index in `run_plans`, when the admission names one.
        let proposed = match &admission.plan {
            PlanToAdmit::New(_) => None,
            PlanToAdmit::Proposed(id) => {
                let Some(index) = self.run_plans.iter().position(|row| {
                    row.id == *id && row.run_id == run && row.planner_step_id == planner
                }) else {
                    return Err(StoreError::Constraint(plan_not_this_planners(*id, planner)));
                };
                let status = self.run_plans[index].status;
                if !status.can_move_to(PlanStatus::Admitted) {
                    return Err(StoreError::Constraint(plan_not_proposed(*id, status)));
                }
                Some(index)
            }
        };
        if let Some(revision) = self
            .run_plans
            .iter()
            .filter(|row| row.planner_step_id == planner && row.status == PlanStatus::Admitted)
            .map(|row| row.revision)
            .min()
        {
            return Err(StoreError::Constraint(planner_already_admitted(
                planner, revision,
            )));
        }
        for (i, part) in admission.parts.iter().enumerate() {
            let slot = |row_run: RunId, position: i32, attempt: i32, fanout_index: i32| {
                row_run == part.run_id
                    && position == part.position
                    && attempt == part.attempt
                    && fanout_index == part.fanout_index
            };
            // An earlier part of this admission holds its slot as surely as a stored row.
            if self
                .steps
                .values()
                .any(|row| slot(row.run_id, row.position, row.attempt, row.fanout_index))
                || admission.parts[..i]
                    .iter()
                    .any(|row| slot(row.run_id, row.position, row.attempt, row.fanout_index))
            {
                return Err(StoreError::Constraint(step_slot_is_taken(
                    part.run_id,
                    part.position,
                    part.attempt,
                    part.fanout_index,
                )));
            }
        }
        if let PlanToAdmit::New(plan) = &admission.plan {
            if self.run_plans.iter().any(|row| row.id == plan.id) {
                return Err(StoreError::Constraint(already_exists("run_plan", plan.id)));
            }
            if self
                .run_plans
                .iter()
                .any(|row| row.run_id == run && row.revision == plan.revision)
            {
                return Err(StoreError::Constraint(plan_revision_taken(
                    run,
                    plan.revision,
                )));
            }
        }
        // The part rows' own keys, which Postgres's insert would refuse (blueprint §1.4 rule 9).
        for (i, part) in admission.parts.iter().enumerate() {
            if self.steps.contains_key(&part.id)
                || admission.parts[..i].iter().any(|row| row.id == part.id)
            {
                return Err(StoreError::Constraint(already_exists("run_step", part.id)));
            }
            if let Some(agent) = part.agent_id
                && !self.agents.contains_key(&agent)
            {
                return Err(StoreError::Constraint(references_no_row(
                    "run_step.agent_id",
                    agent,
                    "agent",
                )));
            }
        }

        // Every refusal is behind us: write.
        let row = match (admission.plan, proposed) {
            (PlanToAdmit::Proposed(_), Some(index)) => {
                let row = &mut self.run_plans[index];
                row.status = PlanStatus::Admitted;
                row.base_refs = Some(admission.base_refs);
                row.updated_at = now;
                row.clone()
            }
            (PlanToAdmit::New(plan), _) => {
                let row = RunPlan {
                    id: plan.id,
                    run_id: plan.run_id,
                    revision: plan.revision,
                    planner_step_id: plan.planner_step_id,
                    scope: plan.scope,
                    status: PlanStatus::Admitted,
                    base_position: plan.base_position,
                    base_refs: Some(admission.base_refs),
                    body: plan.body,
                    digest: plan.digest,
                    created_at: now,
                    updated_at: now,
                };
                self.run_plans.push(row.clone());
                row
            }
            (PlanToAdmit::Proposed(id), None) => {
                unreachable!("plan {id} was found above or the admission was refused")
            }
        };
        for part in admission.parts {
            let step = Self::step_row(part, now);
            self.steps.insert(step.id, step);
        }
        let planner = self
            .steps
            .get_mut(&planner)
            .unwrap_or_else(|| unreachable!("planner {planner} was read above"));
        planner.status = StepStatus::Done;
        planner.finished_at = planner.finished_at.or(Some(admission.at));
        planner.updated_at = now;
        Ok(row)
    }

    /// MOD-139 M2 D9, D11: [`WriteStore::abandon_plans`]: existence, then the fence (as
    /// [`State::pass_step`] decides them), then every `proposed` or `admitted` plan of the planner
    /// moves to `abandoned`, `updated_at` with it.
    pub(super) fn abandon_plans(
        &mut self,
        fence: StepFence,
        planner: StepId,
        now: DateTime<Utc>,
    ) -> Result<u32> {
        let row = self
            .steps
            .get(&planner)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: planner.to_string(),
            })?;
        Self::fence_holds(&self.lease_owners, row, fence)?;
        let mut moved = 0_u32;
        for plan in self
            .run_plans
            .iter_mut()
            .filter(|plan| plan.planner_step_id == planner)
            .filter(|plan| plan.status.can_move_to(PlanStatus::Abandoned))
        {
            plan.status = PlanStatus::Abandoned;
            plan.updated_at = now;
            moved += 1;
        }
        Ok(moved)
    }

    /// MOD-139 D4: [`ReadStore::run_plans`], the run's plans in `revision` order; none for an
    /// unknown run.
    pub(super) fn run_plan_rows(&self, run: RunId) -> Vec<RunPlan> {
        let mut rows: Vec<RunPlan> = self
            .run_plans
            .iter()
            .filter(|row| row.run_id == run)
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.revision);
        rows
    }

    /// `R-ORCH-2`'s four answers, a compare-and-set on `awaiting_approval`.
    pub(super) fn answer_gate(
        &mut self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let row = self
            .steps
            .get_mut(&step)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })?;
        if row.status != StepStatus::AwaitingApproval {
            return Ok(false);
        }
        row.status = match outcome {
            GateOutcome::Approved | GateOutcome::Skipped => StepStatus::Done,
            GateOutcome::Rejected => StepStatus::Failed,
            GateOutcome::Retried => StepStatus::Superseded,
        };
        row.gate_outcome = Some(outcome);
        row.gate_note = note;
        row.finished_at = row.finished_at.or(Some(at));
        row.updated_at = now;
        Ok(true)
    }

    /// ANA-2 §4.5's bookkeeping: everything is validated before the first candidate is touched,
    /// which is what makes the whole selection one transaction (plan D6).
    ///
    /// The judge row is settled directly rather than through [`legal_move`], but only from
    /// `pending | running | awaiting_approval`: §4.5 makes the judge's `done` part of the winner's
    /// outcome, so a judge that never left `pending` — a human answering the fan-out itself — must
    /// not turn the selection into a refusal, while a judge that already reached an outcome keeps
    /// it. §4.5's judge-failure path (`docs/ANA-2.md:858-862`) is the case that forces the guard:
    /// the judge parks the run at `awaiting_approval` with its reason in `gate_note` and *this
    /// method is the human's pick*, so settling it would be the `failed -> done` the §4.3 table
    /// rejects, over the top of the reason the human chose from. "Nothing is lost" is that
    /// sentence. It is the treatment the losers get for the same reason (hazard H-13), and a
    /// judge left alone is left alone whole: no `status`, no `gate_note`, no `updated_at`.
    pub(super) fn select_fanout(
        &mut self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let row = self.require_step(winner)?;
        if row.run_id != run
            || row.position != position
            || row.attempt != attempt
            || row.fanout_index < 0
        {
            return Err(StoreError::Constraint(not_a_fanout_candidate(
                winner, run, position, attempt,
            )));
        }
        if !matches!(row.status, StepStatus::AwaitingApproval | StepStatus::Done) {
            return Err(StoreError::Constraint(winner_is_not_settled(
                winner, row.status,
            )));
        }

        let slot =
            |row: &RunStep| row.run_id == run && row.position == position && row.attempt == attempt;
        let losers: Vec<StepId> = self
            .steps
            .values()
            .filter(|row| slot(row) && row.fanout_index >= 0 && row.id != winner)
            .map(|row| row.id)
            .collect();
        let judges: Vec<StepId> = self
            .steps
            .values()
            .filter(|row| slot(row) && row.fanout_index < 0)
            .map(|row| row.id)
            .collect();

        if let Some(row) = self.steps.get_mut(&winner) {
            row.selected = Some(true);
            row.status = StepStatus::Done;
            row.updated_at = now;
        }
        for id in losers {
            if let Some(row) = self.steps.get_mut(&id) {
                row.selected = Some(false);
                // MOD-125 M3 (L-7): a stopped loser is superseded too.
                if matches!(
                    row.status,
                    StepStatus::Pending
                        | StepStatus::AwaitingApproval
                        | StepStatus::Done
                        | StepStatus::Stopped
                ) {
                    row.status = StepStatus::Superseded;
                }
                row.updated_at = now;
            }
        }
        for id in judges {
            let Some(row) = self.steps.get_mut(&id) else {
                continue;
            };
            let to = match row.status {
                StepStatus::Pending | StepStatus::Running | StepStatus::AwaitingApproval => {
                    StepStatus::Done
                }
                // MOD-125 M3 (L-7): `stopped -> done` is illegal; a stopped judge is superseded.
                StepStatus::Stopped => StepStatus::Superseded,
                _ => continue,
            };
            row.status = to;
            row.gate_note.clone_from(&reason);
            row.updated_at = now;
        }
        Ok(())
    }

    /// §4.4's loop half; the law's table is what refuses, not a stale compare-and-set.
    pub(super) fn supersede_step(&mut self, step: StepId, now: DateTime<Utc>) -> Result<()> {
        let row = self
            .steps
            .get_mut(&step)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })?;
        legal_move(row.status, StepStatus::Superseded)?;
        row.status = StepStatus::Superseded;
        row.updated_at = now;
        Ok(())
    }

    /// Every row of a tree or commit batch belongs to `step` and names a repo that exists; the
    /// whole batch is checked before the first insert, as [`State::append_events`] does.
    ///
    /// MOD-41 plan D1 (blueprint B-1): with `Some(fence)`, the step's run must carry that lease,
    /// checked after the step's existence and before the rows. `close_out`'s per-commit check
    /// passes `None`: close-out runs on a finished item with no lease, and Postgres's `close_out`
    /// checks existence only.
    pub(super) fn check_step_batch(
        &self,
        table: &str,
        step: StepId,
        fence: Option<StepFence>,
        rows: impl IntoIterator<Item = (StepId, RepoId)>,
    ) -> Result<()> {
        let row = self.require_step(step)?;
        if let Some(fence) = fence {
            Self::fence_holds(&self.lease_owners, row, fence)?;
        }
        for (run_step_id, repo_id) in rows {
            if run_step_id != step {
                return Err(StoreError::Constraint(row_names_another_step(
                    table,
                    run_step_id,
                    step,
                )));
            }
            if !self.repos.contains_key(&repo_id) {
                return Err(StoreError::Constraint(references_no_row(
                    &format!("{table}.repo_id"),
                    repo_id,
                    "repo",
                )));
            }
        }
        Ok(())
    }

    /// `run_step_tree` upserted on `(run_step_id, repo_id)` (ANA-2 §4.6), and the one column of
    /// `run_step` the batch also speaks for: `isolation_path` (ANA-2 `:903`, plan D33).
    ///
    /// `run_step_tree` holds a path per repository and `run_step.isolation_path` holds one path,
    /// so the batch has to choose which of its trees the step *is*. The primary repo's, else the
    /// lowest `repo_id`'s — which is the order [`State::step_tree_rows`] answers in, so the chosen
    /// row is the first one a reader sees. The rule is spelled as one sort key,
    /// `(not primary, repo_id)`, rather than a `find` with a fallback, so that a project carrying
    /// two primaries — which the schema permits — still resolves the same way here and on
    /// Postgres instead of to whichever row the caller happened to list first.
    ///
    /// An empty batch names no tree and leaves the column alone rather than clearing it:
    /// `upsert_step_tree(step, &[])` is the "check the step, write nothing" call, and clearing
    /// would make it a write.
    pub(super) fn upsert_step_tree(
        &mut self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.check_step_batch(
            "run_step_tree",
            step,
            Some(fence),
            trees.iter().map(|row| (row.run_step_id, row.repo_id)),
        )?;
        let chosen = trees
            .iter()
            .min_by_key(|row| {
                let primary = self
                    .repos
                    .get(&row.repo_id)
                    .is_some_and(|repo| repo.is_primary);
                (!primary, row.repo_id)
            })
            .map(|row| row.path.clone());
        // MOD-145 F1 S-L3: `files_changed` is `record_folder_sync`'s alone, as on Postgres, whose
        // upsert never names the column: a new row has none, a replaced row keeps its own.
        for row in trees {
            let files_changed = self
                .step_trees
                .get(&(step, row.repo_id))
                .and_then(|stored| stored.files_changed);
            self.step_trees.insert(
                (step, row.repo_id),
                RunStepTree {
                    files_changed,
                    ..row.clone()
                },
            );
        }
        if let Some(path) = chosen {
            // `require_step` above already proved the row is here.
            if let Some(row) = self.steps.get_mut(&step) {
                row.isolation_path = Some(path);
                row.updated_at = now;
            }
        }
        Ok(())
    }

    /// [`WriteStore::set_isolation_path`] (MOD-145 P15): the fence of [`State::upsert_step_tree`],
    /// the step's trees (none), then the column and the step's `updated_at`.
    pub(super) fn set_isolation_path(
        &mut self,
        fence: StepFence,
        step: StepId,
        path: &str,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let row = self.require_step(step)?;
        Self::fence_holds(&self.lease_owners, row, fence)?;
        // MOD-145 F1 S-L4: a step with trees has its path from `upsert_step_tree`.
        if self.step_trees.keys().any(|(of, _)| *of == step) {
            return Err(StoreError::Constraint(
                crate::store::traits::step_has_trees(step),
            ));
        }
        let row = self
            .steps
            .get_mut(&step)
            .expect("require_step proved the row is here");
        row.isolation_path = Some(path.to_owned());
        row.updated_at = now;
        Ok(())
    }

    /// [`WriteStore::record_folder_sync`] (MOD-145 P8): the fence, the count's sign, then the
    /// step's `copy` row of `repo`, a folder; the step's `updated_at` moves with it.
    pub(super) fn record_folder_sync(
        &mut self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
        now: DateTime<Utc>,
    ) -> Result<()> {
        use crate::store::traits::{files_changed_negative, no_folder_copy};

        let row = self.require_step(step)?;
        Self::fence_holds(&self.lease_owners, row, fence)?;
        if files_changed < 0 {
            return Err(StoreError::Constraint(files_changed_negative(
                files_changed,
            )));
        }
        // MOD-145 F1 S-L4: only a folder's copy has a copy-back to count.
        let folder = self.repos.get(&repo).is_some_and(|row| !row.vcs.is_git());
        match self.step_trees.get_mut(&(step, repo)) {
            Some(tree) if folder && tree.mode == crate::model::Isolation::Copy => {
                tree.files_changed = Some(files_changed)
            }
            _ => return Err(StoreError::Constraint(no_folder_copy(step, repo))),
        }
        if let Some(row) = self.steps.get_mut(&step) {
            row.updated_at = now;
        }
        Ok(())
    }

    /// `run_step_commit` upserted on the same key (`R-ORCH-11`).
    pub(super) fn record_commits(
        &mut self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()> {
        self.check_step_batch(
            "run_step_commit",
            step,
            Some(fence),
            commits.iter().map(|row| (row.run_step_id, row.repo_id)),
        )?;
        for row in commits {
            self.step_commits.insert((step, row.repo_id), row.clone());
        }
        Ok(())
    }

    /// One `command_run` row, every column the caller's (plan D31).
    ///
    /// The three refusals are ordered as the contract states them: the step first, so an input
    /// wrong in two ways is `NotFound` rather than the `Constraint` the box alone would earn; then
    /// the box, which Postgres answers with a foreign key; then the id, which Postgres answers
    /// with the primary key.
    pub(super) fn record_command_run(&mut self, new: NewCommandRun) -> Result<CommandRun> {
        self.require_step(new.run_step_id)?;
        if !self.boxes.contains_key(&new.box_id) {
            return Err(StoreError::Constraint(references_no_row(
                "command_run.box_id",
                new.box_id,
                "box",
            )));
        }
        if self.command_runs.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "command_run",
                new.id,
            )));
        }
        let row = CommandRun::from(new);
        self.command_runs.insert(row.id, row.clone());
        Ok(row)
    }

    /// MOD-11 D14, B-16: [`State::record_command_run`] for a row that has not started, its
    /// heartbeat stamped `now` (R-3: a waiter that dies before its first claim is reaped too).
    pub(super) fn enqueue_command(
        &mut self,
        new: NewCommandRun,
        now: DateTime<Utc>,
    ) -> Result<CommandRun> {
        if new.status != CommandRunStatus::Queued
            || new.started_at.is_some()
            || new.finished_at.is_some()
            || new.exit_code.is_some()
            || new.output.is_some()
        {
            return Err(StoreError::Constraint(command_not_queued()));
        }
        let row = self.record_command_run(new)?;
        self.command_claims.insert(
            row.id,
            CommandClaim {
                claimant: None,
                heartbeat_at: now,
            },
        );
        Ok(row)
    }

    /// One `command_run` row, or the `NotFound` the queue's writers open with.
    pub(super) fn require_command_run(&self, id: CommandRunId) -> Result<&CommandRun> {
        self.command_runs
            .get(&id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "command_run",
                id: id.to_string(),
            })
    }

    /// MOD-11 D14: the claim. The `write` closure this runs in is Postgres's advisory lock: the
    /// reap, the count and the admission see one state. Refusals (`NotFound`, not `queued`) come
    /// before the reap, as Postgres decides them on the row it locked first; then the asking row
    /// is beaten (its waiter is alive), then the pair's stale rows are reaped: `running` ones
    /// fail (OQ-3), `queued` ones whose waiter stopped asking are cancelled (R-3).
    pub(super) fn claim_command(
        &mut self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
        now: DateTime<Utc>,
    ) -> Result<Option<CommandRun>> {
        let row = self.require_command_run(id)?;
        if row.status != CommandRunStatus::Queued {
            return Err(StoreError::Constraint(command_not_claimable(row.status)));
        }
        let (box_id, class) = (row.box_id, row.class.clone());
        let of_pair = |row: &CommandRun| row.box_id == box_id && row.class == class;
        // R-3: asking is the queued row's beat.
        self.command_claims.insert(
            id,
            CommandClaim {
                claimant: None,
                heartbeat_at: now,
            },
        );

        // OQ-3: the pair's stale `running` rows. A row no claim admitted (a `running` row
        // `record_command_run` wrote) goes by its start, then its queueing, as Postgres's
        // `COALESCE(heartbeat_at, started_at, queued_at)` does.
        let stale_before = now - COMMAND_STALE_AFTER;
        let claims = &self.command_claims;
        let stale: Vec<CommandRunId> = self
            .command_runs
            .values()
            .filter(|row| of_pair(row) && row.status == CommandRunStatus::Running)
            .filter(|row| {
                let beat = claims
                    .get(&row.id)
                    .map(|claim| claim.heartbeat_at)
                    .or(row.started_at)
                    .unwrap_or(row.queued_at);
                beat < stale_before
            })
            .map(|row| row.id)
            .collect();
        // R-3: the pair's `queued` rows whose waiter stopped asking. A row with no beat (one
        // `record_command_run` wrote `queued`) is never reaped, as Postgres's `NULL` is not.
        let orphans: Vec<CommandRunId> = self
            .command_runs
            .values()
            .filter(|row| of_pair(row) && row.status == CommandRunStatus::Queued)
            .filter(|row| {
                claims
                    .get(&row.id)
                    .is_some_and(|claim| claim.heartbeat_at < stale_before)
            })
            .map(|row| row.id)
            .collect();
        let reaps = stale
            .into_iter()
            .map(|id| (id, CommandRunStatus::Failed))
            .chain(
                orphans
                    .into_iter()
                    .map(|id| (id, CommandRunStatus::Cancelled)),
            );
        for (reaped, status) in reaps {
            self.command_claims.remove(&reaped);
            if let Some(row) = self.command_runs.get_mut(&reaped) {
                row.status = status;
                row.finished_at = Some(now);
                row.output = Some(match row.output.take() {
                    Some(output) => format!("{output}\n{}", reaped_note()),
                    None => reaped_note(),
                });
            }
        }

        let running = self
            .command_runs
            .values()
            .filter(|row| of_pair(row) && row.status == CommandRunStatus::Running)
            .count();
        let oldest = self
            .command_runs
            .values()
            .filter(|row| of_pair(row) && row.status == CommandRunStatus::Queued)
            .min_by(|left, right| {
                left.queued_at
                    .cmp(&right.queued_at)
                    .then_with(|| left.id.cmp(&right.id))
            })
            .map(|row| row.id);
        if running >= limit.max(1) as usize || oldest != Some(id) {
            return Ok(None);
        }
        let Some(row) = self.command_runs.get_mut(&id) else {
            return Ok(None);
        };
        row.status = CommandRunStatus::Running;
        row.started_at = Some(now);
        self.command_claims.insert(
            id,
            CommandClaim {
                claimant: Some(claimant),
                heartbeat_at: now,
            },
        );
        Ok(Some(row.clone()))
    }

    /// Whether `id` is `running` under `claimant`.
    pub(super) fn holds_command(&self, id: CommandRunId, claimant: Uuid) -> bool {
        self.command_runs
            .get(&id)
            .is_some_and(|row| row.status == CommandRunStatus::Running)
            && self
                .command_claims
                .get(&id)
                .is_some_and(|claim| claim.claimant == Some(claimant))
    }

    /// MOD-11 D14: the claimant's beat.
    pub(super) fn beat_command(
        &mut self,
        id: CommandRunId,
        claimant: Uuid,
        now: DateTime<Utc>,
    ) -> bool {
        if !self.holds_command(id, claimant) {
            return false;
        }
        if let Some(claim) = self.command_claims.get_mut(&id) {
            claim.heartbeat_at = now;
        }
        true
    }

    /// MOD-11 D14: the claimant's end of a row; the status is checked before anything is read.
    pub(super) fn finish_command(
        &mut self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        if matches!(status, CommandRunStatus::Queued | CommandRunStatus::Running) {
            return Err(StoreError::Constraint(command_finish_status(status)));
        }
        if !self.holds_command(id, claimant) {
            return Ok(false);
        }
        self.command_claims.remove(&id);
        if let Some(row) = self.command_runs.get_mut(&id) {
            row.status = status;
            row.exit_code = exit_code;
            row.output = output;
            row.finished_at = Some(now);
        }
        Ok(true)
    }

    /// MOD-11 D14: `queued | running → cancelled`; a terminal row is left as it is.
    pub(super) fn cancel_command(&mut self, id: CommandRunId, now: DateTime<Utc>) -> Result<bool> {
        let status = self.require_command_run(id)?.status;
        if !matches!(status, CommandRunStatus::Queued | CommandRunStatus::Running) {
            return Ok(false);
        }
        self.command_claims.remove(&id);
        if let Some(row) = self.command_runs.get_mut(&id) {
            row.status = CommandRunStatus::Cancelled;
            row.finished_at = Some(now);
        }
        Ok(true)
    }

    /// MOD-152 D5: [`WriteStore::put_command_log`]'s act: upsert by row id, the row must exist.
    pub(super) fn put_command_log(&mut self, log: CommandLog) -> Result<()> {
        if log.text.len() > COMMAND_LOG_STORE_MAX {
            return Err(StoreError::Constraint(command_log_too_large(
                log.text.len(),
            )));
        }
        self.require_command_run(log.command_run_id)?;
        self.command_logs.insert(log.command_run_id, log);
        Ok(())
    }

    /// MOD-152 D5: [`WriteStore::command_log_of_run`]'s read: a row of any step of `run`.
    pub(super) fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> Option<StoredCommandLog> {
        let of_run = |row: &&CommandRun| {
            self.steps
                .get(&row.run_step_id)
                .is_some_and(|step| step.run_id == run)
        };
        let row = match id {
            Some(id) => self.command_runs.get(&id).filter(of_run),
            None => self
                .command_runs
                .values()
                .filter(of_run)
                .max_by(|left, right| {
                    left.queued_at
                        .cmp(&right.queued_at)
                        .then_with(|| left.id.cmp(&right.id))
                }),
        }?;
        Some(StoredCommandLog {
            row: row.clone(),
            log: self.command_logs.get(&row.id).cloned(),
        })
    }

    /// A step's `command_run` rows in `(queued_at, id)` order; an unknown step reads empty.
    pub(super) fn command_runs(&self, step: StepId) -> Vec<CommandRun> {
        let mut rows: Vec<CommandRun> = self
            .command_runs
            .values()
            .filter(|row| row.run_step_id == step)
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            left.queued_at
                .cmp(&right.queued_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        rows
    }
}
