//! MOD-11 D12, B-3: the concept index `search_concepts` queries, adapted from the binary's
//! `ConceptIndex` to `htui_mcp::search::ConceptSearch`.
//!
//! `htui-mcp` has no `htui-store` dependency, so it speaks its own plain types; [`McpSearch`]
//! maps them to `SearchQuery` and back from `Hit` by hand. The query is scoped to the one project
//! the tool names (the session's, I-1) and never asks for resolutions, nor for notes or
//! transcripts until MOD-112 M4 maps them (M3 D13). [`production`] searches the
//! process-wide index the TUI's concepts runtime searches too ([`shared_index`], H-26).
//!
//! [`shared_index`]: crate::concepts_worker::shared_index

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use htui_mcp::search::{ConceptHit, ConceptQuery, ConceptSearch, ConceptType, OwnerKind};
use htui_store::vector::{Hit, Owner, PointType, SearchQuery};

use crate::concepts_worker::{ConceptIndex, SearchIn, shared_index};

/// `search_concepts`' index: a [`ConceptIndex`] seen as a `ConceptSearch`.
pub struct McpSearch(Arc<dyn ConceptIndex>);

impl McpSearch {
    /// The adapter over `index`.
    #[must_use]
    pub fn new(index: Arc<dyn ConceptIndex>) -> Self {
        Self(index)
    }
}

impl core::fmt::Debug for McpSearch {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("McpSearch").finish_non_exhaustive()
    }
}

impl ConceptSearch for McpSearch {
    /// MOD-112 M3 D13: a query naming no type asks for items, documents and requirements alone,
    /// so an agent never sees a note or a transcript point; M4 widens it, with the two new
    /// `ConceptType`s and scrubbed snippets.
    fn search(
        &self,
        query: ConceptQuery,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ConceptHit>, String>> + Send + '_>> {
        let query = SearchQuery {
            text: query.text,
            projects: vec![query.project],
            types: if query.types.is_empty() {
                AGENT_TYPES.to_vec()
            } else {
                query.types.into_iter().map(point_type).collect()
            },
            statuses: query.statuses,
            resolutions: Vec::new(),
            limit: query.limit,
        };
        // MOD-159 M1 D9: a session knows no workspace (MOD-112 (4)), so every collection is
        // searched; the session's project filter alone decides what it sees.
        Box::pin(async move {
            let hits = self.0.search(SearchIn::Everywhere, query).await?;
            Ok(hits.into_iter().filter_map(concept_hit).collect())
        })
    }

    fn offered(&self) -> bool {
        self.0.offered()
    }
}

/// What an agent's search asks for when the tool names no type (MOD-112 M3 D13).
const AGENT_TYPES: [PointType; 3] = [PointType::Item, PointType::Document, PointType::Requirement];

/// The index's name for a tool's type.
const fn point_type(t: ConceptType) -> PointType {
    match t {
        ConceptType::Item => PointType::Item,
        ConceptType::Document => PointType::Document,
        ConceptType::Requirement => PointType::Requirement,
    }
}

/// A hit as the tool returns it: field by field, nothing looked up. `None` for a note or a
/// transcript hit, by type or by owner (MOD-112 M3 D13): the query never asks for them, so this
/// is the defensive half, until M4 maps them.
fn concept_hit(hit: Hit) -> Option<ConceptHit> {
    Some(ConceptHit {
        point_type: match hit.point_type {
            PointType::Item => ConceptType::Item,
            PointType::Document => ConceptType::Document,
            PointType::Requirement => ConceptType::Requirement,
            PointType::Note | PointType::Transcript => return None,
        },
        owner_kind: match hit.owner {
            Owner::Item(_) => OwnerKind::Item,
            Owner::Requirement(_) => OwnerKind::Requirement,
            // MOD-147 M4 D11: a project's own document; its key is the project's slug.
            Owner::Document(_) => OwnerKind::Project,
            Owner::Note(_) | Owner::Step(_) => return None,
        },
        key: hit.key,
        document_kind: hit.document.map(|(_, kind)| kind),
        resolution: hit.resolution.map(|r| r.as_str().to_owned()),
        state: hit.state.map(|s| s.as_str().to_owned()),
        score: hit.score,
        snippet: hit.snippet,
    })
}

