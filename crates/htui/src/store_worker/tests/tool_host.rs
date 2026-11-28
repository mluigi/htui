//! The shared tool host: its shutdown, the seams it forwards and the checks it hands the agent runtime.

use super::*;

/// MOD-11 T6 ADV-2: the run runtime's shutdown does not close the host it shares with the
/// chat runtime. The loop joins the two shutdowns, so with no walk left the run runtime is
/// done while the chats are still inside their cancel window; a chat agent's last tool call
/// (a `note_add` flushed while it winds down) must still find its session and the listener.
#[tokio::test]
async fn the_run_runtime_shutdown_leaves_the_shared_tool_host_open() {
    use htui_orch::tools::ToolHost as _;

    let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
    let chat = host.open(tool_scope()).expect("a chat's lease");
    let (_runtime, mut runs) =
        host_the_runtimes(AgentRuntime::production(), RunRuntime::production(), &host);

    runs.shutdown(std::time::Duration::ZERO).await;

    assert!(
        host.address().is_some(),
        "the listener outlives the run runtime's shutdown"
    );
    assert!(
        host.client(&chat.spec.env[htui_mcp::ENV_TOKEN]).is_ok(),
        "the chat's session outlives the run runtime's shutdown"
    );
    drop(chat);
    host.close();
}

/// MOD-44 M2 P24: the run runtime's view forwards the relay address and the relayed spec to
/// the host it shares, so a run on a target reaches the same listener the chats use.
#[tokio::test]
async fn the_shared_tool_host_forwards_the_relay_seam() {
    use htui_orch::tools::ToolHost as _;

    let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
    let shared = SharedToolHost(Arc::clone(&host));

    let address = shared
        .relay_address()
        .expect("the listener binds")
        .expect("the host has a listener");
    assert_eq!(
        Some(address.as_str()),
        host.address().as_ref().map(htui_mcp::Address::as_str),
        "the shared view bound the host's own listener"
    );

    let lease = shared.open(tool_scope()).expect("a lease");
    let relayed = shared.relayed(&lease.spec, "/opt/htui/bin/htui", "/opt/htui/mcp.sock");
    assert_eq!(
        relayed,
        host.relayed(&lease.spec, "/opt/htui/bin/htui", "/opt/htui/mcp.sock"),
        "the host's own rewrite"
    );
    assert_ne!(relayed, lease.spec, "the forward is not the default body");
    drop(lease);
    host.close();
}

/// MOD-44 P29a: the run runtime's view forwards `open_placed`, so a placed session's
/// `command_run` goes through the shell it was given.
#[tokio::test]
async fn the_shared_tool_host_forwards_open_placed() {
    use htui_orch::tools::ToolHost as _;

    /// A shell that runs nothing and says where it was asked to.
    #[derive(Debug)]
    struct Elsewhere;

    impl htui_orch::verify::CommandShell for Elsewhere {
        fn run<'a>(
            &'a self,
            command: &'a str,
            _: &'a std::path::Path,
            _: std::time::Duration,
            _: std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'a>>,
            sink: &'a (dyn Fn(&[u8]) + Send + Sync),
        ) -> std::pin::Pin<Box<dyn Future<Output = htui_orch::verify::ShellRun> + Send + 'a>>
        {
            Box::pin(async move {
                let said = format!("elsewhere: {command}\n");
                sink(said.as_bytes());
                htui_orch::verify::ShellRun {
                    exit_code: Some(0),
                    output: said,
                    truncated: false,
                    ended: htui_orch::verify::ShellEnd::Exited,
                }
            })
        }

        fn is_dir<'a>(
            &'a self,
            _: &'a std::path::Path,
        ) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            Box::pin(async { true })
        }
    }

    let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
    let shared = SharedToolHost(Arc::clone(&host));
    let scope = htui_orch::tools::ToolScope {
        run_id: ids::RUN_2,
        step_id: ids::STEP_R2_PRD,
        command_queue: true,
        ..tool_scope()
    };
    let lease = shared
        .open_placed(scope, Some(Arc::new(Elsewhere)))
        .expect("a lease");
    let mut client = host
        .client(&lease.spec.env[htui_mcp::ENV_TOKEN])
        .expect("a live session");
    client.initialize().await.expect("initialize");

    let answer = client
        .call(
            "command_run",
            serde_json::json!({"class": "run", "command": "true", "cwd": "only-there"}),
        )
        .await
        .expect("the call");
    assert!(!answer.is_error, "{}", answer.text);
    let answer: Value = serde_json::from_str(&answer.text).expect("JSON");
    assert_eq!(answer["output"], serde_json::json!("elsewhere: true\n"));
    drop(lease);
    host.close();
}

