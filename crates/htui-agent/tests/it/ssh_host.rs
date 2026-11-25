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

/// MOD-131 M2 T3 (plan P23, P24, P27, P28, D1): a host with sessions opens, sweeps and releases a
/// run over the fake ssh and the fake helper, and gives each session its place.
///
/// The scratch directory sits directly under `/tmp` with a one-letter prefix and the host is `h`,
/// so the fake home stays within P23's 36 bytes.
mod sessions {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::time::Duration;

    use htui_agent::docker::container::RelaySource;
    use htui_agent::launch::{ResolvedLaunch, Spawned};
    use htui_agent::placement::{MountedDir, Wrapped, spawn_wrapped};
    use htui_agent::shell::quote;
    use htui_agent::ssh::cli::SshCli;
    use htui_agent::ssh::host::{HelperBinary, RUN_MARKER, RUNS_DIR, SshHost, SshSessions};
    use htui_agent::ssh::launch::SSH_SESSION_WRAPPER;
    use htui_agent::ssh::testkit::{FakeSsh, write_fake_helper};
    use htui_agent::ssh::{
        SshDest, ssh_auth_refused, ssh_home_refused, ssh_host_key_unknown, ssh_run_path_too_long,
        ssh_unreachable, target_unreachable_from,
    };
    use htui_core::model::RunId;
    use serde_json::json;
    use uuid::Uuid;

    use super::{SERVER_A, SERVER_B, binding, box_a, target_id};

    const HOST: &str = "h";
    const DRIVER: &str = "drv";

    /// How long a remote effect is given to land before the case calls it missing.
    const WINDOW: Duration = Duration::from_secs(10);

    fn h() -> htui_core::model::TargetBinding {
        binding(json!({ "host": HOST }))
    }

    fn dest() -> SshDest {
        SshDest {
            host: HOST.to_owned(),
            user: None,
            port: None,
        }
    }

    fn new_run() -> RunId {
        RunId::from_uuid(Uuid::new_v4())
    }

    /// `sh -c <script>` as the launch.
    fn sh(script: &str) -> ResolvedLaunch {
        ResolvedLaunch {
            command: "sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
            env: BTreeMap::new(),
            env_remove: Vec::new(),
        }
    }

    /// A fake ssh in a short scratch directory under `/tmp` (or below it, in `sub`), the fake
    /// helper on this box, this box's relay path and its run directories.
    struct Rig {
        scratch: tempfile::TempDir,
        fake: FakeSsh,
        helper: PathBuf,
        relay: PathBuf,
        run_dirs: PathBuf,
    }

    impl Rig {
        fn new() -> Self {
            Self::under("")
        }

        /// The fake ssh in `<scratch>/<sub>`, the scratch itself when `sub` is empty.
        fn under(sub: &str) -> Self {
            let scratch = tempfile::Builder::new()
                .prefix("s")
                .tempdir_in("/tmp")
                .expect("scratch");
            let root = if sub.is_empty() {
                scratch.path().to_path_buf()
            } else {
                scratch.path().join(sub)
            };
            let fake = FakeSsh::new(root);
            std::fs::create_dir_all(fake.home(HOST)).expect("the fake home");
            let helper = write_fake_helper(&scratch.path().join("b"));
            Self {
                relay: scratch.path().join("r.sock"),
                run_dirs: scratch.path().join("sessions"),
                helper,
                fake,
                scratch,
            }
        }

        fn cli(&self) -> SshCli {
            SshCli::at(self.fake.program()).with_control_dir(self.scratch.path().join("c"))
        }

        async fn helper(&self) -> HelperBinary {
            HelperBinary::at(&self.helper)
                .await
                .expect("the fake helper hashes")
        }

        fn relay_source(&self) -> RelaySource {
            let path = self.relay.to_string_lossy().into_owned();
            Arc::new(move || Ok(Some(path.clone())))
        }

