//! A backend that lost its store: reports of the loss, the walks it leaves and the tool host it keeps.

use super::*;

/// R1 ADV-1: an import that lost the store keeps its report (`Ok(PersonaImports)`) and still
/// tells the loop the store is gone, so an `Online` backend drops onto the mirror as it does
/// for any served request's `Unreachable`; another failure is not a loss.
#[test]
fn an_import_that_lost_the_store_still_reports_the_loss() {
    let lost = StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned());
    let other = StoreError::Backend("not a loss".to_owned());
    let import = |personas| {
        Ok(StoreReply::PersonaImports(Box::new(PersonaImports {
            personas,
            report: Vec::new(),
        })))
    };

    assert_eq!(lost_the_store(&import(Err(lost.clone()))), Some(&lost));
    assert_eq!(lost_the_store(&import(Err(other.clone()))), None);
    assert_eq!(lost_the_store(&import(Ok(Vec::new()))), None);
    assert_eq!(lost_the_store(&Err(lost.clone())), Some(&lost));
    assert_eq!(lost_the_store(&Err(other)), None);
    assert_eq!(lost_the_store(&Ok(StoreReply::Personas(Vec::new()))), None);
}

/// MOD-116 M3 T2 (M2 R1 carried): a batch stop that lost the store keeps its outcomes
/// (`Ok(StopsWritten)`) and still tells the loop the store is gone; another failure, or none,
/// is not a loss.
#[test]
fn a_batch_stop_that_lost_the_store_still_reports_the_loss() {
    let lost = StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned());
    let other = StoreError::Backend("not a loss".to_owned());
    let stops = |lost| {
        Ok(StoreReply::StopsWritten {
            mode: StopMode::Graceful,
            outcomes: vec![(
                ids::WORKSPACE_PLATFORM,
                StopWrite::Failed("gone".to_owned()),
            )],
            lost,
        })
    };

    assert_eq!(lost_the_store(&stops(Some(lost.clone()))), Some(&lost));
    assert_eq!(lost_the_store(&stops(Some(other))), None);
    assert_eq!(lost_the_store(&stops(None)), None);
}

/// A local http server whose first connection is held open with no answer until `release`
/// is sent (or dropped); `accepted` hears when it arrives. Later connections are closed at
/// once. The URL of a repository on it.
fn hanging_server() -> (
    String,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local port");
    let port = listener.local_addr().expect("its address").port();
    let (accepted_tx, accepted) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let Ok((held, _)) = listener.accept() else {
            return;
        };
        let _ = accepted_tx.send(());
        let _ = released.recv();
        drop(held);
        listener
            .set_nonblocking(true)
            .expect("the listener goes non-blocking");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < until {
            match listener.accept() {
                Ok((stream, _)) => drop(stream),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
    });
    (
        format!("http://127.0.0.1:{port}/api.git"),
        accepted,
        release,
    )
}

/// MOD-116 M3 D7, R1a A9: the loop answers a new project from its own task, at the request's
/// own address, and serves the request after it meanwhile: the clone's remote holds the
/// connection and answers nothing, and the listing sent after it is answered first. The loop
/// serves the real home, so Platform first gets a folder row on the memory store's box
/// pointing at a temp dir.
#[tokio::test]
async fn a_new_project_is_answered_from_its_own_task() {
    let Some(_git) = htui_orch::skip_without_git!() else {
        return;
    };
    let backend = demo();
    let folder = tempfile::tempdir().expect("a throwaway workspace folder");
    let canonical = std::fs::canonicalize(folder.path()).expect("the folder resolves");
    let this_box = backend
        .box_info()
        .await
        .expect("a memory read")
        .expect("the demo has a box")
        .box_id;
    backend
        .writer()
        .expect("a memory backend writes")
        .upsert_workspace_box_path(&htui_core::model::WorkspaceBoxPath {
            workspace_id: ids::WORKSPACE_PLATFORM,
            box_id: this_box,
            folder_path: canonical.display().to_string(),
            updated_at: Utc::now(),
        })
        .await
        .expect("the folder row is written");
    let (url, accepted, release) = hanging_server();
    let (tx, mut rx, _worker) = detached(backend);
    let send = |seq, request| {
        tx.send(RequestEnvelope {
            seq,
            origin: Origin::App,
            request,
        })
        .expect("the worker is alive");
    };
    let within = std::time::Duration::from_secs(30);

    send(
        3,
        StoreRequest::NewProject {
            workspace: ids::WORKSPACE_PLATFORM,
            slug: "fresh".to_owned(),
            name: "Fresh".to_owned(),
            description: String::new(),
            source: ProjectSource::Clone { url },
        },
    );
    tokio::task::spawn_blocking(move || accepted.recv_timeout(within))
        .await
        .expect("the wait joins")
        .expect("the clone reaches its remote, which answers nothing");
    send(4, StoreRequest::Workspaces);

    let first = tokio::time::timeout(within, rx.recv())
        .await
        .expect("the listing is answered while the clone hangs")
        .expect("the worker answers");
    assert!(
        matches!(
            &first,
            ReplyEnvelope {
                seq: 4,
                origin: Origin::App,
                reply: StoreReply::Workspaces(_),
            }
        ),
        "{first:?}"
    );

    release.send(()).expect("the server holds the connection");
    let second = tokio::time::timeout(within, rx.recv())
        .await
        .expect("the new project is answered once its remote lets go")
        .expect("the worker answers");
    let ReplyEnvelope {
        seq: 3,
        origin: Origin::App,
        reply: StoreReply::SetupRefused { request, reason },
    } = &second
    else {
        panic!("the clone fails at its own address: {second:?}");
    };
    assert_eq!(*request, "new_project");
    assert!(reason.starts_with("git clone: "), "{reason}");
    assert!(!canonical.join("projects").join("fresh").exists());
}

