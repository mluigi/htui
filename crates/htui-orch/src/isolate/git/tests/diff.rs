//! The `diff` topic of `tests`.
#![cfg(test)]

use super::*;

/// The oracle for D55's verb: the very argv, spawned by the test itself under the pinned
/// `COLUMNS` (A-4), with M3's scrubbed environment.
fn oracle_diff(git: &Cli, repo: &std::path::Path, before: &str, after: &str, stat: bool) -> String {
    let mut oracle = std::process::Command::new(git.binary());
    oracle.current_dir(repo).args([
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ]);
    if stat {
        oracle.arg("--stat");
    }
    oracle.args([before, after, "--"]);
    for key in SCRUBBED_ENV {
        oracle.env_remove(key);
    }
    let out = oracle
        .env("LC_ALL", "C")
        .env("COLUMNS", "80")
        .output()
        .expect("the oracle runs");
    assert!(out.status.success(), "the oracle failed: {out:?}");
    String::from_utf8(out.stdout).expect("the oracle's output is text")
}

/// D55's verb is the one whose stdout is the product, so its output is checked byte for byte
/// against `git`'s own, patch and stat both.
#[tokio::test]
async fn diff_and_diff_stat_of_a_range_match_git_s_own_output() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let before = repo_with_one_commit(dir.path());
    commit_file(dir.path(), "f", "first\nsecond\n", "edit f");
    let after = commit_file(
        dir.path(),
        "a-rather-long-file-name-that-a-narrow-terminal-would-cut.txt",
        "new\n",
        "add",
    );

    let patch = git
        .diff(dir.path(), &before, &after, false)
        .await
        .expect("the patch reads");
    let stat = git
        .diff(dir.path(), &before, &after, true)
        .await
        .expect("the stat reads");
    assert_eq!(patch, oracle_diff(&git, dir.path(), &before, &after, false));
    assert_eq!(stat, oracle_diff(&git, dir.path(), &before, &after, true));
    assert!(patch.starts_with("diff --git a/"), "{patch}");
    assert!(stat.contains("2 files changed"), "{stat}");
    assert!(
        stat.contains("a-rather-long-file-name-that-a-narrow-terminal-would-cut.txt"),
        "COLUMNS=80 keeps the name whole: {stat}"
    );
}

/// D55: `--no-ext-diff` keeps `diff.external` out and the explicit prefixes beat
/// `diff.noprefix`, whatever the repository's config says.
#[cfg(unix)]
#[tokio::test]
async fn diff_ignores_an_external_diff_driver_and_noprefix() {
    use std::io::Write as _;

    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("the repository directory is made");
    let before = repo_with_one_commit(&repo);
    let after = commit_file(&repo, "f", "edited\n", "edit f");

    let driver = fake_git(dir.path(), "external-diff", "echo EXTERNAL; exit 0");
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(repo.join(".git").join("config"))
        .expect("the config opens");
    write!(
        config,
        "[diff]\n\texternal = {}\n\tnoprefix = true\n",
        driver.display()
    )
    .expect("the config is written");
    drop(config);

    let patch = git
        .diff(&repo, &before, &after, false)
        .await
        .expect("the patch reads");
    assert!(!patch.contains("EXTERNAL"), "{patch}");
    assert!(patch.starts_with("diff --git a/f b/f\n"), "{patch}");
    assert!(patch.contains("\n--- a/f\n+++ b/f\n"), "{patch}");
}

/// An empty range is an empty answer, not an error.
#[tokio::test]
async fn diff_of_an_empty_range_is_empty() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let head = repo_with_one_commit(dir.path());
    for stat in [false, true] {
        assert_eq!(
            git.diff(dir.path(), &head, &head, stat)
                .await
                .expect("the empty range reads"),
            ""
        );
    }
}

/// D55: a head cap, not a tail one — a long patch keeps its first `diff --git` header and says
/// it was cut.
#[tokio::test]
async fn a_diff_over_the_cap_keeps_its_head_and_says_it_was_truncated() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let before = repo_with_one_commit(dir.path());
    let body: String = (0..4_000_u32)
        .map(|line| format!("{line:0>40}\n"))
        .collect();
    let after = commit_file(dir.path(), "big", &body, "big");

    let patch = git
        .diff(dir.path(), &before, &after, false)
        .await
        .expect("the patch reads");
    assert!(
        patch.starts_with("diff --git a/big b/big\n"),
        "{}",
        &patch[..80]
    );
    assert!(patch.ends_with("\n[diff truncated at 64 KiB]"));
    assert!(patch.len() <= DIFF_CAP + "\n[diff truncated at 64 KiB]".len() + 3);
}

