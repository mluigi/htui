//! The knowledge index's collections and the lease that names their one indexer (MOD-159 M1,
//! plan D1, D3; `0038_indexer_lease.sql`), what changed since a pass (MOD-159 M2, plan D2, D3),
//! a pass request (MOD-159 M3, plan D2, D4), notes and transcripts (MOD-112 M3, plan D6, D8), and
//! memory entries (MOD-167 M1).
//!
//! Each workspace has its own Qdrant collection and there is one global one
//! ([`IndexedCollection`]). Exactly one htui process indexes a collection: the holder of its
//! `indexer_lease` row. [`IndexerLease`] is that row as people see it (which box holds it, until
//! when) and never carries the holder's owner token, as `Run` keeps `lease_owner` out.
//! [`LeaseTake`] is what a take answers, and [`LeaseTurn`] what a take that asks a live holder
//! for a pass answers ([`take_or_request_pass`](crate::store::take_or_request_pass)).
//!
//! Between full reconciles the indexer runs incremental passes: [`IndexCursor`] is where the last
//! pass of a collection began, on the store's clock, and [`IndexChanges`] is what the store
//! answers when asked which rows were written since then
//! ([`IndexChangesStore`](crate::store::IndexChangesStore)). An item's notes ride the rows
//! source ([`ProjectChanges::noted_items`]); a step's transcript has its own cursor, the step's
//! last `seq` seen, and [`StepTranscript`] is a step whose events moved past it.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::event::EventKind;
use crate::model::ids::{
    BoxId, DocumentId, ItemId, MemoryEntryId, ProjectId, RequirementId, RunId, StepId, WorkspaceId,
};

/// The prefix of a workspace's collection name; the workspace's UUID follows it in simple form.
const WORKSPACE_PREFIX: &str = "htui_ws_";

/// The global collection's name.
const GLOBAL_NAME: &str = "htui_global";

/// One Qdrant collection the indexer fills (plan D1): a workspace's, named by the workspace's
/// UUID (never its slug, which can be renamed), or the global one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IndexedCollection {
    /// `htui_ws_<uuid>`: the workspace's items, requirements and documents.
    Workspace(WorkspaceId),
    /// `htui_global`: what belongs to no workspace (empty until MOD-167/168).
    Global,
}

impl IndexedCollection {
    /// The Qdrant collection name, and the `indexer_lease.collection` key: `htui_ws_` and the
    /// workspace UUID in simple form (32 lowercase hex digits, no hyphens), or `htui_global`.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Workspace(workspace) => {
                format!("{WORKSPACE_PREFIX}{}", workspace.as_uuid().simple())
            }
            Self::Global => GLOBAL_NAME.to_owned(),
        }
    }

    /// The collection `name` names, the inverse of [`IndexedCollection::name`]: `None` for any
    /// other text, including a workspace UUID that is hyphenated or upper case (the table's
    /// `CHECK` refuses both).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        if name == GLOBAL_NAME {
            return Some(Self::Global);
        }
        let hex = name.strip_prefix(WORKSPACE_PREFIX)?;
        if hex.len() != 32
            || !hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        Uuid::try_parse(hex)
            .ok()
            .map(|uuid| Self::Workspace(WorkspaceId::from_uuid(uuid)))
    }
}

impl core::fmt::Display for IndexedCollection {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.name())
    }
}

/// One collection's `indexer_lease` row as people see it (plan D3): the box that holds or last
/// held it, and until when. The holder's owner token is deliberately not a field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexerLease {
    /// `indexer_lease.collection`: an [`IndexedCollection::name`].
    pub collection: String,
    /// `indexer_lease.lease_box_id`: the holder's box. No foreign key, so the box may be gone.
    pub box_id: Option<BoxId>,
    /// The hostname of `box_id`'s row, `None` when there is no such box (display only).
    pub box_name: Option<String>,
    /// `indexer_lease.lease_expires_at`, on the store's clock.
    pub expires_at: Option<DateTime<Utc>>,
    /// Whether someone holds it now: an owner is set and `expires_at` is after the store's now.
    pub live: bool,
}

/// What a take of an indexer lease answers (plan D3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseTake {
    /// The lease was free, released, or lapsed under another owner, and is now the taker's.
    Taken,
    /// The taker holds it, or held it last and no one has taken it since, even if it lapsed; the
    /// expiry moved.
    Ours,
    /// Another owner holds it live; nothing was written.
    Held(IndexerLease),
}

