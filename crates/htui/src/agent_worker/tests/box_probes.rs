//! The box probes (MOD-7): swap, probe_box, the registration probe and the stored spec.

use super::*;

/// The two seeded tools every probing case finds: `cargo` (the `rust` tag) and `git`.
#[cfg(unix)]
fn standard_tools(tmp: &std::path::Path) {
    script(tmp, "git", "echo 'git version 2.43.0'");
    script(tmp, "cargo", "echo 'cargo 1.80.0 (376290515 2024-07-16)'");
}

/// The seed's digest.
#[cfg(unix)]
fn seed_digest() -> String {
    box_probe::spec::digest(box_probe::spec::seed())
}

/// A probe recorded as `record` shows it, to plant in another store.
#[cfg(unix)]
fn as_probe(record: &htui_core::model::BoxRecord) -> htui_core::model::BoxProbe {
    htui_core::model::BoxProbe {
        box_id: record.row.id,
        os_version: record.row.os_version.clone(),
        cpu: record.row.cpu.clone(),
        ram_mb: record.row.ram_mb,
        gpu_present: record.row.gpu_present,
        gpu_vendor: record.row.gpu_vendor.clone(),
        tools: record
            .tools
            .iter()
            .map(|tool| htui_core::model::ProbedTool {
                name: tool.name.clone(),
                version: tool.version.clone(),
                path: tool.path.clone(),
            })
            .collect(),
        probed_tags: record.row.probed_tags.clone(),
        htui_version: record.row.htui_version.clone(),
        spec_digest: record
            .probe_spec_digest
            .clone()
            .expect("the record was probed"),
        probed_at: record.row.last_probed_at.expect("the record was probed"),
    }
}

/// A stored overlay adding `terraform`, whose script `tool_scripts` writes.
#[cfg(unix)]
fn terraform_spec() -> Value {
    json!({
        "tools": {
            "terraform": {
                "kind": "path",
                "names": ["terraform"],
                "version": { "args": ["version"], "pattern": "^Terraform v(\\S+)" }
            }
        }
    })
}

/// Plan D11: the first `Online` swap probes a box that was never probed, then its agents.
#[cfg(unix)]
#[tokio::test]
async fn an_online_swap_probes_a_box_that_was_never_probed() {
    let tmp = tempfile::tempdir().expect("temp box");
    standard_tools(tmp.path());
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    swap(&mut runtime, &backend, &tx).await;

    let record = this_box_record(&store).await;
    assert_eq!(record.row.os_version, "Test OS 1");
    assert_eq!(record.row.cpu, "Test CPU");
    assert_eq!(record.row.ram_mb, Some(2048));
    assert!(record.row.gpu_present);
    assert_eq!(record.row.gpu_vendor.as_deref(), Some("amd"));
    assert_eq!(record.row.htui_version, htui_store::HTUI_VERSION);
    assert!(record.row.last_probed_at.is_some());
    assert_eq!(record.probe_spec_digest, Some(seed_digest()));
    let tools: Vec<(&str, &str)> = record
        .tools
        .iter()
        .map(|tool| (tool.name.as_str(), tool.version.as_str()))
        .collect();
    assert_eq!(tools, [("cargo", "1.80.0"), ("git", "2.43.0")]);
    assert_eq!(record.row.probed_tags, ["gpu", "rust"]);

    let agents = store.agents().await.expect("the memory store never fails");
    assert!(agents.iter().any(|summary| summary.agent.enabled));
    for summary in agents.iter().filter(|summary| summary.agent.enabled) {
        let status = summary
            .on_box
            .as_ref()
            .and_then(ProbeSnapshot::from_row)
            .map(|snapshot| snapshot.status);
        assert!(
            matches!(status, Some(ProbeStatus::Missing)),
            "{} was probed on this box: {status:?}",
            summary.agent.name
        );
    }

    let report = the_report(&sent(&mut rx));
    assert_eq!(report.tools, 2);
    assert_eq!(report.probed_tags, ["gpu", "rust"]);
    assert_eq!(report.box_failed, None);
    assert_eq!(report.agents_failed, None);
    assert_eq!(report.spec_error, None);
}

