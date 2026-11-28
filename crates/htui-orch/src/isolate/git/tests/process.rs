//! The `process` topic of `tests`.
#![cfg(test)]

use super::*;

/// Three shapes `git --version` is known to print, and the refusals below them (blueprint
/// §3.3 steps 3 and 4).
#[test]
fn parses_git_version_and_refuses_below_2_33() {
    assert_eq!(Cli::parse_version("git version 2.43.0"), Some((2, 43, 0)));
    assert_eq!(
        Cli::parse_version("git version 2.47.1.windows.1"),
        Some((2, 47, 1)),
        "Git for Windows appends a fourth component"
    );
    assert_eq!(
        Cli::parse_version("git version 2.39.5 (Apple Git-154)"),
        Some((2, 39, 5)),
        "Apple's git appends a parenthesised build after the patch digits"
    );

    assert_eq!(Cli::parse_version("2.43.0"), None, "the prefix is required");
    assert_eq!(Cli::parse_version("git version 2.43"), None);
    assert_eq!(Cli::parse_version("git version nonsense"), None);

    assert!((2, 32, 1) < MIN_GIT);
    assert_eq!(
        super::super::too_old((2, 32, 1)),
        "git 2.32.1 is older than 2.33.0"
    );
    assert_eq!(super::super::not_on_path(), "git not on PATH");
    assert_eq!(
        super::super::version_not_understood("git version nonsense"),
        "git --version output is not understood: git version nonsense"
    );
}

/// A binary that answers `--version` with a version below the floor is refused by the probe
/// itself, before any verb is ever spawned.
#[cfg(unix)]
#[test]
fn a_git_below_the_floor_is_refused_by_the_probe() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let old = fake_git(dir.path(), "old-git", "echo 'git version 2.32.1'; exit 0");
    let err = Cli::probe(old).expect_err("2.32.1 is below the floor");
    assert_eq!(
        err.to_string(),
        "isolation refused: git 2.32.1 is older than 2.33.0"
    );

    let mute = fake_git(dir.path(), "mute-git", "echo 'not a version'; exit 0");
    let err = Cli::probe(mute).expect_err("an unparseable line is refused");
    assert_eq!(
        err.to_string(),
        "isolation refused: git --version output is not understood: not a version"
    );

    let missing = dir.path().join("no-such-git");
    let err = Cli::probe(missing).expect_err("a binary that is not there cannot be probed");
    assert!(
        err.to_string()
            .starts_with("isolation refused: git --version could not run: "),
        "unexpected sentence: {err}"
    );
}

/// The cap is a tail, not a head: the *last* 64 KiB survive a write of twice that.
#[test]
fn tail_buffer_keeps_the_last_64_kib() {
    let mut tail = TailBuffer::new(CAPTURE_TAIL);
    for index in 0..200_u32 {
        tail.push(format!("{index:0>1024}\n").as_bytes());
    }
    let kept = tail.into_string();
    assert_eq!(kept.len(), CAPTURE_TAIL, "exactly the cap is kept");
    assert!(
        kept.ends_with("0199\n"),
        "the end survives: {:?}",
        &kept[kept.len() - 8..]
    );
    assert!(!kept.contains("0000\n"), "the start does not");

    // One push larger than the cap on its own.
    let mut tail = TailBuffer::new(8);
    tail.push(b"abcdefghijklm");
    assert_eq!(tail.into_string(), "fghijklm");

    let mut empty = TailBuffer::new(CAPTURE_TAIL);
    empty.push(b"");
    assert_eq!(empty.into_string(), "");
}

