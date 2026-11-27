//! `State`'s requirements, their citations and document links.

use super::*;

impl State {
    // ---- MOD-38: ANA-11 §5.1 requirements and citations --------------------------------------
    //
    // The MOD-15 discipline again: every refusal is decided before the first write, so a writer's
    // single `write` closure is its transaction. Every ordering compares text by bytes, which is
    // what `String`'s `Ord` does and what `PgStore`'s `COLLATE "C"` does (blueprint §4.1). Suspect
    // is derived on every read and stored nowhere (plan D11).

    /// A project's areas in `(position, code)` order.
    pub(super) fn requirement_area_rows(&self, project: ProjectId) -> Vec<RequirementArea> {
        let mut rows: Vec<RequirementArea> = self
            .requirement_areas
            .values()
            .filter(|row| row.project_id == project)
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            left.position
                .cmp(&right.position)
                .then_with(|| left.code.cmp(&right.code))
        });
        rows
    }

    /// Whether a requirement passes every conjunct of the filter (plan D14).
    pub(super) fn requirement_matches(row: &Requirement, filter: &RequirementFilter) -> bool {
        if filter
            .area_codes
            .as_ref()
            .is_some_and(|codes| !codes.contains(&row.area_code))
        {
            return false;
        }
        if filter
            .states
            .as_ref()
            .is_some_and(|states| !states.contains(&row.state))
        {
            return false;
        }
        if filter
            .priorities
            .as_ref()
            .is_some_and(|priorities| !priorities.contains(&row.priority))
        {
            return false;
        }
        if let Some(text) = &filter.text {
            let needle = text.to_lowercase();
            if !row.key.to_lowercase().contains(&needle)
                && !row.body.to_lowercase().contains(&needle)
            {
                return false;
            }
        }
        true
    }

    /// MOD-149 D4's cross-owner reach: `child` is a plain project, and `parent` is the scope row
    /// of a workspace `child` is a member of. A scope row reaches only itself (the nested case).
    pub(super) fn refinement_reaches(&self, parent: ProjectId, child: ProjectId) -> bool {
        let is_scope_row = |id: ProjectId| {
            self.projects
                .get(&id)
                .and_then(|row| row.owner_workspace_id)
        };
        is_scope_row(child).is_none()
            && is_scope_row(parent).is_some_and(|workspace| {
                self.workspace_projects
                    .iter()
                    .any(|link| link.workspace_id == workspace && link.project_id == child)
            })
    }

    /// A project's matching requirements in MOD-149 D6's list order ([`Requirement::list_cmp`]).
    pub(super) fn requirement_rows(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Vec<Requirement> {
        let mut rows: Vec<Requirement> = self
            .requirements
            .values()
            .filter(|row| row.project_id == project && Self::requirement_matches(row, filter))
            .cloned()
            .collect();
        rows.sort_by(Requirement::list_cmp);
        rows
    }

    /// Every requirement refining `id`, from any project, in list order then `id` (MOD-149 D7).
    pub(super) fn refinement_rows(&self, id: RequirementId) -> Vec<Requirement> {
        let mut rows: Vec<Requirement> = self
            .requirements
            .values()
            .filter(|row| row.refines_id == Some(id))
            .cloned()
            .collect();
        rows.sort_by(|left, right| left.list_cmp(right).then_with(|| left.id.cmp(&right.id)));
        rows
    }

    /// A requirement's revisions in `version` order; empty for an unknown id.
    pub(super) fn requirement_revision_rows(&self, id: RequirementId) -> Vec<RequirementRevision> {
        let mut rows: Vec<RequirementRevision> = self
            .requirement_revisions
            .iter()
            .filter(|row| row.requirement_id == id)
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.version);
        rows
    }

    /// An item's live citations, each joined to its requirement as it is now, in the
    /// requirement's list order ([`Requirement::list_cmp`]), then `kind`.
    pub(super) fn item_citations(&self, item: ItemId) -> Vec<ItemCitation> {
        let mut rows: Vec<ItemCitation> = self
            .item_requirements
            .iter()
            .filter(|row| row.item_id == item && row.deleted_at.is_none())
            .filter_map(|row| {
                let requirement = self.requirements.get(&row.requirement_id)?;
                Some(ItemCitation {
                    requirement: requirement.clone(),
                    kind: row.kind,
                    requirement_version: row.requirement_version,
                    proposed_by_step_id: row.proposed_by_step_id,
                    suspect: requirement.makes_suspect(row.requirement_version),
                })
            })
            .collect();
        rows.sort_by(|left, right| {
            left.requirement
                .list_cmp(&right.requirement)
                .then_with(|| left.kind.as_str().cmp(right.kind.as_str()))
        });
        rows
    }

    /// A requirement's live citations, each with its item's status and resolution, in
    /// `(key_prefix, key_number, item id, kind)` order.
    pub(super) fn coverage_rows(&self, requirement: RequirementId) -> Vec<CoverageRow> {
        let Some(head) = self.requirements.get(&requirement) else {
            return Vec::new();
        };
        let mut rows: Vec<(&Item, CoverageRow)> = self
            .item_requirements
            .iter()
            .filter(|row| row.requirement_id == requirement && row.deleted_at.is_none())
            .filter_map(|row| {
                let item = self.items.get(&row.item_id)?;
                Some((
                    item,
                    CoverageRow {
                        item: self.summary_of(item),
                        kind: row.kind,
                        resolution: item.resolution,
                        requirement_version: row.requirement_version,
                        suspect: head.makes_suspect(row.requirement_version),
                    },
                ))
            })
            .collect();
        rows.sort_by(|(left_item, left), (right_item, right)| {
            left_item
                .key_prefix
                .cmp(&right_item.key_prefix)
                .then_with(|| left_item.key_number.cmp(&right_item.key_number))
                .then_with(|| left_item.id.cmp(&right_item.id))
                .then_with(|| left.kind.as_str().cmp(right.kind.as_str()))
        });
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// `requirement_revision.box_id` / `NewRequirement::box_id` must name a `box` row, if any.
    pub(super) fn require_revision_box(&self, box_id: Option<BoxId>) -> Result<()> {
        match box_id {
            Some(box_id) if !self.boxes.contains_key(&box_id) => Err(StoreError::Constraint(
                references_no_row("requirement_revision.box_id", box_id, "box"),
            )),
            _ => Ok(()),
        }
    }

    /// Compare-and-set on `requirement_spec.version` (plan D9). `None` creates the header only
    /// where there is none; a token that matches no stored row is `Stale` with the row as it is.
    pub(super) fn set_requirement_spec(
        &mut self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<RequirementSpec>> {
        match (self.requirement_specs.get(&project), expected_version) {
            (Some(row), Some(version)) if row.version == version => {}
            (Some(row), _) => return Ok(CasOutcome::Stale(row.clone())),
            (None, Some(_)) => {
                return Err(StoreError::NotFound {
                    entity: "requirement_spec",
                    id: project.to_string(),
                });
            }
            (None, None) => {
                if !self.projects.contains_key(&project) {
                    return Err(StoreError::Constraint(references_no_row(
                        "requirement_spec.project_id",
                        project,
                        "project",
                    )));
                }
            }
        }
        self.require_user(owner_id, "requirement_spec.owner_id")?;

        let row = self
            .requirement_specs
            .entry(project)
            .and_modify(|row| row.version += 1)
            .or_insert_with(|| RequirementSpec {
                project_id: project,
                owner_id,
                preamble: String::new(),
                version: 1,
                updated_at: now,
            });
        row.owner_id = owner_id;
        row.preamble = preamble;
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// One `requirement_area`; the code CHECK is decided first, in [`invalid_area_code`]'s words.
    pub(super) fn create_requirement_area(
        &mut self,
        new: NewRequirementArea,
        now: DateTime<Utc>,
    ) -> Result<RequirementArea> {
        if !RequirementArea::code_is_valid(&new.code) {
            return Err(StoreError::Constraint(invalid_area_code(&new.code)));
        }
        if !self.projects.contains_key(&new.project_id) {
            return Err(StoreError::Constraint(references_no_row(
                "requirement_area.project_id",
                new.project_id,
                "project",
            )));
        }
        if self.requirement_areas.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "requirement_area",
                new.id,
            )));
        }
        if self
            .requirement_areas
            .values()
            .any(|row| row.project_id == new.project_id && row.code == new.code)
        {
            return Err(StoreError::Constraint(already_exists(
                "requirement_area.code",
                &new.code,
            )));
        }
        let row = RequirementArea {
            id: new.id,
            project_id: new.project_id,
            code: new.code,
            title: new.title,
            description: new.description,
            position: new.position,
            updated_at: now,
        };
        self.requirement_areas.insert(row.id, row.clone());
        Ok(row)
    }

    /// Mints a requirement: counter upsert, key assembly and revision 1 in one lock (plan D8), as
    /// [`State::mint`] does for an item. Every refusal runs before a counter moves, in MOD-149
    /// D4's order: the area, then the refined parent (found, in reach, same area when nested, not
    /// withdrawn), then the row's own references.
    ///
    /// [`State::mint_requirements`] restores what this changes on a refused batch: a field this
    /// changes must join that list.
    pub(super) fn mint_requirement(
        &mut self,
        area: RequirementAreaId,
        new: NewRequirement,
        now: DateTime<Utc>,
    ) -> Result<Requirement> {
        let area_row = self
            .requirement_areas
            .get(&area)
            .ok_or_else(|| StoreError::NotFound {
                entity: "requirement_area",
                id: area.to_string(),
            })?;
        let project_id = area_row.project_id;
        let area_code = area_row.code.clone();
        // `Some(parent key)` nests the row under its parent; `None` keeps it top-level.
        let nested_under = match new.refines_id {
            None => None,
            Some(parent_id) => {
                let parent =
                    self.requirements
                        .get(&parent_id)
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "requirement",
                            id: parent_id.to_string(),
                        })?;
                let nested = parent.project_id == project_id;
                if !nested && !self.refinement_reaches(parent.project_id, project_id) {
                    return Err(StoreError::Constraint(requirement_refines_outside_reach(
                        &parent.key,
                    )));
                }
                if nested && parent.area_id != area {
                    return Err(StoreError::Constraint(requirement_child_area(
                        &parent.key,
                        &parent.area_code,
                    )));
                }
                if parent.state == RequirementState::Withdrawn {
                    return Err(StoreError::Constraint(requirement_withdrawn(&parent.key)));
                }
                nested.then(|| parent.key.clone())
            }
        };
        if self.requirements.contains_key(&new.id) {
            return Err(StoreError::Constraint(already_exists(
                "requirement",
                new.id,
            )));
        }
        self.require_user(new.created_by, "requirement.created_by")?;
        self.require_revision_box(new.box_id)?;

        let (number, child_number, key) = match (nested_under, new.refines_id) {
            (Some(parent_key), Some(parent_id)) => {
                let counter = self.requirement_child_counter.entry(parent_id).or_insert(0);
                *counter += 1;
                let child = *counter;
                (
                    None,
                    Some(child),
                    Requirement::child_key(&parent_key, child),
                )
            }
            _ => {
                let scope_row = self
                    .projects
                    .get(&project_id)
                    .is_some_and(|row| row.owner_workspace_id.is_some());
                let counter = self.requirement_key_counter.entry(area).or_insert(0);
                *counter += 1;
                let number = *counter;
                (
                    Some(number),
                    None,
                    Requirement::top_level_key(scope_row, &area_code, number),
                )
            }
        };

        let row = Requirement {
            id: new.id,
            project_id,
            area_id: area,
            key,
            area_code,
            number,
            refines_id: new.refines_id,
            child_number,
            body: new.body,
            rationale: new.rationale,
            priority: new.priority,
            state: RequirementState::Active,
            version: 1,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
        };
        self.requirement_revisions.push(RequirementRevision {
            requirement_id: row.id,
            version: 1,
            body: row.body.clone(),
            rationale: row.rationale.clone(),
            priority: row.priority,
            state: row.state,
            author_id: new.created_by,
            box_id: new.box_id,
            reason: "created".to_owned(),
            amended_by_item_id: None,
            created_at: now,
        });
        self.requirements.insert(row.id, row.clone());
        Ok(row)
    }

    /// MOD-118 M3 D1: [`State::mint_requirement`] per element, in order, under the one lock, all
    /// or nothing. What a mint touches (the requirements, both counters and the revision log) is
    /// saved first and put back on the first refusal, so a refused batch leaves no row, revision
    /// or counter behind, as Postgres's rolled-back transaction does.
    pub(super) fn mint_requirements(
        &mut self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
        now: DateTime<Utc>,
    ) -> Result<Vec<Requirement>> {
        if batch.is_empty() {
            return Err(StoreError::Constraint(requirement_batch_empty()));
        }
        let requirements = self.requirements.clone();
        let key_counter = self.requirement_key_counter.clone();
        let child_counter = self.requirement_child_counter.clone();
        let revisions = self.requirement_revisions.len();
        let mut minted = Vec::with_capacity(batch.len());
        for (area, new) in batch {
            match self.mint_requirement(area, new, now) {
                Ok(row) => minted.push(row),
                Err(refused) => {
                    self.requirements = requirements;
                    self.requirement_key_counter = key_counter;
                    self.requirement_child_counter = child_counter;
                    self.requirement_revisions.truncate(revisions);
                    return Err(refused);
                }
            }
        }
        Ok(minted)
    }

    /// The amend and the withdraw, which differ only in the citation the deciding item gets: a
    /// `withdraws` one also moves the row to `withdrawn` (PRD D3, plan D10).
    ///
    /// Checked NotFound, divergence, Constraint, and only then written: the row at `version + 1`,
    /// its revision naming the deciding item, and that item's citation at the new version.
    pub(super) fn revise_requirement(
        &mut self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        decided_by: (ItemId, CitationKind),
        now: DateTime<Utc>,
    ) -> Result<RequirementUpdate> {
        let (item, kind) = decided_by;
        let head = self
            .requirements
            .get(&id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "requirement",
                id: id.to_string(),
            })?;
        if head.version != expected_version {
            let ancestor = self
                .requirement_revisions
                .iter()
                .find(|row| row.requirement_id == id && row.version == expected_version)
                .cloned()
                .ok_or_else(|| StoreError::NotFound {
                    entity: "requirement_revision",
                    id: format!("{id}@{expected_version}"),
                })?;
            return Ok(RequirementUpdate::Diverged {
                head: head.clone(),
                ancestor,
            });
        }
        if head.state == RequirementState::Withdrawn {
            return Err(StoreError::Constraint(requirement_withdrawn(&head.key)));
        }
        if !self.items.contains_key(&item) {
            return Err(StoreError::Constraint(references_no_row(
                "requirement_revision.amended_by_item_id",
                item,
                "item",
            )));
        }
        self.require_user(patch.author_id, "requirement_revision.author_id")?;
        self.require_revision_box(patch.box_id)?;

        let row = self
            .requirements
            .get_mut(&id)
            .expect("the row was read a statement ago under the same lock");
        if let Some(body) = patch.body {
            row.body = body;
        }
        if let Some(rationale) = patch.rationale {
            row.rationale = rationale;
        }
        if let Some(priority) = patch.priority {
            row.priority = priority;
        }
        if kind == CitationKind::Withdraws {
            row.state = RequirementState::Withdrawn;
        }
        row.version += 1;
        row.updated_at = now;
        let head = row.clone();

        self.requirement_revisions.push(RequirementRevision {
            requirement_id: id,
            version: head.version,
            body: head.body.clone(),
            rationale: head.rationale.clone(),
            priority: head.priority,
            state: head.state,
            author_id: patch.author_id,
            box_id: patch.box_id,
            reason: patch.reason,
            amended_by_item_id: Some(item),
            created_at: now,
        });
        self.upsert_citation(item, id, kind, head.version, now);
        Ok(RequirementUpdate::Updated(head))
    }

    /// `INSERT ... ON CONFLICT (item_id, requirement_id, kind) DO UPDATE`: the row stamped at
    /// `stamp` and live, a tombstone revived. A new row has no proposing step; an existing one
    /// keeps its own, which [`State::cite`] alone overwrites.
    pub(super) fn upsert_citation(
        &mut self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        stamp: i32,
        now: DateTime<Utc>,
    ) -> &mut ItemRequirement {
        let at = match self.item_requirements.iter().position(|row| {
            row.item_id == item && row.requirement_id == requirement && row.kind == kind
        }) {
            Some(at) => at,
            None => {
                self.item_requirements.push(ItemRequirement {
                    item_id: item,
                    requirement_id: requirement,
                    kind,
                    requirement_version: stamp,
                    proposed_by_step_id: None,
                    created_at: now,
                    updated_at: now,
                    deleted_at: None,
                });
                self.item_requirements.len() - 1
            }
        };
        let row = &mut self.item_requirements[at];
        row.requirement_version = stamp;
        row.deleted_at = None;
        row.updated_at = now;
        row
    }

    /// The live citation of a triple, or the `NotFound` naming it that `uncite` and `reconfirm`
    /// answer (plan D10).
    pub(super) fn live_citation_mut(
        &mut self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<&mut ItemRequirement> {
        self.item_requirements
            .iter_mut()
            .find(|row| {
                row.item_id == item
                    && row.requirement_id == requirement
                    && row.kind == kind
                    && row.deleted_at.is_none()
            })
            .ok_or_else(|| StoreError::NotFound {
                entity: "item_requirement",
                id: citation_key(item, requirement, kind),
            })
    }

    /// Plan D10's upsert, stamped at the requirement's current version. Refusals run item,
    /// requirement, withdrawn, step.
    pub(super) fn cite(
        &mut self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
        now: DateTime<Utc>,
    ) -> Result<ItemRequirement> {
        self.require_item(item)?;
        let head = self
            .requirements
            .get(&requirement)
            .ok_or_else(|| StoreError::NotFound {
                entity: "requirement",
                id: requirement.to_string(),
            })?;
        if head.state == RequirementState::Withdrawn
            && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
        {
            return Err(StoreError::Constraint(withdrawn_requirement_cited(
                &head.key, kind,
            )));
        }
        if let Some(step) = proposed_by
            && !self.steps.contains_key(&step)
        {
            return Err(StoreError::Constraint(references_no_row(
                "item_requirement.proposed_by_step_id",
                step,
                "run_step",
            )));
        }
        let stamp = head.version;
        let row = self.upsert_citation(item, requirement, kind, stamp, now);
        row.proposed_by_step_id = proposed_by;
        Ok(row.clone())
    }

    /// Tombstones a live citation.
    pub(super) fn uncite(
        &mut self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let row = self.live_citation_mut(item, requirement, kind)?;
        row.deleted_at = Some(now);
        row.updated_at = now;
        Ok(())
    }

    /// MOD-11 D13, B-6: the upsert. Refusals run self link, step, fence, own item, `to`, its
    /// reach (MOD-147 D3, [`Self::link_reaches`]), then (MOD-150 D4) a second live `parent` or
    /// `duplicates`, a `parent` that closes a cycle and one that passes [`MAX_PARENT_DEPTH`],
    /// before the upsert, so a tombstone's revival is checked like an insert; then a new row is
    /// live and the step's, a tombstone revives as the step's, and a live row keeps its proposer
    /// (only `updated_at` moves, as Postgres's trigger moves it). The state lock serialises the
    /// MOD-150 walks (D3).
    pub(super) fn propose_link(
        &mut self,
        fence: StepFence,
        link: ProposeLink,
        now: DateTime<Utc>,
    ) -> Result<ItemLink> {
        if link.from == link.to {
            return Err(StoreError::Constraint(self_link(link.from)));
        }
        let (_, item, project) = self.step_scope(link.step, fence)?;
        if item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let target = self.require_item(link.to)?.project_id;
        if !self.link_reaches(project, target) {
            return Err(StoreError::Constraint(link_outside_reach(link.to)));
        }
        // MOD-150 D4: one live parent, one live canonical. A live row with the same `to` is the
        // upsert below, never a second one; a tombstone's revival is checked like an insert.
        if matches!(link.kind, LinkKind::Parent | LinkKind::Duplicates)
            && let Some(current) = self.live_other(link.from, link.kind, link.to)
        {
            return Err(StoreError::Constraint(if link.kind == LinkKind::Parent {
                second_parent(link.from, current)
            } else {
                second_canonical(link.from, current)
            }));
        }
        if link.kind == LinkKind::Parent {
            let (above, cycle) = self.parent_walk(link.to, true, Some(link.from));
            if cycle {
                return Err(StoreError::Constraint(parent_cycle(link.from, link.to)));
            }
            let (below, _) = self.parent_walk(link.from, false, None);
            let depth = above + below;
            if depth > usize::from(MAX_PARENT_DEPTH) {
                return Err(StoreError::Constraint(parent_too_deep(depth)));
            }
        }
        Ok(self.upsert_link(link.from, link.to, link.kind, Some(link.step), now))
    }

    /// MOD-11 D13, B-5: tombstones the live `(from, to, kind)` when a step of `link.step`'s run
    /// proposed it. Refusals run step, fence, own item, then `NotFound` for no live row and
    /// [`link_not_proposed_by_run`] for a live row of anyone else's.
    pub(super) fn withdraw_link(
        &mut self,
        fence: StepFence,
        link: WithdrawLink,
        now: DateTime<Utc>,
    ) -> Result<ItemLink> {
        let (run, item, _) = self.step_scope(link.step, fence)?;
        if item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let key = link_key(link.from, link.to, link.kind);
        let steps = &self.steps;
        let Some(row) = self.links.iter_mut().find(|row| {
            row.from_item_id == link.from
                && row.to_item_id == link.to
                && row.kind == link.kind
                && row.deleted_at.is_none()
        }) else {
            return Err(StoreError::NotFound {
                entity: "item_link",
                id: key,
            });
        };
        let ours = row
            .proposed_by_step_id
            .and_then(|proposer| steps.get(&proposer))
            .is_some_and(|proposer| proposer.run_id == run);
        if !ours {
            return Err(StoreError::Constraint(link_not_proposed_by_run(&key)));
        }
        row.deleted_at = Some(now);
        row.updated_at = now;
        Ok(row.clone())
    }

    /// MOD-150 M3 D4: the upsert of a document link. Refusals run step, fence, own item, the
    /// owner and its reach (D5, [`Self::link_reaches`]: an owner that names nothing reads as one
    /// outside it, R1 M1), the kind and version (D3, the latest when none is named) and the
    /// single pin, before the upsert, so a tombstone's revival is checked like an insert; a live
    /// row keeps its proposer, a tombstone revives as the step's. The state lock serialises the
    /// pin check (D6).
    pub(super) fn propose_document_link(
        &mut self,
        fence: StepFence,
        link: ProposeDocumentLink,
        now: DateTime<Utc>,
    ) -> Result<DocumentLink> {
        let (_, item, project) = self.step_scope(link.step, fence)?;
        if item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let label = document_ref_label(&link.to);
        let Some(owner) = self
            .document_owner(project, &link.to.owner)
            .filter(|owner| self.link_reaches(project, owner.project))
        else {
            return Err(StoreError::Constraint(document_outside_reach(&label)));
        };
        let document = self.resolve_document(owner, &link.to)?;
        let versions = self.owner_versions(owner, &link.to.kind);
        let pinned = self
            .artifact_links
            .iter()
            .filter(|row| {
                row.deleted_at.is_none() && row.from_item_id == link.from && row.kind == link.kind
            })
            .filter_map(|row| row.to_document_id)
            .filter(|id| *id != document)
            .filter_map(|id| versions.iter().find(|(version_id, _)| *version_id == id))
            .map(|(_, version)| *version)
            .min();
        if let Some(pinned) = pinned {
            return Err(StoreError::Constraint(document_already_pinned(
                link.from, link.kind, pinned,
            )));
        }
        let at = self.artifact_links.iter().position(|row| {
            row.from_item_id == link.from
                && row.kind == link.kind
                && row.to_document_id == Some(document)
                && row.to_attachment_id.is_none()
        });
        let row = if let Some(at) = at {
            let row = &mut self.artifact_links[at];
            if row.deleted_at.is_some() {
                row.proposed_by_step_id = Some(link.step);
                row.deleted_at = None;
            }
            row.updated_at = now;
            row.clone()
        } else {
            let row = ItemArtifactLink {
                id: ArtifactLinkId::new(),
                from_item_id: link.from,
                kind: link.kind,
                to_document_id: Some(document),
                to_attachment_id: None,
                proposed_by_step_id: Some(link.step),
                created_at: now,
                updated_at: now,
                deleted_at: None,
            };
            self.artifact_links.push(row.clone());
            row
        };
        self.document_link(row)
    }

    /// MOD-150 M3 D4: tombstones the live document link of `link.kind` from `link.from` to any
    /// version of the owner's kind (a named version must be the pinned one) when a step of
    /// `link.step`'s run proposed it. Refusals run step, fence, own item, the owner (one that
    /// names nothing is [`document_outside_reach`]; no reach check, as in `withdraw_link`), then
    /// `NotFound` for no matching live row (a version that does not exist included: it is never
    /// resolved, R1 M1) and [`link_not_proposed_by_run`] for a live row of anyone else's.
    pub(super) fn withdraw_document_link(
        &mut self,
        fence: StepFence,
        link: WithdrawDocumentLink,
        now: DateTime<Utc>,
    ) -> Result<DocumentLink> {
        let (run, item, project) = self.step_scope(link.step, fence)?;
        if item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let label = document_ref_label(&link.to);
        let Some(owner) = self.document_owner(project, &link.to.owner) else {
            return Err(StoreError::Constraint(document_outside_reach(&label)));
        };
        let versions = self.owner_versions(owner, &link.to.kind);
        let steps = &self.steps;
        let Some(row) = self.artifact_links.iter_mut().find(|row| {
            row.deleted_at.is_none()
                && row.from_item_id == link.from
                && row.kind == link.kind
                && row
                    .to_document_id
                    .and_then(|id| versions.iter().find(|(version_id, _)| *version_id == id))
                    .is_some_and(|(_, version)| link.to.version.is_none_or(|v| v == *version))
        }) else {
            return Err(StoreError::NotFound {
                entity: "item_artifact_link",
                id: label,
            });
        };
        let ours = row
            .proposed_by_step_id
            .and_then(|proposer| steps.get(&proposer))
            .is_some_and(|proposer| proposer.run_id == run);
        if !ours {
            return Err(StoreError::Constraint(link_not_proposed_by_run(&label)));
        }
        row.deleted_at = Some(now);
        row.updated_at = now;
        let row = row.clone();
        self.document_link(row)
    }

    /// MOD-150 M3 D8: the ids of project `id`'s documents: those of its `items`, and its own.
    pub(super) fn project_documents(
        &self,
        id: ProjectId,
        items: &HashSet<ItemId>,
    ) -> HashSet<DocumentId> {
        self.documents
            .iter()
            .filter(|row| items.contains(&row.item_id))
            .map(|row| row.id)
            .chain(
                self.owner_documents
                    .iter()
                    .filter(|row| row.project_id == id)
                    .map(|row| row.id),
            )
            .collect()
    }

    /// MOD-150 M3 D8: the `item_artifact_link` rows a delete of project `id` (holding `items`)
    /// takes: from one of its items or to one of its documents, tombstones included.
    pub(super) fn project_document_links(&self, id: ProjectId, items: &HashSet<ItemId>) -> usize {
        let documents = self.project_documents(id, items);
        self.artifact_links
            .iter()
            .filter(|row| {
                items.contains(&row.from_item_id)
                    || row
                        .to_document_id
                        .is_some_and(|doc| documents.contains(&doc))
            })
            .count()
    }

    /// MOD-150 M3 D2: a written row and the document it pins.
    pub(super) fn document_link(&self, link: ItemArtifactLink) -> Result<DocumentLink> {
        let id = link.to_document_id.ok_or_else(|| StoreError::NotFound {
            entity: "document",
            id: link.id.to_string(),
        })?;
        let document = self
            .linked_document(link.from_item_id, link.kind, id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "document",
                id: id.to_string(),
            })?;
        Ok(DocumentLink { link, document })
    }

    /// MOD-11 B-4: the item of `project` keyed `key`. MOD-147 D2: a qualified `slug:KEY` names
    /// its project by slug, and `project` is ignored; an unknown slug is `None`.
    pub(super) fn item_by_key(&self, project: ProjectId, key: &str) -> Option<ItemId> {
        if key.contains('\0') {
            return None;
        }
        let (slug, key) = split_qualified(key);
        let project = match slug {
            Some(slug) => self.projects.values().find(|row| row.slug == slug)?.id,
            None => project,
        };
        self.items
            .values()
            .find(|row| row.project_id == project && row.key == key)
            .map(|row| row.id)
    }

    /// Re-stamps a live citation at the requirement's current version, clearing suspect.
    /// Refusals run citation, then withdrawn: an `addresses` / `reserves` citation of a withdrawn
    /// requirement is not re-stamped, as `cite` would not stamp it (plan D10).
    pub(super) fn reconfirm(
        &mut self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        now: DateTime<Utc>,
    ) -> Result<ItemRequirement> {
        self.live_citation_mut(item, requirement, kind)?;
        // A live citation's requirement exists (`ON DELETE CASCADE`), so a missing one can only
        // mean a missing citation, which the lookup above reports.
        let head = self.requirements.get(&requirement);
        if let Some(head) = head
            && head.state == RequirementState::Withdrawn
            && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
        {
            return Err(StoreError::Constraint(withdrawn_requirement_cited(
                &head.key, kind,
            )));
        }
        let stamp = head.map(|row| row.version);
        let row = self.live_citation_mut(item, requirement, kind)?;
        if let Some(stamp) = stamp {
            row.requirement_version = stamp;
        }
        row.updated_at = now;
        Ok(row.clone())
    }
}
