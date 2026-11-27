//! The concepts index: items, their documents and requirements in Qdrant, searched by meaning and by exact
//! term at once (MOD-34, `R-STO-8`, `docs/ANA-19.md` §3.3, `docs/ANA-20.md` §3).
//!
//! One collection holds every project (ANA-20 §3.4); the tenant is `project_id`, and a point's
//! `type` says what it indexes: an item, a section of one of its documents, a requirement
//! (MOD-50), or a section of a project's or a workspace's own document (MOD-147 M4), and an
//! item's notes and its runs' transcript events (MOD-112 M3), and a project's or a workspace's
//! active memory entries (MOD-167 M1). Postgres stays the source of truth
//! (`R-STO-1`): every point can be rebuilt from an item, document, requirement, note, session
//! event or memory entry row, and [`crate::vector_sync::Indexer`] is what keeps the two in
//! step. Qdrant errors are [`StoreError::Backend`], never [`StoreError::Unreachable`], so
//! nothing that reads the latter as "Postgres went away" can mistake a down vector store for it.
use crate::bm25::{self, SparseVector};
use crate::embed::{DenseEmbedder, EmbedderIdentity};
use crate::qdrant_settings::QdrantSettings;
use chrono::{DateTime, Utc};
use htui_core::model::{
    DocumentId, EventKind, EventRole, IndexedCollection, ItemId, ItemKindId, MemoryEntryId,
    MemoryKind, MemoryScope, MemorySource, NoteId, Priority, ProjectId, RequirementId,
    RequirementState, Resolution, RunId, Status, StepId,
};
use htui_core::store::StoreError;
use qdrant_client::qdrant::{
    CollectionInfo, Condition, CreateCollectionBuilder, CreateFieldIndexCollectionBuilder,
    DeletePointsBuilder, Distance, FieldType, Filter, Fusion, Modifier, NamedVectors, PointId,
    PointStruct, PrefetchQueryBuilder, Query, QueryPoints, QueryPointsBuilder, ScrollPointsBuilder,
    SparseVectorParamsBuilder, SparseVectorsConfigBuilder, UpdateCollectionBuilder,
    UpsertPointsBuilder, Value, VectorInput, VectorParamsBuilder, VectorsConfigBuilder,
    point_id::PointIdOptions, vectors_config,
};
use qdrant_client::{Qdrant, QdrantError};
use serde::Deserialize as _;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use uuid::Uuid;

/// The one shared collection every htui wrote before MOD-159 gave each workspace its own
/// ([`IndexedCollection`]). Named only to drop it (the `Global` lease's holder does, plan D10)
/// and by tests and the bench. Collections are not versioned by name: a payload change bumps
/// [`PAYLOAD_SCHEMA`], and `connect` drops and recreates a collection stamped with an older one
/// (and refuses one a newer htui stamped); the next sync refills it, since the whole index can be
/// rebuilt from Postgres.
pub const LEGACY_COLLECTION: &str = "htui_concepts_v2";
/// Name of the dense vector.
pub const DENSE: &str = "dense";
/// Name of the sparse (BM25) vector.
pub const SPARSE: &str = "sparse";
/// The collection metadata key the embedder's identity is stored under (MOD-68 D8).
pub const EMBEDDER_KEY: &str = "embedder";
/// The collection metadata key the payload layout's version is stored under (MOD-144 Decision B).
pub const PAYLOAD_SCHEMA_KEY: &str = "payload_schema";
/// The payload layout this htui writes. 2: MOD-144's three-value `status`. 3: MOD-147 M4's
/// owner-document points. 4: MOD-112 M3's note and transcript points. Bump it with any change to
/// what a point's payload means; a collection stamped with an older one (or none) is dropped,
/// recreated and refilled by the next `Indexer::sync`; one stamped with a newer one is refused.
pub const PAYLOAD_SCHEMA: u64 = 4;
/// How the message of every refusal of an existing collection begins, before `: ` and what is
/// wrong with which collection and how to rebuild it (MOD-68 D8, review L3). The one spelling
/// [`is_embedder_mismatch`] reads.
pub const EMBEDDER_MISMATCH: &str = "qdrant: embedder mismatch";
/// How the message begins when Qdrant answered and refused this client's credentials (gRPC
/// `UNAUTHENTICATED` or `PERMISSION_DENIED`, review R1 M2): Qdrant is there, so it is not "cannot
/// reach", and only another API key clears it. A key no request header can carry is refused the
/// same way before any call (`client_config`). The one spelling [`is_qdrant_refused`] reads.
pub const QDRANT_REFUSED: &str = "qdrant: access refused";
/// How the message begins when [`QdrantStore`]'s search could not turn the query into a vector
/// (review R1 M2): the embedding model failed, not Qdrant. The one spelling
/// [`is_query_embed_failure`] reads.
pub const QUERY_EMBED_FAILED: &str = "qdrant: cannot embed the query";
/// Longest snippet a point carries in its payload, in characters.
pub const SNIPPET_CHARS: usize = 280;
/// MOD-160 D9: how long a [`probe`] waits for Qdrant to connect and to answer each call, and for
/// the whole look. The gate's `qdrant` step waits as long. Searches keep the client's own 5 s.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

// Payload keys.
const TYPE: &str = "type";
const ITEM_ID: &str = "item_id";
const KEY: &str = "key";
const PROJECT_ID: &str = "project_id";
const KIND_ID: &str = "kind_id";
const STATUS: &str = "status";
const RESOLUTION: &str = "resolution";
const UPDATED_AT: &str = "updated_at";
const DOCUMENT_ID: &str = "document_id";
const DOC_KIND: &str = "doc_kind";
const DOC_VERSION: &str = "doc_version";
const CHUNK: &str = "chunk";
const SNIPPET: &str = "snippet";
const REQUIREMENT_ID: &str = "requirement_id";
const AREA_CODE: &str = "area_code";
const PRIORITY: &str = "priority";
const STATE: &str = "state";
const VERSION: &str = "version";
const NOTE_ID: &str = "note_id";
const VIA_STEP_ID: &str = "via_step_id";
const RUN_ID: &str = "run_id";
const STEP_ID: &str = "step_id";
const PHASE: &str = "phase";
const SEQ: &str = "seq";
const TURN: &str = "turn";
const EVENT_KIND: &str = "event_kind";
const ROLE: &str = "role";
const MEMORY_ID: &str = "memory_id";
const MEMORY_KIND: &str = "memory_kind";
/// Its own key, not `state`: that one parses as a [`RequirementState`], and `"active"` is one.
const MEMORY_STATE: &str = "memory_state";
/// Who wrote the entry ([`MemorySource::as_str`]) and the `trust` label the prompt renders for it
/// ([`MemorySource::trust_label`]), so a hit can say whether an entry is verified without a store
/// read (MOD-167 M1 F1 R1).
const MEMORY_SOURCE: &str = "memory_source";
const MEMORY_TRUST: &str = "memory_trust";
const SCOPE: &str = "scope";
const SUBJECT: &str = "subject";
const BODY: &str = "body";

/// What a point indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointType {
    /// An item's key, title and body.
    Item,
    /// One section of the latest document of some kind of an item, or of a project or a
    /// workspace's scope row (MOD-147 M4 D1).
    Document,
    /// A requirement's key, body and rationale (MOD-50).
    Requirement,
    /// One section of an item's note (MOD-112 M3 D1).
    Note,
    /// One section of a transcript event of an item's run step: a prompt, a follow-up, agent
    /// text, or a turn's newest plan (MOD-112 M3 D1).
    Transcript,
    /// A project's or a workspace's active memory entry: its subject and body, one point per
    /// entry (MOD-167 M1 S2).
    Memory,
}

impl PointType {
    /// The payload text of this type.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Document => "document",
            Self::Requirement => "requirement",
            Self::Note => "note",
            Self::Transcript => "transcript",
            Self::Memory => "memory",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "item" => Some(Self::Item),
            "document" => Some(Self::Document),
            "requirement" => Some(Self::Requirement),
            "note" => Some(Self::Note),
            "transcript" => Some(Self::Transcript),
            "memory" => Some(Self::Memory),
            _ => None,
        }
    }
}

/// The row a point was built from, with what its payload says about it (MOD-50 D225).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// An item, for its own point and for the points of its documents.
    Item {
        /// `item.id`.
        id: ItemId,
        /// `item.kind_id`.
        kind_id: ItemKindId,
        /// `item.status`.
        status: Status,
        /// `item.resolution`: `Some` exactly when the item is closed, so a search can ask for
        /// decisions (MOD-50 D223).
        resolution: Option<Resolution>,
    },
    /// A requirement row.
    Requirement {
        /// `requirement.id`.
        id: RequirementId,
        /// `requirement.area_code`.
        area_code: String,
        /// `requirement.priority`.
        priority: Priority,
        /// `requirement.state`; a withdrawn requirement stays indexed (MOD-50 D224).
        state: RequirementState,
        /// `requirement.version`, what the indexer compares (MOD-50 D226).
        version: i32,
    },
    /// A document a project or a workspace's scope row owns (`item_id IS NULL`, MOD-147 M4 D1):
    /// no status, resolution, state or version. Its row is never updated, so its ID is all the
    /// indexer compares.
    OwnerDocument {
        /// `document.id`.
        id: DocumentId,
    },
    /// One section of an item's note (MOD-112 M3 D1): no status, resolution, state or version,
    /// so a status or resolution filter leaves it out.
    Note {
        /// `item_note.id`.
        id: NoteId,
        /// `item_note.item_id`.
        item: ItemId,
        /// `item_note.via_step_id`: `Some` for an agent step's note (`note_add`), `None` for a
        /// person's (`R-ID-6`).
        by_step: Option<StepId>,
        /// Section number within the note, from 0.
        chunk: u32,
    },
    /// One section of a transcript event of an item's run step (MOD-112 M3 D1): no status,
    /// resolution, state or version either.
    Transcript {
        /// `run.item_id`.
        item: ItemId,
        /// `run.id`.
        run: RunId,
        /// `run_step.id`.
        step: StepId,
        /// `run_step.phase_name`.
        phase: String,
        /// `session_event.seq`.
        seq: i32,
        /// `session_event.turn`.
        turn: i32,
        /// `session_event.kind`: one of the four transcript kinds.
        kind: EventKind,
        /// `session_event.role`.
        role: EventRole,
        /// Section number within the event's text, from 0; always 0 on a plan.
        chunk: u32,
    },
    /// A memory entry (MOD-167 M1 S1): one point per entry, so it has no section. No status,
    /// resolution or requirement state, so a status or resolution filter leaves it out; its
    /// `version` is what the indexer compares.
    Memory {
        /// `memory_entry.id`.
        id: MemoryEntryId,
        /// `memory_entry.kind`.
        kind: MemoryKind,
        /// [`MemoryScope::Workspace`] exactly when the entry's project row is a workspace's scope
        /// row.
        scope: MemoryScope,
        /// `memory_entry.version`, what the indexer compares. A write that moves `trusted` bumps it
        /// (MOD-166's `apply_memory_edit`) and `source` never moves, so a rebuilt point is the only
        /// way either changes.
        version: i32,
        /// `memory_entry.source` (MOD-167 M1 F1 R1).
        source: MemorySource,
        /// `memory_entry.trusted`: a person marked the entry trusted, so its `trust` is
        /// `person-trusted` ([`MemorySource::trust_label`]).
        trusted: bool,
        /// `memory_entry.subject`, whole.
        subject: String,
        /// `memory_entry.body`, whole.
        body: String,
    },
}

impl Subject {
    /// Which row this is, without the rest of it.
    #[must_use]
    pub const fn owner(&self) -> Owner {
        match self {
            Self::Item { id, .. } => Owner::Item(*id),
            Self::Requirement { id, .. } => Owner::Requirement(*id),
            Self::OwnerDocument { id } => Owner::Document(*id),
            Self::Note { id, .. } => Owner::Note(*id),
            Self::Transcript { step, .. } => Owner::Step(*step),
            Self::Memory { id, .. } => Owner::Memory(*id),
        }
    }

    /// The item's status; `None` for a requirement, an owner document, a note, a transcript and a
    /// memory entry.
    #[must_use]
    pub const fn status(&self) -> Option<Status> {
        match self {
            Self::Item { status, .. } => Some(*status),
            Self::Requirement { .. }
            | Self::OwnerDocument { .. }
            | Self::Note { .. }
            | Self::Transcript { .. }
            | Self::Memory { .. } => None,
        }
    }

    /// The item's resolution; `None` for an item that is not closed, a requirement, an owner
    /// document, a note, a transcript and a memory entry.
    #[must_use]
    pub const fn resolution(&self) -> Option<Resolution> {
        match self {
            Self::Item { resolution, .. } => *resolution,
            Self::Requirement { .. }
            | Self::OwnerDocument { .. }
            | Self::Note { .. }
            | Self::Transcript { .. }
            | Self::Memory { .. } => None,
        }
    }

    /// The requirement's state; `None` for every other subject (a memory entry's state is its own
    /// payload key, `memory_state`).
    #[must_use]
    pub const fn state(&self) -> Option<RequirementState> {
        match self {
            Self::Requirement { state, .. } => Some(*state),
            Self::Item { .. }
            | Self::OwnerDocument { .. }
            | Self::Note { .. }
            | Self::Transcript { .. }
            | Self::Memory { .. } => None,
        }
    }

    /// The requirement's or the memory entry's version; `None` for every other subject.
    #[must_use]
    pub const fn version(&self) -> Option<i32> {
        match self {
            Self::Requirement { version, .. } | Self::Memory { version, .. } => Some(*version),
            Self::Item { .. }
            | Self::OwnerDocument { .. }
            | Self::Note { .. }
            | Self::Transcript { .. } => None,
        }
    }

    /// The event's `seq`, on a transcript; `None` for every other subject.
    #[must_use]
    pub const fn seq(&self) -> Option<i32> {
        match self {
            Self::Transcript { seq, .. } => Some(*seq),
            Self::Item { .. }
            | Self::Requirement { .. }
            | Self::OwnerDocument { .. }
            | Self::Note { .. }
            | Self::Memory { .. } => None,
        }
    }

    /// What a hit of this subject says about its note, event or memory entry (MOD-112 M3 D1,
    /// MOD-167 M1 S10); `None` for an item, a requirement and an owner document.
    #[must_use]
    pub fn about(&self) -> Option<HitAbout> {
        match self {
            Self::Note { item, by_step, .. } => Some(HitAbout::Note {
                item: *item,
                by_step: *by_step,
            }),
            Self::Transcript {
                item,
                run,
                step,
                phase,
                seq,
                kind,
                role,
                ..
            } => Some(HitAbout::Transcript {
                item: *item,
                run: *run,
                step: *step,
                phase: phase.clone(),
                seq: *seq,
                kind: *kind,
                role: *role,
            }),
            Self::Memory {
                kind,
                scope,
                source,
                trusted,
                subject,
                body,
                ..
            } => Some(HitAbout::Memory {
                kind: *kind,
                scope: *scope,
                source: *source,
                trust: source.trust_label(*trusted).to_owned(),
                subject: subject.clone(),
                body: body.clone(),
            }),
            Self::Item { .. } | Self::Requirement { .. } | Self::OwnerDocument { .. } => None,
        }
    }
}

/// The row a point belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Owner {
    /// An item, or the item a document belongs to.
    Item(ItemId),
    /// A requirement.
    Requirement(RequirementId),
    /// A project's or a workspace's own document (MOD-147 M4 D1, ANA-35 §7.5): it belongs to no
    /// item, so the document is its own owner.
    Document(DocumentId),
    /// A note: its points belong to the note, never to its item, so rebuilding an item never
    /// dooms them (MOD-112 M3 D1).
    Note(NoteId),
    /// A run step: a transcript's points belong to the step, so the indexer groups, confirms and
    /// deletes them per step (MOD-112 M3 D1).
    Step(StepId),
    /// A memory entry: its one point belongs to the entry (MOD-167 M1 S3).
    Memory(MemoryEntryId),
}

impl Owner {
    /// The item, when the owner is one; `None` for a note's, a step's and a memory entry's points
    /// too.
    #[must_use]
    pub const fn item(self) -> Option<ItemId> {
        match self {
            Self::Item(id) => Some(id),
            Self::Requirement(_)
            | Self::Document(_)
            | Self::Note(_)
            | Self::Step(_)
            | Self::Memory(_) => None,
        }
    }

    /// The requirement, when the owner is one.
    #[must_use]
    pub const fn requirement(self) -> Option<RequirementId> {
        match self {
            Self::Requirement(id) => Some(id),
            Self::Item(_) | Self::Document(_) | Self::Note(_) | Self::Step(_) | Self::Memory(_) => {
                None
            }
        }
    }

    /// The owner document, when the owner is one (MOD-147 M4 D1).
    #[must_use]
    pub const fn document(self) -> Option<DocumentId> {
        match self {
            Self::Document(id) => Some(id),
            Self::Item(_)
            | Self::Requirement(_)
            | Self::Note(_)
            | Self::Step(_)
            | Self::Memory(_) => None,
        }
    }

    /// The memory entry, when the owner is one (MOD-167 M1 S3).
    #[must_use]
    pub const fn memory(self) -> Option<MemoryEntryId> {
        match self {
            Self::Memory(id) => Some(id),
            Self::Item(_)
            | Self::Requirement(_)
            | Self::Document(_)
            | Self::Note(_)
            | Self::Step(_) => None,
        }
    }
}

/// Where a document point came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentRef {
    /// `document.id`.
    pub id: DocumentId,
    /// `document.kind`, e.g. `summary`.
    pub kind: String,
    /// `document.version`.
    pub version: i32,
    /// Section number within the document, from 0.
    pub chunk: u32,
}

/// One point to write: the text to embed plus what the payload says about it.
#[derive(Debug, Clone, PartialEq)]
pub struct ConceptPoint {
    /// The item, requirement, owner document, note, transcript event or memory entry the point
    /// was built from.
    pub subject: Subject,
    /// The item's or the requirement's key, e.g. `MOD-34` or `R-STO-8`; on an owner document or a
    /// memory entry, the owning project's slug, e.g. `htui` or `@platform` (MOD-147 M4 D4,
    /// MOD-167 M1 S1).
    pub key: String,
    /// The row's project.
    pub project_id: ProjectId,
    /// The row's `updated_at` when this point was built; an owner document's `created_at`.
    pub updated_at: DateTime<Utc>,
    /// Set on document points: an item's documents and every owner-document point. Never on a
    /// requirement's.
    pub document: Option<DocumentRef>,
    /// The text embedded, dense and sparse.
    pub text: String,
}

impl ConceptPoint {
    /// What the point indexes: a requirement, a document section (an item's or an owner's), an
    /// item, a note section, a transcript event section or a memory entry.
    #[must_use]
    pub const fn point_type(&self) -> PointType {
        match (&self.subject, &self.document) {
            (Subject::Requirement { .. }, _) => PointType::Requirement,
            (Subject::Note { .. }, _) => PointType::Note,
            (Subject::Transcript { .. }, _) => PointType::Transcript,
            (Subject::Memory { .. }, _) => PointType::Memory,
            (Subject::Item { .. }, Some(_)) | (Subject::OwnerDocument { .. }, _) => {
                PointType::Document
            }
            (Subject::Item { .. }, None) => PointType::Item,
        }
    }

