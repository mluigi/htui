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
//! single-thread `live-ssh` group (`.config/nextest.toml`); under `cargo test` the module's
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