/// What [`take_or_request_pass`](crate::store::take_or_request_pass) answers (MOD-159 M3 plan
/// D4): the lease is the caller's to index under, or a live holder was asked for a pass, or no
/// request could be recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseTurn {
    /// The lease was free, released, lapsed or already the caller's, and is now the caller's
    /// ([`LeaseTake::Taken`] or [`LeaseTake::Ours`]).
    Ours,
    /// Another owner holds it live and its row now carries a pass request; the holder as
    /// `indexer_lease` shows it.
    Requested(IndexerLease),
    /// The holder the last take saw (possibly lapsed, so `live` may be `false`), and nothing was
    /// recorded (each request found it let go, and each take found it held again).
    Held(IndexerLease),
}

/// Where a collection's last completed pass began (MOD-159 M2 plan D2), kept in process: one
/// field per change source. `rows` is the store-clock instant read before that pass read the
/// changes; `transcripts` is, per step, the last event `seq` a pass read.
///
/// MOD-112 M3 D11 replaces MOD-159's reserved single pair (`Option<(StepId, i64)>`) with a
/// per-step map: step ids are random, so no one `(step, seq)` orders many steps' events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexCursor {
    /// The store's clock when the last pass began: items, requirements, documents and notes
    /// written after it (less the overlap) are the next pass's.
    pub rows: DateTime<Utc>,
    /// Each item-run step's head (its last `seq` over every kind) as the last pass read it: its
    /// events past it are the next pass's. A step absent has had none read.
    pub transcripts: BTreeMap<StepId, i32>,
}

impl IndexCursor {
    /// A cursor whose rows source stands at `rows`, no step read.
    #[must_use]
    pub const fn at(rows: DateTime<Utc>) -> Self {
        Self {
            rows,
            transcripts: BTreeMap::new(),
        }
    }

    /// A cursor whose rows source stands at `rows` and each step of `heads` at its head: what a
    /// full reconcile sets from the heads it read before it began (MOD-112 M3 D11).
    #[must_use]
    pub const fn with_heads(rows: DateTime<Utc>, heads: BTreeMap<StepId, i32>) -> Self {
        Self {
            rows,
            transcripts: heads,
        }
    }

    /// This cursor after a pass that began at `as_of` and read `changes` (MOD-112 M3 D11): `rows`
    /// moves to `as_of`, and each step `changes` lists moves to its head; other steps stay.
    #[must_use]
    pub fn advanced(&self, as_of: DateTime<Utc>, changes: &IndexChanges) -> Self {
        let mut transcripts = self.transcripts.clone();
        for step in changes
            .projects
            .values()
            .flat_map(|project| &project.transcripts)
        {
            transcripts.insert(step.step_id, step.head);
        }
        Self {
            rows: as_of,
            transcripts,
        }
    }
}

/// The rows written strictly after an instant, by project (MOD-159 M2 plan D3): what
/// [`IndexChangesStore::index_changes`](crate::store::IndexChangesStore::index_changes) answers.
/// Only a project with at least one change has an entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexChanges {
    /// Each changed project's changes.
    pub projects: BTreeMap<ProjectId, ProjectChanges>,
}

impl IndexChanges {
    /// Whether nothing changed: no project has an entry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.projects.is_empty()
    }

    /// Files each step under its own [`StepTranscript::project_id`], beside that project's rows
    /// (MOD-112 M3 plan D8): what the job does with
    /// [`index_transcripts`](crate::store::IndexChangesStore::index_transcripts)'s answer.
    pub fn add_transcripts(&mut self, steps: Vec<StepTranscript>) {
        for step in steps {
            self.projects
                .entry(step.project_id)
                .or_default()
                .transcripts
                .push(step);
        }
    }

    /// Whether a pass has anything to index (MOD-112 M3 plan D8): some project lists a row, or
    /// some step carries a transcript key. A step listed with no keys (its new events are all
    /// outside the transcript) moves the cursor but is no work.
    #[must_use]
    pub fn has_work(&self) -> bool {
        self.projects.values().any(|changes| {
            !changes.items.is_empty()
                || !changes.requirements.is_empty()
                || !changes.owner_documents.is_empty()
                || !changes.noted_items.is_empty()
                || !changes.memory_entries.is_empty()
                || changes
                    .transcripts
                    .iter()
                    .any(|step| !step.events.is_empty())
        })
    }
}

