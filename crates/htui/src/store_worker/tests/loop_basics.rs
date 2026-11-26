//! The request loop's own behaviour: searches, probes, the Qdrant URL, follower catch-up and listings.

use super::*;

/// MOD-64 D231, D232 (review 5): the loop hands a search to the concepts runtime and answers
/// the next request while the search is still running; the search's error comes back in its
/// own reply, never `Failed`. The fake index waits a (paused-clock) second first: had the loop
/// served it inline, that second would pass before `BoxInfo` was read, and the search would
/// answer first.
#[tokio::test(start_paused = true)]
async fn the_loop_serves_a_search_off_the_loop_and_never_as_failed() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let message = "qdrant: query: refused";
    let index = concepts_worker::MemIndex::new()
        .delayed(std::time::Duration::from_secs(1))
        .failing(message);
    let (tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rx) = mpsc::unbounded_channel();
    let _worker = spawn_with_concepts(
        Started::detached(backend),
        req_rx,
        rep_tx,
        AgentRuntime::production(),
        RunRuntime::production(),
        ConceptsRuntime::new(Arc::new(index)),
        None,
    );
    let query = crate::concepts::query("anything", scope.project_ids, false, 10);
    for (seq, request) in [
        (
            1,
            StoreRequest::SearchConcepts {
                query: query.clone(),
                scope_row_of: None,
                workspace: scope.workspace_id,
            },
        ),
        (2, StoreRequest::BoxInfo),
    ] {
        tx.send(RequestEnvelope {
            seq,
            origin: Origin::App,
            request,
        })
        .expect("the worker is alive");
    }

    let first = rx.recv().await.expect("the worker answers");
    assert_eq!(first.seq, 2, "BoxInfo is answered while the search runs");
    assert!(
        matches!(first.reply, StoreReply::BoxInfo(_)),
        "{:?}",
        first.reply
    );
    let second = rx.recv().await.expect("the search answers");
    assert_eq!(second.seq, 1);
    let StoreReply::Concepts(concepts) = &second.reply else {
        panic!(
            "the search is answered in its own variant: {:?}",
            second.reply
        )
    };
    let ConceptsReply::Hits {
        query: echoed,
        scope_row_of: None,
        outcome: Err(error),
    } = concepts.as_ref()
    else {
        panic!("the failing index's search fails: {concepts:?}")
    };
    assert_eq!(echoed, &query);
    assert_eq!(error, message);
}

/// MOD-160 D9 (blueprint P-8): the loop hands a Qdrant probe to the concepts runtime and
/// answers the next request while the probe still runs. The fake index waits a (paused-clock)
/// second first: had the loop probed inline, `BoxInfo` would be answered second.
#[tokio::test(start_paused = true)]
async fn the_loop_answers_while_a_qdrant_probe_runs() {
    let check = concepts_worker::QdrantCheck::Unavailable("cannot reach Qdrant".to_owned());
    let index = concepts_worker::MemIndex::new()
        .delayed(std::time::Duration::from_secs(1))
        .with_check(check.clone());
    let (tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rx) = mpsc::unbounded_channel();
    let _worker = spawn_with_concepts(
        Started::detached(demo()),
        req_rx,
        rep_tx,
        AgentRuntime::production(),
        RunRuntime::production(),
        ConceptsRuntime::new(Arc::new(index)),
        None,
    );
    for (seq, request) in [(1, StoreRequest::ProbeQdrant), (2, StoreRequest::BoxInfo)] {
        tx.send(RequestEnvelope {
            seq,
            origin: Origin::App,
            request,
        })
        .expect("the worker is alive");
    }

    let first = rx.recv().await.expect("the worker answers");
    assert_eq!(first.seq, 2, "BoxInfo is answered while the probe runs");
    assert!(
        matches!(first.reply, StoreReply::BoxInfo(_)),
        "{:?}",
        first.reply
    );
    let second = rx.recv().await.expect("the probe answers");
    assert_eq!(second.seq, 1);
    assert!(
        matches!(&second.reply, StoreReply::QdrantProbe(Some(said)) if *said == check),
        "{:?}",
        second.reply
    );
}

/// MOD-160 D9: without a concepts runtime (the harness, `--demo`) a probe answers "nothing
/// probed", never `Failed`.
#[tokio::test]
async fn without_a_runtime_a_probe_answers_nothing_probed() {
    let reply = serve(&demo(), &StoreRequest::ProbeQdrant).await;
    assert!(matches!(reply, StoreReply::QdrantProbe(None)), "{reply:?}");
}

