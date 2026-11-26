//! MOD-145 T5: a plain folder under the production isolator (P7, P8, P13, P14, P15).
//!
//! A folder is never a git repository: under `worktree` and `copy` it is copied whole (minus the
//! project's excludes and its own top-level `.git`) with a manifest of what it held, under `local`
//! it is worked in place, and `shared_serialized` refuses it. Its changes go back to the source
//! through [`Isolator::sync_folders`], which refuses every write when the person changed one of the
//! same paths meanwhile. Nothing here needs the `git` binary unless a git repo is in the scope, so
//! the folder-only cases run on an isolator built without one: that is what proves no `git` child
//! is ever spawned for a folder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use htui_core::model::{
    BoxId, FOLDER_LOCAL_BASE, Isolation, RepoId, RunId, RunStepTree, StepId, Vcs, folder_copy_base,
    folder_needs_git, is_folder_base,
};
use htui_core::prompt::digest::sha256_hex_bytes;
use htui_orch::isolate::git::Cli;
use htui_orch::isolate::git::not_on_path;
use htui_orch::isolate::git::testkit::{commit_file, repo_with_one_commit};
use htui_orch::isolate::real::{folder_conflict, folder_manifest_changed, folder_manifest_missing};
use htui_orch::isolate::{
    FolderSync, GixIsolator, Isolator as _, IsolatorConfig, Prepared, RepoCheckout, ResetReport,
};
use htui_orch::skip_without_git;

/// A plain folder at `<dir>/<name>` holding `files` (`(relative path, body)`).
fn folder(dir: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = dir.join(name);
    std::fs::create_dir_all(&root).expect("the folder is made");
    for (path, body) in files {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().expect("a parent")).expect("the parent is made");
        std::fs::write(full, body).expect("the file is written");
    }
    root
}

/// A git repository at `<dir>/<name>` with one commit (`gix` only: no `git` binary needed).
fn git_repo(dir: &Path, name: &str) -> (PathBuf, String) {
    let path = dir.join(name);
    std::fs::create_dir_all(&path).expect("the repository directory is made");
    let head = repo_with_one_commit(&path);
    (path, head)
}

fn checkout(path: &Path, name: &str, vcs: Vcs, is_primary: bool) -> RepoCheckout {
    RepoCheckout {
        name: name.to_owned(),
        local_path: path.to_path_buf(),
        is_primary,
        vcs,
    }
}

/// An isolator over `repos` with its scratch root at `<dir>/trees`; `git` `None` builds it as
/// on a box with no usable `git`, so any `git` child it tried to spawn would refuse.
fn isolator(dir: &Path, repos: &[(RepoId, RepoCheckout)], git: Option<Cli>) -> GixIsolator {
    isolator_excluding(dir, repos, git, &[])
}

/// [`isolator`] whose project names `copy_exclude`.
fn isolator_excluding(
    dir: &Path,
    repos: &[(RepoId, RepoCheckout)],
    git: Option<Cli>,
    copy_exclude: &[&str],
) -> GixIsolator {
    GixIsolator::with_git(
        IsolatorConfig {
            repos: repos.iter().cloned().collect::<BTreeMap<_, _>>(),
            scratch_root: dir.join("trees"),
            copy_exclude: copy_exclude
                .iter()
                .map(|entry| (*entry).to_owned())
                .collect(),
            copy_max_total_bytes: 1 << 30,
            box_id: BoxId::new(),
        },
        git.ok_or_else(not_on_path),
    )
    .expect("the config validates")
}

fn rows(prepared: &Prepared) -> Vec<RunStepTree> {
    let mut rows: Vec<RunStepTree> = prepared
        .trees
        .iter()
        .map(|tree| tree.tree.clone())
        .collect();
    rows.sort_by_key(|row| row.repo_id);
    rows
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// Every file under `root` with its bytes, `.git` included: a byte-for-byte picture.
fn picture(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut seen = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("the directory reads") {
            let path = entry.expect("the entry reads").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .expect("under the root")
                    .to_string_lossy()
                    .into_owned();
                seen.insert(rel, std::fs::read(&path).expect("the file reads"));
            }
        }
    }
    seen
}

fn manifest_path(dir: &Path, run: RunId, step: StepId, name: &str) -> PathBuf {
    dir.join("trees")
        .join(run.to_string())
        .join("manifests")
        .join(step.to_string())
        .join(format!("{name}.json"))
}

