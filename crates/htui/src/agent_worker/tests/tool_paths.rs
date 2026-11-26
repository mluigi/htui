//! The set-tool-paths request (MOD-66).

use super::*;

// -----------------------------------------------------------------------------------------
// MOD-66: SetToolPaths (blueprint §4.5; D7–D9, B1, B4–B6, H-10, H-11)
//
// Every case runs over `fake_env`, whose `PATH` holds neither tool the fixture row declares,
// over a registry whose other rows resolve nowhere (H-7), and the fixture row says
// `handshake: false`: a row that resolves is `ready` and **nothing is spawned**.
// -----------------------------------------------------------------------------------------

/// The fixture row's name.
const PATHS_ROW: &str = "paths-fixture";

/// An `acp` row declaring two tools that resolve nowhere except through a manual path.
fn paths_row(id: AgentId) -> Agent {
    Agent {
        name: PATHS_ROW.to_owned(),
        transport: Transport::Acp,
        launch: json!({
            "command": "${first}",
            "args": ["${second}"],
            "env": {},
            "discovery": {
                "tools": {
                    "first": { "kind": "path", "names": ["htui-no-such-binary-66a"] },
                    "second": { "kind": "path", "names": ["htui-no-such-binary-66b"] }
                },
                "handshake": false
            }
        }),
        settings: json!({}),
        ..fake_row(id)
    }
}

/// The unresolvable demo registry plus [`paths_row`], and a runtime over the fake env.
async fn paths_fixture(tmp: &std::path::Path) -> (MemStore, Backend, AgentRuntime, AgentId) {
    let store = unresolvable_registry().await;
    let agent_id = AgentId::new();
    store
        .upsert_agent(&paths_row(agent_id), None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store.clone());
    let runtime =
        AgentRuntime::new(DriverFactory::new()).with_probe_env(fake_env(tmp), fake_hardware());
    (store, backend, runtime, agent_id)
}

/// Writes a plain file at `path`: a manual path only has to be a file, and nothing runs it.
fn plain_file(path: &std::path::Path) -> String {
    std::fs::write(path, "not a real tool\n").expect("write the file");
    path.to_string_lossy().into_owned()
}

/// Waits for every background task, then the one reply they sent.
async fn one_reply(
    runtime: &mut AgentRuntime,
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
) -> ReplyEnvelope {
    runtime.finish_background(Duration::from_secs(5)).await;
    let mut replies = Vec::new();
    while let Ok(reply) = rx.try_recv() {
        replies.push(reply);
    }
    assert_eq!(replies.len(), 1, "exactly one reply: {replies:?}");
    replies.remove(0)
}

/// The `ToolPaths` outcome of `reply`.
fn tool_paths_outcome(reply: ReplyEnvelope) -> AgentWrite {
    match reply.reply {
        StoreReply::AgentWritten { outcome, .. } => outcome,
        other => panic!("a SetToolPaths that ran answers AgentWritten: {other:?}"),
    }
}

/// `agent_id`'s registry row and this box's `agent_box` for it, as stored now.
async fn summary_of(store: &MemStore, agent_id: AgentId) -> htui_core::model::AgentSummary {
    store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.id == agent_id)
        .expect("the row is listed")
}

/// The stored snapshot of `agent_id` on this box.
async fn stored_snapshot(store: &MemStore, agent_id: AgentId) -> (AgentBox, ProbeSnapshot) {
    let on_box = summary_of(store, agent_id)
        .await
        .on_box
        .expect("an agent_box row was written");
    let snapshot = ProbeSnapshot::from_row(&on_box).expect("the stored probe parses");
    (on_box, snapshot)
}

