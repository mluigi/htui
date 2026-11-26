//! MOD-131 M1 T6: the ssh channel against a **real** `sshd`, the twin of `ssh_channel`, which
//! pins the same behaviour over the fake ssh CLI.
//!
//! `#[ignore]` by default: every case starts a user-level `sshd`
//! ([`Sshd`](htui_agent::ssh::testkit::Sshd)) on a free `127.0.0.1` port and reaches it with
//! `ssh`. A box without `sshd`, `ssh` or `ssh-keygen` **skips** each case with the reason
//! printed. Run them where they are:
//!
//! ```text
//! cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^ssh_live::/)'
//! ```
//!
//! (`HTUI_TEST_SSHD` names the `sshd`, read and never set.) Under nextest they share the
//! single-thread `live-docker-ssh` group (`.config/nextest.toml`); under `cargo test` the module's
//! `ONE_AT_A_TIME` lock serialises them.
//!
//! The remote is this box and this user, so a case reads the remote's processes in `/proc`
//! here, and writes only under its own scratch directory. What it pins, which the fake can only
//! assume:
//!
//! - plan P2: the base options, the wrapper and its quoting pass a real login shell;
//! - plan P5: the command sshd starts leads its group, so the kill exec after a deadline, or
//!   after the local client was killed, leaves nothing of it running; killing the client alone
//!   does not;
//! - plan P8 step 5 (D4): a forward of a fresh socket works on a default sshd and is refused,
//!   with the setting named, by one that disallows stream-local forwarding; a stale socket
//!   blocks its own path only;
//! - plan P4: ssh's real words for an unknown or changed host key, a refused key and a closed
//!   port are classified.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use htui_agent::shell::quote;
use htui_agent::ssh::channel::{SshChannel, command_string, kill_command};
use htui_agent::ssh::cli::SshCli;
use htui_agent::ssh::testkit::{HOST_KEY_ALIAS, Sshd};
use htui_agent::ssh::{
    SshDest, ssh_auth_refused, ssh_forwarding_refused, ssh_host_key_changed, ssh_host_key_unknown,
    ssh_unreachable,
};
use htui_agent::target_channel::{
    ChannelError, ExecOutput, ExecSpec, KILL_TIMEOUT, StdinFrom, StdoutTo, TargetChannel,
};

/// One case at a time under `cargo test`: each starts a daemon, and the kill cases read this
/// box's processes.
static ONE_AT_A_TIME: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The deadline of every exec but the one the deadline case times out.
const EXEC_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a killed command's processes may take to disappear.
const SETTLE: Duration = Duration::from_secs(10);

/// A daemon started with `settings` and the scratch directory it lives in; `None`, with the
/// reason printed, when this box has no ssh to start.
fn sshd_or_skip(case: &str, settings: &[&str]) -> Option<(tempfile::TempDir, Sshd)> {
    let scratch = tempfile::tempdir().expect("scratch");
    match Sshd::start_with(scratch.path().join("sshd"), settings) {
        Ok(sshd) => Some((scratch, sshd)),
        Err(why) => {
            eprintln!("{case}: skipped: {why}");
            None
        }
    }
}

fn spec(argv: &[&str]) -> ExecSpec {
    ExecSpec {
        verb: "probe",
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: EXEC_TIMEOUT,
    }
}

fn channel(sshd: &Sshd) -> SshChannel {
    SshChannel::new(sshd.cli(), sshd.dest(), ".".to_owned())
}

/// `printf %s <text>` through `channel`: what the command printed.
async fn echo(channel: &SshChannel, text: &str) -> String {
    let out = channel
        .exec(&spec(&["printf", "%s", text]))
        .await
        .expect("printf runs");
    assert!(out.ok(), "{out:?}");
    out.stdout
}

