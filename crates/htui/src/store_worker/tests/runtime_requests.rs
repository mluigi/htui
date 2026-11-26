//! Probe and install requests: named and refused without a runtime, answered while one is in flight.

use super::*;

/// The probe is named like every other request, and a build with no runtime says so rather
/// than dropping the reply (MOD-2 D53).
#[tokio::test]
async fn probe_agents_is_named_and_refused_without_a_runtime() {
    assert_eq!(StoreRequest::ProbeAgents.name(), "probe_agents");
    match serve(&demo(), &StoreRequest::ProbeAgents).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "probe_agents");
            assert_eq!(message, "no agent runtime in this build");
        }
        other => panic!("a probe with no runtime is refused, not served: {other:?}"),
    }
}

/// The box probe is named like every other request, and a build with no runtime says so
/// rather than dropping the reply (MOD-7 D11).
#[tokio::test]
async fn probe_box_is_named_and_refused_without_a_runtime() {
    assert_eq!(StoreRequest::ProbeBox.name(), "probe_box");
    match serve(&demo(), &StoreRequest::ProbeBox).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "probe_box");
            assert_eq!(message, "no agent runtime in this build");
        }
        other => panic!("a box probe with no runtime is refused, not served: {other:?}"),
    }
}

/// MOD-44 M3 P39: the target probe is named, and a build with no runtime refuses it.
#[tokio::test]
async fn probe_target_is_named_and_refused_without_a_runtime() {
    let request = StoreRequest::ProbeTarget(htui_core::model::TargetId::new());
    assert_eq!(request.name(), "probe_target");
    match serve(&demo(), &request).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "probe_target");
            assert_eq!(message, "no agent runtime in this build");
        }
        other => panic!("a target probe with no runtime is refused, not served: {other:?}"),
    }
}

/// `R-NF-3` for the box probe: its version children may each take `version_timeout`, and the
/// loop must serve everything else while they run. The fake tool sleeps, so the probe is
/// provably still in flight when `BoxInfo` is answered (H-7: a fake `PATH`, fixed hardware).
#[cfg(unix)]
#[tokio::test]
async fn the_loop_answers_box_info_while_a_box_probe_is_in_flight() {
    use crate::agent_worker::tests::{fake_env, fake_hardware, never_probed, script};

    let tmp = tempfile::tempdir().expect("temp box");
    script(
        tmp.path(),
        "cmake",
        "/bin/sleep 1; echo 'cmake version 3.28.0'",
    );
    let runtime = AgentRuntime::new(htui_agent::registry::DriverFactory::production())
        .with_probe_env(fake_env(tmp.path()), fake_hardware());
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_with(
        Started::detached(Backend::memory(never_probed().await)),
        req_rx,
        rep_tx,
        runtime,
    );

    for (seq, request) in [(1, StoreRequest::ProbeBox), (2, StoreRequest::BoxInfo)] {
        req_tx
            .send(RequestEnvelope {
                seq,
                origin: Origin::App,
                request,
            })
            .expect("the worker is alive");
    }

    let first = rep_rx.recv().await.expect("the worker answers");
    assert_eq!(
        first.seq, 2,
        "the loop is free the instant the box probe is deferred: {:?}",
        first.reply
    );
    assert!(matches!(first.reply, StoreReply::BoxInfo(Some(_))));
    let second = rep_rx.recv().await.expect("the box probe answers itself");
    assert_eq!(second.seq, 1);
    let StoreReply::BoxProbed(report) = &second.reply else {
        panic!("the box probe answers BoxProbed: {:?}", second.reply)
    };
    assert_eq!(report.box_failed, None);
    assert_eq!(
        report.tools, 1,
        "the sleeping tool answered within its timeout"
    );

    drop(req_tx);
    let _ = worker.await;
}