/// Plan D5, D18: a reconnect at the same version and spec costs reads, not a probe.
#[cfg(unix)]
#[tokio::test]
async fn an_online_swap_skips_a_box_probed_at_this_version_and_spec() {
    let tmp = tempfile::tempdir().expect("temp box");
    standard_tools(tmp.path());
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    swap(&mut runtime, &backend, &tx).await;
    the_report(&sent(&mut rx));
    let first = this_box_record(&store).await;

    swap(&mut runtime, &backend, &tx).await;
    let replies = sent(&mut rx);
    assert!(replies.is_empty(), "no probe, no reply: {replies:?}");
    let second = this_box_record(&store).await;
    assert_eq!(second.row.last_probed_at, first.row.last_probed_at);
    assert_eq!(second.row.updated_at, first.row.updated_at);
}

/// Plan D5: a box probed by another `htui` is probed again.
#[cfg(unix)]
#[tokio::test]
async fn an_online_swap_reprobes_after_a_version_change() {
    let tmp = tempfile::tempdir().expect("temp box");
    standard_tools(tmp.path());
    let store = never_probed().await;
    store
        .record_box_probe(&htui_core::model::BoxProbe {
            box_id: ids::BOX,
            os_version: "Old OS".to_owned(),
            cpu: "Old CPU".to_owned(),
            ram_mb: None,
            gpu_present: false,
            gpu_vendor: None,
            tools: Vec::new(),
            probed_tags: Vec::new(),
            htui_version: "0.0.0".to_owned(),
            spec_digest: seed_digest(),
            probed_at: Utc::now() - chrono::TimeDelta::hours(1),
        })
        .await
        .expect("the old probe lands");
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    swap(&mut runtime, &backend, &tx).await;

    the_report(&sent(&mut rx));
    let record = this_box_record(&store).await;
    assert_eq!(record.row.htui_version, htui_store::HTUI_VERSION);
    assert_eq!(record.row.os_version, "Test OS 1");
    assert_eq!(record.tools.len(), 2);
}

/// Blueprint D25: `ProbeBox` is refused before anything spawns, offline and unregistered.
#[tokio::test]
async fn probe_box_is_refused_offline_before_spawning_anything() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = htui_store::CacheStore::open(root.path(), "box-probe-test", 1)
        .await
        .expect("mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };
    let tmp = tempfile::tempdir().expect("temp box");
    let mut runtime = box_runtime(tmp.path());
    let (tx, _rx) = mpsc::unbounded_channel();

    let served = runtime
        .serve(&backend, &tx, &envelope(1, StoreRequest::ProbeBox))
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_box");
            assert!(
                message.contains(htui_store::REGISTRY_ON_SERVER_ONLY),
                "the offline sentence: {message}"
            );
        }
        other => panic!("an offline backend refuses the box probe: {other:?}"),
    }
    assert!(!runtime.box_probe_running());
    assert_eq!(runtime.background_len(), 0);
    cache.close().await;

    let backend = Backend::memory(MemStore::new());
    let served = runtime
        .serve(&backend, &tx, &envelope(2, StoreRequest::ProbeBox))
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_box");
            assert!(message.contains("not registered"), "{message}");
        }
        other => panic!("an unregistered box refuses the box probe: {other:?}"),
    }
    assert!(!runtime.box_probe_running());
    assert_eq!(runtime.background_len(), 0);
}

/// Blueprint D25: the `ProbeBox` task answers once, at the request's own address.
#[tokio::test]
async fn the_probe_box_task_answers_once_at_the_request_s_address() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let request = RequestEnvelope {
        seq: 7,
        origin: Origin::Tab(crate::ui::tabs::TabId("settings")),
        request: StoreRequest::ProbeBox,
    };

    let served = runtime.serve(&backend, &tx, &request).await;
    assert!(matches!(served, Served::Deferred), "{served:?}");
    assert!(runtime.box_probe_running());
    runtime.finish_background(Duration::from_secs(10)).await;

    let replies = sent(&mut rx);
    assert_eq!(replies.len(), 1, "exactly one reply: {replies:?}");
    assert_eq!(replies[0].seq, 7);
    assert!(
        matches!(&replies[0].origin, Origin::Tab(id) if id.0 == "settings"),
        "{:?}",
        replies[0].origin
    );
    let StoreReply::BoxProbed(report) = &replies[0].reply else {
        panic!("the box task answers BoxProbed: {:?}", replies[0].reply)
    };
    assert_eq!(report.box_failed, None);
    assert!(this_box_record(&store).await.row.last_probed_at.is_some());
}

