//! `htui target-session` end to end (MOD-131 M2 T5, plan P26): the real binary, started as the
//! session wrapper on an ssh target starts it, with a stdin preamble and then the agent's stdin.
//!
//! The agent is `sh -c <script>`. A case that looks at the session while the agent runs has the
//! script print a line and wait for one on its stdin, which the case writes once it has looked.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use htui_agent::placement::{RelayLink, StagedFile, StdinPreamble};
use tokio::io::{AsyncBufReadExt, AsyncReadExt as _, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const HTUI: &str = env!("CARGO_BIN_EXE_htui");
const BUDGET: Duration = Duration::from_secs(60);
/// The text every staged file of these cases holds.
const SECRET: &str = "the-staged-config-text";

/// A session: the helper's process, its stdin, its stdout by lines.
struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Lines<BufReader<ChildStdout>>,
}

impl Session {
    /// `htui target-session -- argv…` with `env` added to its own environment (in its own
    /// process group when `group`), fed `preamble`.
    async fn start(argv: &[&str], env: &[(&str, &str)], group: bool, preamble: &[u8]) -> Self {
        let mut session = Self::spawn(argv, env, group, None);
        session.write(preamble).await;
        session
    }

    /// [`start`](Self::start) with nothing written yet, in `cwd` when one is given.
    fn spawn(argv: &[&str], env: &[(&str, &str)], group: bool, cwd: Option<&Path>) -> Self {
        let mut command = Command::new(HTUI);
        command
            .arg("target-session")
            .arg("--")
            .args(argv)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if group {
            command.process_group(0);
        }
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        let mut child = command.spawn().expect("htui target-session spawns");
        let stdin = child.stdin.take().expect("a piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("a piped stdout")).lines();
        Self {
            child,
            stdin: Some(stdin),
            stdout,
        }
    }

    /// `bytes` to the helper's stdin.
    async fn write(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        stdin.write_all(bytes).await.expect("the bytes are written");
        stdin.flush().await.expect("flush");
    }

    fn pid(&self) -> u32 {
        self.child.id().expect("the helper runs")
    }

    /// The agent's next line on stdout.
    async fn line(&mut self) -> String {
        tokio::time::timeout(BUDGET, self.stdout.next_line())
            .await
            .expect("a line in time")
            .expect("read")
            .expect("a line before EOF")
    }

    /// One line to the agent's stdin.
    async fn say(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .expect("write");
        stdin.flush().await.expect("flush");
    }

    /// Closes stdin and waits: the exit status, the rest of stdout and the whole stderr.
    async fn finish(mut self) -> (ExitStatus, String, String) {
        drop(self.stdin.take());
        let mut rest = String::new();
        while let Some(line) = tokio::time::timeout(BUDGET, self.stdout.next_line())
            .await
            .expect("stdout ends in time")
            .expect("read")
        {
            rest.push_str(&line);
            rest.push('\n');
        }
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .expect("a piped stderr")
            .read_to_string(&mut stderr)
            .await
            .expect("stderr reads");
        let status = tokio::time::timeout(BUDGET, self.child.wait())
            .await
            .expect("the helper ends in time")
            .expect("wait");
        (status, rest, stderr)
    }
}

/// `sh -c <script>` as the agent's argv.
fn sh(script: &str) -> [&str; 3] {
    ["sh", "-c", script]
}

fn encode(preamble: &StdinPreamble) -> Vec<u8> {
    preamble.encode().expect("the preamble encodes").to_vec()
}

/// A preamble staging [`SECRET`] at `there`.
fn staging(there: &Path) -> StdinPreamble {
    StdinPreamble {
        files: vec![StagedFile {
            here: PathBuf::new(),
            there: there.to_str().expect("utf-8").to_owned(),
            text: SECRET.to_owned(),
        }],
        ..StdinPreamble::default()
    }
}

/// Every regular file under `dir` whose content holds [`SECRET`].
fn files_holding_the_secret(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries {
        let path = entry.expect("an entry").path();
        let meta = std::fs::symlink_metadata(&path).expect("metadata");
        if meta.is_dir() {
            found.extend(files_holding_the_secret(&path));
        } else if meta.is_file()
            && std::fs::read_to_string(&path).is_ok_and(|text| text.contains(SECRET))
        {
            found.push(path);
        }
    }
    found
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir().expect("scratch")
}

/// `<scratch>/.htui`, made: the run's session directory every path of a preamble sits under.
fn session_dir(scratch: &tempfile::TempDir) -> PathBuf {
    let dir = scratch.path().join(".htui");
    std::fs::create_dir(&dir).expect("the session dir");
    dir
}

/// The relay link of a session in `dir`: `<dir>/sid.addr` to `socket`.
fn link(dir: &Path, socket: &Path) -> RelayLink {
    RelayLink {
        address: dir.join("sid.addr").to_str().expect("utf-8").to_owned(),
        socket: socket.to_str().expect("utf-8").to_owned(),
    }
}

/// `touch <marker>`: an agent that leaves a trace when it runs.
fn touching(marker: &Path) -> String {
    format!(
        "touch {}",
        htui_agent::shell::quote(marker.to_str().expect("utf-8"))
    )
}

/// Every path under `dir`, relative and sorted, a directory's with a trailing `/`.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, into: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("reads") {
            let path = entry.expect("an entry").path();
            let shown = path.strip_prefix(root).expect("under root").display();
            if std::fs::symlink_metadata(&path).expect("metadata").is_dir() {
                into.push(format!("{shown}/"));
                walk(root, &path, into);
            } else {
                into.push(shown.to_string());
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, dir, &mut found);
    found.sort();
    found
}