/// P8: a folder-only scope under `worktree` is one `copy` row under the session directory, its
/// base the digest of a manifest kept outside the session's `cwd`, and no `git` anywhere. A
/// second `prepare` (D38) reuses the copy and answers the same base.
#[tokio::test]
async fn a_folder_under_worktree_is_copied_with_a_manifest_outside_the_session() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let notes = folder(
        dir.path(),
        "notes",
        &[
            ("a.md", "alpha\n"),
            ("sub/b.md", "beta\n"),
            ("target/big.bin", "build output\n"),
        ],
    );
    let id = RepoId::new();
    let isolator = isolator_excluding(
        dir.path(),
        &[(id, checkout(&notes, "notes", Vcs::Folder, true))],
        None,
        &["target/"],
    );
    let (run, step) = (RunId::new(), StepId::new());

    let prepared = isolator
        .prepare(run, step, &[id], Isolation::Worktree, None)
        .await
        .expect("a folder copies with no git at all");
    assert_eq!(prepared.trees.len(), 1);
    assert!(prepared.extra_dirs.is_empty());
    let tree = &prepared.trees[0];
    assert_eq!(tree.vcs, Vcs::Folder);
    assert_eq!(tree.tree.mode, Isolation::Copy, "a folder has no worktrees");
    assert!(!tree.tree.dirty);
    assert_eq!(tree.before_hash, tree.tree.base_ref);
    let copy = PathBuf::from(&tree.tree.path);
    assert_eq!(copy, prepared.cwd.join("notes"));
    assert_eq!(read(&copy.join("a.md")), "alpha\n");
    assert_eq!(read(&copy.join("sub/b.md")), "beta\n");
    assert!(
        !copy.join("target").exists(),
        "a directory the project excludes is not copied"
    );

    let manifest = manifest_path(dir.path(), run, step, "notes");
    assert!(manifest.is_file(), "{}", manifest.display());
    assert!(
        !manifest.starts_with(&prepared.cwd),
        "the agent never sees the manifest"
    );
    let bytes = std::fs::read(&manifest).expect("the manifest reads");
    assert_eq!(
        tree.tree.base_ref,
        folder_copy_base(&sha256_hex_bytes(&bytes))
    );
    assert!(is_folder_base(&tree.tree.base_ref));
    let body: serde_json::Value = serde_json::from_slice(&bytes).expect("the manifest is JSON");
    assert_eq!(body["v"], 1);
    let files = body["files"].as_object().expect("files is an object");
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["a.md", "sub/b.md"],
        "the manifest walks what the copy holds: the excludes are left out"
    );
    assert_eq!(files["a.md"], sha256_hex_bytes(b"alpha\n"));

    std::fs::write(copy.join("a.md"), "edited\n").expect("the agent edits the copy");
    let again = isolator
        .prepare(run, step, &[id], Isolation::Worktree, None)
        .await
        .expect("a second prepare reuses the copy");
    assert_eq!(again, prepared, "the same tree and the same base");
    assert_eq!(read(&copy.join("a.md")), "edited\n", "reused, not rebuilt");
}

/// D38: a copy whose manifest is gone cannot be copied back, so it is rebuilt from the source.
#[tokio::test]
async fn a_copy_without_its_manifest_is_rebuilt() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let notes = folder(dir.path(), "notes", &[("a.md", "alpha\n")]);
    let id = RepoId::new();
    let isolator = isolator(
        dir.path(),
        &[(id, checkout(&notes, "notes", Vcs::Folder, true))],
        None,
    );
    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[id], Isolation::Copy, None)
        .await
        .expect("the folder copies");
    let copy = PathBuf::from(&prepared.trees[0].tree.path);
    std::fs::write(copy.join("stray.md"), "left over\n").expect("the copy is written");
    std::fs::remove_file(manifest_path(dir.path(), run, step, "notes")).expect("removed");

    let again = isolator
        .prepare(run, step, &[id], Isolation::Copy, None)
        .await
        .expect("the copy is rebuilt");
    assert!(!copy.join("stray.md").exists(), "rebuilt from the source");
    assert!(manifest_path(dir.path(), run, step, "notes").is_file());
    assert_eq!(
        again.trees[0].tree.base_ref,
        prepared.trees[0].tree.base_ref
    );
}

/// P7: one scope, two kinds: the git repo gets its worktree, the folder a copy, both under the
/// one session directory, in scope order.
#[tokio::test]
async fn a_mixed_worktree_scope_gives_the_repo_a_worktree_and_the_folder_a_copy() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, head) = git_repo(dir.path(), "core");
    let notes = folder(dir.path(), "notes", &[("a.md", "alpha\n")]);
    let (core_id, notes_id) = (RepoId::new(), RepoId::new());
    let isolator = isolator(
        dir.path(),
        &[
            (core_id, checkout(&core, "core", Vcs::Git, true)),
            (notes_id, checkout(&notes, "notes", Vcs::Folder, false)),
        ],
        Some(git),
    );

    let prepared = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[notes_id, core_id],
            Isolation::Worktree,
            None,
        )
        .await
        .expect("the mixed scope prepares");
    let shape: Vec<(RepoId, Isolation, Vcs)> = prepared
        .trees
        .iter()
        .map(|tree| (tree.tree.repo_id, tree.tree.mode, tree.vcs))
        .collect();
    assert_eq!(
        shape,
        vec![
            (notes_id, Isolation::Copy, Vcs::Folder),
            (core_id, Isolation::Worktree, Vcs::Git),
        ],
        "scope order is kept"
    );
    assert_eq!(prepared.trees[1].tree.base_ref, head);
    assert!(is_folder_base(&prepared.trees[0].tree.base_ref));
    for tree in &prepared.trees {
        assert_eq!(
            Path::new(&tree.tree.path).parent(),
            Some(prepared.cwd.as_path()),
            "every tree under the one session directory"
        );
    }
    assert!(prepared.extra_dirs.is_empty());
}