/// PRD D7: a `missing` agent that declares an install source is named, never installed.
#[tokio::test]
async fn a_missing_agent_with_an_install_source_is_named_and_not_installed() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = never_probed().await;
    let agent = Agent {
        name: "installable".to_owned(),
        transport: Transport::Acp,
        launch: json!({
            "command": "${gone}",
            "args": [],
            "env": {},
            "discovery": {
                "tools": {
                    "gone": { "kind": "path", "names": ["htui-no-such-binary-2f8e"] }
                },
                "handshake": true,
                "install": { "source": "acp_registry", "id": INSTALL_ID, "tool": "gone" }
            }
        }),
        settings: json!({}),
        ..fake_row(AgentId::new())
    };
    store
        .upsert_agent(&agent, None)
        .await
        .expect("the row lands");
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    swap(&mut runtime, &backend, &tx).await;

    let replies = sent(&mut rx);
    assert!(
        replies
            .iter()
            .all(|reply| !matches!(reply.reply, StoreReply::Install(_))),
        "no install frame: {replies:?}"
    );
    let report = the_report(&replies);
    assert_eq!(report.installable, ["installable"]);
    assert!(
        report
            .status_line()
            .contains("installable is missing and can be installed: Settings > Agents, i"),
        "the install offer: {}",
        report.status_line()
    );
    assert!(!runtime.install_running());
}

/// Blueprint D25: the status line is the head, then the install offer, the agent half's
/// failure and the ignored spec, in that order and each only when there is one.
#[test]
fn the_status_line_reads_each_part_in_order() {
    let probed = BoxProbeReport {
        tools: 2,
        probed_tags: vec!["gpu".to_owned(), "rust".to_owned()],
        ..BoxProbeReport::default()
    };
    assert_eq!(probed.status_line(), "box probed: 2 tools · tags gpu, rust");

    assert_eq!(
        BoxProbeReport::default().status_line(),
        "box probed: 0 tools · no tags"
    );

    let failed = BoxProbeReport {
        box_failed: Some("x".to_owned()),
        ..BoxProbeReport::default()
    };
    assert_eq!(failed.status_line(), "box probe failed: x");

    let one = BoxProbeReport {
        installable: vec!["a".to_owned()],
        ..BoxProbeReport::default()
    };
    assert_eq!(
        one.status_line(),
        "box probed: 0 tools · no tags · a is missing and can be installed: Settings > Agents, i"
    );

    let two = BoxProbeReport {
        installable: vec!["a".to_owned(), "b".to_owned()],
        ..BoxProbeReport::default()
    };
    assert_eq!(
        two.status_line(),
        "box probed: 0 tools · no tags · a, b are missing and can be installed: \
             Settings > Agents, i"
    );

    let all = BoxProbeReport {
        installable: vec!["a".to_owned()],
        agents_failed: Some("y".to_owned()),
        spec_error: Some("z".to_owned()),
        ..probed
    };
    assert_eq!(
        all.status_line(),
        "box probed: 2 tools · tags gpu, rust · a is missing and can be installed: \
             Settings > Agents, i · agent probe failed: y · z"
    );

    let unchanged = BoxProbeReport {
        unchanged: true,
        ..all
    };
    assert_eq!(unchanged.status_line(), "box probe unchanged · z");
}

/// Blueprint D27: an install is refused while the registration probe holds the claim.
#[cfg(unix)]
#[tokio::test]
async fn an_install_is_refused_while_the_registration_probe_runs() {
    let tmp = tempfile::tempdir().expect("temp box");
    script(
        tmp.path(),
        "cmake",
        "/bin/sleep 2; echo 'cmake version 3.28.0'",
    );
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path()).with_installer(InstallConfig::new(
        "http://127.0.0.1:1".to_owned(),
        Some(tmp.path().join("agents")),
    ));
    let (tx, _rx) = mpsc::unbounded_channel();

    runtime.on_online(&backend, &tx);
    assert!(runtime.box_probe_running());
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
            assert!(message.contains(BOX_PROBE_RUNNING), "{message}");
        }
        other => panic!("the install is refused while the box probe runs: {other:?}"),
    }
    assert!(!runtime.install_running());
    runtime.finish_background(Duration::from_secs(10)).await;
}