/// MOD-117 M3 D8: the run runtime's view forwards `open_step`, so a run step's shell-less
/// `command_run` sees its components' env, the password masked (the default would drop
/// `env` and open a plain placed session).
#[tokio::test]
async fn shared_tool_host_forwards_open_step() {
    use htui_core::secret::ResolvedSecrets;
    use htui_orch::secrets::{ComponentLayer, RunSecrets};
    use htui_orch::tools::ToolHost as _;

    const URL: &str = "postgres://htui@127.0.0.1:5432/htui";
    const PASSWORD: &str = "sentinel-component-password-t5b";

    let secrets = RunSecrets::none();
    secrets
        .bind_components(
            ids::PROJECT_HTUI,
            ComponentLayer {
                vars: BTreeMap::from([("COMPONENT_URL".to_owned(), URL.to_owned())]),
                secrets: ResolvedSecrets::new(BTreeMap::from([(
                    "DB_PASSWORD".to_owned(),
                    PASSWORD.to_owned(),
                )])),
            },
        )
        .expect("the first bind");
    let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
    let shared = SharedToolHost(Arc::clone(&host));
    let scope = htui_orch::tools::ToolScope {
        run_id: ids::RUN_2,
        step_id: ids::STEP_R2_PRD,
        command_queue: true,
        ..tool_scope()
    };
    let lease = shared
        .open_step(scope, None, secrets.component_env())
        .expect("a lease");
    let mut client = host
        .client(&lease.spec.env[htui_mcp::ENV_TOKEN])
        .expect("a live session");
    client.initialize().await.expect("initialize");

    let answer = client
        .call(
            "command_run",
            serde_json::json!({"class": "build", "command": "printenv COMPONENT_URL DB_PASSWORD"}),
        )
        .await
        .expect("the call");
    assert!(!answer.is_error, "{}", answer.text);
    let answer: Value = serde_json::from_str(&answer.text).expect("JSON");
    assert_eq!(
        answer["output"],
        serde_json::json!(format!("{URL}\n[REDACTED]\n")),
        "{answer}"
    );
    drop(lease);
    host.close();
}

/// MOD-117 M3 D10: `spawn_hosted` builds no component host over a memory backend (`--demo`),
/// as `run_worker::production_for` decides demo, so start and stop are off there and a run
/// with components is refused.
#[test]
fn spawn_hosted_installs_no_host_on_a_memory_backend() {
    assert!(component_host_for(&demo(), None).is_none());
}

/// MOD-11 T6 ADV-2: the loop closes the shared tool host itself once the UI is gone: its
/// listener goes and every session it still served ends.
#[tokio::test]
async fn the_loop_closes_the_shared_tool_host_after_both_runtimes() {
    use htui_orch::tools::ToolHost as _;

    let host = Arc::new(htui_mcp::McpHost::new(demo()).expect("a tool host"));
    let lease = host.open(tool_scope()).expect("a lease");
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, _rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_hosted(
        Started::detached(demo()),
        req_rx,
        rep_tx,
        AgentRuntime::production(),
        Some(Arc::clone(&host)),
        None,
        None,
        None,
    );

    drop(req_tx);
    worker.await.expect("the loop ends");

    assert!(host.address().is_none(), "the listener is gone");
    assert!(
        host.client(&lease.spec.env[htui_mcp::ENV_TOKEN]).is_err(),
        "the session ended with the host"
    );
}