/// One project's changed rows (MOD-159 M2 plan D3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectChanges {
    /// Items of the project (its current one) whose `updated_at` is after the instant, or that
    /// gained a document version created after it.
    pub items: BTreeSet<ItemId>,
    /// Requirements of the project whose `updated_at` is after the instant.
    pub requirements: BTreeSet<RequirementId>,
    /// The project's owner documents (no item) created after the instant.
    pub owner_documents: BTreeSet<DocumentId>,
    /// Items of the project that gained a note created after the instant (MOD-112 M3 plan D8).
    /// A note never moves its item's own points, so a noted item is not in `items` for it.
    pub noted_items: BTreeSet<ItemId>,
    /// The project's memory entries whose `updated_at` is after the instant, in any state
    /// (MOD-167 M1 S6): a retire or a supersede moves `updated_at`, so a closed entry is listed
    /// too, and the pass dooms its points.
    pub memory_entries: BTreeSet<MemoryEntryId>,
    /// The project's steps whose transcript moved past the cursor (MOD-112 M3 plan D8): filled by
    /// the job from [`index_transcripts`](crate::store::IndexChangesStore::index_transcripts)
    /// through [`IndexChanges::add_transcripts`], never by `index_changes`.
    pub transcripts: Vec<StepTranscript>,
}

/// A step of an item run whose events moved past the transcript cursor (MOD-112 M3 plan D6, D8),
/// as [`index_transcripts`](crate::store::IndexChangesStore::index_transcripts) lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepTranscript {
    /// `run.project_id`: the project the step's points belong to.
    pub project_id: ProjectId,
    /// `run.item_id`: the item whose run it is (a free chat is never listed).
    pub item_id: ItemId,
    /// `run_step.run_id`.
    pub run_id: RunId,
    /// `run_step.id`.
    pub step_id: StepId,
    /// `run_step.phase_name`.
    pub phase: String,
    /// The step's last `seq` over every kind: where its cursor moves to.
    pub head: i32,
    /// The transcript-kind events past the cursor, `seq` ascending, without text.
    pub events: Vec<TranscriptKey>,
}

