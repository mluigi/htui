//! An agent install onto a target: the order of its refusals and what a running one holds off.

use super::*;
use htui_agent::install::target::{TargetInstallPlan, target_install_kind_refused};
use htui_core::model::{
    NewRemoteBox, NewTarget, OsFamily, Target, TargetId, TargetKind, target_not_bound,
};
use htui_core::seed::LOCAL_TARGET_ID;
use htui_core::store::traits::target_retired;

/// Which of the two requests a case serves.
#[derive(Debug, Clone, Copy)]
enum Ask {
    Plan,
    Confirm,
}

impl Ask {
    fn name(self) -> &'static str {
        match self {
            Self::Plan => "target_install_plan",
            Self::Confirm => "target_install_confirm",
        }
    }

    fn request(self, target: TargetId, agent_id: AgentId) -> StoreRequest {
        match self {
            Self::Plan => StoreRequest::TargetInstallPlan { target, agent_id },
            Self::Confirm => StoreRequest::TargetInstallConfirm {
                plan: Box::new(target_plan(target, agent_id)),
            },
        }
    }
}

/// A plan for `agent_id` on `target`, as a pre-flight would have answered it.
fn target_plan(target: TargetId, agent_id: AgentId) -> TargetInstallPlan {
    TargetInstallPlan {
        target,
        target_name: "devbox".to_owned(),
        place: "devbox".to_owned(),
        home: std::path::PathBuf::from("/home/me"),
        plan: demo_plan(
            agent_id,
            std::path::PathBuf::from("/home/me/.local/share/htui/agents"),
            "http://127.0.0.1:1/archive.zip".to_owned(),
        ),
    }
}

/// A runtime with an installer whose registry is a closed port: nothing it could reach.
fn installing() -> AgentRuntime {
    AgentRuntime::new(DriverFactory::new()).with_installer(InstallConfig::new(
        "http://127.0.0.1:1".to_owned(),
        Some(std::path::PathBuf::from("/nonexistent/htui-agents")),
    ))
}

/// A target of `kind` named `name`, unbound.
async fn target(store: &MemStore, kind: TargetKind, name: &str) -> Target {
    let locator = match kind {
        TargetKind::Docker => json!({ "image": "img:1" }),
        TargetKind::SshDocker => json!({ "host": "devbox", "image": "img:1" }),
        TargetKind::Enrolled => json!({}),
        _ => json!({ "host": "devbox" }),
    };
    store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: name.to_owned(),
            kind,
            locator,
        })
        .await
        .expect("a target")
}

/// An ssh target bound by this box to a new remote box.
async fn bound_ssh(store: &MemStore, name: &str) -> Target {
    let target = target(store, TargetKind::Ssh, name).await;
    store
        .bind_remote_box(NewRemoteBox {
            id: BoxId::new(),
            owner: ids::BOX,
            hostname: format!("{name}.example"),
            os_family: OsFamily::Linux,
            target: target.id,
        })
        .await
        .expect("bound")
        .target
}

/// The demo store with an installable row and one that declares no source.
async fn store() -> (MemStore, AgentId, AgentId) {
    let store = MemStore::demo();
    let (installable, sourceless) = (AgentId::new(), AgentId::new());
    for row in [
        install_row(installable, "demo", true),
        install_row(sourceless, "plain", false),
    ] {
        store.upsert_agent(&row, None).await.expect("the row lands");
    }
    (store, installable, sourceless)
}

/// A held claim of `subject`, its task parked.
fn hold(runtime: &mut AgentRuntime, subject: InstallSubject) -> CancellationToken {
    let cancel = CancellationToken::new();
    runtime.install = Some(LiveInstall {
        subject,
        phase: LivePhase::Installing,
        cancel: cancel.clone(),
        task: tokio::spawn(std::future::pending()),
    });
    cancel
}

/// Ends a held claim.
fn release(runtime: &mut AgentRuntime) {
    if let Some(live) = runtime.install.take() {
        live.task.abort();
    }
}

