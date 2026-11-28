//! Keeps the concepts index in step with Postgres (MOD-34 T4, `R-STO-8`).
//!
//! [`Indexer::sync`] is incremental and idempotent. Per project it lists the items, compares each
//! with what the index holds, and rebuilds only the items that moved: an item is stale when its
//! `updated_at` or its `status` differs from its item point (a status move does not touch
//! `updated_at`), or when the set of its latest documents differs from its document points.
//! Rebuilding an item rewrites all of its points, because every document point repeats the item's
//! status and resolution for the "decisions only" filter. Items the store no longer lists lose
//! their points.
//!
//! Requirements follow (MOD-50 D226): one point per row, withdrawn ones included, rebuilt when the
//! row's `version` differs from the point's (every amend and withdraw bumps it), and removed when
//! the row is gone.
//!
//! Owner documents follow (MOD-147 M4 D5): a project's or a workspace's scope row's own documents
//! (`item_id IS NULL`), the newest version of each kind indexed under its owner's slug. Such a
//! row is never updated (a new version is a new row), so a newest document with a point for each
//! of its sections is in step, one missing any is built (in one upsert), and the points of a
//! document no longer the newest of its kind are deleted. A workspace-scoped search reaches the scope row through
//! [`workspace_search_scope`].
//!
//! Deletes are guarded (MOD-159 D6): each project's deletes wait for one batch at its end, a
//! point of an item, requirement or owner document the listing missed joins it only when a
//! re-listing of its kind confirms the row is gone from the project (or, for an owner document,
//! no longer the newest of its kind), and a [`DeleteGuard`] (the indexer lease's renewal) is asked
//! right before a batch that is not empty. Upserts are idempotent and never guarded.
//!
//! [`Indexer::sync_changes`] is the incremental pass between two full reconciles (MOD-159 M2
//! D7): given the rows the store says were written since the last pass ([`IndexChanges`]), it
//! runs the same freshness test and rebuild on those rows alone, and deletes only the stale
//! points of what it rebuilds (stale sections, a rebuilt requirement's off-ID points, superseded
//! owner documents), under the same guard. It never deletes a row's points because the row is
//! gone or moved: that is the full reconcile's, which confirms orphans against a re-listing.
//!
//! Notes and transcripts follow (MOD-112 M3 D4, D6, D7, D10): each note of an item, and the
//! `prompt`, `follow_up`, `assistant_text` and `plan` events of every step of an item's runs (a
//! free-standing chat never), as their own text with no key prefix, cut to
//! [`INDEXED_TEXT_BYTES`], left out when blank or when it still matches a credential rule, and
//! split into sections ([`note_points`], [`transcript_points`]). Both are append-only, so a held
//! note is in step when its point IDs are the ones its text gives, and a held event when a point of
//! its step carries its `seq`. A plan is one point per `(step, turn)`, the turn's newest plan
//! overwriting the older one under the same ID. The reconcile runs the notes inside each project's
//! rows pass, then a second loop over the projects for the transcripts, after every project's rows
//! (a refilled collection finds its items before the long transcript fill), with its own guarded
//! delete batch per project: points of an unlisted note or step are orphans, deleted only when a
//! re-listing confirms them gone. The incremental pass reads a project's held points without
//! the transcripts ([`VectorStore::indexed_of`]), and writes the new events it is given with no
//! index read and no delete: an event past the cursor is new, and a plan overwrites its turn's
//! point by ID.
//!
//! Memory entries follow (MOD-167 M1 S2, S5, S6): one point per active entry of a project (or of
//! a workspace's scope row), its subject and body as one text ([`memory_point`]), rebuilt when the
//! entry's `version` differs from the point's and removed when the entry is retired, superseded,
//! suspect or gone. The reconcile lists the active entries once per project and treats the points
//! of the entries the listing missed as orphans, deleted only when a re-listing of the active
//! entries confirms them gone; a store that cannot list memory (`None`, "not available here")
//! indexes nothing and removes nothing. The incremental pass lists the active entries once for the
//! entries it is given: a listed entry that is active is rebuilt when its version differs, one
//! that is not, or is gone, has its held points deleted without an orphan check (the store has
//! just answered for that row, and an entry never moves project). A memory entry's text was
//! scrubbed when it was written, and the credential check runs again when its point is built. The
//! full reconcile also runs it over the text of every entry whose point is in step by `version`
//! (no embedding), so a rule added to the scrubber since removes that point at the next full
//! reconcile (`Ctrl+R`, `--index-items`), as a note's. The incremental pass does not: it lists
//! only the entries that changed, and rebuilds one only when its `version` differs.
//!
//! Neighbour checks follow (MOD-167 M2 S3-S6): once a pass has written the rows, each memory
//! entry whose point holds its current `version` (built in the pass, or in step and not refused
//! by a credential rule) is looked up by its own point among the active entries of the scope
//! ([`VectorStore::memory_neighbours`]: the dense arm only, raw cosine, [`MEMORY_NEIGHBOURS`] of
//! them, no score floor), and the answer is recorded per `(entry, version, collection)` with the
//! embedder it was made with ([`MemoryNeighbourStore`]). An entry is looked up when no check of
//! that `(entry, version)` exists for the collection and embedder, so the first reconcile after
//! the upgrade that added the check covers every active entry, and a collection rebuilt under
//! another model is checked again. The check runs after every project's rows, before the
//! transcripts, never after an abandon, and only here, so only a lease holder writes one. A
//! neighbour is a candidate for a person to judge: no code path reads a cosine to write an
//! entry's state, kind or text (D3).
//!
//! The credential check (D7) runs when a point is built, and the two kinds are re-checked
//! unequally (M3 R1). A note's points are rebuilt from its text at every reconcile, so a rule
//! added to the scrubber removes a note it now matches at the next reconcile. A held transcript
//! event is in step by its `seq` alone and is never rebuilt or checked again (a manual reindex runs
//! the same sync, so it does not reach them either), so a new rule reaches the transcript points
//! only at the next [`PAYLOAD_SCHEMA`](crate::vector::PAYLOAD_SCHEMA) bump (which refills the
//! collection). A cut inside a token run is checked over the whole run,
//! and a plan's one section is checked again after its cut.
use crate::vector::{
    ConceptPoint, DocumentRef, IndexedPoint, Owner, PointType, Subject, VectorStore,
    memory_point_id,
};
use htui_core::model::{
    Document, DocumentId, EventKind, IndexChanges, IndexedCollection, Item, ItemFilter, ItemId,
    MemoryEntry, MemoryEntryId, MemoryNeighbourCheck, MemoryNeighbourScore, MemoryScope,
    MemoryState, Note, NoteId, OwnerDocument, Project, ProjectId, Requirement, RequirementFilter,
    RequirementId, Scope, SessionEvent, Status, StepId, StepTranscript, TranscriptKey,
};
use htui_core::reads::{token_run_end, token_safe_end};
use htui_core::scrub::{MinimalScrubber, Scrubber};
use htui_core::store::{IndexChangesStore, MemoryNeighbourStore, ReadStore, StoreError};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// Longest section of a document embedded as one point, in characters. BGE-small reads about 512
/// tokens; 2000 characters of English prose stays under that.
pub const MAX_CHUNK_CHARS: usize = 2000;

/// Most requirement points written in one upsert; most transcript events read and written in one
/// call (MOD-112 M3 D10).
const UPSERT_BATCH: usize = 256;

/// Longest note or transcript-event text indexed, in UTF-8 bytes (MOD-112 M3 D4), as
/// `transcript_read` cuts an event.
pub const INDEXED_TEXT_BYTES: usize = 8 * 1024;

/// How many nearest entries one near-duplicate check records per memory entry (MOD-167 M2 D4,
/// S5). MOD-169 tunes it: a larger value lists more candidates, and a check already recorded
/// stays as it was made until its entry's `version` moves or the collection is rebuilt under
/// another embedder.
pub const MEMORY_NEIGHBOURS: u64 = 5;

