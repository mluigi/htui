//! MOD-44 M2 P29b: a private copy on this box of a target's committed tree, for excerpts.
//!
//! Excerpts read a repo through a synchronous reader that opens the head of every file it
//! scores, so reading a target's tree file by file would be one exec per file. [`ChannelSnapshots`]
//! instead brings the tree over once per `(run, commit)`: `git -C <dir> rev-parse HEAD` names the
//! commit, which keys the cache `<scratch>/snapshots/<run>/<commit>`; on a miss
//! `git -C <dir> archive --format=tar <commit>` is written to a file on this box, capped at
//! [`SNAPSHOT_CAP`], and unpacked on the blocking pool.
//!
//! **The unpack** keeps regular files and directories only, at `0600` and `0700`; links and
//! devices are skipped. An absolute path, a drive letter or a `..` component refuses the whole
//! archive (the path rule of `htui-agent`'s installer, copied, since that is private code there).
//! Since nothing but files and directories is ever written, no entry can reach outside the copy.
//!
//! **The cache.** A copy is unpacked beside its key and renamed into place when whole, so a crash
//! or a refusal leaves no half copy under the key. Each run keeps its [`KEPT_SNAPSHOTS`] most
//! recently used copies and drops older ones once a new copy is in place and no caller still holds
//! a [`TreeSnapshot`] on them; [`ChannelTargets`](super::ops::ChannelTargets)' `release` removes
//! the run's directory ([`snapshots_dir`]).
//!
//! **What it misses.** The copy is the committed `HEAD`: an in-place step's uncommitted edits are
//! not in it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use htui_agent::target_channel::{ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel};
use htui_core::model::RunId;

use super::bundle::is_full_hash;
use super::isolate::{not_under_root, relative_to};
use super::ops::{OpsFuture, TreeSnapshot, TreeSnapshots};
use super::util::{Quarantine, ScratchDir, escape_controls, git_in, last_stderr_line};
use crate::isolate::git::{TRANSFER_TIMEOUT, VERB_TIMEOUT};

/// The most bytes one snapshot's archive may hold: 256 MiB.
pub const SNAPSHOT_CAP: u64 = 256 * 1024 * 1024;

/// MOD-44 R1 O-M4: how many copies a run keeps, the most recently used.
pub const KEPT_SNAPSHOTS: usize = 4;

/// The directory on this box that holds `run`'s snapshots: `<scratch>/snapshots/<run>`.
#[must_use]
pub fn snapshots_dir(scratch: &Path, run: RunId) -> PathBuf {
    scratch.join("snapshots").join(run.to_string())
}

// One named function per sentence (plan P36).

/// The committed tree of `dir` on the target could not be copied to this box, because `why`.
#[must_use]
pub fn snapshot_failed(dir: &str, why: &str) -> String {
    format!("the committed tree of {dir} could not be copied to this box: {why}")
}

/// Per-run snapshot coordination: per-commit creation locks, LRU order, active holds, and pending
/// evictions.
#[derive(Default)]
struct CacheState {
    /// One lock per commit, so concurrent callers at one commit (a fan-out's candidates) make
    /// one archive between them.
    making: BTreeMap<String, Arc<tokio::sync::Mutex<()>>>,
    /// Cached commits in least-recently-used to most-recently-used order.
    recent: VecDeque<String>,
    /// Active [`SnapshotLease`] holds per commit.
    active: BTreeMap<String, usize>,
    /// Commits evicted from [`Self::recent`] that wait for `active == 0` before their directory
    /// is removed.
    pending_evict: BTreeSet<String>,
}

/// Shared state between [`ChannelSnapshots`] and every live [`SnapshotLease`].
struct SnapshotCache {
    dir: PathBuf,
    state: Mutex<CacheState>,
}

impl SnapshotCache {
    /// The lock of `commit`'s copy.
    fn lock_of(&self, commit: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(state.making.entry(commit.to_owned()).or_default())
    }

