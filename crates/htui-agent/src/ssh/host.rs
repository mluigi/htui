//! The ssh side of a box's ssh targets (MOD-131 plan P7, P10): each run's directory on the
//! remote, and this box's `htui` uploaded there as the helper. The docker twin is
//! [`DockerHost`](crate::docker::container::DockerHost).
//!
//! A run's place is `htui-runs/<run>` under the remote's login directory, holding the marker
//! [`RUN_MARKER`] (`{"server", "driver", "run", "target"}`) that names who made it; MOD-132's
//! clones go below it. The host remembers the runs it opened in this process: the store-backed
//! lookup and the remote sweep are M2's.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use htui_core::model::{BoxId, RunId, TargetBinding, TargetId};
use sha2::{Digest as _, Sha256};

use super::channel::SshChannel;
use super::cli::SshCli;
use super::{
    SshDest, SshLocator, escape_controls, helper_upload_corrupt, ssh_failed, ssh_not_linux,
};
use crate::docker::no_helper;
use crate::probe::ProbeEnv;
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

/// This box's `htui` as the helper an ssh target runs (plan P7): its path here, its sha256 and
/// its version, which name its place on the remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperBinary {
    /// The executable on this box, canonical.
    pub path: PathBuf,
    /// Its sha256, lowercase hex.
    pub sha256: String,
    /// The version of this build.
    pub version: String,
}