/// A stored `source: manual` row over `manual`, probed long ago (`demo_at(0, 0)`).
async fn stage_manual_row(store: &MemStore, agent_id: AgentId, manual: BTreeMap<String, String>) {
    let snapshot = ProbeSnapshot {
        transport: Transport::Acp,
        resolved: None,
        tools: BTreeMap::new(),
        handshake: None,
        credential: None,
        status: ProbeStatus::Ready,
        stderr_tail: None,
        source: htui_agent::probe::ProbeSource::Manual,
        manual,
    };
    let row = agent_box_row(
        &paths_row(agent_id),
        ids::BOX,
        &snapshot,
        htui_core::fixtures::demo_at(0, 0),
    );
    store
        .upsert_agent_box(&row)
        .await
        .expect("the stored row lands");
}

/// Takes every staged background task out and aborts it.
fn abort_background(runtime: &mut AgentRuntime) {
    for entry in runtime.background.drain(..) {
        entry.into_task().abort();
    }
}

/// D9's first check: with no writable registry the request is refused before any spawn.
#[tokio::test]
async fn set_tool_paths_offline_refuses_before_spawning_anything() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "paths-test", 1)
        .await
        .expect("mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };
    let mut runtime = AgentRuntime::new(DriverFactory::new())
        .with_probe_env(fake_env(root.path()), fake_hardware());
    let (tx, _rx) = mpsc::unbounded_channel();

    let message = refused(set_paths(&mut runtime, &backend, &tx, 1, AgentId::new(), &[]).await);
    assert!(
        message.contains(htui_store::REGISTRY_ON_SERVER_ONLY),
        "the offline backend's own sentence: {message}"
    );
    assert_eq!(runtime.background_len(), 0, "nothing was spawned");
    cache.close().await;
}

/// D9: a box that is not registered has no `agent_box` primary key to write against.
#[tokio::test]
async fn set_tool_paths_on_an_unregistered_box_is_refused() {
    let tmp = tempfile::tempdir().expect("temp box");
    let backend = Backend::memory(MemStore::new());
    let mut runtime = AgentRuntime::new(DriverFactory::new())
        .with_probe_env(fake_env(tmp.path()), fake_hardware());
    let (tx, _rx) = mpsc::unbounded_channel();

    let message = refused(set_paths(&mut runtime, &backend, &tx, 1, AgentId::new(), &[]).await);
    assert!(message.contains("not registered"), "{message}");
    assert_eq!(runtime.background_len(), 0);
}

/// D9: the row must exist and be enabled in the registry.
#[tokio::test]
async fn set_tool_paths_refuses_an_unknown_agent_and_a_disabled_one() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let (tx, _rx) = mpsc::unbounded_channel();

    let message = refused(set_paths(&mut runtime, &backend, &tx, 1, AgentId::new(), &[]).await);
    assert!(message.contains("not found"), "{message}");
    assert_eq!(runtime.background_len(), 0);

    // An update carries the stored `updated_at` as its token (MOD-23's CAS).
    let mut disabled = summary_of(&store, agent_id).await.agent;
    let token = disabled.updated_at;
    disabled.enabled = false;
    assert!(
        matches!(
            store.upsert_agent(&disabled, Some(token)).await,
            Ok(htui_core::store::CasOutcome::Applied(_))
        ),
        "the row is switched off in the registry"
    );
    let message = refused(set_paths(&mut runtime, &backend, &tx, 2, agent_id, &[]).await);
    assert_eq!(
        message,
        "`paths-fixture` is disabled in the registry; nothing to set a path for"
    );
    assert_eq!(runtime.background_len(), 0);
}

/// D9: every key is a tool the row's `discovery.tools` declares.
#[tokio::test]
async fn set_tool_paths_refuses_a_tool_the_row_does_not_declare() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (_store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let file = plain_file(&tmp.path().join("third-tool"));
    let (tx, _rx) = mpsc::unbounded_channel();

    let message = refused(
        set_paths(
            &mut runtime,
            &backend,
            &tx,
            1,
            agent_id,
            &[("third", &file)],
        )
        .await,
    );
    assert_eq!(message, "`third` is not a tool `paths-fixture` declares");
    assert_eq!(runtime.background_len(), 0);
}