/// The scrub list is the documented one, read back off the `Command` itself.
#[cfg(unix)]
#[test]
fn env_scrub_list_is_the_documented_one() {
    let cli = usable_or_fake(&tempfile::tempdir().expect("a temporary directory"));
    let command = cli.command(std::path::Path::new("."));
    let envs: Vec<(String, Option<String>)> = command
        .as_std()
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect();

    for key in SCRUBBED_ENV {
        assert!(
            envs.contains(&(key.to_owned(), None)),
            "{key} is not removed from the child environment"
        );
    }
    for (key, value) in [
        ("LC_ALL", "C"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_ADVICE", "0"),
    ] {
        assert!(
            envs.contains(&(key.to_owned(), Some(value.to_owned()))),
            "{key}={value} is not set on the child"
        );
    }
    assert_eq!(
        envs.len(),
        SCRUBBED_ENV.len() + htui_core::secret::HTUI_OWN_ENV.len() + 4,
        "the child environment is shaped in exactly one place: {envs:?}"
    );
}

/// MOD-158 D5 (`R-SEC-2`), blueprint P-9a: a `git` verb runs the managed repository's hooks,
/// which are repository code, so htui's own secret variables are removed from it.
#[cfg(unix)]
#[test]
fn the_git_command_removes_htui_own_env() {
    let cli = usable_or_fake(&tempfile::tempdir().expect("a temporary directory"));
    let command = cli.command(std::path::Path::new("."));
    let envs: Vec<_> = command.as_std().get_envs().collect();
    for key in htui_core::secret::HTUI_OWN_ENV {
        assert!(
            envs.contains(&(OsStr::new(key), None)),
            "{key} is not removed from the git child: {envs:?}"
        );
    }
}

/// MOD-158 R1 (A-L1): the `git --version` probe runs a configurable binary (a wrapper script is
/// code htui does not own), so it loses htui's own secret variables as the verbs do.
#[test]
fn the_version_probe_removes_htui_own_env() {
    let command = Cli::probe_command(std::path::Path::new("git"));
    let envs: Vec<_> = command.get_envs().collect();
    for key in SCRUBBED_ENV
        .iter()
        .chain(htui_core::secret::HTUI_OWN_ENV.iter())
    {
        assert!(
            envs.contains(&(OsStr::new(key), None)),
            "{key} is not removed from the probe: {envs:?}"
        );
    }
    assert_eq!(
        envs.len(),
        SCRUBBED_ENV.len() + htui_core::secret::HTUI_OWN_ENV.len() + 2,
        "the probe environment is shaped in exactly one place: {envs:?}"
    );
}

/// A verb that outlives its budget is killed with its whole process group, and says so.
#[cfg(unix)]
#[tokio::test]
async fn a_verb_that_hangs_times_out() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let marker = dir.path().join("survived");
    // An absolute `sleep` and a redirection rather than `touch`: this case must not depend on
    // what is on `PATH`, because the suite is also run with `git` stripped out of it (C-8).
    let sleep = which::which("sleep").expect("a box that can run a test suite has `sleep`");
    let script = format!(
        "if [ \"$1\" = \"--version\" ]; then echo 'git version 2.43.0'; exit 0; fi\n\
             '{}' 2\n\
             : > '{}'\n",
        sleep.display(),
        marker.display()
    );
    let binary = fake_git(dir.path(), "slow-git", &script);
    let cli = Cli::probe(binary)
        .expect("the script answers --version")
        .with_budget(Duration::from_millis(200));

    let started = std::time::Instant::now();
    let err = cli
        .run("merge", dir.path(), &[OsStr::new("hang")], &[])
        .await
        .expect_err("the verb outlives its budget");
    assert_eq!(err.to_string(), "git: git merge timed out after 200ms");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "it did not wait for the child"
    );
    assert!(
        !is_lock_error(&err),
        "a timeout is never retried, however its text reads"
    );

    // The `sleep` is a child of the script: if only the shell had been killed, the marker
    // would appear. The process group is what makes it not.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!marker.exists(), "the process group outlived the kill");
}

