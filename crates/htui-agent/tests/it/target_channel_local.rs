//! MOD-47 M3 T4: the production local channel (`htui_agent::target_channel::LocalChannel`).
//!
//! Every case runs a real process on this box under a scratch root. Cases that need a POSIX
//! shell are `#[cfg(unix)]`; the rest drive `git`, which every supported box has.

use std::path::Path;
use std::time::{Duration, Instant};

use htui_agent::target_channel::{
    ChannelError, ExecOutput, ExecSpec, LocalChannel, StdinFrom, StdoutTo, TargetChannel,
};

const SHORT: Duration = Duration::from_secs(60);

fn spec(argv: &[&str]) -> ExecSpec {
    ExecSpec {
        verb: "probe",
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: SHORT,
    }
}

async fn run(channel: &LocalChannel, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
    channel.exec(spec).await
}

#[tokio::test]
async fn describe_names_this_box_and_its_root() {
    let root = tempfile::tempdir().expect("root");
    let channel = LocalChannel::new(root.path().to_path_buf());
    let said = channel.describe();
    assert_eq!(said, format!("this box at {}", root.path().display()));
}

#[tokio::test]
async fn an_echo_round_trips() {
    let root = tempfile::tempdir().expect("root");
    let channel = LocalChannel::new(root.path().to_path_buf());
    let out = run(&channel, &spec(&["git", "--version"]))
        .await
        .expect("exec");
    assert!(out.ok(), "{out:?}");
    assert!(out.stdout.starts_with("git version"), "{out:?}");
    assert_eq!(out.stdout_bytes, out.stdout.len() as u64);

    let err = run(&channel, &spec(&["htui-no-such-program-anywhere"]))
        .await
        .expect_err("missing program");
    assert!(matches!(err, ChannelError::Spawn(_)), "{err:?}");
    let err = run(&channel, &spec(&[])).await.expect_err("empty argv");
    assert!(matches!(err, ChannelError::Spawn(_)), "{err:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_relative_path_lands_under_the_root_and_a_missing_root_is_created_private() {
    use std::os::unix::fs::PermissionsExt as _;

    let scratch = tempfile::tempdir().expect("scratch");
    let root = scratch.path().join("deep").join("run-root");
    let channel = LocalChannel::new(root.clone());
    let out = run(&channel, &spec(&["sh", "-c", "pwd; mkdir rel"]))
        .await
        .expect("exec");
    assert!(out.ok(), "{out:?}");
    let canonical = root.canonicalize().expect("the root was created");
    assert_eq!(out.stdout.trim_end(), canonical.display().to_string());
    assert!(
        root.join("rel").is_dir(),
        "a relative path lands under root"
    );
    let mode = std::fs::metadata(&root).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "mode {mode:o}");
}

/// A relative file for stdin or stdout resolves against the root too, as a relative argv path does.
#[tokio::test]
async fn relative_stdin_and_stdout_files_resolve_against_the_root() {
    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("in.txt"), b"HEAD\nbody\n").expect("write");
    let channel = LocalChannel::new(root.path().to_path_buf());
    let mut hashing = spec(&["git", "hash-object", "--stdin"]);
    hashing.stdin = StdinFrom::File {
        path: "in.txt".into(),
        offset: 5,
    };
    hashing.stdout = StdoutTo::File {
        path: "hash.out".into(),
        cap: 1024,
    };
    let out = run(&channel, &hashing).await.expect("exec");
    assert!(out.ok(), "{out:?}");
    let written = std::fs::read_to_string(root.path().join("hash.out")).expect("out file");
    assert_eq!(written.trim().len(), 40, "{written:?}");
}

/// The inherited half of the environment pin: a test cannot plant a variable in its own process
/// (`set_var` is `unsafe`), so it re-runs itself, alone, as a child test binary that inherits a
/// marker `HOME`, `HTUI_QDRANT_API_KEY`, `GIT_DIR` and a `GIT_CONFIG_GLOBAL`, and the child execs through the
/// local channel and asserts.
#[cfg(unix)]
#[tokio::test]
async fn the_real_home_and_git_configuration_stay_but_own_secrets_and_git_location_go() {
    const CHILD: &str = "HTUI_AGENT_LOCAL_CHANNEL_ENV_CHILD";
    const NAME: &str =
        "the_real_home_and_git_configuration_stay_but_own_secrets_and_git_location_go";
    const KEY_SENTINEL: &str = "local-channel-key-sentinel";
    let name = format!(
        "{}::{NAME}",
        module_path!().split_once("::").map_or("", |(_, rest)| rest)
    );
    let marker_home = std::env::temp_dir().join("htui-local-channel-marker-home");
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([name.as_str(), "--exact", "--test-threads=1"])
            .env(CHILD, "1")
            .env("HOME", &marker_home)
            .env(htui_core::secret::QDRANT_KEY_ENV, KEY_SENTINEL)
            .env("GIT_DIR", "/nonexistent-git-dir")
            .env("GIT_WORK_TREE", "/nonexistent-work-tree")
            .env("GIT_CONFIG_GLOBAL", "/nonexistent-global-config")
            .env_remove("GIT_TERMINAL_PROMPT")
            .output()
            .expect("re-run the test binary");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "child failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // A filter that matched nothing would also succeed.
        assert!(stdout.contains("1 passed"), "child ran no test:\n{stdout}");
        return;
    }
    assert_eq!(
        std::env::var(htui_core::secret::QDRANT_KEY_ENV).as_deref(),
        Ok(KEY_SENTINEL)
    );
    let root = tempfile::tempdir().expect("root");
    let channel = LocalChannel::new(root.path().to_path_buf());
    let script = format!(
        "echo \"home=$HOME\"; echo \"key=${{{key}-unset}}\"; echo \"gitdir=${{GIT_DIR-unset}}\"; \
         echo \"worktree=${{GIT_WORK_TREE-unset}}\"; echo \"global=${{GIT_CONFIG_GLOBAL-unset}}\"; \
         echo \"prompt=${{GIT_TERMINAL_PROMPT-unset}}\"",
        key = htui_core::secret::QDRANT_KEY_ENV,
    );
    let out = run(&channel, &spec(&["sh", "-c", &script]))
        .await
        .expect("exec");
    assert!(out.ok(), "{out:?}");
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            format!("home={}", marker_home.display()).as_str(),
            "key=unset",
            "gitdir=unset",
            "worktree=unset",
            "global=/nonexistent-global-config",
            "prompt=0",
        ],
        "{out:?}"
    );
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write");
    path
}

