//! Tests of `concepts`.
#![cfg(test)]

use super::*;
use htui_core::model::{DocumentId, ItemId, RequirementId};
use htui_store::vector::Owner;
use uuid::Uuid;

fn hit(point_type: PointType, document: Option<&str>) -> Hit {
    Hit {
        point_type,
        owner: Owner::Item(ItemId(Uuid::nil())),
        project_id: ProjectId::default(),
        key: "ANA-11".into(),
        document: document.map(|kind| (DocumentId(Uuid::nil()), kind.to_owned())),
        resolution: None,
        state: None,
        score: 0.5,
        snippet: "a decision is a closed item".into(),
        about: None,
    }
}

/// MOD-158 T3: `HTUI_QDRANT_URL` is unvalidated, so `Debug` prints it only once it parses;
/// a refused override may hold a password and is never echoed (nor the key, nor the DSN).
#[test]
fn a_search_context_debug_never_prints_an_unusable_override() {
    let shown = |url: &str| {
        let env = QdrantEnv::new(Some(url.to_owned()), Some("KEY-SENTINEL".to_owned()));
        let ctx = SearchContext {
            env: &env,
            keyring_key: || Ok(None),
            prefix: "c",
            dsn: "postgres://u:DSN-SENTINEL@db/htui",
            identity: None,
            connect_timeout: Duration::from_secs(1),
        };
        format!("{ctx:?}")
    };
    let refused = shown("http://user:SENTINEL@env:6334");
    assert!(!refused.contains("SENTINEL"), "{refused}");
    assert!(refused.contains("<not a usable URL>"), "{refused}");
    let shown = shown(" http://env:6334 ");
    assert!(shown.contains("http://env:6334"), "{shown}");
    assert!(!shown.contains("SENTINEL"), "{shown}");
}

#[test]
fn only_an_unreachable_server_is_cannot_reach() {
    use htui_core::store::StoreError;
    assert_eq!(
        store_context(&StoreError::Unreachable("refused".into())),
        "cannot reach Postgres"
    );
    assert_eq!(
        store_context(&StoreError::Backend("the schema is newer".into())),
        "Postgres refused this htui"
    );
}

/// Review L3: Qdrant answered and refused, so the line says that, not "cannot reach".
#[test]
fn an_embedder_mismatch_is_not_cannot_reach_qdrant() {
    use htui_store::vector::EMBEDDER_MISMATCH;
    let mismatch = StoreError::Backend(format!(
        "{EMBEDDER_MISMATCH}: collection `c` holds vectors from hash/384; delete collection \
             `c` and run `htui --index-items` to rebuild it"
    ));
    let text = format!("{:#}", qdrant_refusal(mismatch));
    assert!(text.contains(EMBEDDER_MISMATCH), "{text}");
    assert!(!text.contains("cannot reach"), "{text}");
    assert!(
        names_a_mismatch(&text),
        "the job's open reads it as one: {text}"
    );
    let down = StoreError::Backend("qdrant: collection exists: transport error".into());
    let text = format!("{:#}", qdrant_refusal(down));
    assert!(!names_a_mismatch(&text), "{text}");
    assert!(text.starts_with("cannot reach Qdrant: "), "{text}");
    assert!(
        text.ends_with("qdrant: collection exists: transport error"),
        "{text}"
    );
}

/// Review L3: the index job says a mismatch once, at `error`, and a Qdrant that does not
/// answer every cycle, at `warn`.
#[test]
fn a_mismatch_is_an_error_once_then_debug_and_anything_else_a_warning() {
    use tracing::Level;
    let c = IndexedCollection::Global;
    let mut reported = HashSet::new();
    assert_eq!(open_failure_level(false, &mut reported, c), Level::WARN);
    assert_eq!(open_failure_level(true, &mut reported, c), Level::ERROR);
    assert_eq!(open_failure_level(true, &mut reported, c), Level::DEBUG);
    assert_eq!(open_failure_level(false, &mut reported, c), Level::WARN);
    assert_eq!(open_failure_level(true, &mut reported, c), Level::DEBUG);
}