/// An index that counts the URL changes the loop tells it (MOD-160 D5).
#[derive(Default)]
struct UrlChanges(std::sync::atomic::AtomicUsize);

impl UrlChanges {
    fn seen(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl concepts_worker::ConceptIndex for UrlChanges {
    fn search(
        &self,
        _: concepts_worker::SearchIn,
        _: SearchQuery,
    ) -> futures::future::BoxFuture<'_, Result<Vec<htui_store::vector::Hit>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn sync(
        &self,
        _: Backend,
        _: htui_core::model::IndexedCollection,
        _: Scope,
        _: Box<dyn concepts_worker::DeleteGuardDyn>,
    ) -> futures::future::BoxFuture<'_, Result<htui_store::vector_sync::SyncReport, String>> {
        Box::pin(async { Ok(Default::default()) })
    }
    fn url_changed(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// MOD-160 D5 (blueprint P-2): every URL write or clear the loop serves tells the concepts
/// index to read its offer again, whatever the write answered (here `--demo` refuses each);
/// any other request does not.
#[tokio::test]
async fn a_qdrant_url_write_tells_the_index_to_reread() {
    let index = Arc::new(UrlChanges::default());
    let (tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rx) = mpsc::unbounded_channel();
    let _worker = spawn_with_concepts(
        Started::detached(demo()),
        req_rx,
        rep_tx,
        AgentRuntime::production(),
        RunRuntime::production(),
        ConceptsRuntime::new(index.clone()),
        None,
    );
    let url = htui_core::qdrant::QdrantUrl::parse("http://qdrant:6334").expect("a URL");

    let reply = round_trip(
        &tx,
        &mut rx,
        StoreRequest::SetQdrantUrl {
            url,
            expected: None,
        },
    )
    .await;
    let StoreReply::Failed { message, .. } = &reply else {
        panic!("`--demo` refuses the write: {reply:?}")
    };
    assert_eq!(message, secrets_settings::DEMO_SESSION);
    assert_eq!(index.seen(), 1);
    for request in [
        StoreRequest::QdrantInfo,
        StoreRequest::BoxInfo,
        StoreRequest::ClearQdrantApiKey,
    ] {
        round_trip(&tx, &mut rx, request).await;
    }
    assert_eq!(index.seen(), 1, "only a URL write re-reads");
    round_trip(
        &tx,
        &mut rx,
        StoreRequest::ClearQdrantUrl {
            expected: Utc::now(),
        },
    )
    .await;
    round_trip(&tx, &mut rx, StoreRequest::AdoptOldQdrantUrl).await;
    assert_eq!(index.seen(), 3);
}

/// MOD-160 D5: the requests that move the `qdrant_url` row, and only those.
#[test]
fn exactly_the_url_writes_change_the_qdrant_url() {
    let url = htui_core::qdrant::QdrantUrl::parse("http://qdrant:6334").expect("a URL");
    for request in [
        StoreRequest::SetQdrantUrl {
            url,
            expected: None,
        },
        StoreRequest::ClearQdrantUrl {
            expected: Utc::now(),
        },
        StoreRequest::AdoptOldQdrantUrl,
    ] {
        assert!(request.changes_qdrant_url(), "{request:?}");
    }
    for request in [
        StoreRequest::QdrantInfo,
        StoreRequest::ClearQdrantApiKey,
        StoreRequest::DiscardOldQdrantUrl,
        StoreRequest::QdrantOldUrlCheck,
        StoreRequest::BoxInfo,
    ] {
        assert!(!request.changes_qdrant_url(), "{request:?}");
    }
}

/// An index that records whether each publish handed it a store (MOD-158 D6).
#[derive(Default)]
struct Publishes(std::sync::Mutex<Vec<bool>>);

impl Publishes {
    fn seen(&self) -> Vec<bool> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl concepts_worker::ConceptIndex for Publishes {
    fn search(
        &self,
        _: concepts_worker::SearchIn,
        _: SearchQuery,
    ) -> futures::future::BoxFuture<'_, Result<Vec<htui_store::vector::Hit>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn sync(
        &self,
        _: Backend,
        _: htui_core::model::IndexedCollection,
        _: Scope,
        _: Box<dyn concepts_worker::DeleteGuardDyn>,
    ) -> futures::future::BoxFuture<'_, Result<htui_store::vector_sync::SyncReport, String>> {
        Box::pin(async { Ok(Default::default()) })
    }
    fn publish(&self, store: Option<Arc<dyn concepts_worker::UrlRow>>) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(store.is_some());
    }
}

