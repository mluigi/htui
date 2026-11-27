//! The ssh side of a box's ssh targets (MOD-131 plan P7, P10, P23, P24, P27, P28): each run's
//! directory on the remote, this box's `htui` uploaded there as the helper, and each session's
//! place. The docker twin is [`DockerHost`](crate::docker::container::DockerHost).
//!
//! A run's place is `htui-runs/<run>` under the remote's login directory, holding the marker
//! [`RUN_MARKER`] (`{"server", "driver", "run", "target"}`) that names who made it; MOD-132's
//! clones go below it.
//!
//! With [`SshHost::with_sessions`] (M2) a run also has `htui-runs/<run>/.htui` ([`SESSION_DIR`],
//! mode `0700`), where its sessions' processes record their groups and sockets, and every open
//! sweeps the groups of the processes this one no longer holds
//! ([`RUN_SWEEP_SCRIPT`](super::launch::RUN_SWEEP_SCRIPT)). The first open of a run in a process
//! also finds the runs a crashed process of this server left on the same target, so the engine's
//! sweep can release them.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use htui_core::model::{BoxId, RunId, TargetBinding, TargetId};
use sha2::{Digest as _, Sha256};

use super::channel::SshChannel;
use super::cli::{SOCKET_PATH_MAX, SshCli};
use super::launch::{
    ContainerHop, LiveTokens, SshLauncher, SweepMode, sweep_command, sweep_mark_command,
};
use super::{
    SshDest, SshLocator, escape_controls, helper_upload_corrupt, ssh_failed, ssh_home_refused,
    ssh_not_linux, ssh_run_path_too_long, target_unreachable_from,
};
use crate::docker::container::{RelaySource, make_private_dir};
use crate::docker::{HELPER_PATH, no_helper};
use crate::placement::{MountedDir, RelayView, TargetSession};
use crate::probe::ProbeEnv;
use crate::shell::quote;
use crate::target_channel::{
    ChannelError, ExecOutput, ExecSpec, StdinFrom, StdoutTo, TargetChannel,
};

/// How long one small ssh call of [`SshHost`] may take (a `mkdir`, a hash, a marker).
pub const SSH_TIMEOUT: Duration = Duration::from_secs(120);

/// How long the helper's upload may take (plan P7).
pub const UPLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// The directory under the login directory that holds each run's place: MOD-132's `RUNS_DIR`.
pub const RUNS_DIR: &str = "htui-runs";

/// The marker in a run's directory that names the server, the driving box, the run and the
/// target that made it (plan P10), as JSON.
pub const RUN_MARKER: &str = ".htui-run";

/// This process's own executable on Linux: a link that reads the image this process runs, even
/// after the file on disk was replaced or removed ([`HelperBinary::this_binary`]).
const THIS_EXE: &str = "/proc/self/exe";

/// Where the uploaded helpers live, relative to the login directory: one directory per version
/// and hash (plan P7).
pub const HELPER_DIR: &str = ".cache/htui/helper";

/// Every exec's working directory: the login directory, the remote `$HOME` (plan P3).
const LOGIN_DIR: &str = ".";

/// Prints `$1`'s sha256 line when it is an executable file; exits [`ABSENT`] when it is not one
/// (not there, or not executable), and the hash command's own failure otherwise.
const HASH_SCRIPT: &str = r#"test -x "$1" || exit 3; sha256sum "$1""#;

/// [`HASH_SCRIPT`]'s exit for a helper that is not there as an executable.
const ABSENT: i32 = 3;

/// Writes stdin to `$1` through a partial file in the same directory, made executable, then
/// moved into place, its directory made first (plan P7).
///
/// It first removes the partial files (`<name>.part.*`) in that directory older than the upload
/// deadline (10 minutes, [`UPLOAD_TIMEOUT`]): an upload killed past it (`SIGKILL`, which no trap
/// sees) left them. Its own partial file goes on any exit or `HUP`/`INT`/`TERM` before the move.
const UPLOAD_SCRIPT: &str = r#"d=${1%/*}; mkdir -p "$d" || exit
find "$d" -maxdepth 1 -type f -name "${1##*/}.part.*" -mmin +10 -exec rm -f {} + 2>/dev/null
t="$1.part.$$"; trap 'rm -f "$t"' EXIT; trap 'exit 1' HUP INT TERM
cat >"$t" && chmod 0755 "$t" && mv -f "$t" "$1" && trap - EXIT"#;

// The sweep's `-mmin +10` in [`UPLOAD_SCRIPT`] is the upload deadline.
const _: () = assert!(UPLOAD_TIMEOUT.as_secs() == 600);

/// Writes stdin to `$1` through a partial file beside it, so a reader never sees half of it.
const MARKER_SCRIPT: &str = r#"t="$1.part.$$" && cat >"$t" && mv -f "$t" "$1""#;

/// Prints the marker of the run directory `$1`; exits [`GONE`] when the directory is not there.
const READ_MARKER_SCRIPT: &str = r#"[ -e "$1" ] || exit 3; cat -- "$1/.htui-run""#;

/// [`READ_MARKER_SCRIPT`]'s exit for a run directory that is not there.
const GONE: i32 = 3;

