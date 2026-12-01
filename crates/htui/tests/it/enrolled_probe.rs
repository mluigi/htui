//! The enrolled worker's own probe (MOD-47 M3 T7b, D5): the report it builds and the loop that
//! sends it.
//!
//! **Fixture rule.** Nothing here probes this box: the runtime resolves through an injected
//! [`ProbeEnv`] whose `PATH` is a temporary directory, the hardware is [`FixedHardware`], and
//! every registry row is rewritten to a launch whose one tool cannot exist, so nothing is
//! spawned but the one fixture `vulkaninfo`. The loop cases run on paused time and a fake
//! probe; the real-time end to end is T9's.
#![cfg(feature = "testkit")]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use chrono::Utc;
use htui::enrolled_probe::{
    CONNECT_POLL, ENROLLED_PROBE_EVERY, ProbeFailure, RETRY_FIRST, probe_loop, probe_once,
};
use htui::store_worker::{StoreReply, StoreRequest, serve};
use htui_agent::box_probe::hardware::{FixedHardware, Hardware};
use htui_agent::probe::{ProbeEnv, platform_key};
use htui_core::fixtures::{demo_data, edit_agent, ids};
use htui_core::model::{
    EnrolWorkerRequest, EnrolledWorker, EnrolmentTokenId, NewEnrolmentToken, OsFamily, TargetStatus,
};
use htui_core::store::{EnrolledProbeSink, MemStore, ServerStore, WorkerHost, WriteStore};
use htui_store::Backend;
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// The demo registry with every row's launch rewritten to resolve nowhere, and the agy row
/// disabled.
async fn registry() -> MemStore {
    let store = MemStore::demo();
    for summary in store.agents().await.expect("the memory store never fails") {
        let mut agent = summary.agent;
        agent.launch = json!({
            "command": "${gone}",
            "args": [],
            "env": {},
            "discovery": {
                "tools": {
                    "gone": { "kind": "path", "names": ["htui-no-such-binary-2f8e"] }
                },
                "handshake": true
            }
        });
        agent.enabled = agent.id != ids::AGENT_AGY;
        edit_agent(&store, &agent).await.expect("the row updates");
    }
    store
}

/// A box made of directories under `tmp`: `tmp/bin` is the whole `PATH`, with one presence-only
/// tool that makes the `vulkan` tag.
fn fake_env(tmp: &Path) -> ProbeEnv {
    let bin = tmp.join("bin");
    super::write_executable::write_executable(&bin.join("vulkaninfo"), "#!/bin/sh\nexit 0\n");
    let mut vars = BTreeMap::new();
    vars.insert("PATH".to_owned(), bin.to_string_lossy().into_owned());
    ProbeEnv {
        cwd: tmp.to_path_buf(),
        platform: platform_key(),
        home: None,
        vars,
        versions: true,
        version_timeout: Duration::from_secs(5),
    }
}

fn hardware() -> FixedHardware {
    FixedHardware(Hardware {
        os_version: "Test OS 1".to_owned(),
        cpu: "Test CPU".to_owned(),
        ram_mb: Some(2048),
        display_vendors: Vec::new(),
    })
}

#[tokio::test]
async fn the_report_names_the_box_its_tags_and_one_row_per_enabled_agent() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = registry().await;
    let own = WorkerHost::box_info(&store)
        .await
        .expect("box info")
        .expect("the demo has a box");

    let report = probe_once(&store, &fake_env(tmp.path()), &hardware())
        .await
        .expect("the probe answers");

    assert_eq!(report.probe.box_id, own.box_id);
    assert_eq!(report.probe.os_version, "Test OS 1");
    assert_eq!(report.probe.probed_tags, vec!["vulkan"]);
    assert_eq!(report.os_family, own.os_family);
    assert_eq!(report.arch, std::env::consts::ARCH);
    assert!(
        report.agents.iter().all(|row| row.box_id == own.box_id),
        "{:?}",
        report.agents
    );
    let enabled: Vec<_> = store
        .agents()
        .await
        .expect("agents")
        .into_iter()
        .filter(|summary| summary.agent.enabled)
        .map(|summary| summary.agent.id)
        .collect();
    assert!(!enabled.is_empty());
    let mut reported: Vec<_> = report.agents.iter().map(|row| row.agent_id).collect();
    let mut expected = enabled;
    reported.sort();
    expected.sort();
    assert_eq!(reported, expected, "one row per enabled agent");
    assert!(
        report
            .agents
            .iter()
            .all(|row| row.agent_id != ids::AGENT_AGY),
        "a disabled agent is skipped"
    );
}