/// The production concept search for `htui_mcp::McpHost::with_search`: an [`McpSearch`] over the
/// process-wide index. Always `Some` in this build, in the TUI and in `htui worker` alike; the tool
/// is offered per session while a URL resolves (MOD-160 D5), and a search that cannot answer
/// (Qdrant down, the model unavailable) gets `knowledge search unavailable: <why>` from the tool
/// (R-STO-8, MOD-160 D6).
#[must_use]
pub fn production() -> Option<Arc<dyn ConceptSearch>> {
    Some(Arc::new(McpSearch::new(shared_index())))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{DateTime, Utc};
    use htui_core::model::{
        DocumentId, IndexedCollection, ItemId, ItemKindId, Priority, ProjectId, RequirementId,
        RequirementState, Resolution, Status, WorkspaceId,
    };
    use htui_mcp::search::{ConceptHit, ConceptQuery, ConceptSearch, ConceptType, OwnerKind};
    use htui_store::vector::{ConceptPoint, DocumentRef, Subject, VectorStore as _};

    use super::{McpSearch, production};
    use crate::concepts_worker::MemIndex;

    /// The words every seeded point carries, so one query finds them all.
    const WORDS: &str = "scoped concept search";

    fn at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-10-03T10:00:00Z")
            .expect("a timestamp")
            .with_timezone(&Utc)
    }

    /// An item point of `project`, closed as `resolution` when given.
    fn item(project: ProjectId, key: &str, resolution: Option<Resolution>) -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Item {
                id: ItemId::new(),
                kind_id: ItemKindId::new(),
                status: if resolution.is_some() {
                    Status::Closed
                } else {
                    Status::Open
                },
                resolution,
            },
            key: key.to_owned(),
            project_id: project,
            updated_at: at(),
            document: None,
            text: format!("{key} {WORDS}"),
        }
    }

    /// A section of `kind` of a document of an open item of `project`.
    fn document(project: ProjectId, key: &str, kind: &str) -> ConceptPoint {
        ConceptPoint {
            document: Some(DocumentRef {
                id: DocumentId::new(),
                kind: kind.to_owned(),
                version: 1,
                chunk: 0,
            }),
            ..item(project, key, None)
        }
    }

    /// A requirement point of `project`.
    fn requirement(project: ProjectId, key: &str) -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Requirement {
                id: RequirementId::new(),
                area_code: "STO".to_owned(),
                priority: Priority::Must,
                state: RequirementState::Active,
                version: 1,
            },
            key: key.to_owned(),
            project_id: project,
            updated_at: at(),
            document: None,
            text: format!("{key} {WORDS}"),
        }
    }

    /// A section of `project`'s own `kind` document, keyed by the project's slug (MOD-147 M4).
    fn owner_document(project: ProjectId, slug: &str, kind: &str) -> ConceptPoint {
        let id = DocumentId::new();
        ConceptPoint {
            subject: Subject::OwnerDocument { id },
            key: slug.to_owned(),
            project_id: project,
            updated_at: at(),
            document: Some(DocumentRef {
                id,
                kind: kind.to_owned(),
                version: 1,
                chunk: 0,
            }),
            text: format!("{slug} {WORDS}"),
        }
    }

    async fn seeded(points: Vec<ConceptPoint>) -> McpSearch {
        let index = MemIndex::new();
        index
            .store(&IndexedCollection::Workspace(WorkspaceId::new()))
            .upsert(points)
            .await
            .expect("the fake upserts");
        McpSearch::new(Arc::new(index))
    }

    fn query(project: ProjectId) -> ConceptQuery {
        ConceptQuery {
            text: WORDS.to_owned(),
            project,
            types: Vec::new(),
            statuses: Vec::new(),
            limit: 20,
        }
    }

    #[tokio::test]
    async fn a_hit_in_another_project_is_never_returned() {
        let (ours, theirs) = (ProjectId::new(), ProjectId::new());
        let search = seeded(vec![
            item(ours, "OURS-1", None),
            requirement(ours, "R-OURS-1"),
            item(theirs, "THEIRS-1", None),
            document(theirs, "THEIRS-1", "plan"),
            requirement(theirs, "R-THEIRS-1"),
        ])
        .await;

        let hits = search.search(query(ours)).await.expect("the fake answers");
        let mut keys: Vec<&str> = hits.iter().map(|hit| hit.key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["OURS-1", "R-OURS-1"]);

        let hits = search
            .search(query(theirs))
            .await
            .expect("the fake answers");
        assert_eq!(hits.len(), 3);
        assert!(
            hits.iter().all(|hit| hit.key.contains("THEIRS")),
            "{hits:?}"
        );
    }

    #[tokio::test]
    async fn hits_map_every_field_by_hand() {
        let project = ProjectId::new();
        let search = seeded(vec![
            item(project, "HTUI-1", Some(Resolution::Done)),
            document(project, "HTUI-2", "plan"),
            requirement(project, "R-STO-8"),
            owner_document(project, "htui", "goals"),
        ])
        .await;

        let mut hits = search
            .search(query(project))
            .await
            .expect("the fake answers");
        hits.sort_by(|a, b| a.key.cmp(&b.key));
        let score = |key: &str| {
            hits.iter()
                .find(|hit| hit.key == key)
                .map(|hit| hit.score)
                .expect("a hit")
        };
        assert_eq!(
            hits,
            [
                ConceptHit {
                    point_type: ConceptType::Item,
                    owner_kind: OwnerKind::Item,
                    key: "HTUI-1".to_owned(),
                    document_kind: None,
                    resolution: Some("done".to_owned()),
                    state: None,
                    score: score("HTUI-1"),
                    snippet: format!("HTUI-1 {WORDS}"),
                },
                ConceptHit {
                    point_type: ConceptType::Document,
                    owner_kind: OwnerKind::Item,
                    key: "HTUI-2".to_owned(),
                    document_kind: Some("plan".to_owned()),
                    resolution: None,
                    state: None,
                    score: score("HTUI-2"),
                    snippet: format!("HTUI-2 {WORDS}"),
                },
                ConceptHit {
                    point_type: ConceptType::Requirement,
                    owner_kind: OwnerKind::Requirement,
                    key: "R-STO-8".to_owned(),
                    document_kind: None,
                    resolution: None,
                    state: Some("active".to_owned()),
                    score: score("R-STO-8"),
                    snippet: format!("R-STO-8 {WORDS}"),
                },
                // MOD-147 M4 D11: the project's own document.
                ConceptHit {
                    point_type: ConceptType::Document,
                    owner_kind: OwnerKind::Project,
                    key: "htui".to_owned(),
                    document_kind: Some("goals".to_owned()),
                    resolution: None,
                    state: None,
                    score: score("htui"),
                    snippet: format!("htui {WORDS}"),
                },
            ]
        );
        assert!(hits.iter().all(|hit| hit.score > 0.0), "{hits:?}");

        // The query's types, statuses and limit reach the index.
        let requirements = search
            .search(ConceptQuery {
                types: vec![ConceptType::Requirement],
                ..query(project)
            })
            .await
            .expect("the fake answers");
        assert_eq!(requirements.len(), 1);
        assert_eq!(requirements[0].key, "R-STO-8");
        let closed = search
            .search(ConceptQuery {
                statuses: vec![Status::Closed],
                ..query(project)
            })
            .await
            .expect("the fake answers");
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].key, "HTUI-1");
        let one = search
            .search(ConceptQuery {
                limit: 1,
                ..query(project)
            })
            .await
            .expect("the fake answers");
        assert_eq!(one.len(), 1);
    }

    /// MOD-159 M1 D9: a session knows no workspace, so its search reads every workspace's
    /// collection and the global one, and the session's project filter alone decides.
    #[tokio::test]
    async fn a_session_search_reads_every_collection_through_its_project_filter() {
        let (ours, theirs) = (ProjectId::new(), ProjectId::new());
        let index = MemIndex::new();
        for (collection, points) in [
            (
                IndexedCollection::Workspace(WorkspaceId::new()),
                vec![item(ours, "OURS-1", None), item(theirs, "THEIRS-1", None)],
            ),
            (
                IndexedCollection::Workspace(WorkspaceId::new()),
                vec![requirement(ours, "R-OURS-1")],
            ),
            (IndexedCollection::Global, vec![item(ours, "OURS-2", None)]),
        ] {
            index
                .store(&collection)
                .upsert(points)
                .await
                .expect("the fake upserts");
        }
        let search = McpSearch::new(Arc::new(index));

        let hits = search.search(query(ours)).await.expect("the fake answers");
        let mut keys: Vec<&str> = hits.iter().map(|hit| hit.key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["OURS-1", "OURS-2", "R-OURS-1"]);
    }

    #[tokio::test]
    async fn an_index_failure_is_its_cause() {
        let search = McpSearch::new(Arc::new(MemIndex::new().failing("qdrant: query: refused")));
        assert_eq!(
            search.search(query(ProjectId::new())).await,
            Err("qdrant: query: refused".to_owned())
        );
    }

    /// An index that reads settings and resolves none: it offers nothing.
    struct Unoffered;

    impl crate::concepts_worker::ConceptIndex for Unoffered {
        fn search(
            &self,
            _: crate::concepts_worker::SearchIn,
            _: htui_store::vector::SearchQuery,
        ) -> futures::future::BoxFuture<'_, Result<Vec<htui_store::vector::Hit>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn sync(
            &self,
            _: htui_store::Backend,
            _: IndexedCollection,
            _: htui_core::model::Scope,
            _: Box<dyn crate::concepts_worker::DeleteGuardDyn>,
        ) -> futures::future::BoxFuture<'_, Result<htui_store::vector_sync::SyncReport, String>>
        {
            Box::pin(async { Ok(htui_store::vector_sync::SyncReport::default()) })
        }
        fn offered(&self) -> bool {
            false
        }
    }

    /// MOD-112 M3 D13: notes and transcripts stay out of an agent's search until M4 maps them
    /// (and scrubs their snippets): the query never asks for them, and a hit of either maps to
    /// nothing. The note and the transcript match the query more strongly than the item, and one
    /// hit is asked for (M3 R1 L1): only the default type filter keeps that one hit an item.
    #[tokio::test]
    async fn notes_and_transcripts_are_not_returned_to_agents_yet() {
        use htui_core::model::{EventKind, EventRole, NoteId, RunId, StepId};
        use htui_store::vector::{Hit, HitAbout, Owner, PointType};

        const STRONGER: &str = "transcript note words";
        let project = ProjectId::new();
        let item_id = ItemId::new();
        let (step, run) = (StepId::new(), RunId::new());
        let ours = |subject: Subject| ConceptPoint {
            subject,
            key: "HTUI-1".to_owned(),
            project_id: project,
            updated_at: at(),
            document: None,
            text: format!("{WORDS} {STRONGER}"),
        };
        let search = seeded(vec![
            item(project, "HTUI-1", None),
            ours(Subject::Note {
                id: NoteId::new(),
                item: item_id,
                by_step: None,
                chunk: 0,
            }),
            ours(Subject::Transcript {
                item: item_id,
                run,
                step,
                phase: "implement".to_owned(),
                seq: 3,
                turn: 1,
                kind: EventKind::AssistantText,
                role: EventRole::Agent,
                chunk: 0,
            }),
        ])
        .await;
        let hits = search
            .search(ConceptQuery {
                text: format!("{WORDS} {STRONGER}"),
                limit: 1,
                ..query(project)
            })
            .await
            .expect("the fake answers");
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].point_type, ConceptType::Item);

        let hit = |point_type, owner, about| Hit {
            point_type,
            owner,
            project_id: ProjectId::default(),
            key: "HTUI-1".to_owned(),
            document: None,
            resolution: None,
            state: None,
            score: 1.0,
            snippet: WORDS.to_owned(),
            about,
        };
        let note = HitAbout::Note {
            item: item_id,
            by_step: None,
        };
        let event = HitAbout::Transcript {
            item: item_id,
            run,
            step,
            phase: "implement".to_owned(),
            seq: 3,
            kind: EventKind::Prompt,
            role: EventRole::User,
        };
        assert_eq!(
            super::concept_hit(hit(
                PointType::Note,
                Owner::Note(NoteId::new()),
                Some(note.clone())
            )),
            None
        );
        assert_eq!(
            super::concept_hit(hit(PointType::Transcript, Owner::Step(step), Some(event))),
            None
        );
        // Defensive: either owner under another type maps to nothing too.
        assert_eq!(
            super::concept_hit(hit(PointType::Item, Owner::Step(step), None)),
            None
        );
        assert_eq!(
            super::concept_hit(hit(
                PointType::Document,
                Owner::Note(NoteId::new()),
                Some(note)
            )),
            None
        );
        assert!(super::concept_hit(hit(PointType::Item, Owner::Item(item_id), None)).is_some());
    }

    /// MOD-160 D5: the adapter offers the tool exactly when its index does.
    #[test]
    fn the_adapter_forwards_the_offer() {
        assert!(!McpSearch::new(Arc::new(Unoffered)).offered());
        assert!(McpSearch::new(Arc::new(MemIndex::new())).offered());
    }

    #[test]
    fn production_offers_the_shared_index() {
        assert!(production().is_some(), "T7 attaches the concept index");
    }
}