/// Whether `pid` catches `signal`: its bit in `/proc/<pid>/status`'s `SigCgt`.
fn catches(pid: u32, signal: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find_map(|line| line.strip_prefix("SigCgt:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .is_some_and(|mask| mask & (1 << (signal - 1)) != 0)
}

#[tokio::test]
async fn the_agent_gets_the_preambles_env_without_the_unset_or_own_names_and_its_stdin_after() {
    let own = htui_core::secret::HTUI_OWN_ENV[0];
    let preamble = StdinPreamble {
        env: BTreeMap::from([
            ("SESSION_A".to_owned(), "one two".to_owned()),
            ("SESSION_B".to_owned(), "x=y".to_owned()),
        ]),
        unset: vec!["DROP_ME".to_owned()],
        ..StdinPreamble::default()
    };
    let mut bytes = encode(&preamble);
    bytes.extend_from_slice(b"after the preamble\n");
    let script = format!(
        "printf 'A=%s\\n' \"$SESSION_A\"; printf 'B=%s\\n' \"$SESSION_B\"; \
         printf 'DROP=%s\\n' \"${{DROP_ME-unset}}\"; printf 'OWN=%s\\n' \"${{{own}-unset}}\"; \
         printf 'KEPT=%s\\n' \"$KEPT_ONE\"; cat"
    );
    let session = Session::start(
        &sh(&script),
        &[("DROP_ME", "1"), (own, "secret"), ("KEPT_ONE", "kept")],
        false,
        &bytes,
    )
    .await;
    let (status, stdout, stderr) = session.finish().await;
    assert_eq!(status.code(), Some(0), "{status}; stderr: {stderr}");
    assert_eq!(
        stdout, "A=one two\nB=x=y\nDROP=unset\nOWN=unset\nKEPT=kept\nafter the preamble\n",
        "nothing but the agent's own output reaches stdout"
    );
}

#[tokio::test]
async fn the_agents_exit_code_passes_through() {
    for (script, code) in [("exit 0", 0), ("exit 3", 3), ("kill -TERM $$", 128 + 15)] {
        let session =
            Session::start(&sh(script), &[], false, &encode(&StdinPreamble::default())).await;
        let (status, stdout, stderr) = session.finish().await;
        assert_eq!(status.code(), Some(code), "{script}: {status}; {stderr}");
        assert_eq!(stdout, "", "{script}");
        assert_eq!(stderr, "", "{script}: the helper says nothing of its own");
    }
}

#[tokio::test]
async fn a_staged_file_is_a_link_into_the_helpers_memfd_while_the_agent_runs_and_gone_after() {
    let scratch = scratch();
    let dir = session_dir(&scratch);
    let there = dir.join("cfg").join("sub").join("mcp.json");
    let script = format!(
        "cat {there}; echo; for f in /proc/$$/fd/*; do readlink \"$f\"; done; echo ready; read x",
        there = htui_agent::shell::quote(there.to_str().expect("utf-8"))
    );
    let mut session = Session::start(&sh(&script), &[], false, &encode(&staging(&there))).await;
    let helper = session.pid();
    assert_eq!(session.line().await, SECRET, "the agent reads the text");
    let mut fds = Vec::new();
    loop {
        let line = session.line().await;
        if line == "ready" {
            break;
        }
        fds.push(line);
    }
    assert!(
        fds.iter().all(|fd| !fd.contains("memfd:")),
        "the agent inherits no memfd: {fds:?}"
    );

    let target = std::fs::read_link(&there).expect("there is a symlink");
    let target = target.to_str().expect("utf-8");
    let prefix = format!("/proc/{helper}/fd/");
    assert!(
        target
            .strip_prefix(&prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
        "{target} is not under {prefix}"
    );
    assert_eq!(
        files_holding_the_secret(scratch.path()),
        Vec::<PathBuf>::new(),
        "no regular file holds the text"
    );
    let mode = |path: &Path| std::fs::metadata(path).expect("there").permissions().mode() & 0o777;
    assert_eq!(mode(&dir.join("cfg")), 0o700);
    assert_eq!(mode(&dir.join("cfg").join("sub")), 0o700);

    session.say("done").await;
    let (status, _, stderr) = session.finish().await;
    assert_eq!(status.code(), Some(0), "{status}; {stderr}");
    assert!(std::fs::symlink_metadata(&there).is_err(), "the link goes");
    assert!(
        !dir.join("cfg").join("sub").exists(),
        "the directory it made below `cfg` goes with it"
    );
    assert_eq!(
        tree(&dir),
        ["cfg/"],
        "`cfg`, which every session of the run shares, stays (the run's release removes it)"
    );
}

#[tokio::test]
async fn without_a_memfd_a_staged_file_is_a_private_file_while_the_agent_runs_and_gone_after() {
    let scratch = scratch();
    let dir = session_dir(&scratch);
    let there = dir.join("cfg").join("sub").join("mcp.json");
    let script = format!(
        "cat {}; echo; echo ready; read x",
        htui_agent::shell::quote(there.to_str().expect("utf-8"))
    );
    let mut session = Session::start(
        &sh(&script),
        &[("HTUI_TEST_NO_MEMFD", "1")],
        false,
        &encode(&staging(&there)),
    )
    .await;
    assert_eq!(session.line().await, SECRET);
    assert_eq!(session.line().await, "ready");
    let meta = std::fs::symlink_metadata(&there).expect("there");
    assert!(meta.is_file(), "a regular file: {meta:?}");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::read_to_string(&there).expect("reads"), SECRET);

    session.say("done").await;
    let (status, _, stderr) = session.finish().await;
    assert_eq!(status.code(), Some(0), "{status}; {stderr}");
    assert!(std::fs::symlink_metadata(&there).is_err(), "the file goes");
    assert_eq!(tree(&dir), ["cfg/"], "no temporary file is left");
}

#[tokio::test]
async fn the_relay_address_links_to_the_socket_while_the_agent_runs_and_stays_after() {
    let scratch = scratch();
    let dir = &session_dir(&scratch);
    let socket = dir.join("tok.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("the socket binds");
    let address = dir.join("sid.addr");
    // A link left by an earlier process of the session is re-pointed.
    std::os::unix::fs::symlink(dir.join("old.sock"), &address).expect("a stale link");
    let preamble = StdinPreamble {
        link: Some(link(dir, &socket)),
        ..StdinPreamble::default()
    };
    let mut session =
        Session::start(&sh("echo ready; read x"), &[], false, &encode(&preamble)).await;
    assert_eq!(session.line().await, "ready");
    assert_eq!(std::fs::read_link(&address).expect("a link"), socket);

    session.say("done").await;
    let (status, _, stderr) = session.finish().await;
    assert_eq!(status.code(), Some(0), "{status}; {stderr}");
    assert!(
        std::fs::symlink_metadata(&address).is_ok(),
        "the address is never removed"
    );
    assert!(
        std::fs::symlink_metadata(&socket).is_err(),
        "the process's socket goes"
    );
    let left: Vec<String> = std::fs::read_dir(dir)
        .expect("reads")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(left, ["sid.addr"], "no temporary link is left");
}

#[tokio::test]
async fn a_bad_preamble_exits_125_and_starts_nothing() {
    let scratch = scratch();
    let marker = scratch.path().join("ran");
    let script = format!(
        "touch {}",
        htui_agent::shell::quote(marker.to_str().expect("utf-8"))
    );
    let session = Session::start(&sh(&script), &[], false, b"not a preamble\n").await;
    let (status, stdout, stderr) = session.finish().await;
    assert_eq!(status.code(), Some(125), "{status}; {stderr}");
    assert_eq!(stdout, "");
    assert!(stderr.starts_with("htui-exec: "), "{stderr}");
    assert!(stderr.contains("preamble"), "{stderr}");
    assert!(!marker.exists(), "the agent never ran");
}

#[tokio::test]
async fn a_missing_program_exits_127() {
    for program in ["/nonexistent/htui-agent-x", "htui-no-such-program"] {
        let session =
            Session::start(&[program], &[], false, &encode(&StdinPreamble::default())).await;
        let (status, stdout, stderr) = session.finish().await;
        assert_eq!(status.code(), Some(127), "{program}: {status}; {stderr}");
        assert_eq!(stdout, "");
        assert_eq!(stderr, format!("htui-exec: {program}: not found\n"));
    }
}

#[tokio::test]
async fn sigint_to_the_group_reaches_the_agent_and_the_helper_still_cleans_up() {
    let scratch = scratch();
    let dir = &session_dir(&scratch);
    let there = dir.join("cfg").join("sub").join("mcp.json");
    let socket = dir.join("tok.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("the socket binds");
    let mut preamble = staging(&there);
    preamble.link = Some(link(dir, &socket));
    let script = "trap 'echo interrupted; exit 7' INT; echo ready; \
                  while :; do sleep 0.05; done";
    let mut session = Session::start(&sh(script), &[], true, &encode(&preamble)).await;
    assert_eq!(session.line().await, "ready");
    assert!(std::fs::symlink_metadata(&there).is_ok(), "staged");
    let group = session.pid();
    let killed = std::process::Command::new("kill")
        .args(["-INT", "--", &format!("-{group}")])
        .status()
        .expect("kill runs");
    assert!(killed.success());
    assert_eq!(session.line().await, "interrupted");
    let (status, _, stderr) = session.finish().await;
    assert_eq!(
        status.code(),
        Some(7),
        "the helper outlives the signal and passes the agent's code: {status}; {stderr}"
    );
    assert!(std::fs::symlink_metadata(&there).is_err(), "the link goes");
    assert!(
        std::fs::symlink_metadata(&socket).is_err(),
        "the socket goes"
    );
    assert_eq!(tree(dir), ["cfg/", "sid.addr"]);
}

#[tokio::test]
async fn a_stop_signal_before_the_agent_starts_exits_128_plus_it_and_starts_nothing() {
    let scratch = scratch();
    let dir = &session_dir(&scratch);
    let there = dir.join("cfg").join("sub").join("mcp.json");
    let socket = dir.join("tok.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("the socket binds");
    let mut preamble = staging(&there);
    preamble.link = Some(link(dir, &socket));
    let marker = scratch.path().join("ran");
    let bytes = encode(&preamble);
    let (head, tail) = bytes.split_at(bytes.len() / 2);

    let mut session = Session::spawn(&sh(&touching(&marker)), &[], false, None);
    let helper = session.pid();
    let deadline = std::time::Instant::now() + BUDGET;
    while !catches(helper, 15) {
        assert!(
            std::time::Instant::now() < deadline,
            "the helper holds SIGTERM in time"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The helper blocks on the preamble's read: half of it written, the signal, then the rest.
    session.write(head).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &helper.to_string()])
        .status()
        .expect("kill runs");
    assert!(killed.success());
    tokio::time::sleep(Duration::from_millis(200)).await;
    session.write(tail).await;

    let (status, stdout, stderr) = session.finish().await;
    assert_eq!(status.code(), Some(128 + 15), "{status}; stderr: {stderr}");
    assert_eq!(stdout, "");
    assert_eq!(stderr, "", "the helper says nothing of its own");
    assert!(!marker.exists(), "the agent never started");
    assert!(
        std::fs::symlink_metadata(&socket).is_err(),
        "the socket goes"
    );
    assert_eq!(
        tree(dir),
        ["cfg/", "sid.addr"],
        "nothing staged is left, nor any temporary name"
    );
}

/// A stop signal to the group that lands right after the whole preamble (MOD-131 M2 F3 H-M1
/// repair): while the helper confines and sets up, just before the spawn, or as the agent
/// starts. Whenever it lands, the agent never finishes its turn: the helper ends with 143,
/// removes what it staged and the socket. A signal the helper caught before the agent existed is
/// one the agent never got, so the helper must answer it itself.
#[tokio::test]
async fn a_stop_signal_racing_the_agents_start_never_lets_the_turn_run() {
    use rustix::process::{Pid, Signal, kill_process_group};

    for round in 0..200_u32 {
        let scratch = scratch();
        let dir = &session_dir(&scratch);
        let there = dir.join("cfg").join("sub").join("mcp.json");
        let socket = dir.join("tok.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("the socket binds");
        let mut preamble = staging(&there);
        preamble.link = Some(link(dir, &socket));
        let marker = scratch.path().join("ran");
        let script = format!("sleep 0.3; {}", touching(&marker));

        let mut session = Session::spawn(&sh(&script), &[], true, None);
        let helper = session.pid();
        let deadline = std::time::Instant::now() + BUDGET;
        while !catches(helper, 15) {
            assert!(
                std::time::Instant::now() < deadline,
                "the helper holds SIGTERM in time"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        session.write(&encode(&preamble)).await;
        // From no delay to half a millisecond: the window between the preamble's read and the
        // agent's start.
        let delay = Duration::from_micros(u64::from(round % 10) * 50);
        let started = std::time::Instant::now();
        while started.elapsed() < delay {
            std::hint::spin_loop();
        }
        let group = Pid::from_raw(i32::try_from(helper).expect("a pid")).expect("a pid");
        kill_process_group(group, Signal::TERM).expect("the group is signalled");

        let (status, stdout, stderr) = session.finish().await;
        assert_eq!(
            status.code(),
            Some(128 + 15),
            "round {round}: {status}; stderr: {stderr}"
        );
        assert_eq!(stdout, "", "round {round}");
        assert!(
            !marker.exists(),
            "round {round}: the agent's turn never ran"
        );
        assert!(
            std::fs::symlink_metadata(&socket).is_err(),
            "round {round}: the socket goes"
        );
        assert_eq!(
            tree(dir),
            ["cfg/", "sid.addr"],
            "round {round}: nothing staged is left, nor any temporary name"
        );
    }
}

#[tokio::test]
async fn a_session_that_cannot_be_set_up_removes_what_it_made_and_the_socket() {
    let scratch = scratch();
    let dir = &session_dir(&scratch);
    let there = dir.join("cfg").join("sub").join("mcp.json");
    let socket = dir.join("tok.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("the socket binds");
    // The relay address cannot be linked: a directory holding a file stands at it.
    std::fs::create_dir_all(dir.join("sid.addr").join("in")).expect("a directory at the address");
    let mut preamble = staging(&there);
    preamble.link = Some(link(dir, &socket));
    let marker = scratch.path().join("ran");
    let session = Session::start(&sh(&touching(&marker)), &[], false, &encode(&preamble)).await;
    let (status, stdout, stderr) = session.finish().await;
    assert_eq!(status.code(), Some(125), "{status}; stderr: {stderr}");
    assert_eq!(stdout, "");
    assert!(
        stderr.starts_with("htui-exec: ") && stderr.contains("relay address"),
        "{stderr}"
    );
    assert!(!marker.exists(), "the agent never started");
    assert_eq!(
        tree(dir),
        ["cfg/", "sid.addr/", "sid.addr/in/"],
        "the staged link, the directory made for it, the socket and every temporary name go"
    );
}

#[tokio::test]
async fn a_path_outside_the_session_directory_is_refused_and_nothing_is_made() {
    /// What one case's preamble names, given the scratch dir and its (made) `.htui`.
    type Case = fn(&Path, &Path) -> StdinPreamble;
    fn linked(address: &str, socket: &str) -> StdinPreamble {
        StdinPreamble {
            link: Some(RelayLink {
                address: address.to_owned(),
                socket: socket.to_owned(),
            }),
            ..StdinPreamble::default()
        }
    }
    fn s(path: &Path) -> &str {
        path.to_str().expect("utf-8")
    }
    let cases: [(&str, Case); 9] = [
        ("a relative staged file", |_, _| {
            staging(Path::new(".htui/cfg/sub/mcp.json"))
        }),
        ("a staged file climbing out with `..`", |_, dir| {
            staging(
                &dir.join("cfg")
                    .join("..")
                    .join("..")
                    .join("out")
                    .join("mcp.json"),
            )
        }),
        ("a staged file under no `.htui`", |root, _| {
            staging(&root.join("out").join("cfg").join("mcp.json"))
        }),
        (
            "a staged file beside the relay's session directory",
            |root, dir| {
                let mut preamble = linked(s(&dir.join("sid.addr")), s(&dir.join("tok.sock")));
                preamble.files = staging(
                    &root
                        .join("other")
                        .join(".htui")
                        .join("cfg")
                        .join("mcp.json"),
                )
                .files;
                preamble
            },
        ),
        ("a relative address", |_, dir| {
            linked(".htui/sid.addr", s(&dir.join("tok.sock")))
        }),
        ("an address under no `.htui`", |root, _| {
            linked(s(&root.join("sid.addr")), s(&root.join("tok.sock")))
        }),
        ("a relative socket", |_, dir| {
            linked(s(&dir.join("sid.addr")), ".htui/tok.sock")
        }),
        ("a socket outside the session directory", |root, dir| {
            linked(s(&dir.join("sid.addr")), s(&root.join("tok.sock")))
        }),
        ("a socket climbing out with `..`", |_, dir| {
            linked(
                s(&dir.join("sid.addr")),
                s(&dir.join("..").join("tok.sock")),
            )
        }),
    ];
    for (name, case) in cases {
        let scratch = scratch();
        let root = scratch.path();
        let dir = session_dir(&scratch);
        // A file stands where each outside socket would be: a refused preamble removes nothing.
        std::fs::write(root.join("tok.sock"), "not the helper's").expect("a file");
        let marker = root.join("ran");
        let before = tree(root);
        let mut session = Session::spawn(&sh(&touching(&marker)), &[], false, Some(root));
        session.write(&encode(&case(root, &dir))).await;
        let (status, stdout, stderr) = session.finish().await;
        assert_eq!(
            status.code(),
            Some(125),
            "{name}: {status}; stderr: {stderr}"
        );
        assert_eq!(stdout, "", "{name}");
        assert!(
            stderr.starts_with("htui-exec: ") && stderr.contains("preamble"),
            "{name}: {stderr}"
        );
        assert!(!marker.exists(), "{name}: the agent never started");
        assert_eq!(
            tree(root),
            before,
            "{name}: nothing is made, nothing removed"
        );
    }
}

#[tokio::test]
async fn a_missing_session_directory_is_never_made() {
    let scratch = scratch();
    let root = scratch.path();
    let there = root.join(".htui").join("cfg").join("sub").join("mcp.json");
    let marker = root.join("ran");
    let session = Session::start(
        &sh(&touching(&marker)),
        &[],
        false,
        &encode(&staging(&there)),
    )
    .await;
    let (status, _, stderr) = session.finish().await;
    assert_eq!(status.code(), Some(125), "{status}; stderr: {stderr}");
    assert!(stderr.starts_with("htui-exec: "), "{stderr}");
    assert!(!marker.exists(), "the agent never started");
    assert_eq!(
        tree(root),
        Vec::<String>::new(),
        "the run's open makes it, never a session"
    );
}

#[tokio::test]
async fn overlapping_sessions_share_cfg_and_a_session_ending_never_removes_it() {
    let scratch = scratch();
    let dir = session_dir(&scratch);
    let cfg = dir.join("cfg");
    let start = |name: &'static str| {
        let there = cfg.join(name).join("mcp.json");
        let script = format!(
            "cat {}; echo; read x",
            htui_agent::shell::quote(there.to_str().expect("utf-8"))
        );
        async move {
            let mut session =
                Session::start(&sh(&script), &[], false, &encode(&staging(&there))).await;
            assert_eq!(session.line().await, SECRET, "{name} reads its file");
            session
        }
    };
    let end = |mut session: Session| async move {
        session.say("done").await;
        let (status, _, stderr) = session.finish().await;
        assert_eq!(status.code(), Some(0), "{status}; {stderr}");
    };

    // `a` makes `cfg`; `b` finds it; `b` ends, then `a`, which made it.
    let a = start("a").await;
    let b = start("b").await;
    end(b).await;
    assert_eq!(tree(&dir), ["cfg/", "cfg/a/", "cfg/a/mcp.json"]);
    end(a).await;
    assert_eq!(
        tree(&dir),
        ["cfg/"],
        "the session that made `cfg` leaves it: one starting now may have found it there"
    );
    // A session finding `cfg` while another that made it ends.
    let c = start("c").await;
    let d = start("d").await;
    end(c).await;
    assert_eq!(tree(&dir), ["cfg/", "cfg/d/", "cfg/d/mcp.json"]);
    end(d).await;
    assert_eq!(tree(&dir), ["cfg/"]);
}

#[tokio::test]
async fn the_verb_is_absent_from_help() {
    let output = Command::new(HTUI)
        .arg("--help")
        .output()
        .await
        .expect("htui --help runs");
    assert!(output.status.success(), "{output:?}");
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("worker"), "{help}");
    assert!(!help.contains("target-session"), "{help}");
}