/// Blueprint D27: `ProbeAgents` is refused while the registration probe holds the claim.
#[cfg(unix)]
#[tokio::test]
async fn probe_agents_is_refused_while_the_registration_probe_runs() {
    let tmp = tempfile::tempdir().expect("temp box");
    script(
        tmp.path(),
        "cmake",
        "/bin/sleep 2; echo 'cmake version 3.28.0'",
    );
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, _rx) = mpsc::unbounded_channel();

    runtime.on_online(&backend, &tx);
    assert!(runtime.box_probe_running());
    let served = runtime
        .serve(&backend, &tx, &envelope(1, StoreRequest::ProbeAgents))
        .await;
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, "probe_agents");
            assert!(message.contains(BOX_PROBE_RUNNING), "{message}");
        }
        other => panic!("the agent probe is refused while the box probe runs: {other:?}"),
    }
    assert_eq!(runtime.background_len(), 0);
    runtime.finish_background(Duration::from_secs(10)).await;
}

/// MOD-2 D51: a hand-written `agent_box` row survives the registration probe byte for byte.
#[tokio::test]
async fn a_manual_agent_row_survives_the_registration_probe() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = never_probed().await;
    let agent_id = store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.enabled)
        .expect("an enabled demo row")
        .agent
        .id;
    let old = Utc::now() - chrono::TimeDelta::days(3);
    store
        .upsert_agent_box(&AgentBox {
            agent_id,
            box_id: ids::BOX,
            enabled: true,
            version: Some("hand-written".to_owned()),
            path: Some("/opt/agent".to_owned()),
            probed_at: Some(old),
            quota: None,
            quota_at: None,
            updated_at: old,
            probe: Some(json!({
                "transport": "acp",
                "resolved": null,
                "tools": {},
                "handshake": null,
                "status": "ready",
                "stderr_tail": null,
                "source": "manual",
            })),
        })
        .await
        .expect("the manual row lands");
    let on_box = |agents: Vec<htui_core::model::AgentSummary>| {
        agents
            .into_iter()
            .find(|summary| summary.agent.id == agent_id)
            .and_then(|summary| summary.on_box)
            .expect("the manual row is there")
    };
    let before = on_box(store.agents().await.expect("the memory store never fails"));
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    swap(&mut runtime, &backend, &tx).await;

    the_report(&sent(&mut rx));
    let after = on_box(store.agents().await.expect("the memory store never fails"));
    assert_eq!(
        after, before,
        "the probe found nothing, so it wrote nothing"
    );
}

/// Blueprint D27: a finished background task does not hold the claim — `sweep_finished` clears
/// it before `on_online` asks. The entry below is tagged `writing` on purpose, so the sweep is
/// the only thing that frees the claim here (MOD-31 D2); a `reading` entry would be free
/// already, and the sweep would be untested.
#[tokio::test]
async fn a_finished_background_task_does_not_stop_the_registration_probe() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, _rx) = mpsc::unbounded_channel();

    runtime
        .background
        .push(Background::writing(tokio::spawn(async {})));
    while !runtime
        .background
        .iter()
        .all(|entry| entry.task().is_finished())
    {
        tokio::task::yield_now().await;
    }
    runtime.on_online(&backend, &tx);
    assert!(runtime.box_probe_running());
    assert_eq!(runtime.background_len(), 0, "the finished task was swept");
    runtime.finish_background(Duration::from_secs(10)).await;
    assert!(this_box_record(&store).await.row.last_probed_at.is_some());
}

/// R-12: a claim held elsewhere defers the registration probe until the claim is free, and
/// says nothing: no box probe starts and no reply is sent (MOD-179 M1 R1b).
#[tokio::test]
async fn a_held_claim_skips_the_registration_probe_without_a_reply() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    runtime.background.push(Background::writing(tokio::spawn(
        std::future::pending::<()>(),
    )));
    runtime.on_online(&backend, &tx);

    assert!(!runtime.box_probe_running());
    assert_eq!(runtime.background_len(), 1, "the held task is still there");
    assert!(sent(&mut rx).is_empty(), "a skipped probe says nothing");
    for entry in std::mem::take(&mut runtime.background) {
        entry.into_task().abort();
    }
    assert_eq!(this_box_record(&store).await.row.last_probed_at, None);
}

