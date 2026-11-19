//! MOD-44 M1 T8: a docker target probed against **real** docker, with this build's `htui` as the
//! helper the probe container runs, the twin of `docker_probe`, which runs it over the fake docker
//! CLI.
//!
//! `#[ignore]` by default: every case needs a docker daemon this box can drive, and pulls its
//! image when it is absent. A box where `docker version` fails **skips** each case with the reason
//! printed. Run them on a host with docker:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^docker_live::/)'
//! ```
//!
//! Under nextest they share the single-thread `live-docker` group (`.config/nextest.toml`); under
//! `cargo test` the module's `ONE_AT_A_TIME` lock serialises them.
//!
//! The images, read and never set:
//!
//! - `HTUI_TEST_DOCKER_IMAGE`, a glibc image with `git` whose glibc is at least the one this
//!   build links (by default [`DEFAULT_IMAGE`]: Debian trixie's 2.41 runs a build made against
//!   Ubuntu 24.04's 2.39, bookworm's 2.36 does not);
//! - `HTUI_TEST_DOCKER_MUSL_IMAGE`, a musl image (by default [`DEFAULT_MUSL_IMAGE`]), in which a
//!   glibc build cannot run.
//!
//! Every case uses a target of its own, and a guard removes its probe container and home volume
//! even when the case fails.
#![cfg(all(feature = "testkit", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use chrono::Utc;
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::container::{DockerHost, HostUser};
use htui_agent::docker::probe::{ProbeRequest, probe_target, record_probe};
use htui_agent::docker::{helper_cannot_run, home_volume, probe_name};
use htui_core::fixtures::ids;
use htui_core::model::{
    BoxId, BoxProbe, BoxRow, NewChildBox, NewTarget, OsFamily, TargetBinding, TargetId, TargetKind,
    TargetStatus,
};
use htui_core::store::{MemStore, WriteStore};
use serde_json::json;

/// One case at a time under `cargo test`: the cases share the daemon.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

const HTUI: &str = env!("CARGO_BIN_EXE_htui");

/// The variable naming the glibc image with `git`.
const IMAGE_VAR: &str = "HTUI_TEST_DOCKER_IMAGE";

/// The glibc image when [`IMAGE_VAR`] is unset.
const DEFAULT_IMAGE: &str = "buildpack-deps:trixie-scm";

/// The variable naming the musl image.
const MUSL_IMAGE_VAR: &str = "HTUI_TEST_DOCKER_MUSL_IMAGE";

/// The musl image when [`MUSL_IMAGE_VAR`] is unset: Alpine with `git`.
const DEFAULT_MUSL_IMAGE: &str = "alpine/git";

fn image_from(var: &str, default: &str) -> String {
    std::env::var(var)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default.to_owned())
}

/// `docker` on `PATH` when `docker version` answers; `None`, with the reason printed, otherwise.
fn docker_or_skip(case: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(program) = std::env::split_paths(&path)
        .map(|dir| dir.join("docker"))
        .find(|candidate| candidate.is_file())
    else {
        eprintln!("{case}: skipped: no `docker` on PATH");
        return None;
    };
    match Command::new(&program)
        .arg("version")
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Some(program),
        Ok(out) => {
            eprintln!(
                "{case}: skipped: `docker version` failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
            None
        }
        Err(err) => {
            eprintln!("{case}: skipped: `docker version` did not run: {err}");
            None
        }
    }
}