/// D10 on the worker's side (review N4): a row whose launch declares no tool, with no
/// `discovery` or an empty `tools`, is refused with the form's own sentence, even for an
/// empty map, which would otherwise be written.
#[tokio::test]
async fn set_tool_paths_refuses_a_literal_launch_with_the_forms_sentence() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = unresolvable_registry().await;
    let no_discovery = AgentId::new();
    let no_tools = AgentId::new();
    for (id, name, launch) in [
        (
            no_discovery,
            "no-discovery",
            json!({ "command": "/bin/true", "args": [], "env": {} }),
        ),
        (
            no_tools,
            "no-tools",
            json!({
                "command": "/bin/true",
                "args": [],
                "env": {},
                "discovery": { "tools": {}, "handshake": false }
            }),
        ),
    ] {
        store
            .upsert_agent(
                &Agent {
                    name: name.to_owned(),
                    launch,
                    ..paths_row(id)
                },
                None,
            )
            .await
            .expect("the row lands");
    }
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::new(DriverFactory::new())
        .with_probe_env(fake_env(tmp.path()), fake_hardware());
    let (tx, _rx) = mpsc::unbounded_channel();

    for (seq, agent_id) in [(1, no_discovery), (2, no_tools)] {
        let message = refused(set_paths(&mut runtime, &backend, &tx, seq, agent_id, &[]).await);
        assert_eq!(message, "this row's launch is literal; edit its command");
        assert_eq!(runtime.background_len(), 0, "nothing was spawned");
        assert!(summary_of(&store, agent_id).await.on_box.is_none());
    }
}

/// D9, `R-SEC-2` (review L3): a `launch` that does not parse is refused by name, and the
/// sentence carries no serde text, which would quote the document, `env` included.
#[tokio::test]
async fn set_tool_paths_refuses_an_unparsable_launch_without_quoting_it() {
    const SENTINEL: &str = "SECRET-SENTINEL";
    let tmp = tempfile::tempdir().expect("temp box");
    let store = unresolvable_registry().await;
    let agent_id = AgentId::new();
    // `args` as a string: serde's own text quotes the offending value.
    let launch = json!({
        "command": "${first}",
        "args": SENTINEL,
        "env": { "K": SENTINEL },
        "discovery": { "tools": {}, "handshake": false }
    });
    let serde_text = serde_json::from_value::<AgentLaunch>(launch.clone())
        .expect_err("the launch is malformed")
        .to_string();
    assert!(
        serde_text.contains(SENTINEL),
        "the case is only worth having if serde would leak: {serde_text}"
    );
    store
        .upsert_agent(
            &Agent {
                launch,
                ..paths_row(agent_id)
            },
            None,
        )
        .await
        .expect("the row lands");
    let backend = Backend::memory(store);
    let mut runtime = AgentRuntime::new(DriverFactory::new())
        .with_probe_env(fake_env(tmp.path()), fake_hardware());
    let (tx, _rx) = mpsc::unbounded_channel();

    let message = refused(set_paths(&mut runtime, &backend, &tx, 1, agent_id, &[]).await);
    assert_eq!(
        message,
        "`paths-fixture`'s launch does not parse; nothing declares a tool"
    );
    assert!(!message.contains(SENTINEL), "{message}");
    assert_eq!(runtime.background_len(), 0);
}

