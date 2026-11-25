//! MOD-44 M2 T6: [`ChannelSnapshots`], a private copy on this box of a target's committed tree,
//! over the test-only [`StandInChannel`] and real `git` (plan P29b).
//!
//! Every case opens with [`skip_without_git`] and passes on a box without one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};

use htui_agent::target_channel::{
    Canned, ChannelFuture, ExecOutput, ExecSpec, STAND_IN_MARKER, StandInChannel, TargetChannel,
};
use htui_core::model::{RepoId, RunId, Target, TargetBinding, TargetId, TargetKind};
use htui_orch::isolate::git::SCRUBBED_ENV;
use htui_orch::skip_without_git;
use htui_orch::target::isolate::not_under_root;
use htui_orch::target::ops::{ChannelTargets, PlaceRepo, TargetOps, TreeSnapshots, target_dir};
use htui_orch::target::snapshot::{
    ChannelSnapshots, KEPT_SNAPSHOTS, SNAPSHOT_CAP, snapshot_failed, snapshots_dir,
};

/// A channel that records every argv it runs, then hands the spec to the stand-in.
#[derive(Debug)]
struct Recording {
    inner: StandInChannel,
    argvs: Mutex<Vec<Vec<String>>>,
}

impl Recording {
    fn new(inner: StandInChannel) -> Arc<Self> {
        Arc::new(Self {
            inner,
            argvs: Mutex::default(),
        })
    }

    /// How many `git archive` execs ran.
    fn archives(&self) -> usize {
        self.argvs
            .lock()
            .expect("no panic holds the lock")
            .iter()
            .filter(|argv| argv.iter().any(|arg| arg == "archive"))
            .count()
    }

    fn argvs(&self) -> Vec<Vec<String>> {
        self.argvs.lock().expect("no panic holds the lock").clone()
    }
}

impl TargetChannel for Recording {
    fn describe(&self) -> String {
        self.inner.describe()
    }

    fn exec<'a>(&'a self, spec: &'a ExecSpec) -> ChannelFuture<'a, ExecOutput> {
        self.argvs
            .lock()
            .expect("no panic holds the lock")
            .push(spec.argv.clone());
        self.inner.exec(spec)
    }
}

/// One test's directories: the stand-in's home with a committed clone in it, this box's scratch,
/// and an empty home the oracle `git` runs under.
struct World {
    _root: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    scratch: PathBuf,
    oracle_home: PathBuf,
    run: RunId,
    repo: RepoId,
}

fn world() -> World {
    let root = tempfile::tempdir().expect("a temporary directory");
    let base = std::fs::canonicalize(root.path()).expect("the directory exists");
    let home = base.join("target-home");
    let scratch = base.join("scratch");
    let oracle_home = base.join("oracle-home");
    for dir in [&home, &scratch, &oracle_home] {
        std::fs::create_dir_all(dir).expect("a directory");
    }
    let (run, repo) = (RunId::new(), RepoId::new());
    let world = World {
        _root: root,
        base,
        home,
        scratch,
        oracle_home,
        run,
        repo,
    };
    let clone = world.clone_dir();
    std::fs::create_dir_all(&clone).expect("the clone's directory");
    world.git(&clone, &["init", "--quiet"]);
    world
}

impl World {
    fn clone_dir(&self) -> PathBuf {
        self.home.join(target_dir(self.run, self.repo))
    }

    /// The clone's target-absolute path, as a step tree's row records it.
    fn clone_arg(&self) -> String {
        self.clone_dir().to_str().expect("utf-8").to_owned()
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.oracle_git(dir, args);
        assert!(out.status.success(), "git {args:?} in {dir:?}: {out:?}");
        String::from_utf8(out.stdout)
            .expect("utf-8")
            .trim()
            .to_owned()
    }

    fn oracle_git(&self, dir: &Path, args: &[&str]) -> Output {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(dir).args(args);
        for key in SCRUBBED_ENV {
            command.env_remove(key);
        }
        command
            .env_remove(STAND_IN_MARKER)
            .env("HOME", &self.oracle_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("git runs")
    }

    /// Writes `files` in the clone and commits them; the new `HEAD`.
    fn commit(&self, files: &[(&str, &str)], message: &str) -> String {
        let dir = self.clone_dir();
        for (path, body) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("a directory");
            std::fs::write(&file, body).expect("the file is written");
            self.git(&dir, &["add", "--", path]);
        }
        self.git(
            &dir,
            &[
                "-c",
                "user.name=Agent",
                "-c",
                "user.email=agent@localhost",
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                message,
            ],
        );
        self.git(&dir, &["rev-parse", "HEAD"])
    }

