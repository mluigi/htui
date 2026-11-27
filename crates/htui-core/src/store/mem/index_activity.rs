//! `State`'s index feed, indexer lease, activity and worker logs.

use super::*;

impl State {
    /// [`MemStore::index_changes`]'s body: the six arms of `PgStore`'s `UNION`.
    pub(super) fn index_changes(
        &self,
        asked: &HashSet<ProjectId>,
        since: DateTime<Utc>,
    ) -> IndexChanges {
        let mut changes = IndexChanges::default();
        let projects = &mut changes.projects;
        for item in self.items.values() {
            if asked.contains(&item.project_id) && item.updated_at > since {
                projects
                    .entry(item.project_id)
                    .or_default()
                    .items
                    .insert(item.id);
            }
        }
        for document in &self.documents {
            if document.created_at <= since {
                continue;
            }
            if let Some(item) = self.items.get(&document.item_id)
                && asked.contains(&item.project_id)
            {
                projects
                    .entry(item.project_id)
                    .or_default()
                    .items
                    .insert(item.id);
            }
        }
        for requirement in self.requirements.values() {
            if asked.contains(&requirement.project_id) && requirement.updated_at > since {
                projects
                    .entry(requirement.project_id)
                    .or_default()
                    .requirements
                    .insert(requirement.id);
            }
        }
        for document in &self.owner_documents {
            if asked.contains(&document.project_id) && document.created_at > since {
                projects
                    .entry(document.project_id)
                    .or_default()
                    .owner_documents
                    .insert(document.id);
            }
        }
        // MOD-112 M3 plan D8's fifth arm: an item that gained a note, under its current project.
        for note in &self.notes {
            if note.created_at <= since {
                continue;
            }
            if let Some(item) = self.items.get(&note.item_id)
                && asked.contains(&item.project_id)
            {
                projects
                    .entry(item.project_id)
                    .or_default()
                    .noted_items
                    .insert(item.id);
            }
        }
        // MOD-167 M1's sixth arm: a memory entry written after `since`, in any state.
        for entry in self.memory_entries.values() {
            if asked.contains(&entry.project_id) && entry.updated_at > since {
                projects
                    .entry(entry.project_id)
                    .or_default()
                    .memory_entries
                    .insert(entry.id);
            }
        }
        changes
    }

    /// [`MemStore::index_notes`]'s body: the notes of `project`'s items, `(created_at, id)`
    /// ascending, as `PgStore` orders them.
    pub(super) fn index_notes(&self, project: ProjectId) -> Vec<Note> {
        let mut notes: Vec<Note> = self
            .notes
            .iter()
            .filter(|note| {
                self.items
                    .get(&note.item_id)
                    .is_some_and(|item| item.project_id == project)
            })
            .cloned()
            .collect();
        notes.sort_by_key(|note| (note.created_at, note.id));
        notes
    }