/// The point types the incremental pass reads (MOD-112 M3 D10): every type but transcripts, so
/// its per-cycle read does not grow with the transcript volume.
const ROW_TYPES: [PointType; 5] = [
    PointType::Item,
    PointType::Document,
    PointType::Requirement,
    PointType::Note,
    PointType::Memory,
];

/// What one [`Indexer::sync`] did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SyncReport {
    /// Items whose points were (re)built.
    pub items_rebuilt: usize,
    /// Items already in step.
    pub items_unchanged: usize,
    /// Requirements whose point was (re)built.
    pub requirements_rebuilt: usize,
    /// Requirements already in step.
    pub requirements_unchanged: usize,
    /// Points written.
    pub points_upserted: usize,
    /// Points removed: stale sections, superseded documents, items and requirements no longer
    /// listed.
    pub points_deleted: usize,
    /// The guard refused a delete batch (MOD-159 D6): the pass stopped there, with nothing of
    /// that batch deleted and no later project visited.
    pub abandoned: bool,
}

impl std::ops::AddAssign for SyncReport {
    fn add_assign(&mut self, other: Self) {
        self.items_rebuilt += other.items_rebuilt;
        self.items_unchanged += other.items_unchanged;
        self.requirements_rebuilt += other.requirements_rebuilt;
        self.requirements_unchanged += other.requirements_unchanged;
        self.points_upserted += other.points_upserted;
        self.points_deleted += other.points_deleted;
        self.abandoned |= other.abandoned;
    }
}

/// Asked right before each project's one delete batch, once its orphans are confirmed and only
/// when something is to go (MOD-159 D6). The indexer lease's holder
/// renews its lease here, so a pass that lost the lease stops before it deletes anything.
#[allow(async_fn_in_trait)]
pub trait DeleteGuard {
    /// Whether the pass may still delete. `false` stops it at once: the batch is dropped and
    /// [`SyncReport::abandoned`] is set.
    ///
    /// # Errors
    /// Whatever the guard's own check fails with; the pass fails with it, deleting nothing.
    async fn before_delete(&self) -> Result<bool, StoreError>;
}

/// The guard of a pass outside any lease (tests, and callers that hold none): always yes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unguarded;

impl DeleteGuard for Unguarded {
    async fn before_delete(&self) -> Result<bool, StoreError> {
        Ok(true)
    }
}

/// One project's deletes, gathered over its whole pass (MOD-159 D6), before the orphan
/// confirmation and the guard.
#[derive(Debug, Default)]
struct Doomed {
    /// Points no re-listing can save: stale sections of rebuilt items and owner documents, a
    /// rebuilt requirement's off-ID points, and owner documents superseded in the listing.
    stale: Vec<Uuid>,
    /// Points of items the listing missed, kept when a re-listing finds the item in the project.
    items: HashMap<ItemId, Vec<Uuid>>,
    /// Points of requirements the listing missed, kept as `items` are.
    requirements: HashMap<RequirementId, Vec<Uuid>>,
    /// Points of owner documents the listing missed, kept when a re-listing shows the document
    /// as the newest of its kind.
    documents: HashMap<DocumentId, Vec<Uuid>>,
    /// Points of notes the listing missed, kept when a re-listing finds the note (MOD-112 M3).
    notes: HashMap<NoteId, Vec<Uuid>>,
    /// Points of steps the transcript listing missed, kept when a re-listing of the heads finds
    /// the step (MOD-112 M3).
    steps: HashMap<StepId, Vec<Uuid>>,
    /// Points of memory entries the listing of the active ones missed, kept when a re-listing
    /// finds the entry active (MOD-167 M1 S6).
    memory: HashMap<MemoryEntryId, Vec<Uuid>>,
}

impl Doomed {
    fn is_empty(&self) -> bool {
        self.stale.is_empty()
            && self.items.is_empty()
            && self.requirements.is_empty()
            && self.documents.is_empty()
            && self.notes.is_empty()
            && self.steps.is_empty()
            && self.memory.is_empty()
    }

    /// The batch to delete: `stale`, and every orphan a re-listing of its kind does not show to
    /// be the project's after all. Each re-listing is the call the pass listed with (`one` is the
    /// pass's one-project scope), made once per kind with orphans, so a row counts as present
    /// exactly when that listing would index it; an item moved to another project is missing from
    /// it. A kept point is left for the next pass to settle.
    async fn confirm(
        self,
        read: &(impl ReadStore + IndexChangesStore),
        one: &Scope,
        project: ProjectId,
    ) -> Result<Vec<Uuid>, StoreError> {
        let mut batch = self.stale;
        if !self.items.is_empty() {
            let present: HashSet<ItemId> = read
                .items(one, &ItemFilter::default())
                .await?
                .into_iter()
                .map(|row| row.id)
                .collect();
            for (id, points) in self.items {
                if !present.contains(&id) {
                    batch.extend(points);
                }
            }
        }
        if !self.requirements.is_empty() {
            let present: HashSet<RequirementId> = read
                .requirements(project, &RequirementFilter::default())
                .await?
                .into_iter()
                .map(|row| row.id)
                .collect();
            for (id, points) in self.requirements {
                if !present.contains(&id) {
                    batch.extend(points);
                }
            }
        }
        if !self.documents.is_empty() {
            let newest: BTreeSet<DocumentId> =
                newest_owner_documents(read.owner_documents(project).await?)
                    .into_values()
                    .map(|doc| doc.id)
                    .collect();
            for (id, points) in self.documents {
                if !newest.contains(&id) {
                    batch.extend(points);
                }
            }
        }
        if !self.notes.is_empty() {
            let present: HashSet<NoteId> = read
                .index_notes(project)
                .await?
                .into_iter()
                .map(|note| note.id)
                .collect();
            for (id, points) in self.notes {
                if !present.contains(&id) {
                    batch.extend(points);
                }
            }
        }
        if !self.steps.is_empty() {
            let present = read.index_transcript_heads(&[project]).await?;
            for (id, points) in self.steps {
                if !present.contains_key(&id) {
                    batch.extend(points);
                }
            }
        }
        // MOD-167 M1 S6: present is the active entries; a store that cannot list memory now
        // confirms nothing gone.
        if !self.memory.is_empty()
            && let Some(active) = read
                .memory_entries(project, Some(vec![MemoryState::Active]))
                .await?
        {
            let present: HashSet<MemoryEntryId> = active.into_iter().map(|row| row.id).collect();
            for (id, points) in self.memory {
                if !present.contains(&id) {
                    batch.extend(points);
                }
            }
        }
        Ok(batch)
    }

    /// Confirms the orphans, then deletes the batch once `guard` allows it (MOD-159 D6): `false`
    /// when the guard refused, with nothing deleted and [`SyncReport::abandoned`] set.
    async fn delete(
        self,
        read: &(impl ReadStore + IndexChangesStore),
        one: &Scope,
        project: ProjectId,
        store: &impl VectorStore,
        guard: &impl DeleteGuard,
        report: &mut SyncReport,
    ) -> Result<bool, StoreError> {
        if self.is_empty() {
            return Ok(true);
        }
        // Confirm first and ask the guard last, right before the delete it guards, and only
        // when something is to go (review R1).
        let batch = self.confirm(read, one, project).await?;
        delete_guarded(batch, store, guard, report).await
    }
}

/// Deletes `batch` once `guard` allows it, asking only when it is not empty: `false` when the
/// guard refused, with nothing deleted and [`SyncReport::abandoned`] set.
async fn delete_guarded(
    batch: Vec<Uuid>,
    store: &impl VectorStore,
    guard: &impl DeleteGuard,
    report: &mut SyncReport,
) -> Result<bool, StoreError> {
    if batch.is_empty() {
        return Ok(true);
    }
    if !guard.before_delete().await? {
        report.abandoned = true;
        return Ok(false);
    }
    report.points_deleted += batch.len();
    store.delete(batch).await?;
    Ok(true)
}

