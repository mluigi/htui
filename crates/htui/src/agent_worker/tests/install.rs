//! The install plan, confirm, cancel and shutdown.

use super::*;

/// Plan D18's first refusal, and the one that has to come before the network: a writer that
/// cannot hold the row refuses the **plan**, so no registry read is ever spent on an install
/// whose result could not be written.
#[tokio::test]
async fn a_plan_is_refused_before_any_request_on_an_offline_backend() {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = htui_store::CacheStore::open(root.path(), "install-offline", 1)
        .await
        .expect("a fresh mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };
    let fixture = Fixture::start().await;
    let agents = root.path().join("agents");
    let mut runtime = installing_runtime(&fixture, &agents);

    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::InstallPlan {
                    agent_id: AgentId::new(),
                },
            ),
        )
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "install_plan");
            assert!(
                message.contains(htui_store::REGISTRY_ON_SERVER_ONLY),
                "the offline backend's own sentence, not a second one: {message}"
            );
        }
        other => panic!("an offline backend refuses the plan: {other:?}"),
    }
    assert!(
        !runtime.install_running(),
        "the refusal is before the claim, so a later plan is not locked out"
    );
    assert_eq!(
        runtime.background_len(),
        0,
        "and before anything is spawned"
    );
    assert!(
        fixture.lines().is_empty(),
        "and before a single request: {:?}",
        fixture.lines()
    );
    assert!(
        !agents.exists(),
        "and before the install root is so much as created"
    );

    cache.close().await;
}

/// Hazard H-10: the claim covers planning **and** installing, so a second `i` while a
/// pre-flight is still reading the registry is refused rather than racing it.
#[tokio::test]
async fn a_second_plan_while_one_runs_is_refused() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&install_row(agent_id, "demo", true), None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store);
    let fixture = Fixture::start().await;
    // The registry read never answers inside this test's lifetime, so the first plan is
    // provably still running when the second one arrives.
    fixture.route(
        "/registry.json",
        Route {
            status: 200,
            delay: Duration::from_secs(30),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary install root");
    let mut runtime = installing_runtime(&fixture, &tmp.path().join("agents"));

    let (tx, _rx) = mpsc::unbounded_channel();
    let first = runtime
        .serve(
            &backend,
            &tx,
            &envelope(1, StoreRequest::InstallPlan { agent_id }),
        )
        .await;
    assert!(
        matches!(first, Served::Deferred),
        "the pre-flight answers from its own task: {first:?}"
    );
    assert!(
        runtime.install_running(),
        "planning holds the claim, not only installing"
    );

    let second = runtime
        .serve(
            &backend,
            &tx,
            &envelope(2, StoreRequest::InstallPlan { agent_id }),
        )
        .await;
    match second {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "install_plan");
            assert!(
                message.contains("already running"),
                "the refusal says what is holding the claim: {message}"
            );
        }
        other => panic!("two installs of one id would race on `.staging/`: {other:?}"),
    }

    runtime.shutdown(Duration::ZERO).await;
    assert!(
        !runtime.install_running(),
        "and the claim goes with the runtime"
    );
}