#[test]
fn hits_print_key_place_score_and_snippet() {
    let line = format_hit(&hit(PointType::Document, Some("summary")));
    assert!(line.starts_with("ANA-11"));
    assert!(line.contains("summary document"));
    assert!(line.contains("0.500"));
    assert!(line.ends_with("a decision is a closed item"));
}

#[test]
fn an_open_item_prints_as_before() {
    let line = format_hit(&hit(PointType::Item, None));
    assert!(line.contains("item "), "{line}");
    assert!(!line.contains('('), "{line}");
}

#[test]
fn a_closed_item_and_its_documents_name_the_resolution() {
    let rejected = Hit {
        resolution: Some(Resolution::Rejected),
        ..hit(PointType::Item, None)
    };
    assert!(format_hit(&rejected).contains("item (rejected)"));
    let done_doc = Hit {
        resolution: Some(Resolution::Done),
        ..hit(PointType::Document, Some("summary"))
    };
    assert!(format_hit(&done_doc).contains("summary document (done)"));
}

#[test]
fn requirements_print_as_such_and_say_when_withdrawn() {
    let active = Hit {
        owner: Owner::Requirement(RequirementId(Uuid::nil())),
        key: "R-STO-8".into(),
        state: Some(RequirementState::Active),
        ..hit(PointType::Requirement, None)
    };
    let line = format_hit(&active);
    assert!(line.starts_with("R-STO-8"), "{line}");
    assert!(line.contains("requirement "), "{line}");
    assert!(!line.contains('('), "{line}");
    let withdrawn = Hit {
        state: Some(RequirementState::Withdrawn),
        ..active
    };
    assert!(format_hit(&withdrawn).contains("requirement (withdrawn)"));
}

/// MOD-112 M3 D12: a note says who wrote it, a transcript event its kind and its step's phase;
/// neither has a resolution or a state, so no suffix follows.
#[test]
fn notes_and_transcripts_print_their_author_and_phase() {
    use htui_core::model::{EventKind, EventRole, NoteId, RunId, StepId};
    use htui_store::vector::HitAbout;

    let note = |by_step: Option<StepId>| Hit {
        point_type: PointType::Note,
        owner: Owner::Note(NoteId(Uuid::nil())),
        key: "FEAT-1".into(),
        about: Some(HitAbout::Note {
            item: ItemId(Uuid::nil()),
            by_step,
        }),
        ..hit(PointType::Note, None)
    };
    let event = |kind: EventKind, phase: &str| Hit {
        point_type: PointType::Transcript,
        owner: Owner::Step(StepId(Uuid::nil())),
        key: "FEAT-1".into(),
        about: Some(HitAbout::Transcript {
            item: ItemId(Uuid::nil()),
            run: RunId(Uuid::nil()),
            step: StepId(Uuid::nil()),
            phase: phase.to_owned(),
            seq: 3,
            kind,
            role: EventRole::Agent,
        }),
        ..hit(PointType::Transcript, None)
    };
    let cases = [
        (note(None), "note (person)"),
        (note(Some(StepId(Uuid::nil()))), "note (agent)"),
        (
            event(EventKind::AssistantText, "implement"),
            "agent text (implement)",
        ),
        (event(EventKind::Prompt, "plan"), "prompt (plan)"),
        (event(EventKind::FollowUp, "chat"), "follow-up (chat)"),
        (event(EventKind::Plan, "review"), "plan (review)"),
    ];
    for (hit, place) in cases {
        assert_eq!(place_word(&hit), place, "{hit:?}");
        let line = format_hit(&hit);
        assert!(line.starts_with("FEAT-1"), "{line}");
        assert!(line.contains(&format!(" {place} ")), "{line}");
        assert!(!line.contains(" item "), "{line}");
    }
}

