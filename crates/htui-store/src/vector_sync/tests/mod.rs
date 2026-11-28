//! Tests of `vector_sync`.
#![cfg(test)]

use super::*;
use crate::vector::{MemVectorStore, SearchQuery, memory_point_id, note_point_id, plan_point_id};
use chrono::Utc;
use htui_core::fixtures::ids;
use htui_core::model::document::GOALS_KIND;
use htui_core::model::{
    ChatRunSpec, CoverageRow, DocumentHead, EventRole, ItemCitation, ItemPatch, ItemSummary,
    LinkGraph, MemoryBody, MemoryFreshness, MemoryKind, MemoryPatch, MemoryRevision, MemorySource,
    MemorySubject, MemorySupersede, MemoryUpdate, NewDocument, NewItem, NewMemoryEntry, NewNote,
    NewOwnerDocument, Note, ProjectChanges, PromptScope, RequirementArea, RequirementPatch,
    RequirementRevision, RequirementSpec, RequirementState, Resolution, ResolvedInput, Run, RunId,
    RunPlan, RunStep, RunStepCommit, RunStepTree, RunSummary, SessionEvent, Status, StepId,
    StepTail, SuspectReason, ToolCallCount, UpstreamEntry, WaitingCandidate, WorkspaceId,
};
use htui_core::store::{MemStore, Result as StoreResult, StepFence, WriteStore};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn item_of(p: &ConceptPoint) -> Option<ItemId> {
    p.subject.owner().item()
}

fn scope(projects: Vec<ProjectId>) -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: projects,
    }
}

async fn item_with_documents(read: &MemStore) -> Item {
    let summaries = read
        .items(&scope(vec![ids::PROJECT_HTUI]), &ItemFilter::default())
        .await
        .unwrap();
    for s in summaries {
        if !read.documents(s.id).await.unwrap().is_empty() {
            return read.item(s.id).await.unwrap().unwrap();
        }
    }
    panic!("the demo fixture has an htui item with documents");
}

// MOD-112 M3 D4, D6, D7, D10: notes and transcripts.

fn of_type(store: &MemVectorStore, point_type: PointType) -> Vec<ConceptPoint> {
    store
        .points()
        .into_iter()
        .filter(|p| p.point_type() == point_type)
        .collect()
}

/// A rule-matching Anthropic key, built so no scanner meets it whole in the source.
fn credential() -> String {
    format!("sk-ant-api03-{}", "x".repeat(32))
}

/// A vector store that counts its index reads and the types `indexed_of` is asked for, and its
/// neighbour queries (MOD-167 M2 T4).
struct Counting<'a> {
    inner: &'a MemVectorStore,
    indexed: AtomicUsize,
    indexed_of: Mutex<Vec<BTreeSet<&'static str>>>,
    /// Every `memory_neighbours` call, answered or failed.
    neighbour_queries: AtomicUsize,
    /// `memory_neighbours` fails while this is set.
    neighbours_fail: AtomicBool,
    /// `memory_neighbours` answers `None`, "no point", for these entries (MOD-167 M2 F1).
    no_point: Mutex<BTreeSet<MemoryEntryId>>,
    /// `memory_neighbours` turns its first neighbour's cosine into NaN while this is set.
    nan_score: AtomicBool,
    /// What `embedder` answers, instead of the inner store's.
    embedder: Option<crate::embed::EmbedderIdentity>,
}

fn requirement_points(store: &MemVectorStore) -> Vec<ConceptPoint> {
    store
        .points()
        .into_iter()
        .filter(|p| p.point_type() == PointType::Requirement)
        .collect()
}

async fn write_owner_document(
    read: &MemStore,
    project: ProjectId,
    kind: &str,
    title: &str,
    body: &str,
) -> OwnerDocument {
    read.write_owner_document(NewOwnerDocument {
        id: DocumentId::new(),
        project_id: project,
        kind: kind.into(),
        title: title.into(),
        body: body.into(),
        created_by: ids::USER,
        created_at: Utc::now(),
    })
    .await
    .unwrap()
}

fn indexed_documents(points: &[ConceptPoint]) -> BTreeSet<DocumentId> {
    points
        .iter()
        .filter_map(|p| p.document.as_ref().map(|d| d.id))
        .collect()
}