/// A probe and an install both write `agent_box`, so neither may run while the other does
/// (review finding, MOD-20 T7). The Settings section's `probing` flag cannot be the guard:
/// **any** `StoreReply::Agents` clears it and `wants_requests` re-issues `Agents` on every
/// activation, so `r` → switch tab → back → `i` arrives here with the probe still running.
#[tokio::test]
async fn a_probe_and_an_install_never_write_the_same_row_at_once() {
    // `unresolvable_registry` and not `MemStore::demo`: this test lets a probe actually run,
    // and the demo rows resolve real adapters — the probe would spawn a handshake child per
    // row and wait on it. Every row here resolves nowhere, so the probe is quick and answers
    // the same whatever is installed on the box running the suite.
    let store = unresolvable_registry().await;
    let agent_id = AgentId::new();
    store
        .upsert_agent(&install_row(agent_id, "demo", true), None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store);
    let fixture = Fixture::start().await;
    fixture.route(
        "/registry.json",
        Route {
            status: 200,
            delay: Duration::from_secs(30),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary install root");
    let mut runtime = installing_runtime(&fixture, &tmp.path().join("agents"));
    let (tx, _rx) = mpsc::unbounded_channel();

    // A probe first: it lands in `background`, where the install claim must see it.
    let probing = runtime
        .serve(&backend, &tx, &envelope(1, StoreRequest::ProbeAgents))
        .await;
    assert!(
        matches!(probing, Served::Deferred),
        "the probe answers from its own task: {probing:?}"
    );
    match runtime
        .serve(
            &backend,
            &tx,
            &envelope(2, StoreRequest::InstallPlan { agent_id }),
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "install_plan");
            assert!(
                message.ends_with(BOX_WRITE_RUNNING),
                "the refusal names what holds the box: {message}"
            );
        }
        other => panic!("an install beside a probe races on `agent_box`: {other:?}"),
    }
    assert_eq!(
        runtime.background_len(),
        1,
        "and the refusal spawned nothing of its own"
    );
    runtime.shutdown(Duration::ZERO).await;

    // Then the other way round: an install in flight refuses a probe.
    let mut runtime = installing_runtime(&fixture, &tmp.path().join("agents"));
    let planning = runtime
        .serve(
            &backend,
            &tx,
            &envelope(3, StoreRequest::InstallPlan { agent_id }),
        )
        .await;
    assert!(matches!(planning, Served::Deferred), "{planning:?}");
    match runtime
        .serve(&backend, &tx, &envelope(4, StoreRequest::ProbeAgents))
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_agents");
            assert!(
                message.contains("install is running"),
                "the refusal names what holds the box: {message}"
            );
        }
        other => panic!("a probe beside an install races on `agent_box`: {other:?}"),
    }
    runtime.shutdown(Duration::ZERO).await;
}

