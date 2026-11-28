//! `State`'s landing: documents, promote, park, fail and finish, integrations, collects, close-out,
//! links and notes.

use super::*;
use crate::model::{CitationAction, DraftStatus};

impl State {
    /// Whether any `document` row, item or owner (MOD-147 D2), has `id`: the one primary key
    /// both kinds share on Postgres.
    pub(super) fn document_id_taken(&self, id: DocumentId) -> bool {
        self.documents.iter().any(|row| row.id == id)
            || self.owner_documents.iter().any(|row| row.id == id)
    }

    /// The document at `max(version) + 1` for its `(item, kind)` (plan D6).
    pub(super) fn write_document(&mut self, new: NewDocument) -> Result<Document> {
        self.require_item(new.item_id)?;
        if self.document_id_taken(new.id) {
            return Err(StoreError::Constraint(already_exists("document", new.id)));
        }
        self.require_user(new.created_by, "document.created_by")?;
        if let Some(step) = new.produced_by_step_id
            && !self.steps.contains_key(&step)
        {
            return Err(StoreError::Constraint(references_no_row(
                "document.produced_by_step_id",
                step,
                "run_step",
            )));
        }
        let version = self
            .documents
            .iter()
            .filter(|row| row.item_id == new.item_id && row.kind == new.kind)
            .map(|row| row.version)
            .max()
            .unwrap_or(0)
            + 1;
        let row = Document {
            id: new.id,
            item_id: new.item_id,
            kind: new.kind,
            version,
            title: new.title,
            body: new.body,
            produced_by_step_id: new.produced_by_step_id,
            created_by: new.created_by,
            created_at: new.created_at,
        };
        self.documents.push(row.clone());
        Ok(row)
    }

    /// MOD-147 D2: an owner document at `max(version) + 1` for its `(project, kind)` among the
    /// project's owner documents; item documents never move the count. Validate, then push.
    pub(super) fn write_owner_document(&mut self, new: NewOwnerDocument) -> Result<OwnerDocument> {
        if !self.projects.contains_key(&new.project_id) {
            return Err(StoreError::NotFound {
                entity: "project",
                id: new.project_id.to_string(),
            });
        }
        if self.document_id_taken(new.id) {
            return Err(StoreError::Constraint(already_exists("document", new.id)));
        }
        self.require_user(new.created_by, "document.created_by")?;
        let version = self
            .owner_documents
            .iter()
            .filter(|row| row.project_id == new.project_id && row.kind == new.kind)
            .map(|row| row.version)
            .max()
            .unwrap_or(0)
            + 1;
        let row = OwnerDocument {
            id: new.id,
            project_id: new.project_id,
            kind: new.kind,
            version,
            title: new.title,
            body: new.body,
            produced_by_step_id: None,
            created_by: new.created_by,
            created_at: new.created_at,
        };
        self.owner_documents.push(row.clone());
        Ok(row)
    }