    /// Records a hit or newly placed copy for `commit`, takes an active lease on it, and returns
    /// any idle commits past [`KEPT_SNAPSHOTS`] ready for eviction.
    ///
    /// Drops `lock_guard` before releasing `self.state` so any [`SnapshotLease::drop`] running
    /// after `self.state` unlocks cannot miss the wake-up window on `try_lock`.
    fn record_use_and_pin(
        self: &Arc<Self>,
        commit: &str,
        lock_guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> (TreeSnapshot, Vec<String>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.pending_evict.remove(commit);
        if let Some(pos) = state.recent.iter().position(|entry| entry == commit) {
            state.recent.remove(pos);
        }
        state.recent.push_back(commit.to_owned());
        *state.active.entry(commit.to_owned()).or_insert(0) += 1;

        let mut victims = Vec::new();
        while state.recent.len() > KEPT_SNAPSHOTS {
            if let Some(victim) = state.recent.pop_front() {
                state.pending_evict.insert(victim.clone());
                if state.active.get(&victim).copied().unwrap_or(0) == 0 {
                    victims.push(victim);
                }
            }
        }
        for pending in &state.pending_evict {
            if state.active.get(pending).copied().unwrap_or(0) == 0
                && !victims.iter().any(|victim| victim == pending)
            {
                victims.push(pending.clone());
            }
        }
        drop(lock_guard);
        let lease = Arc::new(SnapshotLease {
            cache: Arc::clone(self),
            commit: commit.to_owned(),
        });
        (
            TreeSnapshot::with_hold(self.dir.join(commit), lease),
            victims,
        )
    }

    /// If `commit` is idle and pending eviction, claims its removal and returns `(key, trash,
    /// lock_guard)` so the caller can atomically rename `key` out of the cache keyspace while
    /// holding `lock_guard`. Otherwise drops `lock_guard` before unlocking `self.state`.
    fn take_eviction_while_locked<'a>(
        &self,
        commit: &str,
        lock_guard: tokio::sync::MutexGuard<'a, ()>,
    ) -> Option<(PathBuf, PathBuf, tokio::sync::MutexGuard<'a, ()>)> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let active = state.active.get(commit).copied().unwrap_or(0);
        if active == 0 && state.pending_evict.remove(commit) {
            let key = self.dir.join(commit);
            let tag = uuid::Uuid::now_v7().simple();
            let trash = self.dir.join(format!(".{commit}.{tag}.evict"));
            Some((key, trash, lock_guard))
        } else {
            drop(lock_guard);
            None
        }
    }

    /// Synchronously renames and removes `commit` if it is idle and pending eviction.
    fn evict_sync_with_lock(&self, commit: &str, lock_guard: tokio::sync::MutexGuard<'_, ()>) {
        let Some((key, trash, lock_guard)) = self.take_eviction_while_locked(commit, lock_guard)
        else {
            return;
        };
        let renamed = std::fs::rename(&key, &trash);
        drop(lock_guard);
        match renamed {
            Ok(()) => {
                if let Err(err) = std::fs::remove_dir_all(&trash)
                    && err.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(
                        dir = %trash.display(),
                        %err,
                        "an older snapshot could not be removed"
                    );
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(
                    dir = %key.display(),
                    %err,
                    "an older snapshot could not be removed"
                );
            }
        }
    }
}

/// Active reader hold for one commit's directory in [`SnapshotCache`].
struct SnapshotLease {
    cache: Arc<SnapshotCache>,
    commit: String,
}

impl fmt::Debug for SnapshotLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotLease")
            .field("commit", &self.commit)
            .finish_non_exhaustive()
    }
}

impl Drop for SnapshotLease {
    fn drop(&mut self) {
        let should_evict = {
            let mut state = self
                .cache
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let remaining = match state.active.get_mut(&self.commit) {
                Some(count) if *count > 1 => {
                    *count -= 1;
                    *count
                }
                Some(_) => {
                    state.active.remove(&self.commit);
                    0
                }
                None => 0,
            };
            remaining == 0 && state.pending_evict.contains(&self.commit)
        };
        if !should_evict {
            return;
        }
        let lock = self.cache.lock_of(&self.commit);
        let Ok(lock_guard) = lock.try_lock() else {
            return;
        };
        self.cache.evict_sync_with_lock(&self.commit, lock_guard);
    }
}