    /// The steps of the item runs of `asked` (MOD-112 M3 plan D6): every run with an item,
    /// whatever its status or kind, and each of its steps with that run.
    pub(super) fn item_run_steps<'a>(
        &'a self,
        asked: &'a HashSet<ProjectId>,
    ) -> impl Iterator<Item = (&'a Run, ItemId, &'a RunStep)> + 'a {
        self.runs
            .values()
            .filter(|run| asked.contains(&run.project_id))
            .filter_map(|run| run.item_id.map(|item| (run, item)))
            .flat_map(|(run, item)| {
                self.steps
                    .values()
                    .filter(move |step| step.run_id == run.id)
                    .map(move |step| (run, item, step))
            })
    }

    /// Each step's last `seq` over every kind, for the steps that have events.
    pub(super) fn event_heads(&self) -> HashMap<StepId, i32> {
        let mut heads: HashMap<StepId, i32> = HashMap::new();
        for event in &self.events {
            heads
                .entry(event.run_step_id)
                .and_modify(|head| *head = (*head).max(event.seq))
                .or_insert(event.seq);
        }
        heads
    }

    /// [`MemStore::index_transcript_heads`]'s body.
    pub(super) fn index_transcript_heads(
        &self,
        asked: &HashSet<ProjectId>,
    ) -> BTreeMap<StepId, i32> {
        let heads = self.event_heads();
        self.item_run_steps(asked)
            .filter_map(|(_, _, step)| heads.get(&step.id).map(|head| (step.id, *head)))
            .collect()
    }

    /// [`MemStore::index_transcripts`]'s body: the steps past `after`, in `StepId` order, each
    /// with its transcript keys past its cursor, `seq` ascending.
    pub(super) fn index_transcripts(
        &self,
        asked: &HashSet<ProjectId>,
        after: &BTreeMap<StepId, i32>,
    ) -> Vec<StepTranscript> {
        let heads = self.event_heads();
        let mut listed: BTreeMap<StepId, StepTranscript> = BTreeMap::new();
        for (run, item, step) in self.item_run_steps(asked) {
            let Some(&head) = heads.get(&step.id) else {
                continue;
            };
            let seen = after.get(&step.id).copied().unwrap_or(-1);
            if head <= seen {
                continue;
            }
            let mut events: Vec<TranscriptKey> = self
                .events
                .iter()
                .filter(|event| {
                    event.run_step_id == step.id && event.seq > seen && event.kind.is_transcript()
                })
                .map(|event| TranscriptKey {
                    seq: event.seq,
                    turn: event.turn,
                    kind: event.kind,
                })
                .collect();
            events.sort_by_key(|key| key.seq);
            listed.insert(
                step.id,
                StepTranscript {
                    project_id: run.project_id,
                    item_id: item,
                    run_id: run.id,
                    step_id: step.id,
                    phase: step.phase_name.clone(),
                    head,
                    events,
                },
            );
        }
        listed.into_values().collect()
    }

    /// [`MemStore::index_events`]'s body: the named rows, `(step, seq)` ascending, `raw` left
    /// out; a key with no row is skipped.
    pub(super) fn index_events(&self, keys: &[(StepId, i32)]) -> Vec<SessionEvent> {
        let wanted: HashSet<(StepId, i32)> = keys.iter().copied().collect();
        let mut events: Vec<SessionEvent> = self
            .events
            .iter()
            .filter(|event| wanted.contains(&(event.run_step_id, event.seq)))
            .map(|event| SessionEvent {
                raw: None,
                ..event.clone()
            })
            .collect();
        events.sort_by_key(|event| (event.run_step_id, event.seq));
        events
    }
}

impl State {
    /// [`MemStore::take_indexer_lease`]'s body: takes a free, expired or `owner`'s own lease,
    /// creating the row on the first take; otherwise answers the live holder and writes nothing.
    pub(super) fn take_indexer_lease(
        &mut self,
        collection: &IndexedCollection,
        box_id: BoxId,
        owner: Uuid,
        expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> LeaseTake {
        let name = collection.name();
        let answer = match self.indexer_leases.get(&name) {
            Some(row) if row.owner == Some(owner) => LeaseTake::Ours,
            Some(row) if row.live(now) => {
                return LeaseTake::Held(self.indexer_lease_of(&name, row, now));
            }
            _ => LeaseTake::Taken,
        };
        // A pending pass request outlives the take (MOD-159 M3 plan D2), as `PgStore`'s upsert
        // leaves `pass_requested_at` alone.
        let pass_requested_at = self
            .indexer_leases
            .get(&name)
            .and_then(|row| row.pass_requested_at);
        self.indexer_leases.insert(
            name,
            MemIndexerLease {
                owner: Some(owner),
                box_id: Some(box_id),
                expires_at: Some(expires_at),
                pass_requested_at,
            },
        );
        answer
    }

    /// One `indexer_lease` row as people see it at `now`: `box_name` is the hostname of the box
    /// row `lease_box_id` names, when there is one (`PgStore`'s `LEFT JOIN box`).
    pub(super) fn indexer_lease_view(
        &self,
        name: &str,
        now: DateTime<Utc>,
    ) -> Option<IndexerLease> {
        let row = self.indexer_leases.get(name)?;
        Some(self.indexer_lease_of(name, row, now))
    }

    /// [`State::indexer_lease_view`] of a row already in hand.
    pub(super) fn indexer_lease_of(
        &self,
        name: &str,
        row: &MemIndexerLease,
        now: DateTime<Utc>,
    ) -> IndexerLease {
        IndexerLease {
            collection: name.to_owned(),
            box_id: row.box_id,
            box_name: row
                .box_id
                .and_then(|id| self.boxes.get(&id))
                .map(|found| found.hostname.clone()),
            expires_at: row.expires_at,
            live: row.live(now),
        }
    }
}

impl State {
    /// The statuses [`State::record_activity`] compares against after the write.
    pub(super) fn status_snapshot(&self) -> StatusSnapshot {
        let mut runs = HashMap::with_capacity(self.runs.len());
        runs.extend(self.runs.values().map(|row| (row.id, row.status)));
        let mut steps = HashMap::with_capacity(self.steps.len());
        steps.extend(self.steps.values().map(|row| (row.id, row.status)));
        let mut items = HashMap::with_capacity(self.items.len());
        items.extend(self.items.values().map(|row| (row.id, row.status)));
        let mut permissions = HashSet::with_capacity(self.permissions.len());
        permissions.extend(self.permissions.keys().copied());
        StatusSnapshot {
            runs,
            steps,
            items,
            permissions,
        }
    }

