//! Memory entries: `MemoryEdit`, and `State`'s edits, revisions, showings and run memory.

use super::*;

impl MemoryEdit {
    /// An amend (plan D3, D6): the patched columns, the state kept, `confirmed_at` re-stamped,
    /// the usage baseline set to the counters, a run's entry person-touched (MOD-166 D3, D5).
    pub(super) fn amend(patch: MemoryPatch) -> Self {
        Self {
            kind: patch.kind,
            subject: patch.subject.map(MemorySubject::into_string),
            body: patch.body.map(MemoryBody::into_string),
            to: None,
            superseded_by: None,
            restamp: true,
            touch: MemoryTouch::RunEntry,
            rebaseline: true,
            author_id: Some(patch.author_id),
            box_id: patch.box_id,
            reason: "amended",
            ..Self::untouched()
        }
    }

    /// The fields every MOD-166 column leaves alone with, under a live gate (the old writers'
    /// shape); each constructor overrides what it moves.
    pub(super) const fn untouched() -> Self {
        Self {
            kind: None,
            subject: None,
            body: None,
            to: None,
            superseded_by: None,
            restamp: false,
            touch: MemoryTouch::Never,
            suspect: None,
            trusted: None,
            suspect_note: None,
            pin_commit: None,
            set_pin: None,
            restamp_requirements: false,
            set_stamps: None,
            rebaseline: false,
            gate: MemoryGate::Live,
            author_id: None,
            box_id: None,
            reason: "",
        }
    }

    /// The sweep's flag (MOD-166 D4): `suspect`, why and since (to the microsecond, as Postgres
    /// keeps it), no author; a usage flag only on an untrusted entry.
    pub(super) fn flag(reason: SuspectReason, box_id: Option<BoxId>, at: DateTime<Utc>) -> Self {
        Self {
            to: Some(MemoryState::Suspect),
            suspect: Some(Some(MemorySuspicion {
                reason,
                since: at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
            })),
            gate: if reason == SuspectReason::Usage {
                MemoryGate::ActiveUntrusted
            } else {
                MemoryGate::Active
            },
            box_id,
            reason: match reason {
                SuspectReason::Pin => "suspect_pin",
                SuspectReason::Requirement => "suspect_requirement",
                SuspectReason::Usage => "suspect_usage",
            },
            ..Self::untouched()
        }
    }

    /// The sweep's auto-retire (MOD-166 D4, D5): `retired`, the suspicion kept, no author; `at`
    /// judged to the microsecond, as Postgres keeps `suspect_since`.
    pub(super) fn auto_retire(period: TimeDelta, box_id: Option<BoxId>, at: DateTime<Utc>) -> Self {
        Self {
            to: Some(MemoryState::Retired),
            gate: MemoryGate::AutoRetirable {
                period,
                at: at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
            },
            box_id,
            reason: "auto_retired",
            ..Self::untouched()
        }
    }

    /// A person's re-confirm (MOD-166 D4, A1): `active`, the suspicion cleared, the stamps and
    /// baseline re-based, `confirmed_at` re-stamped, person-touched; the pin moved if asked.
    pub(super) fn reconfirm(reconfirm: MemoryReconfirm) -> Self {
        Self {
            to: Some(MemoryState::Active),
            restamp: true,
            touch: MemoryTouch::Always,
            suspect: Some(None),
            pin_commit: reconfirm
                .pin_commit
                .map(|commit| (commit, reconfirm.box_id)),
            restamp_requirements: true,
            rebaseline: true,
            author_id: Some(reconfirm.author_id),
            box_id: reconfirm.box_id,
            reason: "reconfirmed",
            ..Self::untouched()
        }
    }

    /// The model's re-confirm (MOD-166 M2 D4): a person's re-confirm without the person: `active`,
    /// the suspicion cleared, the stamps and baseline re-based, `confirmed_at` re-stamped, the
    /// pin moved if asked on `box_id`; nobody's mark moves and the revision has no author.
    pub(super) fn revalidated(pin_commit: Option<String>, box_id: Option<BoxId>) -> Self {
        Self {
            to: Some(MemoryState::Active),
            restamp: true,
            suspect: Some(None),
            pin_commit: pin_commit.map(|commit| (commit, box_id)),
            restamp_requirements: true,
            rebaseline: true,
            box_id,
            reason: "revalidated",
            ..Self::untouched()
        }
    }