/// MOD-167 M1 S11: a memory hit says its kind, `memory (gotcha)`; the bare `memory` when the
/// hit has no row. It has no resolution or state, so no suffix follows.
#[test]
fn a_memory_hit_prints_its_kind() {
    use htui_core::model::{MemoryEntryId, MemoryKind, MemoryScope, MemorySource};
    use htui_store::vector::HitAbout;

    let memory = |kind: MemoryKind| Hit {
        point_type: PointType::Memory,
        owner: Owner::Memory(MemoryEntryId(Uuid::nil())),
        key: "htui".into(),
        about: Some(HitAbout::Memory {
            kind,
            scope: MemoryScope::Project,
            source: MemorySource::Person,
            trust: "person-written".into(),
            subject: "Qdrant create flakes".into(),
            body: "Retry the create once under load.".into(),
        }),
        ..hit(PointType::Memory, None)
    };
    for (kind, place) in [
        (MemoryKind::Gotcha, "memory (gotcha)"),
        (MemoryKind::Fact, "memory (fact)"),
        (MemoryKind::Decision, "memory (decision)"),
        (MemoryKind::Lesson, "memory (lesson)"),
    ] {
        let hit = memory(kind);
        assert_eq!(place_word(&hit), place, "{hit:?}");
        let line = format_hit(&hit);
        assert!(line.starts_with("htui"), "{line}");
        assert!(line.contains(&format!(" {place} ")), "{line}");
    }
    let bare = Hit {
        about: None,
        ..memory(MemoryKind::Gotcha)
    };
    assert_eq!(place_word(&bare), "memory");
}

#[test]
fn decisions_are_done_concluded_and_rejected() {
    assert_eq!(
        DECISION_RESOLUTIONS,
        [
            Resolution::Done,
            Resolution::Concluded,
            Resolution::Rejected
        ]
    );
}

#[test]
fn query_narrows_to_decisions_only_when_asked() {
    let projects = vec![ProjectId(Uuid::from_u128(2)), ProjectId(Uuid::from_u128(1))];
    for decisions in [false, true] {
        let q = query("closed items", projects.clone(), decisions, 7);
        assert_eq!(q.text, "closed items");
        assert_eq!(q.projects, projects);
        assert_eq!(q.limit, 7);
        assert!(q.types.is_empty() && q.statuses.is_empty(), "{q:?}");
        let expected = if decisions {
            DECISION_RESOLUTIONS.to_vec()
        } else {
            Vec::new()
        };
        assert_eq!(q.resolutions, expected, "decisions = {decisions}");
    }
}

/// MOD-92 D6: without `--project` or `--cwd`, `--search-items` still searches every
/// workspace's projects, in workspace order, each workspace's by position; `--project`
/// narrows to one. Through the real scope code over the demo database (review R1 M4).
/// MOD-147 M4 D7: each workspace's scope row goes first, before its members; `--project
/// @<workspace>` answers that scope row alone, and an unknown `@` slug is `unknown_project`.
#[tokio::test]
async fn search_projects_default_to_every_workspace_and_project_narrows() {
    let Some(db) = htui_store::testkit::demo_db().await else {
        return;
    };
    let pg = PgStore::connect_read_only(&db.url, None, CONNECT_TIMEOUT)
        .await
        .expect("connect read-only");
    let options = SearchOptions {
        query: "closed items".into(),
        project: None,
        decisions: false,
        limit: DEFAULT_LIMIT,
        cwd: None,
        json: true,
    };
    let workspaces = pg.workspaces().await.expect("workspaces");
    assert!(workspaces.len() >= 2, "{workspaces:?}");
    let mut expected = Vec::new();
    for ws in &workspaces {
        let row = pg
            .scope_project(ws.workspace_id)
            .await
            .expect("the scope-row lookup")
            .expect("every demo workspace has a scope row");
        let mut projects = vec![row];
        projects.extend(Scope::from_workspace(ws).project_ids);
        // MOD-159 M1 D9: one target per workspace, each searched in its own collection.
        expected.push(SearchTarget {
            slug: ws.slug.clone(),
            scope: Scope {
                workspace_id: ws.workspace_id,
                project_ids: projects,
            },
        });
    }
    let every = search_projects(&pg, &options, None)
        .await
        .expect("the default scope");
    assert_eq!(every, expected);
    let one = SearchOptions {
        project: Some("htui".into()),
        ..options.clone()
    };
    let projects = |targets: Vec<SearchTarget>| -> Vec<ProjectId> {
        targets
            .into_iter()
            .flat_map(|target| target.scope.project_ids)
            .collect()
    };
    assert_eq!(
        projects(search_projects(&pg, &one, None).await.expect("htui")),
        [htui_core::fixtures::ids::PROJECT_HTUI]
    );
    let platform = SearchOptions {
        project: Some("@platform".into()),
        ..options.clone()
    };
    let at_platform = search_projects(&pg, &platform, None)
        .await
        .expect("@platform");
    assert_eq!(
        at_platform
            .iter()
            .map(|target| target.slug.as_str())
            .collect::<Vec<_>>(),
        ["platform"]
    );
    assert_eq!(
        projects(at_platform),
        [htui_core::fixtures::ids::PROJECT_SCOPE_PLATFORM]
    );
    let nope = SearchOptions {
        project: Some("@nope".into()),
        ..options.clone()
    };
    let refused = search_projects(&pg, &nope, None)
        .await
        .expect_err("an unknown workspace slug");
    assert_eq!(refused.error.code, ErrorCode::UnknownProject, "{refused:?}");
    // MOD-147 M4 R1 L3: an `@` slug names a workspace, so the sentence does too.
    assert_eq!(
        refused.error.message, "no workspace with slug `nope`",
        "{refused:?}"
    );
    pg.close().await;
    db.drop_db().await;
}