/// MOD-31 D5, the bug in one test: a prompt preview reaches no write method (plan D102), so it
/// holds no claim and a live one does not refuse an install.
///
/// Hold `j` in the Backlog detail — a task that reads a dozen tables, walks the filesystem and
/// records nothing — and press `i` in Settings. Before the split this came back *"a probe is
/// already running on this box"* while the only thing alive was the preview, and no probe had
/// been asked for.
///
/// The two `serve` calls are adjacent on purpose: `serve` sweeps finished tasks as its first
/// statement, so an `await` of my own between the preview and the install could sweep the very
/// entry whose presence makes this case mean anything.
#[tokio::test]
async fn a_running_preview_does_not_refuse_an_install() {
    // `unresolvable_registry` for the same reason the sibling above uses it, and **no**
    // `fixture.route("/registry.json", …)`: this case never wants a *long* registry read, only
    // a short one. Unrouted, the responder answers 404 in milliseconds, so the plan task ends
    // long before the teardown rather than being waited out by it.
    let store = unresolvable_registry().await;
    let agent_id = AgentId::new();
    store
        .upsert_agent(&install_row(agent_id, "demo", true), None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store);
    let fixture = Fixture::start().await;
    let tmp = tempfile::tempdir().expect("a temporary install root");
    let mut runtime = installing_runtime(&fixture, &tmp.path().join("agents"));
    let (tx, _rx) = mpsc::unbounded_channel();

    // A preview first: deferred, owned by the runtime, and holding no claim. `HTUI_FEAT_1` is a
    // real demo item, so the task does real work and is still unfinished when the next request
    // sweeps — which is what keeps the entry in the collection the guard consults.
    let previewed = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::PromptPreview {
                    item: ids::HTUI_FEAT_1,
                    template_name: None,
                    scope: scope(),
                },
            ),
        )
        .await;
    assert!(
        matches!(previewed, Served::Deferred),
        "the preview is deferred to the runtime's own task (`R-NF-3`): {previewed:?}"
    );
    assert_eq!(
        runtime.background_len(),
        1,
        "the runtime owns one task, which is the fact `R-NF-3` asks for"
    );
    assert_eq!(
        runtime.writing_background_len(),
        0,
        "and that task writes no `agent_box` row, so it is not in the guard's set (MOD-31 D4)"
    );

    let planned = runtime
        .serve(
            &backend,
            &tx,
            &envelope(2, StoreRequest::InstallPlan { agent_id }),
        )
        .await;
    // `Deferred`, and **not** "the install succeeded". This case pins the decision `serve`
    // returned, not the plan's outcome: `install_plan` gets past the guard, spawns `run_plan`,
    // and the registry is unrouted, so the pre-flight fails for the fixture's own reasons —
    // asynchronously, inside the spawned task, after `install_plan` has already returned
    // `Deferred`. Asserting on that failure would be asserting on the fixture, and there is no
    // way to await the reply here without giving `run_plan` the one thing this case must not
    // grant it: an `await` of the test's own between the preview and the install, which
    // `sweep_finished` would use to drop the very entry whose presence makes the case mean
    // anything.
    //
    // The positive form is what makes this bite, and the old `if let` shape is what hid it.
    // `serve` converts **every** `Err` out of `install_plan` into
    // `Served::Reply(StoreReply::Failed)`, so a refusal is never `Deferred`: an
    // `if let … = &planned` was skipped outright whenever the answer was not a `Failed`, and
    // matched vacuously when it *was* one for any other reason — an
    // `installing_runtime` that stopped attaching its installer fails at `install_config`,
    // which is checked before `claim_is_free`, and the whole claim went untested in green.
    // Naming the guard's two sentences instead did not close that hole either: it only asked
    // that a refusal be *some other* refusal, so the pre-fix guard's own wording was never
    // what a passing assert had to exclude. Here every precondition — `install_config`,
    // `recording_writer`, `registered_box`, `claim_is_free`, `row_for`, `declares_a_source` —
    // has to have returned `Ok` and the spawn has to have happened, so a runtime that refused
    // for any reason at all, the pre-fix guard's included, goes red right here.
    assert!(
        matches!(planned, Served::Deferred),
        "a preview writes no `agent_box` row, so it holds no claim (MOD-31 D5): {planned:?}"
    );
    runtime.shutdown(Duration::ZERO).await;
}

/// MOD-31 D5 and D6, the other half of the claim: a chat's staleness re-probe **does** write
/// `agent_box`, so it holds the claim exactly as a probe does, and the refusal names both
/// kinds of task that do.
///
/// OQ-3's conservative answer, pinned. Narrowing the guard to the writing half would have been
/// wrong for a re-probe — the hazard is the same one a probe carries, on the same row — so this
/// case is here to stop a future reader "simplifying" the re-probe's push site to `reading`.
///
/// The staging is `a_chat_start_on_a_stale_acp_row_re_probes_in_the_background` **plus** an
/// installer, because the two cannot be combined from either fixture alone:
/// `installing_runtime`'s `DriverFactory::new()` registers no `acp` transport, so a `ChatStart`
/// on an `acp` row is refused by `driver_for` before the re-probe is ever considered; and a
/// runtime with no installer answers "this runtime has no installer" at
/// [`install_config`](Self::install_config), which is checked before the claim.
#[tokio::test]
async fn a_running_chat_reprobe_still_refuses_an_install() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&acp_fake_row(agent_id), None)
        .await
        .expect("the acp row lands");
    let backend = Backend::memory(store);
    let fixture = Fixture::start().await;
    let tmp = tempfile::tempdir().expect("a temporary install root");
    let mut runtime = AgentRuntime::new(acp_factory(Script::one_turn(vec![ScriptEvent::Emit(
        DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        }),
    )])))
    .with_grace(Duration::from_millis(0))
    .with_installer(InstallConfig::new(
        fixture.base(),
        Some(tmp.path().join("agents")),
    ));
    let (tx, _rx) = mpsc::unbounded_channel();

    let started = runtime
        .serve(&backend, &tx, &envelope(1, start(agent_id, "hello")))
        .await;
    assert!(
        matches!(started, Served::Start { .. }),
        "the chat starts on what resolution already gave it: {started:?}"
    );
    assert_eq!(
        runtime.writing_background_len(),
        1,
        "an unprobed `acp` row is re-probed beside the chat, and the re-probe writes `agent_box`"
    );

    match runtime
        .serve(
            &backend,
            &tx,
            &envelope(2, StoreRequest::InstallPlan { agent_id }),
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "install_plan");
            assert!(
                message.ends_with(BOX_WRITE_RUNNING),
                "the refusal names the re-probe as well as the probe (MOD-31 D6): {message}"
            );
        }
        other => panic!("a re-probe and an install race on `agent_box`: {other:?}"),
    }
    // The refusal is at the claim, which is before `row_for`, so `acp_fake_row`'s lack of a
    // `discovery.install` never comes into it, and nothing was spawned behind it: no plan, no
    // registry read, no `/registry.json` route. The chat and the re-probe go with `shutdown`.
    runtime.shutdown(Duration::ZERO).await;
}