    /// MOD-122 M3 plan D2, D3 (blueprint F5): the events one write owes, appended under its lock
    /// with `now` as their `at`. The `MemStore` half of Postgres's deferred triggers, with the
    /// same "final state of the write" semantics.
    ///
    /// A row whose status changed passes plan D2's filter (`run_step`: `awaiting_approval`,
    /// `failed`; `run`: `awaiting_approval`, `failed`, `running`, `done`; `item`: `blocked`), then
    /// D3's table. A row that appeared during the write is an event source only for permissions
    /// (a new `pending` request), as only `step_permission` carries an insert trigger; a removed
    /// row writes nothing (plan D7's deletes are [`State::remove_project`]'s). Each event belongs
    /// to its row's user (`run.started_by`, `item.created_by`, plan D5), so nothing here reads
    /// [`MemStore::this_user`], which takes the read lock this write holds.
    ///
    /// Accepted divergence: a row that moves B → C → B inside one Postgres transaction writes an
    /// event there, while this diff sees B → B and writes none. No store method does that today;
    /// a conformance case that finds such a write is a finding to flag, not to paper over.
    pub(super) fn record_activity(&mut self, before: &StatusSnapshot, now: DateTime<Utc>) {
        let mut owed: Vec<(UserId, ActivityEvent)> = Vec::new();

        let mut steps: Vec<&RunStep> = self
            .steps
            .values()
            .filter(|row| {
                matches!(
                    row.status,
                    StepStatus::AwaitingApproval | StepStatus::Failed
                ) && before
                    .steps
                    .get(&row.id)
                    .is_some_and(|old| *old != row.status)
            })
            .collect();
        steps.sort_by_key(|row| row.id);
        for step in steps {
            let Some(run) = self.runs.get(&step.run_id) else {
                continue;
            };
            let kind = if step.status == StepStatus::Failed {
                ActivityKind::StepFailed
            } else {
                ActivityKind::Gate
            };
            owed.push((
                run.started_by,
                self.activity_event(
                    kind,
                    Some(run),
                    None,
                    Some(step),
                    None,
                    step.gate_note.as_deref(),
                ),
            ));
        }

        let mut runs: Vec<(&Run, RunStatus)> = self
            .runs
            .values()
            .filter_map(|row| {
                let old = *before.runs.get(&row.id)?;
                (old != row.status).then_some((row, old))
            })
            .collect();
        runs.sort_by_key(|(row, _)| row.id);
        for (run, old) in runs {
            if let Some(event) = self.run_activity(run, old) {
                owed.push((run.started_by, event));
            }
        }

        let mut items: Vec<&Item> = self
            .items
            .values()
            .filter(|row| {
                row.status == Status::Blocked
                    && before
                        .items
                        .get(&row.id)
                        .is_some_and(|old| *old != row.status)
            })
            .collect();
        items.sort_by_key(|row| row.id);
        for item in items {
            let run = self
                .runs
                .values()
                .filter(|row| row.item_id == Some(item.id) && row.status.is_active())
                .max_by_key(|row| (row.queued_at, row.id));
            owed.push((
                item.created_by,
                self.activity_event(ActivityKind::Unblock, run, Some(item), None, None, None),
            ));
        }

        for permission in self.permissions.values().map(|p| &p.row).filter(|row| {
            row.status == PermissionStatus::Pending && !before.permissions.contains(&row.id)
        }) {
            let Some(run) = self.runs.get(&permission.run_id) else {
                continue;
            };
            owed.push((
                run.started_by,
                self.activity_event(
                    ActivityKind::Permission,
                    Some(run),
                    None,
                    self.steps.get(&permission.run_step_id),
                    Some(permission.id),
                    permission.summary.as_deref(),
                ),
            ));
        }

        for (user_id, mut event) in owed {
            self.activity_last_id += 1;
            event.id = self.activity_last_id;
            event.at = now;
            self.activity.push(ActivityRow { user_id, event });
        }
    }