/// The head buffer keeps the first bytes and records that it overflowed.
#[test]
fn head_buffer_keeps_the_first_64_kib() {
    let mut head = HeadBuffer::new(DIFF_CAP);
    for index in 0..200_u32 {
        head.push(format!("{index:0>1024}\n").as_bytes());
    }
    let kept = head.into_string();
    assert!(kept.starts_with("0000"), "the start survives");
    assert!(!kept.contains("0199\n"), "the end does not");
    assert_eq!(kept.len(), DIFF_CAP + "\n[diff truncated at 64 KiB]".len());
    assert!(kept.ends_with("\n[diff truncated at 64 KiB]"));

    let mut head = HeadBuffer::new(8);
    head.push(b"abcdefghijklm");
    assert_eq!(head.into_string(), "abcdefgh\n[diff truncated at 64 KiB]");

    let mut exact = HeadBuffer::new(4);
    exact.push(b"ab");
    exact.push(b"cd");
    assert_eq!(
        exact.into_string(),
        "abcd",
        "exactly the cap is not an overflow"
    );
}

/// `git add -A` then `git commit -m <message>`; returns the new `HEAD`.
fn commit_all(git: &Cli, repo: &std::path::Path, message: &str) -> String {
    git_in(git, repo, &[OsStr::new("add"), OsStr::new("-A")]);
    git_in(
        git,
        repo,
        &[
            OsStr::new("commit"),
            OsStr::new("-q"),
            OsStr::new("-m"),
            OsStr::new(message),
        ],
    );
    super::super::head(repo).expect("HEAD reads")
}

/// MOD-9 D119: every changed name, a rename under both of its names (`--no-renames`), a space
/// and a newline kept verbatim (`-z`, no quoting).
#[cfg(unix)]
#[tokio::test]
async fn name_only_lists_every_changed_path_with_renames_split() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path();
    empty_repo(repo);
    for (name, body) in [
        ("f", "first\n"),
        ("old.rs", "fn old() {}\n"),
        ("gone.rs", "x\n"),
    ] {
        std::fs::write(repo.join(name), body).expect("the file is written");
    }
    let before = commit_all(&git, repo, "base");

    std::fs::write(repo.join("f"), "second\n").expect("f is modified");
    git_in(
        &git,
        repo,
        &[
            OsStr::new("mv"),
            OsStr::new("old.rs"),
            OsStr::new("moved.rs"),
        ],
    );
    git_in(
        &git,
        repo,
        &[OsStr::new("rm"), OsStr::new("-q"), OsStr::new("gone.rs")],
    );
    std::fs::write(repo.join("a b.rs"), "a\n").expect("a spaced name is written");
    std::fs::write(repo.join("new\nline.rs"), "n\n").expect("a newline name is written");
    let after = commit_all(&git, repo, "after");

    let mut listed = git
        .name_only(repo, &before, &after)
        .await
        .expect("the names read");
    listed.paths.sort();
    assert_eq!(
        listed,
        NameOnly {
            paths: [
                "a b.rs",
                "f",
                "gone.rs",
                "moved.rs",
                "new\nline.rs",
                "old.rs"
            ]
            .map(str::to_owned)
            .to_vec(),
            unreadable: Vec::new(),
            truncated: false,
        }
    );
}

/// MOD-9 D119: a name that is not UTF-8 is dropped from `paths`, never decoded into a
/// plausible path; MOD-132 P9 keeps its lossy decoding apart in `unreadable`.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn name_only_drops_a_non_utf8_name() {
    use std::os::unix::ffi::OsStrExt as _;

    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let repo = dir.path();
    let before = repo_with_one_commit(repo);
    std::fs::write(repo.join(OsStr::from_bytes(b"\xff\xfe.rs")), "x\n")
        .expect("a non-UTF-8 name is written");
    std::fs::write(repo.join("ok.rs"), "ok\n").expect("ok.rs is written");
    let after = commit_all(&git, repo, "names");

    assert_eq!(
        git.name_only(repo, &before, &after)
            .await
            .expect("the names read"),
        NameOnly {
            paths: vec!["ok.rs".to_owned()],
            unreadable: vec!["\u{fffd}\u{fffd}.rs".to_owned()],
            truncated: false,
        }
    );
}