/// Builds concept points from the store and reconciles the index with them.
#[derive(Debug, Clone, Copy, Default)]
pub struct Indexer;

impl Indexer {
    /// Reconciles the index with every project of `scope`. Per project, the upserts go as they
    /// are built and every delete waits for one batch at the project's end (MOD-159 D6): each
    /// orphan (a point of an item, requirement, owner document, note or memory entry the listing
    /// missed) is checked against a re-listing of its kind, and one that turns out to be the
    /// project's stays; then, when the batch is not empty, `guard` is asked, and a refusal ends
    /// the pass with [`abandoned`](SyncReport::abandoned) set and nothing of the batch deleted.
    /// A project's memory entries are indexed active ones only (MOD-167 M1): the point of one
    /// retired, superseded or suspect since is an orphan the re-listing of the active entries
    /// confirms. A second loop over the projects then does the same for their transcripts
    /// (MOD-112 M3 D10), with one batch per project of its own.
    ///
    /// After every project's rows and deletes, and before the transcripts, each memory entry
    /// whose point holds its current version and has no check for this collection and embedder
    /// is looked up among its nearest entries, and the answer is recorded (MOD-167 M2 S4, the
    /// module's neighbour checks). An abandoned pass returns before it; a failed query or record
    /// fails the pass, and the next one checks the entry again.
    ///
    /// # Errors
    /// The first failed store read, vector-store call, guard check or neighbour check.
    pub async fn sync(
        read: &(impl ReadStore + IndexChangesStore + MemoryNeighbourStore),
        scope: &Scope,
        store: &impl VectorStore,
        guard: &impl DeleteGuard,
    ) -> Result<SyncReport, StoreError> {
        let mut report = SyncReport::default();
        // Every listed item's key, for the transcripts loop (MOD-112 M3 D10).
        let mut keys: HashMap<ItemId, Option<String>> = HashMap::new();
        let mut transcripts: Vec<(ProjectId, HashMap<StepId, Vec<IndexedPoint>>)> = Vec::new();
        // The memory entries whose point holds their current version (MOD-167 M2 S4).
        let mut checkable: Vec<(MemoryEntryId, i32)> = Vec::new();
        for &project in &scope.project_ids {
            let one = one_project(scope, project);
            let items = read.items(&one, &ItemFilter::default()).await?;
            let Held {
                items: mut indexed,
                requirements: requirement_points,
                documents: owner_points,
                notes: note_points,
                steps: step_points,
                memory: memory_points,
            } = Held::read(store, project).await?;
            transcripts.push((project, step_points));
            let listed: HashMap<ItemId, String> = items
                .iter()
                .map(|summary| (summary.id, summary.key.clone()))
                .collect();

            let mut doomed = Doomed::default();
            for summary in items {
                let old = indexed.remove(&summary.id).unwrap_or_default();
                let latest = latest_documents(read, summary.id).await?;
                if item_in_step(&old, summary.updated_at, summary.status, &latest) {
                    report.items_unchanged += 1;
                    continue;
                }
                let Some(item) = read.item(summary.id).await? else {
                    continue; // gone between the listing and now; the next sync drops it
                };
                report += rebuild_item(read, &item, &latest, &old, store, &mut doomed).await?;
            }

            report +=
                sync_requirements(read, project, requirement_points, store, &mut doomed).await?;
            // MOD-147 M4 D5: owner-document points are never among the item orphans.
            report += sync_owner_documents(read, project, owner_points, store, &mut doomed).await?;
            report += sync_notes(read, project, &listed, note_points, store, &mut doomed).await?;
            report += sync_memory(
                read,
                project,
                memory_points,
                store,
                &mut doomed,
                &mut checkable,
            )
            .await?;
            keys.extend(listed.into_iter().map(|(id, key)| (id, Some(key))));
            doomed.items = indexed
                .into_iter()
                .map(|(id, points)| (id, points.into_iter().map(|p| p.id).collect()))
                .collect();

            if !doomed
                .delete(read, &one, project, store, guard, &mut report)
                .await?
            {
                return Ok(report);
            }
        }
        check_memory_neighbours(read, scope, &checkable, store).await?;

        for (project, held) in transcripts {
            let mut doomed = Doomed::default();
            report += sync_transcripts(read, project, &mut keys, held, store, &mut doomed).await?;
            if !doomed
                .delete(
                    read,
                    &one_project(scope, project),
                    project,
                    store,
                    guard,
                    &mut report,
                )
                .await?
            {
                return Ok(report);
            }
        }
        Ok(report)
    }

    /// The incremental pass (MOD-159 M2 D7): rebuilds the rows `changes` lists for the projects
    /// of `scope`, in scope order, with [`sync`](Self::sync)'s freshness test, reading each
    /// project's points once, transcripts left out ([`VectorStore::indexed_of`], MOD-112 M3
    /// D10). A listed item or requirement that is gone, or that belongs to another project than
    /// the one it is listed under, is skipped: its own project's entry, or the full reconcile,
    /// settles it. A listed owner document runs the project's owner-document half as `sync` does;
    /// a noted item runs its notes through `sync`'s note rule; a listed memory entry is rebuilt
    /// when active and its version differs, and has its held points deleted when it is not active
    /// or is gone (MOD-167 M1 S6). The listed transcript events are
    /// written with no index read and no delete: each is past the cursor, so new, and a plan
    /// overwrites its turn's point by ID. The one delete batch per project holds only stale
    /// points of what was rebuilt (no orphan: deleting a row's points is the full reconcile's,
    /// which confirms them), and `guard` is asked right before it, as in `sync`; a refusal ends
    /// the pass with [`abandoned`](SyncReport::abandoned) set and nothing of the batch deleted.
    /// After the projects, a listed memory entry whose point holds its current version and has
    /// no check yet is checked as in `sync` (MOD-167 M2 S4), one built in this pass and one in
    /// step alike; an abandoned pass records none.
    ///
    /// # Errors
    /// The first failed store read, vector-store call, guard check or neighbour check.
    pub async fn sync_changes(
        read: &(impl ReadStore + IndexChangesStore + MemoryNeighbourStore),
        scope: &Scope,
        changes: &IndexChanges,
        store: &impl VectorStore,
        guard: &impl DeleteGuard,
    ) -> Result<SyncReport, StoreError> {
        let mut report = SyncReport::default();
        let mut keys: HashMap<ItemId, Option<String>> = HashMap::new();
        let mut checkable: Vec<(MemoryEntryId, i32)> = Vec::new();
        for &project in &scope.project_ids {
            let Some(listed) = changes.projects.get(&project) else {
                continue;
            };
            let mut doomed = Doomed::default();
            if !(listed.items.is_empty()
                && listed.requirements.is_empty()
                && listed.owner_documents.is_empty()
                && listed.noted_items.is_empty()
                && listed.memory_entries.is_empty())
            {
                report +=
                    sync_listed_rows(read, project, listed, store, &mut doomed, &mut checkable)
                        .await?;
            }
            report += write_new_transcripts(read, &listed.transcripts, &mut keys, store).await?;
            if !delete_guarded(doomed.stale, store, guard, &mut report).await? {
                return Ok(report);
            }
        }
        check_memory_neighbours(read, scope, &checkable, store).await?;
        Ok(report)
    }
}

/// `scope` narrowed to `project`: the scope one project's pass lists with.
fn one_project(scope: &Scope, project: ProjectId) -> Scope {
    Scope {
        workspace_id: scope.workspace_id,
        project_ids: vec![project],
    }
}