    /// Plan D3's run rows: the event `run`'s move from `old` writes, if any.
    pub(super) fn run_activity(&self, run: &Run, old: RunStatus) -> Option<ActivityEvent> {
        let graph = run.kind == RunKind::Graph;
        let of_run = || self.steps.values().filter(|row| row.run_id == run.id);
        match run.status {
            RunStatus::AwaitingApproval => {
                if of_run().any(|row| row.status == StepStatus::AwaitingApproval) {
                    return None;
                }
                let steps: Vec<RunStep> = of_run().cloned().collect();
                let (kind, step) = park_kind(&steps);
                let step = step.and_then(|id| self.steps.get(&id));
                let text = step
                    .filter(|_| kind == ActivityKind::JudgeFailed)
                    .and_then(|row| row.gate_note.as_deref());
                Some(self.activity_event(kind, Some(run), None, step, None, text))
            }
            RunStatus::Failed => {
                let newest = of_run().max_by_key(|row| (row.updated_at, row.id));
                Some(self.activity_event(
                    ActivityKind::RunFailed,
                    Some(run),
                    None,
                    newest,
                    None,
                    run.failure.as_deref(),
                ))
            }
            RunStatus::Running if graph && old == RunStatus::Queued => Some(self.activity_event(
                ActivityKind::RunStarted,
                Some(run),
                None,
                None,
                None,
                None,
            )),
            RunStatus::Done if graph => {
                let open = run
                    .item_id
                    .and_then(|item| self.items.get(&item))
                    .is_some_and(|item| item.status != Status::Closed);
                let kind = if open {
                    ActivityKind::CloseOut
                } else {
                    ActivityKind::RunFinished
                };
                Some(self.activity_event(kind, Some(run), None, None, None, None))
            }
            _ => None,
        }
    }

    /// One event of `kind` over its rows, with plan D5's workspace and the copies plan D7 keeps.
    /// `item` defaults to the run's; `id` and `at` are the caller's to stamp.
    pub(super) fn activity_event(
        &self,
        kind: ActivityKind,
        run: Option<&Run>,
        item: Option<&Item>,
        step: Option<&RunStep>,
        permission: Option<PermissionId>,
        text: Option<&str>,
    ) -> ActivityEvent {
        let item = item.or_else(|| {
            run.and_then(|row| row.item_id)
                .and_then(|id| self.items.get(&id))
        });
        let project = run
            .map(|row| row.project_id)
            .or_else(|| item.map(|row| row.project_id));
        ActivityEvent {
            id: 0,
            at: DateTime::<Utc>::MIN_UTC,
            kind,
            workspace: self.activity_workspace(run, project),
            project,
            project_slug: project
                .and_then(|id| self.projects.get(&id))
                .map(|row| row.slug.clone())
                .unwrap_or_default(),
            item: item.map(|row| row.id),
            item_key: item.map(|row| row.key.clone()),
            run: run.map(|row| row.id),
            chat: run.is_some_and(|row| row.kind != RunKind::Graph),
            step: step.map(|row| row.id),
            step_name: step.map(|row| row.phase_name.clone()),
            permission,
            text: text.map(activity_text).unwrap_or_default(),
        }
    }