    /// The model's retire of a suspect entry (MOD-166 M2 D4): `retired`, the suspicion kept, no
    /// author.
    pub(super) fn revalidation_retired(box_id: Option<BoxId>) -> Self {
        Self {
            to: Some(MemoryState::Retired),
            gate: MemoryGate::SuspectModelRetirable,
            box_id,
            reason: "revalidation_retired",
            ..Self::untouched()
        }
    }

    /// The model's decline (MOD-166 M2 D4): the entry stays `suspect`, with `note`.
    pub(super) fn revalidation_declined(note: String, box_id: Option<BoxId>) -> Self {
        Self {
            suspect_note: Some(note),
            gate: MemoryGate::Suspect,
            box_id,
            reason: "revalidation_declined",
            ..Self::untouched()
        }
    }

    /// A person's trust mark (MOD-166 D4): `trusted` as asked, person-touched.
    pub(super) fn trust(trusted: bool, author_id: UserId, box_id: Option<BoxId>) -> Self {
        Self {
            touch: MemoryTouch::Always,
            trusted: Some(trusted),
            author_id: Some(author_id),
            box_id,
            reason: if trusted { "trusted" } else { "untrusted" },
            ..Self::untouched()
        }
    }

    /// A person's facts (MOD-166 M3 D3): the pin replaced (`Some(None)` clears it, `None` keeps
    /// it as stored, box included) and the stamps replaced, already checked and resolved; nothing
    /// else moves but the note, which clears.
    pub(super) fn facts(
        pin: Option<Option<MemoryPin>>,
        stamps: Vec<RequirementStamp>,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Self {
        Self {
            set_pin: pin,
            set_stamps: Some(stamps),
            author_id: Some(author_id),
            box_id,
            reason: "facts_set",
            ..Self::untouched()
        }
    }

    /// A retire (plan D6): `retired`, the text and `confirmed_at` kept.
    pub(super) fn retire(author_id: UserId, box_id: Option<BoxId>) -> Self {
        Self {
            to: Some(MemoryState::Retired),
            author_id: Some(author_id),
            box_id,
            reason: "retired",
            ..Self::untouched()
        }
    }

    /// The old half of a supersede (plan D6): `superseded` by `new`, written by `new`'s author on
    /// `new`'s box (blueprint §1), the text and `confirmed_at` kept.
    pub(super) fn superseded_by(new: &NewMemoryEntry) -> Self {
        Self {
            to: Some(MemoryState::Superseded),
            superseded_by: Some(new.id),
            author_id: Some(new.created_by),
            box_id: new.box_id,
            reason: "superseded",
            ..Self::untouched()
        }
    }
}

/// MOD-163 M1: project memory entries (plan D3-D6; blueprint T2.2). Every writer checks in the
/// order NotFound, divergence, Constraint, and inside Constraint: closed, duplicate id, subject
/// clash, author, box (blueprint §1).
impl State {
    /// [`ReadStore::memory_entries`]: the project's rows whose state is in `states` (`None`: every
    /// state), in `(updated_at DESC, id)` order.
    pub(super) fn memory_entry_rows(
        &self,
        project: ProjectId,
        states: Option<&[MemoryState]>,
    ) -> Vec<MemoryEntry> {
        let mut rows: Vec<MemoryEntry> = self
            .memory_entries
            .values()
            .filter(|row| {
                row.project_id == project && states.is_none_or(|states| states.contains(&row.state))
            })
            .cloned()
            .collect();
        rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        rows
    }

    /// [`ReadStore::memory_revisions`]: the entry's revisions in `version` order; none for an
    /// unknown id.
    pub(super) fn memory_revision_rows(&self, id: MemoryEntryId) -> Vec<MemoryRevision> {
        let mut rows: Vec<MemoryRevision> = self
            .memory_revisions
            .iter()
            .filter(|row| row.entry_id == id)
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.version);
        rows
    }