/// Plan D11 and the `connection.rs` shape: a runtime that did not opt in never probes.
#[tokio::test]
async fn production_runtime_does_not_auto_probe_without_opt_in() {
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = AgentRuntime::production();
    let (tx, mut rx) = mpsc::unbounded_channel();

    runtime.on_online(&backend, &tx);

    assert!(!runtime.box_probe_running());
    assert_eq!(runtime.background_len(), 0);
    runtime.finish_background(Duration::from_secs(1)).await;
    assert!(sent(&mut rx).is_empty());
    assert_eq!(this_box_record(&store).await.row.last_probed_at, None);
}

/// Blueprint F-E: the install pre-flight and the Settings section ask one function.
#[test]
fn the_install_pre_flight_and_the_section_share_declares_install() {
    let declared = install_row(AgentId::new(), "declared", true).launch;
    let undeclared = install_row(AgentId::new(), "undeclared", false).launch;
    for (launch, expected) in [
        (declared, true),
        (undeclared, false),
        (json!("this is not a launch document"), false),
    ] {
        let agent = Agent {
            launch,
            ..fake_row(AgentId::new())
        };
        assert_eq!(
            declares_a_source(&agent).is_ok(),
            htui_agent::launch::declares_install(&agent.launch)
        );
        assert_eq!(declares_a_source(&agent).is_ok(), expected);
    }
}

/// Plan D18: a stored spec that adds a tool changes the digest, so the next swap probes it.
#[cfg(unix)]
#[tokio::test]
async fn a_stored_spec_adds_a_tool_and_reprobes_at_the_next_swap() {
    let tmp = tempfile::tempdir().expect("temp box");
    standard_tools(tmp.path());
    script(tmp.path(), "terraform", "echo 'Terraform v1.9.0'");
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    swap(&mut runtime, &backend, &tx).await;
    the_report(&sent(&mut rx));
    let first = this_box_record(&store).await;
    assert!(first.tools.iter().all(|tool| tool.name != "terraform"));

    store.set_app_setting(box_probe::spec::SETTING_KEY, terraform_spec());
    swap(&mut runtime, &backend, &tx).await;

    let report = the_report(&sent(&mut rx));
    assert_eq!(report.tools, 3);
    let second = this_box_record(&store).await;
    let terraform = second
        .tools
        .iter()
        .find(|tool| tool.name == "terraform")
        .expect("the overlay's tool was probed");
    assert_eq!(terraform.version, "1.9.0");
    assert_ne!(second.probe_spec_digest, first.probe_spec_digest);
    let overlay = terraform_spec();
    assert_eq!(
        second.probe_spec_digest,
        Some(box_probe::spec::effective(box_probe::spec::seed(), Some(&overlay)).digest)
    );
}

/// Plan D18: a stored spec that has not changed does not probe again.
#[cfg(unix)]
#[tokio::test]
async fn an_unchanged_spec_does_not_reprobe() {
    let tmp = tempfile::tempdir().expect("temp box");
    standard_tools(tmp.path());
    script(tmp.path(), "terraform", "echo 'Terraform v1.9.0'");
    let store = never_probed().await;
    store.set_app_setting(box_probe::spec::SETTING_KEY, terraform_spec());
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    swap(&mut runtime, &backend, &tx).await;
    the_report(&sent(&mut rx));
    let first = this_box_record(&store).await;
    swap(&mut runtime, &backend, &tx).await;

    assert!(sent(&mut rx).is_empty(), "one probe for one spec");
    let second = this_box_record(&store).await;
    assert_eq!(second.row.last_probed_at, first.row.last_probed_at);
    assert_eq!(second.probe_spec_digest, first.probe_spec_digest);
}