/// The sentence `ask` is refused with inline, nothing spawned and the claim untouched.
async fn refusal(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    ask: Ask,
    target: TargetId,
    agent_id: AgentId,
) -> String {
    let held = runtime.install.is_some();
    let probing = runtime.target_probe_running();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(backend, &tx, &envelope(1, ask.request(target, agent_id)))
        .await;
    let message = match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, ask.name());
            message
        }
        other => panic!("{ask:?} is refused inline: {other:?}"),
    };
    assert_eq!(runtime.install.is_some(), held, "the claim is untouched");
    assert_eq!(runtime.target_probe_running(), probing);
    assert_eq!(runtime.background_len(), 0, "nothing was spawned");
    assert!(rx.try_recv().is_err(), "and nothing streamed");
    message
}

/// P58: every refusal is on the arm, before anything is spawned, in this order: no
/// installer, offline, unregistered, the claim, a target probe, a retired target, a kind
/// other than ssh and ssh_docker, an unbound target, and (the plan) a row with no source.
/// Each state below also breaks every later check, so a check out of order shows.
#[tokio::test]
async fn the_refusals_come_in_order_before_anything_spawns() {
    for ask in [Ask::Plan, Ask::Confirm] {
        let (store, installable, sourceless) = store().await;
        let retired = target(&store, TargetKind::Docker, "gone").await;
        store
            .retire_target(retired.id, retired.updated_at)
            .await
            .expect("retired");
        let backend = Backend::memory(store.clone());
        let row = match ask {
            Ask::Plan => sourceless,
            Ask::Confirm => AgentId::new(),
        };

        // No installer, offline.
        let root = tempfile::tempdir().expect("a config root");
        let cache = htui_store::CacheStore::open(root.path(), "target-install", 1)
            .await
            .expect("a fresh mirror");
        let offline = Backend::Offline {
            cache: cache.clone(),
            since: None,
        };
        let mut bare = AgentRuntime::new(DriverFactory::new());
        let message = refusal(&mut bare, &offline, ask, retired.id, row).await;
        assert!(
            message.ends_with("this runtime has no installer"),
            "{message}"
        );
        let mut runtime = installing();
        let message = refusal(&mut runtime, &offline, ask, retired.id, row).await;
        assert!(
            message.contains(htui_store::REGISTRY_ON_SERVER_ONLY),
            "{message}"
        );
        cache.close().await;

        // Unregistered, with the claim held.
        hold(&mut runtime, InstallSubject::Agent(installable));
        runtime.target_probe = Some(tokio::spawn(std::future::pending()));
        let unregistered = Backend::memory(MemStore::new());
        let message = refusal(&mut runtime, &unregistered, ask, retired.id, row).await;
        assert!(message.contains("not registered"), "{message}");

        // The claim, by an agent install and by a tool install.
        let message = refusal(&mut runtime, &backend, ask, retired.id, row).await;
        assert!(
            message.ends_with(&format!(
                "an install is already running for agent {installable}"
            )),
            "{message}"
        );
        release(&mut runtime);
        hold(&mut runtime, InstallSubject::Tool("faketool".to_owned()));
        let message = refusal(&mut runtime, &backend, ask, retired.id, row).await;
        assert!(
            message.ends_with("an install is already running for tool `faketool`"),
            "{message}"
        );
        release(&mut runtime);

        // A target probe.
        let message = refusal(&mut runtime, &backend, ask, retired.id, row).await;
        assert!(message.contains(TARGET_PROBE_RUNNING), "{message}");
        runtime.target_probe.take().expect("still held").abort();

        // Retired.
        let message = refusal(&mut runtime, &backend, ask, retired.id, row).await;
        assert!(message.contains(&target_retired("gone")), "{message}");

        // The kinds an in-app install does not reach.
        let docker = target(&store, TargetKind::Docker, "dock").await;
        let enrolled = target(&store, TargetKind::Enrolled, "enrolled").await;
        let local = store
            .target(LOCAL_TARGET_ID)
            .await
            .expect("the local target");
        for refused in [&docker, &enrolled, &local] {
            let message = refusal(&mut runtime, &backend, ask, refused.id, row).await;
            assert!(
                message.contains(&target_install_kind_refused(&refused.name, refused.kind)),
                "{:?}: {message}",
                refused.kind
            );
        }

        // Unbound.
        for kind in [TargetKind::Ssh, TargetKind::SshDocker] {
            let unbound = target(&store, kind, &format!("free-{}", kind.as_str())).await;
            let message = refusal(&mut runtime, &backend, ask, unbound.id, row).await;
            assert!(
                message.contains(&target_not_bound(&unbound.name)),
                "{message}"
            );
        }

        // The row: no source for the plan, an unknown one for the confirm.
        let bound = bound_ssh(&store, "devbox").await;
        let message = refusal(&mut runtime, &backend, ask, bound.id, row).await;
        match ask {
            Ask::Plan => assert!(
                message.ends_with(
                    &PlanError::NoSource {
                        agent: "plain".to_owned()
                    }
                    .to_string()
                ),
                "{message}"
            ),
            Ask::Confirm => assert!(message.contains(&row.to_string()), "{message}"),
        }
    }
}