    fn channel(&self) -> Arc<Recording> {
        Recording::new(StandInChannel::new(&self.home))
    }

    fn snapshots(&self, channel: &Arc<Recording>) -> ChannelSnapshots {
        ChannelSnapshots::new(
            Arc::clone(channel) as Arc<dyn TargetChannel>,
            self.run,
            self.home.clone(),
            &self.scratch,
        )
    }

    /// Every entry under the run's snapshots directory, relative to it.
    fn run_entries(&self) -> Vec<String> {
        let dir = snapshots_dir(&self.scratch, self.run);
        let Ok(read) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = read
            .map(|entry| {
                entry
                    .expect("a directory entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }
}

fn binding() -> TargetBinding {
    TargetBinding {
        target: Target {
            id: TargetId::new(),
            name: "stand-in".to_owned(),
            kind: TargetKind::Docker,
            locator: serde_json::json!({}),
            box_id: None,
            probed_at: None,
            probed_by: None,
            probe_error: None,
            image_digest: None,
            retired_at: None,
            created_at: chrono::DateTime::UNIX_EPOCH,
            updated_at: chrono::DateTime::UNIX_EPOCH,
        },
        bound: None,
        host: None,
    }
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::symlink_metadata(path)
        .expect("the entry exists")
        .permissions()
        .mode()
        & 0o7777
}

/// Every file and directory under `root`, relative and `/`-separated, sorted.
fn tree_of(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, into: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("a directory") {
            let path = entry.expect("an entry").path();
            let rel = path
                .strip_prefix(root)
                .expect("under the root")
                .to_string_lossy()
                .replace('\\', "/");
            let kind = std::fs::symlink_metadata(&path)
                .expect("metadata")
                .file_type();
            if kind.is_dir() {
                into.push(format!("{rel}/"));
                walk(root, &path, into);
            } else {
                into.push(rel);
            }
        }
    }
    let mut entries = Vec::new();
    walk(root, root, &mut entries);
    entries.sort();
    entries
}

/// P29b: the snapshot holds `HEAD`'s files and directories at `0600`/`0700`, under the commit's
/// key; uncommitted files and committed symlinks are absent, and no argv names the root.
#[tokio::test]
async fn target_snapshot_holds_head_files_with_private_modes_and_nothing_uncommitted() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let head = world.commit(
        &[("README.md", "hello\n"), ("src/lib.rs", "pub fn f() {}\n")],
        "one",
    );
    let clone = world.clone_dir();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let tool = clone.join("tool.sh");
        std::fs::write(&tool, "#!/bin/sh\n").expect("written");
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).expect("mode");
        std::os::unix::fs::symlink("/etc", clone.join("link")).expect("a symlink");
        world.git(&clone, &["add", "--", "tool.sh", "link"]);
    }
    let head = if cfg!(unix) {
        world.commit(&[], "two")
    } else {
        head
    };
    std::fs::write(clone.join("loose.txt"), "not committed\n").expect("written");
    std::fs::write(clone.join("README.md"), "edited, not committed\n").expect("written");

    let channel = world.channel();
    let snapshots = world.snapshots(&channel);
    let path = snapshots
        .snapshot(&world.clone_arg())
        .await
        .expect("a snapshot");

    assert_eq!(
        path.path(),
        snapshots_dir(&world.scratch, world.run).join(&head)
    );
    assert!(path.starts_with(&world.scratch), "the copy is on this box");
    let mut expected = vec!["README.md", "src/", "src/lib.rs"];
    if cfg!(unix) {
        expected.push("tool.sh");
    }
    expected.sort_unstable();
    assert_eq!(tree_of(&path), expected, "links and loose files are absent");
    assert_eq!(
        std::fs::read_to_string(path.join("README.md")).expect("read"),
        "hello\n",
        "the committed content, not the edit"
    );
    #[cfg(unix)]
    {
        assert_eq!(mode_of(&path), 0o700);
        assert_eq!(mode_of(&path.join("src")), 0o700);
        assert_eq!(mode_of(&path.join("src/lib.rs")), 0o600);
        assert_eq!(mode_of(&path.join("tool.sh")), 0o600, "no executable bit");
        assert_eq!(mode_of(&snapshots_dir(&world.scratch, world.run)), 0o700);
    }
    let root = world.home.to_str().expect("utf-8");
    assert!(
        channel
            .argvs()
            .iter()
            .flatten()
            .all(|arg| !arg.contains(root)),
        "every argv is relative to the run root: {:?}",
        channel.argvs()
    );
    assert_eq!(world.run_entries(), vec![head], "no scratch is left");
}