#[tokio::test]
async fn a_box_that_is_not_registered_is_a_failure_with_a_sentence() {
    let tmp = tempfile::tempdir().expect("temp box");
    let mut data = demo_data();
    data.this_box = None;
    let store = MemStore::from_demo(data);
    let err = probe_once(&store, &fake_env(tmp.path()), &hardware())
        .await
        .expect_err("no box, no report");
    assert!(err.0.contains("not registered"), "{err}");
}

/// An enrolled worker redeemed through `ServerStore` as the demo's user.
async fn enrol(store: &MemStore, hostname: &str) -> EnrolledWorker {
    let token_hash = "11".repeat(32);
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: token_hash.clone(),
            label: hostname.to_owned(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            created_by: store.this_user().expect("the demo user"),
        })
        .await
        .expect("a token");
    store
        .redeem_enrolment_token(EnrolWorkerRequest {
            token_hash,
            worker_key_hash: "22".repeat(32),
            hostname: hostname.to_owned(),
            os_family: OsFamily::Linux,
            os_version: "24.04".to_owned(),
            arch: "x86_64".to_owned(),
            cpu: "x86_64".to_owned(),
            ram_mb: Some(16_384),
            gpu_present: false,
            gpu_vendor: None,
            htui_version: "0.2.0".to_owned(),
            target_name: None,
            machine_fingerprint: None,
        })
        .await
        .expect("the worker enrols")
}

/// What the probe reports, applied for an enrolled box leaves its target ready and its tags on the
/// box. `MemStore`'s sink reports for the store's own box (the demo's, which has no enrolled
/// target), so the report built here is re-addressed to the worker's box and applied through
/// `ServerStore::apply_enrolled_probe`, which is what the server does with the worker's RPC.
#[tokio::test]
async fn a_probe_report_makes_the_enrolled_target_ready_with_the_tags() {
    let tmp = tempfile::tempdir().expect("temp box");
    let store = registry().await;
    let worker = enrol(&store, "builder").await;

    // The sink of the store's own box has nothing to apply to: the refusal is the store's.
    let report = probe_once(&store, &fake_env(tmp.path()), &hardware())
        .await
        .expect("the probe answers");
    assert!(store.report_probe(&report).await.is_err());

    let mut report = report;
    report.probe.box_id = worker.box_id;
    for row in &mut report.agents {
        row.box_id = worker.box_id;
    }
    store
        .apply_enrolled_probe(worker.box_id, &report)
        .await
        .expect("the worker's probe applies");

    let backend = Backend::memory(store.clone());
    let StoreReply::Targets(snapshot) = serve(&backend, &StoreRequest::Targets).await else {
        panic!("the targets answer");
    };
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.target.name == worker.target_name)
        .expect("the enrolled row");
    assert_eq!(row.status, TargetStatus::Ready, "{}", row.why);
    let tags = WriteStore::boxes(&store)
        .await
        .expect("boxes")
        .into_iter()
        .map(|record| record.row)
        .find(|row| row.id == worker.box_id)
        .expect("the worker's box")
        .probed_tags;
    assert_eq!(tags, vec!["vulkan"]);
}

/// A loop over a fake probe: the number of probes made, a switch for the link, the link's
/// reconnect count, and a switch for the probe's outcome.
struct Rig {
    probes: Arc<AtomicUsize>,
    up: Arc<AtomicBool>,
    reconnects: Arc<AtomicU64>,
    fail: Arc<AtomicBool>,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

fn rig(up: bool) -> Rig {
    let probes = Arc::new(AtomicUsize::new(0));
    let up = Arc::new(AtomicBool::new(up));
    let reconnects = Arc::new(AtomicU64::new(0));
    let fail = Arc::new(AtomicBool::new(false));
    let stop = CancellationToken::new();
    let task = tokio::spawn(probe_loop(
        ENROLLED_PROBE_EVERY,
        stop.clone(),
        {
            let up = Arc::clone(&up);
            let reconnects = Arc::clone(&reconnects);
            move || (up.load(Ordering::SeqCst), reconnects.load(Ordering::SeqCst))
        },
        {
            let probes = Arc::clone(&probes);
            let fail = Arc::clone(&fail);
            move || {
                probes.fetch_add(1, Ordering::SeqCst);
                let fail = fail.load(Ordering::SeqCst);
                async move {
                    if fail {
                        Err(ProbeFailure("the server said no".to_owned()))
                    } else {
                        Ok(())
                    }
                }
            }
        },
    ));
    Rig {
        probes,
        up,
        reconnects,
        fail,
        stop,
        task,
    }
}

impl Rig {
    fn count(&self) -> usize {
        self.probes.load(Ordering::SeqCst)
    }