/// P14: a folder under `local` is the folder itself, at the in-place sentinel, never read for a
/// `HEAD` or dirt; the primary folder is the session's `cwd`.
#[tokio::test]
async fn a_folder_under_local_is_worked_in_place() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, head) = git_repo(dir.path(), "core");
    let notes = folder(dir.path(), "notes", &[("a.md", "alpha\n")]);
    let (core_id, notes_id) = (RepoId::new(), RepoId::new());
    let isolator = isolator(
        dir.path(),
        &[
            (core_id, checkout(&core, "core", Vcs::Git, false)),
            (notes_id, checkout(&notes, "notes", Vcs::Folder, true)),
        ],
        None,
    );

    let prepared = isolator
        .prepare(
            RunId::new(),
            StepId::new(),
            &[core_id, notes_id],
            Isolation::Local,
            None,
        )
        .await
        .expect("local needs no git");
    let notes = std::fs::canonicalize(&notes).expect("the folder exists");
    let core = std::fs::canonicalize(&core).expect("the repo exists");
    let folder_tree = &prepared.trees[1];
    assert_eq!(folder_tree.vcs, Vcs::Folder);
    assert_eq!(folder_tree.tree.repo_id, notes_id);
    assert_eq!(folder_tree.tree.mode, Isolation::Local);
    assert_eq!(PathBuf::from(&folder_tree.tree.path), notes);
    assert_eq!(folder_tree.tree.base_ref, FOLDER_LOCAL_BASE);
    assert_eq!(folder_tree.before_hash, FOLDER_LOCAL_BASE);
    assert!(!folder_tree.tree.dirty);
    assert_eq!(prepared.trees[0].tree.base_ref, head);
    assert_eq!(prepared.trees[0].vcs, Vcs::Git);
    assert_eq!(
        prepared.cwd, notes,
        "the primary folder is the session's cwd"
    );
    assert_eq!(prepared.extra_dirs, vec![core]);
}

/// P2, defensively at the isolator: `shared_serialized` needs git, so a folder in its scope is
/// refused before any guard is taken or anything is created.
#[tokio::test]
async fn shared_serialized_over_a_folder_is_refused_before_anything_is_taken() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, _) = git_repo(dir.path(), "core");
    let notes = folder(dir.path(), "notes", &[("a.md", "alpha\n")]);
    let (core_id, notes_id) = (RepoId::new(), RepoId::new());
    let isolator = isolator(
        dir.path(),
        &[
            (core_id, checkout(&core, "core", Vcs::Git, true)),
            (notes_id, checkout(&notes, "notes", Vcs::Folder, false)),
        ],
        None,
    );
    let run = RunId::new();

    let err = isolator
        .prepare(
            run,
            StepId::new(),
            &[core_id, notes_id],
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect_err("a folder cannot be serialised");
    assert_eq!(
        err.to_string(),
        format!(
            "isolation refused: {}",
            folder_needs_git("notes", "this phase")
        )
    );
    assert!(!dir.path().join("trees").join(run.to_string()).exists());

    tokio::time::timeout(
        Duration::from_secs(5),
        isolator.prepare(
            run,
            StepId::new(),
            &[core_id],
            Isolation::SharedSerialized,
            None,
        ),
    )
    .await
    .expect("no guard was left held")
    .expect("the git repo serialises");
}

/// P8: `capture` writes no commit row for a folder; the git repo's row is as it always was.
#[tokio::test]
async fn capture_gives_no_commit_row_for_a_folder() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, head) = git_repo(dir.path(), "core");
    let notes = folder(dir.path(), "notes", &[("a.md", "alpha\n")]);
    let (core_id, notes_id) = (RepoId::new(), RepoId::new());
    let isolator = isolator(
        dir.path(),
        &[
            (core_id, checkout(&core, "core", Vcs::Git, true)),
            (notes_id, checkout(&notes, "notes", Vcs::Folder, false)),
        ],
        None,
    );
    let step = StepId::new();
    let prepared = isolator
        .prepare(
            RunId::new(),
            step,
            &[core_id, notes_id],
            Isolation::Local,
            None,
        )
        .await
        .expect("local prepares");
    let after = commit_file(&core, "g", "second\n", "two");

    let commits = isolator
        .capture(step, &rows(&prepared))
        .await
        .expect("capture reads the git repo only");
    assert_eq!(commits.len(), 1, "{commits:?}");
    assert_eq!(commits[0].repo_id, core_id);
    assert_eq!(commits[0].before_hash, head);
    assert_eq!(commits[0].after_hash, Some(after));
}

/// The prepared copy of the folder `notes` (and its id), on an isolator with no `git` whose
/// project excludes `target/`.
async fn copied(
    dir: &Path,
    files: &[(&str, &str)],
) -> (
    GixIsolator,
    RepoId,
    PathBuf,
    StepId,
    Vec<RunStepTree>,
    RunId,
) {
    let notes = folder(dir, "notes", files);
    let id = RepoId::new();
    let isolator = isolator_excluding(
        dir,
        &[(id, checkout(&notes, "notes", Vcs::Folder, true))],
        None,
        &["target/"],
    );
    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[id], Isolation::Worktree, None)
        .await
        .expect("the folder copies");
    let copy = PathBuf::from(&prepared.trees[0].tree.path);
    (isolator, id, copy, step, rows(&prepared), run)
}

