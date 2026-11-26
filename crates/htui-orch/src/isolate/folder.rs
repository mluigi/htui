//! A plain folder's `copy` (MOD-145 P8): its manifest, and the copy-back that reads it.
//!
//! A folder has no commits, so nothing in git records what a step changed in its copy. The
//! manifest does: at `prepare`, every file the copy starts with, by its sha256, written beside the
//! run's trees (`<scratch root>/<run>/manifests/<step>/<repo name>.json`, outside the session's
//! `cwd`, so the agent never sees it). At sync, three pictures over the same walk and excludes are
//! compared: **M** the manifest, **C** the copy now and **S** the source now. A path the copy changed
//! against M (added, changed or deleted) goes back to the source, unless the source moved too and to
//! something else (`S ≠ M` and `S ≠ C`): that is a conflict, and a conflict anywhere writes nothing
//! anywhere. A path where the source already equals the copy (`S = C`) is a previous sync that
//! wrote it, so a sync interrupted part-way is simply run again. A write the source cannot take
//! inside the folder (below a symlink or a file it does not remove, or onto a directory still
//! holding the person's files) is a conflict too: a copy-back never writes outside the folder.
//! The walk is `copy`'s for a [`CopySource::Folder`]: a `.git` at any depth, special files and
//! the temporary files below are never read, recorded or written.
//!
//! Everything here is synchronous; `isolate::real::GixIsolator` calls it under `spawn_blocking`.
//! Writes are atomic per file (a sibling `.<name>.htui-tmp-<nonce>`, then `rename`): `tempfile`
//! is a dev-dependency of this crate only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use htui_core::prompt::digest::{sha256_hex_bytes, sha256_hex_file};
use serde::{Deserialize, Serialize};

use super::IsolateError;
use super::copy::{self, CopySource, Exclude};

/// The manifest format's version (`"v"`).
pub const MANIFEST_VERSION: u32 = 1;

/// What a copy-back's temporary sibling carries between its target's name and its nonce.
const SYNC_TEMP_MARKER: &str = ".htui-tmp-";