    /// Plan D4: `Constraint(memory_subject_taken)` naming the live entry of `project`, other than
    /// `except`, whose subject folds as `subject` does ([`memory_subject_key`], Postgres's
    /// `lower(btrim())`); the lowest id when several do, which a store that keeps the rule never
    /// holds.
    pub(super) fn memory_subject_free(
        &self,
        project: ProjectId,
        subject: &str,
        except: Option<MemoryEntryId>,
    ) -> Result<()> {
        let key = memory_subject_key(subject);
        let holder = self
            .memory_entries
            .values()
            .filter(|row| {
                row.project_id == project
                    && row.state.is_live()
                    && Some(row.id) != except
                    && memory_subject_key(&row.subject) == key
            })
            .min_by_key(|row| row.id);
        match holder {
            Some(holder) => Err(StoreError::Constraint(memory_subject_taken(
                &holder.subject,
                holder.id,
            ))),
            None => Ok(()),
        }
    }

    /// `memory_entry_revision.box_id` must name a `box` row, if any.
    pub(super) fn require_memory_box(&self, box_id: Option<BoxId>) -> Result<()> {
        match box_id {
            Some(box_id) if !self.boxes.contains_key(&box_id) => Err(StoreError::Constraint(
                references_no_row("memory_entry_revision.box_id", box_id, "box"),
            )),
            _ => Ok(()),
        }
    }