/// A guard that answers `answer` and counts how often it was asked (MOD-159 D6).
struct CountingGuard {
    answer: bool,
    asked: AtomicUsize,
}

/// Plants the point of an item the store does not have under `project`, as if the item had
/// been deleted since the last sync; its ID.
async fn plant_ghost_item(read: &MemStore, store: &MemVectorStore, project: ProjectId) -> ItemId {
    let mut ghost = item_point(&item_with_documents(read).await);
    let ghost_id = ItemId::new();
    if let Subject::Item { id, .. } = &mut ghost.subject {
        *id = ghost_id;
    }
    ghost.project_id = project;
    store.upsert(vec![ghost]).await.unwrap();
    ghost_id
}

/// `MemStore` as a pass that listed before some rows existed: its first listing of each kind
/// misses them, while a re-listing finds them (MOD-159 D6). A read by ID of the hidden item
/// or requirement answers `None`, so only a re-listing can keep their points (review R1).
struct Unlisted<'a> {
    inner: &'a MemStore,
    item: Option<ItemId>,
    requirement: Option<RequirementId>,
    document: Mutex<Option<DocumentId>>,
    /// A note the first `index_notes` misses (MOD-112 M3 D10).
    note: Option<NoteId>,
    /// A step the first `index_transcripts` misses (M3 R1 L6).
    step: Option<StepId>,
    /// A memory entry the first `memory_entries` misses (MOD-167 M1 S6).
    memory: Option<MemoryEntryId>,
    /// `memory_entries` answers `None`, "not available here" (the offline mirror).
    memory_unavailable: bool,
    /// An entry whose listed body holds a credential and whose listed `version` is raised by
    /// the `i32`: what a scrubber rule added since the entry was written would refuse (MOD-167
    /// M1 F1 R2, R3). `0` is the entry as it stood when its point was built.
    memory_tainted: Option<(MemoryEntryId, i32)>,
    items_listed: AtomicBool,
    requirements_listed: AtomicBool,
    notes_listed: AtomicBool,
    transcripts_listed: AtomicBool,
    memory_listed: AtomicBool,
}

// MOD-159 M2 D7: the incremental pass.

/// The store's clock now: the `since` of a change read covering every write after it.
async fn clock(read: &MemStore) -> chrono::DateTime<Utc> {
    read.index_clock().await.unwrap()
}

/// What `read` says changed in `projects` after `since`.
async fn changes_since(
    read: &MemStore,
    projects: &[ProjectId],
    since: chrono::DateTime<Utc>,
) -> IndexChanges {
    read.index_changes(projects, since).await.unwrap()
}

async fn edit_body(read: &MemStore, id: ItemId, body: &str) {
    let item = read.item(id).await.unwrap().unwrap();
    read.update_item(
        item.id,
        item.version,
        ItemPatch {
            body: Some(body.into()),
            author_id: ids::USER,
            ..ItemPatch::default()
        },
    )
    .await
    .unwrap();
}

impl<'a> Counting<'a> {
    fn over(inner: &'a MemVectorStore) -> Self {
        Self {
            inner,
            indexed: AtomicUsize::new(0),
            indexed_of: Mutex::new(Vec::new()),
            neighbour_queries: AtomicUsize::new(0),
            neighbours_fail: AtomicBool::new(false),
            no_point: Mutex::new(BTreeSet::new()),
            nan_score: AtomicBool::new(false),
            embedder: None,
        }
    }

    fn reads(&self) -> usize {
        self.indexed.load(Ordering::SeqCst) + self.indexed_of.lock().unwrap().len()
    }
}

