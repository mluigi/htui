//! The supervision every [`TargetChannel`](super::TargetChannel) on this box shares (MOD-44 plan
//! P9): the child is spawned in its own process group (a job object on Windows), stdin is fed
//! from a file at an offset, stdout goes to a tail or a capped file, stderr to a tail, and a
//! deadline or the cap kills the whole group.
//!
//! The stand-in runs its argv through it directly; `docker::cli::DockerCli` runs the `docker`
//! client through it, and owes the kill inside the container itself.

use std::collections::VecDeque;
use std::io::{Seek as _, SeekFrom, Write as _};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::{ChannelError, ExecOutput, ExecSpec, OUTPUT_TAIL, StdinFrom, StdoutTo};

/// How long the pipes are still read after the command itself exited: a daemonised
/// grandchild that inherited them must not turn an exit into a timeout.
pub(crate) const PIPE_GRACE: Duration = Duration::from_secs(1);

/// How long a killed command is waited for before it is abandoned.
pub(crate) const KILL_GRACE: Duration = Duration::from_secs(5);

/// Opens a [`StdinFrom::File`] at its offset, before anything runs; `None` for
/// [`StdinFrom::Null`].
///
/// The file is fed through a pipe, not handed over as the child's descriptor: `git` sizes a
/// regular-file stdin by `fstat` and ignores the offset (`hash-object --stdin` answers
/// "short read"), and a remote channel's stdin is a stream anyway.
pub(crate) fn open_stdin(stdin: &StdinFrom) -> Result<Option<tokio::fs::File>, ChannelError> {
    match stdin {
        StdinFrom::Null => Ok(None),
        StdinFrom::File { path, offset } => {
            let mut file = std::fs::File::open(path)?;
            file.seek(SeekFrom::Start(*offset))?;
            Ok(Some(tokio::fs::File::from_std(file)))
        }
    }
}

/// Copies `from` into the child's stdin and closes it. A child that exits, or closes its
/// stdin, without reading everything is its own answer, so a write error just stops the
/// copy.
async fn feed(from: Option<tokio::fs::File>, to: Option<impl tokio::io::AsyncWrite + Unpin>) {
    if let (Some(mut from), Some(mut to)) = (from, to) {
        let _ = tokio::io::copy(&mut from, &mut to).await;
        let _ = to.shutdown().await;
    }
}

/// Why reading stdout stopped before end of file.
#[derive(Debug)]
pub(crate) enum Stop {
    OverCap(u64),
    Io(std::io::Error),
}

impl Stop {
    pub(crate) fn into_error(self, verb: &'static str) -> ChannelError {
        match self {
            Self::OverCap(cap) => ChannelError::OverCap { verb, cap },
            Self::Io(err) => ChannelError::Io(err),
        }
    }
}

/// Where stdout goes while the command runs.
#[derive(Debug)]
pub(crate) enum Sink {
    Tail {
        tail: TailBuffer,
        seen: u64,
    },
    File {
        file: std::fs::File,
        path: PathBuf,
        cap: u64,
        written: u64,
    },
}

