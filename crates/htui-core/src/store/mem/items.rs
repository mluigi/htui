//! `State`'s reads and item writes: step events, agents, boxes and chat runs.

use super::*;
use crate::model::{
    ChecklistDue, CoordinatorGroup, CoordinatorTurn, RELAYED_TURNS_MAX, RelayedTurn, TurnLease,
    TurnStart,
};
use crate::store::traits::{
    CHECKLIST_TURNS_DUE_MAX, checklist_turn_needs_a_graph_run, coordinator_turn_interrupted,
    lease_ttl_micros, relay_is_one_hop, relay_needs_a_workspace_turn, relay_target_not_below,
    relayed_turn_is_not_a_checklist, relayed_turn_needs_a_lease,
};

impl State {
    /// [`MemStore::batch_spend`]'s body, `PgStore::batch_spend`'s rule (review R1 L1): `as_i64`
    /// counts a JSON number that is an integer within `i64` and skips anything else (a digit
    /// string, an integer past `i64`, a float), as `select::run_spend` does; the figure is the
    /// exact sum (in `i128`, which `i64` costs cannot overflow) clamped into `i64`, so it does
    /// not depend on the order the steps are visited in.
    pub(super) fn batch_spend(&self, batch: BatchId) -> Option<i64> {
        let runs: HashSet<RunId> = self
            .run_batches
            .iter()
            .filter(|(_, of)| **of == batch)
            .map(|(run, _)| *run)
            .collect();
        self.steps
            .values()
            .filter(|step| runs.contains(&step.run_id))
            .filter_map(|step| step.usage.as_ref()?.get("cost_micros")?.as_i64())
            .fold(None, |total: Option<i128>, cost| {
                Some(total.unwrap_or(0) + i128::from(cost))
            })
            .map(|total| {
                i64::try_from(total).unwrap_or(if total > 0 { i64::MAX } else { i64::MIN })
            })
    }

    /// `project.slug`, or an empty string when the project is not loaded.
    pub(super) fn project_slug(&self, id: ProjectId) -> String {
        self.projects
            .get(&id)
            .map_or_else(String::new, |project| project.slug.clone())
    }

    /// Switcher rows: every workspace with its projects, ordered by name then by position.
    pub(super) fn workspace_summaries(&self) -> Vec<WorkspaceSummary> {
        let mut summaries: Vec<WorkspaceSummary> = self
            .workspaces
            .values()
            .map(|workspace| WorkspaceSummary {
                workspace_id: workspace.id,
                slug: workspace.slug.clone(),
                name: workspace.name.clone(),
                projects: self.projects_of(workspace.id),
            })
            .collect();
        summaries.sort_by(|a, b| a.name.cmp(&b.name));
        summaries
    }

    /// A workspace's projects, ordered by `workspace_project.position`.
    pub(super) fn projects_of(&self, workspace_id: WorkspaceId) -> Vec<ProjectRef> {
        let mut memberships: Vec<&WorkspaceProject> = self
            .workspace_projects
            .iter()
            .filter(|member| member.workspace_id == workspace_id)
            .collect();
        memberships.sort_by_key(|member| member.position);
        memberships
            .into_iter()
            .filter_map(|member| {
                let project = self.projects.get(&member.project_id)?;
                Some(ProjectRef {
                    project_id: project.id,
                    slug: project.slug.clone(),
                    name: project.name.clone(),
                    position: member.position,
                })
            })
            .collect()
    }

    /// The scope's projects, ordered by position.
    pub(super) fn project_refs(&self, scope: &Scope) -> Vec<ProjectRef> {
        self.projects_of(scope.workspace_id)
            .into_iter()
            .filter(|project| scope.contains(project.project_id))
            .collect()
    }

    /// Whether the item is ready in the store-side half of §7.4 (MOD-144): `open`, no
    /// non-cancelled graph run, and no live `blocked_by` edge to an item that is not released.
    /// The capability half is the caller's `tags` filter.
    pub(super) fn is_ready(&self, item: &Item) -> bool {
        item.status == Status::Open
            && self.latest_graph_run_of(item.id).is_none()
            && !self.links.iter().any(|link| {
                link.deleted_at.is_none()
                    && link.kind == LinkKind::BlockedBy
                    && link.from_item_id == item.id
                    && self
                        .items
                        .get(&link.to_item_id)
                        .is_some_and(|target| !self.is_released(target))
            })
    }

    /// Whether the item passes every conjunct of the filter.
    pub(super) fn matches(&self, item: &Item, filter: &ItemFilter) -> bool {
        if filter
            .project_ids
            .as_ref()
            .is_some_and(|ids| !ids.contains(&item.project_id))
        {
            return false;
        }
        if filter
            .statuses
            .as_ref()
            .is_some_and(|statuses| !statuses.contains(&item.status))
        {
            return false;
        }
        if filter
            .states
            .as_ref()
            .is_some_and(|states| !states.contains(&self.item_state(item)))
        {
            return false;
        }
        if filter
            .tags
            .as_ref()
            .is_some_and(|tags| !tags.iter().all(|tag| item.required_tags.contains(tag)))
        {
            return false;
        }
        if filter.ready.is_some_and(|want| self.is_ready(item) != want) {
            return false;
        }
        if let Some(text) = &filter.text {
            let needle = text.to_lowercase();
            if !item.key.to_lowercase().contains(&needle)
                && !item.title.to_lowercase().contains(&needle)
            {
                return false;
            }
        }
        true
    }

    /// The scope's matching items, ordered by scope position, then key prefix, then key number:
    /// the Backlog list renders this order directly (blueprint B.8).
    pub(super) fn item_summaries(&self, scope: &Scope, filter: &ItemFilter) -> Vec<ItemSummary> {
        let mut rows: Vec<(usize, &Item)> = self
            .items
            .values()
            .filter_map(|item| {
                let position = scope
                    .project_ids
                    .iter()
                    .position(|project| *project == item.project_id)?;
                self.matches(item, filter).then_some((position, item))
            })
            .collect();
        rows.sort_by(|(left_position, left), (right_position, right)| {
            left_position
                .cmp(right_position)
                .then_with(|| left.key_prefix.cmp(&right.key_prefix))
                .then_with(|| left.key_number.cmp(&right.key_number))
        });
        rows.into_iter()
            .map(|(_, item)| self.summary_of(item))
            .collect()
    }

    /// One traversal node.
    pub(super) fn link_node(&self, item: &Item, depth: u8) -> LinkNode {
        LinkNode {
            item_id: item.id,
            project_id: item.project_id,
            project_slug: self.project_slug(item.project_id),
            key: item.key.clone(),
            title: item.title.clone(),
            status: item.status,
            depth,
            latest_run_status: self.latest_run_status(item.id),
            latest_run_landing: self.latest_run_landing(item.id),
        }
    }