impl VectorStore for Counting<'_> {
    async fn upsert(&self, points: Vec<ConceptPoint>) -> Result<(), StoreError> {
        self.inner.upsert(points).await
    }
    async fn delete(&self, ids: Vec<Uuid>) -> Result<(), StoreError> {
        self.inner.delete(ids).await
    }
    async fn indexed(&self, project: ProjectId) -> Result<Vec<IndexedPoint>, StoreError> {
        self.indexed.fetch_add(1, Ordering::SeqCst);
        self.inner.indexed(project).await
    }
    async fn indexed_of(
        &self,
        project: ProjectId,
        types: &[PointType],
    ) -> Result<Vec<IndexedPoint>, StoreError> {
        self.indexed_of
            .lock()
            .unwrap()
            .push(types.iter().map(|t| t.as_str()).collect());
        self.inner.indexed_of(project, types).await
    }
    async fn search(&self, query: &SearchQuery) -> Result<Vec<crate::vector::Hit>, StoreError> {
        self.inner.search(query).await
    }
    fn embedder(&self) -> crate::embed::EmbedderIdentity {
        self.embedder
            .clone()
            .unwrap_or_else(|| self.inner.embedder())
    }
    async fn memory_neighbours(
        &self,
        entry: MemoryEntryId,
        projects: &[ProjectId],
        limit: u64,
    ) -> Result<Option<Vec<crate::vector::Neighbour>>, StoreError> {
        self.neighbour_queries.fetch_add(1, Ordering::SeqCst);
        if self.neighbours_fail.load(Ordering::SeqCst) {
            return Err(StoreError::Backend("the neighbour query failed".to_owned()));
        }
        if self.no_point.lock().unwrap().contains(&entry) {
            return Ok(None);
        }
        let mut found = self.inner.memory_neighbours(entry, projects, limit).await?;
        if self.nan_score.load(Ordering::SeqCst)
            && let Some(first) = found.as_mut().and_then(|list| list.first_mut())
        {
            first.cosine = f32::NAN;
        }
        Ok(found)
    }
}

/// What moved past `heads`, filed as the job files it (MOD-112 M3 D8).
async fn transcripts_since(
    read: &MemStore,
    projects: &[ProjectId],
    heads: &BTreeMap<StepId, i32>,
    mut changes: IndexChanges,
) -> IndexChanges {
    changes.add_transcripts(read.index_transcripts(projects, heads).await.unwrap());
    changes
}