#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn an_exec_round_trips_through_a_real_login_shell() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some((scratch, sshd)) = sshd_or_skip("an_exec_round_trips_through_a_real_login_shell", &[])
    else {
        return;
    };
    let channel = channel(&sshd);

    // The command starts in the login directory, `$HOME` there; its stdout, stderr and exit
    // come back, the wrapper's lines stripped.
    let out = channel
        .exec(&spec(&[
            "sh",
            "-c",
            "pwd -P; cd \"$HOME\" && pwd -P; echo said >&2; exit 3",
        ]))
        .await
        .unwrap_or_else(|err| panic!("exec: {err}\n{}", sshd.log()));
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{out:?}");
    assert_eq!(lines[0], lines[1], "the login directory is $HOME: {out:?}");
    assert_eq!(out.stderr, "said\n", "{out:?}");
    assert_eq!(out.code, Some(3));

    // A stderr without a final newline: the exit line glued to it is still the wrapper's.
    for code in [255, 1] {
        let script = format!("printf x >&2; exit {code}");
        let out = channel
            .exec(&spec(&["sh", "-c", &script]))
            .await
            .unwrap_or_else(|err| panic!("{code}: the command's answer, got {err}"));
        assert_eq!(
            (out.code, out.stderr.as_str()),
            (Some(code), "x"),
            "{out:?}"
        );
    }

    // Every byte of an awkward argument arrives as one word, through the login shell and `sh`.
    for awkward in [
        "a'b \"c\" $d `e` \\f",
        "it's \"$HOME\" `id`\n",
        "  leading and trailing  ",
        "*; rm -rf nothing; $(false) | &",
        "",
    ] {
        assert_eq!(echo(&channel, awkward).await, awkward, "{awkward:?}");
    }

    // Stdin from a file at an offset, and stdout to a file.
    let input = scratch.path().join("input");
    std::fs::write(&input, b"HEADER-TO-SKIP\npayload bytes\n").expect("input");
    let target = scratch.path().join("out.bin");
    let mut cat = spec(&["cat"]);
    cat.stdin = StdinFrom::File {
        path: input,
        offset: 15,
    };
    cat.stdout = StdoutTo::File {
        path: target.clone(),
        cap: 1024,
    };
    let out = channel.exec(&cat).await.expect("cat runs");
    assert!(out.ok(), "{out:?}");
    assert_eq!(
        std::fs::read(&target).expect("the file"),
        b"payload bytes\n"
    );

    // A program that is not there is named, not a 127.
    match channel.exec(&spec(&["no-such-program-here"])).await {
        Err(ChannelError::Spawn(said)) => {
            assert!(said.contains("no-such-program-here"), "{said}");
        }
        other => panic!("expected Spawn, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn a_deadline_kill_leaves_no_remote_process() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some((scratch, sshd)) = sshd_or_skip("a_deadline_kill_leaves_no_remote_process", &[])
    else {
        return;
    };
    let group_file = scratch.path().join("group");
    let mut sleeper = spec(&["sh", "-c", &group_then_sleep(&group_file)]);
    sleeper.verb = "sleeper";
    sleeper.timeout = Duration::from_secs(3);
    let started = Instant::now();
    let err = channel(&sshd)
        .exec(&sleeper)
        .await
        .expect_err("the sleeper times out");
    assert!(
        matches!(
            err,
            ChannelError::TimedOut {
                verb: "sleeper",
                ..
            }
        ),
        "{err:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3) + Duration::from_secs(5) + KILL_TIMEOUT,
        "{:?}",
        started.elapsed()
    );
    let group = read_group(&group_file).await;
    assert_group_gone(&group).await;
}

#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn a_killed_client_leaves_the_command_until_the_kill_exec() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some((scratch, sshd)) = sshd_or_skip(
        "a_killed_client_leaves_the_command_until_the_kill_exec",
        &[],
    ) else {
        return;
    };
    let cli = sshd.cli();
    let dest = sshd.dest();

    // The client SIGKILLed on its own: the command runs on.
    let group_file = scratch.path().join("group");
    let token = format!("live{}", std::process::id());
    let argv = [
        "sh".to_owned(),
        "-c".to_owned(),
        group_then_sleep(&group_file),
    ];
    let mut client = Command::new(cli.program())
        .args(cli.exec_argv(&dest, &[], &command_string(&token, ".", &argv)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("ssh starts");
    let group = read_group(&group_file).await;
    client.kill().expect("SIGKILL the client");
    client.wait().expect("the client is reaped");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !live_members(&group).is_empty(),
        "the command died with its client: plan P5 assumes it does not"
    );

    // The channel's kill exec for its token ends the whole group.
    let out = Command::new(cli.program())
        .args(cli.exec_argv(&dest, &[], &kill_command(&token)))
        .stdin(Stdio::null())
        .output()
        .expect("the kill exec runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_group_gone(&group).await;
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let pid_dir = home.join(".cache/htui/run");
    assert!(
        !pid_dir.join(format!("htui-exec-{token}.pid")).exists(),
        "the kill removed the pid file"
    );
    assert!(
        !Path::new(&format!("/tmp/htui-exec-{token}.pid")).exists(),
        "nothing in the shared /tmp"
    );
    let mode = std::fs::metadata(&pid_dir)
        .expect("the pid dir")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700, "{mode:o}");

    // A dropped exec kills its local client, and its guard sends the kill exec itself.
    let group_file = scratch.path().join("group-dropped");
    let sleeper = spec(&["sh", "-c", &group_then_sleep(&group_file)]);
    let channel = channel(&sshd);
    {
        let exec = channel.exec(&sleeper);
        tokio::pin!(exec);
        let deadline = Instant::now() + SETTLE;
        while !group_file.exists() {
            assert!(Instant::now() < deadline, "the command never started");
            tokio::select! {
                out = &mut exec => panic!("the sleeper ended: {out:?}"),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    }
    let group = read_group(&group_file).await;
    let deadline = Instant::now() + KILL_TIMEOUT + SETTLE;
    while !live_members(&group).is_empty() {
        assert!(
            Instant::now() < deadline,
            "group {group} outlived the dropped exec: {:?}",
            live_members(&group)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn the_forwarding_check_passes_by_default_and_is_refused_when_disallowed() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let case = "the_forwarding_check_passes_by_default_and_is_refused_when_disallowed";
    let Some((scratch, sshd)) = sshd_or_skip(case, &[]) else {
        return;
    };
    let local = scratch.path().join("l.sock");
    let _listener = UnixListener::bind(&local).expect("bind");
    let out = forwarding_check(&sshd, &unique_remote(), &local)
        .await
        .unwrap_or_else(|err| panic!("the forward: {err}\n{}", sshd.log()));
    assert!(out.ok(), "the forwarded socket is there: {out:?}");
    drop(sshd);

    let Some((_scratch, refusing)) = sshd_or_skip(case, &["AllowStreamLocalForwarding no"]) else {
        return;
    };
    match forwarding_check(&refusing, &unique_remote(), &local).await {
        Err(ChannelError::Unreachable(said)) => {
            assert_eq!(said, ssh_forwarding_refused(&refusing.dest()));
            assert!(said.contains("AllowStreamLocalForwarding"), "{said}");
        }
        other => panic!("expected the forward refused, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn a_stale_remote_socket_does_not_block_a_fresh_unique_path() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some((scratch, sshd)) = sshd_or_skip(
        "a_stale_remote_socket_does_not_block_a_fresh_unique_path",
        &[],
    ) else {
        return;
    };
    let local = scratch.path().join("l.sock");
    let _listener = UnixListener::bind(&local).expect("bind");
    // A socket left by a forward whose session died: bound, then nobody listening.
    let stale = unique_remote();
    drop(UnixListener::bind(&stale).expect("bind the stale socket"));
    let _stale_gone = RemoveOnDrop(PathBuf::from(&stale));
    assert!(Path::new(&stale).exists());

    // sshd does not unlink it (`StreamLocalBindUnlink no` by default): its own path is refused...
    match forwarding_check(&sshd, &stale, &local).await {
        Err(ChannelError::Unreachable(said)) => {
            assert_eq!(said, ssh_forwarding_refused(&sshd.dest()));
        }
        other => panic!("expected the stale path refused, got {other:?}"),
    }
    // ...and a fresh path beside it is not.
    let fresh = unique_remote();
    let out = forwarding_check(&sshd, &fresh, &local)
        .await
        .unwrap_or_else(|err| panic!("the fresh forward: {err}\n{}", sshd.log()));
    assert!(out.ok(), "{out:?}");
    assert!(!Path::new(&fresh).exists(), "the check removed its socket");
}

#[tokio::test]
#[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
async fn sshs_real_failures_are_classified() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let Some((_scratch, sshd)) = sshd_or_skip("sshs_real_failures_are_classified", &[]) else {
        return;
    };
    let dest = sshd.dest();
    let unreachable = |result: Result<ExecOutput, ChannelError>| match result {
        Err(ChannelError::Unreachable(said)) => said,
        other => panic!("expected Unreachable, got {other:?}"),
    };
    let through = |cli: SshCli, dest: SshDest| SshChannel::new(cli, dest, ".".to_owned());

    let said = unreachable(
        through(sshd.cli_with_unknown_host_key(), dest.clone())
            .exec(&spec(&["true"]))
            .await,
    );
    assert_eq!(said, ssh_host_key_unknown(&dest));

    let said = unreachable(
        through(sshd.cli_with_changed_host_key(), dest.clone())
            .exec(&spec(&["true"]))
            .await,
    );
    assert_eq!(said, ssh_host_key_changed(&dest));

    let said = unreachable(
        through(sshd.cli_with_refused_key(), dest.clone())
            .exec(&spec(&["true"]))
            .await,
    );
    assert_eq!(said, ssh_auth_refused(&dest));

    // A port nothing listens on: ssh's own line, named.
    let closed = std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port();
    let to_closed = SshDest {
        port: Some(closed),
        ..dest.clone()
    };
    let said = unreachable(
        through(sshd.cli(), to_closed.clone())
            .exec(&spec(&["true"]))
            .await,
    );
    assert_eq!(
        said,
        ssh_unreachable(
            &to_closed,
            &format!("ssh: connect to host 127.0.0.1 port {closed}: Connection refused")
        )
    );
    assert!(!said.contains(HOST_KEY_ALIAS), "{said}");

    // And the client that logs in still does.
    assert_eq!(echo(&channel(&sshd), "ok").await, "ok");
}

/// D4's check, as the probe runs it: one exec carrying a forward of `remote` to `local` that
/// tests the socket is there and removes it.
async fn forwarding_check(
    sshd: &Sshd,
    remote: &str,
    local: &Path,
) -> Result<ExecOutput, ChannelError> {
    channel(sshd)
        .with_forward(remote.to_owned(), local.to_path_buf())
        .exec(&spec(&[
            "sh",
            "-c",
            "test -S \"$1\"; s=$?; rm -f \"$1\"; exit $s",
            "htui-fwd",
            remote,
        ]))
        .await
}

/// A fresh `/tmp/htui-fwd-<uuid>.sock`, as the probe names its forward.
fn unique_remote() -> String {
    format!("/tmp/htui-fwd-{}.sock", uuid::Uuid::new_v4().simple())
}

/// A script that writes its process group to `file` (whole, through a rename), then sleeps in
/// the background and the foreground.
fn group_then_sleep(file: &Path) -> String {
    let file = quote(&file.display().to_string());
    format!("cut -d' ' -f5 /proc/$$/stat > {file}.tmp; mv {file}.tmp {file}; sleep 300 & sleep 300")
}

/// The group a [`group_then_sleep`] wrote, once it did.
async fn read_group(file: &Path) -> String {
    let deadline = Instant::now() + SETTLE;
    loop {
        if let Ok(group) = std::fs::read_to_string(file) {
            return group.trim().to_owned();
        }
        assert!(Instant::now() < deadline, "the command never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The members of group `group` `pgrep -g` lists that are not zombies (a killed group's
/// orphans wait for a reaper that may be slow in a container).
fn live_members(group: &str) -> Vec<String> {
    let out = Command::new("pgrep")
        .args(["-g", group])
        .stdin(Stdio::null())
        .output()
        .expect("pgrep runs");
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .filter(|pid| alive(pid))
        .map(str::to_owned)
        .collect()
}

/// No live member of group `group` is left within [`SETTLE`].
async fn assert_group_gone(group: &str) {
    let deadline = Instant::now() + SETTLE;
    loop {
        let left = live_members(group);
        if left.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "group {group} outlived the kill: {left:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn alive(pid: &str) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
        Err(_) => false,
    }
}

/// Removes a file when dropped, whatever the case did.
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// MOD-131 M2 T8 (plan P22, P23, P27): agent sessions over a real `sshd`, the twins of
/// `ssh_launch` and `ssh_host::sessions`, which pin the same over the fake ssh CLI.
///
/// The helper is the fake one ([`write_fake_helper`]): it keeps each preamble in the login
/// directory and runs the agent, so what is pinned here is the transport (the session's own
/// connection and forward, the remote stops and the run's sweep), not the helper's setup, which
/// the `htui` crate's `ssh_live` pins with the real one. The remote is this box and this user:
/// each case works under `htui-runs/<run>` in this user's home, and the rig removes what it put
/// there (the runs, the helper's upload, the preambles), even when the case fails.
mod sessions {
    use std::collections::{BTreeMap, BTreeSet};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use chrono::Utc;
    use htui_agent::launch::{ResolvedLaunch, Spawned};
    use htui_agent::placement::{Wrapped, spawn_wrapped};
    use htui_agent::ssh::channel::SshChannel;
    use htui_agent::ssh::host::{
        HELPER_DIR, HelperBinary, RUNS_DIR, SESSION_DIR, SshHost, SshSessions,
    };
    use htui_agent::ssh::testkit::{Sshd, write_fake_helper};
    use htui_agent::target_channel::{ExecSpec, StdinFrom, StdoutTo, TargetChannel as _};
    use htui_core::model::{BoxId, RunId, Target, TargetBinding, TargetId, TargetKind};
    use serde_json::json;
    use uuid::Uuid;

    use super::{ONE_AT_A_TIME, SETTLE, alive, sshd_or_skip};

    /// The server the rig's host runs for: no run of another server is ever touched.
    const SERVER: &str = "ssh-live-sessions";

    /// The ssh target on the daemon: `localhost`, which the clients send to its port.
    fn binding() -> TargetBinding {
        let now = Utc::now();
        TargetBinding {
            target: Target {
                id: TargetId::from_uuid(Uuid::from_u128(0x7)),
                name: "live".to_owned(),
                kind: TargetKind::Ssh,
                locator: json!({ "host": "localhost" }),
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

    /// `sh -c <script>` as the launch.
    fn sh(script: &str) -> ResolvedLaunch {
        ResolvedLaunch {
            command: "sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
            env: BTreeMap::new(),
            env_remove: Vec::new(),
        }
    }

    /// A real daemon, a host with sessions over it uploading the fake helper, and this box's
    /// relay listener, which each session's forward reaches. Dropping it removes what its runs
    /// and helper left in this user's home before the daemon stops.
    struct Rig {
        host: SshHost,
        /// This box's relay: each connection through a forward is accepted here.
        relay: PathBuf,
        listener: UnixListener,
        /// The login directory, as `$HOME` there answers it.
        home: PathBuf,
        /// The runs the case opened.
        runs: Mutex<Vec<RunId>>,
        /// What the case may leave in the home that was not there before it.
        had_runs_dir: bool,
        helper_dirs: Vec<PathBuf>,
        preambles: BTreeSet<PathBuf>,
        sshd: Sshd,
        scratch: tempfile::TempDir,
    }

    impl Rig {
        /// `None`, with the reason printed, on a box without ssh.
        async fn new(case: &str) -> Option<Self> {
            let (scratch, sshd) = sshd_or_skip(case, &[])?;
            let helper = write_fake_helper(&scratch.path().join("b"));
            let helper = HelperBinary::at(&helper)
                .await
                .expect("the fake helper hashes");
            let relay = scratch.path().join("r.sock");
            let listener = UnixListener::bind(&relay).expect("the relay binds");
            listener.set_nonblocking(true).expect("non-blocking");
            let home = remote_home(&sshd).await;
            let helper_dirs = made_dirs(&home, &home.join(helper.remote_path()));
            let path = relay.to_string_lossy().into_owned();
            let host = SshHost::new(
                sshd.cli(),
                BoxId::from_uuid(Uuid::from_u128(0xa)),
                SERVER,
                helper,
            )
            .with_sessions(SshSessions {
                relay: Some(std::sync::Arc::new(move || Ok(Some(path.clone())))),
                run_dirs: scratch.path().join("sessions"),
                driver: "drv".to_owned(),
            });
            Some(Self {
                host,
                relay,
                listener,
                had_runs_dir: home.join(RUNS_DIR).exists(),
                preambles: preamble_files(&home),
                helper_dirs,
                home,
                runs: Mutex::default(),
                sshd,
                scratch,
            })
        }

        /// A new run, opened.
        async fn opened(&self) -> RunId {
            let run = RunId::from_uuid(Uuid::new_v4());
            self.runs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(run);
            self.open(run).await;
            run
        }

        /// `run` opened again (each session's open: the run's sweep).
        async fn open(&self, run: RunId) {
            self.host
                .open(&binding(), run)
                .await
                .unwrap_or_else(|err| panic!("the run opens: {err}\n{}", self.sshd.log()));
        }

        /// `<home>/htui-runs/<run>/.htui`.
        fn dir(&self, run: RunId) -> PathBuf {
            self.home
                .join(RUNS_DIR)
                .join(run.to_string())
                .join(SESSION_DIR)
        }

        fn pid_file(&self, run: RunId, token: &str) -> PathBuf {
            self.dir(run).join(format!("htui-exec-{token}.pid"))
        }

        fn sock(&self, run: RunId, token: &str) -> PathBuf {
            self.dir(run).join(format!("{token}.sock"))
        }

        /// Every `*.sock` under the run's `.htui`.
        fn sockets(&self, run: RunId) -> Vec<PathBuf> {
            std::fs::read_dir(self.dir(run))
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "sock"))
                .collect()
        }

        /// The group the session wrapper recorded for `token`, waiting for it.
        async fn group(&self, run: RunId, token: &str) -> u32 {
            let deadline = Instant::now() + SETTLE;
            loop {
                if let Some(pid) = std::fs::read_to_string(self.pid_file(run, token))
                    .ok()
                    .and_then(|text| text.trim().parse().ok())
                {
                    return pid;
                }
                assert!(
                    Instant::now() < deadline,
                    "the wrapper never recorded its group\n{}",
                    self.sshd.log()
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        /// How many connections the relay accepted since the last call.
        fn accepted(&self) -> usize {
            let mut count = 0;
            while let Ok((stream, _)) = self.listener.accept() {
                drop(stream);
                count += 1;
            }
            count
        }

        /// A session of `run` running `launch`, wrapped with stdin and spawned as the adapters
        /// spawn it: its token, the client, and the group the wrapper recorded.
        async fn session(&self, run: RunId, launch: &ResolvedLaunch) -> (String, Spawned, u32) {
            let wrapped = self
                .host
                .session(run)
                .expect("a session")
                .decorator
                .wrap(launch, Path::new("."), true)
                .expect("wrap");
            let token = token_of(&wrapped);
            let spawned = spawn_wrapped(wrapped).await.expect("the client spawns");
            let group = self.group(run, &token).await;
            (token, spawned, group)
        }

        /// Whether a connection to `socket` on the remote reaches this box's relay now.
        async fn reaches_the_relay(&self, socket: &Path) -> bool {
            let _ = self.accepted();
            let Ok(stream) = UnixStream::connect(socket) else {
                return false;
            };
            let deadline = Instant::now() + SETTLE;
            loop {
                if self.accepted() > 0 {
                    drop(stream);
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            // The runs first (their groups, if a case failed midway, are killed by hand), then
            // what the fake helper and the upload left, then `htui-runs` when the rig made it.
            for run in self
                .runs
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
            {
                let dir = self.home.join(RUNS_DIR).join(run.to_string());
                for entry in std::fs::read_dir(dir.join(SESSION_DIR))
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with("htui-exec-")
                        && name.ends_with(".pid")
                        && let Ok(group) = std::fs::read_to_string(entry.path())
                    {
                        kill_group(group.trim());
                    }
                }
                let _ = std::fs::remove_dir_all(dir);
            }
            for file in preamble_files(&self.home).difference(&self.preambles) {
                let _ = std::fs::remove_file(file);
            }
            if let Some(first) = self.helper_dirs.first() {
                let _ = std::fs::remove_dir_all(first);
            }
            for dir in self.helper_dirs.iter().skip(1) {
                let _ = std::fs::remove_dir(dir);
            }
            if !self.had_runs_dir {
                let _ = std::fs::remove_dir(self.home.join(RUNS_DIR));
            }
        }
    }

    /// The fake helper's preambles in `home`.
    fn preamble_files(home: &Path) -> BTreeSet<PathBuf> {
        std::fs::read_dir(home)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".htui-test-preamble-"))
            })
            .collect()
    }

    /// The directories above `file`, innermost first, up to (not with) `~/.cache`, that are not
    /// there yet: what the upload makes and the rig removes.
    fn made_dirs(home: &Path, file: &Path) -> Vec<PathBuf> {
        let stop = Path::new(HELPER_DIR)
            .components()
            .next()
            .map(|first| home.join(first));
        let mut made = Vec::new();
        let mut dir = file.parent().map(Path::to_path_buf);
        while let Some(at) = dir {
            if at.exists() || Some(&at) == stop.as_ref() || !at.starts_with(home) {
                break;
            }
            made.push(at.clone());
            dir = at.parent().map(Path::to_path_buf);
        }
        made
    }

    /// The daemon's login directory, as `printf %s "$HOME"` answers it there: what the host's
    /// open reads.
    async fn remote_home(sshd: &Sshd) -> PathBuf {
        let out = SshChannel::new(sshd.cli(), sshd.dest(), ".".to_owned())
            .exec(&ExecSpec {
                verb: "home",
                argv: vec![
                    "sh".to_owned(),
                    "-c".to_owned(),
                    "printf %s \"$HOME\"".to_owned(),
                ],
                stdin: StdinFrom::Null,
                stdout: StdoutTo::Tail,
                timeout: Duration::from_secs(60),
            })
            .await
            .unwrap_or_else(|err| panic!("the login directory: {err}\n{}", sshd.log()));
        assert!(out.ok(), "{out:?}");
        PathBuf::from(out.stdout)
    }

    /// The token the session wrapper is handed: the word after `htui-session`.
    fn token_of(wrapped: &Wrapped) -> String {
        let command = wrapped.local.args.last().expect("a command string");
        let (_, rest) = command
            .split_once(" htui-session ")
            .expect("the session wrapper");
        rest.split(' ').next().expect("a token").to_owned()
    }

    /// The live (not zombie) members of group `group`, from `/proc`.
    fn running_in_group(group: u32) -> Vec<String> {
        let out = Command::new("pgrep")
            .args(["-g", &group.to_string()])
            .stdin(Stdio::null())
            .output()
            .expect("pgrep runs");
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .filter(|pid| alive(pid))
            .map(str::to_owned)
            .collect()
    }

    async fn await_group_gone(group: u32) {
        let deadline = Instant::now() + SETTLE;
        loop {
            let left = running_in_group(group);
            if left.is_empty() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "group {group} outlived the kill: {left:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// SIGKILL to the local client's whole group: the link drops, the remote runs on.
    fn sigkill_client(spawned: &Spawned) {
        let pid = spawned.pid().expect("the client runs");
        kill_group(&pid.to_string());
    }

    /// SIGKILL to group `group`, ignoring one already gone.
    fn kill_group(group: &str) {
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{group}")])
            .stderr(Stdio::null())
            .status();
    }

    /// The session's stdin closed and its client awaited: the exit must be 0.
    async fn finish(mut spawned: Spawned) {
        drop(spawned.take_stdin());
        let status = tokio::time::timeout(Duration::from_secs(60), spawned.wait())
            .await
            .expect("the client ends in time")
            .expect("wait");
        assert!(status.success(), "{status:?}: {:?}", spawned.stderr_tail());
    }

    /// P27: `kill()` (an adapter's `kill_tree`) ends the session's whole group on the remote
    /// through an exec of its own, and removes its pid file and its forward's socket.
    #[tokio::test]
    #[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
    async fn a_sessions_group_dies_by_its_kill() {
        let _turn = ONE_AT_A_TIME.lock().await;
        let Some(rig) = Rig::new("a_sessions_group_dies_by_its_kill").await else {
            return;
        };
        let run = rig.opened().await;
        let (token, mut spawned, group) =
            rig.session(run, &sh("sleep 1000 & sleep 1000; wait")).await;
        assert!(running_in_group(group).len() >= 2, "{group}");
        assert!(
            rig.sock(run, &token).symlink_metadata().is_ok(),
            "sshd made the session's forward"
        );

        spawned.kill_tree().await.expect("the kill");
        await_group_gone(group).await;
        assert!(!rig.pid_file(run, &token).exists(), "the pid file goes");
        assert!(
            rig.sock(run, &token).symlink_metadata().is_err(),
            "the kill removed the socket"
        );
        let _ = tokio::time::timeout(SETTLE, spawned.wait()).await;
        drop(spawned);
        rig.host.release(run).await.expect("the run is released");
        assert!(!rig.dir(run).exists());
    }

    /// P27, the live-token rule: the local client SIGKILLed (a dropped link) leaves the agent
    /// running on the remote; the run's next open kills its group and leaves no socket file
    /// under `.htui`, while a live session of the same run is spared.
    #[tokio::test]
    #[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
    async fn a_killed_client_leaves_the_agent_until_the_runs_next_open() {
        let _turn = ONE_AT_A_TIME.lock().await;
        let Some(rig) = Rig::new("a_killed_client_leaves_the_agent_until_the_runs_next_open").await
        else {
            return;
        };
        let run = rig.opened().await;
        let (dead, client, dead_group) = rig.session(run, &sh("sleep 1000")).await;
        let (live, mut held, live_group) = rig.session(run, &sh("sleep 1000")).await;

        sigkill_client(&client);
        drop(client);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            !running_in_group(dead_group).is_empty(),
            "the agent died with its client: plan P27 assumes it does not"
        );
        assert_eq!(rig.host.tokens().live(run), std::slice::from_ref(&live));

        rig.open(run).await;
        await_group_gone(dead_group).await;
        assert!(!rig.pid_file(run, &dead).exists());
        assert!(
            !running_in_group(live_group).is_empty(),
            "the live session survives the sweep"
        );
        assert_eq!(
            rig.sockets(run),
            [rig.sock(run, &live)],
            "only the live session's forward is left under .htui"
        );

        held.kill_tree().await.expect("the kill");
        await_group_gone(live_group).await;
        let _ = tokio::time::timeout(SETTLE, held.wait()).await;
        drop(held);
        assert_eq!(rig.sockets(run), Vec::<PathBuf>::new());
        rig.host.release(run).await.expect("the run is released");
    }

    /// P22: a session's forward lives on its own connection, so it reaches this box's relay
    /// while the session runs and nothing listens on it once the session ended; a forward asked
    /// through the shared master outlives the command that asked for it (the reason sessions do
    /// not use the master).
    #[tokio::test]
    #[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
    async fn a_sessions_forward_ends_with_it_and_a_masters_does_not() {
        let _turn = ONE_AT_A_TIME.lock().await;
        let Some(rig) = Rig::new("a_sessions_forward_ends_with_it_and_a_masters_does_not").await
        else {
            return;
        };
        let run = rig.opened().await;
        let (token, spawned, group) = rig.session(run, &sh("cat >/dev/null")).await;
        let socket = rig.sock(run, &token);
        assert!(
            rig.reaches_the_relay(&socket).await,
            "the session's forward reaches the relay\n{}",
            rig.sshd.log()
        );
        finish(spawned).await;
        await_group_gone(group).await;
        assert!(
            !rig.reaches_the_relay(&socket).await,
            "nothing listens on the session's forward once it ended"
        );

        // The same forward asked through the master: its command ends, the forward stays.
        let through_master = rig.scratch.path().join("m.sock");
        let out = SshChannel::new(rig.sshd.cli(), rig.sshd.dest(), ".".to_owned())
            .with_forward(
                through_master.to_string_lossy().into_owned(),
                rig.relay.clone(),
            )
            .exec(&ExecSpec {
                verb: "probe",
                argv: vec!["true".to_owned()],
                stdin: StdinFrom::Null,
                stdout: StdoutTo::Tail,
                timeout: Duration::from_secs(60),
            })
            .await
            .unwrap_or_else(|err| panic!("the exec: {err}\n{}", rig.sshd.log()));
        assert!(out.ok(), "{out:?}");
        assert!(
            rig.reaches_the_relay(&through_master).await,
            "a forward through the master stays on it after its command (P22's claim)"
        );
        rig.host.release(run).await.expect("the run is released");
    }

    /// P23: two sessions in a row on one run, and two turns of one session, never reuse a token
    /// or a socket path: a real sshd refuses a forward over a path that is there
    /// (`StreamLocalBindUnlink no`), and every one of them connects.
    #[tokio::test]
    #[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
    async fn two_sessions_in_a_row_on_one_run_never_collide() {
        let _turn = ONE_AT_A_TIME.lock().await;
        let Some(rig) = Rig::new("two_sessions_in_a_row_on_one_run_never_collide").await else {
            return;
        };
        let run = rig.opened().await;
        let first = rig.host.session(run).expect("a session");
        let second = rig.host.session(run).expect("another");
        let mut tokens = BTreeSet::new();
        for (n, session) in [&first, &first, &second].into_iter().enumerate() {
            let wrapped = session
                .decorator
                .wrap(&sh("echo turn"), Path::new("."), true)
                .expect("wrap");
            assert!(tokens.insert(token_of(&wrapped)), "turn {n}: a fresh token");
            let mut spawned = spawn_wrapped(wrapped).await.expect("the client spawns");
            drop(spawned.take_stdin());
            let out = spawned.read_stdout_to_end().await.expect("stdout");
            let status = spawned.wait().await.expect("wait");
            assert!(
                status.success(),
                "turn {n}: {status:?}: {:?}\n{}",
                spawned.stderr_tail(),
                rig.sshd.log()
            );
            assert_eq!(out, "turn\n", "turn {n}");
            rig.open(run).await;
        }
        assert_eq!(rig.sockets(run).len(), 3, "one forward each, none reused");
        rig.host.release(run).await.expect("the run is released");
    }

    /// P22's cost: a session makes its own connection (a handshake per session and per CLI
    /// turn) where an exec goes through the warm master. Both are printed for the task report;
    /// the case pins only that both work.
    #[tokio::test]
    #[ignore = "needs ssh and sshd; run with HTUI_TEST_SSHD or sshd on PATH"]
    async fn a_sessions_connect_time_beside_an_exec_through_the_master() {
        let _turn = ONE_AT_A_TIME.lock().await;
        let Some(rig) = Rig::new("a_sessions_connect_time_beside_an_exec_through_the_master").await
        else {
            return;
        };
        let run = rig.opened().await;
        let channel = SshChannel::new(rig.sshd.cli(), rig.sshd.dest(), ".".to_owned());
        let spec = ExecSpec {
            verb: "probe",
            argv: vec!["true".to_owned()],
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: Duration::from_secs(60),
        };
        let mut execs = Vec::new();
        let mut sessions = Vec::new();
        for _ in 0..3 {
            let started = Instant::now();
            let out = channel.exec(&spec).await.expect("the exec");
            assert!(out.ok(), "{out:?}");
            execs.push(started.elapsed());

            let started = Instant::now();
            let (_, spawned, _) = rig.session(run, &sh("cat >/dev/null")).await;
            let connected = started.elapsed();
            finish(spawned).await;
            sessions.push((connected, started.elapsed()));
        }
        eprintln!(
            "P22 cost on {}: exec through the master {execs:?}; session (started, ended) \
             {sessions:?}",
            rig.sshd.dest()
        );
        rig.host.release(run).await.expect("the run is released");
    }
}