/// MOD-43 M2 P8, P11: a replay opened from the demo store is answered once and never
/// followed: only a step read from a server is, so no `StepTail` comes within the backstop's
/// period and a half. Real time: the loop's other tickers run beside it.
#[tokio::test]
async fn a_memory_replay_registers_no_follower() {
    let (req_tx, mut rep_rx, worker) = detached(demo());
    let reply = round_trip(
        &req_tx,
        &mut rep_rx,
        StoreRequest::StepEvents(ids::STEP_PLAN),
    )
    .await;
    assert!(
        matches!(
            reply,
            StoreReply::StepEvents { step_id, events: Some(_) } if step_id == ids::STEP_PLAN
        ),
        "{reply:?}"
    );
    let quiet = tokio::time::Instant::now() + FOLLOW_POLL + FOLLOW_POLL / 2;
    while let Ok(Some(answer)) = tokio::time::timeout_at(quiet, rep_rx.recv()).await {
        assert!(
            !matches!(answer.reply, StoreReply::StepTail { .. }),
            "a memory replay is not followed: {answer:?}"
        );
    }
    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
}

/// MOD-43 M2 R1b (finding 4): a lost server parks the followers instead of ending them, and
/// the `Online` that follows catches each one up.
///
/// Over a demo database whose `RUN_2` another box holds (a lease an hour out, so the fake
/// runtime's sweep never adopts it) with its one step `running`. The loop opens the replay,
/// then the backend is swapped for a server nothing listens on (`ConnEvent::Online` over a
/// lazy pool), and a read that meets it drops the backend to the mirror. No `StepTail` comes
/// meanwhile, least of all a `live: false` one. A row lands on the real server, and the
/// `Online` back to it sends the replay that row before the loop answers anything after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_server_parks_its_followers_and_the_next_online_catches_them_up() {
    use htui_agent::registry::DriverFactory;
    use htui_core::model::{EventKind, EventRole, SessionEvent};
    use htui_core::store::StepFence;
    use htui_orch::fake::{FakeIsolator, FakeVerifier};

    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);
    let step = ids::STEP_R2_PRD;
    let replay = Origin::Tab(crate::ui::tabs::chat::ChatTab::ID);

    let Some(db) = htui_store::testkit::demo_db().await else {
        return;
    };
    let _keyring = htui_store::testkit::mock_keyring().await;
    // Box B, which holds the run.
    let b_root = tempfile::tempdir().expect("a throwaway config root");
    let b_identity = htui_store::identity::load_or_mint(b_root.path()).expect("mint box.toml");
    let b = PgStore::connect(&db.url, &b_identity)
        .await
        .expect("the second client connects")
        .store;
    let owner = uuid::Uuid::new_v4();
    sqlx::query(
        "UPDATE run SET status = 'running', executing_box_id = $2, lease_box_id = $2, \
                            lease_owner = $3, lease_expires_at = now() + interval '1 hour', \
                            started_at = COALESCE(started_at, now()) \
              WHERE id = $1",
    )
    .bind(ids::RUN_2.as_uuid())
    .bind(b.this_box().as_uuid())
    .bind(owner)
    .execute(&db.pool)
    .await
    .expect("B holds the run");
    sqlx::query(
        "UPDATE run_step SET status = 'running', started_at = COALESCE(started_at, now()) \
              WHERE id = $1",
    )
    .bind(step.as_uuid())
    .execute(&db.pool)
    .await
    .expect("the step runs on B");

    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "follow-park", PgStore::schema_version())
        .await
        .expect("open a throwaway mirror");
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let mut started = Started::detached(Backend::Online {
        pg: db.store.clone(),
        cache: cache.clone(),
    });
    started.reconnect = None;
    let events_tx = started.events_tx.clone();
    let runs = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    );
    let worker = spawn_with_runtimes(
        started,
        req_rx,
        rep_tx,
        AgentRuntime::new(DriverFactory::new()),
        runs,
    );

    // Sends `request` at a new `seq`; its reply, and every other reply that came first.
    let mut next_seq = 0;
    let mut ask = async |origin: Origin, request: StoreRequest| {
        next_seq += 1;
        let seq = next_seq;
        req_tx
            .send(RequestEnvelope {
                seq,
                origin: origin.clone(),
                request,
            })
            .expect("the worker is alive");
        let mut before = Vec::new();
        loop {
            let reply = tokio::time::timeout(PATIENCE, rep_rx.recv())
                .await
                .expect("the worker answers in time")
                .expect("the worker is alive");
            if reply.seq == seq && reply.origin == origin {
                return (seq, reply.reply, before);
            }
            before.push(reply);
        }
    };
    let tails = |replies: &[ReplyEnvelope], seq: u64| -> Vec<(Vec<i32>, bool)> {
        replies
            .iter()
            .filter(|reply| reply.seq == seq && reply.origin == replay)
            .filter_map(|reply| match &reply.reply {
                StoreReply::StepTail {
                    step_id,
                    events,
                    live,
                } if *step_id == step => Some((events.iter().map(|row| row.seq).collect(), *live)),
                _ => None,
            })
            .collect()
    };

    // The replay opens and the follow's first tail answers it (P-FC 2).
    let (replay_seq, opened, _) = ask(replay.clone(), StoreRequest::StepEvents(step)).await;
    assert!(
        matches!(opened, StoreReply::StepEvents { step_id, .. } if step_id == step),
        "{opened:?}"
    );
    let (_, _, seen) = ask(Origin::App, StoreRequest::StoreState).await;
    assert_eq!(tails(&seen, replay_seq), vec![(vec![], true)]);

    // The server goes: `Online` over one nothing listens on, then a read that meets it.
    let identity = Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let gone = PgStore::lazy(
        "postgres://nobody:nothing@127.0.0.1:1/none",
        &identity,
        std::time::Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket");
    events_tx
        .send((connect::LAUNCH_GENERATION, ConnEvent::Online(gone)))
        .await
        .expect("the worker is alive");
    let mut meanwhile = Vec::new();
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let (_, _, seen) = ask(Origin::App, StoreRequest::Workspaces).await;
        meanwhile.extend(seen);
        let (_, state, seen) = ask(Origin::App, StoreRequest::StoreState).await;
        meanwhile.extend(seen);
        let StoreReply::StoreState { label, .. } = state else {
            panic!("wrong reply variant: {state:?}")
        };
        if label.starts_with("offline") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the backend never went offline: {label}"
        );
    }
    // A backstop period and a half offline: the follower is parked, not ended or read.
    tokio::time::sleep(FOLLOW_POLL + FOLLOW_POLL / 2).await;
    let (_, _, seen) = ask(Origin::App, StoreRequest::StoreState).await;
    meanwhile.extend(seen);
    assert!(
        tails(&meanwhile, replay_seq).iter().all(|(_, live)| *live),
        "going offline ends no follow: {meanwhile:?}"
    );

    // B writes a row while A is away, and A comes back to the real server.
    let row = SessionEvent {
        run_step_id: step,
        seq: 0,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: serde_json::json!({ "text": "while you were away" }),
        raw: None,
        at: Utc::now(),
    };
    assert_eq!(
        b.append_events(StepFence::Lease(owner), &[row])
            .await
            .expect("B's fenced append lands"),
        1
    );
    events_tx
        .send((
            connect::LAUNCH_GENERATION,
            ConnEvent::Online(db.store.clone()),
        ))
        .await
        .expect("the worker is alive");
    // `select!` picks at random between the event and a request: ask until the event was
    // taken. Its arm catches the followers up inline, so the tail precedes that answer.
    let mut back = Vec::new();
    loop {
        let (_, state, seen) = ask(Origin::App, StoreRequest::StoreState).await;
        back.extend(seen);
        let StoreReply::StoreState { label, .. } = state else {
            panic!("wrong reply variant: {state:?}")
        };
        if label == "online" {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline + PATIENCE,
            "the backend never came back: {label}"
        );
    }
    assert_eq!(
        tails(&back, replay_seq),
        vec![(vec![0], true)],
        "the parked follower catches up at the `Online`: {back:?}"
    );

    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
    cache.close().await;
    b.close().await;
    db.drop_db().await;
}

