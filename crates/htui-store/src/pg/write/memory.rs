//! Memory entries: writes, revisions, run capture, suspicion and showings: `impl WriteStore for
//! PgStore` bodies and the memory helpers (CLEAN-13 M3).

use super::*;

impl PgStore {
    // -- MOD-163 M1: project memory entries (plan D3-D6; blueprint T3.4)

    /// One statement (row and revision 1) on its own connection, so a refusal needs no
    /// rollback before `memory_write_refused` reads the subject's holder.
    pub(super) async fn create_memory_entry_impl(
        &self,
        project: ProjectId,
        new: NewMemoryEntry,
    ) -> Result<MemoryEntry> {
        let inserted = {
            let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
            insert_memory_entry(&mut conn, project, &new).await
        };
        match inserted {
            Ok(Some(entry)) => Ok(entry),
            Ok(None) => Err(StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            }),
            Err(err) => Err(memory_write_refused(
                &self.pool,
                err,
                project,
                new.subject.as_str(),
                new.id,
                Some(new.id),
            )
            .await),
        }
    }

    /// `memory_cas_head`'s three decisions, then one statement that keeps the state, re-stamps
    /// `confirmed_at`, sets the usage baseline to the counters, marks a run's entry
    /// `person_touched` (MOD-166 D3, D5) and writes the `amended` revision (plan D3, D6).
    pub(super) async fn amend_memory_entry_impl(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        patch: MemoryPatch,
    ) -> Result<MemoryUpdate> {
        let subject = patch.subject.map(MemorySubject::into_string);
        let edit = MemoryEdit {
            kind: patch.kind,
            subject: subject.clone(),
            body: patch.body.map(MemoryBody::into_string),
            restamp: true,
            touch: MemoryTouch::RunEntry,
            rebaseline: true,
            author_id: Some(patch.author_id),
            box_id: patch.box_id,
            ..MemoryEdit::untouched("amended")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, subject).await
    }

    /// `memory_cas_head`'s three decisions, then `active | suspect → retired` with its revision;
    /// `confirmed_at` stays (plan D3, D6).
    pub(super) async fn retire_memory_entry_impl(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            state: Some(MemoryState::Retired),
            author_id: Some(author_id),
            box_id,
            ..MemoryEdit::untouched("retired")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// One transaction (plan D6, blueprint P-2): `memory_cas_head` on the old entry, then the
    /// old entry moves to `superseded` naming `new.id` (freeing its subject), then the new entry
    /// is inserted in the old one's project. `superseded_by`'s FK is deferred to `COMMIT`, where
    /// it holds. Any refusal rolls both halves back.
    pub(super) async fn supersede_memory_entry_impl(
        &self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
    ) -> Result<MemorySupersede> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let head = match memory_cas_head(&mut tx, old, expected_version, None).await? {
            Ok(head) => head,
            Err((head, ancestor)) => return Ok(MemorySupersede::Diverged { head, ancestor }),
        };

        let edit = MemoryEdit::superseded_by(new.id, new.created_by, new.box_id);
        let written = match apply_memory_edit(&mut tx, old, edit).await {
            Ok(Some(moved)) => insert_memory_entry(&mut tx, head.project_id, &new)
                .await
                .map(|inserted| inserted.map(|created| (moved, created))),
            Ok(None) => Ok(None),
            Err(err) => Err(err),
        };
        let (moved, created) = match written {
            Ok(Some(pair)) => pair,
            // Impossible: the old row is locked `FOR UPDATE`, and its project is held by the
            // row's own foreign key.
            Ok(None) => {
                return Err(StoreError::Backend(format!(
                    "memory entry `{old}` or its project `{}` vanished under the row lock this \
                     transaction holds",
                    head.project_id
                )));
            }
            Err(err) => {
                tx.rollback().await.map_err(map_sqlx)?;
                return Err(memory_write_refused(
                    &self.pool,
                    err,
                    head.project_id,
                    new.subject.as_str(),
                    old,
                    Some(new.id),
                )
                .await);
            }
        };

        tx.commit().await.map_err(map_sqlx)?;
        Ok(MemorySupersede::Superseded {
            old: moved,
            new: created,
        })
    }

    /// One transaction (MOD-164 D4): the step `FOR NO KEY UPDATE`, then `step_scope` (`FOR
    /// SHARE` on the step and its run), the capture-stage check, the evidence check, the cap, then
    /// the folded subject's live holder `FOR UPDATE`. The first lock serializes two writes on one
    /// step, so the cap's count cannot be read twice before either inserts (review L2); it is taken
    /// before `step_scope`, never as an upgrade after it: two transactions both holding `FOR
    /// SHARE` would deadlock upgrading. `FOR NO KEY UPDATE` leaves the step's `FOR KEY SHARE`
    /// (the foreign keys' lock) free. A holder [`run_memory_held_by_a_person`] answers
    /// `PersonHolds`; with `new.supersedes` set, a holder (locked) that is not that entry at that
    /// version, or none, is [`MEMORY_SUPERSEDE_MOVED`]; any other is superseded by
    /// `apply_memory_edit` before the new entry is inserted (`superseded_by`'s FK is deferred to
    /// `COMMIT`). Any refusal rolls back, then `memory_write_refused` names it.
    pub(super) async fn write_run_memory_impl(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite> {
        let evidence = serde_json::to_value(&new.evidence).map_err(|err| {
            StoreError::Backend(format!("memory evidence did not serialise: {err}"))
        })?;
        let cited: Vec<Uuid> = new
            .evidence
            .citations
            .iter()
            .map(|citation| citation.step_id.as_uuid())
            .collect();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query!(
            "SELECT 1 AS one FROM run_step WHERE id = $1 FOR NO KEY UPDATE",
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        let facts = capture_facts(&mut tx, step).await?;
        if facts.role != StepRole::Stage
            || !matches!(
                facts.node_key.as_deref(),
                Some(CAPTURE_KEY | REVALIDATE_KEY)
            )
        {
            return Err(StoreError::Constraint(
                MEMORY_NEEDS_A_CAPTURE_STEP.to_owned(),
            ));
        }
        let inside = sqlx::query_scalar!(
            r#"
            SELECT cardinality($2::uuid[]) > 0
               AND NOT EXISTS (
                   SELECT 1 FROM unnest($2::uuid[]) AS c(id)
                    WHERE NOT EXISTS (
                          SELECT 1 FROM run_step s WHERE s.id = c.id AND s.run_id = $1))
                AS "inside!"
            "#,
            scope.run.as_uuid(),
            &cited,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !inside {
            return Err(StoreError::Constraint(
                MEMORY_EVIDENCE_OUTSIDE_THE_RUN.to_owned(),
            ));
        }
        if let Some(pin) = &new.pin {
            if !memory_pin_is_well_formed(pin) {
                return Err(StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()));
            }
            let project = sqlx::query_scalar!(
                r#"SELECT project_id AS "project_id: ProjectId" FROM repo WHERE id = $1 FOR KEY SHARE"#,
                pin.repo_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if project != Some(scope.project) {
                return Err(StoreError::Constraint(
                    MEMORY_PIN_OUTSIDE_THE_PROJECT.to_owned(),
                ));
            }
        }
        let cited = match scope.item {
            Some(item) => sqlx::query_as!(
                RequirementStamp,
                r#"
                SELECT r.id AS "requirement_id: RequirementId", r.key, r.version
                  FROM item_requirement c JOIN requirement r ON r.id = c.requirement_id
                 WHERE c.item_id = $1 AND c.deleted_at IS NULL
                "#,
                item.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            None => Vec::new(),
        };
        let carry: Vec<Uuid> = new.carry_stamps.iter().map(|id| id.as_uuid()).collect();
        let carried = sqlx::query_as!(
            RequirementStamp,
            r#"
            SELECT r.id AS "requirement_id: RequirementId", r.key, r.version
              FROM unnest($1::uuid[]) WITH ORDINALITY AS c(id, ord)
              JOIN requirement r ON r.id = c.id
             ORDER BY c.ord
            "#,
            &carry,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let stamps = serde_json::to_value(run_memory_carried_stamps(
            run_memory_stamps(&new.requirements, &cited),
            &carried,
        ))
        .map_err(|err| StoreError::Backend(format!("memory stamps did not serialise: {err}")))?;
        if facts.written >= i64::from(MEMORY_RUN_WRITE_CAP) {
            return Ok(RunMemoryWrite::CapReached {
                cap: MEMORY_RUN_WRITE_CAP,
            });
        }
        let holder = sqlx::query!(
            r#"
            SELECT id             AS "id: MemoryEntryId",
                   source         AS "source: MemorySource",
                   person_touched,
                   version
              FROM memory_entry
             WHERE project_id = $1 AND state IN ('active','suspect')
               AND lower(btrim(subject)) = lower(btrim($2::text))
             ORDER BY id LIMIT 1
               FOR UPDATE
            "#,
            scope.project.as_uuid(),
            new.subject.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // MOD-166 M2 D3: an amend supersedes exactly the entry, at exactly the version, it read;
        // a person's holder still answers `PersonHolds` below, first.
        if let Some(expected) = new.supersedes {
            let held = holder.as_ref().is_some_and(|holder| {
                run_memory_held_by_a_person(holder.source, holder.person_touched)
            });
            if !held && holder.as_ref().map(|holder| (holder.id, holder.version)) != Some(expected)
            {
                return Err(StoreError::Constraint(MEMORY_SUPERSEDE_MOVED.to_owned()));
            }
        }
        let old = match holder {
            Some(holder) if run_memory_held_by_a_person(holder.source, holder.person_touched) => {
                return Ok(RunMemoryWrite::PersonHolds {
                    existing: holder.id,
                });
            }
            Some(holder) => {
                let edit = MemoryEdit::superseded_by(new.id, facts.started_by, facts.lease_box_id);
                match apply_memory_edit(&mut tx, holder.id, edit).await {
                    Ok(Some(moved)) => Ok(Some(moved)),
                    Ok(None) => {
                        return Err(StoreError::Backend(format!(
                            "memory entry `{}` vanished under the row lock this transaction holds",
                            holder.id
                        )));
                    }
                    Err(err) => Err(err),
                }
            }
            None => Ok(None),
        };
        let written = match old {
            Ok(old) => {
                insert_run_memory_entry(&mut tx, &scope, step, &facts, &new, &evidence, &stamps)
                    .await
                    .map(|created| (old, created))
            }
            Err(err) => Err(err),
        };
        let (old, created) = match written {
            Ok(pair) => pair,
            Err(err) => {
                tx.rollback().await.map_err(map_sqlx)?;
                return Err(memory_write_refused(
                    &self.pool,
                    err,
                    scope.project,
                    new.subject.as_str(),
                    new.id,
                    Some(new.id),
                )
                .await);
            }
        };
        tx.commit().await.map_err(map_sqlx)?;
        Ok(match old {
            Some(old) => RunMemoryWrite::Superseded { old, new: created },
            None => RunMemoryWrite::Created(created),
        })
    }

    // ---- MOD-166 M1: memory freshness (blueprint D4) ------------------------------------------

    /// One read; an id with no row is absent.
    pub(super) async fn requirement_versions_impl(
        &self,
        ids: &[RequirementId],
    ) -> Result<BTreeMap<RequirementId, i32>> {
        let ids: Vec<Uuid> = ids.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"SELECT id AS "id: RequirementId", version FROM requirement WHERE id = ANY($1)"#,
            &ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(|row| (row.id, row.version)).collect())
    }

    /// `memory_cas_head`'s three decisions, then an `active` head (and an untrusted one for
    /// `usage`), then one statement: `suspect` with why and since, and the sweep's authorless
    /// `suspect_<reason>` revision.
    pub(super) async fn flag_memory_suspect_impl(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            state: Some(MemoryState::Suspect),
            suspect: Some(Some((reason, at.trunc_subsecs(TIMESTAMPTZ_DIGITS)))),
            gate: if reason == SuspectReason::Usage {
                MemoryGate::ActiveUntrusted
            } else {
                MemoryGate::Active
            },
            box_id,
            ..MemoryEdit::untouched(match reason {
                SuspectReason::Pin => "suspect_pin",
                SuspectReason::Requirement => "suspect_requirement",
                SuspectReason::Usage => "suspect_usage",
            })
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// `memory_cas_head`'s three decisions, then [`memory_auto_retirable`] on the locked head,
    /// then one statement: `retired`, the suspicion and `confirmed_at` kept, and the sweep's
    /// authorless `auto_retired` revision.
    pub(super) async fn auto_retire_memory_impl(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            state: Some(MemoryState::Retired),
            gate: MemoryGate::AutoRetirable {
                period,
                at: at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
            },
            box_id,
            ..MemoryEdit::untouched("auto_retired")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// A blank commit refused before anything is read, then `memory_cas_head`'s three
    /// decisions, then a pin to move on an unpinned entry, then one statement: `active`, the
    /// suspicion cleared, the stamps re-stamped from `requirement` (a gone one dropped), the
    /// baseline set to the counters, `confirmed_at = now()`, person-touched, the pin's commit
    /// (trimmed) and box moved if asked, and the `reconfirmed` revision.
    pub(super) async fn reconfirm_memory_entry_impl(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reconfirm: MemoryReconfirm,
    ) -> Result<MemoryUpdate> {
        let pin_commit = match reconfirm.pin_commit.as_deref() {
            Some(raw) => Some(
                memory_pin_commit(raw)
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned(),
            ),
            None => None,
        };
        let edit = MemoryEdit {
            state: Some(MemoryState::Active),
            restamp: true,
            touch: MemoryTouch::Always,
            suspect: Some(None),
            pin_commit: pin_commit.map(|commit| (commit, reconfirm.box_id)),
            restamp_requirements: true,
            rebaseline: true,
            author_id: Some(reconfirm.author_id),
            box_id: reconfirm.box_id,
            ..MemoryEdit::untouched("reconfirmed")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// One transaction (MOD-166 M2 D4): a blank commit refused before anything is read, then
    /// `step_scope`'s fence (`FOR SHARE` on the step and its run), the revalidate-stage check,
    /// then `memory_cas_head`'s decisions with the run's project: another project's entry is
    /// `NotFound` straight after the row is locked, before its version, history or state is
    /// looked at; then the divergence and the closed entry, the answer's gate and one
    /// statement: the run's lease box on the revision, no author, and `person_touched` and
    /// `trusted` untouched.
    pub(super) async fn revalidate_memory_entry_impl(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> Result<MemoryUpdate> {
        let pin_commit = match &answer {
            MemoryRevalidation::Reconfirm {
                pin_commit: Some(raw),
            } => Some(
                memory_pin_commit(raw)
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned(),
            ),
            _ => None,
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        let facts = capture_facts(&mut tx, step).await?;
        if facts.role != StepRole::Stage || facts.node_key.as_deref() != Some(REVALIDATE_KEY) {
            return Err(StoreError::Constraint(
                MEMORY_NEEDS_A_REVALIDATE_STEP.to_owned(),
            ));
        }
        let box_id = facts.lease_box_id;
        let edit = match answer {
            MemoryRevalidation::Reconfirm { .. } => MemoryEdit {
                state: Some(MemoryState::Active),
                restamp: true,
                suspect: Some(None),
                pin_commit: pin_commit.map(|commit| (commit, box_id)),
                restamp_requirements: true,
                rebaseline: true,
                box_id,
                ..MemoryEdit::untouched("revalidated")
            },
            MemoryRevalidation::Retire => MemoryEdit {
                state: Some(MemoryState::Retired),
                gate: MemoryGate::SuspectModelRetirable,
                box_id,
                ..MemoryEdit::untouched("revalidation_retired")
            },
            MemoryRevalidation::Decline { note } => MemoryEdit {
                suspect_note: Some(note.into_string()),
                gate: MemoryGate::Suspect,
                box_id,
                ..MemoryEdit::untouched("revalidation_declined")
            },
        };
        revise_memory_entry_on(
            &self.pool,
            tx,
            id,
            expected_version,
            edit,
            None,
            Some(scope.project),
        )
        .await
    }

    /// `memory_cas_head`'s three decisions, then one statement: `trusted` as asked,
    /// person-touched, and a `trusted` or `untrusted` revision, whether or not the mark moved.
    pub(super) async fn set_memory_trusted_impl(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        trusted: bool,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            touch: MemoryTouch::Always,
            trusted: Some(trusted),
            author_id: Some(author_id),
            box_id,
            ..MemoryEdit::untouched(if trusted { "trusted" } else { "untrusted" })
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// One transaction (MOD-166 M3 D3): `memory_cas_head`'s three decisions, then a person's
    /// entry, a set pin's shape and repo (`FOR KEY SHARE`, as a capture's; a kept or cleared pin
    /// checks nothing), the keys' count and one read of the project's requirements that have them
    /// (`FOR SHARE`, in id order), then one statement that replaces the stamps, sets or clears the
    /// pin unless it is kept, and writes the `facts_set` revision; the author and the box fail its
    /// foreign keys.
    ///
    /// Lock order (R1a L1): the pin's repo before the entry, as a project delete's cascade takes
    /// them (repo, then the entry's `pin_repo_id SET NULL`); read first, judged after the head.
    pub(super) async fn set_memory_facts_impl(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let pin_project = match &facts.pin {
            MemoryPinChange::Set(pin) => sqlx::query_scalar!(
                r#"SELECT project_id AS "project_id: ProjectId" FROM repo WHERE id = $1 FOR KEY SHARE"#,
                pin.repo_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            MemoryPinChange::Keep | MemoryPinChange::Clear => None,
        };
        let head = match memory_cas_head(&mut tx, id, expected_version, None).await? {
            Ok(head) => head,
            Err((head, ancestor)) => return Ok(MemoryUpdate::Diverged { head, ancestor }),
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
                if pin_project != Some(head.project_id) {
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
        let keys = memory_fact_keys(&facts.requirement_keys).map_err(StoreError::Constraint)?;
        let found = sqlx::query_as!(
            RequirementStamp,
            r#"
            SELECT r.id AS "requirement_id: RequirementId", r.key, r.version
              FROM requirement r
             WHERE r.project_id = $1 AND r.key = ANY($2::text[])
             ORDER BY r.id
               FOR SHARE
            "#,
            head.project_id.as_uuid(),
            &keys[..],
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let stamps = keys
            .iter()
            .map(|key| {
                found
                    .iter()
                    .find(|row| &row.key == key)
                    .cloned()
                    .ok_or_else(|| StoreError::Constraint(memory_stamp_unknown(key)))
            })
            .collect::<Result<Vec<_>>>()?;
        let stamps = serde_json::to_value(stamps).map_err(|err| {
            StoreError::Backend(format!("memory stamps did not serialise: {err}"))
        })?;
        let edit = MemoryEdit {
            set_pin: pin,
            set_stamps: Some(stamps),
            author_id: Some(author_id),
            box_id,
            ..MemoryEdit::untouched("facts_set")
        };
        revise_memory_entry_on(&self.pool, tx, id, expected_version, edit, None, None).await
    }

    /// One statement (MOD-166 M3 D2): the entry's project's newest `MEMORY_SHOWINGS_SCAN_RUNS`
    /// runs, each step of theirs whose `trim_record.memory.shown` is an array with an element
    /// whose `id` is the entry's text (`tally_memory_usage`'s guard), grouped per run, newest
    /// first, at most `MEMORY_SHOWINGS_MAX`. No index serves `run(project_id, queued_at)`; the
    /// bound keeps the sort small (plan A12, display only).
    pub(super) async fn memory_showings_impl(
        &self,
        id: MemoryEntryId,
    ) -> Result<Vec<MemoryShowing>> {
        let scan = i64::try_from(MEMORY_SHOWINGS_SCAN_RUNS)
            .map_err(|err| StoreError::Backend(format!("scan bound: {err}")))?;
        let max = i64::try_from(MEMORY_SHOWINGS_MAX)
            .map_err(|err| StoreError::Backend(format!("row bound: {err}")))?;
        let rows = sqlx::query!(
            r#"
            WITH recent AS (
                SELECT r.id, r.item_id, r.status, r.queued_at
                  FROM run r
                 WHERE r.project_id = (SELECT m.project_id FROM memory_entry m WHERE m.id = $1)
                 ORDER BY r.queued_at DESC, r.id DESC
                 LIMIT $2
            ), shown AS (
                SELECT s.run_id,
                       count(*)::int                                     AS steps,
                       (count(*) FILTER (WHERE s.status = 'failed'))::int AS failed
                  FROM recent c
                  JOIN run_step s ON s.run_id = c.id
                 WHERE EXISTS (
                       SELECT 1
                         FROM jsonb_array_elements(
                              CASE WHEN jsonb_typeof(s.trim_record -> 'memory' -> 'shown') = 'array'
                                   THEN s.trim_record -> 'memory' -> 'shown'
                                   ELSE '[]'::jsonb END) AS e(value)
                        WHERE e.value ->> 'id' = $1::uuid::text)
                 GROUP BY s.run_id
            )
            SELECT c.id        AS "run_id!: RunId",
                   c.item_id   AS "item_id?: ItemId",
                   i.key       AS "item_key?",
                   c.status    AS "status!: RunStatus",
                   c.queued_at AS "queued_at!",
                   w.steps     AS "steps!",
                   w.failed    AS "failed!"
              FROM shown w
              JOIN recent c ON c.id = w.run_id
              LEFT JOIN item i ON i.id = c.item_id
             ORDER BY c.queued_at DESC, c.id DESC
             LIMIT $3
            "#,
            id.as_uuid(),
            scan,
            max,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| MemoryShowing {
                run_id: row.run_id,
                item_id: row.item_id,
                item_key: row.item_key,
                status: row.status,
                queued_at: row.queued_at,
                steps: row.steps,
                failed: row.failed,
            })
            .collect())
    }
}

/// MOD-166 D3: which entries a writer marks `person_touched` (`MemStore`'s twin).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MemoryTouch {
    /// None (the sweep's writers, retire, supersede).
    Never,
    /// A run's entry only (an amend: a person's entry is the person's whatever the mark says,
    /// review L5).
    RunEntry,
    /// Any entry (a re-confirm, a trust mark).
    Always,
}

/// MOD-166 D4: what a memory writer requires of the live head, after the compare-and-set
/// (`MemStore`'s twin, so both stores refuse alike).
#[derive(Clone, Copy)]
pub(super) enum MemoryGate {
    /// Any live entry.
    Live,
    /// An `active` entry (the sweep's pin and requirement flags).
    Active,
    /// An `active` entry no person trusted (the sweep's usage flag, review L7).
    ActiveUntrusted,
    /// A `suspect` entry (a model's decline).
    Suspect,
    /// A `suspect` entry [`memory_model_retirable`] (a model's retire).
    SuspectModelRetirable,
    /// [`memory_auto_retirable`] at `at` after `period` (the sweep's auto-retire).
    AutoRetirable {
        period: TimeDelta,
        at: DateTime<Utc>,
    },
}

impl MemoryEdit {
    /// Every column left alone under a live gate; each writer overrides what it moves.
    pub(super) const fn untouched(reason: &'static str) -> Self {
        Self {
            kind: None,
            subject: None,
            body: None,
            state: None,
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
            reason,
        }
    }

    /// The old half of a supersede (plan D6), by `author_id` on `box_id`.
    pub(super) fn superseded_by(
        new: MemoryEntryId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Self {
        Self {
            state: Some(MemoryState::Superseded),
            superseded_by: Some(new),
            author_id: Some(author_id),
            box_id,
            ..Self::untouched("superseded")
        }
    }

    /// The refusal [`MemoryEdit::gate`] and a pin move add on `head` (MOD-166 D4), in
    /// `MemStore`'s order: the gate, then a pin to move on an unpinned entry.
    pub(super) fn refusal(&self, head: &MemoryEntry) -> Option<&'static str> {
        match self.gate {
            MemoryGate::Active | MemoryGate::ActiveUntrusted
                if head.state != MemoryState::Active =>
            {
                return Some(MEMORY_ENTRY_NOT_ACTIVE);
            }
            MemoryGate::ActiveUntrusted if head.freshness.trusted => {
                return Some(MEMORY_ENTRY_TRUSTED);
            }
            MemoryGate::Suspect | MemoryGate::SuspectModelRetirable
                if head.state != MemoryState::Suspect =>
            {
                return Some(MEMORY_ENTRY_NOT_SUSPECT);
            }
            MemoryGate::SuspectModelRetirable if !memory_model_retirable(head) => {
                return Some(MEMORY_NOT_MODEL_RETIRABLE);
            }
            MemoryGate::AutoRetirable { period, at }
                if !memory_auto_retirable(head, period, at) =>
            {
                return Some(MEMORY_NOT_AUTO_RETIRABLE);
            }
            _ => {}
        }
        (self.pin_commit.is_some() && head.freshness.pin.is_none())
            .then_some(MEMORY_ENTRY_HAS_NO_PIN)
    }
}

/// The seam's first three decisions for an amend, a retire or a supersede, on the caller's
/// transaction: the row is locked `FOR UPDATE`, so nothing moves between them and the write.
///
/// NotFound (no such entry, or with `only_project` `Some`, an entry of another project, as if it
/// did not exist: MOD-166 M2 review R1a S1), then divergence (`Ok(Err((head, ancestor)))`: the
/// revision at `expected_version`; a token that names no revision is `NotFound { entity:
/// "memory_entry_revision" }`, as for `requirement_revision`), then a closed entry
/// ([`memory_entry_closed`]).
pub(super) async fn memory_cas_head(
    conn: &mut PgConnection,
    id: MemoryEntryId,
    expected_version: i32,
    only_project: Option<ProjectId>,
) -> Result<core::result::Result<MemoryEntry, (MemoryEntry, MemoryRevision)>> {
    let Some(head) = sqlx::query_as!(
        MemoryEntryRow,
        r#"
        SELECT id            AS "id: MemoryEntryId",
               project_id    AS "project_id: ProjectId",
               kind          AS "kind: MemoryKind",
               subject,
               body,
               state         AS "state: MemoryState",
               version,
               confirmed_at,
               superseded_by AS "superseded_by: MemoryEntryId",
               created_by    AS "created_by: UserId",
               created_at,
               updated_at,
               source        AS "source: MemorySource",
               run_id        AS "run_id: RunId",
               step_id       AS "step_id: StepId",
               item_id       AS "item_id: ItemId",
               agent_id      AS "agent_id: AgentId",
               model,
               commit_hash,
               evidence      AS "evidence: Json<MemoryEvidence>",
               shown_steps,
               shown_done,
               shown_failed,
               trusted,
               person_touched,
               suspect_reason AS "suspect_reason: SuspectReason",
               suspect_since,
               suspect_note,
               pin_repo_id   AS "pin_repo_id: RepoId",
               pin_commit,
               pin_paths,
               pin_box_id    AS "pin_box_id: BoxId",
               requirement_stamps AS "requirement_stamps: Json<Vec<RequirementStamp>>",
               baseline_shown,
               baseline_failed
          FROM memory_entry WHERE id = $1 FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .map(MemoryEntry::from)
    .filter(|head| only_project.is_none_or(|project| head.project_id == project)) else {
        return Err(StoreError::NotFound {
            entity: "memory_entry",
            id: id.to_string(),
        });
    };

    if head.version != expected_version {
        let ancestor = sqlx::query_as!(
            MemoryRevision,
            r#"
            SELECT entry_id  AS "entry_id: MemoryEntryId",
                   version,
                   kind      AS "kind: MemoryKind",
                   subject,
                   body,
                   state     AS "state: MemoryState",
                   author_id AS "author_id: UserId",
                   box_id    AS "box_id: BoxId",
                   reason,
                   created_at
              FROM memory_entry_revision WHERE entry_id = $1 AND version = $2
            "#,
            id.as_uuid(),
            expected_version,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "memory_entry_revision",
            id: format!("{id}@{expected_version}"),
        })?;
        return Ok(Err((head, ancestor)));
    }
    if !head.state.is_live() {
        return Err(StoreError::Constraint(memory_entry_closed(id, head.state)));
    }
    Ok(Ok(head))
}

/// One statement under [`memory_cas_head`]'s lock: the row moves to `version + 1` and the
/// revision at that version is written (`revise_requirement`'s `u`/`v` shape). `None` only if the
/// locked row is gone, which the lock rules out; the caller answers that as a backend fault.
pub(super) async fn apply_memory_edit(
    conn: &mut PgConnection,
    id: MemoryEntryId,
    edit: MemoryEdit,
) -> core::result::Result<Option<MemoryEntry>, sqlx::Error> {
    let set_pin = edit.set_pin.as_ref().and_then(Option::as_ref);
    sqlx::query_as!(
        MemoryEntryRow,
        r#"
        WITH u AS (
            UPDATE memory_entry SET
                kind          = COALESCE($2, kind),
                subject       = COALESCE($3, subject),
                body          = COALESCE($4, body),
                state         = COALESCE($5, state),
                superseded_by = COALESCE($6, superseded_by),
                confirmed_at  = CASE WHEN $7::boolean THEN now() ELSE confirmed_at END,
                person_touched = person_touched OR $11::boolean
                                 OR ($19::boolean AND source = 'run'),
                suspect_reason = CASE WHEN $12::boolean THEN $13::text ELSE suspect_reason END,
                suspect_since = CASE WHEN $12::boolean THEN $14::timestamptz
                                     ELSE suspect_since END,
                trusted       = COALESCE($15::boolean, trusted),
                pin_repo_id   = CASE WHEN $22::boolean THEN $23::uuid ELSE pin_repo_id END,
                pin_commit    = CASE WHEN $22::boolean THEN $24::text
                                     WHEN $16::text IS NOT NULL AND pin_commit IS NOT NULL
                                     THEN $16::text ELSE pin_commit END,
                pin_paths     = CASE WHEN $22::boolean THEN $25::text[] ELSE pin_paths END,
                pin_box_id    = CASE WHEN $22::boolean THEN $26::uuid
                                     WHEN $16::text IS NOT NULL AND pin_commit IS NOT NULL
                                     THEN $17::uuid ELSE pin_box_id END,
                requirement_stamps = CASE WHEN $18::boolean THEN COALESCE((
                    SELECT jsonb_agg(jsonb_build_object('requirement_id', r.id, 'key', r.key,
                                                        'version', r.version) ORDER BY s.ord)
                      FROM jsonb_array_elements(memory_entry.requirement_stamps)
                           WITH ORDINALITY AS s(stamp, ord)
                      JOIN requirement r ON r.id = (s.stamp->>'requirement_id')::uuid),
                    '[]'::jsonb)
                    WHEN $27::jsonb IS NOT NULL THEN $27::jsonb
                    ELSE requirement_stamps END,
                baseline_shown = CASE WHEN $20::boolean THEN shown_steps ELSE baseline_shown END,
                baseline_failed = CASE WHEN $20::boolean THEN shown_failed
                                       ELSE baseline_failed END,
                suspect_note  = $21::text,
                version       = version + 1
             WHERE id = $1
            RETURNING id, project_id, kind, subject, body, state, version, confirmed_at,
                      superseded_by, created_by, created_at, updated_at, source, run_id,
                      step_id, item_id, agent_id, model, commit_hash, evidence, shown_steps,
                      shown_done, shown_failed, trusted, person_touched, suspect_reason,
                      suspect_since, suspect_note, pin_repo_id, pin_commit, pin_paths,
                      pin_box_id,
                      requirement_stamps, baseline_shown, baseline_failed
        ), v AS (
            INSERT INTO memory_entry_revision (entry_id, version, kind, subject, body, state,
                                               author_id, box_id, reason)
            SELECT id, version, kind, subject, body, state, $8, $9, $10 FROM u
            RETURNING entry_id
        )
        SELECT u.id            AS "id!: MemoryEntryId",
               u.project_id    AS "project_id!: ProjectId",
               u.kind          AS "kind!: MemoryKind",
               u.subject       AS "subject!",
               u.body          AS "body!",
               u.state         AS "state!: MemoryState",
               u.version       AS "version!",
               u.confirmed_at  AS "confirmed_at!",
               u.superseded_by AS "superseded_by: MemoryEntryId",
               u.created_by    AS "created_by!: UserId",
               u.created_at    AS "created_at!",
               u.updated_at    AS "updated_at!",
               u.source        AS "source!: MemorySource",
               u.run_id        AS "run_id: RunId",
               u.step_id       AS "step_id: StepId",
               u.item_id       AS "item_id: ItemId",
               u.agent_id      AS "agent_id: AgentId",
               u.model         AS "model",
               u.commit_hash   AS "commit_hash",
               u.evidence      AS "evidence: Json<MemoryEvidence>",
               u.shown_steps   AS "shown_steps!",
               u.shown_done    AS "shown_done!",
               u.shown_failed  AS "shown_failed!",
               u.trusted       AS "trusted!",
               u.person_touched AS "person_touched!",
               u.suspect_reason AS "suspect_reason?: SuspectReason",
               u.suspect_since AS "suspect_since?",
               u.suspect_note  AS "suspect_note?",
               u.pin_repo_id   AS "pin_repo_id?: RepoId",
               u.pin_commit    AS "pin_commit?",
               u.pin_paths     AS "pin_paths?",
               u.pin_box_id    AS "pin_box_id?: BoxId",
               u.requirement_stamps AS "requirement_stamps!: Json<Vec<RequirementStamp>>",
               u.baseline_shown AS "baseline_shown!",
               u.baseline_failed AS "baseline_failed!"
          FROM u, v
        "#,
        id.as_uuid(),
        edit.kind.map(MemoryKind::as_str),
        edit.subject,
        edit.body,
        edit.state.map(MemoryState::as_str),
        edit.superseded_by.map(MemoryEntryId::as_uuid),
        edit.restamp,
        edit.author_id.map(UserId::as_uuid),
        edit.box_id.map(BoxId::as_uuid),
        edit.reason,
        edit.touch == MemoryTouch::Always,
        edit.suspect.is_some(),
        edit.suspect.flatten().map(|(reason, _)| reason.as_str()),
        edit.suspect.flatten().map(|(_, since)| since),
        edit.trusted,
        edit.pin_commit.as_ref().map(|(commit, _)| commit.as_str()),
        edit.pin_commit
            .as_ref()
            .and_then(|(_, box_id)| *box_id)
            .map(BoxId::as_uuid),
        edit.restamp_requirements,
        edit.touch == MemoryTouch::RunEntry,
        edit.rebaseline,
        edit.suspect_note,
        edit.set_pin.is_some(),
        set_pin.and_then(|pin| pin.repo_id).map(RepoId::as_uuid),
        set_pin.map(|pin| pin.commit.as_str()),
        set_pin.map(|pin| pin.paths.as_slice()),
        set_pin.and_then(|pin| pin.box_id).map(BoxId::as_uuid),
        edit.set_stamps,
    )
    .fetch_optional(&mut *conn)
    .await
    .map(|row| row.map(MemoryEntry::from))
}

/// One statement: the row and its revision 1, `reason = 'created'` (`mint_requirement`'s shape).
/// `None` when there is no such project. Shared by create and supersede, so both run one
/// statement text.
pub(super) async fn insert_memory_entry(
    conn: &mut PgConnection,
    project: ProjectId,
    new: &NewMemoryEntry,
) -> core::result::Result<Option<MemoryEntry>, sqlx::Error> {
    sqlx::query_as!(
        MemoryEntryRow,
        r#"
        WITH p AS (SELECT id FROM project WHERE id = $1),
             e AS (
            INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by, source)
            SELECT $2, p.id, $3, $4, $5, $6, 'person' FROM p
            RETURNING id, project_id, kind, subject, body, state, version, confirmed_at,
                      superseded_by, created_by, created_at, updated_at, source, run_id,
                      step_id, item_id, agent_id, model, commit_hash, evidence, shown_steps,
                      shown_done, shown_failed, trusted, person_touched, suspect_reason,
                      suspect_since, suspect_note, pin_repo_id, pin_commit, pin_paths,
                      pin_box_id,
                      requirement_stamps, baseline_shown, baseline_failed
        ), v AS (
            INSERT INTO memory_entry_revision (entry_id, version, kind, subject, body, state,
                                               author_id, box_id, reason)
            SELECT id, version, kind, subject, body, state, $6, $7, 'created' FROM e
            RETURNING entry_id
        )
        SELECT e.id            AS "id!: MemoryEntryId",
               e.project_id    AS "project_id!: ProjectId",
               e.kind          AS "kind!: MemoryKind",
               e.subject       AS "subject!",
               e.body          AS "body!",
               e.state         AS "state!: MemoryState",
               e.version       AS "version!",
               e.confirmed_at  AS "confirmed_at!",
               e.superseded_by AS "superseded_by: MemoryEntryId",
               e.created_by    AS "created_by!: UserId",
               e.created_at    AS "created_at!",
               e.updated_at    AS "updated_at!",
               e.source        AS "source!: MemorySource",
               e.run_id        AS "run_id: RunId",
               e.step_id       AS "step_id: StepId",
               e.item_id       AS "item_id: ItemId",
               e.agent_id      AS "agent_id: AgentId",
               e.model         AS "model",
               e.commit_hash   AS "commit_hash",
               e.evidence      AS "evidence: Json<MemoryEvidence>",
               e.shown_steps   AS "shown_steps!",
               e.shown_done    AS "shown_done!",
               e.shown_failed  AS "shown_failed!",
               e.trusted       AS "trusted!",
               e.person_touched AS "person_touched!",
               e.suspect_reason AS "suspect_reason?: SuspectReason",
               e.suspect_since AS "suspect_since?",
               e.suspect_note  AS "suspect_note?",
               e.pin_repo_id   AS "pin_repo_id?: RepoId",
               e.pin_commit    AS "pin_commit?",
               e.pin_paths     AS "pin_paths?",
               e.pin_box_id    AS "pin_box_id?: BoxId",
               e.requirement_stamps AS "requirement_stamps!: Json<Vec<RequirementStamp>>",
               e.baseline_shown AS "baseline_shown!",
               e.baseline_failed AS "baseline_failed!"
          FROM e, v
        "#,
        project.as_uuid(),
        new.id.as_uuid(),
        new.kind.as_str(),
        new.subject.as_str(),
        new.body.as_str(),
        new.created_by.as_uuid(),
        new.box_id.map(BoxId::as_uuid),
    )
    .fetch_optional(&mut *conn)
    .await
    .map(|row| row.map(MemoryEntry::from))
}

/// A memory write's refusal in `MemStore`'s sentences (`persona_name_taken`'s rule, plus one
/// read, blueprint P-4). Run it **after** the caller rolled back: the lookup goes through `pool`.
///
/// - `memory_entry_pkey` is the new entry's duplicate id: [`already_exists`]. So is
///   `chk_memory_entry_superseded_by` when a supersede names the old entry's own id as the new one.
/// - `uq_memory_entry_live_subject`'s `23505` names only the folded key, so the live holder of
///   `subject`'s fold in `project`, other than `except`, is read back and named
///   ([`memory_subject_taken`] with the holder's stored subject). If none is left (it was closed
///   in between), the raw refusal stands.
/// - Anything else goes through [`map_sqlx`].
pub(super) async fn memory_write_refused(
    pool: &sqlx::PgPool,
    err: sqlx::Error,
    project: ProjectId,
    subject: &str,
    except: MemoryEntryId,
    new_id: Option<MemoryEntryId>,
) -> StoreError {
    let constraint = match &err {
        sqlx::Error::Database(db) => db.constraint().map(str::to_owned),
        _ => None,
    };
    match (constraint.as_deref(), new_id) {
        (Some("memory_entry_pkey"), Some(new_id)) => {
            StoreError::Constraint(already_exists("memory_entry", new_id))
        }
        (Some("chk_memory_entry_superseded_by"), Some(new_id)) if new_id == except => {
            StoreError::Constraint(already_exists("memory_entry", new_id))
        }
        (Some("uq_memory_entry_live_subject"), _) => {
            let holder = sqlx::query!(
                r#"
                SELECT id AS "id: MemoryEntryId", subject
                  FROM memory_entry
                 WHERE project_id = $1 AND state IN ('active','suspect')
                   AND lower(btrim(subject)) = lower(btrim($2::text)) AND id <> $3
                 ORDER BY id LIMIT 1
                "#,
                project.as_uuid(),
                subject,
                except.as_uuid(),
            )
            .fetch_optional(pool)
            .await;
            match holder {
                Ok(Some(holder)) => {
                    StoreError::Constraint(memory_subject_taken(&holder.subject, holder.id))
                }
                Ok(None) => map_sqlx(err),
                Err(lookup) => map_sqlx(lookup),
            }
        }
        _ => map_sqlx(err),
    }
}

/// [`CaptureFacts`] of `step`, on the caller's transaction after [`step_scope`] locked the step
/// and its run. `idx_memory_entry_step` serves the count.
pub(super) async fn capture_facts(conn: &mut PgConnection, step: StepId) -> Result<CaptureFacts> {
    sqlx::query_as!(
        CaptureFacts,
        r#"
        SELECT s.role         AS "role: StepRole",
               s.node_key,
               s.agent_id     AS "agent_id: AgentId",
               s.model,
               r.started_by   AS "started_by: UserId",
               r.lease_box_id AS "lease_box_id: BoxId",
               (SELECT count(*) FROM memory_entry m WHERE m.step_id = s.id) AS "written!"
          FROM run_step s JOIN run r ON r.id = s.run_id
         WHERE s.id = $1
        "#,
        step.as_uuid(),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)
}

/// One statement: a run's entry (`source = 'run'`, its provenance stamped from `facts` and
/// `scope`) and its revision 1, `reason = 'created'`, by the run's starter on its lease box
/// (MOD-164 D4; [`insert_memory_entry`]'s shape). `new.pin`, if any, is stored with the lease
/// box as its box, and `stamps` (MOD-166 D4 step 3b) as the requirement stamps.
pub(super) async fn insert_run_memory_entry(
    conn: &mut PgConnection,
    scope: &StepScope,
    step: StepId,
    facts: &CaptureFacts,
    new: &NewRunMemory,
    evidence: &Value,
    stamps: &Value,
) -> core::result::Result<MemoryEntry, sqlx::Error> {
    sqlx::query_as!(
        MemoryEntryRow,
        r#"
        WITH e AS (
            INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by, source,
                                      run_id, step_id, item_id, agent_id, model, commit_hash,
                                      evidence, pin_repo_id, pin_commit, pin_paths, pin_box_id,
                                      requirement_stamps)
            VALUES ($1, $2, $3, $4, $5, $6, 'run', $7, $8, $9, $10, $11, $12, $13, $15, $16,
                    $17, CASE WHEN $16::text IS NULL THEN NULL ELSE $14::uuid END, $18)
            RETURNING id, project_id, kind, subject, body, state, version, confirmed_at,
                      superseded_by, created_by, created_at, updated_at, source, run_id,
                      step_id, item_id, agent_id, model, commit_hash, evidence, shown_steps,
                      shown_done, shown_failed, trusted, person_touched, suspect_reason,
                      suspect_since, suspect_note, pin_repo_id, pin_commit, pin_paths,
                      pin_box_id,
                      requirement_stamps, baseline_shown, baseline_failed
        ), v AS (
            INSERT INTO memory_entry_revision (entry_id, version, kind, subject, body, state,
                                               author_id, box_id, reason)
            SELECT id, version, kind, subject, body, state, $6, $14, 'created' FROM e
            RETURNING entry_id
        )
        SELECT e.id            AS "id!: MemoryEntryId",
               e.project_id    AS "project_id!: ProjectId",
               e.kind          AS "kind!: MemoryKind",
               e.subject       AS "subject!",
               e.body          AS "body!",
               e.state         AS "state!: MemoryState",
               e.version       AS "version!",
               e.confirmed_at  AS "confirmed_at!",
               e.superseded_by AS "superseded_by: MemoryEntryId",
               e.created_by    AS "created_by!: UserId",
               e.created_at    AS "created_at!",
               e.updated_at    AS "updated_at!",
               e.source        AS "source!: MemorySource",
               e.run_id        AS "run_id: RunId",
               e.step_id       AS "step_id: StepId",
               e.item_id       AS "item_id: ItemId",
               e.agent_id      AS "agent_id: AgentId",
               e.model         AS "model",
               e.commit_hash   AS "commit_hash",
               e.evidence      AS "evidence: Json<MemoryEvidence>",
               e.shown_steps   AS "shown_steps!",
               e.shown_done    AS "shown_done!",
               e.shown_failed  AS "shown_failed!",
               e.trusted       AS "trusted!",
               e.person_touched AS "person_touched!",
               e.suspect_reason AS "suspect_reason?: SuspectReason",
               e.suspect_since AS "suspect_since?",
               e.suspect_note  AS "suspect_note?",
               e.pin_repo_id   AS "pin_repo_id?: RepoId",
               e.pin_commit    AS "pin_commit?",
               e.pin_paths     AS "pin_paths?",
               e.pin_box_id    AS "pin_box_id?: BoxId",
               e.requirement_stamps AS "requirement_stamps!: Json<Vec<RequirementStamp>>",
               e.baseline_shown AS "baseline_shown!",
               e.baseline_failed AS "baseline_failed!"
          FROM e, v
        "#,
        new.id.as_uuid(),
        scope.project.as_uuid(),
        new.kind.as_str(),
        new.subject.as_str(),
        new.body.as_str(),
        facts.started_by.as_uuid(),
        scope.run.as_uuid(),
        step.as_uuid(),
        scope.item.map(ItemId::as_uuid),
        facts.agent_id.map(AgentId::as_uuid),
        facts.model.as_deref(),
        new.commit.as_deref(),
        evidence,
        facts.lease_box_id.map(BoxId::as_uuid),
        new.pin.as_ref().map(|pin| pin.repo_id.as_uuid()),
        new.pin.as_ref().map(|pin| pin.commit.trim()),
        new.pin.as_ref().map(|pin| pin.paths.as_slice()),
        stamps,
    )
    .fetch_one(&mut *conn)
    .await
    .map(MemoryEntry::from)
}

/// MOD-164 D5: `finish_run`'s usage tally, on [`finish_run_on`]'s transaction right after the
/// run's terminal move. For every step of `run` whose `trim_record.memory.shown` is an array,
/// each distinct listed `id` that is a UUID's text and names an entry gains one showing, and one
/// done or one failed by the step's status. A non-array `shown` or a non-UUID `id` counts
/// nothing and refuses nothing. The entries are locked in id order, so two runs ending at once
/// over the same entries queue rather than deadlock.
pub(super) async fn tally_memory_usage(conn: &mut PgConnection, run: RunId) -> Result<()> {
    sqlx::query!(
        r#"
        WITH listed AS (
            SELECT DISTINCT s.id AS step_id, s.status, e.value ->> 'id' AS entry
              FROM run_step s
             CROSS JOIN LATERAL jsonb_array_elements(
                   CASE WHEN jsonb_typeof(s.trim_record -> 'memory' -> 'shown') = 'array'
                        THEN s.trim_record -> 'memory' -> 'shown'
                        ELSE '[]'::jsonb END) AS e(value)
             WHERE s.run_id = $1
        ), tally AS (
            SELECT CASE WHEN entry ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                        THEN entry::uuid END                         AS entry_id,
                   count(*)::int                                     AS steps,
                   (count(*) FILTER (WHERE status = 'done'))::int    AS done,
                   (count(*) FILTER (WHERE status = 'failed'))::int  AS failed
              FROM listed
             GROUP BY 1
        ), locked AS (
            SELECT m.id FROM memory_entry m JOIN tally t ON t.entry_id = m.id
             ORDER BY m.id
               FOR UPDATE OF m
        )
        UPDATE memory_entry m
           SET shown_steps  = m.shown_steps + t.steps,
               shown_done   = m.shown_done + t.done,
               shown_failed = m.shown_failed + t.failed
          FROM tally t, locked l
         WHERE m.id = t.entry_id AND l.id = m.id
        "#,
        run.as_uuid(),
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// Amend, retire and MOD-166's four freshness verbs' shared body (plan D6, MOD-166 D4): one
/// transaction, [`memory_cas_head`] under `FOR UPDATE`, then [`MemoryEdit::refusal`] on the
/// locked head, then [`apply_memory_edit`]. A refusal from the statement rolls back first,
/// then [`memory_write_refused`] names it; `subject` is the amend's new subject, if any, so a
/// clash names the entry that holds it.
pub(super) async fn revise_memory_entry(
    pool: &sqlx::PgPool,
    id: MemoryEntryId,
    expected_version: i32,
    edit: MemoryEdit,
    subject: Option<String>,
) -> Result<MemoryUpdate> {
    let tx = pool.begin().await.map_err(map_sqlx)?;
    revise_memory_entry_on(pool, tx, id, expected_version, edit, subject, None).await
}

/// [`revise_memory_entry`]'s body on a transaction the caller began (MOD-166 M2: a re-validation
/// answer takes its fence's locks first). `only_project` `Some` makes an entry of another project
/// `NotFound`, as if it did not exist, straight after the `FOR UPDATE` read and before the
/// compare-and-set compares its version, reads its history or looks at its state
/// ([`memory_cas_head`]).
pub(super) async fn revise_memory_entry_on(
    pool: &sqlx::PgPool,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    id: MemoryEntryId,
    expected_version: i32,
    edit: MemoryEdit,
    subject: Option<String>,
    only_project: Option<ProjectId>,
) -> Result<MemoryUpdate> {
    let head = match memory_cas_head(&mut tx, id, expected_version, only_project).await? {
        Ok(head) => head,
        Err((head, ancestor)) => return Ok(MemoryUpdate::Diverged { head, ancestor }),
    };
    if let Some(code) = edit.refusal(&head) {
        return Err(StoreError::Constraint(code.to_owned()));
    }

    let updated = match apply_memory_edit(&mut tx, id, edit).await {
        Ok(Some(updated)) => updated,
        // Impossible: the row has been locked `FOR UPDATE` since this transaction's first
        // statement, and the `UPDATE` has no other conjunct.
        Ok(None) => {
            return Err(StoreError::Backend(format!(
                "memory entry `{id}` did not move from version {expected_version} under the row \
                 lock this transaction holds"
            )));
        }
        Err(err) => {
            tx.rollback().await.map_err(map_sqlx)?;
            let subject = subject.as_deref().unwrap_or(&head.subject);
            return Err(memory_write_refused(pool, err, head.project_id, subject, id, None).await);
        }
    };

    tx.commit().await.map_err(map_sqlx)?;
    Ok(MemoryUpdate::Updated(updated))
}
