//! `State`'s permissions, relay view, commands to cancel and follow-ups.

use super::*;

/// MOD-42 (plan D1-D5, D12-D14; blueprint §2.11): the relay's reference semantics. Every time is
/// the handle's clock, passed in as `now` (I-4); every status move is a compare-and-set (I-3).
impl State {
    /// The run's lease owner while its lease is live by `now`: Postgres's
    /// `r.lease_owner = p.owner AND r.lease_expires_at > clock_timestamp()`.
    pub(super) fn live_owner(&self, run: RunId, now: DateTime<Utc>) -> Option<Uuid> {
        let expiry = self.runs.get(&run)?.lease_expires_at?;
        if expiry > now {
            self.lease_owners.get(&run).copied()
        } else {
            None
        }
    }

    /// `answered_by`/`issued_by` and `answered_box`/`issued_box` must name rows (blueprint B-7).
    pub(super) fn require_actor(
        &self,
        user: UserId,
        box_id: BoxId,
        table: &str,
        by: &str,
    ) -> Result<()> {
        self.require_user(user, &format!("{table}.{by}_by"))?;
        if !self.boxes.contains_key(&box_id) {
            return Err(StoreError::Constraint(references_no_row(
                &format!("{table}.{by}_box"),
                box_id,
                "box",
            )));
        }
        Ok(())
    }

