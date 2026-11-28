//! The `testkit` module of `git`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::{Cli, IsolateError, SKIP_GIT, too_old};

/// The `git` this box can run, or the sentence a test should print and pass on.
///
/// Decided once per process, through the very probe `GixIsolator::new` runs, so a test can
/// never pass on a box where production would refuse (plan D40). A `git` below the floor
/// yields `skipped: git <version> is older than 2.33.0`.
pub fn usable_git() -> Result<Cli, String> {
    static DECIDED: OnceLock<Result<Cli, String>> = OnceLock::new();
    DECIDED
        .get_or_init(|| {
            Cli::locate().map_err(|err| match err {
                // The floor sentence is the refusal's own, with the skip prefix in front of
                // it, so the two never drift apart.
                IsolateError::Refused(reason) if reason == too_old(super::MIN_GIT) => {
                    format!("skipped: {reason}")
                }
                IsolateError::Refused(reason) if reason.starts_with("git ") => {
                    format!("skipped: {reason}")
                }
                _ => SKIP_GIT.to_owned(),
            })
        })
        .clone()
}

/// `let Some(git) = skip_without_git!() else { return };` — prints the skip sentence and
/// yields `None` on a box without a usable `git`.
#[macro_export]
macro_rules! skip_without_git {
    () => {
        match $crate::isolate::git::testkit::usable_git() {
            Ok(git) => Some(git),
            Err(reason) => {
                println!("{reason}");
                None
            }
        }
    };
}

/// One `worktree` block of `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PorcelainWorktree {
    /// The `worktree` line's path.
    pub path: PathBuf,
    /// The `HEAD` line's hash, absent for a bare entry.
    pub head: Option<String>,
    /// The `branch` line's full reference name, absent when the tree is detached.
    pub branch: Option<String>,
    /// The `locked` line's reason, absent when the tree is not locked.
    pub locked: Option<String>,
}

/// `git worktree list --porcelain` in `repo`, parsed.
///
/// Criteria 11 and 13's oracle. It is not a nicety: it runs the *same* binary that wrote the
/// administrative entry, so it answers for what `git` believes rather than for what `gix`
/// reconstructs.
///
/// # Panics
/// When the verb cannot run or exits non-zero.
pub async fn worktree_list(git: &Cli, repo: &Path) -> Vec<PorcelainWorktree> {
    use std::ffi::OsStr;

    let exited = git
        .run(
            "worktree list",
            repo,
            &[
                OsStr::new("worktree"),
                OsStr::new("list"),
                OsStr::new("--porcelain"),
            ],
            &[],
        )
        .await
        .expect("git worktree list runs");
    assert!(exited.ok(), "git worktree list failed: {}", exited.stderr);

    let mut entries: Vec<PorcelainWorktree> = Vec::new();
    for line in exited.stdout.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        match key {
            "worktree" => entries.push(PorcelainWorktree {
                path: PathBuf::from(value),
                head: None,
                branch: None,
                locked: None,
            }),
            "HEAD" | "branch" | "locked" => {
                let Some(entry) = entries.last_mut() else {
                    continue;
                };
                let value = (!value.is_empty()).then(|| value.to_owned());
                match key {
                    "HEAD" => entry.head = value,
                    "branch" => entry.branch = value,
                    _ => entry.locked = value,
                }
            }
            _ => {}
        }
    }
    entries
}

/// The signature every test commit carries; a fixed timestamp keeps the hashes of a fixture
/// stable across runs.
fn who() -> gix::actor::SignatureRef<'static> {
    gix::actor::SignatureRef {
        name: gix::bstr::BStr::new(b"htui test"),
        email: gix::bstr::BStr::new(b"test@localhost"),
        time: "1600000000 +0000",
    }
}

/// `gix::init`, then `HEAD` pointed at `main`: a repository whose `HEAD` is unborn and names
/// `main` whatever the developer's `init.defaultBranch` says, which `gix::init` reads from
/// the global git config. Every fixture repository and the store rows beside them say `main`.
///
/// # Panics
/// When the directory cannot be initialised.
pub fn empty_repo(dir: &Path) {
    let repository = gix::init(dir).expect("the repository is initialised");
    std::fs::write(repository.git_dir().join("HEAD"), "ref: refs/heads/main\n")
        .expect("the unborn HEAD names main");
}