/// The exit an `index.lock` collision inside `git merge` produces, byte for byte from this
/// box, classified: the lock line wins over the last line, and `with_retry` will see it.
#[test]
fn a_lock_collision_is_named_by_the_lock_line_not_the_last_one() {
    let merge = Exited {
        code: Some(1),
        stdout: String::new(),
        stderr: "error: Unable to write index.\n\
                     Automatic merge failed; fix conflicts and then commit the result.\n"
            .to_owned(),
    };
    assert_eq!(merge.message(), Some("error: Unable to write index."));
    let err = merge.failure("merge");
    assert_eq!(
        err.to_string(),
        "git: git merge: error: Unable to write index."
    );
    assert!(is_lock_error(&err));

    let reset = Exited {
        code: Some(128),
        stdout: String::new(),
        stderr: "fatal: Unable to create '/r/.git/index.lock': File exists.\n\n\
                     Another git process seems to be running in this repository.\n\
                     remove the file manually to continue.\n"
            .to_owned(),
    };
    assert!(is_lock_error(&reset.failure("reset --hard")));

    // A genuine conflict carries no signature, so it is classified as one and never slept on.
    let conflict = Exited {
        code: Some(1),
        stdout: String::new(),
        stderr: "Auto-merging f\nCONFLICT (content): Merge conflict in f\n\
                     Automatic merge failed; fix conflicts and then commit the result.\n"
            .to_owned(),
    };
    assert_eq!(
        conflict.message(),
        Some("Automatic merge failed; fix conflicts and then commit the result.")
    );
    assert!(!is_lock_error(&conflict.failure("merge")));

    // A refusal whose path list happens to name a lock file is still a decision.
    assert!(!is_lock_error(&IsolateError::Refused(
        "merge_conflict: Cargo.lock".to_owned()
    )));

    let silent = Exited {
        code: Some(3),
        stdout: "noise".to_owned(),
        stderr: "  \n".to_owned(),
    };
    assert_eq!(
        silent.failure("worktree remove").to_string(),
        "git: git worktree remove: exit status 3 with no stderr"
    );
    let signalled = Exited {
        code: None,
        stdout: String::new(),
        stderr: String::new(),
    };
    assert_eq!(
        signalled.failure("worktree add").to_string(),
        "git: git worktree add: killed by signal"
    );
    assert!(!signalled.ok());
}

/// D39 retries a held lock and nothing else. `.lock` or `cannot lock` as bare substrings
/// also match a directory/file ref conflict and any message that names `Cargo.lock`, and
/// neither goes away by sleeping; only the exact shapes do.
#[test]
fn only_the_exact_lock_shapes_are_retried() {
    for (label, text) in [
        (
            "git's ref lock",
            "git worktree add: fatal: cannot lock ref 'refs/heads/htui/x': Unable to create \
                 '/r/.git/refs/heads/htui/x.lock': File exists.",
        ),
        (
            "git's index lock",
            "git reset --hard: fatal: Unable to create '/r/.git/index.lock': File exists.",
        ),
        (
            "merge's index lock",
            "git merge: error: Unable to write index.",
        ),
        (
            "gix's resource lock",
            "cannot create refs/heads/htui/x: The lock for resource \
                 '/r/.git/refs/heads/htui/x' could not be obtained immediately after 1 attempt(s).",
        ),
        (
            "gix-ref's reference lock",
            "cannot create refs/heads/htui/x: A lock could not be obtained for reference \
                 \"refs/heads/htui/x\"",
        ),
    ] {
        assert!(
            is_lock_error(&IsolateError::Git(text.to_owned())),
            "{label} is a lock"
        );
    }
    for (label, text) in [
        (
            "a directory/file ref conflict",
            "git worktree add: fatal: cannot lock ref 'refs/heads/htui/x': 'refs/heads/htui' \
                 exists; cannot create 'refs/heads/htui/x'",
        ),
        (
            "a message naming Cargo.lock",
            "git merge: error: Your local changes to the following files would be \
                 overwritten by merge: Cargo.lock",
        ),
        (
            "a checkout naming a lock file",
            "git reset --hard: error: unable to unlink old 'Cargo.lock': Permission denied",
        ),
        (
            "gix, but not about a lock",
            "cannot create refs/heads/htui/x: The reference \"refs/heads/htui/x\" should \
                 not exist, the lockfile is fine",
        ),
    ] {
        assert!(
            !is_lock_error(&IsolateError::Git(text.to_owned())),
            "{label} is not a lock"
        );
    }
}

/// A child that daemonises keeps the inherited pipes open after the verb itself exited 0. The
/// budget covers the verb, not whatever it left behind: the exit is reported, not a timeout.
#[cfg(unix)]
#[tokio::test]
async fn a_verb_whose_grandchild_holds_the_pipe_still_reports_its_exit() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let sleep = which::which("sleep").expect("a box that can run a test suite has `sleep`");
    let script = format!(
        "if [ \"$1\" = \"--version\" ]; then echo 'git version 2.43.0'; exit 0; fi\n\
             '{}' 6 &\n\
             echo done\n\
             exit 0\n",
        sleep.display()
    );
    let binary = fake_git(dir.path(), "daemon-git", &script);
    let cli = Cli::probe(binary)
        .expect("the script answers --version")
        .with_budget(Duration::from_secs(3));

    let started = std::time::Instant::now();
    let exited = cli
        .run("worktree add", dir.path(), &[OsStr::new("go")], &[])
        .await
        .expect("the verb exited 0 and says so");
    assert!(exited.ok(), "{exited:?}");
    assert_eq!(
        exited.stdout, "done\n",
        "what it wrote before exiting is kept"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "it did not wait for the grandchild: {:?}",
        started.elapsed()
    );
}