    pub(super) fn open_permission(
        &mut self,
        open: OpenPermission,
        now: DateTime<Utc>,
    ) -> Result<PermissionId> {
        let step = self
            .steps
            .get(&open.run_step_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: open.run_step_id.to_string(),
            })?;
        if step.run_id != open.run_id {
            return Err(StoreError::Constraint(format!(
                "step_permission.run_step_id `{}` is not a step of run `{}`",
                open.run_step_id, open.run_id
            )));
        }
        if self.lease_owners.get(&open.run_id) != Some(&open.owner) {
            return Err(StoreError::Fenced {
                step: open.run_step_id,
            });
        }
        if self.permissions.contains_key(&open.id) {
            return Err(StoreError::Constraint(already_exists(
                "step_permission",
                open.id,
            )));
        }
        if self
            .permissions
            .values()
            .any(|p| p.row.session == open.session && p.row.request_id == open.request_id)
        {
            return Err(StoreError::Constraint(format!(
                "step_permission (session, request_id) `({}, {})` already exists",
                open.session, open.request_id
            )));
        }
        // D5: an older session's open rows on the same step go stale.
        for p in self.permissions.values_mut() {
            if p.row.run_step_id == open.run_step_id
                && p.row.session != open.session
                && matches!(
                    p.row.status,
                    PermissionStatus::Pending | PermissionStatus::Answered
                )
            {
                p.row.status = PermissionStatus::Stale;
                p.row.resolved_at = Some(now);
            }
        }
        let id = open.id;
        self.permissions.insert(
            id,
            PermissionRow {
                row: StepPermission {
                    id,
                    run_id: open.run_id,
                    run_step_id: open.run_step_id,
                    session: open.session,
                    request_id: open.request_id,
                    tool_call_id: open.tool_call_id,
                    summary: open.summary,
                    options: open.options,
                    status: PermissionStatus::Pending,
                    option_id: None,
                    answered_by: None,
                    answered_box: None,
                    created_at: now,
                    answered_at: None,
                    resolved_at: None,
                },
                owner: open.owner,
            },
        );
        Ok(id)
    }

    pub(super) fn apply_permission(
        &mut self,
        id: PermissionId,
        owner: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<PermissionChoice>> {
        let leased = |run: RunId| self.lease_owners.get(&run) == Some(&owner);
        let Some(p) = self.permissions.get(&id) else {
            return Err(StoreError::NotFound {
                entity: "step_permission",
                id: id.to_string(),
            });
        };
        if p.row.status != PermissionStatus::Answered || p.owner != owner || !leased(p.row.run_id) {
            return Ok(None);
        }
        let Some(p) = self.permissions.get_mut(&id) else {
            return Ok(None);
        };
        p.row.status = PermissionStatus::Applied;
        p.row.resolved_at = Some(now);
        Ok(p.row
            .option_id
            .clone()
            .map(|option_id| PermissionChoice { option_id }))
    }

    pub(super) fn settle_permissions(
        &mut self,
        session: RelaySessionId,
        to: PermissionStatus,
        now: DateTime<Utc>,
    ) -> Result<u64> {
        if !matches!(to, PermissionStatus::Cancelled | PermissionStatus::Stale) {
            return Err(StoreError::Constraint(format!(
                "step_permission rows settle to `cancelled` or `stale`, not `{to}`"
            )));
        }
        let mut moved = 0;
        for p in self.permissions.values_mut() {
            if p.row.session == session
                && matches!(
                    p.row.status,
                    PermissionStatus::Pending | PermissionStatus::Answered
                )
            {
                p.row.status = to;
                p.row.resolved_at = Some(now);
                moved += 1;
            }
        }
        Ok(moved)
    }

    pub(super) fn answer_permission(
        &mut self,
        id: PermissionId,
        option_id: &str,
        user: UserId,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Result<AnswerOutcome> {
        let Some(p) = self.permissions.get(&id) else {
            return Err(StoreError::NotFound {
                entity: "step_permission",
                id: id.to_string(),
            });
        };
        let (run, owner, status) = (p.row.run_id, p.owner, p.row.status);
        let offered = p.row.options.iter().any(|option| option.id == option_id);
        self.require_actor(user, box_id, "step_permission", "answered")?;
        let refusal = match status {
            PermissionStatus::Pending => None,
            PermissionStatus::Answered => Some(AnswerRefusal::Answered),
            PermissionStatus::Applied => Some(AnswerRefusal::Applied),
            PermissionStatus::Cancelled => Some(AnswerRefusal::Cancelled),
            PermissionStatus::Stale => Some(AnswerRefusal::Stale),
        }
        .or_else(|| (!offered).then_some(AnswerRefusal::NotOffered))
        .or_else(|| {
            (self.live_owner(run, now) != Some(owner)).then_some(AnswerRefusal::ExecutorGone)
        });
        if let Some(refusal) = refusal {
            return Ok(AnswerOutcome::Refused(refusal));
        }
        if let Some(p) = self.permissions.get_mut(&id) {
            p.row.status = PermissionStatus::Answered;
            p.row.option_id = Some(option_id.to_owned());
            p.row.answered_by = Some(user);
            p.row.answered_box = Some(box_id);
            p.row.answered_at = Some(now);
        }
        Ok(AnswerOutcome::Answered)
    }

    pub(super) fn relay_view(&self, item: ItemId, now: DateTime<Utc>) -> RelayView {
        let of_item = |run: RunId| self.runs.get(&run).filter(|row| row.item_id == Some(item));
        let mut permissions: Vec<StepPermission> = self
            .permissions
            .values()
            .filter(|p| {
                p.row.status == PermissionStatus::Pending
                    && of_item(p.row.run_id).is_some()
                    && self.live_owner(p.row.run_id, now) == Some(p.owner)
            })
            .map(|p| p.row.clone())
            .collect();
        permissions.sort_unstable_by_key(|row| (row.created_at, row.id));
        let cancels: BTreeSet<RunId> = self
            .run_commands
            .values()
            .filter(|c| {
                c.kind == RunCommandKind::Cancel
                    && c.status == RunCommandStatus::Pending
                    && of_item(c.run_id).is_some_and(|run| !run.status.is_terminal())
            })
            .map(|c| c.run_id)
            .collect();
        RelayView {
            permissions,
            cancels: cancels.into_iter().collect(),
            follow_ups: self.follow_up_views(item),
        }
    }

    /// MOD-69 plan D4: `relay_view`'s predicate over the scope's item runs, joined to the item and
    /// the step; MOD-136 S8: and over its coordinator turns, which have no item. A graph run's
    /// request needs the run's lease live under the request's owner. A coordinator turn's needs
    /// the run `running` and either no lease (the TUI host) or a live one under that owner.
    pub(super) fn open_permissions(
        &self,
        scope: &Scope,
        now: DateTime<Utc>,
    ) -> Vec<WaitingPermission> {
        let mut rows: Vec<WaitingPermission> = self
            .permissions
            .values()
            .filter(|p| p.row.status == PermissionStatus::Pending)
            .filter_map(|p| {
                let run = self.runs.get(&p.row.run_id)?;
                let live = self.live_owner(run.id, now) == Some(p.owner);
                let (subject, project) = match (run.kind, run.item_id) {
                    (RunKind::Graph, Some(item)) if live => {
                        let item = self.items.get(&item)?;
                        (
                            WaitingSubject::Item {
                                item: item.id,
                                item_key: item.key.clone(),
                                key_prefix: item.key_prefix.clone(),
                                key_number: item.key_number,
                            },
                            item.project_id,
                        )
                    }
                    (RunKind::Coordinator, None)
                        if run.status == RunStatus::Running
                            && (live || !self.lease_owners.contains_key(&run.id)) =>
                    {
                        let owner = match self.projects.get(&run.project_id)?.owner_workspace_id {
                            Some(workspace) => CoordinatorOwner::Workspace {
                                workspace,
                                scope_row: run.project_id,
                            },
                            None => CoordinatorOwner::Project(run.project_id),
                        };
                        (WaitingSubject::Coordinator(owner), run.project_id)
                    }
                    _ => return None,
                };
                if !scope.contains(project) {
                    return None;
                }
                let step = self.steps.get(&p.row.run_step_id)?;
                // Review L1: the Runs pane's rule, a sibling at the slot with a non-zero index.
                let step_fanned = self.steps.values().any(|sibling| {
                    sibling.run_id == step.run_id
                        && sibling.position == step.position
                        && sibling.attempt == step.attempt
                        && sibling.fanout_index != 0
                });
                Some(WaitingPermission {
                    subject,
                    project,
                    run_queued_at: run.queued_at,
                    step_position: step.position,
                    step_attempt: step.attempt,
                    step_fanout_index: step.fanout_index,
                    step_fanned,
                    phase_name: step.phase_name.clone(),
                    permission: p.row.clone(),
                })
            })
            .collect();
        WaitingPermission::sort_canonical(&mut rows);
        rows
    }

    pub(super) fn request_cancel(
        &mut self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Result<CancelRequest> {
        // MOD-125 M3 D6: a stopped run takes the cancel too; its box's poll lists it. The
        // state's one lock serialises this with `stop_run` (MOD-125 M2 R1).
        self.require_run(run)?;
        self.require_actor(user, box_id, "run_command", "issued")?;
        // MOD-70 D5, B-14: both answers refuse the run's pending follow-ups, idempotently.
        if let Some(pending) = self
            .run_commands
            .values()
            .find(|c| {
                c.run_id == run
                    && c.kind == RunCommandKind::Cancel
                    && c.status == RunCommandStatus::Pending
            })
            .map(|c| c.id)
        {
            self.refuse_follow_ups(|row, _| row.run_id == run, FOLLOW_UP_RUN_CANCELLED, now);
            return Ok(CancelRequest::AlreadyPending(pending));
        }
        self.refuse_follow_ups(|row, _| row.run_id == run, FOLLOW_UP_RUN_CANCELLED, now);
        let id = RunCommandId::new();
        self.run_commands.insert(
            id,
            RunCommand {
                id,
                run_id: run,
                kind: RunCommandKind::Cancel,
                issued_by: user,
                issued_box: box_id,
                status: RunCommandStatus::Pending,
                resolution: None,
                issued_at: now,
                resolved_at: None,
            },
        );
        Ok(CancelRequest::Inserted(id))
    }

    pub(super) fn pending_commands(
        &self,
        owner: Uuid,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Vec<RunCommand> {
        let applies = |run: RunId| {
            if self.lease_owners.get(&run) == Some(&owner) {
                return true;
            }
            let Some(row) = self.runs.get(&run) else {
                return false;
            };
            row.executing_box_id == Some(box_id)
                && (row.status.is_terminal()
                    // MOD-125 M3 D6: a stopped run holds no lease; its box applies the cancel.
                    // MOD-143 T3: so does a waiting one.
                    || matches!(row.status, RunStatus::Stopped | RunStatus::Waiting)
                    || (matches!(row.status, RunStatus::Running | RunStatus::AwaitingApproval)
                        && (!self.lease_owners.contains_key(&run)
                            || row.lease_expires_at.is_none_or(|expiry| expiry <= now))))
        };
        let mut rows: Vec<RunCommand> = self
            .run_commands
            .values()
            // MOD-70 D5, I-9: cancels only; a follow-up is the walk's own, never a command.
            .filter(|c| {
                c.kind == RunCommandKind::Cancel
                    && c.status == RunCommandStatus::Pending
                    && applies(c.run_id)
            })
            .cloned()
            .collect();
        rows.sort_unstable_by_key(|row| (row.issued_at, row.id));
        rows
    }

    /// MOD-125 M2 D1: [`WriteStore::pending_stops`]: the owner's running runs whose workspace has
    /// a stop record, with its mode, by `(queued_at, id)`.
    pub(super) fn pending_stops(&self, owner: Uuid) -> Vec<PendingStop> {
        let mut rows: Vec<(DateTime<Utc>, PendingStop)> = self
            .runs
            .values()
            .filter(|row| {
                row.status == RunStatus::Running && self.lease_owners.get(&row.id) == Some(&owner)
            })
            .filter_map(|row| {
                let stop = self.workspace_stops.get(&row.workspace_id?)?;
                Some((
                    row.queued_at,
                    PendingStop {
                        run: row.id,
                        mode: stop.mode,
                    },
                ))
            })
            .collect();
        rows.sort_unstable_by_key(|(at, stop)| (*at, stop.run));
        rows.into_iter().map(|(_, stop)| stop).collect()
    }

    pub(super) fn resolve_command(
        &mut self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        if to == RunCommandStatus::Pending {
            return Err(StoreError::Constraint(format!(
                "run_command `{id}` resolves to `applied` or `refused`, not `pending`"
            )));
        }
        let Some(row) = self.run_commands.get_mut(&id) else {
            return Err(StoreError::NotFound {
                entity: "run_command",
                id: id.to_string(),
            });
        };
        if row.status != RunCommandStatus::Pending {
            return Ok(false);
        }
        row.status = to;
        row.resolution = resolution;
        row.resolved_at = Some(now);
        // MOD-70 D5: a resolved row never keeps a follow-up's text.
        if let Some(payload) = self.follow_up_payloads.get_mut(&id) {
            payload.text = None;
        }
        Ok(true)
    }
}

/// MOD-70 (plan D1-D5, D9; blueprint §2.8): follow-ups for engine steps. Every time is the
/// handle's clock (I-4); every method is one closure under the write lock, so the Postgres races
/// collapse to "first one in".
impl State {
    /// Every `pending` follow-up `pick` selects moves to `refused` with `reason`, its text dropped
    /// (I-5). Answers how many moved.
    pub(super) fn refuse_follow_ups(
        &mut self,
        pick: impl Fn(&RunCommand, &FollowUpPayload) -> bool,
        reason: &str,
        now: DateTime<Utc>,
    ) -> u64 {
        let mut moved = 0;
        for (id, row) in &mut self.run_commands {
            if row.kind != RunCommandKind::FollowUp || row.status != RunCommandStatus::Pending {
                continue;
            }
            let Some(payload) = self.follow_up_payloads.get_mut(id) else {
                continue;
            };
            if !pick(row, payload) {
                continue;
            }
            row.status = RunCommandStatus::Refused;
            row.resolution = Some(reason.to_owned());
            row.resolved_at = Some(now);
            payload.text = None;
            moved += 1;
        }
        moved
    }

    /// The step's `pending` follow-up, if any (D1: at most one).
    pub(super) fn pending_follow_up(&self, step: StepId) -> Option<RunCommandId> {
        self.run_commands
            .values()
            .find(|c| {
                c.kind == RunCommandKind::FollowUp
                    && c.status == RunCommandStatus::Pending
                    && self
                        .follow_up_payloads
                        .get(&c.id)
                        .is_some_and(|p| p.run_step_id == step)
            })
            .map(|c| c.id)
    }

    pub(super) fn request_follow_up(
        &mut self,
        new: NewFollowUp,
        now: DateTime<Utc>,
    ) -> Result<FollowUpRequest> {
        let step = self
            .steps
            .get(&new.run_step_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: new.run_step_id.to_string(),
            })?;
        let (run, fanout_index, status) = (step.run_id, step.fanout_index, step.status);
        self.require_actor(new.issued_by, new.issued_box, "run_command", "issued")?;
        let refusal = if self
            .runs
            .get(&run)
            .is_some_and(|row| row.kind == RunKind::Chat)
        {
            Some(FollowUpRefusal::ChatRun)
        } else if fanout_index < 0 {
            Some(FollowUpRefusal::Judge)
        } else if status != StepStatus::Running {
            Some(FollowUpRefusal::NotRunning)
        } else if self.run_commands.values().any(|c| {
            c.run_id == run
                && c.kind == RunCommandKind::Cancel
                && c.status == RunCommandStatus::Pending
        }) {
            Some(FollowUpRefusal::Cancelling)
        } else if self.pending_follow_up(new.run_step_id).is_some() {
            Some(FollowUpRefusal::AlreadyQueued)
        } else {
            let window = self.follow_up_windows.get(&new.run_step_id);
            let live = self.live_owner(run, now);
            // B-4: the lease must be live under the window's owner; with no window, under anyone.
            let gone = match window {
                Some(w) => live != Some(w.owner),
                None => live.is_none(),
            };
            if gone {
                Some(FollowUpRefusal::ExecutorGone)
            } else {
                match window {
                    None => Some(FollowUpRefusal::NotStarted),
                    Some(w) if w.closed_at.is_some() => Some(FollowUpRefusal::SessionEnded),
                    Some(_) => None,
                }
            }
        };
        if let Some(refusal) = refusal {
            return Ok(FollowUpRequest::Refused(refusal));
        }
        if self.run_commands.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "run_command",
                new.id,
            )));
        }
        self.run_commands.insert(
            new.id,
            RunCommand {
                id: new.id,
                run_id: run,
                kind: RunCommandKind::FollowUp,
                issued_by: new.issued_by,
                issued_box: new.issued_box,
                status: RunCommandStatus::Pending,
                resolution: None,
                issued_at: now,
                resolved_at: None,
            },
        );
        self.follow_up_payloads.insert(
            new.id,
            FollowUpPayload {
                run_step_id: new.run_step_id,
                text: Some(new.text.into_string()),
            },
        );
        Ok(FollowUpRequest::Queued(new.id))
    }

    pub(super) fn open_follow_ups(
        &mut self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let row = self.steps.get(&step).ok_or_else(|| StoreError::NotFound {
            entity: "run_step",
            id: step.to_string(),
        })?;
        if row.run_id != run {
            return Err(StoreError::Constraint(format!(
                "follow_up_window.run_step_id `{step}` is not a step of run `{run}`"
            )));
        }
        // B-3: the owner alone, as every other executor-side write.
        if self.lease_owners.get(&run) != Some(&owner) {
            return Ok(false);
        }
        self.follow_up_windows.insert(
            step,
            FollowUpWindow {
                run_step_id: step,
                run_id: run,
                session,
                owner,
                opened_at: now,
                closed_at: None,
            },
        );
        self.refuse_follow_ups(
            |_, payload| payload.run_step_id == step,
            FOLLOW_UP_SESSION_ENDED,
            now,
        );
        Ok(true)
    }

    pub(super) fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> Option<QueuedFollowUp> {
        let window = self.follow_up_windows.get(&step)?;
        if window.session != session || window.closed_at.is_some() {
            return None;
        }
        let id = self.pending_follow_up(step)?;
        let text = self.follow_up_payloads.get(&id)?.text.clone()?;
        Some(QueuedFollowUp { id, text })
    }

    pub(super) fn settle_follow_up(
        &mut self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
        now: DateTime<Utc>,
    ) -> Result<SettleOutcome> {
        // B-19: unknown, then not a follow-up, then not pending, then fenced.
        let Some(row) = self.run_commands.get(&id) else {
            return Err(StoreError::NotFound {
                entity: "run_command",
                id: id.to_string(),
            });
        };
        if row.kind != RunCommandKind::FollowUp {
            return Err(StoreError::Constraint(format!(
                "run_command `{id}` is a `{}`, not a `follow_up`",
                row.kind
            )));
        }
        if row.status != RunCommandStatus::Pending {
            return Ok(SettleOutcome::NotPending);
        }
        // B-3: the owner alone.
        if self.lease_owners.get(&row.run_id) != Some(&owner) {
            return Ok(SettleOutcome::Fenced);
        }
        let (status, resolution) = match to {
            FollowUpSettle::Applied => (RunCommandStatus::Applied, None),
            FollowUpSettle::Refused(sentence) => (RunCommandStatus::Refused, Some(sentence)),
        };
        if let Some(row) = self.run_commands.get_mut(&id) {
            row.status = status;
            row.resolution = resolution;
            row.resolved_at = Some(now);
        }
        if let Some(payload) = self.follow_up_payloads.get_mut(&id) {
            payload.text = None;
        }
        Ok(SettleOutcome::Settled)
    }

    pub(super) fn close_follow_ups(
        &mut self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
        now: DateTime<Utc>,
    ) -> u64 {
        // B-5: only while the step's window is this session's.
        let Some(window) = self.follow_up_windows.get_mut(&step) else {
            return 0;
        };
        if window.session != session {
            return 0;
        }
        window.closed_at = window.closed_at.or(Some(now));
        self.refuse_follow_ups(|_, payload| payload.run_step_id == step, reason, now)
    }

    pub(super) fn close_dropped_follow_ups(
        &mut self,
        run: RunId,
        owner: Uuid,
        reason: &str,
        now: DateTime<Utc>,
    ) -> u64 {
        // B-3, F-22: the owner alone; otherwise nothing is written.
        if self.lease_owners.get(&run) != Some(&owner) {
            return 0;
        }
        for window in self.follow_up_windows.values_mut() {
            if window.run_id == run && window.closed_at.is_none() {
                window.closed_at = Some(now);
            }
        }
        self.refuse_follow_ups(|row, _| row.run_id == run, reason, now)
    }

    /// D5, B-13: the newest follow-up of each step of the item's non-terminal runs (the pending
    /// one if any, else the greatest `(issued_at, id)`), in `(issued_at, id)` order. No text.
    pub(super) fn follow_up_views(&self, item: ItemId) -> Vec<FollowUpView> {
        let mut newest: BTreeMap<StepId, &RunCommand> = BTreeMap::new();
        for row in self.run_commands.values() {
            if row.kind != RunCommandKind::FollowUp {
                continue;
            }
            let live = self
                .runs
                .get(&row.run_id)
                .is_some_and(|run| run.item_id == Some(item) && !run.status.is_terminal());
            let Some(payload) = self.follow_up_payloads.get(&row.id) else {
                continue;
            };
            if !live {
                continue;
            }
            let key = |c: &RunCommand| (c.status == RunCommandStatus::Pending, c.issued_at, c.id);
            newest
                .entry(payload.run_step_id)
                .and_modify(|held| {
                    if key(row) > key(held) {
                        *held = row;
                    }
                })
                .or_insert(row);
        }
        let mut views: Vec<FollowUpView> = newest
            .into_iter()
            .map(|(step, row)| FollowUpView {
                id: row.id,
                run_id: row.run_id,
                run_step_id: step,
                status: row.status,
                resolution: row.resolution.clone(),
                issued_at: row.issued_at,
                resolved_at: row.resolved_at,
            })
            .collect();
        views.sort_unstable_by_key(|row| (row.issued_at, row.id));
        views
    }
}