/// D9: every value is absolute (`parse_tool_path`) and a file on this box (`is_file`), and
/// the refusal names the tool. The shape is checked on the arm; `is_file` is I/O and runs in
/// the task, so a hung mount cannot stall the store loop (review L1). Its refusal is the
/// task's one answer, nothing is written, and the row's claim is free after.
#[tokio::test]
async fn set_tool_paths_refuses_a_relative_path_a_directory_and_a_missing_file_naming_the_tool() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let (tx, mut rx) = mpsc::unbounded_channel();

    let message = refused(
        set_paths(
            &mut runtime,
            &backend,
            &tx,
            1,
            agent_id,
            &[("first", "bin/x")],
        )
        .await,
    );
    assert_eq!(message, "`first`: the path must be absolute");
    assert_eq!(runtime.background_len(), 0, "nothing was spawned");

    let dir = tmp.path().join("a-directory");
    std::fs::create_dir_all(&dir).expect("the directory");
    let dir = dir.to_string_lossy().into_owned();
    let absent = tmp.path().join("absent").to_string_lossy().into_owned();
    for (seq, path) in [(2, &dir), (3, &absent)] {
        let served = set_paths(
            &mut runtime,
            &backend,
            &tx,
            seq,
            agent_id,
            &[("first", path)],
        )
        .await;
        assert!(
            matches!(served, Served::Deferred),
            "`is_file` is the task's check: {served:?}"
        );
        let reply = one_reply(&mut runtime, &mut rx).await;
        assert_eq!(reply.seq, seq);
        match reply.reply {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, SET_TOOL_PATHS);
                assert_eq!(
                    message,
                    format!("`first`: `{path}` is not a file on this box")
                );
            }
            other => panic!("a path that is not a file answers Failed: {other:?}"),
        }
        assert!(
            runtime.reprobe_claims.claim((agent_id, ids::BOX)).is_some(),
            "the refusal released the row's claim"
        );
    }
    assert!(
        summary_of(&store, agent_id).await.on_box.is_none(),
        "a refused map writes nothing"
    );
}

/// D8: a writing background task, a box probe and another tool-paths write each hold the box.
#[tokio::test]
async fn set_tool_paths_is_refused_while_a_writer_holds_the_box() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (_store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let (tx, _rx) = mpsc::unbounded_channel();

    runtime
        .background
        .push(Background::writing(tokio::spawn(std::future::pending())));
    let message = refused(set_paths(&mut runtime, &backend, &tx, 1, agent_id, &[]).await);
    assert!(
        message.ends_with(BOX_WRITE_RUNNING),
        "verb-neutral, not \"install\" (review L4): {message}"
    );
    assert_eq!(runtime.background_len(), 1, "the refusal spawned nothing");
    abort_background(&mut runtime);

    runtime.box_probe = Some(tokio::spawn(std::future::pending()));
    let message = refused(set_paths(&mut runtime, &backend, &tx, 2, agent_id, &[]).await);
    assert!(message.contains(BOX_PROBE_RUNNING), "{message}");
    assert_eq!(runtime.background_len(), 0);
    runtime.box_probe.take().expect("still staged").abort();

    let other = AgentId::new();
    runtime.background.push(Background::writing_tool_paths(
        tokio::spawn(std::future::pending()),
        other,
    ));
    let message = refused(set_paths(&mut runtime, &backend, &tx, 3, agent_id, &[]).await);
    assert!(
        message.contains(&tool_paths_running(other)),
        "B5: its own sentence, not the install one: {message}"
    );
    assert_eq!(runtime.background_len(), 1);
    abort_background(&mut runtime);
}

/// D8: an install writes this row at its end, so a tool-paths write may not run beside it.
#[tokio::test]
async fn set_tool_paths_while_an_install_runs_is_refused() {
    let store = MemStore::demo();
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

    let planning = runtime
        .serve(
            &backend,
            &tx,
            &envelope(1, StoreRequest::InstallPlan { agent_id }),
        )
        .await;
    assert!(matches!(planning, Served::Deferred), "{planning:?}");
    let message = refused(set_paths(&mut runtime, &backend, &tx, 2, agent_id, &[]).await);
    assert!(
        message.contains("an install is already running"),
        "the refusal names what holds the box: {message}"
    );
    assert_eq!(runtime.background_len(), 0, "and it spawned nothing");
    runtime.shutdown(Duration::ZERO).await;
}

