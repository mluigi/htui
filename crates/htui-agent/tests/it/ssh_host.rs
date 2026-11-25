//! MOD-131 M1 T3: the ssh host (`htui_agent::ssh::host::SshHost`), driven over the fake ssh CLI.
//!
//! Each case pins what the host leaves in the fake's per-host home (the run directory, its
//! marker, the uploaded helper) and, from the fake's call log, which execs it made: the home is
//! asked once per target, and the helper is uploaded only when the remote copy is missing or
//! differs.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};

use chrono::Utc;
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::host::{
    HELPER_DIR, HelperBinary, RUN_MARKER, RUNS_DIR, SshHost, SshProgram, UPLOAD_TIMEOUT,
};
use htui_agent::ssh::testkit::FakeSsh;
use htui_agent::ssh::{
    SshDest, helper_upload_corrupt, ssh_failed, ssh_host_refused, ssh_unreachable,
};
use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
use htui_core::model::{BoxId, RunId, Target, TargetBinding, TargetId, TargetKind};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::write_executable::write_executable;

const HOST: &str = "devbox";
const SERVER_A: &str = "0123456789abcdef";
const SERVER_B: &str = "fedcba9876543210";

/// The fake helper the host uploads: answers `--version` and `child-probe` as `htui` would.
const FAKE_HELPER: &str = r#"#!/bin/sh
# htui's ssh_host test: a stand-in for the helper binary.
case $1 in
  --version) echo 'htui 0.0.0-test' ;;
  child-probe) cat >/dev/null; echo '{}' ;;
  *) exit 2 ;;
esac
"#;

fn box_a() -> BoxId {
    BoxId::from_uuid(Uuid::from_u128(0xa))
}

fn target_id() -> TargetId {
    TargetId::from_uuid(Uuid::from_u128(0x7))
}

fn run_id(n: u128) -> RunId {
    RunId::from_uuid(Uuid::from_u128(0x100 + n))
}

fn binding(locator: serde_json::Value) -> TargetBinding {
    let now = Utc::now();
    TargetBinding {
        target: Target {
            id: target_id(),
            name: "devbox".to_owned(),
            kind: TargetKind::Ssh,
            locator,
            box_id: None,
            probed_at: Some(now),
            probed_by: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: now,
            updated_at: now,
        },
        bound: None,
        host: None,
    }
}

fn devbox() -> TargetBinding {
    binding(json!({ "host": HOST }))
}

fn dest() -> SshDest {
    SshDest {
        host: HOST.to_owned(),
        user: None,
        port: None,
    }
}

fn sha256_of(path: &Path) -> String {
    format!(
        "{:x}",
        Sha256::digest(std::fs::read(path).expect("the file reads"))
    )
}

/// A fake ssh, a control directory of the test's own and a fake helper on this box.
struct Rig {
    scratch: tempfile::TempDir,
    fake: FakeSsh,
    helper: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = FakeSsh::new(scratch.path().join("ssh"));
        let helper = scratch.path().join("bin").join("htui");
        write_executable(&helper, FAKE_HELPER);
        Self {
            scratch,
            fake,
            helper,
        }
    }

    fn cli(&self) -> SshCli {
        SshCli::at(self.fake.program()).with_control_dir(self.scratch.path().join("ctl"))
    }

    async fn helper(&self) -> HelperBinary {
        HelperBinary::at(&self.helper)
            .await
            .expect("the fake helper hashes")
    }

    async fn host_on(&self, server: &str) -> SshHost {
        SshHost::new(self.cli(), box_a(), server, self.helper().await)
    }

    async fn host(&self) -> SshHost {
        self.host_on(SERVER_A).await
    }

    /// `HOST`'s home, canonical, as the remote's `$HOME` answers it.
    fn home(&self) -> PathBuf {
        std::fs::canonicalize(self.fake.home(HOST)).expect("the host's home exists")
    }

    fn run_dir(&self, run: RunId) -> PathBuf {
        self.fake.home(HOST).join(RUNS_DIR).join(run.to_string())
    }

    fn marker(&self, run: RunId) -> serde_json::Value {
        let text =
            std::fs::read_to_string(self.run_dir(run).join(RUN_MARKER)).expect("the marker reads");
        serde_json::from_str(&text).expect("the marker is JSON")
    }

    /// How many calls carried `needle` in their command string.
    fn calls_with(&self, needle: &str) -> usize {
        self.fake
            .calls()
            .iter()
            .filter(|call| call.last().is_some_and(|command| command.contains(needle)))
            .count()
    }

    /// The uploaded helper's place on this box, under `HOST`'s home.
    fn remote_helper(&self, relative: &str) -> PathBuf {
        self.fake.home(HOST).join(relative)
    }
}