/// Whether `name` is a copy-back's temporary sibling, `.<name>.htui-tmp-<nonce>` with a 32-digit
/// lowercase hex nonce: what a crash between its write and its rename leaves in the folder. Never
/// one of the person's files: the walk skips it and [`apply_sync`] sweeps it.
#[must_use]
pub fn is_sync_temp(name: &str) -> bool {
    name.starts_with('.')
        && name
            .rsplit_once(SYNC_TEMP_MARKER)
            .is_some_and(|(target, nonce)| {
                target.len() > 1
                    && nonce.len() == 32
                    && nonce
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
}

/// The prefix a symlink's digest is taken over, ahead of its target text, so a link and a file
/// whose bytes spell the same target never read as equal.
const SYMLINK_DIGEST_PREFIX: &[u8] = b"symlink\0";

/// Every file of a folder by its `/`-separated relative path, with its sha256 hex: `{ "v": 1,
/// "files": { "<rel path>": "<sha256 hex>" } }` on disk. A symlink is recorded by its target text,
/// digested, never followed. Directories are not recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// [`MANIFEST_VERSION`].
    pub v: u32,
    /// Relative path → sha256 hex, in byte order (a `BTreeMap`, so the bytes are stable).
    pub files: BTreeMap<String, String>,
}

impl Manifest {
    /// A manifest of `files` at the current version.
    #[must_use]
    pub const fn new(files: BTreeMap<String, String>) -> Self {
        Self {
            v: MANIFEST_VERSION,
            files,
        }
    }

    /// The manifest's bytes as written to disk; their sha256 is the copy's `base_ref`.
    ///
    /// # Errors
    /// [`IsolateError::Io`] if serialising fails (it does not, for this shape).
    pub fn to_bytes(&self) -> Result<Vec<u8>, IsolateError> {
        serde_json::to_vec(self).map_err(|err| IsolateError::Io(std::io::Error::other(err)))
    }
}

/// Where the manifest of the folder copy at `copy` lives: `copy` is
/// `<root>/<run>/<step>/<name>`, its manifest `<root>/<run>/manifests/<step>/<name>.json`.
/// `None` for a path too short to be a copy's.
#[must_use]
pub fn manifest_path_for(copy: &Path) -> Option<PathBuf> {
    let name = copy.file_name()?;
    let session = copy.parent()?;
    let step = session.file_name()?;
    let run_dir = session.parent()?;
    let mut file = name.to_os_string();
    file.push(".json");
    Some(run_dir.join("manifests").join(step).join(file))
}

/// The manifest of the folder at `src`: [`copy`]'s walk for a [`CopySource::Folder`] under
/// `excludes`, so exactly what a copy of it holds.
///
/// # Errors
/// [`IsolateError::Io`] when the walk or a read fails, or a path is not UTF-8.
pub fn manifest_of(src: &Path, excludes: &[Exclude]) -> Result<Manifest, IsolateError> {
    let mut files = BTreeMap::new();
    for entry in copy::walk(src, excludes, CopySource::Folder) {
        let entry = entry.map_err(copy::walk_error)?;
        let kind = entry.file_type();
        if kind.is_dir() {
            continue;
        }
        let key = relative_key(src, entry.path())?;
        let digest = if kind.is_symlink() {
            let target = std::fs::read_link(entry.path())
                .map_err(|err| copy::io_at(err, "reading the link", entry.path()))?;
            let mut bytes = SYMLINK_DIGEST_PREFIX.to_vec();
            bytes.extend_from_slice(target.to_string_lossy().as_bytes());
            sha256_hex_bytes(&bytes)
        } else {
            sha256_hex_file(entry.path())
                .map_err(|err| copy::io_at(err, "hashing", entry.path()))?
        };
        files.insert(key, digest);
    }
    Ok(Manifest::new(files))
}

/// `path` under `root` as a `/`-separated key.
fn relative_key(root: &Path, path: &Path) -> Result<String, IsolateError> {
    let relative = path.strip_prefix(root).map_err(|_| {
        IsolateError::Io(std::io::Error::other(format!(
            "{} is not under the folder {}",
            path.display(),
            root.display()
        )))
    })?;
    let mut parts = Vec::new();
    for part in relative.components() {
        let text = part.as_os_str().to_str().ok_or_else(|| {
            IsolateError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} is not a UTF-8 path", path.display()),
            ))
        })?;
        parts.push(text);
    }
    Ok(parts.join("/"))
}

/// Writes `manifest` to `path` atomically (parents created) and answers the sha256 hex of its
/// bytes.
///
/// # Errors
/// [`IsolateError::Io`] when a directory, the temporary file or the rename fails.
pub fn write_manifest(path: &Path, manifest: &Manifest) -> Result<String, IsolateError> {
    let bytes = manifest.to_bytes()?;
    write_atomically(path, |temp| {
        std::fs::write(temp, &bytes).map_err(|err| copy::io_at(err, "writing", temp))
    })?;
    Ok(sha256_hex_bytes(&bytes))
}

/// The manifest at `path` with the sha256 hex of its bytes, or `None` when there is none.
///
/// # Errors
/// [`IsolateError::Io`] when it cannot be read, or is not a version-1 manifest.
pub fn read_manifest(path: &Path) -> Result<Option<(Manifest, String)>, IsolateError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(IsolateError::Io(err)),
    };
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|err| {
        IsolateError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: {err}", path.display()),
        ))
    })?;
    if manifest.v != MANIFEST_VERSION {
        return Err(IsolateError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: manifest version {}", path.display(), manifest.v),
        )));
    }
    Ok(Some((manifest, sha256_hex_bytes(&bytes))))
}

/// What one folder's sync would do (the module doc's M, C, S).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncPlan {
    /// D: every path where the copy differs from the manifest, in byte order.
    pub changed: Vec<String>,
    /// The paths of `changed` the source also moved, to something else (`S ≠ M` and `S ≠ C`);
    /// [`blocked_writes`] adds the writes the source cannot take inside the folder.
    pub conflicts: Vec<String>,
    /// The paths of `changed` the copy holds and the source does not match yet.
    pub writes: Vec<String>,
    /// The paths of `changed` the copy deleted and the source still holds.
    pub removals: Vec<String>,
}