    /// The point's ID: the item's UUID for an item point; for a document section, a UUID (version
    /// 8) derived from SHA-256 of the document ID and section number, the same derivation for an
    /// item's document and an owner document (MOD-147 M4 D1); for a requirement, one derived the
    /// same way from its ID; for a note section, [`note_point_id`]; for a transcript event's
    /// section, [`event_point_id`], or [`plan_point_id`] for a plan, one per turn (MOD-112 M3 D2);
    /// for a memory entry, [`memory_point_id`] (MOD-167 M1 S3). All stable forever.
    #[must_use]
    pub fn id(&self) -> Uuid {
        match (&self.subject, &self.document) {
            (Subject::Requirement { id, .. }, _) => requirement_point_id(*id),
            (Subject::Note { id, chunk, .. }, _) => note_point_id(*id, *chunk),
            (Subject::Memory { id, .. }, _) => memory_point_id(*id),
            (
                Subject::Transcript {
                    step,
                    turn,
                    kind: EventKind::Plan,
                    ..
                },
                _,
            ) => plan_point_id(*step, *turn),
            (
                Subject::Transcript {
                    step, seq, chunk, ..
                },
                _,
            ) => event_point_id(*step, *seq, *chunk),
            (Subject::Item { .. } | Subject::OwnerDocument { .. }, Some(doc)) => {
                document_point_id(doc.id, doc.chunk)
            }
            // Never built (`owner_document_points` always sets `document`): its first section.
            (Subject::OwnerDocument { id }, None) => document_point_id(*id, 0),
            (Subject::Item { id, .. }, None) => id.0,
        }
    }
}

/// The ID of section `chunk` of document `id`.
#[must_use]
pub fn document_point_id(id: DocumentId, chunk: u32) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"htui-concepts/document\0");
    hasher.update(id.0.as_bytes());
    hasher.update(chunk.to_le_bytes());
    let digest = hasher.finalize();
    let bytes: [u8; 16] = digest[..16].try_into().expect("16 bytes");
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// The ID of requirement `id`'s point. Derived rather than the requirement's own UUID, so it can
/// never meet an item point's (MOD-50 D224).
#[must_use]
pub fn requirement_point_id(id: RequirementId) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"htui-concepts/requirement\0");
    hasher.update(id.0.as_bytes());
    let digest = hasher.finalize();
    let bytes: [u8; 16] = digest[..16].try_into().expect("16 bytes");
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// The ID of section `chunk` of note `id` (MOD-112 M3 D2): its own prefix, so it never meets a
/// document's, a requirement's or an item's.
#[must_use]
pub fn note_point_id(id: NoteId, chunk: u32) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"htui-concepts/note\0");
    hasher.update(id.0.as_bytes());
    hasher.update(chunk.to_le_bytes());
    let digest = hasher.finalize();
    let bytes: [u8; 16] = digest[..16].try_into().expect("16 bytes");
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// The ID of section `chunk` of event `seq` of step `step`, any transcript kind but a plan
/// (MOD-112 M3 D2).
#[must_use]
pub fn event_point_id(step: StepId, seq: i32, chunk: u32) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"htui-concepts/event\0");
    hasher.update(step.0.as_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(chunk.to_le_bytes());
    let digest = hasher.finalize();
    let bytes: [u8; 16] = digest[..16].try_into().expect("16 bytes");
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// The ID of turn `turn`'s plan in step `step` (MOD-112 M3 D2, D4): keyed by the turn, not the
/// `seq`, so a turn's newest plan overwrites its older ones.
#[must_use]
pub fn plan_point_id(step: StepId, turn: i32) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"htui-concepts/plan\0");
    hasher.update(step.0.as_bytes());
    hasher.update(turn.to_le_bytes());
    let digest = hasher.finalize();
    let bytes: [u8; 16] = digest[..16].try_into().expect("16 bytes");
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// The ID of memory entry `id`'s point (MOD-167 M1 S3): its own prefix, so it never meets an
/// item's, a document's, a requirement's, a note's or an event's, and never the entry's own UUID.
/// One point per entry, so nothing else is keyed.
#[must_use]
pub fn memory_point_id(id: MemoryEntryId) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"htui-concepts/memory\0");
    hasher.update(id.0.as_bytes());
    let digest = hasher.finalize();
    let bytes: [u8; 16] = digest[..16].try_into().expect("16 bytes");
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// What the index holds for one point, as the indexer needs it to decide what changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedPoint {
    /// Point ID.
    pub id: Uuid,
    /// Item, document section, requirement, note section, transcript event section or memory
    /// entry.
    pub point_type: PointType,
    /// The item, requirement, owner document, note, step or memory entry it belongs to.
    pub owner: Owner,
    /// The row's `updated_at` when the point was built.
    pub updated_at: DateTime<Utc>,
    /// The item's status when the point was built, on item points and an item's document points;
    /// `None` on an owner document's. Compared on its own because a status move
    /// (`WriteStore::transition`) does not touch `updated_at`.
    pub status: Option<Status>,
    /// The requirement's or the memory entry's version when the point was built, on requirement
    /// and memory points.
    pub version: Option<i32>,
    /// Set on document points.
    pub document_id: Option<DocumentId>,
    /// The event's `seq`, on transcript points (MOD-112 M3 D1): for a plan, which update of its
    /// turn the point holds.
    pub seq: Option<i32>,
}

/// A search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// Free text; exact keys such as `MOD-34` match through the sparse vector.
    pub text: String,
    /// Projects to search. Empty finds nothing: a search is always scoped.
    pub projects: Vec<ProjectId>,
    /// Point types to return; empty means all.
    pub types: Vec<PointType>,
    /// Item statuses to return; empty means all. A requirement has no status, so a non-empty
    /// list leaves requirements out.
    pub statuses: Vec<Status>,
    /// Item resolutions to return; empty means all. Only a closed item and its documents carry
    /// one, so a non-empty list never returns a requirement or an item that is not closed:
    /// `--decisions` asks for `done`, `concluded` and `rejected` (MOD-50 D223).
    pub resolutions: Vec<Resolution>,
    /// Most hits returned.
    pub limit: u64,
}

/// Which arms of the hybrid search [`QdrantStore::search_arms`] runs (MOD-162 P1). Production
/// searches `Hybrid` only, through [`VectorStore::search`]; the other two exist for the retrieval
/// benchmark, so it measures the production request rather than a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchArms {
    /// Both prefetch arms fused by RRF: exactly [`VectorStore::search`].
    Hybrid,
    /// The dense (cosine) arm alone.
    Dense,
    /// The sparse (BM25) arm alone. A query with no sparse term finds nothing.
    Sparse,
}

/// What a note, transcript or memory hit says about its row, so a surface can reveal and label it
/// without a store read (MOD-112 M3 D1, MOD-167 M1 S10).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HitAbout {
    /// A note of `item`.
    Note {
        /// The note's item.
        item: ItemId,
        /// The agent step the note came through; `None` for a person's note.
        by_step: Option<StepId>,
    },
    /// A transcript event of `item`'s run `run`, step `step`.
    Transcript {
        /// The run's item.
        item: ItemId,
        /// The run.
        run: RunId,
        /// The step.
        step: StepId,
        /// The step's phase name.
        phase: String,
        /// The event's `seq`.
        seq: i32,
        /// The event's kind.
        kind: EventKind,
        /// The event's role.
        role: EventRole,
    },
    /// A memory entry (MOD-167 M1 S10): the whole subject and body, so an agent's answer needs no
    /// store read, and who wrote it and how far to trust it (F1 R1).
    Memory {
        /// The entry's kind.
        kind: MemoryKind,
        /// Whose memory it is.
        scope: MemoryScope,
        /// Who wrote the entry.
        source: MemorySource,
        /// The prompt's `trust` label for the entry ([`MemorySource::trust_label`]):
        /// `person-trusted`, `person-written` or `model-written`.
        trust: String,
        /// The entry's subject.
        subject: String,
        /// The entry's body.
        body: String,
    },
}

/// One search result.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// Item, document section, requirement, note section, transcript event section or memory
    /// entry.
    pub point_type: PointType,
    /// The item, the requirement, the owner document itself (MOD-147 M4), the note or the step
    /// (MOD-112 M3), or the memory entry (MOD-167 M1).
    pub owner: Owner,
    /// The point's project (MOD-112 M4 D5): an agent search qualifies keys by it.
    pub project_id: ProjectId,
    /// The item's or the requirement's key; the owning project's slug on an owner document and a
    /// memory entry.
    pub key: String,
    /// The document and its kind, on document hits.
    pub document: Option<(DocumentId, String)>,
    /// The item's resolution, on hits of a closed item and its documents.
    pub resolution: Option<Resolution>,
    /// The requirement's state, on requirement hits.
    pub state: Option<RequirementState>,
    /// Fused rank score; higher is better, comparable only within one search.
    pub score: f32,
    /// The start of the indexed text.
    pub snippet: String,
    /// The note's, the event's or the memory entry's row, on note, transcript and memory hits;
    /// `None` on item, document and requirement hits.
    pub about: Option<HitAbout>,
}

/// One memory point near another (MOD-167 M2 S5): what [`VectorStore::memory_neighbours`] lists.
#[derive(Debug, Clone, PartialEq)]
pub struct Neighbour {
    /// The neighbouring memory entry.
    pub entry: MemoryEntryId,
    /// The neighbour's project.
    pub project_id: ProjectId,
    /// Raw cosine to the asked entry's point, comparable across searches of one embedder, unlike
    /// [`Hit::score`].
    pub cosine: f32,
}

/// The index seam. [`QdrantStore`] is the production one; `MemVectorStore` (test-support) is a
/// fake with the same bookkeeping and a naive search.
///
/// [`VectorStore::memory_neighbours`] and [`VectorStore::embedder`] have one caller, the indexer's
/// neighbour check, which only a lease holder runs (MOD-167 M2 S3).
#[allow(async_fn_in_trait)]
pub trait VectorStore {
    /// Writes points, replacing any with the same ID.
    async fn upsert(&self, points: Vec<ConceptPoint>) -> Result<(), StoreError>;
    /// Removes points by ID; unknown IDs are ignored.
    async fn delete(&self, ids: Vec<Uuid>) -> Result<(), StoreError>;
    /// Every point of one project.
    async fn indexed(&self, project: ProjectId) -> Result<Vec<IndexedPoint>, StoreError>;
    /// The points of one project of the given types; none for an empty list (MOD-112 M3 D10).
    /// The default filters [`VectorStore::indexed`]; [`QdrantStore`] filters in Qdrant, so the
    /// indexer's per-cycle read leaves the transcripts out without reading them.
    async fn indexed_of(
        &self,
        project: ProjectId,
        types: &[PointType],
    ) -> Result<Vec<IndexedPoint>, StoreError> {
        if types.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .indexed(project)
            .await?
            .into_iter()
            .filter(|p| types.contains(&p.point_type))
            .collect())
    }
    /// Hybrid search.
    async fn search(&self, query: &SearchQuery) -> Result<Vec<Hit>, StoreError>;
    /// The model this store's dense vectors come from, which a neighbour check is recorded under
    /// (MOD-167 M2 S7).
    fn embedder(&self) -> EmbedderIdentity;
    /// The (at most `limit`) memory points of `projects` nearest to memory entry `entry`'s own
    /// point, highest raw cosine first, with no score floor (MOD-167 M2 S5). The entry's own point
    /// is never listed. `Some` of an empty list for an empty `projects` or a `limit` of 0, which
    /// ask nothing. `None` when the store holds no point for the entry (MOD-167 M2 F1): that is
    /// "cannot say", not "nothing near", and both stores answer it alike, so the caller skips the
    /// entry and asks again at its next pass.
    async fn memory_neighbours(
        &self,
        entry: MemoryEntryId,
        projects: &[ProjectId],
        limit: u64,
    ) -> Result<Option<Vec<Neighbour>>, StoreError>;
}

fn backend(context: &str, e: impl std::fmt::Display) -> StoreError {
    StoreError::Backend(format!("qdrant: {context}: {e}"))
}

/// gRPC `PERMISSION_DENIED` (7) and `UNAUTHENTICATED` (16): Qdrant's answers to a missing or
/// wrong API key.
const REFUSING_GRPC_CODES: [i32; 2] = [7, 16];

/// gRPC `ALREADY_EXISTS`: Qdrant's answer to creating a collection another call created first.
const ALREADY_EXISTS_GRPC_CODE: i32 = 6;

/// gRPC `NOT_FOUND`: Qdrant's answer to a by-id query for a point it does not hold (and, as the
/// same status, to a query of a collection that is gone).
const NOT_FOUND_GRPC_CODE: i32 = 5;

/// Whether Qdrant answered `e` with gRPC `NOT_FOUND`, read from the status code and not the
/// message text.
fn is_not_found(e: &QdrantError) -> bool {
    matches!(e, QdrantError::ResponseError { status }
        if i32::from(status.code()) == NOT_FOUND_GRPC_CODE)
}

/// A failed call to Qdrant: [`QDRANT_REFUSED`] when Qdrant answered and refused the credentials,
/// [`backend`]'s text otherwise.
fn qdrant(context: &str, e: QdrantError) -> StoreError {
    let grpc_code = match &e {
        QdrantError::ResponseError { status } => Some(i32::from(status.code())),
        _ => None,
    };
    qdrant_with_code(context, grpc_code, e)
}

/// [`qdrant`] once the gRPC code is read (`tonic::Status` is not constructible here, so the tests
/// come in at this level).
fn qdrant_with_code(
    context: &str,
    grpc_code: Option<i32>,
    e: impl std::fmt::Display,
) -> StoreError {
    if grpc_code.is_some_and(|code| REFUSING_GRPC_CODES.contains(&code)) {
        StoreError::Backend(format!(
            "{QDRANT_REFUSED}: {context}: {e}; check the Qdrant API key in Settings > Qdrant"
        ))
    } else {
        backend(context, e)
    }
}

/// Whether `err` is a [`StoreError::Backend`] whose message is `prefix`, `: ` and the rest.
fn prefixed(err: &StoreError, prefix: &str) -> bool {
    matches!(err, StoreError::Backend(message)
        if message.strip_prefix(prefix).is_some_and(|rest| rest.starts_with(": ")))
}

/// Whether `err` is [`QdrantStore::connect`]'s refusal of a collection holding another width or
/// another embedder's vectors (review L3): Qdrant answered, so it is not "cannot reach", and only
/// rebuilding the collection clears it, so retrying sooner does not help.
///
/// Read from the message, not a variant: `StoreError` is `htui-core`'s, shared by every store and
/// matched across the workspace, and this is the one error of one backend that needs telling
/// apart. [`EMBEDDER_MISMATCH`] is the single spelling both sides use.
#[must_use]
pub fn is_embedder_mismatch(err: &StoreError) -> bool {
    prefixed(err, EMBEDDER_MISMATCH)
}

/// Whether `err` is Qdrant refusing this client's credentials ([`QDRANT_REFUSED`], review R1 M2):
/// Qdrant answered, so it is not "cannot reach", and retrying with the same key does not help.
#[must_use]
pub fn is_qdrant_refused(err: &StoreError) -> bool {
    prefixed(err, QDRANT_REFUSED)
}

/// Whether `err` is a search's embedder failing on the query ([`QUERY_EMBED_FAILED`], review R1
/// M2): the model's failure, not Qdrant's.
#[must_use]
pub fn is_query_embed_failure(err: &StoreError) -> bool {
    prefixed(err, QUERY_EMBED_FAILED)
}

/// Set once the process has warned that its Qdrant keeps no collection metadata, so that warning
/// is said once, not on every connect.
static UNSTAMPED_WARNED: AtomicBool = AtomicBool::new(false);

/// What `ensure_collection` does with a collection that already exists.
#[derive(Debug, PartialEq, Eq)]
enum Existing {
    /// Its `dense` width and its recorded embedder are this one's.
    Matches,
    /// Its `dense` width is right and it records no embedder (every pre-MOD-68 index): record
    /// this one, and only this one (MOD-144 R1): its payload layout is unknown, so the next
    /// connect finds it missing and rebuilds once. Safe because fastembed's vectors are the rten
    /// embedder's (`docs/ANA-23.md` §5.6). Never dropped (MOD-144 PD2): a Qdrant that keeps no
    /// metadata would otherwise drop the index on every connect.
    Stamp,
    /// Its embedder is this one's, and its payload stamp is missing, not a number or older than
    /// [`PAYLOAD_SCHEMA`] (MOD-144 Decision B): drop it, create it again, let the next sync refill
    /// it. A newer stamp is refused instead (R1): dropping it would throw a newer htui's index
    /// away, and the two would drop each other's on every connect.
    Rebuild,
}

/// Whether a collection holding `dense_size`-wide `dense` vectors, `stored` as its `embedder`
/// metadata and `payload` as its payload stamp can be used by an embedder `mine` of width `dim`
/// (MOD-68 D8, MOD-144 Decision B). The width is checked first (A-10): a collection of the wrong
/// width is refused even when it records nothing, so it is never stamped and then failed on every
/// upsert. Only a collection recording **this** embedder is rebuilt for its payload stamp, and
/// only for an older or missing one: a newer one is refused (R1).
fn check_existing(
    collection: &str,
    dense_size: Option<u64>,
    stored: Option<serde_json::Value>,
    payload: Option<serde_json::Value>,
    mine: &EmbedderIdentity,
    dim: usize,
) -> Result<Existing, StoreError> {
    let refuse = |what: String| {
        StoreError::Backend(format!(
            "{EMBEDDER_MISMATCH}: collection `{collection}` {what}; delete collection \
             `{collection}` and run `htui --index-items` to rebuild it"
        ))
    };
    match dense_size {
        None => return Err(refuse("has no `dense` vector".to_owned())),
        Some(found) if found != dim as u64 => {
            return Err(refuse(format!(
                "holds {found}-wide `dense` vectors, but this htui embeds {dim}-wide ones"
            )));
        }
        Some(_) => {}
    }
    let Some(stored) = stored else {
        return Ok(Existing::Stamp);
    };
    let theirs = match EmbedderIdentity::deserialize(&stored) {
        Ok(id) if id == *mine => {
            return match payload.as_ref().and_then(serde_json::Value::as_u64) {
                Some(PAYLOAD_SCHEMA) => Ok(Existing::Matches),
                Some(newer) if newer > PAYLOAD_SCHEMA => Err(StoreError::Backend(format!(
                    "{EMBEDDER_MISMATCH}: collection `{collection}` is an index written by a \
                     newer htui (payload schema {newer} > {PAYLOAD_SCHEMA}); upgrade htui or \
                     delete collection `{collection}`"
                ))),
                _ => Ok(Existing::Rebuild),
            };
        }
        Ok(id) => id.to_string(),
        Err(_) => stored.to_string(),
    };
    Err(refuse(format!(
        "holds vectors from {theirs}, but this htui embeds with {mine}"
    )))
}

/// The width of the collection's `dense` vector; `None` when it has no such named vector.
fn dense_size(info: &CollectionInfo) -> Option<u64> {
    let params = info.config.as_ref()?.params.as_ref()?;
    match params.vectors_config.as_ref()?.config.as_ref()? {
        vectors_config::Config::ParamsMap(named) => named.map.get(DENSE).map(|p| p.size),
        vectors_config::Config::Params(_) => None,
    }
}

/// The start of `text`, whitespace folded and control characters dropped: item and document
/// bodies are often agent-written, and a snippet ends up printed to a terminal.
fn snippet(text: &str) -> String {
    let flat: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    match flat.char_indices().nth(SNIPPET_CHARS) {
        Some((cut, _)) => format!("{}…", &flat[..cut]),
        None => flat,
    }
}