#[tokio::test]
async fn ssh_host_open_resolves_the_home_makes_the_run_dir_and_marker_and_is_idempotent() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = run_id(1);
    assert_eq!(host.home_of(target_id()), None);

    host.open(&devbox(), run).await.expect("the run opens");
    assert_eq!(
        host.home_of(target_id()),
        Some(rig.home().to_string_lossy().into_owned())
    );
    assert!(rig.run_dir(run).is_dir());
    assert_eq!(
        rig.marker(run),
        json!({
            "server": SERVER_A,
            "driver": box_a().to_string(),
            "run": run.to_string(),
            "target": target_id().to_string(),
        })
    );
    assert_eq!(host.held(), [run]);

    host.open(&devbox(), run)
        .await
        .expect("a second open is fine");
    assert!(rig.run_dir(run).is_dir());
    assert_eq!(host.held(), [run]);
    // The home is asked once per target, however many opens follow.
    assert_eq!(rig.calls_with("printf %s"), 1, "{:?}", rig.fake.calls());
}

#[tokio::test]
async fn ssh_host_release_removes_a_remembered_run_whose_marker_names_this_server() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = run_id(1);
    host.open(&devbox(), run).await.expect("the run opens");

    host.release(run).await.expect("the run is released");
    assert!(!rig.run_dir(run).exists());
    assert!(
        rig.fake.home(HOST).join(RUNS_DIR).is_dir(),
        "only the run's"
    );
    assert_eq!(host.held(), Vec::<RunId>::new());

    // Released twice: the run is forgotten, and nothing runs.
    let calls = rig.fake.calls().len();
    host.release(run).await.expect("an unknown run is fine");
    assert_eq!(rig.fake.calls().len(), calls);
}

#[tokio::test]
async fn ssh_host_release_keeps_a_run_dir_whose_marker_names_another_server() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = run_id(1);
    host.open(&devbox(), run).await.expect("the run opens");
    let mut marker = rig.marker(run);
    marker["server"] = json!(SERVER_B);
    std::fs::write(rig.run_dir(run).join(RUN_MARKER), marker.to_string()).expect("rewritten");

    host.release(run)
        .await
        .expect("another server's run is left, not refused");
    assert!(rig.run_dir(run).join(RUN_MARKER).is_file());
    assert_eq!(host.held(), Vec::<RunId>::new());
}

#[tokio::test]
async fn ssh_host_release_of_a_run_dir_already_gone_is_ok() {
    let rig = Rig::new();
    let host = rig.host().await;
    let run = run_id(1);
    host.open(&devbox(), run).await.expect("the run opens");
    std::fs::remove_dir_all(rig.run_dir(run)).expect("removed under the host");

    host.release(run).await.expect("nothing left to remove");
    assert_eq!(host.held(), Vec::<RunId>::new());
}

#[tokio::test]
async fn ssh_host_release_of_an_unknown_run_is_ok_and_touches_nothing() {
    let rig = Rig::new();
    let run = run_id(1);
    // Another process of this server opened it; this host never did.
    rig.host()
        .await
        .open(&devbox(), run)
        .await
        .expect("the run opens");
    let calls = rig.fake.calls().len();

    let host = rig.host().await;
    host.release(run).await.expect("an unknown run is Ok");
    assert!(rig.run_dir(run).join(RUN_MARKER).is_file());
    assert_eq!(rig.fake.calls().len(), calls, "no exec ran");
}

#[tokio::test]
async fn ssh_host_held_lists_the_remembered_runs() {
    let rig = Rig::new();
    let host = rig.host().await;
    assert_eq!(host.held(), Vec::<RunId>::new());
    for n in [2, 1] {
        host.open(&devbox(), run_id(n))
            .await
            .expect("the run opens");
    }
    assert_eq!(host.held(), [run_id(1), run_id(2)]);
    host.release(run_id(1)).await.expect("released");
    assert_eq!(host.held(), [run_id(2)]);
}

#[tokio::test]
async fn ssh_host_open_on_an_unreachable_host_names_the_destination() {
    let rig = Rig::new();
    let host = rig.host().await;
    rig.fake.unreachable(HOST);

    let err = host
        .open(&devbox(), run_id(1))
        .await
        .expect_err("no remote");
    assert_eq!(
        err,
        ssh_unreachable(
            &dest(),
            "ssh: connect to host devbox port 22: Connection refused"
        )
    );
    assert_eq!(host.held(), Vec::<RunId>::new());
    assert_eq!(host.home_of(target_id()), None);
}