/// P8's sync: an edit, an addition (in a new directory) and a deletion come back, `files_changed`
/// is 3, an excluded path is never written, and a second sync after a completed one answers the
/// same count with no conflict (the source already equals the copy there).
#[tokio::test]
async fn sync_copies_an_edit_an_addition_and_a_deletion_back() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, id, copy, step, rows, _) = copied(
        dir.path(),
        &[("a.md", "alpha\n"), ("b.md", "beta\n"), ("c.md", "gamma\n")],
    )
    .await;
    let source = dir.path().join("notes");
    std::fs::write(copy.join("a.md"), "alpha, edited\n").expect("edit");
    std::fs::create_dir_all(copy.join("new")).expect("a new directory");
    std::fs::write(copy.join("new/d.md"), "delta\n").expect("add");
    std::fs::remove_file(copy.join("c.md")).expect("delete");
    std::fs::create_dir_all(copy.join("target")).expect("an excluded directory");
    std::fs::write(copy.join("target/out.bin"), "build\n").expect("excluded output");

    let synced = isolator
        .sync_folders(step, &rows)
        .await
        .expect("no conflict");
    assert_eq!(
        synced,
        vec![FolderSync {
            repo: id,
            files_changed: 3
        }]
    );
    assert_eq!(read(&source.join("a.md")), "alpha, edited\n");
    assert_eq!(read(&source.join("new/d.md")), "delta\n");
    assert!(!source.join("c.md").exists());
    assert_eq!(read(&source.join("b.md")), "beta\n");
    assert!(
        !source.join("target").exists(),
        "an excluded path is never written"
    );
    let leftovers: Vec<String> = std::fs::read_dir(&source)
        .expect("the source reads")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.contains("htui-tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    let again = isolator
        .sync_folders(step, &rows)
        .await
        .expect("crash-safe: S = C");
    assert_eq!(
        again,
        vec![FolderSync {
            repo: id,
            files_changed: 3
        }]
    );
}

/// P8: a copy the agent left alone syncs nothing, even when the person changed the source.
#[tokio::test]
async fn an_untouched_copy_syncs_nothing() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, id, _, step, rows, _) = copied(dir.path(), &[("a.md", "alpha\n")]).await;
    std::fs::write(dir.path().join("notes/a.md"), "the person's\n").expect("edit the source");

    let synced = isolator
        .sync_folders(step, &rows)
        .await
        .expect("nothing to sync");
    assert_eq!(
        synced,
        vec![FolderSync {
            repo: id,
            files_changed: 0
        }]
    );
    assert_eq!(read(&dir.path().join("notes/a.md")), "the person's\n");
}

/// P8: the person's change to a path the agent did not touch is kept, and is no conflict.
#[tokio::test]
async fn a_person_s_change_elsewhere_is_kept() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, id, copy, step, rows, _) =
        copied(dir.path(), &[("a.md", "alpha\n"), ("b.md", "beta\n")]).await;
    std::fs::write(copy.join("a.md"), "the agent's\n").expect("the agent edits a.md");
    std::fs::write(dir.path().join("notes/b.md"), "the person's\n").expect("the person b.md");

    let synced = isolator
        .sync_folders(step, &rows)
        .await
        .expect("no conflict");
    assert_eq!(
        synced,
        vec![FolderSync {
            repo: id,
            files_changed: 1
        }]
    );
    assert_eq!(read(&dir.path().join("notes/a.md")), "the agent's\n");
    assert_eq!(read(&dir.path().join("notes/b.md")), "the person's\n");
}

/// P8: a path both changed differently is a conflict, and the refusal writes **nothing** in any
/// folder of the step, the clean one included.
#[tokio::test]
async fn a_conflict_refuses_and_writes_nothing_in_any_folder() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let notes = folder(dir.path(), "notes", &[("a.md", "alpha\n")]);
    let docs = folder(dir.path(), "docs", &[("x.md", "ex\n")]);
    let (notes_id, docs_id) = (RepoId::new(), RepoId::new());
    let isolator = isolator(
        dir.path(),
        &[
            (notes_id, checkout(&notes, "notes", Vcs::Folder, true)),
            (docs_id, checkout(&docs, "docs", Vcs::Folder, false)),
        ],
        None,
    );
    let step = StepId::new();
    let prepared = isolator
        .prepare(
            RunId::new(),
            step,
            &[docs_id, notes_id],
            Isolation::Copy,
            None,
        )
        .await
        .expect("both copy");
    let copy_of = |name: &str| prepared.cwd.join(name);
    std::fs::write(copy_of("docs").join("x.md"), "ex, edited\n").expect("a clean change");
    std::fs::write(copy_of("notes").join("a.md"), "the agent's\n").expect("the agent");
    std::fs::write(notes.join("a.md"), "the person's\n").expect("the person");

    let err = isolator
        .sync_folders(step, &rows(&prepared))
        .await
        .expect_err("a conflict refuses");
    assert_eq!(
        err.to_string(),
        format!(
            "isolation refused: {}",
            folder_conflict("notes", &copy_of("notes"), &["a.md".to_owned()])
        )
    );
    assert_eq!(
        err.to_string(),
        format!(
            "isolation refused: folder_conflict: notes (copy at {}): a.md",
            copy_of("notes").display()
        ),
        "the sentence names the copy, where the agent's version waits"
    );
    assert_eq!(
        read(&docs.join("x.md")),
        "ex\n",
        "nothing written in the clean folder"
    );
    assert_eq!(read(&notes.join("a.md")), "the person's\n");
}