/// The rows half of one project's incremental pass (MOD-159 M2 D7): one read of the project's
/// points but its transcripts, then each listed item, requirement, owner document, noted item and
/// memory entry.
/// Only stale points of what it rebuilds join `doomed`. The listed memory entries whose point
/// holds their current version are pushed to `indexed` (MOD-167 M2 S4).
async fn sync_listed_rows(
    read: &impl ReadStore,
    project: ProjectId,
    listed: &htui_core::model::ProjectChanges,
    store: &impl VectorStore,
    doomed: &mut Doomed,
    indexed: &mut Vec<(MemoryEntryId, i32)>,
) -> Result<SyncReport, StoreError> {
    let mut report = SyncReport::default();
    let Held {
        items: mut item_points,
        requirements: mut requirement_points,
        documents: owner_points,
        notes: mut note_points,
        steps: _,
        memory: memory_points,
    } = Held::of(store.indexed_of(project, &ROW_TYPES).await?);

    for &id in &listed.items {
        let Some(item) = read.item(id).await? else {
            continue; // gone: the full reconcile drops its points
        };
        if item.project_id != project {
            continue; // its own project's entry or the full reconcile settles it
        }
        let old = item_points.remove(&id).unwrap_or_default();
        let latest = latest_documents(read, id).await?;
        if item_in_step(&old, item.updated_at, item.status, &latest) {
            report.items_unchanged += 1;
            continue;
        }
        report += rebuild_item(read, &item, &latest, &old, store, doomed).await?;
    }

    let mut points = Vec::new();
    for &id in &listed.requirements {
        let Some(row) = read.requirement(id).await? else {
            continue;
        };
        if row.project_id != project {
            continue;
        }
        let old = requirement_points.remove(&id).unwrap_or_default();
        if let Some(point) = rebuilt_requirement(&row, &old, doomed) {
            report.requirements_rebuilt += 1;
            points.push(point);
        } else {
            report.requirements_unchanged += 1;
        }
    }
    report.points_upserted += points.len();
    upsert_in_batches(&points, store).await?;

    if !listed.owner_documents.is_empty() {
        report += sync_owner_documents(read, project, owner_points, store, doomed).await?;
        // Only superseded documents' points stay doomed: an orphan is the full reconcile's to
        // confirm.
        doomed.documents.clear();
    }

    // MOD-112 M3 D10: a noted item's notes, under the reconcile's note rule.
    for &id in &listed.noted_items {
        let Some(item) = read.item(id).await? else {
            continue;
        };
        if item.project_id != project {
            continue;
        }
        for note in read.notes(id).await? {
            let old = note_points.remove(&note.id).unwrap_or_default();
            report += rebuild_note(&item.key, project, &note, &old, store, doomed).await?;
        }
    }

    // MOD-167 M1 S6: a listed memory entry, against the project's active entries.
    if !listed.memory_entries.is_empty() {
        report += sync_listed_memory(
            read,
            project,
            &listed.memory_entries,
            memory_points,
            store,
            doomed,
            indexed,
        )
        .await?;
    }
    Ok(report)
}

/// One project's points in the index, by owner.
#[derive(Debug, Default)]
struct Held {
    items: HashMap<ItemId, Vec<IndexedPoint>>,
    requirements: HashMap<RequirementId, Vec<IndexedPoint>>,
    documents: HashMap<DocumentId, Vec<IndexedPoint>>,
    notes: HashMap<NoteId, Vec<IndexedPoint>>,
    steps: HashMap<StepId, Vec<IndexedPoint>>,
    memory: HashMap<MemoryEntryId, Vec<IndexedPoint>>,
}

impl Held {
    /// One read of `project`'s points, grouped by owner.
    async fn read(store: &impl VectorStore, project: ProjectId) -> Result<Self, StoreError> {
        Ok(Self::of(store.indexed(project).await?))
    }

    /// `points` grouped by owner.
    fn of(points: Vec<IndexedPoint>) -> Self {
        let mut held = Self::default();
        for point in points {
            match point.owner {
                Owner::Item(id) => held.items.entry(id).or_default().push(point),
                Owner::Requirement(id) => held.requirements.entry(id).or_default().push(point),
                Owner::Document(id) => held.documents.entry(id).or_default().push(point),
                Owner::Note(id) => held.notes.entry(id).or_default().push(point),
                Owner::Step(id) => held.steps.entry(id).or_default().push(point),
                Owner::Memory(id) => held.memory.entry(id).or_default().push(point),
            }
        }
        held
    }
}

/// The note half of one project's reconcile (MOD-112 M3 D10): each listed note of an item the
/// pass listed (`keys`) rebuilt when its held points are not exactly [`note_points`]' IDs, and
/// the points of notes the listing missed made orphans. A note whose item the pass did not list
/// (written since) is left as it is, for the next pass.
async fn sync_notes(
    read: &impl IndexChangesStore,
    project: ProjectId,
    keys: &HashMap<ItemId, String>,
    mut held: HashMap<NoteId, Vec<IndexedPoint>>,
    store: &impl VectorStore,
    doomed: &mut Doomed,
) -> Result<SyncReport, StoreError> {
    let mut report = SyncReport::default();
    for note in read.index_notes(project).await? {
        let old = held.remove(&note.id).unwrap_or_default();
        let Some(key) = keys.get(&note.item_id) else {
            continue;
        };
        report += rebuild_note(key, project, &note, &old, store, doomed).await?;
    }
    for (id, old) in held {
        doomed
            .notes
            .insert(id, old.into_iter().map(|p| p.id).collect());
    }
    Ok(report)
}

/// Writes `note`'s points in one upsert unless `old` holds exactly their IDs; `old`'s other
/// points join `doomed`'s stale ones.
async fn rebuild_note(
    key: &str,
    project: ProjectId,
    note: &Note,
    old: &[IndexedPoint],
    store: &impl VectorStore,
    doomed: &mut Doomed,
) -> Result<SyncReport, StoreError> {
    let points = note_points(key, project, note);
    let want: BTreeSet<Uuid> = points.iter().map(ConceptPoint::id).collect();
    let held: BTreeSet<Uuid> = old.iter().map(|p| p.id).collect();
    if want == held {
        return Ok(SyncReport::default());
    }
    doomed.stale.extend(held.difference(&want).copied());
    let report = SyncReport {
        points_upserted: points.len(),
        ..SyncReport::default()
    };
    if !points.is_empty() {
        store.upsert(points).await?;
    }
    Ok(report)
}

/// Whether `old` holds `entry`'s point under its ID at the entry's `version` (MOD-167 M1 S6).
fn memory_in_step(entry: &MemoryEntry, old: &[IndexedPoint]) -> bool {
    let id = memory_point_id(entry.id);
    old.iter()
        .any(|p| p.id == id && p.version == Some(entry.version))
}

/// The points of the entries in `build`, each with the points it held: the owner row is read once,
/// and only when something is to be built (an entry's slug and scope come from it). The held
/// points of an entry that no longer has one (its text now matches a credential rule) and the
/// off-ID points of one that does join `doomed`'s stale ones. `None` when the project row is gone
/// since the listing: nothing is built or doomed, and the next sync drops the project's points.
async fn built_memory(
    read: &impl ReadStore,
    project: ProjectId,
    build: Vec<(MemoryEntry, Vec<IndexedPoint>)>,
    doomed: &mut Doomed,
) -> Result<Option<Vec<ConceptPoint>>, StoreError> {
    if build.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let Some(owner) = read.project(project).await? else {
        return Ok(None);
    };
    let mut points = Vec::new();
    for (entry, old) in build {
        let point = memory_point(&owner, &entry);
        let keep = point.as_ref().map(ConceptPoint::id);
        doomed
            .stale
            .extend(old.iter().map(|p| p.id).filter(|id| Some(*id) != keep));
        points.extend(point);
    }
    Ok(Some(points))
}

