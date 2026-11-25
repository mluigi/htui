//! MOD-131 M1 T6: an ssh target probed against a **real** `sshd`, with this build's `htui` as
//! the helper uploaded to the remote, the twin of `ssh_probe`, which runs the same probe over the
//! fake ssh CLI and a helper script.
//!
//! `#[ignore]` by default: the case starts a user-level `sshd`
//! ([`Sshd`](htui_agent::ssh::testkit::Sshd)) on a free `127.0.0.1` port and probes it as
//! `localhost` through the agent runtime ([`AgentRuntime::with_ssh_cli`] over the daemon's
//! `-F` wrapper, [`AgentRuntime::with_ssh_helper`] at `CARGO_BIN_EXE_htui`). A box without
//! `sshd`, `ssh` or `ssh-keygen` **skips** it with the reason printed. Run it where they are:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^ssh_live::/)'
//! ```
//!
//! (`HTUI_TEST_SSHD` names the `sshd`, read and never set.) Under nextest it shares the
//! single-thread `live-ssh` group (`.config/nextest.toml`); under `cargo test` the module's
//! `ONE_AT_A_TIME` lock serialises it.
//!
//! The remote is this box and this user, so the helper lands in this user's
//! `~/.cache/htui/helper`; a guard removes what the case put there, even when it fails.
#![cfg(all(feature = "testkit", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use htui::agent_worker::{AgentRuntime, ProbedTarget, Served, TargetProbeReport};
use htui::store_worker::{Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest, serve};
use htui_agent::registry::DriverFactory;
use htui_agent::ssh::channel::SshChannel;
use htui_agent::ssh::host::{HELPER_DIR, HelperBinary};
use htui_agent::ssh::testkit::Sshd;
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::fixtures::ids;
use htui_core::model::{BoxKind, OsFamily, TargetId, TargetStatus};
use htui_core::store::{MemStore, ReadStore, WriteStore};
use htui_store::Backend;
use tokio::sync::mpsc;

/// One case at a time under `cargo test`: each starts a daemon and writes in this user's home.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// This build's `htui`: the helper the probe uploads and runs on the remote.
const HTUI: &str = env!("CARGO_BIN_EXE_htui");

/// Long enough for the upload of a debug build and one real probe on a loaded box.
const PROBE_LIMIT: Duration = Duration::from_secs(600);

/// A full probe of `localhost` over real ssh: the platform, the quoting canary, the helper's
/// upload and `--version`, the forwarding check and the real `htui child-probe` there bind a new
/// machine box with `git`, probed from this box, and the target is `ready` (MOD-131 M2 P30).
#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn a_full_probe_of_localhost_binds_a_box_with_git() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let scratch = tempfile::tempdir().expect("scratch");
    let sshd = match Sshd::start(scratch.path().join("sshd")) {
        Ok(sshd) => sshd,
        Err(why) => {
            eprintln!("a_full_probe_of_localhost_binds_a_box_with_git: skipped: {why}");
            return;
        }
    };
    let home = remote_home(&sshd).await;
    let helper = HelperBinary::at(HTUI)
        .await
        .expect("this build's htui hashes");
    let _helper_gone = RemoveOnDrop::new(&home, &helper);

    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let added = serve(
        &backend,
        &StoreRequest::AddSshTarget {
            name: "live".to_owned(),
            host: sshd.dest().host,
            user: None,
            port: None,
        },
    )
    .await;
    let StoreReply::Targets(snapshot) = added else {
        panic!("the add applies: {added:?}");
    };
    let id = snapshot.added.expect("the new row");
    let boxes_before = WriteStore::boxes(&store).await.expect("the boxes").len();
    let mut runtime = AgentRuntime::new(DriverFactory::new())
        .with_ssh_cli(sshd.cli())
        .with_ssh_helper(Path::new(HTUI));

    let report = probed(&mut runtime, &backend, id).await;
    assert_eq!(report.name, "live");
    let outcome = report
        .outcome
        .unwrap_or_else(|err| panic!("the probe: {err}\nsshd said:\n{}", sshd.log()));
    assert!(
        matches!(
            outcome,
            ProbedTarget {
                status: TargetStatus::Ready,
                ..
            }
        ),
        "{outcome:?}"
    );

    let target = store.target(id).await.expect("the target");
    let remote = target.box_id.expect("the target is bound");
    assert_eq!(target.probed_by, Some(ids::BOX), "probed from this box");
    assert_eq!(target.probe_error, None);
    assert_eq!(target.image_digest, None);
    let boxes = WriteStore::boxes(&store).await.expect("the boxes");
    assert_eq!(boxes.len(), boxes_before + 1, "one new box");
    let record = boxes
        .into_iter()
        .find(|record| record.row.id == remote)
        .expect("the remote box is listed");
    assert_eq!(record.row.kind, BoxKind::Machine);
    assert_eq!(record.row.os_family, Some(OsFamily::Linux));
    assert_eq!(record.row.hostname, uname_n());
    assert!(
        record.tools.iter().any(|tool| tool.name == "git"),
        "{:?}",
        record.tools
    );
    assert!(
        home.join(helper.remote_path()).is_file(),
        "the helper was uploaded to the login directory"
    );
}