/// MOD-10 M4 D5: the loop hands the provider check to the agent runtime, which answers it,
/// rather than to `try_serve`'s "no agent runtime in this build". A runtime with no source
/// (the `--demo` shape, blueprint A-5) answers its own one sentence.
#[tokio::test]
async fn the_loop_hands_the_provider_check_to_the_agent_runtime() {
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_with(
        Started::detached(demo()),
        req_rx,
        rep_tx,
        AgentRuntime::new(htui_agent::registry::DriverFactory::new()),
    );
    let reply = round_trip(&req_tx, &mut rep_rx, StoreRequest::CheckSecretProvider).await;
    match reply {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, secrets_settings::CHECK_SECRET_PROVIDER);
            assert_eq!(message, secrets_settings::NO_SOURCE_TO_CHECK);
        }
        other => panic!("the runtime answers the check: {other:?}"),
    }
    drop(req_tx);
    let _ = worker.await;
}

/// `try_serve` has no runtime, so the check is refused by name, like every runtime request.
#[tokio::test]
async fn try_serve_refuses_the_provider_check_without_a_runtime() {
    match serve(&demo(), &StoreRequest::CheckSecretProvider).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "check_secret_provider");
            assert_eq!(message, "no agent runtime in this build");
        }
        other => panic!("a check with no runtime is refused, not served: {other:?}"),
    }
}

/// MOD-10 M4 D8: the scope check goes to the agent runtime too. A runtime with no source
/// answers its own sentence under the check's name, before any project is read.
#[tokio::test]
async fn the_loop_hands_the_scope_check_to_the_agent_runtime() {
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_with(
        Started::detached(demo()),
        req_rx,
        rep_tx,
        AgentRuntime::new(htui_agent::registry::DriverFactory::new()),
    );
    let reply = round_trip(
        &req_tx,
        &mut rep_rx,
        StoreRequest::CheckSecretScope {
            project: ids::PROJECT_VULKAN,
        },
    )
    .await;
    match reply {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, secrets_settings::CHECK_SECRET_SCOPE);
            assert_eq!(message, secrets_settings::NO_SOURCE_TO_CHECK);
        }
        other => panic!("the runtime answers the check: {other:?}"),
    }
    drop(req_tx);
    let _ = worker.await;
}

/// `try_serve` has no runtime, so the scope check is refused by name as well.
#[tokio::test]
async fn try_serve_refuses_the_scope_check_without_a_runtime() {
    let request = StoreRequest::CheckSecretScope {
        project: ids::PROJECT_VULKAN,
    };
    match serve(&demo(), &request).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "check_secret_scope");
            assert_eq!(message, "no agent runtime in this build");
        }
        other => panic!("a check with no runtime is refused, not served: {other:?}"),
    }
}

/// A coordinator turn of `htui` on `store` and the scope of its one step: no item, no
/// reach beyond its project, a lease of its own (MOD-136 M3 S11).
async fn coordinator_tool_scope(store: &MemStore) -> htui_orch::tools::ToolScope {
    coordinator_scope_of(store, CoordinatorOwner::Project(ids::PROJECT_HTUI)).await
}

/// A workspace coordinator's turn (the Platform workspace's) and the scope of its one step: the
/// owner `coordinator_relay` is advertised to (MOD-136 M4 S4, S5).
async fn workspace_coordinator_tool_scope(store: &MemStore) -> htui_orch::tools::ToolScope {
    coordinator_scope_of(
        store,
        CoordinatorOwner::Workspace {
            workspace: ids::WORKSPACE_PLATFORM,
            scope_row: ids::PROJECT_SCOPE_PLATFORM,
        },
    )
    .await
}

/// A coordinator turn of `owner` on `store` and the scope of its one step.
async fn coordinator_scope_of(
    store: &MemStore,
    owner: CoordinatorOwner,
) -> htui_orch::tools::ToolScope {
    use htui_core::model::{CoordinatorRunSpec, CoordinatorStart};
    use htui_core::store::WriteStore as _;

    let spec = CoordinatorRunSpec::mint(
        owner,
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    );
    assert_eq!(
        store
            .start_coordinator_run(&spec)
            .await
            .expect("the turn starts"),
        CoordinatorStart::Started
    );
    htui_orch::tools::ToolScope {
        run_id: spec.run_id,
        step_id: spec.step_id,
        project_id: owner.project(),
        workspace_id: owner.workspace(),
        coordinator: Some(owner),
        ..tool_scope()
    }
}

