//! MOD-11 D12, B-3: the concept index `search_concepts` queries, adapted from the binary's
//! `ConceptIndex` to `htui_mcp::search::ConceptSearch`.
//!
//! `htui-mcp` has no `htui-store` dependency, so it speaks its own plain types; [`McpSearch`]
//! maps them to `SearchQuery` and back from `Hit` by hand. The query is scoped to the session's
//! read reach by the tool (I-1, MOD-112 M4 D1): its projects, searched in its workspaces'
//! collections and the global one, never asking for resolutions. A query naming no type asks
//! for the six an agent may search, notes, transcripts and memory entries included. [`production`]
//! searches the process-wide index the TUI's concepts runtime searches too ([`shared_index`],
//! H-26).
//!
//! [`shared_index`]: crate::concepts_worker::shared_index

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use htui_mcp::search::{
    ConceptAbout, ConceptAnswer, ConceptHit, ConceptQuery, ConceptSearch, ConceptType, OwnerKind,
};
use htui_store::vector::{Hit, HitAbout, Owner, PointType, SearchQuery};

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
    /// MOD-112 M4 D1, D10: the query's projects in its workspaces' collections and the global
    /// one, through [`ConceptIndex::search_partial`], so a workspace whose collection failed
    /// while another answered is named rather than failing the search.
    fn search(
        &self,
        query: ConceptQuery,
    ) -> Pin<Box<dyn Future<Output = Result<ConceptAnswer, String>> + Send + '_>> {
        let within = SearchIn::Workspaces(query.workspaces);
        let query = SearchQuery {
            text: query.text,
            projects: query.projects,
            types: if query.types.is_empty() {
                AGENT_TYPES.to_vec()
            } else {
                query.types.into_iter().map(point_type).collect()
            },
            statuses: query.statuses,
            resolutions: Vec::new(),
            limit: query.limit,
        };
        Box::pin(async move {
            let searched = self.0.search_partial(within, query).await?;
            Ok(ConceptAnswer {
                hits: searched.hits.into_iter().filter_map(concept_hit).collect(),
                unavailable: searched.unavailable,
            })
        })
    }

    fn offered(&self) -> bool {
        self.0.offered()
    }
}

/// What an agent's search asks for when the tool names no type (MOD-112 M4 D4): exactly these
/// six (MOD-167 M1 S7), never "every type", so a later point type joins agent search by a
/// deliberate edit.
const AGENT_TYPES: [PointType; 6] = [
    PointType::Item,
    PointType::Document,
    PointType::Requirement,
    PointType::Note,
    PointType::Transcript,
    PointType::Memory,
];

/// The index's name for a tool's type.
const fn point_type(t: ConceptType) -> PointType {
    match t {
        ConceptType::Item => PointType::Item,
        ConceptType::Document => PointType::Document,
        ConceptType::Requirement => PointType::Requirement,
        ConceptType::Note => PointType::Note,
        ConceptType::Transcript => PointType::Transcript,
        ConceptType::Memory => PointType::Memory,
    }
}

