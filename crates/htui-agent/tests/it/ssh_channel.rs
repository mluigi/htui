//! MOD-131 M1 T2: the ssh channel (`htui_agent::ssh`), driven over the fake ssh CLI.
//!
//! The fake (`htui_agent::ssh::testkit::FakeSsh`) runs every command string on this box under
//! `setsid -w sh -c`, in a home of its own per host, so these cases exercise the real wrapper,
//! the real kill script and the real classification of ssh's messages without an sshd.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use htui_agent::ssh::channel::{
    SSH_EXEC_WRAPPER, SSH_PID_DIR, SshChannel, command_string, kill_command,
};
use htui_agent::ssh::cli::{Forward, SshCli, classify_exec, strip_exited};
use htui_agent::ssh::testkit::FakeSsh;
use htui_agent::ssh::{
    SshDest, no_ssh_cli, ssh_auth_refused, ssh_forwarding_refused, ssh_host_key_changed,
    ssh_host_key_unknown, ssh_link_lost, ssh_no_posix_sh, ssh_program_not_found, ssh_unreachable,
    ssh_workdir_missing,
};
use htui_agent::target_channel::{
    ChannelError, ExecOutput, ExecSpec, KILL_SCRIPT, KILL_TIMEOUT, OUTPUT_TAIL, StdinFrom,
    StdoutTo, TargetChannel,
};

const SHORT: Duration = Duration::from_secs(60);
const HOST: &str = "devbox";

fn spec(argv: &[&str]) -> ExecSpec {
    ExecSpec {
        verb: "probe",
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: SHORT,
    }
}

fn dest() -> SshDest {
    SshDest {
        host: HOST.to_owned(),
        user: None,
        port: None,
    }
}

/// A fake ssh, a control directory of the test's own, and a channel to `HOST` at `.`.
struct Rig {
    scratch: tempfile::TempDir,
    fake: FakeSsh,
    channel: SshChannel,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = FakeSsh::new(scratch.path().join("ssh"));
        let channel = SshChannel::new(Self::cli_of(&scratch, &fake), dest(), ".".to_owned());
        Self {
            scratch,
            fake,
            channel,
        }
    }

    fn cli_of(scratch: &tempfile::TempDir, fake: &FakeSsh) -> SshCli {
        SshCli::at(fake.program()).with_control_dir(scratch.path().join("ctl"))
    }

    fn cli(&self) -> SshCli {
        Self::cli_of(&self.scratch, &self.fake)
    }

    async fn run(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
        self.channel.exec(spec).await
    }

    fn scratch(&self) -> &Path {
        self.scratch.path()
    }

    /// The token of the last exec the channel made through the wrapper.
    fn last_token(&self) -> String {
        let calls = self.fake.calls();
        calls
            .iter()
            .rev()
            .find_map(|call| token_after(call.last()?, "' htui-exec "))
            .expect("an exec through the wrapper")
    }

    /// The kill exec for `token`, if one was made.
    fn kill_call(&self, token: &str) -> Option<Vec<String>> {
        let want = kill_command(token);
        self.fake
            .calls()
            .into_iter()
            .find(|call| call.last() == Some(&want))
    }

    /// The remote's private directory of pid files, under its home.
    fn pid_dir(&self) -> PathBuf {
        self.fake.home(HOST).join(".cache/htui/run")
    }

    fn pid_file(&self, token: &str) -> PathBuf {
        self.pid_dir().join(format!("htui-exec-{token}.pid"))
    }

    /// `command` run by the fake ssh on `HOST` with this rig's options, as the channel would.
    fn raw(&self, command: &str) -> std::process::Output {
        Command::new(self.fake.program())
            .args(self.cli().exec_argv(&dest(), &[], command))
            .stdin(std::process::Stdio::null())
            .output()
            .expect("the fake ssh runs")
    }
}

/// The word after `marker` in a command string.
fn token_after(command: &str, marker: &str) -> Option<String> {
    let (_, rest) = command.split_once(marker)?;
    Some(rest.split(' ').next()?.to_owned())
}

#[test]
fn the_exec_argv_carries_the_base_options_and_ends_with_the_host_and_the_command() {
    let scratch = tempfile::tempdir().expect("scratch");
    let ctl = scratch.path().join("ctl");
    let cli = SshCli::at("/usr/bin/ssh").with_control_dir(ctl.clone());
    let command = command_string("tok", ".", &["git".to_owned(), "status".to_owned()]);
    let argv = cli.exec_argv(&dest(), &[], &command);
    let control_path = format!("ControlPath={}/%C", ctl.display());
    let want: Vec<String> = [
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
        "ControlMaster=auto",
        "-o",
        &control_path,
        "-o",
        "ControlPersist=60",
        "--",
        HOST,
        &command,
    ]
    .map(str::to_owned)
    .into();
    assert_eq!(argv, want);
    assert!(ctl.is_dir(), "the control directory is made");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&ctl).expect("ctl").permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{mode:o}");
    }

    // `-p` and `-l` only when set, then each forward, all before `--`.
    let full = SshDest {
        host: "build.example.org".to_owned(),
        user: Some("dev".to_owned()),
        port: Some(2222),
    };
    let forwards = [Forward {
        remote: "relay.sock".to_owned(),
        local: PathBuf::from("/run/htui/relay.sock"),
    }];
    let argv = cli.exec_argv(&full, &forwards, "true");
    let tail: Vec<&str> = argv[17..].iter().map(String::as_str).collect();
    assert_eq!(
        tail,
        [
            "-p",
            "2222",
            "-l",
            "dev",
            "-o",
            "ExitOnForwardFailure=yes",
            "-R",
            "relay.sock:/run/htui/relay.sock",
            "--",
            "build.example.org",
            "true",
        ]
    );
}