#[tokio::test]
async fn ssh_host_channel_for_refuses_a_locator_with_a_bad_host() {
    let rig = Rig::new();
    let host = rig.host().await;
    let err = host
        .channel_for(&binding(json!({ "host": "-oProxyCommand=x" })))
        .expect_err("a bad host");
    assert_eq!(err.to_string(), ssh_host_refused("-oProxyCommand=x"));
    let err = host
        .open(&binding(json!({ "host": "" })), run_id(1))
        .await
        .expect_err("no host");
    assert_eq!(err, ssh_host_refused(""));
    assert!(rig.fake.calls().is_empty());
}

#[tokio::test]
async fn ssh_host_channel_for_reaches_the_locators_destination_in_the_login_directory() {
    let rig = Rig::new();
    let host = rig.host().await;
    let channel = host
        .channel_for(&binding(
            json!({ "host": HOST, "user": "dev", "port": 2222 }),
        ))
        .expect("a channel");
    assert_eq!(
        channel.dest(),
        &SshDest {
            host: HOST.to_owned(),
            user: Some("dev".to_owned()),
            port: Some(2222),
        }
    );
    let out = channel
        .exec(&ExecSpec {
            verb: "pwd",
            argv: vec!["pwd".to_owned(), "-P".to_owned()],
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: std::time::Duration::from_secs(60),
        })
        .await
        .expect("pwd runs");
    assert_eq!(out.stdout.trim(), rig.home().to_string_lossy());
}

#[tokio::test]
async fn ssh_host_ensure_helper_uploads_once() {
    let rig = Rig::new();
    let host = rig.host().await;
    let helper = rig.helper().await;
    let want = format!(
        "{HELPER_DIR}/{}-{}/htui",
        helper.version,
        &helper.sha256[..16]
    );
    assert_eq!(helper.remote_path(), want);
    assert_eq!(helper.sha256, sha256_of(&rig.helper));

    let path = host.ensure_helper(&devbox()).await.expect("uploaded");
    assert_eq!(path, want);
    let remote = rig.remote_helper(&path);
    assert_eq!(sha256_of(&remote), helper.sha256);
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(&remote)
            .expect("the helper")
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(rig.calls_with("htui-up"), 1);

    let again = host.ensure_helper(&devbox()).await.expect("already there");
    assert_eq!(again, want);
    assert_eq!(rig.calls_with("htui-up"), 1, "no second upload");
    // No partial upload is left beside it.
    let dir = remote.parent().expect("a directory");
    let names: Vec<String> = std::fs::read_dir(dir)
        .expect("the helper's directory")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["htui"]);
}

#[tokio::test]
async fn ssh_host_ensure_helper_uploads_again_when_the_remote_file_differs() {
    let rig = Rig::new();
    let host = rig.host().await;
    let path = host.ensure_helper(&devbox()).await.expect("uploaded");
    let remote = rig.remote_helper(&path);
    std::fs::write(&remote, "#!/bin/sh\necho tampered\n").expect("overwritten");

    let again = host.ensure_helper(&devbox()).await.expect("uploaded again");
    assert_eq!(again, path);
    assert_eq!(rig.calls_with("htui-up"), 2);
    assert_eq!(
        std::fs::read(&remote).expect("the helper"),
        std::fs::read(&rig.helper).expect("this box's")
    );
}

#[tokio::test]
async fn ssh_host_ensure_helper_refuses_an_upload_whose_hash_does_not_match() {
    let rig = Rig::new();
    let host = rig.host().await;
    // The remote's sha256sum lies: every file hashes to zeroes.
    write_executable(
        &rig.fake
            .root()
            .join("hosts")
            .join(HOST)
            .join("bin")
            .join("sha256sum"),
        "#!/bin/sh\nprintf '%064d  %s\\n' 0 \"$1\"\n",
    );

    let err = host
        .ensure_helper(&devbox())
        .await
        .expect_err("the upload does not hash right");
    assert_eq!(err, helper_upload_corrupt(&dest()));
    assert_eq!(rig.calls_with("htui-up"), 1);
    let helper = rig.helper().await;
    assert!(
        !rig.remote_helper(&helper.remote_path()).exists(),
        "the corrupt upload is removed"
    );
}

