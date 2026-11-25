//! Where a session's agent runs when it is not this box (MOD-44 P19, ANA-42 §7.2's decorator).
//!
//! A run on a target that is not this box (a docker container) still spawns its agent **here**:
//! the process this box starts is a client (`docker exec …`) of the agent that runs there. The
//! adapters stay what they are. A [`SessionSpec`](crate::driver::SessionSpec) whose `place` is set
//! hands the launch it resolved to the place's [`LaunchDecorator`], which answers what this box
//! spawns instead ([`Wrapped::local`]) and how the process on the target is stopped
//! ([`Wrapped::remote`], attached to the [`Spawned`] with
//! [`with_remote`](crate::launch::Spawned::with_remote)).
//!
//! The launch itself is the one recorded for the agent **on the target** (D58's row rules over the
//! target box's `agent_box` row): this box's disk check and `tools::resolve` say nothing about a
//! container, so a placed session never resolves here.
//!
//! A decorator whose transport carries no environment (`ssh`, MOD-131 P20) answers a
//! [`StdinPreamble`] with its wrapped launch: [`spawn_wrapped`] writes it to the client's stdin
//! before the session's first byte, and the helper on the target reads it and applies it.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::docker::escape_controls;
use crate::error::{DriverError, Result};
use crate::launch::{RemoteStop, ResolvedLaunch, Spawned};

/// Where a session's agent (or a command) runs when it is not this box (ANA-42 §7.2's decorator).
pub trait LaunchDecorator: Send + Sync + fmt::Debug {
    /// What it runs in, for sentences: `container htui-run-<run>`.
    fn describe(&self) -> String;

    /// `launch` (a program and paths on the target) as this box spawns it, and how to stop it
    /// there. `cwd` is the working directory on the target.
    ///
    /// `stdin`: the process reads stdin (a session) or end of file (a command).
    ///
    /// # Errors
    /// [`DriverError::Spawn`] when `launch` cannot be carried to the target (a refused name).
    fn wrap(&self, launch: &ResolvedLaunch, cwd: &Path, stdin: bool) -> Result<Wrapped>;

    /// A failure of the transport itself, told from the process's own exit: `Some(sentence)` when
    /// `code` and `stderr` are the client's (a gone container), `None` when they are the process's.
    fn classify(&self, code: Option<i32>, stderr: &str) -> Option<String> {
        let _ = (code, stderr);
        None
    }

    /// The sentence of a session on this target whose relay is missing (MOD-131 P21): docker's
    /// [`relay_not_mounted`] over [`describe`](Self::describe) unless the target says its own.
    fn relay_missing(&self) -> String {
        relay_not_mounted(&self.describe())
    }
}

/// What a [`LaunchDecorator`] answers: the launch this box spawns, where, and the remote stop.
#[derive(Debug)]
pub struct Wrapped {
    /// What this box spawns: the client, with the launch's values in its environment.
    pub local: ResolvedLaunch,
    /// The client's working directory on this box.
    pub local_cwd: PathBuf,
    /// How the process on the target is signalled and killed.
    pub remote: Arc<dyn RemoteStop>,
    /// What [`spawn_wrapped`] writes to the client's stdin before anything else (MOD-131 P20):
    /// `None` for a transport that carries the environment itself (docker's `-e` names).
    pub preamble: Option<StdinPreamble>,
}

/// The [`StdinPreamble`] wire format's version: the `<version>` of its header.
pub const PREAMBLE_VERSION: u32 = 1;

/// The most bytes of JSON a [`StdinPreamble`] carries: 4 MiB.
pub const PREAMBLE_MAX: usize = 4 << 20;

/// The most bytes a [`StdinPreamble`]'s staged files hold, all of them together: 1 MiB.
pub const STAGED_MAX: u64 = 1 << 20;

/// The longest preamble header [`StdinPreamble::read_from`] reads, its newline included.
const HEADER_MAX: usize = 64;

/// The header's first word.
const HEADER_MAGIC: &str = "htui-preamble";

/// How long [`spawn_wrapped`] waits for the client to take its preamble: `ssh`'s
/// `ConnectTimeout=15` plus 5 seconds.
pub const PREAMBLE_WRITE_TIMEOUT: Duration = Duration::from_secs(20);