    /// [`WriteStore::create_memory_entry`]: a live row at version 1, stamped `now` three times
    /// (plan D3), and its revision 1 `created`.
    pub(super) fn create_memory_entry(
        &mut self,
        project: ProjectId,
        new: NewMemoryEntry,
        now: DateTime<Utc>,
    ) -> Result<MemoryEntry> {
        if !self.projects.contains_key(&project) {
            return Err(StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            });
        }
        if self.memory_entries.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "memory_entry",
                new.id,
            )));
        }
        self.memory_subject_free(project, new.subject.as_str(), None)?;
        self.require_user(new.created_by, "memory_entry.created_by")?;
        self.require_memory_box(new.box_id)?;

        let row = MemoryEntry {
            id: new.id,
            project_id: project,
            kind: new.kind,
            subject: new.subject.into_string(),
            body: new.body.into_string(),
            state: MemoryState::Active,
            version: 1,
            confirmed_at: now,
            superseded_by: None,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
            source: MemorySource::Person,
            provenance: None,
            evidence: None,
            usage: MemoryUsage::default(),
            freshness: MemoryFreshness::default(),
        };
        self.memory_revisions.push(MemoryRevision {
            entry_id: row.id,
            version: row.version,
            kind: row.kind,
            subject: row.subject.clone(),
            body: row.body.clone(),
            state: row.state,
            author_id: Some(new.created_by),
            box_id: new.box_id,
            reason: "created".to_owned(),
            created_at: now,
        });
        self.memory_entries.insert(row.id, row.clone());
        Ok(row)
    }

    /// The compare-and-set every memory writer starts with, so all three decide in one order:
    /// NotFound, then divergence (`Diverged` with the revision at `expected_version`, or NotFound
    /// on `memory_entry_revision` for a token no revision carries), then a closed entry
    /// (`memory_entry_closed`). `Updated(head)` is the live head the caller may edit; nothing is
    /// written here.
    pub(super) fn memory_cas_head(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
    ) -> Result<MemoryUpdate> {
        let head = self
            .memory_entries
            .get(&id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "memory_entry",
                id: id.to_string(),
            })?;
        if head.version != expected_version {
            let ancestor = self
                .memory_revisions
                .iter()
                .find(|row| row.entry_id == id && row.version == expected_version)
                .cloned()
                .ok_or_else(|| StoreError::NotFound {
                    entity: "memory_entry_revision",
                    id: format!("{id}@{expected_version}"),
                })?;
            return Ok(MemoryUpdate::Diverged {
                head: head.clone(),
                ancestor,
            });
        }
        if !head.state.is_live() {
            return Err(StoreError::Constraint(memory_entry_closed(id, head.state)));
        }
        Ok(MemoryUpdate::Updated(head.clone()))
    }

    /// Applies `edit` to the live entry `id` and writes its revision at `version + 1`. Infallible:
    /// the caller checked everything under the same lock.
    pub(super) fn apply_memory_edit(
        &mut self,
        id: MemoryEntryId,
        edit: MemoryEdit,
        now: DateTime<Utc>,
    ) -> MemoryEntry {
        let restamped: Option<Vec<RequirementStamp>> = edit.restamp_requirements.then(|| {
            self.memory_entries
                .get(&id)
                .map(|row| row.freshness.stamps.as_slice())
                .unwrap_or_default()
                .iter()
                .filter_map(|stamp| {
                    let requirement = self.requirements.get(&stamp.requirement_id)?;
                    Some(RequirementStamp {
                        requirement_id: requirement.id,
                        key: requirement.key.clone(),
                        version: requirement.version,
                    })
                })
                .collect()
        });
        let row = self
            .memory_entries
            .get_mut(&id)
            .expect("the caller read the row under the same lock");
        if let Some(kind) = edit.kind {
            row.kind = kind;
        }
        if let Some(subject) = edit.subject {
            row.subject = subject;
        }
        if let Some(body) = edit.body {
            row.body = body;
        }
        if let Some(state) = edit.to {
            row.state = state;
        }
        if let Some(by) = edit.superseded_by {
            row.superseded_by = Some(by);
        }
        row.version += 1;
        row.updated_at = now;
        if edit.restamp {
            row.confirmed_at = now;
        }
        match edit.touch {
            MemoryTouch::Always => row.freshness.person_touched = true,
            MemoryTouch::RunEntry if row.source == MemorySource::Run => {
                row.freshness.person_touched = true;
            }
            MemoryTouch::RunEntry | MemoryTouch::Never => {}
        }
        if let Some(suspect) = edit.suspect {
            row.freshness.suspect = suspect;
        }
        if let Some(trusted) = edit.trusted {
            row.freshness.trusted = trusted;
        }
        row.freshness.suspect_note = edit.suspect_note;
        if let (Some((commit, box_id)), Some(pin)) = (edit.pin_commit, row.freshness.pin.as_mut()) {
            pin.commit = commit;
            pin.box_id = box_id;
        }
        if let Some(pin) = edit.set_pin {
            row.freshness.pin = pin;
        }
        if let Some(stamps) = restamped.or(edit.set_stamps) {
            row.freshness.stamps = stamps;
        }
        if edit.rebaseline {
            row.freshness.baseline = MemoryBaseline {
                shown: row.usage.shown,
                failed: row.usage.failed,
            };
        }
        let head = row.clone();
        self.memory_revisions.push(MemoryRevision {
            entry_id: id,
            version: head.version,
            kind: head.kind,
            subject: head.subject.clone(),
            body: head.body.clone(),
            state: head.state,
            author_id: edit.author_id,
            box_id: edit.box_id,
            reason: edit.reason.to_owned(),
            created_at: now,
        });
        head
    }

    /// [`WriteStore::amend_memory_entry`], [`WriteStore::retire_memory_entry`] and MOD-166's
    /// four freshness verbs: the compare-and-set, then the verb's gate (an `active` head for a
    /// flag, an untrusted one too for a usage flag, [`memory_auto_retirable`] for an
    /// auto-retire), then a pin to move on an unpinned
    /// entry, then a new subject's clash (never with the entry itself), the author (if any) and
    /// the box, then the edit.
    pub(super) fn revise_memory_entry(
        &mut self,
        id: MemoryEntryId,
        expected_version: i32,
        edit: MemoryEdit,
        now: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let head = match self.memory_cas_head(id, expected_version)? {
            MemoryUpdate::Updated(head) => head,
            diverged @ MemoryUpdate::Diverged { .. } => return Ok(diverged),
        };
        match edit.gate {
            MemoryGate::Live => {}
            MemoryGate::Active | MemoryGate::ActiveUntrusted
                if head.state != MemoryState::Active =>
            {
                return Err(StoreError::Constraint(MEMORY_ENTRY_NOT_ACTIVE.to_owned()));
            }
            MemoryGate::ActiveUntrusted if head.freshness.trusted => {
                return Err(StoreError::Constraint(MEMORY_ENTRY_TRUSTED.to_owned()));
            }
            MemoryGate::Active | MemoryGate::ActiveUntrusted => {}
            MemoryGate::Suspect | MemoryGate::SuspectModelRetirable
                if head.state != MemoryState::Suspect =>
            {
                return Err(StoreError::Constraint(MEMORY_ENTRY_NOT_SUSPECT.to_owned()));
            }
            MemoryGate::SuspectModelRetirable if !memory_model_retirable(&head) => {
                return Err(StoreError::Constraint(
                    MEMORY_NOT_MODEL_RETIRABLE.to_owned(),
                ));
            }
            MemoryGate::Suspect | MemoryGate::SuspectModelRetirable => {}
            MemoryGate::AutoRetirable { period, at } => {
                if !memory_auto_retirable(&head, period, at) {
                    return Err(StoreError::Constraint(MEMORY_NOT_AUTO_RETIRABLE.to_owned()));
                }
            }
        }
        if edit.pin_commit.is_some() && head.freshness.pin.is_none() {
            return Err(StoreError::Constraint(MEMORY_ENTRY_HAS_NO_PIN.to_owned()));
        }
        if let Some(subject) = &edit.subject {
            self.memory_subject_free(head.project_id, subject, Some(id))?;
        }
        if let Some(author_id) = edit.author_id {
            self.require_user(author_id, "memory_entry_revision.author_id")?;
        }
        self.require_memory_box(edit.box_id)?;
        Ok(MemoryUpdate::Updated(self.apply_memory_edit(id, edit, now)))
    }

    /// [`WriteStore::set_memory_facts`] (MOD-166 M3 D3): the compare-and-set, then a person's
    /// entry, a set pin's shape and repo (a kept or cleared pin checks nothing), the keys' count
    /// and each key's requirement in the entry's project, then
    /// [`revise_memory_entry`](Self::revise_memory_entry)'s author and box.
    pub(super) fn set_memory_facts(
        &mut self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
        now: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let head = match self.memory_cas_head(id, expected_version)? {
            MemoryUpdate::Updated(head) => head,
            diverged @ MemoryUpdate::Diverged { .. } => return Ok(diverged),
        };
        if head.source != MemorySource::Person {
            return Err(StoreError::Constraint(MEMORY_FACTS_PERSON_ONLY.to_owned()));
        }
        let pin = match facts.pin {
            MemoryPinChange::Keep => None,
            MemoryPinChange::Clear => Some(None),
            MemoryPinChange::Set(pin) => {
                let commit = memory_pin_commit(&pin.commit)
                    .filter(|_| memory_pin_is_well_formed(&pin))
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned();
                if !self
                    .repos
                    .get(&pin.repo_id)
                    .is_some_and(|repo| repo.project_id == head.project_id)
                {
                    return Err(StoreError::Constraint(
                        MEMORY_PIN_OUTSIDE_THE_PROJECT.to_owned(),
                    ));
                }
                Some(Some(MemoryPin {
                    repo_id: Some(pin.repo_id),
                    commit,
                    paths: pin.paths,
                    box_id,
                }))
            }
        };
        let stamps = memory_fact_keys(&facts.requirement_keys)
            .map_err(StoreError::Constraint)?
            .iter()
            .map(|key| {
                self.requirements
                    .values()
                    .find(|row| row.project_id == head.project_id && row.key == *key)
                    .map(|row| RequirementStamp {
                        requirement_id: row.id,
                        key: row.key.clone(),
                        version: row.version,
                    })
                    .ok_or_else(|| StoreError::Constraint(memory_stamp_unknown(key)))
            })
            .collect::<Result<Vec<_>>>()?;
        self.revise_memory_entry(
            id,
            expected_version,
            MemoryEdit::facts(pin, stamps, author_id, box_id),
            now,
        )
    }

    /// [`WriteStore::memory_showings`] (MOD-166 M3 D2): of the entry's project's newest
    /// [`MEMORY_SHOWINGS_SCAN_RUNS`] runs by `(queued_at DESC, id DESC)`, those with a step whose
    /// `trim_record.memory.shown` is an array listing the entry's id (its text, as Postgres
    /// compares `->> 'id'`), newest first, at most [`MEMORY_SHOWINGS_MAX`].
    pub(super) fn memory_showings(&self, id: MemoryEntryId) -> Vec<MemoryShowing> {
        let Some(entry) = self.memory_entries.get(&id) else {
            return Vec::new();
        };
        let text = id.to_string();
        let mut runs: Vec<&Run> = self
            .runs
            .values()
            .filter(|run| run.project_id == entry.project_id)
            .collect();
        runs.sort_by(|a, b| b.queued_at.cmp(&a.queued_at).then(b.id.cmp(&a.id)));
        runs.truncate(MEMORY_SHOWINGS_SCAN_RUNS);
        let shows = |step: &RunStep| {
            step.trim_record
                .as_ref()
                .and_then(|record| record.get("memory"))
                .and_then(|memory| memory.get("shown"))
                .and_then(Value::as_array)
                .is_some_and(|rows| {
                    rows.iter()
                        .any(|row| row.get("id").and_then(Value::as_str) == Some(text.as_str()))
                })
        };
        runs.into_iter()
            .filter_map(|run| {
                let (mut steps, mut failed) = (0, 0);
                for step in self
                    .steps
                    .values()
                    .filter(|step| step.run_id == run.id && shows(step))
                {
                    steps += 1;
                    if step.status == StepStatus::Failed {
                        failed += 1;
                    }
                }
                (steps > 0).then(|| MemoryShowing {
                    run_id: run.id,
                    item_id: run.item_id,
                    item_key: run
                        .item_id
                        .and_then(|item| self.items.get(&item))
                        .map(|item| item.key.clone()),
                    status: run.status,
                    queued_at: run.queued_at,
                    steps,
                    failed,
                })
            })
            .take(MEMORY_SHOWINGS_MAX)
            .collect()
    }

    /// [`WriteStore::supersede_memory_entry`]: every check of both halves first (the old entry's
    /// compare-and-set, then the new entry's id, subject, author and box), so a refusal writes
    /// nothing; then the old entry moves to `superseded` before the new one is created, as
    /// Postgres orders the two statements (blueprint P-2).
    pub(super) fn supersede_memory_entry(
        &mut self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
        now: DateTime<Utc>,
    ) -> Result<MemorySupersede> {
        let head = match self.memory_cas_head(old, expected_version)? {
            MemoryUpdate::Updated(head) => head,
            MemoryUpdate::Diverged { head, ancestor } => {
                return Ok(MemorySupersede::Diverged { head, ancestor });
            }
        };
        if self.memory_entries.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "memory_entry",
                new.id,
            )));
        }
        self.memory_subject_free(head.project_id, new.subject.as_str(), Some(old))?;
        self.require_user(new.created_by, "memory_entry.created_by")?;
        self.require_memory_box(new.box_id)?;

        let old = self.apply_memory_edit(old, MemoryEdit::superseded_by(&new), now);
        let new = self
            .create_memory_entry(head.project_id, new, now)
            .expect("every check of the create passed above under the same lock");
        Ok(MemorySupersede::Superseded { old, new })
    }

    /// [`WriteStore::write_run_memory`] (MOD-164 D4), in Postgres's order: the fence, the capture
    /// stage, the cap, then the folded subject's live holder (a person's first, then an amend's
    /// compare-and-set, MOD-166 M2 D3). Every refusal is decided before the first write; then at
    /// most one supersede and one insert, the supersede first.
    pub(super) fn write_run_memory(
        &mut self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
        now: DateTime<Utc>,
    ) -> Result<RunMemoryWrite> {
        let (run, item, project) = self.step_scope(step, fence)?;
        let row = self.require_step(step)?;
        if row.role != StepRole::Stage
            || !matches!(row.node_key.as_deref(), Some(CAPTURE_KEY | REVALIDATE_KEY))
        {
            return Err(StoreError::Constraint(
                MEMORY_NEEDS_A_CAPTURE_STEP.to_owned(),
            ));
        }
        let (agent_id, model) = (row.agent_id, row.model.clone());
        let cites_the_run = |cited: &crate::model::MemoryCitation| {
            self.steps
                .get(&cited.step_id)
                .is_some_and(|cited| cited.run_id == run)
        };
        if new.evidence.citations.is_empty() || !new.evidence.citations.iter().all(cites_the_run) {
            return Err(StoreError::Constraint(
                MEMORY_EVIDENCE_OUTSIDE_THE_RUN.to_owned(),
            ));
        }
        if let Some(pin) = &new.pin {
            if !memory_pin_is_well_formed(pin) {
                return Err(StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()));
            }
            if !self
                .repos
                .get(&pin.repo_id)
                .is_some_and(|repo| repo.project_id == project)
            {
                return Err(StoreError::Constraint(
                    MEMORY_PIN_OUTSIDE_THE_PROJECT.to_owned(),
                ));
            }
        }
        let cited: Vec<RequirementStamp> = self
            .item_requirements
            .iter()
            .filter(|row| Some(row.item_id) == item && row.deleted_at.is_none())
            .filter_map(|row| {
                let requirement = self.requirements.get(&row.requirement_id)?;
                Some(RequirementStamp {
                    requirement_id: requirement.id,
                    key: requirement.key.clone(),
                    version: requirement.version,
                })
            })
            .collect();
        let carried: Vec<RequirementStamp> = new
            .carry_stamps
            .iter()
            .filter_map(|id| {
                let requirement = self.requirements.get(id)?;
                Some(RequirementStamp {
                    requirement_id: requirement.id,
                    key: requirement.key.clone(),
                    version: requirement.version,
                })
            })
            .collect();
        let stamps =
            run_memory_carried_stamps(run_memory_stamps(&new.requirements, &cited), &carried);
        let written = self
            .memory_entries
            .values()
            .filter(|entry| entry.provenance.as_ref().and_then(|stamp| stamp.step_id) == Some(step))
            .count();
        if u32::try_from(written).unwrap_or(u32::MAX) >= MEMORY_RUN_WRITE_CAP {
            return Ok(RunMemoryWrite::CapReached {
                cap: MEMORY_RUN_WRITE_CAP,
            });
        }
        let run_row = self.require_run(run)?;
        let (author, box_id) = (run_row.started_by, run_row.lease_box_id);

        let key = memory_subject_key(new.subject.as_str());
        let holder = self
            .memory_entries
            .values()
            .filter(|entry| {
                entry.project_id == project
                    && entry.state.is_live()
                    && memory_subject_key(&entry.subject) == key
            })
            .min_by_key(|entry| entry.id)
            .map(|entry| {
                (
                    entry.id,
                    run_memory_held_by_a_person(entry.source, entry.freshness.person_touched),
                    entry.version,
                )
            });
        if let Some((existing, true, _)) = holder {
            return Ok(RunMemoryWrite::PersonHolds { existing });
        }
        if new.supersedes.is_some()
            && new.supersedes != holder.map(|(existing, _, version)| (existing, version))
        {
            return Err(StoreError::Constraint(MEMORY_SUPERSEDE_MOVED.to_owned()));
        }
        if self.memory_entries.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "memory_entry",
                new.id,
            )));
        }
        self.require_user(author, "memory_entry.created_by")?;
        self.require_memory_box(box_id)?;

        let entry = NewMemoryEntry {
            id: new.id,
            kind: new.kind,
            subject: new.subject,
            body: new.body,
            created_by: author,
            box_id,
        };
        let old = holder
            .map(|(old, _, _)| self.apply_memory_edit(old, MemoryEdit::superseded_by(&entry), now));
        let id = self
            .create_memory_entry(project, entry, now)
            .expect("every check of the create passed above under the same lock")
            .id;
        let created = self
            .memory_entries
            .get_mut(&id)
            .expect("the create inserted the row under the same lock");
        created.source = MemorySource::Run;
        created.provenance = Some(RunProvenance {
            run_id: Some(run),
            step_id: Some(step),
            item_id: item,
            agent_id,
            model,
            commit: new.commit,
        });
        created.evidence = Some(new.evidence);
        created.freshness.pin = new.pin.map(|pin| MemoryPin {
            repo_id: Some(pin.repo_id),
            commit: pin.commit.trim().to_owned(),
            paths: pin.paths,
            box_id,
        });
        created.freshness.stamps = stamps;
        let created = created.clone();
        Ok(match old {
            Some(old) => RunMemoryWrite::Superseded { old, new: created },
            None => RunMemoryWrite::Created(created),
        })
    }

    /// [`WriteStore::revalidate_memory_entry`] (MOD-166 M2 D4), in Postgres's order: the fence,
    /// the revalidate stage, the entry's project, then the compare-and-set and the answer's own
    /// rule as [`State::revise_memory_entry`] decides them.
    pub(super) fn revalidate_memory_entry(
        &mut self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
        now: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let (run, _, project) = self.step_scope(step, fence)?;
        let row = self.require_step(step)?;
        if row.role != StepRole::Stage || row.node_key.as_deref() != Some(REVALIDATE_KEY) {
            return Err(StoreError::Constraint(
                MEMORY_NEEDS_A_REVALIDATE_STEP.to_owned(),
            ));
        }
        let box_id = self.require_run(run)?.lease_box_id;
        if self
            .memory_entries
            .get(&id)
            .is_some_and(|entry| entry.project_id != project)
        {
            return Err(StoreError::NotFound {
                entity: "memory_entry",
                id: id.to_string(),
            });
        }
        let edit = match answer {
            MemoryRevalidation::Reconfirm { pin_commit } => {
                MemoryEdit::revalidated(pin_commit, box_id)
            }
            MemoryRevalidation::Retire => MemoryEdit::revalidation_retired(box_id),
            MemoryRevalidation::Decline { note } => {
                MemoryEdit::revalidation_declined(note.into_string(), box_id)
            }
        };
        self.revise_memory_entry(id, expected_version, edit, now)
    }

    /// MOD-164 D5: [`WriteStore::finish_run`]'s usage tally. For every step of `run` whose
    /// `trim_record.memory.shown` is an array, each distinct listed `id` naming an entry (the
    /// text equal to the entry id's, as Postgres compares `id::text`) gains one showing, and one
    /// done or one failed by the step's status. `updated_at` stays, as 0033's trigger keeps it in
    /// Postgres: memory is walked newest first by it (D6), and a count is not an edit.
    pub(super) fn tally_memory_usage(&mut self, run: RunId) {
        let mut shown: Vec<(MemoryEntryId, StepStatus)> = Vec::new();
        for step in self.steps.values().filter(|row| row.run_id == run) {
            let Some(rows) = step
                .trim_record
                .as_ref()
                .and_then(|record| record.get("memory"))
                .and_then(|memory| memory.get("shown"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            let listed: BTreeSet<MemoryEntryId> = rows
                .iter()
                .filter_map(|row| row.get("id")?.as_str())
                .filter_map(|text| {
                    let id = Uuid::parse_str(text).ok()?;
                    (id.to_string() == text).then(|| MemoryEntryId::from_uuid(id))
                })
                .collect();
            shown.extend(listed.into_iter().map(|id| (id, step.status)));
        }
        for (id, status) in shown {
            let Some(entry) = self.memory_entries.get_mut(&id) else {
                continue;
            };
            entry.usage.shown += 1;
            match status {
                StepStatus::Done => entry.usage.done += 1,
                StepStatus::Failed => entry.usage.failed += 1,
                _ => {}
            }
        }
    }
}