/// The payload of a point, as Qdrant stores it.
fn payload(point: &ConceptPoint) -> HashMap<String, Value> {
    let mut p = HashMap::from([
        (TYPE.to_owned(), Value::from(point.point_type().as_str())),
        (KEY.to_owned(), Value::from(point.key.clone())),
        (
            PROJECT_ID.to_owned(),
            Value::from(point.project_id.0.to_string()),
        ),
        (
            UPDATED_AT.to_owned(),
            Value::from(point.updated_at.to_rfc3339()),
        ),
        (SNIPPET.to_owned(), Value::from(snippet(&point.text))),
    ]);
    match &point.subject {
        Subject::Item {
            id,
            kind_id,
            status,
            resolution,
        } => {
            p.insert(ITEM_ID.to_owned(), Value::from(id.0.to_string()));
            p.insert(KIND_ID.to_owned(), Value::from(kind_id.0.to_string()));
            p.insert(STATUS.to_owned(), Value::from(status.as_str()));
            // Absent, not null, on an item that is not closed: a resolution filter then leaves it
            // out the same way it leaves out a requirement.
            if let Some(r) = resolution {
                p.insert(RESOLUTION.to_owned(), Value::from(r.as_str()));
            }
            // An item's documents and owner documents write these keys; a requirement point never
            // does.
            if let Some(doc) = &point.document {
                insert_document(&mut p, doc);
            }
        }
        // MOD-147 M4 D2: the document, and no item: no `item_id`, `kind_id`, `status` or
        // `resolution`, so a status or resolution filter leaves it out as it does a requirement.
        // MOD-147 M4 R1 Nit: `document_id` written once, by the document reference, or alone
        // when the point has none, so the point still names its document.
        Subject::OwnerDocument { id } => match &point.document {
            Some(doc) => insert_document(&mut p, doc),
            None => {
                p.insert(DOCUMENT_ID.to_owned(), Value::from(id.0.to_string()));
            }
        },
        Subject::Requirement {
            id,
            area_code,
            priority,
            state,
            version,
        } => {
            p.insert(REQUIREMENT_ID.to_owned(), Value::from(id.0.to_string()));
            p.insert(AREA_CODE.to_owned(), Value::from(area_code.clone()));
            p.insert(PRIORITY.to_owned(), Value::from(priority.as_str()));
            p.insert(STATE.to_owned(), Value::from(state.as_str()));
            p.insert(VERSION.to_owned(), Value::from(i64::from(*version)));
        }
        // MOD-112 M3 D3: the note and its item, the step an agent's note came through (absent on
        // a person's), and the section; no status or resolution, so either filter leaves it out.
        Subject::Note {
            id,
            item,
            by_step,
            chunk,
        } => {
            p.insert(ITEM_ID.to_owned(), Value::from(item.0.to_string()));
            p.insert(NOTE_ID.to_owned(), Value::from(id.0.to_string()));
            if let Some(step) = by_step {
                p.insert(VIA_STEP_ID.to_owned(), Value::from(step.0.to_string()));
            }
            p.insert(CHUNK.to_owned(), Value::from(i64::from(*chunk)));
        }
        // MOD-112 M3 D3: where the event sits (item, run, step, phase, seq, turn) and what it is;
        // no status or resolution either.
        Subject::Transcript {
            item,
            run,
            step,
            phase,
            seq,
            turn,
            kind,
            role,
            chunk,
        } => {
            p.insert(ITEM_ID.to_owned(), Value::from(item.0.to_string()));
            p.insert(RUN_ID.to_owned(), Value::from(run.0.to_string()));
            p.insert(STEP_ID.to_owned(), Value::from(step.0.to_string()));
            p.insert(PHASE.to_owned(), Value::from(phase.clone()));
            p.insert(SEQ.to_owned(), Value::from(i64::from(*seq)));
            p.insert(TURN.to_owned(), Value::from(i64::from(*turn)));
            p.insert(EVENT_KIND.to_owned(), Value::from(kind.as_str()));
            p.insert(ROLE.to_owned(), Value::from(role.as_str()));
            p.insert(CHUNK.to_owned(), Value::from(i64::from(*chunk)));
        }
        // MOD-167 M1 S1: the entry, its version, kind and scope, and the whole subject and body;
        // F1 R1: its source and `trust` label, as the prompt renders them; no `item_id`, `status`,
        // `resolution` or `state` (`memory_state` is its own key), so a status or resolution filter
        // leaves it out as it does a note.
        Subject::Memory {
            id,
            kind,
            scope,
            version,
            source,
            trusted,
            subject,
            body,
        } => {
            p.insert(MEMORY_ID.to_owned(), Value::from(id.0.to_string()));
            p.insert(VERSION.to_owned(), Value::from(i64::from(*version)));
            p.insert(MEMORY_KIND.to_owned(), Value::from(kind.as_str()));
            p.insert(MEMORY_STATE.to_owned(), Value::from("active"));
            p.insert(MEMORY_SOURCE.to_owned(), Value::from(source.as_str()));
            p.insert(
                MEMORY_TRUST.to_owned(),
                Value::from(source.trust_label(*trusted)),
            );
            p.insert(SCOPE.to_owned(), Value::from(scope.as_str()));
            p.insert(SUBJECT.to_owned(), Value::from(subject.clone()));
            p.insert(BODY.to_owned(), Value::from(body.clone()));
        }
    }
    p
}

/// A document point's own keys: which document, its kind and version, and the section.
fn insert_document(p: &mut HashMap<String, Value>, doc: &DocumentRef) {
    p.insert(DOCUMENT_ID.to_owned(), Value::from(doc.id.0.to_string()));
    p.insert(DOC_KIND.to_owned(), Value::from(doc.kind.clone()));
    p.insert(DOC_VERSION.to_owned(), Value::from(i64::from(doc.version)));
    p.insert(CHUNK.to_owned(), Value::from(i64::from(doc.chunk)));
}

fn text_of<'a>(payload: &'a HashMap<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str).map(String::as_str)
}

fn uuid_of(payload: &HashMap<String, Value>, key: &str) -> Option<Uuid> {
    text_of(payload, key).and_then(|s| Uuid::from_str(s).ok())
}

fn point_uuid(id: Option<&PointId>) -> Option<Uuid> {
    match id?.point_id_options.as_ref()? {
        PointIdOptions::Uuid(s) => Uuid::from_str(s).ok(),
        PointIdOptions::Num(_) => None,
    }
}

/// The owner a payload names, by its type: a requirement point names a requirement, an item point
/// an item, a document point its item when it has an `item_id`, else the document itself
/// (MOD-147 M4 D2: a project's or a workspace's own document), a note point its note, a
/// transcript point its step (MOD-112 M3 D1) and a memory point its entry (MOD-167 M1 S1).
fn owner_of(point_type: PointType, payload: &HashMap<String, Value>) -> Option<Owner> {
    Some(match point_type {
        PointType::Requirement => {
            Owner::Requirement(RequirementId(uuid_of(payload, REQUIREMENT_ID)?))
        }
        PointType::Item => Owner::Item(ItemId(uuid_of(payload, ITEM_ID)?)),
        PointType::Document => match uuid_of(payload, ITEM_ID) {
            Some(item) => Owner::Item(ItemId(item)),
            None if payload.contains_key(ITEM_ID) => return None,
            None => Owner::Document(DocumentId(uuid_of(payload, DOCUMENT_ID)?)),
        },
        PointType::Note => Owner::Note(NoteId(uuid_of(payload, NOTE_ID)?)),
        PointType::Transcript => Owner::Step(StepId(uuid_of(payload, STEP_ID)?)),
        PointType::Memory => Owner::Memory(MemoryEntryId(uuid_of(payload, MEMORY_ID)?)),
    })
}

fn integer_of(payload: &HashMap<String, Value>, key: &str) -> Option<i32> {
    i32::try_from(payload.get(key)?.as_integer()?).ok()
}

/// What a note, transcript or memory payload says about its row; `None` for every other type, and
/// for a payload missing a key its type always writes.
fn about_of(point_type: PointType, payload: &HashMap<String, Value>) -> Option<HitAbout> {
    match point_type {
        PointType::Note => Some(HitAbout::Note {
            item: ItemId(uuid_of(payload, ITEM_ID)?),
            by_step: uuid_of(payload, VIA_STEP_ID).map(StepId),
        }),
        PointType::Transcript => Some(HitAbout::Transcript {
            item: ItemId(uuid_of(payload, ITEM_ID)?),
            run: RunId(uuid_of(payload, RUN_ID)?),
            step: StepId(uuid_of(payload, STEP_ID)?),
            phase: text_of(payload, PHASE)?.to_owned(),
            seq: integer_of(payload, SEQ)?,
            kind: parsed(payload, EVENT_KIND)?,
            role: parsed(payload, ROLE)?,
        }),
        PointType::Memory => Some(HitAbout::Memory {
            kind: parsed(payload, MEMORY_KIND)?,
            scope: parsed(payload, SCOPE)?,
            source: parsed(payload, MEMORY_SOURCE)?,
            trust: text_of(payload, MEMORY_TRUST)?.to_owned(),
            subject: text_of(payload, SUBJECT)?.to_owned(),
            body: text_of(payload, BODY)?.to_owned(),
        }),
        PointType::Item | PointType::Document | PointType::Requirement => None,
    }
}

fn parsed<T: FromStr>(payload: &HashMap<String, Value>, key: &str) -> Option<T> {
    text_of(payload, key).and_then(|s| T::from_str(s).ok())
}

fn indexed_point(id: Option<&PointId>, payload: &HashMap<String, Value>) -> Option<IndexedPoint> {
    let point_type = PointType::parse(text_of(payload, TYPE)?)?;
    let owner = owner_of(point_type, payload)?;
    // An item's points carry its status; an owner document has none (MOD-147 M4 D2).
    // Notes and transcripts have neither (MOD-112 M3 D1); a memory entry has a version
    // (MOD-167 M1 S1).
    let (status, version) = match owner {
        Owner::Requirement(_) | Owner::Memory(_) => (None, Some(integer_of(payload, VERSION)?)),
        Owner::Item(_) => (Some(parsed(payload, STATUS)?), None),
        Owner::Document(_) | Owner::Note(_) | Owner::Step(_) => (None, None),
    };
    // A transcript point always carries its event's `seq` (MOD-112 M3 D1).
    let seq = match point_type {
        PointType::Transcript => Some(integer_of(payload, SEQ)?),
        PointType::Item
        | PointType::Document
        | PointType::Requirement
        | PointType::Note
        | PointType::Memory => None,
    };
    Some(IndexedPoint {
        id: point_uuid(id)?,
        point_type,
        owner,
        updated_at: DateTime::parse_from_rfc3339(text_of(payload, UPDATED_AT)?)
            .ok()?
            .with_timezone(&Utc),
        status,
        version,
        document_id: uuid_of(payload, DOCUMENT_ID).map(DocumentId),
        seq,
    })
}

fn hit(payload: &HashMap<String, Value>, score: f32) -> Option<Hit> {
    let document = match (uuid_of(payload, DOCUMENT_ID), text_of(payload, DOC_KIND)) {
        (Some(id), Some(kind)) => Some((DocumentId(id), kind.to_owned())),
        _ => None,
    };
    let point_type = PointType::parse(text_of(payload, TYPE)?)?;
    let about = match point_type {
        PointType::Note | PointType::Transcript | PointType::Memory => {
            Some(about_of(point_type, payload)?)
        }
        PointType::Item | PointType::Document | PointType::Requirement => None,
    };
    Some(Hit {
        point_type,
        owner: owner_of(point_type, payload)?,
        project_id: uuid_of(payload, PROJECT_ID).map(ProjectId)?,
        key: text_of(payload, KEY)?.to_owned(),
        document,
        resolution: parsed(payload, RESOLUTION),
        state: parsed(payload, STATE),
        score,
        snippet: text_of(payload, SNIPPET).unwrap_or_default().to_owned(),
        about,
    })
}

/// The filter a search applies: its projects, and its types, statuses and resolutions when given.
fn search_filter(query: &SearchQuery) -> Filter {
    let mut must = vec![Condition::matches(
        PROJECT_ID,
        query
            .projects
            .iter()
            .map(|p| p.0.to_string())
            .collect::<Vec<_>>(),
    )];
    if !query.types.is_empty() {
        must.push(Condition::matches(
            TYPE,
            query
                .types
                .iter()
                .map(|t| t.as_str().to_owned())
                .collect::<Vec<_>>(),
        ));
    }
    if !query.statuses.is_empty() {
        must.push(Condition::matches(
            STATUS,
            query
                .statuses
                .iter()
                .map(|s| s.as_str().to_owned())
                .collect::<Vec<_>>(),
        ));
    }
    // A point without the key fails the match, so this also leaves out requirements and every
    // item that is not closed (MOD-50 D223).
    if !query.resolutions.is_empty() {
        must.push(Condition::matches(
            RESOLUTION,
            query
                .resolutions
                .iter()
                .map(|r| r.as_str().to_owned())
                .collect::<Vec<_>>(),
        ));
    }
    Filter::must(must)
}

/// The request [`VectorStore::memory_neighbours`] sends, or `None` when it would find nothing (no
/// project, or a `limit` of 0). Pure, so the request shape is unit-tested (MOD-167 M2 S5).
///
/// A nearest query by the entry's own point on the dense vector alone, so Qdrant scores by its
/// `Distance::Cosine` with no prefetch, fusion or sparse arm. Its filter keeps memory points of
/// `projects` and leaves out the entry's own point, which Qdrant leaves out of a by-id query
/// itself: this is the second guard. The point id goes as a string, as an upsert sends it, because
/// qdrant-client's `uuid` feature is off.
fn neighbour_request(
    collection: &str,
    entry: MemoryEntryId,
    projects: &[ProjectId],
    limit: u64,
) -> Option<QueryPoints> {
    if projects.is_empty() || limit == 0 {
        return None;
    }
    let own = memory_point_id(entry).to_string();
    let filter = Filter {
        must: vec![
            Condition::matches(TYPE, PointType::Memory.as_str().to_owned()),
            Condition::matches(
                PROJECT_ID,
                projects.iter().map(|p| p.0.to_string()).collect::<Vec<_>>(),
            ),
        ],
        must_not: vec![Condition::has_id([own.clone()])],
        ..Filter::default()
    };
    Some(
        QueryPointsBuilder::new(collection)
            .query(Query::new_nearest(VectorInput::new_id(own)))
            .using(DENSE)
            .filter(filter)
            .limit(limit)
            .with_payload(true)
            .build(),
    )
}

/// The request one search sends, or `None` when it would find nothing (a `Sparse` search with
/// no term, or a dense arm with no vector). Pure, so the request shape is unit-tested.
fn search_request(
    collection: &str,
    query: &SearchQuery,
    dense: Option<Vec<f32>>,
    sparse: Vec<(u32, f32)>,
    arms: SearchArms,
) -> Option<QueryPoints> {
    match arms {
        SearchArms::Hybrid => {
            let dense = dense?;
            let filter = search_filter(query);
            // Each arm fetches more than the final limit so the fusion has overlap to work with.
            let depth = query.limit.saturating_mul(4).max(20);
            let mut request = QueryPointsBuilder::new(collection)
                .add_prefetch(
                    PrefetchQueryBuilder::default()
                        .query(Query::new_nearest(dense))
                        .using(DENSE)
                        .filter(filter.clone())
                        .limit(depth),
                )
                .query(Query::new_fusion(Fusion::Rrf))
                .filter(filter.clone())
                .limit(query.limit)
                .with_payload(true);
            if !sparse.is_empty() {
                request = request.add_prefetch(
                    PrefetchQueryBuilder::default()
                        .query(Query::from(sparse))
                        .using(SPARSE)
                        .filter(filter)
                        .limit(depth),
                );
            }
            Some(request.build())
        }
        SearchArms::Dense => Some(
            QueryPointsBuilder::new(collection)
                .query(Query::new_nearest(dense?))
                .using(DENSE)
                .filter(search_filter(query))
                .limit(query.limit)
                .with_payload(true)
                .build(),
        ),
        SearchArms::Sparse => {
            if sparse.is_empty() {
                return None;
            }
            Some(
                QueryPointsBuilder::new(collection)
                    .query(Query::from(sparse))
                    .using(SPARSE)
                    .filter(search_filter(query))
                    .limit(query.limit)
                    .with_payload(true)
                    .build(),
            )
        }
    }
}

fn sparse_pairs(v: &SparseVector) -> Vec<(u32, f32)> {
    v.indices
        .iter()
        .copied()
        .zip(v.values.iter().copied())
        .collect()
}

/// The Qdrant-backed index.
pub struct QdrantStore<E> {
    client: Qdrant,
    embedder: E,
    collection: String,
}

impl<E> std::fmt::Debug for QdrantStore<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QdrantStore")
            .field("collection", &self.collection)
            .finish_non_exhaustive()
    }
}

impl<E: DenseEmbedder> QdrantStore<E> {
    /// Connects to `collection` ([`IndexedCollection::name`]), creating it and its payload indexes
    /// on first use.
    ///
    /// # Errors
    /// [`StoreError::Backend`] when Qdrant cannot be reached, and `embedder mismatch` when the
    /// collection holds another width or another embedder's vectors (MOD-68 D8); one that records
    /// no embedder is stamped with this one's [`identity`](DenseEmbedder::identity) alone. One
    /// recording this embedder under an older payload stamp (or none) is dropped and recreated
    /// empty (MOD-144 Decision B); the next `Indexer::sync` refills it. A newer payload stamp is
    /// `embedder mismatch` too (R1): a newer htui wrote it, and it is never dropped.
    pub async fn connect(
        settings: &QdrantSettings,
        embedder: E,
        collection: &IndexedCollection,
    ) -> Result<Self, StoreError> {
        Self::connect_to(settings, embedder, &collection.name()).await
    }

    /// As [`connect`](Self::connect), to a collection by name (tests use a throwaway one).
    ///
    /// # Errors
    /// As [`connect`](Self::connect).
    pub async fn connect_to(
        settings: &QdrantSettings,
        embedder: E,
        collection: &str,
    ) -> Result<Self, StoreError> {
        let store = Self::new(settings, embedder, collection)?;
        store.ensure_collection().await?;
        Ok(store)
    }

    /// Opens `collection` for reading only (MOD-92 G8): `Ok(None)` when it does not exist.
    /// Creates no collection, no payload index, and stamps nothing: an unstamped collection of the
    /// right width is searched as it is (what `connect` would have stamped). The width and embedder
    /// check is `connect`'s own.
    ///
    /// # Errors
    /// [`StoreError::Backend`] when Qdrant cannot be reached, and `embedder mismatch`
    /// ([`is_embedder_mismatch`]) for another width or another embedder's vectors.
    pub async fn open_existing(
        settings: &QdrantSettings,
        embedder: E,
        collection: &IndexedCollection,
    ) -> Result<Option<Self>, StoreError> {
        Self::open_existing_to(settings, embedder, &collection.name()).await
    }

    /// As [`open_existing`](Self::open_existing), on a collection by name (tests use a throwaway one).
    ///
    /// # Errors
    /// As [`open_existing`](Self::open_existing).
    pub async fn open_existing_to(
        settings: &QdrantSettings,
        embedder: E,
        collection: &str,
    ) -> Result<Option<Self>, StoreError> {
        match ExistingCollection::find_in(settings, collection).await? {
            Some(found) => found.open(embedder).await.map(Some),
            None => Ok(None),
        }
    }

    /// The client and the store, before any call to Qdrant.
    fn new(settings: &QdrantSettings, embedder: E, collection: &str) -> Result<Self, StoreError> {
        Ok(Self {
            client: client(settings)?,
            embedder,
            collection: collection.to_owned(),
        })
    }

    /// Drops the collection. For tests, and `check_collection`'s rebuild (MOD-144 Decision B).
    pub async fn drop_collection(&self) -> Result<(), StoreError> {
        self.client
            .delete_collection(&self.collection)
            .await
            .map_err(|e| qdrant("delete collection", e))?;
        Ok(())
    }

    async fn ensure_collection(&self) -> Result<(), StoreError> {
        let exists = self
            .client
            .collection_exists(&self.collection)
            .await
            .map_err(|e| qdrant("collection exists", e))?;
        // A create can lose to another one between the check and the create: two htui processes
        // starting on a fresh Qdrant, or a retry after a create the client gave up on and the
        // server finished. The collection is then checked as one that existed.
        let created = !exists && self.create_collection().await?;
        if !created {
            self.check_collection().await?;
        }
        // Every time, not only on creation: re-creating an existing index is a no-op in Qdrant, and
        // a first run that died between the collection and its indexes is repaired here.
        for field in [TYPE, PROJECT_ID, STATUS, RESOLUTION, ITEM_ID] {
            self.client
                .create_field_index(
                    CreateFieldIndexCollectionBuilder::new(
                        &self.collection,
                        field,
                        FieldType::Keyword,
                    )
                    .wait(true),
                )
                .await
                .map_err(|e| qdrant("create payload index", e))?;
        }
        Ok(())
    }