/// Plan D18: removing the stored spec takes the digest back to the seed's, which probes.
///
/// `MemStore` has no way to remove an `app_setting` row, and `mem.rs` is not T4's to change,
/// so the "after" store is rebuilt from the "before" store's recorded probe with no setting
/// (blueprint §6.6).
#[cfg(unix)]
#[tokio::test]
async fn removing_the_stored_spec_reprobes_with_the_seed() {
    let tmp = tempfile::tempdir().expect("temp box");
    standard_tools(tmp.path());
    script(tmp.path(), "terraform", "echo 'Terraform v1.9.0'");
    let before = never_probed().await;
    before.set_app_setting(box_probe::spec::SETTING_KEY, terraform_spec());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();
    swap(&mut runtime, &Backend::memory(before.clone()), &tx).await;
    the_report(&sent(&mut rx));
    let recorded = this_box_record(&before).await;
    assert_ne!(recorded.probe_spec_digest, Some(seed_digest()));

    let after = never_probed().await;
    after
        .record_box_probe(&as_probe(&recorded))
        .await
        .expect("the recorded probe lands");
    swap(&mut runtime, &Backend::memory(after.clone()), &tx).await;

    let report = the_report(&sent(&mut rx));
    assert_eq!(report.tools, 2);
    let record = this_box_record(&after).await;
    assert_eq!(record.probe_spec_digest, Some(seed_digest()));
    assert!(record.tools.iter().all(|tool| tool.name != "terraform"));
}

/// Plan D17: an overlay that does not merge is ignored, the seed probed, and the report says
/// why.
#[cfg(unix)]
#[tokio::test]
async fn an_invalid_stored_spec_probes_the_seed_and_the_report_says_so() {
    let tmp = tempfile::tempdir().expect("temp box");
    standard_tools(tmp.path());
    let store = never_probed().await;
    store.set_app_setting(box_probe::spec::SETTING_KEY, json!(42));
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();

    swap(&mut runtime, &backend, &tx).await;

    let report = the_report(&sent(&mut rx));
    let error = report
        .spec_error
        .clone()
        .expect("the ignored overlay is named");
    assert!(error.starts_with(box_probe::spec::SPEC_IGNORED), "{error}");
    assert!(report.status_line().contains(&error));
    let record = this_box_record(&store).await;
    assert_eq!(record.probe_spec_digest, Some(seed_digest()));
    assert_eq!(record.tools.len(), 2);
    assert_eq!(report.tools, 2);
}

/// Plan D17: an ignored overlay is named at every swap, even one that leaves the box alone.
///
/// `json!(42)` does not merge, so the effective spec is the seed's and its digest matches the
/// first probe's: the box is not probed again, and exactly one `unchanged` report says why
/// the stored spec was ignored.
#[cfg(unix)]
#[tokio::test]
async fn an_invalid_stored_spec_is_named_on_a_swap_that_does_not_probe() {
    let tmp = tempfile::tempdir().expect("temp box");
    standard_tools(tmp.path());
    let store = never_probed().await;
    let backend = Backend::memory(store.clone());
    let mut runtime = box_runtime(tmp.path());
    let (tx, mut rx) = mpsc::unbounded_channel();
    swap(&mut runtime, &backend, &tx).await;
    assert_eq!(the_report(&sent(&mut rx)).spec_error, None);
    let first = this_box_record(&store).await;

    store.set_app_setting(box_probe::spec::SETTING_KEY, json!(42));
    swap(&mut runtime, &backend, &tx).await;

    let report = the_report(&sent(&mut rx));
    assert!(report.unchanged, "the box was not probed again: {report:?}");
    let error = report
        .spec_error
        .clone()
        .expect("the ignored overlay is named");
    assert!(error.starts_with(box_probe::spec::SPEC_IGNORED), "{error}");
    assert_eq!(
        report,
        BoxProbeReport {
            unchanged: true,
            spec_error: Some(error.clone()),
            ..BoxProbeReport::default()
        }
    );
    assert_eq!(
        report.status_line(),
        format!("box probe unchanged · {error}")
    );
    let second = this_box_record(&store).await;
    assert_eq!(second.row.last_probed_at, first.row.last_probed_at);
    assert_eq!(second.probe_spec_digest, Some(seed_digest()));
}

/// Blueprint D28: the version a probe records is the binary's own.
#[test]
fn htui_version_is_the_binary_s_version() {
    assert_eq!(htui_store::HTUI_VERSION, env!("CARGO_PKG_VERSION"));
}