/// One enabled, probed agent and a primary repo on this box, the demo's agents off: an item
/// resolves a graph, which the engine's start checks need (the worker's own test shape).
async fn one_candidate_agent(store: &MemStore) {
    use htui_core::model::{Agent, AgentBox, AgentId, Billing, NewRepo, RepoId, Transport, Vcs};
    use htui_core::store::WriteStore as _;

    for summary in store.agents().await.expect("the agents read") {
        let mut row = summary.agent;
        row.enabled = false;
        htui_core::fixtures::edit_agent(store, &row)
            .await
            .expect("the row is disabled");
    }
    let agent = AgentId::new();
    let at = htui_core::fixtures::demo_at(0, 0);
    store
        .upsert_agent(
            &Agent {
                id: agent,
                name: "scripted".to_owned(),
                transport: Transport::Acp,
                billing: Billing::Subscription,
                models: Vec::new(),
                default_model: Some("sonnet".to_owned()),
                launch: serde_json::json!({ "command": "unused", "args": [] }),
                settings: serde_json::json!({}),
                enabled: true,
                created_at: at,
                updated_at: at,
            },
            None,
        )
        .await
        .expect("the scripted row lands");
    store
        .upsert_agent_box(&AgentBox {
            agent_id: agent,
            box_id: ids::BOX,
            enabled: true,
            version: Some("0.0.0-fake".to_owned()),
            path: None,
            probed_at: Some(at),
            quota: None,
            quota_at: None,
            updated_at: at,
            probe: Some(serde_json::json!({ "status": "ready", "source": "probe" })),
        })
        .await
        .expect("the agent_box row lands");
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "htui".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: Vcs::Git,
        })
        .await
        .expect("the demo project has no repo yet");
}

/// `item_enqueue` of `ANA-2` through a host built `with_starter(late)` over `store`, hosted by
/// `spawn_hosted` with `starter`; the call's answer. The loop is left running until the call
/// is over.
async fn enqueue_through_a_hosted_spawn(
    store: &MemStore,
    late: &Arc<htui_orch::tools::LateStarter>,
    starter: Option<Arc<htui_orch::tools::LateStarter>>,
) -> htui_mcp::protocol::CallResult {
    use htui_orch::tools::ToolHost as _;

    let host = Arc::new(
        htui_mcp::McpHost::new(Backend::memory(store.clone()))
            .expect("a tool host")
            .with_starter(Arc::clone(late) as Arc<dyn htui_orch::tools::RunStarter>),
    );
    let scope = coordinator_tool_scope(store).await;
    let lease = host.open(scope).expect("a lease");
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, _rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_hosted(
        Started::detached(Backend::memory(store.clone())),
        req_rx,
        rep_tx,
        AgentRuntime::production(),
        Some(Arc::clone(&host)),
        None,
        starter,
        None,
    );
    let mut client = host
        .client(&lease.spec.env[htui_mcp::ENV_TOKEN])
        .expect("a live session");
    client.initialize().await.expect("initialize");
    let answer = client
        .call(
            "item_enqueue",
            serde_json::json!({"key": "ANA-2", "reason": "The plan is approved."}),
        )
        .await
        .expect("the call");
    drop(client);
    drop(lease);
    drop(req_tx);
    worker.await.expect("the loop ends");
    answer
}

/// MOD-136 M3 T8 (S9): a hosted spawn given the late starter binds the run runtime's starter, so
/// an `item_enqueue` through the tool host reaches the engine and queues a manual run.
#[tokio::test]
async fn a_hosted_spawn_binds_the_run_starter() {
    let store = MemStore::demo();
    one_candidate_agent(&store).await;
    let late = Arc::new(htui_orch::tools::LateStarter::default());

    let answer = enqueue_through_a_hosted_spawn(&store, &late, Some(Arc::clone(&late))).await;

    assert!(!answer.is_error, "{}", answer.text);
    let answer: Value = serde_json::from_str(&answer.text).expect("JSON");
    assert_eq!(answer["status"], "queued", "{answer}");
    assert_eq!(answer["item"], "ANA-2", "{answer}");
    let run: htui_core::model::RunId =
        serde_json::from_value(answer["run_id"].clone()).expect("a run id");
    let row = ReadStore::run(&store, run)
        .await
        .expect("the read")
        .expect("the run is stored");
    assert_eq!(row.item_id, Some(ids::HTUI_ANA_2));
    assert_eq!(row.mode, htui_core::model::RunMode::Manual);
    assert!(format!("{late:?}").contains("bound"), "{late:?}");
}