/// A path whose kind the copy changed comes back as its new kind: a symlink replaced by a
/// directory becomes a real directory in the source (the link's target, outside the folder, is
/// never written through), a file replaced by a directory and a directory replaced by a file
/// likewise, and a second sync answers the same count with no conflict.
#[cfg(unix)]
#[tokio::test]
async fn a_path_whose_kind_the_copy_changed_comes_back_as_its_new_kind() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let outside = folder(dir.path(), "outside", &[("kept.md", "outside\n")]);
    let notes = folder(
        dir.path(),
        "notes",
        &[("cfg", "flat\n"), ("d/f.md", "f\n"), ("d/sub/g.md", "g\n")],
    );
    std::os::unix::fs::symlink("../outside", notes.join("docs")).expect("a symlink");
    let (isolator, id, copy, step, rows, _) = copied(dir.path(), &[]).await;
    assert!(
        std::fs::symlink_metadata(copy.join("docs"))
            .expect("the link is copied")
            .file_type()
            .is_symlink()
    );
    std::fs::remove_file(copy.join("docs")).expect("the agent drops the link");
    std::fs::create_dir_all(copy.join("docs")).expect("for a directory");
    std::fs::write(copy.join("docs/x.md"), "ex\n").expect("holding a file");
    std::fs::remove_file(copy.join("cfg")).expect("the agent drops the file");
    std::fs::create_dir_all(copy.join("cfg")).expect("for a directory");
    std::fs::write(copy.join("cfg/a.md"), "a\n").expect("holding a file");
    std::fs::remove_dir_all(copy.join("d")).expect("the agent drops the directory");
    std::fs::write(copy.join("d"), "now a file\n").expect("for a file");

    let synced = isolator
        .sync_folders(step, &rows)
        .await
        .expect("every kind change applies");
    // docs, docs/x.md, cfg, cfg/a.md, d, d/f.md, d/sub/g.md
    assert_eq!(
        synced,
        vec![FolderSync {
            repo: id,
            files_changed: 7
        }]
    );
    assert!(
        !std::fs::symlink_metadata(notes.join("docs"))
            .expect("docs is there")
            .file_type()
            .is_symlink(),
        "docs is a real directory now"
    );
    assert_eq!(read(&notes.join("docs/x.md")), "ex\n");
    assert_eq!(read(&notes.join("cfg/a.md")), "a\n");
    assert_eq!(read(&notes.join("d")), "now a file\n");
    assert_eq!(
        picture(&outside),
        BTreeMap::from([("kept.md".to_owned(), b"outside\n".to_vec())]),
        "nothing is written through the old link"
    );

    let again = isolator
        .sync_folders(step, &rows)
        .await
        .expect("crash-safe: S = C");
    assert_eq!(
        again,
        vec![FolderSync {
            repo: id,
            files_changed: 7
        }]
    );
}

/// A write that would land under a symlink of the source (one the person made after the copy),
/// or replace a directory still holding the person's files, can never be applied inside the
/// folder: it refuses as a conflict, and nothing is written, the clean edit included.
#[cfg(unix)]
#[tokio::test]
async fn a_write_the_source_cannot_take_in_place_is_a_conflict() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let outside = folder(dir.path(), "outside", &[]);
    let (isolator, _, copy, step, rows, _) = copied(
        dir.path(),
        &[("a.md", "alpha\n"), ("d/f.md", "f\n"), ("sub/s.md", "s\n")],
    )
    .await;
    let notes = dir.path().join("notes");
    std::fs::write(copy.join("a.md"), "the agent's\n").expect("a clean edit");
    std::fs::write(copy.join("sub/new.md"), "new\n").expect("an addition under sub");
    std::fs::remove_dir_all(copy.join("d")).expect("the agent drops d");
    std::fs::write(copy.join("d"), "now a file\n").expect("for a file");
    // The person, meanwhile: sub becomes a link out of the folder, and d gains a file.
    std::fs::remove_dir_all(notes.join("sub")).expect("the person drops sub");
    std::os::unix::fs::symlink("../outside", notes.join("sub")).expect("for a link");
    std::fs::write(notes.join("d/theirs.md"), "theirs\n").expect("the person's file");

    let err = isolator
        .sync_folders(step, &rows)
        .await
        .expect_err("refused");
    assert_eq!(
        err.to_string(),
        format!(
            "isolation refused: {}",
            folder_conflict("notes", &copy, &["d".to_owned(), "sub/new.md".to_owned()])
        )
    );
    assert!(picture(&outside).is_empty(), "nothing written outside");
    assert_eq!(
        read(&notes.join("a.md")),
        "alpha\n",
        "nothing written at all"
    );
    assert_eq!(read(&notes.join("d/f.md")), "f\n");
    assert_eq!(read(&notes.join("d/theirs.md")), "theirs\n");
}

