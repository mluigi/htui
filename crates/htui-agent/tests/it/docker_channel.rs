//! MOD-44 M1 T2: the docker channel (`htui_agent::docker`), driven over the fake docker CLI.
//!
//! The fake (`htui_agent::docker::testkit::FakeDocker`) runs every `docker exec` on this box,
//! under `setsid -w` in a directory of its own, so these cases exercise the real wrapper, the real
//! kill script and the real classification of docker's messages without a docker daemon.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use htui_agent::docker::channel::{
    DockerChannel, DockerExec, EXEC_WRAPPER, KILL_SCRIPT, KILL_TIMEOUT, kill_argv,
};
use htui_agent::docker::cli::DockerCli;
use htui_agent::docker::testkit::FakeDocker;
use htui_agent::docker::{HELPER_PATH, RUN_ROOT};
use htui_agent::target_channel::{
    ChannelError, ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel,
};

const SHORT: Duration = Duration::from_secs(60);
const CTR: &str = "htui-run-test";

fn spec(argv: &[&str]) -> ExecSpec {
    ExecSpec {
        verb: "probe",
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: SHORT,
    }
}

/// A fake docker with one running container, `CTR`, and a channel into it at `RUN_ROOT`.
struct Rig {
    scratch: tempfile::TempDir,
    fake: FakeDocker,
    channel: DockerChannel,
}

impl Rig {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let fake = FakeDocker::new(scratch.path().join("docker"));
        fake.set_status(CTR, "running");
        let channel = DockerChannel::new(
            DockerCli::at(fake.program()),
            CTR.to_owned(),
            RUN_ROOT.to_owned(),
        );
        Self {
            scratch,
            fake,
            channel,
        }
    }

    /// A channel into `container`, which the fake may or may not know.
    fn channel_into(&self, container: &str) -> DockerChannel {
        DockerChannel::new(
            DockerCli::at(self.fake.program()),
            container.to_owned(),
            RUN_ROOT.to_owned(),
        )
    }

    async fn run(&self, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
        self.channel.exec(spec).await
    }

    fn scratch(&self) -> &Path {
        self.scratch.path()
    }

    /// The token of the last `exec` the channel made through the wrapper.
    fn last_token(&self) -> String {
        let calls = self.fake.calls();
        let exec = calls
            .iter()
            .rev()
            .find(|call| call.iter().any(|arg| arg == "htui-exec"))
            .expect("an exec through the wrapper");
        let at = exec
            .iter()
            .position(|arg| arg == "htui-exec")
            .expect("htui-exec");
        exec[at + 1].clone()
    }

    /// Whether the kill exec for `token` was made.
    fn killed(&self, token: &str) -> bool {
        let want = ["exec", CTR, "sh", "-c", KILL_SCRIPT, "htui-kill", token];
        self.fake
            .calls()
            .iter()
            .any(|call| call.iter().map(String::as_str).eq(want))
    }

    fn pid_file(&self, token: &str) -> PathBuf {
        self.fake
            .container_dir(CTR)
            .join("tmp")
            .join(format!("htui-exec-{token}.pid"))
    }
}

#[test]
fn the_exec_argv_is_pinned() {
    let command = ["git", "-C", "htui-runs/r/repo", "status"].map(str::to_owned);
    let plain = DockerExec {
        container: CTR,
        workdir: RUN_ROOT,
        user: None,
        env_names: &[],
        stdin: false,
        wrapper: EXEC_WRAPPER,
        name: "htui-exec",
    };
    let want: Vec<String> = [
        "exec",
        "-w",
        "/htui",
        CTR,
        "sh",
        "-c",
        EXEC_WRAPPER,
        "htui-exec",
        "tok",
        "git",
        "-C",
        "htui-runs/r/repo",
        "status",
    ]
    .map(str::to_owned)
    .into();
    assert_eq!(plain.argv("tok", &command), want);

    let names = ["HTUI_A".to_owned(), "HTUI_B".to_owned()];
    let full = DockerExec {
        container: CTR,
        workdir: "/w",
        user: Some("1000:1000"),
        env_names: &names,
        stdin: true,
        wrapper: EXEC_WRAPPER,
        name: "htui-exec",
    };
    let argv = full.argv("tok", &command);
    assert_eq!(
        argv[..12],
        [
            "exec",
            "-i",
            "-w",
            "/w",
            "-u",
            "1000:1000",
            "-e",
            "HTUI_A",
            "-e",
            "HTUI_B",
            CTR,
            "sh"
        ]
    );
    assert!(
        !argv.iter().any(|arg| arg == "--"),
        "no `--` after the container: {argv:?}"
    );
}

