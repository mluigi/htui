//! The component catalogue update and the component host requests (MOD-117 M1 T4, M3 T5b).

use super::*;

// -----------------------------------------------------------------------------------------
// MOD-117 M1 T4: the component catalogue update (plan D12)
// -----------------------------------------------------------------------------------------

/// A runtime whose catalogue tag reads go to `base` for every registry API host the bundled
/// file's images name (read from the file, so a new registry there stays offline here), and
/// whose published file is never fetched (the demo store sets no URL).
fn catalogue_runtime(base: &str) -> AgentRuntime {
    let registry_hosts = htui_core::model::component_kind::bundled()
        .kinds
        .iter()
        .flat_map(|(_, spec)| spec.containers.iter())
        .map(|container| {
            let image = htui_core::model::ImageRef::parse(&container.image)
                .expect("a bundled image parses");
            (image.api_host, base.to_owned())
        })
        .collect();
    AgentRuntime::new(DriverFactory::new()).with_installer(InstallConfig {
        registry_hosts,
        ..InstallConfig::new(base.to_owned(), None)
    })
}

/// Serves an `UpdateComponentCatalogue` at `seq`.
async fn catalogue_update_at(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    seq: Seq,
) -> Served {
    runtime
        .serve(
            backend,
            tx,
            &envelope(seq, StoreRequest::UpdateComponentCatalogue),
        )
        .await
}

/// D12: one update at a time. The first stalls on a registry that accepts and never answers;
/// the second is refused at once, by name, and spawns nothing.
#[tokio::test]
async fn a_second_update_while_one_runs_is_refused() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("an ephemeral loopback port");
    let base = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    let silent = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let backend = Backend::memory(MemStore::demo());
    let mut runtime = catalogue_runtime(&base);
    let (tx, mut rx) = mpsc::unbounded_channel();

    let first = catalogue_update_at(&mut runtime, &backend, &tx, 1).await;
    assert!(
        matches!(first, Served::Deferred),
        "an update answers from its own task: {first:?}"
    );
    let running = runtime.background_len();

    match catalogue_update_at(&mut runtime, &backend, &tx, 2).await {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "update_component_catalogue");
            assert_eq!(message, CATALOGUE_UPDATE_RUNNING);
        }
        other => panic!("a second update is refused: {other:?}"),
    }
    assert_eq!(
        runtime.background_len(),
        running,
        "nothing more was spawned"
    );
    assert!(rx.try_recv().is_err(), "the first is still reading");

    runtime.shutdown(Duration::from_millis(0)).await;
    silent.abort();
}

/// D12: an update answers its own request exactly once, with the report; the tag reads that
/// failed (nothing listens at the registry) are in it, not a failed request. The flag is down
/// by the time the answer arrives, so the next update is accepted.
#[tokio::test]
async fn the_update_answers_once() {
    let backend = Backend::memory(MemStore::demo());
    let mut runtime = catalogue_runtime("http://127.0.0.1:1");
    let (tx, mut rx) = mpsc::unbounded_channel();

    let served = catalogue_update_at(&mut runtime, &backend, &tx, 1).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    let reply = next_reply(&mut rx, Duration::from_secs(30)).await;
    assert_eq!(reply.seq, 1, "the update answers its own request");
    match reply.reply {
        StoreReply::ComponentCatalogueUpdated(report) => assert!(
            !report.tag_failures.is_empty(),
            "an unreachable registry is a tag failure: {report:?}"
        ),
        other => panic!("an update answers with its report: {other:?}"),
    }

    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(rx.try_recv().is_err(), "an update answers exactly once");

    let again = catalogue_update_at(&mut runtime, &backend, &tx, 2).await;
    assert!(
        matches!(again, Served::Deferred),
        "the next update is accepted: {again:?}"
    );
    assert_eq!(next_reply(&mut rx, Duration::from_secs(30)).await.seq, 2);
}