/// The memory half of one project's reconcile (MOD-167 M1 S5, S6): one listing of the project's
/// active entries, each rebuilt (in one upsert per [`UPSERT_BATCH`]) when its held points do not
/// hold [`memory_point_id`] at its `version`, and the points of the entries the listing missed
/// made orphans, deleted only when a re-listing of the active entries confirms them gone. A held
/// point in step by `version` is not rebuilt, but its text goes through [`indexable`] again with no
/// embedding (F1 R2): when a credential rule added since now refuses it, the point is stale, as a
/// note's is. A store that cannot list memory ("not available here") indexes nothing and dooms
/// nothing.
///
/// `indexed` gains the entries whose point holds their current version when the half is done
/// (MOD-167 M2 S4): each built one with a point, and each in step whose text no rule refuses.
/// Nothing is pushed for a store that cannot list memory or a project row gone since the listing.
async fn sync_memory(
    read: &impl ReadStore,
    project: ProjectId,
    mut held: HashMap<MemoryEntryId, Vec<IndexedPoint>>,
    store: &impl VectorStore,
    doomed: &mut Doomed,
    indexed: &mut Vec<(MemoryEntryId, i32)>,
) -> Result<SyncReport, StoreError> {
    let mut report = SyncReport::default();
    let Some(active) = read
        .memory_entries(project, Some(vec![MemoryState::Active]))
        .await?
    else {
        return Ok(report);
    };
    let mut build = Vec::new();
    // The held points of an entry in step whose text a credential rule now refuses (F1 R2).
    let mut refused = Vec::new();
    // The entries in step whose text no rule refuses: their point holds their version.
    let mut in_step = Vec::new();
    for entry in active {
        let old = held.remove(&entry.id).unwrap_or_default();
        if !memory_in_step(&entry, &old) {
            build.push((entry, old));
        } else if memory_text(&entry).is_none() {
            refused.extend(old.into_iter().map(|p| p.id));
        } else {
            in_step.push((entry.id, entry.version));
        }
    }
    let built = versions_of(&build);
    let Some(points) = built_memory(read, project, build, doomed).await? else {
        return Ok(report);
    };
    indexed.extend(in_step);
    indexed.extend(with_points(built, &points));
    doomed.stale.extend(refused);
    for (id, old) in held {
        doomed
            .memory
            .insert(id, old.into_iter().map(|p| p.id).collect());
    }
    report.points_upserted += points.len();
    upsert_in_batches(&points, store).await?;
    Ok(report)
}

/// The memory half of one project's incremental pass (MOD-167 M1 S6): the project's active
/// entries are listed once, and each `listed` entry that is active is rebuilt when its version
/// differs from its held point's. A listed entry that is not active, or is gone, has its held
/// points put in `doomed.stale`: the store has just answered for that row, and an entry never
/// moves project, so there is no orphan to confirm.
///
/// `indexed` gains the listed entries whose point holds their current version (MOD-167 M2 S4):
/// each built one with a point, and each in step. It computes no refused set, as the full
/// reconcile does, so an in-step entry still holds its point until the next one.
async fn sync_listed_memory(
    read: &impl ReadStore,
    project: ProjectId,
    listed: &BTreeSet<MemoryEntryId>,
    mut held: HashMap<MemoryEntryId, Vec<IndexedPoint>>,
    store: &impl VectorStore,
    doomed: &mut Doomed,
    indexed: &mut Vec<(MemoryEntryId, i32)>,
) -> Result<SyncReport, StoreError> {
    let mut report = SyncReport::default();
    let Some(active) = read
        .memory_entries(project, Some(vec![MemoryState::Active]))
        .await?
    else {
        return Ok(report);
    };
    let mut active: HashMap<MemoryEntryId, MemoryEntry> =
        active.into_iter().map(|entry| (entry.id, entry)).collect();
    let mut build = Vec::new();
    let mut in_step = Vec::new();
    for &id in listed {
        let old = held.remove(&id).unwrap_or_default();
        match active.remove(&id) {
            Some(entry) if memory_in_step(&entry, &old) => in_step.push((entry.id, entry.version)),
            Some(entry) => build.push((entry, old)),
            None => doomed.stale.extend(old.into_iter().map(|p| p.id)),
        }
    }
    let built = versions_of(&build);
    let Some(points) = built_memory(read, project, build, doomed).await? else {
        return Ok(report);
    };
    indexed.extend(in_step);
    indexed.extend(with_points(built, &points));
    report.points_upserted += points.len();
    upsert_in_batches(&points, store).await?;
    Ok(report)
}

/// The `(id, version)` of each entry in `build`.
fn versions_of(build: &[(MemoryEntry, Vec<IndexedPoint>)]) -> Vec<(MemoryEntryId, i32)> {
    build
        .iter()
        .map(|(entry, _)| (entry.id, entry.version))
        .collect()
}

/// The entries of `built` that have a point among `points`: [`built_memory`] answers points only,
/// and an entry whose text a credential rule refuses has none, so it is paired back by
/// [`memory_point_id`].
fn with_points(
    built: Vec<(MemoryEntryId, i32)>,
    points: &[ConceptPoint],
) -> Vec<(MemoryEntryId, i32)> {
    let present: HashSet<Uuid> = points.iter().map(ConceptPoint::id).collect();
    built
        .into_iter()
        .filter(|&(id, _)| present.contains(&memory_point_id(id)))
        .collect()
}

/// The near-duplicate check (MOD-167 M2 S3-S6, S9): for each `(entry, version)` of `indexed`
/// with no check yet in the workspace's collection under `store`'s embedder, the entry's nearest
/// [`MEMORY_NEIGHBOURS`] among the active entries of the scope's projects, recorded with their raw
/// cosine. Nothing is asked for an empty `indexed`. A check is a candidate list for a person to
/// judge: nothing here reads a cosine to write an entry (D3).
///
/// A store that holds no point for an entry answers `None`; that entry is skipped with a warning,
/// no row written, and the next pass looks for its missing check again, so one such entry never
/// fails the pass nor keeps the entries after it, or the transcripts, from being handled. A score
/// that is not finite is dropped from an answer before it is recorded.
///
/// # Errors
/// A failed read of the checks, neighbour query or record: the pass fails, no row is written for
/// the entry it failed on, and the next pass looks for the missing check again.
async fn check_memory_neighbours(
    read: &impl MemoryNeighbourStore,
    scope: &Scope,
    indexed: &[(MemoryEntryId, i32)],
    store: &impl VectorStore,
) -> Result<(), StoreError> {
    if indexed.is_empty() {
        return Ok(());
    }
    let collection = IndexedCollection::Workspace(scope.workspace_id);
    let embedder = serde_json::to_value(store.embedder())
        .map_err(|err| StoreError::Backend(format!("the embedder identity: {err}")))?;
    let entries: Vec<MemoryEntryId> = indexed.iter().map(|&(id, _)| id).collect();
    let done = read
        .memory_neighbour_checks(&collection, &embedder, &entries)
        .await?;
    for &(entry, version) in indexed {
        if done.contains(&(entry, version)) {
            continue;
        }
        let Some(found) = store
            .memory_neighbours(entry, &scope.project_ids, MEMORY_NEIGHBOURS)
            .await?
        else {
            tracing::warn!(
                %entry,
                collection = %collection.name(),
                "the vector store holds no point for the entry; its near-duplicate check waits for the next pass"
            );
            continue;
        };
        let neighbours = found
            .into_iter()
            .filter(|near| near.cosine.is_finite())
            .map(|near| MemoryNeighbourScore {
                entry: near.entry,
                cosine: near.cosine,
            })
            .collect();
        read.record_memory_neighbours(&MemoryNeighbourCheck {
            entry,
            version,
            collection,
            embedder: embedder.clone(),
            neighbours,
        })
        .await?;
    }
    Ok(())
}