/// Ensures a per-commit async lock released on error or cancellation still checks for any
/// pending eviction that became idle while the lock was held.
struct HeldCommit<'a> {
    cache: &'a SnapshotCache,
    commit: String,
    lock: Option<tokio::sync::MutexGuard<'a, ()>>,
}

impl<'a> HeldCommit<'a> {
    fn finish(mut self, cache: &Arc<SnapshotCache>) -> (TreeSnapshot, Vec<String>) {
        let lock_guard = self.lock.take().expect("lock is held until finish");
        cache.record_use_and_pin(&self.commit, lock_guard)
    }
}

impl Drop for HeldCommit<'_> {
    fn drop(&mut self) {
        if let Some(lock_guard) = self.lock.take() {
            self.cache.evict_sync_with_lock(&self.commit, lock_guard);
        }
    }
}

/// [`TreeSnapshots`] over one run's [`TargetChannel`] (P29b).
pub struct ChannelSnapshots {
    channel: Arc<dyn TargetChannel>,
    root: PathBuf,
    cap: u64,
    cache: Arc<SnapshotCache>,
}

impl fmt::Debug for ChannelSnapshots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelSnapshots")
            .field("channel", &self.channel.describe())
            .field("root", &self.root)
            .field("dir", &self.cache.dir)
            .field("cap", &self.cap)
            .finish_non_exhaustive()
    }
}

impl ChannelSnapshots {
    /// `run`'s snapshots over `channel`: `root` is the target's run root as the paths handed in
    /// name it (every argv is relative to it), and the copies go under
    /// [`snapshots_dir`]`(scratch, run)`. The cap is [`SNAPSHOT_CAP`].
    #[must_use]
    pub fn new(channel: Arc<dyn TargetChannel>, run: RunId, root: PathBuf, scratch: &Path) -> Self {
        let dir = snapshots_dir(scratch, run);
        let state = CacheState {
            making: BTreeMap::new(),
            recent: existing_snapshots(&dir),
            active: BTreeMap::new(),
            pending_evict: BTreeSet::new(),
        };
        Self {
            channel,
            root,
            cap: SNAPSHOT_CAP,
            cache: Arc::new(SnapshotCache {
                dir,
                state: Mutex::new(state),
            }),
        }
    }

    /// The most bytes an archive may hold.
    #[must_use]
    pub const fn with_cap(mut self, cap: u64) -> Self {
        self.cap = cap;
        self
    }