/// P58, P62: while a target install holds the claim a target probe is refused with
/// [`TARGET_INSTALL_RUNNING`], and an agent install, a tool install and a second target
/// install with the claim's sentence naming `agent … on target …`.
#[tokio::test]
async fn a_running_target_install_refuses_a_probe_and_every_other_install() {
    let (store, installable, _) = store().await;
    let bound = bound_ssh(&store, "devbox").await;
    let backend = Backend::memory(store);
    let mut runtime = installing();
    hold(
        &mut runtime,
        InstallSubject::Target {
            target: bound.id,
            agent: installable,
        },
    );
    let holder = format!(
        "an install is already running for agent {installable} on target {}",
        bound.id
    );
    let (tx, _rx) = mpsc::unbounded_channel();
    for (request, name, sentence) in [
        (
            StoreRequest::ProbeTarget(bound.id),
            PROBE_TARGET,
            TARGET_INSTALL_RUNNING.to_owned(),
        ),
        (
            StoreRequest::InstallPlan {
                agent_id: installable,
            },
            "install_plan",
            holder.clone(),
        ),
        (
            StoreRequest::ToolInstallPlan {
                key: "faketool".to_owned(),
            },
            "tool_install_plan",
            holder.clone(),
        ),
        (
            StoreRequest::TargetInstallPlan {
                target: bound.id,
                agent_id: installable,
            },
            "target_install_plan",
            holder.clone(),
        ),
    ] {
        match runtime.serve(&backend, &tx, &envelope(1, request)).await {
            Served::Reply(StoreReply::Failed { request, message }) => {
                assert_eq!(request, name);
                assert!(message.ends_with(&sentence), "{name}: {message}");
            }
            other => panic!("{name} is refused inline: {other:?}"),
        }
        assert!(!runtime.target_probe_running(), "no probe was started");
    }
    release(&mut runtime);
}

/// The one cancel: `InstallCancel` trips a target install's token, answered at once.
#[tokio::test]
async fn install_cancel_trips_a_target_install() {
    let backend = Backend::memory(MemStore::demo());
    let mut runtime = installing();
    let cancel = hold(
        &mut runtime,
        InstallSubject::Target {
            target: TargetId::new(),
            agent: AgentId::new(),
        },
    );
    let (tx, _rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(&backend, &tx, &envelope(1, StoreRequest::InstallCancel))
        .await;
    assert!(
        matches!(
            served,
            Served::Reply(StoreReply::Install(InstallFrame::Cancelling))
        ),
        "{served:?}"
    );
    assert!(cancel.is_cancelled());
    release(&mut runtime);
}

#[test]
fn the_subject_names_the_agent_and_the_target() {
    let (agent, target) = (AgentId::new(), TargetId::new());
    assert_eq!(
        InstallSubject::Target { target, agent }.to_string(),
        format!("agent {agent} on target {target}")
    );
}
