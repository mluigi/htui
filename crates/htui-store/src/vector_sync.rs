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
mod tests {
    use super::*;
    use crate::vector::{
        MemVectorStore, SearchQuery, memory_point_id, note_point_id, plan_point_id,
    };
    use chrono::Utc;
    use htui_core::fixtures::ids;
    use htui_core::model::document::GOALS_KIND;
    use htui_core::model::{
        ChatRunSpec, CoverageRow, DocumentHead, EventRole, ItemCitation, ItemPatch, ItemSummary,
        LinkGraph, MemoryBody, MemoryFreshness, MemoryKind, MemoryPatch, MemoryRevision,
        MemorySource, MemorySubject, MemorySupersede, MemoryUpdate, NewDocument, NewItem,
        NewMemoryEntry, NewNote, NewOwnerDocument, Note, ProjectChanges, PromptScope,
        RequirementArea, RequirementPatch, RequirementRevision, RequirementSpec, RequirementState,
        Resolution, ResolvedInput, Run, RunId, RunPlan, RunStep, RunStepCommit, RunStepTree,
        RunSummary, SessionEvent, Status, StepId, StepTail, SuspectReason, ToolCallCount,
        UpstreamEntry, WaitingCandidate, WorkspaceId,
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

    #[test]
    fn markdown_splits_at_headings_and_length() {
        let text = "intro\n# Title\nbody\n## One\na\n### Deeper stays\nb\n## Two\nc";
        assert_eq!(
            chunk_markdown(text, 1000),
            [
                "intro",
                "# Title\nbody",
                "## One\na\n### Deeper stays\nb",
                "## Two\nc"
            ]
        );
        let long = "line of text\n".repeat(10);
        let parts = chunk_markdown(&long, 40);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.chars().count() <= 40));
        assert!(chunk_markdown("\n\n  \n", 100).is_empty());
    }

    #[tokio::test]
    async fn first_sync_indexes_items_and_their_latest_documents() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
            .await
            .unwrap();
        let items = read
            .items(&scope(vec![ids::PROJECT_HTUI]), &ItemFilter::default())
            .await
            .unwrap();
        assert_eq!(report.items_rebuilt, items.len());
        assert_eq!(report.items_unchanged, 0);
        let points = store.points();
        assert_eq!(report.points_upserted, points.len());
        assert!(points.iter().all(|p| p.project_id == ids::PROJECT_HTUI));
        assert_eq!(
            points
                .iter()
                .filter(|p| p.point_type() == PointType::Item)
                .count(),
            items.len()
        );
        let with_docs = item_with_documents(&read).await;
        let latest = latest_documents(&read, with_docs.id).await.unwrap();
        let indexed_docs: BTreeSet<DocumentId> = points
            .iter()
            .filter(|p| item_of(p) == Some(with_docs.id))
            .filter_map(|p| p.document.as_ref().map(|d| d.id))
            .collect();
        assert_eq!(indexed_docs, latest);
    }

    #[tokio::test]
    async fn a_second_sync_with_no_change_writes_nothing() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.upserted();
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.items_rebuilt, 0);
        assert_eq!(report.points_upserted, 0);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.upserted(), before);
    }

    #[tokio::test]
    async fn an_edited_item_is_rebuilt_alone() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let item = item_with_documents(&read).await;
        read.update_item(
            item.id,
            item.version,
            ItemPatch {
                body: Some("rewritten body about vector search".into()),
                author_id: ids::USER,
                ..ItemPatch::default()
            },
        )
        .await
        .unwrap();
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.items_rebuilt, 1);
        let text = store
            .points()
            .into_iter()
            .find(|p| item_of(p) == Some(item.id) && p.point_type() == PointType::Item)
            .unwrap()
            .text;
        assert!(text.contains("rewritten body about vector search"));
    }

    #[tokio::test]
    async fn a_status_move_reaches_the_document_points() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let item = item_with_documents(&read).await;
        let to = Status::ALL
            .iter()
            .copied()
            .find(|&to| to != item.status && htui_core::store::legal_move(item.status, to).is_ok())
            .expect("the demo item can move");
        assert!(read.transition(item.id, item.status, to).await.unwrap());
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.items_rebuilt, 1);
        assert!(
            store
                .points()
                .iter()
                .filter(|p| item_of(p) == Some(item.id))
                .all(|p| matches!(p.subject, Subject::Item { status, .. } if status == to))
        );
    }

    #[tokio::test]
    async fn a_new_document_version_replaces_the_old_one() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let item = item_with_documents(&read).await;
        let old = read.documents(item.id).await.unwrap().remove(0);
        let new = read
            .write_document(NewDocument {
                id: DocumentId::new(),
                item_id: item.id,
                kind: old.kind.clone(),
                title: "Revised".into(),
                body: "## Verdict\nuse qdrant".into(),
                produced_by_step_id: None,
                created_by: ids::USER,
                created_at: Utc::now(),
            })
            .await
            .unwrap();
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.items_rebuilt, 1);
        let docs: BTreeSet<DocumentId> = store
            .points()
            .iter()
            .filter_map(|p| p.document.as_ref().map(|d| d.id))
            .collect();
        assert!(docs.contains(&new.id));
        assert!(!docs.contains(&old.id));
    }

    #[tokio::test]
    async fn points_of_unlisted_items_are_deleted_and_other_projects_kept() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        Indexer::sync(
            &read,
            &scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]),
            &store,
            &Unguarded,
        )
        .await
        .unwrap();
        let agy_before = store
            .points()
            .iter()
            .filter(|p| p.project_id == ids::PROJECT_AGY)
            .count();
        // An item the store does not have, as if it had been removed since the last sync.
        let mut ghost = item_point(&item_with_documents(&read).await);
        let ghost_id = ItemId::new();
        if let Subject::Item { id, .. } = &mut ghost.subject {
            *id = ghost_id;
        }
        store.upsert(vec![ghost.clone()]).await.unwrap();

        let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_deleted, 1);
        assert!(store.points().iter().all(|p| item_of(p) != Some(ghost_id)));
        let agy_after = store
            .points()
            .iter()
            .filter(|p| p.project_id == ids::PROJECT_AGY)
            .count();
        assert_eq!(agy_before, agy_after);
    }

    fn requirement_points(store: &MemVectorStore) -> Vec<ConceptPoint> {
        store
            .points()
            .into_iter()
            .filter(|p| p.point_type() == PointType::Requirement)
            .collect()
    }

    #[tokio::test]
    async fn requirements_get_one_point_each_and_a_second_sync_writes_nothing() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let first = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let rows = read
            .requirements(ids::PROJECT_HTUI, &RequirementFilter::default())
            .await
            .unwrap();
        assert!(!rows.is_empty(), "the demo fixture has htui requirements");
        assert_eq!(first.requirements_rebuilt, rows.len());
        let points = requirement_points(&store);
        assert_eq!(points.len(), rows.len());
        for row in &rows {
            let p = points
                .iter()
                .find(|p| p.subject.owner().requirement() == Some(row.id))
                .expect("a point per row");
            assert_eq!(p.key, row.key);
            assert!(p.text.starts_with(&format!("{} {}", row.key, row.body)));
            assert!(p.text.contains(&row.rationale));
        }

        let second = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(second.requirements_rebuilt, 0);
        assert_eq!(second.requirements_unchanged, rows.len());
        assert_eq!(second.points_upserted, 0);
        assert_eq!(second.points_deleted, 0);
    }

    #[tokio::test]
    async fn an_amended_requirement_is_rebuilt_alone() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
        read.amend_requirement(
            row.id,
            row.version,
            RequirementPatch {
                body: Some("Search finds requirements by meaning.".into()),
                rationale: None,
                priority: None,
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".into(),
            },
            ids::HTUI_FEAT_3,
        )
        .await
        .unwrap();
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.requirements_rebuilt, 1);
        assert_eq!(report.items_rebuilt, 0);
        assert_eq!(report.points_upserted, 1);
        let p = requirement_points(&store)
            .into_iter()
            .find(|p| p.subject.owner().requirement() == Some(row.id))
            .unwrap();
        assert!(p.text.contains("Search finds requirements by meaning."));
        assert!(
            matches!(p.subject, Subject::Requirement { version, .. } if version == row.version + 1)
        );
    }

    #[tokio::test]
    async fn a_withdrawn_requirement_keeps_its_point_with_its_state() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
        read.withdraw_requirement(
            row.id,
            row.version,
            ids::HTUI_FEAT_3,
            ids::USER,
            Some(ids::BOX),
        )
        .await
        .unwrap();
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.requirements_rebuilt, 1);
        let p = requirement_points(&store)
            .into_iter()
            .find(|p| p.subject.owner().requirement() == Some(row.id))
            .expect("a withdrawn requirement stays indexed");
        assert!(matches!(
            p.subject,
            Subject::Requirement {
                state: RequirementState::Withdrawn,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn points_of_requirements_no_longer_listed_are_deleted() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
        let mut ghost = requirement_point(&row);
        if let Subject::Requirement { id, .. } = &mut ghost.subject {
            *id = RequirementId::new();
        }
        store.upsert(vec![ghost.clone()]).await.unwrap();
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.points_deleted, 1);
        assert!(store.points().iter().all(|p| p.id() != ghost.id()));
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

    fn owner_document_points(store: &MemVectorStore) -> Vec<ConceptPoint> {
        store
            .points()
            .into_iter()
            .filter(|p| matches!(p.subject, Subject::OwnerDocument { .. }))
            .collect()
    }

    fn indexed_documents(points: &[ConceptPoint]) -> BTreeSet<DocumentId> {
        points
            .iter()
            .filter_map(|p| p.document.as_ref().map(|d| d.id))
            .collect()
    }

    /// MOD-147 M4 D4, D5: each kind's newest version only, keyed by the owner's slug, headed
    /// `"{slug} {title} ({kind})"`; an empty body is one point.
    #[tokio::test]
    async fn the_first_sync_indexes_each_kinds_newest_owner_document_keyed_by_the_slug() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        assert!(
            read.owner_documents(ids::PROJECT_HTUI)
                .await
                .unwrap()
                .is_empty(),
            "the demo htui project owns no document"
        );
        let p = ids::PROJECT_HTUI;
        let v1 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## Aim\nfirst").await;
        let v2 = write_owner_document(
            &read,
            p,
            GOALS_KIND,
            "Goals",
            "## Aim\nsecond\n## Next\nmore",
        )
        .await;
        let notes = write_owner_document(&read, p, "notes", "Notes", "").await;
        let report = Indexer::sync(&read, &scope(vec![p]), &store, &Unguarded)
            .await
            .unwrap();

        let points = owner_document_points(&store);
        assert_eq!(
            indexed_documents(&points),
            BTreeSet::from([v2.id, notes.id])
        );
        assert!(!indexed_documents(&points).contains(&v1.id));
        assert_eq!(points.len(), 3, "two goals sections, one empty notes point");
        let slug = read.project(p).await.unwrap().unwrap().slug;
        for point in &points {
            let doc = point
                .document
                .as_ref()
                .expect("an owner document is a document point");
            assert_eq!(point.key, slug);
            assert_eq!(point.project_id, p);
            assert_eq!(point.point_type(), PointType::Document);
            assert_eq!(point.subject.owner(), Owner::Document(doc.id));
            assert_eq!(
                point.id(),
                crate::vector::document_point_id(doc.id, doc.chunk)
            );
        }
        let goals = points
            .iter()
            .find(|q| {
                q.document
                    .as_ref()
                    .is_some_and(|d| d.id == v2.id && d.chunk == 0)
            })
            .unwrap();
        assert_eq!(
            goals.text,
            format!("{slug} Goals (goals)\n\n## Aim\nsecond")
        );
        assert_eq!(goals.updated_at, v2.created_at);
        assert_eq!(goals.document.as_ref().unwrap().version, 2);
        let empty = points
            .iter()
            .find(|q| q.document.as_ref().is_some_and(|d| d.id == notes.id))
            .unwrap();
        assert_eq!(empty.text, format!("{slug} Notes (notes)"));
        assert_eq!(report.points_upserted, store.points().len());
    }

    /// MOD-147 M4 D5: an owner document in step is neither rewritten nor deleted.
    #[tokio::test]
    async fn a_second_sync_writes_and_deletes_no_owner_document_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        write_owner_document(
            &read,
            ids::PROJECT_HTUI,
            GOALS_KIND,
            "Goals",
            "## Aim\nship",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.upserted();
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.points_upserted, 0);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.upserted(), before);
        assert_eq!(owner_document_points(&store).len(), 1);
    }

    /// MOD-147 M4 D5: a new version's points replace the old version's.
    #[tokio::test]
    async fn a_new_owner_document_version_replaces_the_old_ones_points() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let p = ids::PROJECT_HTUI;
        let old = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\none\n## B\ntwo").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(owner_document_points(&store).len(), 2);
        let new = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\nrewritten").await;
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.items_rebuilt, 0);
        assert_eq!(report.points_upserted, 1, "the new version's one section");
        assert_eq!(report.points_deleted, 2, "the old version's two sections");
        let points = owner_document_points(&store);
        assert_eq!(indexed_documents(&points), BTreeSet::from([new.id]));
        assert!(!indexed_documents(&points).contains(&old.id));
    }

    /// MOD-147 M4 R1 L1: a newest owner document missing one of its sections' points (a failed
    /// upsert on an earlier sync) is not in step: the next sync writes all of its sections again
    /// and deletes none of them.
    #[tokio::test]
    async fn a_half_indexed_owner_document_is_rebuilt_whole() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let goals = write_owner_document(
            &read,
            ids::PROJECT_HTUI,
            GOALS_KIND,
            "Goals",
            "## A\none\n## B\ntwo",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(owner_document_points(&store).len(), 2);
        store
            .delete(vec![crate::vector::document_point_id(goals.id, 1)])
            .await
            .unwrap();
        assert_eq!(owner_document_points(&store).len(), 1);

        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(
            report.points_upserted, 2,
            "both sections, rewritten together"
        );
        assert_eq!(report.points_deleted, 0);
        let points = owner_document_points(&store);
        assert_eq!(points.len(), 2);
        assert_eq!(indexed_documents(&points), BTreeSet::from([goals.id]));

        let again = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(again.points_upserted, 0, "whole again, so in step");
    }

    /// MOD-147 M4 R1 (fix-round verifier, low): a newest owner document holding more points than
    /// it has sections (a chunking change without a payload stamp bump) is rebuilt once and loses
    /// the extra points, rather than being rewritten on every sync with the extras kept.
    #[tokio::test]
    async fn an_owner_document_with_extra_points_loses_them_and_settles() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let goals = write_owner_document(
            &read,
            ids::PROJECT_HTUI,
            GOALS_KIND,
            "Goals",
            "## A\none\n## B\ntwo",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let mut extra = owner_document_points(&store)
            .into_iter()
            .next()
            .expect("an owner-document point");
        if let Some(doc) = extra.document.as_mut() {
            doc.chunk = 5;
        }
        store.upsert(vec![extra]).await.unwrap();
        assert_eq!(owner_document_points(&store).len(), 3);

        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.points_upserted, 2, "its two sections, rewritten");
        assert_eq!(report.points_deleted, 1, "the extra point");
        let points = owner_document_points(&store);
        assert_eq!(points.len(), 2);
        assert_eq!(indexed_documents(&points), BTreeSet::from([goals.id]));

        let again = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(again.points_upserted, 0, "in step from now on");
        assert_eq!(again.points_deleted, 0);
    }

    /// MOD-147 M4 D5: the item pass never takes an owner-document point for an item orphan.
    #[tokio::test]
    async fn an_item_sync_leaves_owner_document_points_alone() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        write_owner_document(
            &read,
            ids::PROJECT_HTUI,
            GOALS_KIND,
            "Goals",
            "## Aim\nship",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let owned = owner_document_points(&store);
        let item = item_with_documents(&read).await;
        read.update_item(
            item.id,
            item.version,
            ItemPatch {
                body: Some("an edit beside an owner document".into()),
                author_id: ids::USER,
                ..ItemPatch::default()
            },
        )
        .await
        .unwrap();
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.items_rebuilt, 1);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(owner_document_points(&store), owned);
    }

    fn search(projects: &[ProjectId], text: &str) -> SearchQuery {
        SearchQuery {
            text: text.into(),
            projects: projects.to_vec(),
            types: vec![],
            statuses: vec![],
            resolutions: vec![],
            limit: 100,
        }
    }

    /// MOD-147 M4 D6: syncing the Platform workspace's search scope indexes its scope row's `WS`
    /// items and its goals document, which a search of the widened projects finds and one of the
    /// members alone does not.
    #[tokio::test]
    async fn a_sync_over_the_workspace_search_scope_indexes_the_scope_row() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let ws = read
            .mint_item(NewItem {
                id: ItemId::new(),
                project_id: ids::PROJECT_SCOPE_PLATFORM,
                kind_id: ids::KIND_SCOPE_PLATFORM_WS,
                title: "Cross-project zircon search".into(),
                body: String::new(),
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: ids::USER,
                box_id: Some(ids::BOX),
            })
            .await
            .unwrap();
        let goals = write_owner_document(
            &read,
            ids::PROJECT_SCOPE_PLATFORM,
            GOALS_KIND,
            "Goals",
            "## Aim\none zircon search for the platform",
        )
        .await;
        let members = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        let wide = workspace_search_scope(&read, &members).await;
        Indexer::sync(&read, &wide, &store, &Unguarded)
            .await
            .unwrap();

        let points = store.points();
        assert!(
            points
                .iter()
                .any(|p| item_of(p) == Some(ws.id) && p.key == ws.key && ws.key.starts_with("WS-")),
            "the scope row's WS item"
        );
        let goal = points
            .iter()
            .find(|p| p.subject.owner() == Owner::Document(goals.id))
            .expect("the workspace's goals document");
        assert_eq!(goal.key, "@platform");
        assert_eq!(goal.project_id, ids::PROJECT_SCOPE_PLATFORM);

        let found = |hits: &[crate::vector::Hit]| {
            (
                hits.iter().any(|h| h.owner == Owner::Item(ws.id)),
                hits.iter().any(|h| h.owner == Owner::Document(goals.id)),
            )
        };
        let wide_hits = store
            .search(&search(&wide.project_ids, "zircon"))
            .await
            .unwrap();
        assert_eq!(found(&wide_hits), (true, true));
        let member_hits = store
            .search(&search(&members.project_ids, "zircon"))
            .await
            .unwrap();
        assert_eq!(found(&member_hits), (false, false));
    }

    /// MOD-147 M4 D6: the scope row goes first; a nil workspace and one without a scope row keep
    /// the scope as asked.
    #[tokio::test]
    async fn the_workspace_search_scope_puts_the_scope_row_first_or_keeps_the_scope() {
        let read = MemStore::demo();
        let members = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        let wide = workspace_search_scope(&read, &members).await;
        assert_eq!(
            wide.project_ids,
            [
                ids::PROJECT_SCOPE_PLATFORM,
                ids::PROJECT_HTUI,
                ids::PROJECT_AGY
            ]
        );
        assert_eq!(wide.workspace_id, members.workspace_id);
        let nil = Scope {
            workspace_id: WorkspaceId::from_uuid(Uuid::nil()),
            project_ids: vec![ids::PROJECT_HTUI],
        };
        assert_eq!(workspace_search_scope(&read, &nil).await, nil);
        let rowless = Scope {
            workspace_id: WorkspaceId::from_uuid(Uuid::from_u128(0xdead)),
            project_ids: vec![ids::PROJECT_HTUI],
        };
        assert_eq!(workspace_search_scope(&read, &rowless).await, rowless);
    }

    /// A guard that answers `answer` and counts how often it was asked (MOD-159 D6).
    struct CountingGuard {
        answer: bool,
        asked: AtomicUsize,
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

    /// Plants the point of an item the store does not have under `project`, as if the item had
    /// been deleted since the last sync; its ID.
    async fn plant_ghost_item(
        read: &MemStore,
        store: &MemVectorStore,
        project: ProjectId,
    ) -> ItemId {
        let mut ghost = item_point(&item_with_documents(read).await);
        let ghost_id = ItemId::new();
        if let Subject::Item { id, .. } = &mut ghost.subject {
            *id = ghost_id;
        }
        ghost.project_id = project;
        store.upsert(vec![ghost]).await.unwrap();
        ghost_id
    }

    /// MOD-159 D6: a guard answering `false` stops the pass before its delete batch: every
    /// point stays, and the report says the pass was abandoned.
    #[tokio::test]
    async fn a_refused_guard_deletes_nothing_and_marks_the_pass_abandoned() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let ghost = plant_ghost_item(&read, &store, ids::PROJECT_HTUI).await;
        let before = store.points();

        let guard = CountingGuard::answering(false);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert!(report.abandoned);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(guard.asked(), 1);
        assert_eq!(store.points(), before);
        assert!(store.points().iter().any(|p| item_of(p) == Some(ghost)));

        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert!(!report.abandoned);
        assert_eq!(
            report.points_deleted, 1,
            "the deleted item's point still goes"
        );
        assert!(store.points().iter().all(|p| item_of(p) != Some(ghost)));
    }

    /// MOD-159 D6: the guard is asked once per project with something to delete, never on a
    /// pass that only writes or does nothing, and a refusal stops the pass at once.
    #[tokio::test]
    async fn the_guard_is_asked_once_per_project_with_something_to_delete() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let both = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        let first = CountingGuard::answering(true);
        Indexer::sync(&read, &both, &store, &first).await.unwrap();
        assert_eq!(first.asked(), 0, "a first build deletes nothing");

        let item = item_with_documents(&read).await;
        read.update_item(
            item.id,
            item.version,
            ItemPatch {
                body: Some("an edit that only writes".into()),
                author_id: ids::USER,
                ..ItemPatch::default()
            },
        )
        .await
        .unwrap();
        let writes = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &both, &store, &writes).await.unwrap();
        assert_eq!(report.items_rebuilt, 1);
        assert_eq!(
            writes.asked(),
            0,
            "a rebuild under the same point IDs deletes nothing"
        );

        plant_ghost_item(&read, &store, ids::PROJECT_HTUI).await;
        plant_ghost_item(&read, &store, ids::PROJECT_AGY).await;
        let refused = CountingGuard::answering(false);
        let report = Indexer::sync(&read, &both, &store, &refused).await.unwrap();
        assert!(report.abandoned);
        assert_eq!(refused.asked(), 1, "the refusal stops the pass at once");

        let granted = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &both, &store, &granted).await.unwrap();
        assert!(!report.abandoned);
        assert_eq!(granted.asked(), 2);
        assert_eq!(report.points_deleted, 2);

        let idle = CountingGuard::answering(true);
        Indexer::sync(&read, &both, &store, &idle).await.unwrap();
        assert_eq!(idle.asked(), 0, "nothing to delete, nothing asked");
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
        async fn requirement_spec(
            &self,
            project: ProjectId,
        ) -> StoreResult<Option<RequirementSpec>> {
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
        async fn requirement_refinements(
            &self,
            id: RequirementId,
        ) -> StoreResult<Vec<Requirement>> {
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

    /// MOD-159 D6: an item created after the listing, whose points another indexer already
    /// wrote, is the project's on a re-listing, so its points stay for the next pass. Nothing
    /// else was to go, so the guard is never asked (review R1: it is asked after the
    /// confirmation, only for a batch that is not empty).
    #[tokio::test]
    async fn an_item_created_after_the_listing_keeps_its_points() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let item = item_with_documents(&read).await;
        let before = store.points();
        assert!(
            before
                .iter()
                .filter(|p| item_of(p) == Some(item.id))
                .count()
                > 1
        );

        let late = Unlisted {
            item: Some(item.id),
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
        assert_eq!(
            guard.asked(),
            0,
            "the re-listing kept its points, so nothing is to go"
        );
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.points(), before);
    }

    /// MOD-159 D6: as an item, a requirement created after the listing.
    #[tokio::test]
    async fn a_requirement_created_after_the_listing_keeps_its_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.points();
        assert!(
            before
                .iter()
                .any(|p| p.subject.owner().requirement() == Some(ids::REQ_STO_1))
        );

        let late = Unlisted {
            requirement: Some(ids::REQ_STO_1),
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
        assert_eq!(guard.asked(), 0, "nothing is to go");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.points(), before);
    }

    /// MOD-159 D6: an owner document that became the newest of its kind after the listing keeps
    /// its points; one the re-listing shows superseded loses them.
    #[tokio::test]
    async fn an_owner_document_newest_after_the_listing_keeps_its_points() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let p = ids::PROJECT_HTUI;
        let v1 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\none\n## B\ntwo").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.points();

        let late = Unlisted {
            document: Mutex::new(Some(v1.id)),
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
        assert_eq!(guard.asked(), 0, "nothing is to go");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.points(), before);

        // v2 now exists and v1's points are again unlisted: the re-listing shows v1 superseded.
        let v2 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\nrewritten").await;
        let late = Unlisted {
            document: Mutex::new(Some(v1.id)),
            ..Unlisted::over(&read)
        };
        let report = Indexer::sync(&late, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.points_deleted, 2, "v1's two sections");
        let points = owner_document_points(&store);
        assert_eq!(indexed_documents(&points), BTreeSet::from([v2.id]));
    }

    /// MOD-159 D6 (review R1): a point of a real item held under another project, as when the
    /// item moved there, is an orphan of the project it names: that project's listing misses the
    /// item, so the point goes.
    #[tokio::test]
    async fn an_item_moved_to_another_project_loses_its_points() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let item = item_with_documents(&read).await;
        assert_eq!(item.project_id, ids::PROJECT_HTUI);
        let mut moved = item_point(&item);
        moved.project_id = ids::PROJECT_AGY;
        store.upsert(vec![moved]).await.unwrap();

        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_AGY]), &store, &guard)
            .await
            .unwrap();
        assert_eq!(guard.asked(), 1);
        assert_eq!(report.points_deleted, 1, "{report:?}");
        assert!(store.points().iter().all(|p| item_of(p) != Some(item.id)));
    }

    #[tokio::test]
    async fn a_closed_item_carries_its_resolution_on_every_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let fix = read.item(ids::HTUI_FIX_1).await.unwrap().unwrap();
        assert_eq!(fix.status, Status::Closed);
        // The demo's closed item has no documents; give it one, so the document half is pinned.
        read.write_document(NewDocument {
            id: DocumentId::new(),
            item_id: fix.id,
            kind: "summary".into(),
            title: "Summary".into(),
            body: "## Verdict\nrestore the terminal".into(),
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: Utc::now(),
        })
        .await
        .unwrap();
        Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
            .await
            .unwrap();
        let points: Vec<_> = store
            .points()
            .into_iter()
            .filter(|p| item_of(p) == Some(fix.id))
            .collect();
        assert!(
            points.iter().any(|p| p.point_type() == PointType::Document),
            "{points:?}"
        );
        assert!(points.iter().all(|p| matches!(
            p.subject,
            Subject::Item {
                resolution: Some(Resolution::Done),
                ..
            }
        )));
        assert!(
            store
                .points()
                .iter()
                .filter(|p| matches!(p.subject, Subject::Item { status, .. } if status != Status::Closed))
                .all(|p| matches!(p.subject, Subject::Item { resolution: None, .. }))
        );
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

    /// A hand-built change set: `project` with these rows.
    fn listing(
        project: ProjectId,
        items: &[ItemId],
        requirements: &[RequirementId],
        owner_documents: &[DocumentId],
    ) -> IndexChanges {
        IndexChanges {
            projects: BTreeMap::from([(
                project,
                ProjectChanges {
                    items: items.iter().copied().collect(),
                    requirements: requirements.iter().copied().collect(),
                    owner_documents: owner_documents.iter().copied().collect(),
                    ..ProjectChanges::default()
                },
            )]),
        }
    }

    async fn mint_htui_item(read: &MemStore, title: &str) -> Item {
        read.mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: title.into(),
            body: "a body about incremental indexing".into(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .unwrap()
    }

    async fn new_version_of(read: &MemStore, item: ItemId, kind: &str, body: &str) -> Document {
        read.write_document(NewDocument {
            id: DocumentId::new(),
            item_id: item,
            kind: kind.into(),
            title: "Revised".into(),
            body: body.into(),
            produced_by_step_id: None,
            created_by: ids::USER,
            created_at: Utc::now(),
        })
        .await
        .unwrap()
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

    fn item_text(store: &MemVectorStore, id: ItemId) -> String {
        store
            .points()
            .into_iter()
            .find(|p| item_of(p) == Some(id) && p.point_type() == PointType::Item)
            .expect("the item has its point")
            .text
    }

    #[tokio::test]
    async fn sync_changes_indexes_a_new_item_and_its_documents() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let since = clock(&read).await;
        let item = mint_htui_item(&read, "Incremental index").await;
        let doc = new_version_of(&read, item.id, "summary", "## One\na\n## Two\nb").await;
        let changes = changes_since(&read, &s.project_ids, since).await;

        let guard = CountingGuard::answering(true);
        let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
            .await
            .unwrap();
        assert_eq!(report.items_rebuilt, 1, "{report:?}");
        assert_eq!(report.points_upserted, 3, "the item and two sections");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(guard.asked(), 0, "nothing is to go");
        let points: Vec<_> = store
            .points()
            .into_iter()
            .filter(|p| item_of(p) == Some(item.id))
            .collect();
        assert_eq!(points.len(), 3);
        assert_eq!(indexed_documents(&points), BTreeSet::from([doc.id]));
    }

    #[tokio::test]
    async fn sync_changes_rebuilds_only_the_listed_items() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let rows = read.items(&s, &ItemFilter::default()).await.unwrap();
        let (listed, unlisted) = (rows[0].id, rows[1].id);
        let unlisted_before = item_text(&store, unlisted);
        edit_body(&read, listed, "the listed edit").await;
        edit_body(&read, unlisted, "the unlisted edit").await;

        let report = Indexer::sync_changes(
            &read,
            &s,
            &listing(ids::PROJECT_HTUI, &[listed], &[], &[]),
            &store,
            &Unguarded,
        )
        .await
        .unwrap();
        assert_eq!(report.items_rebuilt, 1, "{report:?}");
        assert_eq!(report.requirements_rebuilt, 0);
        assert!(item_text(&store, listed).contains("the listed edit"));
        assert_eq!(
            item_text(&store, unlisted),
            unlisted_before,
            "an unlisted stale item waits for its own listing or the full reconcile"
        );
    }

    #[tokio::test]
    async fn a_new_document_version_reaches_the_index_through_its_item() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let item = item_with_documents(&read).await;
        let old = read.documents(item.id).await.unwrap().remove(0);
        let since = clock(&read).await;
        let new = new_version_of(&read, item.id, &old.kind, "## Verdict\nuse qdrant").await;
        let changes = changes_since(&read, &s.project_ids, since).await;
        assert_eq!(
            changes.projects[&ids::PROJECT_HTUI].items,
            BTreeSet::from([item.id]),
            "a document version lists its item"
        );

        let guard = CountingGuard::answering(true);
        let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
            .await
            .unwrap();
        assert_eq!(report.items_rebuilt, 1);
        assert!(report.points_deleted > 0, "{report:?}");
        assert_eq!(guard.asked(), 1);
        let points: Vec<_> = store
            .points()
            .into_iter()
            .filter(|p| item_of(p) == Some(item.id))
            .collect();
        let docs = indexed_documents(&points);
        assert!(docs.contains(&new.id));
        assert_eq!(docs, latest_documents(&read, item.id).await.unwrap());
    }

    #[tokio::test]
    async fn sync_changes_rebuilds_an_amended_requirement() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
        let since = clock(&read).await;
        read.amend_requirement(
            row.id,
            row.version,
            RequirementPatch {
                body: Some("Search finds requirements incrementally.".into()),
                rationale: None,
                priority: None,
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "amended".into(),
            },
            ids::HTUI_FEAT_3,
        )
        .await
        .unwrap();
        let changes = changes_since(&read, &s.project_ids, since).await;

        let report = Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.requirements_rebuilt, 1, "{report:?}");
        assert_eq!(
            report.requirements_unchanged, 0,
            "only the listed row is read"
        );
        let p = requirement_points(&store)
            .into_iter()
            .find(|p| p.subject.owner().requirement() == Some(row.id))
            .unwrap();
        assert!(p.text.contains("Search finds requirements incrementally."));
        assert!(
            matches!(p.subject, Subject::Requirement { version, .. } if version == row.version + 1)
        );
    }

    #[tokio::test]
    async fn sync_changes_replaces_a_superseded_owner_document() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let p = ids::PROJECT_HTUI;
        let s = scope(vec![p]);
        let v1 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\none\n## B\ntwo").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        // An owner document the store does not have: an orphan, the full reconcile's to delete.
        let owner = read.project(p).await.unwrap().unwrap();
        let ghost = OwnerDocument {
            id: DocumentId::new(),
            kind: "notes".into(),
            ..v1.clone()
        };
        store
            .upsert(super::owner_document_points(&owner, &ghost))
            .await
            .unwrap();
        let since = clock(&read).await;
        let v2 = write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\nrewritten").await;
        let changes = changes_since(&read, &s.project_ids, since).await;
        assert_eq!(
            changes.projects[&p].owner_documents,
            BTreeSet::from([v2.id])
        );

        let guard = CountingGuard::answering(true);
        let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
            .await
            .unwrap();
        assert_eq!(report.points_deleted, 2, "v1's two sections, {report:?}");
        assert_eq!(guard.asked(), 1);
        let points = owner_document_points(&store);
        assert_eq!(
            indexed_documents(&points),
            BTreeSet::from([v2.id, ghost.id]),
            "the orphan stays for the full reconcile"
        );
    }

    #[tokio::test]
    async fn sync_changes_leaves_a_deleted_rows_points_to_the_full_reconcile() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let ghost = plant_ghost_item(&read, &store, ids::PROJECT_HTUI).await;
        let before = store.points();

        let guard = CountingGuard::answering(true);
        let report = Indexer::sync_changes(
            &read,
            &s,
            &listing(ids::PROJECT_HTUI, &[ghost], &[RequirementId::new()], &[]),
            &store,
            &guard,
        )
        .await
        .unwrap();
        assert_eq!(report, SyncReport::default());
        assert_eq!(guard.asked(), 0);
        assert_eq!(store.points(), before);
    }

    #[tokio::test]
    async fn sync_changes_skips_an_item_listed_under_a_project_it_left() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let both = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        Indexer::sync(&read, &both, &store, &Unguarded)
            .await
            .unwrap();
        let item = item_with_documents(&read).await;
        let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
        edit_body(&read, item.id, "an edit listed under the wrong project").await;
        let before = store.points();

        let guard = CountingGuard::answering(true);
        let report = Indexer::sync_changes(
            &read,
            &both,
            &listing(ids::PROJECT_AGY, &[item.id], &[row.id], &[]),
            &store,
            &guard,
        )
        .await
        .unwrap();
        assert_eq!(report, SyncReport::default());
        assert_eq!(guard.asked(), 0);
        assert_eq!(store.points(), before);
    }

    #[tokio::test]
    async fn a_refused_guard_stops_sync_changes_with_nothing_deleted() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let both = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        Indexer::sync(&read, &both, &store, &Unguarded)
            .await
            .unwrap();
        let item = item_with_documents(&read).await;
        let old = read.documents(item.id).await.unwrap().remove(0);
        let agy = read
            .items(&scope(vec![ids::PROJECT_AGY]), &ItemFilter::default())
            .await
            .unwrap()[0]
            .id;
        let held = |store: &MemVectorStore| {
            let points: Vec<_> = store
                .points()
                .into_iter()
                .filter(|p| item_of(p) == Some(item.id))
                .collect();
            indexed_documents(&points)
        };
        let before = held(&store);
        let since = clock(&read).await;
        new_version_of(&read, item.id, &old.kind, "## Verdict\nrefused").await;
        edit_body(&read, agy, "an agy edit after the refusal").await;
        let changes = changes_since(&read, &both.project_ids, since).await;
        assert_eq!(changes.projects.len(), 2);

        let guard = CountingGuard::answering(false);
        let report = Indexer::sync_changes(&read, &both, &changes, &store, &guard)
            .await
            .unwrap();
        assert!(report.abandoned);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(guard.asked(), 1);
        let after = held(&store);
        assert!(
            before.is_subset(&after) && after.len() > before.len(),
            "the superseded version's points stay beside the new one's: {before:?} {after:?}"
        );
        assert!(
            !item_text(&store, agy).contains("after the refusal"),
            "no later project is visited"
        );
    }

    #[tokio::test]
    async fn after_sync_changes_a_full_sync_rebuilds_nothing() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let p = ids::PROJECT_HTUI;
        let both = scope(vec![p, ids::PROJECT_AGY]);
        write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\none").await;
        Indexer::sync(&read, &both, &store, &Unguarded)
            .await
            .unwrap();
        let since = clock(&read).await;

        mint_htui_item(&read, "Minted after the reconcile").await;
        let item = item_with_documents(&read).await;
        let old = read.documents(item.id).await.unwrap().remove(0);
        new_version_of(&read, item.id, &old.kind, "## Verdict\nnewer").await;
        let fix = read.item(ids::HTUI_FIX_1).await.unwrap().unwrap();
        edit_body(&read, fix.id, "an edited closed item").await;
        let agy = read
            .items(&scope(vec![ids::PROJECT_AGY]), &ItemFilter::default())
            .await
            .unwrap()[0]
            .clone();
        let to = Status::ALL
            .iter()
            .copied()
            .find(|&to| to != agy.status && htui_core::store::legal_move(agy.status, to).is_ok())
            .expect("the agy item can move");
        assert!(read.transition(agy.id, agy.status, to).await.unwrap());
        let row = read.requirement(ids::REQ_STO_1).await.unwrap().unwrap();
        read.withdraw_requirement(
            row.id,
            row.version,
            ids::HTUI_FEAT_3,
            ids::USER,
            Some(ids::BOX),
        )
        .await
        .unwrap();
        write_owner_document(&read, p, GOALS_KIND, "Goals", "## A\ntwo\n## B\nthree").await;

        let changes = changes_since(&read, &both.project_ids, since).await;
        let report = Indexer::sync_changes(&read, &both, &changes, &store, &Unguarded)
            .await
            .unwrap();
        assert!(report.items_rebuilt >= 4, "{report:?}");
        assert_eq!(report.requirements_rebuilt, 1);

        let full = Indexer::sync(&read, &both, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(full.items_rebuilt, 0, "{full:?}");
        assert_eq!(full.requirements_rebuilt, 0);
        assert_eq!(full.points_upserted, 0);
        assert_eq!(full.points_deleted, 0);
    }

    // MOD-112 M3 D4, D6, D7, D10: notes and transcripts.

    fn of_type(store: &MemVectorStore, point_type: PointType) -> Vec<ConceptPoint> {
        store
            .points()
            .into_iter()
            .filter(|p| p.point_type() == point_type)
            .collect()
    }

    fn of_step(store: &MemVectorStore, step: StepId) -> Vec<ConceptPoint> {
        store
            .points()
            .into_iter()
            .filter(|p| p.subject.owner() == Owner::Step(step))
            .collect()
    }

    fn seqs(points: &[ConceptPoint]) -> BTreeSet<i32> {
        points.iter().filter_map(|p| p.subject.seq()).collect()
    }

    fn ids_of(points: &[ConceptPoint]) -> BTreeSet<Uuid> {
        points.iter().map(ConceptPoint::id).collect()
    }

    async fn add_note(read: &MemStore, item: ItemId, body: &str) -> Note {
        read.add_note(NewNote {
            id: NoteId::new(),
            item_id: item,
            body: body.into(),
            created_by: ids::USER,
            box_id: Some(ids::BOX),
            via_step_id: None,
            created_at: Utc::now(),
        })
        .await
        .unwrap()
    }

    fn text_event(step: StepId, seq: i32, turn: i32, text: &str) -> SessionEvent {
        SessionEvent {
            run_step_id: step,
            seq,
            turn,
            kind: EventKind::AssistantText,
            role: EventRole::Agent,
            tool_call_id: None,
            payload: serde_json::json!({ "text": text }),
            raw: None,
            at: Utc::now(),
        }
    }

    fn plan_event(step: StepId, seq: i32, turn: i32, content: &str) -> SessionEvent {
        SessionEvent {
            kind: EventKind::Plan,
            payload: serde_json::json!({
                "entries": [{ "content": content, "status": "pending", "priority": "high" }],
            }),
            ..text_event(step, seq, turn, "")
        }
    }

    async fn append(read: &MemStore, events: &[SessionEvent]) {
        assert_eq!(
            read.append_events(StepFence::Unleased, events)
                .await
                .unwrap(),
            events.len()
        );
    }

    /// A rule-matching Anthropic key, built so no scanner meets it whole in the source.
    fn credential() -> String {
        format!("sk-ant-api03-{}", "x".repeat(32))
    }

    #[test]
    fn indexable_cuts_trims_and_refuses_blank_or_credential_text() {
        assert_eq!(indexable("  some text \n").as_deref(), Some("some text"));
        assert_eq!(indexable(" \n\t "), None);
        assert_eq!(indexable(&format!("token {} here", credential())), None);
        let long = "é".repeat(INDEXED_TEXT_BYTES); // two bytes each
        let cut = indexable(&long).unwrap();
        assert_eq!(cut.len(), INDEXED_TEXT_BYTES, "cut on a char boundary");
        // M3 R1 L2: a cut inside a token run is checked over the whole run, so a credential
        // across the cut leaves the text out (D7), as one inside it does.
        let tail = format!(
            "{} {}",
            "a ".repeat(INDEXED_TEXT_BYTES / 2 - 4),
            credential()
        );
        assert_eq!(indexable(&tail), None);
        // A run with no credential across the cut backs off to its start.
        let run = format!(
            "{} {}",
            "a ".repeat(INDEXED_TEXT_BYTES / 2 - 4),
            "x".repeat(64)
        );
        let cut = indexable(&run).unwrap();
        assert!(!cut.contains('x'), "{}", &cut[cut.len() - 20..]);
    }

    /// A JWT longer than any fixed back-off: its first two segments are unbounded.
    fn long_jwt() -> String {
        format!(
            "eyJ{}.eyJ{}.{}",
            "Q7".repeat(165),
            "Q7".repeat(165),
            "Q7".repeat(15)
        )
    }

    /// M3 R1 L2: a person's note with a JWT longer than 256 bytes across the 8 KiB index cut,
    /// wherever the cut lands in it, indexes no fragment of it: the whole run is checked, the
    /// JWT matches, and the note is left out (D7).
    #[test]
    fn a_long_jwt_across_the_index_cut_leaves_the_note_out() {
        let jwt = long_jwt();
        for into in (1..jwt.len()).step_by(37) {
            let lead = INDEXED_TEXT_BYTES - into;
            let body = format!("{} {jwt} tail", "w".repeat(lead - 1));
            assert_eq!(body.find("eyJ"), Some(lead), "{into}");
            let note = Note {
                id: NoteId::new(),
                item_id: ids::HTUI_FEAT_1,
                body,
                created_by: ids::USER,
                box_id: None,
                via_step_id: None,
                created_at: Utc::now(),
            };
            let points = note_points("FEAT-1", ids::PROJECT_HTUI, &note);
            assert!(points.is_empty(), "{into} bytes in: {points:?}");
        }
    }

    /// M3 R1 L3: a plan is cut to its one section's characters out of a token run, and the
    /// section it keeps passes the credential check.
    #[test]
    fn a_plan_is_cut_out_of_a_token_run() {
        let step = StepTranscript {
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_FEAT_1,
            run_id: ids::RUN_1,
            step_id: StepId::new(),
            phase: "plan".into(),
            head: 0,
            events: Vec::new(),
        };
        // `[pending] ` and 397 words are 1995 characters: the cut lands 5 into the run.
        let content = format!("{}{} end", "word ".repeat(397), "x".repeat(600));
        let points = transcript_points("FEAT-1", &step, &plan_event(step.step_id, 0, 0, &content));
        assert_eq!(points.len(), 1, "{points:?}");
        assert!(points[0].text.ends_with("word"), "{}", points[0].text);
        assert!(!points[0].text.contains('x'));
    }

    #[tokio::test]
    async fn the_first_sync_indexes_notes_and_item_run_transcripts() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let chat = ChatRunSpec::mint(
            ids::PROJECT_HTUI,
            ids::BOX,
            ids::USER,
            Some(ids::AGENT_CLAUDE),
            Some("sonnet".to_owned()),
        );
        read.start_chat_run(&chat).await.unwrap();
        append(
            &read,
            &[text_event(
                chat.step_id,
                0,
                0,
                "a free chat about the store",
            )],
        )
        .await;

        let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_upserted, store.points().len());
        let feat = read.item(ids::HTUI_FEAT_1).await.unwrap().unwrap();
        let notes = of_type(&store, PointType::Note);
        assert_eq!(notes.len(), 2, "{notes:?}");
        for point in &notes {
            assert_eq!(point.key, feat.key);
            assert_eq!(point.project_id, ids::PROJECT_HTUI);
            assert!(matches!(
                point.subject,
                Subject::Note { item, by_step: None, chunk: 0, .. } if item == feat.id
            ));
        }
        assert_eq!(
            ids_of(&notes),
            BTreeSet::from([note_point_id(ids::NOTE_1, 0), note_point_id(ids::NOTE_2, 0)])
        );
        let plan = of_step(&store, ids::STEP_PLAN);
        assert_eq!(seqs(&plan), BTreeSet::from([0, 1, 5]), "{plan:?}");
        assert!(plan.iter().all(|p| p.key == feat.key));
        assert!(plan.iter().all(|p| p.point_type() == PointType::Transcript));
        assert!(
            of_step(&store, chat.step_id).is_empty(),
            "a free chat is never indexed"
        );
        assert_eq!(
            of_type(&store, PointType::Transcript).len(),
            plan.len(),
            "STEP_PLAN is the demo's one step with events"
        );
    }

    #[tokio::test]
    async fn a_second_sync_writes_no_note_or_transcript_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert!(!of_type(&store, PointType::Note).is_empty());
        assert!(!of_type(&store, PointType::Transcript).is_empty());
        let before = store.points();
        let upserted = store.upserted();
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert_eq!(report.points_upserted, 0, "{report:?}");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.upserted(), upserted);
        assert_eq!(guard.asked(), 0);
        assert_eq!(store.points(), before);
    }

    #[tokio::test]
    async fn a_long_note_is_cut_to_8_kib_and_chunked() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let line = "A long note line about the vector index and its chunking.\n";
        let body = line.repeat(20 * 1024 / line.len() + 1);
        assert!(body.len() > 20 * 1024);
        let note = add_note(&read, ids::HTUI_FEAT_1, &body).await;
        Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
            .await
            .unwrap();
        let points: Vec<_> = of_type(&store, PointType::Note)
            .into_iter()
            .filter(|p| p.subject.owner() == Owner::Note(note.id))
            .collect();
        let n = u32::try_from(points.len()).unwrap();
        assert!(n >= 4, "8 KiB in 2000-character chunks: {n}");
        assert_eq!(
            ids_of(&points),
            (0..n).map(|c| note_point_id(note.id, c)).collect()
        );
        assert!(
            points
                .iter()
                .all(|p| p.text.chars().count() <= MAX_CHUNK_CHARS)
        );
        let total: usize = points.iter().map(|p| p.text.len()).sum();
        assert!(total <= INDEXED_TEXT_BYTES, "{total}");
        let key = ids_key(&read).await;
        assert!(points.iter().all(|p| !p.text.starts_with(&key)));
    }

    /// The key of `FEAT-1`, which no note or transcript text is prefixed with (D4).
    async fn ids_key(read: &MemStore) -> String {
        read.item(ids::HTUI_FEAT_1).await.unwrap().unwrap().key
    }

    #[tokio::test]
    async fn a_note_with_a_credential_is_left_out() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let secret = add_note(
            &read,
            ids::HTUI_FEAT_1,
            &format!("pasted by a person: {}", credential()),
        )
        .await;
        let report = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
            .await
            .unwrap();
        let notes = of_type(&store, PointType::Note);
        assert!(
            notes
                .iter()
                .all(|p| p.subject.owner() != Owner::Note(secret.id))
        );
        assert!(store.points().iter().all(|p| !p.text.contains("sk-ant")));
        assert_eq!(
            ids_of(&notes),
            BTreeSet::from([note_point_id(ids::NOTE_1, 0), note_point_id(ids::NOTE_2, 0)]),
            "the other notes are indexed"
        );
        assert_eq!(report.points_upserted, store.points().len());
        let again = Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(
            again.points_upserted, 0,
            "a left-out note stays out quietly"
        );
    }

    #[tokio::test]
    async fn a_turns_newest_plan_replaces_its_plan_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        append(
            &read,
            &[plan_event(ids::STEP_PLAN, 8, 0, "Ship the indexer")],
        )
        .await;
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert_eq!(report.points_upserted, 1, "{report:?}");
        assert_eq!(report.points_deleted, 0, "nothing stale");
        assert_eq!(guard.asked(), 0);
        let plans: Vec<_> = of_step(&store, ids::STEP_PLAN)
            .into_iter()
            .filter(|p| {
                matches!(
                    p.subject,
                    Subject::Transcript {
                        kind: EventKind::Plan,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(plans.len(), 1, "{plans:?}");
        assert_eq!(plans[0].id(), plan_point_id(ids::STEP_PLAN, 0));
        assert_eq!(plans[0].subject.seq(), Some(8));
        assert!(plans[0].text.contains("Ship the indexer"));
        assert_eq!(
            seqs(&of_step(&store, ids::STEP_PLAN)),
            BTreeSet::from([0, 1, 8])
        );
        let again = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!((again.points_upserted, again.points_deleted), (0, 0));
    }

    #[tokio::test]
    async fn points_of_a_gone_note_or_step_are_deleted_after_confirmation() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let ghost_note = Note {
            id: NoteId::new(),
            item_id: ids::HTUI_FEAT_1,
            body: "a note deleted since".into(),
            created_by: ids::USER,
            box_id: None,
            via_step_id: None,
            created_at: Utc::now(),
        };
        store
            .upsert(note_points("FEAT-1", ids::PROJECT_HTUI, &ghost_note))
            .await
            .unwrap();
        let ghost_step = StepTranscript {
            project_id: ids::PROJECT_HTUI,
            item_id: ids::HTUI_FEAT_1,
            run_id: ids::RUN_1,
            step_id: StepId::new(),
            phase: "plan".into(),
            head: 0,
            events: Vec::new(),
        };
        store
            .upsert(transcript_points(
                "FEAT-1",
                &ghost_step,
                &text_event(ghost_step.step_id, 0, 0, "a step gone since"),
            ))
            .await
            .unwrap();
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert_eq!(report.points_deleted, 2, "{report:?}");
        assert_eq!(guard.asked(), 2, "once per loop, each with a batch");
        assert!(
            store
                .points()
                .iter()
                .all(|p| p.subject.owner() != Owner::Note(ghost_note.id)
                    && p.subject.owner() != Owner::Step(ghost_step.step_id))
        );
    }

    #[tokio::test]
    async fn a_note_created_after_the_listing_keeps_its_points() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.points();
        assert!(
            before
                .iter()
                .any(|p| p.subject.owner() == Owner::Note(ids::NOTE_1))
        );
        let late = Unlisted {
            note: Some(ids::NOTE_1),
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
        assert_eq!(guard.asked(), 0, "the re-listing kept its points");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.points(), before);
    }

    /// M3 R1 L6: a step the transcript listing missed (created after it) keeps its points, since
    /// the heads re-read lists it; the guard is never asked, nothing else being due to go.
    #[tokio::test]
    async fn a_step_created_after_the_listing_keeps_its_points() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.points();
        assert!(
            before
                .iter()
                .any(|p| p.subject.owner() == Owner::Step(ids::STEP_PLAN))
        );
        let late = Unlisted {
            step: Some(ids::STEP_PLAN),
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&late, &s, &store, &guard).await.unwrap();
        assert_eq!(guard.asked(), 0, "the heads re-read kept its points");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.points(), before);
    }

    /// The points of a step of `project` that the store does not have, planted as if it were
    /// deleted since the last sync; its ID.
    async fn plant_ghost_step(store: &MemVectorStore, project: ProjectId) -> StepId {
        let ghost = StepTranscript {
            project_id: project,
            item_id: ItemId::new(),
            run_id: ids::RUN_1,
            step_id: StepId::new(),
            phase: "plan".into(),
            head: 0,
            events: Vec::new(),
        };
        let points = transcript_points(
            "GHOST-1",
            &ghost,
            &text_event(ghost.step_id, 0, 0, "a step gone since"),
        );
        assert_eq!(points.len(), 1);
        store.upsert(points).await.unwrap();
        ghost.step_id
    }

    /// M3 R1 L6: a guard refusal in the transcripts loop abandons the pass there: neither that
    /// project's step orphans nor a later project's are deleted.
    #[tokio::test]
    async fn a_refused_guard_in_the_transcripts_loop_deletes_no_transcript() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let ghosts = [
            plant_ghost_step(&store, ids::PROJECT_HTUI).await,
            plant_ghost_step(&store, ids::PROJECT_AGY).await,
        ];
        let before = store.points();

        let guard = CountingGuard::answering(false);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert!(report.abandoned);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(
            guard.asked(),
            1,
            "asked once, by the first project's transcripts"
        );
        assert_eq!(store.points(), before);
        for ghost in ghosts {
            assert!(
                store
                    .points()
                    .iter()
                    .any(|p| p.subject.owner() == Owner::Step(ghost))
            );
        }
    }

    /// M3 R1 L6: rows really deleted from the store (the project with its items, notes and
    /// runs; the store deletes no single item) lose their item, note and transcript points at the
    /// next reconcile, once the re-listings confirm them gone.
    #[tokio::test]
    async fn deleted_rows_lose_their_note_and_transcript_points_at_the_next_reconcile() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let held = |point_type| {
            store
                .points()
                .iter()
                .filter(|p| p.point_type() == point_type)
                .count()
        };
        assert!(held(PointType::Note) > 0 && held(PointType::Transcript) > 0);
        read.delete_project(ids::PROJECT_HTUI).await.unwrap();

        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert!(!report.abandoned);
        assert_eq!(held(PointType::Note), 0, "the notes' points went");
        assert_eq!(held(PointType::Transcript), 0, "and the transcripts'");
        assert_eq!(held(PointType::Item), 0);
        assert_eq!(guard.asked(), 2, "one batch per loop");
    }

    #[tokio::test]
    async fn sync_changes_indexes_a_new_note_through_its_item() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let since = clock(&read).await;
        let note = add_note(
            &read,
            ids::HTUI_FEAT_1,
            "An incremental note about chunking.",
        )
        .await;
        let changes = changes_since(&read, &s.project_ids, since).await;
        assert_eq!(
            changes.projects[&ids::PROJECT_HTUI].noted_items,
            BTreeSet::from([ids::HTUI_FEAT_1])
        );
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
            .await
            .unwrap();
        assert_eq!(report.points_upserted, 1, "the new note alone: {report:?}");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(guard.asked(), 0);
        let point = store
            .points()
            .into_iter()
            .find(|p| p.subject.owner() == Owner::Note(note.id))
            .expect("the new note is indexed");
        assert_eq!(point.key, ids_key(&read).await);
        assert_eq!(point.text, "An incremental note about chunking.");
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

    #[tokio::test]
    async fn sync_changes_indexes_new_events_without_reading_the_index() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = ids_of(&store.points());
        let heads = read.index_transcript_heads(&s.project_ids).await.unwrap();
        append(
            &read,
            &[
                text_event(ids::STEP_PLAN, 8, 0, "New agent text about the cursor."),
                plan_event(ids::STEP_PLAN, 9, 0, "First newer plan"),
                plan_event(ids::STEP_PLAN, 10, 0, "Second newer plan"),
            ],
        )
        .await;
        let changes =
            transcripts_since(&read, &s.project_ids, &heads, IndexChanges::default()).await;
        assert!(changes.has_work());

        let counting = Counting::over(&store);
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync_changes(&read, &s, &changes, &counting, &guard)
            .await
            .unwrap();
        assert_eq!(
            counting.reads(),
            0,
            "a transcript-only change reads no index"
        );
        assert_eq!(guard.asked(), 0);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(
            report.points_upserted, 2,
            "the text and the turn's newest plan: {report:?}"
        );
        let after = of_step(&store, ids::STEP_PLAN);
        assert_eq!(seqs(&after), BTreeSet::from([0, 1, 8, 10]));
        assert!(
            before.is_subset(&ids_of(&store.points())),
            "nothing is deleted"
        );
        let plan = after
            .iter()
            .find(|p| p.id() == plan_point_id(ids::STEP_PLAN, 0))
            .unwrap();
        assert!(plan.text.contains("Second newer plan"));
    }

    #[tokio::test]
    async fn sync_changes_reads_rows_without_transcript_points() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let since = clock(&read).await;
        edit_body(&read, ids::HTUI_FEAT_1, "an edit read through indexed_of").await;
        let changes = changes_since(&read, &s.project_ids, since).await;

        let counting = Counting::over(&store);
        let report = Indexer::sync_changes(&read, &s, &changes, &counting, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.items_rebuilt, 1);
        assert_eq!(counting.indexed.load(Ordering::SeqCst), 0);
        assert_eq!(
            *counting.indexed_of.lock().unwrap(),
            vec![BTreeSet::from([
                "item",
                "document",
                "requirement",
                "note",
                "memory"
            ])]
        );
    }

    #[tokio::test]
    async fn after_sync_changes_a_full_sync_writes_no_note_or_transcript_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let both = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        Indexer::sync(&read, &both, &store, &Unguarded)
            .await
            .unwrap();
        let since = clock(&read).await;
        let heads = read
            .index_transcript_heads(&both.project_ids)
            .await
            .unwrap();
        add_note(&read, ids::HTUI_FEAT_1, "A note between two reconciles.").await;
        append(
            &read,
            &[
                text_event(ids::STEP_PLAN, 8, 0, "Text between two reconciles."),
                plan_event(ids::STEP_PLAN, 9, 0, "A newer plan"),
                text_event(ids::STEP_PLAN, 10, 1, "A new turn's text."),
                plan_event(ids::STEP_PLAN, 11, 1, "The new turn's plan"),
            ],
        )
        .await;
        let changes = transcripts_since(
            &read,
            &both.project_ids,
            &heads,
            changes_since(&read, &both.project_ids, since).await,
        )
        .await;
        let report = Indexer::sync_changes(&read, &both, &changes, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_upserted, 5, "{report:?}");

        let full = Indexer::sync(&read, &both, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(full.points_upserted, 0, "{full:?}");
        assert_eq!(full.points_deleted, 0);
    }

    // MOD-167 M1 T3: memory entries, one point each, active ones only.

    fn new_memory(kind: MemoryKind, subject: &str, body: &str) -> NewMemoryEntry {
        let scrubber = MinimalScrubber::new(Vec::<String>::new());
        NewMemoryEntry {
            id: MemoryEntryId::new(),
            kind,
            subject: MemorySubject::new(subject, &scrubber).expect("a plain subject"),
            body: MemoryBody::new(body, &scrubber).expect("a plain body"),
            created_by: ids::USER,
            box_id: None,
        }
    }

    async fn add_memory(
        read: &MemStore,
        project: ProjectId,
        kind: MemoryKind,
        subject: &str,
        body: &str,
    ) -> MemoryEntry {
        read.create_memory_entry(project, new_memory(kind, subject, body))
            .await
            .expect("the store takes the entry")
    }

    async fn retire_memory(read: &MemStore, entry: &MemoryEntry) {
        read.retire_memory_entry(entry.id, entry.version, ids::USER, None)
            .await
            .expect("the entry is live");
    }

    async fn amend_memory_body(read: &MemStore, entry: &MemoryEntry, body: &str) -> MemoryEntry {
        let scrubber = MinimalScrubber::new(Vec::<String>::new());
        let patch = MemoryPatch {
            body: Some(MemoryBody::new(body, &scrubber).expect("a plain body")),
            author_id: ids::USER,
            ..MemoryPatch::default()
        };
        match read
            .amend_memory_entry(entry.id, entry.version, patch)
            .await
            .expect("the entry is live")
        {
            MemoryUpdate::Updated(head) => head,
            MemoryUpdate::Diverged { .. } => panic!("the version is the entry's"),
        }
    }

    fn memory_of(store: &MemVectorStore, id: MemoryEntryId) -> Vec<ConceptPoint> {
        store
            .points()
            .into_iter()
            .filter(|p| p.subject.owner() == Owner::Memory(id))
            .collect()
    }

    fn memory_owners(store: &MemVectorStore) -> BTreeSet<MemoryEntryId> {
        of_type(store, PointType::Memory)
            .iter()
            .filter_map(|p| p.subject.owner().memory())
            .collect()
    }

    /// The one point of `entry`, whose `scope` and `key` the test names.
    fn memory_point_of(store: &MemVectorStore, entry: &MemoryEntry) -> ConceptPoint {
        let [point]: [ConceptPoint; 1] = memory_of(store, entry.id)
            .try_into()
            .expect("one point per entry");
        point
    }

    /// S2, S3: an active entry of each project is one point under its own ID, its project and the
    /// project's slug; an entry of a workspace's scope row says so and is filed under `@platform`.
    #[tokio::test]
    async fn the_first_sync_indexes_each_active_entry_once_under_its_project() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let gotcha = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "Build cache",
            "Clear target/ when the sqlx offline data goes stale.",
        )
        .await;
        let fact = add_memory(
            &read,
            ids::PROJECT_AGY,
            MemoryKind::Fact,
            "Agy hosts",
            "agy runs on the build box.",
        )
        .await;
        let decision = add_memory(
            &read,
            ids::PROJECT_SCOPE_PLATFORM,
            MemoryKind::Decision,
            "Error crates",
            "Library crates use thiserror; binaries use anyhow.",
        )
        .await;
        let wide =
            workspace_search_scope(&read, &scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY])).await;
        assert!(wide.project_ids.contains(&ids::PROJECT_SCOPE_PLATFORM));

        let report = Indexer::sync(&read, &wide, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_upserted, store.points().len());
        assert_eq!(of_type(&store, PointType::Memory).len(), 3);
        for (entry, scope) in [
            (&gotcha, MemoryScope::Project),
            (&fact, MemoryScope::Project),
            (&decision, MemoryScope::Workspace),
        ] {
            let slug = read.project(entry.project_id).await.unwrap().unwrap().slug;
            let point = memory_point_of(&store, entry);
            assert_eq!(point.id(), memory_point_id(entry.id));
            assert_eq!(point.key, slug);
            assert_eq!(point.project_id, entry.project_id);
            assert_eq!(point.updated_at, entry.updated_at);
            assert_eq!(
                point.text,
                format!("{}\n\n{}", entry.subject, entry.body),
                "S2: the subject, a blank line, the body"
            );
            assert_eq!(
                point.subject,
                Subject::Memory {
                    id: entry.id,
                    kind: entry.kind,
                    scope,
                    version: entry.version,
                    source: MemorySource::Person,
                    trusted: false,
                    subject: entry.subject.clone(),
                    body: entry.body.clone(),
                }
            );
        }
        assert_eq!(memory_point_of(&store, &decision).key, "@platform");
    }

    /// MOD-167 M1 F1 R1: the point carries the entry's source and its trust mark, whoever wrote
    /// it; a run's entry says `run`, and a person marking it trusted moves both.
    #[tokio::test]
    async fn a_memory_point_carries_the_entrys_source_and_trust() {
        let read = MemStore::demo();
        let owner = read.project(ids::PROJECT_HTUI).await.unwrap().unwrap();
        let entry = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Trust",
            "Plain.",
        )
        .await;
        let marks = |entry: &MemoryEntry| match memory_point(&owner, entry).unwrap().subject {
            Subject::Memory {
                source, trusted, ..
            } => (source, trusted),
            other => panic!("not a memory subject: {other:?}"),
        };
        assert_eq!(marks(&entry), (MemorySource::Person, false));
        let run_written = MemoryEntry {
            source: MemorySource::Run,
            ..entry.clone()
        };
        assert_eq!(marks(&run_written), (MemorySource::Run, false));
        let trusted = MemoryEntry {
            freshness: MemoryFreshness {
                trusted: true,
                ..entry.freshness.clone()
            },
            ..run_written
        };
        assert_eq!(marks(&trusted), (MemorySource::Run, true));
    }

    /// MOD-167 M1 F1 R1: a trust change is a store write that moves `version`, so the version-only
    /// in-step test is enough: the next sync rebuilds the point with the new mark, and only it.
    #[tokio::test]
    async fn marking_an_entry_trusted_rebuilds_its_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let entry = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Trust",
            "Plain.",
        )
        .await;
        let steady = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let steady_before = memory_point_of(&store, &steady);
        assert!(matches!(
            memory_point_of(&store, &entry).subject,
            Subject::Memory { trusted: false, .. }
        ));

        let MemoryUpdate::Updated(head) = read
            .set_memory_trusted(entry.id, entry.version, true, ids::USER, None)
            .await
            .expect("the entry is live")
        else {
            panic!("the version is the entry's");
        };
        assert!(head.freshness.trusted);
        assert!(
            head.version > entry.version,
            "a trust change moves the version the indexer compares"
        );
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.points_upserted, 1, "{report:?}");
        assert_eq!(report.points_deleted, 0);
        assert!(matches!(
            memory_point_of(&store, &entry).subject,
            Subject::Memory { trusted: true, version, .. } if version == head.version
        ));
        assert_eq!(memory_point_of(&store, &steady), steady_before);
    }

    /// S5: only an active entry is indexed; a suspect, a retired and a superseded one are not,
    /// and the entry that replaced the superseded one is.
    #[tokio::test]
    async fn suspect_retired_and_superseded_entries_get_no_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let live = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Live",
            "In force.",
        )
        .await;
        let suspect = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Doubted",
            "A pin moved.",
        )
        .await;
        let retired = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Retired",
            "A person retired it.",
        )
        .await;
        let old = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Replaced",
            "The old text.",
        )
        .await;
        read.flag_memory_suspect(
            suspect.id,
            suspect.version,
            SuspectReason::Pin,
            None,
            Utc::now(),
        )
        .await
        .expect("an active entry can be flagged");
        retire_memory(&read, &retired).await;
        let MemorySupersede::Superseded { new, .. } = read
            .supersede_memory_entry(
                old.id,
                old.version,
                new_memory(MemoryKind::Fact, "Replaced", "The new text."),
            )
            .await
            .expect("the old entry is live")
        else {
            panic!("the version is the entry's");
        };

        Indexer::sync(&read, &scope(vec![ids::PROJECT_HTUI]), &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(memory_owners(&store), BTreeSet::from([live.id, new.id]));
    }

    #[tokio::test]
    async fn a_second_sync_writes_no_memory_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.points();
        assert_eq!(memory_owners(&store).len(), 2);

        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert_eq!(report.points_upserted, 0, "{report:?}");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(guard.asked(), 0);
        assert_eq!(store.points(), before);
    }

    /// S6: an amended entry is rebuilt alone, under the same ID with the new version.
    #[tokio::test]
    async fn an_amended_entry_is_rebuilt_alone_under_the_same_id() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let amended = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        let steady = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let steady_before = memory_point_of(&store, &steady);

        let head = amend_memory_body(&read, &amended, "A body about quokkas.").await;
        assert_eq!(head.version, amended.version + 1);
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert_eq!(report.points_upserted, 1, "{report:?}");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(
            guard.asked(),
            0,
            "a rebuild under the same ID deletes nothing"
        );

        let point = memory_point_of(&store, &amended);
        assert_eq!(point.id(), memory_point_id(amended.id));
        assert_eq!(point.text, "One\n\nA body about quokkas.");
        assert!(matches!(
            point.subject,
            Subject::Memory { version, ref body, .. }
                if version == head.version && body == "A body about quokkas."
        ));
        assert_eq!(memory_point_of(&store, &steady), steady_before);
    }

    /// S6: a retire moves the entry out of the active listing, so its point is an orphan the
    /// re-listing confirms gone.
    #[tokio::test]
    async fn retiring_an_entry_removes_its_point_at_the_next_sync() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let gone = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        let kept = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(memory_owners(&store), BTreeSet::from([gone.id, kept.id]));

        retire_memory(&read, &gone).await;
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert_eq!(report.points_deleted, 1, "{report:?}");
        assert_eq!(report.points_upserted, 0);
        assert_eq!(guard.asked(), 1);
        assert_eq!(memory_owners(&store), BTreeSet::from([kept.id]));
    }

    /// S6: a project deleted from the store takes its entries with it, and the reconcile removes
    /// their points; another project's stay.
    #[tokio::test]
    async fn a_deleted_projects_entries_lose_their_points_at_the_reconcile() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        let doomed = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        let kept = add_memory(&read, ids::PROJECT_AGY, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(memory_owners(&store), BTreeSet::from([doomed.id, kept.id]));

        read.delete_project(ids::PROJECT_HTUI).await.unwrap();
        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert!(!report.abandoned);
        assert_eq!(memory_owners(&store), BTreeSet::from([kept.id]));
    }

    // MOD-167 M2 T4: the near-duplicate check, after the rows.

    /// The `(entry, version)` pairs among `entries` that `read` holds a check for, in the
    /// collection of `s`, made with `embedder` (plan S2, S6, S7).
    async fn checks_of(
        read: &MemStore,
        s: &Scope,
        embedder: &crate::embed::EmbedderIdentity,
        entries: &[MemoryEntryId],
    ) -> BTreeSet<(MemoryEntryId, i32)> {
        read.memory_neighbour_checks(
            &IndexedCollection::Workspace(s.workspace_id),
            &serde_json::to_value(embedder).unwrap(),
            entries,
        )
        .await
        .unwrap()
    }

    /// S4, S6, S7: the first sync records one check per active entry of the scope at its version,
    /// keyed by the workspace's collection and the vector store's embedder. Each lists at most
    /// [`MEMORY_NEIGHBOURS`] neighbours, never itself, and a scope-row entry is among a project
    /// entry's.
    #[tokio::test]
    async fn the_first_sync_records_one_neighbour_check_per_active_entry() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let asked = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "Build cache",
            "Clear target when the sqlx offline data goes stale.",
        )
        .await;
        let twin = add_memory(
            &read,
            ids::PROJECT_SCOPE_PLATFORM,
            MemoryKind::Decision,
            "Build cache reset",
            "Clear target when the sqlx offline data goes stale on any box.",
        )
        .await;
        let mut all = vec![asked.clone(), twin.clone()];
        for (project, subject, body) in [
            (
                ids::PROJECT_HTUI,
                "Error crates",
                "Library crates use thiserror.",
            ),
            (
                ids::PROJECT_HTUI,
                "Test runner",
                "Run nextest for the gate.",
            ),
            (ids::PROJECT_AGY, "Agy hosts", "agy runs elsewhere."),
            (ids::PROJECT_AGY, "Pane keys", "Every key is configurable."),
            (
                ids::PROJECT_AGY,
                "Postgres port",
                "The test database listens on 5440.",
            ),
        ] {
            all.push(add_memory(&read, project, MemoryKind::Fact, subject, body).await);
        }
        let wide =
            workspace_search_scope(&read, &scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY])).await;
        assert!(wide.project_ids.contains(&ids::PROJECT_SCOPE_PLATFORM));

        Indexer::sync(&read, &wide, &store, &Unguarded)
            .await
            .unwrap();
        let identity = MemVectorStore::embedder_identity();
        let every: Vec<MemoryEntryId> = all.iter().map(|entry| entry.id).collect();
        assert_eq!(
            checks_of(&read, &wide, &identity, &every).await,
            all.iter().map(|entry| (entry.id, entry.version)).collect()
        );
        // The key is the workspace's collection and the store's embedder, nothing else.
        let other = crate::embed::EmbedderIdentity::hash(384);
        assert!(checks_of(&read, &wide, &other, &every).await.is_empty());
        assert!(
            read.memory_neighbour_checks(
                &IndexedCollection::Global,
                &serde_json::to_value(&identity).unwrap(),
                &every,
            )
            .await
            .unwrap()
            .is_empty()
        );
        for entry in &all {
            let rows = read
                .memory_neighbours(entry.id)
                .await
                .unwrap()
                .expect("a checked entry");
            assert_eq!(
                rows.len(),
                usize::try_from(MEMORY_NEIGHBOURS).unwrap(),
                "{rows:?}"
            );
            assert!(rows.iter().all(|row| row.entry != entry.id), "never itself");
        }
        let rows = read.memory_neighbours(asked.id).await.unwrap().unwrap();
        assert!(
            rows.iter().any(|row| row.entry == twin.id),
            "the scope row's entry is a neighbour: {rows:?}"
        );
    }

    /// S4: a check once made for `(entry, version)` is not made again: a second sync makes no
    /// neighbour query and leaves the rows as they were.
    #[tokio::test]
    async fn a_second_sync_makes_no_neighbour_query() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
        let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = (
            read.memory_neighbours(one.id).await.unwrap(),
            read.memory_neighbours(two.id).await.unwrap(),
        );
        assert!(before.0.is_some() && before.1.is_some());

        let counting = Counting::over(&store);
        let report = Indexer::sync(&read, &s, &counting, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_upserted, 0, "{report:?}");
        assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 0);
        assert_eq!(
            before,
            (
                read.memory_neighbours(one.id).await.unwrap(),
                read.memory_neighbours(two.id).await.unwrap(),
            )
        );
    }

    /// S2, S4: an amended entry is checked again at its new version, alone, and the old
    /// version's check stays.
    #[tokio::test]
    async fn an_amended_entry_is_checked_again_and_the_old_versions_check_stays() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let amended = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        let steady = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let head = amend_memory_body(&read, &amended, "An amended body.").await;
        assert!(head.version > amended.version);

        let counting = Counting::over(&store);
        Indexer::sync(&read, &s, &counting, &Unguarded)
            .await
            .unwrap();
        assert_eq!(
            counting.neighbour_queries.load(Ordering::SeqCst),
            1,
            "the amended entry alone"
        );
        assert_eq!(
            checks_of(
                &read,
                &s,
                &MemVectorStore::embedder_identity(),
                &[amended.id, steady.id]
            )
            .await,
            BTreeSet::from([
                (amended.id, amended.version),
                (amended.id, head.version),
                (steady.id, steady.version),
            ])
        );
    }

    /// S4: a suspect, a retired and a superseded entry, and one whose text a credential rule
    /// refuses (no point is built), are not checked; the live entry and the superseding one are.
    #[tokio::test]
    async fn an_entry_without_a_point_is_not_checked() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let live = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Live",
            "In force.",
        )
        .await;
        let suspect = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Doubted",
            "A pin moved.",
        )
        .await;
        let retired = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Retired",
            "A person retired it.",
        )
        .await;
        let old = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Replaced",
            "The old text.",
        )
        .await;
        let leaked = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "Leaked",
            "Looks plain when it is written.",
        )
        .await;
        read.flag_memory_suspect(
            suspect.id,
            suspect.version,
            SuspectReason::Pin,
            None,
            Utc::now(),
        )
        .await
        .expect("an active entry can be flagged");
        retire_memory(&read, &retired).await;
        let MemorySupersede::Superseded { new, .. } = read
            .supersede_memory_entry(
                old.id,
                old.version,
                new_memory(MemoryKind::Fact, "Replaced", "The new text."),
            )
            .await
            .expect("the old entry is live")
        else {
            panic!("the version is the entry's");
        };

        // A rule added since refuses the leaked entry's text, so no point is built for it.
        let refusing = Unlisted {
            memory_tainted: Some((leaked.id, 0)),
            ..Unlisted::over(&read)
        };
        Indexer::sync(&refusing, &s, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(memory_owners(&store), BTreeSet::from([live.id, new.id]));
        let every = [live.id, suspect.id, retired.id, old.id, new.id, leaked.id];
        assert_eq!(
            checks_of(&read, &s, &MemVectorStore::embedder_identity(), &every).await,
            BTreeSet::from([(live.id, live.version), (new.id, new.version)])
        );
    }

    /// S4: the incremental pass checks a new entry in the pass that builds it, and a listed
    /// in-step entry that has no check (one an M1 reconcile indexed); an entry it is not given
    /// stays unchecked.
    #[tokio::test]
    async fn sync_changes_checks_a_new_entry_and_a_listed_in_step_one_with_no_check() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let era = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Era",
            "Indexed before checks existed.",
        )
        .await;
        let owner = read.project(ids::PROJECT_HTUI).await.unwrap().unwrap();
        store
            .upsert(vec![memory_point(&owner, &era).expect("a plain text")])
            .await
            .unwrap();
        let fresh = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Lesson,
            "Fresh",
            "Written after the last pass.",
        )
        .await;
        let unlisted = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Unlisted",
            "No pass was told about it.",
        )
        .await;
        let changes = IndexChanges {
            projects: BTreeMap::from([(
                ids::PROJECT_HTUI,
                ProjectChanges {
                    memory_entries: BTreeSet::from([era.id, fresh.id]),
                    ..ProjectChanges::default()
                },
            )]),
        };

        let counting = Counting::over(&store);
        let report = Indexer::sync_changes(&read, &s, &changes, &counting, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_upserted, 1, "{report:?}");
        assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 2);
        let identity = MemVectorStore::embedder_identity();
        assert_eq!(
            checks_of(&read, &s, &identity, &[era.id, fresh.id, unlisted.id]).await,
            BTreeSet::from([(era.id, era.version), (fresh.id, fresh.version)])
        );
        let rows = read.memory_neighbours(era.id).await.unwrap().unwrap();
        assert_eq!(
            rows.iter().map(|row| row.entry).collect::<Vec<_>>(),
            vec![fresh.id],
            "the check runs after the pass's own upserts"
        );

        let again = Indexer::sync_changes(&read, &s, &changes, &counting, &Unguarded)
            .await
            .unwrap();
        assert_eq!(again.points_upserted, 0, "{again:?}");
        assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 2);
    }

    /// S4: a pass its guard abandons records no check, on the full reconcile and on the
    /// incremental pass; the next granted pass does.
    #[tokio::test]
    async fn an_abandoned_pass_records_no_neighbour_check() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let identity = MemVectorStore::embedder_identity();
        let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
        let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        plant_ghost_item(&read, &store, ids::PROJECT_HTUI).await;

        let guard = CountingGuard::answering(false);
        let report = Indexer::sync(&read, &s, &store, &guard).await.unwrap();
        assert!(report.abandoned);
        assert_eq!(memory_owners(&store), BTreeSet::from([one.id, two.id]));
        assert!(
            checks_of(&read, &s, &identity, &[one.id, two.id])
                .await
                .is_empty()
        );
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(
            checks_of(&read, &s, &identity, &[one.id, two.id])
                .await
                .len(),
            2
        );

        let since = clock(&read).await;
        let three = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Three",
            "Third.",
        )
        .await;
        retire_memory(&read, &two).await;
        let changes = changes_since(&read, &s.project_ids, since).await;
        let guard = CountingGuard::answering(false);
        let report = Indexer::sync_changes(&read, &s, &changes, &store, &guard)
            .await
            .unwrap();
        assert!(report.abandoned);
        assert!(
            checks_of(&read, &s, &identity, &[three.id])
                .await
                .is_empty()
        );
        Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(
            checks_of(&read, &s, &identity, &[three.id]).await,
            BTreeSet::from([(three.id, three.version)])
        );
    }

    /// S2, S7: a store whose embedder differs holds a collection built under another model, so
    /// every entry is checked again and the rows are replaced; the same embedder then checks
    /// nothing more.
    #[tokio::test]
    async fn a_store_with_another_embedder_checks_every_entry_again() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
        let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        let both = [one.id, two.id];
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let first = MemVectorStore::embedder_identity();
        assert_eq!(checks_of(&read, &s, &first, &both).await.len(), 2);

        let other = crate::embed::EmbedderIdentity::hash(384);
        let swapped = Counting {
            embedder: Some(other.clone()),
            ..Counting::over(&store)
        };
        let report = Indexer::sync(&read, &s, &swapped, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_upserted, 0, "{report:?}");
        assert_eq!(swapped.neighbour_queries.load(Ordering::SeqCst), 2);
        assert_eq!(
            checks_of(&read, &s, &other, &both).await,
            BTreeSet::from([(one.id, one.version), (two.id, two.version)])
        );
        assert!(
            checks_of(&read, &s, &first, &both).await.is_empty(),
            "the rows were replaced, not added"
        );

        Indexer::sync(&read, &s, &swapped, &Unguarded)
            .await
            .unwrap();
        assert_eq!(swapped.neighbour_queries.load(Ordering::SeqCst), 2);
    }

    /// D3: two near-identical entries are each other's neighbour, and the sync changes neither:
    /// state, version, subject and body are as they were.
    #[tokio::test]
    async fn a_check_never_changes_an_entry() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let one = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "Build cache",
            "Clear target when the sqlx offline data goes stale.",
        )
        .await;
        let two = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "Build cache reset",
            "Clear target when the sqlx offline data goes stale!",
        )
        .await;
        let before = read
            .memory_entries(ids::PROJECT_HTUI, None)
            .await
            .unwrap()
            .unwrap();

        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let changes = listing_memory(ids::PROJECT_HTUI, &[one.id, two.id]);
        Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
            .await
            .unwrap();

        let after = read
            .memory_entries(ids::PROJECT_HTUI, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(before, after);
        let rows = read.memory_neighbours(one.id).await.unwrap().unwrap();
        assert_eq!(rows.first().map(|row| row.entry), Some(two.id), "{rows:?}");
        assert!(rows[0].cosine > 0.9, "{rows:?}");
    }

    /// A hand-built change set: `project` with these memory entries.
    fn listing_memory(project: ProjectId, entries: &[MemoryEntryId]) -> IndexChanges {
        IndexChanges {
            projects: BTreeMap::from([(
                project,
                ProjectChanges {
                    memory_entries: entries.iter().copied().collect(),
                    ..ProjectChanges::default()
                },
            )]),
        }
    }

    /// S9: a failing neighbour query fails the pass with no row written for that entry, and the
    /// next sync, which looks for the missing check, records it.
    #[tokio::test]
    async fn a_failing_neighbour_query_fails_the_pass_and_the_next_sync_checks() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
        let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        let both = [one.id, two.id];
        let identity = MemVectorStore::embedder_identity();

        let counting = Counting::over(&store);
        counting.neighbours_fail.store(true, Ordering::SeqCst);
        let err = Indexer::sync(&read, &s, &counting, &Unguarded)
            .await
            .expect_err("the failed query fails the pass");
        assert!(matches!(err, StoreError::Backend(_)), "{err:?}");
        assert_eq!(memory_owners(&store), BTreeSet::from(both));
        assert!(checks_of(&read, &s, &identity, &both).await.is_empty());

        // The failed pass ended before the transcripts loop, so the next one still writes those.
        counting.neighbours_fail.store(false, Ordering::SeqCst);
        let queries = counting.neighbour_queries.load(Ordering::SeqCst);
        Indexer::sync(&read, &s, &counting, &Unguarded)
            .await
            .unwrap();
        assert_eq!(
            counting.neighbour_queries.load(Ordering::SeqCst),
            queries + 2
        );
        assert_eq!(
            checks_of(&read, &s, &identity, &both).await,
            BTreeSet::from([(one.id, one.version), (two.id, two.version)])
        );
    }

    /// MOD-167 M2 F1 L1, L2: a store that holds no point for a selected entry answers `None`, which
    /// is a skip and not a failed pass: no row for that entry, every other entry checked, the
    /// transcripts indexed, and the next pass asks for the missing check again.
    #[tokio::test]
    async fn an_entry_with_no_point_is_skipped_and_the_pass_goes_on() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
        let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        let three = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Three",
            "Third.",
        )
        .await;
        let all = [one.id, two.id, three.id];
        let identity = MemVectorStore::embedder_identity();

        let counting = Counting::over(&store);
        counting.no_point.lock().unwrap().insert(two.id);
        Indexer::sync(&read, &s, &counting, &Unguarded)
            .await
            .expect("a missing point does not fail the pass");
        assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 3);
        assert_eq!(
            checks_of(&read, &s, &identity, &all).await,
            BTreeSet::from([(one.id, one.version), (three.id, three.version)]),
            "no row for the entry with no point"
        );
        assert_eq!(read.memory_neighbours(two.id).await.unwrap(), None);
        assert!(
            !of_type(&store, PointType::Transcript).is_empty(),
            "the transcripts loop still ran"
        );

        // No check exists for it, so the next pass asks again and records it once a point is there.
        counting.no_point.lock().unwrap().clear();
        Indexer::sync(&read, &s, &counting, &Unguarded)
            .await
            .unwrap();
        assert_eq!(counting.neighbour_queries.load(Ordering::SeqCst), 4);
        assert_eq!(
            checks_of(&read, &s, &identity, &all).await,
            BTreeSet::from([
                (one.id, one.version),
                (two.id, two.version),
                (three.id, three.version)
            ])
        );
    }

    /// MOD-167 M2 F1 L1: a score that is not finite is dropped from the answer before it is
    /// recorded (both stores refuse one as a constraint violation), and the rest is recorded.
    #[tokio::test]
    async fn a_non_finite_score_is_dropped_and_the_rest_recorded() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let one = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "One", "First.").await;
        let two = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        let three = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Three",
            "Third.",
        )
        .await;

        let counting = Counting::over(&store);
        counting.nan_score.store(true, Ordering::SeqCst);
        Indexer::sync(&read, &s, &counting, &Unguarded)
            .await
            .expect("the non-finite score is dropped, not recorded");
        for entry in [&one, &two, &three] {
            let rows = read
                .memory_neighbours(entry.id)
                .await
                .unwrap()
                .expect("a checked entry");
            assert_eq!(rows.len(), 1, "two neighbours, one dropped: {rows:?}");
            assert!(rows.iter().all(|row| row.cosine.is_finite()), "{rows:?}");
        }
    }

    /// S6: the incremental pass indexes a new entry, rebuilds an amended one and removes a retired
    /// one's point, and reads no transcript: its one index read names no `transcript` type.
    #[tokio::test]
    async fn sync_changes_indexes_amends_and_retires_memory_entries() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let amended = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        let retired =
            add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        let steady = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Three",
            "Third.",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let steady_before = memory_point_of(&store, &steady);
        let since = clock(&read).await;

        let fresh = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Lesson,
            "Four",
            "Fourth.",
        )
        .await;
        let head = amend_memory_body(&read, &amended, "An amended body.").await;
        retire_memory(&read, &retired).await;
        let changes = changes_since(&read, &s.project_ids, since).await;
        assert_eq!(
            changes.projects[&ids::PROJECT_HTUI].memory_entries,
            BTreeSet::from([fresh.id, amended.id, retired.id])
        );

        let counting = Counting::over(&store);
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync_changes(&read, &s, &changes, &counting, &guard)
            .await
            .unwrap();
        assert_eq!(counting.indexed.load(Ordering::SeqCst), 0);
        let reads = counting.indexed_of.lock().unwrap().clone();
        assert_eq!(reads.len(), 1, "one read of the project's points");
        assert!(reads[0].contains("memory") && !reads[0].contains("transcript"));
        assert_eq!(report.points_upserted, 2, "{report:?}");
        assert_eq!(report.points_deleted, 1);
        assert_eq!(guard.asked(), 1);
        assert_eq!(
            memory_owners(&store),
            BTreeSet::from([fresh.id, amended.id, steady.id])
        );
        assert!(matches!(
            memory_point_of(&store, &amended).subject,
            Subject::Memory { version, .. } if version == head.version
        ));
        assert_eq!(memory_point_of(&store, &steady), steady_before);

        let again = Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(again.points_upserted, 0, "{again:?}");
        assert_eq!(again.points_deleted, 0);
    }

    /// S6: a listed entry that is not active (suspect here) has its held point doomed, though the
    /// store has just answered for the row: no orphan check.
    #[tokio::test]
    async fn sync_changes_removes_the_point_of_an_entry_that_went_suspect() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let doubted = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let since = clock(&read).await;
        read.flag_memory_suspect(
            doubted.id,
            doubted.version,
            SuspectReason::Pin,
            None,
            Utc::now(),
        )
        .await
        .unwrap();
        let changes = changes_since(&read, &s.project_ids, since).await;

        let report = Indexer::sync_changes(&read, &s, &changes, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_deleted, 1, "{report:?}");
        assert!(memory_of(&store, doubted.id).is_empty());
    }

    /// MOD-159 D6: as an item, an entry created after the listing keeps its point, because the
    /// re-listing finds it.
    #[tokio::test]
    async fn a_memory_entry_created_after_the_listing_keeps_its_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let late = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.points();
        assert_eq!(memory_owners(&store), BTreeSet::from([late.id]));

        let unlisted = Unlisted {
            memory: Some(late.id),
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&unlisted, &s, &store, &guard).await.unwrap();
        assert_eq!(guard.asked(), 0, "nothing is to go");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.points(), before);
    }

    /// S5: a store that cannot list memory ("not available here") indexes nothing and dooms
    /// nothing: the points already held stay.
    #[tokio::test]
    async fn an_unavailable_memory_listing_deletes_no_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.points();

        let blind = Unlisted {
            memory_unavailable: true,
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&blind, &s, &store, &guard).await.unwrap();
        assert_eq!(guard.asked(), 0);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.points(), before);
    }

    /// F1 R4: the incremental pass lists nothing either when the store cannot list memory: an
    /// entry created, amended or retired since indexes nothing and dooms nothing, and the guard is
    /// never asked.
    #[tokio::test]
    async fn sync_changes_with_an_unavailable_memory_listing_indexes_and_dooms_nothing() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let amended = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        let retired =
            add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.points();
        let since = clock(&read).await;
        add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Lesson,
            "Three",
            "Third.",
        )
        .await;
        amend_memory_body(&read, &amended, "An amended body.").await;
        retire_memory(&read, &retired).await;
        let changes = changes_since(&read, &s.project_ids, since).await;
        assert_eq!(changes.projects[&ids::PROJECT_HTUI].memory_entries.len(), 3);

        let blind = Unlisted {
            memory_unavailable: true,
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync_changes(&blind, &s, &changes, &store, &guard)
            .await
            .unwrap();
        assert_eq!(report.points_upserted, 0, "{report:?}");
        assert_eq!(report.points_deleted, 0);
        assert_eq!(guard.asked(), 0);
        assert_eq!(store.points(), before);
    }

    /// F1 R4: an entry of a workspace's scope row, on the incremental pass, is filed under
    /// `@<slug>` with the `workspace` scope, as the full reconcile files it.
    #[tokio::test]
    async fn sync_changes_indexes_a_scope_rows_entry_under_the_workspace_scope() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let wide =
            workspace_search_scope(&read, &scope(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY])).await;
        assert!(wide.project_ids.contains(&ids::PROJECT_SCOPE_PLATFORM));
        Indexer::sync(&read, &wide, &store, &Unguarded)
            .await
            .unwrap();
        assert!(memory_owners(&store).is_empty());
        let since = clock(&read).await;
        let decision = add_memory(
            &read,
            ids::PROJECT_SCOPE_PLATFORM,
            MemoryKind::Decision,
            "Error crates",
            "Library crates use thiserror; binaries use anyhow.",
        )
        .await;
        let changes = changes_since(&read, &wide.project_ids, since).await;

        let report = Indexer::sync_changes(&read, &wide, &changes, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_upserted, 1, "{report:?}");
        let point = memory_point_of(&store, &decision);
        assert_eq!(point.key, "@platform");
        assert_eq!(point.project_id, ids::PROJECT_SCOPE_PLATFORM);
        assert!(matches!(
            point.subject,
            Subject::Memory {
                scope: MemoryScope::Workspace,
                ..
            }
        ));
    }

    /// F1 R2: a held point is in step by `version`, but the full reconcile still checks the text
    /// again, as it does a note's: an entry whose text a credential rule added since now refuses
    /// loses its point, and nothing is upserted. Another entry's point stays.
    #[tokio::test]
    async fn a_held_in_step_entry_whose_text_a_rule_now_refuses_loses_its_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let leaked = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        let steady = add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let steady_before = memory_point_of(&store, &steady);
        assert_eq!(
            memory_owners(&store),
            BTreeSet::from([leaked.id, steady.id])
        );

        // The entry's version is the point's: only the credential rule moved.
        let refusing = Unlisted {
            memory_tainted: Some((leaked.id, 0)),
            ..Unlisted::over(&read)
        };
        let guard = CountingGuard::answering(true);
        let report = Indexer::sync(&refusing, &s, &store, &guard).await.unwrap();
        assert_eq!(report.points_upserted, 0, "{report:?}");
        assert_eq!(report.points_deleted, 1);
        assert_eq!(guard.asked(), 1);
        assert!(memory_of(&store, leaked.id).is_empty());
        assert_eq!(memory_point_of(&store, &steady), steady_before);

        let again = Indexer::sync(&refusing, &s, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(again.points_upserted, 0, "{again:?}");
        assert_eq!(again.points_deleted, 0);
    }

    /// F1 R2: a refused guard deletes no point the re-scrub doomed; the next granted pass does.
    #[tokio::test]
    async fn a_refused_guard_keeps_the_point_a_rule_now_refuses_until_a_granted_pass() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let leaked = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        let before = store.points();

        let refusing = Unlisted {
            memory_tainted: Some((leaked.id, 0)),
            ..Unlisted::over(&read)
        };
        let refused = CountingGuard::answering(false);
        let report = Indexer::sync(&refusing, &s, &store, &refused)
            .await
            .unwrap();
        assert!(report.abandoned);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(store.points(), before);

        let report = Indexer::sync(&refusing, &s, &store, &Unguarded)
            .await
            .unwrap();
        assert_eq!(report.points_deleted, 1, "{report:?}");
        assert!(memory_of(&store, leaked.id).is_empty());
    }

    /// F1 R3: an entry amended to a new version whose text a credential rule now refuses has no
    /// point to build (`built_memory`'s `None` branch): the held point is deleted, nothing is
    /// upserted, on the full reconcile and on the incremental pass alike.
    #[tokio::test]
    async fn an_entry_rebuilt_at_a_new_version_with_a_refused_text_loses_its_held_point() {
        let s = scope(vec![ids::PROJECT_HTUI]);
        for incremental in [false, true] {
            let read = MemStore::demo();
            let store = MemVectorStore::new();
            let leaked = add_memory(
                &read,
                ids::PROJECT_HTUI,
                MemoryKind::Gotcha,
                "One",
                "First.",
            )
            .await;
            let steady =
                add_memory(&read, ids::PROJECT_HTUI, MemoryKind::Fact, "Two", "Second.").await;
            Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
            let steady_before = memory_point_of(&store, &steady);
            let since = clock(&read).await;
            let head = amend_memory_body(&read, &leaked, "An amended body.").await;

            let refusing = Unlisted {
                memory_tainted: Some((leaked.id, 0)),
                ..Unlisted::over(&read)
            };
            let guard = CountingGuard::answering(true);
            let report = if incremental {
                let changes = changes_since(&read, &s.project_ids, since).await;
                Indexer::sync_changes(&refusing, &s, &changes, &store, &guard)
                    .await
                    .unwrap()
            } else {
                Indexer::sync(&refusing, &s, &store, &guard).await.unwrap()
            };
            assert!(head.version > leaked.version);
            assert_eq!(
                report.points_upserted, 0,
                "incremental {incremental}: {report:?}"
            );
            assert_eq!(report.points_deleted, 1, "incremental {incremental}");
            assert_eq!(guard.asked(), 1);
            assert!(memory_of(&store, leaked.id).is_empty());
            assert_eq!(memory_point_of(&store, &steady), steady_before);
        }
    }

    /// S2: the text passes `indexable`, so an entry whose text still matches a credential rule
    /// (a rule added to the scrubber since it was written) has no point.
    #[tokio::test]
    async fn an_entry_whose_text_holds_a_credential_has_no_point() {
        let read = MemStore::demo();
        let owner = read.project(ids::PROJECT_HTUI).await.unwrap().unwrap();
        let entry = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Fact,
            "Token",
            "Plain.",
        )
        .await;
        assert!(memory_point(&owner, &entry).is_some());

        let leaky = MemoryEntry {
            body: format!("pasted by a person: {}", credential()),
            ..entry
        };
        assert_eq!(memory_point(&owner, &leaky), None);
    }

    /// MOD-159 D6: a refused guard deletes no memory point, and the next granted pass does.
    #[tokio::test]
    async fn a_refused_guard_deletes_no_memory_point() {
        let read = MemStore::demo();
        let store = MemVectorStore::new();
        let s = scope(vec![ids::PROJECT_HTUI]);
        let gone = add_memory(
            &read,
            ids::PROJECT_HTUI,
            MemoryKind::Gotcha,
            "One",
            "First.",
        )
        .await;
        Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        retire_memory(&read, &gone).await;
        let before = store.points();

        let refused = CountingGuard::answering(false);
        let report = Indexer::sync(&read, &s, &store, &refused).await.unwrap();
        assert!(report.abandoned);
        assert_eq!(report.points_deleted, 0);
        assert_eq!(refused.asked(), 1);
        assert_eq!(store.points(), before);

        let report = Indexer::sync(&read, &s, &store, &Unguarded).await.unwrap();
        assert_eq!(report.points_deleted, 1);
        assert!(memory_of(&store, gone.id).is_empty());
    }
}