/// The plan over the manifest `manifest`, the copy now `copy` and the source now `source`.
#[must_use]
pub fn plan_sync(manifest: &Manifest, copy: &Manifest, source: &Manifest) -> SyncPlan {
    let paths: BTreeSet<&String> = manifest.files.keys().chain(copy.files.keys()).collect();
    let mut plan = SyncPlan::default();
    for path in paths {
        let (m, c, s) = (
            manifest.files.get(path),
            copy.files.get(path),
            source.files.get(path),
        );
        if c == m {
            continue;
        }
        plan.changed.push(path.clone());
        if s != m && s != c {
            plan.conflicts.push(path.clone());
        } else if s == c {
            // A previous sync already wrote it.
        } else if c.is_some() {
            plan.writes.push(path.clone());
        } else {
            plan.removals.push(path.clone());
        }
    }
    plan
}

/// The writes of `plan` the source at `source_root` cannot take inside the folder once the
/// plan's removals are done, in plan order: a write below a symlink or a file of the source that
/// is not itself removed (a link the person made since the copy would carry the write out of the
/// folder), or onto a directory still holding anything the plan does not remove (the person's
/// files, or an excluded path). The walk never follows a symlink.
///
/// # Errors
/// [`IsolateError::Io`] when the source cannot be read.
pub fn blocked_writes(plan: &SyncPlan, source_root: &Path) -> Result<Vec<String>, IsolateError> {
    let removals: BTreeSet<&str> = plan.removals.iter().map(String::as_str).collect();
    let mut blocked = Vec::new();
    for path in &plan.writes {
        if !write_fits(path, source_root, &removals)? {
            blocked.push(path.clone());
        }
    }
    Ok(blocked)
}

/// Whether the write of `path` lands inside `source_root` once `removals` are gone.
fn write_fits(
    path: &str,
    source_root: &Path,
    removals: &BTreeSet<&str>,
) -> Result<bool, IsolateError> {
    let parts: Vec<&str> = path.split('/').collect();
    let (_, ancestors) = parts.split_last().unwrap_or((&"", &[]));
    let mut prefix = String::new();
    for part in ancestors {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        match kind_at(&source_root.join(&prefix))? {
            // Nothing stands here, so nothing stands further down either.
            None => return Ok(true),
            Some(kind) if kind.is_dir() => {}
            // A file or a symlink: the write fits only once the plan has removed it.
            Some(_) => return Ok(removals.contains(prefix.as_str())),
        }
    }
    let target = source_root.join(path);
    match kind_at(&target)? {
        Some(kind) if kind.is_dir() => {
            for entry in walkdir::WalkDir::new(&target)
                .follow_links(false)
                .min_depth(1)
            {
                let entry = entry.map_err(copy::walk_error)?;
                if entry.file_type().is_dir() {
                    continue;
                }
                let key = format!("{path}/{}", relative_key(&target, entry.path())?);
                if !removals.contains(key.as_str()) {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        // A FIFO, socket or device is in no manifest (folder copies leave special files out), so
        // an agent's file at its path is not an add: refuse it as a conflict, never rename over it.
        Some(kind) if !kind.is_file() && !kind.is_symlink() => Ok(false),
        // Nothing, a file or a symlink: the rename replaces it (a link, never its target).
        _ => Ok(true),
    }
}

/// The kind of what stands at `path` (never followed), or `None` when nothing does.
fn kind_at(path: &Path) -> Result<Option<std::fs::FileType>, IsolateError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta.file_type())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(IsolateError::Io(copy::io_at(err, "reading", path))),
    }
}

/// Removes every copy-back temporary file ([`is_sync_temp`]) a crash left under `source_root`
/// (never below a `.git`, never through a symlink), so none survives a later copy-back.
fn sweep_sync_temps(source_root: &Path) -> Result<(), IsolateError> {
    for entry in walkdir::WalkDir::new(source_root)
        .follow_links(false)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| entry.file_name() != ".git")
    {
        let entry = entry.map_err(copy::walk_error)?;
        if entry.file_type().is_dir() || !entry.file_name().to_str().is_some_and(is_sync_temp) {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(IsolateError::Io(copy::io_at(err, "removing", entry.path()))),
        }
    }
    Ok(())
}