/// MOD-31 D5, the caller the HANDOFF does not mention: [`StoreRequest::ProbeBox`] is the path
/// an `Online` swap's registration probe goes through, and `on_online` skips it **silently** —
/// it only logs `tracing::info!` and records nothing, so the box stays unprobed until the next
/// swap. The install case above at least tells the user something; this one says nothing at
/// all, which is why it needs its own test rather than riding along on that one.
///
/// Its staging is *not* the install case's: [`probe_box`](Self::probe_box) never calls
/// `install_config`, so it needs no `Fixture` and no installer. Routing a 30-second
/// `/registry.json` here would buy nothing — this path spawns a **box** probe, not a plan — and
/// `finish_background` would then wait out the delay.
#[tokio::test]
async fn a_running_preview_does_not_refuse_a_box_probe() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = never_probed().await;
    let backend = Backend::memory(store);
    let mut runtime = box_runtime(tmp.path());
    let (tx, _rx) = mpsc::unbounded_channel();

    let previewed = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::PromptPreview {
                    item: ids::HTUI_FEAT_1,
                    template_name: None,
                    scope: scope(),
                },
            ),
        )
        .await;
    assert!(
        matches!(previewed, Served::Deferred),
        "the preview is deferred to the runtime's own task (`R-NF-3`): {previewed:?}"
    );
    assert_eq!(
        runtime.background_len(),
        1,
        "the preview is in the collection, so the zero below is about which entry it is"
    );
    assert_eq!(
        runtime.writing_background_len(),
        0,
        "and it holds no claim (MOD-31 D4), so it is not in the guard's set"
    );

    let probed = runtime
        .serve(&backend, &tx, &envelope(2, StoreRequest::ProbeBox))
        .await;
    // The same rule, and for the same reasons as the install case: the *decision* is pinned
    // rather than the probe's outcome, and the positive form is what closes the hole an `if
    // let` leaves. See that case's comment for why — `serve` turns every `Err` out of
    // `probe_box` into `Served::Reply(Failed)`, so `Deferred` can only mean that
    // `registered_box` and `claim_is_free` both let it through, and the pre-fix guard's
    // refusal is then not one of the ways this assert can pass.
    assert!(
        matches!(probed, Served::Deferred),
        "a preview writes no `agent_box` row, so it holds no claim (MOD-31 D5): {probed:?}"
    );
    // A `ProbeBox` that got past the guard really does spawn a box probe, so this case has to
    // finish it rather than leave it behind a drop. `never_probed` is the unresolvable
    // registry, so it resolves in milliseconds and spawns no adapter anywhere near the suite.
    runtime.finish_background(Duration::from_secs(10)).await;
}

