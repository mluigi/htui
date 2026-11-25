//! MOD-131 M2 T2 (plan P22, P23, P25, P27, P33, P34): a session's launch carried to an ssh target
//! by `htui_agent::ssh::launch::SshLauncher`, driven over the fake ssh CLI and the fake helper.
//!
//! The fake runs every command string on this box under `setsid -w`, in a home of its own, so
//! these cases spawn the real wrapped launch, read what crossed on stdin, and stop it through the
//! real signal, kill and sweep scripts, without an sshd. The scratch directory sits directly under
//! `/tmp` with a one-letter prefix, so the fake home stays within P23's 36 bytes.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use htui_agent::error::DriverError;
use htui_agent::launch::{ResolvedLaunch, Spawned, StopSignal, spawn};
use htui_agent::placement::{
    LaunchDecorator, MountedDir, RelayLink, STAGED_MAX, StdinPreamble, Wrapped, spawn_wrapped,
};
use htui_agent::ssh::channel::SSH_EXEC_WRAPPER;
use htui_agent::ssh::cli::{SshCli, classify_exec};
use htui_agent::ssh::launch::{
    LiveTokens, RUN_SWEEP_SCRIPT, SSH_KILL_SCRIPT, SSH_SESSION_WRAPPER, SSH_SIGNAL_SCRIPT,
    SshLauncher, SweepMode, sweep_command, sweep_mark_command,
};
use htui_agent::ssh::testkit::{FakeSsh, write_fake_helper};
use htui_agent::ssh::{
    SshDest, ssh_env_name_refused, ssh_env_needs_stdin, ssh_env_value_refused,
    ssh_forwarding_refused, ssh_home_refused, ssh_link_lost, ssh_program_not_found,
    ssh_relay_not_open, ssh_run_path_too_long, ssh_staged_file_refused, ssh_unreachable,
    ssh_workdir_missing, target_unreachable_from,
};
use htui_core::model::RunId;
use uuid::Uuid;

const HOST: &str = "h";

/// How long a remote effect is given to land before the case calls it missing.
const WINDOW: Duration = Duration::from_secs(10);