#[tokio::test]
async fn an_exec_goes_through_the_wrapper_with_a_fresh_token_and_minus_i_only_for_a_file() {
    let rig = Rig::new();
    assert_eq!(rig.channel.describe(), format!("container {CTR}"));

    let out = rig.run(&spec(&["git", "--version"])).await.expect("exec");
    assert!(out.ok(), "{out:?}");
    let calls = rig.fake.calls();
    let call = calls.last().expect("one call");
    let token = rig.last_token();
    uuid::Uuid::parse_str(&token).expect("the token is a uuid");
    let want: Vec<String> = [
        "exec",
        "-w",
        "/htui",
        CTR,
        "sh",
        "-c",
        EXEC_WRAPPER,
        "htui-exec",
        &token,
        "git",
        "--version",
    ]
    .map(str::to_owned)
    .into();
    assert_eq!(call, &want);

    rig.run(&spec(&["git", "--version"])).await.expect("again");
    assert_ne!(rig.last_token(), token, "every exec has its own token");

    let input = write(rig.scratch(), "input", b"x");
    let mut fed = spec(&["git", "hash-object", "--stdin"]);
    fed.stdin = StdinFrom::File {
        path: input,
        offset: 0,
    };
    rig.run(&fed).await.expect("exec with stdin");
    let calls = rig.fake.calls();
    let call = calls.last().expect("a call");
    assert_eq!(call[..4], ["exec", "-i", "-w", "/htui"], "{call:?}");
}

#[tokio::test]
async fn a_command_runs_in_the_mapped_run_root_and_its_answers_pass_through() {
    let rig = Rig::new();
    let root = rig.fake.container_dir(CTR).join("htui");

    let out = rig
        .run(&spec(&["sh", "-c", "pwd -P; mkdir -p htui-runs/r"]))
        .await
        .expect("exec");
    assert!(out.ok(), "{out:?}");
    assert_eq!(
        out.stdout.trim_end(),
        root.canonicalize().expect("root").display().to_string()
    );
    assert!(
        root.join("htui-runs/r").is_dir(),
        "a relative path resolves against the run root"
    );

    // `git`'s own exits are answers: 128 for no repository, 1 for an absent key.
    let out = rig
        .run(&spec(&["git", "-C", ".", "rev-parse", "--verify", "HEAD"]))
        .await
        .expect("exec");
    assert_eq!(out.code, Some(128), "{out:?}");
    assert!(out.stderr.contains("not a git repository"), "{out:?}");
    let out = rig
        .run(&spec(&[
            "git",
            "config",
            "--file",
            "absent.cfg",
            "--get",
            "a.b",
        ]))
        .await
        .expect("exec");
    assert_eq!(out.code, Some(1), "{out:?}");

    // 127 with other text than the wrapper's is the command's own answer.
    let out = rig
        .run(&spec(&["sh", "-c", "echo said >&2; echo out; exit 127"]))
        .await
        .expect("exec");
    assert_eq!(out.code, Some(127), "{out:?}");
    assert_eq!(out.stderr, "said\n");
    assert_eq!(out.stdout, "out\n");

    // A lookalike of docker's own message, from a command that exits 1, passes through too.
    let out = rig
        .run(&spec(&[
            "sh",
            "-c",
            "echo 'fatal: No such container: x' >&2; exit 1",
        ]))
        .await
        .expect("exec");
    assert_eq!(out.code, Some(1), "{out:?}");
}