/// The transcript half of one project's reconcile (MOD-112 M3 D10): every step of the project's
/// item runs with its transcript keys; a key is in step when a held point of its step carries its
/// `seq`, and the missing ones are read and written in batches. A listed step's held points of no
/// expected `seq` (and not just rewritten) are stale; an unlisted step's are orphans. A step whose
/// item is gone is left as it is.
async fn sync_transcripts(
    read: &(impl ReadStore + IndexChangesStore),
    project: ProjectId,
    keys: &mut HashMap<ItemId, Option<String>>,
    mut held: HashMap<StepId, Vec<IndexedPoint>>,
    store: &impl VectorStore,
    doomed: &mut Doomed,
) -> Result<SyncReport, StoreError> {
    let mut wanted: Vec<(StepId, i32)> = Vec::new();
    let mut known: HashMap<StepId, (StepTranscript, String)> = HashMap::new();
    let mut stale: Vec<Uuid> = Vec::new();
    for step in read.index_transcripts(&[project], &BTreeMap::new()).await? {
        let old = held.remove(&step.step_id).unwrap_or_default();
        let Some(key) = item_key(read, keys, step.item_id).await? else {
            continue;
        };
        let expected: BTreeSet<i32> = expected_keys(&step.events)
            .into_iter()
            .map(|k| k.seq)
            .collect();
        let have: BTreeSet<i32> = old.iter().filter_map(|p| p.seq).collect();
        wanted.extend(expected.difference(&have).map(|&seq| (step.step_id, seq)));
        stale.extend(
            old.iter()
                .filter(|p| p.seq.is_none_or(|seq| !expected.contains(&seq)))
                .map(|p| p.id),
        );
        known.insert(step.step_id, (step, key));
    }
    let (report, written) = write_events(read, &wanted, &known, store).await?;
    // A turn's newer plan is written under its older plan's ID: that point is not stale.
    doomed
        .stale
        .extend(stale.into_iter().filter(|id| !written.contains(id)));
    for (id, old) in held {
        doomed
            .steps
            .insert(id, old.into_iter().map(|p| p.id).collect());
    }
    Ok(report)
}

/// The incremental pass's transcripts (MOD-112 M3 D10): each listed step's keys, plans cut to
/// the newest of each turn, read and written with no index read and no delete. A step whose item
/// is gone is skipped.
async fn write_new_transcripts(
    read: &(impl ReadStore + IndexChangesStore),
    steps: &[StepTranscript],
    keys: &mut HashMap<ItemId, Option<String>>,
    store: &impl VectorStore,
) -> Result<SyncReport, StoreError> {
    let mut wanted: Vec<(StepId, i32)> = Vec::new();
    let mut known: HashMap<StepId, (StepTranscript, String)> = HashMap::new();
    for step in steps {
        if step.events.is_empty() {
            continue;
        }
        let Some(key) = item_key(read, keys, step.item_id).await? else {
            continue;
        };
        wanted.extend(
            expected_keys(&step.events)
                .into_iter()
                .map(|k| (step.step_id, k.seq)),
        );
        known.insert(step.step_id, (step.clone(), key));
    }
    Ok(write_events(read, &wanted, &known, store).await?.0)
}

/// Reads the events `wanted` names in batches of [`UPSERT_BATCH`] keys and writes each batch's
/// points in one upsert, so an event's points never straddle two calls; with the IDs written.
async fn write_events(
    read: &impl IndexChangesStore,
    wanted: &[(StepId, i32)],
    known: &HashMap<StepId, (StepTranscript, String)>,
    store: &impl VectorStore,
) -> Result<(SyncReport, HashSet<Uuid>), StoreError> {
    let mut report = SyncReport::default();
    let mut written = HashSet::new();
    for batch in wanted.chunks(UPSERT_BATCH) {
        let mut points = Vec::new();
        for event in read.index_events(batch).await? {
            if let Some((step, key)) = known.get(&event.run_step_id) {
                points.extend(transcript_points(key, step, &event));
            }
        }
        if points.is_empty() {
            continue;
        }
        written.extend(points.iter().map(ConceptPoint::id));
        report.points_upserted += points.len();
        store.upsert(points).await?;
    }
    Ok((report, written))
}

/// `item`'s key, from `keys` or else read once and remembered; `None` when the item is gone.
async fn item_key(
    read: &impl ReadStore,
    keys: &mut HashMap<ItemId, Option<String>>,
    item: ItemId,
) -> Result<Option<String>, StoreError> {
    if let Some(key) = keys.get(&item) {
        return Ok(key.clone());
    }
    let key = read.item(item).await?.map(|row| row.key);
    keys.insert(item, key.clone());
    Ok(key)
}

/// The keys of a step that get a point (MOD-112 M3 D4): every key but a plan, and the newest
/// plan of each turn; `seq` ascending.
fn expected_keys(events: &[TranscriptKey]) -> Vec<TranscriptKey> {
    let mut plans: BTreeMap<i32, TranscriptKey> = BTreeMap::new();
    let mut keys: Vec<TranscriptKey> = Vec::new();
    for &key in events {
        if key.kind != EventKind::Plan {
            keys.push(key);
            continue;
        }
        match plans.get(&key.turn) {
            Some(newest) if newest.seq >= key.seq => {}
            _ => {
                plans.insert(key.turn, key);
            }
        }
    }
    keys.extend(plans.into_values());
    keys.sort_by_key(|key| key.seq);
    keys
}

/// Whether an item's points `old` are in step with it: its item point carries `updated_at` and
/// `status` (a status move does not touch `updated_at`), and its document points are those of
/// the `latest` documents.
fn item_in_step(
    old: &[IndexedPoint],
    updated_at: chrono::DateTime<chrono::Utc>,
    status: Status,
    latest: &BTreeSet<DocumentId>,
) -> bool {
    let item_fresh = old.iter().any(|p| {
        p.point_type == PointType::Item && p.updated_at == updated_at && p.status == Some(status)
    });
    let old_docs: BTreeSet<DocumentId> = old.iter().filter_map(|p| p.document_id).collect();
    item_fresh && old_docs == *latest
}

/// Rebuilds all of `item`'s points (its own and those of its `latest` documents) in one upsert;
/// its `old` points the rebuild does not rewrite join `doomed`'s stale ones.
async fn rebuild_item(
    read: &impl ReadStore,
    item: &Item,
    latest: &BTreeSet<DocumentId>,
    old: &[IndexedPoint],
    store: &impl VectorStore,
    doomed: &mut Doomed,
) -> Result<SyncReport, StoreError> {
    let mut points = vec![item_point(item)];
    for id in latest {
        if let Some(doc) = read.document(*id).await? {
            points.extend(document_points(item, &doc));
        }
    }
    let keep: BTreeSet<Uuid> = points.iter().map(ConceptPoint::id).collect();
    let report = SyncReport {
        items_rebuilt: 1,
        points_upserted: points.len(),
        ..SyncReport::default()
    };
    store.upsert(points).await?;
    doomed
        .stale
        .extend(old.iter().map(|p| p.id).filter(|id| !keep.contains(id)));
    Ok(report)
}

/// `row`'s point when its `old` points do not hold it at its `version`, or `None` when they do.
/// A rebuilt row's off-ID points join `doomed`'s stale ones.
fn rebuilt_requirement(
    row: &Requirement,
    old: &[IndexedPoint],
    doomed: &mut Doomed,
) -> Option<ConceptPoint> {
    let point = requirement_point(row);
    let id = point.id();
    if old
        .iter()
        .any(|p| p.id == id && p.version == Some(row.version))
    {
        return None;
    }
    doomed
        .stale
        .extend(old.iter().map(|p| p.id).filter(|old| *old != id));
    Some(point)
}

/// Writes points in bounded batches: a first build of a large spec or of a long memory would
/// otherwise embed and send every requirement or entry of the project in one request.
async fn upsert_in_batches(
    points: &[ConceptPoint],
    store: &impl VectorStore,
) -> Result<(), StoreError> {
    for batch in points.chunks(UPSERT_BATCH) {
        store.upsert(batch.to_vec()).await?;
    }
    Ok(())
}