/// D8: `claim_is_free` cannot see a D60 re-probe (it runs inside a chat task), so the row's
/// re-probe claim is taken too, and a held one refuses.
#[tokio::test]
async fn set_tool_paths_is_refused_while_a_re_probe_holds_the_row() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (_store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let (tx, _rx) = mpsc::unbounded_channel();

    let _held = runtime
        .reprobe_claims
        .claim((agent_id, ids::BOX))
        .expect("the row is free");
    let message = refused(set_paths(&mut runtime, &backend, &tx, 1, agent_id, &[]).await);
    assert!(
        message.contains(&format!("a re-probe is running for agent {agent_id}")),
        "{message}"
    );
    assert_eq!(runtime.background_len(), 0);
}

/// D8, H-11: `ProbeAgents` writes every row, so it refuses while a tool-paths write runs.
#[tokio::test]
async fn probe_agents_is_refused_while_a_tool_paths_write_runs() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (_store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let (tx, _rx) = mpsc::unbounded_channel();

    runtime.background.push(Background::writing_tool_paths(
        tokio::spawn(std::future::pending()),
        agent_id,
    ));
    match runtime
        .serve(&backend, &tx, &envelope(1, StoreRequest::ProbeAgents))
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_agents");
            assert!(message.contains(&tool_paths_running(agent_id)), "{message}");
        }
        other => panic!("a probe may not run beside a tool-paths write: {other:?}"),
    }
    assert_eq!(runtime.background_len(), 1, "nothing was added");
    abort_background(&mut runtime);
}

/// A row like [`paths_row`] whose one tool, `hold`, is the script `/bin/sh` runs, with
/// `handshake: true`: a `SetToolPaths` over it is in flight until the script exits.
#[cfg(unix)]
fn holding_row(id: AgentId) -> Agent {
    Agent {
        launch: json!({
            "command": "/bin/sh",
            "args": ["${hold}"],
            "env": {},
            "discovery": {
                "tools": {
                    "hold": { "kind": "path", "names": ["htui-no-such-binary-66h"] }
                },
                "handshake": true
            }
        }),
        ..paths_row(id)
    }
}

/// A `SetToolPaths` the real handler accepted over [`holding_row`], still in flight.
#[cfg(unix)]
struct InFlight {
    backend: Backend,
    runtime: AgentRuntime,
    agent_id: AgentId,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    rx: mpsc::UnboundedReceiver<ReplyEnvelope>,
    /// The manual path the write was sent with.
    script: String,
    /// The file whose existence lets the script exit.
    release: std::path::PathBuf,
}

/// Sends `SetToolPaths` (seq 1) over [`holding_row`], whose script marks `started`, never
/// answers `initialize`, and exits once `release` exists. Returns once the script runs, so
/// the task is inside its handshake.
///
/// The script is read by `/bin/sh` rather than executed (the `ETXTBSY` rule of
/// `login_row`'s helper), and it names `/bin/sleep` because `fake_env`'s `PATH` holds nothing.
#[cfg(unix)]
async fn in_flight_tool_paths(tmp: &std::path::Path) -> InFlight {
    let store = unresolvable_registry().await;
    let agent_id = AgentId::new();
    store
        .upsert_agent(&holding_row(agent_id), None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store);
    let mut runtime =
        AgentRuntime::new(DriverFactory::new()).with_probe_env(fake_env(tmp), fake_hardware());
    let started = tmp.join("started");
    let release = tmp.join("release");
    let script = tmp.join("hold.sh");
    std::fs::write(
        &script,
        format!(
            ": > '{}'\nwhile [ ! -e '{}' ]; do /bin/sleep 0.05; done\n",
            started.display(),
            release.display()
        ),
    )
    .expect("write the script");
    let script = script.to_string_lossy().into_owned();
    let (tx, rx) = mpsc::unbounded_channel();

    let served = set_paths(
        &mut runtime,
        &backend,
        &tx,
        1,
        agent_id,
        &[("hold", &script)],
    )
    .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the task never reached its handshake"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    InFlight {
        backend,
        runtime,
        agent_id,
        tx,
        rx,
        script,
        release,
    }
}