#[test]
fn the_command_string_and_the_wrapper_parse_as_posix_sh() {
    let argv = [
        "git",
        "-C",
        "htui-runs/r/repo",
        "commit",
        "-m",
        "it's a \"message\" with $HOME, `id` and\na newline\\",
        "",
    ]
    .map(str::to_owned);
    let command = command_string("tok", ".", &argv);
    assert!(command.starts_with("sh -c '"), "{command}");
    for script in [command.as_str(), SSH_EXEC_WRAPPER, KILL_SCRIPT] {
        let out = Command::new("sh")
            .args(["-n", "-c", script])
            .output()
            .expect("sh -n");
        assert!(out.status.success(), "{script}: {out:?}");
    }
    // Run by a shell, the command string hands the wrapper exactly the argv.
    let echo = command.replacen(
        &format!("sh -c {}", htui_agent::shell::quote(SSH_EXEC_WRAPPER)),
        "printf '<%s>' ",
        1,
    );
    let out = Command::new("sh").args(["-c", &echo]).output().expect("sh");
    let mut want = "<htui-exec><tok><.>".to_owned();
    for arg in &argv {
        want.push_str(&format!("<{arg}>"));
    }
    assert_eq!(String::from_utf8_lossy(&out.stdout), want);
}

#[test]
fn a_control_dir_too_long_for_its_hash_turns_multiplexing_off() {
    let scratch = tempfile::tempdir().expect("scratch");
    // `<dir>/` and the 40 characters of `%C` past 100 bytes.
    let long = scratch.path().join("c".repeat(100));
    let argv = SshCli::at("ssh")
        .with_control_dir(long.clone())
        .exec_argv(&dest(), &[], "true");
    assert!(argv.contains(&"ControlMaster=no".to_owned()), "{argv:?}");
    assert!(
        !argv.iter().any(|arg| arg.starts_with("ControlPath=")
            || arg.starts_with("ControlPersist=")
            || arg == "ControlMaster=auto"),
        "{argv:?}"
    );

    // A directory that cannot be made falls back alike.
    let blocked = scratch.path().join("file");
    std::fs::write(&blocked, b"").expect("file");
    let argv = SshCli::at("ssh")
        .with_control_dir(blocked.join("ctl"))
        .exec_argv(&dest(), &[], "true");
    assert!(argv.contains(&"ControlMaster=no".to_owned()), "{argv:?}");
}

/// `dir` padded under `base` to exactly `len` bytes, or `None` when `base` is longer already.
fn dir_of_len(base: &Path, len: usize) -> Option<PathBuf> {
    let base_len = base.as_os_str().len() + 1;
    (len > base_len).then(|| base.join("c".repeat(len - base_len)))
}

fn multiplexes(dir: &Path) -> bool {
    let argv = SshCli::at("ssh")
        .with_control_dir(dir)
        .exec_argv(&dest(), &[], "true");
    let auto = argv.contains(&"ControlMaster=auto".to_owned());
    let off = argv.contains(&"ControlMaster=no".to_owned());
    assert!(auto != off, "{argv:?}");
    auto
}