/// The requirement half of one project's sync: one listing and stale points rebuilt in one
/// upsert. A rebuilt row's off-ID points join `doomed`'s stale ones, and the points of rows the
/// listing missed its orphans.
async fn sync_requirements(
    read: &impl ReadStore,
    project: ProjectId,
    mut indexed: HashMap<RequirementId, Vec<IndexedPoint>>,
    store: &impl VectorStore,
    doomed: &mut Doomed,
) -> Result<SyncReport, StoreError> {
    let mut report = SyncReport::default();
    let mut points = Vec::new();
    for row in read
        .requirements(project, &RequirementFilter::default())
        .await?
    {
        let old = indexed.remove(&row.id).unwrap_or_default();
        if let Some(point) = rebuilt_requirement(&row, &old, doomed) {
            report.requirements_rebuilt += 1;
            points.push(point);
        } else {
            report.requirements_unchanged += 1;
        }
    }
    for (id, old) in indexed {
        doomed
            .requirements
            .insert(id, old.into_iter().map(|p| p.id).collect());
    }
    report.points_upserted += points.len();
    upsert_in_batches(&points, store).await?;
    Ok(report)
}

/// The newest version of each kind among `rows`, by kind.
fn newest_owner_documents(rows: Vec<OwnerDocument>) -> BTreeMap<String, OwnerDocument> {
    let mut latest: BTreeMap<String, OwnerDocument> = BTreeMap::new();
    for row in rows {
        match latest.get(&row.kind) {
            Some(newest) if newest.version >= row.version => {}
            _ => {
                latest.insert(row.kind.clone(), row);
            }
        }
    }
    latest
}

/// The owner-document half of one project's sync (MOD-147 M4 D5): one listing, the newest version
/// of each kind built when it lacks any of its points, and the points of every other document
/// put in `doomed`: as stale when the listing holds that document (superseded), as an orphan when
/// it does not (MOD-159 D6). An owner document is never updated, so a newest document with a
/// point for each of its sections is in step (MOD-147 M4 R1 L1). When a document is to be built
/// and the owner row is gone, nothing is written or doomed for the project.
async fn sync_owner_documents(
    read: &impl ReadStore,
    project: ProjectId,
    mut indexed: HashMap<DocumentId, Vec<IndexedPoint>>,
    store: &impl VectorStore,
    doomed: &mut Doomed,
) -> Result<SyncReport, StoreError> {
    let mut report = SyncReport::default();
    let listing = read.owner_documents(project).await?;
    let listed: BTreeSet<DocumentId> = listing.iter().map(|doc| doc.id).collect();
    let latest = newest_owner_documents(listing);
    // MOD-147 M4 R1 L1: in step only with a point for every section, so a document an earlier
    // sync left half-written is built again. Its points are taken out of `indexed` either way;
    // a rebuild rewrites the ones it builds again under the same IDs and deletes the rest, so a
    // document holding more points than it has sections settles too (fix-round verifier, low).
    let mut build: Vec<(OwnerDocument, Vec<Uuid>)> = Vec::new();
    for doc in latest.into_values() {
        let held: Vec<Uuid> = indexed.remove(&doc.id).map_or_else(Vec::new, |points| {
            points.into_iter().map(|p| p.id).collect()
        });
        if held.len() != section_count(&doc.body) {
            build.push((doc, held));
        }
    }
    let mut documents = Vec::new();
    let mut stale: Vec<Uuid> = Vec::new();
    if !build.is_empty() {
        let Some(owner) = read.project(project).await? else {
            return Ok(report); // gone since the listing; the next sync drops its points
        };
        for (doc, held) in &build {
            let points = owner_document_points(&owner, doc);
            let keep: BTreeSet<Uuid> = points.iter().map(ConceptPoint::id).collect();
            stale.extend(held.iter().copied().filter(|id| !keep.contains(id)));
            documents.push(points);
        }
    }
    report.points_upserted += documents.iter().map(Vec::len).sum::<usize>();
    // MOD-147 M4 R1 L1: one upsert per document, as the item pass writes one per item, so a
    // failed call never leaves part of a document behind.
    for points in documents {
        store.upsert(points).await?;
    }
    doomed.stale.extend(stale);
    for (id, old) in indexed {
        let points = old.into_iter().map(|p| p.id);
        if listed.contains(&id) {
            doomed.stale.extend(points);
        } else {
            doomed.documents.insert(id, points.collect());
        }
    }
    Ok(report)
}

/// The points a document of `body` is indexed as: one per section, one for an empty body
/// ([`owner_document_points`], [`document_points`]).
fn section_count(body: &str) -> usize {
    chunk_markdown(body, MAX_CHUNK_CHARS).len().max(1)
}

/// MOD-147 M4 D6: the scope a workspace-scoped search and index cover: `scope` with the
/// workspace's scope row first ([`Scope::with_scope_row`]), so the workspace's own `WS` items and
/// documents are found beside its members'. `scope` as it is for the nil startup workspace (no
/// lookup), a workspace with no scope row, and a failed lookup, which is logged: a refused lookup
/// costs the workspace's own row, not the search.
pub async fn workspace_search_scope(read: &impl ReadStore, scope: &Scope) -> Scope {
    if scope.workspace_id.as_uuid().is_nil() {
        return scope.clone();
    }
    match read.scope_project(scope.workspace_id).await {
        Ok(Some(row)) => scope.with_scope_row(row),
        Ok(None) => scope.clone(),
        Err(error) => {
            tracing::warn!(
                workspace = %scope.workspace_id,
                %error,
                "search: the workspace's scope-row lookup failed; searching its members alone"
            );
            scope.clone()
        }
    }
}

/// The ID of the latest version of each document kind the item has.
async fn latest_documents(
    read: &impl ReadStore,
    item: ItemId,
) -> Result<BTreeSet<DocumentId>, StoreError> {
    let mut latest: BTreeMap<String, (i32, DocumentId)> = BTreeMap::new();
    for head in read.documents(item).await? {
        let entry = latest.entry(head.kind).or_insert((head.version, head.id));
        if head.version > entry.0 {
            *entry = (head.version, head.id);
        }
    }
    Ok(latest.into_values().map(|(_, id)| id).collect())
}

/// The item's own point: key, title and body.
#[must_use]
pub fn item_point(item: &Item) -> ConceptPoint {
    ConceptPoint {
        subject: item_subject(item),
        key: item.key.clone(),
        project_id: item.project_id,
        updated_at: item.updated_at,
        document: None,
        text: format!("{} {}\n\n{}", item.key, item.title, item.body),
    }
}

/// What every point of `item` says about it.
fn item_subject(item: &Item) -> Subject {
    Subject::Item {
        id: item.id,
        kind_id: item.kind_id,
        status: item.status,
        resolution: item.resolution,
    }
}

/// A requirement's point: its key, body and rationale (MOD-50 D224).
#[must_use]
pub fn requirement_point(row: &Requirement) -> ConceptPoint {
    ConceptPoint {
        subject: Subject::Requirement {
            id: row.id,
            area_code: row.area_code.clone(),
            priority: row.priority,
            state: row.state,
            version: row.version,
        },
        key: row.key.clone(),
        project_id: row.project_id,
        updated_at: row.updated_at,
        document: None,
        text: format!("{} {}\n\n{}", row.key, row.body, row.rationale)
            .trim_end()
            .to_owned(),
    }
}

/// One point per section of `doc`, each prefixed with the item key and the document's title and
/// kind so a section read alone still says what it belongs to.
#[must_use]
pub fn document_points(item: &Item, doc: &Document) -> Vec<ConceptPoint> {
    let heading = format!("{} {} ({})", item.key, doc.title, doc.kind);
    let mut sections = chunk_markdown(&doc.body, MAX_CHUNK_CHARS);
    if sections.is_empty() {
        sections.push(String::new());
    }
    sections
        .into_iter()
        .enumerate()
        .map(|(chunk, section)| ConceptPoint {
            subject: item_subject(item),
            key: item.key.clone(),
            project_id: item.project_id,
            updated_at: item.updated_at,
            document: Some(DocumentRef {
                id: doc.id,
                kind: doc.kind.clone(),
                version: doc.version,
                chunk: u32::try_from(chunk).unwrap_or(u32::MAX),
            }),
            text: format!("{heading}\n\n{section}").trim_end().to_owned(),
        })
        .collect()
}