/// What a process on a target is given **on its stdin** before its session starts (MOD-131 P20),
/// for a transport that carries no environment of its own: the helper on the target reads it, sets
/// it up, and then starts the agent, whose stdin is everything after it.
///
/// On the wire it is `htui-preamble <PREAMBLE_VERSION> <len>\n` followed by exactly `len` bytes of
/// JSON. No value of `env` is ever an argument, on either box.
///
/// `Debug` prints names and paths only, never a value or a file's text.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StdinPreamble {
    /// Set for the process.
    pub env: BTreeMap<String, String>,
    /// Unset before `env` is set (MOD-97's billing strip).
    pub unset: Vec<String>,
    /// Staged on the target before the process starts, removed after it ends (P25).
    pub files: Vec<StagedFile>,
    /// `address` made a symlink to `socket` before the process starts.
    pub link: Option<RelayLink>,
}

/// One file a [`StdinPreamble`] stages on the target: `here`'s text written at `there`.
///
/// `Debug` prints the paths and the text's length, never the text.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StagedFile {
    /// The file on this box, read into `text` by [`StdinPreamble::encode`]; never on the wire.
    /// Empty, the file's `text` is sent as it is.
    #[serde(skip)]
    pub here: PathBuf,
    /// Where the file is staged on the target.
    pub there: String,
    /// The file's text.
    pub text: String,
}

impl fmt::Debug for StagedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StagedFile")
            .field("here", &self.here)
            .field("there", &self.there)
            .field("text_len", &self.text.len())
            .finish()
    }
}

/// The relay's address on the target made a symlink to the socket the process's forward listens
/// on (MOD-131 P24).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RelayLink {
    /// The session's relay address, the symlink.
    pub address: String,
    /// The forward's socket, what the symlink names.
    pub socket: String,
}

impl fmt::Debug for StdinPreamble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StdinPreamble")
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("unset", &self.unset)
            .field("files", &self.files)
            .field("link", &self.link)
            .finish()
    }
}

/// The wire shape of a [`StdinPreamble`], over borrowed fields and the staged texts `encode` read:
/// serialized exactly as the struct's own derive.
#[derive(Serialize)]
struct WirePreamble<'a> {
    env: &'a BTreeMap<String, String>,
    unset: &'a [String],
    files: Vec<WireFile<'a>>,
    link: Option<&'a RelayLink>,
}

#[derive(Serialize)]
struct WireFile<'a> {
    there: &'a str,
    text: &'a str,
}

impl StdinPreamble {
    /// The preamble on the wire: `htui-preamble <PREAMBLE_VERSION> <len>\n`, then `len` bytes of
    /// JSON.
    ///
    /// Reads each staged file's `here` into its `text` first (a file whose `here` is empty sends
    /// its `text`), checking here what the decorator could not on its async task: that it is a
    /// file, and that the staged files hold at most [`STAGED_MAX`] bytes together. Blocking:
    /// callers run it on the blocking pool.
    ///
    /// Every buffer holding a value or a text is sized once, up front, and zeroed on drop: a
    /// buffer that grew would leave copies in the memory it freed (A-L6). The JSON is measured
    /// with a first, counting pass, then written once into the answer, after its header.
    ///
    /// # Errors
    /// For a staged file the read's error, its kind kept, or
    /// [`InvalidData`](std::io::ErrorKind::InvalidData) when it is not a file; each names the
    /// file. [`InvalidData`](std::io::ErrorKind::InvalidData) for staged files past
    /// [`STAGED_MAX`] together, a text that is not UTF-8, or JSON past [`PREAMBLE_MAX`].
    pub fn encode(&self) -> std::io::Result<Zeroizing<Vec<u8>>> {
        let invalid = |why: String| std::io::Error::new(std::io::ErrorKind::InvalidData, why);
        let mut texts: Vec<Zeroizing<String>> = Vec::with_capacity(self.files.len());
        let mut total: u64 = 0;
        for file in &self.files {
            let text = if file.here.as_os_str().is_empty() {
                Zeroizing::new(file.text.clone())
            } else {
                let left = STAGED_MAX.saturating_sub(total);
                let bytes = read_staged(&file.here, left)?;
                let text = std::str::from_utf8(&bytes).map_err(|_| {
                    invalid(format!(
                        "the staged file {} is not UTF-8",
                        escape_controls(&file.here.to_string_lossy())
                    ))
                })?;
                Zeroizing::new(text.to_owned())
            };
            total = total.saturating_add(text.len() as u64);
            if total > STAGED_MAX {
                return Err(invalid(format!(
                    "the staged file {} takes the staged files past {STAGED_MAX} bytes together",
                    escape_controls(&file.here.to_string_lossy())
                )));
            }
            texts.push(text);
        }
        let wire = WirePreamble {
            env: &self.env,
            unset: &self.unset,
            files: self
                .files
                .iter()
                .zip(&texts)
                .map(|(file, text)| WireFile {
                    there: &file.there,
                    text: text.as_str(),
                })
                .collect(),
            link: self.link.as_ref(),
        };
        let mut counted = Counted(0);
        serde_json::to_writer(&mut counted, &wire).map_err(std::io::Error::other)?;
        let len = counted.0;
        if len > PREAMBLE_MAX {
            return Err(invalid(format!(
                "the preamble holds {len} bytes of JSON, past the {PREAMBLE_MAX} allowed"
            )));
        }
        let header = format!("{HEADER_MAGIC} {PREAMBLE_VERSION} {len}\n");
        let mut bytes = Zeroizing::new(Vec::with_capacity(header.len() + len));
        bytes.extend_from_slice(header.as_bytes());
        serde_json::to_writer(&mut *bytes, &wire).map_err(std::io::Error::other)?;
        debug_assert_eq!(bytes.len(), header.len() + len, "both passes wrote alike");
        Ok(bytes)
    }

