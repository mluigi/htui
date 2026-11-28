//! The `search` topic of `tests`.
#![cfg(test)]

use super::*;

/// The `scope_row_of` a search's reply echoes (MOD-147 M4 R1 M1).
fn echoed_scope_row(reply: &StoreReply) -> Option<WorkspaceId> {
    match concepts_reply(reply) {
        ConceptsReply::Hits { scope_row_of, .. } => *scope_row_of,
        other @ ConceptsReply::Indexed(_) => panic!("expected hits, got {other:?}"),
    }
}

/// The demo's `platform` workspace collection, the one its searches and index runs use.
const PLATFORM: IndexedCollection = IndexedCollection::Workspace(ids::WORKSPACE_PLATFORM);

async fn seeded(backend: &Backend, scope: &Scope, index: MemIndex) -> Arc<MemIndex> {
    index
        .seed(
            &IndexedCollection::Workspace(scope.workspace_id),
            backend,
            scope,
        )
        .await;
    Arc::new(index)
}

#[tokio::test]
async fn a_search_answers_the_fake_s_hits_at_its_address() {
    let (backend, scope) = platform().await;
    let index = seeded(&backend, &scope, MemIndex::new()).await;
    let mut runtime = ConceptsRuntime::new(index.clone());
    let query = concepts::query(
        &feat_1_title(&backend).await,
        scope.project_ids.clone(),
        false,
        10,
    );
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = runtime.serve(
        &backend,
        &tx,
        &envelope(
            7,
            StoreRequest::SearchConcepts {
                query: query.clone(),
                scope_row_of: None,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        ),
    );
    assert!(matches!(served, ConceptsServed::Deferred), "{served:?}");
    assert_eq!(runtime.settle(Duration::from_secs(10)).await, 0);

    let reply = rx.try_recv().expect("the task answered");
    assert!(rx.try_recv().is_err(), "exactly once");
    assert_eq!((reply.seq, &reply.origin), (7, &PROBE));
    let (echoed, outcome) = hits(&reply.reply);
    assert_eq!(echoed, &query);
    let expected = index
        .store(&PLATFORM)
        .search(&query)
        .await
        .expect("the fake");
    assert!(!expected.is_empty(), "FEAT-1's own title finds it");
    assert_eq!(outcome.as_ref().expect("no failure"), &expected);
}

#[tokio::test]
async fn decisions_narrow_the_hits_to_closed_items() {
    let (backend, scope) = platform().await;
    let index = seeded(&backend, &scope, MemIndex::new()).await;
    let mut runtime = ConceptsRuntime::new(index.clone());
    let decided = index
        .store(&PLATFORM)
        .points()
        .into_iter()
        .find(|p| {
            p.subject
                .resolution()
                .is_some_and(|r| DECISION_RESOLUTIONS.contains(&r))
        })
        .expect("the demo fixture closes an item as a decision");
    let text = format!("{} {}", feat_1_title(&backend).await, decided.text);

    let all = concepts::query(&text, scope.project_ids.clone(), false, 50);
    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(
            1,
            StoreRequest::SearchConcepts {
                query: all,
                scope_row_of: None,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        ),
    )
    .await;
    let everything = hits(&replies[0].reply).1.clone().expect("no failure");
    assert!(
        everything.iter().any(|hit| hit.resolution.is_none()),
        "without the toggle an open item is found too"
    );

    let decisions = concepts::query(&text, scope.project_ids.clone(), true, 50);
    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(
            2,
            StoreRequest::SearchConcepts {
                query: decisions,
                scope_row_of: None,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        ),
    )
    .await;
    let narrowed = hits(&replies[0].reply).1.clone().expect("no failure");
    assert!(!narrowed.is_empty(), "the decided item's own text finds it");
    for hit in &narrowed {
        assert!(
            hit.resolution
                .is_some_and(|r| DECISION_RESOLUTIONS.contains(&r)),
            "{hit:?}"
        );
        assert_ne!(hit.point_type, PointType::Requirement, "{hit:?}");
    }
}

#[tokio::test]
async fn a_search_with_no_projects_answers_empty_without_the_index() {
    let (backend, _) = platform().await;
    let mut runtime = ConceptsRuntime::new(Arc::new(MemIndex::new().failing("boom")));
    let (tx, _rx) = mpsc::unbounded_channel();
    let query = concepts::query("anything", Vec::new(), false, 10);

    let served = runtime.serve(
        &backend,
        &tx,
        &envelope(
            1,
            StoreRequest::SearchConcepts {
                query: query.clone(),
                scope_row_of: None,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        ),
    );
    let ConceptsServed::Reply(reply) = served else {
        panic!("answered at once, got {served:?}")
    };
    let (echoed, outcome) = hits(&reply);
    assert_eq!(echoed, &query);
    assert_eq!(
        outcome,
        &Ok(Vec::new()),
        "the failing index was never called"
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_search_from_the_same_origin_aborts_the_first() {
    let (backend, scope) = platform().await;
    let index = seeded(
        &backend,
        &scope,
        MemIndex::new().delayed(Duration::from_secs(1)),
    )
    .await;
    let mut runtime = ConceptsRuntime::new(index);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let title = feat_1_title(&backend).await;
    let query = concepts::query(&title, scope.project_ids.clone(), false, 10);

    for seq in [1, 2] {
        let served = runtime.serve(
            &backend,
            &tx,
            &envelope(
                seq,
                StoreRequest::SearchConcepts {
                    query: query.clone(),
                    scope_row_of: None,
                    workspace: ids::WORKSPACE_PLATFORM,
                },
            ),
        );
        assert!(matches!(served, ConceptsServed::Deferred), "{served:?}");
    }
    assert_eq!(runtime.settle(Duration::from_secs(10)).await, 0);
    // Long past the first one's delay: had it not been aborted, it would have answered.
    tokio::time::sleep(Duration::from_secs(60)).await;

    let seqs: Vec<u64> = std::iter::from_fn(|| rx.try_recv().ok())
        .map(|reply| reply.seq)
        .collect();
    assert_eq!(seqs, vec![2]);
}

#[tokio::test(start_paused = true)]
async fn a_search_does_not_abort_an_index_run() {
    let (backend, scope) = platform().await;
    let index = Arc::new(MemIndex::new().delayed(Duration::from_secs(1)));
    let mut runtime = ConceptsRuntime::new(index);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let query = concepts::query("anything", scope.project_ids.clone(), false, 10);

    let first = runtime.serve(
        &backend,
        &tx,
        &envelope(
            1,
            StoreRequest::IndexConcepts {
                scope: scope.clone(),
                scope_row_of: None,
            },
        ),
    );
    let second = runtime.serve(
        &backend,
        &tx,
        &envelope(
            2,
            StoreRequest::SearchConcepts {
                query,
                scope_row_of: None,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        ),
    );
    assert!(matches!(first, ConceptsServed::Deferred), "{first:?}");
    assert!(matches!(second, ConceptsServed::Deferred), "{second:?}");
    assert_eq!(runtime.settle(Duration::from_secs(10)).await, 0);

    let mut seqs: Vec<u64> = std::iter::from_fn(|| rx.try_recv().ok())
        .map(|reply| reply.seq)
        .collect();
    seqs.sort_unstable();
    assert_eq!(seqs, vec![1, 2]);
}

#[tokio::test]
async fn an_index_run_reports_its_counts() {
    let (backend, scope) = platform().await;
    let index = Arc::new(MemIndex::new());
    let mut runtime = ConceptsRuntime::new(index.clone());
    let request = StoreRequest::IndexConcepts {
        scope: scope.clone(),
        scope_row_of: None,
    };

    let replies = serve_one(&mut runtime, &backend, &envelope(1, request.clone())).await;
    assert_eq!(replies.len(), 1);
    let report = *indexed(&replies[0].reply).as_ref().expect("no failure");
    assert!(report.items_rebuilt > 0, "{report:?}");
    assert_eq!(
        report.points_upserted,
        index.store(&PLATFORM).points().len()
    );

    let replies = serve_one(&mut runtime, &backend, &envelope(2, request)).await;
    let again = *indexed(&replies[0].reply).as_ref().expect("no failure");
    assert_eq!(again.items_rebuilt, 0, "nothing changed since: {again:?}");
}

/// The demo store with a `platform` goals document that says `zircon`, the members-only
/// `platform` scope, and the document.
async fn platform_with_goals() -> (Backend, Scope, OwnerDocument) {
    let mem = MemStore::demo();
    let goals = mem
        .write_owner_document(NewOwnerDocument {
            id: DocumentId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            kind: GOALS_KIND.into(),
            title: "Goals".into(),
            body: "## Aim\none zircon search for the platform".into(),
            created_by: ids::USER,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("the memory store writes it");
    let backend = Backend::memory(mem);
    let StoreReply::Workspaces(workspaces) =
        store_worker::serve(&backend, &StoreRequest::Workspaces).await
    else {
        panic!("workspaces answered with the wrong variant")
    };
    let platform = workspaces
        .iter()
        .find(|w| w.slug == "platform")
        .expect("the demo fixture holds the `platform` workspace");
    (backend, Scope::from_workspace(platform), goals)
}

/// MOD-147 M4 D8: `scope_row_of` widens a search to the workspace's scope row off the loop,
/// so its goals document is found; without it the members alone are searched. The reply
/// carries the request's own query either way, and no projects with a scope row still search.
#[tokio::test]
async fn a_search_with_the_scope_row_finds_the_workspaces_own_document() {
    let (backend, scope, goals) = platform_with_goals().await;
    let wide = scope.with_scope_row(ids::PROJECT_SCOPE_PLATFORM);
    let index = seeded(&backend, &wide, MemIndex::new()).await;
    let mut runtime = ConceptsRuntime::new(index);
    let finds_goals = |reply: &StoreReply| {
        hits(reply)
            .1
            .as_ref()
            .expect("no failure")
            .iter()
            .any(|hit| hit.owner == Owner::Document(goals.id))
    };

    for (seq, projects) in [(1, scope.project_ids.clone()), (2, Vec::new())] {
        let query = concepts::query("zircon", projects, false, 10);
        let replies = serve_one(
            &mut runtime,
            &backend,
            &envelope(
                seq,
                StoreRequest::SearchConcepts {
                    query: query.clone(),
                    scope_row_of: Some(scope.workspace_id),
                    workspace: ids::WORKSPACE_PLATFORM,
                },
            ),
        )
        .await;
        assert_eq!(replies.len(), 1);
        assert_eq!(hits(&replies[0].reply).0, &query, "the request's own query");
        assert_eq!(
            echoed_scope_row(&replies[0].reply),
            Some(scope.workspace_id),
            "and its own scope row (MOD-147 M4 R1 M1)"
        );
        assert!(finds_goals(&replies[0].reply), "{:?}", replies[0].reply);
    }

    let query = concepts::query("zircon", scope.project_ids.clone(), false, 10);
    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(
            3,
            StoreRequest::SearchConcepts {
                query: query.clone(),
                scope_row_of: None,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        ),
    )
    .await;
    assert_eq!(hits(&replies[0].reply).0, &query);
    assert_eq!(echoed_scope_row(&replies[0].reply), None);
    assert!(!finds_goals(&replies[0].reply), "{:?}", replies[0].reply);

    // MOD-147 M4 R1 M1: a search answered without a task echoes its scope row too.
    let none = concepts::query("zircon", scope.project_ids.clone(), false, 0);
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime.serve(
        &backend,
        &tx,
        &envelope(
            4,
            StoreRequest::SearchConcepts {
                query: none,
                scope_row_of: Some(scope.workspace_id),
                workspace: ids::WORKSPACE_PLATFORM,
            },
        ),
    );
    let ConceptsServed::Reply(reply) = served else {
        panic!("a limit of 0 is answered at once: {served:?}")
    };
    assert_eq!(echoed_scope_row(&reply), Some(scope.workspace_id));
}

/// MOD-147 M4 D8: an index run with `scope_row_of` indexes the scope row's points too, and one
/// without it the members alone.
#[tokio::test]
async fn an_index_run_with_the_scope_row_reports_its_points() {
    let (backend, scope, goals) = platform_with_goals().await;
    let of_the_row = |index: &MemIndex| {
        index
            .store(&PLATFORM)
            .points()
            .into_iter()
            .filter(|p| p.project_id == ids::PROJECT_SCOPE_PLATFORM)
            .collect::<Vec<_>>()
    };

    let index = Arc::new(MemIndex::new());
    let mut runtime = ConceptsRuntime::new(index.clone());
    let request = StoreRequest::IndexConcepts {
        scope: scope.clone(),
        scope_row_of: Some(scope.workspace_id),
    };
    let replies = serve_one(&mut runtime, &backend, &envelope(1, request)).await;
    let report = *indexed(&replies[0].reply).as_ref().expect("no failure");
    assert_eq!(
        report.points_upserted,
        index.store(&PLATFORM).points().len()
    );
    let row = of_the_row(&index);
    assert!(
        row.iter()
            .any(|p| p.subject.owner() == Owner::Document(goals.id)),
        "{row:?}"
    );

    let members = Arc::new(MemIndex::new());
    let mut runtime = ConceptsRuntime::new(members.clone());
    let request = StoreRequest::IndexConcepts {
        scope,
        scope_row_of: None,
    };
    serve_one(&mut runtime, &backend, &envelope(1, request)).await;
    assert!(!members.store(&PLATFORM).points().is_empty());
    assert!(of_the_row(&members).is_empty());
}

#[tokio::test]
async fn index_and_search_errors_are_concepts_replies_never_failed() {
    let (backend, scope) = platform().await;
    let message = "qdrant: query: refused";
    let mut runtime = ConceptsRuntime::new(Arc::new(MemIndex::new().failing(message)));
    let query = concepts::query("anything", scope.project_ids.clone(), false, 10);

    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(
            1,
            StoreRequest::SearchConcepts {
                query,
                scope_row_of: None,
                workspace: ids::WORKSPACE_PLATFORM,
            },
        ),
    )
    .await;
    assert_eq!(hits(&replies[0].reply).1, &Err(message.to_owned()));

    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(
            2,
            StoreRequest::IndexConcepts {
                scope,
                scope_row_of: None,
            },
        ),
    )
    .await;
    assert_eq!(indexed(&replies[0].reply), Err(message.to_owned()));
    assert!(
        !matches!(replies[0].reply, StoreReply::Failed { .. }),
        "never the status line's variant"
    );
}

#[tokio::test]
async fn without_a_runtime_both_requests_answer_not_available() {
    let (backend, scope) = platform().await;
    let query = concepts::query("anything", scope.project_ids.clone(), false, 10);

    let reply = store_worker::serve(
        &backend,
        &StoreRequest::SearchConcepts {
            query: query.clone(),
            scope_row_of: None,
            workspace: ids::WORKSPACE_PLATFORM,
        },
    )
    .await;
    let (echoed, outcome) = hits(&reply);
    assert_eq!(echoed, &query);
    assert_eq!(outcome, &Err(NOT_AVAILABLE.to_owned()));
    // MOD-147 M4 R1 M1: the scope row is echoed as asked.
    let reply = store_worker::serve(
        &backend,
        &StoreRequest::SearchConcepts {
            query: query.clone(),
            scope_row_of: Some(scope.workspace_id),
            workspace: ids::WORKSPACE_PLATFORM,
        },
    )
    .await;
    assert_eq!(echoed_scope_row(&reply), Some(scope.workspace_id));

    let reply = store_worker::serve(
        &backend,
        &StoreRequest::IndexConcepts {
            scope,
            scope_row_of: None,
        },
    )
    .await;
    assert_eq!(indexed(&reply), Err(NOT_AVAILABLE.to_owned()));
}

#[tokio::test]
async fn request_names_match_the_name_arms() {
    let (_, scope) = platform().await;
    let search = StoreRequest::SearchConcepts {
        query: concepts::query("x", Vec::new(), false, 1),
        scope_row_of: None,
        workspace: ids::WORKSPACE_PLATFORM,
    };
    assert_eq!(REQUEST_NAMES[0], search.name());
    assert_eq!(
        REQUEST_NAMES[1],
        StoreRequest::IndexConcepts {
            scope,
            scope_row_of: None,
        }
        .name()
    );
    assert_eq!(REQUEST_NAMES[2], StoreRequest::ProbeQdrant.name());
    assert!(
        !StoreRequest::ProbeQdrant.is_qdrant(),
        "the probe is served off the loop, never by `qdrant_settings_info` (P-7)"
    );
}

/// MOD-160 D9: a probe is a task of the runtime, answered in its own variant and never
/// `Failed`; an index that cannot look answers "nothing probed".
#[tokio::test]
async fn a_probe_is_a_concepts_reply_task_and_never_failed() {
    let (backend, _) = platform().await;
    let check = QdrantCheck::NoKey("qdrant: access refused".to_owned());
    let mut runtime = ConceptsRuntime::new(Arc::new(MemIndex::new().with_check(check.clone())));
    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(7, StoreRequest::ProbeQdrant),
    )
    .await;
    let [reply] = replies.as_slice() else {
        panic!("one answer: {replies:?}")
    };
    assert_eq!((reply.seq, &reply.origin), (7, &PROBE));
    assert!(
        matches!(&reply.reply, StoreReply::QdrantProbe(Some(said)) if *said == check),
        "{:?}",
        reply.reply
    );

    let mut runtime = ConceptsRuntime::new(Arc::new(MemIndex::new()));
    let replies = serve_one(
        &mut runtime,
        &backend,
        &envelope(8, StoreRequest::ProbeQdrant),
    )
    .await;
    assert!(
        matches!(
            replies.as_slice(),
            [ReplyEnvelope {
                seq: 8,
                reply: StoreReply::QdrantProbe(None),
                ..
            }]
        ),
        "{replies:?}"
    );
}

/// MOD-160 D9: the production index's probe of a closed port answers "unavailable", within
/// the probe's bound, and loads no model.
#[tokio::test]
async fn a_qdrant_index_probe_of_a_closed_port_is_unavailable() {
    let loads = Arc::new(AtomicUsize::new(0));
    let index = QdrantIndex::with_loader(counting(&loads)).with_source(Arc::new(source(
        Some("http://127.0.0.1:1"),
        None,
        no_key,
    )));
    let check = tokio::time::timeout(Duration::from_secs(10), index.check())
        .await
        .expect("the probe is bounded");
    assert!(
        matches!(check, Some(QdrantCheck::Unavailable(_))),
        "{check:?}"
    );
    assert_eq!(loads.load(Ordering::SeqCst), 0, "no model was loaded");
    assert!(nothing_cached(&index), "a probe caches nothing");
}