/// One point per section of an owner document (MOD-147 M4 D4), each prefixed with the owner's
/// slug and the document's title and kind, as [`document_points`] does with an item's key. The
/// key is the slug (`htui`, or `@platform` for a workspace's scope row), the time the row's
/// `created_at`. An empty body gives one point.
#[must_use]
pub fn owner_document_points(owner: &Project, doc: &OwnerDocument) -> Vec<ConceptPoint> {
    let heading = format!("{} {} ({})", owner.slug, doc.title, doc.kind);
    let mut sections = chunk_markdown(&doc.body, MAX_CHUNK_CHARS);
    if sections.is_empty() {
        sections.push(String::new());
    }
    sections
        .into_iter()
        .enumerate()
        .map(|(chunk, section)| ConceptPoint {
            subject: Subject::OwnerDocument { id: doc.id },
            key: owner.slug.clone(),
            project_id: doc.project_id,
            updated_at: doc.created_at,
            document: Some(DocumentRef {
                id: doc.id,
                kind: doc.kind.clone(),
                version: doc.version,
                chunk: u32::try_from(chunk).unwrap_or(u32::MAX),
            }),
            text: format!("{heading}\n\n{section}").trim_end().to_owned(),
        })
        .collect()
}

/// The text a memory entry is indexed from: its subject and body, `"{subject}\n\n{body}"`, through
/// [`indexable`]. `None` when that refuses it (MOD-167 M1 S2); the one place the text is built, so
/// the point's and the re-check of a held point's are the same test.
fn memory_text(entry: &MemoryEntry) -> Option<String> {
    indexable(&format!("{}\n\n{}", entry.subject, entry.body))
}

/// A memory entry's point (MOD-167 M1 S1 to S3): its subject and body as one text,
/// `"{subject}\n\n{body}"`, cut to [`INDEXED_TEXT_BYTES`] and checked as a note's text is, filed
/// under `owner`'s slug (`htui`, or `@platform` for a workspace's scope row) with the scope the
/// row says ([`MemoryScope::of`]). One point per entry, whatever its length: a subject is at most
/// 120 and a body 2,000 characters. `None` when `indexable` refuses the text (it still matches
/// a credential rule), which is never logged.
#[must_use]
pub fn memory_point(owner: &Project, entry: &MemoryEntry) -> Option<ConceptPoint> {
    let text = memory_text(entry)?;
    Some(ConceptPoint {
        subject: Subject::Memory {
            id: entry.id,
            kind: entry.kind,
            scope: MemoryScope::of(owner),
            version: entry.version,
            source: entry.source,
            trusted: entry.freshness.trusted,
            subject: entry.subject.clone(),
            body: entry.body.clone(),
        },
        key: owner.slug.clone(),
        project_id: entry.project_id,
        updated_at: entry.updated_at,
        document: None,
        text,
    })
}

/// One point per section of a note (MOD-112 M3 D4, D7): its body with no prefix, cut to
/// [`INDEXED_TEXT_BYTES`] and split as a document is, keyed by its item's `key` and filed under
/// `project`. None when the body is blank or still matches a credential rule (a person's note
/// was never scrubbed), which is never logged.
#[must_use]
pub fn note_points(key: &str, project: ProjectId, note: &Note) -> Vec<ConceptPoint> {
    let Some(text) = indexable(&note.body) else {
        return Vec::new();
    };
    chunk_markdown(&text, MAX_CHUNK_CHARS)
        .into_iter()
        .enumerate()
        .map(|(chunk, section)| ConceptPoint {
            subject: Subject::Note {
                id: note.id,
                item: note.item_id,
                by_step: note.via_step_id,
                chunk: u32::try_from(chunk).unwrap_or(u32::MAX),
            },
            key: key.to_owned(),
            project_id: project,
            updated_at: note.created_at,
            document: None,
            text: section,
        })
        .collect()
}

/// The points of one transcript event of `step` (MOD-112 M3 D4, D7):
/// [`SessionEvent::transcript_text`] with no prefix, cut to [`INDEXED_TEXT_BYTES`], keyed by the
/// run's item `key` and filed under the run's project. A plan is one point, its text cut to
/// [`MAX_CHUNK_CHARS`] characters, under its turn's ID; any other kind one per section. None for
/// a kind outside the transcript, a blank text, or one that still matches a credential rule.
#[must_use]
pub fn transcript_points(
    key: &str,
    step: &StepTranscript,
    event: &SessionEvent,
) -> Vec<ConceptPoint> {
    let Some(text) = event.transcript_text().as_deref().and_then(indexable) else {
        return Vec::new();
    };
    let sections = if event.kind == EventKind::Plan {
        // M3 R1 L3: the one section is cut out of any token run, and checked again on its own.
        let end = text
            .char_indices()
            .nth(MAX_CHUNK_CHARS)
            .map_or(text.len(), |(at, _)| at);
        match indexable(&text[..token_safe_end(&text, end)]) {
            Some(section) => vec![section],
            None => return Vec::new(),
        }
    } else {
        chunk_markdown(&text, MAX_CHUNK_CHARS)
    };
    sections
        .into_iter()
        .enumerate()
        .map(|(chunk, section)| ConceptPoint {
            subject: Subject::Transcript {
                item: step.item_id,
                run: step.run_id,
                step: step.step_id,
                phase: step.phase.clone(),
                seq: event.seq,
                turn: event.turn,
                kind: event.kind,
                role: event.role,
                chunk: u32::try_from(chunk).unwrap_or(u32::MAX),
            },
            key: key.to_owned(),
            project_id: step.project_id,
            updated_at: event.at,
            document: None,
            text: section,
        })
        .collect()
}

/// The text a note or an event is indexed from (MOD-112 M3 D4, D7): `text` cut to
/// [`INDEXED_TEXT_BYTES`] ([`cut_text`]) and trimmed; `None` when that is blank or when the
/// pattern rules of a [`MinimalScrubber`] with no known secret still find a credential in it, or
/// in the text up to the end of the token run the cut fell inside (M3 R1: a credential across the
/// cut, a JWT of any length, leaves the text out as one inside it does).
fn indexable(text: &str) -> Option<String> {
    let (cut, checked) = cut_text(text, INDEXED_TEXT_BYTES);
    let cut = cut.trim();
    if cut.is_empty() || holds_credential(cut) {
        return None;
    }
    if checked.len() > cut.len() && holds_credential(checked) {
        return None;
    }
    Some(cut.to_owned())
}

/// Whether the pattern rules of a [`MinimalScrubber`] with no known secret find a credential in
/// `text`.
fn holds_credential(text: &str) -> bool {
    let mut value = serde_json::Value::String(text.to_owned());
    MinimalScrubber::new(Vec::<String>::new())
        .scrub(&mut value)
        .is_err()
}

/// `text` cut to at most `max` bytes on a char boundary, out of any token run per
/// `htui_core`'s [`token_safe_end`] (as `transcript_read`'s cut, MOD-112 M2 R1), and the text the
/// credential check reads: up to the end of the token run the cut fell inside ([`token_run_end`]),
/// so a credential across the cut is checked whole (M3 R1).
fn cut_text(text: &str, max: usize) -> (&str, &str) {
    if text.len() <= max {
        return (text, text);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (
        &text[..token_safe_end(text, end)],
        &text[..token_run_end(text, end)],
    )
}

/// Splits markdown at `#` and `##` headings, then splits any section longer than `max` characters
/// at line boundaries (a single longer line is kept whole rather than cut mid-word). Blank
/// sections are dropped.
#[must_use]
pub fn chunk_markdown(text: &str, max: usize) -> Vec<String> {
    let mut sections: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let heading = line.starts_with("# ") || line.starts_with("## ");
        let too_long = current.chars().count() + line.chars().count() + 1 > max;
        if (heading || too_long) && !current.trim().is_empty() {
            sections.push(std::mem::take(&mut current));
        } else if heading {
            current.clear();
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        sections.push(current);
    }
    sections
        .into_iter()
        .map(|s| s.trim_end().to_owned())
        .collect()
}

#[cfg(test)]
mod tests;
