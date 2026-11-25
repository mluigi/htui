//! `htui target-session -- <argv…>` (MOD-131 M2 plan P26): the helper an agent session on an ssh
//! target runs under.
//!
//! The session wrapper on the target starts this hidden verb from the uploaded `htui`, with the
//! client's stdin as its own. It reads one [`StdinPreamble`] from stdin, **and not a byte past
//! it**, sets the session up, starts the agent with everything after the preamble as the agent's
//! stdin, waits for it, cleans up and exits with the agent's code:
//!
//! 1. `SIGINT` and `SIGTERM` are held by a handler of the helper's own that records the signal in
//!    a flag as it lands (never ignored, which the agent would inherit), so a signal to the group
//!    reaches the agent and the helper outlives it;
//! 2. the preamble is read through a duplicate of fd 0 (no buffering); a refusal exits 125. Every
//!    path it names must be absolute, never climb with `..`, and sit under the run's session
//!    directory (`.htui`: the relay address's directory, else the one above the staged files);
//!    a preamble naming any other is refused before anything is made;
//! 3. each staged file goes in a memfd the helper holds (close-on-exec, so the agent does not
//!    inherit it), and its path becomes a symlink to `/proc/<helper pid>/fd/<n>`; where
//!    `memfd_create` fails (or off Linux) it is a regular file, mode `0600`. Missing directories
//!    below the session directory are made `0700`; a missing session directory is a failure;
//! 4. the session's relay address becomes a symlink to its process's forward (a link at
//!    `<address>.<pid>.tmp` renamed over it);
//! 5. a held signal that arrived before this point ends the helper with 128 + it, and the agent
//!    never starts;
//! 6. the agent starts with the login's environment minus the preamble's `unset` names and htui's
//!    own variables (`HTUI_OWN_ENV`), plus the preamble's `env`. A held signal that landed after
//!    step 5 but before the agent existed never reached it, so the helper sends it on as soon as
//!    the agent is started (one that also reached the agent arrives twice, microseconds after
//!    its `exec`, before it can have a handler of its own);
//! 7. once it ends (or when the setup fails, or a signal stopped it before the agent), the
//!    staged files and the directories made for them below the session directory's own entries
//!    go, the memfds close and the forward's socket goes. The relay address stays (session ids
//!    are never reused), and so does `cfg`, which the run's sessions share: the run's release
//!    removes both.
//!
//! It writes nothing to stdout, ever: stdout is the agent's protocol. Its own failures are one
//! `htui-exec: <sentence>` line on stderr, as the session wrapper's are: 125 when the preamble
//! is refused or the session cannot be set up, 127 when the program is not found, 126 when it
//! cannot be started. It is dispatched before any subscriber, keyring, store or cache.
//!
//! [`StdinPreamble`]: htui_agent::placement::StdinPreamble

/// How `htui target-session` ends when the agent did not exit 0: the code the process exits with.
/// `main` prints nothing for it (the agent's stderr, or the helper's own `htui-exec:` line, already
/// said why) and it never reaches Sentry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetSessionExit(pub u8);

impl TargetSessionExit {
    /// The process's exit code.
    #[must_use]
    pub const fn code(&self) -> u8 {
        self.0
    }
}

impl core::fmt::Display for TargetSessionExit {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "the session ended with exit code {}", self.0)
    }
}

impl std::error::Error for TargetSessionExit {}

/// Exit 125: the preamble was refused, or the session could not be set up; the agent never ran.
pub const SETUP_FAILED: u8 = 125;
/// Exit 126: the agent's program could not be started.
pub const CANNOT_START: u8 = 126;
/// Exit 127: the agent's program was not found.
pub const NOT_FOUND: u8 = 127;

/// The sentence off unix.
pub const UNIX_ONLY: &str = "target-session runs on Linux only";

/// Prints `htui-exec: <sentence>` on stderr and answers `code`.
fn refuse(code: u8, sentence: &str) -> TargetSessionExit {
    eprintln!("htui-exec: {sentence}");
    TargetSessionExit(code)
}

/// The whole verb: the preamble, the session's setup, the agent, the cleanup.
///
/// # Errors
/// [`TargetSessionExit`] with the agent's non-zero code (128 + its signal when one ended it), or
/// with 125, 126 or 127 for the helper's own failures (see the module docs).
#[cfg(not(unix))]
pub async fn run(argv: Vec<String>) -> Result<(), TargetSessionExit> {
    let _ = argv;
    Err(refuse(CANNOT_START, UNIX_ONLY))
}