/// The master binds `<ControlPath>.<16 random>` first, so a 107-byte socket path leaves 49
/// bytes for the directory: `<dir>/`, the 40 of `%C`, and those 17.
#[test]
fn a_control_dir_past_49_bytes_turns_multiplexing_off() {
    // A short base of its own: the system temp dir may be long.
    let base = Path::new("/tmp").join(format!("hc{}", std::process::id()));
    std::fs::create_dir_all(&base).expect("base");
    struct Gone(PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _gone = Gone(base.clone());
    for len in 50..=59 {
        let dir = dir_of_len(&base, len).expect("a short base");
        assert_eq!(dir.as_os_str().len(), len);
        assert!(!multiplexes(&dir), "{len} bytes");
    }
    let dir = dir_of_len(&base, 49).expect("a short base");
    assert!(multiplexes(&dir), "49 bytes");
}

/// ssh reads `%` in a `ControlPath` as a token and the option's value as its own words.
#[test]
fn a_control_dir_with_whitespace_a_percent_or_a_quote_turns_multiplexing_off() {
    let scratch = tempfile::tempdir().expect("scratch");
    for name in ["a b", "a\tb", "a%b", "a\"b", "a'b"] {
        assert!(!multiplexes(&scratch.path().join(name)), "{name:?}");
    }
    assert!(multiplexes(&scratch.path().join("ok")));
}

/// A control directory removed under a running process (tmpfiles ageing, a logout) is made
/// again on the next call.
#[test]
fn a_vanished_control_dir_is_made_again() {
    let scratch = tempfile::tempdir().expect("scratch");
    let ctl = scratch.path().join("ctl");
    let cli = SshCli::at("ssh").with_control_dir(ctl.clone());
    let _ = cli.exec_argv(&dest(), &[], "true");
    assert!(ctl.is_dir());
    std::fs::remove_dir(&ctl).expect("removed");
    let argv = cli.exec_argv(&dest(), &[], "true");
    assert!(argv.contains(&"ControlMaster=auto".to_owned()), "{argv:?}");
    assert!(ctl.is_dir(), "made again");
}

/// A command's stderr without a final newline: the wrapper's exit line follows on the same
/// line, and is still read and stripped.
#[tokio::test]
async fn an_unterminated_stderr_keeps_the_exit_line_apart() {
    let rig = Rig::new();
    for code in [255, 1, 0] {
        let script = format!("printf x >&2; exit {code}");
        let out = rig
            .run(&spec(&["sh", "-c", &script]))
            .await
            .unwrap_or_else(|err| panic!("{code}: the command's answer, got {err:?}"));
        assert_eq!(out.code, Some(code), "{out:?}");
        assert_eq!(out.stderr, "x", "{out:?}");
    }
    let d = dest();
    assert!(classify_exec(Some(255), "htui-exec: started\nxhtui-exec: exit 255\n", &d).is_none());
    assert!(matches!(
        classify_exec(Some(255), "htui-exec: started\nxhtui-exec: exit 25\n", &d),
        Some(ChannelError::Unreachable(_))
    ));
    assert_eq!(strip_exited("said\nxhtui-exec: exit 1\n"), "said\nx");
    assert_eq!(strip_exited("said\nhtui-exec: exit 1\n"), "said\n");
    assert_eq!(
        strip_exited("xhtui-exec: exit 255\nConnection closed.\n"),
        "xConnection closed.\n"
    );
}

/// Plan P5 hardened: the pid files live in a directory of the login user's own, `0700`, under
/// the remote home, never in the remote's shared `/tmp`.
#[tokio::test]
async fn the_pid_file_lives_in_a_private_directory_under_the_remote_home() {
    let rig = Rig::new();
    assert_eq!(SSH_PID_DIR, "$HOME/.cache/htui/run");
    let out = rig
        .run(&spec(&["sh", "-c", r#"ls "$HOME/.cache/htui/run""#]))
        .await
        .expect("exec");
    let token = rig.last_token();
    assert_eq!(out.stdout, format!("htui-exec-{token}.pid\n"), "{out:?}");
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |dir: &Path| {
        std::fs::metadata(dir)
            .expect("the pid dir")
            .permissions()
            .mode()
    };
    assert_eq!(mode(&rig.pid_dir()) & 0o777, 0o700);
    assert!(!rig.pid_file(&token).exists(), "the pid file is removed");
    let in_tmp: Vec<_> = std::fs::read_dir(rig.fake.tmp(HOST))
        .expect("the host's tmp")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .collect();
    assert!(in_tmp.is_empty(), "{in_tmp:?}");

    // A directory someone opened up is made private again.
    std::fs::set_permissions(rig.pid_dir(), std::fs::Permissions::from_mode(0o755)).expect("chmod");
    rig.run(&spec(&["true"])).await.expect("exec");
    assert_eq!(mode(&rig.pid_dir()) & 0o777, 0o700);
}

/// A pid file already there under the token is someone else's: the wrapper refuses to run the
/// command (126) rather than write over it.
#[test]
fn a_pid_file_already_there_refuses_the_command() {
    let rig = Rig::new();
    std::fs::create_dir_all(rig.pid_dir()).expect("the pid dir");
    std::fs::write(rig.pid_file("tok"), "1\n").expect("a planted pid file");
    let ran = rig.scratch().join("ran");
    let argv = [
        "sh".to_owned(),
        "-c".to_owned(),
        format!("touch '{}'", ran.display()),
    ];
    let out = rig.raw(&command_string("tok", ".", &argv));
    assert_eq!(out.status.code(), Some(126), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("htui-exec: "), "{stderr}");
    assert!(!stderr.contains("htui-exec: started"), "{stderr}");
    assert!(!ran.exists(), "the command never ran");
    assert_eq!(
        std::fs::read_to_string(rig.pid_file("tok")).expect("still there"),
        "1\n"
    );
}

/// A process in a group of its own, killed on drop.
struct Victim(std::process::Child);

impl Victim {
    fn start() -> Self {
        use std::os::unix::process::CommandExt as _;
        Self(
            Command::new("sleep")
                .arg("300")
                .process_group(0)
                .spawn()
                .expect("sleep"),
        )
    }

    fn group(&self) -> String {
        self.0.id().to_string()
    }

    fn alive(&mut self) -> bool {
        self.0.try_wait().expect("try_wait").is_none()
    }
}

impl Drop for Victim {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `KILL_SCRIPT` with its pid directory `dir`, for `token`.
fn kill_in(dir: &Path, token: &str) -> std::process::Output {
    Command::new("sh")
        .args(["-c", KILL_SCRIPT, "htui-kill", token])
        .arg(dir)
        .output()
        .expect("sh")
}

/// The kill acts only on a regular file of this user's that names a group past 1: a planted
/// symlink, `1` (every process), `0` or anything but digits is refused and kills nothing.
#[test]
fn the_kill_script_refuses_a_pid_file_that_is_not_a_plain_group() {
    let scratch = tempfile::tempdir().expect("scratch");
    let dir = scratch.path();
    let mut victim = Victim::start();
    let pid_file = dir.join("htui-exec-tok.pid");

    let elsewhere = dir.join("elsewhere");
    std::fs::write(&elsewhere, format!("{}\n", victim.group())).expect("elsewhere");
    std::os::unix::fs::symlink(&elsewhere, &pid_file).expect("symlink");
    let out = kill_in(dir, "tok");
    assert!(!out.status.success(), "{out:?}");
    assert!(victim.alive(), "a symlinked pid file killed");
    assert!(
        std::fs::symlink_metadata(&pid_file).is_ok(),
        "left as it is"
    );
    std::fs::remove_file(&pid_file).expect("rm");

    for bad in ["1", "0", "-1", "12 34", "abc", "01"] {
        std::fs::write(&pid_file, format!("{bad}\n")).expect("pid file");
        let out = kill_in(dir, "tok");
        assert!(!out.status.success(), "{bad:?}: {out:?}");
        assert!(victim.alive(), "{bad:?} killed");
    }

    std::fs::write(&pid_file, format!("{}\n", victim.group())).expect("pid file");
    let out = kill_in(dir, "tok");
    assert!(out.status.success(), "{out:?}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while victim.alive() {
        assert!(Instant::now() < deadline, "the group outlived the kill");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!pid_file.exists(), "the kill removed the pid file");

    // No pid yet: the mark the wrapper honours, in the same directory.
    let out = kill_in(dir, "early");
    assert!(out.status.success(), "{out:?}");
    assert!(dir.join("htui-exec-early.pid.killed").exists());

    // A remote whose pid directory no wrapper has made yet: the kill makes it, private, and
    // still leaves the mark, so a wrapper that starts after it never runs the command.
    let fresh = dir.join("fresh").join("run");
    let out = kill_in(&fresh, "first");
    assert!(out.status.success(), "{out:?}");
    assert!(fresh.join("htui-exec-first.pid.killed").exists());
    let mode = std::fs::metadata(&fresh).expect("fresh").permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o700
    );
}

/// A client that never started (its stdin file cannot be opened) ran nothing on the remote,
/// so no kill exec goes there.
#[tokio::test]
async fn an_exec_whose_client_never_started_sends_no_kill() {
    let rig = Rig::new();
    let mut cat = spec(&["cat"]);
    cat.stdin = StdinFrom::File {
        path: rig.scratch().join("no-such-input"),
        offset: 0,
    };
    rig.run(&cat).await.expect_err("no stdin");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(rig.fake.calls().is_empty(), "{:?}", rig.fake.calls());
    assert!(!rig.pid_dir().exists());
}

#[tokio::test]
async fn a_command_runs_in_the_remote_home_and_its_answers_pass_through() {
    let rig = Rig::new();
    let out = rig
        .run(&spec(&[
            "sh",
            "-c",
            "pwd -P; echo \"home=$HOME\"; echo said >&2; exit 3",
        ]))
        .await
        .expect("exec");
    let home = rig.fake.home(HOST).canonicalize().expect("home");
    assert_eq!(
        out.stdout,
        format!("{}\nhome={}\n", home.display(), home.display())
    );
    assert_eq!(out.stderr, "said\n", "the started line is stripped");
    assert_eq!(out.code, Some(3));

    // A relative path resolves under the login directory, as MOD-132's `htui-runs/…` does.
    let out = rig
        .run(&spec(&[
            "sh",
            "-c",
            "mkdir -p htui-runs/r && printf x > htui-runs/r/f",
        ]))
        .await
        .expect("exec");
    assert!(out.ok(), "{out:?}");
    assert_eq!(
        std::fs::read(rig.fake.home(HOST).join("htui-runs/r/f")).expect("the file"),
        b"x"
    );

    // An argument with spaces, quotes and `$` arrives as one word, untouched.
    let awkward = "it's \"$HOME\" `id`\n";
    let out = rig
        .run(&spec(&["printf", "%s", awkward]))
        .await
        .expect("exec");
    assert_eq!(out.stdout, awkward);

    // Every call went to the host with the base options.
    let calls = rig.fake.calls();
    assert!(
        calls.iter().all(|call| {
            call.first().map(String::as_str) == Some("-T")
                && call.contains(&"BatchMode=yes".to_owned())
                && call[call.len() - 3..call.len() - 1] == ["--".to_owned(), HOST.to_owned()]
        }),
        "{calls:?}"
    );
}

#[tokio::test]
async fn the_working_directory_is_entered_or_named() {
    let rig = Rig::new();
    std::fs::create_dir_all(rig.fake.home(HOST).join("htui-runs/r")).expect("dir");
    let into = SshChannel::new(rig.cli(), dest(), "htui-runs/r".to_owned());
    let out = into
        .exec(&spec(&["sh", "-c", "pwd -P"]))
        .await
        .expect("exec");
    assert!(
        out.stdout.trim_end().ends_with("/home/htui-runs/r"),
        "{out:?}"
    );

    let missing = SshChannel::new(rig.cli(), dest(), "no/such dir".to_owned());
    match missing.exec(&spec(&["true"])).await {
        Err(ChannelError::Spawn(said)) => {
            assert_eq!(said, ssh_workdir_missing(&dest(), "no/such dir"));
        }
        other => panic!("expected Spawn, got {other:?}"),
    }
}

#[tokio::test]
async fn stdin_comes_from_a_file_at_an_offset() {
    let rig = Rig::new();
    let input = write(rig.scratch(), "input", b"HEADER-TO-SKIP\npayload bytes\n");
    let mut cat = spec(&["cat"]);
    cat.stdin = StdinFrom::File {
        path: input,
        offset: "HEADER-TO-SKIP\n".len() as u64,
    };
    let out = rig.run(&cat).await.expect("exec");
    assert!(out.ok(), "{out:?}");
    assert_eq!(out.stdout, "payload bytes\n");

    let mut bytes = vec![b'h'; 100];
    bytes.extend(std::iter::repeat_n(b'p', 3 * 1024 * 1024));
    let big = write(rig.scratch(), "big", &bytes);
    let mut counting = spec(&["sh", "-c", "wc -c; echo done >&2"]);
    counting.stdin = StdinFrom::File {
        path: big,
        offset: 100,
    };
    let out = rig.run(&counting).await.expect("exec");
    assert_eq!(out.stdout.trim(), (3 * 1024 * 1024).to_string(), "{out:?}");
    assert_eq!(out.stderr, "done\n");

    let out = rig.run(&spec(&["sh", "-c", "wc -c"])).await.expect("exec");
    assert_eq!(out.stdout.trim(), "0", "{out:?}");
}

#[tokio::test]
async fn stdout_to_a_file_is_counted_and_over_the_cap_is_killed_and_removed() {
    let rig = Rig::new();
    let target = rig.scratch().join("out.bin");
    let mut hello = spec(&["printf", "hello"]);
    hello.stdout = StdoutTo::File {
        path: target.clone(),
        cap: 1024,
    };
    let out = rig.run(&hello).await.expect("exec");
    assert!(out.ok(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(std::fs::read(&target).expect("the file"), b"hello");
    assert_eq!(out.stdout_bytes, 5);

    let capped = rig.scratch().join("capped.bin");
    let pid_file = rig.scratch().join("pid");
    let script = format!("echo $$ > '{}'; exec yes", pid_file.display());
    let mut endless = spec(&["sh", "-c", &script]);
    endless.verb = "endless";
    endless.stdout = StdoutTo::File {
        path: capped.clone(),
        cap: 4096,
    };
    let err = rig.run(&endless).await.expect_err("over the cap");
    assert!(
        matches!(
            err,
            ChannelError::OverCap {
                verb: "endless",
                cap: 4096
            }
        ),
        "{err:?}"
    );
    assert!(!capped.exists(), "the over-cap file is removed");
    let token = rig.last_token();
    assert!(rig.kill_call(&token).is_some(), "{:?}", rig.fake.calls());
    assert_gone(&pid_file).await;
}

#[tokio::test]
async fn the_deadline_kills_the_whole_group_on_the_remote() {
    let rig = Rig::new();
    let pid_file = rig.scratch().join("pid");
    let group_file = rig.scratch().join("group");
    // The background `sleep` is in the command's group: only the kill exec reaches it, since
    // killing the local client leaves the remote side running.
    let script = format!(
        "cut -d' ' -f5 /proc/$$/stat > '{group}'; sleep 300 & echo $! > '{pid}.tmp'; \
         mv '{pid}.tmp' '{pid}'; sleep 300",
        group = group_file.display(),
        pid = pid_file.display()
    );
    let mut sleeper = spec(&["sh", "-c", &script]);
    sleeper.verb = "sleeper";
    sleeper.timeout = Duration::from_secs(1);
    let started = Instant::now();
    let err = rig.run(&sleeper).await.expect_err("timed out");
    assert!(
        matches!(err, ChannelError::TimedOut { verb: "sleeper", after } if after == Duration::from_secs(1)),
        "{err:?}"
    );
    let bound = Duration::from_secs(1) + Duration::from_secs(5) + KILL_TIMEOUT;
    assert!(started.elapsed() < bound, "{:?}", started.elapsed());
    let token = rig.last_token();
    let kill = rig.kill_call(&token).expect("the kill exec ran");
    assert!(!kill.contains(&"-R".to_owned()), "{kill:?}");
    assert!(kill.contains(&"BatchMode=yes".to_owned()), "{kill:?}");
    assert!(
        !rig.pid_file(&token).exists(),
        "the kill removed the pid file"
    );
    assert_gone(&pid_file).await;
    let group = std::fs::read_to_string(&group_file).expect("the group was written");
    assert_group_gone(group.trim()).await;
    let alive = Command::new("kill")
        .args(["-0", "--", &format!("-{}", group.trim())])
        .stderr(std::process::Stdio::null())
        .status()
        .expect("kill -0");
    assert!(
        !alive.success() || zombies_only(group.trim()),
        "group {group} is alive"
    );
}

#[tokio::test]
async fn a_dropped_exec_kills_the_group_on_the_remote() {
    let rig = Rig::new();
    let pid_file = rig.scratch().join("pid");
    let script = format!(
        "sleep 300 & echo $! > '{pid}.tmp'; mv '{pid}.tmp' '{pid}'; sleep 300",
        pid = pid_file.display()
    );
    let sleeper = spec(&["sh", "-c", &script]);
    {
        let exec = rig.run(&sleeper);
        tokio::pin!(exec);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !pid_file.exists() {
            assert!(Instant::now() < deadline, "the command never started");
            tokio::select! {
                out = &mut exec => panic!("the sleeper ended: {out:?}"),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    }
    let token = rig.last_token();
    let deadline = Instant::now() + KILL_TIMEOUT;
    while rig.kill_call(&token).is_none() {
        assert!(
            Instant::now() < deadline,
            "no kill exec: {:?}",
            rig.fake.calls()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_gone(&pid_file).await;
}

#[tokio::test]
async fn a_forward_is_a_socket_on_the_remote_for_the_command_only() {
    let rig = Rig::new();
    let local = rig.scratch().join("relay.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&local).expect("bind");
    let channel = SshChannel::new(rig.cli(), dest(), ".".to_owned())
        .with_forward("relay.sock".to_owned(), local.clone());
    let out = channel
        .exec(&spec(&["sh", "-c", "test -S relay.sock && echo socket"]))
        .await
        .expect("exec");
    assert_eq!(out.stdout, "socket\n", "{out:?}");
    assert!(
        std::fs::symlink_metadata(rig.fake.home(HOST).join("relay.sock")).is_err(),
        "the forward ends with the command"
    );
    let calls = rig.fake.calls();
    let call = calls.last().expect("a call");
    let at = call.iter().position(|arg| arg == "-R").expect("-R");
    assert_eq!(call[at + 1], format!("relay.sock:{}", local.display()));
    assert_eq!(call[at - 1], "ExitOnForwardFailure=yes");

    rig.fake.refuse_forwarding(HOST);
    match channel.exec(&spec(&["true"])).await {
        Err(ChannelError::Unreachable(said)) => {
            assert_eq!(said, ssh_forwarding_refused(&dest()));
            assert!(said.contains("AllowStreamLocalForwarding"), "{said}");
            assert!(said.contains("DisableForwarding"), "{said}");
        }
        other => panic!("expected Unreachable, got {other:?}"),
    }
}

#[tokio::test]
async fn sshs_own_failures_are_errors_naming_the_destination() {
    let rig = Rig::new();
    let unreachable = |result: Result<ExecOutput, ChannelError>| match result {
        Err(ChannelError::Unreachable(said)) => said,
        other => panic!("expected Unreachable, got {other:?}"),
    };
    let spawn = |result: Result<ExecOutput, ChannelError>| match result {
        Err(ChannelError::Spawn(said)) => said,
        other => panic!("expected Spawn, got {other:?}"),
    };

    rig.fake.fail_next(
        HOST,
        255,
        "No ED25519 host key is known for devbox and you have requested strict checking.\nHost key verification failed.\n",
    );
    let said = unreachable(rig.run(&spec(&["true"])).await);
    assert_eq!(said, ssh_host_key_unknown(&dest()));
    assert!(said.contains("ssh devbox"), "{said}");

    rig.fake.fail_next(
        HOST,
        255,
        "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\nHost key verification failed.\n",
    );
    assert_eq!(
        unreachable(rig.run(&spec(&["true"])).await),
        ssh_host_key_changed(&dest())
    );

    rig.fake
        .fail_next(HOST, 255, "dev@devbox: Permission denied (publickey).\n");
    assert_eq!(
        unreachable(rig.run(&spec(&["true"])).await),
        ssh_auth_refused(&dest())
    );

    rig.fake.unreachable(HOST);
    assert_eq!(
        unreachable(rig.run(&spec(&["true"])).await),
        ssh_unreachable(
            &dest(),
            "ssh: connect to host devbox port 22: Connection refused"
        )
    );

    let other = Rig::new();
    let said = spawn(other.run(&spec(&["no-such-program-here", "x"])).await);
    assert_eq!(said, ssh_program_not_found("no-such-program-here", &dest()));

    other
        .fake
        .fail_next(HOST, 127, "bash: line 1: sh: command not found\n");
    assert_eq!(
        spawn(other.run(&spec(&["true"])).await),
        ssh_no_posix_sh(&dest())
    );

    let missing = SshChannel::new(
        SshCli::at(other.scratch().join("no-ssh-here")),
        dest(),
        ".".to_owned(),
    );
    match missing.exec(&spec(&["true"])).await {
        Err(ChannelError::Unreachable(said)) => {
            assert!(said.starts_with(&no_ssh_cli("")[..10]), "{said}");
        }
        other => panic!("expected Unreachable, got {other:?}"),
    }

    // A classified exec removes the stdout file it made.
    let target = other.scratch().join("out.bin");
    other.fake.fail_next(
        HOST,
        255,
        "kex_exchange_identification: read: Connection reset by peer\n",
    );
    let mut to_file = spec(&["true"]);
    to_file.stdout = StdoutTo::File {
        path: target.clone(),
        cap: 1024,
    };
    unreachable(other.run(&to_file).await);
    assert!(!target.exists());
}

#[tokio::test]
async fn once_started_an_exit_255_is_the_commands_answer() {
    let rig = Rig::new();
    // ssh's own words from the command, or none at all: the wrapper's exit line says the command
    // ended with 255, and it never reaches the answer.
    for (script, stderr) in [
        (
            "echo 'ssh: connect to host x port 22: refused' >&2; exit 255",
            "ssh: connect to host x port 22: refused\n",
        ),
        (
            "echo working; echo 'Connection to devbox closed by remote host.' >&2; exit 255",
            "Connection to devbox closed by remote host.\n",
        ),
        ("exit 255", ""),
    ] {
        let out = rig
            .run(&spec(&["sh", "-c", script]))
            .await
            .expect("the command's answer");
        assert_eq!(out.code, Some(255), "{script}");
        assert_eq!(out.stderr, stderr, "{script}");
    }
}

/// With a shared connection, ssh says nothing when the link goes: the client exits 255 after the
/// started line, and the command goes on running on the remote until the kill exec reaches it.
#[tokio::test]
async fn a_link_lost_once_started_is_unreachable_and_kills_the_group() {
    let rig = Rig::new();
    let group_file = rig.scratch().join("group");
    let script = format!(
        "cut -d' ' -f5 /proc/$$/stat > '{group}.tmp'; mv '{group}.tmp' '{group}'; echo working; \
         sleep 300",
        group = group_file.display()
    );
    rig.fake.lose_link_next(HOST);
    let started = Instant::now();
    match rig.run(&spec(&["sh", "-c", &script])).await {
        Err(ChannelError::Unreachable(said)) => assert_eq!(said, ssh_link_lost(&dest())),
        other => panic!("expected Unreachable, got {other:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(10) + KILL_TIMEOUT,
        "{:?}",
        started.elapsed()
    );
    let token = rig.last_token();
    assert!(rig.kill_call(&token).is_some(), "{:?}", rig.fake.calls());
    let group = std::fs::read_to_string(&group_file).expect("the group was written");
    assert_group_gone(group.trim()).await;
}

/// Plan P4, row by row, on the classifier alone.
#[test]
fn classification_follows_the_rows_in_order() {
    let d = dest();
    let class = |code: i32, stderr: &str| classify_exec(Some(code), stderr, &d);
    let unreachable = |code: i32, stderr: &str| match class(code, stderr) {
        Some(ChannelError::Unreachable(said)) => said,
        other => panic!("{stderr:?}: expected Unreachable, got {other:?}"),
    };
    let spawn = |code: i32, stderr: &str| match class(code, stderr) {
        Some(ChannelError::Spawn(said)) => said,
        other => panic!("{stderr:?}: expected Spawn, got {other:?}"),
    };

    assert_eq!(
        unreachable(255, "Host key verification failed.\n"),
        ssh_host_key_unknown(&d)
    );
    assert_eq!(
        unreachable(
            255,
            "No ECDSA host key is known for [h]:22 and you have requested strict checking.\n"
        ),
        ssh_host_key_unknown(&d)
    );
    assert_eq!(
        unreachable(
            255,
            "@@@\n@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.\n"
        ),
        ssh_host_key_changed(&d)
    );
    assert_eq!(
        unreachable(255, "u@h: Permission denied (publickey,password).\n"),
        ssh_auth_refused(&d)
    );
    assert_eq!(
        unreachable(
            255,
            "Error: remote port forwarding failed for listen path /run/x.sock\n"
        ),
        ssh_forwarding_refused(&d)
    );
    assert_eq!(
        unreachable(
            255,
            "ssh: Could not resolve hostname h: Name or service not known\n"
        ),
        ssh_unreachable(
            &d,
            "ssh: Could not resolve hostname h: Name or service not known"
        )
    );
    // ssh's text is escaped before it reaches a sentence.
    assert_eq!(
        unreachable(255, "odd\u{1b}[2J line\n"),
        ssh_unreachable(&d, "odd\\u{1b}[2J line")
    );
    // An exit 255 without the marker and without a word is still ssh's.
    assert!(matches!(class(255, ""), Some(ChannelError::Unreachable(_))));
    assert_eq!(
        spawn(127, "htui-exec: git: not found\n"),
        ssh_program_not_found("git", &d)
    );
    assert_eq!(
        spawn(126, "htui-exec: cannot enter htui-runs/r\n"),
        ssh_workdir_missing(&d, "htui-runs/r")
    );
    assert_eq!(spawn(127, "sh: not found\n"), ssh_no_posix_sh(&d));
    assert_eq!(spawn(127, ""), ssh_no_posix_sh(&d));

    // Once started, everything is the command's: any code but 255, whatever it said.
    for stderr in [
        "htui-exec: started\nHost key verification failed.\n",
        "htui-exec: started\nPermission denied (publickey).\n",
        "htui-exec: started\nhtui-exec: git: not found\n",
        "htui-exec: started\nConnection to h closed.\n",
        "htui-exec: started\n",
    ] {
        for code in [1, 126, 127] {
            assert!(class(code, stderr).is_none(), "{code} {stderr:?}");
        }
    }
    // A 255 too, when the wrapper's exit line says the command ended with it, whatever came
    // before or after.
    for stderr in [
        "htui-exec: started\nHost key verification failed.\nhtui-exec: exit 255\n",
        "htui-exec: started\nPermission denied (publickey).\nhtui-exec: exit 255\n",
        "htui-exec: started\nConnection to devbox closed by remote host.\nhtui-exec: exit 255\n",
        "htui-exec: started\nhtui-exec: exit 255\nConnection to devbox closed by remote host.\n",
        "htui-exec: started\nhtui-exec: exit 255\n",
    ] {
        assert!(class(255, stderr).is_none(), "{stderr:?}");
    }
    // A started 255 without that line is ssh's: the link was lost. A shared connection says
    // nothing then; a connection of its own says why.
    for stderr in [
        "htui-exec: started\n",
        "htui-exec: started\nwork\n",
        "htui-exec: started\nwork\nConnection to devbox closed by remote host.\n",
        "htui-exec: started\nclient_loop: send disconnect: Broken pipe\n",
        "htui-exec: started\nTimeout, server devbox not responding.\n",
        "htui-exec: started\npacket_write_wait: Connection to 10.0.0.1 port 22: Broken pipe\n",
        "htui-exec: started\nhtui-exec: exit 0\nConnection to devbox closed by remote host.\n",
        "htui-exec: started\nhtui-exec: exit 2555\n",
    ] {
        assert_eq!(unreachable(255, stderr), ssh_link_lost(&d), "{stderr:?}");
    }
    // A full tail lost the marker off its front: the command wrote it, and the exit line ends it.
    let flood = format!("{}\nPermission denied (x)\n", "x".repeat(OUTPUT_TAIL));
    let tail = |end: &str| {
        let flood = format!("{flood}{end}");
        flood[flood.len() - OUTPUT_TAIL..].to_owned()
    };
    assert!(class(255, &tail("htui-exec: exit 255\n")).is_none());
    assert!(class(1, &tail("")).is_none());
    assert_eq!(unreachable(255, &tail("")), ssh_link_lost(&d));
    // Zero and a signal are always the command's.
    assert!(class(0, "Host key verification failed.\n").is_none());
    assert!(classify_exec(None, "Host key verification failed.\n", &d).is_none());
    // An ordinary exit before the marker with nothing ssh would say passes through (a kill
    // that came first is 137).
    assert!(class(137, "").is_none());
}

#[tokio::test]
async fn locate_finds_ssh_on_path_and_refuses_without_it() {
    let scratch = tempfile::tempdir().expect("scratch");
    let fake = FakeSsh::new(scratch.path().join("bin"));
    let mut env = htui_agent::probe::ProbeEnv::host(scratch.path().to_path_buf());
    env.vars.insert(
        "PATH".to_owned(),
        fake.program().parent().expect("dir").display().to_string(),
    );
    let cli = SshCli::locate(&env).await.expect("found");
    assert_eq!(cli.program(), fake.program());

    env.vars.insert(
        "PATH".to_owned(),
        scratch.path().join("empty").display().to_string(),
    );
    match SshCli::locate(&env).await {
        Err(ChannelError::Unreachable(said)) => assert!(said.contains("ssh"), "{said}"),
        other => panic!("expected Unreachable, got {other:?}"),
    }
}

#[tokio::test]
async fn the_fake_keeps_hosts_apart_and_answers_its_knobs() {
    let rig = Rig::new();
    rig.fake.platform(HOST, "Linux", "x86_64", "devbox.local");
    let out = rig
        .run(&spec(&["sh", "-c", "uname -s; uname -m; uname -n"]))
        .await
        .expect("exec");
    assert_eq!(out.stdout, "Linux\nx86_64\ndevbox.local\n");

    let other = SshDest {
        host: "other".to_owned(),
        user: Some("me".to_owned()),
        port: Some(2200),
    };
    let channel = SshChannel::new(rig.cli(), other.clone(), ".".to_owned());
    let out = channel
        .exec(&spec(&["sh", "-c", "pwd -P"]))
        .await
        .expect("exec");
    assert_eq!(
        out.stdout.trim(),
        rig.fake
            .home("other")
            .canonicalize()
            .expect("home")
            .display()
            .to_string()
    );
    rig.fake.unreachable("other");
    match channel.exec(&spec(&["true"])).await {
        Err(ChannelError::Unreachable(said)) => assert_eq!(
            said,
            ssh_unreachable(
                &other,
                "ssh: connect to host other port 2200: Connection refused"
            )
        ),
        other => panic!("expected Unreachable, got {other:?}"),
    }
    // A fail is one-shot.
    rig.fake
        .fail_next(HOST, 255, "Permission denied (publickey).\n");
    assert!(rig.run(&spec(&["true"])).await.is_err());
    assert!(rig.run(&spec(&["true"])).await.expect("exec").ok());
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write");
    path
}

/// The process whose pid `pid_file` holds is dead (gone, or a zombie) within a few seconds.
async fn assert_gone(pid_file: &Path) {
    let pid = std::fs::read_to_string(pid_file).expect("the pid was written");
    let pid = pid.trim();
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive(pid) {
        assert!(Instant::now() < deadline, "pid {pid} outlived the kill");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The live (non-zombie) processes of group `group`.
fn group_members(group: &str) -> Vec<String> {
    std::fs::read_dir("/proc")
        .expect("/proc")
        .filter_map(Result::ok)
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("stat")).ok())
        .filter_map(|stat| {
            // `pid (comm) state ppid pgrp ...`; comm may hold spaces, so split after `)`.
            let (head, rest) = stat.rsplit_once(')')?;
            let mut fields = rest.split_whitespace();
            let state = fields.next()?;
            let pgrp = fields.nth(1)?;
            (pgrp == group && state != "Z").then(|| head.to_owned())
        })
        .collect()
}

fn zombies_only(group: &str) -> bool {
    group_members(group).is_empty()
}

/// No live (non-zombie) process is left in process group `group` within a few seconds.
async fn assert_group_gone(group: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = group_members(group);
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