/// P29b: one archive per `(run, commit)`: a second call at the same commit reuses the copy.
#[tokio::test]
async fn target_snapshot_second_call_at_the_same_commit_makes_no_archive_exec() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    world.commit(&[("a.txt", "a\n")], "one");
    let channel = world.channel();
    let snapshots = world.snapshots(&channel);

    let first = snapshots.snapshot(&world.clone_arg()).await.expect("first");
    assert_eq!(channel.archives(), 1);
    let second = snapshots
        .snapshot(&world.clone_arg())
        .await
        .expect("second");
    assert_eq!(first.path(), second.path());
    assert_eq!(
        channel.archives(),
        1,
        "no second archive: {:?}",
        channel.argvs()
    );

    // Concurrent callers at one commit (a fan-out's candidates) make one archive between them.
    let fresh = ChannelSnapshots::new(
        Arc::clone(&channel) as Arc<dyn TargetChannel>,
        RunId::new(),
        world.home.clone(),
        &world.scratch,
    );
    let dir = world.clone_arg();
    let (a, b) = tokio::join!(fresh.snapshot(&dir), fresh.snapshot(&dir));
    assert_eq!(a.expect("a").path(), b.expect("b").path());
    assert_eq!(
        channel.archives(),
        2,
        "one more archive for the new run, not two"
    );
}

/// P29b: a moved `HEAD` is a new key and a new copy; the old one stays.
#[tokio::test]
async fn target_snapshot_moved_head_makes_a_new_snapshot() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let one = world.commit(&[("a.txt", "a\n")], "one");
    let channel = world.channel();
    let snapshots = world.snapshots(&channel);
    let first = snapshots.snapshot(&world.clone_arg()).await.expect("first");

    let two = world.commit(&[("b.txt", "b\n")], "two");
    let second = snapshots
        .snapshot(&world.clone_arg())
        .await
        .expect("second");

    assert_ne!(first.path(), second.path());
    assert_eq!(channel.archives(), 2);
    assert_eq!(tree_of(&first), vec!["a.txt"]);
    assert_eq!(tree_of(&second), vec!["a.txt", "b.txt"]);
    let mut keys = vec![one, two];
    keys.sort();
    assert_eq!(world.run_entries(), keys);
}