/// A row whose `discovery` declares no source is refused **by the row**, with the pre-flight's
/// own sentence and without a request: the answer is in the document the worker already holds.
#[tokio::test]
async fn a_plan_for_a_row_without_install_is_refused_by_name() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&install_row(agent_id, "undeclared", false), None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store);
    let fixture = Fixture::start().await;
    let tmp = tempfile::tempdir().expect("a temporary install root");
    let mut runtime = installing_runtime(&fixture, &tmp.path().join("agents"));

    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(1, StoreRequest::InstallPlan { agent_id }),
        )
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "install_plan");
            assert!(
                message.contains("nothing declares how to install")
                    && message.contains("undeclared"),
                "the refusal names the row, so the section can render it as it stands: \
                     {message}"
            );
        }
        other => panic!("a row with no declared source cannot be installed: {other:?}"),
    }
    assert!(!runtime.install_running());
    assert!(
        fixture.lines().is_empty(),
        "and nothing was asked of the registry to find that out: {:?}",
        fixture.lines()
    );
}

/// Plan D18's stream contract: one request, many replies, every one of them at the confirm's
/// own `seq` — and the row written **before** the terminal frame.
///
/// The archive's one entry is not an executable in any format, so the re-probe's spawn fails
/// the moment the tree is promoted. That is the point rather than a shortcut: the pipeline
/// runs end to end, the *probe* decides what the box can run (`R-AGT-6`), and the outcome the
/// worker writes is a row that says so.
#[tokio::test]
async fn confirm_streams_frames_at_the_confirm_seq() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&install_row(agent_id, "demo", true), None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store.clone());
    let fixture = Fixture::start().await;
    fixture.route(
        "/archive.zip",
        Route {
            status: 200,
            body: stored_zip(b"htui install fixture, not an executable\n"),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary install root");
    let root = tmp.path().join("agents");
    let mut runtime = installing_runtime(&fixture, &root);

    let (tx, mut rx) = mpsc::unbounded_channel();
    let plan = demo_plan(agent_id, root.clone(), fixture.url("/archive.zip"));
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::InstallConfirm {
                    plan: Box::new(plan),
                },
            ),
        )
        .await;
    assert!(
        matches!(served, Served::Deferred),
        "the install answers from its own task: {served:?}"
    );

    let mut frames = Vec::new();
    let outcome = loop {
        let reply = tokio::time::timeout(Duration::from_secs(60), rx.recv())
            .await
            .expect("the install answers inside a minute")
            .expect("the reply channel is open");
        assert_eq!(
            reply.seq, 1,
            "every frame of a confirm carries the confirm's own seq: {:?}",
            reply.reply
        );
        assert!(
            matches!(&reply.origin, Origin::Tab(id) if id.0 == "chat"),
            "and its origin: {:?}",
            reply.origin
        );
        match reply.reply {
            StoreReply::Install(InstallFrame::Done(outcome)) => break outcome,
            StoreReply::Install(frame) => frames.push(frame),
            other => panic!("an install answers with install frames: {other:?}"),
        }
    };
    assert!(
        frames
            .iter()
            .any(|frame| matches!(frame, InstallFrame::Progress { .. })),
        "the stream says where it got to: {frames:?}"
    );

    // Read the instant the terminal frame is in hand and before the task is joined: this is
    // exactly what the section does when it issues `StoreRequest::Agents` on `Done`.
    let on_box = stored_box(&store, agent_id).await;
    assert!(
        on_box.probed_at.is_some(),
        "the row the install wrote is the probe's own: {on_box:?}"
    );
    assert!(
        matches!(*outcome, InstallOutcome::Failed { .. }),
        "a tree the probe cannot handshake is a failed install, however well it downloaded: \
             {outcome:?}"
    );
    assert!(
        root.join(INSTALL_ID).join(INSTALL_VERSION).is_dir(),
        "and D16(c) leaves the tree where it is, for the user to look at"
    );

    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(!runtime.install_running(), "the claim ends with the task");
}