impl Rig {
    /// `name` on `HOST`'s `PATH`, first: a shim that says `said` on stderr and exits `code`.
    fn shim(&self, name: &str, said: &str, code: i32) {
        write_executable(
            &self
                .fake
                .root()
                .join("hosts")
                .join(HOST)
                .join("bin")
                .join(name),
            format!("#!/bin/sh\necho '{said}' >&2\nexit {code}\n"),
        );
    }

    /// The names in the helper's directory on `HOST`.
    fn helper_dir_names(&self, path: &str) -> Vec<String> {
        let dir = self.remote_helper(path);
        let dir = dir.parent().expect("a directory");
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .map(|entry| {
                        entry
                            .expect("an entry")
                            .file_name()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

/// A hash command that fails on the remote (no `sha256sum`) is said as it is, before any
/// upload: not a missing helper uploaded again, then called corrupt.
#[tokio::test]
async fn ssh_host_ensure_helper_reports_a_failing_hash_command_before_any_upload() {
    let rig = Rig::new();
    let host = rig.host().await;
    let helper = rig.helper().await;
    let remote = rig.remote_helper(&helper.remote_path());
    std::fs::create_dir_all(remote.parent().expect("dir")).expect("the helper's dir");
    write_executable(&remote, FAKE_HELPER);
    rig.shim("sha256sum", "sh: 1: sha256sum: not found", 127);

    let err = host
        .ensure_helper(&devbox())
        .await
        .expect_err("no hash command");
    assert_eq!(
        err,
        ssh_failed(&dest(), "sha256sum", "sh: 1: sha256sum: not found")
    );
    assert_eq!(rig.calls_with("htui-up"), 0, "{:?}", rig.fake.calls());
}

/// A failed upload leaves no partial file beside the helper.
#[tokio::test]
async fn ssh_host_a_failed_upload_leaves_no_partial_file() {
    let rig = Rig::new();
    let host = rig.host().await;
    rig.shim("mv", "mv: refused", 1);
    let err = host
        .ensure_helper(&devbox())
        .await
        .expect_err("the upload fails");
    assert_eq!(err, ssh_failed(&dest(), "upload helper", "mv: refused"));
    let path = rig.helper().await.remote_path();
    assert_eq!(rig.helper_dir_names(&path), Vec::<String>::new());
}

/// An upload first sweeps the partial files an upload killed past its deadline left (older
/// than [`UPLOAD_TIMEOUT`]), and leaves a younger one, which may be another's in flight.
#[tokio::test]
async fn ssh_host_an_upload_sweeps_stale_partial_files() {
    let rig = Rig::new();
    let host = rig.host().await;
    let path = rig.helper().await.remote_path();
    let remote = rig.remote_helper(&path);
    let dir = remote.parent().expect("dir");
    std::fs::create_dir_all(dir).expect("the helper's dir");
    let stale = dir.join("htui.part.111");
    let young = dir.join("htui.part.222");
    let other = dir.join("notes.part.333");
    for file in [&stale, &young, &other] {
        std::fs::write(file, "half").expect("a partial file");
    }
    let old = std::time::SystemTime::now() - UPLOAD_TIMEOUT - std::time::Duration::from_secs(300);
    for file in [&stale, &other] {
        std::fs::File::options()
            .write(true)
            .open(file)
            .and_then(|file| file.set_modified(old))
            .expect("aged");
    }

    host.ensure_helper(&devbox()).await.expect("uploaded");
    assert_eq!(
        rig.helper_dir_names(&path),
        ["htui", "htui.part.222", "notes.part.333"]
    );
}

#[tokio::test]
async fn ssh_host_on_this_box_takes_the_helper_it_is_given() {
    let rig = Rig::new();
    let host = SshHost::on_this_box(
        box_a(),
        SERVER_A,
        SshProgram::At(rig.cli()),
        Some(rig.helper.clone()),
    )
    .await
    .expect("the host");
    assert_eq!(host.box_id(), box_a());
    assert_eq!(host.server_id(), SERVER_A);
    assert_eq!(host.helper().sha256, sha256_of(&rig.helper));
    assert_eq!(
        host.helper().path,
        std::fs::canonicalize(&rig.helper).expect("canonical")
    );
    assert_eq!(host.helper().version, env!("CARGO_PKG_VERSION"));
}

#[test]
fn ssh_host_uploads_have_ten_minutes() {
    assert_eq!(UPLOAD_TIMEOUT, std::time::Duration::from_secs(600));
}