impl CountingGuard {
    fn answering(answer: bool) -> Self {
        Self {
            answer,
            asked: AtomicUsize::new(0),
        }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

impl DeleteGuard for CountingGuard {
    async fn before_delete(&self) -> Result<bool, StoreError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(self.answer)
    }
}

impl<'a> Unlisted<'a> {
    fn over(inner: &'a MemStore) -> Self {
        Self {
            inner,
            item: None,
            requirement: None,
            document: Mutex::new(None),
            note: None,
            step: None,
            memory: None,
            memory_unavailable: false,
            memory_tainted: None,
            items_listed: AtomicBool::new(false),
            requirements_listed: AtomicBool::new(false),
            notes_listed: AtomicBool::new(false),
            transcripts_listed: AtomicBool::new(false),
            memory_listed: AtomicBool::new(false),
        }
    }
}

impl ReadStore for Unlisted<'_> {
    /// The first listing misses `item`; every later one is the store's.
    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> StoreResult<Vec<ItemSummary>> {
        let mut rows = self.inner.items(scope, filter).await?;
        if !self.items_listed.swap(true, Ordering::SeqCst) {
            rows.retain(|row| Some(row.id) != self.item);
        }
        Ok(rows)
    }
    async fn item(&self, id: ItemId) -> StoreResult<Option<Item>> {
        if Some(id) == self.item {
            return Ok(None);
        }
        self.inner.item(id).await
    }
    async fn links(&self, id: ItemId, hops: u8) -> StoreResult<LinkGraph> {
        self.inner.links(id, hops).await
    }
    async fn documents(&self, id: ItemId) -> StoreResult<Vec<DocumentHead>> {
        self.inner.documents(id).await
    }
    async fn notes(&self, id: ItemId) -> StoreResult<Vec<Note>> {
        self.inner.notes(id).await
    }
    async fn runs(&self, id: ItemId) -> StoreResult<Vec<RunSummary>> {
        self.inner.runs(id).await
    }
    async fn step_events(&self, step: StepId) -> StoreResult<Option<Vec<SessionEvent>>> {
        self.inner.step_events(step).await
    }
    async fn step_tail(&self, step: StepId, from: i32) -> StoreResult<Option<StepTail>> {
        self.inner.step_tail(step, from).await
    }
    async fn document(&self, id: DocumentId) -> StoreResult<Option<Document>> {
        self.inner.document(id).await
    }
    async fn documents_of_kinds(
        &self,
        item: ItemId,
        kinds: &[String],
    ) -> StoreResult<Vec<Document>> {
        self.inner.documents_of_kinds(item, kinds).await
    }
    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> StoreResult<Vec<UpstreamEntry>> {
        self.inner.upstream_summaries(id, hops, scope).await
    }
    async fn project(&self, id: ProjectId) -> StoreResult<Option<Project>> {
        self.inner.project(id).await
    }
    async fn targets(&self) -> StoreResult<Vec<htui_core::model::Target>> {
        self.inner.targets().await
    }
    async fn target(
        &self,
        id: htui_core::model::TargetId,
    ) -> StoreResult<htui_core::model::Target> {
        self.inner.target(id).await
    }
    async fn run(&self, id: RunId) -> StoreResult<Option<Run>> {
        self.inner.run(id).await
    }
    async fn run_steps(&self, run: RunId) -> StoreResult<Vec<RunStep>> {
        self.inner.run_steps(run).await
    }
    async fn step_trees(&self, step: StepId) -> StoreResult<Vec<RunStepTree>> {
        self.inner.step_trees(step).await
    }
    async fn step_commits(&self, step: StepId) -> StoreResult<Vec<RunStepCommit>> {
        self.inner.step_commits(step).await
    }
    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> StoreResult<Vec<ResolvedInput>> {
        self.inner.resolve_inputs(item, run, kinds).await
    }
    async fn requirement_spec(&self, project: ProjectId) -> StoreResult<Option<RequirementSpec>> {
        self.inner.requirement_spec(project).await
    }
    async fn requirement_areas(&self, project: ProjectId) -> StoreResult<Vec<RequirementArea>> {
        self.inner.requirement_areas(project).await
    }
    /// The first listing misses `requirement`; every later one is the store's.
    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> StoreResult<Vec<Requirement>> {
        let mut rows = self.inner.requirements(project, filter).await?;
        if !self.requirements_listed.swap(true, Ordering::SeqCst) {
            rows.retain(|row| Some(row.id) != self.requirement);
        }
        Ok(rows)
    }
    async fn requirement(&self, id: RequirementId) -> StoreResult<Option<Requirement>> {
        if Some(id) == self.requirement {
            return Ok(None);
        }
        self.inner.requirement(id).await
    }
    async fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> StoreResult<Option<Vec<RequirementRevision>>> {
        self.inner.requirement_revisions(id).await
    }
    async fn item_requirements(&self, item: ItemId) -> StoreResult<Vec<ItemCitation>> {
        self.inner.item_requirements(item).await
    }
    async fn requirement_coverage(
        &self,
        requirement: RequirementId,
    ) -> StoreResult<Vec<CoverageRow>> {
        self.inner.requirement_coverage(requirement).await
    }
    async fn project_requirement_coverage(
        &self,
        project: ProjectId,
    ) -> StoreResult<Vec<(RequirementId, CoverageRow)>> {
        self.inner.project_requirement_coverage(project).await
    }
    async fn requirement_refinements(&self, id: RequirementId) -> StoreResult<Vec<Requirement>> {
        self.inner.requirement_refinements(id).await
    }
    async fn tool_call_counts(&self, item: ItemId) -> StoreResult<Vec<ToolCallCount>> {
        self.inner.tool_call_counts(item).await
    }
    async fn waiting_candidates(&self, scope: &Scope) -> StoreResult<Vec<WaitingCandidate>> {
        self.inner.waiting_candidates(scope).await
    }
    async fn close_out_checklist(
        &self,
        item: ItemId,
    ) -> StoreResult<htui_core::model::CloseOutChecklist> {
        self.inner.close_out_checklist(item).await
    }
    async fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> StoreResult<Option<Vec<MemoryEntry>>> {
        if self.memory_unavailable {
            return Ok(None);
        }
        let mut rows = self.inner.memory_entries(project, states).await?;
        if !self.memory_listed.swap(true, Ordering::SeqCst)
            && let Some(rows) = rows.as_mut()
        {
            rows.retain(|row| Some(row.id) != self.memory);
        }
        if let Some((id, bump)) = self.memory_tainted {
            for row in rows.iter_mut().flatten().filter(|row| row.id == id) {
                row.body = format!("pasted by a person: {}", credential());
                row.version += bump;
            }
        }
        Ok(rows)
    }
    async fn memory_revisions(
        &self,
        id: MemoryEntryId,
    ) -> StoreResult<Option<Vec<MemoryRevision>>> {
        self.inner.memory_revisions(id).await
    }
    async fn scope_project(&self, workspace: WorkspaceId) -> StoreResult<Option<ProjectId>> {
        self.inner.scope_project(workspace).await
    }
    /// The first listing misses `document`; every later one is the store's.
    async fn owner_documents(&self, project: ProjectId) -> StoreResult<Vec<OwnerDocument>> {
        let mut rows = self.inner.owner_documents(project).await?;
        let hidden = self.document.lock().unwrap().take();
        rows.retain(|row| Some(row.id) != hidden);
        Ok(rows)
    }
    async fn run_plans(&self, run: RunId) -> StoreResult<Vec<RunPlan>> {
        self.inner.run_plans(run).await
    }
}