    /// Reads one preamble from `input` **without reading past it**: the header byte by byte (at
    /// most 64 bytes), then exactly `len` bytes. What follows is the agent's.
    ///
    /// # Errors
    /// A [`preamble_refused`] sentence for another version, a `len` over [`PREAMBLE_MAX`], a
    /// header that is malformed or longer than 64 bytes, a short payload, or malformed JSON.
    pub fn read_from(input: &mut impl std::io::Read) -> std::result::Result<Self, String> {
        let header = read_header(input)?;
        let len = parse_header(&header)?;
        let mut payload = Zeroizing::new(Vec::with_capacity(len));
        input
            .take(len as u64)
            .read_to_end(&mut payload)
            .map_err(|error| preamble_refused(&format!("reading its payload: {error}")))?;
        if payload.len() < len {
            return Err(preamble_refused(&format!(
                "its payload is short: {} of {len} bytes",
                payload.len()
            )));
        }
        // serde's own message can quote a value of the payload (a variable's, a file's text):
        // the refusal names where it stopped and the kind of error, never what it read.
        serde_json::from_slice(&payload).map_err(|error| {
            let kind = match error.classify() {
                serde_json::error::Category::Io => "a read",
                serde_json::error::Category::Syntax => "a syntax",
                serde_json::error::Category::Data => "a data",
                serde_json::error::Category::Eof => "an end-of-input",
            };
            preamble_refused(&format!(
                "its payload is not the JSON expected: {kind} error at line {}, column {}",
                error.line(),
                error.column()
            ))
        })
    }
}

/// A [`std::io::Write`] that keeps nothing and counts the bytes written to it.
struct Counted(usize);

impl std::io::Write for Counted {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The staged file `here` whole, at most `left + 1` bytes of it, into a buffer sized from its
/// length (one byte more, for `read_to_end` to see its end without growing it). Refuses a path
/// that is not a regular file before opening it (a FIFO would block the open), and checks the
/// opened file once more.
fn read_staged(here: &Path, left: u64) -> std::io::Result<Zeroizing<Vec<u8>>> {
    let name = || escape_controls(&here.to_string_lossy());
    let unreadable = |error: std::io::Error| {
        std::io::Error::new(
            error.kind(),
            format!(
                "the staged file {} cannot be read on this box: {error}",
                name()
            ),
        )
    };
    let not_a_file = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("the staged file {} is not a file on this box", name()),
        )
    };
    if !std::fs::metadata(here).map_err(unreadable)?.is_file() {
        return Err(not_a_file());
    }
    let file = std::fs::File::open(here).map_err(unreadable)?;
    let meta = file.metadata().map_err(unreadable)?;
    if !meta.is_file() {
        return Err(not_a_file());
    }
    let room = usize::try_from(meta.len().min(left.saturating_add(1))).unwrap_or(usize::MAX);
    let mut bytes = Zeroizing::new(Vec::with_capacity(room.saturating_add(1)));
    file.take(left.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    Ok(bytes)
}