/// MOD-44 R1 O-M4: a run keeps its [`KEPT_SNAPSHOTS`] most recently used copies; a new copy
/// drops the least recently used past that, and a copy used again is kept.
#[tokio::test]
async fn target_snapshot_keeps_the_runs_most_recently_used_copies() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let channel = world.channel();
    let snapshots = world.snapshots(&channel);
    let first = world.commit(&[("f.txt", "0\n")], "0");
    let kept = snapshots.snapshot(&world.clone_arg()).await.expect("0");
    let mut commits = vec![first.clone()];
    for at in 1..=KEPT_SNAPSHOTS {
        commits.push(world.commit(&[("f.txt", &format!("{at}\n"))], &at.to_string()));
        snapshots
            .snapshot(&world.clone_arg())
            .await
            .expect("a snapshot");
        // The first copy is used again before each new one but the last, so it stays the most
        // recently used but one until then.
        if at < KEPT_SNAPSHOTS {
            world.git(&world.clone_dir(), &["checkout", "--quiet", &first]);
            let again = snapshots.snapshot(&world.clone_arg()).await.expect("again");
            assert_eq!(again.path(), kept.path(), "a kept copy is answered");
            world.git(&world.clone_dir(), &["checkout", "--quiet", "-"]);
        }
    }
    assert_eq!(
        channel.archives(),
        KEPT_SNAPSHOTS + 1,
        "the first copy was never made twice"
    );
    // Made last: the copy at commit 1 was the least recently used.
    let mut expect: Vec<String> = commits
        .iter()
        .enumerate()
        .filter(|(at, _)| *at != 1)
        .map(|(_, commit)| commit.clone())
        .collect();
    expect.sort();
    assert_eq!(world.run_entries(), expect);
    assert!(kept.is_dir(), "{}", kept.display());

    // A failed archive never evicts any of the run's kept copies.
    let big = world.commit(&[("big.txt", &"x".repeat(64 * 1024))], "big");
    let capped = world.snapshots(&channel).with_cap(4096);
    let err = capped
        .snapshot(&world.clone_arg())
        .await
        .expect_err("over the cap");
    assert!(err.contains("wrote more than 4096 bytes"), "{err}");
    assert_eq!(world.run_entries(), expect, "failure drops no kept copy");
    assert!(!snapshots_dir(&world.scratch, world.run).join(&big).exists());

    // Concurrent calls across more distinct commits than KEPT_SNAPSHOTS keep every returned
    // handle valid while held, then drop older copies beyond KEPT_SNAPSHOTS once readers drop.
    let wt_root = world
        .home
        .join("htui-runs")
        .join(world.run.to_string())
        .join("trees");
    std::fs::create_dir_all(&wt_root).expect("trees dir");
    let mut dirs = Vec::new();
    for (idx, commit) in commits.iter().enumerate() {
        let wt = wt_root.join(format!("t{idx}"));
        world.git(
            &world.clone_dir(),
            &[
                "worktree",
                "add",
                "--detach",
                wt.to_str().expect("utf-8"),
                commit,
            ],
        );
        dirs.push(wt.to_str().expect("utf-8").to_owned());
    }
    drop(kept);
    let concurrent = world.snapshots(&channel);
    let results: Vec<_> =
        futures::future::join_all(dirs.iter().map(|dir| concurrent.snapshot(dir)))
            .await
            .into_iter()
            .map(|res| res.expect("concurrent snapshot succeeded"))
            .collect();
    assert_eq!(world.run_entries().len(), KEPT_SNAPSHOTS + 1);
    for path in &results {
        assert!(
            path.is_dir(),
            "returned snapshot path {} must remain valid while held",
            path.display()
        );
        assert!(path.join("f.txt").is_file(), "{}", path.display());
    }
    drop(results);
    assert_eq!(world.run_entries().len(), KEPT_SNAPSHOTS);
}

/// MOD-44 R1 O-M4: an active [`TreeSnapshot`](htui_orch::target::ops::TreeSnapshot) hold (and
/// clones of it) keeps its copy on disk past [`KEPT_SNAPSHOTS`] newer snapshots until the last
/// handle drops, and re-using a pinned copy hits the cache without re-archiving.
#[tokio::test]
async fn target_snapshot_active_hold_defers_eviction_until_dropped() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let channel = world.channel();
    let snapshots = world.snapshots(&channel);
    let first = world.commit(&[("f.txt", "0\n")], "0");
    let hold_first = snapshots.snapshot(&world.clone_arg()).await.expect("0");
    let hold_first_clone = hold_first.clone();
    let first_path = hold_first.path().to_path_buf();

    let mut newer = Vec::new();
    for at in 1..=KEPT_SNAPSHOTS {
        newer.push(world.commit(&[("f.txt", &format!("{at}\n"))], &at.to_string()));
        let handle = snapshots
            .snapshot(&world.clone_arg())
            .await
            .expect("newer snapshot");
        assert!(handle.is_dir());
    }

    // `first` was pushed out of the KEPT_SNAPSHOTS LRU window, yet stays readable while held.
    assert!(hold_first.is_dir());
    assert_eq!(
        std::fs::read_to_string(hold_first.join("f.txt")).expect("read held"),
        "0\n"
    );
    let entries = world.run_entries();
    assert_eq!(entries.len(), KEPT_SNAPSHOTS + 1);
    assert!(entries.contains(&first), "{entries:?}");

    // Dropping one clone keeps the directory pinned by the remaining handle.
    drop(hold_first);
    assert!(first_path.is_dir());
    assert_eq!(world.run_entries().len(), KEPT_SNAPSHOTS + 1);

    // Dropping the last handle immediately removes the unkept directory.
    drop(hold_first_clone);
    assert!(!first_path.exists());
    let mut expect_newer = newer.clone();
    expect_newer.sort();
    assert_eq!(world.run_entries(), expect_newer);

    // Re-using an evicted-but-pinned commit hits the cache without another `git archive`, promotes
    // it back to MRU, and drops the next oldest idle commit (`newer[0]`).
    let archives_before = channel.archives();
    let pin_one = {
        world.git(&world.clone_dir(), &["checkout", "--quiet", &newer[0]]);
        let guard = snapshots.snapshot(&world.clone_arg()).await.expect("n0");
        world.git(&world.clone_dir(), &["checkout", "--quiet", "-"]);
        guard
    };
    assert_eq!(channel.archives(), archives_before);
    // Advance KEPT_SNAPSHOTS newer commits so `newer[0]` leaves the MRU window while `pin_one` is alive.
    let mut tail = Vec::new();
    for at in (KEPT_SNAPSHOTS + 1)..=(KEPT_SNAPSHOTS * 2) {
        tail.push(world.commit(&[("f.txt", &format!("{at}\n"))], &at.to_string()));
        snapshots
            .snapshot(&world.clone_arg())
            .await
            .expect("tail snapshot");
    }
    assert!(pin_one.is_dir(), "pinned commit stays on disk");
    let archives_before_reuse = channel.archives();
    let reused = {
        world.git(&world.clone_dir(), &["checkout", "--quiet", &newer[0]]);
        let guard = snapshots
            .snapshot(&world.clone_arg())
            .await
            .expect("reused n0");
        world.git(&world.clone_dir(), &["checkout", "--quiet", "-"]);
        guard
    };
    assert_eq!(
        channel.archives(),
        archives_before_reuse,
        "pinned copy is reused with no extra archive"
    );
    assert_eq!(reused.path(), pin_one.path());
    drop(pin_one);
    assert!(reused.is_dir(), "second handle still keeps it alive");
    drop(reused);
    // Now `newer[0]` is back in the KEPT_SNAPSHOTS MRU set alongside the last 3 tail commits.
    let mut expect_after_reuse = vec![
        newer[0].clone(),
        tail[1].clone(),
        tail[2].clone(),
        tail[3].clone(),
    ];
    expect_after_reuse.sort();
    assert_eq!(world.run_entries(), expect_after_reuse);
}