/// MOD-158 D6, blueprint P-2: the loop publishes the store it serves at the top of every
/// iteration, so the concepts index reads the `qdrant_url` row through the server the loop is
/// on, and through none once that server is lost.
#[tokio::test]
async fn the_loop_publishes_its_writable_store_to_the_concepts_index() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "concepts-publish", 1)
        .await
        .expect("open a throwaway mirror");
    let identity = Identity {
        box_id: BoxId::new(),
        hostname: "HTUI-TEST".to_owned(),
    };
    let pg = PgStore::lazy(
        "postgres://nobody:nothing@127.0.0.1:1/none",
        &identity,
        std::time::Duration::from_millis(250),
    )
    .expect("a lazy pool opens no socket");
    let index = Arc::new(Publishes::default());
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let mut started = Started::detached(Backend::Online {
        pg,
        cache: cache.clone(),
    });
    started.reconnect = None;
    let worker = spawn_with_concepts(
        started,
        req_rx,
        rep_tx,
        AgentRuntime::production(),
        RunRuntime::production(),
        ConceptsRuntime::new(index.clone()),
        None,
    );

    round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await;
    assert_eq!(
        index.seen().first(),
        Some(&true),
        "published before the first request"
    );
    // The read that notices the server is gone swaps the backend onto the mirror.
    round_trip(&req_tx, &mut rep_rx, StoreRequest::Workspaces).await;
    round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await;
    assert_eq!(
        index.seen().last(),
        Some(&false),
        "offline, nothing is published: {:?}",
        index.seen()
    );

    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
    cache.close().await;
}