/// D12: a runtime with no installer refuses the update, as it refuses `ToolVersions`.
#[tokio::test]
async fn the_update_without_an_installer_is_refused() {
    let backend = Backend::memory(MemStore::demo());
    let mut runtime = AgentRuntime::new(DriverFactory::new());
    let (tx, _rx) = mpsc::unbounded_channel();

    match catalogue_update_at(&mut runtime, &backend, &tx, 1).await {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "update_component_catalogue");
            assert!(message.contains("no installer"), "{message}");
        }
        other => panic!("no installer refuses the update: {other:?}"),
    }
    assert_eq!(runtime.background_len(), 0);
}

// -----------------------------------------------------------------------------------------
// MOD-117 M3 T5b: the runtime-served component requests (plan D10)
// -----------------------------------------------------------------------------------------

/// A component host over `compose`, a memory vault and `home`, with no Infisical.
fn component_host(
    compose: &Arc<htui_orch::fake::FakeCompose>,
    vault: &Arc<crate::component_host::MemoryVault>,
    home: &std::path::Path,
) -> Arc<ComponentHost> {
    Arc::new(ComponentHost::new(
        Arc::clone(compose) as Arc<dyn htui_orch::components::ComposeCli>,
        Arc::clone(vault) as Arc<dyn crate::component_host::PasswordVault>,
        None,
        Some(home.to_path_buf()),
    ))
}

/// The five requests of `component_host::REQUEST_NAMES`, in that order.
fn component_requests() -> [StoreRequest; 5] {
    use crate::component_host::{ComponentSync, Retire};
    let component = htui_core::model::ComponentId::new();
    [
        StoreRequest::ComponentStatus(ids::WORKSPACE_PLATFORM),
        StoreRequest::StartComponent {
            component,
            project: None,
        },
        StoreRequest::StopComponent {
            component,
            project: None,
        },
        StoreRequest::RetireComponents(Retire::Component {
            workspace: ids::WORKSPACE_PLATFORM,
            component,
        }),
        StoreRequest::SyncComponentSecrets(ComponentSync::Workspace(ids::WORKSPACE_PLATFORM)),
    ]
}

/// D10: every component request is served from a task of its own (docker and Infisical never
/// block the store loop) and answers its own request once: the status read, the start and
/// stop of a component the store does not hold (refused by the store, by name), the retire
/// and the sync.
#[tokio::test]
async fn component_requests_are_deferred_off_the_loop() {
    let home = tempfile::tempdir().expect("a throwaway home");
    let compose = Arc::new(htui_orch::fake::FakeCompose::new());
    let vault = Arc::new(crate::component_host::MemoryVault::default());
    let backend = Backend::memory(MemStore::demo());
    let mut runtime = AgentRuntime::new(DriverFactory::new()).with_components(component_host(
        &compose,
        &vault,
        home.path(),
    ));
    let (tx, mut rx) = mpsc::unbounded_channel();

    let requests = component_requests();
    assert_eq!(
        requests.iter().map(StoreRequest::name).collect::<Vec<_>>(),
        crate::component_host::REQUEST_NAMES
    );
    for (seq, request) in (1..).zip(requests) {
        let name = request.name();
        let served = runtime.serve(&backend, &tx, &envelope(seq, request)).await;
        assert!(
            matches!(served, Served::Deferred),
            "{name} answers from its own task: {served:?}"
        );
        let reply = next_reply(&mut rx, Duration::from_secs(30)).await;
        assert_eq!(reply.seq, seq, "{name} answers its own request");
        match (name, reply.reply) {
            ("component_status", StoreReply::ComponentStatus(read)) => {
                assert_eq!(read.workspace, ids::WORKSPACE_PLATFORM);
            }
            ("start_component" | "stop_component", StoreReply::Failed { request, message }) => {
                assert_eq!(request, name);
                assert!(message.contains("not found"), "{name}: {message}");
            }
            ("retire_components", StoreReply::ComponentsRetired(report)) => {
                assert!(report.removed.is_empty(), "{report:?}");
            }
            ("sync_component_secrets", StoreReply::ComponentSecretsSynced(report)) => {
                assert!(!report.failed, "{report:?}");
            }
            (_, other) => panic!("{name} answered {other:?}"),
        }
    }
    runtime.finish_background(Duration::from_secs(5)).await;
    assert!(rx.try_recv().is_err(), "each answers exactly once");
}