/// MOD-44 R1 O-M4: concurrent readers across more commits than [`KEPT_SNAPSHOTS`] never observe
/// a deleted directory while holding a [`TreeSnapshot`](htui_orch::target::ops::TreeSnapshot),
/// and once all tasks finish only [`KEPT_SNAPSHOTS`] directories remain.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn target_snapshot_concurrent_readers_and_eviction_preserve_held_trees() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let channel = world.channel();
    let snapshots = Arc::new(world.snapshots(&channel));
    let wt_root = world
        .home
        .join("htui-runs")
        .join(world.run.to_string())
        .join("concurrent-trees");
    std::fs::create_dir_all(&wt_root).expect("trees dir");

    let count = KEPT_SNAPSHOTS + 2;
    let mut dirs = Vec::new();
    for idx in 0..count {
        let commit = world.commit(&[("f.txt", &format!("{idx}\n"))], &format!("c{idx}"));
        let wt = wt_root.join(format!("w{idx}"));
        world.git(
            &world.clone_dir(),
            &[
                "worktree",
                "add",
                "--detach",
                wt.to_str().expect("utf-8"),
                &commit,
            ],
        );
        dirs.push((wt.to_str().expect("utf-8").to_owned(), format!("{idx}\n")));
    }

    let mut tasks = Vec::new();
    for worker in 0..18usize {
        let snapshots = Arc::clone(&snapshots);
        let dirs = dirs.clone();
        tasks.push(tokio::spawn(async move {
            for round in 0..3usize {
                let (dir, expected_body) = &dirs[(worker + round) % dirs.len()];
                let handle = snapshots.snapshot(dir).await.expect("snapshot succeeds");
                assert!(handle.is_dir(), "{} vanished", handle.display());
                tokio::task::yield_now().await;
                let body = std::fs::read_to_string(handle.join("f.txt")).expect("read while held");
                assert_eq!(&body, expected_body);
                drop(handle);
            }
        }));
    }
    for task in tasks {
        task.await.expect("worker task joined");
    }
    assert_eq!(world.run_entries().len(), KEPT_SNAPSHOTS);
}