    /// Plan D5: the run's workspace, else the project's own scope workspace, else the only
    /// workspace the project sits in, else `None`.
    pub(super) fn activity_workspace(
        &self,
        run: Option<&Run>,
        project: Option<ProjectId>,
    ) -> Option<WorkspaceId> {
        if let Some(workspace) = run.and_then(|row| row.workspace_id) {
            return Some(workspace);
        }
        let project = project?;
        if let Some(workspace) = self
            .projects
            .get(&project)
            .and_then(|row| row.owner_workspace_id)
        {
            return Some(workspace);
        }
        let mut links = self
            .workspace_projects
            .iter()
            .filter(|row| row.project_id == project);
        match (links.next(), links.next()) {
            (Some(only), None) => Some(only.workspace_id),
            _ => None,
        }
    }

    /// The row a needs-you event waits on (plan D4): its step, run, item or request, by kind.
    /// `None` for a failure or a plain event, and for a reference its delete cleared.
    pub(super) fn activity_subject(event: &ActivityEvent) -> Option<Uuid> {
        match event.kind {
            ActivityKind::Gate => event.step.map(|id| id.as_uuid()),
            ActivityKind::JudgeFailed | ActivityKind::Selection | ActivityKind::Interrupted => {
                event.run.map(|id| id.as_uuid())
            }
            ActivityKind::Unblock => event.item.map(|id| id.as_uuid()),
            ActivityKind::Permission => event.permission.map(|id| id.as_uuid()),
            ActivityKind::StepFailed
            | ActivityKind::RunFailed
            | ActivityKind::RunStarted
            | ActivityKind::RunFinished
            | ActivityKind::CloseOut => None,
        }
    }

    /// Plan D4: whether `event`'s subject still waits, read from its current state.
    pub(super) fn still_waiting(&self, event: &ActivityEvent) -> bool {
        match event.kind {
            ActivityKind::Gate => event
                .step
                .and_then(|id| self.steps.get(&id))
                .is_some_and(|row| row.status == StepStatus::AwaitingApproval),
            ActivityKind::JudgeFailed | ActivityKind::Selection | ActivityKind::Interrupted => {
                event.run.is_some_and(|id| {
                    self.runs
                        .get(&id)
                        .is_some_and(|row| row.status == RunStatus::AwaitingApproval)
                        && !self.steps.values().any(|row| {
                            row.run_id == id && row.status == StepStatus::AwaitingApproval
                        })
                })
            }
            ActivityKind::Unblock => event
                .item
                .and_then(|id| self.items.get(&id))
                .is_some_and(|row| row.status == Status::Blocked),
            ActivityKind::Permission => event
                .permission
                .and_then(|id| self.permissions.get(&id))
                .is_some_and(|p| p.row.status == PermissionStatus::Pending),
            ActivityKind::StepFailed
            | ActivityKind::RunFailed
            | ActivityKind::RunStarted
            | ActivityKind::RunFinished
            | ActivityKind::CloseOut => false,
        }
    }

    /// [`MemStore::activity`]'s body: `user`'s rows only, none for no user; the pins are the
    /// newest needs-you event per subject whose subject still waits, newest first.
    pub(super) fn activity(
        &self,
        user: Option<UserId>,
        after: Option<i64>,
        limit: u32,
    ) -> ActivityPage {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let mine = || {
            self.activity
                .iter()
                .filter(move |row| Some(row.user_id) == user)
                .map(|row| &row.event)
        };
        let events = if let Some(after) = after {
            mine()
                .filter(|event| event.id > after)
                .take(limit)
                .cloned()
                .collect()
        } else {
            let mut newest: Vec<ActivityEvent> = mine().rev().take(limit).cloned().collect();
            newest.reverse();
            newest
        };
        let mut newest_per_subject: HashMap<Uuid, &ActivityEvent> = HashMap::new();
        for event in mine().filter(|event| event.kind.class() == ActivityClass::NeedsYou) {
            if let Some(subject) = Self::activity_subject(event) {
                newest_per_subject.insert(subject, event);
            }
        }
        let mut pinned: Vec<ActivityEvent> = newest_per_subject
            .into_values()
            .filter(|event| self.still_waiting(event))
            .cloned()
            .collect();
        pinned.sort_by_key(|event| std::cmp::Reverse(event.id));
        pinned.truncate(usize::try_from(PINNED_LIMIT).unwrap_or(usize::MAX));
        ActivityPage { events, pinned }
    }