/// The whole verb: the preamble, the session's setup, the agent, the cleanup.
///
/// # Errors
/// [`TargetSessionExit`] with the agent's non-zero code (128 + its signal when one ended it), or
/// with 125, 126 or 127 for the helper's own failures (see the module docs).
#[cfg(unix)]
pub async fn run(argv: Vec<String>) -> Result<(), TargetSessionExit> {
    unix::run(argv).await
}

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io::Write as _;
    use std::os::fd::AsFd as _;
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
    use std::path::{Component, Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use htui_agent::docker::escape_controls;
    use htui_agent::placement::{RelayLink, StagedFile, StdinPreamble, preamble_refused};
    use htui_agent::ssh::host::SESSION_DIR;
    use signal_hook::consts::{SIGINT, SIGTERM};

    use super::{CANNOT_START, NOT_FOUND, SETUP_FAILED, TargetSessionExit, refuse};

    /// What the helper made on the target, and the forward's socket: all removed when it drops,
    /// on every way out once the preamble is accepted.
    struct Made {
        /// The run's session directory every path of the preamble sits under (`None` when the
        /// preamble names no path). Nothing at or above it is made, and none of its own entries
        /// (`cfg`) is removed: the run's sessions share them, and the run's release removes them.
        session: Option<PathBuf>,
        /// Each staged path and the identity of what was put there: only that is removed.
        staged: Vec<(PathBuf, (u64, u64))>,
        /// The directories made for the staged paths below the session directory's own
        /// entries, outermost first.
        dirs: Vec<PathBuf>,
        /// The memfds the staged links name, held open until the agent ends.
        memfds: Vec<File>,
        /// The forward's socket, this process's alone.
        socket: Option<PathBuf>,
    }

    impl Made {
        fn new(session: Option<PathBuf>, link: Option<&RelayLink>) -> Self {
            Self {
                session,
                staged: Vec::new(),
                dirs: Vec::new(),
                memfds: Vec::new(),
                socket: link.map(|link| PathBuf::from(&link.socket)),
            }
        }
    }

    impl Drop for Made {
        /// Removes what was made: the staged paths still holding what was put there, then the
        /// directories made for them (innermost first, only when empty), then the memfds and the
        /// socket.
        fn drop(&mut self) {
            for (path, identity) in &self.staged {
                if std::fs::symlink_metadata(path)
                    .is_ok_and(|meta| (meta.dev(), meta.ino()) == *identity)
                {
                    let _ = std::fs::remove_file(path);
                }
            }
            for dir in self.dirs.iter().rev() {
                let _ = std::fs::remove_dir(dir);
            }
            self.memfds.clear();
            if let Some(socket) = &self.socket {
                let _ = std::fs::remove_file(socket);
            }
        }
    }

    pub(super) async fn run(argv: Vec<String>) -> Result<(), TargetSessionExit> {
        let Some((program, args)) = argv.split_first() else {
            return Err(refuse(SETUP_FAILED, "no program to run"));
        };
        let stop = hold_signals();
        let preamble = read_preamble()
            .await
            .map_err(|sentence| refuse(SETUP_FAILED, &sentence))?;
        let session = confine(&preamble).map_err(|sentence| refuse(SETUP_FAILED, &sentence))?;

        // Removed on every way out; the held signals stay held until the process ends, so a stop
        // cannot end its cleanup.
        let mut made = Made::new(session, preamble.link.as_ref());
        set_up(&preamble, &mut made).map_err(|sentence| refuse(SETUP_FAILED, &sentence))?;
        if let Some(signal) = caught(&stop) {
            // Stopped before the agent started: it never does, and the session ends as one
            // the signal ended.
            return Err(TargetSessionExit(128 + signal));
        }

        let mut command = tokio::process::Command::new(program);
        command.args(args);
        for name in &preamble.unset {
            command.env_remove(name);
        }
        for name in htui_core::secret::HTUI_OWN_ENV {
            command.env_remove(name);
        }
        command.envs(&preamble.env);
        let outcome = match command.spawn() {
            Ok(mut child) => {
                pass_on(&stop, &child);
                child.wait().await.map_err(|error| {
                    refuse(
                        CANNOT_START,
                        &format!("cannot wait for {}: {error}", escape_controls(program)),
                    )
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(refuse(
                NOT_FOUND,
                &format!("{}: not found", escape_controls(program)),
            )),
            Err(error) => Err(refuse(
                CANNOT_START,
                &format!("cannot start {}: {error}", escape_controls(program)),
            )),
        };

        drop(made);
        let status = outcome?;
        match exit_code(status) {
            0 => Ok(()),
            code => Err(TargetSessionExit(code)),
        }
    }

    /// The code the helper passes on: the agent's, or 128 + the signal that ended it.
    fn exit_code(status: std::process::ExitStatus) -> u8 {
        use std::os::unix::process::ExitStatusExt as _;
        let code = status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .unwrap_or(1);
        u8::try_from(code).unwrap_or(1)
    }

    /// The preamble, read through a duplicate of fd 0 on the blocking pool: no buffer reads past
    /// it, so what follows is the agent's.
    async fn read_preamble() -> Result<StdinPreamble, String> {
        let stdin = std::io::stdin()
            .as_fd()
            .try_clone_to_owned()
            .map_err(|error| preamble_refused(&format!("cannot take stdin: {error}")))?;
        let mut stdin = File::from(stdin);
        tokio::task::spawn_blocking(move || StdinPreamble::read_from(&mut stdin))
            .await
            .map_err(|error| preamble_refused(&format!("the read did not finish: {error}")))?
    }

    /// Stages the files and links the relay address, recording in `made` what it made.
    fn set_up(preamble: &StdinPreamble, made: &mut Made) -> Result<(), String> {
        for file in &preamble.files {
            stage(file, made)?;
        }
        if let Some(link) = &preamble.link {
            relink(link)?;
        }
        Ok(())
    }

    /// The run's session directory, with every path the preamble names checked to sit under it
    /// (MOD-131 M2 F3 H-L5): the relay address's directory when there is a link, else the
    /// innermost [`SESSION_DIR`] above the first staged file. Each path must be absolute and
    /// never climb with `..`; the session directory must be a [`SESSION_DIR`]. `None` when the
    /// preamble names no path. Checked before anything is made, so a refusal makes nothing and
    /// removes nothing.
    fn confine(preamble: &StdinPreamble) -> Result<Option<PathBuf>, String> {
        let mut paths: Vec<(&str, &str)> = Vec::new();
        if let Some(link) = &preamble.link {
            paths.push(("relay address", &link.address));
            paths.push(("relay socket", &link.socket));
        }
        paths.extend(
            preamble
                .files
                .iter()
                .map(|file| ("staged file", file.there.as_str())),
        );
        for (what, path) in &paths {
            plain(what, path)?;
        }
        let Some((what, first)) = paths.first() else {
            return Ok(None);
        };
        let first = Path::new(first);
        let session = if preamble.link.is_some() {
            first.parent()
        } else {
            first
                .ancestors()
                .skip(1)
                .find(|dir| dir.file_name().is_some_and(|name| name == SESSION_DIR))
        };
        let Some(session) =
            session.filter(|dir| dir.file_name().is_some_and(|name| name == SESSION_DIR))
        else {
            return Err(preamble_refused(&format!(
                "its {what} {} is not in a run's session directory (`{SESSION_DIR}`)",
                escape_controls(&first.to_string_lossy())
            )));
        };
        for (what, path) in &paths[1..] {
            let path = Path::new(path);
            if !path.starts_with(session) || path == session {
                return Err(preamble_refused(&format!(
                    "its {what} {} is not under the run's session directory {}",
                    escape_controls(&path.to_string_lossy()),
                    escape_controls(&session.to_string_lossy())
                )));
            }
        }
        Ok(Some(session.to_path_buf()))
    }

    /// Refuses a path that is not absolute or climbs with `..`.
    fn plain(what: &str, path: &str) -> Result<(), String> {
        let shown = || escape_controls(path);
        if !Path::new(path).is_absolute() {
            return Err(preamble_refused(&format!(
                "its {what} {} is not an absolute path",
                shown()
            )));
        }
        if Path::new(path)
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(preamble_refused(&format!(
                "its {what} {} climbs out with `..`",
                shown()
            )));
        }
        Ok(())
    }

    /// One staged file: a link into a memfd, else a `0600` file.
    fn stage(file: &StagedFile, made: &mut Made) -> Result<(), String> {
        let there = Path::new(&file.there);
        let shown = || escape_controls(&file.there);
        let (Some(parent), Some(name)) = (there.parent(), there.file_name()) else {
            return Err(preamble_refused(&format!(
                "its staged file {} names no file",
                shown()
            )));
        };
        make_dirs(parent, made)
            .map_err(|error| format!("cannot make the directory of {}: {error}", shown()))?;
        let tmp = sibling(there, "tmp");
        let _ = std::fs::remove_file(&tmp);
        match memfd(name, &file.text) {
            Some((memfd, fd)) => {
                let target = format!("/proc/{}/fd/{fd}", std::process::id());
                std::os::unix::fs::symlink(&target, &tmp)
                    .map_err(|error| format!("cannot link {}: {error}", shown()))?;
                made.memfds.push(memfd);
            }
            None => write_private(&tmp, &file.text)
                .map_err(|error| format!("cannot write {}: {error}", shown()))?,
        }
        let placed = std::fs::symlink_metadata(&tmp)
            .and_then(|meta| std::fs::rename(&tmp, there).map(|()| meta))
            .map_err(|error| {
                let _ = std::fs::remove_file(&tmp);
                format!("cannot stage {}: {error}", shown())
            })?;
        made.staged
            .push((there.to_path_buf(), (placed.dev(), placed.ino())));
        Ok(())
    }

    /// `<path>.<pid>.<what>`: a temporary name beside `path`, this process's own.
    fn sibling(path: &Path, what: &str) -> PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{}.{what}", std::process::id()));
        PathBuf::from(name)
    }

    /// Makes `dir` and its missing ancestors below the session directory `0700`, recording each
    /// it made below the session directory's own entries (H-L4: `cfg`, made by whichever session
    /// came first, is never removed by one, so another that found it there can still stage
    /// into it). A missing session directory is an error: the run's open makes it, never a
    /// session.
    fn make_dirs(dir: &Path, made: &mut Made) -> std::io::Result<()> {
        let session = made.session.as_deref();
        let mut missing = Vec::new();
        let mut at = Some(dir);
        while let Some(path) = at {
            if path.as_os_str().is_empty() || std::fs::symlink_metadata(path).is_ok() {
                break;
            }
            if Some(path) == session {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "the run's session directory is missing",
                ));
            }
            missing.push(path.to_path_buf());
            at = path.parent();
        }
        for path in missing.into_iter().rev() {
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) if path.parent() != session => made.dirs.push(path),
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// A new file at `path`, mode `0600`, holding `text`; removed again when the text cannot be
    /// written (H-L3).
    fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.flush())
            .inspect_err(|_| {
                let _ = std::fs::remove_file(path);
            })
    }

    /// A close-on-exec memfd holding `text`, and its descriptor's number; `None` where there is
    /// none (or `HTUI_TEST_NO_MEMFD=1` under `testkit`).
    #[cfg(target_os = "linux")]
    fn memfd(name: &std::ffi::OsStr, text: &str) -> Option<(File, i32)> {
        use std::os::fd::AsRawFd as _;

        #[cfg(feature = "testkit")]
        if std::env::var_os("HTUI_TEST_NO_MEMFD").is_some_and(|value| value == "1") {
            return None;
        }
        let fd = rustix::fs::memfd_create(name, rustix::fs::MemfdFlags::CLOEXEC).ok()?;
        let mut file = File::from(fd);
        file.write_all(text.as_bytes()).ok()?;
        let raw = file.as_raw_fd();
        Some((file, raw))
    }

    /// Off Linux there is no memfd: the file is written.
    #[cfg(not(target_os = "linux"))]
    fn memfd(_name: &std::ffi::OsStr, _text: &str) -> Option<(File, i32)> {
        None
    }

    /// The relay address made a symlink to the socket: a link beside it renamed over it.
    fn relink(link: &RelayLink) -> Result<(), String> {
        let address = Path::new(&link.address);
        let tmp = sibling(address, "tmp");
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(&link.socket, &tmp)
            .and_then(|()| std::fs::rename(&tmp, address))
            .map_err(|error| {
                let _ = std::fs::remove_file(&tmp);
                format!(
                    "cannot link the relay address {}: {error}",
                    escape_controls(&link.address)
                )
            })
    }

    /// `SIGINT` and `SIGTERM` held by a handler of this process that stores the signal's number
    /// in the flag it answers the moment the signal lands (MOD-131 M2 F3 H-M1): a handler, not
    /// `SIG_IGN`, so the agent starts at the default and still gets them, and a flag, not a
    /// listener woken later by the runtime's driver, so a signal that landed is seen at once. One
    /// that cannot be registered is skipped: that signal ends the helper as before.
    fn hold_signals() -> Arc<AtomicUsize> {
        let stop = Arc::new(AtomicUsize::new(0));
        for number in [SIGINT, SIGTERM] {
            if let Ok(value) = usize::try_from(number) {
                let _ = signal_hook::flag::register_usize(number, Arc::clone(&stop), value);
            }
        }
        stop
    }

    /// The number of the held signal that landed last, if one did.
    fn caught(stop: &AtomicUsize) -> Option<u8> {
        u8::try_from(stop.load(Ordering::SeqCst))
            .ok()
            .filter(|number| *number != 0)
    }

    /// Sends the agent a held signal that landed after the check before its spawn (H-M1): one that
    /// landed before the agent existed never reached it.
    fn pass_on(stop: &AtomicUsize, child: &tokio::process::Child) {
        use rustix::process::{Pid, Signal, kill_process};

        let Some(number) = caught(stop) else {
            return;
        };
        let signal = if i32::from(number) == SIGINT {
            Signal::INT
        } else {
            Signal::TERM
        };
        let pid = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .and_then(Pid::from_raw);
        if let Some(pid) = pid {
            let _ = kill_process(pid, signal);
        }
    }
}