/// Removes the directory `dir` and the empty directories under it; anything else under it fails
/// the removal (`DirectoryNotEmpty`), so nothing but directories is ever removed here.
fn remove_empty_tree(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_empty_tree(&entry.path())?;
        }
    }
    std::fs::remove_dir(dir)
}

/// Carries `plan` out: first each removal removed, then each write copied from `copy_root` to
/// `source_root` (a temporary sibling, then `rename`; parents created; mode bits kept; a symlink
/// re-created as one; a directory the copy turned into a file goes once the removals emptied
/// it). Removals go first so a path whose kind the copy changed (a symlink or a file become a
/// directory, a directory become a file) is applied, never written through the old one. Refuses
/// a plan with conflicts, or with a write [`blocked_writes`] names, without writing anything.
/// Before the first removal, the temporary files an earlier copy-back's crash left in the source
/// are swept (F2 O-L5).
///
/// # Errors
/// [`IsolateError::Refused`] for a plan with conflicts or blocked writes; [`IsolateError::Io`]
/// for any read, removal or write, naming its path.
pub fn apply_sync(
    plan: &SyncPlan,
    copy_root: &Path,
    source_root: &Path,
) -> Result<(), IsolateError> {
    if !plan.conflicts.is_empty() {
        return Err(IsolateError::Refused(format!(
            "a folder sync with conflicts: {}",
            plan.conflicts.join(", ")
        )));
    }
    let blocked = blocked_writes(plan, source_root)?;
    if !blocked.is_empty() {
        return Err(IsolateError::Refused(format!(
            "a folder sync with conflicts: {}",
            blocked.join(", ")
        )));
    }
    sweep_sync_temps(source_root)?;
    for path in &plan.removals {
        let at = source_root.join(path);
        match std::fs::remove_file(&at) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(IsolateError::Io(copy::io_at(err, "removing", &at))),
        }
    }
    for path in &plan.writes {
        let from = copy_root.join(path);
        let to = source_root.join(path);
        if kind_at(&to)?.is_some_and(|kind| kind.is_dir()) {
            remove_empty_tree(&to)
                .map_err(|err| copy::io_at(err, "removing the directory", &to))?;
        }
        let meta =
            std::fs::symlink_metadata(&from).map_err(|err| copy::io_at(err, "reading", &from))?;
        if meta.file_type().is_symlink() {
            let link = std::fs::read_link(&from)
                .map_err(|err| copy::io_at(err, "reading the link", &from))?;
            write_atomically(&to, |temp| {
                make_symlink(&link, temp).map_err(|err| copy::io_at(err, "linking", temp))
            })?;
        } else {
            write_atomically(&to, |temp| {
                std::fs::copy(&from, temp)
                    .map(|_| ())
                    .map_err(|err| copy::io_at(err, "copying", &from))
            })?;
        }
    }
    Ok(())
}

/// `fill` writes a temporary sibling of `target` (`.<name>.htui-tmp-<nonce>`), which is then
/// renamed onto it; the temporary file is removed when anything fails.
fn write_atomically(
    target: &Path,
    fill: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), IsolateError> {
    let parent = target.parent().ok_or_else(|| {
        IsolateError::Io(std::io::Error::other(format!(
            "{} has no parent directory",
            target.display()
        )))
    })?;
    std::fs::create_dir_all(parent).map_err(|err| copy::io_at(err, "creating", parent))?;
    let mut name = std::ffi::OsString::from(".");
    name.push(target.file_name().unwrap_or_default());
    name.push(format!(
        "{SYNC_TEMP_MARKER}{}",
        uuid::Uuid::now_v7().simple()
    ));
    let temp = parent.join(name);
    let written = fill(&temp).and_then(|()| {
        std::fs::rename(&temp, target).map_err(|err| copy::io_at(err, "renaming onto", target))
    });
    if let Err(err) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(IsolateError::Io(err));
    }
    Ok(())
}