/// `GixIsolator::new` runs the probe synchronously, so a `git` that hangs on `--version` must
/// be refused within a bound rather than hang the thread that builds the isolator with it.
#[cfg(unix)]
#[test]
fn a_probe_that_hangs_is_refused_within_its_bound() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let sleep = which::which("sleep").expect("a box that can run a test suite has `sleep`");
    let hung = fake_git(
        dir.path(),
        "hung-git",
        &format!("exec '{}' 30", sleep.display()),
    );
    let started = std::time::Instant::now();
    let err = Cli::probe_within(hung, Duration::from_millis(300))
        .expect_err("the probe outlived its bound");
    assert_eq!(
        err.to_string(),
        "isolation refused: git --version did not answer within 300ms"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// D39's schedule, both of its sources, and the two classes it must not touch.
#[tokio::test(start_paused = true)]
async fn with_retry_retries_three_times_on_a_lock_error_and_not_on_others() {
    use std::sync::atomic::{AtomicU32, Ordering};

    let attempts = AtomicU32::new(0);
    let err = super::super::with_retry("worktree add", || async {
        attempts.fetch_add(1, Ordering::SeqCst);
        Err::<(), _>(IsolateError::Git(
            "git worktree add: fatal: cannot lock ref 'refs/heads/htui/x': Unable to create \
                 '/r/.git/refs/heads/htui/x.lock': File exists."
                .to_owned(),
        ))
    })
    .await
    .expect_err("every attempt failed");
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        4,
        "the first plus three retries"
    );
    assert!(is_lock_error(&err));

    // `gix`'s own wording, D39's first source.
    let attempts = AtomicU32::new(0);
    let _ = super::super::with_retry("create branch", || async {
        attempts.fetch_add(1, Ordering::SeqCst);
        Err::<(), _>(IsolateError::Git(
            "cannot create refs/heads/htui/x: The lock for resource \
                 '.git/refs/heads/htui/x.lock' could not be obtained"
                .to_owned(),
        ))
    })
    .await;
    assert_eq!(attempts.load(Ordering::SeqCst), 4);

    // A lock that clears: the second attempt is the last.
    let attempts = AtomicU32::new(0);
    super::super::with_retry("reset --hard", || async {
        if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(IsolateError::Git(
                "git reset --hard: fatal: Unable to create '/r/.git/index.lock': File exists."
                    .to_owned(),
            ))
        } else {
            Ok(())
        }
    })
    .await
    .expect("the second attempt succeeded");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    for (label, refused, text) in [
        ("a timeout", false, "git merge timed out after 120s"),
        ("a refusal", true, "merge_conflict: Cargo.lock"),
        (
            "any other git failure",
            false,
            "git merge: fatal: bad object",
        ),
    ] {
        let attempts = AtomicU32::new(0);
        let _ = super::super::with_retry("merge", || {
            attempts.fetch_add(1, Ordering::SeqCst);
            async move {
                Err::<(), _>(if refused {
                    IsolateError::Refused(text.to_owned())
                } else {
                    IsolateError::Git(text.to_owned())
                })
            }
        })
        .await;
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "{label} is never retried"
        );
    }
}

/// The blocking helper hands back the task's own answer, and a task that panicked is a git
/// error for the caller rather than a panic in it. On the `current_thread` runtime
/// `#[tokio::test]` uses, which is where a sync status walk would stall everything.
#[tokio::test]
async fn blocking_returns_the_answer_and_maps_a_panic_to_an_error() {
    assert_eq!(
        super::super::blocking(|| Ok(7))
            .await
            .expect("the task answers"),
        7
    );
    let err = super::super::blocking::<(), _>(|| panic!("the walk fell over"))
        .await
        .expect_err("a panicked task is an error");
    assert!(
        matches!(&err, IsolateError::Git(text) if text.starts_with("a blocking git task did not finish")),
        "{err}"
    );
}