    /// Refuses an existing collection of another width or another embedder, or of a newer payload
    /// layout, records this embedder in one that records none (MOD-68 D8), and drops and
    /// recreates one whose payload stamp is older than [`PAYLOAD_SCHEMA`] or missing (MOD-144
    /// Decision B).
    async fn check_collection(&self) -> Result<(), StoreError> {
        match self.existing().await? {
            Existing::Matches => {}
            Existing::Rebuild => {
                // Read again right before the drop (R1): another process that rebuilt it since
                // the read above has left it current, and dropping it now would throw its work
                // away. It narrows the window; it cannot close it, as Qdrant has no lock.
                if self.existing().await? == Existing::Matches {
                    return Ok(());
                }
                tracing::info!(
                    collection = %self.collection,
                    payload_schema = PAYLOAD_SCHEMA,
                    "payload schema changed: rebuilding the collection"
                );
                self.drop_collection().await?;
                if let Err(error) = self.create_collection().await {
                    // Another process dropped and recreated it first: accept theirs if it is
                    // current now.
                    if self
                        .client
                        .collection_exists(&self.collection)
                        .await
                        .unwrap_or(false)
                        && self.existing().await? == Existing::Matches
                    {
                        return Ok(());
                    }
                    return Err(error);
                }
            }
            Existing::Stamp => {
                let mine = self.embedder.identity();
                // Qdrant merges an update's metadata into the collection's: the stamp adds its key
                // and leaves any other (observed on 1.19.1 over gRPC and REST; `qdrant_live`'s
                // `stamping_keeps_the_collections_other_metadata`). Two processes stamping at once
                // write the same value.
                self.client
                    .update_collection(
                        UpdateCollectionBuilder::new(&self.collection)
                            .metadata(self.stamp_metadata()?),
                    )
                    .await
                    .map_err(|e| qdrant("stamp embedder", e))?;
                if self.stamp_reads_back().await {
                    tracing::info!(
                        collection = %self.collection,
                        identity = %mine,
                        "stamped the collection's embedder"
                    );
                } else if !UNSTAMPED_WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tracing::warn!(
                        collection = %self.collection,
                        "this Qdrant does not keep collection metadata: the embedder check is off \
                         for it, and a collection of another model's vectors would be searched \
                         as this one's"
                    );
                }
            }
        }
        Ok(())
    }

    /// What an existing collection is to this embedder, read and never written: refuses another
    /// width or another embedder (MOD-68 D8). Shared by `check_collection` and `open_existing_to`.
    async fn existing(&self) -> Result<Existing, StoreError> {
        read_existing(
            &self.client,
            &self.collection,
            &self.embedder.identity(),
            self.embedder.dim(),
        )
        .await
    }

    /// Whether the collection now records an embedder. A Qdrant that predates collection
    /// metadata accepts the update and drops it, and a failed read is counted the same way.
    async fn stamp_reads_back(&self) -> bool {
        self.client
            .collection_info(&self.collection)
            .await
            .ok()
            .and_then(|info| info.result?.config)
            .is_some_and(|config| config.metadata.contains_key(EMBEDDER_KEY))
    }

    /// `{EMBEDDER_KEY: identity, PAYLOAD_SCHEMA_KEY: PAYLOAD_SCHEMA}`, the collection metadata this
    /// embedder writes on a create.
    fn metadata(&self) -> Result<HashMap<String, serde_json::Value>, StoreError> {
        let mut metadata = self.stamp_metadata()?;
        metadata.insert(
            PAYLOAD_SCHEMA_KEY.to_owned(),
            serde_json::Value::from(PAYLOAD_SCHEMA),
        );
        Ok(metadata)
    }

    /// `{EMBEDDER_KEY: identity}`, what a stamp writes on a collection that records no embedder
    /// (MOD-144 R1): not the payload layout, which an htui that recorded no embedder did not
    /// write, so the next connect rebuilds the collection once under this one.
    fn stamp_metadata(&self) -> Result<HashMap<String, serde_json::Value>, StoreError> {
        let identity = serde_json::to_value(self.embedder.identity())
            .map_err(|e| backend("embedder identity", e))?;
        Ok(HashMap::from([(EMBEDDER_KEY.to_owned(), identity)]))
    }

    /// Creates the collection: `Ok(true)`, or `Ok(false)` when another call created it first.
    async fn create_collection(&self) -> Result<bool, StoreError> {
        let mut dense = VectorsConfigBuilder::default();
        dense.add_named_vector_params(
            DENSE,
            VectorParamsBuilder::new(self.embedder.dim() as u64, Distance::Cosine),
        );
        let mut sparse = SparseVectorsConfigBuilder::default();
        sparse.add_named_vector_params(
            SPARSE,
            SparseVectorParamsBuilder::default().modifier(Modifier::Idf),
        );
        let created = self
            .client
            .create_collection(
                CreateCollectionBuilder::new(&self.collection)
                    .vectors_config(dense)
                    .sparse_vectors_config(sparse)
                    .metadata(self.metadata()?),
            )
            .await;
        match created {
            Ok(_) => Ok(true),
            Err(QdrantError::ResponseError { status })
                if i32::from(status.code()) == ALREADY_EXISTS_GRPC_CODE =>
            {
                Ok(false)
            }
            Err(e) => Err(qdrant("create collection", e)),
        }
    }

    /// [`VectorStore::search`] with a choice of arms. `Hybrid` is that search byte for byte;
    /// `Dense` and `Sparse` send that arm's prefetch query as the top-level query, with the same
    /// vector, the same filter and `limit = query.limit`. `Sparse` embeds nothing.
    ///
    /// # Errors
    /// As [`VectorStore::search`]: [`QUERY_EMBED_FAILED`] when the model fails (not for
    /// `Sparse`), and a Qdrant error.
    pub async fn search_arms(
        &self,
        query: &SearchQuery,
        arms: SearchArms,
    ) -> Result<Vec<Hit>, StoreError> {
        if query.projects.is_empty() || query.limit == 0 {
            return Ok(Vec::new());
        }
        let dense = if arms == SearchArms::Sparse {
            None
        } else {
            let embed_failed = |e: &dyn std::fmt::Display| {
                StoreError::Backend(format!("{QUERY_EMBED_FAILED}: {e}"))
            };
            Some(
                self.embedder
                    .embed(vec![query.text.clone()])
                    .await
                    .map_err(|e| embed_failed(&e))?
                    .pop()
                    .ok_or_else(|| embed_failed(&"no vector for the query"))?,
            )
        };
        let sparse = sparse_pairs(&bm25::query_vector(&query.text));
        let Some(request) = search_request(&self.collection, query, dense, sparse, arms) else {
            return Ok(Vec::new());
        };
        let response = self
            .client
            .query(request)
            .await
            .map_err(|e| qdrant("query", e))?;
        Ok(response
            .result
            .iter()
            .filter_map(|p| hit(&p.payload, p.score))
            .collect())
    }
}

/// What an existing `collection` is to an embedder `mine` of width `dim`, read through `client`
/// and never written (MOD-68 D8, MOD-160 D3): [`check_existing`] over the collection's info. No
/// embedder is needed, so [`ExistingCollection::check`] runs it before the model is loaded.
async fn read_existing(
    client: &Qdrant,
    collection: &str,
    mine: &EmbedderIdentity,
    dim: usize,
) -> Result<Existing, StoreError> {
    let info = client
        .collection_info(collection)
        .await
        .map_err(|e| qdrant("collection info", e))?
        .result
        .ok_or_else(|| backend("collection info", "no result"))?;
    let stored = info
        .config
        .as_ref()
        .and_then(|c| c.metadata.get(EMBEDDER_KEY))
        .cloned()
        .map(serde_json::Value::from);
    let payload = info
        .config
        .as_ref()
        .and_then(|c| c.metadata.get(PAYLOAD_SCHEMA_KEY))
        .cloned()
        .map(serde_json::Value::from);
    check_existing(collection, dense_size(&info), stored, payload, mine, dim)
}

/// Whether `key` can travel as a request header: no control byte but tab, no DEL (`http`'s
/// `HeaderValue::from_str` rule, which qdrant-client's interceptor applies on every call).
fn is_header_value(key: &str) -> bool {
    key.bytes().all(|b| b == b'\t' || (b >= 0x20 && b != 0x7f))
}

/// The client's builder before `build()` (MOD-160 P-9): [`probe`] bounds it with
/// [`PROBE_TIMEOUT`], everything else builds it as it is.
///
/// A key no header can carry is refused here, as [`QDRANT_REFUSED`] (only another key clears
/// it): qdrant-client's interceptor would answer every call with "Malformed API key or token:
/// <the key>", and that text would reach a sentence, a log line and Settings.
fn client_config(
    settings: &QdrantSettings,
) -> Result<qdrant_client::config::QdrantConfig, StoreError> {
    // No compatibility check: it prints to stdout (which `--search-items` owns) and blocks on its
    // own health probe; the first call fails fast on a bad server anyway.
    let mut builder = Qdrant::from_url(settings.url.as_str()).skip_compatibility_check();
    if let Some(key) = &settings.api_key {
        if !is_header_value(key) {
            return Err(StoreError::Backend(format!(
                "{QDRANT_REFUSED}: client: the API key holds a control character a request \
                 header cannot carry; check the Qdrant API key in Settings > Qdrant"
            )));
        }
        builder = builder.api_key(key.as_str());
    }
    Ok(builder)
}

/// The client [`QdrantStore`] and [`ExistingCollection`] call Qdrant through, before any call.
fn client(settings: &QdrantSettings) -> Result<Qdrant, StoreError> {
    client_config(settings)?
        .build()
        .map_err(|e| backend("client", e))
}

/// A collection Qdrant said exists, before any embedder is loaded (review R1 M3):
/// [`QdrantStore::open_existing`] in two halves, so `--search-items` asks Qdrant first and loads
/// the 133 MB model only when there is a collection to search. Read-only, as `open_existing`.
pub struct ExistingCollection {
    client: Qdrant,
    collection: String,
}

impl std::fmt::Debug for ExistingCollection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExistingCollection")
            .field("collection", &self.collection)
            .finish_non_exhaustive()
    }
}

impl ExistingCollection {
    /// `collection`, when it exists; `Ok(None)` when it does not. Creates nothing.
    ///
    /// # Errors
    /// [`StoreError::Backend`] when Qdrant cannot be reached, and [`QDRANT_REFUSED`]
    /// ([`is_qdrant_refused`]) when it refuses the API key.
    pub async fn find(
        settings: &QdrantSettings,
        collection: &IndexedCollection,
    ) -> Result<Option<Self>, StoreError> {
        Self::find_in(settings, &collection.name()).await
    }

    /// As [`find`](Self::find), for a collection by name (tests use a throwaway one).
    ///
    /// # Errors
    /// As [`find`](Self::find).
    pub async fn find_in(
        settings: &QdrantSettings,
        collection: &str,
    ) -> Result<Option<Self>, StoreError> {
        let client = client(settings)?;
        let exists = client
            .collection_exists(collection)
            .await
            .map_err(|e| qdrant("collection exists", e))?;
        Ok(exists.then(|| Self {
            client,
            collection: collection.to_owned(),
        }))
    }

    /// The store over this collection once `embedder` passes `connect`'s width and embedder
    /// check (MOD-68 D8). Stamps nothing and drops nothing: an unstamped collection of the right
    /// width, or one under an older payload stamp (MOD-144), is searched as it is.
    ///
    /// # Errors
    /// `embedder mismatch` ([`is_embedder_mismatch`]) for another width or another embedder's
    /// vectors; [`StoreError::Backend`] (or [`QDRANT_REFUSED`]) when the collection cannot be read.
    pub async fn open<E: DenseEmbedder>(self, embedder: E) -> Result<QdrantStore<E>, StoreError> {
        let store = QdrantStore {
            client: self.client,
            embedder,
            collection: self.collection,
        };
        // `Matches`, `Stamp` and `Rebuild` all pass: only `check_collection` writes.
        store.existing().await?;
        Ok(store)
    }

    /// MOD-160 D3: [`open`](Self::open)'s width and embedder check, before any embedder exists,
    /// so a collection this htui cannot search is refused without loading the model. Reads only:
    /// `Matches`, `Stamp` and `Rebuild` all pass, as in `open`, which keeps its own check.
    ///
    /// # Errors
    /// `embedder mismatch` ([`is_embedder_mismatch`]) for another width, another embedder's
    /// vectors or a newer payload stamp; [`QDRANT_REFUSED`] ([`is_qdrant_refused`]) when Qdrant
    /// refuses the API key; [`StoreError::Backend`] when the collection cannot be read.
    pub async fn check(&self, mine: &EmbedderIdentity, dim: usize) -> Result<(), StoreError> {
        read_existing(&self.client, &self.collection, mine, dim)
            .await
            .map(drop)
    }
}

/// Every workspace collection Qdrant holds (MOD-159 D1, D9): the `htui_ws_<uuid>` names it lists,
/// parsed by [`IndexedCollection::parse`], in name order. `htui_global`, the legacy collection
/// and any other name are left out. Loads no model and creates nothing.
///
/// # Errors
/// [`StoreError::Backend`] when Qdrant cannot be reached, and [`QDRANT_REFUSED`]
/// ([`is_qdrant_refused`]) when it refuses the API key.
pub async fn workspace_collections(
    settings: &QdrantSettings,
) -> Result<Vec<IndexedCollection>, StoreError> {
    let listed = client(settings)?
        .list_collections()
        .await
        .map_err(|e| qdrant("list collections", e))?;
    Ok(workspace_collections_among(
        listed.collections.iter().map(|c| c.name.as_str()),
    ))
}

/// The workspace collections among `names`, sorted by name ([`workspace_collections`]).
fn workspace_collections_among<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> Vec<IndexedCollection> {
    let mut names: Vec<&str> = names.into_iter().collect();
    names.sort_unstable();
    names
        .into_iter()
        .filter_map(IndexedCollection::parse)
        .filter(|collection| matches!(collection, IndexedCollection::Workspace(_)))
        .collect()
}

/// Drops the collection `name` (MOD-159 D10: the legacy one): `true` when it existed and this
/// call dropped it, `false` when there was none.
///
/// # Errors
/// [`StoreError::Backend`] when Qdrant cannot be reached or refuses the drop, and
/// [`QDRANT_REFUSED`] ([`is_qdrant_refused`]) when it refuses the API key.
pub async fn drop_collection_named(
    settings: &QdrantSettings,
    name: &str,
) -> Result<bool, StoreError> {
    let client = client(settings)?;
    let exists = client
        .collection_exists(name)
        .await
        .map_err(|e| qdrant("collection exists", e))?;
    if !exists {
        return Ok(false);
    }
    let dropped = client
        .delete_collection(name)
        .await
        .map_err(|e| qdrant("delete collection", e))?;
    Ok(dropped.result)
}

/// MOD-160 D9: what a model-free look at Qdrant found ([`probe`]). Every sentence is a
/// [`StoreError`]'s message, which never carries the API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// The collection exists and passes the check.
    Ready,
    /// Qdrant answered and holds no collection: an empty index, never a warning.
    NoCollection,
    /// No answer within [`PROBE_TIMEOUT`], or a transport or server error: its sentence.
    Unreachable(String),
    /// Qdrant refused the API key ([`is_qdrant_refused`]): its sentence.
    Refused(String),
    /// Another width, another embedder or a newer payload stamp ([`is_embedder_mismatch`]): its
    /// sentence.
    Mismatch(String),
}

impl Probe {
    /// The probe's verdict on a failed call: `Refused`, `Mismatch`, else `Unreachable`.
    #[must_use]
    pub fn from_error(err: &StoreError) -> Self {
        let sentence = match err {
            StoreError::Backend(message) => message.clone(),
            other => other.to_string(),
        };
        if is_qdrant_refused(err) {
            Self::Refused(sentence)
        } else if is_embedder_mismatch(err) {
            Self::Mismatch(sentence)
        } else {
            Self::Unreachable(sentence)
        }
    }
}

/// MOD-160 D9: `collection_exists`, then [`ExistingCollection::check`] against the pinned model's
/// identity ([`crate::model::identity`], [`crate::embed::DENSE_DIM`]). The client is bounded by
/// [`PROBE_TIMEOUT`]. Loads no model and creates nothing.
#[cfg(feature = "local-embed")]
pub async fn probe(settings: &QdrantSettings, collection: &str) -> Probe {
    probe_with(
        settings,
        collection,
        &crate::model::identity(),
        crate::embed::DENSE_DIM,
    )
    .await
}

/// [`probe`] against an embedder `mine` of width `dim` (the live tests' `HashEmbedder`, MOD-160
/// P-10). The whole look, both calls included, is bounded by [`PROBE_TIMEOUT`].
pub async fn probe_with(
    settings: &QdrantSettings,
    collection: &str,
    mine: &EmbedderIdentity,
    dim: usize,
) -> Probe {
    let look = async {
        let client = client_config(settings)?
            .timeout(PROBE_TIMEOUT)
            .connect_timeout(PROBE_TIMEOUT)
            .build()
            .map_err(|e| backend("client", e))?;
        let exists = client
            .collection_exists(collection)
            .await
            .map_err(|e| qdrant("collection exists", e))?;
        if !exists {
            return Ok(Probe::NoCollection);
        }
        read_existing(&client, collection, mine, dim)
            .await
            .map(|_| Probe::Ready)
    };
    match tokio::time::timeout(PROBE_TIMEOUT, look).await {
        Ok(Ok(probe)) => probe,
        Ok(Err(err)) => Probe::from_error(&err),
        Err(_) => Probe::Unreachable(format!(
            "qdrant: no answer within {} s",
            PROBE_TIMEOUT.as_secs()
        )),
    }
}

impl<E: DenseEmbedder> VectorStore for QdrantStore<E> {
    async fn upsert(&self, points: Vec<ConceptPoint>) -> Result<(), StoreError> {
        if points.is_empty() {
            return Ok(());
        }
        let texts = points.iter().map(|p| p.text.clone()).collect();
        let dense = self.embedder.embed(texts).await?;
        let structs: Vec<PointStruct> = points
            .iter()
            .zip(dense)
            .map(|(point, dense)| {
                let sparse = bm25::document_vector(&point.text);
                let vectors = NamedVectors::default().add_vector(DENSE, dense).add_vector(
                    SPARSE,
                    qdrant_client::qdrant::Vector::from(sparse_pairs(&sparse)),
                );
                PointStruct::new(point.id().to_string(), vectors, payload(point))
            })
            .collect();
        self.client
            .upsert_points(UpsertPointsBuilder::new(&self.collection, structs).wait(true))
            .await
            .map_err(|e| qdrant("upsert", e))?;
        Ok(())
    }

    async fn delete(&self, ids: Vec<Uuid>) -> Result<(), StoreError> {
        if ids.is_empty() {
            return Ok(());
        }
        let ids: Vec<PointId> = ids.iter().map(|id| PointId::from(id.to_string())).collect();
        self.client
            .delete_points(
                DeletePointsBuilder::new(&self.collection)
                    .points(ids)
                    .wait(true),
            )
            .await
            .map_err(|e| qdrant("delete", e))?;
        Ok(())
    }

    async fn indexed(&self, project: ProjectId) -> Result<Vec<IndexedPoint>, StoreError> {
        self.scroll_indexed(Filter::must([Condition::matches(
            PROJECT_ID,
            project.0.to_string(),
        )]))
        .await
    }

    /// MOD-112 M3 D10: filtered in Qdrant by project and type, so the points left out are never
    /// read.
    async fn indexed_of(
        &self,
        project: ProjectId,
        types: &[PointType],
    ) -> Result<Vec<IndexedPoint>, StoreError> {
        if types.is_empty() {
            return Ok(Vec::new());
        }
        self.scroll_indexed(Filter::must([
            Condition::matches(PROJECT_ID, project.0.to_string()),
            Condition::matches(
                TYPE,
                types
                    .iter()
                    .map(|t| t.as_str().to_owned())
                    .collect::<Vec<_>>(),
            ),
        ]))
        .await
    }