/// The inner store's: the checks are recorded and read there (MOD-167 M2 T4).
impl MemoryNeighbourStore for Unlisted<'_> {
    async fn memory_neighbour_checks(
        &self,
        collection: &IndexedCollection,
        embedder: &serde_json::Value,
        entries: &[MemoryEntryId],
    ) -> StoreResult<BTreeSet<(MemoryEntryId, i32)>> {
        self.inner
            .memory_neighbour_checks(collection, embedder, entries)
            .await
    }
    async fn record_memory_neighbours(&self, check: &MemoryNeighbourCheck) -> StoreResult<()> {
        self.inner.record_memory_neighbours(check).await
    }
    async fn memory_neighbours(
        &self,
        entry: MemoryEntryId,
    ) -> StoreResult<Option<Vec<htui_core::model::MemoryNeighbour>>> {
        self.inner.memory_neighbours(entry).await
    }
}

/// The inner store's, but the first `index_notes` misses `note` (MOD-112 M3 D10) and the first
/// `index_transcripts` misses `step` (M3 R1 L6).
impl IndexChangesStore for Unlisted<'_> {
    async fn index_clock(&self) -> StoreResult<chrono::DateTime<Utc>> {
        self.inner.index_clock().await
    }
    async fn index_changes(
        &self,
        projects: &[ProjectId],
        since: chrono::DateTime<Utc>,
    ) -> StoreResult<IndexChanges> {
        self.inner.index_changes(projects, since).await
    }
    async fn index_notes(&self, project: ProjectId) -> StoreResult<Vec<Note>> {
        let mut rows = self.inner.index_notes(project).await?;
        if !self.notes_listed.swap(true, Ordering::SeqCst) {
            rows.retain(|row| Some(row.id) != self.note);
        }
        Ok(rows)
    }
    async fn index_transcript_heads(
        &self,
        projects: &[ProjectId],
    ) -> StoreResult<BTreeMap<StepId, i32>> {
        self.inner.index_transcript_heads(projects).await
    }
    async fn index_transcripts(
        &self,
        projects: &[ProjectId],
        after: &BTreeMap<StepId, i32>,
    ) -> StoreResult<Vec<StepTranscript>> {
        let mut rows = self.inner.index_transcripts(projects, after).await?;
        if !self.transcripts_listed.swap(true, Ordering::SeqCst) {
            rows.retain(|row| Some(row.step_id) != self.step);
        }
        Ok(rows)
    }
    async fn index_events(&self, keys: &[(StepId, i32)]) -> StoreResult<Vec<SessionEvent>> {
        self.inner.index_events(keys).await
    }
}

fn owner_document_points(store: &MemVectorStore) -> Vec<ConceptPoint> {
    store
        .points()
        .into_iter()
        .filter(|p| matches!(p.subject, Subject::OwnerDocument { .. }))
        .collect()
}

mod changes;
mod items;
mod memory;
mod transcripts;