/// A path outside the run root names nothing on the target.
#[tokio::test]
async fn target_snapshot_outside_the_root_is_not_under_root() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let channel = world.channel();
    let snapshots = world.snapshots(&channel);
    let outside = world.base.join("elsewhere");
    let err = snapshots
        .snapshot(outside.to_str().expect("utf-8"))
        .await
        .expect_err("refused");
    assert_eq!(err, not_under_root(&outside));
    assert!(channel.argvs().is_empty(), "nothing ran");
}

/// A clone with no commit has no tree to copy.
#[tokio::test]
async fn target_snapshot_of_a_clone_with_no_commit_is_snapshot_failed() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let channel = world.channel();
    let snapshots = world.snapshots(&channel);
    let err = snapshots
        .snapshot(&world.clone_arg())
        .await
        .expect_err("no HEAD");
    assert!(
        err.starts_with(&snapshot_failed(&world.clone_arg(), "")),
        "{err}"
    );
    assert!(world.run_entries().is_empty());
}

const FAKE_HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// One tar entry: its raw name, kind, body and link target.
struct Entry<'a> {
    name: &'a [u8],
    kind: tar::EntryType,
    body: &'a [u8],
    link: &'a [u8],
}

fn file<'a>(name: &'a str, body: &'a str) -> Entry<'a> {
    Entry {
        name: name.as_bytes(),
        kind: tar::EntryType::Regular,
        body: body.as_bytes(),
        link: b"",
    }
}

/// A tar of `entries`, names written raw so the builder's own path checks cannot sanitise them.
fn tar_of(entries: &[Entry<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for entry in entries {
        let mut header = tar::Header::new_old();
        {
            let old = header.as_old_mut();
            old.name[..entry.name.len()].copy_from_slice(entry.name);
            old.linkname[..entry.link.len()].copy_from_slice(entry.link);
        }
        header.set_entry_type(entry.kind);
        header.set_size(entry.body.len() as u64);
        header.set_mode(0o777);
        header.set_cksum();
        builder.append(&header, entry.body).expect("appended");
    }
    builder.into_inner().expect("the tar")
}

/// A channel whose `rev-parse` answers [`FAKE_HEAD`] and whose `archive` answers `tar`.
fn hostile(world: &World, tar: Vec<u8>) -> Arc<Recording> {
    Recording::new(
        StandInChannel::new(&world.home).canned(move |argv: &[String]| {
            if argv.iter().any(|arg| arg == "rev-parse") {
                Some(Canned {
                    stdout: format!("{FAKE_HEAD}\n").into_bytes(),
                    code: 0,
                })
            } else if argv.iter().any(|arg| arg == "archive") {
                Some(Canned {
                    stdout: tar.clone(),
                    code: 0,
                })
            } else {
                None
            }
        }),
    )
}

/// P29b: a `..` component refuses the whole archive; nothing is written anywhere.
#[tokio::test]
async fn target_snapshot_hostile_archive_with_a_dotdot_is_refused() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let tar = tar_of(&[
        file("ok.txt", "fine\n"),
        file("../escaped.txt", "out\n"),
        file("sub/../../../escaped2.txt", "out\n"),
    ]);
    let channel = hostile(&world, tar);
    let err = world
        .snapshots(&channel)
        .snapshot(&world.clone_arg())
        .await
        .expect_err("refused");
    assert!(
        err.starts_with(&snapshot_failed(&world.clone_arg(), "")),
        "{err}"
    );
    assert!(err.contains("climbs out"), "{err}");
    assert!(
        world.run_entries().is_empty(),
        "no partial snapshot is left"
    );
    assert!(
        !snapshots_dir(&world.scratch, world.run)
            .with_file_name("escaped.txt")
            .exists()
    );
    assert!(!world.scratch.join("escaped2.txt").exists());
    assert!(!world.base.join("escaped2.txt").exists());
}

/// P29b: an absolute path refuses the whole archive; nothing is written there.
#[tokio::test]
async fn target_snapshot_hostile_archive_with_an_absolute_path_is_refused() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let victim = world.base.join("victim.txt");
    let name = victim.to_str().expect("utf-8").to_owned();
    let tar = tar_of(&[file("ok.txt", "fine\n"), file(&name, "out\n")]);
    let channel = hostile(&world, tar);
    let err = world
        .snapshots(&channel)
        .snapshot(&world.clone_arg())
        .await
        .expect_err("refused");
    assert!(err.contains("absolute path"), "{err}");
    assert!(!victim.exists());
    assert!(
        world.run_entries().is_empty(),
        "no partial snapshot is left"
    );
}