/// MOD-7 D3 over the loop's other bootstrap: a store that connected to a pending schema
/// registers only when `ApplyMigrations` runs, and the loop then writes a minted id back to
/// `box.toml` through `connect::persist_registration`, as `try_connect` does after a connect
/// over an up-to-date schema.
///
/// The planted row is `htui-store`'s `apply_migrations_then_persist_writes_a_minted_id_back`
/// one, with the same early return on a machine with no readable identity.
#[tokio::test]
async fn apply_migrations_writes_a_minted_box_id_back_to_box_toml() {
    if htui_store::identity::machine_fingerprint().await.is_none() {
        return;
    }
    let Some(db) = htui_store::testkit::bare_db().await else {
        return;
    };
    htui_store::MIGRATOR
        .run(&db.pool)
        .await
        .expect("apply the schema under the store");
    db.store.seed_if_empty().await.expect("seed the app_user");
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version, \
                              machine_fingerprint) \
             VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'elsewhere', \
                     'linux', '', 'x86_64', '0.0.0', repeat('a', 64))",
    )
    .bind(db.identity.box_id.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant the other machine's row under the box.toml id");

    let mut started = Started::detached(demo());
    started.connect = Some(connect::ConnectContext {
        config_root: db.config_root.clone(),
        connect_timeout: std::time::Duration::from_secs(5),
        offline: true,
        registered: connect::Registered::default(),
    });
    let events = started.events_tx.clone();
    let (tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let worker = spawn(started, req_rx, rep_tx);
    events
        .send((
            connect::LAUNCH_GENERATION,
            ConnEvent::MigrationsPending(db.store.clone(), 5),
        ))
        .await
        .expect("the worker is listening");
    // The event and the requests race in the loop's `select!`: ask until the store is held.
    loop {
        let StoreReply::StoreState {
            migrations_pending, ..
        } = round_trip(&tx, &mut rep_rx, StoreRequest::StoreState).await
        else {
            panic!("wrong reply variant")
        };
        if migrations_pending == Some(5) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let reply = round_trip(&tx, &mut rep_rx, StoreRequest::ApplyMigrations).await;
    assert!(
        matches!(reply, StoreReply::MigrationsApplied { applied: 5 }),
        "{reply:?}"
    );
    let rewritten = htui_store::identity::load_or_mint(&db.config_root).expect("re-read box.toml");
    assert_ne!(
        rewritten.box_id, db.identity.box_id,
        "box.toml holds the id this machine was minted, not the copied one"
    );

    drop(tx);
    let _ = worker.await;
    db.drop_db().await;
}

/// The three install requests, the two tool install ones (MOD-179 D11), the two target
/// install ones (MOD-131 M4 P58), the latest-version read (MOD-179 M2-D2) and the readiness
/// read (MOD-128 M2 T3) are named like every other, and a build with no runtime says so
/// rather than dropping the reply (MOD-20 D18).
#[tokio::test]
async fn the_install_requests_are_named_and_refused_without_a_runtime() {
    let plan = crate::agent_worker::tests::demo_plan(
        AgentId::new(),
        std::path::PathBuf::from("/nowhere"),
        "http://127.0.0.1:1/archive.zip".to_owned(),
    );
    let target_plan = htui_agent::install::target::TargetInstallPlan {
        target: htui_core::model::TargetId::new(),
        target_name: "devbox".to_owned(),
        place: "devbox".to_owned(),
        home: std::path::PathBuf::from("/home/me"),
        plan: plan.clone(),
    };
    let tool_plan = crate::agent_worker::tests::demo_tool_plan(
        std::path::PathBuf::from("/nowhere"),
        "http://127.0.0.1:1/faketool.zip".to_owned(),
    );
    for (request, name) in [
        (
            StoreRequest::InstallPlan {
                agent_id: AgentId::new(),
            },
            "install_plan",
        ),
        (
            StoreRequest::InstallConfirm {
                plan: Box::new(plan),
            },
            "install_confirm",
        ),
        (StoreRequest::InstallCancel, "install_cancel"),
        (
            StoreRequest::ToolInstallPlan {
                key: "faketool".to_owned(),
            },
            "tool_install_plan",
        ),
        (
            StoreRequest::ToolInstallConfirm {
                plan: Box::new(tool_plan),
            },
            "tool_install_confirm",
        ),
        (
            StoreRequest::TargetInstallPlan {
                target: htui_core::model::TargetId::new(),
                agent_id: AgentId::new(),
            },
            "target_install_plan",
        ),
        (
            StoreRequest::TargetInstallConfirm {
                plan: Box::new(target_plan),
            },
            "target_install_confirm",
        ),
        (
            StoreRequest::ToolVersions { refresh: false },
            "tool_versions",
        ),
        (
            StoreRequest::BundleReadiness { refresh: false },
            "bundle_readiness",
        ),
        (
            StoreRequest::BundleReadiness { refresh: true },
            "bundle_readiness",
        ),
    ] {
        assert_eq!(request.name(), name);
        match serve(&demo(), &request).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, name);
                assert_eq!(message, "no agent runtime in this build");
            }
            other => panic!("an install with no runtime is refused, not served: {other:?}"),
        }
    }
}