    async fn search(&self, query: &SearchQuery) -> Result<Vec<Hit>, StoreError> {
        self.search_arms(query, SearchArms::Hybrid).await
    }

    fn embedder(&self) -> EmbedderIdentity {
        self.embedder.identity()
    }

    /// MOD-167 M2 S5: a nearest query by the entry's own point, scored by Qdrant's cosine, so the
    /// score is the raw cosine and not a fused rank.
    ///
    /// Qdrant refuses a by-id query for a point it does not hold with gRPC `NOT_FOUND`; that one
    /// status is `Ok(None)` (MOD-167 M2 F1), every other failure a backend error.
    async fn memory_neighbours(
        &self,
        entry: MemoryEntryId,
        projects: &[ProjectId],
        limit: u64,
    ) -> Result<Option<Vec<Neighbour>>, StoreError> {
        let Some(request) = neighbour_request(&self.collection, entry, projects, limit) else {
            return Ok(Some(Vec::new()));
        };
        let response = match self.client.query(request).await {
            Ok(response) => response,
            Err(e) if is_not_found(&e) => return Ok(None),
            Err(e) => return Err(qdrant("neighbours", e)),
        };
        Ok(Some(
            response
                .result
                .iter()
                .filter_map(|p| hit(&p.payload, p.score))
                .filter_map(|h| match h.owner {
                    Owner::Memory(id) => Some(Neighbour {
                        entry: id,
                        project_id: h.project_id,
                        cosine: h.score,
                    }),
                    _ => None,
                })
                .collect(),
        ))
    }
}

impl<E> QdrantStore<E> {
    /// Every point `filter` matches, as the indexer reads it, a page of 1024 at a time.
    async fn scroll_indexed(&self, filter: Filter) -> Result<Vec<IndexedPoint>, StoreError> {
        let mut out = Vec::new();
        let mut offset: Option<PointId> = None;
        loop {
            let mut request = ScrollPointsBuilder::new(&self.collection)
                .filter(filter.clone())
                .limit(1024)
                .with_payload(true)
                .with_vectors(false);
            if let Some(o) = offset.take() {
                request = request.offset(o);
            }
            let page = self
                .client
                .scroll(request)
                .await
                .map_err(|e| qdrant("scroll", e))?;
            out.extend(
                page.result
                    .iter()
                    .filter_map(|p| indexed_point(p.id.as_ref(), &p.payload)),
            );
            match page.next_page_offset {
                Some(next) => offset = Some(next),
                None => break,
            }
        }
        Ok(out)
    }
}

/// An in-memory [`VectorStore`] for tests. Search ranks by how many query terms a point's text
/// shares, which is enough to prove scoping and filtering, not relevance.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default)]
pub struct MemVectorStore {
    points: std::sync::Mutex<std::collections::BTreeMap<Uuid, ConceptPoint>>,
    upserts: std::sync::atomic::AtomicUsize,
}

#[cfg(any(test, feature = "test-support"))]
impl MemVectorStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every point, by ID.
    #[must_use]
    pub fn points(&self) -> Vec<ConceptPoint> {
        self.points
            .lock()
            .expect("poisoned")
            .values()
            .cloned()
            .collect()
    }

    /// Points written since creation, counting rewrites.
    #[must_use]
    pub fn upserted(&self) -> usize {
        self.upserts.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// What [`VectorStore::embedder`] answers (MOD-167 M2 S7): a fixed identity, the same for
    /// every store, named for the term bags [`VectorStore::memory_neighbours`] compares.
    #[must_use]
    pub fn embedder_identity() -> EmbedderIdentity {
        EmbedderIdentity {
            model: "mem-terms".to_owned(),
            revision: String::new(),
            onnx_sha256: String::new(),
            dim: 0,
            pooling: "none".to_owned(),
            normalisation: "l2".to_owned(),
        }
    }
}

/// How many times each term of `text` occurs, by [`bm25::tokenize`].
#[cfg(any(test, feature = "test-support"))]
fn term_counts(text: &str) -> HashMap<String, f32> {
    let mut counts = HashMap::new();
    for term in bm25::tokenize(text) {
        *counts.entry(term).or_insert(0.0) += 1.0;
    }
    counts
}

/// Cosine of two term-count vectors; 0 when either has no term.
#[cfg(any(test, feature = "test-support"))]
fn term_cosine(a: &HashMap<String, f32>, b: &HashMap<String, f32>) -> f32 {
    let dot: f32 = a.iter().filter_map(|(t, x)| b.get(t).map(|y| x * y)).sum();
    let norm = |v: &HashMap<String, f32>| v.values().map(|x| x * x).sum::<f32>().sqrt();
    let norms = norm(a) * norm(b);
    if norms == 0.0 { 0.0 } else { dot / norms }
}

#[cfg(any(test, feature = "test-support"))]
impl VectorStore for MemVectorStore {
    async fn upsert(&self, points: Vec<ConceptPoint>) -> Result<(), StoreError> {
        self.upserts
            .fetch_add(points.len(), std::sync::atomic::Ordering::SeqCst);
        let mut map = self.points.lock().expect("poisoned");
        for p in points {
            map.insert(p.id(), p);
        }
        Ok(())
    }

    async fn delete(&self, ids: Vec<Uuid>) -> Result<(), StoreError> {
        let mut map = self.points.lock().expect("poisoned");
        for id in ids {
            map.remove(&id);
        }
        Ok(())
    }

    async fn indexed(&self, project: ProjectId) -> Result<Vec<IndexedPoint>, StoreError> {
        Ok(self
            .points
            .lock()
            .expect("poisoned")
            .values()
            .filter(|p| p.project_id == project)
            .map(|p| IndexedPoint {
                id: p.id(),
                point_type: p.point_type(),
                owner: p.subject.owner(),
                updated_at: p.updated_at,
                status: p.subject.status(),
                version: p.subject.version(),
                document_id: p.document.as_ref().map(|d| d.id),
                seq: p.subject.seq(),
            })
            .collect())
    }

    async fn search(&self, query: &SearchQuery) -> Result<Vec<Hit>, StoreError> {
        let terms = bm25::tokenize(&query.text);
        let mut hits: Vec<Hit> = self
            .points
            .lock()
            .expect("poisoned")
            .values()
            .filter(|p| query.projects.contains(&p.project_id))
            .filter(|p| query.types.is_empty() || query.types.contains(&p.point_type()))
            // A missing field fails a non-empty filter, as Qdrant's `match any` does.
            .filter(|p| {
                query.statuses.is_empty()
                    || p.subject
                        .status()
                        .is_some_and(|s| query.statuses.contains(&s))
            })
            .filter(|p| {
                query.resolutions.is_empty()
                    || p.subject
                        .resolution()
                        .is_some_and(|r| query.resolutions.contains(&r))
            })
            .filter_map(|p| {
                let own = bm25::tokenize(&p.text);
                #[allow(clippy::cast_precision_loss)]
                let score = terms.iter().filter(|t| own.contains(t)).count() as f32;
                (score > 0.0).then(|| Hit {
                    point_type: p.point_type(),
                    owner: p.subject.owner(),
                    project_id: p.project_id,
                    key: p.key.clone(),
                    document: p.document.as_ref().map(|d| (d.id, d.kind.clone())),
                    resolution: p.subject.resolution(),
                    state: p.subject.state(),
                    score,
                    snippet: snippet(&p.text),
                    about: p.subject.about(),
                })
            })
            .collect();
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(usize::try_from(query.limit).unwrap_or(usize::MAX));
        Ok(hits)
    }

    fn embedder(&self) -> EmbedderIdentity {
        Self::embedder_identity()
    }