    /// MOD-147 D2: the project's owner documents in `(kind bytes, version)` order.
    pub(super) fn owner_document_rows(&self, project: ProjectId) -> Vec<OwnerDocument> {
        let mut rows: Vec<OwnerDocument> = self
            .owner_documents
            .iter()
            .filter(|row| row.project_id == project)
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            left.kind
                .as_bytes()
                .cmp(right.kind.as_bytes())
                .then(left.version.cmp(&right.version))
        });
        rows
    }

    /// MOD-112 M1 D2: [`MemStore::read_reach`]. The spanned workspaces are the recorded one
    /// when it exists, else [`State::workspaces_of`] `home`; [`ReadReach::assemble`] orders them.
    ///
    /// [`ReadReach::assemble`]: crate::model::ReadReach::assemble
    pub(super) fn read_reach(
        &self,
        home: ProjectId,
        workspace: Option<WorkspaceId>,
    ) -> Result<crate::model::ReadReach> {
        let reach_project = |row: &Project| crate::model::ReachProject {
            id: row.id,
            slug: row.slug.clone(),
        };
        let home_row = self
            .projects
            .get(&home)
            .ok_or_else(|| StoreError::NotFound {
                entity: "project",
                id: home.to_string(),
            })?;
        let spanned: Vec<WorkspaceId> = match workspace {
            Some(workspace) => vec![workspace],
            None => self.workspaces_of(home),
        }
        .into_iter()
        .filter(|workspace| self.workspaces.contains_key(workspace))
        .collect();
        let mut rows = Vec::new();
        for workspace in &spanned {
            if let Some(row) = self
                .scope_row_of(*workspace)
                .and_then(|id| self.projects.get(&id))
            {
                rows.push((*workspace, None, reach_project(row)));
            }
            for member in self
                .workspace_projects
                .iter()
                .filter(|member| member.workspace_id == *workspace)
            {
                if let Some(row) = self.projects.get(&member.project_id) {
                    rows.push((*workspace, Some(member.position), reach_project(row)));
                }
            }
        }
        Ok(crate::model::ReadReach::assemble(
            reach_project(home_row),
            spanned,
            rows,
        ))
    }

    /// MOD-147 D1: the workspace's scope row, the one project it owns.
    pub(super) fn scope_row_of(&self, workspace: WorkspaceId) -> Option<ProjectId> {
        self.projects
            .values()
            .find(|row| row.owner_workspace_id == Some(workspace))
            .map(|row| row.id)
    }

    /// MOD-37 M5: the step's opening, replacing any earlier one; the step's `updated_at` moves.
    pub(super) fn record_opening(
        &mut self,
        step: StepId,
        opening: StepOpening,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let row = self
            .steps
            .get_mut(&step)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })?;
        row.updated_at = now;
        self.openings.insert(step, opening);
        Ok(())
    }

    /// §4.8's promotion: the step and its run, in one closure (plan D6). The item is not written
    /// (MOD-144).
    pub(super) fn promote_step(
        &mut self,
        step: StepId,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let row = self.require_step(step)?;
        if !matches!(
            row.status,
            StepStatus::Failed | StepStatus::AwaitingApproval
        ) {
            return Err(StoreError::Constraint(step_is_not_promotable(
                step, row.status,
            )));
        }
        let run_id = row.run_id;
        let run = self.require_run(run_id)?;
        if run.status.is_terminal() {
            return Err(StoreError::Constraint(run_is_terminal(run_id, run.status)));
        }
        let run_status = run.status;

        if let Some(row) = self.steps.get_mut(&step) {
            row.status = StepStatus::AwaitingApproval;
            row.promoted_at = Some(at);
            row.updated_at = now;
        }
        if run_status == RunStatus::Running
            && let Some(row) = self.runs.get_mut(&run_id)
        {
            row.status = RunStatus::AwaitingApproval;
            row.updated_at = now;
        }
        Ok(())
    }

    /// MOD-37 R-5: the gate's park, `promote_step`'s shape. Every check runs before the first
    /// write, so the park is all-or-nothing by construction, as Postgres's rollback makes it
    /// (review N1). The step, the fence, the step's status and the run's status run in
    /// Postgres's order; then the step and the run move. The item is not written (MOD-144: it
    /// reads `needs you` from the run).
    pub(super) fn park_step(
        &mut self,
        fence: StepFence,
        step: StepId,
        now: DateTime<Utc>,
    ) -> Result<ParkOutcome> {
        let row = self.require_step(step)?;
        Self::fence_holds(&self.lease_owners, row, fence)?;
        if row.status != StepStatus::Running {
            return Ok(ParkOutcome::StepMoved);
        }
        let run_id = row.run_id;
        let run = self.require_run(run_id)?;
        if run.status != RunStatus::Running {
            return Ok(ParkOutcome::RunMoved);
        }

        // Every check passed: the two moves below cannot fail.
        if let Some(row) = self.steps.get_mut(&step) {
            row.status = StepStatus::AwaitingApproval;
            row.updated_at = now;
        }
        if let Some(row) = self.runs.get_mut(&run_id) {
            row.status = RunStatus::AwaitingApproval;
            row.updated_at = now;
        }
        Ok(ParkOutcome::Parked)
    }

    /// §4.3's failure row, from any non-terminal status.
    pub(super) fn fail_run(
        &mut self,
        run: RunId,
        failure: &str,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let row = self
            .runs
            .get_mut(&run)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            })?;
        legal_move(row.status, RunStatus::Failed)?;
        row.status = RunStatus::Failed;
        row.failure = Some(failure.to_owned());
        row.finished_at = row.finished_at.or(Some(at));
        row.updated_at = now;
        Ok(())
    }

    /// Plan M2 D7: the run's terminal move, [`State::transition_run`]'s shape with the two rules
    /// this writer owns. The item is not written (MOD-144: its state derives from the run).
    pub(super) fn finish_run(
        &mut self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        // Plan D14's order, and every refusal is decided before the first write: lookup, then the
        // two rules this writer owns, then the law.
        let from = self.require_run(run)?.status;
        if !to.is_terminal() {
            return Err(StoreError::Constraint(finish_run_needs_a_terminal_status(
                run, to,
            )));
        }
        if failure.is_some() != (to == RunStatus::Failed) {
            return Err(StoreError::Constraint(failure_disagrees_with_status(
                run,
                to,
                failure.is_some(),
            )));
        }
        // A terminal row reaches nothing, so `run_is_terminal` would only say the same thing in a
        // second sentence: the law already refuses `done -> done`.
        legal_move(from, to)?;
        // MOD-164 D5: the terminal move happens once, so the usage tally does too.
        self.tally_memory_usage(run);

        if let Some(row) = self.runs.get_mut(&run) {
            row.status = to;
            if let Some(text) = failure {
                row.failure = Some(text.to_owned());
            }
            row.finished_at = row.finished_at.or(Some(at));
            row.updated_at = now;
        }
        // MOD-133 D4: a `done` run's integration records, in the same write.
        if to == RunStatus::Done {
            self.write_integrations(run, now);
        }
        // MOD-144: no item write. A chat run never had one (§5.8: `item_id` is nullable for
        // `kind = 'chat'`), and a graph run's item reads its state from this run.
        Ok(())
    }

    /// MOD-133 D6: `run`'s `integration` records in `repo_id` order (the map's key order).
    pub(super) fn integration_rows(&self, run: RunId) -> Vec<Integration> {
        self.integrations
            .range((run, RepoId(Uuid::nil()))..=(run, RepoId(Uuid::max())))
            .map(|(_, record)| record.row.clone())
            .collect()
    }

    /// MOD-133 D4: `finish_run(Done)`'s records, under the same lock as the run's move: one
    /// `pending` row per `graph_snapshot.integrate` entry (never `local`) whose repo has a
    /// `run_step_commit` with an `after_hash` in this run. A snapshot whose `integrate` does not
    /// decode holds no entry, as the column's own decode would fail on every reader; an existing
    /// row is left (`ON CONFLICT DO NOTHING`).
    ///
    /// MOD-132 M2 P9: a driven run ([`Run::is_driven`]) lands what its collect brought home, so
    /// only the commits of its `collect` stage row count; its walk's commits do not.
    pub(super) fn write_integrations(&mut self, run: RunId, now: DateTime<Utc>) {
        let Some(row) = self.runs.get(&run) else {
            return;
        };
        let project = row.project_id;
        let driven = row.is_driven();
        let entries: BTreeMap<RepoId, IntegrateSnapshot> = row
            .graph_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.get("integrate"))
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        if entries.is_empty() {
            return;
        }
        let changed: BTreeSet<RepoId> = self
            .step_commits
            .values()
            .filter(|commit| {
                commit.after_hash.is_some()
                    && self.steps.get(&commit.run_step_id).is_some_and(|step| {
                        step.run_id == run
                            && (!driven
                                || (step.role == StepRole::Stage
                                    && step.node_key.as_deref() == Some(COLLECT_KEY)))
                    })
            })
            .map(|commit| commit.repo_id)
            .collect();
        for (repo, entry) in entries {
            if entry.mode == IntegrateMode::Local || !changed.contains(&repo) {
                continue;
            }
            self.integrations
                .entry((run, repo))
                .or_insert_with(|| IntegrationRow {
                    row: Integration {
                        run_id: run,
                        repo_id: repo,
                        project_id: project,
                        mode: entry.mode,
                        remote: entry.remote,
                        target_branch: entry.target_branch,
                        state: IntegrationState::Pending,
                        refusal: None,
                        landed_hash: None,
                        pr_ref: None,
                        pr_url: None,
                        created_at: now,
                        updated_at: now,
                    },
                    lease_box_id: None,
                    lease_owner: None,
                    lease_expires_at: None,
                });
        }
    }

    /// MOD-133 D6: leases every takeable `pending` record of a run executing on `box_id`; a
    /// pushed `pull_request` record (M3 D5: `landed_hash` set) waits for MOD-134 and is skipped.
    pub(super) fn take_integrations(
        &mut self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
        now: DateTime<Utc>,
    ) -> Vec<Integration> {
        let executing = |id: RunId| {
            self.runs
                .get(&id)
                .is_some_and(|row| row.executing_box_id == Some(box_id))
        };
        let takeable: Vec<(RunId, RepoId)> = self
            .integrations
            .iter()
            .filter(|((id, _), record)| {
                record.row.state == IntegrationState::Pending
                    && !(record.row.mode == IntegrateMode::PullRequest
                        && record.row.landed_hash.is_some())
                    && run.is_none_or(|wanted| wanted == *id)
                    && (record.lease_owner.is_none_or(|held| held == owner)
                        || record.lease_expires_at.is_none_or(|until| until <= now))
                    && executing(*id)
            })
            .map(|(key, _)| *key)
            .collect();
        takeable
            .into_iter()
            .filter_map(|key| {
                let record = self.integrations.get_mut(&key)?;
                record.lease_box_id = Some(box_id);
                record.lease_owner = Some(owner);
                record.lease_expires_at = Some(now + ttl);
                record.row.updated_at = now;
                Some(record.row.clone())
            })
            .collect()
    }

    /// MOD-133 D6: settles `owner`'s `pending` record; `false` writes nothing. M3 D5: `Pushed`
    /// settles a `pull_request` record only, and keeps it `pending`.
    pub(super) fn settle_integration(
        &mut self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
        now: DateTime<Utc>,
    ) -> bool {
        let Some(record) = self.integrations.get_mut(&(run, repo)) else {
            return false;
        };
        if record.row.state != IntegrationState::Pending || record.lease_owner != Some(owner) {
            return false;
        }
        if matches!(outcome, LandOutcome::Pushed { .. })
            && record.row.mode != IntegrateMode::PullRequest
        {
            return false;
        }
        match outcome {
            LandOutcome::Landed { hash } => {
                record.row.state = IntegrationState::Landed;
                record.row.landed_hash = Some(hash.clone());
            }
            LandOutcome::Pushed { hash } => {
                record.row.landed_hash = Some(hash.clone());
            }
            LandOutcome::Refused { reason } => {
                record.row.state = IntegrationState::Refused;
                record.row.refusal = Some(reason.clone());
            }
        }
        record.lease_box_id = None;
        record.lease_owner = None;
        record.lease_expires_at = None;
        record.row.updated_at = now;
        true
    }

    /// MOD-132 M2 P5: the run's `prepare` or `collect` stage row (`key`), the step a fenced
    /// `run_collect` write names when it is refused; the nil step when the run has none.
    pub(super) fn stage_step_or_nil(&self, run: RunId, key: &str) -> StepId {
        self.steps
            .values()
            .find(|step| {
                step.run_id == run
                    && step.role == StepRole::Stage
                    && step.node_key.as_deref() == Some(key)
            })
            .map_or(StepId(Uuid::nil()), |step| step.id)
    }

    /// MOD-132 M2 P5: the fence of a `run_collect` write: the run exists and carries `fence`'s
    /// lease, else `Fenced` naming its `key` stage row.
    pub(super) fn collect_fence(&self, fence: StepFence, run: RunId, key: &str) -> Result<()> {
        if !self.runs.contains_key(&run) {
            return Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            });
        }
        if self.lease_owners.get(&run).copied() == fence.owner() {
            Ok(())
        } else {
            Err(StoreError::Fenced {
                step: self.stage_step_or_nil(run, key),
            })
        }
    }

    /// MOD-132 M2 P5: [`WriteStore::record_prepared`] in Postgres's order: the shape, the run,
    /// the fence, the repo, then the insert-or-nothing.
    pub(super) fn record_prepared(
        &mut self,
        fence: StepFence,
        row: &NewRunCollect,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        if let Some(refusal) = row.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        self.collect_fence(fence, row.run_id, PREPARE_KEY)?;
        if !self.repos.contains_key(&row.repo_id) {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect.repo_id",
                row.repo_id,
                "repo",
            )));
        }
        let key = (row.run_id, row.repo_id);
        if self.run_collects.contains_key(&key) {
            return Ok(false);
        }
        self.run_collects.insert(
            key,
            RunCollect {
                run_id: row.run_id,
                repo_id: row.repo_id,
                target_dir: row.target_dir.clone(),
                run_branch: row.run_branch.clone(),
                base: row.base.clone(),
                local_branch: row.local_branch.clone(),
                state: CollectState::Prepared,
                tip: None,
                rewritten_from: None,
                local_tip: None,
                config_paths: Vec::new(),
                refusal: None,
                consent: None,
                requested_by: None,
                requested_at: None,
                updated_at: now,
            },
        );
        Ok(true)
    }

    /// MOD-132 M2 P5: `run`'s `run_collect` rows, by `repo_id`.
    pub(super) fn run_collect_rows(&self, run: RunId) -> Vec<RunCollect> {
        self.run_collects
            .range((run, RepoId(Uuid::nil()))..=(run, RepoId(Uuid::max())))
            .map(|(_, row)| row.clone())
            .collect()
    }

    /// MOD-132 M2 P8: [`WriteStore::await_collect`]: `prepared -> waiting`, fenced.
    pub(super) fn await_collect(
        &mut self,
        fence: StepFence,
        run: RunId,
        now: DateTime<Utc>,
    ) -> Result<usize> {
        self.collect_fence(fence, run, COLLECT_KEY)?;
        let mut moved = 0;
        for (_, row) in self
            .run_collects
            .range_mut((run, RepoId(Uuid::nil()))..=(run, RepoId(Uuid::max())))
            .filter(|(_, row)| row.state == CollectState::Prepared)
        {
            row.state = CollectState::Waiting;
            row.updated_at = now;
            moved += 1;
        }
        Ok(moved)
    }

    /// MOD-132 M2 P10: [`WriteStore::request_collect`]: the run, its status, the user, then the
    /// moves.
    pub(super) fn request_collect(
        &mut self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<RequestCollect> {
        let status = self
            .runs
            .get(&run)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            })?
            .status;
        if status != RunStatus::AwaitingApproval {
            return Ok(RequestCollect::RunNotWaiting);
        }
        if !self.users.contains_key(&user) {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect.requested_by",
                user,
                "app_user",
            )));
        }
        let mut moved = 0;
        for (&(_, repo), row) in self
            .run_collects
            .range_mut((run, RepoId(Uuid::nil()))..=(run, RepoId(Uuid::max())))
            .filter(|(_, row)| row.state.is_requestable())
        {
            row.state = CollectState::Requested;
            row.refusal = None;
            row.consent = consents
                .iter()
                .find(|(named, _)| *named == repo)
                .map(|(_, consent)| consent.clone());
            row.requested_by = Some(user);
            row.requested_at = Some(at);
            row.updated_at = at;
            moved += 1;
        }
        Ok(if moved == 0 {
            RequestCollect::NothingToCollect
        } else {
            RequestCollect::Requested(moved)
        })
    }

    /// MOD-132 M2 P10: [`WriteStore::pending_collects`]: the box's parked runs with a `requested`
    /// row, or (R1 F2) with rows that are every one home, by `(queued_at, id)`.
    pub(super) fn pending_collects(&self, box_id: BoxId) -> Vec<RunId> {
        let mut rows: Vec<(DateTime<Utc>, RunId)> = self
            .runs
            .values()
            .filter(|row| {
                row.status == RunStatus::AwaitingApproval
                    && row.executing_box_id == Some(box_id)
                    && {
                        let states: Vec<CollectState> = self
                            .run_collects
                            .range((row.id, RepoId(Uuid::nil()))..=(row.id, RepoId(Uuid::max())))
                            .map(|(_, collect)| collect.state)
                            .collect();
                        states.contains(&CollectState::Requested)
                            || (!states.is_empty() && states.iter().all(|state| state.is_home()))
                    }
            })
            .map(|row| (row.queued_at, row.id))
            .collect();
        rows.sort_unstable();
        rows.into_iter().map(|(_, run)| run).collect()
    }

    /// MOD-132 M2 P9: [`WriteStore::settle_collect`]: the shape, the run, the fence, then the
    /// `requested` row's move.
    pub(super) fn settle_collect(
        &mut self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Some(refusal) = outcome.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        self.collect_fence(fence, run, COLLECT_KEY)?;
        let Some(row) = self
            .run_collects
            .get_mut(&(run, repo))
            .filter(|row| row.state == CollectState::Requested)
        else {
            return Ok(false);
        };
        row.state = outcome.state();
        let (tip, (rewritten_from, local_tip), config_paths, refusal) = match outcome {
            CollectSettle::Collected { tip } => (Some(tip.clone()), (None, None), Vec::new(), None),
            CollectSettle::Nothing => (None, (None, None), Vec::new(), None),
            CollectSettle::NeedsConsent {
                tip,
                rewritten_from,
                local_tip,
                config_paths,
            } => (
                Some(tip.clone()),
                (rewritten_from.clone(), local_tip.clone()),
                config_paths.clone(),
                None,
            ),
            CollectSettle::Refused { reason } => {
                (None, (None, None), Vec::new(), Some(reason.clone()))
            }
        };
        row.tip = tip;
        row.rewritten_from = rewritten_from;
        row.local_tip = local_tip;
        row.config_paths = config_paths;
        row.refusal = refusal;
        row.consent = None;
        row.updated_at = at;
        Ok(true)
    }

    /// MOD-133 M2 E5: every `refused` record of `run` back to `pending`, refusal and lease
    /// cleared; answers how many moved.
    pub(super) fn retry_landing(&mut self, run: RunId, now: DateTime<Utc>) -> usize {
        let mut moved = 0;
        for (_, record) in self
            .integrations
            .range_mut((run, RepoId(Uuid::nil()))..=(run, RepoId(Uuid::max())))
            .filter(|(_, record)| record.row.state == IntegrationState::Refused)
        {
            record.row.state = IntegrationState::Pending;
            record.row.refusal = None;
            record.row.updated_at = now;
            record.lease_box_id = None;
            record.lease_owner = None;
            record.lease_expires_at = None;
            moved += 1;
        }
        moved
    }

    /// `R-TUI-9`'s three effects, one closure: everything refusable is decided first, in
    /// [`WriteStore::close_out_accepted`]'s guard order (MOD-135 S8).
    pub(super) fn close_out(
        &mut self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
        now: DateTime<Utc>,
    ) -> Result<Document> {
        let (resolution, names) = (accept.resolution, accept.names);
        let (status, project) = {
            let row = self.require_item(item)?;
            (row.status, row.project_id)
        };
        if let Some(live) = self
            .runs
            .values()
            .filter(|row| row.item_id == Some(item) && row.status.is_active())
            .min_by_key(|row| (row.queued_at, row.id))
        {
            return Err(StoreError::Constraint(item_has_a_live_run(
                item,
                live.id,
                live.status,
            )));
        }
        if summary.kind != "summary" {
            return Err(StoreError::Constraint(close_out_needs_a_summary(
                &summary.kind,
            )));
        }
        if summary.item_id != item {
            return Err(StoreError::Constraint(summary_names_another_item(
                item,
                summary.item_id,
            )));
        }
        // ANA-35 §7.1's law (PD18), not §4.3's table: close-out is the only way into `closed`
        // (MOD-38 PRD D1), so `legal_move` would refuse every status. `finished` is the latest
        // non-cancelled graph run being `done`.
        let latest = self.latest_run_status(item);
        if !resolution.closes_from(status, latest == Some(RunStatus::Done)) {
            return Err(StoreError::Constraint(resolution_not_closable(
                item,
                ItemState::of(status, latest),
                resolution,
            )));
        }
        // MOD-135 S4: `closes_from` passed, so `done` and `concluded` stand over a `done` run.
        if let Some(run) = self.latest_graph_run_of(item).map(|run| run.id)
            && let Some(why) = close_out_landed_refusal(
                item,
                resolution,
                run,
                self.integrations
                    .range((run, RepoId(Uuid::nil()))..=(run, RepoId(Uuid::max())))
                    .map(|(&(_, repo), record)| (repo, record.row.state)),
            )
        {
            return Err(StoreError::Constraint(why));
        }
        let link = self.close_out_link(item, project, resolution, names)?;
        for accepted in &accept.reconfirm {
            self.check_accepted_reconfirm(item, accepted)?;
        }
        for row in commits {
            self.check_step_batch(
                "run_step_commit",
                row.run_step_id,
                None,
                std::iter::once((row.run_step_id, row.repo_id)),
            )?;
        }

        let document = self.write_document(summary)?;
        for row in commits {
            self.step_commits
                .insert((row.run_step_id, row.repo_id), row.clone());
        }
        if let Some((from, to, kind)) = link {
            self.upsert_link(from, to, kind, None, now);
        }
        // MOD-135 R1a (review F5): the lookups' own `Result`s, not `expect`, so a guard moved
        // below a write could refuse but never panic under the store lock.
        for accepted in &accept.reconfirm {
            let row = self.live_citation_mut(item, accepted.requirement, accepted.kind)?;
            row.requirement_version = accepted.version;
            row.updated_at = now;
        }
        // Plan D5: the direct write `transition` no longer makes, under the same `now`.
        let row = self
            .items
            .get_mut(&item)
            .ok_or_else(|| StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            })?;
        row.status = Status::Closed;
        row.resolution = Some(resolution);
        row.updated_at = now;
        row.closed_at = Some(now);
        // MOD-154 D4: settle every pending status request of `item` atomically with close-out.
        let rejected_reason = format!("item closed as {resolution}");
        for sr in self
            .status_requests
            .values_mut()
            .filter(|sr| sr.item_id == item && sr.status == DraftStatus::Pending)
        {
            let matches = sr.requested_status == Status::Closed
                && sr.resolution.is_none_or(|r| r == resolution);
            sr.status = if matches {
                DraftStatus::Accepted
            } else {
                DraftStatus::Rejected
            };
            sr.decided_by = Some(document.created_by);
            sr.decided_at = Some(now);
            sr.decision_reason = (!matches).then(|| rejected_reason.clone());
        }
        // MOD-136 M2 S5, D6 (review F1 1): a still-pending requirement draft of an amend proposal
        // this close rejects is rejected with it, by the closer, as
        // [`State::reject_requirement_draft`] marks one (the status, the decider, the time and
        // the reason); an accepted or already rejected draft keeps its own decision. Decided
        // before the proposals, which read the drafts' statuses: a pending draft is never accepted.
        let abandoned: Vec<_> = self
            .citation_proposals
            .values()
            .filter(|row| {
                row.item_id == item
                    && row.status == DraftStatus::Pending
                    && row.action == CitationAction::Amend
            })
            .filter_map(|row| row.requirement_draft.map(|draft| draft.id))
            .collect();
        for id in abandoned {
            if let Some(draft) = self
                .requirement_drafts
                .get_mut(&id)
                .filter(|draft| draft.status == DraftStatus::Pending)
            {
                draft.status = DraftStatus::Rejected;
                draft.decided_by = Some(document.created_by);
                draft.decided_at = Some(now);
                draft.reason = Some(rejected_reason.clone());
            }
        }
        // MOD-136 M2 S5, D6: settle every pending citation proposal of `item` the same way, by
        // the closer: a `reconfirm` is accepted when this close re-stamps its citation at the
        // version the proposal read (review F1 2: a re-confirm of another version, the
        // requirement having moved on, decides it `rejected`), an `amend` when its requirement
        // draft is accepted; the rest are rejected.
        let drafts = &self.requirement_drafts;
        for proposal in self
            .citation_proposals
            .values_mut()
            .filter(|row| row.item_id == item && row.status == DraftStatus::Pending)
        {
            let accepted = match proposal.action {
                CitationAction::Reconfirm => accept.reconfirm.iter().any(|row| {
                    row.requirement == proposal.requirement_id
                        && row.kind == proposal.kind
                        && row.version == proposal.version_seen
                }),
                CitationAction::Amend => proposal
                    .requirement_draft
                    .and_then(|draft| drafts.get(&draft.id))
                    .is_some_and(|draft| draft.status == DraftStatus::Accepted),
            };
            proposal.status = if accepted {
                DraftStatus::Accepted
            } else {
                DraftStatus::Rejected
            };
            proposal.decided_by = Some(document.created_by);
            proposal.decided_at = Some(now);
        }
        Ok(document)
    }

    /// MOD-135 S8: one accepted re-confirmation, decided before any write, as
    /// [`State::reconfirm`] decides it (live citation, then withdrawn), then the stale check:
    /// the requirement's current version must be the one the person saw.
    pub(super) fn check_accepted_reconfirm(
        &self,
        item: ItemId,
        accepted: &AcceptedReconfirm,
    ) -> Result<()> {
        let AcceptedReconfirm {
            requirement,
            kind,
            version,
        } = *accepted;
        if !self.item_requirements.iter().any(|row| {
            row.item_id == item
                && row.requirement_id == requirement
                && row.kind == kind
                && row.deleted_at.is_none()
        }) {
            return Err(StoreError::NotFound {
                entity: "item_requirement",
                id: citation_key(item, requirement, kind),
            });
        }
        // A live citation's requirement exists (`ON DELETE CASCADE`).
        let Some(head) = self.requirements.get(&requirement) else {
            return Ok(());
        };
        if head.state == RequirementState::Withdrawn
            && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
        {
            return Err(StoreError::Constraint(withdrawn_requirement_cited(
                &head.key, kind,
            )));
        }
        if head.version != version {
            return Err(StoreError::Constraint(reconfirm_saw_another_version(
                &head.key,
                kind,
                version,
                head.version,
            )));
        }
        Ok(())
    }

    /// MOD-135 S5: the facts [`CloseOutChecklist::assemble`] derives the checklist from.
    pub(super) fn close_out_facts(&self, item: ItemId) -> Result<CloseOutFacts> {
        let item = self.require_item(item)?.clone();
        let runs: Vec<Run> = self
            .runs
            .values()
            .filter(|run| run.item_id == Some(item.id))
            .cloned()
            .collect();
        let records = runs
            .iter()
            .flat_map(|run| {
                self.integrations
                    .range((run.id, RepoId(Uuid::nil()))..=(run.id, RepoId(Uuid::max())))
                    .filter_map(|(_, record)| {
                        let repo = self.repos.get(&record.row.repo_id)?;
                        Some(CloseOutRecord {
                            record: record.row.clone(),
                            repo_name: repo.name.clone(),
                            run_queued_at: run.queued_at,
                        })
                    })
            })
            .collect();
        let children = self
            .links
            .iter()
            .filter(|row| {
                row.deleted_at.is_none()
                    && row.kind == LinkKind::Parent
                    && row.to_item_id == item.id
            })
            .filter_map(|row| {
                let child = self.items.get(&row.from_item_id)?;
                Some(OpenChild {
                    item: child.id,
                    project_id: child.project_id,
                    key: child.key.clone(),
                    status: child.status,
                })
            })
            .collect();
        Ok(CloseOutFacts {
            citations: self.item_citations(item.id),
            item,
            runs,
            records,
            children,
        })
    }

    /// MOD-150 M2 D2: close-out's link rule, decided before any write. Answers the link a named
    /// item makes (`item -duplicates-> named`, `named -supersedes-> item`), or `None` when no
    /// name was given and the live link the resolution needs is there.
    pub(super) fn close_out_link(
        &self,
        item: ItemId,
        project: ProjectId,
        resolution: Resolution,
        names: Option<ItemId>,
    ) -> Result<Option<(ItemId, ItemId, LinkKind)>> {
        let kind = match resolution {
            Resolution::Duplicate => LinkKind::Duplicates,
            Resolution::Superseded => LinkKind::Supersedes,
            _ => {
                return match names {
                    Some(_) => Err(StoreError::Constraint(close_out_names_no_link(resolution))),
                    None => Ok(None),
                };
            }
        };
        let Some(named) = names else {
            let live = self.links.iter().any(|row| {
                row.deleted_at.is_none()
                    && row.kind == kind
                    && if kind == LinkKind::Duplicates {
                        row.from_item_id == item
                    } else {
                        row.to_item_id == item
                    }
            });
            return if live {
                Ok(None)
            } else {
                Err(StoreError::Constraint(close_out_needs_a_link(
                    item, resolution,
                )))
            };
        };
        if named == item {
            return Err(StoreError::Constraint(self_link(item)));
        }
        let target = self.require_item(named)?.project_id;
        if !self.link_reaches(project, target) {
            return Err(StoreError::Constraint(link_outside_reach(named)));
        }
        if kind == LinkKind::Supersedes {
            // Multi-valued: a live `supersedes` from another item refuses nothing.
            return Ok(Some((named, item, kind)));
        }
        if let Some(current) = self.live_other(item, kind, named) {
            return Err(StoreError::Constraint(second_canonical(item, current)));
        }
        Ok(Some((item, named, kind)))
    }

    /// MOD-11 D13, B-6's upsert on `(from, to, kind)`: a new row is live and `proposer`'s, a
    /// tombstone revives as `proposer`'s, and a live row keeps its proposer (only `updated_at`
    /// moves, as Postgres's trigger moves it). `None` is a person (MOD-150 M2 D3).
    pub(super) fn upsert_link(
        &mut self,
        from: ItemId,
        to: ItemId,
        kind: LinkKind,
        proposer: Option<StepId>,
        now: DateTime<Utc>,
    ) -> ItemLink {
        let at = self
            .links
            .iter()
            .position(|row| row.from_item_id == from && row.to_item_id == to && row.kind == kind);
        let Some(at) = at else {
            let row = ItemLink {
                from_item_id: from,
                to_item_id: to,
                kind,
                proposed_by_step_id: proposer,
                created_at: now,
                updated_at: now,
                deleted_at: None,
            };
            self.links.push(row.clone());
            return row;
        };
        let row = &mut self.links[at];
        if row.deleted_at.is_some() {
            row.proposed_by_step_id = proposer;
            row.deleted_at = None;
        }
        row.updated_at = now;
        row.clone()
    }

    /// ANA-2 invariant 7's refusal note; every foreign key is checked before the insert.
    pub(super) fn add_note(&mut self, note: NewNote) -> Result<Note> {
        if self.notes.iter().any(|row| row.id == note.id) {
            return Err(StoreError::Constraint(already_exists("item_note", note.id)));
        }
        if !self.items.contains_key(&note.item_id) {
            return Err(StoreError::Constraint(references_no_row(
                "item_note.item_id",
                note.item_id,
                "item",
            )));
        }
        self.require_user(note.created_by, "item_note.created_by")?;
        if let Some(box_id) = note.box_id
            && !self.boxes.contains_key(&box_id)
        {
            return Err(StoreError::Constraint(references_no_row(
                "item_note.box_id",
                box_id,
                "box",
            )));
        }
        if let Some(step) = note.via_step_id
            && !self.steps.contains_key(&step)
        {
            return Err(StoreError::Constraint(references_no_row(
                "item_note.via_step_id",
                step,
                "run_step",
            )));
        }
        let row = Note {
            id: note.id,
            item_id: note.item_id,
            body: note.body,
            created_by: note.created_by,
            box_id: note.box_id,
            via_step_id: note.via_step_id,
            created_at: note.created_at,
        };
        self.notes.push(row.clone());
        Ok(row)
    }

    /// MOD-11 F-21: `step` exists and its run carries `fence`'s lease (`NotFound`, then
    /// `Fenced`: Postgres's `step_scope` order); answers the run's id, item and project.
    pub(super) fn step_scope(
        &self,
        step: StepId,
        fence: StepFence,
    ) -> Result<(RunId, Option<ItemId>, ProjectId)> {
        let row = self.require_step(step)?;
        Self::fence_holds(&self.lease_owners, row, fence)?;
        let run = self.require_run(row.run_id)?;
        Ok((run.id, run.item_id, run.project_id))
    }

    /// MOD-11 D13: `step_scope`, then the step's own item, then the step-less write. Every
    /// refusal is decided before [`State::write_document`] writes.
    pub(super) fn write_step_document(
        &mut self,
        fence: StepFence,
        new: NewDocument,
    ) -> Result<Document> {
        let Some(step) = new.produced_by_step_id else {
            return Err(StoreError::Constraint(document_needs_a_step()));
        };
        if let Some(refusal) = step_document_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let (_, item, _) = self.step_scope(step, fence)?;
        if item != Some(new.item_id) {
            return Err(StoreError::Constraint(step_writes_own_item(
                step,
                new.item_id,
            )));
        }
        self.write_document(new)
    }

    /// MOD-11 D13: [`State::write_step_document`]'s refusals for a note.
    pub(super) fn add_step_note(&mut self, fence: StepFence, note: NewNote) -> Result<Note> {
        let Some(step) = note.via_step_id else {
            return Err(StoreError::Constraint(note_needs_a_step()));
        };
        if let Some(refusal) = step_note_refusal(&note) {
            return Err(StoreError::Constraint(refusal));
        }
        let (_, item, _) = self.step_scope(step, fence)?;
        if item != Some(note.item_id) {
            return Err(StoreError::Constraint(step_writes_own_item(
                step,
                note.item_id,
            )));
        }
        self.add_note(note)
    }

    /// `step_graph_id` of the item, else its kind's default (ANA-2 §8's `resolve_graph`), with
    /// its phases, candidates, parts and edges read under one lock (MOD-138 D10).
    pub(super) fn resolve_graph(&self, item: ItemId) -> Option<ResolvedGraph> {
        let row = self.items.get(&item)?;
        let graph_id = row.step_graph_id.or_else(|| {
            self.kinds
                .get(&row.kind_id)
                .map(|kind| kind.default_graph_id)
        })?;
        self.resolve_graph_by_id(graph_id)
    }

    /// MOD-143 S8: one graph by id with its phases, candidates, parts and edges, under one lock:
    /// [`Self::resolve_graph`]'s body after its graph-id lookup. `None` when the graph is gone.
    pub(super) fn resolve_graph_by_id(&self, graph_id: StepGraphId) -> Option<ResolvedGraph> {
        let graph = self.graphs.get(&graph_id)?.clone();
        let mut phases: Vec<&StepGraphPhase> = self
            .phases
            .iter()
            .filter(|phase| phase.graph_id == graph_id)
            .collect();
        phases.sort_by_key(|phase| phase.position);
        Some(ResolvedGraph {
            graph,
            phases: phases
                .into_iter()
                .map(|phase| ResolvedPhase {
                    phase: phase.clone(),
                    agents: self.phase_agents_of(phase.id),
                    // MOD-26 D6: the row the binding names; `require_persona` keeps it present.
                    persona: phase
                        .persona_id
                        .and_then(|id| self.personas.get(&id).cloned()),
                    // MOD-138 D10: the node's default parts, under the same lock.
                    parts: self.phase_parts_of(phase.id),
                })
                .collect(),
            edges: self.graph_edge_rows(graph_id),
        })
    }
}