/// MOD-147 M4 D7: a workspace with no member projects is still scoped when it has a scope
/// row, so its own `WS` items and documents are indexed and searched.
#[tokio::test]
async fn scopes_keep_a_workspace_whose_only_project_is_its_scope_row() {
    use htui_core::model::{NewWorkspace, WorkspaceId};
    use htui_core::store::WriteStore;
    let Some(db) = htui_store::testkit::demo_db().await else {
        return;
    };
    let lone = db
        .store
        .create_workspace(NewWorkspace {
            id: WorkspaceId::new(),
            slug: "lone".into(),
            name: "Lone".into(),
            description: String::new(),
            created_by: htui_core::fixtures::ids::USER,
        })
        .await
        .expect("create a workspace without members");
    let row = db
        .store
        .scope_project(lone.id)
        .await
        .expect("the scope-row lookup")
        .expect("create_workspace writes the scope row");
    let every = scopes(&db.store, None).await.expect("every scope");
    assert!(
        every.contains(&Scope {
            workspace_id: lone.id,
            project_ids: vec![row],
        }),
        "{every:?}"
    );
    assert_eq!(
        scopes(&db.store, Some("@lone")).await.expect("@lone"),
        [Scope {
            workspace_id: lone.id,
            project_ids: vec![row],
        }]
    );
    db.drop_db().await;
}

/// MOD-159 M1 D9: `--cwd` searches its project in every workspace that holds it, each in
/// that workspace's own collection.
#[tokio::test]
async fn a_cwd_search_reads_every_workspace_of_its_project() {
    use htui_core::fixtures::ids;
    use htui_core::model::{NewRepo, RepoBoxPath, RepoId, WorkspaceProject};
    use htui_core::store::WriteStore;
    let Some(db) = htui_store::testkit::demo_db().await else {
        return;
    };
    db.store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            project_id: ids::PROJECT_HTUI,
            position: 9,
        })
        .await
        .expect("htui joins graphics too");
    let checkout = tempfile::tempdir().expect("a checkout");
    let repo = db
        .store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "d9-cwd".into(),
            remote_url: None,
            default_branch: Some("main".into()),
            is_primary: false,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("a repo");
    db.store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: repo.id,
            box_id: ids::BOX,
            local_path: std::fs::canonicalize(checkout.path())
                .expect("canonical")
                .display()
                .to_string(),
            updated_at: Utc::now(),
        })
        .await
        .expect("this box's checkout");
    let pg = PgStore::connect_read_only(&db.url, Some(ids::BOX), CONNECT_TIMEOUT)
        .await
        .expect("connect read-only");
    let identity = Identity {
        box_id: ids::BOX,
        hostname: "DESKTOP-HTUI".into(),
    };
    let options = SearchOptions {
        query: "closed items".into(),
        project: None,
        decisions: false,
        limit: DEFAULT_LIMIT,
        cwd: Some(checkout.path().to_path_buf()),
        json: true,
    };
    let targets = search_projects(&pg, &options, Some(&identity))
        .await
        .expect("the cwd's project");
    let mut holding: Vec<_> = pg
        .workspaces()
        .await
        .expect("workspaces")
        .into_iter()
        .filter(|ws| {
            ws.projects
                .iter()
                .any(|p| p.project_id == ids::PROJECT_HTUI)
        })
        .map(|ws| SearchTarget {
            slug: ws.slug,
            scope: Scope {
                workspace_id: ws.workspace_id,
                project_ids: vec![ids::PROJECT_HTUI],
            },
        })
        .collect();
    assert!(holding.len() >= 2, "{holding:?}");
    assert_eq!(targets, std::mem::take(&mut holding));
    pg.close().await;
    db.drop_db().await;
}