    /// Best-effort removal of evicted snapshot directories, synchronized per commit so a
    /// concurrent caller that holds or just re-used `victim` never loses its directory.
    async fn evict(&self, victims: &[String]) {
        for victim in victims {
            let lock = self.cache.lock_of(victim);
            let lock_guard = lock.lock().await;
            let Some((key, trash, lock_guard)) =
                self.cache.take_eviction_while_locked(victim, lock_guard)
            else {
                continue;
            };
            let renamed = tokio::fs::rename(&key, &trash).await;
            drop(lock_guard);
            match renamed {
                Ok(()) => {
                    if let Err(err) = tokio::fs::remove_dir_all(&trash).await
                        && err.kind() != std::io::ErrorKind::NotFound
                    {
                        tracing::warn!(
                            dir = %trash.display(),
                            %err,
                            "an older snapshot could not be removed"
                        );
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    tracing::warn!(
                        dir = %key.display(),
                        %err,
                        "an older snapshot could not be removed"
                    );
                }
            }
        }
    }

    async fn exec(
        &self,
        dir: &str,
        verb: &'static str,
        argv: Vec<String>,
        stdout: StdoutTo,
        timeout: std::time::Duration,
    ) -> Result<ExecOutput, String> {
        let spec = ExecSpec {
            verb,
            argv,
            stdin: StdinFrom::Null,
            stdout,
            timeout,
        };
        self.channel
            .exec(&spec)
            .await
            .map_err(|err| snapshot_failed(dir, &escape_controls(&err.to_string())))
    }

    async fn snapshot_of(&self, dir: &str) -> Result<TreeSnapshot, String> {
        let rel = relative_to(&self.root, Path::new(dir))
            .ok_or_else(|| not_under_root(Path::new(dir)))?;
        let out = self
            .exec(
                dir,
                "git rev-parse",
                git_in(&rel, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]),
                StdoutTo::Tail,
                VERB_TIMEOUT,
            )
            .await?;
        if !out.ok() {
            return Err(snapshot_failed(
                dir,
                &format!(
                    "HEAD names no commit: {}",
                    escape_controls(&last_stderr_line(&out))
                ),
            ));
        }
        let commit = out.stdout.trim().to_owned();
        if !is_full_hash(&commit) {
            let got: String = commit.chars().take(80).collect();
            return Err(snapshot_failed(
                dir,
                &format!("HEAD is not a commit hash: {}", escape_controls(&got)),
            ));
        }

        let lock = self.cache.lock_of(&commit);
        let held = HeldCommit {
            cache: &self.cache,
            commit: commit.clone(),
            lock: Some(lock.lock().await),
        };
        let key = self.cache.dir.join(&commit);
        let cached = tokio::fs::metadata(&key)
            .await
            .is_ok_and(|meta| meta.is_dir());
        if !cached {
            make_private_dir(&self.cache.dir, true).map_err(|err| {
                snapshot_failed(dir, &format!("{}: {err}", self.cache.dir.display()))
            })?;
            let tag = uuid::Uuid::now_v7().simple();
            let scratch = Quarantine::with_dir(
                self.cache.dir.join(format!(".{commit}.{tag}.tar")),
                self.cache.dir.join(format!(".{commit}.{tag}")),
            );
            let out = self
                .exec(
                    dir,
                    "git archive",
                    git_in(&rel, &["archive", "--format=tar", &commit]),
                    StdoutTo::File {
                        path: scratch.path().to_path_buf(),
                        cap: self.cap,
                    },
                    TRANSFER_TIMEOUT,
                )
                .await?;
            if !out.ok() {
                return Err(snapshot_failed(
                    dir,
                    &format!(
                        "git archive failed: {}",
                        escape_controls(&last_stderr_line(&out))
                    ),
                ));
            }

            let tar = scratch.path().to_path_buf();
            let Some(hold) = scratch.dir_hold() else {
                return Err(snapshot_failed(dir, "the unpack has no directory"));
            };
            let done = key.clone();
            let made = tokio::task::spawn_blocking(move || unpack_into_place(&tar, &hold, &done))
                .await
                .map_err(|err| format!("the unpack did not finish: {err}"))
                .and_then(|made| made);
            drop(scratch);
            made.map_err(|why| snapshot_failed(dir, &why))?;
        }
        let (snapshot, victims) = held.finish(&self.cache);
        self.evict(&victims).await;
        Ok(snapshot)
    }
}

/// Lists existing commit snapshot directories under `dir`, oldest first.
fn existing_snapshots(dir: &Path) -> VecDeque<String> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return VecDeque::new();
    };
    let mut entries: Vec<(std::time::SystemTime, String)> = read
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !is_full_hash(&name) {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_dir() {
                return None;
            }
            let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((modified, name))
        })
        .collect();
    entries
        .sort_by(|(at_a, name_a), (at_b, name_b)| at_a.cmp(at_b).then_with(|| name_a.cmp(name_b)));
    entries.into_iter().map(|(_, name)| name).collect()
}

impl TreeSnapshots for ChannelSnapshots {
    fn snapshot<'a>(&'a self, dir: &'a str) -> OpsFuture<'a, Result<TreeSnapshot, String>> {
        Box::pin(self.snapshot_of(dir))
    }
}