/// MOD-44 R1 A-H1: a command that prints docker's own messages (a `docker ps` with no daemon
/// inside the container, a script's `Error: … is not running`) exits with its own code, and the
/// wrapper's started line never reaches the answer.
#[tokio::test]
async fn a_commands_lookalike_of_dockers_messages_is_its_answer() {
    let rig = Rig::new();
    for said in [
        "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
        "Error: postgres is not running",
        "Error response from daemon: No such container: htui-run-test",
        "Error response from daemon: Container 3f2a9c is paused, unpause the container before exec",
    ] {
        let script = format!("printf '%s\\n' '{said}' >&2; exit 1");
        let out = rig
            .run(&spec(&["sh", "-c", &script]))
            .await
            .unwrap_or_else(|err| panic!("{said}: the command's answer, got {err:?}"));
        assert_eq!(out.code, Some(1), "{out:?}");
        assert_eq!(out.stderr, format!("{said}\n"), "{out:?}");
    }
    // 127 with the wrapper's own words, from the command, is the command's too.
    let out = rig
        .run(&spec(&[
            "sh",
            "-c",
            "echo 'htui-exec: git: not found' >&2; exit 127",
        ]))
        .await
        .expect("the command's answer");
    assert_eq!(out.code, Some(127), "{out:?}");
}

/// MOD-44 R1 A-H1: docker's own failure before the command started is an error, a message the
/// classifier has no pattern for included.
#[tokio::test]
async fn dockers_failure_before_the_command_started_is_an_error() {
    let rig = Rig::new();
    rig.fake.fail_next(
        "exec",
        1,
        "Error response from daemon: Container 3f2a9c is restarting, wait until the container is running\n",
    );
    match rig.run(&spec(&["git", "--version"])).await {
        Err(ChannelError::Unreachable(said)) => assert!(said.contains(CTR), "{said}"),
        other => panic!("expected Unreachable, got {other:?}"),
    }
    rig.fake.fail_next(
        "exec",
        1,
        "Error response from daemon: something docker never said before\n",
    );
    match rig.run(&spec(&["git", "--version"])).await {
        Err(ChannelError::Spawn(said)) => {
            assert!(said.contains("something docker never said"), "{said}");
        }
        other => panic!("expected Spawn, got {other:?}"),
    }
}

#[tokio::test]
async fn the_helper_path_reaches_the_fakes_helper() {
    let rig = Rig::new();
    rig.fake.helper("#!/bin/sh\necho \"helper $*\"\n");
    let out = rig
        .run(&spec(&[HELPER_PATH, "--version"]))
        .await
        .expect("exec");
    assert!(out.ok(), "{out:?}");
    assert_eq!(out.stdout, "helper --version\n");
}

#[tokio::test]
async fn stdin_comes_from_a_file_at_an_offset() {
    let rig = Rig::new();
    let input = write(rig.scratch(), "input", b"HEADER-TO-SKIP\npayload bytes\n");
    let mut hashing = spec(&["git", "hash-object", "--stdin"]);
    hashing.stdin = StdinFrom::File {
        path: input,
        offset: "HEADER-TO-SKIP\n".len() as u64,
    };
    let out = rig.run(&hashing).await.expect("exec");
    assert!(out.ok(), "{out:?}");
    let expected = std::process::Command::new("git")
        .args(["hash-object", "--stdin"])
        .stdin(std::fs::File::open(write(rig.scratch(), "tail", b"payload bytes\n")).expect("open"))
        .output()
        .expect("git hash-object");
    assert_eq!(out.stdout, String::from_utf8_lossy(&expected.stdout));

    // More than a pipe buffer holds goes through whole, from the offset.
    let mut bytes = vec![b'h'; 100];
    bytes.extend(std::iter::repeat_n(b'p', 3 * 1024 * 1024));
    let big = write(rig.scratch(), "big", &bytes);
    let mut counting = spec(&["sh", "-c", "wc -c; echo done >&2"]);
    counting.stdin = StdinFrom::File {
        path: big,
        offset: 100,
    };
    let out = rig.run(&counting).await.expect("exec");
    assert!(out.ok(), "{out:?}");
    assert_eq!(out.stdout.trim(), (3 * 1024 * 1024).to_string(), "{out:?}");
    assert_eq!(out.stderr, "done\n");

    // Without a file the command reads end of file at once.
    let out = rig.run(&spec(&["sh", "-c", "wc -c"])).await.expect("exec");
    assert_eq!(out.stdout.trim(), "0", "{out:?}");
}