/// A hit as the tool receives it: field by field, nothing looked up (MOD-112 M4 D6). A note or a
/// transcript hit is owned by its item, a memory hit by its project (MOD-167 M1 S10). `None` on a
/// type, owner and about that do not agree, as a defensive arm: a note needs a note owner and a
/// note about, a transcript a step owner and a transcript about, a memory entry a memory owner and
/// a memory about, and an item, document or requirement hit no about.
fn concept_hit(hit: Hit) -> Option<ConceptHit> {
    let (point_type, owner_kind, about) = match (hit.point_type, hit.owner, hit.about) {
        (PointType::Note, Owner::Note(_), Some(HitAbout::Note { by_step, .. })) => (
            ConceptType::Note,
            OwnerKind::Item,
            Some(ConceptAbout::Note { by_step }),
        ),
        (
            PointType::Transcript,
            Owner::Step(_),
            Some(HitAbout::Transcript {
                run,
                step,
                phase,
                seq,
                kind,
                role,
                ..
            }),
        ) => (
            ConceptType::Transcript,
            OwnerKind::Item,
            Some(ConceptAbout::Transcript {
                run,
                step,
                phase,
                seq,
                kind,
                role,
            }),
        ),
        (
            PointType::Memory,
            Owner::Memory(_),
            Some(HitAbout::Memory {
                kind,
                scope,
                source,
                trust,
                subject,
                body,
            }),
        ) => (
            ConceptType::Memory,
            OwnerKind::Project,
            Some(ConceptAbout::Memory {
                kind,
                scope,
                source,
                trust,
                subject,
                body,
            }),
        ),
        (PointType::Item, owner, None) => (ConceptType::Item, plain_owner(owner)?, None),
        (PointType::Document, owner, None) => (ConceptType::Document, plain_owner(owner)?, None),
        (PointType::Requirement, owner, None) => {
            (ConceptType::Requirement, plain_owner(owner)?, None)
        }
        _ => return None,
    };
    Some(ConceptHit {
        point_type,
        owner_kind,
        key: hit.key,
        document_kind: hit.document.map(|(_, kind)| kind),
        resolution: hit.resolution.map(|r| r.as_str().to_owned()),
        state: hit.state.map(|s| s.as_str().to_owned()),
        score: hit.score,
        snippet: hit.snippet,
        project_id: hit.project_id,
        about,
    })
}