/// Unpacks `tar` into `part`'s directory and renames it to `key`; on the blocking pool.
fn unpack_into_place(tar: &Path, part: &ScratchDir, key: &Path) -> Result<(), String> {
    let part = part.path();
    unpack(tar, part)?;
    std::fs::rename(part, key).map_err(|err| {
        format!(
            "{} could not be moved to {}: {err}",
            part.display(),
            key.display()
        )
    })
}

/// The safe unpack of P29b: `tar`'s regular files and directories into `into`, which it creates,
/// at `0600` and `0700`; links, devices and every other kind are skipped. A path the rule of
/// [`safe_target`] refuses refuses the whole archive.
fn unpack(tar: &Path, into: &Path) -> Result<(), String> {
    make_private_dir(into, false).map_err(|err| format!("{}: {err}", into.display()))?;
    let file = std::fs::File::open(tar).map_err(|err| format!("{}: {err}", tar.display()))?;
    let mut archive = tar::Archive::new(BufReader::new(file));
    let entries = archive
        .entries()
        .map_err(|err| format!("the archive cannot be read: {err}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|err| format!("an archive entry is damaged: {err}"))?;
        let kind = entry.header().entry_type();
        // `git archive` heads every tar with one; it carries the commit id and no file.
        if kind.is_pax_global_extensions() {
            continue;
        }
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let target = safe_target(into, &name)?;
        if kind.is_dir() {
            make_private_dir(&target, true).map_err(|err| write_failed(&name, &err))?;
        } else if kind.is_file() {
            if target == into {
                return Err(format!(
                    "`{}` names the snapshot itself as a file",
                    escape_controls(&name)
                ));
            }
            if let Some(parent) = target.parent() {
                make_private_dir(parent, true).map_err(|err| write_failed(&name, &err))?;
            }
            write_private_file(&target, &mut entry).map_err(|err| write_failed(&name, &err))?;
        }
        // Links, devices, fifos and anything else: skipped, never written.
    }
    Ok(())
}

fn write_failed(name: &str, err: &std::io::Error) -> String {
    format!("`{}` could not be written: {err}", escape_controls(name))
}

/// `into.join(entry)`, or the refusal: an absolute path, a drive letter or a `..` component.
///
/// A copy of `htui-agent`'s `install::archive::safe_target` rule. The split is on both
/// separators, so `sub\..\..\x` is refused on every box, and an empty remainder (`./`) is `into`
/// itself.
fn safe_target(into: &Path, entry: &str) -> Result<PathBuf, String> {
    let refuse = |why: &str| format!("`{}` {why}", escape_controls(entry));
    if entry.starts_with('/') || entry.starts_with('\\') {
        return Err(refuse("is an absolute path"));
    }
    if entry.chars().nth(1) == Some(':') {
        return Err(refuse("names a volume rather than an entry"));
    }
    let mut relative = PathBuf::new();
    for part in entry.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return Err(refuse("climbs out of the tree it is being written into")),
            name => relative.push(name),
        }
    }
    let target = into.join(relative);
    if !target.starts_with(into) {
        return Err(refuse("lands outside the tree it is being written into"));
    }
    Ok(target)
}

/// Makes `dir` (and, when `recursive`, its missing parents) at `0700` on Unix; an existing
/// directory is fine when `recursive`.
fn make_private_dir(dir: &Path, recursive: bool) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Writes a new file at `path` (`0600` on Unix) from `body`; an existing one is an error.
fn write_private_file(path: &Path, body: &mut impl Read) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut out = options.open(path)?;
    std::io::copy(body, &mut out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::safe_target;

    #[test]
    fn safe_target_refuses_absolute_volume_and_climbing_paths() {
        let into = Path::new("/s");
        assert_eq!(safe_target(into, "a/b").expect("fine"), into.join("a/b"));
        assert_eq!(safe_target(into, "./").expect("itself"), into);
        for bad in ["/etc/x", "\\x", "C:x", "../x", "a/../../x", "a\\..\\x"] {
            assert!(safe_target(into, bad).is_err(), "{bad}");
        }
    }
}