    /// [`MemStore::prune_activity`]'s body: the age cut, then each user's newest
    /// `per_user_cap` kept.
    pub(super) fn prune_activity(&mut self, older_than: DateTime<Utc>, per_user_cap: u32) -> u64 {
        let before = self.activity.len();
        self.activity.retain(|row| row.event.at >= older_than);
        let cap = usize::try_from(per_user_cap).unwrap_or(usize::MAX);
        let mut seen: HashMap<UserId, usize> = HashMap::new();
        let mut keep = vec![true; self.activity.len()];
        for (index, row) in self.activity.iter().enumerate().rev() {
            let count = seen.entry(row.user_id).or_default();
            *count += 1;
            keep[index] = *count <= cap;
        }
        let mut keep = keep.into_iter();
        self.activity.retain(|_| keep.next().unwrap_or(true));
        u64::try_from(before - self.activity.len()).unwrap_or(u64::MAX)
    }

    /// [`MemStore::push_activity`]'s body: the next id and `now`, on `user`.
    #[cfg(feature = "test-support")]
    pub(super) fn push_activity(
        &mut self,
        user_id: UserId,
        mut event: ActivityEvent,
        now: DateTime<Utc>,
    ) -> i64 {
        self.activity_last_id += 1;
        event.id = self.activity_last_id;
        event.at = now;
        self.activity.push(ActivityRow { user_id, event });
        self.activity_last_id
    }

    /// Plan D7's `MemStore` half (blueprint F5), beside the other cascades of a project delete:
    /// a non-failure event of a gone item or run goes (Postgres's `BEFORE DELETE` triggers), and
    /// a survivor loses every reference whose row went (`ON DELETE SET NULL`), keeping its copies.
    pub(super) fn remove_project_activity(&mut self, id: ProjectId, gone: &ProjectReach) {
        self.activity.retain(|row| {
            row.event.kind.class() == ActivityClass::Failure
                || !(row
                    .event
                    .item
                    .is_some_and(|item| gone.items.contains(&item))
                    || row.event.run.is_some_and(|run| gone.runs.contains(&run)))
        });
        let permissions = &self.permissions;
        for event in self.activity.iter_mut().map(|row| &mut row.event) {
            if event.item.is_some_and(|item| gone.items.contains(&item)) {
                event.item = None;
            }
            if event.run.is_some_and(|run| gone.runs.contains(&run)) {
                event.run = None;
            }
            if event.step.is_some_and(|step| gone.steps.contains(&step)) {
                event.step = None;
            }
            if event
                .permission
                .is_some_and(|permission| !permissions.contains_key(&permission))
            {
                event.permission = None;
            }
            if event.project == Some(id) {
                event.project = None;
            }
        }
    }
}

impl State {
    /// [`MemStore::append_worker_logs`]'s body: `NotFound` for a box that is not `user`'s, else
    /// every line, in order, under rising ids.
    pub(super) fn append_worker_logs(
        &mut self,
        user: Option<UserId>,
        box_id: BoxId,
        lines: &[NewWorkerLog],
        now: DateTime<Utc>,
    ) -> Result<u64> {
        let Some(row) = self
            .boxes
            .get(&box_id)
            .filter(|row| Some(row.user_id) == user)
        else {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        };
        let (user_id, box_name) = (row.user_id, row.hostname.clone());
        for line in lines {
            self.worker_log_last_id += 1;
            self.worker_logs.push(WorkerLogRow {
                user_id,
                line: WorkerLogLine {
                    id: self.worker_log_last_id,
                    box_id: Some(box_id),
                    box_name: box_name.clone(),
                    logged_at: line.logged_at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
                    received_at: now,
                    level: line.level,
                    target: line.stored_target().into_owned(),
                    text: line.stored_text().into_owned(),
                },
            });
        }
        Ok(u64::try_from(lines.len()).unwrap_or(u64::MAX))
    }

