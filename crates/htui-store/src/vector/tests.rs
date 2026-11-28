//! Tests of `vector`.
#![cfg(test)]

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
    let a =
        IndexedCollection::Workspace(htui_core::model::WorkspaceId::from_uuid(Uuid::from_u128(1)));
    let b =
        IndexedCollection::Workspace(htui_core::model::WorkspaceId::from_uuid(Uuid::from_u128(2)));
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
    let request =
        search_request("c", &query, None, sparse_terms(), SearchArms::Sparse).expect("a request");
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