#[cfg(unix)]
impl InFlight {
    /// Lets the script exit and returns the write's one answer.
    async fn finish(&mut self) -> ReplyEnvelope {
        std::fs::write(&self.release, "").expect("release the script");
        one_reply(&mut self.runtime, &mut self.rx).await
    }
}

/// H-10 (review M1): the row's re-probe claim is moved into the task, so a staleness re-probe
/// of the row is refused for as long as the write is in flight, and is free once it answered.
#[cfg(unix)]
#[tokio::test]
async fn a_tool_paths_write_holds_the_reprobe_claim_while_in_flight() {
    let tmp = tempfile::tempdir().expect("temp box");
    let mut flight = in_flight_tool_paths(tmp.path()).await;
    let agent_id = flight.agent_id;

    assert!(
        flight
            .runtime
            .reprobe_claims
            .claim((agent_id, ids::BOX))
            .is_none(),
        "a staleness re-probe of this row waits for the write"
    );
    assert!(
        flight
            .runtime
            .reprobe_claims
            .claim((AgentId::new(), ids::BOX))
            .is_some(),
        "another row on this box is not excluded"
    );

    let reply = flight.finish().await;
    assert!(
        matches!(
            tool_paths_outcome(reply),
            AgentWrite::ToolPaths {
                status: ProbeStatus::Failed,
                ..
            }
        ),
        "a handshake the script never answered"
    );
    assert!(
        flight
            .runtime
            .reprobe_claims
            .claim((agent_id, ids::BOX))
            .is_some(),
        "and the claim goes with the task"
    );
}

/// H-11, B5 (review M2): the real handler tags its task `Writes::ToolPaths`, so a
/// `ProbeAgents` and a second `SetToolPaths` beside it are refused with B5's sentence.
#[cfg(unix)]
#[tokio::test]
async fn a_running_tool_paths_write_refuses_a_probe_and_a_second_write_by_name() {
    let tmp = tempfile::tempdir().expect("temp box");
    let mut flight = in_flight_tool_paths(tmp.path()).await;
    let agent_id = flight.agent_id;

    match flight
        .runtime
        .serve(
            &flight.backend,
            &flight.tx,
            &envelope(2, StoreRequest::ProbeAgents),
        )
        .await
    {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_agents");
            assert!(
                message.ends_with(&tool_paths_running(agent_id)),
                "{message}"
            );
        }
        other => panic!("a probe may not run beside a tool-paths write: {other:?}"),
    }
    let script = flight.script.clone();
    let message = refused(
        set_paths(
            &mut flight.runtime,
            &flight.backend,
            &flight.tx,
            3,
            agent_id,
            &[("hold", &script)],
        )
        .await,
    );
    assert!(
        message.ends_with(&tool_paths_running(agent_id)),
        "B5: its own sentence: {message}"
    );
    assert_eq!(flight.runtime.background_len(), 1, "nothing was added");

    let reply = flight.finish().await;
    assert_eq!(reply.seq, 1, "the one answer is the first write's");
}