/// Whether docker has a container `name`.
fn has_container(program: &Path, name: &str) -> bool {
    Command::new(program)
        .args(["container", "inspect", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// A probed host, a docker target on `image` with a child box under it, and the demo registry's
/// agents. Dropping it removes the probe container and the home volume.
struct Rig {
    scratch: tempfile::TempDir,
    program: PathBuf,
    image: String,
    store: MemStore,
    target: TargetId,
    child: BoxId,
    host_row: BoxRow,
    binding: TargetBinding,
}

impl Rig {
    async fn new(program: PathBuf, image: String) -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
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
                name: "live image".to_owned(),
                kind: TargetKind::Docker,
                locator: json!({ "image": image }),
            })
            .await
            .expect("the target is created");
        let child = BoxId::new();
        let attached = store
            .attach_child_box(NewChildBox {
                id: child,
                parent: ids::BOX,
                hostname: "live image box".to_owned(),
                target: target.id,
            })
            .await
            .expect("the child is attached");
        let host_row = store
            .boxes()
            .await
            .expect("boxes")
            .into_iter()
            .find(|record| record.row.id == ids::BOX)
            .expect("the host")
            .row;
        let binding = TargetBinding {
            target: attached.target,
            bound: Some(attached.child),
            host: Some(host_row.clone()),
        };
        Self {
            scratch,
            program,
            image,
            store,
            target: target.id,
            child,
            host_row,
            binding,
        }
    }

    /// This box's docker, with the real `htui` as the helper.
    fn host(&self) -> DockerHost {
        DockerHost::new(
            DockerCli::at(&self.program),
            ids::BOX,
            HostUser::current().expect("linux"),
            PathBuf::from(HTUI),
        )
    }

    async fn agents(&self) -> Vec<htui_core::model::Agent> {
        self.store
            .agents()
            .await
            .expect("the demo registry")
            .into_iter()
            .map(|summary| summary.agent)
            .collect()
    }

    fn request(&self, agents: Vec<htui_core::model::Agent>) -> ProbeRequest<'_> {
        ProbeRequest {
            binding: &self.binding,
            spec_overlay: None,
            agents,
            existing: Vec::new(),
            scratch: self.scratch.path().join("probe"),
            now: Utc::now(),
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let probe = probe_name(self.target);
        let home = home_volume(self.target);
        for args in [
            &["rm", "-f", probe.as_str()][..],
            &["volume", "rm", "-f", home.as_str()],
        ] {
            let _ = Command::new(&self.program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// A glibc image with `git` probes, through this build's `htui child-probe` inside it, to a linux
/// child box that has `git`; the target reads ready; the probe container is gone.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_glibc_image_with_git_probes_to_a_linux_child_box() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("a_glibc_image_with_git_probes_to_a_linux_child_box") else {
        return;
    };
    let rig = Rig::new(program, image_from(IMAGE_VAR, DEFAULT_IMAGE)).await;
    let host = rig.host();
    let agents = rig.agents().await;

    let outcome = probe_target(&host, &rig.request(agents.clone())).await;
    let probe = outcome.as_ref().expect("the probe succeeds");
    assert!(
        probe.image_digest.starts_with("sha256:") && probe.image_digest.len() == 71,
        "{}",
        probe.image_digest
    );
    assert_eq!(probe.report.os_family, OsFamily::Linux);
    assert!(!has_container(&rig.program, &probe_name(rig.target)));

    let summary = record_probe(
        &rig.store,
        &host,
        &rig.binding,
        &agents,
        &outcome,
        Utc::now(),
    )
    .await
    .expect("recorded");
    assert_eq!(
        summary.target.image_digest.as_deref(),
        Some(probe.image_digest.as_str())
    );
    assert_eq!(summary.target.probe_error, None);
    let record = rig
        .store
        .boxes()
        .await
        .expect("boxes")
        .into_iter()
        .find(|record| record.row.id == rig.child)
        .expect("the child is listed");
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
    assert_eq!(record.row.arch, std::env::consts::ARCH);
    assert!(
        record.tools.iter().any(|tool| tool.name == "git"),
        "{:?}",
        record.tools
    );
    assert_eq!(
        summary.target.status_with(
            &[TargetKind::Docker],
            Some(&record.row),
            Some(&rig.host_row)
        ),
        TargetStatus::Ready
    );
}

/// A musl image cannot run this glibc build: the probe fails with `helper_cannot_run`, naming
/// the image, and leaves no probe container.
#[tokio::test]
#[ignore = "needs a docker daemon; run on a host with docker"]
async fn a_musl_image_fails_with_helper_cannot_run() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some(program) = docker_or_skip("a_musl_image_fails_with_helper_cannot_run") else {
        return;
    };
    let rig = Rig::new(program, image_from(MUSL_IMAGE_VAR, DEFAULT_MUSL_IMAGE)).await;
    let host = rig.host();
    let agents = rig.agents().await;

    let err = probe_target(&host, &rig.request(agents))
        .await
        .expect_err("a glibc helper does not run on musl");
    // The sentence around the helper's own last line, which differs between shells and loaders.
    let shape = helper_cannot_run(&rig.image, "\u{0}");
    let (head, tail) = shape.split_once('\u{0}').expect("the line's place");
    assert!(
        err.starts_with(head) && err.ends_with(tail) && err.len() > shape.len() - 1,
        "{err}"
    );
    assert!(!has_container(&rig.program, &probe_name(rig.target)));
}