/// MOD-116 M3 R1a A6: a new project's task that panics is still answered, `Failed` under the
/// request's own name at its own address, so the tab's "a project is still being created"
/// gate is lifted.
#[tokio::test]
async fn a_new_project_task_that_panics_is_still_answered() {
    async fn panics() -> Result<StoreReply, StoreError> {
        panic!("a seam that panics")
    }
    let (tx, mut rx) = mpsc::unbounded_channel();

    answer_from_own_task(&tx, 7, Origin::App, "new_project", panics());

    let reply = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
        .await
        .expect("the panic is answered")
        .expect("the sender lives");
    assert!(
        matches!(
            &reply,
            ReplyEnvelope {
                seq: 7,
                origin: Origin::App,
                reply: StoreReply::Failed { request: "new_project", message },
            } if message.contains("panicked")
        ),
        "{reply:?}"
    );
}

/// MOD-37 M4 D3 (R-46), review M1: a read that fails `Unreachable` swaps to the mirror but
/// preempts no walk - the same error covers sqlx's `PoolTimedOut`, local load with the server
/// up. A walk's child token held by the case stands in for the walk, which a lazy `Online`
/// backend could not claim; it is still live after the swap.
#[tokio::test]
async fn an_unreachable_read_goes_offline_but_leaves_the_walks() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-swap-preempts", 1)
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
    let backend = Backend::Online {
        pg,
        cache: cache.clone(),
    };
    let runs = crate::run_worker::production_for(&backend);
    let probe = htui_worker::testing::probe(&runs);
    let run = htui_core::model::RunId::new();
    let _walk = probe.walk_child(run);

    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let mut started = Started::detached(backend);
    started.reconnect = None;
    let worker = spawn_with_runtimes(started, req_rx, rep_tx, AgentRuntime::production(), runs);

    let StoreReply::StoreState { label, .. } =
        round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
    else {
        panic!("wrong reply variant")
    };
    assert_eq!(label, "online", "nothing has asked the server yet");
    assert!(probe.has_parent(run), "the walk is live before the swap");

    let reply = round_trip(&req_tx, &mut rep_rx, StoreRequest::Workspaces).await;
    assert!(
        matches!(
            &reply,
            StoreReply::Failed {
                request: "workspaces",
                ..
            }
        ),
        "{reply:?}"
    );
    let StoreReply::StoreState { label, .. } =
        round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
    else {
        panic!("wrong reply variant")
    };
    assert!(label.starts_with("offline · "), "{label}");
    assert!(
        probe.has_parent(run),
        "a read's swap leaves the walk alone: its run's parent is still live"
    );

    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
    cache.close().await;
}