/// A symlink at `at` whose target text is `link`.
fn make_symlink(link: &Path, at: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(link, at)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(link, at)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        Manifest, apply_sync, manifest_of, manifest_path_for, plan_sync, read_manifest,
        write_manifest,
    };
    use crate::isolate::copy::excludes;
    use htui_core::prompt::digest::sha256_hex_bytes;

    fn manifest(files: &[(&str, &str)]) -> Manifest {
        Manifest::new(
            files
                .iter()
                .map(|(path, digest)| ((*path).to_owned(), (*digest).to_owned()))
                .collect::<BTreeMap<_, _>>(),
        )
    }

    /// The three-way rule, path by path: unchanged in the copy is never touched; changed in the
    /// copy alone is written; changed in both to the same thing is already done; changed in both
    /// differently is a conflict; a deletion is a removal.
    #[test]
    fn plan_sync_reads_the_three_pictures() {
        let m = manifest(&[
            ("keep", "1"),
            ("edit", "1"),
            ("both", "1"),
            ("same", "1"),
            ("gone", "1"),
        ]);
        let c = manifest(&[
            ("keep", "1"),
            ("edit", "2"),
            ("both", "2"),
            ("same", "2"),
            ("new", "9"),
        ]);
        let s = manifest(&[
            ("keep", "7"),
            ("edit", "1"),
            ("both", "3"),
            ("same", "2"),
            ("gone", "1"),
        ]);
        let plan = plan_sync(&m, &c, &s);
        assert_eq!(plan.changed, ["both", "edit", "gone", "new", "same"]);
        assert_eq!(plan.conflicts, ["both"]);
        assert_eq!(plan.writes, ["edit", "new"]);
        assert_eq!(plan.removals, ["gone"]);
    }

    /// A deletion the source also made, and an addition the source holds identically, are done.
    #[test]
    fn plan_sync_counts_what_is_already_done_without_redoing_it() {
        let m = manifest(&[("gone", "1")]);
        let c = manifest(&[("new", "2")]);
        let s = manifest(&[("new", "2")]);
        let plan = plan_sync(&m, &c, &s);
        assert_eq!(plan.changed, ["gone", "new"]);
        assert!(plan.conflicts.is_empty() && plan.writes.is_empty() && plan.removals.is_empty());
    }

    /// The manifest round-trips, its digest is over its bytes, and a missing one is `None`.
    #[test]
    fn a_manifest_is_written_atomically_and_read_back() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("manifests/step/notes.json");
        let written = manifest(&[("a.md", "ab")]);
        let hex = write_manifest(&path, &written).expect("written");
        let bytes = std::fs::read(&path).expect("reads");
        assert_eq!(bytes, br#"{"v":1,"files":{"a.md":"ab"}}"#);
        assert_eq!(hex, sha256_hex_bytes(&bytes));
        assert_eq!(read_manifest(&path).expect("reads"), Some((written, hex)));
        assert_eq!(
            read_manifest(&dir.path().join("none.json")).expect("reads"),
            None
        );
        let names: Vec<String> = std::fs::read_dir(path.parent().expect("parent"))
            .expect("lists")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["notes.json"], "no temporary file is left");
    }

    #[test]
    fn the_manifest_of_a_copy_lives_beside_the_run_s_trees() {
        assert_eq!(
            manifest_path_for(std::path::Path::new("/root/run/step/notes")),
            Some(std::path::PathBuf::from(
                "/root/run/manifests/step/notes.json"
            ))
        );
    }

    /// The manifest walk skips excludes and a top-level `.git`, and records a symlink by its
    /// target text, never followed.
    #[test]
    fn manifest_of_walks_what_a_folder_copy_holds() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let src = dir.path().join("notes");
        for (path, body) in [
            ("a.md", "alpha"),
            ("sub/b.md", "beta"),
            ("target/out", "x"),
            (".git/HEAD", "ref"),
        ] {
            let full = src.join(path);
            std::fs::create_dir_all(full.parent().expect("parent")).expect("dir");
            std::fs::write(full, body).expect("file");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("sub/b.md", src.join("link")).expect("a symlink");

        let found = manifest_of(&src, &excludes(&[])).expect("walks");
        let mut keys: Vec<&str> = found.files.keys().map(String::as_str).collect();
        keys.retain(|key| *key != "link");
        assert_eq!(keys, ["a.md", "sub/b.md"]);
        assert_eq!(found.files["a.md"], sha256_hex_bytes(b"alpha"));
        #[cfg(unix)]
        assert_ne!(
            found.files["link"], found.files["sub/b.md"],
            "a link is not its target"
        );
    }

    /// `apply_sync` writes through a temporary sibling, keeps mode bits, removes deletions, and
    /// refuses a plan with conflicts without writing.
    #[test]
    fn apply_sync_writes_and_removes_and_refuses_a_conflict() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let (copy, source) = (dir.path().join("copy"), dir.path().join("source"));
        std::fs::create_dir_all(copy.join("deep")).expect("dir");
        std::fs::create_dir_all(&source).expect("dir");
        std::fs::write(copy.join("deep/new.sh"), "#!/bin/sh\n").expect("file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(
                copy.join("deep/new.sh"),
                std::fs::Permissions::from_mode(0o755),
            )
            .expect("chmod");
        }
        std::fs::write(source.join("gone.md"), "old").expect("file");

        let mut plan = super::SyncPlan {
            changed: vec!["deep/new.sh".into(), "gone.md".into()],
            conflicts: vec!["x".into()],
            writes: vec!["deep/new.sh".into()],
            removals: vec!["gone.md".into()],
        };
        assert!(apply_sync(&plan, &copy, &source).is_err());
        assert!(
            source.join("gone.md").exists(),
            "a conflicted plan writes nothing"
        );

        plan.conflicts.clear();
        apply_sync(&plan, &copy, &source).expect("applies");
        assert_eq!(
            std::fs::read_to_string(source.join("deep/new.sh")).expect("reads"),
            "#!/bin/sh\n"
        );
        assert!(!source.join("gone.md").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(source.join("deep/new.sh"))
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755, "mode bits are kept");
        }
    }

    /// F2 O-L1: a write whose file in the copy is gone fails naming the path it failed on.
    #[test]
    fn an_apply_failure_names_the_path() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let (copy, source) = (dir.path().join("copy"), dir.path().join("source"));
        for path in [&copy, &source] {
            std::fs::create_dir_all(path).expect("dir");
        }
        let plan = super::SyncPlan {
            changed: vec!["gone.md".into()],
            conflicts: Vec::new(),
            writes: vec!["gone.md".into()],
            removals: Vec::new(),
        };
        let err = apply_sync(&plan, &copy, &source).expect_err("nothing to copy");
        assert!(
            err.to_string()
                .contains(&copy.join("gone.md").display().to_string()),
            "{err}"
        );
    }

    /// `apply_sync` on its own never writes through a symlink of the source: a write below one
    /// the plan does not remove refuses before anything is removed or written.
    #[cfg(unix)]
    #[test]
    fn apply_sync_refuses_a_write_below_a_symlink_of_the_source() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let (copy, source, outside) = (
            dir.path().join("copy"),
            dir.path().join("source"),
            dir.path().join("outside"),
        );
        for path in [copy.join("sub"), source.clone(), outside.clone()] {
            std::fs::create_dir_all(path).expect("dir");
        }
        std::fs::write(copy.join("sub/new.md"), "new").expect("file");
        std::fs::write(source.join("gone.md"), "old").expect("file");
        std::os::unix::fs::symlink("../outside", source.join("sub")).expect("a symlink");
        let plan = super::SyncPlan {
            changed: vec!["gone.md".into(), "sub/new.md".into()],
            conflicts: Vec::new(),
            writes: vec!["sub/new.md".into()],
            removals: vec!["gone.md".into()],
        };
        assert_eq!(
            super::blocked_writes(&plan, &source).expect("reads"),
            ["sub/new.md"]
        );
        assert!(apply_sync(&plan, &copy, &source).is_err());
        assert!(!outside.join("new.md").exists(), "nothing written outside");
        assert!(source.join("gone.md").exists(), "nothing removed either");
    }
}