/// A copy whose manifest is gone refuses its sync rather than guessing what changed.
#[tokio::test]
async fn sync_without_a_manifest_is_refused() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, _, copy, step, rows, run) = copied(dir.path(), &[("a.md", "alpha\n")]).await;
    std::fs::write(copy.join("a.md"), "edited\n").expect("edit");
    std::fs::remove_file(manifest_path(dir.path(), run, step, "notes")).expect("removed");

    let err = isolator
        .sync_folders(step, &rows)
        .await
        .expect_err("refused");
    assert_eq!(
        err.to_string(),
        format!("isolation refused: {}", folder_manifest_missing("notes"))
    );
    assert_eq!(read(&dir.path().join("notes/a.md")), "alpha\n");
}

/// P14: `reset` skips folder rows: a `local` folder row is never read (a plain folder has no
/// `HEAD` to compare), and a copy row is a copy.
#[tokio::test]
async fn reset_skips_folder_rows() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let notes = folder(dir.path(), "notes", &[("a.md", "alpha\n")]);
    let id = RepoId::new();
    let isolator = isolator(
        dir.path(),
        &[(id, checkout(&notes, "notes", Vcs::Folder, true))],
        None,
    );
    let step = StepId::new();
    let local = isolator
        .prepare(RunId::new(), step, &[id], Isolation::Local, None)
        .await
        .expect("local prepares");
    std::fs::write(notes.join("a.md"), "changed\n").expect("the folder is edited");
    assert_eq!(
        isolator
            .reset(step, &rows(&local))
            .await
            .expect("nothing read"),
        ResetReport::default()
    );
    let copied = isolator
        .prepare(RunId::new(), step, &[id], Isolation::Copy, None)
        .await
        .expect("copy prepares");
    assert_eq!(
        isolator
            .reset(step, &rows(&copied))
            .await
            .expect("nothing read"),
        ResetReport::default()
    );
}

/// D36 for a folder: `cleanup` removes the copy and its manifest with the run's directory, leaves
/// the source byte-identical (its `.git`, which was never copied, included), and the landing loop
/// pushes no failure for a folder checkout.
#[tokio::test]
async fn cleanup_removes_the_copy_and_its_manifest_and_leaves_the_source() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let notes = folder(
        dir.path(),
        "notes",
        &[("a.md", "alpha\n"), (".git/HEAD", "not a repository\n")],
    );
    let id = RepoId::new();
    let isolator = isolator(
        dir.path(),
        &[(id, checkout(&notes, "notes", Vcs::Folder, true))],
        None,
    );
    let before = picture(&notes);
    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[id], Isolation::Worktree, None)
        .await
        .expect("the folder copies");
    let copy = PathBuf::from(&prepared.trees[0].tree.path);
    assert!(!copy.join(".git").exists(), "a folder's .git is not copied");
    std::fs::write(copy.join("a.md"), "edited\n").expect("the agent edits");

    isolator
        .cleanup(run, &rows(&prepared))
        .await
        .expect("no failure for a folder");
    assert!(!dir.path().join("trees").join(run.to_string()).exists());
    assert_eq!(picture(&notes), before, "the source is never touched");
}

/// P14: `base` over a mixed scope names the git repo only.
#[tokio::test]
async fn base_over_a_mixed_scope_names_the_git_repo_only() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, head) = git_repo(dir.path(), "core");
    let notes = folder(dir.path(), "notes", &[("a.md", "alpha\n")]);
    let (core_id, notes_id) = (RepoId::new(), RepoId::new());
    let isolator = isolator(
        dir.path(),
        &[
            (core_id, checkout(&core, "core", Vcs::Git, true)),
            (notes_id, checkout(&notes, "notes", Vcs::Folder, false)),
        ],
        None,
    );
    let base = isolator
        .base(&[core_id, notes_id])
        .await
        .expect("base reads the git repo");
    assert_eq!(base, BTreeMap::from([(core_id, head)]));
}

/// P8: the conflict sentence names the copy (F2 O-M2), then the first 20 paths, then counts the
/// rest.
#[test]
fn folder_conflict_names_twenty_paths_then_counts_the_rest() {
    let paths: Vec<String> = (1..=23).map(|n| format!("p{n}.md")).collect();
    let named = paths[..20].join(", ");
    let copy = Path::new("/trees/run/step/notes");
    assert_eq!(
        folder_conflict("notes", copy, &paths),
        format!("folder_conflict: notes (copy at /trees/run/step/notes): {named}, and 3 more")
    );
    assert_eq!(
        folder_conflict("notes", copy, &paths[..20]),
        format!("folder_conflict: notes (copy at /trees/run/step/notes): {named}")
    );
}

/// F2 O-M1: the manifest sits one `..` from the agent's `cwd`, so a step can rewrite it. One
/// whose digest is not the row's base refuses the copy-back, and nothing is written: here the
/// rewrite claims the person's edit of `a.md` was what the copy started with, which would have let
/// the agent's `a.md` overwrite it with no conflict.
#[tokio::test]
async fn a_rewritten_manifest_refuses_the_copy_back_and_writes_nothing() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, _, copy, step, rows, run) =
        copied(dir.path(), &[("a.md", "alpha\n"), ("b.md", "beta\n")]).await;
    let source = dir.path().join("notes");
    std::fs::write(source.join("a.md"), "the person's\n").expect("the person edits a.md");
    std::fs::write(copy.join("a.md"), "the agent's\n").expect("the agent edits a.md");
    std::fs::write(copy.join("new.md"), "new\n").expect("and adds a file");
    std::fs::write(
        manifest_path(dir.path(), run, step, "notes"),
        format!(
            r#"{{"v":1,"files":{{"a.md":"{}","b.md":"{}"}}}}"#,
            sha256_hex_bytes(b"the person's\n"),
            sha256_hex_bytes(b"beta\n")
        ),
    )
    .expect("the manifest is rewritten");

    let err = isolator
        .sync_folders(step, &rows)
        .await
        .expect_err("refused");
    assert_eq!(
        err.to_string(),
        format!("isolation refused: {}", folder_manifest_changed("notes"))
    );
    assert_eq!(read(&source.join("a.md")), "the person's\n");
    assert!(!source.join("new.md").exists(), "nothing written");
}