/// MOD-37 M4 D3 (R-46): the refresher's arm of the swap preempts too. A dial's `Online` over
/// a lazy store nothing listens behind arms a refresher whose first pass, at once, reports the
/// server unreachable; nothing else in the case reads through the store.
#[tokio::test]
async fn a_refresher_that_loses_the_server_preempts_every_live_walk() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-refresher-preempts", 1)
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
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };
    let runs = crate::run_worker::production_for(&backend);
    let probe = htui_worker::testing::probe(&runs);
    let run = htui_core::model::RunId::new();
    let _walk = probe.walk_child(run);

    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let mut started = Started::detached(backend);
    started.reconnect = None;
    let dialled = started.events_tx.clone();
    let worker = spawn_with_runtimes(started, req_rx, rep_tx, AgentRuntime::production(), runs);
    dialled
        .send((0, ConnEvent::Online(pg)))
        .await
        .expect("the worker is alive");

    // `connecting` before the dial lands, `online` until the refresher's pass fails.
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let StoreReply::StoreState { label, .. } =
                round_trip(&req_tx, &mut rep_rx, StoreRequest::StoreState).await
            else {
                panic!("wrong reply variant")
            };
            if label.starts_with("offline · ") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the refresher reports the lost server");
    assert!(
        !probe.has_parent(run),
        "the swap preempted the walk: its run's parent is cancelled and gone"
    );

    drop(req_tx);
    worker.await.expect("the worker stops with its channel");
    cache.close().await;
}

/// MOD-37 M4 D3: `go_offline` reports the swap, and only the first notice of it is one.
#[tokio::test]
async fn go_offline_reports_a_swap_only_from_online() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-go-offline-swap", 1)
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
    let mut backend = Backend::Online {
        pg,
        cache: cache.clone(),
    };
    let err = StoreError::Unreachable("gone".to_owned());
    let mut refresher = None;
    let mut seen = None;

    assert!(
        go_offline(
            &mut backend,
            &mut refresher,
            &mut seen,
            &mut HintSlot::off(),
            &err
        ),
        "an Online backend swaps"
    );
    assert!(
        backend.label().starts_with("offline · "),
        "{}",
        backend.label()
    );
    assert!(
        !go_offline(
            &mut backend,
            &mut refresher,
            &mut seen,
            &mut HintSlot::off(),
            &err
        ),
        "a second notice of the same drop is no swap"
    );

    cache.close().await;
}

/// `go_offline` disarms the `lost_the_server` arm whatever the backend was.
///
/// A health watch that outlived its `Online` backend would keep republishing the same
/// `Unreachable`, and the arm would resolve on every poll instead of parking - a spin. The
/// watch therefore goes before the `went_offline` guard, not after it.
#[tokio::test]
async fn go_offline_drops_the_health_watch_on_a_backend_that_is_not_online() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-go-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let err = StoreError::Unreachable("gone".to_owned());

    for mut backend in [
        demo(),
        Backend::Offline {
            cache: cache.clone(),
            since: None,
        },
    ] {
        let was = backend.label();
        // The sender stays alive for the whole round, so a watch left behind would be a live
        // one: `seen.is_none()` is the assertion, not a closed-channel accident.
        let (_health, watcher) = watch::channel(Some(err.clone()));
        let mut refresher = None;
        let mut seen = Some(watcher);

        assert!(
            !go_offline(
                &mut backend,
                &mut refresher,
                &mut seen,
                &mut HintSlot::off(),
                &err
            ),
            "{was} is not Online: no swap"
        );

        assert_eq!(
            backend.label(),
            was,
            "a backend that is not Online stays where it was"
        );
        assert!(
            seen.is_none(),
            "the watch is dropped whatever the backend was: {was}"
        );
    }

    cache.close().await;
}

/// MOD-11 T6 ADV-1: a backend that went offline is not handed to the tool host. `go_offline`
/// does not preempt a walk, which keeps its own `Online` clone across the blip, so the walk's
/// next session must still open on the server it was claimed on (B-2) rather than answer
/// `Offline` and fail the run with `agent spawn failed`.
#[tokio::test]
async fn an_offline_backend_leaves_the_tool_host_on_the_last_writable_one() {
    use htui_orch::tools::ToolHost as _;

    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "worker-host-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let host = htui_mcp::McpHost::new(demo()).expect("a tool host");

    host_the_backend(
        &host,
        &Backend::Offline {
            cache: cache.clone(),
            since: Some(Utc::now()),
        },
    );
    let lease = host.open(tool_scope()).unwrap_or_else(|err| {
        panic!("a session opened across an offline blip keeps the last writable backend: {err}")
    });

    drop(lease);
    host.close();
    cache.close().await;
}