fn dest() -> SshDest {
    SshDest {
        host: HOST.to_owned(),
        user: None,
        port: None,
    }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

fn launch(command: &str, args: &[&str], env: &[(&str, &str)], remove: &[&str]) -> ResolvedLaunch {
    ResolvedLaunch {
        command: command.to_owned(),
        args: strings(args),
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<BTreeMap<_, _>>(),
        env_remove: strings(remove),
    }
}

/// `sh -c <script>` as the launch.
fn sh(script: &str) -> ResolvedLaunch {
    launch("sh", &["-c", script], &[], &[])
}

/// A fake ssh in a short scratch directory under `/tmp`, one run's `.htui` directory in its
/// home, the fake helper in that home, and the run's live tokens.
struct Rig {
    scratch: tempfile::TempDir,
    fake: FakeSsh,
    run: RunId,
    tokens: Arc<LiveTokens>,
    helper: String,
    relay: PathBuf,
    local: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::Builder::new()
            .prefix("s")
            .tempdir_in("/tmp")
            .expect("scratch");
        let fake = FakeSsh::new(scratch.path());
        let home = fake.home(HOST);
        assert!(
            home.as_os_str().len() <= 36,
            "the fake home {} is past P23's 36 bytes",
            home.display()
        );
        std::fs::create_dir_all(&home).expect("the fake home");
        let helper = write_fake_helper(&home.join(".cache/htui/bin"));
        let local = scratch.path().join("l");
        std::fs::create_dir_all(&local).expect("the client's directory");
        let run = RunId::from_uuid(Uuid::new_v4());
        let rig = Self {
            relay: scratch.path().join("relay.sock"),
            helper: helper.to_str().expect("utf-8").to_owned(),
            scratch,
            fake,
            run,
            tokens: Arc::new(LiveTokens::default()),
            local,
        };
        std::fs::create_dir_all(rig.dir_path()).expect("the run's .htui");
        rig
    }

    fn home(&self) -> PathBuf {
        self.fake.home(HOST)
    }

    fn cli(&self) -> SshCli {
        SshCli::at(self.fake.program()).with_control_dir(self.scratch.path().join("c"))
    }

    /// `<home>/htui-runs/<run>/.htui` on the fake remote.
    fn dir_path(&self) -> PathBuf {
        self.home()
            .join("htui-runs")
            .join(self.run.to_string())
            .join(".htui")
    }

    fn dir(&self) -> String {
        self.dir_path().to_str().expect("utf-8").to_owned()
    }

    /// A launcher with no relay, address or CLI directory.
    fn bare(&self) -> SshLauncher {
        SshLauncher::new(
            self.cli(),
            dest(),
            self.run,
            self.dir(),
            self.helper.clone(),
            self.local.clone(),
            Arc::clone(&self.tokens),
        )
    }

    /// A launcher whose sessions forward to this box's relay and link `address` to it.
    fn launcher(&self) -> SshLauncher {
        self.bare()
            .with_relay(Some(self.relay.clone()))
            .with_address(format!("{}/0123456789ab.addr", self.dir()))
    }

    fn pid_file(&self, token: &str) -> PathBuf {
        self.dir_path().join(format!("htui-exec-{token}.pid"))
    }

    /// `<pid file>.proof`: the recorded group's leader start time and boot id.
    fn proof_file(&self, token: &str) -> PathBuf {
        self.dir_path().join(format!("htui-exec-{token}.pid.proof"))
    }

    fn sock(&self, token: &str) -> PathBuf {
        self.dir_path().join(format!("{token}.sock"))
    }

    /// The group the session wrapper recorded for `token`, waiting for it.
    async fn group(&self, token: &str) -> u32 {
        let deadline = tokio::time::Instant::now() + WINDOW;
        loop {
            if let Some(pid) = std::fs::read_to_string(self.pid_file(token))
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

    /// The preamble files the fake helper kept, oldest first.
    fn preambles(&self) -> Vec<String> {
        (0..)
            .map(|n| self.home().join(format!(".htui-test-preamble-{n}.json")))
            .map_while(|path| std::fs::read_to_string(path).ok())
            .collect()
    }

    /// `command` run by the fake ssh on `HOST` through the master options, as a stop exec is.
    fn raw(&self, command: &str) -> std::process::Output {
        Command::new(self.fake.program())
            .args(self.cli().exec_argv(&dest(), &[], command))
            .stdin(Stdio::null())
            .output()
            .expect("the fake ssh runs")
    }
}

/// The token the session wrapper is handed: the word after `htui-session` in the command string.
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

/// `pid`'s start time (field 22 of `/proc/<pid>/stat`) and this boot's id, as the session
/// wrapper records them.
fn proof_of(pid: u32) -> (String, String) {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("its stat");
    let (_, rest) = stat.rsplit_once(") ").expect("a comm");
    let start = rest.split(' ').nth(19).expect("field 22").to_owned();
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .expect("the boot id")
        .trim()
        .to_owned();
    (start, boot)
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

async fn await_file(path: &Path) {
    let deadline = tokio::time::Instant::now() + WINDOW;
    while !path.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// SIGKILL to the local client's whole group (the fake ssh and its `setsid`): the remote runs on.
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

/// The session's `stdin` taken, closed, and its stdout read to the end.
async fn finish(mut spawned: Spawned) -> (String, Spawned) {
    drop(spawned.take_stdin());
    let out = spawned.read_stdout_to_end().await.expect("stdout");
    let status = spawned.wait().await.expect("wait");
    assert!(status.success(), "{status:?}: {:?}", spawned.stderr_tail());
    (out, spawned)
}

// ---------------------------------------------------------------------------------------------
// P22: the argv and the command string
// ---------------------------------------------------------------------------------------------

#[test]
fn a_sessions_argv_has_its_own_connection_and_one_forward() {
    let rig = Rig::new();
    let wrapped = rig
        .launcher()
        .wrap(&launch("agent", &["--acp"], &[], &[]), Path::new("w"), true)
        .expect("wrap");
    let token = token_of(&wrapped);
    assert_eq!(token.len(), 12, "{token}");
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()), "{token}");

    let args = &wrapped.local.args;
    assert_eq!(
        wrapped.local.command,
        rig.fake.program().to_str().expect("utf-8")
    );
    assert!(wrapped.local.env.is_empty(), "{:?}", wrapped.local.env);
    assert!(wrapped.local.env_remove.is_empty());
    assert_eq!(wrapped.local_cwd, rig.local);
    let pairs: Vec<(&str, &str)> = args
        .windows(2)
        .map(|pair| (pair[0].as_str(), pair[1].as_str()))
        .collect();
    assert!(pairs.contains(&("-o", "ControlMaster=no")), "{args:?}");
    assert!(pairs.contains(&("-o", "ControlPath=none")), "{args:?}");
    assert!(
        !args.iter().any(|arg| arg.starts_with("ControlPersist")),
        "{args:?}"
    );
    assert!(!args.iter().any(|arg| arg == "-n"), "{args:?}");
    let forwards: Vec<&String> = args
        .iter()
        .zip(args.iter().skip(1))
        .filter(|(flag, _)| *flag == "-R")
        .map(|(_, spec)| spec)
        .collect();
    assert_eq!(
        forwards,
        [&format!(
            "{}/{token}.sock:{}",
            rig.dir(),
            rig.relay.display()
        )]
    );
    assert!(
        pairs.contains(&("-o", "ExitOnForwardFailure=yes")),
        "{args:?}"
    );
    let n = args.len();
    assert_eq!(args[n - 3], "--");
    assert_eq!(args[n - 2], HOST);
    let command = &args[n - 1];
    assert!(command.starts_with("sh -c "), "{command}");
    assert!(
        command.contains(&format!(
            " htui-session {token} {} w {} target-session -- agent --acp",
            rig.dir(),
            rig.helper
        )),
        "{command}"
    );
    let syntax = Command::new("sh")
        .args(["-n", "-c", command])
        .output()
        .expect("sh -n");
    assert!(
        syntax.status.success(),
        "{}",
        String::from_utf8_lossy(&syntax.stderr)
    );
}

#[test]
fn a_commands_argv_keeps_the_master_and_reads_no_stdin() {
    let rig = Rig::new();
    let wrapped = rig
        .launcher()
        .wrap(&launch("git", &["status"], &[], &[]), Path::new("w"), false)
        .expect("wrap");
    let token = token_of(&wrapped);
    let args = &wrapped.local.args;
    let pairs: Vec<(&str, &str)> = args
        .windows(2)
        .map(|pair| (pair[0].as_str(), pair[1].as_str()))
        .collect();
    assert!(pairs.contains(&("-o", "ControlMaster=auto")), "{args:?}");
    assert!(pairs.contains(&("-o", "ControlPersist=60")), "{args:?}");
    assert!(args.iter().any(|arg| arg == "-n"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "-R"), "{args:?}");
    assert!(wrapped.preamble.is_none());
    let command = args.last().expect("command");
    assert!(
        command.ends_with(&format!(" htui-session {token} {} w git status", rig.dir())),
        "{command}"
    );
    assert!(!command.contains("target-session"), "{command}");
}

#[test]
fn the_session_argv_from_the_cli_orders_its_options() {
    let cli = SshCli::at("/usr/bin/ssh");
    let dest = SshDest {
        host: "box".to_owned(),
        user: Some("me".to_owned()),
        port: Some(2222),
    };
    let forwards = [htui_agent::ssh::cli::Forward {
        remote: "/r/a.sock".to_owned(),
        local: PathBuf::from("/l/relay.sock"),
    }];
    let argv = cli.session_argv(&dest, &forwards, "cmd", true);
    let want: Vec<String> = strings(&[
        "-T",
        "-a",
        "-x",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=15",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=4",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
        "-p",
        "2222",
        "-l",
        "me",
        "-o",
        "ExitOnForwardFailure=yes",
        "-R",
        "/r/a.sock:/l/relay.sock",
        "--",
        "box",
        "cmd",
    ]);
    assert_eq!(argv, want);
    let scratch = tempfile::tempdir().expect("scratch");
    let cli = cli.with_control_dir(scratch.path().join("c"));
    let command = cli.session_argv(&dest, &[], "cmd", false);
    assert_eq!(
        command,
        {
            let mut want = cli.exec_argv(&dest, &[], "cmd");
            let at = want.iter().position(|arg| arg == "-p").expect("-p");
            want.insert(at, "-n".to_owned());
            want
        },
        "a command is the exec argv with -n"
    );
}

#[test]
fn the_launcher_describes_its_destination_and_classifies_ssh() {
    let rig = Rig::new();
    let launcher = rig.launcher();
    assert_eq!(launcher.describe(), "h over ssh");
    assert_eq!(launcher.relay_missing(), ssh_relay_not_open(&dest()));
    assert_eq!(
        launcher.classify(Some(126), "htui-exec: cannot enter /nowhere\n"),
        Some(ssh_workdir_missing(&dest(), "/nowhere"))
    );
    assert_eq!(
        launcher.classify(Some(127), "htui-exec: /h/htui: not found\n"),
        Some(ssh_program_not_found("/h/htui", &dest()))
    );
    assert_eq!(
        launcher.classify(
            Some(255),
            "ssh: connect to host h port 22: Connection refused\n"
        ),
        Some(ssh_unreachable(
            &dest(),
            "ssh: connect to host h port 22: Connection refused"
        ))
    );
    assert_eq!(
        launcher.classify(Some(255), "htui-exec: started\nsome words\n"),
        Some(ssh_link_lost(&dest()))
    );
    assert_eq!(
        launcher.classify(Some(3), "htui-exec: started\nthe agent's own\n"),
        None
    );
    assert_eq!(
        launcher.classify(
            Some(255),
            "Error: remote port forwarding failed for listen path /x.sock\n"
        ),
        Some(ssh_forwarding_refused(&dest()))
    );
    assert_eq!(launcher.classify(Some(0), ""), None);
}

/// M1's rows hold through the session wrapper itself.
#[tokio::test]
async fn the_session_wrappers_failures_classify_as_the_channels() {
    let rig = Rig::new();
    let launcher = rig.launcher();

    let missing = format!("{}/nowhere", rig.home().display());
    let wrapped = launcher
        .wrap(&sh("true"), Path::new(&missing), false)
        .expect("wrap");
    let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let status = spawned.wait().await.expect("wait");
    let stderr = spawned.stderr_tail().join("\n");
    assert_eq!(
        launcher.classify(status.code(), &stderr),
        Some(ssh_workdir_missing(&dest(), &missing)),
        "{status:?} {stderr}"
    );

    let wrapped = launcher
        .wrap(
            &launch("htui-t2-no-such-program", &[], &[], &[]),
            Path::new("."),
            false,
        )
        .expect("wrap");
    let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let status = spawned.wait().await.expect("wait");
    let stderr = spawned.stderr_tail().join("\n");
    assert_eq!(
        launcher.classify(status.code(), &stderr),
        Some(ssh_program_not_found("htui-t2-no-such-program", &dest())),
        "{status:?} {stderr}"
    );

    rig.fake.unreachable(HOST);
    let wrapped = launcher
        .wrap(&sh("true"), Path::new("."), true)
        .expect("wrap");
    let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let status = spawned.wait().await.expect("wait");
    let stderr = spawned.stderr_tail().join("\n");
    assert!(
        matches!(launcher.classify(status.code(), &stderr), Some(sentence) if sentence.contains("cannot be reached")),
        "{status:?} {stderr}"
    );
}

#[test]
fn the_exec_wrapper_is_byte_identical_to_m1() {
    let m1 = r#"t=$1; w=$2; shift 2; d="$HOME/.cache/htui/run"; p=$d/htui-exec-$t.pid
{ mkdir -p "$d" && chmod 700 "$d"; } 2>/dev/null || { printf 'htui-exec: cannot make %s\n' "$d" >&2; exit 126; }
cd "$w" 2>/dev/null || { printf 'htui-exec: cannot enter %s\n' "$w" >&2; exit 126; }
command -v "$1" >/dev/null 2>&1 || { printf 'htui-exec: %s: not found\n' "$1" >&2; exit 127; }
g=$(cut -d' ' -f5 /proc/$$/stat 2>/dev/null) || g=$$; set -C; { echo "$g" >"$p"; } 2>/dev/null || { printf 'htui-exec: %s is already there\n' "$p" >&2; exit 126; }; set +C; if [ -e "$p.killed" ]; then rm -f "$p" "$p.killed"; exit 137; fi
echo 'htui-exec: started' >&2; "$@"; s=$?; rm -f "$p"; printf 'htui-exec: exit %s\n' "$s" >&2; exit $s"#;
    assert_eq!(SSH_EXEC_WRAPPER, m1);
    // The session wrapper shares its lines past the first, but for its group line, which also
    // records the group's proof (A-M2), and its end, which removes that proof.
    let (_, exec_rest) = SSH_EXEC_WRAPPER.split_once('\n').expect("lines");
    let (first, session_rest) = SSH_SESSION_WRAPPER.split_once('\n').expect("lines");
    assert_eq!(first, "t=$1; d=$2; w=$3; shift 3; p=$d/htui-exec-$t.pid");
    let group = r#"g=$(cut -d' ' -f5 /proc/$$/stat 2>/dev/null) || g=$$; set -C; { echo "$g" >"$p"; } 2>/dev/null || { printf 'htui-exec: %s is already there\n' "$p" >&2; exit 126; }; set +C"#;
    let proof = concat!(
        r#"g=$(cut -d' ' -f5 /proc/$$/stat 2>/dev/null) || g=$$; "#,
        r#"x=$(sed 's/.*) //' "/proc/$g/stat" 2>/dev/null | cut -d' ' -f20); "#,
        r#"y=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null); set -C; "#,
        r#"if [ -n "$x" ] && [ -n "$y" ]; then { echo "$x $y" >"$p.proof"; } 2>/dev/null || "#,
        r#"{ printf 'htui-exec: %s is already there\n' "$p.proof" >&2; exit 126; }; fi; "#,
        r#"{ echo "$g" >"$p"; } 2>/dev/null || "#,
        r#"{ printf 'htui-exec: %s is already there\n' "$p" >&2; rm -f "$p.proof"; exit 126; }; "#,
        r#"set +C; [ ! -e "$p.killed" ] || rm -f "$p.proof""#,
    );
    let exit = r#"printf 'htui-exec: exit %s\n'"#;
    assert_eq!(exec_rest.matches(group).count(), 1, "{exec_rest}");
    assert_eq!(exec_rest.matches(exit).count(), 1, "{exec_rest}");
    let tail = exec_rest
        .replace(group, proof)
        .replace(exit, &format!(r#"rm -f "$p.proof"; {exit}"#));
    assert_eq!(session_rest, tail);
}

// ---------------------------------------------------------------------------------------------
// P20, P22: what crosses, and where it runs
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn no_value_rides_on_an_argument() {
    let rig = Rig::new();
    let own = htui_core::secret::HTUI_OWN_ENV[0];
    let launch = launch(
        "sh",
        &["-c", "cat >/dev/null"],
        &[("SECRET", "v4lu3"), (own, "0wn-s3cret")],
        &["HTUI_T2_GONE"],
    );
    let wrapped = rig
        .launcher()
        .wrap(&launch, Path::new("."), true)
        .expect("wrap");
    let preamble = wrapped.preamble.clone().expect("a session has a preamble");
    assert_eq!(
        preamble.env.keys().collect::<Vec<_>>(),
        ["SECRET"],
        "htui's own names never cross"
    );
    assert_eq!(preamble.unset, ["HTUI_T2_GONE"]);
    let token = token_of(&wrapped);
    assert_eq!(
        preamble.link,
        Some(RelayLink {
            address: format!("{}/0123456789ab.addr", rig.dir()),
            socket: format!("{}/{token}.sock", rig.dir()),
        })
    );
    let spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let _ = finish(spawned).await;

    let log = std::fs::read(rig.fake.root().join("calls.log")).expect("calls.log");
    let log = String::from_utf8_lossy(&log);
    assert!(!log.contains("v4lu3"), "{log}");
    assert!(!log.contains("0wn-s3cret"), "{log}");
    let preambles = rig.preambles();
    assert_eq!(preambles.len(), 1, "{preambles:?}");
    assert!(preambles[0].contains("SECRET"), "{}", preambles[0]);
    assert!(preambles[0].contains("v4lu3"), "{}", preambles[0]);
    assert!(!preambles[0].contains(own), "{}", preambles[0]);
}

#[tokio::test]
async fn a_session_reads_its_stdin_after_the_preamble_in_its_cwd() {
    use tokio::io::AsyncWriteExt as _;

    let rig = Rig::new();
    let work = rig.home().join("work");
    std::fs::create_dir_all(&work).expect("work");
    let wrapped = rig
        .launcher()
        .wrap(&sh("pwd; cat"), &work, true)
        .expect("wrap");
    let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let mut stdin = spawned.take_stdin().expect("stdin").into_inner();
    stdin.write_all(b"hello\nworld").await.expect("write");
    stdin.shutdown().await.expect("close");
    drop(stdin);
    let out = spawned.read_stdout_to_end().await.expect("stdout");
    assert!(spawned.wait().await.expect("wait").success());
    assert_eq!(out, format!("{}\nhello\nworld", work.display()));
}

/// A run past prepare re-placed by a fresh process hands a cwd relative to the login directory.
#[tokio::test]
async fn a_relative_cwd_is_under_the_login_directory() {
    let rig = Rig::new();
    let relative = format!("htui-runs/{}/steps/s", rig.run);
    let there = rig.home().join(&relative);
    std::fs::create_dir_all(&there).expect("the step's directory");
    let wrapped = rig
        .launcher()
        .wrap(&sh("pwd"), Path::new(&relative), true)
        .expect("wrap");
    let spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let (out, _) = finish(spawned).await;
    assert_eq!(out.trim_end(), there.display().to_string());

    let wrapped = rig
        .launcher()
        .wrap(&sh("pwd"), Path::new(&relative), false)
        .expect("wrap");
    let mut spawned = spawn(&wrapped.local, &wrapped.local_cwd)
        .await
        .expect("spawn")
        .with_remote(Arc::clone(&wrapped.remote));
    let out = spawned.read_stdout_to_end().await.expect("stdout");
    assert!(spawned.wait().await.expect("wait").success());
    assert_eq!(out.trim_end(), there.display().to_string());
}

#[test]
fn a_cwd_that_is_not_utf8_is_refused() {
    use std::os::unix::ffi::OsStrExt as _;

    let rig = Rig::new();
    let cwd = Path::new(std::ffi::OsStr::from_bytes(b"/w/\xff"));
    let refused = rig.launcher().wrap(&sh("true"), cwd, true);
    assert!(matches!(refused, Err(DriverError::Spawn(_))), "{refused:?}");
    assert!(rig.tokens.live(rig.run).is_empty());
}

// ---------------------------------------------------------------------------------------------
// P27: the remote stop
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_session_wrapper_records_its_group_under_the_runs_directory() {
    let rig = Rig::new();
    let wrapped = rig
        .launcher()
        .wrap(&sh("sleep 1000"), Path::new("."), true)
        .expect("wrap");
    let token = token_of(&wrapped);
    let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let group = rig.group(&token).await;
    assert!(!running_in_group(group).is_empty());
    assert!(
        !rig.home()
            .join(".cache/htui/run")
            .join(format!("htui-exec-{token}.pid"))
            .exists(),
        "not under SSH_PID_DIR"
    );
    // Beside the group, its proof: the leader's start time and this boot's id (A-M2).
    let (start, boot) = proof_of(group);
    assert_eq!(
        std::fs::read_to_string(rig.proof_file(&token)).expect("the proof"),
        format!("{start} {boot}\n")
    );
    spawned.kill_tree().await.expect("kill");
    let _ = spawned.wait().await;
    await_group_gone(group).await;
    assert!(
        !rig.pid_file(&token).exists(),
        "the kill removed the pid file"
    );
    assert!(!rig.proof_file(&token).exists(), "and its proof");
}

#[tokio::test]
async fn an_interrupt_reaches_the_agent() {
    let rig = Rig::new();
    let got = rig.home().join("got-int");
    let wrapped = rig
        .launcher()
        .wrap(
            &sh(r#"trap 'echo int >"$HOME/got-int"; exit 0' INT; while :; do sleep 0.05; done"#),
            Path::new("."),
            true,
        )
        .expect("wrap");
    let token = token_of(&wrapped);
    let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let group = rig.group(&token).await;

    spawned.signal(StopSignal::Interrupt).expect("signal");
    await_file(&got).await;
    let want = format!(
        "sh -c {} htui-signal {token} INT {}",
        htui_agent::shell::quote(SSH_SIGNAL_SCRIPT),
        rig.dir()
    );
    assert!(
        rig.fake
            .calls()
            .iter()
            .any(|call| call.last() == Some(&want)),
        "{:?}",
        rig.fake.calls()
    );
    spawned.kill_tree().await.ok();
    let _ = spawned.wait().await;
    await_group_gone(group).await;
}

#[tokio::test]
async fn the_kill_leaves_no_process_of_the_group_and_removes_the_socket() {
    let rig = Rig::new();
    let wrapped = rig
        .launcher()
        .wrap(&sh("sleep 1000 & sleep 1000; wait"), Path::new("."), true)
        .expect("wrap");
    let token = token_of(&wrapped);
    let remote = Arc::clone(&wrapped.remote);
    let spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let group = rig.group(&token).await;
    let sock = rig.sock(&token);
    assert!(
        sock.symlink_metadata().is_ok(),
        "the forward's socket is there"
    );
    // The client dies first: the fake cannot remove its forward, as a dropped link leaves it.
    sigkill_client(&spawned);

    remote.kill().await.expect("kill");
    await_group_gone(group).await;
    assert!(
        sock.symlink_metadata().is_err(),
        "the kill removed the socket"
    );
    assert!(
        !rig.pid_file(&token).exists(),
        "the kill removed the pid file"
    );
    drop(spawned);
}

#[tokio::test]
async fn a_token_lives_while_its_remote_does() {
    let rig = Rig::new();
    let launcher = rig.launcher();
    let wrapped = launcher
        .wrap(&sh("true"), Path::new("."), false)
        .expect("wrap");
    let token = token_of(&wrapped);
    assert_eq!(rig.tokens.live(rig.run), std::slice::from_ref(&token));
    drop(wrapped);
    assert!(
        rig.tokens.live(rig.run).is_empty(),
        "the dropped remote forgot it"
    );

    let wrapped = launcher
        .wrap(&sh("sleep 1000"), Path::new("."), true)
        .expect("wrap");
    let token = token_of(&wrapped);
    let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let group = rig.group(&token).await;
    assert_eq!(rig.tokens.live(rig.run), std::slice::from_ref(&token));

    // A kill that cannot reach the remote warns and records nothing.
    rig.fake.unreachable(HOST);
    spawned.kill_tree().await.expect("the local kill");
    let _ = spawned.wait().await;
    assert!(!running_in_group(group).is_empty(), "the remote runs on");
    assert_eq!(rig.tokens.live(rig.run), std::slice::from_ref(&token));
    drop(spawned);
    assert!(rig.tokens.live(rig.run).is_empty());
    kill_group(group);
}

#[tokio::test]
async fn the_next_turn_kills_a_dead_turns_group_first() {
    let rig = Rig::new();
    let launcher = rig.launcher();
    let wrapped = launcher
        .wrap(&sh("sleep 1000"), Path::new("."), true)
        .expect("wrap");
    let old = token_of(&wrapped);
    let spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let group = rig.group(&old).await;
    sigkill_client(&spawned);
    drop(spawned);
    assert!(!running_in_group(group).is_empty(), "the remote runs on");

    let wrapped = launcher
        .wrap(&sh("echo next"), Path::new("."), true)
        .expect("wrap");
    let command = wrapped.local.args.last().expect("command").clone();
    let kill = format!(
        "sh -c {} htui-kill {old} {} >/dev/null 2>&1; ",
        htui_agent::shell::quote(SSH_KILL_SCRIPT),
        rig.dir()
    );
    assert!(command.starts_with(&kill), "{command}");
    let spawned = spawn_wrapped(wrapped).await.expect("spawn");
    let (out, _) = finish(spawned).await;
    assert_eq!(out, "next\n");
    await_group_gone(group).await;

    // Forgotten once killed: the turn after names it no more.
    let wrapped = launcher
        .wrap(&sh("true"), Path::new("."), true)
        .expect("wrap");
    let command = wrapped.local.args.last().expect("command");
    assert!(!command.contains(&old), "{command}");
}

#[tokio::test]
async fn a_live_turn_is_untouched_by_the_next() {
    let rig = Rig::new();
    let launcher = rig.launcher();
    let wrapped = launcher
        .wrap(&sh("sleep 1000"), Path::new("."), true)
        .expect("wrap");
    let live = token_of(&wrapped);
    let mut first = spawn_wrapped(wrapped).await.expect("spawn");
    let group = rig.group(&live).await;

    let wrapped = launcher
        .wrap(&sh("echo next"), Path::new("."), true)
        .expect("wrap");
    let command = wrapped.local.args.last().expect("command").clone();
    assert!(command.starts_with("sh -c "), "{command}");
    assert!(!command.contains("htui-kill"), "{command}");
    let (out, _) = finish(spawn_wrapped(wrapped).await.expect("spawn")).await;
    assert_eq!(out, "next\n");
    assert!(!running_in_group(group).is_empty(), "the live turn runs on");

    first.kill_tree().await.expect("kill");
    let _ = first.wait().await;
    await_group_gone(group).await;
}

/// Wraps racing on one launcher (a session's parallel tool calls) never take a sibling's live
/// token for dead: each launch's command kills nothing while every remote is held.
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "racing wraps run under no TUI panic hook"
)]
fn concurrent_wraps_never_kill_a_live_sibling() {
    const THREADS: usize = 8;
    const WRAPS: usize = 50;
    let rig = Rig::new();
    let launcher = rig.bare();
    let start = std::sync::Barrier::new(THREADS);
    let held: Vec<Wrapped> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..THREADS)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    (0..WRAPS)
                        .map(|_| {
                            launcher
                                .wrap(&sh("true"), Path::new("."), false)
                                .expect("wrap")
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("a wrapping thread"))
            .collect()
    });
    let killing: Vec<&String> = held
        .iter()
        .map(|wrapped| wrapped.local.args.last().expect("command"))
        .filter(|command| command.contains("htui-kill"))
        .collect();
    assert!(
        killing.is_empty(),
        "{} of {} launches kill a live sibling, e.g. {:?}",
        killing.len(),
        held.len(),
        killing.first()
    );
    assert_eq!(rig.tokens.live(rig.run).len(), THREADS * WRAPS);
}

// ---------------------------------------------------------------------------------------------
// P27: the run's sweep
// ---------------------------------------------------------------------------------------------

/// A group started by hand as a wrapper records one: `sleep` in a session of its own, its group
/// written to `<dir>/htui-exec-<token>.pid`.
fn recorded(rig: &Rig, token: &str) -> (std::process::Child, u32) {
    let child = Command::new("setsid")
        .args(["sh", "-c", r#"echo $$ >"$0"; exec sleep 1000"#])
        .arg(rig.pid_file(token))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .expect("setsid");
    let group = child.id();
    let deadline = std::time::Instant::now() + WINDOW;
    while std::fs::read_to_string(rig.pid_file(token))
        .map(|text| text.trim() != group.to_string())
        .unwrap_or(true)
    {
        assert!(std::time::Instant::now() < deadline, "never recorded");
        std::thread::sleep(Duration::from_millis(10));
    }
    (child, group)
}

fn reap(mut children: Vec<std::process::Child>) {
    for child in &mut children {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// `path`'s modification time set an hour back: a pid file recorded well before a sweep's mark,
/// whatever the file system's timestamp grain.
fn backdate(path: &Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| {
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
        })
        .expect("backdated");
}

/// The sweep's mark `<dir>/.sweep-<mark>`, made by [`sweep_mark_command`].
fn mark(rig: &Rig, mark: &str) -> PathBuf {
    let out = rig.raw(&sweep_mark_command(&rig.dir(), mark));
    assert!(out.status.success(), "{out:?}");
    let path = rig.dir_path().join(format!(".sweep-{mark}"));
    assert!(path.is_file(), "the mark is made");
    path
}

/// The open's sweep (A-M1): its mark first, then the live list, then the sweep, which kills the
/// groups of pid files strictly older than the mark whose token is not live, and removes its
/// own mark. A pid file as new as the mark (a coarse clock's equal timestamp) or newer, a sibling
/// recorded once the mark was made, is spared.
#[tokio::test]
async fn the_sweep_kills_dead_tokens_and_spares_live_and_new_ones() {
    let rig = Rig::new();
    let (a, dead) = recorded(&rig, "aaaaaaaaaaaa");
    backdate(&rig.pid_file("aaaaaaaaaaaa"));
    std::fs::write(rig.sock("aaaaaaaaaaaa"), "").expect("a stale socket");
    let (b, live) = recorded(&rig, "bbbbbbbbbbbb");
    backdate(&rig.pid_file("bbbbbbbbbbbb"));
    std::fs::write(rig.sock("bbbbbbbbbbbb"), "").expect("a live socket");
    // A symlinked pid file naming a live group: refused, never killed.
    let (d, planted) = recorded(&rig, "dddddddddddd");
    let target = rig.scratch.path().join("planted.pid");
    std::fs::rename(rig.pid_file("dddddddddddd"), &target).expect("move");
    std::os::unix::fs::symlink(&target, rig.pid_file("eeeeeeeeeeee")).expect("symlink");
    let touched = Command::new("touch")
        .args(["-h", "-d", "1 hour ago"])
        .arg(rig.pid_file("eeeeeeeeeeee"))
        .status()
        .expect("touch");
    assert!(touched.success());
    let made = mark(&rig, "0123456789abcdef");
    // Recorded after the mark (a sibling that started once it was made): not live in the list
    // the sweep is handed, still spared.
    let (c, newer) = recorded(&rig, "cccccccccccc");
    // As new as the mark, to the nanosecond: spared.
    let (f, equal) = recorded(&rig, "ffffffffffff");
    let touched = Command::new("touch")
        .arg("-r")
        .arg(&made)
        .arg(rig.pid_file("ffffffffffff"))
        .status()
        .expect("touch");
    assert!(touched.success());

    let out = rig.raw(&sweep_command(
        &rig.dir(),
        SweepMode::Keep("0123456789abcdef"),
        &["bbbbbbbbbbbb".to_owned()],
    ));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{:?}: {stderr}", out.status);
    assert!(stderr.contains("is not a file of this user"), "{stderr}");
    assert!(!made.exists(), "the sweep removed its mark");
    await_group_gone(dead).await;
    assert!(rig.sock("aaaaaaaaaaaa").symlink_metadata().is_err());
    assert!(!running_in_group(live).is_empty(), "a live token survives");
    assert!(rig.sock("bbbbbbbbbbbb").exists());
    assert!(
        !running_in_group(newer).is_empty(),
        "a pid file recorded after the mark survives"
    );
    assert!(
        !running_in_group(equal).is_empty(),
        "a pid file as new as the mark survives"
    );
    assert!(
        !running_in_group(planted).is_empty(),
        "a planted file kills nothing"
    );

    // A sweep whose mark is not there kills nothing and says so.
    let out = rig.raw(&sweep_command(&rig.dir(), SweepMode::Keep("gone"), &[]));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!running_in_group(live).is_empty());

    // Remove mode kills every recorded group, live or not.
    let out = rig.raw(&sweep_command(
        &rig.dir(),
        SweepMode::Remove,
        &["bbbbbbbbbbbb".to_owned()],
    ));
    assert!(
        out.status.success(),
        "{:?}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    await_group_gone(live).await;
    await_group_gone(newer).await;
    await_group_gone(equal).await;
    assert!(!running_in_group(planted).is_empty(), "still refused");
    assert!(rig.sock("bbbbbbbbbbbb").symlink_metadata().is_err());
    reap(vec![a, b, c, d, f]);
}

/// Two sweeps of one run at once each hold a mark of their own: one's mark never moves the
/// other's reference, and each removes only its own.
#[test]
fn concurrent_sweeps_hold_marks_of_their_own() {
    let rig = Rig::new();
    let one = mark(&rig, "1111111111111111");
    let two = mark(&rig, "2222222222222222");
    let out = rig.raw(&sweep_command(
        &rig.dir(),
        SweepMode::Keep("1111111111111111"),
        &[],
    ));
    assert!(out.status.success(), "{out:?}");
    assert!(!one.exists());
    assert!(two.exists(), "the other sweep's mark stays");
}

/// [`recorded`], with `proof` written beside the pid file.
fn recorded_with_proof(rig: &Rig, token: &str, proof: &str) -> (std::process::Child, u32) {
    let (child, group) = recorded(rig, token);
    std::fs::write(rig.proof_file(token), format!("{proof}\n")).expect("the proof");
    (child, group)
}

/// A pid file whose proof no longer matches (an earlier boot, or a group number another leader
/// took since: A-M2) is removed by the kill, the signal and the sweep, and its group is never
/// signalled; one whose proof matches is killed; one with no proof (docker's shape, or a remote
/// without `/proc`) is killed as before.
#[tokio::test]
async fn a_pid_file_whose_proof_does_not_match_is_removed_and_its_group_spared() {
    let rig = Rig::new();
    let dir = rig.dir();
    // This boot, another start time: the number a new leader took.
    let (_, boot) = proof_of(std::process::id());
    let (a, stale_start) = recorded_with_proof(&rig, "aaaaaaaaaaaa", &format!("1 {boot}"));
    // The leader's start time, another boot.
    let (start, _) = proof_of(std::process::id());
    let (b, stale_boot) = recorded_with_proof(
        &rig,
        "bbbbbbbbbbbb",
        &format!("{start} 00000000-0000-0000-0000-000000000000"),
    );
    let (c, matching) = recorded(&rig, "cccccccccccc");
    let (start, boot) = proof_of(matching);
    std::fs::write(rig.proof_file("cccccccccccc"), format!("{start} {boot}\n")).expect("proof");
    let (d, bare) = recorded(&rig, "dddddddddddd");

    // The release's sweep: every recorded group, live or not.
    let out = rig.raw(&sweep_command(&dir, SweepMode::Remove, &[]));
    assert!(out.status.success(), "{out:?}");
    await_group_gone(matching).await;
    await_group_gone(bare).await;
    for (token, group) in [("aaaaaaaaaaaa", stale_start), ("bbbbbbbbbbbb", stale_boot)] {
        assert!(!running_in_group(group).is_empty(), "{token} spared");
        assert!(!rig.pid_file(token).exists(), "{token}'s pid file removed");
        assert!(!rig.proof_file(token).exists(), "{token}'s proof removed");
    }
    assert!(!rig.proof_file("cccccccccccc").exists());

    // The kill and the signal of a session hold the same rule.
    let quote = htui_agent::shell::quote;
    std::fs::write(rig.pid_file("eeeeeeeeeeee"), format!("{stale_start}\n")).expect("pid");
    std::fs::write(rig.proof_file("eeeeeeeeeeee"), format!("1 {boot}\n")).expect("proof");
    let kill = format!(
        "sh -c {} htui-kill eeeeeeeeeeee {}",
        quote(SSH_KILL_SCRIPT),
        quote(&dir)
    );
    let out = rig.raw(&kill);
    assert!(out.status.success(), "{out:?}");
    assert!(
        !running_in_group(stale_start).is_empty(),
        "the kill spared it"
    );
    assert!(!rig.pid_file("eeeeeeeeeeee").exists());
    assert!(!rig.proof_file("eeeeeeeeeeee").exists());
    std::fs::write(rig.pid_file("ffffffffffff"), format!("{stale_boot}\n")).expect("pid");
    std::fs::write(
        rig.proof_file("ffffffffffff"),
        format!("{start} not-this-boot\n"),
    )
    .expect("proof");
    let signal = format!(
        "sh -c {} htui-signal ffffffffffff TERM {}",
        quote(SSH_SIGNAL_SCRIPT),
        quote(&dir)
    );
    let out = rig.raw(&signal);
    assert!(out.status.success(), "{out:?}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !running_in_group(stale_boot).is_empty(),
        "the signal spared it"
    );
    assert!(!rig.pid_file("ffffffffffff").exists());
    assert!(!rig.proof_file("ffffffffffff").exists());

    kill_group(stale_start);
    kill_group(stale_boot);
    reap(vec![a, b, c, d]);
}

/// A group whose leader has gone while its members run on is still this boot's own when the boot
/// id matches: no other process can take a number a live group still holds, so the kill goes on.
#[tokio::test]
async fn a_group_whose_leader_is_gone_is_killed_on_the_same_boot() {
    let rig = Rig::new();
    let token = "aaaaaaaaaaaa";
    let mut leader = Command::new("setsid")
        .args([
            "sh",
            "-c",
            r#"sleep 1000 </dev/null >/dev/null 2>&1 & echo $$ >"$0"; cat /proc/$$/stat >"$0.stat""#,
        ])
        .arg(rig.pid_file(token))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .expect("setsid");
    let group = leader.id();
    leader.wait().expect("the leader ends");
    let stat_file = rig.dir_path().join(format!("htui-exec-{token}.pid.stat"));
    let stat = std::fs::read_to_string(&stat_file).expect("its stat");
    std::fs::remove_file(&stat_file).expect("tidy");
    let (_, rest) = stat.rsplit_once(") ").expect("a comm");
    let start = rest.split(' ').nth(19).expect("field 22");
    let (_, boot) = proof_of(std::process::id());
    std::fs::write(rig.proof_file(token), format!("{start} {boot}\n")).expect("proof");
    assert!(
        !Path::new(&format!("/proc/{group}")).exists(),
        "the leader is reaped"
    );
    assert!(!running_in_group(group).is_empty(), "its member runs on");

    let kill = format!(
        "sh -c {} htui-kill {token} {}",
        htui_agent::shell::quote(SSH_KILL_SCRIPT),
        htui_agent::shell::quote(&rig.dir())
    );
    let out = rig.raw(&kill);
    assert!(out.status.success(), "{out:?}");
    await_group_gone(group).await;
    assert!(!rig.pid_file(token).exists());
    assert!(!rig.proof_file(token).exists());
}

#[test]
fn the_sweep_of_a_missing_directory_is_nothing() {
    let rig = Rig::new();
    let gone = format!("{}/none/.htui", rig.home().display());
    let out = rig.raw(&sweep_command(&gone, SweepMode::Remove, &[]));
    assert!(out.status.success(), "{out:?}");
    assert!(!Path::new(&gone).exists());
    assert!(
        !RUN_SWEEP_SCRIPT.contains("touch"),
        "the mark is made before the live list"
    );
}

// ---------------------------------------------------------------------------------------------
// P22, P34: refusals before anything spawns
// ---------------------------------------------------------------------------------------------

fn refused(rig: &Rig, launch: &ResolvedLaunch, stdin: bool) -> String {
    match rig.launcher().wrap(launch, Path::new("."), stdin) {
        Err(DriverError::Spawn(sentence)) => {
            assert!(rig.fake.calls().is_empty());
            assert!(rig.tokens.live(rig.run).is_empty(), "no token minted");
            sentence
        }
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn a_bad_variable_is_refused_by_name() {
    let rig = Rig::new();
    assert_eq!(
        refused(&rig, &launch("a", &[], &[("", "v")], &[]), true),
        ssh_env_name_refused("")
    );
    assert_eq!(
        refused(&rig, &launch("a", &[], &[("A=B", "v")], &[]), true),
        ssh_env_name_refused("A=B")
    );
    let sentence = refused(&rig, &launch("a", &[], &[("TOKEN", "s3cr\0t")], &[]), true);
    assert_eq!(sentence, ssh_env_value_refused("TOKEN"));
    assert!(sentence.contains("TOKEN"), "{sentence}");
    assert!(!sentence.contains("s3cr"), "{sentence}");
    assert_eq!(
        refused(&rig, &launch("a", &[], &[("A", "v")], &[]), false),
        ssh_env_needs_stdin(&dest())
    );
}

#[test]
fn htui_own_names_alone_make_no_command_refusal() {
    let rig = Rig::new();
    let own = htui_core::secret::HTUI_OWN_ENV[0];
    let wrapped = rig
        .launcher()
        .wrap(&launch("a", &[], &[(own, "x")], &[]), Path::new("."), false)
        .expect("htui's own names are dropped, not passed");
    assert!(wrapped.local.env.is_empty());
}

// ---------------------------------------------------------------------------------------------
// P25: staging a CLI session's config
// ---------------------------------------------------------------------------------------------

fn staging_rig() -> (Rig, MountedDir) {
    let rig = Rig::new();
    let mcp = MountedDir {
        here: rig.scratch.path().join("m"),
        there: PathBuf::from(format!("{}/cfg", rig.dir())),
    };
    std::fs::create_dir_all(mcp.here.join("htui-cli-1")).expect("here");
    (rig, mcp)
}

#[test]
fn a_config_argument_becomes_a_staged_file() {
    let (rig, mcp) = staging_rig();
    let file = mcp.here.join("htui-cli-1/mcp.json");
    std::fs::write(&file, r#"{"mcpServers":{}}"#).expect("config");
    std::fs::write(mcp.here.join("htui-cli-1/other.json"), "{}").expect("other");
    let there = mcp.there.display().to_string();
    let launch = launch(
        "agent",
        &[
            &format!("--mcp-config={there}/htui-cli-1/mcp.json"),
            "--settings",
            &format!("{there}/htui-cli-1/other.json"),
            "--plain",
        ],
        &[],
        &[],
    );
    let wrapped = rig
        .launcher()
        .with_mcp_dir(Some(mcp.clone()))
        .wrap(&launch, Path::new("."), true)
        .expect("wrap");
    let preamble = wrapped.preamble.expect("preamble");
    let staged: Vec<(PathBuf, String)> = preamble
        .files
        .iter()
        .map(|file| (file.here.clone(), file.there.clone()))
        .collect();
    assert_eq!(
        staged,
        [
            (file.clone(), format!("{there}/htui-cli-1/mcp.json")),
            (
                mcp.here.join("htui-cli-1/other.json"),
                format!("{there}/htui-cli-1/other.json")
            ),
        ]
    );
    let bytes = preamble.encode().expect("encode");
    let read = StdinPreamble::read_from(&mut &bytes[..]).expect("read");
    assert_eq!(read.files[0].text, r#"{"mcpServers":{}}"#);
    assert_eq!(read.files[1].text, "{}");
}

#[test]
fn a_staged_file_with_dot_dot_is_refused() {
    let (rig, mcp) = staging_rig();
    let there = mcp.there.display().to_string();
    let launcher = rig.launcher().with_mcp_dir(Some(mcp.clone()));
    let arg = format!("{there}/../escape.json");
    match launcher.wrap(&launch("agent", &[&arg], &[], &[]), Path::new("."), true) {
        Err(DriverError::Spawn(sentence)) => {
            assert!(sentence.contains("escape.json"), "{sentence}");
        }
        other => panic!("{other:?}"),
    }
    assert!(rig.tokens.live(rig.run).is_empty());
    assert!(rig.fake.calls().is_empty());
}

/// A config path that leaves the config directory another way than `..` (A-L3): an absolute
/// path after the prefix (`<there>//…`, which `join` would take for the whole path), the prefix
/// alone, a `.` component. Each is refused by `wrap`, naming nothing of this box beyond it.
#[test]
fn a_staged_path_that_is_not_plain_under_the_config_directory_is_refused() {
    let (rig, mcp) = staging_rig();
    let there = mcp.there.display().to_string();
    // A file the absolute form would reach on this box: never read, never staged.
    let secret = rig.scratch.path().join("id_secret");
    std::fs::write(&secret, "PRIVATE KEY").expect("secret");
    let launcher = rig.launcher().with_mcp_dir(Some(mcp.clone()));
    for arg in [
        format!("--x={there}/{}", secret.display()),
        format!("{there}/{}", secret.display()),
        format!("--x={there}/"),
        format!("{there}/./htui-cli-1/mcp.json"),
    ] {
        match launcher.wrap(&launch("agent", &[&arg], &[], &[]), Path::new("."), true) {
            Err(DriverError::Spawn(sentence)) => {
                assert!(
                    sentence.contains("cannot be staged on the ssh target"),
                    "{arg}: {sentence}"
                );
                assert!(!sentence.contains("PRIVATE"), "{sentence}");
            }
            Ok(wrapped) => panic!("{arg} staged {:?}", wrapped.preamble),
            Err(other) => panic!("{arg}: {other:?}"),
        }
    }
    assert!(rig.tokens.live(rig.run).is_empty());
    assert!(rig.fake.calls().is_empty());
}

/// `wrap` reads nothing on this box (A-L5): a staged file past the cap, missing or not a file is
/// refused by the preamble's encoding on the blocking pool, still before the client is spawned.
#[tokio::test]
async fn a_staged_file_past_the_cap_missing_or_not_a_file_is_refused_before_the_spawn() {
    let (rig, mcp) = staging_rig();
    let there = mcp.there.display().to_string();
    let big = mcp.here.join("htui-cli-1/big.json");
    std::fs::write(
        &big,
        vec![b'x'; usize::try_from(STAGED_MAX).expect("fits") + 1],
    )
    .expect("big");
    std::fs::create_dir_all(mcp.here.join("htui-cli-1/dir.json")).expect("a directory");
    let launcher = rig.launcher().with_mcp_dir(Some(mcp.clone()));
    for (name, why) in [
        ("big.json", "bytes together"),
        ("gone.json", "cannot be read on this box"),
        ("dir.json", "is not a file on this box"),
    ] {
        let arg = format!("--mcp-config={there}/htui-cli-1/{name}");
        let wrapped = launcher
            .wrap(&launch("agent", &[&arg], &[], &[]), Path::new("."), true)
            .expect("wrap reads nothing here");
        match spawn_wrapped(wrapped).await {
            Err(DriverError::Spawn(sentence)) => {
                assert!(sentence.contains("preamble"), "{name}: {sentence}");
                assert!(sentence.contains(why), "{name}: {sentence}");
                assert!(sentence.contains(name), "{name}: {sentence}");
            }
            Err(other) => panic!("{name}: {other:?}"),
            Ok(_) => panic!("{name} spawned"),
        }
    }
    assert!(rig.tokens.live(rig.run).is_empty(), "every remote dropped");
    assert!(rig.fake.calls().is_empty(), "nothing spawned");
}

// ---------------------------------------------------------------------------------------------
// P33: the fake's forwards
// ---------------------------------------------------------------------------------------------

#[test]
fn the_fake_refuses_a_forward_whose_remote_path_exists() {
    let rig = Rig::new();
    let taken = rig.dir_path().join("taken.sock");
    std::fs::write(&taken, "").expect("taken");
    let forward = htui_agent::ssh::cli::Forward {
        remote: taken.display().to_string(),
        local: rig.relay.clone(),
    };
    let out = Command::new(rig.fake.program())
        .args(rig.cli().session_argv(&dest(), &[forward], "true", true))
        .stdin(Stdio::null())
        .output()
        .expect("fake ssh");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(255), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "remote port forwarding failed for listen path {}",
            taken.display()
        )),
        "{stderr}"
    );
    assert_eq!(
        classify_exec(out.status.code(), &stderr, &dest()).map(|err| err.to_string()),
        Some(ssh_forwarding_refused(&dest()))
    );
}

#[tokio::test]
async fn two_sessions_in_a_row_never_collide() {
    let rig = Rig::new();
    let launcher = rig.launcher();
    let mut socks = Vec::new();
    for word in ["one", "two"] {
        let wrapped = launcher
            .wrap(&sh(&format!("echo {word}")), Path::new("."), true)
            .expect("wrap");
        socks.push(token_of(&wrapped));
        let (out, _) = finish(spawn_wrapped(wrapped).await.expect("spawn")).await;
        assert_eq!(out, format!("{word}\n"));
    }
    assert_ne!(socks[0], socks[1]);
    assert_eq!(rig.preambles().len(), 2);
}

// ---------------------------------------------------------------------------------------------
// P34: the sentences
// ---------------------------------------------------------------------------------------------

#[test]
fn the_sentences_name_what_they_refuse_escaped() {
    let dest = dest();
    assert!(ssh_relay_not_open(&dest).starts_with(
        "htui's MCP relay is not open on this box, so the agent on h cannot reach htui's tools: "
    ));
    let long = ssh_run_path_too_long(&dest, "/home/a-very-long-login-directory\n", 36);
    assert!(long.contains("/home/a-very-long-login-directory"), "{long}");
    assert!(!long.contains('\n'), "{long}");
    assert!(long.contains("36"), "{long}");
    let home = ssh_home_refused(&dest, "/home/a b");
    assert!(home.contains("/home/a b"), "{home}");
    assert_eq!(
        target_unreachable_from("box-1", "h cannot be reached over ssh: refused"),
        "unreachable from box-1: h cannot be reached over ssh: refused"
    );
    assert!(!ssh_env_name_refused("A\u{1b}").contains('\u{1b}'));
    assert!(ssh_staged_file_refused("/x\n", "why").contains("why"));
}

// ---------------------------------------------------------------------------------------------
// MOD-131 M3 T4 (plan P40, P41): the container hop, over the fake ssh and the fake docker
// ---------------------------------------------------------------------------------------------

/// A launcher whose sessions run in a run's container on the remote (`ContainerHop`): the fake
/// ssh's host `h` has the fake docker on its `PATH`, the run's container `htui-run-<run>` made
/// by the fake docker's `run -d` with the run's `.htui` bound at `REMOTE_SESSION_DIR`, and the
/// fake helper standing in for `HELPER_PATH` in it.
///
/// The fake container's `/tmp` is this box's: its pid directory, `/tmp/pids-htui-run-<run>`,
/// lands in this box's `/tmp` (a real container keeps it inside), and is removed on drop.
mod hop {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::Arc;

    use htui_agent::docker::container::REMOTE_SESSION_DIR;
    use htui_agent::docker::testkit::FakeDocker;
    use htui_agent::docker::{
        HELPER_PATH, RUN_ROOT, container_gone, docker_failed, program_not_found, run_name,
    };
    use htui_agent::launch::StopSignal;
    use htui_agent::placement::{LaunchDecorator, RelayLink, Wrapped, spawn_wrapped};
    use htui_agent::shell::quote;
    use htui_agent::ssh::cli::SshCli;
    use htui_agent::ssh::launch::{
        ContainerHop, LiveTokens, SSH_KILL_SCRIPT, SSH_SESSION_WRAPPER, SSH_SIGNAL_SCRIPT,
        SshLauncher, SweepMode, sweep_command, sweep_command_in, sweep_mark_command,
    };
    use htui_agent::ssh::remote_docker::remote_docker_command;
    use htui_agent::ssh::testkit::{FAKE_HELPER, FakeSsh, write_fake_helper};
    use htui_agent::ssh::{
        ssh_docker_daemon_unreachable, ssh_docker_no_cli, ssh_docker_permission_denied,
        ssh_link_lost, ssh_relay_not_open, ssh_unreachable, ssh_workdir_missing,
    };
    use htui_core::model::RunId;
    use uuid::Uuid;

    use super::{
        HOST, await_file, await_group_gone, dest, finish, launch, running_in_group, sh,
        sigkill_client, strings, token_of,
    };

    const IMAGE: &str = "example/dev:1";
    const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const SID: &str = "0123456789ab";

    struct HopRig {
        scratch: tempfile::TempDir,
        ssh: FakeSsh,
        docker: FakeDocker,
        run: RunId,
        tokens: Arc<LiveTokens>,
        relay: PathBuf,
        local: PathBuf,
        hop: ContainerHop,
    }

    impl Drop for HopRig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.hop.pid_dir);
        }
    }

    impl HopRig {
        fn new() -> Self {
            let scratch = tempfile::Builder::new()
                .prefix("s")
                .tempdir_in("/tmp")
                .expect("scratch");
            let ssh = FakeSsh::new(scratch.path());
            let docker = FakeDocker::new(scratch.path().join("d"));
            docker.add_image(IMAGE, DIGEST);
            docker.helper(FAKE_HELPER);
            ssh.docker(HOST, &docker.program());
            let local = scratch.path().join("l");
            std::fs::create_dir_all(&local).expect("the client's directory");
            let run = RunId::from_uuid(Uuid::new_v4());
            let rig = Self {
                relay: scratch.path().join("relay.sock"),
                scratch,
                ssh,
                docker,
                run,
                tokens: Arc::new(LiveTokens::default()),
                local,
                hop: ContainerHop::of(run),
            };
            std::fs::create_dir_all(rig.dir_path()).expect("the run's .htui");
            // The helper the host keeps; a hop's session never names it.
            let _ = write_fake_helper(&rig.home().join(".cache/htui/bin"));
            let out = rig.docker_raw(&[
                "run",
                "-d",
                "--name",
                &rig.ctr(),
                "--mount",
                &format!("type=bind,src={},dst={REMOTE_SESSION_DIR}", rig.dir()),
                IMAGE,
            ]);
            assert!(out.status.success(), "{out:?}");
            rig
        }

        fn ctr(&self) -> String {
            run_name(self.run)
        }

        fn home(&self) -> PathBuf {
            self.ssh.home(HOST)
        }

        /// The container's `HOME`, where the fake helper keeps the preambles.
        fn ctr_home(&self) -> PathBuf {
            self.docker.container_dir(&self.ctr()).join("home/htui")
        }

        fn cli(&self) -> SshCli {
            SshCli::at(self.ssh.program()).with_control_dir(self.scratch.path().join("c"))
        }

        fn dir_path(&self) -> PathBuf {
            self.home()
                .join("htui-runs")
                .join(self.run.to_string())
                .join(".htui")
        }

        fn dir(&self) -> String {
            self.dir_path().to_str().expect("utf-8").to_owned()
        }

        fn bare(&self) -> SshLauncher {
            SshLauncher::new(
                self.cli(),
                dest(),
                self.run,
                self.dir(),
                format!("{}/.cache/htui/bin/htui", self.home().display()),
                self.local.clone(),
                Arc::clone(&self.tokens),
            )
        }

        /// A launcher into the run's container, its sessions forwarding to this box's relay and
        /// linking `<REMOTE_SESSION_DIR>/<SID>.addr` to it.
        fn launcher(&self) -> SshLauncher {
            self.bare()
                .with_relay(Some(self.relay.clone()))
                .with_address(format!("{REMOTE_SESSION_DIR}/{SID}.addr"))
                .with_hop(Some(self.hop.clone()))
        }

        fn pid_file(&self, token: &str) -> PathBuf {
            Path::new(&self.hop.pid_dir).join(format!("htui-exec-{token}.pid"))
        }

        /// The host-side socket of `token`'s forward.
        fn sock(&self, token: &str) -> PathBuf {
            self.dir_path().join(format!("{token}.sock"))
        }

        async fn group(&self, token: &str) -> u32 {
            let deadline = tokio::time::Instant::now() + super::WINDOW;
            loop {
                if let Some(pid) = std::fs::read_to_string(self.pid_file(token))
                    .ok()
                    .and_then(|text| text.trim().parse().ok())
                {
                    return pid;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the wrapper never recorded its group; ssh: {:?} docker: {:?}",
                    self.ssh.calls(),
                    self.docker.calls()
                );
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }

        fn preambles(&self) -> Vec<String> {
            (0..)
                .map(|n| {
                    self.ctr_home()
                        .join(format!(".htui-test-preamble-{n}.json"))
                })
                .map_while(|path| std::fs::read_to_string(path).ok())
                .collect()
        }

        /// `command` run by the fake ssh on `HOST` through the master options.
        fn raw(&self, command: &str) -> std::process::Output {
            Command::new(self.ssh.program())
                .args(self.cli().exec_argv(&dest(), &[], command))
                .stdin(Stdio::null())
                .output()
                .expect("the fake ssh runs")
        }

        /// `words`, a command string of quoted words, run in the container through the remote
        /// docker CLI: `docker exec <ctr> <words>`, each word its own docker argument.
        fn in_container(&self, words: &str) -> std::process::Output {
            let docker = remote_docker_command(&strings(&["exec", &self.ctr()]));
            self.raw(&format!("{docker} {words}"))
        }

        fn docker_raw(&self, args: &[&str]) -> std::process::Output {
            Command::new(self.docker.program())
                .args(args)
                .stdin(Stdio::null())
                .output()
                .expect("run the fake docker")
        }

        /// The fake docker's `exec` calls, in order.
        fn execs(&self) -> Vec<Vec<String>> {
            self.docker
                .calls()
                .into_iter()
                .filter(|call| call.first().map(String::as_str) == Some("exec"))
                .collect()
        }
    }

    /// A group started by hand as a wrapper in the container records one, its pid file at
    /// `path`.
    fn recorded_at(path: &Path) -> (std::process::Child, u32) {
        std::fs::create_dir_all(path.parent().expect("a directory")).expect("the pid directory");
        let child = Command::new("setsid")
            .args(["sh", "-c", r#"echo $$ >"$0"; exec sleep 1000"#])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .expect("setsid");
        let group = child.id();
        let deadline = std::time::Instant::now() + super::WINDOW;
        while std::fs::read_to_string(path)
            .map(|text| text.trim() != group.to_string())
            .unwrap_or(true)
        {
            assert!(std::time::Instant::now() < deadline, "never recorded");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        (child, group)
    }

    #[test]
    fn a_hop_is_the_runs_container_its_pid_directory_and_the_session_directory() {
        let run = RunId::from_uuid(Uuid::from_u128(0x42));
        let hop = ContainerHop::of(run);
        assert_eq!(hop.container, run_name(run));
        assert_eq!(hop.pid_dir, format!("/tmp/pids-{}", run_name(run)));
        assert_eq!(hop.sock_dir, REMOTE_SESSION_DIR);
    }

    #[tokio::test]
    async fn a_hop_sessions_argv_and_its_exec_in_the_container() {
        let rig = HopRig::new();
        let wrapped = rig
            .launcher()
            .wrap(&sh("cat >/dev/null"), Path::new("w"), true)
            .expect("wrap");
        let token = token_of(&wrapped);
        let args = wrapped.local.args.clone();
        let pairs: Vec<(&str, &str)> = args
            .windows(2)
            .map(|pair| (pair[0].as_str(), pair[1].as_str()))
            .collect();
        assert!(pairs.contains(&("-o", "ControlMaster=no")), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "-n"), "{args:?}");
        let forwards: Vec<&String> = args
            .iter()
            .zip(args.iter().skip(1))
            .filter(|(flag, _)| *flag == "-R")
            .map(|(_, spec)| spec)
            .collect();
        assert_eq!(
            forwards,
            [&format!(
                "{}/{token}.sock:{}",
                rig.dir(),
                rig.relay.display()
            )]
        );
        let command = args.last().expect("a command string").clone();
        assert!(
            command.starts_with(&remote_docker_command(&[])),
            "{command}"
        );
        let syntax = Command::new("sh")
            .args(["-n", "-c", &command])
            .output()
            .expect("sh -n");
        assert!(
            syntax.status.success(),
            "{}",
            String::from_utf8_lossy(&syntax.stderr)
        );

        let _ = finish(spawn_wrapped(wrapped).await.expect("spawn")).await;
        let mut want = strings(&[
            "exec",
            "-i",
            "-w",
            &format!("{RUN_ROOT}/w"),
            &rig.ctr(),
            "sh",
            "-c",
            SSH_SESSION_WRAPPER,
            "htui-session",
            &token,
            &rig.hop.pid_dir,
            ".",
            HELPER_PATH,
            "target-session",
            "--",
        ]);
        want.extend(strings(&["sh", "-c", "cat >/dev/null"]));
        assert_eq!(rig.execs(), [want]);
        assert!(
            rig.docker.container_dir(&rig.ctr()).join("htui/w").is_dir(),
            "docker's -w is the container's"
        );
    }

    #[tokio::test]
    async fn a_hop_command_keeps_the_master_and_names_no_helper() {
        let rig = HopRig::new();
        let wrapped = rig
            .launcher()
            .wrap(&sh("pwd"), Path::new("w"), false)
            .expect("wrap");
        let token = token_of(&wrapped);
        let args = wrapped.local.args.clone();
        let pairs: Vec<(&str, &str)> = args
            .windows(2)
            .map(|pair| (pair[0].as_str(), pair[1].as_str()))
            .collect();
        assert!(pairs.contains(&("-o", "ControlMaster=auto")), "{args:?}");
        assert!(args.iter().any(|arg| arg == "-n"), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "-R"), "{args:?}");
        assert!(wrapped.preamble.is_none());
        let command = args.last().expect("command").clone();
        assert!(!command.contains("target-session"), "{command}");

        let mut spawned = htui_agent::launch::spawn(&wrapped.local, &wrapped.local_cwd)
            .await
            .expect("spawn")
            .with_remote(Arc::clone(&wrapped.remote));
        let out = spawned.read_stdout_to_end().await.expect("stdout");
        assert!(spawned.wait().await.expect("wait").success());
        let there = rig.docker.container_dir(&rig.ctr()).join("htui/w");
        assert_eq!(
            std::fs::canonicalize(out.trim_end()).expect("pwd"),
            std::fs::canonicalize(there).expect("the container's w")
        );
        let want = strings(&[
            "exec",
            "-w",
            &format!("{RUN_ROOT}/w"),
            &rig.ctr(),
            "sh",
            "-c",
            SSH_SESSION_WRAPPER,
            "htui-session",
            &token,
            &rig.hop.pid_dir,
            ".",
            "sh",
            "-c",
            "pwd",
        ]);
        assert_eq!(rig.execs(), [want]);
    }

    #[tokio::test]
    async fn no_value_rides_on_a_hops_argument() {
        let rig = HopRig::new();
        let own = htui_core::secret::HTUI_OWN_ENV[0];
        let launch = launch(
            "sh",
            &["-c", "cat >/dev/null"],
            &[("SECRET", "v4lu3"), (own, "0wn-s3cret")],
            &["HTUI_T4_GONE"],
        );
        let wrapped = rig
            .launcher()
            .wrap(&launch, Path::new("."), true)
            .expect("wrap");
        let token = token_of(&wrapped);
        let preamble = wrapped.preamble.clone().expect("a session has a preamble");
        assert_eq!(preamble.env.keys().collect::<Vec<_>>(), ["SECRET"]);
        assert_eq!(preamble.unset, ["HTUI_T4_GONE"]);
        assert_eq!(
            preamble.link,
            Some(RelayLink {
                address: format!("{REMOTE_SESSION_DIR}/{SID}.addr"),
                socket: format!("{REMOTE_SESSION_DIR}/{token}.sock"),
            })
        );
        let _ = finish(spawn_wrapped(wrapped).await.expect("spawn")).await;

        for log in [
            rig.ssh.root().join("calls.log"),
            rig.docker.root().join("calls.log"),
        ] {
            let log =
                String::from_utf8_lossy(&std::fs::read(&log).expect("calls.log")).into_owned();
            assert!(!log.contains("v4lu3"), "{log}");
            assert!(!log.contains("0wn-s3cret"), "{log}");
        }
        let preambles = rig.preambles();
        assert_eq!(preambles.len(), 1, "{preambles:?}");
        assert!(preambles[0].contains("SECRET"), "{}", preambles[0]);
        assert!(preambles[0].contains("v4lu3"), "{}", preambles[0]);
        assert!(!preambles[0].contains(own), "{}", preambles[0]);
        assert!(
            preambles[0].contains(&format!("{REMOTE_SESSION_DIR}/{token}.sock")),
            "{}",
            preambles[0]
        );
    }

    #[tokio::test]
    async fn a_hops_group_is_recorded_in_the_containers_pid_directory() {
        let rig = HopRig::new();
        let wrapped = rig
            .launcher()
            .wrap(&sh("sleep 1000"), Path::new("."), true)
            .expect("wrap");
        let token = token_of(&wrapped);
        let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
        let group = rig.group(&token).await;
        assert!(!running_in_group(group).is_empty());
        assert!(
            !rig.dir_path()
                .join(format!("htui-exec-{token}.pid"))
                .exists(),
            "not under the host's .htui"
        );
        assert!(
            !rig.home()
                .join(".cache/htui/run")
                .join(format!("htui-exec-{token}.pid"))
                .exists(),
            "not under SSH_PID_DIR"
        );
        spawned.kill_tree().await.expect("kill");
        let _ = spawned.wait().await;
        await_group_gone(group).await;
        assert!(
            !rig.pid_file(&token).exists(),
            "the kill removed the pid file"
        );
    }

    #[tokio::test]
    async fn an_interrupt_reaches_the_agent_in_the_container() {
        let rig = HopRig::new();
        let got = rig.ctr_home().join("got-int");
        let wrapped = rig
            .launcher()
            .wrap(
                &sh(
                    r#"trap 'echo int >"$HOME/got-int"; exit 0' INT; while :; do sleep 0.05; done"#,
                ),
                Path::new("."),
                true,
            )
            .expect("wrap");
        let token = token_of(&wrapped);
        let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
        let group = rig.group(&token).await;

        spawned.signal(StopSignal::Interrupt).expect("signal");
        await_file(&got).await;
        let want = strings(&[
            "exec",
            &rig.ctr(),
            "sh",
            "-c",
            SSH_SIGNAL_SCRIPT,
            "htui-signal",
            &token,
            "INT",
            &rig.hop.pid_dir,
        ]);
        assert!(rig.execs().contains(&want), "{:?}", rig.execs());
        spawned.kill_tree().await.ok();
        let _ = spawned.wait().await;
        await_group_gone(group).await;
    }

    #[tokio::test]
    async fn a_hops_kill_leaves_no_process_of_the_group_and_removes_the_host_socket() {
        let rig = HopRig::new();
        let wrapped = rig
            .launcher()
            .wrap(&sh("sleep 1000 & sleep 1000; wait"), Path::new("."), true)
            .expect("wrap");
        let token = token_of(&wrapped);
        let remote = Arc::clone(&wrapped.remote);
        let spawned = spawn_wrapped(wrapped).await.expect("spawn");
        let group = rig.group(&token).await;
        let sock = rig.sock(&token);
        assert!(
            sock.symlink_metadata().is_ok(),
            "the forward's socket is there"
        );
        sigkill_client(&spawned);

        remote.kill().await.expect("kill");
        await_group_gone(group).await;
        assert!(
            sock.symlink_metadata().is_err(),
            "the kill removed the socket"
        );
        assert!(
            !rig.pid_file(&token).exists(),
            "the kill removed the pid file"
        );
        let want = strings(&[
            "exec",
            &rig.ctr(),
            "sh",
            "-c",
            SSH_KILL_SCRIPT,
            "htui-kill",
            &token,
            &rig.hop.pid_dir,
        ]);
        assert!(rig.execs().contains(&want), "{:?}", rig.execs());
        drop(spawned);
    }

    #[tokio::test]
    async fn a_hops_next_turn_kills_a_dead_turns_group_in_the_container_first() {
        let rig = HopRig::new();
        let launcher = rig.launcher();
        let wrapped = launcher
            .wrap(&sh("sleep 1000"), Path::new("."), true)
            .expect("wrap");
        let old = token_of(&wrapped);
        let spawned = spawn_wrapped(wrapped).await.expect("spawn");
        let group = rig.group(&old).await;
        let sock = rig.sock(&old);
        sigkill_client(&spawned);
        drop(spawned);
        assert!(!running_in_group(group).is_empty(), "the container runs on");
        assert!(
            sock.symlink_metadata().is_ok(),
            "the dead turn's socket stays"
        );

        let wrapped = launcher
            .wrap(&sh("echo next"), Path::new("."), true)
            .expect("wrap");
        let command = wrapped.local.args.last().expect("command").clone();
        let kill = format!(
            "{} >/dev/null 2>&1; rm -f -- {}; ",
            remote_docker_command(&strings(&[
                "exec",
                &rig.ctr(),
                "sh",
                "-c",
                SSH_KILL_SCRIPT,
                "htui-kill",
                &old,
                &rig.hop.pid_dir,
            ])),
            quote(&sock.display().to_string())
        );
        assert!(command.starts_with(&kill), "{command}");
        let (out, _) = finish(spawn_wrapped(wrapped).await.expect("spawn")).await;
        assert_eq!(out, "next\n");
        await_group_gone(group).await;
        assert!(sock.symlink_metadata().is_err(), "its socket is removed");

        let wrapped = launcher
            .wrap(&sh("true"), Path::new("."), true)
            .expect("wrap");
        let command = wrapped.local.args.last().expect("command");
        assert!(!command.contains(&old), "{command}");
    }

    #[test]
    fn sweep_command_passes_its_directory_as_the_socket_directory() {
        let live = strings(&["bbbbbbbbbbbb"]);
        for mode in [SweepMode::Keep("0123456789abcdef"), SweepMode::Remove] {
            assert_eq!(
                sweep_command("/r/.htui", mode, &live),
                sweep_command_in("/r/.htui", "/r/.htui", mode, &live)
            );
        }
        let removed = sweep_command("/r/.htui", SweepMode::Remove, &[]);
        assert!(removed.ends_with(" /r/.htui /r/.htui remove"), "{removed}");
        let inside = sweep_command_in(
            "/tmp/pids-x",
            REMOTE_SESSION_DIR,
            SweepMode::Keep("m"),
            &live,
        );
        assert!(
            inside.ends_with(&format!(
                " /tmp/pids-x {REMOTE_SESSION_DIR} keep m bbbbbbbbbbbb"
            )),
            "{inside}"
        );
    }

    /// P41: the open's sweep inside the container: its mark in the pid directory, then the sweep,
    /// which kills a dead group and removes its socket under `REMOTE_SESSION_DIR` (the host's
    /// `.htui` through the bind), and spares a live token and a pid file newer than the mark.
    #[tokio::test]
    async fn the_sweep_in_the_container_kills_dead_groups_and_removes_their_sockets() {
        let rig = HopRig::new();
        let (a, dead) = recorded_at(&rig.pid_file("aaaaaaaaaaaa"));
        super::backdate(&rig.pid_file("aaaaaaaaaaaa"));
        std::fs::write(rig.sock("aaaaaaaaaaaa"), "").expect("a stale socket");
        let (b, live) = recorded_at(&rig.pid_file("bbbbbbbbbbbb"));
        super::backdate(&rig.pid_file("bbbbbbbbbbbb"));
        std::fs::write(rig.sock("bbbbbbbbbbbb"), "").expect("a live socket");

        let mark = "0123456789abcdef";
        let out = rig.in_container(&format!(
            "sh -c {}",
            quote(&sweep_mark_command(&rig.hop.pid_dir, mark))
        ));
        assert!(out.status.success(), "{out:?}");
        let made = Path::new(&rig.hop.pid_dir).join(format!(".sweep-{mark}"));
        assert!(made.is_file(), "the mark is in the pid directory");
        let (c, newer) = recorded_at(&rig.pid_file("cccccccccccc"));
        std::fs::write(rig.sock("cccccccccccc"), "").expect("a newer socket");

        let out = rig.in_container(&sweep_command_in(
            &rig.hop.pid_dir,
            REMOTE_SESSION_DIR,
            SweepMode::Keep(mark),
            &strings(&["bbbbbbbbbbbb"]),
        ));
        assert!(
            out.status.success(),
            "{:?}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!made.exists(), "the sweep removed its mark");
        await_group_gone(dead).await;
        assert!(
            rig.sock("aaaaaaaaaaaa").symlink_metadata().is_err(),
            "the dead token's socket is removed through the bind"
        );
        assert!(!running_in_group(live).is_empty(), "a live token survives");
        assert!(rig.sock("bbbbbbbbbbbb").exists());
        assert!(
            !running_in_group(newer).is_empty(),
            "a newer pid file survives"
        );
        assert!(rig.sock("cccccccccccc").exists());

        // Remove mode, as a release would run it: every group, every socket.
        let out = rig.in_container(&sweep_command_in(
            &rig.hop.pid_dir,
            REMOTE_SESSION_DIR,
            SweepMode::Remove,
            &[],
        ));
        assert!(out.status.success(), "{out:?}");
        await_group_gone(live).await;
        await_group_gone(newer).await;
        assert!(rig.sock("bbbbbbbbbbbb").symlink_metadata().is_err());
        assert!(rig.sock("cccccccccccc").symlink_metadata().is_err());
        super::reap(vec![a, b, c]);
    }

    #[test]
    fn a_hop_describes_its_container_and_classifies_ssh_then_docker() {
        let rig = HopRig::new();
        let launcher = rig.launcher();
        let ctr = rig.ctr();
        assert_eq!(
            launcher.describe(),
            format!("container {ctr} on h over ssh")
        );
        assert_eq!(launcher.relay_missing(), ssh_relay_not_open(&dest()));
        let classify = |code: i32, stderr: &str| launcher.classify(Some(code), stderr);

        assert_eq!(
            classify(255, "ssh: connect to host h port 22: Connection refused\n"),
            Some(ssh_unreachable(
                &dest(),
                "ssh: connect to host h port 22: Connection refused"
            ))
        );
        assert_eq!(
            classify(255, "htui-exec: started\nsome words\n"),
            Some(ssh_link_lost(&dest()))
        );
        assert_eq!(
            classify(127, "htui-exec: docker: not found\nhtui-exec: exit 127\n"),
            Some(ssh_docker_no_cli(&dest()))
        );
        assert_eq!(
            classify(
                1,
                "Cannot connect to the Docker daemon at unix:///x.sock.\nhtui-exec: exit 1\n"
            ),
            Some(ssh_docker_daemon_unreachable(
                &dest(),
                "Cannot connect to the Docker daemon at unix:///x.sock."
            ))
        );
        assert_eq!(
            classify(
                1,
                "permission denied while trying to connect to the Docker daemon socket\nhtui-exec: exit 1\n"
            ),
            Some(ssh_docker_permission_denied(&dest()))
        );
        assert_eq!(
            classify(
                1,
                &format!(
                    "Error response from daemon: No such container: {ctr}\nhtui-exec: exit 1\n"
                )
            ),
            Some(container_gone(&ctr))
        );
        assert_eq!(
            classify(127, "htui-exec: agent: not found\nhtui-exec: exit 127\n"),
            Some(program_not_found("agent", &ctr))
        );
        let chdir = "OCI runtime exec failed: exec failed: unable to start container process: \
                     chdir to cwd (\"/htui/x\") set in config.json failed: no such file or \
                     directory: unknown";
        let missing = classify(126, &format!("{chdir}\nhtui-exec: exit 126\n"));
        assert_eq!(
            missing,
            Some(docker_failed(&format!("exec in container {ctr}"), chdir))
        );
        assert_ne!(missing, Some(ssh_workdir_missing(&dest(), "/htui/x")));
        assert_eq!(
            classify(
                3,
                "htui-exec: started\nthe agent's own\nhtui-exec: exit 3\nhtui-exec: exit 3\n"
            ),
            None
        );
        assert_eq!(
            classify(
                255,
                "htui-exec: started\nsaid\nhtui-exec: exit 255\nhtui-exec: exit 255\n"
            ),
            None
        );
        assert_eq!(launcher.classify(Some(0), ""), None);
    }

    /// The rows through the real fake: a program not in the container, and a container gone.
    #[tokio::test]
    async fn a_hops_failures_classify_as_dockers() {
        let rig = HopRig::new();
        let launcher = rig.launcher();
        let wrapped = launcher
            .wrap(
                &launch("htui-t4-no-such-program", &[], &[], &[]),
                Path::new("."),
                false,
            )
            .expect("wrap");
        let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
        let status = spawned.wait().await.expect("wait");
        let stderr = spawned.stderr_tail().join("\n");
        assert_eq!(
            launcher.classify(status.code(), &stderr),
            Some(program_not_found("htui-t4-no-such-program", &rig.ctr())),
            "{status:?} {stderr}"
        );

        let out = rig.docker_raw(&["rm", "-f", &rig.ctr()]);
        assert!(out.status.success(), "{out:?}");
        let wrapped = launcher
            .wrap(&sh("true"), Path::new("."), true)
            .expect("wrap");
        let mut spawned = spawn_wrapped(wrapped).await.expect("spawn");
        let status = spawned.wait().await.expect("wait");
        let stderr = spawned.stderr_tail().join("\n");
        assert_eq!(
            launcher.classify(status.code(), &stderr),
            Some(container_gone(&rig.ctr())),
            "{status:?} {stderr}"
        );
    }

    /// Without a hop every argv, command string and preamble is M2's, byte for byte.
    #[test]
    fn without_a_hop_the_launch_is_m2s() {
        let rig = HopRig::new();
        let launch = launch("agent", &["--acp"], &[("SECRET", "v")], &["GONE"]);
        let address = format!("{}/{SID}.addr", rig.dir());
        let m2 = rig
            .bare()
            .with_relay(Some(rig.relay.clone()))
            .with_address(address.clone());
        let none = rig
            .bare()
            .with_relay(Some(rig.relay.clone()))
            .with_address(address)
            .with_hop(None);
        // The token is fresh per launch: each is read off its own launch and set aside.
        let fixed = |wrapped: &Wrapped| {
            let token = token_of(wrapped);
            let args: Vec<String> = wrapped
                .local
                .args
                .iter()
                .map(|arg| arg.replace(&token, "TOKEN"))
                .collect();
            let preamble = wrapped.preamble.clone().map(|mut preamble| {
                if let Some(link) = &mut preamble.link {
                    link.socket = link.socket.replace(&token, "TOKEN");
                }
                preamble
            });
            (
                wrapped.local.command.clone(),
                args,
                wrapped.local_cwd.clone(),
                preamble,
            )
        };
        // Every launch is held, so no later one kills an earlier one's group first.
        let mut held = Vec::new();
        for (cwd, stdin) in [("w", true), ("/abs", true), ("w", false)] {
            let launch = if stdin { launch.clone() } else { sh("true") };
            let one = m2.wrap(&launch, Path::new(cwd), stdin).expect("wrap");
            let two = none.wrap(&launch, Path::new(cwd), stdin).expect("wrap");
            assert_eq!(fixed(&one), fixed(&two), "{cwd} {stdin}");
            assert!(
                one.local
                    .args
                    .last()
                    .is_some_and(|command| command
                        .starts_with(&format!("sh -c {}", quote(SSH_SESSION_WRAPPER)))),
                "{:?}",
                one.local.args
            );
            held.extend([one, two]);
        }
        drop(held);
        assert_eq!(m2.describe(), "h over ssh");
        assert_eq!(none.describe(), "h over ssh");
        assert_eq!(
            none.classify(Some(126), "htui-exec: cannot enter /nowhere\n"),
            Some(ssh_workdir_missing(&dest(), "/nowhere"))
        );
    }
}