/// F2 O-M3: a folder's copy takes the project's own excludes only, never the build directories a
/// checkout skips by default: a docs folder's `out/report.md` is in the copy, an agent's
/// `dist/index.md` comes back, and a project that names `out/` still leaves it out.
#[tokio::test]
async fn a_folder_copy_keeps_build_named_directories_the_project_does_not_exclude() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let notes = folder(
        dir.path(),
        "notes",
        &[
            ("a.md", "alpha\n"),
            ("out/report.md", "report\n"),
            ("node_modules/n.md", "n\n"),
        ],
    );
    let id = RepoId::new();
    let repos = [(id, checkout(&notes, "notes", Vcs::Folder, true))];
    let isolator = isolator(dir.path(), &repos, None);
    let step = StepId::new();
    let prepared = isolator
        .prepare(RunId::new(), step, &[id], Isolation::Copy, None)
        .await
        .expect("the folder copies");
    let copy = PathBuf::from(&prepared.trees[0].tree.path);
    assert_eq!(read(&copy.join("out/report.md")), "report\n");
    assert_eq!(read(&copy.join("node_modules/n.md")), "n\n");
    std::fs::create_dir_all(copy.join("dist")).expect("the agent makes dist");
    std::fs::write(copy.join("dist/index.md"), "index\n").expect("the agent writes in dist");
    std::fs::write(copy.join("out/report.md"), "report, edited\n").expect("and edits out");

    let synced = isolator
        .sync_folders(step, &rows(&prepared))
        .await
        .expect("no conflict");
    assert_eq!(
        synced,
        vec![FolderSync {
            repo: id,
            files_changed: 2
        }]
    );
    assert_eq!(read(&notes.join("dist/index.md")), "index\n");
    assert_eq!(read(&notes.join("out/report.md")), "report, edited\n");

    let excluding = isolator_excluding(dir.path(), &repos, None, &["out/"]);
    let prepared = excluding
        .prepare(RunId::new(), StepId::new(), &[id], Isolation::Copy, None)
        .await
        .expect("the folder copies");
    let copy = PathBuf::from(&prepared.trees[0].tree.path);
    assert!(!copy.join("out").exists(), "the project's own list applies");
    assert_eq!(read(&copy.join("node_modules/n.md")), "n\n");
}

/// F2 O-L1: a copy-back that fails on the filesystem names the folder and the path it failed on.
#[tokio::test]
async fn a_copy_back_io_failure_names_the_repo_and_the_path() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, _, copy, step, rows, _) = copied(dir.path(), &[("a.md", "alpha\n")]).await;
    std::fs::write(copy.join("a.md"), "edited\n").expect("the agent edits");
    let source = dir.path().join("notes");
    std::fs::rename(&source, dir.path().join("moved")).expect("the folder moves away");

    let err = isolator
        .sync_folders(step, &rows)
        .await
        .expect_err("the folder is gone");
    let text = err.to_string();
    assert!(text.starts_with("notes: "), "{text}");
    assert!(
        text.contains(&source.display().to_string()),
        "the path is named: {text}"
    );
}

/// F2 O-L5: a crash between a copy-back's temporary write and its rename leaves
/// `.<name>.htui-tmp-<nonce>` in the folder. The next copy-back sweeps it before applying, it is
/// never one of the person's files, and a file of the person's that only looks like one is kept.
#[tokio::test]
async fn a_temporary_file_a_crash_left_is_swept_before_the_copy_back() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, id, copy, step, rows, _) =
        copied(dir.path(), &[("a.md", "alpha\n"), ("sub/b.md", "beta\n")]).await;
    let source = dir.path().join("notes");
    let stale = [
        source.join(".a.md.htui-tmp-0198c0de00007000800000000000000a"),
        source.join("sub/.b.md.htui-tmp-0198c0de00007000800000000000000b"),
    ];
    for path in &stale {
        std::fs::write(path, "half written\n").expect("the crash's leftover");
    }
    let lookalike = source.join(".plan.htui-tmp-mine");
    std::fs::write(&lookalike, "the person's\n").expect("the person's own file");
    std::fs::write(copy.join("a.md"), "edited\n").expect("the agent edits");

    let synced = isolator
        .sync_folders(step, &rows)
        .await
        .expect("no conflict");
    assert_eq!(
        synced,
        vec![FolderSync {
            repo: id,
            files_changed: 1
        }]
    );
    for path in &stale {
        assert!(!path.exists(), "{} is swept", path.display());
    }
    assert_eq!(read(&lookalike), "the person's\n");
    assert_eq!(read(&source.join("a.md")), "edited\n");
}