        async fn host_with(&self, server: &str, relay: Option<RelaySource>) -> SshHost {
            SshHost::new(self.cli(), box_a(), server, self.helper().await).with_sessions(
                SshSessions {
                    relay,
                    run_dirs: self.run_dirs.clone(),
                    driver: DRIVER.to_owned(),
                },
            )
        }

        async fn host(&self) -> SshHost {
            self.host_with(SERVER_A, Some(self.relay_source())).await
        }

        /// `HOST`'s home as the remote's `$HOME` answers it.
        fn home(&self) -> String {
            std::fs::canonicalize(self.fake.home(HOST))
                .expect("the home")
                .to_str()
                .expect("utf-8")
                .to_owned()
        }

        fn run_dir(&self, run: RunId) -> PathBuf {
            self.fake.home(HOST).join(RUNS_DIR).join(run.to_string())
        }

        /// `<home>/htui-runs/<run>/.htui`.
        fn dir_path(&self, run: RunId) -> PathBuf {
            self.run_dir(run).join(".htui")
        }

        /// The `.htui` directory as the launcher names it.
        fn dir(&self, run: RunId) -> String {
            format!("{}/{RUNS_DIR}/{run}/.htui", self.home())
        }

        fn local(&self, run: RunId) -> PathBuf {
            self.run_dirs.join(format!("ssh-{run}"))
        }

        fn pid_file(&self, run: RunId, token: &str) -> PathBuf {
            self.dir_path(run).join(format!("htui-exec-{token}.pid"))
        }

        fn sock(&self, run: RunId, token: &str) -> PathBuf {
            self.dir_path(run).join(format!("{token}.sock"))
        }

        /// How many calls carried `needle` in their command string.
        fn calls_with(&self, needle: &str) -> usize {
            self.fake
                .calls()
                .iter()
                .filter(|call| call.last().is_some_and(|command| command.contains(needle)))
                .count()
        }

