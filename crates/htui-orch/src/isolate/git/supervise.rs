//! The `supervise` topic of `git`.

use super::*;

/// Runs `op`, retrying it on [`RETRY_BACKOFF`]'s schedule while [`is_lock_error`] says the failure
/// was somebody else holding a `.lock` file (plan D39).
///
/// Every git **write** goes through this — the five writing verbs, [`create_branch`] and
/// [`copy_range`]; reads do not, and neither does `diff`, which is one. Each failed attempt is logged at `warn` with its classification, so a `git`
/// whose wording drifts shows up as a run of warnings rather than as silence.
///
/// # Errors
/// Whatever `op` returned on its last attempt.
pub async fn with_retry<T, F, Fut>(verb: &'static str, mut op: F) -> Result<T, IsolateError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, IsolateError>>,
{
    let mut attempt = 0;
    loop {
        match op().await {
            Ok(value) => return Ok(value),
            Err(err) if attempt < RETRY_BACKOFF.len() && is_lock_error(&err) => {
                tracing::warn!(
                    verb,
                    attempt,
                    %err,
                    "a git lock was held; sleeping before the next attempt"
                );
                tokio::time::sleep(RETRY_BACKOFF[attempt]).await;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Plan D160 (R-26): a verb that changes the primary runs on its own task and is awaited through
/// the handle, so dropping the caller's future (a preempted or abandoned walk) drops only the
/// `JoinHandle` and lets the child finish: its `kill_on_drop` handle lives on the task.
///
/// `worktree add` and `worktree remove` stay attached; they touch only scratch trees and the
/// administrative area.
///
/// # Errors
/// Whatever `work` returned, or [`IsolateError::Git`] when its task panicked or was cancelled.
pub(super) async fn detached<T: Send + 'static>(
    verb: &'static str,
    work: impl Future<Output = Result<T, IsolateError>> + Send + 'static,
) -> Result<T, IsolateError> {
    tokio::spawn(work)
        .await
        .map_err(|join| IsolateError::Git(format!("git {verb}: its task failed: {join}")))?
}

/// Runs one synchronous `gix` or filesystem call on the blocking pool.
///
/// Every async caller of this file's `gix` half and of `isolate/copy.rs` goes through here with
/// owned paths, which is what keeps a `gix::Repository` — `Send` and not `Sync` — from ever being
/// alive across an `.await` (blueprint H-17), and a status walk over a large tree from stalling a
/// runtime worker. A task that panicked or was cancelled is a [`IsolateError::Git`], never a
/// panic in the caller.
///
/// # Errors
/// Whatever `task` returned, or [`IsolateError::Git`] when it did not finish.
pub(crate) async fn blocking<T, F>(task: F) -> Result<T, IsolateError>
where
    F: FnOnce() -> Result<T, IsolateError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(task).await {
        Ok(result) => result,
        Err(err) => Err(IsolateError::Git(format!(
            "a blocking git task did not finish: {err}"
        ))),
    }
}

/// The leading ASCII digits of `text` as a number, or `None` when it starts with none.
pub(super) fn leading_u32(text: &str) -> Option<u32> {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The line of `stderr` that says a `.lock` file was in the way, if any (plan D39, source 2).
///
/// Three wordings, all produced on this box under `LC_ALL=C`: a ref lock on `worktree add`
/// (`fatal: cannot lock ref 'refs/heads/htui/<step>': Unable to create '<git_dir>/refs/heads/…
/// .lock': File exists.`, exit 255), an `index.lock` on `reset --hard` (`fatal: Unable to create
/// '<git_dir>/index.lock': File exists.`, exit 128) and one inside `merge` (`error: Unable to
/// write index.`, exit **1** — the conflict status, blueprint H-8).
///
/// The ref lock is recognised by its `Unable to create '….lock': File exists` clause, not by
/// `cannot lock ref`: git prints that prefix for a directory/file ref conflict too
/// (`cannot lock ref 'refs/heads/htui/x': 'refs/heads/htui' exists`), which no sleep resolves.
#[must_use]
pub fn lock_signature(stderr: &str) -> Option<&str> {
    stderr.lines().map(str::trim_end).find(|line| {
        (line.contains("Unable to create '") && line.contains(".lock': File exists"))
            || line.contains("Unable to write index")
    })
}

/// `gix`'s own lock contention, behind [`create_branch`]'s `cannot create refs/heads/…: ` prefix:
/// `gix-lock`'s `PermanentlyLocked` (`gix-lock-24.0.0/src/acquire.rs:49-52`) or `gix-ref`'s
/// `LockAcquire` (`gix-ref-0.67.1/src/store/file/transaction/prepare.rs:487`).
pub(super) fn gix_lock_signature(text: &str) -> bool {
    text.starts_with("cannot create refs/heads/")
        && ((text.contains("The lock for resource '") && text.contains("could not be obtained"))
            || text.contains("A lock could not be obtained for reference"))
}

/// Whether `err` is worth sleeping over (plan D39).
///
/// Two sources, as D39 names them: `gix`'s own lock errors, which `gix_lock_signature`
/// recognises (`gix` acquires with `Fail::Immediately` and never retries for us), and the `git`
/// CLI's, which [`lock_signature`] recognises. Exact shapes only: a bare `.lock` or `cannot lock`
/// substring also matches a ref directory/file conflict or any line that names `Cargo.lock`, and
/// retrying those three times only delays a failure that is permanent.
///
/// A [`IsolateError::Refused`] is **never** one, even though a conflict path list can perfectly
/// well contain `Cargo.lock`: a refusal is a decision, not a collision. A timed-out verb is never
/// one either — the budget already elapsed once and a retry would spend it again.
#[must_use]
pub fn is_lock_error(err: &IsolateError) -> bool {
    match err {
        IsolateError::Refused(_) => false,
        IsolateError::Git(text) => {
            !text.contains("timed out")
                && (lock_signature(text).is_some() || gix_lock_signature(text))
        }
        // `gix::lock` surfaces a held lock as `AlreadyExists` when it surfaces it as `io` at all.
        IsolateError::Io(err) => err.kind() == std::io::ErrorKind::AlreadyExists,
    }
}

/// One pipe's capture: a tail for everything but `diff`'s stdout, which keeps its head — as text
/// for the patch, as bytes for the names (MOD-9 D130).
#[derive(Debug)]
pub(super) enum Sink {
    Tail(TailBuffer),
    Head(HeadBuffer),
    HeadBytes(HeadBuffer),
}

impl Sink {
    pub(super) fn push(&mut self, chunk: &[u8]) {
        match self {
            Self::Tail(tail) => tail.push(chunk),
            Self::Head(head) | Self::HeadBytes(head) => head.push(chunk),
        }
    }

    /// The capture as text; a byte head is decoded lossily with no truncation marker (MOD-9
    /// D130), since nothing reads it as text.
    pub(super) fn into_string(self) -> String {
        match self {
            Self::Tail(tail) => tail.into_string(),
            Self::Head(head) => head.into_string(),
            Self::HeadBytes(head) => String::from_utf8_lossy(&head.into_bytes().0).into_owned(),
        }
    }

    /// MOD-9 D130: the capture's bytes and whether a head dropped any; a tail does not record
    /// what it dropped and reports `false`.
    pub(super) fn into_bytes(self) -> (Vec<u8>, bool) {
        match self {
            Self::Tail(tail) => (tail.bytes.into(), false),
            Self::Head(head) | Self::HeadBytes(head) => head.into_bytes(),
        }
    }
}

/// Drains `reader` into `tail`, stopping at end of stream or at the first pipe error.
///
/// Into a shared buffer rather than a returned one, so that a read abandoned after the verb exited
/// ([`PIPE_GRACE`]) still leaves behind everything it had read. The `std` lock is held for one
/// `push` and never across an `.await`.
pub(super) async fn read_tail(
    reader: Option<impl tokio::io::AsyncRead + Unpin>,
    tail: &std::sync::Mutex<Sink>,
) {
    let Some(mut reader) = reader else {
        return;
    };
    let mut chunk = vec![0_u8; 8 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => tail
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(&chunk[..read]),
        }
    }
}

/// The text a shared capture holds.
pub(super) fn into_string(tail: std::sync::Mutex<Sink>) -> String {
    into_sink(tail).into_string()
}

/// MOD-9 D130: the capture a shared sink holds, undecoded.
pub(super) fn into_sink(tail: std::sync::Mutex<Sink>) -> Sink {
    tail.into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Kills a supervised child's whole group and waits for it — for at most [`KILL_GRACE`].
///
/// Shared with `verify.rs`. A child that is not reaped in time is abandoned with a warning: the
/// caller has already decided it is over, and a `wait()` that never returns must not take the
/// verb, or the run, with it.
pub(crate) async fn kill_within_grace(
    child: &mut dyn process_wrap::tokio::ChildWrapper,
    what: &'static str,
) {
    if tokio::time::timeout(KILL_GRACE, Box::into_pin(child.kill()))
        .await
        .is_err()
    {
        tracing::warn!(
            what,
            "a killed child was not reaped within the grace; abandoning it"
        );
    }
}

/// Builds the wrapped command and spawns it, mirroring `launch.rs:1106-1164` verb for verb.
///
/// Unix: a process group, so a kill reaches a hook `git` started. Windows: `CREATE_NO_WINDOW` and
/// a job object, with the same refused-job-object downgrade `launch.rs` takes — a supervision
/// mode, not a dead verb.
pub(super) fn spawn_supervised(
    build: impl Fn() -> std::io::Result<tokio::process::Command>,
) -> std::io::Result<Box<dyn process_wrap::tokio::ChildWrapper>> {
    use process_wrap::tokio::CommandWrap;

    #[cfg(unix)]
    {
        let mut wrapped = CommandWrap::from(build()?);
        wrapped.wrap(process_wrap::tokio::ProcessGroup::leader());
        wrapped.spawn()
    }

    #[cfg(windows)]
    {
        use process_wrap::tokio::{CreationFlags, JobObject};
        use windows::Win32::System::Threading::PROCESS_CREATION_FLAGS;

        let mut wrapped = CommandWrap::from(build()?);
        wrapped.wrap(CreationFlags(PROCESS_CREATION_FLAGS(CREATE_NO_WINDOW)));
        wrapped.wrap(JobObject);
        match wrapped.spawn() {
            Ok(child) => Ok(child),
            Err(error) => {
                tracing::warn!(%error, "job object assignment refused; spawning the verb without it");
                let mut wrapped = CommandWrap::from(build()?);
                wrapped.wrap(CreationFlags(PROCESS_CREATION_FLAGS(CREATE_NO_WINDOW)));
                wrapped.spawn()
            }
        }
    }
}