/// D10: offline, status, start, stop and the sync answer `Unreachable` with
/// `components_need_database` before any docker or keyring call, and spawn nothing (mirrors
/// `components`' `offline_every_request_is_unreachable_before_any_disk_step`).
#[tokio::test]
async fn offline_start_is_unreachable_before_docker() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "components-host-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline { cache, since: None };
    let home = tempfile::tempdir().expect("a throwaway home");
    let compose = Arc::new(htui_orch::fake::FakeCompose::new());
    let vault = Arc::new(crate::component_host::MemoryVault::default());
    let mut runtime = AgentRuntime::new(DriverFactory::new()).with_components(component_host(
        &compose,
        &vault,
        home.path(),
    ));
    let (tx, _rx) = mpsc::unbounded_channel();

    for (seq, request) in (1..).zip(component_requests()) {
        let name = request.name();
        if name == "retire_components" {
            continue;
        }
        match runtime.serve(&backend, &tx, &envelope(seq, request)).await {
            Served::Reply(StoreReply::Failed { request, message }) => {
                assert_eq!(request, name);
                assert_eq!(
                    message,
                    StoreError::Unreachable(htui_orch::components::components_need_database())
                        .to_string(),
                    "{name}"
                );
            }
            other => panic!("{name} answered {other:?}"),
        }
    }
    assert_eq!(runtime.background_len(), 0, "nothing was spawned");
    assert!(compose.calls().is_empty(), "no docker call");
    assert!(vault.held().is_empty(), "no keyring call");
}

/// D10, D12: a retire finds containers by label and needs no database, so it is served
/// offline too, through docker.
#[tokio::test]
async fn retire_is_served_offline() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "components-retire-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline { cache, since: None };
    let home = tempfile::tempdir().expect("a throwaway home");
    let compose = Arc::new(htui_orch::fake::FakeCompose::new());
    let vault = Arc::new(crate::component_host::MemoryVault::default());
    let mut runtime = AgentRuntime::new(DriverFactory::new()).with_components(component_host(
        &compose,
        &vault,
        home.path(),
    ));
    let (tx, mut rx) = mpsc::unbounded_channel();

    let request = StoreRequest::RetireComponents(crate::component_host::Retire::Workspace(
        ids::WORKSPACE_PLATFORM,
    ));
    let served = runtime.serve(&backend, &tx, &envelope(7, request)).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    let reply = next_reply(&mut rx, Duration::from_secs(30)).await;
    assert_eq!(reply.seq, 7);
    match reply.reply {
        StoreReply::ComponentsRetired(report) => {
            assert_eq!(report.told, "no container to remove", "{report:?}");
        }
        other => panic!("a retire answers with its report: {other:?}"),
    }
    assert!(!compose.calls().is_empty(), "docker was asked by label");
    runtime.finish_background(Duration::from_secs(5)).await;
}

/// D10: a runtime with no component host (`--demo`) answers every component request with
/// "start and stop are off under --demo", spawning nothing.
#[tokio::test]
async fn a_runtime_without_a_host_says_start_and_stop_are_off() {
    let backend = Backend::memory(MemStore::demo());
    let mut runtime = AgentRuntime::new(DriverFactory::new());
    let (tx, _rx) = mpsc::unbounded_channel();

    for (seq, request) in (1..).zip(component_requests()) {
        let name = request.name();
        match runtime.serve(&backend, &tx, &envelope(seq, request)).await {
            Served::Reply(StoreReply::Failed { request, message }) => {
                assert_eq!(request, name);
                assert_eq!(message, COMPONENTS_OFF, "{name}");
            }
            other => panic!("{name} answered {other:?}"),
        }
    }
    assert_eq!(COMPONENTS_OFF, "start and stop are off under --demo");
    assert_eq!(runtime.background_len(), 0, "nothing was spawned");
}
