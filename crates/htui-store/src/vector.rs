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
mod tests;