/// MOD-145 OQ-1 (review A-L9): `--cwd` inside this box's folder of a workspace, in no
/// registered checkout, searches that workspace as a search with no scope does.
#[tokio::test]
async fn a_cwd_search_inside_a_workspace_folder_reads_that_workspace() {
    use htui_core::fixtures::ids;
    use htui_core::model::WorkspaceBoxPath;
    use htui_core::store::WriteStore;
    let Some(db) = htui_store::testkit::demo_db().await else {
        return;
    };
    let folder = tempfile::tempdir().expect("a workspace folder");
    let deep = folder.path().join("notes").join("deep");
    std::fs::create_dir_all(&deep).expect("the directories");
    db.store
        .upsert_workspace_box_path(&WorkspaceBoxPath {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            box_id: ids::BOX,
            folder_path: std::fs::canonicalize(folder.path())
                .expect("canonical")
                .display()
                .to_string(),
            updated_at: Utc::now(),
        })
        .await
        .expect("this box's folder of graphics");
    let pg = PgStore::connect_read_only(&db.url, Some(ids::BOX), CONNECT_TIMEOUT)
        .await
        .expect("connect read-only");
    let identity = Identity {
        box_id: ids::BOX,
        hostname: "DESKTOP-HTUI".into(),
    };
    let unscoped = SearchOptions {
        query: "closed items".into(),
        project: None,
        decisions: false,
        limit: DEFAULT_LIMIT,
        cwd: None,
        json: true,
    };
    let expected: Vec<SearchTarget> = search_projects(&pg, &unscoped, None)
        .await
        .expect("every workspace")
        .into_iter()
        .filter(|target| target.scope.workspace_id == ids::WORKSPACE_GRAPHICS)
        .collect();
    assert_eq!(expected.len(), 1, "{expected:?}");
    let options = SearchOptions {
        cwd: Some(deep),
        ..unscoped
    };
    let targets = search_projects(&pg, &options, Some(&identity))
        .await
        .expect("the folder's workspace");
    assert_eq!(targets, expected);
    pg.close().await;
    db.drop_db().await;
}

/// One hit of `key` at `score`.
fn scored(key: &str, score: f32) -> Hit {
    Hit {
        key: key.into(),
        snippet: key.into(),
        score,
        ..hit(PointType::Item, None)
    }
}

/// MOD-159 M1 D9: hits from some collections are the answer, merged best first; the
/// workspaces whose collection is missing or refused are named, the global one never is.
#[test]
fn a_search_names_the_workspaces_whose_collection_it_could_not_read() {
    let (answer, unavailable, _) = combine(
        vec![
            (Some("htui".into()), Part::Hits(vec![scored("A-1", 0.4)])),
            (Some("platform".into()), Part::Missing),
            (
                Some("lone".into()),
                Part::Failed(IndexAnswer::Refused("mismatch".into())),
            ),
            (None, Part::Hits(vec![scored("GLOBAL-22", 0.9)])),
        ],
        10,
    );
    let IndexAnswer::Hits(hits) = answer else {
        panic!("hits from the collections that answered: {answer:?}");
    };
    assert_eq!(
        hits.iter().map(|hit| hit.key.as_str()).collect::<Vec<_>>(),
        ["GLOBAL-22", "A-1"]
    );
    assert_eq!(unavailable, ["platform", "lone"]);
    let (answer, unavailable, _) = combine(
        vec![
            (Some("htui".into()), Part::Hits(vec![scored("A-1", 0.4)])),
            (None, Part::Missing),
        ],
        10,
    );
    assert!(matches!(answer, IndexAnswer::Hits(_)), "{answer:?}");
    assert!(unavailable.is_empty(), "the global one is never named");
}