    /// [`MemStore::worker_logs`]'s body: `user`'s rows only, none for no user.
    pub(super) fn worker_logs(
        &self,
        user: Option<UserId>,
        after: Option<i64>,
        limit: u32,
    ) -> Vec<WorkerLogLine> {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let mine = self
            .worker_logs
            .iter()
            .filter(|row| Some(row.user_id) == user)
            .map(|row| &row.line);
        if let Some(after) = after {
            return mine
                .filter(|line| line.id > after)
                .take(limit)
                .cloned()
                .collect();
        }
        let mut newest: Vec<WorkerLogLine> = mine.rev().take(limit).cloned().collect();
        newest.reverse();
        newest
    }

    /// [`MemStore::prune_worker_logs`]'s body: the age cut, then the cap over rows whose box is
    /// still set, newest kept (blueprint F14).
    pub(super) fn prune_worker_logs(&mut self, older_than: DateTime<Utc>, per_box_cap: u32) -> u64 {
        let before = self.worker_logs.len();
        self.worker_logs
            .retain(|row| row.line.received_at >= older_than);
        let cap = usize::try_from(per_box_cap).unwrap_or(usize::MAX);
        let mut seen: HashMap<BoxId, usize> = HashMap::new();
        let mut keep = vec![true; self.worker_logs.len()];
        for (index, row) in self.worker_logs.iter().enumerate().rev() {
            if let Some(box_id) = row.line.box_id {
                let count = seen.entry(box_id).or_default();
                *count += 1;
                keep[index] = *count <= cap;
            }
        }
        let mut keep = keep.into_iter();
        self.worker_logs.retain(|_| keep.next().unwrap_or(true));
        u64::try_from(before - self.worker_logs.len()).unwrap_or(u64::MAX)
    }

    /// [`MemStore::set_box_log_level`]'s body: `false` for a box that is not `user`'s,
    /// `Constraint` for a blob that is not an object, else the one key. `now` stands in for
    /// Postgres's `set_updated_at` trigger; `edit_version` does not move.
    pub(super) fn set_box_log_level(
        &mut self,
        user: Option<UserId>,
        box_id: BoxId,
        level: Option<LogShipLevel>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let Some(row) = self
            .boxes
            .get_mut(&box_id)
            .filter(|row| Some(row.user_id) == user)
        else {
            return Ok(false);
        };
        let Some(settings) = row.settings.as_object_mut() else {
            return Err(StoreError::Constraint(
                BOX_SETTINGS_NOT_AN_OBJECT.to_owned(),
            ));
        };
        match level {
            Some(level) => {
                settings.insert(
                    LogShipLevel::KEY.to_owned(),
                    Value::String(level.as_str().to_owned()),
                );
            }
            None => {
                settings.remove(LogShipLevel::KEY);
            }
        }
        row.updated_at = now;
        Ok(true)
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;

    /// MOD-136 S6: an event's `chat` flag means "an item-less conversation": a chat's and a
    /// coordinator turn's runs set it, a graph run's does not, so the feed replays a coordinator
    /// turn's step rather than marking it deleted (the Pg function `activity_event_write` agrees).
    #[test]
    fn a_coordinator_runs_event_reads_as_a_conversation() {
        let store = MemStore::demo();
        let flags: Vec<(RunKind, bool)> = store.read(|state| {
            let graph = state
                .runs
                .values()
                .find(|run| run.kind == RunKind::Graph)
                .expect("the fixture holds a graph run");
            RunKind::ALL
                .iter()
                .map(|&kind| {
                    let run = Run {
                        kind,
                        item_id: None,
                        ..graph.clone()
                    };
                    let event = state.activity_event(
                        ActivityKind::StepFailed,
                        Some(&run),
                        None,
                        None,
                        None,
                        None,
                    );
                    assert_eq!(event.run, Some(run.id), "the event names the run");
                    assert_eq!(event.item, None, "an item-less run names no item");
                    (kind, event.chat)
                })
                .collect()
        });
        assert_eq!(
            flags,
            vec![
                (RunKind::Graph, false),
                (RunKind::Chat, true),
                (RunKind::Coordinator, true),
            ]
        );
    }
}