/// D7, D9: a valid map is probed over, written as a `manual` snapshot carrying the map, and
/// answered once at the request's address. The row's re-probe claim is released after (H-10).
#[tokio::test]
async fn a_valid_map_writes_a_manual_snapshot_and_answers_tool_paths() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let first = plain_file(&tmp.path().join("first-tool"));
    let second = plain_file(&tmp.path().join("second-tool"));
    let map = tool_map(&[("first", &first), ("second", &second)]);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let request = RequestEnvelope {
        seq: 7,
        origin: Origin::Tab(crate::ui::tabs::TabId("settings")),
        request: StoreRequest::SetToolPaths {
            agent_id,
            paths: map.clone(),
        },
    };

    let served = runtime.serve(&backend, &tx, &request).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert_eq!(runtime.writing_background_len(), 1, "a writing task (B4)");

    let reply = one_reply(&mut runtime, &mut rx).await;
    assert_eq!(reply.seq, 7, "the request's own address");
    assert_eq!(reply.origin, request.origin);
    match reply.reply {
        StoreReply::AgentWritten { agents, outcome } => {
            assert_eq!(
                outcome,
                AgentWrite::ToolPaths {
                    id: agent_id,
                    name: PATHS_ROW.to_owned(),
                    status: ProbeStatus::Ready,
                }
            );
            assert!(
                agents
                    .iter()
                    .any(|summary| summary.agent.id == agent_id && summary.on_box.is_some()),
                "the reply carries the registry re-read"
            );
        }
        other => panic!("a SetToolPaths that ran answers AgentWritten: {other:?}"),
    }

    let (on_box, snapshot) = stored_snapshot(&store, agent_id).await;
    assert!(on_box.enabled, "a ready row is enabled");
    assert!(on_box.probed_at.is_some());
    assert_eq!(snapshot.source, htui_agent::probe::ProbeSource::Manual);
    assert_eq!(snapshot.manual, map);
    let resolved = snapshot.resolved.expect("the launch resolved");
    assert_eq!(resolved.command, first);
    assert_eq!(resolved.args, vec![second]);
    assert!(
        runtime.reprobe_claims.claim((agent_id, ids::BOX)).is_some(),
        "the task released the row's re-probe claim"
    );
}

/// Plan amendment 7: a stored manual row plus a report that stays incomplete is **written**
/// (`probe_agent` would have kept it, D51; B1 bypasses that).
#[tokio::test]
async fn a_stored_manual_row_with_an_incomplete_report_is_still_written() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let first = plain_file(&tmp.path().join("first-tool"));
    let second = plain_file(&tmp.path().join("second-tool"));
    stage_manual_row(
        &store,
        agent_id,
        tool_map(&[("first", &first), ("second", &second)]),
    )
    .await;
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = set_paths(
        &mut runtime,
        &backend,
        &tx,
        1,
        agent_id,
        &[("first", &first)],
    )
    .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert_eq!(
        tool_paths_outcome(one_reply(&mut runtime, &mut rx).await),
        AgentWrite::ToolPaths {
            id: agent_id,
            name: PATHS_ROW.to_owned(),
            status: ProbeStatus::Missing,
        }
    );

    let (on_box, snapshot) = stored_snapshot(&store, agent_id).await;
    assert!(
        on_box
            .probed_at
            .is_some_and(|at| at > htui_core::fixtures::demo_at(0, 0)),
        "the row was written, not kept: {:?}",
        on_box.probed_at
    );
    assert_eq!(snapshot.status, ProbeStatus::Missing);
    assert_eq!(snapshot.manual, tool_map(&[("first", &first)]));
    assert_eq!(
        snapshot.source,
        htui_agent::probe::ProbeSource::Manual,
        "`first` was decided by a manual path (D4)"
    );
}

/// D9 / B1: a row with no `agent_box` row yet is written, with no synthesized `existing`.
#[tokio::test]
async fn a_row_with_no_agent_box_row_is_written() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    assert!(
        summary_of(&store, agent_id).await.on_box.is_none(),
        "the fixture starts with no agent_box row"
    );
    let first = plain_file(&tmp.path().join("first-tool"));
    let second = plain_file(&tmp.path().join("second-tool"));
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = set_paths(
        &mut runtime,
        &backend,
        &tx,
        1,
        agent_id,
        &[("first", &first), ("second", &second)],
    )
    .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert_eq!(
        tool_paths_outcome(one_reply(&mut runtime, &mut rx).await),
        AgentWrite::ToolPaths {
            id: agent_id,
            name: PATHS_ROW.to_owned(),
            status: ProbeStatus::Ready,
        }
    );
    let (_on_box, snapshot) = stored_snapshot(&store, agent_id).await;
    assert_eq!(snapshot.status, ProbeStatus::Ready);
}