impl HelperBinary {
    /// This process's own executable, resolved and canonicalized now (a daemon whose binary is
    /// replaced reads `/proc/<pid>/exe` as a `(deleted)` path later), and hashed.
    ///
    /// # Errors
    /// [`no_helper`] when the executable cannot be resolved or read.
    pub async fn this_binary() -> Result<Self, String> {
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
        let (path, sha256) = crate::contained::spawn_blocking(move || {
            let path = std::fs::canonicalize(&path)?;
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
    Ok(format!("{:x}", hasher.finalize()))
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
/// gone.
#[derive(Debug)]
pub struct SshHost {
    cli: SshCli,
    box_id: BoxId,
    server_id: String,
    helper: HelperBinary,
    homes: Mutex<HashMap<TargetId, String>>,
    runs: Mutex<HashMap<RunId, (TargetId, SshDest)>>,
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
            homes: Mutex::default(),
            runs: Mutex::default(),
        }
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

    /// The runs this host opened and has not released, sorted.
    #[must_use]
    pub fn held(&self) -> Vec<RunId> {
        let mut runs: Vec<RunId> = lock(&self.runs).keys().copied().collect();
        runs.sort_unstable();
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
        let path = self.helper.remote_path();
        if self.remote_helper(&channel, &path).await? == Remote::Matches {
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
        let out = exec(&channel, &upload).await?;
        if !out.ok() {
            return Err(failure(channel.dest(), upload.verb, &out));
        }
        match self.remote_helper(&channel, &path).await? {
            Remote::Matches => return Ok(path),
            Remote::Absent => {
                return Err(ssh_failed(
                    channel.dest(),
                    "test -x",
                    &format!(
                        "the uploaded helper {} cannot be executed there (a noexec mount?)",
                        escape_controls(&path)
                    ),
                ));
            }
            Remote::Differs => {}
        }
        let removed = match call(&channel, "remove helper", &["rm", "-f", "--", &path]).await {
            Ok(out) => ok_or(channel.dest(), "rm", &out),
            Err(error) => Err(error),
        };
        if let Err(error) = removed {
            tracing::warn!(
                dest = %channel.dest(),
                %error,
                "a corrupt helper upload could not be removed"
            );
        }
        Err(helper_upload_corrupt(channel.dest()))
    }

    /// What `path` on the remote is: an executable that hashes to this helper's, one that does
    /// not, or no executable at all.
    ///
    /// # Errors
    /// The channel's sentence; [`ssh_failed`] for `sha256sum` with the last line it said when
    /// the hash command fails (none on the remote, a file it cannot read).
    async fn remote_helper(&self, channel: &SshChannel, path: &str) -> Result<Remote, String> {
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
    /// # Errors
    /// The channel's sentence (an unreachable remote names its destination); [`ssh_failed`]
    /// when a command fails there or the login directory is not an absolute path.
    pub async fn open(&self, binding: &TargetBinding, run: RunId) -> Result<(), String> {
        let channel = self.channel_for(binding).map_err(|err| err.to_string())?;
        let target = binding.target.id;
        if self.home_of(target).is_none() {
            let home = resolve_home(&channel).await?;
            lock(&self.homes).insert(target, home);
        }
        let dir = run_dir(run);
        let out = call(&channel, "mkdir", &["mkdir", "-p", "--", &dir]).await?;
        ok_or(channel.dest(), "mkdir", &out)?;
        self.write_marker(&channel, target, run).await?;
        lock(&self.runs).insert(run, (target, channel.dest().clone()));
        Ok(())
    }

    /// Writes `run`'s marker from a scratch file on this box, whole.
    async fn write_marker(
        &self,
        channel: &SshChannel,
        target: TargetId,
        run: RunId,
    ) -> Result<(), String> {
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
        ok_or(channel.dest(), spec.verb, &out)
    }

    /// Removes `run`'s place (plan P10) when this host opened it and its marker names this
    /// server, and forgets it. A run this host never opened is `Ok` and touches nothing (the
    /// store-backed lookup and the remote sweep are M2's); a directory already gone is `Ok`; one
    /// whose marker names another server, or none, is left and warned about.
    ///
    /// # Errors
    /// The channel's sentence, or [`ssh_failed`] when the marker cannot be read or the removal
    /// fails; the run stays remembered, so a later release tries again.
    pub async fn release(&self, run: RunId) -> Result<(), String> {
        let Some((target, dest)) = lock(&self.runs).get(&run).cloned() else {
            tracing::debug!(%run, "a run this ssh host never opened is left to the sweep");
            return Ok(());
        };
        let channel = SshChannel::new(self.cli.clone(), dest.clone(), LOGIN_DIR.to_owned());
        let dir = run_dir(run);
        let out = call(
            &channel,
            "read marker",
            &["sh", "-c", READ_MARKER_SCRIPT, "htui-marker", &dir],
        )
        .await?;
        if out.code == Some(GONE) {
            lock(&self.runs).remove(&run);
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
            lock(&self.runs).remove(&run);
            return Ok(());
        }
        let out = call(&channel, "remove run", &["rm", "-rf", "--", &dir]).await?;
        ok_or(&dest, "rm", &out)?;
        lock(&self.runs).remove(&run);
        Ok(())
    }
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
async fn resolve_home(channel: &SshChannel) -> Result<String, String> {
    let out = call(channel, "home", &["sh", "-c", r#"printf %s "$HOME""#]).await?;
    ok_or(channel.dest(), "printf $HOME", &out)?;
    let home = out.stdout;
    if !home.starts_with('/') || home.contains('\n') {
        return Err(ssh_failed(
            channel.dest(),
            "printf $HOME",
            &format!(
                "the login directory \"{}\" is not an absolute path",
                escape_controls(&home)
            ),
        ));
    }
    Ok(home)
}

/// `argv` through `channel` under [`SSH_TIMEOUT`], no stdin, the stdout tail kept.
async fn call(
    channel: &SshChannel,
    verb: &'static str,
    argv: &[&str],
) -> Result<ExecOutput, String> {
    let spec = ExecSpec {
        verb,
        argv: words(argv),
        stdin: StdinFrom::Null,
        stdout: StdoutTo::Tail,
        timeout: SSH_TIMEOUT,
    };
    exec(channel, &spec).await
}

/// `spec` through `channel`, its failure as a sentence.
async fn exec(channel: &SshChannel, spec: &ExecSpec) -> Result<ExecOutput, String> {
    channel.exec(spec).await.map_err(|err| err.to_string())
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
