//! MOD-44 M1 T5: a docker target probed end to end over the fake docker CLI, with this build's
//! `htui` as the helper the probe container runs (`htui --version`, then `htui child-probe`).
//!
//! The helper is a wrapper that runs the real binary with a `PATH` holding only `git`, so the
//! probe finds `git` and spawns none of this box's agents.
#![cfg(all(feature = "testkit", target_os = "linux"))]

use std::path::PathBuf;

use chrono::Utc;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser};
use htui_agent::docker::probe::{ProbeRequest, login_hints, probe_target, record_probe};
use htui_agent::docker::probe_name;
use htui_agent::docker::testkit::FakeDocker;
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxId, BoxProbe, NewChildBox, NewTarget, OsFamily, TargetBinding, TargetId, TargetKind,
    TargetStatus,
};
use htui_core::store::{MemStore, WriteStore};
use serde_json::json;

const HTUI: &str = env!("CARGO_BIN_EXE_htui");
const IMAGE: &str = "example/dev:1";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// `git` on this box, which the wrapper's `PATH` exposes alone.
fn host_git() -> PathBuf {
    let path = std::env::var_os("PATH").expect("a PATH");
    std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|candidate| candidate.is_file())
        .expect("git is installed on this box")
}

#[tokio::test]
async fn a_probe_through_the_real_htui_fills_a_linux_child_box() {
    let scratch = tempfile::tempdir().expect("scratch");
    let fake = FakeDocker::new(scratch.path().join("docker"));
    fake.add_image(IMAGE, DIGEST);
    let bin = scratch.path().join("path");
    std::fs::create_dir_all(&bin).expect("the PATH directory");
    std::os::unix::fs::symlink(host_git(), bin.join("git")).expect("link git");
    fake.helper(&format!(
        "#!/bin/sh\nPATH='{}'\nexport PATH\nexec '{HTUI}' \"$@\"\n",
        bin.display()
    ));

    let store = MemStore::demo();
    store
        .record_box_probe(&BoxProbe {
            box_id: ids::BOX,
            os_version: "host".to_owned(),
            cpu: "host".to_owned(),
            ram_mb: None,
            gpu_present: false,
            gpu_vendor: None,
            tools: Vec::new(),
            probed_tags: vec!["docker".to_owned()],
            htui_version: "0.0.0".to_owned(),
            spec_digest: "cd".repeat(32),
            probed_at: Utc::now(),
        })
        .await
        .expect("the host is probed");
    let target = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "dev image".to_owned(),
            kind: TargetKind::Docker,
            locator: json!({ "image": IMAGE }),
        })
        .await
        .expect("the target is created");
    let child = BoxId::new();
    let attached = store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: "dev image box".to_owned(),
            target: target.id,
        })
        .await
        .expect("the child is attached");
    let boxes = store.boxes().await.expect("boxes");
    let host_row = boxes
        .iter()
        .find(|record| record.row.id == ids::BOX)
        .expect("the host")
        .row
        .clone();
    let binding = TargetBinding {
        target: attached.target,
        bound: Some(attached.child),
        host: Some(host_row.clone()),
    };
    let agents: Vec<_> = store
        .agents()
        .await
        .expect("the demo registry")
        .into_iter()
        .map(|summary| summary.agent)
        .collect();

    let host = DockerHost::new(
        DockerCli::at(fake.program()),
        ids::BOX,
        store.server_id(),
        HostUser::current().expect("linux"),
        PathBuf::from(HTUI),
    );
    let request = ProbeRequest {
        binding: &binding,
        spec_overlay: None,
        agents: agents.clone(),
        existing: Vec::new(),
        scratch: scratch.path().join("probe"),
        now: Utc::now(),
    };
    let outcome = probe_target(&host, &request).await;
    let probe = outcome.as_ref().expect("the probe succeeds");
    assert_eq!(probe.image_digest.as_deref(), Some(DIGEST));
    assert_eq!(probe.report.os_family, OsFamily::Linux);

    let summary = record_probe(
        &store,
        host.box_id(),
        &binding,
        &outcome,
        Utc::now(),
        |rows| login_hints(&host, &binding, rows, &agents),
    )
    .await
    .expect("recorded");

    assert_eq!(summary.target.image_digest.as_deref(), Some(DIGEST));
    assert_eq!(summary.target.probe_error, None);
    let record = store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == child)
        .expect("the child is listed");
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
    assert!(!record.row.arch.is_empty());
    assert!(
        record.tools.iter().any(|tool| tool.name == "git"),
        "{:?}",
        record.tools
    );
    assert_eq!(
        summary
            .target
            .status_with(&[TargetKind::Docker], Some(&record.row), Some(&host_row)),
        TargetStatus::Ready
    );
    // The probe container's name carries a suffix of its own (MOD-44 R1 S-M2).
    let created = fake
        .calls()
        .into_iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .and_then(|call| {
            let at = call.iter().position(|arg| arg == "--name")?;
            call.get(at + 1).cloned()
        })
        .expect("the probe created its container");
    assert!(
        created.starts_with(&format!("{}-", probe_name(target.id))),
        "{created}"
    );
    assert_eq!(fake.status(&created), None);
}