/// The header line, its newline dropped, read one byte at a time.
fn read_header(input: &mut impl std::io::Read) -> std::result::Result<Vec<u8>, String> {
    let mut header = Vec::with_capacity(HEADER_MAX);
    loop {
        let mut byte = [0u8; 1];
        match input.read(&mut byte) {
            Ok(0) => {
                return Err(preamble_refused(&format!(
                    "its header ends before its newline: `{}`",
                    escape_controls(&String::from_utf8_lossy(&header))
                )));
            }
            Ok(_) if byte[0] == b'\n' => return Ok(header),
            Ok(_) => {
                header.push(byte[0]);
                if header.len() >= HEADER_MAX {
                    return Err(preamble_refused(&format!(
                        "its header runs past {HEADER_MAX} bytes"
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(preamble_refused(&format!("reading its header: {error}"))),
        }
    }
}

/// The payload length a header announces, once its magic and version check out.
fn parse_header(header: &[u8]) -> std::result::Result<usize, String> {
    let text = String::from_utf8_lossy(header);
    let malformed = || {
        preamble_refused(&format!(
            "its header is not `{HEADER_MAGIC} <version> <len>`: `{}`",
            escape_controls(&text)
        ))
    };
    let mut words = text.split(' ');
    let (Some(HEADER_MAGIC), Some(version), Some(len), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(malformed());
    };
    if !version.bytes().all(|b| b.is_ascii_digit()) || !len.bytes().all(|b| b.is_ascii_digit()) {
        return Err(malformed());
    }
    let version: u32 = version.parse().map_err(|_| malformed())?;
    if version != PREAMBLE_VERSION {
        return Err(preamble_refused(&format!(
            "it is version {version}, and this htui reads version {PREAMBLE_VERSION}: install the \
             same htui on both boxes"
        )));
    }
    match len.parse::<usize>() {
        Ok(len) if len <= PREAMBLE_MAX => Ok(len),
        _ => Err(preamble_refused(&format!(
            "its payload of {} bytes is past the {PREAMBLE_MAX} allowed",
            escape_controls(len)
        ))),
    }
}

/// The sentence of a preamble the helper on the target refused (MOD-131 P34): `why` says what is
/// wrong with it.
#[must_use]
pub fn preamble_refused(why: &str) -> String {
    format!("the session's stdin preamble was refused: {why}")
}

/// A directory of this box mounted on the target: `here` on this box is `there` on the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedDir {
    /// The path on this box.
    pub here: PathBuf,
    /// The same directory as the target sees it.
    pub there: PathBuf,
}

/// How an agent on the target reaches this box's MCP relay: the helper binary it starts and the
/// address that helper dials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayView {
    /// The helper's path on the target.
    pub binary: String,
    /// The relay's address on the target.
    pub address: String,
}

/// What a target gives a run's sessions (M2's `RunHost::session`).
#[derive(Clone, Debug)]
pub struct TargetSession {
    /// How a launch is carried to the target.
    pub decorator: Arc<dyn LaunchDecorator>,
    /// The run's directory for CLI config files, when the target mounts one.
    pub mcp_dir: Option<MountedDir>,
    /// How the target reaches the relay, when it is mounted.
    pub relay: Option<RelayView>,
}

/// One session's place: the decorator, the launch recorded on the target box for this agent (D58's
/// row rules), and the CLI config directory.
///
/// `PartialEq` compares the decorator by identity (`Arc::ptr_eq`), because
/// [`SessionSpec`](crate::driver::SessionSpec) derives `Eq` and a decorator has no value to
/// compare. `Debug` names the decorator by [`LaunchDecorator::describe`]; the launch's own `Debug`
/// redacts every value.
#[derive(Clone)]
pub struct SessionPlace {
    /// How the launch is carried to the target.
    pub decorator: Arc<dyn LaunchDecorator>,
    /// The launch recorded for this agent on the target; `None` when it was never probed there.
    pub launch: Option<ResolvedLaunch>,
    /// Where a CLI session's MCP config file is written (`here`) and named (`there`) (P25).
    pub mcp_dir: Option<MountedDir>,
}

impl PartialEq for SessionPlace {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.decorator, &other.decorator)
            && self.launch == other.launch
            && self.mcp_dir == other.mcp_dir
    }
}

impl Eq for SessionPlace {}

impl fmt::Debug for SessionPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionPlace")
            .field("decorator", &self.decorator.describe())
            .field("launch", &self.launch)
            .field("mcp_dir", &self.mcp_dir)
            .finish()
    }
}