/// MOD-159 M1 R2: the global collection, empty on most boxes, always answers, so it never
/// counts as a workspace that answered: a failed workspace beside it is the failure, its exit
/// as before. One workspace answering beside a failed one is hits, the failed one named.
#[test]
fn the_global_collection_never_hides_a_failed_workspace() {
    let mismatch = IndexAnswer::Refused(htui_core::qdrant::unavailable(
        "embedder mismatch: collection `htui_ws_1` holds vectors from hash/384",
    ));
    let (answer, unavailable, _) = combine(
        vec![
            (Some("lone".into()), Part::Failed(mismatch.clone())),
            (None, Part::Hits(Vec::new())),
        ],
        10,
    );
    assert_eq!(answer, mismatch);
    assert!(unavailable.is_empty(), "{unavailable:?}");
    let (answer, unavailable, _) = combine(
        vec![
            (Some("lone".into()), Part::Failed(mismatch.clone())),
            (None, Part::Hits(vec![scored("GLOBAL-1", 0.9)])),
        ],
        10,
    );
    assert_eq!(
        answer, mismatch,
        "global hits do not answer for a workspace"
    );
    assert!(unavailable.is_empty(), "{unavailable:?}");
    let (answer, unavailable, cause) = combine(
        vec![
            (Some("htui".into()), Part::Hits(vec![scored("A-1", 0.4)])),
            (Some("lone".into()), Part::Failed(mismatch.clone())),
            (None, Part::Hits(Vec::new())),
        ],
        10,
    );
    assert!(matches!(answer, IndexAnswer::Hits(_)), "{answer:?}");
    assert_eq!(unavailable, ["lone"]);
    assert_eq!(
        cause.as_deref(),
        failure_sentence(&mismatch).as_deref(),
        "the stderr note carries why"
    );
    assert!(
        cause.is_some_and(|cause| cause.contains("embedder mismatch")),
        "the failure's own sentence"
    );
}

/// D9: every collection missing is the empty index, as one missing collection was; no hits and
/// a failure is that failure, its exit unchanged.
#[test]
fn a_search_with_no_collection_is_empty_and_one_with_only_failures_fails() {
    let (answer, unavailable, _) = combine(
        vec![(Some("htui".into()), Part::Missing), (None, Part::Missing)],
        10,
    );
    assert_eq!(answer, IndexAnswer::Empty);
    assert!(unavailable.is_empty(), "{unavailable:?}");
    let (answer, unavailable, _) = combine(
        vec![
            (Some("htui".into()), Part::Missing),
            (
                Some("platform".into()),
                Part::Failed(IndexAnswer::Failed("no model".into())),
            ),
            (None, Part::Missing),
        ],
        10,
    );
    assert_eq!(answer, IndexAnswer::Failed("no model".into()));
    assert!(unavailable.is_empty(), "{unavailable:?}");
}

