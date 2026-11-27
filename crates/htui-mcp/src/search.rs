//! The `search_concepts` seam (MOD-11 D12, blueprint B-3): what the tool asks of the concept
//! index, in this crate's own plain types, scoped to the session's read reach by the tool (I-1,
//! MOD-112 M4 D1).
//!
//! `htui-mcp` has no `htui-store` dependency (D1), so it cannot name `SearchQuery`, `Hit` or
//! `PointType`; the `htui` binary implements [`ConceptSearch`] over its index and maps those types
//! by hand. `None` for the host's search handle leaves the tool unadvertised, and so does a handle
//! whose [`ConceptSearch::offered`] says no when a session opens (MOD-160 D5).

use std::future::Future;
use std::pin::Pin;

use htui_core::model::{
    EventKind, EventRole, MemoryKind, MemoryScope, MemorySource, ProjectId, RunId, Status, StepId,
    WorkspaceId,
};

/// The concept index, as `search_concepts` sees it, scoped to the session's read reach by the
/// tool (I-1). Object-safe, `Send + Sync`.
pub trait ConceptSearch: Send + Sync + core::fmt::Debug {
    /// The hits for `query`, best first, with the workspaces whose collection could not be read
    /// while another workspace's was (MOD-112 M4 D10).
    ///
    /// # Errors
    ///
    /// A one-line cause (the index or the embedding model is unavailable, or no workspace
    /// collection answered); the tool answers `knowledge search unavailable: <cause>`
    /// (`htui_core::qdrant::unavailable`, R-STO-8, MOD-160 D6).
    fn search(
        &self,
        query: ConceptQuery,
    ) -> Pin<Box<dyn Future<Output = Result<ConceptAnswer, String>> + Send + '_>>;

    /// MOD-160 D5: whether the tool is offered to a session opened now; read once at `open`,
    /// never awaited (`open` runs on the store loop for a chat, `R-NF-3`). Offered by default.
    fn offered(&self) -> bool {
        true
    }
}

/// One search, scoped to the session's read reach by the tool (never by its arguments, I-1;
/// MOD-112 M4 D2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConceptQuery {
    /// The query text.
    pub text: String,
    /// The projects searched: the reach's, or the one `project` named; never empty.
    pub projects: Vec<ProjectId>,
    /// The workspaces whose collections are searched (the reach's); the global one always is.
    pub workspaces: Vec<WorkspaceId>,
    /// Point types to keep; empty keeps every type an agent may search.
    pub types: Vec<ConceptType>,
    /// Item statuses to keep; empty keeps every status.
    pub statuses: Vec<Status>,
    /// At most this many hits.
    pub limit: u64,
}

/// What a hit's point is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConceptType {
    /// An item's title and description.
    Item,
    /// A document's body.
    Document,
    /// A requirement.
    Requirement,
    /// A section of an item's note (MOD-112 M4 D4).
    Note,
    /// A section of a run step's transcript event (MOD-112 M4 D4).
    Transcript,
    /// A memory entry (MOD-167 M1 S7).
    Memory,
}

impl ConceptType {
    /// Every type, in wire order.
    pub const ALL: [Self; 6] = [
        Self::Item,
        Self::Document,
        Self::Requirement,
        Self::Note,
        Self::Transcript,
        Self::Memory,
    ];

    /// The wire name: `item`, `document`, `requirement`, `note`, `transcript` or `memory`.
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

    /// The type a wire name names, or `None`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

/// What owns a hit's point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerKind {
    /// An item (its own point, one of its documents, one of its notes or one of its runs'
    /// transcript events).
    Item,
    /// A requirement.
    Requirement,
    /// A project's or a workspace's own document (MOD-147 M4 D11), or one of its memory entries
    /// (MOD-167 M1 S10); `key` is its slug.
    Project,
}

/// One hit, as the index carries it: no title or status lookups. The tool qualifies its key by
/// the reach and serialises its own wire shape (MOD-112 M4 D7).
#[derive(Debug, Clone, PartialEq)]
pub struct ConceptHit {
    /// The point's type.
    pub point_type: ConceptType,
    /// The point's owner.
    pub owner_kind: OwnerKind,
    /// The owner's key (`HTUI-12`, `R-STO-8`), or a project's slug (`htui`) on its own document or
    /// memory entry.
    pub key: String,
    /// A document point's kind.
    pub document_kind: Option<String>,
    /// A closed item's resolution.
    pub resolution: Option<String>,
    /// A requirement's state.
    pub state: Option<String>,
    /// The similarity score.
    pub score: f32,
    /// The matched text, shortened.
    pub snippet: String,
    /// The point's project.
    pub project_id: ProjectId,
    /// What a note, a transcript or a memory hit says about its row; `None` on every other hit.
    pub about: Option<ConceptAbout>,
}

/// The row a note, a transcript or a memory hit came from (MOD-112 M4 D6, MOD-167 M1 S10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConceptAbout {
    /// A note of the hit's item.
    Note {
        /// The agent step the note came through; `None` for a person's note.
        by_step: Option<StepId>,
    },
    /// A transcript event of one of the hit's item's runs.
    Transcript {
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
        /// The event's role (`R-ID-6`).
        role: EventRole,
    },
    /// A memory entry of the hit's project (a workspace's scope row for a workspace entry): the
    /// whole entry, so the answer needs no store read, and who wrote it and how far to trust it
    /// (MOD-167 M1 F1 R1).
    Memory {
        /// The entry's kind.
        kind: MemoryKind,
        /// Whose memory it is.
        scope: MemoryScope,
        /// Who wrote the entry.
        source: MemorySource,
        /// The `trust` the prompt renders for it: `person-trusted`, `person-written` or
        /// `model-written`, so an unverified entry is marked as one.
        trust: String,
        /// The entry's subject.
        subject: String,
        /// The entry's body.
        body: String,
    },
}

/// A search's answer (MOD-112 M4 D10): its hits, best first, and the workspaces whose collection
/// failed while another workspace's answered (the global collection is never named).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ConceptAnswer {
    /// The hits, best first.
    pub hits: Vec<ConceptHit>,
    /// The workspaces that could not be searched, in first-failure order, each once.
    pub unavailable: Vec<WorkspaceId>,
}

#[cfg(test)]
mod tests {
    use super::{ConceptType, OwnerKind};

    /// MOD-147 M4 D11: the wire names of a hit's owner.
    #[test]
    fn an_owner_kind_serialises_its_wire_name() {
        for (kind, wire) in [
            (OwnerKind::Item, "item"),
            (OwnerKind::Requirement, "requirement"),
            (OwnerKind::Project, "project"),
        ] {
            assert_eq!(
                serde_json::to_value(kind).expect("serialises"),
                serde_json::json!(wire)
            );
        }
    }

    #[test]
    fn a_concept_type_parses_its_own_wire_name_only() {
        let names: Vec<&str> = ConceptType::ALL.iter().map(|t| t.as_str()).collect();
        assert_eq!(
            names,
            [
                "item",
                "document",
                "requirement",
                "note",
                "transcript",
                "memory"
            ]
        );
        for t in ConceptType::ALL {
            assert_eq!(ConceptType::parse(t.as_str()), Some(t));
            assert_eq!(
                serde_json::to_value(t).expect("serialises"),
                serde_json::json!(t.as_str())
            );
        }
        assert_eq!(ConceptType::parse("Item"), None);
        assert_eq!(ConceptType::parse("code"), None);
    }
}