/// The sentence of a placed session whose agent has no launch recorded on the target.
#[must_use]
pub fn not_probed_on_target(target: &str) -> String {
    format!(
        "the agent has no launch recorded in {target}: probe the agent on this target, then run \
         the step again"
    )
}

/// The sentence of a session on a target that does not mount `htui`'s MCP relay.
#[must_use]
pub fn relay_not_mounted(target: &str) -> String {
    format!(
        "htui's MCP relay is not mounted in {target}, so the agent there cannot reach htui's \
         tools: remove the run's container and run the step again"
    )
}

/// The launch a placed session starts from: the place's recorded launch, or
/// [`not_probed_on_target`] when there is none.
pub(crate) fn placed_launch(place: &SessionPlace) -> Result<ResolvedLaunch> {
    place
        .launch
        .clone()
        .ok_or_else(|| DriverError::Spawn(not_probed_on_target(&place.decorator.describe())))
}

/// Spawns a session's `launch`: here in `spec.cwd` when the spec has no place, else wrapped by the
/// place's decorator (`stdin` read), spawned here, with the remote stop attached.
///
/// # Errors
/// The decorator's `wrap` error, or [`crate::launch::spawn`]'s.
pub(crate) async fn spawn_session(
    launch: &ResolvedLaunch,
    spec: &crate::driver::SessionSpec,
) -> Result<Spawned> {
    match &spec.place {
        None => crate::launch::spawn(launch, &spec.cwd).await,
        Some(place) => spawn_wrapped(place.decorator.wrap(launch, &spec.cwd, true)?).await,
    }
}

/// Spawns a [`Wrapped`] launch here with its remote stop attached, then writes its preamble, if
/// any, to the client's stdin before anything else (MOD-131 P21).
///
/// The preamble is encoded first, on the blocking pool, so a staged file that cannot be read fails
/// before anything is spawned. A client that has ended before it read its preamble is not an error
/// here: its exit and stderr say why, as for any spawn.
///
/// # Errors
/// [`DriverError::Spawn`] when the preamble cannot be encoded, when the client takes no preamble
/// within [`PREAMBLE_WRITE_TIMEOUT`] (the client is killed, its stderr tail in the sentence), or
/// when the write fails; [`crate::launch::spawn`]'s error.
pub async fn spawn_wrapped(wrapped: Wrapped) -> Result<Spawned> {
    spawn_wrapped_within(wrapped, PREAMBLE_WRITE_TIMEOUT).await
}

/// [`spawn_wrapped`] with the write's deadline given, for tests.
pub(crate) async fn spawn_wrapped_within(wrapped: Wrapped, deadline: Duration) -> Result<Spawned> {
    let Wrapped {
        local,
        local_cwd,
        remote,
        preamble,
    } = wrapped;
    let bytes = match preamble {
        None => None,
        Some(preamble) => Some(
            crate::contained::spawn_blocking(move || preamble.encode())
                .await
                .map_err(|error| {
                    DriverError::Transport(format!("encoding the stdin preamble: {error}"))
                })?
                .map_err(|error| {
                    DriverError::Spawn(format!("the session's stdin preamble: {error}"))
                })?,
        ),
    };
    let mut spawned = crate::launch::spawn(&local, &local_cwd)
        .await?
        .with_remote(remote);
    let Some(bytes) = bytes else {
        return Ok(spawned);
    };
    let failure = match tokio::time::timeout(deadline, spawned.write_stdin(&bytes)).await {
        Ok(Ok(())) => return Ok(spawned),
        Ok(Err(error)) => error,
        Err(_) => DriverError::Spawn(format!(
            "the session's client took no stdin preamble within {} s: {}",
            deadline.as_secs_f32(),
            escape_controls(&spawned.stderr_tail().join(" | "))
        )),
    };
    if let Err(error) = spawned.kill_tree().await {
        tracing::warn!(%error, "the client that took no preamble did not die cleanly");
    }
    Err(failure)
}