    /// Breadth-first traversal over live edges, followed in both directions and across projects
    /// (§5.5, §7.3). `hops == 0` returns the root alone.
    pub(super) fn link_graph(&self, root: ItemId, hops: u8) -> Result<LinkGraph> {
        let root_item = self.items.get(&root).ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: root.to_string(),
        })?;

        let mut nodes = vec![self.link_node(root_item, 0)];
        let mut seen = vec![root];
        let mut frontier = vec![root];

        for depth in 1..=hops {
            let mut next: Vec<ItemId> = Vec::new();
            for current in &frontier {
                for link in self.links.iter().filter(|link| link.deleted_at.is_none()) {
                    let other = if link.from_item_id == *current {
                        link.to_item_id
                    } else if link.to_item_id == *current {
                        link.from_item_id
                    } else {
                        continue;
                    };
                    if seen.contains(&other) || next.contains(&other) {
                        continue;
                    }
                    if let Some(item) = self.items.get(&other) {
                        next.push(other);
                        seen.push(other);
                        nodes.push(self.link_node(item, depth));
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }

        let edges = self
            .links
            .iter()
            .filter(|link| {
                link.deleted_at.is_none()
                    && seen.contains(&link.from_item_id)
                    && seen.contains(&link.to_item_id)
            })
            .map(|link| LinkEdge {
                from_item_id: link.from_item_id,
                to_item_id: link.to_item_id,
                kind: link.kind,
            })
            .collect();

        // MOD-150 M3 D7: the reached items' live document links, leaves of the walk.
        let documents = self
            .artifact_links
            .iter()
            .filter(|row| row.deleted_at.is_none() && seen.contains(&row.from_item_id))
            .filter_map(|row| self.linked_document(row.from_item_id, row.kind, row.to_document_id?))
            .collect();
        let mut graph = LinkGraph {
            root,
            nodes,
            edges,
            documents,
        };
        graph.sort_documents();
        Ok(graph)
    }

    /// MOD-150 M3 D2: the read shape of `from --kind--> document`, with the latest version of
    /// the document's owner and kind; `None` when the document is gone.
    pub(super) fn linked_document(
        &self,
        from: ItemId,
        kind: ArtifactLinkKind,
        id: DocumentId,
    ) -> Option<LinkedDocument> {
        let (owner, doc_kind, version, title) =
            if let Some(row) = self.documents.iter().find(|row| row.id == id) {
                let project = self.items.get(&row.item_id)?.project_id;
                (
                    DocOwner {
                        project,
                        item: Some(row.item_id),
                    },
                    &row.kind,
                    row.version,
                    &row.title,
                )
            } else {
                let row = self.owner_documents.iter().find(|row| row.id == id)?;
                (
                    DocOwner {
                        project: row.project_id,
                        item: None,
                    },
                    &row.kind,
                    row.version,
                    &row.title,
                )
            };
        let latest_version = self
            .owner_versions(owner, doc_kind)
            .into_iter()
            .map(|(_, version)| version)
            .max()
            .unwrap_or(version);
        Some(LinkedDocument {
            from_item_id: from,
            kind,
            document_id: id,
            project_id: owner.project,
            project_slug: self.projects.get(&owner.project)?.slug.clone(),
            owner_item: owner.item,
            owner_key: owner
                .item
                .and_then(|item| self.items.get(&item))
                .map(|item| item.key.clone()),
            doc_kind: doc_kind.clone(),
            version,
            latest_version,
            title: title.clone(),
        })
    }

    /// MOD-150 M3 D3: `(id, version)` of every version of `owner`'s documents of `kind`.
    pub(super) fn owner_versions(&self, owner: DocOwner, kind: &str) -> Vec<(DocumentId, i32)> {
        match owner.item {
            Some(item) => self
                .documents
                .iter()
                .filter(|row| row.item_id == item && row.kind == kind)
                .map(|row| (row.id, row.version))
                .collect(),
            None => self
                .owner_documents
                .iter()
                .filter(|row| row.project_id == owner.project && row.kind == kind)
                .map(|row| (row.id, row.version))
                .collect(),
        }
    }

    /// MOD-150 M3 D3: whose documents `owner` names from a step of `project`: an item key first
    /// (`item_by_key`'s rules), else an exact project slug. `None` when it names neither; the
    /// callers answer that as [`document_outside_reach`], so it reads as an owner outside the
    /// reach (R1 M1).
    pub(super) fn document_owner(&self, project: ProjectId, owner: &str) -> Option<DocOwner> {
        match self.item_by_key(project, owner) {
            Some(item) => Some(DocOwner {
                project: self.items.get(&item)?.project_id,
                item: Some(item),
            }),
            None => self
                .projects
                .values()
                .find(|row| row.slug == owner)
                .map(|row| DocOwner {
                    project: row.id,
                    item: None,
                }),
        }
    }

    /// MOD-150 M3 D3: `owner`'s document of `to.kind`, the named version or the latest.
    /// `NotFound { entity: "document" }` when it has none; asked only once the owner is in reach.
    pub(super) fn resolve_document(&self, owner: DocOwner, to: &DocumentRef) -> Result<DocumentId> {
        let versions = self.owner_versions(owner, &to.kind);
        let pick = match to.version {
            Some(named) => versions.into_iter().find(|(_, version)| *version == named),
            None => versions.into_iter().max_by_key(|(_, version)| *version),
        };
        pick.map(|(id, _)| id).ok_or_else(|| StoreError::NotFound {
            entity: "document",
            id: document_ref_label(to),
        })
    }

    /// `docs/ANA-9.md` §7.3 as amended by `docs/ANA-5.md` §4.3, walked in memory.
    ///
    /// Four rules, each of which the SQL backends express in their own dialect and all four of
    /// which a reader of [`link_graph`](State::link_graph) above would get wrong by analogy:
    ///
    /// 1. **Directed.** Only `to_item_id` is followed. `link_graph` follows an edge from either
    ///    end and a conformance case pins that, so the two walks cannot share a step.
    /// 2. **Kind-filtered.** `blocked_by`, `origin` and `parent` only
    ///    ([`LinkKind::walks_upstream`], MOD-150 D6); `relates`, `supersedes`, `duplicates` and
    ///    `implements` are not upstream, they are context.
    /// 3. **`MIN(depth)`.** `seen` is written on first arrival and breadth-first order means first
    ///    arrival is the nearest one, so a diamond renders its apex once, at the shorter depth.
    /// 4. **Canonical order**, by [`UpstreamEntry::sort_canonical`], so this backend and the two
    ///    SQL ones hand the assembler the same bytes.
    ///
    /// `hops` above [`MAX_UPSTREAM_HOPS`] is clamped to it; `hops == 0` returns nothing at all,
    /// which is the one place this differs from `link_graph`'s "hops 0 is the root alone" — the
    /// root is the step's own item and is never an upstream entry. `seen` is seeded with the root
    /// for that second reason as much as for the first: a cycle that returns to the root within
    /// the ceiling must not render it as an entry either.
    ///
    /// `in_scope` and the summary lookup are separate: an out-of-scope item's `summary` is not
    /// read, an in-scope one's is read and may still be `None`.
    pub(super) fn upstream(
        &self,
        root: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Vec<UpstreamEntry> {
        let hops = hops.min(crate::store::MAX_UPSTREAM_HOPS);
        let mut entries: Vec<UpstreamEntry> = Vec::new();
        let mut seen = vec![root];
        let mut frontier = vec![root];

        for depth in 1..=hops {
            let mut next: Vec<ItemId> = Vec::new();
            for current in &frontier {
                for link in self.links.iter().filter(|link| {
                    link.deleted_at.is_none()
                        && link.kind.walks_upstream()
                        && link.from_item_id == *current
                }) {
                    let target = link.to_item_id;
                    if seen.contains(&target) {
                        continue;
                    }
                    seen.push(target);
                    let Some(item) = self.items.get(&target) else {
                        continue;
                    };
                    next.push(target);
                    entries.push(self.upstream_entry(item, depth, scope));
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }

        UpstreamEntry::sort_canonical(&mut entries);
        entries
    }

    /// One reached item classified against the walk's bound (`R-PRM-1`, `R-PRM-2`).
    pub(super) fn upstream_entry(
        &self,
        item: &Item,
        depth: u8,
        scope: &PromptScope,
    ) -> UpstreamEntry {
        // `R-ENT-2`: with no workspace the bound is the one project, because there is no implicit
        // workspace row to ask. MOD-147 D9: a workspace bound also holds its own scope row.
        let in_scope = scope
            .workspace
            .map_or(item.project_id == scope.project, |ws| {
                self.workspace_projects
                    .iter()
                    .any(|member| member.workspace_id == ws && member.project_id == item.project_id)
                    || self
                        .projects
                        .get(&item.project_id)
                        .is_some_and(|row| row.owner_workspace_id == Some(ws))
            });
        UpstreamEntry {
            item_id: item.id,
            qualified_key: format!("{}:{}", self.project_slug(item.project_id), item.key),
            title: item.title.clone(),
            status: item.status,
            depth,
            in_scope,
            summary: in_scope
                .then(|| {
                    self.latest_document(item.id, "summary")
                        .map(|d| d.body.clone())
                })
                .flatten(),
            latest_run_status: self.latest_run_status(item.id),
            latest_run_landing: self.latest_run_landing(item.id),
        }
    }

    /// The highest-`version` `document` of one kind on one item.
    pub(super) fn latest_document(&self, item: ItemId, kind: &str) -> Option<&Document> {
        self.documents
            .iter()
            .filter(|document| document.item_id == item && document.kind == kind)
            .max_by_key(|document| document.version)
    }

    /// The latest version of each named kind, in `kinds` order; an empty `kinds` means every kind
    /// the item has, in kind **byte** order (blueprint P-12).
    ///
    /// The `all.is_empty()` guard is not a shortcut: without it an item that has **no** documents
    /// resolves the empty `kinds` to an empty kind list and recurses on it forever, which is a
    /// stack overflow in a read path rather than an error a caller can see. `MemStore::demo`'s own
    /// `htui:FEAT-3` is such an item, and `documents_of_kinds(FEAT-3, &[])` is the call that
    /// found it.
    pub(super) fn documents_of_kinds(&self, item: ItemId, kinds: &[String]) -> Vec<Document> {
        if kinds.is_empty() {
            let mut all: Vec<String> = self
                .documents
                .iter()
                .filter(|document| document.item_id == item)
                .map(|document| document.kind.clone())
                .collect();
            all.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
            all.dedup();
            if all.is_empty() {
                return Vec::new();
            }
            return self.documents_of_kinds(item, &all);
        }
        kinds
            .iter()
            .filter_map(|kind| self.latest_document(item, kind).cloned())
            .collect()
    }

    /// The item's documents without their bodies, grouped by kind and ascending by version.
    pub(super) fn document_heads(&self, id: ItemId) -> Vec<DocumentHead> {
        let mut heads: Vec<DocumentHead> = self
            .documents
            .iter()
            .filter(|document| document.item_id == id)
            .map(Document::head)
            .collect();
        heads.sort_by(|left, right| {
            left.kind
                .cmp(&right.kind)
                .then_with(|| left.version.cmp(&right.version))
        });
        heads
    }

    /// The item's notes, ascending by `created_at`; ties keep insertion order.
    pub(super) fn item_notes(&self, id: ItemId) -> Vec<Note> {
        let mut notes: Vec<Note> = self
            .notes
            .iter()
            .filter(|note| note.item_id == id)
            .cloned()
            .collect();
        notes.sort_by_key(|note| note.created_at);
        notes
    }

    /// `box.hostname` of the box a run is on: the executing one, else the target (blueprint B.4).
    pub(super) fn run_hostname(&self, run: &Run) -> String {
        self.boxes
            .get(&run.driver())
            .map_or_else(String::new, |row| row.hostname.clone())
    }

    /// A run's steps, ordered by `(position, attempt, fanout_index)`.
    ///
    /// `prompt_tokens` and `trimmed` are [`prompt_summary`]'s projection of `run_step.trim_record`
    /// (plan D106), shared with the two SQL backends so the three cannot drift: the record itself
    /// is a whole JSON document and §6.1 returns neither it nor `prompt_digest`, so these two
    /// fields are the read seam's only trace of a written prompt audit.
    pub(super) fn run_steps(&self, run: RunId) -> Vec<RunStepSummary> {
        let mut steps: Vec<&RunStep> = self
            .steps
            .values()
            .filter(|step| step.run_id == run)
            .collect();
        steps.sort_by_key(|step| (step.position, step.attempt, step.fanout_index));
        steps
            .into_iter()
            .map(|step| {
                let (prompt_tokens, trimmed) = prompt_summary(step.trim_record.as_ref());
                RunStepSummary {
                    id: step.id,
                    position: step.position,
                    attempt: step.attempt,
                    fanout_index: step.fanout_index,
                    phase_name: step.phase_name.clone(),
                    agent_id: step.agent_id,
                    model: step.model.clone(),
                    status: step.status,
                    gate_outcome: step.gate_outcome,
                    started_at: step.started_at,
                    finished_at: step.finished_at,
                    prompt_tokens,
                    trimmed,
                    usage: step.usage.clone(),
                    selected: step.selected,
                    exit_code: step.exit_code,
                    verify_outcome: step.verify_outcome,
                    promoted_at: step.promoted_at,
                    agent_name: step
                        .agent_id
                        .and_then(|id| self.agents.get(&id))
                        .map(|agent| agent.name.clone()),
                    gate_note: step.gate_note.clone(),
                    opening: self.openings.get(&step.id).copied(),
                }
            })
            .collect()
    }

    /// The item's runs with their steps, newest first (§5.8 `idx_run_item`).
    pub(super) fn run_summaries(&self, id: ItemId) -> Vec<RunSummary> {
        let mut runs: Vec<&Run> = self
            .runs
            .values()
            .filter(|run| run.item_id == Some(id))
            .collect();
        runs.sort_by_key(|run| std::cmp::Reverse(run.queued_at));
        runs.into_iter()
            .map(|run| RunSummary {
                id: run.id,
                item_id: run.item_id,
                project_id: run.project_id,
                kind: run.kind,
                mode: run.mode,
                status: run.status,
                target_box_id: run.target_box_id,
                target_id: run.target_id,
                target_name: run
                    .target_id
                    .and_then(|id| self.target_row(id).ok())
                    .map(|target| target.name),
                target_source: run.target_source,
                executing_box_id: run.executing_box_id,
                box_hostname: self.run_hostname(run),
                queued_at: run.queued_at,
                started_at: run.started_at,
                finished_at: run.finished_at,
                failure: run.failure.clone(),
                parent_run_id: run.parent_run_id,
                parent_step_id: run.parent_step_id,
                steps: self.run_steps(run.id),
            })
            .collect()
    }

    /// The step's replay log ordered by `seq`, or `None` when nothing is cached for it (§7.5).
    pub(super) fn step_log(&self, step: StepId) -> Option<Vec<SessionEvent>> {
        let mut events: Vec<SessionEvent> = self
            .events
            .iter()
            .filter(|event| event.run_step_id == step)
            .cloned()
            .collect();
        if events.is_empty() {
            return None;
        }
        events.sort_by_key(|event| event.seq);
        Some(events)
    }

    /// MOD-43 M2 P3: the step's run and status with its rows from `from` on, `None` when no
    /// `run_step` row has that id. Read under the one lock the caller holds.
    pub(super) fn step_tail(&self, step: StepId, from: i32) -> Option<StepTail> {
        let row = self.steps.get(&step)?;
        let from = from.max(0);
        let mut events: Vec<SessionEvent> = self
            .events
            .iter()
            .filter(|event| event.run_step_id == step && event.seq >= from)
            .cloned()
            .collect();
        events.sort_by_key(|event| event.seq);
        Some(StepTail {
            run: row.run_id,
            status: row.status,
            events,
        })
    }

    /// MOD-72 plan D3: the item's `tool_call` rows per `(step, tool_kind)`, a kind that is not a
    /// JSON string counted as `other` (blueprint E3), in canonical order.
    pub(super) fn tool_call_counts(&self, item: ItemId) -> Vec<ToolCallCount> {
        let steps: BTreeSet<StepId> = self
            .steps
            .values()
            .filter(|step| {
                self.runs
                    .get(&step.run_id)
                    .is_some_and(|run| run.item_id == Some(item))
            })
            .map(|step| step.id)
            .collect();
        let mut counts: BTreeMap<(StepId, String), u32> = BTreeMap::new();
        for event in &self.events {
            if event.kind != EventKind::ToolCall || !steps.contains(&event.run_step_id) {
                continue;
            }
            let kind = event
                .payload
                .get("tool_kind")
                .and_then(Value::as_str)
                .unwrap_or("other");
            let calls = counts
                .entry((event.run_step_id, kind.to_owned()))
                .or_insert(0);
            // Blueprint H-5: saturate, never wrap.
            *calls = calls.saturating_add(1);
        }
        let mut rows: Vec<ToolCallCount> = counts
            .into_iter()
            .map(|((step, tool_kind), calls)| ToolCallCount {
                step,
                tool_kind,
                calls,
            })
            .collect();
        ToolCallCount::sort_canonical(&mut rows);
        rows
    }

    /// MOD-69 plan D2: the scope's candidates, grouped and sorted by `WaitingCandidate::assemble`:
    /// an item that is `blocked`, or that owns a run at `awaiting_approval` (MOD-144), or that is
    /// `open` over a `done` latest graph run holding a `refused` record (MOD-133 M2 E4), whose
    /// refused records ride along, or that waits for its close-out (MOD-135 S1, S2).
    pub(super) fn waiting_candidates(&self, scope: &Scope) -> Vec<WaitingCandidate> {
        let parked: BTreeSet<ItemId> = self
            .runs
            .values()
            .filter(|run| run.status == RunStatus::AwaitingApproval)
            .filter_map(|run| run.item_id)
            .collect();
        let mut refused: Vec<(ItemId, RefusedLanding)> = Vec::new();
        let mut close_outs: Vec<(ItemId, CloseOutWaiting)> = Vec::new();
        for item in self.items.values() {
            if !scope.contains(item.project_id) || item.status != Status::Open {
                continue;
            }
            let Some(run) = self
                .latest_graph_run_of(item.id)
                .filter(|run| run.status == RunStatus::Done)
            else {
                continue;
            };
            let records: Vec<&IntegrationRow> = self
                .integrations
                .range((run.id, RepoId(Uuid::nil()))..=(run.id, RepoId(Uuid::max())))
                .map(|(_, record)| record)
                .collect();
            if waits_for_close_out(
                item.status,
                Some(run.status),
                self.live_graph_run(item.id).is_some(),
                records.iter().map(|record| record.row.state),
            ) {
                close_outs.push((
                    item.id,
                    CloseOutWaiting {
                        run: run.id,
                        run_queued_at: run.queued_at,
                        since: records
                            .iter()
                            .map(|record| record.row.updated_at)
                            .fold(run.updated_at, DateTime::max),
                    },
                ));
            }
            refused.extend(
                self.integrations
                    .range((run.id, RepoId(Uuid::nil()))..=(run.id, RepoId(Uuid::max())))
                    .filter(|(_, record)| record.row.state == IntegrationState::Refused)
                    .filter_map(|(_, record)| {
                        let repo = self.repos.get(&record.row.repo_id)?;
                        Some((
                            item.id,
                            RefusedLanding {
                                run: run.id,
                                repo: repo.id,
                                repo_name: repo.name.clone(),
                                mode: record.row.mode,
                                target_branch: record.row.target_branch.clone(),
                                refusal: record.row.refusal.clone().unwrap_or_default(),
                                since: record.row.updated_at,
                                run_queued_at: run.queued_at,
                            },
                        ))
                    }),
            );
        }
        let landing: BTreeSet<ItemId> = refused
            .iter()
            .map(|(item, _)| *item)
            .chain(close_outs.iter().map(|(item, _)| *item))
            .collect();
        let items: Vec<Item> = self
            .items
            .values()
            .filter(|item| scope.contains(item.project_id))
            .filter(|item| {
                item.status == Status::Blocked
                    || parked.contains(&item.id)
                    || landing.contains(&item.id)
            })
            .cloned()
            .collect();
        let wanted: BTreeSet<ItemId> = items.iter().map(|item| item.id).collect();
        let runs: Vec<Run> = self
            .runs
            .values()
            .filter(|run| run.status.is_active())
            .filter(|run| run.item_id.is_some_and(|item| wanted.contains(&item)))
            .cloned()
            .collect();
        let owners: BTreeSet<RunId> = runs.iter().map(|run| run.id).collect();
        let steps: Vec<RunStep> = self
            .steps
            .values()
            .filter(|step| owners.contains(&step.run_id))
            .cloned()
            .collect();
        WaitingCandidate::assemble(scope, items, runs, steps, refused, close_outs)
    }

    /// Mints an item: counter upsert, key assembly and revision 1, all in one lock (§7.1, §4.1).
    pub(super) fn mint(&mut self, new: NewItem, now: DateTime<Utc>) -> Result<Item> {
        let kind = self.kinds.get(&new.kind_id).ok_or_else(|| {
            StoreError::Constraint(format!("item_kind `{}` does not exist", new.kind_id))
        })?;
        if kind.project_id != new.project_id {
            return Err(StoreError::Constraint(format!(
                "item_kind `{}` belongs to project `{}`, not `{}`",
                kind.prefix, kind.project_id, new.project_id
            )));
        }
        // MOD-130 M1 D11: after the kind, before the id and the author, as `PgStore`'s guard
        // (folded into the counter CTE) refuses before its insert can.
        level_target_refusal(&self.targets, "item.target_id", new.target_id)?;
        if self.items.contains_key(&new.id) {
            return Err(StoreError::Constraint(format!(
                "item `{}` already exists",
                new.id
            )));
        }
        // Before the counter moves: a §4.1 key number a refused mint consumed is never given back.
        require_author(new.created_by, "item.created_by")?;

        let prefix = kind.prefix.clone();
        let counter = self
            .item_key_counter
            .entry((new.project_id, prefix.clone()))
            .or_insert(0);
        *counter += 1;
        let key_number = *counter;

        let item = Item {
            id: new.id,
            project_id: new.project_id,
            kind_id: new.kind_id,
            key: format!("{prefix}-{key_number}"),
            key_prefix: prefix,
            key_number,
            title: new.title,
            body: new.body,
            status: Status::Open,
            priority: new.priority,
            required_tags: new.required_tags,
            touched_paths: new.touched_paths,
            step_graph_id: new.step_graph_id,
            target_id: new.target_id,
            version: 1,
            created_by: new.created_by,
            created_at: now,
            updated_at: now,
            closed_at: None,
            resolution: None,
        };

        self.revisions.insert(
            (item.id, 1),
            ItemRevision {
                item_id: item.id,
                version: 1,
                title: item.title.clone(),
                body: item.body.clone(),
                required_tags: item.required_tags.clone(),
                author_id: new.created_by,
                box_id: new.box_id,
                reason: "created".to_owned(),
                created_at: now,
            },
        );
        self.items.insert(item.id, item.clone());
        Ok(item)
    }

    /// Compare-and-set edit on `item.version` over exactly the §4.2 spec columns (§7.2).
    pub(super) fn update(
        &mut self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
        now: DateTime<Utc>,
    ) -> Result<UpdateOutcome> {
        let item = self
            .items
            .get_mut(&id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            })?;

        if item.version != expected_version {
            let head = item.clone();
            let ancestor = self
                .revisions
                .get(&(id, expected_version))
                .cloned()
                .ok_or_else(|| StoreError::NotFound {
                    entity: "item_revision",
                    id: format!("{id}@{expected_version}"),
                })?;
            return Ok(UpdateOutcome::Diverged { head, ancestor });
        }

        // Everything that can refuse the edit runs here, after the compare-and-set and before the
        // first write: `item` is borrowed mutably, so an `Err` returned mid-apply would leave a
        // half-edited item with no version bump and no revision.
        require_author(patch.author_id, "item_revision.author_id")?;
        if let Some(kind_id) = patch.kind_id {
            let kind = self.kinds.get(&kind_id).ok_or_else(|| {
                StoreError::Constraint(format!("item_kind `{kind_id}` does not exist"))
            })?;
            if kind.project_id != item.project_id {
                return Err(StoreError::Constraint(format!(
                    "item_kind `{}` belongs to project `{}`, not `{}`",
                    kind.prefix, kind.project_id, item.project_id
                )));
            }
        }
        // MOD-130 M1 D11: after the kind check, before the first write.
        if let Some(target_id) = patch.target_id {
            level_target_refusal(&self.targets, "item.target_id", target_id)?;
        }

        if let Some(kind_id) = patch.kind_id {
            item.kind_id = kind_id;
        }
        if let Some(title) = patch.title {
            item.title = title;
        }
        if let Some(body) = patch.body {
            item.body = body;
        }
        if let Some(required_tags) = patch.required_tags {
            item.required_tags = required_tags;
        }
        if let Some(priority) = patch.priority {
            item.priority = priority;
        }
        if let Some(touched_paths) = patch.touched_paths {
            item.touched_paths = touched_paths;
        }
        if let Some(step_graph_id) = patch.step_graph_id {
            item.step_graph_id = step_graph_id;
        }
        if let Some(target_id) = patch.target_id {
            item.target_id = target_id;
        }
        item.version += 1;
        item.updated_at = now;

        let head = item.clone();
        self.revisions.insert(
            (head.id, head.version),
            ItemRevision {
                item_id: head.id,
                version: head.version,
                title: head.title.clone(),
                body: head.body.clone(),
                required_tags: head.required_tags.clone(),
                author_id: patch.author_id,
                box_id: patch.box_id,
                reason: patch.reason,
                created_at: now,
            },
        );
        Ok(UpdateOutcome::Updated(head))
    }

    /// Compare-and-set on `status` alone: never bumps `version`, never writes a revision (§4.2),
    /// never touches `closed_at` (MOD-144: only close-out sets it).
    ///
    /// The order of MOD-4 plan D14 / D15: the row is looked up first, so a missing row is
    /// `NotFound` even when the pair is also illegal; then the ANA-2 §4.3 table refuses an illegal
    /// pair with `Constraint` **before** any write; only then does a stale `from` answer
    /// `Ok(false)`.
    pub(super) fn transition(
        &mut self,
        id: ItemId,
        from: Status,
        to: Status,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let item = self
            .items
            .get_mut(&id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            })?;
        legal_move(from, to)?;
        if item.status != from {
            return Ok(false);
        }
        item.status = to;
        item.updated_at = now;
        Ok(true)
    }

    /// The registry rows, ordered by name, each joined to this box's `agent_box` (MOD-2 plan D3).
    pub(super) fn agent_summaries(&self) -> Vec<AgentSummary> {
        let mut rows: Vec<&Agent> = self.agents.values().collect();
        rows.sort_by(|left, right| left.name.cmp(&right.name));
        rows.into_iter()
            .map(|agent| AgentSummary {
                agent: agent.clone(),
                on_box: self
                    .this_box
                    .and_then(|box_id| self.agent_boxes.get(&(agent.id, box_id)))
                    .cloned(),
                user_off: self
                    .this_box
                    .is_some_and(|box_id| self.agent_boxes_off.contains(&(agent.id, box_id))),
            })
            .collect()
    }

    /// MOD-40 plan D1: whether `row`'s run carries `fence`'s lease. `lease_owners` holds a run only
    /// while its lease names an owner ([`WriteStore::release_lease`] removes it), which is
    /// Postgres's `lease_owner IS NOT DISTINCT FROM $fence`. A function of the map rather than of
    /// `self`, so a caller can hold `steps` mutably while it asks.
    pub(super) fn fence_holds(
        lease_owners: &HashMap<RunId, Uuid>,
        row: &RunStep,
        fence: StepFence,
    ) -> Result<()> {
        if lease_owners.get(&row.run_id).copied() == fence.owner() {
            Ok(())
        } else {
            Err(StoreError::Fenced { step: row.id })
        }
    }

    /// Appends events, skipping every `(run_step_id, seq)` already stored, and answers how many
    /// rows landed (§4.3).
    ///
    /// Every event is validated **before** the first insert, because Postgres does the whole batch
    /// in one statement: a batch naming a step that does not exist must write none of its rows.
    /// Existence first, then the fence (MOD-40 plan D1), lowest step first, both before the first
    /// insert.
    ///
    /// MOD-43 M3 P4: each step the batch inserted at least one row of has its
    /// [`event_stored`](State::event_stored) stamp moved to `now`, the column default Postgres
    /// stamps each inserted row with; a row skipped as already stored moves nothing.
    pub(super) fn append_events(
        &mut self,
        fence: StepFence,
        events: &[SessionEvent],
        now: DateTime<Utc>,
    ) -> Result<usize> {
        for event in events {
            if !self.steps.contains_key(&event.run_step_id) {
                return Err(StoreError::Constraint(format!(
                    "session_event.run_step_id `{}` references no run_step",
                    event.run_step_id
                )));
            }
        }
        // Then the fence, before any row is written; the lowest step first, which is the one
        // Postgres's `fenced` CTE names (MOD-40 blueprint B6).
        let named: BTreeSet<StepId> = events.iter().map(|event| event.run_step_id).collect();
        for step in named {
            if let Some(row) = self.steps.get(&step) {
                Self::fence_holds(&self.lease_owners, row, fence)?;
            }
        }

        let mut inserted = 0;
        for event in events {
            // The primary key is the backstop, in the batch as well as against what is stored.
            if self
                .events
                .iter()
                .any(|row| row.run_step_id == event.run_step_id && row.seq == event.seq)
            {
                continue;
            }
            self.events.push(event.clone());
            self.event_stored.insert(event.run_step_id, now);
            inserted += 1;
        }
        Ok(inserted)
    }

    /// `run_step.usage`, plus `prompt_digest` when one is supplied (`docs/ANA-4.md` §4.1).
    pub(super) fn set_step_usage(
        &mut self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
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
        row.usage = Some(usage);
        if let Some(digest) = prompt_digest {
            row.prompt_digest = Some(digest);
        }
        row.updated_at = now;
        Ok(())
    }

    /// `run_step.prompt_digest` **and** `run_step.trim_record`, both, and nothing else
    /// (`docs/ANA-5.md` §4.4): the pre-flight audit the assembler writes before a session starts.
    ///
    /// Unconditional where [`set_step_usage`](State::set_step_usage)'s digest write is
    /// conditional: that one takes an `Option` because the chat path has no digest to offer on
    /// most calls (plan D97), while a caller of this one has assembled a prompt and always has
    /// both values.
    pub(super) fn set_step_prompt(
        &mut self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let row = self
            .steps
            .get_mut(&step)
            .ok_or_else(|| StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })?;
        // MOD-41 plan D1: existence, then the fence, then the write.
        Self::fence_holds(&self.lease_owners, row, fence)?;
        row.prompt_digest = Some(digest.to_owned());
        row.trim_record = Some(trim.clone());
        row.updated_at = now;
        Ok(())
    }

    /// Creates or edits one agent under compare-and-set on `updated_at` (MOD-40 plan D5), in
    /// Postgres's order (blueprint F-18): the id and the token, then the name, then the write.
    ///
    /// `None` inserts the row as given, stamps included, and is `Stale` on a stored id. `Some(t)`
    /// writes every column but the stamps where the stored `updated_at` is `t`: `created_at` is
    /// the stored row's and `updated_at` is the clock, which is what Postgres's `BEFORE UPDATE`
    /// trigger does, written out.
    pub(super) fn upsert_agent(
        &mut self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<Agent>> {
        match (self.agents.get(&agent.id), expected) {
            (Some(stored), None) => return Ok(CasOutcome::Stale(stored.clone())),
            (Some(stored), Some(token)) if stored.updated_at != token => {
                return Ok(CasOutcome::Stale(stored.clone()));
            }
            (None, Some(_)) => {
                return Err(StoreError::NotFound {
                    entity: "agent",
                    id: agent.id.to_string(),
                });
            }
            (None, None) | (Some(_), Some(_)) => {}
        }
        if self
            .agents
            .values()
            .any(|row| row.id != agent.id && row.name == agent.name)
        {
            return Err(StoreError::Constraint(format!(
                "agent_name_key: another agent is already named `{}`",
                agent.name
            )));
        }
        let row = match self.agents.get(&agent.id) {
            Some(stored) => Agent {
                created_at: stored.created_at,
                updated_at: now,
                ..agent.clone()
            },
            None => agent.clone(),
        };
        self.agents.insert(agent.id, row.clone());
        Ok(CasOutcome::Applied(row))
    }

    /// Insert-or-update on the composite primary key `(agent_id, box_id)`, both referents required
    /// (§5.7).
    ///
    /// `quota` and `quota_at` are written by neither branch (MOD-2 plan D74): the insert forces
    /// them to `None`, which is the two columns the `INSERT` list no longer names, and the update
    /// puts the stored pair back, which is the `SET quota = EXCLUDED.quota` the statement no longer
    /// carries. The two backends have to agree here or the conformance case passes on one and
    /// fails on the other.
    ///
    /// On the update, `enabled` is ANDed with the per-box switch (MOD-23 D242), which is
    /// `SET enabled = EXCLUDED.enabled AND NOT user_off`: a row the human switched off on this box
    /// stays off whatever the probe proposes. The insert is unchanged, since a fresh row has no
    /// switch.
    pub(super) fn upsert_agent_box(&mut self, row: &AgentBox, now: DateTime<Utc>) -> Result<()> {
        if !self.agents.contains_key(&row.agent_id) {
            return Err(StoreError::Constraint(format!(
                "agent_box.agent_id `{}` references no agent",
                row.agent_id
            )));
        }
        if !self.boxes.contains_key(&row.box_id) {
            return Err(StoreError::Constraint(format!(
                "agent_box.box_id `{}` references no box",
                row.box_id
            )));
        }
        let key = (row.agent_id, row.box_id);
        // Read before `get_mut` borrows `agent_boxes`: MOD-23 D242's veto.
        let switched_off = self.agent_boxes_off.contains(&key);
        match self.agent_boxes.get_mut(&key) {
            Some(stored) => {
                // D74: `*stored = row.clone()` is this backend's spelling of
                // `SET quota = EXCLUDED.quota`, so the stored pair is taken out and put back.
                let (quota, quota_at) = (stored.quota.clone(), stored.quota_at);
                *stored = row.clone();
                stored.quota = quota;
                stored.quota_at = quota_at;
                stored.enabled = row.enabled && !switched_off;
                stored.updated_at = now;
            }
            None => {
                // The two columns the `INSERT` list does not name.
                let fresh = AgentBox {
                    quota: None,
                    quota_at: None,
                    ..row.clone()
                };
                self.agent_boxes.insert(key, fresh);
            }
        }
        Ok(())
    }

    /// The two-column quota latch of `docs/ANA-4.md` §7 (plan D67): an existing row only, with
    /// `updated_at` bumped as `set_step_usage` bumps it and Postgres's `BEFORE UPDATE` trigger
    /// does it there, and newest `quota_at` wins (MOD-40 plan D4): an older one is `Ok(false)` and
    /// writes nothing, not even `updated_at`.
    pub(super) fn set_agent_box_quota(
        &mut self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let row = self
            .agent_boxes
            .get_mut(&(agent_id, box_id))
            .ok_or_else(|| StoreError::NotFound {
                entity: "agent_box",
                id: format!("{agent_id}/{box_id}"),
            })?;
        if row.quota_at.is_some_and(|stored| stored > quota_at) {
            return Ok(false);
        }
        row.quota = Some(quota);
        row.quota_at = Some(quota_at);
        row.updated_at = now;
        Ok(true)
    }

    /// The per-box switch (MOD-23 D242): Postgres's one statement, written out. The referents in
    /// `upsert_agent_box`'s order and with its sentences; then an absent row is inserted bare, and
    /// a present one gets `enabled` (switched off) or the stored probe's verdict (switched on), with
    /// `updated_at` bumped as the trigger does it there.
    pub(super) fn set_agent_box_enabled(
        &mut self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
        now: DateTime<Utc>,
    ) -> Result<()> {
        if !self.agents.contains_key(&agent_id) {
            return Err(StoreError::Constraint(format!(
                "agent_box.agent_id `{agent_id}` references no agent"
            )));
        }
        if !self.boxes.contains_key(&box_id) {
            return Err(StoreError::Constraint(format!(
                "agent_box.box_id `{box_id}` references no box"
            )));
        }
        let key = (agent_id, box_id);
        if enabled {
            self.agent_boxes_off.remove(&key);
        } else {
            self.agent_boxes_off.insert(key);
        }
        match self.agent_boxes.get_mut(&key) {
            Some(row) => {
                row.enabled = enabled && probe_says_ready(row.probe.as_ref());
                row.updated_at = now;
            }
            None => {
                // The column defaults of Postgres's two-column `INSERT`: never probed.
                self.agent_boxes.insert(
                    key,
                    AgentBox {
                        agent_id,
                        box_id,
                        enabled,
                        version: None,
                        path: None,
                        probed_at: None,
                        quota: None,
                        quota_at: None,
                        updated_at: now,
                        probe: None,
                    },
                );
            }
        }
        Ok(())
    }

    /// One box probe (MOD-7 D10): the nine probe columns, the whole `box_tool` set and the spec
    /// digest, or nothing. The checks run before any write, so a refusal leaves the store as it
    /// stood, as `PgStore`'s transaction rolls back.
    ///
    /// The box is looked up first, then the digest, then the tool names: `PgStore`'s
    /// `UPDATE .. WHERE id` answers an unknown box before any `CHECK` or key is consulted, so
    /// `NotFound` wins over every `Constraint` here too.
    pub(super) fn record_box_probe(&mut self, probe: &BoxProbe, now: DateTime<Utc>) -> Result<()> {
        self.box_probe_refusal(probe)?;
        let id = probe.box_id;
        let digest = &probe.spec_digest;
        let row = self
            .boxes
            .get_mut(&id)
            .expect("the box was looked up above, under the same lock");
        row.os_version.clone_from(&probe.os_version);
        row.cpu.clone_from(&probe.cpu);
        row.ram_mb = probe.ram_mb;
        row.gpu_present = probe.gpu_present;
        row.gpu_vendor.clone_from(&probe.gpu_vendor);
        row.probed_tags.clone_from(&probe.probed_tags);
        row.htui_version.clone_from(&probe.htui_version);
        row.last_probed_at = Some(probe.probed_at);
        row.updated_at = now;
        self.box_tools.retain(|tool| tool.box_id != id);
        self.box_tools
            .extend(probe.tools.iter().map(|tool| BoxTool {
                box_id: id,
                name: tool.name.clone(),
                version: tool.version.clone(),
                path: tool.path.clone(),
                probed_at: probe.probed_at,
            }));
        self.box_probe_digests.insert(id, digest.clone());
        Ok(())
    }

    /// [`State::record_box_probe`]'s refusals, in its order, with no write (MOD-131 M1: shared
    /// with [`State::record_target_probe`], whose prober check comes after them).
    pub(super) fn box_probe_refusal(&self, probe: &BoxProbe) -> Result<()> {
        let id = probe.box_id;
        if !self.boxes.contains_key(&id) {
            return Err(StoreError::NotFound {
                entity: "box",
                id: id.to_string(),
            });
        }
        let digest = &probe.spec_digest;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(StoreError::Constraint(format!(
                "box.probe_spec_digest `{digest}` is not a lowercase sha256 hex digest"
            )));
        }
        let mut names = HashSet::new();
        if let Some(name) = probe
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .find(|name| !names.insert(*name))
        {
            return Err(StoreError::Constraint(format!(
                "box_tool `{name}` is listed twice for box `{}`",
                probe.box_id
            )));
        }
        Ok(())
    }

    /// MOD-131 M1 (P9): a target probe's `by` names a stored box
    /// (`target.probed_by_box_id`'s foreign key).
    pub(super) fn prober_refusal(&self, by: BoxId) -> Result<()> {
        if self.boxes.contains_key(&by) {
            Ok(())
        } else {
            Err(StoreError::Constraint(references_no_row(
                "target.probed_by_box_id",
                by,
                "box",
            )))
        }
    }

    /// Every box of `user` with its tools and recorded digest (MOD-7 D10, D18): boxes by id,
    /// tools by name bytes, the order `PgStore`'s `COLLATE "C"` gives. `None` (an empty store) has
    /// no boxes.
    pub(super) fn box_records(&self, user: Option<UserId>) -> Vec<BoxRecord> {
        let Some(user) = user else {
            return Vec::new();
        };
        let mut rows: Vec<&BoxRow> = self
            .boxes
            .values()
            .filter(|row| row.user_id == user)
            .collect();
        rows.sort_by_key(|row| row.id);
        rows.into_iter()
            .map(|row| {
                let mut tools: Vec<BoxTool> = self
                    .box_tools
                    .iter()
                    .filter(|tool| tool.box_id == row.id)
                    .cloned()
                    .collect();
                tools.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
                BoxRecord {
                    row: row.clone(),
                    tools,
                    probe_spec_digest: self.box_probe_digests.get(&row.id).cloned(),
                }
            })
            .collect()
    }

    /// `edit_version` compare-and-set on one box of `user` (MOD-7 D41): `NotFound` for an unknown
    /// id or another user's box, then `Stale` for a spent token, then `Constraint` for a tag, an
    /// unknown executor or a non-object `settings` blob (MOD-41 plan D10), and only then the
    /// write. The executor is written as one key of the blob, so every other key survives. `now`
    /// stands in for Postgres's `set_updated_at` trigger.
    pub(super) fn edit_box(
        &mut self,
        user: Option<UserId>,
        id: BoxId,
        expected: i32,
        edit: BoxEdit,
        now: DateTime<Utc>,
    ) -> Result<CasOutcome<BoxRow>> {
        let Some(row) = self.boxes.get(&id).filter(|row| Some(row.user_id) == user) else {
            return Err(StoreError::NotFound {
                entity: "box",
                id: id.to_string(),
            });
        };
        if row.edit_version != expected {
            return Ok(CasOutcome::Stale(row.clone()));
        }
        let tags = edit
            .declared_tags
            .as_deref()
            .map(canonical_declared_tags)
            .transpose()
            .map_err(StoreError::Constraint)?;
        if matches!(edit.executor, Some(Executor::Other(_))) {
            return Err(StoreError::Constraint(EXECUTOR_MUST_BE_KNOWN.to_owned()));
        }
        if edit.executor.is_some() && !row.settings.is_object() {
            return Err(StoreError::Constraint(
                BOX_SETTINGS_NOT_AN_OBJECT.to_owned(),
            ));
        }
        let row = self
            .boxes
            .get_mut(&id)
            .expect("the box was looked up above, under the same lock");
        if let Some(tags) = tags {
            row.declared_tags = tags;
        }
        if let Some(quirks) = edit.quirks {
            row.quirks = quirks;
        }
        if let Some(executor) = edit.executor {
            row.settings.as_object_mut().expect("checked above").insert(
                Executor::KEY.to_owned(),
                Value::String(executor.as_str().to_owned()),
            );
        }
        row.edit_version += 1;
        row.updated_at = now;
        Ok(CasOutcome::Applied(row.clone()))
    }

    /// The `run` / `run_step` pair of a free-standing chat, both a no-op when the id is already
    /// stored (plan D4: `ON CONFLICT (id) DO NOTHING`).
    pub(super) fn start_chat_run(&mut self, chat: &ChatRunSpec) -> Result<()> {
        if !self.projects.contains_key(&chat.project_id) {
            return Err(StoreError::Constraint(format!(
                "run.project_id `{}` references no project",
                chat.project_id
            )));
        }
        if !self.boxes.contains_key(&chat.target_box_id) {
            return Err(StoreError::Constraint(format!(
                "run.target_box_id `{}` references no box",
                chat.target_box_id
            )));
        }
        require_author(chat.started_by, "run.started_by")?;
        if let Some(agent) = chat.agent_id
            && !self.agents.contains_key(&agent)
        {
            return Err(StoreError::Constraint(format!(
                "run_step.agent_id `{agent}` references no agent"
            )));
        }

        self.runs.entry(chat.run_id).or_insert_with(|| Run {
            workspace_id: None,
            id: chat.run_id,
            project_id: chat.project_id,
            item_id: None,
            kind: RunKind::Chat,
            mode: RunMode::Manual,
            status: RunStatus::Running,
            target_box_id: chat.target_box_id,
            executing_box_id: Some(chat.target_box_id),
            graph_snapshot: None,
            started_by: chat.started_by,
            queued_at: chat.started_at,
            started_at: Some(chat.started_at),
            finished_at: None,
            failure: None,
            repo_scope: Vec::new(),
            lease_box_id: None,
            lease_expires_at: None,
            updated_at: chat.started_at,
            target_id: None,
            target_source: None,
            parent_run_id: None,
            parent_step_id: None,
        });
        self.steps.entry(chat.step_id).or_insert_with(|| RunStep {
            id: chat.step_id,
            run_id: chat.run_id,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: chat.phase_name.clone(),
            agent_id: chat.agent_id,
            model: chat.model.clone(),
            status: StepStatus::Running,
            gate_outcome: None,
            gate_note: None,
            selected: None,
            exit_code: None,
            prompt_digest: None,
            trim_record: None,
            usage: None,
            isolation_path: None,
            started_at: Some(chat.started_at),
            finished_at: None,
            verify_outcome: None,
            verify_exit_code: None,
            promoted_at: None,
            branch: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
            updated_at: chat.started_at,
        });
        Ok(())
    }

    /// Closes both rows of a chat run (plan D4).
    pub(super) fn finish_chat_run(
        &mut self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let step_status = chat_step_status(status)
            .ok_or_else(|| StoreError::Constraint(not_a_terminal_status(status)))?;
        if !self.runs.contains_key(&run) {
            return Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            });
        }
        if !self.steps.contains_key(&step) {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        }
        if let Some(row) = self.runs.get_mut(&run) {
            row.status = status;
            row.finished_at = Some(finished_at);
            row.updated_at = now;
        }
        if let Some(row) = self.steps.get_mut(&step) {
            row.status = step_status;
            row.finished_at = Some(finished_at);
            row.updated_at = now;
        }
        Ok(())
    }

    /// A coordinator turn's `run` / `run_step` pair (MOD-136 S4), with `PgStore`'s checks in its
    /// order: the project, the owner (S3), the box, the author and the agent. Then the run: a new
    /// id that finds the owner's live turn (`uq_run_coordinator_live`) writes nothing and answers
    /// [`CoordinatorStart::Live`]; an id already stored is a replay, which writes the step only if it
    /// is missing.
    pub(super) fn start_coordinator_run(
        &mut self,
        spec: &CoordinatorRunSpec,
    ) -> Result<CoordinatorStart> {
        if spec.relayed_from.is_some() {
            return Err(StoreError::Constraint(relayed_turn_needs_a_lease()));
        }
        self.check_coordinator_spec(spec)?;
        let project = spec.owner.project();

        if !self.runs.contains_key(&spec.run_id) {
            let live = self
                .runs
                .values()
                .find(|run| {
                    run.kind == RunKind::Coordinator
                        && run.project_id == project
                        && !run.status.is_terminal()
                })
                .map(|run| run.id);
            if let Some(run) = live {
                let step = self
                    .steps
                    .values()
                    .find(|step| step.run_id == run && step.position == 0)
                    .map(|step| step.id)
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "run_step",
                        id: run.to_string(),
                    })?;
                return Ok(CoordinatorStart::Live { run, step });
            }
            self.insert_coordinator_run(spec);
        }
        self.insert_coordinator_step(spec);
        Ok(CoordinatorStart::Started)
    }

    /// The checks every coordinator start makes, in this order: the project, the owner (S3), the box,
    /// the author and the agent (MOD-136 S4).
    fn check_coordinator_spec(&self, spec: &CoordinatorRunSpec) -> Result<()> {
        let project = spec.owner.project();
        let Some(row) = self.projects.get(&project) else {
            return Err(StoreError::Constraint(format!(
                "run.project_id `{project}` references no project"
            )));
        };
        match spec.owner {
            CoordinatorOwner::Project(_) if row.owner_workspace_id.is_some() => {
                return Err(StoreError::Constraint(coordinator_owner_is_a_scope_row(
                    &row.slug,
                )));
            }
            CoordinatorOwner::Workspace { workspace, .. }
                if row.owner_workspace_id != Some(workspace) =>
            {
                return Err(StoreError::Constraint(coordinator_owner_not_the_scope_row(
                    &row.slug, workspace,
                )));
            }
            CoordinatorOwner::Project(_) | CoordinatorOwner::Workspace { .. } => {}
        }
        if !self.boxes.contains_key(&spec.target_box_id) {
            return Err(StoreError::Constraint(format!(
                "run.target_box_id `{}` references no box",
                spec.target_box_id
            )));
        }
        require_author(spec.started_by, "run.started_by")?;
        if !self.agents.contains_key(&spec.agent_id) {
            return Err(StoreError::Constraint(format!(
                "run_step.agent_id `{}` references no agent",
                spec.agent_id
            )));
        }
        Ok(())
    }

    /// A coordinator turn's `run` / `run_step` pair under its host's lease (MOD-136 M3 S2, S3), with
    /// `PgStore`'s steps in its order: the `ttl`, the spec's checks, `checklist_of` (a `graph` run
    /// of the owner's project), the reaping of the owner's live turn whose lease expired by `now`
    /// (never the spec's own run), then the run: an id already stored is a replay, which writes the
    /// step only if it is missing and answers `Started`; a graph run that has a turn answers
    /// `Checklisted`; the owner's live turn answers `Live`; else the rows are written.
    pub(super) fn start_coordinator_turn(
        &mut self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
        now: DateTime<Utc>,
    ) -> Result<TurnStart> {
        let ttl = TimeDelta::microseconds(lease_ttl_micros(lease.ttl)?);
        self.check_coordinator_spec(spec)?;
        let project = spec.owner.project();
        if let Some(graph) = checklist_of
            && !self
                .runs
                .get(&graph)
                .is_some_and(|run| run.kind == RunKind::Graph && run.project_id == project)
        {
            return Err(StoreError::Constraint(checklist_turn_needs_a_graph_run()));
        }
        self.check_relay(spec, checklist_of)?;

        let expired: Vec<RunId> = self
            .runs
            .values()
            .filter(|run| {
                run.kind == RunKind::Coordinator
                    && run.project_id == project
                    && matches!(run.status, RunStatus::Running | RunStatus::AwaitingApproval)
                    && run.id != spec.run_id
                    && run.lease_expires_at.is_some_and(|until| until <= now)
            })
            .map(|run| run.id)
            .collect();
        for run in expired {
            self.interrupt_coordinator_turn(run, now);
        }

        if !self.runs.contains_key(&spec.run_id) {
            if let Some(turn) = checklist_of.and_then(|graph| self.checklist_turns.get(&graph)) {
                return Ok(TurnStart::Checklisted { run: *turn });
            }
            let live = self
                .runs
                .values()
                .find(|run| {
                    run.kind == RunKind::Coordinator
                        && run.project_id == project
                        && !run.status.is_terminal()
                })
                .map(|run| (run.id, run.lease_box_id));
            if let Some((run, box_id)) = live {
                let step = self
                    .steps
                    .values()
                    .find(|step| step.run_id == run && step.position == 0)
                    .map(|step| step.id)
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "run_step",
                        id: run.to_string(),
                    })?;
                return Ok(TurnStart::Live { run, step, box_id });
            }
            self.insert_coordinator_run(spec);
            if let Some(row) = self.runs.get_mut(&spec.run_id) {
                row.lease_box_id = Some(lease.box_id);
                row.lease_expires_at = Some(now + ttl);
            }
            self.lease_owners.insert(spec.run_id, lease.owner);
            if let Some(graph) = checklist_of {
                self.checklist_turns.insert(graph, spec.run_id);
            }
            if let Some(origin) = spec.relayed_from {
                self.relayed_turns.insert(spec.run_id, origin);
            }
        }
        self.insert_coordinator_step(spec);
        Ok(TurnStart::Started)
    }

    /// Fails a live coordinator turn whose host is gone, with its running steps and the words of
    /// [`coordinator_turn_interrupted`]; its lease is released as [`State::release_lease`]
    /// releases it.
    fn interrupt_coordinator_turn(&mut self, run: RunId, now: DateTime<Utc>) {
        self.lease_owners.remove(&run);
        if let Some(row) = self.runs.get_mut(&run) {
            row.status = RunStatus::Failed;
            row.finished_at = Some(now);
            row.failure = Some(coordinator_turn_interrupted());
            row.lease_expires_at = Some(now);
            row.updated_at = now;
        }
        self.close_running_steps(run, StepStatus::Failed, now);
    }

    /// Moves every `running` step of `run` to `to`, finished at `now`.
    fn close_running_steps(&mut self, run: RunId, to: StepStatus, now: DateTime<Utc>) {
        for step in self
            .steps
            .values_mut()
            .filter(|step| step.run_id == run && step.status == StepStatus::Running)
        {
            step.status = to;
            step.finished_at = Some(now);
            step.updated_at = now;
        }
    }

    /// [`WriteStore::finish_coordinator_turn`]: fenced on the lease owner, and `false` for a turn
    /// already terminal or a run that is not a coordinator turn.
    pub(super) fn finish_coordinator_turn(
        &mut self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let step_status = chat_step_status(status)
            .ok_or_else(|| StoreError::Constraint(not_a_terminal_status(status)))?;
        let row = self.runs.get(&run).ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        if row.kind != RunKind::Coordinator
            || row.status.is_terminal()
            || self.lease_owners.get(&run) != Some(&owner)
        {
            return Ok(false);
        }
        self.lease_owners.remove(&run);
        if let Some(row) = self.runs.get_mut(&run) {
            row.status = status;
            row.finished_at = Some(now);
            row.failure = failure.map(str::to_owned);
            row.lease_expires_at = Some(now);
            row.updated_at = now;
        }
        self.close_running_steps(run, step_status, now);
        Ok(true)
    }

    /// [`WriteStore::reap_coordinator_turns`], oldest first by `(queued_at, id)`.
    pub(super) fn reap_coordinator_turns(
        &mut self,
        box_id: BoxId,
        now: DateTime<Utc>,
    ) -> Vec<RunId> {
        let mut dead: Vec<(DateTime<Utc>, RunId)> = self
            .runs
            .values()
            .filter(|run| {
                run.kind == RunKind::Coordinator
                    && run.status == RunStatus::Running
                    && run.executing_box_id == Some(box_id)
                    && run.lease_expires_at.is_none_or(|until| until <= now)
            })
            .map(|run| (run.queued_at, run.id))
            .collect();
        dead.sort_unstable();
        for (_, run) in &dead {
            self.interrupt_coordinator_turn(*run, now);
        }
        dead.into_iter().map(|(_, run)| run).collect()
    }

    /// [`WriteStore::checklist_turns_due`] over the `items` projection's own summaries.
    pub(super) fn checklist_turns_due(&self, box_id: BoxId) -> Vec<ChecklistDue> {
        let mut due: Vec<(Option<DateTime<Utc>>, ChecklistDue)> = Vec::new();
        for item in self.items.values() {
            if self.summary_of(item).state() != ItemState::Done {
                continue;
            }
            let Some(run) = self.latest_graph_run_of(item.id) else {
                continue;
            };
            let coordinated = self
                .projects
                .get(&item.project_id)
                .and_then(|project| project.settings.get("coordinator"))
                .is_some_and(|value| !value.is_null());
            if run.executing_box_id != Some(box_id)
                || !coordinated
                || self.checklist_turns.contains_key(&run.id)
            {
                continue;
            }
            due.push((
                run.finished_at,
                ChecklistDue {
                    item: item.id,
                    item_key: item.key.clone(),
                    project: item.project_id,
                    owner: CoordinatorOwner::Project(item.project_id),
                    run: run.id,
                    started_by: run.started_by,
                },
            ));
        }
        // `ORDER BY run.finished_at, item.id`: a run with no finish time sorts last, as NULLs do.
        due.sort_by_key(|(finished, due)| (finished.is_none(), *finished, due.item));
        due.truncate(CHECKLIST_TURNS_DUE_MAX);
        due.into_iter().map(|(_, due)| due).collect()
    }

    /// MOD-136 M4 S2: the relay checks of `start_coordinator_turn`, in `PgStore`'s order: the origin
    /// is a live coordinator turn, it is not itself relayed, it is a workspace's (its project is a
    /// scope row), the owner is a member project of that workspace, and no `checklist_of` rides
    /// along. A relayed turn is a project's, so the one-hop check precedes the scope-row one: it is
    /// what names a relayed origin.
    fn check_relay(&self, spec: &CoordinatorRunSpec, checklist_of: Option<RunId>) -> Result<()> {
        let Some(origin) = spec.relayed_from else {
            return Ok(());
        };
        let live = self.runs.get(&origin).filter(|run| {
            run.kind == RunKind::Coordinator
                && matches!(run.status, RunStatus::Running | RunStatus::AwaitingApproval)
        });
        let Some(live) = live else {
            return Err(StoreError::Constraint(relay_needs_a_workspace_turn()));
        };
        if self.relayed_turns.contains_key(&origin) {
            return Err(StoreError::Constraint(relay_is_one_hop()));
        }
        let Some((workspace, scope_slug)) =
            self.projects.get(&live.project_id).and_then(|project| {
                project
                    .owner_workspace_id
                    .map(|ws| (ws, project.slug.clone()))
            })
        else {
            return Err(StoreError::Constraint(relay_needs_a_workspace_turn()));
        };
        let below = matches!(
            spec.owner,
            CoordinatorOwner::Project(project)
                if self.workspace_projects.iter().any(|row| {
                    row.workspace_id == workspace && row.project_id == project
                })
        );
        if !below {
            let slug = self
                .projects
                .get(&spec.owner.project())
                .map(|project| project.slug.clone())
                .unwrap_or_default();
            return Err(StoreError::Constraint(relay_target_not_below(
                &slug,
                &scope_slug,
            )));
        }
        if checklist_of.is_some() {
            return Err(StoreError::Constraint(relayed_turn_is_not_a_checklist()));
        }
        Ok(())
    }

    /// [`WriteStore::relayed_turns`]: the turns whose origin is a coordinator turn of `project`,
    /// newest first by `(started_at, id)`.
    pub(super) fn relayed_turns(&self, project: ProjectId, limit: u8) -> Vec<RelayedTurn> {
        let mut turns: Vec<(&Run, RunId, StepId)> = self
            .relayed_turns
            .iter()
            .filter_map(|(turn, origin)| {
                let origin_run = self.runs.get(origin)?;
                if origin_run.kind != RunKind::Coordinator || origin_run.project_id != project {
                    return None;
                }
                let run = self.runs.get(turn)?;
                let step = self
                    .steps
                    .values()
                    .find(|step| step.run_id == run.id && step.position == 0)?;
                Some((run, *origin, step.id))
            })
            .collect();
        turns.sort_by_key(|(run, _, _)| std::cmp::Reverse((run.started_at, run.id)));
        turns.truncate(usize::from(limit.min(RELAYED_TURNS_MAX)));
        turns
            .into_iter()
            .map(|(run, origin, step)| RelayedTurn {
                run: run.id,
                step,
                project: run.project_id,
                origin,
                status: run.status,
                started_at: run.started_at.unwrap_or(run.queued_at),
                finished_at: run.finished_at,
                failure: run.failure.clone(),
            })
            .collect()
    }

    /// [`WriteStore::coordinator_groups`]: the workspace's own coordinator, then one per member
    /// project by `(position, slug)`.
    pub(super) fn coordinator_groups(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Vec<CoordinatorGroup>> {
        let not_found = || StoreError::NotFound {
            entity: "workspace",
            id: workspace.to_string(),
        };
        if !self.workspaces.contains_key(&workspace) {
            return Err(not_found());
        }
        let scope_row = self.scope_row_of(workspace).ok_or_else(not_found)?;
        let mut members: Vec<(i32, String, ProjectId)> = self
            .workspace_projects
            .iter()
            .filter(|row| row.workspace_id == workspace)
            .filter_map(|row| {
                let project = self.projects.get(&row.project_id)?;
                Some((row.position, project.slug.clone(), project.id))
            })
            .collect();
        members.sort();
        let owners = std::iter::once(CoordinatorOwner::Workspace {
            workspace,
            scope_row,
        })
        .chain(
            members
                .into_iter()
                .map(|(_, _, project)| CoordinatorOwner::Project(project)),
        );
        Ok(owners
            .map(|owner| {
                let project = owner.project();
                let slug = self
                    .projects
                    .get(&project)
                    .map(|row| row.slug.clone())
                    .unwrap_or_default();
                let runs = || {
                    self.runs
                        .values()
                        .filter(|run| run.kind == RunKind::Coordinator && run.project_id == project)
                };
                let newest = runs().max_by_key(|run| (run.started_at, run.id));
                let latest = newest.and_then(|run| {
                    let step = self
                        .steps
                        .values()
                        .find(|step| step.run_id == run.id && step.position == 0)?;
                    Some(CoordinatorTurn {
                        run: run.id,
                        step: step.id,
                        status: run.status,
                        agent_id: step.agent_id,
                        executing_box: run.executing_box_id,
                        finished_at: run.finished_at,
                    })
                });
                CoordinatorGroup {
                    owner,
                    slug,
                    turns: u32::try_from(runs().count()).unwrap_or(u32::MAX),
                    latest,
                    latest_started_at: newest.and_then(|run| run.started_at),
                }
            })
            .collect())
    }

    /// [`WriteStore::last_coordinator_turn`]: the newest terminal turn of `project` by
    /// `(started_at, id)`.
    pub(super) fn last_coordinator_turn(&self, project: ProjectId) -> Option<CoordinatorTurn> {
        let run = self
            .runs
            .values()
            .filter(|run| {
                run.kind == RunKind::Coordinator
                    && run.project_id == project
                    && run.status.is_terminal()
            })
            .max_by_key(|run| (run.started_at, run.id))?;
        let step = self
            .steps
            .values()
            .find(|step| step.run_id == run.id && step.position == 0)?;
        Some(CoordinatorTurn {
            run: run.id,
            step: step.id,
            status: run.status,
            agent_id: step.agent_id,
            executing_box: run.executing_box_id,
            finished_at: run.finished_at,
        })
    }

    /// The coordinator run row of `spec`: running, on its target box, holding no lease.
    fn insert_coordinator_run(&mut self, spec: &CoordinatorRunSpec) {
        self.runs.insert(
            spec.run_id,
            Run {
                workspace_id: spec.owner.workspace(),
                id: spec.run_id,
                project_id: spec.owner.project(),
                item_id: None,
                kind: RunKind::Coordinator,
                mode: RunMode::Manual,
                status: RunStatus::Running,
                target_box_id: spec.target_box_id,
                executing_box_id: Some(spec.target_box_id),
                graph_snapshot: None,
                started_by: spec.started_by,
                queued_at: spec.started_at,
                started_at: Some(spec.started_at),
                finished_at: None,
                failure: None,
                repo_scope: Vec::new(),
                lease_box_id: None,
                lease_expires_at: None,
                updated_at: spec.started_at,
                target_id: None,
                target_source: None,
                parent_run_id: None,
                parent_step_id: None,
            },
        );
    }

    /// The one step of `spec`, if it is not stored yet.
    fn insert_coordinator_step(&mut self, spec: &CoordinatorRunSpec) {
        self.steps.entry(spec.step_id).or_insert_with(|| RunStep {
            id: spec.step_id,
            run_id: spec.run_id,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: COORDINATOR_PHASE.to_owned(),
            agent_id: Some(spec.agent_id),
            model: Some(spec.model.clone()),
            status: StepStatus::Running,
            gate_outcome: None,
            gate_note: None,
            selected: None,
            exit_code: None,
            prompt_digest: None,
            trim_record: None,
            usage: None,
            isolation_path: None,
            started_at: Some(spec.started_at),
            finished_at: None,
            verify_outcome: None,
            verify_exit_code: None,
            promoted_at: None,
            branch: None,
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
            updated_at: spec.started_at,
        });
    }
}