/// P29b: a symlink, a hard link and a device are skipped, and a file "under" the skipped link
/// lands in a real directory inside the snapshot, never through the link.
#[tokio::test]
async fn target_snapshot_hostile_archive_links_and_devices_are_skipped() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    let outside = world.base.join("outside");
    std::fs::create_dir_all(&outside).expect("a directory");
    let outside_name = outside.to_str().expect("utf-8").to_owned();
    let tar = tar_of(&[
        Entry {
            name: b"link",
            kind: tar::EntryType::Symlink,
            body: b"",
            link: outside_name.as_bytes(),
        },
        file("link/planted.txt", "through the link?\n"),
        Entry {
            name: b"hard",
            kind: tar::EntryType::Link,
            body: b"",
            link: b"/etc/passwd",
        },
        Entry {
            name: b"dev",
            kind: tar::EntryType::Char,
            body: b"",
            link: b"",
        },
        file("ok.txt", "fine\n"),
    ]);
    let channel = hostile(&world, tar);
    let path = world
        .snapshots(&channel)
        .snapshot(&world.clone_arg())
        .await
        .expect("links are skipped, not refused");

    assert_eq!(
        path.path(),
        snapshots_dir(&world.scratch, world.run).join(FAKE_HEAD)
    );
    assert_eq!(tree_of(&path), vec!["link/", "link/planted.txt", "ok.txt"]);
    assert!(
        std::fs::symlink_metadata(path.join("link"))
            .expect("exists")
            .is_dir(),
        "a real directory, not the link"
    );
    assert!(
        std::fs::read_dir(&outside)
            .expect("readable")
            .next()
            .is_none(),
        "nothing was written through the link"
    );
}

/// P29b: an archive past the cap is `snapshot_failed`, and no partial directory or file is left.
#[tokio::test]
async fn target_snapshot_past_the_cap_is_snapshot_failed_and_leaves_nothing() {
    let Some(_cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    world.commit(&[("big.txt", &"x".repeat(64 * 1024))], "big");
    let channel = world.channel();
    let snapshots = world.snapshots(&channel).with_cap(4096);
    let err = snapshots
        .snapshot(&world.clone_arg())
        .await
        .expect_err("over the cap");
    assert_eq!(
        err,
        snapshot_failed(
            &world.clone_arg(),
            "git archive wrote more than 4096 bytes; it was killed and its output removed"
        )
    );
    assert!(world.run_entries().is_empty(), "{:?}", world.run_entries());
    const { assert!(SNAPSHOT_CAP == 256 * 1024 * 1024) };
}

/// P29b: a channel place's snapshots are [`ChannelSnapshots`] over the run's channel, and
/// `release` removes `<scratch>/snapshots/<run>` and leaves other runs' copies.
#[tokio::test]
async fn target_snapshot_release_removes_the_runs_snapshots() {
    let Some(cli) = skip_without_git!() else {
        return;
    };
    let world = world();
    world.commit(&[("a.txt", "a\n")], "one");
    let other_run = RunId::new();
    let other = snapshots_dir(&world.scratch, other_run).join(FAKE_HEAD);
    std::fs::create_dir_all(&other).expect("another run's snapshot");

    let home = world.home.clone();
    let targets = ChannelTargets::new(
        Box::new(move |_, _| Ok(Arc::new(StandInChannel::new(&home)) as Arc<dyn TargetChannel>)),
        cli.clone(),
        BTreeMap::new(),
        world.scratch.clone(),
        {
            let home = world.home.clone();
            move |_| home.clone()
        },
    );
    let repos = [PlaceRepo {
        repo: world.repo,
        name: "core".to_owned(),
        clone: target_dir(world.run, world.repo),
    }];
    let place = targets
        .place(&binding(), world.run, &repos)
        .await
        .expect("a place")
        .expect("on the target");
    let path = place
        .snapshots
        .snapshot(&world.clone_arg())
        .await
        .expect("a snapshot");
    assert!(path.starts_with(snapshots_dir(&world.scratch, world.run)));
    assert!(path.join("a.txt").is_file());

    targets.release(world.run).await.expect("released");
    assert!(
        !snapshots_dir(&world.scratch, world.run).exists(),
        "the run's snapshots are gone"
    );
    assert!(other.is_dir(), "another run's stay");
    targets
        .release(world.run)
        .await
        .expect("an absent snapshot directory is Ok");
}