/// A decorator for tests whose target is this box (MOD-44 P35).
#[cfg(all(feature = "test-support", unix))]
pub mod testkit {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, PoisonError};

    use super::{LaunchDecorator, Wrapped};
    use crate::driver::DriverFuture;
    use crate::error::{DriverError, Result};
    use crate::launch::{RemoteStop, ResolvedLaunch, StopSignal};

    /// The wrapper every [`Hop`] launch runs under: plan P21's session wrapper itself
    /// ([`SESSION_WRAPPER`](crate::docker::launch::SESSION_WRAPPER), MOD-44 R1 A-L4). `$0` is
    /// `htui-session`, `$1` the token, `$2` how many names follow to unset, then the command.
    ///
    /// A hop runs it with its pid files in a directory of its own instead of `/tmp`, as the fake
    /// docker maps them into each container.
    pub const WRAPPER: &str = crate::docker::launch::SESSION_WRAPPER;

    /// The wrappers' fixed pid file prefix inside a container.
    const PID_PREFIX: &str = "/tmp/htui-exec-";

    /// A hop's directory for its wrappers' pid files (and the kill marks), removed with the last
    /// hop or remote holding it.
    #[derive(Debug)]
    struct PidDir(PathBuf);

    impl PidDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("htui-hop-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("create the hop's pid directory");
            Self(dir)
        }

        /// `script` with the fixed pid file prefix moved into this directory.
        fn script(&self, script: &str) -> String {
            script.replace(PID_PREFIX, &format!("{}/htui-exec-", self.0.display()))
        }

        fn pid_file(&self, token: &str) -> PathBuf {
            self.0.join(format!("htui-exec-{token}.pid"))
        }
    }

    impl Drop for PidDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One [`Hop::wrap`] call, as the decorator was handed it.
    #[derive(Debug, Clone)]
    pub struct HopWrap {
        /// The launch the adapter resolved.
        pub launch: ResolvedLaunch,
        /// The working directory on the "target".
        pub cwd: PathBuf,
        /// Whether the process reads stdin.
        pub stdin: bool,
        /// The token naming the wrapper's pid file.
        pub token: String,
    }

    #[derive(Debug, Default)]
    struct Calls {
        wraps: Vec<HopWrap>,
        signals: Vec<StopSignal>,
        kills: usize,
    }

    /// A [`LaunchDecorator`] whose target is this box: every launch runs as `setsid -w sh -c
    /// WRAPPER …`, so the command leads its own session and group exactly as a `docker exec`'d
    /// one does, and its pid is in the same file.
    ///
    /// Its remote records every `signal` and `kill`. A `signal` is **only** recorded: real signal
    /// delivery is the live docker suite's. A `kill` is a real group kill through the docker
    /// channel's `KILL_SCRIPT`.
    #[derive(Debug)]
    pub struct Hop {
        calls: Arc<Mutex<Calls>>,
        pids: Arc<PidDir>,
    }

    impl Default for Hop {
        fn default() -> Self {
            Self {
                calls: Arc::default(),
                pids: Arc::new(PidDir::new()),
            }
        }
    }

    impl Hop {
        /// A hop with nothing recorded.
        #[must_use]
        pub fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
            self.calls.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Every wrap so far, oldest first.
        #[must_use]
        pub fn wraps(&self) -> Vec<HopWrap> {
            self.calls().wraps.clone()
        }

        /// Every remote signal so far, oldest first.
        #[must_use]
        pub fn signals(&self) -> Vec<StopSignal> {
            self.calls().signals.clone()
        }

        /// How many remote kills have started.
        #[must_use]
        pub fn kills(&self) -> usize {
            self.calls().kills
        }

        /// The pid the last wrap's wrapper recorded, while its pid file exists.
        #[must_use]
        pub fn inner_pid(&self) -> Option<u32> {
            let token = self.calls().wraps.last()?.token.clone();
            std::fs::read_to_string(self.pids.pid_file(&token))
                .ok()?
                .trim()
                .parse()
                .ok()
        }
    }

    impl LaunchDecorator for Hop {
        fn describe(&self) -> String {
            "hop on this box".to_owned()
        }

        fn wrap(&self, launch: &ResolvedLaunch, cwd: &Path, stdin: bool) -> Result<Wrapped> {
            let token = uuid::Uuid::new_v4().to_string();
            let wrapper = self.pids.script(WRAPPER);
            let script = if stdin {
                wrapper
            } else {
                format!("exec </dev/null\n{wrapper}")
            };
            let mut args: Vec<String> = ["-w", "sh", "-c", &script, "htui-session", &token]
                .map(str::to_owned)
                .into();
            args.push(launch.env_remove.len().to_string());
            args.extend(launch.env_remove.iter().cloned());
            args.push(launch.command.clone());
            args.extend(launch.args.iter().cloned());
            self.calls().wraps.push(HopWrap {
                launch: launch.clone(),
                cwd: cwd.to_path_buf(),
                stdin,
                token: token.clone(),
            });
            Ok(Wrapped {
                local: ResolvedLaunch {
                    command: "setsid".to_owned(),
                    args,
                    env: launch.env.clone(),
                    env_remove: Vec::new(),
                },
                local_cwd: cwd.to_path_buf(),
                remote: Arc::new(HopRemote {
                    token,
                    calls: Arc::clone(&self.calls),
                    pids: Arc::clone(&self.pids),
                }),
                preamble: None,
            })
        }
    }

    /// A [`Hop`] launch's remote stop.
    #[derive(Debug)]
    struct HopRemote {
        token: String,
        calls: Arc<Mutex<Calls>>,
        pids: Arc<PidDir>,
    }

    impl RemoteStop for HopRemote {
        fn signal(&self, signal: StopSignal) -> DriverFuture<'_, ()> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .signals
                .push(signal);
            Box::pin(async { Ok(()) })
        }

        fn kill(&self) -> DriverFuture<'_, ()> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .kills += 1;
            Box::pin(async move {
                let mut command = tokio::process::Command::new("sh");
                command
                    .arg("-c")
                    .arg(self.pids.script(crate::docker::channel::KILL_SCRIPT))
                    .arg("htui-kill")
                    .arg(&self.token)
                    .stdin(std::process::Stdio::null())
                    .kill_on_drop(true);
                let output =
                    tokio::time::timeout(crate::docker::channel::KILL_TIMEOUT, command.output())
                        .await
                        .map_err(|_| DriverError::Transport("the hop kill timed out".to_owned()))?
                        .map_err(|error| {
                            DriverError::Transport(format!("the hop kill: {error}"))
                        })?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err(DriverError::Transport(format!(
                        "the hop kill exited {}: {}",
                        output.status,
                        String::from_utf8_lossy(&output.stderr).trim()
                    )))
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Nowhere;

    impl LaunchDecorator for Nowhere {
        fn describe(&self) -> String {
            "nowhere".to_owned()
        }

        fn wrap(&self, _launch: &ResolvedLaunch, _cwd: &Path, _stdin: bool) -> Result<Wrapped> {
            Err(DriverError::Spawn("nowhere".to_owned()))
        }
    }

    fn place(decorator: &Arc<dyn LaunchDecorator>) -> SessionPlace {
        SessionPlace {
            decorator: Arc::clone(decorator),
            launch: None,
            mcp_dir: None,
        }
    }

    /// A staged file is read into a buffer sized from its length (A-L6): one that grew would
    /// leave copies of the text in the memory it freed, which nothing zeroes.
    #[test]
    fn a_staged_file_is_read_into_a_buffer_sized_up_front() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let here = tmp.path().join("mcp.json");
        std::fs::write(&here, "y".repeat(10_000)).expect("write");
        let bytes = read_staged(&here, STAGED_MAX).expect("reads");
        assert_eq!(bytes.len(), 10_000);
        assert_eq!(bytes.capacity(), 10_001, "sized once, never grown");
    }

    /// The preamble's bytes are serialized into one buffer sized to the JSON's exact length
    /// (A-L6): no intermediate buffer grows, and none is left to drop unzeroed.
    #[test]
    fn the_encoded_preamble_is_sized_up_front() {
        let mut preamble = StdinPreamble::default();
        for n in 0..200 {
            preamble
                .env
                .insert(format!("VAR_{n}"), format!("value \"{n}\"\n").repeat(50));
        }
        let bytes = preamble.encode().expect("encodes");
        assert_eq!(bytes.capacity(), bytes.len());
        let read = StdinPreamble::read_from(&mut &bytes[..]).expect("reads back");
        assert_eq!(read, preamble);
    }

    #[test]
    fn places_are_equal_by_the_decorators_identity() {
        let one: Arc<dyn LaunchDecorator> = Arc::new(Nowhere);
        let two: Arc<dyn LaunchDecorator> = Arc::new(Nowhere);
        assert_eq!(place(&one), place(&one));
        assert_ne!(place(&one), place(&two));
    }

    #[test]
    fn a_place_without_a_launch_is_not_probed_on_its_target() {
        let one: Arc<dyn LaunchDecorator> = Arc::new(Nowhere);
        match placed_launch(&place(&one)) {
            Err(DriverError::Spawn(message)) => {
                assert_eq!(message, not_probed_on_target("nowhere"));
                assert!(message.contains("nowhere"), "{message}");
            }
            other => panic!("expected a spawn error, got {other:?}"),
        }
    }

    #[test]
    fn the_default_classify_claims_nothing() {
        assert_eq!(
            Nowhere.classify(Some(125), "Error: No such container"),
            None
        );
    }

    #[test]
    fn the_sentences_name_the_target() {
        assert!(relay_not_mounted("container c").contains("container c"));
        assert!(not_probed_on_target("container c").contains("container c"));
    }

    #[test]
    fn the_default_relay_missing_is_relay_not_mounted() {
        assert_eq!(Nowhere.relay_missing(), relay_not_mounted("nowhere"));
    }

    /// A remote stop that does nothing: the deadline case's child is local.
    #[derive(Debug)]
    struct NoRemote;

    impl RemoteStop for NoRemote {
        fn signal(
            &self,
            _signal: crate::launch::StopSignal,
        ) -> crate::driver::DriverFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }

        fn kill(&self) -> crate::driver::DriverFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    /// A client that never reads its stdin, handed a preamble well past a pipe's buffer, is
    /// killed at the deadline, and the error carries its stderr.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_client_that_takes_no_preamble_is_killed_at_the_deadline() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let pid_file = tmp.path().join("pid");
        let script = format!(
            "echo $$ > '{}'; echo htui-stuck-on-purpose >&2; exec sleep 30",
            pid_file.display()
        );
        let mut preamble = StdinPreamble::default();
        preamble.env.insert("BIG".to_owned(), "x".repeat(256 << 10));
        let wrapped = Wrapped {
            local: ResolvedLaunch {
                command: "sh".to_owned(),
                args: vec!["-c".to_owned(), script],
                env: BTreeMap::new(),
                env_remove: Vec::new(),
            },
            local_cwd: tmp.path().to_path_buf(),
            remote: Arc::new(NoRemote),
            preamble: Some(preamble),
        };
        let started = std::time::Instant::now();
        let result = spawn_wrapped_within(wrapped, Duration::from_secs(1)).await;
        let elapsed = started.elapsed();
        match result {
            Err(DriverError::Spawn(message)) => {
                assert!(message.contains("htui-stuck-on-purpose"), "{message}");
                assert!(message.contains("preamble"), "{message}");
            }
            Err(other) => panic!("expected a spawn error, got {other:?}"),
            Ok(_) => panic!("a client that reads nothing cannot take a 256 KiB preamble"),
        }
        assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");
        let pid = std::fs::read_to_string(&pid_file).expect("the child recorded its pid");
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
        let state = stat
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(')')
                    .map(|(_, rest)| rest.trim().to_owned())
            })
            .and_then(|rest| rest.chars().next());
        assert!(
            matches!(state, None | Some('Z' | 'X')),
            "the client is still running: {state:?}"
        );
    }
}