/// Review R1 M2: a refused API key is `qdrant_refused` (not "cannot reach"), a query the model
/// fails on is the model's failure, a mismatch is a refusal, and the rest is offline.
#[test]
fn index_refusals_by_cause() {
    use htui_store::vector::{EMBEDDER_MISMATCH, QDRANT_REFUSED, QUERY_EMBED_FAILED};
    let refused = index_refusal(StoreError::Backend(format!(
        "{QDRANT_REFUSED}: collection exists: Invalid api-key; check the Qdrant API key in \
             Settings > Qdrant"
    )));
    let IndexAnswer::AccessRefused(sentence) = &refused else {
        panic!("{refused:?}");
    };
    assert!(!sentence.contains("cannot reach"), "{sentence}");
    assert!(sentence.contains("API key"), "{sentence}");
    assert!(matches!(
        index_refusal(StoreError::Backend(format!(
            "{QUERY_EMBED_FAILED}: backend error: the session failed"
        ))),
        IndexAnswer::Failed(_)
    ));
    assert!(matches!(
        index_refusal(StoreError::Backend(format!(
            "{EMBEDDER_MISMATCH}: collection `c` holds vectors from hash/384"
        ))),
        IndexAnswer::Refused(_)
    ));
    let IndexAnswer::Offline(sentence) = index_refusal(StoreError::Backend(
        "qdrant: collection exists: transport error".into(),
    )) else {
        panic!("a Qdrant that does not answer is offline");
    };
    assert!(
        sentence.starts_with("knowledge search unavailable: cannot reach Qdrant: "),
        "{sentence}"
    );
}

/// MOD-160 D8: every index refusal a search answers says the sentence first, then today's
/// cause after a colon; the kind (and so the code and the exit) is unchanged.
#[test]
fn index_refusal_says_knowledge_search_unavailable_first() {
    use htui_store::vector::{EMBEDDER_MISMATCH, QDRANT_REFUSED, QUERY_EMBED_FAILED};
    const SENTENCE: &str = "knowledge search unavailable: ";
    let refused = index_refusal(StoreError::Backend(format!(
        "{QDRANT_REFUSED}: collection exists: Invalid api-key"
    )));
    let IndexAnswer::AccessRefused(message) = &refused else {
        panic!("{refused:?}");
    };
    assert!(message.starts_with(SENTENCE), "{message}");
    assert!(message.contains(QDRANT_REFUSED), "{message}");

    let failed = index_refusal(StoreError::Backend(format!(
        "{QUERY_EMBED_FAILED}: backend error: the session failed"
    )));
    let IndexAnswer::Failed(message) = &failed else {
        panic!("{failed:?}");
    };
    assert!(
        message.starts_with(&format!(
            "{SENTENCE}the embedding model failed on the query: "
        )),
        "{message}"
    );

    let mismatch = index_refusal(StoreError::Backend(format!(
        "{EMBEDDER_MISMATCH}: collection `c` holds vectors from hash/384"
    )));
    let IndexAnswer::Refused(message) = &mismatch else {
        panic!("{mismatch:?}");
    };
    assert!(message.starts_with(SENTENCE), "{message}");
    assert!(message.contains(EMBEDDER_MISMATCH), "{message}");

    let offline = index_refusal(StoreError::Backend(
        "qdrant: collection exists: transport error".into(),
    ));
    let IndexAnswer::Offline(message) = &offline else {
        panic!("{offline:?}");
    };
    assert_eq!(
        message,
        "knowledge search unavailable: cannot reach Qdrant: store backend error: qdrant: \
             collection exists: transport error"
    );
}

/// MOD-160 D8: a search whose Qdrant settings do not resolve keeps its code, its `store` and
/// so its exit, and says the sentence first, then today's cause.
#[test]
fn unresolved_failures_keep_their_code_and_say_unavailable() {
    use crate::state_cmd::StoreState;
    use concepts_worker::Unresolved;
    use htui_store::secret::QdrantKeyError;
    let cases = [
        (
            Unresolved::NoUrl,
            StoreState::Refused,
            ErrorCode::NoQdrantUrl,
            NO_QDRANT_URL.to_owned(),
        ),
        (
            Unresolved::Unusable("HTUI_QDRANT_URL is not a URL".into()),
            StoreState::Refused,
            ErrorCode::QdrantUrlUnusable,
            "HTUI_QDRANT_URL is not a URL".to_owned(),
        ),
        (
            Unresolved::Read(StoreError::Unreachable("refused".into())),
            StoreState::Offline,
            ErrorCode::Unreachable,
            "cannot reach Postgres: ".to_owned(),
        ),
        (
            Unresolved::Read(StoreError::Backend("the row is odd".into())),
            StoreState::Error,
            ErrorCode::ReadFailed,
            String::new(),
        ),
        (
            Unresolved::Key(QdrantKeyError::Keyring("locked".into())),
            StoreState::Refused,
            ErrorCode::KeyringUnreadable,
            "the Qdrant API key could not be read from the OS keyring: locked".to_owned(),
        ),
        (
            Unresolved::Offline,
            StoreState::Offline,
            ErrorCode::Unreachable,
            "cannot reach Postgres: ".to_owned(),
        ),
    ];
    for (why, store, code, cause) in cases {
        let shown = format!("{why:?}");
        let failure = unresolved_failure(why);
        assert_eq!(failure.store, store, "{shown}");
        assert_eq!(failure.error.code, code, "{shown}");
        let message = &failure.error.message;
        assert!(
            message.starts_with(&format!("knowledge search unavailable: {cause}")),
            "{shown}: {message}"
        );
        assert_eq!(
            message.matches("knowledge search unavailable").count(),
            1,
            "{message}"
        );
    }
}