/// MOD-49 review M-1: a listing that hangs (a dead mount) is answered as refused once its
/// bound passes, naming the path as typed. The fake lister blocks until the test releases it,
/// so the runtime's shutdown doesn't wait on it.
#[tokio::test]
async fn a_listing_that_does_not_answer_in_time_is_refused_by_its_path() {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let err = list_dir_within(
        "/mnt/hung",
        false,
        std::time::Duration::from_millis(20),
        move |path, _, _| {
            let _ = held.recv();
            Err(RootRefusal::Missing(path.to_path_buf()))
        },
    )
    .await
    .expect_err("a hung listing is refused");
    let _ = release.send(());

    let StoreReply::Failed { request, message } = failed(LIST_DIR, &err) else {
        panic!("a refusal renders as `Failed`")
    };
    assert_eq!(request, LIST_DIR);
    assert!(
        message.contains("`/mnt/hung`") && message.contains("did not answer"),
        "the refusal names the path as typed and says why: {message}"
    );
}

/// The bounded helper answers a listing that is in time exactly as before.
#[tokio::test]
async fn a_listing_within_its_bound_is_answered() {
    let dir = tempfile::tempdir().expect("a throwaway directory");
    std::fs::create_dir(dir.path().join("alpha")).expect("the directory is created");
    let typed = dir.path().display().to_string();

    let reply = list_dir_within(&typed, false, LIST_TIMEOUT, list_dirs)
        .await
        .expect("a real directory is listed");
    let StoreReply::DirListing(listing) = reply else {
        panic!("a listing answers `DirListing`: {reply:?}")
    };
    assert_eq!(listing.path, typed);
    assert_eq!(listing.entries.len(), 1);
}

/// MOD-49 review M-1: the loop answers a listing from its own task, addressed to the request
/// that asked (its `seq` and `origin`), beside the requests that follow it.
#[tokio::test]
async fn the_loop_answers_a_listing_at_its_own_address() {
    let dir = tempfile::tempdir().expect("a throwaway directory");
    let (tx, mut rx, _worker) = detached(demo());
    for (seq, request) in [
        (
            7,
            StoreRequest::ListDir {
                path: dir.path().display().to_string(),
                show_hidden: false,
            },
        ),
        (8, StoreRequest::BoxInfo),
    ] {
        tx.send(RequestEnvelope {
            seq,
            origin: Origin::App,
            request,
        })
        .expect("the worker is alive");
    }

    let mut replies = Vec::new();
    for _ in 0..2 {
        replies.push(rx.recv().await.expect("the worker answers"));
    }
    replies.sort_by_key(|reply| reply.seq);
    assert!(
        matches!(
            &replies[0],
            ReplyEnvelope {
                seq: 7,
                origin: Origin::App,
                reply: StoreReply::DirListing(_)
            }
        ),
        "{:?}",
        replies[0]
    );
    assert!(
        matches!(&replies[1].reply, StoreReply::BoxInfo(_)),
        "{:?}",
        replies[1]
    );
}