fn envelope(seq: u64, id: TargetId) -> RequestEnvelope {
    RequestEnvelope {
        seq,
        origin: Origin::App,
        request: StoreRequest::ProbeTarget(id),
    }
}

/// Serves one `ProbeTarget` of `id`, awaits the task, and answers the one report it sent.
async fn probed(runtime: &mut AgentRuntime, backend: &Backend, id: TargetId) -> TargetProbeReport {
    let (tx, mut rx) = mpsc::unbounded_channel::<ReplyEnvelope>();
    let served = runtime.serve(backend, &tx, &envelope(1, id)).await;
    assert!(
        matches!(served, Served::Deferred),
        "the probe is spawned, not answered inline"
    );
    runtime.finish_background(PROBE_LIMIT).await;
    let mut replies = Vec::new();
    while let Ok(reply) = rx.try_recv() {
        replies.push(reply);
    }
    assert_eq!(replies.len(), 1, "one reply: {replies:?}");
    match replies.remove(0).reply {
        StoreReply::TargetProbed(report) => *report,
        other => panic!("expected a target probe report: {other:?}"),
    }
}

/// The daemon's login directory, as `pwd -P` answers it over the real channel.
async fn remote_home(sshd: &Sshd) -> PathBuf {
    let channel = SshChannel::new(sshd.cli(), sshd.dest(), ".".to_owned());
    let out = channel
        .exec(&ExecSpec {
            verb: "home",
            argv: vec!["sh".to_owned(), "-c".to_owned(), "pwd -P".to_owned()],
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: Duration::from_secs(60),
        })
        .await
        .unwrap_or_else(|err| panic!("the login directory: {err}\n{}", sshd.log()));
    assert!(out.ok(), "{out:?}");
    PathBuf::from(out.stdout.trim_end())
}

/// This box's `uname -n`: the remote's, since the remote is this box.
fn uname_n() -> String {
    let out = std::process::Command::new("uname")
        .arg("-n")
        .output()
        .expect("uname runs");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Removes, when dropped, the helper's directory under the login directory and each directory
/// above it up to `~/.cache` that the case made, when it did not exist before.
struct RemoveOnDrop {
    made: Vec<PathBuf>,
}

impl RemoveOnDrop {
    fn new(home: &Path, helper: &HelperBinary) -> Self {
        let file = home.join(helper.remote_path());
        let mut made = Vec::new();
        let mut dir = file.parent().map(Path::to_path_buf);
        // `~/.cache` itself is never removed.
        let stop = Path::new(HELPER_DIR)
            .components()
            .next()
            .map(|first| home.join(first));
        while let Some(at) = dir {
            if at.exists() || Some(&at) == stop.as_ref() || !at.starts_with(home) {
                break;
            }
            made.push(at.clone());
            dir = at.parent().map(Path::to_path_buf);
        }
        Self { made }
    }
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        // Innermost first: the helper's own directory with its file, then the empty ones above.
        if let Some(first) = self.made.first() {
            let _ = std::fs::remove_dir_all(first);
        }
        for dir in self.made.iter().skip(1) {
            let _ = std::fs::remove_dir(dir);
        }
    }
}