/// One transcript event of a [`StepTranscript`], named without its text (MOD-112 M3 plan D8);
/// [`index_events`](crate::store::IndexChangesStore::index_events) reads it whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranscriptKey {
    /// `session_event.seq`.
    pub seq: i32,
    /// `session_event.turn`.
    pub turn: i32,
    /// `session_event.kind`: one of [`EventKind::is_transcript`]'s four.
    pub kind: EventKind,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_changes_are_empty_until_a_project_has_an_entry() {
        assert!(IndexChanges::default().is_empty());
        let mut changes = IndexChanges::default();
        changes.projects.insert(
            ProjectId::new(),
            ProjectChanges {
                items: BTreeSet::from([ItemId::new()]),
                ..ProjectChanges::default()
            },
        );
        assert!(!changes.is_empty());
    }

    /// A listed step of `project` with `keys` transcript events (seqs `0..keys`).
    fn step_of(project: ProjectId, keys: i32) -> StepTranscript {
        StepTranscript {
            project_id: project,
            item_id: ItemId::new(),
            run_id: RunId::new(),
            step_id: StepId::new(),
            phase: "plan".to_owned(),
            head: keys + 3,
            events: (0..keys)
                .map(|seq| TranscriptKey {
                    seq,
                    turn: 0,
                    kind: EventKind::AssistantText,
                })
                .collect(),
        }
    }

    #[test]
    fn has_work_is_false_for_steps_with_no_keys_and_true_for_any_row_or_key() {
        let project = ProjectId::new();
        assert!(!IndexChanges::default().has_work(), "nothing listed");

        let mut keyless = IndexChanges::default();
        keyless.add_transcripts(vec![step_of(project, 0), step_of(ProjectId::new(), 0)]);
        assert!(!keyless.is_empty(), "the steps have entries");
        assert!(
            !keyless.has_work(),
            "steps without keys only move the cursor"
        );

        let mut keyed = keyless.clone();
        keyed.add_transcripts(vec![step_of(project, 1)]);
        assert!(keyed.has_work(), "one key is work");

        let rows: [fn(&mut ProjectChanges); 5] = [
            |changes| {
                changes.items.insert(ItemId::new());
            },
            |changes| {
                changes.requirements.insert(RequirementId::new());
            },
            |changes| {
                changes.owner_documents.insert(DocumentId::new());
            },
            |changes| {
                changes.noted_items.insert(ItemId::new());
            },
            |changes| {
                changes.memory_entries.insert(MemoryEntryId::new());
            },
        ];
        for (index, add) in rows.into_iter().enumerate() {
            let mut changes = keyless.clone();
            add(changes.projects.entry(project).or_default());
            assert!(changes.has_work(), "row set {index} is work");
        }
    }

    #[test]
    fn advanced_moves_rows_and_each_listed_steps_head() {
        let (htui, agy) = (ProjectId::new(), ProjectId::new());
        let (moved, keyless, new) = (step_of(htui, 2), step_of(agy, 0), step_of(htui, 1));
        let kept = StepId::new();
        let start = DateTime::<Utc>::MIN_UTC;
        let cursor = IndexCursor::with_heads(
            start,
            BTreeMap::from([(moved.step_id, 1), (keyless.step_id, 0), (kept, 9)]),
        );
        assert_eq!(IndexCursor::at(start).transcripts, BTreeMap::new());

        let as_of = Utc::now();
        let mut changes = IndexChanges::default();
        changes.add_transcripts(vec![moved.clone(), keyless.clone(), new.clone()]);
        let next = cursor.advanced(as_of, &changes);
        assert_eq!(
            next,
            IndexCursor::with_heads(
                as_of,
                BTreeMap::from([
                    (moved.step_id, moved.head),
                    (keyless.step_id, keyless.head),
                    (new.step_id, new.head),
                    (kept, 9),
                ]),
            ),
            "rows at as_of, every listed step at its head (keys or none), the rest kept"
        );
        assert_eq!(
            cursor.transcripts[&kept], 9,
            "the cursor itself is unchanged"
        );

        let idle = cursor.advanced(as_of, &IndexChanges::default());
        assert_eq!(idle.rows, as_of);
        assert_eq!(
            idle.transcripts, cursor.transcripts,
            "nothing listed, no step moves"
        );
    }

    #[test]
    fn add_transcripts_files_each_step_under_its_project() {
        let (htui, agy) = (ProjectId::new(), ProjectId::new());
        let (first, second, other) = (step_of(htui, 1), step_of(htui, 0), step_of(agy, 2));
        let mut changes = IndexChanges::default();
        changes.projects.insert(
            htui,
            ProjectChanges {
                items: BTreeSet::from([ItemId::new()]),
                ..ProjectChanges::default()
            },
        );
        let items = changes.projects[&htui].items.clone();
        changes.add_transcripts(vec![first.clone(), other.clone()]);
        changes.add_transcripts(vec![second.clone()]);
        assert_eq!(changes.projects.len(), 2);
        assert_eq!(
            changes.projects[&htui],
            ProjectChanges {
                items,
                transcripts: vec![first, second],
                ..ProjectChanges::default()
            },
            "htui's steps in the order given, beside its rows"
        );
        assert_eq!(
            changes.projects[&agy],
            ProjectChanges {
                transcripts: vec![other],
                ..ProjectChanges::default()
            }
        );
    }

    #[test]
    fn a_workspace_collection_is_named_by_its_uuid_in_simple_form() {
        let uuid = Uuid::parse_str("0192f3a4-5b6c-7d8e-9f01-23456789abcd").expect("uuid");
        let collection = IndexedCollection::Workspace(WorkspaceId::from_uuid(uuid));
        assert_eq!(
            collection.name(),
            "htui_ws_0192f3a45b6c7d8e9f0123456789abcd"
        );
        assert_eq!(collection.to_string(), collection.name());
        assert_eq!(IndexedCollection::Global.name(), "htui_global");
    }

    #[test]
    fn an_indexed_collection_name_parses_back_to_its_collection() {
        for collection in [
            IndexedCollection::Workspace(WorkspaceId::new()),
            IndexedCollection::Workspace(WorkspaceId::from_uuid(Uuid::nil())),
            IndexedCollection::Global,
        ] {
            assert_eq!(
                IndexedCollection::parse(&collection.name()),
                Some(collection),
                "{collection}"
            );
        }
    }

    #[test]
    fn text_that_names_no_indexed_collection_parses_to_none() {
        for garbage in [
            "",
            "htui_concepts_v2",
            "htui_global_",
            "htui_ws_",
            "htui_ws_0192f3a45b6c7d8e9f0123456789abc",
            "htui_ws_0192f3a45b6c7d8e9f0123456789abcde",
            "htui_ws_0192F3A45B6C7D8E9F0123456789ABCD",
            "htui_ws_0192f3a4-5b6c-7d8e-9f01-23456789abcd",
            "htui_ws_0192f3a45b6c7d8e9f0123456789abcg",
            "htui_ws_+192f3a45b6c7d8e9f0123456789abcd",
            "xhtui_global",
        ] {
            assert_eq!(IndexedCollection::parse(garbage), None, "`{garbage}`");
        }
    }
}