/// F2 O-L6: recovery re-runs a `done` step's reconcile, and with it the copy-back. A row whose
/// `files_changed` is set was copied back already, so it is not synced again, and the person's
/// edit made since is no conflict.
#[tokio::test]
async fn a_row_already_copied_back_is_not_synced_again() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (isolator, id, copy, step, mut rows, _) = copied(dir.path(), &[("a.md", "alpha\n")]).await;
    std::fs::write(copy.join("a.md"), "the agent's\n").expect("the agent edits");
    let synced = isolator
        .sync_folders(step, &rows)
        .await
        .expect("no conflict");
    assert_eq!(
        synced,
        vec![FolderSync {
            repo: id,
            files_changed: 1
        }]
    );
    rows[0].files_changed = Some(1);
    let source = dir.path().join("notes");
    std::fs::write(source.join("a.md"), "the person's, later\n").expect("the person edits");

    let again = isolator
        .sync_folders(step, &rows)
        .await
        .expect("nothing to copy back");
    assert!(again.is_empty(), "{again:?}");
    assert_eq!(read(&source.join("a.md")), "the person's, later\n");
}

/// F2 O-L4: a folder's copy leaves out a `.git` at any depth (a nested repository's own data is
/// never copied, recorded or written back, even when the agent makes one in the copy) and every
/// special file: a FIFO here, which a read would block on.
#[cfg(unix)]
#[tokio::test]
async fn a_nested_dot_git_and_a_fifo_are_left_out_of_a_folder_copy() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let notes = folder(
        dir.path(),
        "notes",
        &[
            ("a.md", "alpha\n"),
            ("sub/.git/HEAD", "ref\n"),
            ("sub/s.md", "s\n"),
        ],
    );
    let made = std::process::Command::new("mkfifo")
        .arg(notes.join("pipe"))
        .status()
        .expect("mkfifo runs");
    assert!(made.success(), "a FIFO is made");
    let id = RepoId::new();
    let isolator = isolator(
        dir.path(),
        &[(id, checkout(&notes, "notes", Vcs::Folder, true))],
        None,
    );
    let (run, step) = (RunId::new(), StepId::new());
    let prepared = tokio::time::timeout(
        Duration::from_secs(30),
        isolator.prepare(run, step, &[id], Isolation::Copy, None),
    )
    .await
    .expect("prepare never opens the FIFO")
    .expect("the folder copies");
    let copy = PathBuf::from(&prepared.trees[0].tree.path);
    assert_eq!(
        picture(&copy),
        BTreeMap::from([
            ("a.md".to_owned(), b"alpha\n".to_vec()),
            ("sub/s.md".to_owned(), b"s\n".to_vec()),
        ])
    );
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(manifest_path(dir.path(), run, step, "notes")).expect("the manifest reads"),
    )
    .expect("the manifest is JSON");
    assert_eq!(
        manifest["files"]
            .as_object()
            .expect("files is an object")
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["a.md", "sub/s.md"]
    );

    std::fs::create_dir_all(copy.join("sub/.git")).expect("the agent makes sub/.git");
    std::fs::write(copy.join("sub/.git/config"), "planted\n").expect("and a file in it");
    std::fs::write(copy.join("sub/s.md"), "s, edited\n").expect("the agent edits");
    let synced = isolator
        .sync_folders(step, &rows(&prepared))
        .await
        .expect("no conflict");
    assert_eq!(
        synced,
        vec![FolderSync {
            repo: id,
            files_changed: 1
        }]
    );
    assert_eq!(read(&notes.join("sub/s.md")), "s, edited\n");
    assert!(
        !notes.join("sub/.git/config").exists(),
        "nothing is written into a nested .git"
    );
}

/// MOD-145 review (F2 verify, low): a special file in the person's folder is never in a manifest, so
/// an agent's file at the same path would read as an add; the copy-back refuses it as a conflict
/// instead of renaming over the FIFO.
#[cfg(unix)]
#[tokio::test]
async fn an_agents_file_over_a_fifo_in_the_folder_is_a_conflict() {
    use std::os::unix::fs::FileTypeExt as _;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let notes = folder(dir.path(), "notes", &[("a.md", "alpha\n")]);
    let made = std::process::Command::new("mkfifo")
        .arg(notes.join("pipe"))
        .status()
        .expect("mkfifo runs");
    assert!(made.success(), "a FIFO is made");
    let id = RepoId::new();
    let isolator = isolator(
        dir.path(),
        &[(id, checkout(&notes, "notes", Vcs::Folder, true))],
        None,
    );
    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[id], Isolation::Copy, None)
        .await
        .expect("the folder copies");
    let copy = PathBuf::from(&prepared.trees[0].tree.path);
    std::fs::write(copy.join("pipe"), "the agent's\n").expect("the agent writes pipe");
    let err = isolator
        .sync_folders(step, &rows(&prepared))
        .await
        .expect_err("a file over a FIFO refuses");
    let text = err.to_string();
    assert!(
        text.contains("folder_conflict") && text.contains("pipe"),
        "the conflict names the path: {text}"
    );
    let kind = std::fs::symlink_metadata(notes.join("pipe"))
        .expect("pipe is still there")
        .file_type();
    assert!(kind.is_fifo(), "the FIFO is left as it was");
}