/// `R-NF-3`, the whole reason the probe is deferred: a probe waits up to `HANDSHAKE_TIMEOUT`
/// per agent, and the loop must serve everything else while it does.
#[tokio::test]
async fn the_loop_answers_other_requests_while_a_probe_is_in_flight() {
    let store = crate::agent_worker::tests::unresolvable_registry().await;
    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_with(
        Started::detached(Backend::memory(store)),
        req_rx,
        rep_tx,
        AgentRuntime::production(),
    );

    for (seq, request) in [
        (1, StoreRequest::ProbeAgents),
        (2, StoreRequest::Workspaces),
    ] {
        req_tx
            .send(RequestEnvelope {
                seq,
                origin: Origin::App,
                request,
            })
            .expect("the worker is alive");
    }

    let first = rep_rx.recv().await.expect("the worker answers");
    assert_eq!(
        first.seq, 2,
        "the loop is free the instant the probe is deferred: {:?}",
        first.reply
    );
    let second = rep_rx.recv().await.expect("the probe answers itself");
    assert_eq!(second.seq, 1);
    assert!(
        matches!(second.reply, StoreReply::Agents(_)),
        "the probe answers with the registry it wrote: {:?}",
        second.reply
    );

    drop(req_tx);
    let _ = worker.await;
}

/// `R-NF-3` for the install, and the pin blueprint H-9 exists for: an install streams an
/// archive for minutes, and the loop must serve everything else while it does.
///
/// The fixture accepts the connection and answers nothing, so the download is provably still
/// in flight while the assertions run. What the arm did before deferring is the whole subject:
/// a `box_info()` and an `agents()`, exactly what a probe already awaits there — no client
/// built, no socket opened, no registry read.
#[tokio::test]
async fn the_loop_answers_other_requests_while_an_install_is_in_flight() {
    // A listener that accepts and never replies. Held for the life of the test, so the
    // connection stays open rather than being refused, which is what makes the install stall
    // rather than fail.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("an ephemeral loopback port");
    let addr = listener.local_addr().expect("the bound address");
    let silent = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });

    let store = MemStore::demo();
    let agent_id = AgentId::new();
    let agent = crate::agent_worker::tests::install_row(agent_id, "demo", true);
    WriteStore::upsert_agent(&store, &agent, None)
        .await
        .expect("the row lands");
    let tmp = tempfile::tempdir().expect("a temporary install root");
    let root = tmp.path().join("agents");
    let plan = crate::agent_worker::tests::demo_plan(
        agent_id,
        root.clone(),
        format!("http://{addr}/archive.zip"),
    );

    let (req_tx, req_rx) = mpsc::unbounded_channel();
    let (rep_tx, mut rep_rx) = mpsc::unbounded_channel();
    let worker = spawn_with(
        Started::detached(Backend::memory(store)),
        req_rx,
        rep_tx,
        AgentRuntime::production().with_installer(htui_agent::InstallConfig::new(
            format!("http://{addr}"),
            Some(root),
        )),
    );

    for (seq, request) in [
        (
            1,
            StoreRequest::InstallConfirm {
                plan: Box::new(plan),
            },
        ),
        (2, StoreRequest::Workspaces),
    ] {
        req_tx
            .send(RequestEnvelope {
                seq,
                origin: Origin::App,
                request,
            })
            .expect("the worker is alive");
    }

    let first = rep_rx.recv().await.expect("the worker answers");
    assert_eq!(
        first.seq, 2,
        "the loop is free the instant the install is deferred: {:?}",
        first.reply
    );
    assert!(
        matches!(first.reply, StoreReply::Workspaces(_)),
        "and it is a real answer, not a refusal: {:?}",
        first.reply
    );

    drop(req_tx);
    let _ = worker.await;
    silent.abort();
}