        /// The group the session wrapper recorded for `token`, waiting for it.
        async fn group(&self, run: RunId, token: &str) -> u32 {
            let deadline = tokio::time::Instant::now() + WINDOW;
            loop {
                if let Some(pid) = std::fs::read_to_string(self.pid_file(run, token))
                    .ok()
                    .and_then(|text| text.trim().parse().ok())
                {
                    return pid;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the wrapper never recorded its group; calls: {:?}",
                    self.fake.calls()
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        /// A marker written by hand for `run` of `server` on `HOST`.
        fn marker_by_hand(&self, run: RunId, server: &str) {
            let dir = self.run_dir(run);
            std::fs::create_dir_all(&dir).expect("the run dir");
            let marker = json!({
                "server": server,
                "driver": box_a().to_string(),
                "run": run.to_string(),
                "target": target_id().to_string(),
            });
            std::fs::write(dir.join(RUN_MARKER), marker.to_string()).expect("the marker");
        }
    }

    /// The token the session wrapper is handed: the word after `htui-session`.
    fn token_of(wrapped: &Wrapped) -> String {
        let command = wrapped.local.args.last().expect("a command string");
        let (_, rest) = command
            .split_once(" htui-session ")
            .expect("the session wrapper");
        rest.split(' ').next().expect("a token").to_owned()
    }

    /// The processes of group `pgid` that are still running (not zombies).
    fn running_in_group(pgid: u32) -> Vec<u32> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir("/proc")
            .expect("/proc")
            .filter_map(Result::ok)
        {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some((_, rest)) = stat.rsplit_once(')') else {
                continue;
            };
            let fields: Vec<&str> = rest.split_whitespace().collect();
            let running = !matches!(fields.first(), Some(&("Z" | "X")));
            if running && fields.get(2).and_then(|pgrp| pgrp.parse::<u32>().ok()) == Some(pgid) {
                found.push(pid);
            }
        }
        found
    }

    async fn await_group_gone(pgid: u32) {
        let deadline = tokio::time::Instant::now() + WINDOW;
        loop {
            let left = running_in_group(pgid);
            if left.is_empty() {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "group {pgid} still runs {left:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// SIGKILL to the local client's whole group: the remote runs on.
    fn sigkill_client(spawned: &Spawned) {
        let pid = spawned.pid().expect("the client runs");
        let status = Command::new("kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .status()
            .expect("kill");
        assert!(status.success(), "{status:?}");
    }

    /// Kills group `pgid` by hand, ignoring a group already gone.
    fn kill_group(pgid: u32) {
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{pgid}")])
            .stderr(Stdio::null())
            .status();
    }

    /// A session of `host`'s `run` running `sleep 1000` on the remote: its token, client and group.
    async fn sleeping(rig: &Rig, host: &SshHost, run: RunId) -> (String, Spawned, u32) {
        let session = host.session(run).expect("a session");
        let wrapped = session
            .decorator
            .wrap(&sh("sleep 1000"), Path::new("."), true)
            .expect("wrap");
        let token = token_of(&wrapped);
        let spawned = spawn_wrapped(wrapped).await.expect("spawn");
        let group = rig.group(run, &token).await;
        (token, spawned, group)
    }

    /// `path`'s modification time set an hour back: recorded well before an open's sweep mark,
    /// whatever the file system's timestamp grain (the sweep spares a pid file as new as it).
    fn backdate(path: &Path) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| {
                file.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
            })
            .expect("backdated");
    }

    /// The sweep marks left in `dir`.
    fn marks_in(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .expect("the dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".sweep"))
            .collect()
    }

    // -----------------------------------------------------------------------------------------
    // P23: the home check
    // -----------------------------------------------------------------------------------------

    #[tokio::test]
    async fn a_long_home_is_refused_before_anything_is_made() {
        let rig = Rig::under(&"l".repeat(40));
        let host = rig.host().await;
        let run = new_run();
        let err = host.open(&h(), run).await.expect_err("too long a home");
        assert_eq!(err, ssh_run_path_too_long(&dest(), &rig.home(), 36));
        assert!(!rig.fake.home(HOST).join(RUNS_DIR).exists(), "nothing made");
        assert_eq!(rig.calls_with("htui-up"), 0, "no upload");
        assert!(!rig.local(run).exists());
        assert_eq!(host.held(), Vec::<RunId>::new());
    }

    #[tokio::test]
    async fn a_home_holding_a_space_is_refused_before_anything_is_made() {
        let rig = Rig::under("a b");
        assert!(rig.home().len() <= 36, "{}", rig.home());
        let host = rig.host().await;
        let run = new_run();
        let err = host.open(&h(), run).await.expect_err("a space");
        assert_eq!(err, ssh_home_refused(&dest(), &rig.home()));
        assert!(!rig.fake.home(HOST).join(RUNS_DIR).exists(), "nothing made");
        assert_eq!(rig.calls_with("htui-up"), 0, "no upload");
        assert!(!rig.local(run).exists());
    }

    // -----------------------------------------------------------------------------------------
    // P28: the first open of a run
    // -----------------------------------------------------------------------------------------

    #[tokio::test]
    async fn the_first_open_uploads_the_helper_once_and_makes_the_runs_places_private() {
        use std::os::unix::fs::PermissionsExt as _;

        let rig = Rig::new();
        assert!(rig.home().len() <= 36, "{}", rig.home());
        let host = rig.host().await;
        let (one, two) = (new_run(), new_run());
        host.open(&h(), one).await.expect("the run opens");
        host.open(&h(), two).await.expect("another run opens");
        assert_eq!(rig.calls_with("htui-up"), 1, "{:?}", rig.fake.calls());
        assert_eq!(
            rig.calls_with("htui-hash"),
            2,
            "hashed before and after the one upload"
        );

        let mode = |path: &Path| {
            std::fs::symlink_metadata(path)
                .expect("there")
                .permissions()
                .mode()
                & 0o777
        };
        for run in [one, two] {
            assert_eq!(mode(&rig.dir_path(run)), 0o700);
            assert_eq!(mode(&rig.local(run)), 0o700);
            let marker: serde_json::Value = serde_json::from_str(
                &std::fs::read_to_string(rig.run_dir(run).join(RUN_MARKER)).expect("marker"),
            )
            .expect("JSON");
            assert_eq!(marker["server"], SERVER_A);
            assert_eq!(marker["run"], run.to_string());
        }
        assert_eq!(host.held(), {
            let mut runs = vec![one, two];
            runs.sort_unstable();
            runs
        });

        // The launcher runs the helper by its absolute path.
        let helper = format!("{}/{}", rig.home(), rig.helper().await.remote_path());
        let wrapped = host
            .session(one)
            .expect("a session")
            .decorator
            .wrap(&sh("true"), Path::new("."), true)
            .expect("wrap");
        let command = wrapped.local.args.last().expect("a command string");
        assert!(
            command.contains(&format!(" {} target-session ", quote(&helper))),
            "{command}"
        );
    }

    #[tokio::test]
    async fn the_first_open_kills_a_previous_processes_group_and_removes_its_socket() {
        let rig = Rig::new();
        let run = new_run();
        let token = "0123456789ab";
        // A previous process's session: a group recorded under the session wrapper, its socket.
        let command = format!(
            "sh -c {} htui-session {token} {} . sleep 1000",
            quote(SSH_SESSION_WRAPPER),
            quote(&rig.dir(run))
        );
        let mut client = Command::new(rig.fake.program())
            .arg(HOST)
            .arg(command)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the fake ssh");
        let group = rig.group(run, token).await;
        std::fs::write(rig.sock(run, token), "").expect("its socket");
        backdate(&rig.pid_file(run, token));

        let host = rig.host().await;
        host.open(&h(), run).await.expect("the run opens");
        await_group_gone(group).await;
        assert!(
            rig.sock(run, token).symlink_metadata().is_err(),
            "socket removed"
        );
        assert!(!rig.pid_file(run, token).exists());
        assert_eq!(
            marks_in(&rig.dir_path(run)),
            Vec::<String>::new(),
            "no mark left"
        );
        let _ = client.kill();
        let _ = client.wait();
    }

    #[tokio::test]
    async fn the_first_open_discovers_this_servers_runs_and_drops_stale_kill_marks() {
        let rig = Rig::new();
        let (run, ours, theirs) = (new_run(), new_run(), new_run());
        rig.marker_by_hand(ours, SERVER_A);
        rig.marker_by_hand(theirs, SERVER_B);
        let marks = rig.fake.home(HOST).join(".cache/htui/run");
        std::fs::create_dir_all(&marks).expect("the pid dir");
        let stale = marks.join("htui-exec-old.pid.killed");
        let young = marks.join("htui-exec-new.pid.killed");
        for mark in [&stale, &young] {
            std::fs::write(mark, "").expect("a mark");
        }
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .and_then(|file| {
                file.set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 3600))
            })
            .expect("aged");

        let host = rig.host().await;
        host.open(&h(), run).await.expect("the run opens");
        let mut want = vec![run, ours];
        want.sort_unstable();
        assert_eq!(
            host.held(),
            want,
            "this server's other run is held, another's is not"
        );
        assert!(!stale.exists(), "a mark older than an hour goes");
        assert!(young.exists(), "a young mark stays");

        // Once per target per process.
        assert_eq!(rig.calls_with("htui-discover"), 1, "{:?}", rig.fake.calls());
        host.open(&h(), new_run()).await.expect("another run opens");
        assert_eq!(rig.calls_with("htui-discover"), 1, "{:?}", rig.fake.calls());

        // A discovered run is released as an opened one is.
        host.release(ours).await.expect("released");
        assert!(!rig.run_dir(ours).exists());
        assert!(
            rig.run_dir(theirs).join(RUN_MARKER).is_file(),
            "another server's stays"
        );
        assert!(!host.held().contains(&ours));
    }

    #[tokio::test]
    async fn concurrent_first_opens_sweep_once_and_a_later_open_is_two_execs() {
        let rig = Rig::new();
        let host = rig.host().await;
        let run = new_run();
        let binding = h();
        let (a, b) = tokio::join!(host.open(&binding, run), host.open(&binding, run));
        a.expect("one opens");
        b.expect("the other opens");
        assert_eq!(rig.calls_with("htui-sweep"), 1, "{:?}", rig.fake.calls());

        // The sweep's mark, then the sweep (A-M1): the live list is taken between the two.
        let before = rig.fake.calls().len();
        host.open(&h(), run).await.expect("open again");
        assert_eq!(rig.fake.calls().len(), before + 2, "{:?}", rig.fake.calls());
        assert_eq!(rig.calls_with("htui-sweep"), 2);
    }

    // -----------------------------------------------------------------------------------------
    // P27: the live-token rule at open
    // -----------------------------------------------------------------------------------------

    #[tokio::test]
    async fn an_open_kills_a_dropped_sessions_group_and_spares_a_live_one() {
        let rig = Rig::new();
        let host = rig.host().await;
        let run = new_run();
        host.open(&h(), run).await.expect("the run opens");
        let (dead, client, dead_group) = sleeping(&rig, &host, run).await;
        let (live, mut held, live_group) = sleeping(&rig, &host, run).await;
        assert!(
            rig.sock(run, &dead).symlink_metadata().is_ok(),
            "the forward is there"
        );
        // The link drops: the local client dies and its `Spawned` goes, without a kill.
        sigkill_client(&client);
        drop(client);
        backdate(&rig.pid_file(run, &dead));
        assert!(
            !running_in_group(dead_group).is_empty(),
            "the remote runs on"
        );

        host.open(&h(), run).await.expect("open again");
        await_group_gone(dead_group).await;
        assert!(
            rig.sock(run, &dead).symlink_metadata().is_err(),
            "its socket goes"
        );
        assert!(
            !running_in_group(live_group).is_empty(),
            "the live session survives"
        );
        assert!(rig.sock(run, &live).symlink_metadata().is_ok());

        held.kill_tree().await.expect("kill");
        let _ = held.wait().await;
        kill_group(live_group);
        await_group_gone(live_group).await;
    }

    /// The open's sweep makes its own mark before it takes the live list (A-M1): a session that
    /// records its group once the mark is made, its token in no list the sweep is handed, is
    /// spared, while a dead one recorded before is killed. An ssh program around the fake
    /// records the sibling right after the mark's call, so the window is driven, not raced.
    #[tokio::test]
    async fn a_session_recorded_after_the_sweeps_mark_survives_the_open() {
        let rig = Rig::new();
        let run = new_run();
        let start = |what: &str| {
            Command::new("setsid")
                .args(["sleep", "1000"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap_or_else(|error| panic!("{what}: {error}"))
        };
        let mut old = start("the dead session");
        let mut sibling = start("the sibling");
        let (old_group, sibling_group) = (old.id(), sibling.id());
        std::fs::create_dir_all(rig.dir_path(run)).expect("the run's .htui");
        std::fs::write(rig.pid_file(run, "aaaaaaaaaaaa"), format!("{old_group}\n"))
            .expect("the dead session's pid file");
        backdate(&rig.pid_file(run, "aaaaaaaaaaaa"));
        let late = rig.pid_file(run, "bbbbbbbbbbbb");

        let program = rig.scratch.path().join("w").join("ssh");
        std::fs::create_dir_all(program.parent().expect("a parent")).expect("its dir");
        crate::write_executable::write_executable(
            &program,
            format!(
                "#!/bin/sh\nfor a; do last=$a; done\n'{fake}' \"$@\"\ns=$?\n\
                 case $last in *htui-sweep*) ;; *.sweep-*) echo {sibling_group} >'{late}' ;; esac\n\
                 exit $s\n",
                fake = rig.fake.program().display(),
                late = late.display(),
            ),
        );
        let host = SshHost::new(
            SshCli::at(&program).with_control_dir(rig.scratch.path().join("c")),
            box_a(),
            SERVER_A,
            rig.helper().await,
        )
        .with_sessions(SshSessions {
            relay: Some(rig.relay_source()),
            run_dirs: rig.run_dirs.clone(),
            driver: DRIVER.to_owned(),
        });

        host.open(&h(), run).await.expect("the run opens");
        await_group_gone(old_group).await;
        assert!(late.exists(), "the sibling recorded after the mark's call");
        assert!(
            !running_in_group(sibling_group).is_empty(),
            "the sibling recorded after the mark survives"
        );
        assert_eq!(
            marks_in(&rig.dir_path(run)),
            Vec::<String>::new(),
            "no mark left"
        );
        let calls: Vec<String> = rig
            .fake
            .calls()
            .iter()
            .filter_map(|call| call.last().cloned())
            .collect();
        let marked = calls.iter().position(|call| call.contains(".sweep-"));
        let swept = calls.iter().position(|call| call.contains("htui-sweep"));
        assert!(
            matches!((marked, swept), (Some(m), Some(s)) if m < s),
            "the mark's call comes before the sweep's: {calls:?}"
        );

        kill_group(sibling_group);
        let _ = old.wait();
        let _ = sibling.wait();
    }

    #[tokio::test]
    async fn a_kill_before_the_pid_file_then_an_open_leaves_nothing_running() {
        let rig = Rig::new();
        let host = rig.host().await;
        let run = new_run();
        host.open(&h(), run).await.expect("the run opens");
        let wrapped = host
            .session(run)
            .expect("a session")
            .decorator
            .wrap(&sh("touch ran; sleep 1000"), Path::new("."), true)
            .expect("wrap");
        let token = token_of(&wrapped);
        let remote = Arc::clone(&wrapped.remote);
        remote.kill().await.expect("the kill");
        let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
        let status = tokio::time::timeout(WINDOW, spawned.wait())
            .await
            .expect("the client ends")
            .expect("wait");
        assert_eq!(status.code(), Some(137), "{:?}", spawned.stderr_tail());
        drop(spawned);
        drop(remote);

        host.open(&h(), run).await.expect("open again");
        assert!(
            !rig.fake.home(HOST).join("ran").exists(),
            "the command never ran"
        );
        assert!(!rig.pid_file(run, &token).exists());
        assert!(
            !rig.dir_path(run)
                .join(format!("htui-exec-{token}.pid.killed"))
                .exists(),
            "the mark was honoured"
        );
    }

    // -----------------------------------------------------------------------------------------
    // P28: release
    // -----------------------------------------------------------------------------------------

    #[tokio::test]
    async fn release_kills_a_live_group_removes_the_run_and_forgets_its_tokens() {
        let rig = Rig::new();
        let host = rig.host().await;
        let run = new_run();
        host.open(&h(), run).await.expect("the run opens");
        let (_, mut spawned, group) = sleeping(&rig, &host, run).await;
        assert_eq!(host.tokens().live(run).len(), 1);

        host.release(run).await.expect("released");
        await_group_gone(group).await;
        assert!(!rig.run_dir(run).exists(), "the run dir goes");
        assert!(!rig.local(run).exists(), "the local ssh-<run> goes");
        assert!(
            host.tokens().live(run).is_empty(),
            "its tokens are forgotten"
        );
        assert_eq!(host.held(), Vec::<RunId>::new());
        assert!(host.session(run).is_none(), "a released run has no session");
        let _ = tokio::time::timeout(WINDOW, spawned.wait()).await;
    }

    // -----------------------------------------------------------------------------------------
    // P24: a session's place
    // -----------------------------------------------------------------------------------------

    #[tokio::test]
    async fn a_session_mints_a_new_address_per_call_under_the_runs_directory() {
        let rig = Rig::new();
        let host = rig.host().await;
        let run = new_run();
        assert!(host.session(run).is_none(), "a run not opened has none");
        host.open(&h(), run).await.expect("the run opens");
        let helper = format!("{}/{}", rig.home(), rig.helper().await.remote_path());
        let dir = rig.dir(run);

        let one = host.session(run).expect("a session");
        let two = host.session(run).expect("another");
        let (a, b) = (one.relay.expect("a relay"), two.relay.expect("a relay"));
        assert_ne!(a.address, b.address);
        for view in [&a, &b] {
            assert_eq!(view.binary, helper);
            let sid = view
                .address
                .strip_prefix(&format!("{dir}/"))
                .and_then(|rest| rest.strip_suffix(".addr"))
                .unwrap_or_else(|| panic!("{} is not under {dir}", view.address));
            assert_eq!(sid.len(), 12, "{sid}");
            assert!(sid.bytes().all(|byte| byte.is_ascii_hexdigit()), "{sid}");
        }
        assert_eq!(
            one.mcp_dir,
            Some(MountedDir {
                here: rig.local(run),
                there: PathBuf::from(format!("{dir}/cfg")),
            })
        );
        assert_eq!(one.decorator.describe(), format!("{} over ssh", dest()));
    }

    #[tokio::test]
    async fn a_session_has_no_relay_when_the_source_fails_and_none_without_sessions() {
        let rig = Rig::new();
        let failing: RelaySource = Arc::new(|| Err("the relay did not bind".to_owned()));
        let host = rig.host_with(SERVER_A, Some(failing)).await;
        let run = new_run();
        host.open(&h(), run).await.expect("the run opens");
        let session = host.session(run).expect("a session");
        assert!(session.relay.is_none());

        let none = rig.host_with(SERVER_A, None).await;
        none.open(&h(), run).await.expect("the run opens");
        assert!(none.session(run).expect("a session").relay.is_none());

        let bare = SshHost::new(rig.cli(), box_a(), SERVER_A, rig.helper().await);
        bare.open(&h(), run).await.expect("the run opens");
        assert!(
            bare.session(run).is_none(),
            "no sessions without with_sessions"
        );
    }

    // -----------------------------------------------------------------------------------------
    // D1: not reachable from this box
    // -----------------------------------------------------------------------------------------

    #[tokio::test]
    async fn an_open_that_cannot_reach_the_target_names_this_box() {
        type Setup = Box<dyn Fn(&FakeSsh)>;
        let cases: [(Setup, String); 3] = [
            (
                Box::new(|fake: &FakeSsh| fake.unreachable(HOST)),
                ssh_unreachable(
                    &dest(),
                    "ssh: connect to host h port 22: Connection refused",
                ),
            ),
            (
                Box::new(|fake: &FakeSsh| {
                    fake.fail_next(HOST, 255, "dev@h: Permission denied (publickey).\n");
                }),
                ssh_auth_refused(&dest()),
            ),
            (
                Box::new(|fake: &FakeSsh| {
                    fake.fail_next(HOST, 255, "Host key verification failed.\n");
                }),
                ssh_host_key_unknown(&dest()),
            ),
        ];
        for (setup, why) in cases {
            let rig = Rig::new();
            let host = rig.host().await;
            setup(&rig.fake);
            let err = host.open(&h(), new_run()).await.expect_err("not reachable");
            assert_eq!(err, target_unreachable_from(DRIVER, &why));
            assert_eq!(host.held(), Vec::<RunId>::new());
        }
    }
}