#[tokio::test]
async fn stdin_comes_from_a_file_at_an_offset() {
    let root = tempfile::tempdir().expect("root");
    let scratch = tempfile::tempdir().expect("scratch");
    let input = write(scratch.path(), "input", b"HEADER-TO-SKIP\npayload bytes\n");
    let channel = LocalChannel::new(root.path().to_path_buf());

    let mut hashing = spec(&["git", "hash-object", "--stdin"]);
    hashing.stdin = StdinFrom::File {
        path: input,
        offset: "HEADER-TO-SKIP\n".len() as u64,
    };
    let out = run(&channel, &hashing).await.expect("exec");
    assert!(out.ok(), "{out:?}");
    let expected = std::process::Command::new("git")
        .args(["hash-object", "--stdin"])
        .stdin(
            std::fs::File::open(write(scratch.path(), "tail", b"payload bytes\n")).expect("open"),
        )
        .output()
        .expect("git hash-object");
    assert_eq!(out.stdout, String::from_utf8_lossy(&expected.stdout));

    hashing.stdin = StdinFrom::File {
        path: scratch.path().join("absent"),
        offset: 0,
    };
    let err = run(&channel, &hashing).await.expect_err("absent stdin");
    assert!(matches!(err, ChannelError::Io(_)), "{err:?}");
}

#[tokio::test]
async fn stdout_to_a_file_is_new_private_and_counted() {
    let root = tempfile::tempdir().expect("root");
    let scratch = tempfile::tempdir().expect("scratch");
    let target = scratch.path().join("out.bin");
    let channel = LocalChannel::new(root.path().to_path_buf());

    let mut version = spec(&["git", "--version"]);
    version.stdout = StdoutTo::File {
        path: target.clone(),
        cap: 1024,
    };
    let out = run(&channel, &version).await.expect("exec");
    assert!(out.ok(), "{out:?}");
    assert!(out.stdout.is_empty(), "stdout went to the file: {out:?}");
    let written = std::fs::read(&target).expect("read the file");
    assert!(written.starts_with(b"git version"), "{written:?}");
    assert_eq!(out.stdout_bytes, written.len() as u64);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&target)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "mode {mode:o}");
    }

    let err = run(&channel, &version).await.expect_err("file exists");
    match err {
        ChannelError::Io(io) => assert_eq!(io.kind(), std::io::ErrorKind::AlreadyExists),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }
    assert_eq!(std::fs::read(&target).expect("still there"), written);
}

#[cfg(unix)]
#[tokio::test]
async fn over_the_cap_the_child_is_killed_and_the_file_removed() {
    let root = tempfile::tempdir().expect("root");
    let scratch = tempfile::tempdir().expect("scratch");
    let target = scratch.path().join("out.bin");
    let pid_file = scratch.path().join("pid");
    let channel = LocalChannel::new(root.path().to_path_buf());

    // `yes` never stops on its own: only the cap ends it.
    let script = format!("echo $$ > '{}'; exec yes", pid_file.display());
    let mut endless = spec(&["sh", "-c", &script]);
    endless.verb = "endless";
    endless.stdout = StdoutTo::File {
        path: target.clone(),
        cap: 4096,
    };
    let started = Instant::now();
    let err = run(&channel, &endless).await.expect_err("over the cap");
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
        "the cap, not the deadline"
    );
    assert!(!target.exists(), "the over-cap file is removed");
    assert_gone(&pid_file).await;
}

#[cfg(unix)]
#[tokio::test]
async fn the_deadline_kills_a_sleep_and_its_child() {
    let root = tempfile::tempdir().expect("root");
    let scratch = tempfile::tempdir().expect("scratch");
    let pid_file = scratch.path().join("pid");
    let channel = LocalChannel::new(root.path().to_path_buf());

    // The shell's background `sleep` is its child: the group kill must reach it too.
    let script = format!(
        "sleep 300 & echo $! > '{pid}.tmp'; mv '{pid}.tmp' '{pid}'; sleep 300",
        pid = pid_file.display()
    );
    let mut sleeper = spec(&["sh", "-c", &script]);
    sleeper.verb = "sleeper";
    sleeper.timeout = Duration::from_secs(2);
    let started = Instant::now();
    let err = run(&channel, &sleeper).await.expect_err("timed out");
    assert!(
        matches!(err, ChannelError::TimedOut { verb: "sleeper", after } if after == Duration::from_secs(2)),
        "{err:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );
    assert_gone(&pid_file).await;
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[test]
fn the_channel_is_dyn_compatible_and_cloneable() {
    let channel = LocalChannel::new("/tmp/x".into());
    let boxed: Box<dyn TargetChannel> = Box::new(channel.clone());
    assert_eq!(boxed.describe(), "this box at /tmp/x");
}