/// The owner kind of an item, document or requirement hit; `None` for a note, a step or a memory
/// owner (a memory hit is mapped in [`concept_hit`]).
const fn plain_owner(owner: Owner) -> Option<OwnerKind> {
    match owner {
        Owner::Item(_) => Some(OwnerKind::Item),
        Owner::Requirement(_) => Some(OwnerKind::Requirement),
        // MOD-147 M4 D11: a project's own document; its key is the project's slug.
        Owner::Document(_) => Some(OwnerKind::Project),
        Owner::Note(_) | Owner::Step(_) | Owner::Memory(_) => None,
    }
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
        DocumentId, EventKind, EventRole, IndexedCollection, ItemId, ItemKindId, MemoryEntryId,
        MemoryKind, MemoryScope, MemorySource, NoteId, Priority, ProjectId, RequirementId,
        RequirementState, Resolution, RunId, Status, StepId, WorkspaceId,
    };
    use htui_mcp::search::{
        ConceptAbout, ConceptAnswer, ConceptHit, ConceptQuery, ConceptSearch, ConceptType,
        OwnerKind,
    };
    use htui_store::vector::{
        ConceptPoint, DocumentRef, Hit, HitAbout, Owner, PointType, Subject, VectorStore as _,
    };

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

    /// A memory entry point of `project`, keyed by the project's `slug` (MOD-167 M1 S1).
    fn memory(
        project: ProjectId,
        slug: &str,
        kind: MemoryKind,
        scope: MemoryScope,
    ) -> ConceptPoint {
        ConceptPoint {
            subject: Subject::Memory {
                id: MemoryEntryId::new(),
                kind,
                scope,
                version: 2,
                source: MemorySource::Run,
                trusted: true,
                subject: format!("{slug} subject"),
                body: format!("{slug} body"),
            },
            key: slug.to_owned(),
            project_id: project,
            updated_at: at(),
            document: None,
            text: format!("{slug} {WORDS}"),
        }
    }

    /// A point of item `key` of `project` about `subject` (a note or a transcript event).
    fn about(project: ProjectId, key: &str, subject: Subject) -> ConceptPoint {
        ConceptPoint {
            subject,
            key: key.to_owned(),
            project_id: project,
            updated_at: at(),
            document: None,
            text: format!("{key} {WORDS}"),
        }
    }

    /// A transcript event point's subject: `kind` by `role` at `seq` of `step` of `run`.
    fn event(
        item: ItemId,
        (run, step): (RunId, StepId),
        seq: i32,
        kind: EventKind,
        role: EventRole,
    ) -> Subject {
        Subject::Transcript {
            item,
            run,
            step,
            phase: "implement".to_owned(),
            seq,
            turn: 1,
            kind,
            role,
            chunk: 0,
        }
    }

    /// One workspace's collection holding `points`, behind the adapter, and the workspace.
    async fn seeded(points: Vec<ConceptPoint>) -> (McpSearch, WorkspaceId) {
        let (index, workspace) = (MemIndex::new(), WorkspaceId::new());
        index
            .store(&IndexedCollection::Workspace(workspace))
            .upsert(points)
            .await
            .expect("the fake upserts");
        (McpSearch::new(Arc::new(index)), workspace)
    }

    fn query(projects: &[ProjectId], workspace: WorkspaceId) -> ConceptQuery {
        ConceptQuery {
            text: WORDS.to_owned(),
            projects: projects.to_vec(),
            workspaces: vec![workspace],
            types: Vec::new(),
            statuses: Vec::new(),
            limit: 20,
        }
    }

    /// The answer's hits, the fake having named no workspace.
    async fn hits(search: &McpSearch, query: ConceptQuery) -> Vec<ConceptHit> {
        let answer = search.search(query).await.expect("the fake answers");
        assert!(answer.unavailable.is_empty(), "{answer:?}");
        answer.hits
    }

    fn sorted_keys(hits: &[ConceptHit]) -> Vec<&str> {
        let mut keys: Vec<&str> = hits.iter().map(|hit| hit.key.as_str()).collect();
        keys.sort_unstable();
        keys
    }

    #[tokio::test]
    async fn a_hit_outside_the_queried_projects_is_never_returned() {
        let (ours, also, theirs) = (ProjectId::new(), ProjectId::new(), ProjectId::new());
        let (search, workspace) = seeded(vec![
            item(ours, "OURS-1", None),
            requirement(ours, "R-OURS-1"),
            item(also, "ALSO-1", None),
            item(theirs, "THEIRS-1", None),
            document(theirs, "THEIRS-1", "plan"),
            requirement(theirs, "R-THEIRS-1"),
        ])
        .await;

        let found = hits(&search, query(&[ours, also], workspace)).await;
        assert_eq!(sorted_keys(&found), ["ALSO-1", "OURS-1", "R-OURS-1"]);

        let found = hits(&search, query(&[theirs], workspace)).await;
        assert_eq!(found.len(), 3);
        assert!(
            found.iter().all(|hit| hit.key.contains("THEIRS")),
            "{found:?}"
        );
    }

    #[tokio::test]
    async fn hits_map_every_field_by_hand() {
        let project = ProjectId::new();
        let (item_id, run, step, by_step) =
            (ItemId::new(), RunId::new(), StepId::new(), StepId::new());
        let (search, workspace) = seeded(vec![
            item(project, "HTUI-1", Some(Resolution::Done)),
            document(project, "HTUI-2", "plan"),
            requirement(project, "R-STO-8"),
            owner_document(project, "htui", "goals"),
            memory(project, "mem", MemoryKind::Gotcha, MemoryScope::Workspace),
            about(
                project,
                "HTUI-3",
                Subject::Note {
                    id: NoteId::new(),
                    item: item_id,
                    by_step: Some(by_step),
                    chunk: 0,
                },
            ),
            about(
                project,
                "HTUI-4",
                event(
                    item_id,
                    (run, step),
                    3,
                    EventKind::AssistantText,
                    EventRole::Agent,
                ),
            ),
        ])
        .await;

        let mut found = hits(&search, query(&[project], workspace)).await;
        found.sort_by(|a, b| a.key.cmp(&b.key));
        let score = |key: &str| {
            found
                .iter()
                .find(|hit| hit.key == key)
                .map(|hit| hit.score)
                .expect("a hit")
        };
        let plain = |point_type, owner_kind, key: &str| ConceptHit {
            point_type,
            owner_kind,
            key: key.to_owned(),
            document_kind: None,
            resolution: None,
            state: None,
            score: score(key),
            snippet: format!("{key} {WORDS}"),
            project_id: project,
            about: None,
        };
        assert_eq!(
            found,
            [
                ConceptHit {
                    resolution: Some("done".to_owned()),
                    ..plain(ConceptType::Item, OwnerKind::Item, "HTUI-1")
                },
                ConceptHit {
                    document_kind: Some("plan".to_owned()),
                    ..plain(ConceptType::Document, OwnerKind::Item, "HTUI-2")
                },
                // MOD-112 M4 D6: a note hit is its item's, with who wrote it.
                ConceptHit {
                    about: Some(ConceptAbout::Note {
                        by_step: Some(by_step)
                    }),
                    ..plain(ConceptType::Note, OwnerKind::Item, "HTUI-3")
                },
                // A transcript hit is its item's, with the event's row.
                ConceptHit {
                    about: Some(ConceptAbout::Transcript {
                        run,
                        step,
                        phase: "implement".to_owned(),
                        seq: 3,
                        kind: EventKind::AssistantText,
                        role: EventRole::Agent,
                    }),
                    ..plain(ConceptType::Transcript, OwnerKind::Item, "HTUI-4")
                },
                ConceptHit {
                    state: Some("active".to_owned()),
                    ..plain(ConceptType::Requirement, OwnerKind::Requirement, "R-STO-8")
                },
                // MOD-147 M4 D11: the project's own document.
                ConceptHit {
                    document_kind: Some("goals".to_owned()),
                    ..plain(ConceptType::Document, OwnerKind::Project, "htui")
                },
                // MOD-167 M1 S10: a memory hit is the project's, with its whole entry.
                ConceptHit {
                    about: Some(ConceptAbout::Memory {
                        kind: MemoryKind::Gotcha,
                        scope: MemoryScope::Workspace,
                        // F1 R1: a run's entry a person marked trusted says both.
                        source: MemorySource::Run,
                        trust: "person-trusted".to_owned(),
                        subject: "mem subject".to_owned(),
                        body: "mem body".to_owned(),
                    }),
                    ..plain(ConceptType::Memory, OwnerKind::Project, "mem")
                },
            ]
        );
        assert!(found.iter().all(|hit| hit.score > 0.0), "{found:?}");

        // The query's types, statuses and limit reach the index.
        let requirements = hits(
            &search,
            ConceptQuery {
                types: vec![ConceptType::Requirement],
                ..query(&[project], workspace)
            },
        )
        .await;
        assert_eq!(sorted_keys(&requirements), ["R-STO-8"]);
        let notes = hits(
            &search,
            ConceptQuery {
                types: vec![ConceptType::Note, ConceptType::Transcript],
                ..query(&[project], workspace)
            },
        )
        .await;
        assert_eq!(sorted_keys(&notes), ["HTUI-3", "HTUI-4"]);
        let memories = hits(
            &search,
            ConceptQuery {
                types: vec![ConceptType::Memory],
                ..query(&[project], workspace)
            },
        )
        .await;
        assert_eq!(sorted_keys(&memories), ["mem"]);
        let closed = hits(
            &search,
            ConceptQuery {
                statuses: vec![Status::Closed],
                ..query(&[project], workspace)
            },
        )
        .await;
        assert_eq!(sorted_keys(&closed), ["HTUI-1"]);
        let one = hits(
            &search,
            ConceptQuery {
                limit: 1,
                ..query(&[project], workspace)
            },
        )
        .await;
        assert_eq!(one.len(), 1);
    }

    /// MOD-112 M4 D1: a search reads the named workspaces' collections and the global one, never
    /// another workspace's.
    #[tokio::test]
    async fn the_search_reads_the_named_workspaces_and_the_global_collection() {
        let project = ProjectId::new();
        let (a, b) = (WorkspaceId::new(), WorkspaceId::new());
        let index = MemIndex::new();
        for (collection, points) in [
            (
                IndexedCollection::Workspace(a),
                vec![item(project, "A-1", None)],
            ),
            (
                IndexedCollection::Workspace(b),
                vec![item(project, "B-1", None)],
            ),
            (
                IndexedCollection::Global,
                vec![item(project, "GLOBAL-1", None)],
            ),
        ] {
            index
                .store(&collection)
                .upsert(points)
                .await
                .expect("the fake upserts");
        }
        let search = McpSearch::new(Arc::new(index));

        let found = hits(&search, query(&[project], a)).await;
        assert_eq!(sorted_keys(&found), ["A-1", "GLOBAL-1"]);
        let found = hits(
            &search,
            ConceptQuery {
                workspaces: vec![a, b],
                ..query(&[project], a)
            },
        )
        .await;
        assert_eq!(sorted_keys(&found), ["A-1", "B-1", "GLOBAL-1"]);
    }

    /// MOD-112 M4 D10: a workspace whose collection failed while another answered is named, and
    /// the others' hits stand.
    #[tokio::test]
    async fn a_failing_workspace_is_named_unavailable() {
        let project = ProjectId::new();
        let (a, b) = (WorkspaceId::new(), WorkspaceId::new());
        let index = MemIndex::new().failing_in(&IndexedCollection::Workspace(b));
        for (workspace, key) in [(a, "A-1"), (b, "B-1")] {
            index
                .store(&IndexedCollection::Workspace(workspace))
                .upsert(vec![item(project, key, None)])
                .await
                .expect("the fake upserts");
        }
        let search = McpSearch::new(Arc::new(index));

        let answer = search
            .search(ConceptQuery {
                workspaces: vec![a, b],
                ..query(&[project], a)
            })
            .await
            .expect("a partial answer");
        assert_eq!(answer.unavailable, [b]);
        assert_eq!(sorted_keys(&answer.hits), ["A-1"]);
    }

    #[tokio::test]
    async fn an_index_failure_is_its_cause() {
        let search = McpSearch::new(Arc::new(MemIndex::new().failing("qdrant: query: refused")));
        assert_eq!(
            search
                .search(query(&[ProjectId::new()], WorkspaceId::new()))
                .await,
            Err::<ConceptAnswer, _>("qdrant: query: refused".to_owned())
        );
    }

    /// An index that reads settings and resolves none: it offers nothing.
    struct Unoffered;

    impl crate::concepts_worker::ConceptIndex for Unoffered {
        fn search(
            &self,
            _: crate::concepts_worker::SearchIn,
            _: htui_store::vector::SearchQuery,
        ) -> futures::future::BoxFuture<'_, Result<Vec<Hit>, String>> {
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

    /// MOD-112 M4 D4, MOD-167 M1 S7: a query naming no type asks for all six, notes, transcripts
    /// and memory entries included. The note, the transcript and the memory entry match the query
    /// more strongly than the item, so only they come back when three hits are asked for. A hit
    /// whose type, owner and about disagree maps to nothing (D6's defensive arm).
    #[tokio::test]
    async fn a_query_naming_no_type_finds_notes_and_transcripts() {
        const STRONGER: &str = "transcript note words";
        let project = ProjectId::new();
        let item_id = ItemId::new();
        let (step, run) = (StepId::new(), RunId::new());
        let stronger = |subject| ConceptPoint {
            text: format!("{WORDS} {STRONGER}"),
            ..about(project, "HTUI-1", subject)
        };
        let (search, workspace) = seeded(vec![
            item(project, "HTUI-1", None),
            stronger(Subject::Note {
                id: NoteId::new(),
                item: item_id,
                by_step: None,
                chunk: 0,
            }),
            stronger(event(
                item_id,
                (run, step),
                0,
                EventKind::Prompt,
                EventRole::Htui,
            )),
            ConceptPoint {
                text: format!("{WORDS} {STRONGER}"),
                ..memory(project, "htui", MemoryKind::Fact, MemoryScope::Project)
            },
        ])
        .await;
        let found = hits(
            &search,
            ConceptQuery {
                text: format!("{WORDS} {STRONGER}"),
                limit: 3,
                ..query(&[project], workspace)
            },
        )
        .await;
        let mut types: Vec<&str> = found.iter().map(|hit| hit.point_type.as_str()).collect();
        types.sort_unstable();
        assert_eq!(types, ["memory", "note", "transcript"], "{found:?}");

        let hit = |point_type, owner, about| Hit {
            point_type,
            owner,
            project_id: project,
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
        let transcript = HitAbout::Transcript {
            item: item_id,
            run,
            step,
            phase: "implement".to_owned(),
            seq: 0,
            kind: EventKind::Prompt,
            role: EventRole::Htui,
        };
        let memory_about = HitAbout::Memory {
            kind: MemoryKind::Gotcha,
            scope: MemoryScope::Project,
            source: MemorySource::Person,
            trust: "person-written".to_owned(),
            subject: "subject".to_owned(),
            body: "body".to_owned(),
        };
        let memory_owner = Owner::Memory(MemoryEntryId::new());
        let note_owner = Owner::Note(NoteId::new());
        assert!(super::concept_hit(hit(PointType::Note, note_owner, Some(note.clone()))).is_some());
        assert!(
            super::concept_hit(hit(
                PointType::Memory,
                memory_owner,
                Some(memory_about.clone())
            ))
            .is_some()
        );
        assert!(
            super::concept_hit(hit(
                PointType::Transcript,
                Owner::Step(step),
                Some(transcript.clone())
            ))
            .is_some()
        );
        for (point_type, owner, about) in [
            // A note or a transcript under the other's owner or about, or with none.
            (PointType::Note, Owner::Step(step), Some(note.clone())),
            (PointType::Note, note_owner, Some(transcript.clone())),
            (PointType::Note, note_owner, None),
            (PointType::Transcript, note_owner, Some(transcript.clone())),
            (PointType::Transcript, Owner::Step(step), Some(note.clone())),
            (PointType::Transcript, Owner::Step(step), None),
            // A memory hit under another owner or about, or with none.
            (PointType::Memory, note_owner, Some(memory_about.clone())),
            (
                PointType::Memory,
                Owner::Step(step),
                Some(memory_about.clone()),
            ),
            (
                PointType::Memory,
                Owner::Item(item_id),
                Some(memory_about.clone()),
            ),
            (PointType::Memory, memory_owner, Some(note.clone())),
            (PointType::Memory, memory_owner, Some(transcript.clone())),
            (PointType::Memory, memory_owner, None),
            // A memory owner or about under another type.
            (PointType::Item, memory_owner, None),
            (PointType::Document, memory_owner, None),
            (PointType::Requirement, memory_owner, None),
            (PointType::Note, memory_owner, Some(note.clone())),
            (PointType::Note, note_owner, Some(memory_about.clone())),
            (PointType::Transcript, Owner::Step(step), Some(memory_about)),
            // Either owner, or an about, under another type.
            (PointType::Item, Owner::Step(step), None),
            (PointType::Document, note_owner, Some(note.clone())),
            (PointType::Item, Owner::Item(item_id), Some(note)),
            (PointType::Requirement, note_owner, None),
        ] {
            assert_eq!(
                super::concept_hit(hit(point_type, owner, about.clone())),
                None,
                "{point_type:?} {owner:?} {about:?}"
            );
        }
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