/// Plan D18's cancellation: cooperative, through the token. The request is acknowledged at
/// once and the running stream ends itself.
///
/// The acknowledgement is a `Served::Reply`, which the worker loop addresses to the
/// `InstallCancel`'s own `seq`; the `Cancelled` frame below is the install's, at the
/// confirm's. Two requests, two addresses, one token.
#[tokio::test]
async fn cancel_answers_cancelling_then_the_stream_ends_cancelled() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&install_row(agent_id, "demo", true), None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store.clone());
    let fixture = Fixture::start().await;
    // Half the body, then a pause: the download is inside its `select!` when the token trips,
    // which is the arm hazard H-6 is written about.
    fixture.route(
        "/archive.zip",
        Route {
            status: 200,
            body: stored_zip(b"htui install fixture, not an executable\n"),
            chunk_delay: Duration::from_secs(30),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary install root");
    let root = tmp.path().join("agents");
    let mut runtime = installing_runtime(&fixture, &root);

    let (tx, mut rx) = mpsc::unbounded_channel();
    let plan = demo_plan(agent_id, root.clone(), fixture.url("/archive.zip"));
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                1,
                StoreRequest::InstallConfirm {
                    plan: Box::new(plan),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");

    let cancelled = runtime
        .serve(&backend, &tx, &envelope(2, StoreRequest::InstallCancel))
        .await;
    assert!(
        matches!(
            cancelled,
            Served::Reply(StoreReply::Install(InstallFrame::Cancelling))
        ),
        "a cancel is answered at once, not when the install notices: {cancelled:?}"
    );

    let last = loop {
        let reply = tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("the cancelled install ends inside 30 s")
            .expect("the reply channel is open");
        assert_eq!(reply.seq, 1, "the stream keeps its own address: {reply:?}");
        if !matches!(
            reply.reply,
            StoreReply::Install(InstallFrame::Progress { .. })
        ) {
            break reply.reply;
        }
    };
    assert!(
        matches!(last, StoreReply::Install(InstallFrame::Cancelled)),
        "the task ends its own stream: {last:?}"
    );
    assert!(
        !root.join(INSTALL_ID).join(INSTALL_VERSION).exists(),
        "and a cancelled install leaves the box nothing to resolve"
    );
    let summary = store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.id == agent_id)
        .expect("the registry row is still there");
    assert!(
        summary.on_box.is_none(),
        "and it writes no row: there is nothing to describe"
    );

    runtime.finish_background(Duration::from_secs(5)).await;
}

/// Blueprint P-3: `shutdown` trips the token **before** it aborts, because `abort()` cannot
/// stop the blocking thread an unpack runs on.
///
/// What is observable from here is the half that matters to the next process: after shutdown
/// the runtime holds no install, nothing was promoted, and no frame was ever sent for a
/// request nobody is left to read.
#[tokio::test]
async fn shutdown_aborts_a_running_install_and_leaves_nothing_resolvable() {
    let store = MemStore::demo();
    let agent_id = AgentId::new();
    store
        .upsert_agent(&install_row(agent_id, "demo", true), None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store);
    let fixture = Fixture::start().await;
    fixture.route(
        "/archive.zip",
        Route {
            status: 200,
            delay: Duration::from_secs(30),
            ..Route::default()
        },
    );
    let tmp = tempfile::tempdir().expect("a temporary install root");
    let root = tmp.path().join("agents");
    let mut runtime = installing_runtime(&fixture, &root);

    let (tx, mut rx) = mpsc::unbounded_channel();
    let plan = demo_plan(agent_id, root.clone(), fixture.url("/archive.zip"));
    let served = runtime
        .serve(
            &backend,
            &tx,
            &envelope(
                7,
                StoreRequest::InstallConfirm {
                    plan: Box::new(plan),
                },
            ),
        )
        .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert!(runtime.install_running());

    runtime.shutdown(Duration::ZERO).await;
    assert!(
        !runtime.install_running(),
        "the runtime lets go of the install it just aborted"
    );
    assert!(
        !root.join(INSTALL_ID).exists(),
        "and nothing under the root resolves: {}",
        root.display()
    );

    drop(tx);
    let mut answered = Vec::new();
    while let Some(reply) = rx.recv().await {
        answered.push(reply);
    }
    assert!(
        !answered
            .iter()
            .any(|reply| matches!(reply.reply, StoreReply::Install(InstallFrame::Done(_)))),
        "an aborted install finishes nothing: {answered:?}"
    );
}