/// MOD-9 D119: an empty range names nothing and is not an error.
#[tokio::test]
async fn name_only_of_an_empty_range_is_empty() {
    let Some(git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let head = repo_with_one_commit(dir.path());
    assert_eq!(
        git.name_only(dir.path(), &head, &head)
            .await
            .expect("the empty range reads"),
        NameOnly::default()
    );
}

/// MOD-9 D130: the byte capture hands back what it kept and whether it dropped anything.
#[test]
fn head_bytes_capture_reports_overflow() {
    let mut over = HeadBuffer::new(8);
    over.push(b"abcdefghij");
    assert_eq!(over.into_bytes(), (b"abcdefgh".to_vec(), true));

    let mut exact = HeadBuffer::new(8);
    exact.push(b"abcd");
    exact.push(b"efgh");
    assert_eq!(
        exact.into_bytes(),
        (b"abcdefgh".to_vec(), false),
        "exactly the cap is not an overflow"
    );
}

/// MOD-9 D130: the final NUL-split segment is always dropped — partial when the cap cut it,
/// empty when git finished its last entry — and never a second one.
#[test]
fn name_only_drops_a_partial_last_entry_when_capped() {
    let names = |paths: &[&str], truncated: bool| NameOnly {
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        unreadable: Vec::new(),
        truncated,
    };
    assert_eq!(
        parse_name_only(b"a.rs\0b.rs\0c.r", true),
        names(&["a.rs", "b.rs"], true),
        "the cut entry goes"
    );
    assert_eq!(
        parse_name_only(b"a.rs\0b.rs\0", true),
        names(&["a.rs", "b.rs"], true),
        "cut exactly on a NUL: both entries are whole"
    );
    assert_eq!(
        parse_name_only(b"a.rs\0b.rs\0", false),
        names(&["a.rs", "b.rs"], false)
    );
    assert_eq!(parse_name_only(b"", false), NameOnly::default());
    assert_eq!(
        parse_name_only(b"a.rs\0\xffb.rs\0", false),
        NameOnly {
            paths: vec!["a.rs".to_owned()],
            unreadable: vec!["\u{fffd}b.rs".to_owned()],
            truncated: false,
        },
        "a non-UTF-8 name is kept apart, lossily decoded"
    );
}

/// MOD-166 D8: a patch under the cap is kept whole, one over it is cut at a character
/// boundary and flagged, and a capture that overflowed already is flagged too.
#[test]
fn cut_patch_keeps_to_the_cap_at_a_character_boundary() {
    assert_eq!(cut_patch(b"+one\n", false), ("+one\n".to_owned(), false));
    assert_eq!(cut_patch(b"+one\n", true), ("+one\n".to_owned(), true));
    let mut bytes = vec![b'a'; super::super::PIN_VIEW_DIFF_MAX - 1];
    bytes.extend("é tail".as_bytes());
    let (text, cut) = cut_patch(&bytes, true);
    assert!(cut);
    assert_eq!(
        text.len(),
        super::super::PIN_VIEW_DIFF_MAX - 1,
        "the split `é` is dropped"
    );
    assert!(!text.contains('\u{fffd}'));
}

/// A-3's read: whether an object database holds a commit, with no subprocess.
#[test]
fn has_commit_answers_for_this_odb_only() {
    let first = tempfile::tempdir().expect("a temporary directory");
    let second = tempfile::tempdir().expect("a temporary directory");
    let base = repo_with_one_commit(first.path());
    let tip = commit_file(first.path(), "g", "second\n", "two");
    repo_with_one_commit(second.path());
    assert!(super::super::has_commit(first.path(), &tip).expect("the read succeeds"));
    assert!(super::super::has_commit(first.path(), &base).expect("the read succeeds"));
    assert!(!super::super::has_commit(second.path(), &tip).expect("the read succeeds"));
    assert!(super::super::has_commit(first.path(), "not-hex").is_err());
}

/// Plan D147: only a message's first line is its subject, ASCII-trimmed, so a body a
/// commit-msg hook or a `merge.log` shortlog appends never hides D25's message.
#[test]
fn subject_is_the_trimmed_first_line() {
    assert_eq!(
        super::super::subject(b"htui: reconcile X\n\nChange-Id: I1\n"),
        b"htui: reconcile X",
        "a body after the subject is not the subject"
    );
    assert_eq!(
        super::super::subject(b"  htui: reconcile X\r\n"),
        b"htui: reconcile X",
        "the subject's surrounding whitespace and CR are trimmed"
    );
}