/// MOD-136 M3 T8 (S9): with no starter given nothing is bound, and `item_enqueue` answers the
/// late starter's own sentence.
#[tokio::test]
async fn a_hosted_spawn_without_a_starter_leaves_item_enqueue_not_ready() {
    let store = MemStore::demo();
    let late = Arc::new(htui_orch::tools::LateStarter::default());

    let answer = enqueue_through_a_hosted_spawn(&store, &late, None).await;

    assert!(answer.is_error, "{}", answer.text);
    assert!(
        answer.text.contains(htui_orch::tools::STARTER_NOT_READY),
        "{}",
        answer.text
    );
    assert_eq!(format!("{late:?}"), "LateStarter(\"unbound\")");
}

/// `coordinator_relay` of `agy` through a host built `with_relayer(late)` over `store` and hosted by
/// `spawn_hosted` with `relayer`; the call's answer. The loop is left running until the call is over.
async fn relay_through_a_hosted_spawn(
    store: &MemStore,
    late: &Arc<htui_orch::tools::LateRelayer>,
    relayer: Option<Arc<htui_orch::tools::LateRelayer>>,
) -> htui_mcp::protocol::CallResult {
    use htui_orch::tools::ToolHost as _;

    let host = Arc::new(
        htui_mcp::McpHost::new(Backend::memory(store.clone()))
            .expect("a tool host")
            .with_relayer(Arc::clone(late) as Arc<dyn htui_orch::tools::TurnRelayer>),
    );
    let scope = workspace_coordinator_tool_scope(store).await;
    let lease = host.open(scope).expect("a lease");
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, _rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_hosted(
        Started::detached(Backend::memory(store.clone())),
        req_rx,
        rep_tx,
        AgentRuntime::production(),
        Some(Arc::clone(&host)),
        None,
        None,
        relayer,
    );
    let mut client = host
        .client(&lease.spec.env[htui_mcp::ENV_TOKEN])
        .expect("a live session");
    client.initialize().await.expect("initialize");
    let answer = client
        .call(
            "coordinator_relay",
            serde_json::json!({"project": "agy", "message": "The driver should halt on request."}),
        )
        .await
        .expect("the call");
    drop(client);
    drop(lease);
    drop(req_tx);
    worker.await.expect("the loop ends");
    answer
}

/// MOD-136 M4 T8 (S5): a hosted spawn given the late relayer binds the run runtime's relayer, so a
/// `coordinator_relay` through the tool host reaches it: on the memory backend (no coordinator
/// directory) the answer is the runtime's own refusal, not `STARTER_NOT_READY`.
#[tokio::test]
async fn spawn_hosted_with_a_relayer_binds_it() {
    let store = MemStore::demo();
    let late = Arc::new(htui_orch::tools::LateRelayer::default());

    let answer = relay_through_a_hosted_spawn(&store, &late, Some(Arc::clone(&late))).await;

    assert!(answer.is_error, "{}", answer.text);
    assert!(
        answer
            .text
            .contains("this process has no coordinator directory"),
        "{}",
        answer.text
    );
    assert!(
        !answer.text.contains(htui_orch::tools::STARTER_NOT_READY),
        "{}",
        answer.text
    );
    assert_eq!(format!("{late:?}"), "LateRelayer(\"bound\")");
}

/// MOD-136 M4 T8 (S5): with no relayer given nothing is bound, and `coordinator_relay` answers the
/// late relayer's own sentence.
#[tokio::test]
async fn spawn_hosted_without_a_relayer_leaves_it_unbound() {
    let store = MemStore::demo();
    let late = Arc::new(htui_orch::tools::LateRelayer::default());

    let answer = relay_through_a_hosted_spawn(&store, &late, None).await;

    assert!(answer.is_error, "{}", answer.text);
    assert!(
        answer.text.contains(htui_orch::tools::STARTER_NOT_READY),
        "{}",
        answer.text
    );
    assert_eq!(format!("{late:?}"), "LateRelayer(\"unbound\")");
}