/// MOD-160 D8: a Qdrant that does not answer is `offline` (exit 3), says the sentence first,
/// and loads no model.
#[tokio::test]
async fn search_index_against_a_closed_port_is_offline_unavailable_and_loads_nothing() {
    use htui_store::embed::HashEmbedder;
    let settings = QdrantSettings::new(
        htui_core::qdrant::QdrantUrl::parse("http://127.0.0.1:1").expect("a valid URL"),
        None,
    );
    let targets = [SearchTarget {
        slug: "platform".into(),
        scope: Scope {
            workspace_id: htui_core::model::WorkspaceId::new(),
            project_ids: vec![ProjectId(Uuid::nil())],
        },
    }];
    let options = SearchOptions {
        query: "closed items".into(),
        project: None,
        decisions: false,
        limit: 5,
        cwd: None,
        json: true,
    };
    let load = || -> std::future::Ready<anyhow::Result<HashEmbedder>> {
        panic!("no model for a Qdrant that does not answer")
    };
    let (answer, unavailable, _) = search_index(&settings, "c", &targets, &options, load).await;
    assert!(
        unavailable.is_empty(),
        "a failure names nobody: {unavailable:?}"
    );
    let IndexAnswer::Offline(message) = &answer else {
        panic!("a closed port is offline: {answer:?}");
    };
    assert!(
        message.starts_with("knowledge search unavailable: cannot reach Qdrant: "),
        "{message}"
    );
}

/// `--index-items` and the worker say the same: a refused key is not "cannot reach".
#[test]
fn a_refused_api_key_is_not_cannot_reach_qdrant() {
    use htui_store::vector::QDRANT_REFUSED;
    let err = StoreError::Backend(format!("{QDRANT_REFUSED}: collection exists: denied"));
    let text = format!("{:#}", qdrant_refusal(err));
    assert!(text.contains(QDRANT_REFUSED), "{text}");
    assert!(!text.contains("cannot reach"), "{text}");
}

#[test]
fn report_line_is_index_items_wording() {
    let report = SyncReport {
        items_rebuilt: 1,
        items_unchanged: 2,
        requirements_rebuilt: 3,
        requirements_unchanged: 4,
        points_upserted: 5,
        points_deleted: 6,
        abandoned: false,
    };
    assert_eq!(
        report_line(&report),
        "indexed: 1 item(s) rebuilt, 2 unchanged; 3 requirement(s) rebuilt, 4 unchanged; \
             5 point(s) written, 6 removed"
    );
}

/// The search runtime shares one loaded model between its tasks (MOD-64 D238), the index job
/// keeps one across retries, and both move it across tasks; `htui-store`'s own tests build
/// without `local-embed`, so the check lives here (D258).
#[test]
fn rten_embedder_is_clone_send_and_sync() {
    fn shared<T: Clone + Send + Sync + 'static>() {}
    shared::<RtenEmbedder>();
}

/// The index job (MOD-41 plan D19, MOD-159 M1 plan D7) and `--index-items`' body (D12) over
/// `MemStore` and one `MemVectorStore` per collection, under paused time.
mod index_job;