    /// The score is the cosine of the two points' term-count vectors ([`bm25::tokenize`]), enough to
    /// prove scoping, order and self-exclusion, not relevance. Low scores stay in, as Qdrant has no
    /// floor here either.
    async fn memory_neighbours(
        &self,
        entry: MemoryEntryId,
        projects: &[ProjectId],
        limit: u64,
    ) -> Result<Option<Vec<Neighbour>>, StoreError> {
        if projects.is_empty() || limit == 0 {
            return Ok(Some(Vec::new()));
        }
        let own = memory_point_id(entry);
        let map = self.points.lock().expect("poisoned");
        let Some(point) = map.get(&own) else {
            return Ok(None);
        };
        let asked = term_counts(&point.text);
        let mut found: Vec<Neighbour> = map
            .values()
            .filter(|p| projects.contains(&p.project_id))
            .filter_map(|p| match p.subject {
                Subject::Memory { id, .. } if id != entry => Some(Neighbour {
                    entry: id,
                    project_id: p.project_id,
                    cosine: term_cosine(&asked, &term_counts(&p.text)),
                }),
                _ => None,
            })
            .collect();
        found.sort_by(|a, b| {
            b.cosine
                .total_cmp(&a.cosine)
                .then_with(|| a.entry.0.cmp(&b.entry.0))
        });
        found.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(Some(found))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-09-25T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn point(document: Option<DocumentRef>) -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Item {
                id: ItemId(Uuid::from_u128(1)),
                kind_id: ItemKindId(Uuid::from_u128(3)),
                status: Status::Closed,
                resolution: Some(Resolution::Rejected),
            },
            key: "MOD-34".into(),
            project_id: ProjectId(Uuid::from_u128(2)),
            updated_at: at(),
            document,
            text: "MOD-34 Qdrant related concepts search".into(),
        }
    }

    /// MOD-159 D1: only `htui_ws_<uuid>` names are workspace collections, sorted by name.
    #[test]
    fn workspace_collections_are_the_parsed_workspace_names_in_name_order() {
        let a = IndexedCollection::Workspace(htui_core::model::WorkspaceId::from_uuid(
            Uuid::from_u128(1),
        ));
        let b = IndexedCollection::Workspace(htui_core::model::WorkspaceId::from_uuid(
            Uuid::from_u128(2),
        ));
        let (a_name, b_name) = (a.name(), b.name());
        let names = [
            b_name.as_str(),
            "htui_global",
            LEGACY_COLLECTION,
            "htui_test_0192f3a45b6c7d8e9f0123456789abcd",
            "htui_ws_0192F3A45B6C7D8E9F0123456789ABCD",
            a_name.as_str(),
        ];
        assert_eq!(workspace_collections_among(names), [a, b]);
        assert_eq!(workspace_collections_among([]), []);
    }

    fn requirement(state: RequirementState) -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Requirement {
                id: RequirementId(Uuid::from_u128(1)),
                area_code: "STO".into(),
                priority: Priority::Must,
                state,
                version: 3,
            },
            key: "R-STO-8".into(),
            project_id: ProjectId(Uuid::from_u128(2)),
            updated_at: at(),
            document: None,
            text: "R-STO-8 Semantic search over items and requirements".into(),
        }
    }

    fn open_item() -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Item {
                id: ItemId(Uuid::from_u128(5)),
                kind_id: ItemKindId(Uuid::from_u128(3)),
                status: Status::Open,
                resolution: None,
            },
            key: "MOD-99".into(),
            text: "MOD-99 Qdrant search still open".into(),
            ..point(None)
        }
    }

    fn scoped(text: &str) -> SearchQuery {
        SearchQuery {
            text: text.into(),
            projects: vec![ProjectId(Uuid::from_u128(2))],
            types: vec![],
            statuses: vec![],
            resolutions: vec![],
            limit: 10,
        }
    }

    fn doc(chunk: u32) -> DocumentRef {
        DocumentRef {
            id: DocumentId(Uuid::from_u128(4)),
            kind: "summary".into(),
            version: 2,
            chunk,
        }
    }

    #[test]
    fn item_points_use_the_item_uuid() {
        assert_eq!(point(None).id(), Uuid::from_u128(1));
    }

    #[test]
    fn point_types_follow_the_subject_and_the_document() {
        assert_eq!(point(None).point_type(), PointType::Item);
        assert_eq!(point(Some(doc(0))).point_type(), PointType::Document);
        assert_eq!(
            requirement(RequirementState::Active).point_type(),
            PointType::Requirement
        );
        assert_eq!(note(None, 0).point_type(), PointType::Note);
        assert_eq!(
            transcript(EventKind::AssistantText, 4, 1, 0).point_type(),
            PointType::Transcript
        );
        assert_eq!(memory().point_type(), PointType::Memory);
        // MOD-112 M3 D1: a stray document reference never turns either into a document point.
        let odd = ConceptPoint {
            document: Some(doc(0)),
            ..note(None, 0)
        };
        assert_eq!(odd.point_type(), PointType::Note);
        for t in [
            PointType::Item,
            PointType::Document,
            PointType::Requirement,
            PointType::Note,
            PointType::Transcript,
            PointType::Memory,
        ] {
            assert_eq!(PointType::parse(t.as_str()), Some(t));
        }
        assert_eq!(PointType::Note.as_str(), "note");
        assert_eq!(PointType::Transcript.as_str(), "transcript");
        assert_eq!(PointType::Memory.as_str(), "memory");
    }

    const NOTE: NoteId = NoteId(Uuid::from_u128(7));
    const STEP: StepId = StepId(Uuid::from_u128(8));
    const RUN: RunId = RunId(Uuid::from_u128(9));
    const AGENT_STEP: StepId = StepId(Uuid::from_u128(10));

    /// A note of item 1, by a person (`by_step: None`) or an agent step.
    fn note(by_step: Option<StepId>, chunk: u32) -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Note {
                id: NOTE,
                item: ItemId(Uuid::from_u128(1)),
                by_step,
                chunk,
            },
            key: "MOD-34".into(),
            project_id: ProjectId(Uuid::from_u128(2)),
            updated_at: at(),
            document: None,
            text: "qdrant flakes under load, retry the create".into(),
        }
    }

    /// A transcript event of item 1's step [`STEP`] in the `implement` phase.
    fn transcript(kind: EventKind, seq: i32, turn: i32, chunk: u32) -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Transcript {
                item: ItemId(Uuid::from_u128(1)),
                run: RUN,
                step: STEP,
                phase: "implement".into(),
                seq,
                turn,
                kind,
                role: EventRole::Agent,
                chunk,
            },
            key: "MOD-34".into(),
            project_id: ProjectId(Uuid::from_u128(2)),
            updated_at: at(),
            document: None,
            text: "reading the qdrant seam before the change".into(),
        }
    }

    const MEMORY: MemoryEntryId = MemoryEntryId(Uuid::from_u128(11));

    /// A project memory entry (a gotcha, version 3) of project 2, under the slug `htui`.
    fn memory() -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Memory {
                id: MEMORY,
                kind: MemoryKind::Gotcha,
                scope: MemoryScope::Project,
                version: 3,
                source: MemorySource::Person,
                trusted: false,
                subject: "Qdrant create flakes".into(),
                body: "Retry the create once under load.".into(),
            },
            key: "htui".into(),
            project_id: ProjectId(Uuid::from_u128(2)),
            updated_at: at(),
            document: None,
            text: "Qdrant create flakes\n\nRetry the create once under load.".into(),
        }
    }

    /// MOD-112 M3 D1/D3: a note's and a transcript's payloads read back with their own owners,
    /// `seq` and what a hit needs to reveal them; neither carries a status or a resolution.
    #[test]
    fn note_and_transcript_payloads_round_trip_to_an_indexed_point_and_a_hit() {
        let item = ItemId(Uuid::from_u128(1));
        // A person's note.
        let p = note(None, 2);
        let payload = payload(&p);
        assert_eq!(text_of(&payload, TYPE), Some("note"));
        assert_eq!(
            text_of(&payload, NOTE_ID),
            Some(NOTE.0.to_string().as_str())
        );
        assert_eq!(
            text_of(&payload, ITEM_ID),
            Some(item.0.to_string().as_str())
        );
        assert_eq!(payload.get(CHUNK).and_then(Value::as_integer), Some(2));
        for absent in [
            VIA_STEP_ID,
            STATUS,
            RESOLUTION,
            STATE,
            VERSION,
            KIND_ID,
            DOCUMENT_ID,
        ] {
            assert!(!payload.contains_key(absent), "{absent} is absent");
        }
        let point_id = PointId::from(p.id().to_string());
        let indexed = indexed_point(Some(&point_id), &payload).unwrap();
        assert_eq!(indexed.id, p.id());
        assert_eq!(indexed.point_type, PointType::Note);
        assert_eq!(indexed.owner, Owner::Note(NOTE));
        assert_eq!(indexed.updated_at, at());
        assert_eq!(indexed.status, None);
        assert_eq!(indexed.version, None);
        assert_eq!(indexed.document_id, None);
        assert_eq!(indexed.seq, None);
        let h = hit(&payload, 0.5).unwrap();
        assert_eq!(h.point_type, PointType::Note);
        assert_eq!(h.owner, Owner::Note(NOTE));
        assert_eq!(h.key, "MOD-34");
        assert_eq!(h.project_id, p.project_id);
        assert_eq!(h.document, None);
        assert_eq!(h.resolution, None);
        assert_eq!(h.state, None);
        assert_eq!(
            h.about,
            Some(HitAbout::Note {
                item,
                by_step: None
            })
        );
        // An agent's note names the step it came through.
        let payload_agent = super::payload(&note(Some(AGENT_STEP), 0));
        assert_eq!(
            text_of(&payload_agent, VIA_STEP_ID),
            Some(AGENT_STEP.0.to_string().as_str())
        );
        assert_eq!(
            hit(&payload_agent, 0.5).unwrap().about,
            Some(HitAbout::Note {
                item,
                by_step: Some(AGENT_STEP)
            })
        );

        // A transcript event.
        let t = transcript(EventKind::FollowUp, 12, 3, 1);
        let payload = super::payload(&t);
        assert_eq!(text_of(&payload, TYPE), Some("transcript"));
        assert_eq!(
            text_of(&payload, ITEM_ID),
            Some(item.0.to_string().as_str())
        );
        assert_eq!(text_of(&payload, RUN_ID), Some(RUN.0.to_string().as_str()));
        assert_eq!(
            text_of(&payload, STEP_ID),
            Some(STEP.0.to_string().as_str())
        );
        assert_eq!(text_of(&payload, PHASE), Some("implement"));
        assert_eq!(payload.get(SEQ).and_then(Value::as_integer), Some(12));
        assert_eq!(payload.get(TURN).and_then(Value::as_integer), Some(3));
        assert_eq!(text_of(&payload, EVENT_KIND), Some("follow_up"));
        assert_eq!(text_of(&payload, ROLE), Some("agent"));
        assert_eq!(payload.get(CHUNK).and_then(Value::as_integer), Some(1));
        for absent in [STATUS, RESOLUTION, STATE, VERSION, NOTE_ID, DOCUMENT_ID] {
            assert!(!payload.contains_key(absent), "{absent} is absent");
        }
        let point_id = PointId::from(t.id().to_string());
        let indexed = indexed_point(Some(&point_id), &payload).unwrap();
        assert_eq!(indexed.id, t.id());
        assert_eq!(indexed.point_type, PointType::Transcript);
        assert_eq!(indexed.owner, Owner::Step(STEP));
        assert_eq!(indexed.status, None);
        assert_eq!(indexed.version, None);
        assert_eq!(indexed.document_id, None);
        assert_eq!(indexed.seq, Some(12));
        let h = hit(&payload, 0.5).unwrap();
        assert_eq!(h.point_type, PointType::Transcript);
        assert_eq!(h.owner, Owner::Step(STEP));
        assert_eq!(h.project_id, t.project_id);
        assert_eq!(h.resolution, None);
        assert_eq!(h.state, None);
        assert_eq!(
            h.about,
            Some(HitAbout::Transcript {
                item,
                run: RUN,
                step: STEP,
                phase: "implement".into(),
                seq: 12,
                kind: EventKind::FollowUp,
                role: EventRole::Agent,
            })
        );
        // Item, document and requirement hits carry no `about`.
        assert_eq!(hit(&super::payload(&point(None)), 0.5).unwrap().about, None);
        assert_eq!(
            hit(&super::payload(&owner_doc(0)), 0.5).unwrap().about,
            None
        );
        assert_eq!(
            hit(&super::payload(&requirement(RequirementState::Active)), 0.5)
                .unwrap()
                .about,
            None
        );
        // Neither owner is an item, a requirement or a document.
        for owner in [Owner::Note(NOTE), Owner::Step(STEP)] {
            assert_eq!(owner.item(), None);
            assert_eq!(owner.requirement(), None);
            assert_eq!(owner.document(), None);
        }
        for subject in [note(None, 0).subject, t.subject] {
            assert_eq!(subject.status(), None);
            assert_eq!(subject.resolution(), None);
            assert_eq!(subject.state(), None);
            assert_eq!(subject.version(), None);
        }
    }

    /// MOD-112 M3 D2: the three derivations are stable, keyed as documented, and never meet an
    /// item, document or requirement point built from the same UUID.
    #[test]
    fn note_event_and_plan_point_ids_are_stable_distinct_and_never_another_kinds() {
        let n = note(None, 0).id();
        assert_eq!(n, note(Some(AGENT_STEP), 0).id(), "the author is not keyed");
        assert_eq!(n, note_point_id(NOTE, 0));
        assert_ne!(n, note(None, 1).id());
        assert_eq!(n.get_version_num(), 8);

        let e = transcript(EventKind::AssistantText, 4, 1, 0).id();
        assert_eq!(e, event_point_id(STEP, 4, 0));
        assert_eq!(e, transcript(EventKind::AssistantText, 4, 1, 0).id());
        assert_ne!(e, transcript(EventKind::AssistantText, 5, 1, 0).id());
        assert_ne!(e, transcript(EventKind::AssistantText, 4, 1, 1).id());
        assert_eq!(e.get_version_num(), 8);

        // A plan's ID is its turn's, whatever update (`seq`) it holds.
        let plan = transcript(EventKind::Plan, 4, 1, 0).id();
        assert_eq!(plan, plan_point_id(STEP, 1));
        assert_eq!(plan, transcript(EventKind::Plan, 9, 1, 0).id());
        assert_ne!(plan, transcript(EventKind::Plan, 4, 2, 0).id());
        assert_ne!(plan, e);
        assert_eq!(plan.get_version_num(), 8);

        // Never another kind's ID from the same UUID.
        let u = Uuid::from_u128(77);
        let ours = [
            note_point_id(NoteId(u), 0),
            event_point_id(StepId(u), 0, 0),
            plan_point_id(StepId(u), 0),
        ];
        let theirs = [
            u,
            document_point_id(DocumentId(u), 0),
            requirement_point_id(RequirementId(u)),
        ];
        for a in ours {
            for b in theirs {
                assert_ne!(a, b);
            }
        }
        assert_ne!(ours[0], ours[1]);
        assert_ne!(ours[0], ours[2]);
        assert_ne!(ours[1], ours[2]);
    }

    /// MOD-167 M1 S3: a memory point's ID is stable, version 8, keyed on the entry alone, and
    /// never the entry's own UUID nor another kind's ID built from the same UUID.
    #[test]
    fn memory_point_ids_are_stable_distinct_and_never_the_raw_uuid() {
        let id = memory().id();
        assert_eq!(id, memory_point_id(MEMORY));
        assert_eq!(id, memory().id());
        assert_eq!(id.get_version_num(), 8);
        assert_ne!(id, MEMORY.0, "never the raw UUID");
        assert_ne!(id, memory_point_id(MemoryEntryId(Uuid::from_u128(12))));
        // Neither the version nor the text is keyed: a rewrite overwrites the point.
        let edited = ConceptPoint {
            text: "another".into(),
            ..memory()
        };
        assert_eq!(edited.id(), id);

        let u = MEMORY.0;
        for other in [
            u,
            document_point_id(DocumentId(u), 0),
            requirement_point_id(RequirementId(u)),
            note_point_id(NoteId(u), 0),
            event_point_id(StepId(u), 0, 0),
            plan_point_id(StepId(u), 0),
        ] {
            assert_ne!(id, other);
        }
    }

    /// MOD-167 M1 S1: a memory payload names the entry, its kind, scope and version, and carries
    /// the whole subject and body; it has no `item_id`, `status`, `resolution` or `state`.
    #[test]
    fn memory_payload_round_trips_to_an_indexed_point_and_a_hit() {
        let p = memory();
        let payload = payload(&p);
        assert_eq!(text_of(&payload, TYPE), Some("memory"));
        assert_eq!(text_of(&payload, KEY), Some("htui"));
        assert_eq!(
            text_of(&payload, MEMORY_ID),
            Some(MEMORY.0.to_string().as_str())
        );
        assert_eq!(payload.get(VERSION).and_then(Value::as_integer), Some(3));
        assert_eq!(text_of(&payload, MEMORY_KIND), Some("gotcha"));
        assert_eq!(text_of(&payload, MEMORY_STATE), Some("active"));
        assert_eq!(text_of(&payload, SCOPE), Some("project"));
        assert_eq!(text_of(&payload, SUBJECT), Some("Qdrant create flakes"));
        assert_eq!(
            text_of(&payload, BODY),
            Some("Retry the create once under load.")
        );
        for absent in [
            ITEM_ID,
            STATUS,
            RESOLUTION,
            STATE,
            KIND_ID,
            DOCUMENT_ID,
            CHUNK,
        ] {
            assert!(!payload.contains_key(absent), "{absent} is absent");
        }
        let point_id = PointId::from(p.id().to_string());
        let indexed = indexed_point(Some(&point_id), &payload).unwrap();
        assert_eq!(indexed.id, p.id());
        assert_eq!(indexed.point_type, PointType::Memory);
        assert_eq!(indexed.owner, Owner::Memory(MEMORY));
        assert_eq!(indexed.updated_at, at());
        assert_eq!(indexed.status, None);
        assert_eq!(indexed.version, Some(3));
        assert_eq!(indexed.document_id, None);
        assert_eq!(indexed.seq, None);
        let h = hit(&payload, 0.5).unwrap();
        assert_eq!(h.point_type, PointType::Memory);
        assert_eq!(h.owner, Owner::Memory(MEMORY));
        assert_eq!(h.key, "htui");
        assert_eq!(h.project_id, p.project_id);
        assert_eq!(h.document, None);
        assert_eq!(h.resolution, None);
        assert_eq!(
            h.state, None,
            "`state` is a requirement's, not `memory_state`"
        );
        // MOD-167 M1 F1 R1: the entry's source and its trust label, as the prompt renders them.
        assert_eq!(text_of(&payload, MEMORY_SOURCE), Some("person"));
        assert_eq!(text_of(&payload, MEMORY_TRUST), Some("person-written"));
        let about = HitAbout::Memory {
            kind: MemoryKind::Gotcha,
            scope: MemoryScope::Project,
            source: MemorySource::Person,
            trust: "person-written".into(),
            subject: "Qdrant create flakes".into(),
            body: "Retry the create once under load.".into(),
        };
        assert_eq!(h.about, Some(about.clone()));
        assert_eq!(p.subject.about(), Some(about));
        // A workspace scope row's entry carries its scope and the `@platform` key; a run's entry a
        // person marked trusted says `run` and `person-trusted`, an untrusted one `model-written`.
        let scope_row = ConceptPoint {
            subject: Subject::Memory {
                id: MEMORY,
                kind: MemoryKind::Decision,
                scope: MemoryScope::Workspace,
                version: 1,
                source: MemorySource::Run,
                trusted: true,
                subject: "s".into(),
                body: "b".into(),
            },
            key: "@platform".into(),
            ..memory()
        };
        let payload = super::payload(&scope_row);
        assert_eq!(text_of(&payload, SCOPE), Some("workspace"));
        assert_eq!(text_of(&payload, KEY), Some("@platform"));
        assert_eq!(text_of(&payload, MEMORY_SOURCE), Some("run"));
        assert_eq!(text_of(&payload, MEMORY_TRUST), Some("person-trusted"));
        assert!(matches!(
            hit(&payload, 0.5).unwrap().about,
            Some(HitAbout::Memory {
                kind: MemoryKind::Decision,
                scope: MemoryScope::Workspace,
                source: MemorySource::Run,
                ref trust,
                ..
            }) if trust == "person-trusted"
        ));
        let untrusted_run = ConceptPoint {
            subject: Subject::Memory {
                id: MEMORY,
                kind: MemoryKind::Fact,
                scope: MemoryScope::Project,
                version: 1,
                source: MemorySource::Run,
                trusted: false,
                subject: "s".into(),
                body: "b".into(),
            },
            ..memory()
        };
        assert!(matches!(
            untrusted_run.subject.about(),
            Some(HitAbout::Memory { source: MemorySource::Run, ref trust, .. })
                if trust == "model-written"
        ));
        // A memory payload missing a key it always writes reads as no hit and no indexed point:
        // an unlabelled hit is dropped, never shown without its trust.
        for missing in [
            MEMORY_ID,
            MEMORY_KIND,
            SCOPE,
            SUBJECT,
            BODY,
            MEMORY_SOURCE,
            MEMORY_TRUST,
        ] {
            let mut cut = super::payload(&p);
            cut.remove(missing);
            assert!(hit(&cut, 0.5).is_none(), "a hit without {missing}");
        }
        for missing in [MEMORY_ID, VERSION] {
            let mut cut = super::payload(&p);
            cut.remove(missing);
            assert!(
                indexed_point(Some(&point_id), &cut).is_none(),
                "an indexed point without {missing}"
            );
        }
        // The owner is not an item, a requirement or a document; its subject has no status.
        assert_eq!(Owner::Memory(MEMORY).item(), None);
        assert_eq!(Owner::Memory(MEMORY).requirement(), None);
        assert_eq!(Owner::Memory(MEMORY).document(), None);
        assert_eq!(Owner::Memory(MEMORY).memory(), Some(MEMORY));
        assert_eq!(Owner::Note(NOTE).memory(), None);
        assert_eq!(p.subject.status(), None);
        assert_eq!(p.subject.resolution(), None);
        assert_eq!(p.subject.state(), None);
        assert_eq!(p.subject.version(), Some(3));
        assert_eq!(p.subject.seq(), None);
        assert_eq!(p.subject.owner(), Owner::Memory(MEMORY));
    }

    /// MOD-112 M3 D1: neither type carries a status or a resolution, so either filter leaves
    /// both out; a type filter keeps them.
    #[tokio::test]
    async fn mem_store_filters_leave_out_notes_and_transcripts_under_status_or_resolution() {
        let store = MemVectorStore::new();
        store
            .upsert(vec![
                point(None),
                open_item(),
                note(Some(AGENT_STEP), 0),
                transcript(EventKind::AssistantText, 4, 1, 0),
            ])
            .await
            .unwrap();
        let ours = |hits: &[Hit]| {
            hits.iter()
                .filter(|h| matches!(h.owner, Owner::Note(_) | Owner::Step(_)))
                .count()
        };
        let all = store.search(&scoped("qdrant")).await.unwrap();
        assert_eq!(ours(&all), 2, "{all:?}");
        let about = all
            .iter()
            .find(|h| h.owner == Owner::Step(STEP))
            .and_then(|h| h.about.clone());
        assert!(
            matches!(about, Some(HitAbout::Transcript { seq: 4, .. })),
            "{about:?}"
        );
        let statuses = SearchQuery {
            statuses: vec![Status::Closed, Status::Open],
            ..scoped("qdrant")
        };
        let hits = store.search(&statuses).await.unwrap();
        assert_eq!(ours(&hits), 0, "{hits:?}");
        let resolutions = SearchQuery {
            resolutions: vec![Resolution::Rejected, Resolution::Done],
            ..scoped("qdrant")
        };
        let hits = store.search(&resolutions).await.unwrap();
        assert_eq!(ours(&hits), 0, "{hits:?}");
        let notes = SearchQuery {
            types: vec![PointType::Note],
            ..scoped("qdrant")
        };
        let hits = store.search(&notes).await.unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].owner, Owner::Note(NOTE));
    }

    /// MOD-167 M1 S1, S7: a memory point carries no status or resolution, so either filter leaves
    /// it out; an empty `types` returns it and a `Memory` type keeps only memory points.
    #[tokio::test]
    async fn mem_store_filters_keep_memory_by_type_and_leave_it_out_under_status_or_resolution() {
        let store = MemVectorStore::new();
        store
            .upsert(vec![
                point(None),
                open_item(),
                note(None, 0),
                ConceptPoint {
                    text: "Qdrant create flakes\n\nRetry the create once under load.".into(),
                    ..memory()
                },
            ])
            .await
            .unwrap();
        let is_memory = |h: &Hit| h.owner == Owner::Memory(MEMORY);
        let all = store.search(&scoped("qdrant")).await.unwrap();
        assert_eq!(all.iter().filter(|h| is_memory(h)).count(), 1, "{all:?}");
        let found = all.iter().find(|h| is_memory(h)).unwrap();
        assert_eq!(found.point_type, PointType::Memory);
        assert_eq!(found.state, None);
        assert_eq!(found.resolution, None);
        assert!(matches!(found.about, Some(HitAbout::Memory { .. })));

        let only = SearchQuery {
            types: vec![PointType::Memory],
            ..scoped("qdrant")
        };
        let hits = store.search(&only).await.unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(is_memory(&hits[0]));
        let others = SearchQuery {
            types: vec![PointType::Item, PointType::Note],
            ..scoped("qdrant")
        };
        let hits = store.search(&others).await.unwrap();
        assert!(hits.iter().all(|h| !is_memory(h)), "{hits:?}");

        let statuses = SearchQuery {
            statuses: vec![Status::Closed, Status::Open],
            ..scoped("qdrant")
        };
        let hits = store.search(&statuses).await.unwrap();
        assert!(hits.iter().all(|h| !is_memory(h)), "{hits:?}");
        let resolutions = SearchQuery {
            resolutions: vec![Resolution::Rejected, Resolution::Done],
            ..scoped("qdrant")
        };
        let hits = store.search(&resolutions).await.unwrap();
        assert!(hits.iter().all(|h| !is_memory(h)), "{hits:?}");
    }

    /// MOD-112 M3 D10: `indexed_of` keeps the named types only (here the default body, over the
    /// fake's `indexed`), with `seq` on transcript points.
    #[tokio::test]
    async fn indexed_of_keeps_only_the_named_types() {
        let store = MemVectorStore::new();
        let project = ProjectId(Uuid::from_u128(2));
        store
            .upsert(vec![
                point(None),
                point(Some(doc(0))),
                requirement(RequirementState::Active),
                note(None, 0),
                transcript(EventKind::Prompt, 0, 0, 0),
                transcript(EventKind::Plan, 3, 0, 0),
                memory(),
            ])
            .await
            .unwrap();
        let types = |points: Vec<IndexedPoint>| {
            let mut t: Vec<&str> = points.iter().map(|p| p.point_type.as_str()).collect();
            t.sort_unstable();
            t
        };
        assert_eq!(types(store.indexed(project).await.unwrap()).len(), 7);
        assert_eq!(
            types(
                store
                    .indexed_of(
                        project,
                        &[
                            PointType::Item,
                            PointType::Document,
                            PointType::Requirement,
                            PointType::Note
                        ]
                    )
                    .await
                    .unwrap()
            ),
            ["document", "item", "note", "requirement"]
        );
        let transcripts = store
            .indexed_of(project, &[PointType::Transcript])
            .await
            .unwrap();
        let mut seqs: Vec<Option<i32>> = transcripts.iter().map(|p| p.seq).collect();
        seqs.sort_unstable();
        assert_eq!(seqs, [Some(0), Some(3)]);
        assert!(transcripts.iter().all(|p| p.owner == Owner::Step(STEP)));
        // MOD-167 M1 S1: a memory point keeps its entry as owner and its version.
        let memories = store
            .indexed_of(project, &[PointType::Memory])
            .await
            .unwrap();
        assert_eq!(memories.len(), 1);
        assert_eq!(memories[0].owner, Owner::Memory(MEMORY));
        assert_eq!(memories[0].version, Some(3));
        assert_eq!(memories[0].status, None);
        assert!(store.indexed_of(project, &[]).await.unwrap().is_empty());
        assert!(
            store
                .indexed_of(ProjectId(Uuid::from_u128(99)), &[PointType::Note])
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn requirement_point_ids_are_derived_and_never_the_raw_uuid() {
        let r = requirement(RequirementState::Active);
        let id = RequirementId(Uuid::from_u128(1));
        assert_eq!(r.id(), requirement_point_id(id));
        assert_eq!(r.id().get_version_num(), 8);
        // The item of the same UUID keeps its raw ID, so the two points never meet.
        assert_eq!(point(None).id(), Uuid::from_u128(1));
        assert_ne!(r.id(), point(None).id());
        // Golden: a change here orphans every requirement point already indexed.
        assert_eq!(
            requirement_point_id(id).to_string(),
            "48f650ab-a53f-80b5-bb0a-bca4d0a2b825"
        );
        assert_ne!(
            requirement_point_id(id),
            document_point_id(DocumentId(Uuid::from_u128(1)), 0)
        );
    }

    #[test]
    fn document_point_ids_are_stable_and_distinct() {
        let a = point(Some(doc(0))).id();
        assert_eq!(a, point(Some(doc(0))).id());
        assert_ne!(a, point(Some(doc(1))).id());
        assert_eq!(a.get_version_num(), 8);
        // Golden: a change here orphans every document point already indexed.
        assert_eq!(a, document_point_id(DocumentId(Uuid::from_u128(4)), 0));
    }

    #[test]
    fn payload_round_trips_to_an_indexed_point_and_a_hit() {
        let p = point(Some(doc(3)));
        let payload = payload(&p);
        assert_eq!(text_of(&payload, TYPE), Some("document"));
        assert_eq!(text_of(&payload, STATUS), Some("closed"));
        assert_eq!(payload.get(CHUNK).and_then(Value::as_integer), Some(3));
        let id = PointId::from(p.id().to_string());
        let indexed = indexed_point(Some(&id), &payload).unwrap();
        assert_eq!(indexed.id, p.id());
        assert_eq!(indexed.updated_at, p.updated_at);
        assert_eq!(indexed.document_id, Some(DocumentId(Uuid::from_u128(4))));
        assert_eq!(indexed.status, Some(Status::Closed));
        assert_eq!(indexed.version, None);
        assert_eq!(indexed.owner, Owner::Item(ItemId(Uuid::from_u128(1))));
        let h = hit(&payload, 0.5).unwrap();
        assert_eq!(h.key, "MOD-34");
        assert_eq!(h.project_id, p.project_id);
        assert_eq!(
            h.document,
            Some((DocumentId(Uuid::from_u128(4)), "summary".into()))
        );
        assert_eq!(h.resolution, Some(Resolution::Rejected));
        assert_eq!(h.state, None);
    }

    #[test]
    fn a_requirement_point_never_writes_document_keys() {
        let odd = ConceptPoint {
            document: Some(doc(0)),
            ..requirement(RequirementState::Active)
        };
        let payload = payload(&odd);
        assert!(!payload.contains_key(DOCUMENT_ID));
        assert!(!payload.contains_key(DOC_KIND));
        assert_eq!(hit(&payload, 0.5).unwrap().document, None);
    }

    #[test]
    fn an_open_item_has_no_resolution_key() {
        let payload = payload(&open_item());
        assert!(!payload.contains_key(RESOLUTION));
        assert_eq!(hit(&payload, 0.5).unwrap().resolution, None);
    }

    #[test]
    fn a_requirement_payload_round_trips() {
        let p = requirement(RequirementState::Withdrawn);
        let payload = payload(&p);
        assert_eq!(text_of(&payload, TYPE), Some("requirement"));
        assert_eq!(text_of(&payload, AREA_CODE), Some("STO"));
        assert_eq!(text_of(&payload, PRIORITY), Some("must"));
        assert_eq!(text_of(&payload, STATE), Some("withdrawn"));
        assert!(!payload.contains_key(ITEM_ID));
        assert!(!payload.contains_key(STATUS));
        assert!(!payload.contains_key(RESOLUTION));
        let id = PointId::from(p.id().to_string());
        let indexed = indexed_point(Some(&id), &payload).unwrap();
        assert_eq!(indexed.point_type, PointType::Requirement);
        assert_eq!(
            indexed.owner,
            Owner::Requirement(RequirementId(Uuid::from_u128(1)))
        );
        assert_eq!(indexed.version, Some(3));
        assert_eq!(indexed.status, None);
        let h = hit(&payload, 0.5).unwrap();
        assert_eq!(h.key, "R-STO-8");
        assert_eq!(h.state, Some(RequirementState::Withdrawn));
        assert_eq!(h.resolution, None);
        assert_eq!(h.document, None);
    }

    #[test]
    fn snippets_are_flattened_and_capped() {
        assert_eq!(snippet("a\n\n  b"), "a b");
        assert_eq!(snippet("x\u{1b}]52;c;AAAA\u{7}y"), "x]52;c;AAAAy");
        let long = "x".repeat(SNIPPET_CHARS + 10);
        assert_eq!(snippet(&long).chars().count(), SNIPPET_CHARS + 1);
    }

    #[test]
    fn filter_always_scopes_by_project_and_adds_given_sets() {
        let base = scoped("q");
        assert_eq!(search_filter(&base).must.len(), 1);
        let narrowed = SearchQuery {
            types: vec![PointType::Document],
            statuses: vec![Status::Closed],
            resolutions: vec![Resolution::Done],
            ..base
        };
        assert_eq!(search_filter(&narrowed).must.len(), 4);
    }

    #[tokio::test]
    async fn mem_store_search_is_scoped_and_filtered() {
        let store = MemVectorStore::new();
        store
            .upsert(vec![point(None), point(Some(doc(0)))])
            .await
            .unwrap();
        let q = SearchQuery {
            types: vec![PointType::Item],
            ..scoped("qdrant")
        };
        let hits = store.search(&q).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].point_type, PointType::Item);
        let other = SearchQuery {
            projects: vec![ProjectId(Uuid::from_u128(9))],
            ..q
        };
        assert!(store.search(&other).await.unwrap().is_empty());
    }

    /// MOD-112 M4 D5: a search naming two projects answers each hit with its own point's project.
    #[tokio::test]
    async fn mem_store_hits_carry_their_points_project() {
        let store = MemVectorStore::new();
        let other = ProjectId(Uuid::from_u128(9));
        let theirs = ConceptPoint {
            subject: Subject::Item {
                id: ItemId(Uuid::from_u128(8)),
                kind_id: ItemKindId(Uuid::from_u128(3)),
                status: Status::Open,
                resolution: None,
            },
            key: "FEAT-1".into(),
            project_id: other,
            text: "FEAT-1 qdrant search elsewhere".into(),
            ..point(None)
        };
        store.upsert(vec![point(None), theirs]).await.unwrap();
        let q = SearchQuery {
            projects: vec![ProjectId(Uuid::from_u128(2)), other],
            ..scoped("qdrant")
        };
        let hits = store.search(&q).await.unwrap();
        assert_eq!(hits.len(), 2, "{hits:?}");
        for h in &hits {
            let expected = match h.key.as_str() {
                "MOD-34" => ProjectId(Uuid::from_u128(2)),
                "FEAT-1" => other,
                key => panic!("unexpected hit {key}"),
            };
            assert_eq!(h.project_id, expected, "{}", h.key);
        }
    }

    #[tokio::test]
    async fn a_resolution_filter_keeps_closed_items_only() {
        let store = MemVectorStore::new();
        store
            .upsert(vec![
                point(None),
                point(Some(doc(0))),
                open_item(),
                requirement(RequirementState::Active),
            ])
            .await
            .unwrap();
        let everything = store.search(&scoped("search")).await.unwrap();
        assert_eq!(everything.len(), 4);
        let rejected = SearchQuery {
            resolutions: vec![Resolution::Rejected],
            ..scoped("search")
        };
        let hits = store.search(&rejected).await.unwrap();
        assert_eq!(hits.len(), 2, "the item and its document, {hits:?}");
        assert!(
            hits.iter()
                .all(|h| h.resolution == Some(Resolution::Rejected))
        );
        let done = SearchQuery {
            resolutions: vec![Resolution::Done],
            ..scoped("search")
        };
        assert!(store.search(&done).await.unwrap().is_empty());
        let closed = SearchQuery {
            statuses: vec![Status::Closed, Status::Open],
            ..scoped("search")
        };
        let hits = store.search(&closed).await.unwrap();
        assert!(hits.iter().all(|h| h.point_type != PointType::Requirement));
    }

    /// MOD-147 M4: the Platform workspace's `goals` document, owned by its scope row.
    fn owner_doc(chunk: u32) -> ConceptPoint {
        ConceptPoint {
            subject: Subject::OwnerDocument {
                id: DocumentId(Uuid::from_u128(6)),
            },
            key: "@platform".into(),
            project_id: ProjectId(Uuid::from_u128(2)),
            updated_at: at(),
            document: Some(DocumentRef {
                id: DocumentId(Uuid::from_u128(6)),
                kind: "goals".into(),
                version: 2,
                chunk,
            }),
            text: "@platform Goals (goals)\n\nship qdrant search".into(),
        }
    }

    /// MOD-147 M4 D2: an owner document's payload names the document and its owner's slug, and no
    /// item: no `item_id`, `kind_id`, `status` or `resolution`.
    #[test]
    fn an_owner_document_payload_names_the_document_and_no_item() {
        let payload = payload(&owner_doc(1));
        assert_eq!(text_of(&payload, TYPE), Some("document"));
        assert_eq!(text_of(&payload, KEY), Some("@platform"));
        assert_eq!(
            text_of(&payload, PROJECT_ID),
            Some(Uuid::from_u128(2).to_string().as_str())
        );
        assert_eq!(
            text_of(&payload, DOCUMENT_ID),
            Some(Uuid::from_u128(6).to_string().as_str())
        );
        assert_eq!(text_of(&payload, DOC_KIND), Some("goals"));
        assert_eq!(
            payload.get(DOC_VERSION).and_then(Value::as_integer),
            Some(2)
        );
        assert_eq!(payload.get(CHUNK).and_then(Value::as_integer), Some(1));
        for absent in [ITEM_ID, KIND_ID, STATUS, RESOLUTION, REQUIREMENT_ID] {
            assert!(!payload.contains_key(absent), "{absent} is absent");
        }
    }

    /// MOD-147 M4 D2: the payload reads back as the document's own owner, with no status.
    #[test]
    fn an_owner_document_payload_round_trips_to_an_indexed_point_and_a_hit() {
        let p = owner_doc(0);
        let id = DocumentId(Uuid::from_u128(6));
        let payload = payload(&p);
        let point_id = PointId::from(p.id().to_string());
        let indexed = indexed_point(Some(&point_id), &payload).unwrap();
        assert_eq!(indexed.id, p.id());
        assert_eq!(indexed.point_type, PointType::Document);
        assert_eq!(indexed.owner, Owner::Document(id));
        assert_eq!(indexed.updated_at, at());
        assert_eq!(indexed.status, None);
        assert_eq!(indexed.version, None);
        assert_eq!(indexed.document_id, Some(id));
        let h = hit(&payload, 0.5).unwrap();
        assert_eq!(h.point_type, PointType::Document);
        assert_eq!(h.owner, Owner::Document(id));
        assert_eq!(h.key, "@platform");
        assert_eq!(h.project_id, p.project_id);
        assert_eq!(h.document, Some((id, "goals".into())));
        assert_eq!(h.resolution, None);
        assert_eq!(h.state, None);
    }

    /// MOD-147 M4 D1: a document point, under the ID an item's document section would get.
    #[test]
    fn an_owner_document_point_is_a_document_point_owned_by_the_document() {
        let id = DocumentId(Uuid::from_u128(6));
        let p = owner_doc(2);
        assert_eq!(p.point_type(), PointType::Document);
        assert_eq!(p.id(), document_point_id(id, 2));
        let owner = p.subject.owner();
        assert_eq!(owner, Owner::Document(id));
        assert_eq!(owner.document(), Some(id));
        assert_eq!(owner.item(), None);
        assert_eq!(owner.requirement(), None);
        assert_eq!(Owner::Item(ItemId(Uuid::from_u128(1))).document(), None);
        assert_eq!(p.subject.status(), None);
        assert_eq!(p.subject.resolution(), None);
        assert_eq!(p.subject.state(), None);
        assert_eq!(p.subject.version(), None);
    }

    /// MOD-147 M4 D2: an item's document keeps its item as owner, from the payload too.
    #[test]
    fn an_item_document_still_parses_as_its_item() {
        let p = point(Some(doc(0)));
        let payload = payload(&p);
        let item = Owner::Item(ItemId(Uuid::from_u128(1)));
        let point_id = PointId::from(p.id().to_string());
        assert_eq!(
            indexed_point(Some(&point_id), &payload).unwrap().owner,
            item
        );
        assert_eq!(hit(&payload, 0.5).unwrap().owner, item);
    }

    /// MOD-147 M4 D2: a status or resolution filter leaves an owner document out, as it leaves out
    /// a requirement; a `Document` type filter keeps it.
    #[tokio::test]
    async fn mem_store_filters_leave_out_an_owner_document_unless_by_type() {
        let store = MemVectorStore::new();
        store
            .upsert(vec![point(None), open_item(), owner_doc(0)])
            .await
            .unwrap();
        let owned = |hits: &[Hit]| {
            hits.iter()
                .any(|h| h.owner == Owner::Document(DocumentId(Uuid::from_u128(6))))
        };
        assert!(owned(&store.search(&scoped("qdrant")).await.unwrap()));
        let statuses = SearchQuery {
            statuses: vec![Status::Closed, Status::Open],
            ..scoped("qdrant")
        };
        let hits = store.search(&statuses).await.unwrap();
        assert_eq!(hits.len(), 2, "both items, {hits:?}");
        assert!(!owned(&hits));
        let resolutions = SearchQuery {
            resolutions: vec![Resolution::Rejected],
            ..scoped("qdrant")
        };
        assert!(!owned(&store.search(&resolutions).await.unwrap()));
        let documents = SearchQuery {
            types: vec![PointType::Document],
            ..scoped("qdrant")
        };
        let hits = store.search(&documents).await.unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(owned(&hits));
        assert_eq!(
            hits[0].document,
            Some((DocumentId(Uuid::from_u128(6)), "goals".into()))
        );
    }

    const C: &str = "htui_concepts_v2";

    fn bge() -> EmbedderIdentity {
        EmbedderIdentity {
            model: "Xenova/bge-small-en-v1.5".into(),
            revision: "ea104dacec62c0de699686887e3f920caeb4f3e3".into(),
            onnx_sha256: "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35".into(),
            dim: 384,
            pooling: "cls".into(),
            normalisation: "l2".into(),
        }
    }

    fn stored(id: &EmbedderIdentity) -> Option<serde_json::Value> {
        Some(serde_json::to_value(id).unwrap())
    }

    fn assert_names_the_remedy(err: &str) {
        assert!(
            err.contains("qdrant: embedder mismatch: collection `"),
            "{err}"
        );
        assert!(err.contains(&format!("collection `{C}`")), "{err}");
        assert!(
            err.contains(&format!(
                "delete collection `{C}` and run `htui --index-items` to rebuild it"
            )),
            "{err}"
        );
    }

    /// Review L3: the front ends tell a refusal from a Qdrant that does not answer.
    #[test]
    fn every_refusal_is_an_embedder_mismatch_and_nothing_else_is() {
        let hash = EmbedderIdentity::hash(384);
        for err in [
            check_existing(C, Some(8), None, None, &bge(), 384).unwrap_err(),
            check_existing(C, None, None, None, &bge(), 384).unwrap_err(),
            check_existing(C, Some(384), stored(&hash), None, &bge(), 384).unwrap_err(),
        ] {
            assert!(is_embedder_mismatch(&err), "{err}");
        }
        for err in [
            backend("collection info", "transport error"),
            StoreError::Backend("qdrant: embedder mismatches nothing".into()),
            StoreError::Unreachable(format!("{EMBEDDER_MISMATCH}: not a backend error")),
        ] {
            assert!(!is_embedder_mismatch(&err), "{err}");
        }
    }

    /// [`PAYLOAD_SCHEMA`] as the collection's metadata records it.
    fn current() -> Option<serde_json::Value> {
        Some(serde_json::json!(PAYLOAD_SCHEMA))
    }

    #[test]
    fn a_collection_without_an_identity_is_stamped() {
        assert_eq!(
            check_existing(C, Some(384), None, None, &bge(), 384).unwrap(),
            Existing::Stamp
        );
    }

    /// MOD-144 Decision B: this embedder under this payload layout is used as it is.
    #[test]
    fn a_current_payload_stamp_matches() {
        assert_eq!(
            check_existing(C, Some(384), stored(&bge()), current(), &bge(), 384).unwrap(),
            Existing::Matches
        );
    }

    /// MOD-144 Decision B: this embedder under an older payload layout is rebuilt, whatever the
    /// older value is; a stamp that is not a number is not this htui's and is rebuilt too.
    #[test]
    fn an_older_payload_stamp_is_rebuilt() {
        for older in [
            serde_json::json!(PAYLOAD_SCHEMA - 1),
            serde_json::json!(0),
            serde_json::json!("2"),
        ] {
            assert_eq!(
                check_existing(
                    C,
                    Some(384),
                    stored(&bge()),
                    Some(older.clone()),
                    &bge(),
                    384
                )
                .unwrap(),
                Existing::Rebuild,
                "{older}"
            );
        }
    }

    /// MOD-144 R1 (M2): a payload layout newer than this htui's was written by a newer htui. It is
    /// refused, never rebuilt: dropping it would throw away a newer htui's index, and the two
    /// would drop each other's on every connect. The refusal is an `embedder mismatch` (Qdrant
    /// answered; retrying does not help) and names both versions and the remedy.
    #[test]
    fn a_newer_payload_stamp_is_refused_not_rebuilt() {
        let newer = PAYLOAD_SCHEMA + 1;
        let err = check_existing(
            C,
            Some(384),
            stored(&bge()),
            Some(serde_json::json!(newer)),
            &bge(),
            384,
        )
        .unwrap_err();
        assert!(is_embedder_mismatch(&err), "{err}");
        let text = err.to_string();
        assert!(
            text.contains(&format!(
                "collection `{C}` is an index written by a newer htui (payload schema {newer} > \
                 {PAYLOAD_SCHEMA}); upgrade htui or delete collection `{C}`"
            )),
            "{text}"
        );
    }

    /// MOD-144 Decision B: a collection that records this embedder and no payload layout was
    /// filled before the stamp existed (the old eight-value `status`), so it is rebuilt.
    #[test]
    fn a_missing_payload_stamp_on_a_stamped_collection_is_rebuilt() {
        assert_eq!(
            check_existing(C, Some(384), stored(&bge()), None, &bge(), 384).unwrap(),
            Existing::Rebuild
        );
    }

    /// MOD-144 PD2: a collection that records no embedder is stamped, never dropped, whatever its
    /// payload stamp says: a Qdrant that keeps no metadata would otherwise drop it on every
    /// connect.
    #[test]
    fn a_collection_without_an_identity_is_stamped_not_rebuilt() {
        for payload in [None, Some(serde_json::json!(1)), current()] {
            assert_eq!(
                check_existing(C, Some(384), None, payload.clone(), &bge(), 384).unwrap(),
                Existing::Stamp,
                "{payload:?}"
            );
        }
    }

    /// MOD-144 Decision B: a create writes both keys, the payload layout as a number that reads
    /// back through Qdrant's metadata as [`PAYLOAD_SCHEMA`]. A stamp (R1) writes the embedder
    /// alone: the collection it lands on was filled by an htui that recorded no embedder, so its
    /// payload is not known to be this layout's, and the next connect rebuilds it once.
    #[test]
    fn the_metadata_records_the_payload_schema() {
        let settings = QdrantSettings::new(
            htui_core::qdrant::QdrantUrl::parse("http://127.0.0.1:1").expect("a valid URL"),
            None,
        );
        let store = QdrantStore::new(&settings, Broken, C).expect("no call yet");
        let metadata = store.metadata().expect("the metadata");
        assert_eq!(
            metadata.get(EMBEDDER_KEY),
            Some(&serde_json::to_value(EmbedderIdentity::hash(384)).unwrap())
        );
        let payload = metadata.get(PAYLOAD_SCHEMA_KEY).cloned();
        assert_eq!(payload, current());
        let back = payload.map(|value| serde_json::Value::from(Value::from(value)));
        assert_eq!(
            back.as_ref().and_then(serde_json::Value::as_u64),
            Some(PAYLOAD_SCHEMA),
            "{back:?}"
        );
        assert_eq!(metadata.len(), 2, "{metadata:?}");
        let stamp = store.stamp_metadata().expect("the stamp");
        assert_eq!(
            stamp.keys().collect::<Vec<_>>(),
            vec![EMBEDDER_KEY],
            "a stamp records the embedder only: {stamp:?}"
        );
        assert_eq!(stamp.get(EMBEDDER_KEY), metadata.get(EMBEDDER_KEY));
    }

    #[test]
    fn another_identity_is_refused_naming_both_and_the_remedy() {
        let hash = EmbedderIdentity::hash(384);
        let err = check_existing(C, Some(384), stored(&hash), None, &bge(), 384)
            .unwrap_err()
            .to_string();
        assert_names_the_remedy(&err);
        assert!(err.contains("holds vectors from hash/384"), "{err}");
        assert!(
            err.contains(&format!("but this htui embeds with {}", bge())),
            "{err}"
        );
    }

    #[test]
    fn another_width_is_refused_before_any_stamp() {
        for stored_id in [None, stored(&bge())] {
            let err = check_existing(C, Some(8), stored_id, None, &bge(), 384)
                .unwrap_err()
                .to_string();
            assert_names_the_remedy(&err);
            assert!(
                err.contains("holds 8-wide `dense` vectors, but this htui embeds 384-wide ones"),
                "{err}"
            );
        }
    }

    #[test]
    fn a_collection_without_a_dense_vector_is_refused() {
        let err = check_existing(C, None, None, None, &bge(), 384)
            .unwrap_err()
            .to_string();
        assert_names_the_remedy(&err);
        assert!(err.contains("has no `dense` vector"), "{err}");
    }

    #[test]
    fn an_unreadable_identity_is_refused() {
        let err = check_existing(
            C,
            Some(384),
            Some(serde_json::json!("garbage")),
            current(),
            &bge(),
            384,
        )
        .unwrap_err()
        .to_string();
        assert_names_the_remedy(&err);
        assert!(err.contains("holds vectors from \"garbage\""), "{err}");
    }

    /// Review R1 M2: Qdrant answering `PERMISSION_DENIED` (7) or `UNAUTHENTICATED` (16) refused
    /// this client's API key; every other answer, and no answer, is what it was.
    #[test]
    fn an_auth_answer_is_qdrant_refused_and_nothing_else_is() {
        for code in [7, 16] {
            let err = qdrant_with_code("collection exists", Some(code), "Invalid api-key");
            assert!(is_qdrant_refused(&err), "{err}");
            assert!(!is_embedder_mismatch(&err), "{err}");
            assert!(
                err.to_string().contains("API key"),
                "names the remedy: {err}"
            );
        }
        for code in [None, Some(14), Some(2), Some(5)] {
            let err = qdrant_with_code("collection exists", code, "transport error");
            assert!(!is_qdrant_refused(&err), "{code:?}: {err}");
            assert_eq!(err, backend("collection exists", "transport error"));
        }
        assert!(!is_qdrant_refused(&StoreError::Unreachable(format!(
            "{QDRANT_REFUSED}: not a backend error"
        ))));
    }

    /// MOD-160 D9: a failed call reads as the warning it is: Qdrant refusing the key, a collection
    /// this htui cannot search, and everything else (no answer, a transport or server error).
    #[test]
    fn probe_from_error_tells_refused_mismatch_and_unreachable() {
        for code in [7, 16] {
            let err = qdrant_with_code("collection exists", Some(code), "Invalid api-key");
            let Probe::Refused(sentence) = Probe::from_error(&err) else {
                panic!("{err} is a refusal");
            };
            assert!(sentence.starts_with(QDRANT_REFUSED), "{sentence}");
            assert!(sentence.contains("API key"), "names the remedy: {sentence}");
        }
        let mismatch = check_existing(C, Some(8), None, None, &bge(), 384).unwrap_err();
        let Probe::Mismatch(sentence) = Probe::from_error(&mismatch) else {
            panic!("{mismatch} is a mismatch");
        };
        assert!(sentence.starts_with(EMBEDDER_MISMATCH), "{sentence}");
        assert!(sentence.contains("8-wide"), "{sentence}");
        for code in [None, Some(14), Some(2)] {
            let err = qdrant_with_code("collection exists", code, "transport error");
            assert_eq!(
                Probe::from_error(&err),
                Probe::Unreachable("qdrant: collection exists: transport error".to_owned()),
                "{code:?}"
            );
        }
        assert!(matches!(
            Probe::from_error(&StoreError::Unreachable("gone".into())),
            Probe::Unreachable(sentence) if sentence.contains("gone")
        ));
    }

    fn closed_port(api_key: Option<&str>) -> QdrantSettings {
        QdrantSettings::new(
            htui_core::qdrant::QdrantUrl::parse("http://127.0.0.1:1").expect("a valid URL"),
            api_key.map(str::to_owned),
        )
    }

    /// MOD-160 D9, P-9: a probe answers within its bound in real time, and nothing listens on
    /// port 1. Its sentence never carries the API key.
    #[tokio::test]
    async fn a_probe_of_a_closed_port_is_unreachable_within_the_bound() {
        let settings = closed_port(Some("SENTINEL-KEY"));
        let probe = tokio::time::timeout(
            PROBE_TIMEOUT + Duration::from_secs(2),
            probe_with(&settings, C, &bge(), 384),
        )
        .await
        .expect("the probe is bounded");
        let Probe::Unreachable(sentence) = &probe else {
            panic!("a closed port is unreachable: {probe:?}");
        };
        assert!(!sentence.contains("SENTINEL"), "{sentence}");
        assert!(!format!("{probe:?}").contains("SENTINEL"), "{probe:?}");
    }

    /// MOD-160 T1 repair: qdrant-client's interceptor answers a key no request header can carry
    /// with "Malformed API key or token: <the key>". The key is refused before any client exists,
    /// as a refused key (only another key clears it), and no sentence echoes it.
    #[tokio::test]
    async fn a_malformed_api_key_is_refused_before_any_call_and_never_echoed() {
        for key in [
            "SENTINEL-KEY-\u{1}",
            "SENTINEL\r\nX-Other: 1",
            "SENTINEL\u{7f}",
        ] {
            let settings = closed_port(Some(key));
            let Err(err) = client(&settings) else {
                panic!("{key:?} cannot be a request header");
            };
            assert!(is_qdrant_refused(&err), "{err}");
            assert!(!err.to_string().contains("SENTINEL"), "{err}");
            assert!(err.to_string().contains("Settings > Qdrant"), "{err}");
            let probe = tokio::time::timeout(
                PROBE_TIMEOUT + Duration::from_secs(2),
                probe_with(&settings, C, &bge(), 384),
            )
            .await
            .expect("the probe is bounded");
            let Probe::Refused(sentence) = &probe else {
                panic!("a malformed key is refused: {probe:?}");
            };
            assert!(!sentence.contains("SENTINEL"), "{sentence}");
            assert!(!format!("{probe:?}").contains("SENTINEL"), "{probe:?}");
        }
    }

    /// The refusal is exactly the header rule: a tab and non-ASCII text are carried as they are.
    #[test]
    fn a_key_a_header_can_carry_builds_a_client() {
        for key in ["k\tey", "cl\u{e9}", "plain-key_0.9~"] {
            assert!(client(&closed_port(Some(key))).is_ok(), "{key:?}");
        }
    }

    /// MOD-160 D9: `probe` is `probe_with` the pinned model's identity, and loads nothing.
    #[cfg(feature = "local-embed")]
    #[tokio::test]
    async fn the_pinned_probe_of_a_closed_port_is_unreachable() {
        let probe = tokio::time::timeout(
            PROBE_TIMEOUT + Duration::from_secs(2),
            probe(&closed_port(None), C),
        )
        .await
        .expect("the probe is bounded");
        assert!(matches!(probe, Probe::Unreachable(_)), "{probe:?}");
    }

    /// An embedder that never answers with a vector.
    #[derive(Debug, Clone)]
    struct Broken;

    impl DenseEmbedder for Broken {
        fn dim(&self) -> usize {
            384
        }

        fn identity(&self) -> EmbedderIdentity {
            EmbedderIdentity::hash(384)
        }

        async fn embed(&self, _: Vec<String>) -> Result<Vec<Vec<f32>>, StoreError> {
            Err(StoreError::Backend("the model's session failed".into()))
        }
    }

    /// Review R1 M2: a query the embedder cannot turn into a vector is the model's failure, told
    /// apart from Qdrant's; the search fails before any call to Qdrant (nothing listens on port 1).
    #[tokio::test]
    async fn a_query_the_embedder_fails_is_a_query_embed_failure() {
        let settings = QdrantSettings::new(
            htui_core::qdrant::QdrantUrl::parse("http://127.0.0.1:1").expect("a valid URL"),
            None,
        );
        let store = QdrantStore::new(&settings, Broken, C).expect("no call yet");
        let err = store
            .search(&scoped("anything"))
            .await
            .expect_err("no vector");
        assert!(is_query_embed_failure(&err), "{err}");
        assert!(
            err.to_string().contains("the model's session failed"),
            "{err}"
        );
        assert!(!is_query_embed_failure(&backend(
            "query",
            "transport error"
        )));
        assert!(!is_qdrant_refused(&err) && !is_embedder_mismatch(&err));
    }

    #[test]
    fn the_identity_round_trips_through_qdrant_metadata() {
        let id = bge();
        let json = serde_json::to_value(&id).unwrap();
        assert_eq!(json["dim"], serde_json::json!(384));
        let back = serde_json::Value::from(Value::from(json));
        assert_eq!(
            serde_json::from_value::<EmbedderIdentity>(back).unwrap(),
            id
        );
    }

    // MOD-162 T1: the request each search arm sends.

    /// The request `VectorStore::search` built before MOD-162, copied verbatim from it and ending
    /// in `.build()`: the pin that `SearchArms::Hybrid` still sends exactly this.
    fn pre_mod_162_request(
        collection: &str,
        query: &SearchQuery,
        dense: Vec<f32>,
        sparse: Vec<(u32, f32)>,
    ) -> QueryPoints {
        let filter = search_filter(query);
        // Each arm fetches more than the final limit so the fusion has overlap to work with.
        let depth = query.limit.saturating_mul(4).max(20);
        let mut request = QueryPointsBuilder::new(collection)
            .add_prefetch(
                PrefetchQueryBuilder::default()
                    .query(Query::new_nearest(dense))
                    .using(DENSE)
                    .filter(filter.clone())
                    .limit(depth),
            )
            .query(Query::new_fusion(Fusion::Rrf))
            .filter(filter.clone())
            .limit(query.limit)
            .with_payload(true);
        if !sparse.is_empty() {
            request = request.add_prefetch(
                PrefetchQueryBuilder::default()
                    .query(Query::from(sparse))
                    .using(SPARSE)
                    .filter(filter)
                    .limit(depth),
            );
        }
        request.build()
    }

    fn dense_vector() -> Vec<f32> {
        vec![0.25, -0.5, 0.75]
    }

    fn sparse_terms() -> Vec<(u32, f32)> {
        vec![(7, 1.0), (42, 0.5)]
    }

    fn filtered() -> SearchQuery {
        SearchQuery {
            types: vec![PointType::Item, PointType::Document],
            statuses: vec![Status::Closed],
            resolutions: vec![Resolution::Rejected, Resolution::Done],
            ..scoped("MOD-34 filtered")
        }
    }

    #[test]
    fn hybrid_request_is_the_request_search_sent_before_mod_162() {
        let limit_3 = SearchQuery {
            limit: 3,
            ..scoped("?!")
        };
        let cases = [
            (scoped("MOD-34 the plan"), sparse_terms()),
            (limit_3, Vec::new()),
            (filtered(), sparse_terms()),
        ];
        for (query, sparse) in cases {
            assert_eq!(
                search_request(
                    "c",
                    &query,
                    Some(dense_vector()),
                    sparse.clone(),
                    SearchArms::Hybrid
                ),
                Some(pre_mod_162_request("c", &query, dense_vector(), sparse)),
                "{query:?}"
            );
        }
    }

    #[test]
    fn hybrid_request_prefetches_four_times_the_limit_and_at_least_twenty() {
        for (limit, depth) in [(10, 40), (3, 20)] {
            let query = SearchQuery {
                limit,
                ..scoped("MOD-34")
            };
            let request = search_request(
                "c",
                &query,
                Some(dense_vector()),
                sparse_terms(),
                SearchArms::Hybrid,
            )
            .expect("a request");
            assert_eq!(request.prefetch.len(), 2);
            assert!(request.prefetch.iter().all(|p| p.limit == Some(depth)));
            assert_eq!(request.limit, Some(limit));
        }
    }

    #[test]
    fn hybrid_request_omits_the_sparse_arm_without_terms() {
        let request = search_request(
            "c",
            &scoped("?!"),
            Some(dense_vector()),
            Vec::new(),
            SearchArms::Hybrid,
        )
        .expect("a request");
        assert_eq!(request.prefetch.len(), 1);
        assert_eq!(request.prefetch[0].using.as_deref(), Some(DENSE));
    }

    #[test]
    fn dense_request_queries_the_dense_vector_alone() {
        let query = filtered();
        let request = search_request(
            "c",
            &query,
            Some(dense_vector()),
            sparse_terms(),
            SearchArms::Dense,
        )
        .expect("a request");
        assert!(request.prefetch.is_empty());
        assert_eq!(request.collection_name, "c");
        assert_eq!(request.query, Some(Query::new_nearest(dense_vector())));
        assert_eq!(request.using.as_deref(), Some("dense"));
        assert_eq!(request.limit, Some(query.limit));
        assert_eq!(request.filter, Some(search_filter(&query)));
        assert!(request.with_payload.is_some());
    }

    #[test]
    fn sparse_request_queries_the_sparse_vector_alone() {
        let query = filtered();
        let request = search_request("c", &query, None, sparse_terms(), SearchArms::Sparse)
            .expect("a request");
        assert!(request.prefetch.is_empty());
        assert_eq!(request.collection_name, "c");
        assert_eq!(request.query, Some(Query::from(sparse_terms())));
        assert_eq!(request.using.as_deref(), Some("sparse"));
        assert_eq!(request.limit, Some(query.limit));
        assert_eq!(request.filter, Some(search_filter(&query)));
        assert!(request.with_payload.is_some());
        // The sparse arm ignores a dense vector, should a caller pass one.
        assert_eq!(
            search_request(
                "c",
                &query,
                Some(dense_vector()),
                sparse_terms(),
                SearchArms::Sparse
            ),
            Some(request)
        );
    }

    #[test]
    fn sparse_request_without_terms_is_none() {
        assert_eq!(
            search_request("c", &scoped("?!"), None, Vec::new(), SearchArms::Sparse),
            None
        );
        assert_eq!(
            search_request(
                "c",
                &scoped("?!"),
                Some(dense_vector()),
                Vec::new(),
                SearchArms::Sparse
            ),
            None
        );
    }

    #[test]
    fn dense_arms_without_a_vector_are_none() {
        for arms in [SearchArms::Hybrid, SearchArms::Dense] {
            assert_eq!(
                search_request("c", &scoped("MOD-34"), None, sparse_terms(), arms),
                None,
                "{arms:?}"
            );
        }
    }

    /// MOD-167 M2 T3, S5: a neighbour request is a nearest query by the entry's own point on the
    /// dense vector alone (no prefetch, fusion or sparse arm), over memory points of the asked
    /// projects, with the entry's own point id as a second guard against listing itself.
    #[test]
    fn neighbour_request_queries_the_entrys_own_point_on_the_dense_vector_alone() {
        let other = ProjectId(Uuid::from_u128(3));
        let projects = [ProjectId(Uuid::from_u128(2)), other];
        let request = neighbour_request("c", MEMORY, &projects, 5).expect("a request");
        assert!(request.prefetch.is_empty());
        assert_eq!(request.collection_name, "c");
        assert_eq!(
            request.query,
            Some(Query::new_nearest(VectorInput::new_id(
                memory_point_id(MEMORY).to_string()
            )))
        );
        assert_eq!(request.using.as_deref(), Some("dense"));
        assert_eq!(request.limit, Some(5));
        assert_eq!(
            request.filter,
            Some(Filter {
                must: vec![
                    Condition::matches(TYPE, "memory".to_owned()),
                    Condition::matches(
                        PROJECT_ID,
                        vec![projects[0].0.to_string(), projects[1].0.to_string()]
                    ),
                ],
                must_not: vec![Condition::has_id([memory_point_id(MEMORY).to_string()])],
                ..Filter::default()
            })
        );
        assert!(request.with_payload.is_some());
        assert_eq!(request.score_threshold, None, "no score floor (D4)");
    }

    #[test]
    fn neighbour_request_is_none_for_no_projects_or_no_limit() {
        let projects = [ProjectId(Uuid::from_u128(2))];
        assert_eq!(neighbour_request("c", MEMORY, &[], 5), None);
        assert_eq!(neighbour_request("c", MEMORY, &projects, 0), None);
    }

    const GOTCHA_TEXT: &str = "qdrant create flakes under load";

    /// A memory point `id` of project `project` with `text` (S5 tests).
    fn memory_in(id: u128, project: u128, text: &str) -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Memory {
                id: MemoryEntryId(Uuid::from_u128(id)),
                kind: MemoryKind::Gotcha,
                scope: MemoryScope::Project,
                version: 1,
                source: MemorySource::Person,
                trusted: false,
                subject: "s".into(),
                body: "b".into(),
            },
            project_id: ProjectId(Uuid::from_u128(project)),
            text: text.into(),
            ..memory()
        }
    }

    fn mem_id(id: u128) -> MemoryEntryId {
        MemoryEntryId(Uuid::from_u128(id))
    }

    fn project(id: u128) -> ProjectId {
        ProjectId(Uuid::from_u128(id))
    }

    /// MOD-167 M2 T3: the entry is never listed, an item point (even one with the entry's text) and
    /// another project's memory point are left out, and low scores stay in, since the fake has
    /// no floor either.
    #[tokio::test]
    async fn mem_neighbours_never_list_the_entry_and_leave_out_items_and_other_projects() {
        let store = MemVectorStore::new();
        store
            .upsert(vec![
                memory_in(21, 2, GOTCHA_TEXT),
                memory_in(22, 2, GOTCHA_TEXT),
                memory_in(23, 2, "qdrant retry once"),
                memory_in(24, 2, "completely unrelated words here"),
                memory_in(25, 3, GOTCHA_TEXT),
                ConceptPoint {
                    project_id: project(2),
                    text: GOTCHA_TEXT.into(),
                    ..open_item()
                },
            ])
            .await
            .unwrap();

        let found = store
            .memory_neighbours(mem_id(21), &[project(2)], 10)
            .await
            .unwrap()
            .expect("the entry has a point");
        let ids: Vec<_> = found.iter().map(|n| n.entry).collect();
        assert_eq!(ids, [mem_id(22), mem_id(23), mem_id(24)], "{found:?}");
        assert!(
            found.iter().all(|n| n.project_id == project(2)),
            "{found:?}"
        );
        assert!(
            found[2].cosine.abs() < 1e-6,
            "a point sharing no term scores 0 and is still listed: {found:?}"
        );

        // Both projects: the other project's point is now in, the entry still out.
        let both = store
            .memory_neighbours(mem_id(21), &[project(2), project(3)], 10)
            .await
            .unwrap()
            .expect("the entry has a point");
        assert!(both.iter().any(|n| n.entry == mem_id(25)), "{both:?}");
        assert!(both.iter().all(|n| n.entry != mem_id(21)), "{both:?}");
    }

    /// MOD-167 M2 T3: highest cosine first, equal cosines by entry id, cut to `limit`, and an
    /// identical text scores 1.0.
    #[tokio::test]
    async fn mem_neighbours_are_ordered_by_cosine_then_id_and_cut_to_the_limit() {
        let store = MemVectorStore::new();
        // Inserted out of order on purpose: the order is the score's, then the id's.
        store
            .upsert(vec![
                memory_in(24, 2, "qdrant retry once"),
                memory_in(23, 2, GOTCHA_TEXT),
                memory_in(21, 2, GOTCHA_TEXT),
                memory_in(22, 2, "qdrant create flakes"),
                memory_in(25, 2, GOTCHA_TEXT),
            ])
            .await
            .unwrap();
        let all = store
            .memory_neighbours(mem_id(21), &[project(2)], 10)
            .await
            .unwrap()
            .expect("the entry has a point");
        let ids: Vec<_> = all.iter().map(|n| n.entry).collect();
        assert_eq!(
            ids,
            [mem_id(23), mem_id(25), mem_id(22), mem_id(24)],
            "{all:?}"
        );
        assert!((all[0].cosine - 1.0).abs() < 1e-6, "{all:?}");
        assert!((all[1].cosine - 1.0).abs() < 1e-6, "{all:?}");
        assert!(all[1].cosine >= all[2].cosine && all[2].cosine >= all[3].cosine);
        assert!(all[2].cosine < 1.0 && all[2].cosine > 0.0, "{all:?}");

        let cut = store
            .memory_neighbours(mem_id(21), &[project(2)], 2)
            .await
            .unwrap()
            .expect("the entry has a point");
        assert_eq!(cut, all[..2], "the first two of the full answer");
        assert_eq!(
            store
                .memory_neighbours(mem_id(21), &[project(2)], 0)
                .await
                .unwrap(),
            Some(Vec::new())
        );
        assert_eq!(
            store.memory_neighbours(mem_id(21), &[], 10).await.unwrap(),
            Some(Vec::new())
        );
    }

    /// MOD-167 M2 F1 L1, L2: an entry with no point answers `None`, "the store holds no point",
    /// never an empty list that reads as "checked, nothing near", whatever else the store holds.
    #[tokio::test]
    async fn mem_neighbours_of_an_entry_with_no_point_are_none() {
        let store = MemVectorStore::new();
        store
            .upsert(vec![memory_in(22, 2, GOTCHA_TEXT)])
            .await
            .unwrap();
        let found = store
            .memory_neighbours(mem_id(21), &[project(2)], 10)
            .await
            .unwrap();
        assert_eq!(found, None);
    }

    /// MOD-167 M2 T3, S7: the fake's identity is fixed, and is not the hash embedder's.
    #[test]
    fn mem_store_embedder_is_the_fixed_term_bag_identity() {
        let identity = MemVectorStore::new().embedder();
        assert_eq!(identity, MemVectorStore::embedder_identity());
        assert_eq!(
            identity,
            EmbedderIdentity {
                model: "mem-terms".into(),
                revision: String::new(),
                onnx_sha256: String::new(),
                dim: 0,
                pooling: "none".into(),
                normalisation: "l2".into(),
            }
        );
        assert_ne!(identity, EmbedderIdentity::hash(384));
    }
}