#[tokio::test]
async fn stdout_to_a_file_is_new_private_and_counted() {
    let rig = Rig::new();
    let target = rig.scratch().join("out.bin");
    let mut version = spec(&["git", "--version"]);
    version.stdout = StdoutTo::File {
        path: target.clone(),
        cap: 1024,
    };
    let out = rig.run(&version).await.expect("exec");
    assert!(out.ok(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let written = std::fs::read(&target).expect("read the file");
    assert!(written.starts_with(b"git version"), "{written:?}");
    assert_eq!(out.stdout_bytes, written.len() as u64);
}

#[tokio::test]
async fn over_the_cap_the_file_is_removed_and_the_kill_exec_runs() {
    let rig = Rig::new();
    let target = rig.scratch().join("out.bin");
    let pid_file = rig.scratch().join("pid");
    let script = format!("echo $$ > '{}'; exec yes", pid_file.display());
    let mut endless = spec(&["sh", "-c", &script]);
    endless.verb = "endless";
    endless.stdout = StdoutTo::File {
        path: target.clone(),
        cap: 4096,
    };
    let started = Instant::now();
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
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the cap ended it"
    );
    assert!(!target.exists(), "the over-cap file is removed");
    let token = rig.last_token();
    assert!(
        rig.killed(&token),
        "the kill exec ran: {:?}",
        rig.fake.calls()
    );
    assert_gone(&pid_file).await;
    assert!(
        !rig.pid_file(&token).exists(),
        "the wrapper's pid file is gone"
    );
}

#[tokio::test]
async fn the_deadline_kills_the_whole_group_inside_the_container() {
    let rig = Rig::new();
    let pid_file = rig.scratch().join("pid");
    let group_file = rig.scratch().join("group");
    // The background `sleep` is in the wrapper's group: only a group kill inside the container
    // reaches it, since killing the local client leaves the container's side running. The
    // script's parent is the wrapper, whose pid is the group's.
    let script = format!(
        "echo $PPID > '{group}'; sleep 300 & echo $! > '{pid}.tmp'; mv '{pid}.tmp' '{pid}'; \
         sleep 300",
        group = group_file.display(),
        pid = pid_file.display()
    );
    let mut sleeper = spec(&["sh", "-c", &script]);
    sleeper.verb = "sleeper";
    sleeper.timeout = Duration::from_secs(2);
    let started = Instant::now();
    let err = rig.run(&sleeper).await.expect_err("timed out");
    assert!(
        matches!(err, ChannelError::TimedOut { verb: "sleeper", after } if after == Duration::from_secs(2)),
        "{err:?}"
    );
    // The timeout, the local kill's grace (5 s) and the kill exec's own bound.
    let bound = Duration::from_secs(2) + Duration::from_secs(5) + KILL_TIMEOUT;
    assert!(started.elapsed() < bound, "{:?}", started.elapsed());
    let token = rig.last_token();
    assert!(
        rig.killed(&token),
        "the kill exec ran: {:?}",
        rig.fake.calls()
    );
    assert!(
        !rig.pid_file(&token).exists(),
        "the kill removed the pid file"
    );
    assert_gone(&pid_file).await;
    let group = std::fs::read_to_string(&group_file).expect("the group was written");
    assert_group_gone(group.trim()).await;
}

/// MOD-44 R1 A-M1: an exec whose future is dropped mid-command (a cancelled step) kills the
/// command's group inside the container, not only the local client.
#[tokio::test]
async fn a_dropped_exec_kills_the_group_inside_the_container() {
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
    while !rig.killed(&token) {
        assert!(
            Instant::now() < deadline,
            "no kill exec: {:?}",
            rig.fake.calls()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_gone(&pid_file).await;
}

/// MOD-44 R1 A-L1: a kill that lands before the wrapper recorded its pid stops the command
/// from starting at all.
#[tokio::test]
async fn a_kill_before_the_command_started_keeps_it_from_starting() {
    let rig = Rig::new();
    let kill = std::process::Command::new(rig.fake.program())
        .args(kill_argv(CTR, "early"))
        .output()
        .expect("the kill exec");
    assert!(kill.status.success(), "{kill:?}");

    let exec = DockerExec {
        container: CTR,
        workdir: RUN_ROOT,
        user: None,
        env_names: &[],
        stdin: false,
        wrapper: EXEC_WRAPPER,
        name: "htui-exec",
    };
    let command = ["sh", "-c", "echo ran > ran.txt"].map(str::to_owned);
    let out = std::process::Command::new(rig.fake.program())
        .args(exec.argv("early", &command))
        .output()
        .expect("the exec");
    assert_eq!(out.status.code(), Some(137), "{out:?}");
    assert!(
        !rig.fake.container_dir(CTR).join("htui/ran.txt").exists(),
        "the killed command never ran"
    );
    assert!(!rig.pid_file("early").exists(), "no pid file is left");
}

/// The M1 `KILL_SCRIPT` race: a pid file that is empty (or vanishes) between the check and the
/// read is a command not running, never `kill` handed an empty group.
#[tokio::test]
async fn an_empty_pid_file_is_no_group_to_kill() {
    let rig = Rig::new();
    let tmp = rig.fake.container_dir(CTR).join("tmp");
    std::fs::create_dir_all(&tmp).expect("tmp");
    std::fs::write(rig.pid_file("empty"), "").expect("an empty pid file");
    let kill = std::process::Command::new(rig.fake.program())
        .args(kill_argv(CTR, "empty"))
        .output()
        .expect("the kill exec");
    assert!(kill.status.success(), "{kill:?}");
    assert!(kill.stderr.is_empty(), "{kill:?}");
}

#[tokio::test]
async fn a_missing_or_stopped_container_is_unreachable_and_names_it() {
    let rig = Rig::new();
    let err = rig
        .channel_into("htui-run-absent")
        .exec(&spec(&["git", "--version"]))
        .await
        .expect_err("absent");
    match err {
        ChannelError::Unreachable(said) => assert!(said.contains("htui-run-absent"), "{said}"),
        other => panic!("expected Unreachable, got {other:?}"),
    }

    // A classified failure removes the stdout file the exec created.
    let target = rig.scratch().join("out.bin");
    let mut to_file = spec(&["git", "--version"]);
    to_file.stdout = StdoutTo::File {
        path: target.clone(),
        cap: 1024,
    };
    for status in ["exited", "paused", "created"] {
        rig.fake.set_status(CTR, status);
        let err = rig.run(&to_file).await.expect_err(status);
        match err {
            ChannelError::Unreachable(said) => assert!(said.contains(CTR), "{status}: {said}"),
            other => panic!("{status}: expected Unreachable, got {other:?}"),
        }
        assert!(!target.exists(), "{status}: the stdout file is removed");
    }
}

#[tokio::test]
async fn a_daemon_that_is_down_is_unreachable() {
    let rig = Rig::new();
    rig.fake.fail_next(
        "exec",
        1,
        "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n",
    );
    let err = rig
        .run(&spec(&["git", "--version"]))
        .await
        .expect_err("down");
    match err {
        ChannelError::Unreachable(said) => assert!(said.contains("Cannot connect"), "{said}"),
        other => panic!("expected Unreachable, got {other:?}"),
    }
    // One-shot: the next exec runs.
    let out = rig
        .run(&spec(&["git", "--version"]))
        .await
        .expect("up again");
    assert!(out.ok(), "{out:?}");
}

#[tokio::test]
async fn a_program_missing_in_the_container_is_a_spawn_error() {
    let rig = Rig::new();
    let err = rig
        .run(&spec(&["htui-no-such-program-anywhere", "x"]))
        .await
        .expect_err("missing");
    match err {
        ChannelError::Spawn(said) => {
            assert!(said.contains("htui-no-such-program-anywhere"), "{said}");
            assert!(said.contains(CTR), "{said}");
        }
        other => panic!("expected Spawn, got {other:?}"),
    }

    // No `sh` in the image: the runtime refuses the exec itself.
    rig.fake.fail_next(
        "exec",
        126,
        "OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH: unknown\n",
    );
    let err = rig
        .run(&spec(&["git", "--version"]))
        .await
        .expect_err("no sh");
    assert!(matches!(err, ChannelError::Spawn(_)), "{err:?}");

    let err = rig.run(&spec(&[])).await.expect_err("empty argv");
    assert!(matches!(err, ChannelError::Spawn(_)), "{err:?}");
}

#[tokio::test]
async fn a_docker_that_cannot_start_is_unreachable() {
    let rig = Rig::new();
    let channel = DockerChannel::new(
        DockerCli::at(rig.scratch().join("no-such-docker")),
        CTR.to_owned(),
        RUN_ROOT.to_owned(),
    );
    let target = rig.scratch().join("out.bin");
    let mut to_file = spec(&["git", "--version"]);
    to_file.stdout = StdoutTo::File {
        path: target.clone(),
        cap: 1024,
    };
    let err = channel.exec(&to_file).await.expect_err("no docker");
    match err {
        ChannelError::Unreachable(said) => assert!(said.contains("docker"), "{said}"),
        other => panic!("expected Unreachable, got {other:?}"),
    }
    assert!(!target.exists(), "the stdout file is removed");
}

#[tokio::test]
async fn locate_finds_docker_on_path_and_refuses_without_it() {
    let rig = Rig::new();
    let mut env = htui_agent::ProbeEnv::host(rig.scratch().to_path_buf());
    let dir = rig.fake.program().parent().expect("dir").to_path_buf();
    env.vars
        .insert("PATH".to_owned(), dir.display().to_string());
    let cli = DockerCli::locate(&env).await.expect("found");
    assert_eq!(cli.program(), rig.fake.program().as_path());

    env.vars.insert(
        "PATH".to_owned(),
        rig.scratch().join("empty").display().to_string(),
    );
    let err = DockerCli::locate(&env).await.expect_err("no docker");
    match err {
        ChannelError::Unreachable(said) => assert!(said.contains("docker"), "{said}"),
        other => panic!("expected Unreachable, got {other:?}"),
    }
}

#[tokio::test]
async fn run_answers_docker_verbs_and_classifies_its_failures() {
    let rig = Rig::new();
    let cli = DockerCli::at(rig.fake.program());
    let args =
        |list: &[&str]| -> Vec<String> { list.iter().map(|arg| (*arg).to_owned()).collect() };

    let out = cli
        .run(
            "inspect",
            &args(&["container", "inspect", "-f", "{{.State.Status}}", CTR]),
            SHORT,
        )
        .await
        .expect("inspect");
    assert_eq!(out.stdout, "running\n", "{out:?}");

    let err = cli
        .run(
            "inspect",
            &args(&[
                "container",
                "inspect",
                "-f",
                "{{.State.Status}}",
                "htui-run-gone",
            ]),
            SHORT,
        )
        .await
        .expect_err("gone");
    match err {
        ChannelError::Unreachable(said) => assert!(said.contains("htui-run-gone"), "{said}"),
        other => panic!("expected Unreachable, got {other:?}"),
    }

    // A failure that is not docker's own is the verb's answer.
    let out = cli
        .run(
            "image inspect",
            &args(&["image", "inspect", "--format", "{{.Id}}", "absent:1"]),
            SHORT,
        )
        .await
        .expect("an answer");
    assert_eq!(out.code, Some(1), "{out:?}");
    assert!(out.stderr.contains("No such image"), "{out:?}");
}

/// The fake's lifecycle verbs, which later tasks drive through `DockerCli::run`.
#[tokio::test]
async fn the_fake_keeps_containers_volumes_and_images() {
    let rig = Rig::new();
    let cli = DockerCli::at(rig.fake.program());
    let run = |list: &[&str]| {
        let argv: Vec<String> = list.iter().map(|arg| (*arg).to_owned()).collect();
        let cli = cli.clone();
        async move { cli.run("fake", &argv, SHORT).await.expect("docker") }
    };

    rig.fake.add_image("example/img:1", "sha256:aaa");
    rig.fake.pullable("example/other:2", "sha256:bbb");
    assert_eq!(
        run(&["image", "inspect", "--format", "{{.Id}}", "example/img:1"])
            .await
            .stdout,
        "sha256:aaa\n"
    );
    assert_eq!(run(&["pull", "example/other:2"]).await.code, Some(0));
    assert_eq!(
        run(&["image", "inspect", "--format", "{{.Id}}", "example/other:2"])
            .await
            .stdout,
        "sha256:bbb\n"
    );
    assert_eq!(run(&["pull", "example/none:3"]).await.code, Some(1));

    let out = run(&[
        "volume",
        "create",
        "--label",
        "htui.box=B",
        "--label",
        "htui.role=run",
        "--label",
        "htui.run=R1",
        "htui-run-R1",
    ])
    .await;
    assert_eq!(out.stdout, "htui-run-R1\n", "{out:?}");
    run(&[
        "volume",
        "create",
        "--label",
        "htui.box=other",
        "--label",
        "htui.role=run",
        "v2",
    ])
    .await;
    let out = run(&[
        "volume",
        "ls",
        "--filter",
        "label=htui.box=B",
        "--filter",
        "label=htui.role=run",
        "--format",
        "{{.Label \"htui.run\"}}",
    ])
    .await;
    assert_eq!(out.stdout, "R1\n", "{out:?}");

    let out = run(&[
        "run",
        "-d",
        "--name",
        "htui-run-R1",
        "--label",
        "htui.box=B",
        "--label",
        "htui.role=run",
        "--label",
        "htui.run=R1",
        "--init",
        "--pull",
        "never",
        "--user",
        "1000:1000",
        "--mount",
        "type=volume,src=htui-run-R1,dst=/htui",
        "--entrypoint",
        "sleep",
        "sha256:aaa",
        "2147483647",
    ])
    .await;
    assert_eq!(out.code, Some(0), "{out:?}");
    assert_eq!(rig.fake.status("htui-run-R1").as_deref(), Some("running"));
    assert!(
        rig.fake
            .labels("htui-run-R1")
            .contains(&("htui.run".to_owned(), "R1".to_owned()))
    );
    // A second create of the same name conflicts.
    assert_eq!(
        run(&[
            "run",
            "-d",
            "--name",
            "htui-run-R1",
            "--pull",
            "never",
            "sha256:aaa"
        ])
        .await
        .code,
        Some(125)
    );
    // An image that is not here, with `--pull never`.
    assert_eq!(
        run(&["run", "-d", "--name", "x", "--pull", "never", "sha256:zzz"])
            .await
            .code,
        Some(125)
    );
    let out = run(&[
        "ps",
        "-a",
        "--filter",
        "label=htui.box=B",
        "--filter",
        "label=htui.role=run",
        "--format",
        "{{.Label \"htui.run\"}}",
    ])
    .await;
    assert_eq!(out.stdout, "R1\n", "{out:?}");

    rig.fake.set_status("htui-run-R1", "exited");
    assert_eq!(run(&["start", "htui-run-R1"]).await.code, Some(0));
    assert_eq!(rig.fake.status("htui-run-R1").as_deref(), Some("running"));
    let err = cli
        .run("start", &["start".to_owned(), "nope".to_owned()], SHORT)
        .await
        .expect_err("no such container");
    assert!(
        matches!(&err, ChannelError::Unreachable(said) if said.contains("nope")),
        "{err:?}"
    );

    // The root chown right after create answers 0.
    let out = run(&[
        "exec",
        "-u",
        "0:0",
        "htui-run-R1",
        "chown",
        "1000:1000",
        "/htui",
        "/home/htui",
    ])
    .await;
    assert_eq!(out.code, Some(0), "{out:?}");

    assert_eq!(run(&["rm", "-f", "htui-run-R1"]).await.code, Some(0));
    assert_eq!(rig.fake.status("htui-run-R1"), None);
    assert_eq!(
        run(&["rm", "-f", "htui-run-R1"]).await.code,
        Some(0),
        "-f: absent is done"
    );
    assert_eq!(run(&["volume", "rm", "htui-run-R1"]).await.code, Some(0));
    assert_eq!(run(&["volume", "rm", "htui-run-R1"]).await.code, Some(1));
    assert!(!rig.fake.volumes().contains(&"htui-run-R1".to_owned()));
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
    loop {
        if !alive(pid) {
            return;
        }
        assert!(Instant::now() < deadline, "pid {pid} outlived the kill");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// No live (non-zombie) process is left in process group `group` within a few seconds.
async fn assert_group_gone(group: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left: Vec<String> = std::fs::read_dir("/proc")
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
            .collect();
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
    if cfg!(target_os = "linux") {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => !stat
                .rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
            Err(_) => false,
        }
    } else {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}