/// D9: an empty map clears every manual path, and the row is written even when `missing`.
#[tokio::test]
async fn an_empty_map_clears_to_a_probe_snapshot_even_when_missing() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let first = plain_file(&tmp.path().join("first-tool"));
    stage_manual_row(&store, agent_id, tool_map(&[("first", &first)])).await;
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = set_paths(&mut runtime, &backend, &tx, 1, agent_id, &[]).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert_eq!(
        tool_paths_outcome(one_reply(&mut runtime, &mut rx).await),
        AgentWrite::ToolPaths {
            id: agent_id,
            name: PATHS_ROW.to_owned(),
            status: ProbeStatus::Missing,
        }
    );

    let (on_box, snapshot) = stored_snapshot(&store, agent_id).await;
    assert_eq!(snapshot.source, htui_agent::probe::ProbeSource::Probe);
    assert!(
        on_box
            .probe
            .as_ref()
            .expect("a probe document")
            .get("manual")
            .is_none(),
        "an empty map adds no key"
    );
    assert!(
        on_box
            .probed_at
            .is_some_and(|at| at > htui_core::fixtures::demo_at(0, 0)),
        "written, not kept"
    );
}

/// MOD-23 D243: a row switched off on this box stays off whatever the probe says.
#[tokio::test]
async fn a_switched_off_row_stays_off_under_set_tool_paths() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    store
        .set_agent_box_enabled(agent_id, ids::BOX, false)
        .await
        .expect("the switch lands");
    let first = plain_file(&tmp.path().join("first-tool"));
    let second = plain_file(&tmp.path().join("second-tool"));
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = set_paths(
        &mut runtime,
        &backend,
        &tx,
        1,
        agent_id,
        &[("first", &first), ("second", &second)],
    )
    .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert_eq!(
        tool_paths_outcome(one_reply(&mut runtime, &mut rx).await),
        AgentWrite::ToolPaths {
            id: agent_id,
            name: PATHS_ROW.to_owned(),
            status: ProbeStatus::Ready,
        }
    );
    let summary = summary_of(&store, agent_id).await;
    assert!(summary.user_off, "the switch is untouched");
    assert!(
        !summary.on_box.expect("the written row").enabled,
        "the store kept the veto"
    );
}

/// D4: every probe path carries the map, so a `ProbeAgents` after the write keeps it.
#[tokio::test]
async fn a_probe_after_set_tool_paths_keeps_the_map() {
    let tmp = tempfile::tempdir().expect("temp box");
    let (store, backend, mut runtime, agent_id) = paths_fixture(tmp.path()).await;
    let first = plain_file(&tmp.path().join("first-tool"));
    let second = plain_file(&tmp.path().join("second-tool"));
    let map = tool_map(&[("first", &first), ("second", &second)]);
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = set_paths(
        &mut runtime,
        &backend,
        &tx,
        1,
        agent_id,
        &[("first", &first), ("second", &second)],
    )
    .await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    let _ = one_reply(&mut runtime, &mut rx).await;

    let probing = runtime
        .serve(&backend, &tx, &envelope(2, StoreRequest::ProbeAgents))
        .await;
    assert!(matches!(probing, Served::Deferred), "{probing:?}");
    runtime.finish_background(Duration::from_secs(10)).await;

    let (on_box, snapshot) = stored_snapshot(&store, agent_id).await;
    assert_eq!(snapshot.source, htui_agent::probe::ProbeSource::Manual);
    assert_eq!(snapshot.manual, map);
    assert_eq!(snapshot.status, ProbeStatus::Ready);
    assert!(on_box.enabled);
}