/// The directory in a run's directory that holds what its sessions' processes make (plan P23):
/// their pid files and kill marks, their sockets, the sessions' relay addresses, the staged CLI
/// configs and the sweep's mark.
pub const SESSION_DIR: &str = ".htui";

/// The prefix of a run's own directory on this box, `<run_dirs>/ssh-<run>`, where a CLI session's
/// config is written before it is staged on the remote (plan P24, P25).
pub const LOCAL_PREFIX: &str = "ssh-";

/// What a process's socket name adds under [`SESSION_DIR`]: 12 hex digits and `.sock` (plan P23).
const PROCESS_SOCKET: usize = 12 + ".sock".len();

/// The discovery exec of a target (plan P28 step 6): `$0` is `htui-discover`, `$1` the marker's
/// `"server":"<id>"` pair. It removes the kill marks in M1's pid directory older than an hour
/// (a kill that found no process leaves one, and nothing else removes it there), then prints,
/// one per line, each run marker under `htui-runs` that is a file (not a link) naming that pair.
const DISCOVER_SCRIPT: &str = r#"find "$HOME/.cache/htui/run" -maxdepth 1 -type f -name 'htui-exec-*.killed' -mmin +60 -exec rm -f {} + 2>/dev/null
for m in htui-runs/*/.htui-run; do
  [ -f "$m" ] && [ ! -L "$m" ] || continue
  grep -F -q -e "$1" -- "$m" 2>/dev/null || continue
  tr -d '\n' <"$m"; echo
done
exit 0"#;

/// What an [`SshHost`] gives a run's sessions (MOD-131 plan P24, P28): the twin of docker's
/// [`SessionMounts`](crate::docker::container::SessionMounts).
#[derive(Clone)]
pub struct SshSessions {
    /// This box's MCP relay socket, which each session's forward reaches; `None` for a box with
    /// no relay.
    pub relay: Option<RelaySource>,
    /// The directory on this box under which each run's own directory, `ssh-<run>`, is made
    /// (mode `0700`): a CLI session's config is written there.
    pub run_dirs: PathBuf,
    /// This box's hostname, which names it when a target cannot be reached from it (D1).
    pub driver: String,
}

impl fmt::Debug for SshSessions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshSessions")
            .field("relay", &self.relay.as_ref().map(|_| "<source>"))
            .field("run_dirs", &self.run_dirs)
            .field("driver", &self.driver)
            .finish()
    }
}

/// This box's `htui` as the helper an ssh target runs (plan P7): its path here, its sha256 and
/// its version, which name its place on the remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperBinary {
    /// The executable on this box, canonical; for this process's own on Linux,
    /// `/proc/self/exe`, which the upload reads too ([`this_binary`](Self::this_binary)).
    pub path: PathBuf,
    /// Its sha256, lowercase hex.
    pub sha256: String,
    /// The version of this build.
    pub version: String,
}

impl HelperBinary {
    /// This process's own executable, hashed off the async task once per process: every later
    /// call answers the first one's answer, a failure included (MOD-131 review O-M1).
    ///
    /// On Linux, the only OS ssh targets run from (D3), its path is `/proc/self/exe`, hashed here and
    /// read again by each upload: that link reads the image this process runs even after an
    /// upgrade replaced or removed the file on disk, where the executable's own path then names
    /// a `(deleted)` file or the new build, so the upload is always the bytes hashed. Elsewhere it
    /// is [`std::env::current_exe`], canonicalized.
    ///
    /// # Errors
    /// [`no_helper`] when the executable cannot be resolved or read.
    pub async fn this_binary() -> Result<Self, String> {
        static THIS: tokio::sync::OnceCell<Result<HelperBinary, String>> =
            tokio::sync::OnceCell::const_new();
        THIS.get_or_init(Self::resolve_this).await.clone()
    }

    /// [`this_binary`](Self::this_binary)'s first answer.
    async fn resolve_this() -> Result<Self, String> {
        if cfg!(target_os = "linux") {
            return Self::hashed(PathBuf::from(THIS_EXE)).await;
        }
        let exe = crate::contained::spawn_blocking(std::env::current_exe)
            .await
            .map_err(|err| no_helper(&err.to_string()))?
            .map_err(|err| no_helper(&err.to_string()))?;
        Self::at(exe).await
    }

    /// The executable at `path`, canonicalized and hashed off the async task: a test's helper,
    /// since under `cargo test` [`this_binary`](Self::this_binary) is the test binary.
    ///
    /// # Errors
    /// [`no_helper`] when `path` cannot be resolved or read.
    pub async fn at(path: impl Into<PathBuf>) -> Result<Self, String> {
        let path = path.into();
        let path = crate::contained::spawn_blocking(move || std::fs::canonicalize(path))
            .await
            .map_err(|err| no_helper(&err.to_string()))?
            .map_err(|err| no_helper(&err.to_string()))?;
        Self::hashed(path).await
    }

    /// The executable at `path` as it is, hashed off the async task.
    async fn hashed(path: PathBuf) -> Result<Self, String> {
        let (path, sha256) = crate::contained::spawn_blocking(move || {
            let sha256 = sha256_of(&path)?;
            Ok::<_, std::io::Error>((path, sha256))
        })
        .await
        .map_err(|err| no_helper(&err.to_string()))?
        .map_err(|err| no_helper(&err.to_string()))?;
        Ok(Self {
            path,
            sha256,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })
    }

    /// Its place on the remote, relative to the login directory:
    /// `.cache/htui/helper/<version>-<sha256[..16]>/htui`.
    #[must_use]
    pub fn remote_path(&self) -> String {
        let short = self.sha256.get(..16).unwrap_or(&self.sha256);
        format!("{HELPER_DIR}/{}-{short}/htui", self.version)
    }
}

/// `path`'s sha256, lowercase hex, read in blocks.
fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut block = vec![0_u8; 1 << 16];
    loop {
        let read = file.read(&mut block)?;
        if read == 0 {
            break;
        }
        hasher.update(&block[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Where [`SshHost::on_this_box`] finds the ssh client.
#[derive(Debug, Clone)]
pub enum SshProgram {
    /// This client: a test's fake, or an ssh that is not on the `PATH`.
    At(SshCli),
    /// `ssh` on this environment's `PATH` ([`SshCli::locate`]).
    OnPath(ProbeEnv),
}

/// The ssh side of this box's ssh targets (plan P10): each run's directory on its remote, and
/// the helper uploaded there.
///
/// It remembers each target's login directory once it was asked, and each run it opened in this
/// process with the destination it went to, so a release goes there even when the target is
/// gone. With [`with_sessions`](Self::with_sessions) it also remembers each target's helper,
/// which runs it opened once, the runs of this server it found on a remote, and the tokens of
/// the processes it holds there ([`LiveTokens`]).
#[derive(Debug)]
pub struct SshHost {
    cli: SshCli,
    box_id: BoxId,
    server_id: String,
    helper: HelperBinary,
    sessions: Option<SshSessions>,
    homes: Mutex<HashMap<TargetId, String>>,
    runs: Mutex<HashMap<RunId, (TargetId, SshDest)>>,
    /// The helper on each target, absolute.
    helpers: Mutex<HashMap<TargetId, String>>,
    /// Each run's first open in this process: once, concurrent opens wait for it.
    opened: Mutex<HashMap<RunId, Arc<tokio::sync::OnceCell<()>>>>,
    /// Runs of this server found on a remote, not opened here.
    discovered: Mutex<HashMap<RunId, (TargetId, SshDest)>>,
    /// The targets whose runs were looked for in this process.
    scanned: Mutex<HashSet<TargetId>>,
    tokens: Arc<LiveTokens>,
}

impl SshHost {
    /// The host driving `cli` for box `box_id` and server `server_id`, uploading `helper`.
    #[must_use]
    pub fn new(
        cli: SshCli,
        box_id: BoxId,
        server_id: impl Into<String>,
        helper: HelperBinary,
    ) -> Self {
        Self {
            cli,
            box_id,
            server_id: server_id.into(),
            helper,
            sessions: None,
            homes: Mutex::default(),
            runs: Mutex::default(),
            helpers: Mutex::default(),
            opened: Mutex::default(),
            discovered: Mutex::default(),
            scanned: Mutex::default(),
            tokens: Arc::default(),
        }
    }

    /// This host, giving each run's sessions their place (plan P24, P28): every first open of a
    /// run in this process also checks the login directory, uploads the helper, makes the run's
    /// [`SESSION_DIR`] and sweeps it, finds this server's other runs on the target, and makes the
    /// run's own directory on this box; every later open sweeps again. Without it every open,
    /// release and call sequence is M1's.
    #[must_use]
    pub fn with_sessions(mut self, sessions: SshSessions) -> Self {
        self.sessions = Some(sessions);
        self
    }

    /// The tokens of the processes this host's launchers hold on their remotes (plan P27).
    #[must_use]
    pub fn tokens(&self) -> &Arc<LiveTokens> {
        &self.tokens
    }

    /// What one of `run`'s sessions is given (plan P24): an [`SshLauncher`] to the run's target,
    /// the run's directory on this box as the CLI config directory (`<dir>/cfg` there), and the
    /// relay view when this box's relay is open, each call with a relay address of its own,
    /// `<dir>/<sid>.addr` (`<dir>` the run's [`SESSION_DIR`]). A relay source that fails is
    /// warned about, and the session has no relay. `None` without
    /// [`with_sessions`](Self::with_sessions), or for a run this host has not opened.
    ///
    /// It is [`session_in`](Self::session_in) without a hop.
    #[must_use]
    pub fn session(&self, run: RunId) -> Option<TargetSession> {
        self.session_in(run, None)
    }

    /// [`session`](Self::session), each launch run in `hop`'s container when there is one
    /// (MOD-131 M3 P42): the relay view is the helper at [`HELPER_PATH`] with the address
    /// `<sock_dir>/<sid>.addr`, the CLI config directory is `<sock_dir>/cfg` there, and the
    /// launcher hops ([`SshLauncher::with_hop`]). Every path a session's preamble names is then
    /// a container path under the hop's `sock_dir`, the run's [`SESSION_DIR`] bound there. The
    /// forward's socket stays the host's, `<dir>/<token>.sock`. Without a hop it is M2's
    /// session, byte for byte.
    #[must_use]
    pub fn session_in(&self, run: RunId, hop: Option<&ContainerHop>) -> Option<TargetSession> {
        let sessions = self.sessions.as_ref()?;
        let (target, dest) = lock(&self.runs).get(&run).cloned()?;
        let home = self.home_of(target)?;
        let helper = lock(&self.helpers).get(&target).cloned()?;
        let dir = format!("{home}/{}", session_dir(run));
        let inner = hop.map_or(dir.as_str(), |hop| hop.sock_dir.as_str());
        let sid = uuid::Uuid::new_v4().simple().to_string();
        let address = format!("{inner}/{}.addr", &sid[..12]);
        let relay = match sessions.relay.as_ref().map(|source| source()) {
            Some(Ok(Some(path))) => Some(PathBuf::from(path)),
            None | Some(Ok(None)) => None,
            Some(Err(error)) => {
                tracing::warn!(
                    %error,
                    %run,
                    "the MCP relay is not open; the run's sessions have none"
                );
                None
            }
        };
        let mcp_dir = MountedDir {
            here: sessions.run_dirs.join(local_name(run)),
            there: PathBuf::from(format!("{inner}/cfg")),
        };
        let view = relay.as_ref().map(|_| RelayView {
            binary: if hop.is_some() {
                HELPER_PATH.to_owned()
            } else {
                helper.clone()
            },
            address: address.clone(),
        });
        let launcher = SshLauncher::new(
            self.cli.clone(),
            dest,
            run,
            dir,
            helper,
            mcp_dir.here.clone(),
            Arc::clone(&self.tokens),
        )
        .with_relay(relay)
        .with_address(address)
        .with_mcp_dir(Some(mcp_dir.clone()))
        .with_hop(hop.cloned());
        Some(TargetSession {
            decorator: Arc::new(launcher),
            mcp_dir: Some(mcp_dir),
            relay: view,
        })
    }

    /// The host for box `box_id` and server `server_id` as this process finds it: its client
    /// from `ssh`, its helper this process's executable ([`HelperBinary::this_binary`]), or the
    /// one at `helper` ([`HelperBinary::at`]).
    ///
    /// # Errors
    /// The sentence: [`ssh_not_linux`] on any OS but Linux,
    /// [`no_ssh_cli`](super::no_ssh_cli) when `ssh` is [`SshProgram::OnPath`] and none is found
    /// there, or [`no_helper`] when the helper cannot be resolved or read.
    pub async fn on_this_box(
        box_id: BoxId,
        server_id: impl Into<String>,
        program: SshProgram,
        helper: Option<PathBuf>,
    ) -> Result<Self, String> {
        if !cfg!(target_os = "linux") {
            return Err(ssh_not_linux());
        }
        let cli = match program {
            SshProgram::At(cli) => cli,
            SshProgram::OnPath(env) => SshCli::locate(&env).await.map_err(|err| err.to_string())?,
        };
        let helper = match helper {
            None => HelperBinary::this_binary().await?,
            Some(path) => HelperBinary::at(path).await?,
        };
        Ok(Self::new(cli, box_id, server_id, helper))
    }

    /// The ssh client.
    #[must_use]
    pub fn cli(&self) -> &SshCli {
        &self.cli
    }

    /// What [`with_sessions`](Self::with_sessions) gave, if anything.
    pub(crate) fn sessions(&self) -> Option<&SshSessions> {
        self.sessions.as_ref()
    }

    /// The helper on `target`'s remote, absolute, once a first open with
    /// [`with_sessions`](Self::with_sessions) ensured it there (MOD-131 M3 P42).
    #[must_use]
    pub fn helper_of(&self, target: TargetId) -> Option<String> {
        lock(&self.helpers).get(&target).cloned()
    }

    /// The box that drives these targets: the marker's `driver`.
    #[must_use]
    pub fn box_id(&self) -> BoxId {
        self.box_id
    }

    /// The server whose runs this host makes: the marker's `server`.
    #[must_use]
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// The helper this host uploads.
    #[must_use]
    pub fn helper(&self) -> &HelperBinary {
        &self.helper
    }

    /// The channel to `binding`'s target, every exec in the login directory (plan P3).
    ///
    /// # Errors
    /// [`ChannelError::Unreachable`] with [`SshLocator::of`]'s refusal when the locator is not
    /// an ssh one.
    pub fn channel_for(&self, binding: &TargetBinding) -> Result<SshChannel, ChannelError> {
        let locator = SshLocator::of(&binding.target).map_err(ChannelError::Unreachable)?;
        Ok(SshChannel::new(
            self.cli.clone(),
            SshDest::from(locator),
            LOGIN_DIR.to_owned(),
        ))
    }

    /// `target`'s login directory, absolute, once an [`open`](Self::open) asked it.
    #[must_use]
    pub fn home_of(&self, target: TargetId) -> Option<String> {
        lock(&self.homes).get(&target).cloned()
    }

    /// The runs this host opened and has not released, and those of this server it found on a
    /// remote (plan P28), sorted.
    #[must_use]
    pub fn held(&self) -> Vec<RunId> {
        let mut runs: Vec<RunId> = lock(&self.runs).keys().copied().collect();
        runs.extend(lock(&self.discovered).keys().copied());
        runs.sort_unstable();
        runs.dedup();
        runs
    }

    /// The helper on `binding`'s remote (plan P7), answering its path relative to the login
    /// directory: a file there that hashes to this one's is used as it is; otherwise it is
    /// uploaded (under [`UPLOAD_TIMEOUT`]) and hashed again.
    ///
    /// # Errors
    /// The channel's sentence; [`ssh_failed`] when the hash command fails there (`sha256sum`,
    /// before any upload), when the upload fails, or when the uploaded file is not executable
    /// there; [`helper_upload_corrupt`] when the upload does not hash to this one's (it is
    /// removed).
    pub async fn ensure_helper(&self, binding: &TargetBinding) -> Result<String, String> {
        let channel = self.channel_for(binding).map_err(|err| err.to_string())?;
        self.helper_on(&channel)
            .await
            .map_err(|fail| fail.sentence(None))
    }

    /// [`ensure_helper`](Self::ensure_helper) through `channel`.
    async fn helper_on(&self, channel: &SshChannel) -> Result<String, Fail> {
        let path = self.helper.remote_path();
        if self.remote_helper(channel, &path).await? == Remote::Matches {
            return Ok(path);
        }
        let upload = ExecSpec {
            verb: "upload helper",
            argv: words(&["sh", "-c", UPLOAD_SCRIPT, "htui-up", &path]),
            stdin: StdinFrom::File {
                path: self.helper.path.clone(),
                offset: 0,
            },
            stdout: StdoutTo::Tail,
            timeout: UPLOAD_TIMEOUT,
        };
        let out = exec(channel, &upload).await?;
        if !out.ok() {
            return Err(Fail::Said(failure(channel.dest(), upload.verb, &out)));
        }
        match self.remote_helper(channel, &path).await? {
            Remote::Matches => return Ok(path),
            Remote::Absent => {
                return Err(Fail::Said(ssh_failed(
                    channel.dest(),
                    "test -x",
                    &format!(
                        "the uploaded helper {} cannot be executed there (a noexec mount?)",
                        escape_controls(&path)
                    ),
                )));
            }
            Remote::Differs => {}
        }
        let removed = match call(channel, "remove helper", &["rm", "-f", "--", &path]).await {
            Ok(out) => ok_or(channel.dest(), "rm", &out),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = removed {
            tracing::warn!(
                dest = %channel.dest(),
                %error,
                "a corrupt helper upload could not be removed"
            );
        }
        Err(Fail::Said(helper_upload_corrupt(channel.dest())))
    }

    /// What `path` on the remote is: an executable that hashes to this helper's, one that does
    /// not, or no executable at all.
    ///
    /// # Errors
    /// The channel's sentence; [`ssh_failed`] for `sha256sum` with the last line it said when
    /// the hash command fails (none on the remote, a file it cannot read).
    async fn remote_helper(&self, channel: &SshChannel, path: &str) -> Result<Remote, Fail> {
        let out = call(
            channel,
            "hash helper",
            &["sh", "-c", HASH_SCRIPT, "htui-hash", path],
        )
        .await?;
        if out.code == Some(ABSENT) {
            return Ok(Remote::Absent);
        }
        ok_or(channel.dest(), "sha256sum", &out)?;
        let matches = out
            .stdout
            .split_whitespace()
            .next()
            .is_some_and(|hash| hash.eq_ignore_ascii_case(&self.helper.sha256));
        Ok(if matches {
            Remote::Matches
        } else {
            Remote::Differs
        })
    }

    /// Makes `run`'s place on `binding`'s remote (plan P10), idempotent: the login directory
    /// asked once per target and kept, `htui-runs/<run>` made, its [`RUN_MARKER`] written, and
    /// the run remembered.
    ///
    /// With [`with_sessions`](Self::with_sessions) (plan P28), the first open of `run` in this
    /// process (once: concurrent opens wait for it) also refuses a login directory too long for
    /// the run's sockets or holding `:` or whitespace, before anything is made; ensures the
    /// helper, once per target; makes the run's [`SESSION_DIR`] `0700` and sweeps it (one exec);
    /// writes the marker; once per target, finds this server's other runs there ([`held`]
    /// answers them) and removes the kill marks older than an hour; and makes `ssh-<run>` under
    /// the run directories here. Every later open is one exec: the directory made again and
    /// swept, sparing the groups of this run's live tokens.
    ///
    /// [`held`]: Self::held
    ///
    /// # Errors
    /// The channel's sentence (an unreachable remote names its destination; with sessions,
    /// [`target_unreachable_from`] this box); [`ssh_failed`] when a command fails there or the
    /// login directory is not an absolute path; with sessions, [`ssh_run_path_too_long`],
    /// [`ssh_home_refused`], what [`ensure_helper`](Self::ensure_helper) refuses, or the run
    /// directory here not being private.
    pub async fn open(&self, binding: &TargetBinding, run: RunId) -> Result<(), String> {
        let channel = self.channel_for(binding).map_err(|err| err.to_string())?;
        let target = binding.target.id;
        let Some(sessions) = &self.sessions else {
            return self
                .open_bare(&channel, target, run)
                .await
                .map_err(|fail| fail.sentence(None));
        };
        let driver = Some(sessions.driver.as_str());
        let once = Arc::clone(lock(&self.opened).entry(run).or_default());
        if once.initialized() {
            return self
                .sweep_open(&channel, run)
                .await
                .map_err(|fail| fail.sentence(driver));
        }
        once.get_or_try_init(|| self.open_first(&channel, target, run, sessions))
            .await
            .map(|&()| ())
            .map_err(|fail| fail.sentence(driver))
    }

    /// M1's open: the home, `htui-runs/<run>`, the marker, the run remembered.
    async fn open_bare(
        &self,
        channel: &SshChannel,
        target: TargetId,
        run: RunId,
    ) -> Result<(), Fail> {
        self.home(channel, target).await?;
        let dir = run_dir(run);
        let out = call(channel, "mkdir", &["mkdir", "-p", "--", &dir]).await?;
        ok_or(channel.dest(), "mkdir", &out)?;
        self.write_marker(channel, target, run).await?;
        lock(&self.runs).insert(run, (target, channel.dest().clone()));
        Ok(())
    }

    /// The first open of `run` in this process with sessions (plan P28).
    async fn open_first(
        &self,
        channel: &SshChannel,
        target: TargetId,
        run: RunId,
        sessions: &SshSessions,
    ) -> Result<(), Fail> {
        let home = self.home(channel, target).await?;
        check_home(channel.dest(), &home, run)?;
        if !lock(&self.helpers).contains_key(&target) {
            let relative = self.helper_on(channel).await?;
            lock(&self.helpers).insert(target, format!("{home}/{relative}"));
        }
        self.sweep_open(channel, run).await?;
        self.write_marker(channel, target, run).await?;
        if !lock(&self.scanned).contains(&target) {
            self.discover(channel, target, run).await?;
            lock(&self.scanned).insert(target);
        }
        let here = sessions.run_dirs.join(local_name(run));
        crate::contained::spawn_blocking(move || make_private_dir(&here))
            .await
            .map_err(|error| format!("making the run's directory on this box: {error}"))??;
        lock(&self.runs).insert(run, (target, channel.dest().clone()));
        Ok(())
    }

    /// `target`'s login directory: asked once, then kept.
    async fn home(&self, channel: &SshChannel, target: TargetId) -> Result<String, Fail> {
        if let Some(home) = self.home_of(target) {
            return Ok(home);
        }
        let home = resolve_home(channel).await?;
        lock(&self.homes).insert(target, home.clone());
        Ok(home)
    }

    /// Two execs (plan P27, MOD-131 M2 F1 A-M1): `run`'s [`SESSION_DIR`] made `0700` with a mark
    /// of this sweep's own in it; then, with this run's live tokens taken only once the mark is
    /// there, the sweep, sparing their groups and every pid file not strictly older than the
    /// mark. A session minted after the list was taken records its group after the mark, so it
    /// is never taken for dead ([`RUN_SWEEP_SCRIPT`](super::launch::RUN_SWEEP_SCRIPT)).
    async fn sweep_open(&self, channel: &SshChannel, run: RunId) -> Result<(), Fail> {
        let dir = session_dir(run);
        let mark = uuid::Uuid::new_v4().simple().to_string();
        let script = sweep_mark_command(&dir, &mark);
        let out = call(channel, "mark sweep", &["sh", "-c", &script]).await?;
        ok_or(channel.dest(), "mark sweep", &out)?;
        let script = sweep_command(&dir, SweepMode::Keep(&mark), &self.tokens.live(run));
        let out = call(channel, "sweep run", &["sh", "-c", &script]).await?;
        ok_or(channel.dest(), "sweep", &out)?;
        Ok(())
    }

    /// The runs of this server on `target` other than `run`, remembered as discovered (plan P28
    /// step 6); the kill marks older than an hour removed there.
    async fn discover(
        &self,
        channel: &SshChannel,
        target: TargetId,
        run: RunId,
    ) -> Result<(), Fail> {
        let server = format!(
            "\"server\":{}",
            serde_json::Value::from(self.server_id.as_str())
        );
        let out = call(
            channel,
            "find runs",
            &["sh", "-c", DISCOVER_SCRIPT, "htui-discover", &server],
        )
        .await?;
        ok_or(channel.dest(), "find runs", &out)?;
        let found: Vec<RunId> = out
            .stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|marker| {
                marker.get("server").and_then(serde_json::Value::as_str)
                    == Some(self.server_id.as_str())
            })
            .filter_map(|marker| marker.get("run")?.as_str()?.parse::<RunId>().ok())
            .filter(|found| *found != run)
            .collect();
        let mut discovered = lock(&self.discovered);
        for found in found {
            discovered.insert(found, (target, channel.dest().clone()));
        }
        Ok(())
    }

    /// Writes `run`'s marker from a scratch file on this box, whole.
    async fn write_marker(
        &self,
        channel: &SshChannel,
        target: TargetId,
        run: RunId,
    ) -> Result<(), Fail> {
        let marker = serde_json::json!({
            "server": self.server_id,
            "driver": self.box_id.to_string(),
            "run": run.to_string(),
            "target": target.to_string(),
        });
        let scratch = ScratchFile(
            std::env::temp_dir().join(format!("htui-ssh-marker-{}.json", uuid::Uuid::new_v4())),
        );
        write_private(&scratch.0, marker.to_string().as_bytes()).map_err(|err| {
            format!(
                "the run marker's scratch file {} on this box: {err}",
                escape_controls(&scratch.0.display().to_string())
            )
        })?;
        let spec = ExecSpec {
            verb: "write marker",
            argv: words(&[
                "sh",
                "-c",
                MARKER_SCRIPT,
                "htui-marker",
                &format!("{}/{RUN_MARKER}", run_dir(run)),
            ]),
            stdin: StdinFrom::File {
                path: scratch.0.clone(),
                offset: 0,
            },
            stdout: StdoutTo::Tail,
            timeout: SSH_TIMEOUT,
        };
        let out = exec(channel, &spec).await?;
        Ok(ok_or(channel.dest(), spec.verb, &out)?)
    }

    /// Removes `run`'s place (plan P10) when this host opened it (or, with sessions, found it)
    /// and its marker names this server, and forgets it. A run this host never opened is `Ok`
    /// and touches nothing on a remote; a directory already gone is `Ok`; one whose marker names
    /// another server, or none, is left and warned about.
    ///
    /// With [`with_sessions`](Self::with_sessions) (plan P28) the removal first kills every
    /// group recorded in the run's [`SESSION_DIR`], live or not; the run's directory on this box
    /// goes and its live tokens are forgotten.
    ///
    /// # Errors
    /// The channel's sentence, or [`ssh_failed`] when the marker cannot be read or the removal
    /// fails; the run stays remembered, so a later release tries again.
    pub async fn release(&self, run: RunId) -> Result<(), String> {
        let opened = lock(&self.runs).get(&run).cloned();
        let known = opened.or_else(|| lock(&self.discovered).get(&run).cloned());
        let Some((target, dest)) = known else {
            tracing::debug!(%run, "a run this ssh host never opened is left to the sweep");
            self.forget(run).await;
            return Ok(());
        };
        let channel = SshChannel::new(self.cli.clone(), dest.clone(), LOGIN_DIR.to_owned());
        let dir = run_dir(run);
        let out = call(
            &channel,
            "read marker",
            &["sh", "-c", READ_MARKER_SCRIPT, "htui-marker", &dir],
        )
        .await
        .map_err(|err| err.to_string())?;
        if out.code == Some(GONE) {
            self.forget(run).await;
            return Ok(());
        }
        let server = out
            .ok()
            .then(|| serde_json::from_str::<serde_json::Value>(&out.stdout).ok())
            .flatten()
            .and_then(|marker| marker.get("server")?.as_str().map(str::to_owned));
        if server.as_deref() != Some(self.server_id.as_str()) {
            tracing::warn!(
                %dest,
                %run,
                %target,
                server = ?server,
                "a run directory on the ssh target is not this server's; it is left"
            );
            self.forget(run).await;
            return Ok(());
        }
        let out = if self.sessions.is_some() {
            let script = format!(
                "{}; rm -rf -- {}",
                sweep_command(&session_dir(run), SweepMode::Remove, &[]),
                quote(&dir)
            );
            call(&channel, "remove run", &["sh", "-c", &script]).await
        } else {
            call(&channel, "remove run", &["rm", "-rf", "--", &dir]).await
        }
        .map_err(|err| err.to_string())?;
        ok_or(&dest, "rm", &out)?;
        self.forget(run).await;
        Ok(())
    }

    /// Forgets `run`: remembered, found, opened, its live tokens, and (with sessions) its
    /// directory on this box, removed on the blocking pool.
    async fn forget(&self, run: RunId) {
        lock(&self.runs).remove(&run);
        lock(&self.discovered).remove(&run);
        lock(&self.opened).remove(&run);
        let Some(sessions) = &self.sessions else {
            return;
        };
        self.tokens.forget(run);
        let here = sessions.run_dirs.join(local_name(run));
        let removed = {
            let here = here.clone();
            crate::contained::spawn_blocking(move || std::fs::remove_dir_all(here))
                .await
                .unwrap_or_else(|error| Err(std::io::Error::other(error)))
        };
        match removed {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(
                dir = %escape_controls(&here.display().to_string()),
                %error,
                "a released run's directory on this box could not be removed"
            ),
        }
    }
}

/// Why a step of [`SshHost`] failed: the channel could not run it, or it ran and said no.
#[derive(Debug)]
enum Fail {
    /// The channel's failure: an unreachable target told apart (D1).
    Channel(ChannelError),
    /// A sentence.
    Said(String),
}

impl From<ChannelError> for Fail {
    fn from(err: ChannelError) -> Self {
        Self::Channel(err)
    }
}

impl From<String> for Fail {
    fn from(sentence: String) -> Self {
        Self::Said(sentence)
    }
}

impl Fail {
    /// The sentence: an unreachable target as seen from `driver` when there is one (D1).
    fn sentence(self, driver: Option<&str>) -> String {
        match (self, driver) {
            (Self::Channel(ChannelError::Unreachable(why)), Some(driver)) => {
                target_unreachable_from(driver, &why)
            }
            (Self::Channel(err), _) => err.to_string(),
            (Self::Said(sentence), _) => sentence,
        }
    }
}

/// Refuses a login directory a run's sockets cannot live under (plan P23): one holding `:` or
/// whitespace, which a `-R` spec cannot name, or one so long that
/// `<home>/htui-runs/<run>/.htui/<12 hex>.sock` passes a socket path's 107 bytes.
fn check_home(dest: &SshDest, home: &str, run: RunId) -> Result<(), String> {
    if home.contains(':') || home.chars().any(char::is_whitespace) {
        return Err(ssh_home_refused(dest, home));
    }
    let room = format!("/{}/", session_dir(run)).len() + PROCESS_SOCKET;
    if home.len() + room > SOCKET_PATH_MAX {
        return Err(ssh_run_path_too_long(
            dest,
            home,
            SOCKET_PATH_MAX.saturating_sub(room),
        ));
    }
    Ok(())
}

/// `htui-runs/<run>/.htui`, relative to the login directory.
fn session_dir(run: RunId) -> String {
    format!("{}/{SESSION_DIR}", run_dir(run))
}

/// `ssh-<run>`: the run's own directory's name on this box.
fn local_name(run: RunId) -> String {
    format!("{LOCAL_PREFIX}{run}")
}

/// What the helper's place on the remote holds ([`SshHost::ensure_helper`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Remote {
    /// An executable that hashes to this helper's.
    Matches,
    /// An executable that does not.
    Differs,
    /// No executable: nothing there, or a file that cannot be executed.
    Absent,
}

/// `htui-runs/<run>`, relative to the login directory.
fn run_dir(run: RunId) -> String {
    format!("{RUNS_DIR}/{run}")
}

/// The remote's `$HOME`, which must be an absolute path on one line.
async fn resolve_home(channel: &SshChannel) -> Result<String, Fail> {
    let out = call(channel, "home", &["sh", "-c", r#"printf %s "$HOME""#]).await?;
    ok_or(channel.dest(), "printf $HOME", &out)?;
    let home = out.stdout;
    if !home.starts_with('/') || home.contains('\n') {
        return Err(Fail::Said(ssh_failed(
            channel.dest(),
            "printf $HOME",
            &format!(
                "the login directory \"{}\" is not an absolute path",
                escape_controls(&home)
            ),
        )));
    }
    Ok(home)
}

/// `argv` through `channel` under [`SSH_TIMEOUT`], no stdin, the stdout tail kept.
async fn call(
    channel: &SshChannel,
    verb: &'static str,
    argv: &[&str],
) -> Result<ExecOutput, ChannelError> {
    let spec = ExecSpec {
        verb,
        argv: words(argv),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: SSH_TIMEOUT,
    };
    exec(channel, &spec).await
}

/// `spec` through `channel`.
async fn exec(channel: &SshChannel, spec: &ExecSpec) -> Result<ExecOutput, ChannelError> {
    channel.exec(spec).await
}

/// `Ok` for a zero exit, else [`failure`].
fn ok_or(dest: &SshDest, verb: &str, out: &ExecOutput) -> Result<(), String> {
    if out.ok() {
        Ok(())
    } else {
        Err(failure(dest, verb, out))
    }
}

/// [`ssh_failed`] with the last line `out` said on stderr, else its exit.
fn failure(dest: &SshDest, verb: &str, out: &ExecOutput) -> String {
    let line = out
        .stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map_or_else(
            || match out.code {
                Some(code) => format!("exit {code}"),
                None => "killed by a signal".to_owned(),
            },
            escape_controls,
        );
    ssh_failed(dest, verb, &line)
}

fn words(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|word| (*word).to_owned()).collect()
}

/// The lock's map, poison or not: an insert or a remove is never half done.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Creates `path` (`0600` on Unix) holding `bytes`; an existing one is refused.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// A scratch file removed when dropped.
struct ScratchFile(PathBuf);

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MOD-131 review O-M1: this process's own helper is `/proc/self/exe` on Linux, hashed as
    /// the running executable is, and a second call answers as the first did.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn this_binary_is_proc_self_exe_and_answers_alike_each_call() {
        let first = HelperBinary::this_binary()
            .await
            .expect("this executable reads");
        assert_eq!(first.path, PathBuf::from(THIS_EXE));
        let exe = std::env::current_exe().expect("this executable");
        assert_eq!(first.sha256, sha256_of(&exe).expect("it hashes"));
        let again = HelperBinary::this_binary().await.expect("answered once");
        assert_eq!(again, first);
    }
}