    async fn stopped(self) {
        self.stop.cancel();
        self.task.await.expect("the loop ends");
    }
}

#[tokio::test(start_paused = true)]
async fn the_loop_probes_at_once_then_every_six_hours() {
    let rig = rig(true);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(rig.count(), 1, "the first probe is right after connect");

    tokio::time::sleep(ENROLLED_PROBE_EVERY - Duration::from_secs(60)).await;
    assert_eq!(rig.count(), 1, "nothing before the six hours are up");
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(rig.count(), 2);
    tokio::time::sleep(ENROLLED_PROBE_EVERY).await;
    assert_eq!(rig.count(), 3);
    rig.stopped().await;
}

#[tokio::test(start_paused = true)]
async fn the_loop_probes_again_on_a_reconnect_edge_only() {
    let rig = rig(true);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(rig.count(), 1);

    // Up and staying up is no edge.
    tokio::time::sleep(CONNECT_POLL * 4).await;
    assert_eq!(rig.count(), 1);

    // Down is not a reason either; the edge back up is.
    rig.up.store(false, Ordering::SeqCst);
    tokio::time::sleep(CONNECT_POLL * 4).await;
    assert_eq!(rig.count(), 1);
    rig.up.store(true, Ordering::SeqCst);
    tokio::time::sleep(CONNECT_POLL * 2).await;
    assert_eq!(rig.count(), 2, "the reconnect probes again");
    rig.stopped().await;
}

#[tokio::test(start_paused = true)]
async fn a_reconnect_shorter_than_the_poll_still_probes_again() {
    let rig = rig(true);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(rig.count(), 1);

    // The link dropped and came back between two looks: `up` never read false, the count moved.
    rig.reconnects.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(CONNECT_POLL * 2).await;
    assert_eq!(rig.count(), 2, "the reconnect probes again");

    // The same count on the next looks is no new reconnect.
    tokio::time::sleep(CONNECT_POLL * 4).await;
    assert_eq!(rig.count(), 2);
    rig.stopped().await;
}

#[tokio::test(start_paused = true)]
async fn the_stop_interrupts_a_probe_that_is_running() {
    let started = Arc::new(AtomicBool::new(false));
    let stop = CancellationToken::new();
    let task = tokio::spawn(probe_loop(
        ENROLLED_PROBE_EVERY,
        stop.clone(),
        || (true, 0),
        {
            let started = Arc::clone(&started);
            move || {
                started.store(true, Ordering::SeqCst);
                std::future::pending::<Result<(), ProbeFailure>>()
            }
        },
    ));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(started.load(Ordering::SeqCst), "the probe is under way");
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("the loop does not wait for the probe")
        .expect("the loop ends");
}

#[tokio::test(start_paused = true)]
async fn the_loop_waits_for_the_link_before_its_first_probe() {
    let rig = rig(false);
    tokio::time::sleep(CONNECT_POLL * 4).await;
    assert_eq!(rig.count(), 0);
    rig.up.store(true, Ordering::SeqCst);
    tokio::time::sleep(CONNECT_POLL * 2).await;
    assert_eq!(rig.count(), 1);
    rig.stopped().await;
}

#[tokio::test(start_paused = true)]
async fn a_failed_probe_is_retried_with_a_growing_backoff() {
    let rig = rig(true);
    rig.fail.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(rig.count(), 1);

    // First retry after RETRY_FIRST, the next after twice that.
    tokio::time::sleep(RETRY_FIRST + CONNECT_POLL).await;
    assert_eq!(rig.count(), 2, "retried after the first backoff");
    tokio::time::sleep(RETRY_FIRST + CONNECT_POLL).await;
    assert_eq!(rig.count(), 2, "the second backoff is longer");
    tokio::time::sleep(RETRY_FIRST + CONNECT_POLL).await;
    assert_eq!(rig.count(), 3);

    // A success goes back to the six-hour rhythm.
    rig.fail.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(600)).await;
    let ok = rig.count();
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(rig.count(), ok, "no retry once a probe has succeeded");
    rig.stopped().await;
}

#[tokio::test(start_paused = true)]
async fn the_loop_ends_when_it_is_stopped() {
    let rig = rig(true);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let count = rig.count();
    rig.stop.cancel();
    rig.task.await.expect("the loop ends");
    assert_eq!(count, 1);
}