/// A repository with one file `f` and one commit; returns the commit's hash.
///
/// # Panics
/// When the repository cannot be created or committed to.
pub fn repo_with_one_commit(dir: &Path) -> String {
    empty_repo(dir);
    commit_file(dir, "f", "first\n", "one")
}

/// Writes `name`, commits it on whatever `HEAD` names, and leaves the index matching the new
/// commit so [`super::is_dirty`] reads `false` afterwards.
///
/// # Panics
/// When any step of the commit fails.
pub fn commit_file(repo: &Path, name: &str, body: &str, message: &str) -> String {
    let repository = gix::open(repo).expect("the repository opens");
    let blob = repository
        .write_blob(body.as_bytes())
        .expect("the blob is written")
        .detach();

    let (parents, mut entries) = match repository.head_commit() {
        Ok(commit) => {
            let tree = commit.tree().expect("the parent commit has a tree");
            let entries = tree
                .iter()
                .map(|entry| {
                    let entry = entry.expect("the parent tree decodes");
                    gix::objs::tree::Entry {
                        mode: entry.mode(),
                        filename: entry.filename().to_owned(),
                        oid: entry.oid().to_owned(),
                    }
                })
                .collect::<Vec<_>>();
            (vec![commit.id], entries)
        }
        Err(_) => (Vec::new(), Vec::new()),
    };
    entries.retain(|entry| entry.filename != name);
    entries.push(gix::objs::tree::Entry {
        mode: gix::objs::tree::EntryKind::Blob.into(),
        filename: name.into(),
        oid: blob,
    });
    entries.sort();

    let tree = repository
        .write_object(gix::objs::Tree { entries })
        .expect("the tree is written")
        .detach();
    let commit = repository
        .commit_as(who(), who(), "HEAD", message, tree, parents)
        .expect("the commit is written")
        .detach();

    std::fs::write(repo.join(name), body).expect("the working-tree file is written");
    repository
        .index_from_tree(&tree)
        .expect("an index is built from the new tree")
        .write(gix::index::write::Options::default())
        .expect("the index is written");
    commit.to_hex().to_string()
}

/// Removes `name` from the tree of `HEAD`'s commit, commits that on whatever `HEAD` names,
/// deletes the working-tree file and leaves the index matching the new commit.
///
/// # Panics
/// When `HEAD` has no commit, or any step of the commit fails.
pub fn commit_removal(repo: &Path, name: &str, message: &str) -> String {
    let repository = gix::open(repo).expect("the repository opens");
    let parent = repository.head_commit().expect("HEAD has a commit");
    let entries = parent
        .tree()
        .expect("the parent commit has a tree")
        .iter()
        .map(|entry| {
            let entry = entry.expect("the parent tree decodes");
            gix::objs::tree::Entry {
                mode: entry.mode(),
                filename: entry.filename().to_owned(),
                oid: entry.oid().to_owned(),
            }
        })
        .filter(|entry| entry.filename != name)
        .collect::<Vec<_>>();

    let tree = repository
        .write_object(gix::objs::Tree { entries })
        .expect("the tree is written")
        .detach();
    let commit = repository
        .commit_as(who(), who(), "HEAD", message, tree, vec![parent.id])
        .expect("the commit is written")
        .detach();

    std::fs::remove_file(repo.join(name)).expect("the working-tree file is deleted");
    repository
        .index_from_tree(&tree)
        .expect("an index is built from the new tree")
        .write(gix::index::write::Options::default())
        .expect("the index is written");
    commit.to_hex().to_string()
}

/// Whether `repo`'s object database holds `hex`.
///
/// # Panics
/// When the repository cannot be opened or `hex` is not a hash.
#[must_use]
pub fn has_object(repo: &Path, hex: &str) -> bool {
    let repository = gix::open(repo).expect("the repository opens");
    let id = gix::ObjectId::from_hex(hex.as_bytes()).expect("a hex object id");
    repository.has_object(id)
}