impl Sink {
    /// The sink [`StdoutTo`] asks for; a [`StdoutTo::File`] is created here, `create_new`
    /// and `0600` on Unix, so an existing file is refused before anything runs.
    pub(crate) fn open(stdout: &StdoutTo) -> Result<Self, ChannelError> {
        match stdout {
            StdoutTo::Tail => Ok(Self::Tail {
                tail: TailBuffer::new(OUTPUT_TAIL),
                seen: 0,
            }),
            StdoutTo::File { path, cap } => {
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt as _;
                    options.mode(0o600);
                }
                Ok(Self::File {
                    file: options.open(path)?,
                    path: path.clone(),
                    cap: *cap,
                    written: 0,
                })
            }
        }
    }

    /// Takes one chunk; a file refuses the chunk that would pass its cap.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<(), Stop> {
        let len = chunk.len() as u64;
        match self {
            Self::Tail { tail, seen } => {
                tail.push(chunk);
                *seen += len;
                Ok(())
            }
            Self::File {
                file, cap, written, ..
            } => {
                if *written + len > *cap {
                    return Err(Stop::OverCap(*cap));
                }
                file.write_all(chunk).map_err(Stop::Io)?;
                *written += len;
                Ok(())
            }
        }
    }

    /// The stdout text (empty for a file) and the byte count; a file is flushed and kept.
    pub(crate) fn finish(self, verb: &'static str) -> Result<(String, u64), ChannelError> {
        match self {
            Self::Tail { tail, seen } => Ok((tail.into_string(), seen)),
            Self::File {
                mut file,
                path,
                written,
                ..
            } => match file.flush() {
                Ok(()) => Ok((String::new(), written)),
                Err(err) => {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    Err(Stop::Io(err).into_error(verb))
                }
            },
        }
    }

    /// Drops the sink, removing a file it created.
    pub(crate) fn discard(self) {
        if let Self::File { file, path, .. } = self {
            drop(file);
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Waits for `child` under the spec's deadline while both pipes drain, and turns the end
/// into an answer. Every error path kills the process group and discards the sink.
pub(crate) async fn supervise(
    spec: &ExecSpec,
    child: &mut dyn process_wrap::tokio::ChildWrapper,
    stdin_file: Option<tokio::fs::File>,
    sink: Sink,
) -> Result<ExecOutput, ChannelError> {
    let stdin = child.stdin().take();
    let stdout = child.stdout().take();
    let stderr = child.stderr().take();
    let sink = Mutex::new(sink);
    let err_tail = Mutex::new(TailBuffer::new(OUTPUT_TAIL));
    // Boxed rather than pinned on the stack so that dropping it drops the pipes with it.
    let mut reading = Box::pin(async {
        tokio::try_join!(
            pump(stdout, &sink),
            async {
                read_tail(stderr, &err_tail).await;
                Ok(())
            },
            async {
                feed(stdin_file, stdin).await;
                Ok(())
            }
        )
        .map(|((), (), ())| ())
    });

    let waited = tokio::time::timeout(spec.timeout, async {
        tokio::select! {
            status = child.wait() => Waited::Exited(status, false),
            read = &mut reading => match read {
                Ok(()) => Waited::Exited(child.wait().await, true),
                Err(stop) => Waited::Stopped(stop),
            },
        }
    })
    .await;

    let ended = match waited {
        Ok(Waited::Exited(status, drained)) => {
            let late = if drained {
                Ok(())
            } else {
                tokio::time::timeout(PIPE_GRACE, &mut reading)
                    .await
                    .unwrap_or(Ok(()))
            };
            late.map_err(|stop| stop.into_error(spec.verb))
                .and_then(|()| status.map_err(ChannelError::Io))
        }
        Ok(Waited::Stopped(stop)) => {
            kill_within_grace(child).await;
            Err(stop.into_error(spec.verb))
        }
        Err(_elapsed) => {
            kill_within_grace(child).await;
            Err(ChannelError::TimedOut {
                verb: spec.verb,
                after: spec.timeout,
            })
        }
    };
    drop(reading);
    let sink = sink.into_inner().unwrap_or_else(PoisonError::into_inner);
    let status = match ended {
        Ok(status) => status,
        Err(err) => {
            sink.discard();
            return Err(err);
        }
    };
    let (stdout, stdout_bytes) = sink.finish(spec.verb)?;
    Ok(ExecOutput {
        code: status.code(),
        stdout,
        stderr: err_tail
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .into_string(),
        stdout_bytes,
    })
}

/// How the wait under the deadline ended.
enum Waited {
    /// The command exited; `true` when both pipes had already reached end of file.
    Exited(std::io::Result<std::process::ExitStatus>, bool),
    /// Stdout stopped first: the cap, or a write that failed.
    Stopped(Stop),
}

/// Drains stdout into the sink, stopping at end of file or a pipe error, or failing at the
/// cap. The `std` lock is held for one push and never across an `.await`.
async fn pump(
    reader: Option<impl tokio::io::AsyncRead + Unpin>,
    sink: &Mutex<Sink>,
) -> Result<(), Stop> {
    let Some(mut reader) = reader else {
        return Ok(());
    };
    let mut chunk = vec![0_u8; 8 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => return Ok(()),
            Ok(read) => sink
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(&chunk[..read])?,
        }
    }
}

/// Drains stderr into its tail, stopping at end of file or the first pipe error.
async fn read_tail(reader: Option<impl tokio::io::AsyncRead + Unpin>, tail: &Mutex<TailBuffer>) {
    let Some(mut reader) = reader else {
        return;
    };
    let mut chunk = vec![0_u8; 8 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => tail
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(&chunk[..read]),
        }
    }
}

/// Kills the child's whole group and waits for it, for at most [`KILL_GRACE`].
async fn kill_within_grace(child: &mut dyn process_wrap::tokio::ChildWrapper) {
    if tokio::time::timeout(KILL_GRACE, Box::into_pin(child.kill()))
        .await
        .is_err()
    {
        tracing::warn!(
            "a killed target-channel command was not reaped within the grace; abandoning it"
        );
    }
}

/// The last `cap` bytes pushed through it.
#[derive(Debug)]
pub(crate) struct TailBuffer {
    bytes: VecDeque<u8>,
    cap: usize,
}

impl TailBuffer {
    fn new(cap: usize) -> Self {
        Self {
            bytes: VecDeque::new(),
            cap,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        let keep = chunk.len().min(self.cap);
        self.bytes.extend(&chunk[chunk.len() - keep..]);
        let excess = self.bytes.len().saturating_sub(self.cap);
        self.bytes.drain(..excess);
    }

    fn into_string(self) -> String {
        let mut bytes = Vec::with_capacity(self.bytes.len());
        let (front, back) = self.bytes.as_slices();
        bytes.extend_from_slice(front);
        bytes.extend_from_slice(back);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Builds the command and spawns it supervised, mirroring `htui_orch`'s
/// `isolate::git::spawn_supervised`.
///
/// Unix: a process group, so a kill reaches whatever the command started. Windows:
/// `CREATE_NO_WINDOW` and a job object, with the downgrade to no job object when it is
/// refused (a supervision mode, not a dead command).
pub(crate) fn spawn_supervised(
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
        wrapped.wrap(CreationFlags(PROCESS_CREATION_FLAGS(
            crate::launch::CREATE_NO_WINDOW,
        )));
        wrapped.wrap(JobObject);
        match wrapped.spawn() {
            Ok(child) => Ok(child),
            Err(error) => {
                tracing::warn!(%error, "job object assignment refused; spawning the target-channel command without it");
                let mut wrapped = CommandWrap::from(build()?);
                wrapped.wrap(CreationFlags(PROCESS_CREATION_FLAGS(
                    crate::launch::CREATE_NO_WINDOW,
                )));
                wrapped.spawn()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TailBuffer;

    #[test]
    fn the_tail_keeps_the_last_cap_bytes() {
        let mut tail = TailBuffer::new(4);
        tail.push(b"ab");
        tail.push(b"cdef");
        assert_eq!(tail.into_string(), "cdef");
        let mut tail = TailBuffer::new(4);
        tail.push(b"0123456789");
        tail.push(b"x");
        assert_eq!(tail.into_string(), "789x");
    }
}
