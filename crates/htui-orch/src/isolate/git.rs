//! Every git fact this crate knows, and the only place it spawns a process.
//!
//! Two halves, one file, because they answer the same question from two directions (plan D42):
//!
//! - **The `gix` half** — every *read* and every ref *write*. Synchronous functions over `&Path`
//!   that return owned values, and every async caller — `isolate/real.rs`, and the verbs' own
//!   post-conditions below — reaches them through `blocking`, i.e. under
//!   [`tokio::task::spawn_blocking`]; no `gix::Repository` ever crosses an `.await`, because it is
//!   `Send` and *not* `Sync` (`gix-0.87.1/src/types.rs:148`) and `IsolatorFuture` is `Send`, and
//!   no status walk ever runs on a runtime worker.
//! - **The `git` half** — a `Cli` that spawns the binary for the six verbs `gix` 0.87.1 does not
//!   implement: `worktree add`, `worktree remove`, `merge --no-ff`, `merge --abort`,
//!   `reset --hard` (plan OQ-1, resolved by the maintainer on 2026-09-22; D23, D25, D47;
//!   `docs/ANA-2.md:1777` as amended) and `diff` (MOD-4 milestone 4 D55). Nothing is ever parsed
//!   from the first five verbs' stdout: success is exit 0 *plus* a `gix` post-condition, and
//!   failure is one line of stderr ([`Exited::message`]). `diff` is the one verb whose stdout
//!   *is* the product: it is handed on verbatim, head-capped, and never parsed either.
//!
//! MOD-116 M3 adds the two verbs a workspace's new project is set up with: `clone`
//! ([`Cli::clone_repo`]), and `init` plus one empty `commit` for a new repository
//! ([`Cli::init_with_empty_commit`]); [`repo_facts`] reads what registering a repository needs.
//!
//! `git worktree prune` is never spawned (plan D46): our entries are created `--lock`ed and prune
//! refuses locked entries, so the verb's only reachable effect is on worktrees this orchestrator
//! did not create. A stale entry is reported instead.

use std::collections::{BTreeSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use htui_core::model::{RunId, StepId};
use tokio::io::AsyncReadExt as _;

use crate::infer::redact_urls;
use crate::isolate::IsolateError;

/// The oldest `git` that has everything the six verbs use: `worktree add --lock --reason` and
/// `worktree remove --force --force` (plan D23, the ledger's tag walk). 2.33.0, August 2021.
pub const MIN_GIT: (u32, u32, u32) = (2, 33, 0);

/// One verb's wall-clock budget; on expiry the process group is killed and nothing is retried.
pub const VERB_TIMEOUT: Duration = Duration::from_secs(120);

/// MOD-133 F2 M1: [`Cli::ls_remote`]'s own budget, under [`VERB_TIMEOUT`]: a remote that stops
/// answering costs the land pass this much per record, not two minutes. The push keeps
/// [`VERB_TIMEOUT`].
pub const LS_REMOTE_TIMEOUT: Duration = Duration::from_secs(30);

/// MOD-132 plan P10: the budget of a verb that moves a whole history — `bundle create` and both
/// `index-pack`s — taken through [`Cli::with_transfer_budget`]: 15 minutes.
pub const TRANSFER_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// MOD-116 M3 D8: a clone's wall-clock budget; on expiry the group is killed.
pub const CLONE_TIMEOUT: Duration = Duration::from_secs(600);

/// MOD-133 F2 M1: the ssh options both network verbs append: never prompt, and give up on a host
/// that does not answer the connect within 20 s (ssh has no connect timeout of its own).
pub const SSH_OPTIONS: &str = "-o BatchMode=yes -o ConnectTimeout=20";

/// MOD-133 F2 M1: the environment both network verbs run under besides `GIT_SSH_COMMAND`: an
/// http transfer slower than 1000 bytes a second for 30 s is aborted rather than left to the
/// verb's budget.
///
/// MOD-116 M3 R1a A1: an empty `GIT_ASKPASS` as well. `GIT_TERMINAL_PROMPT=0` only closes the
/// tty; before it git asks `GIT_ASKPASS`, then `core.askPass`, then `SSH_ASKPASS`, and a desktop
/// that sets the last opens a credential dialog the verb then waits on. A set but empty
/// `GIT_ASKPASS` ends that chain with no program, so a remote that wants credentials fails at once
/// (D7: htui never prompts).
pub const NETWORK_ENV: [(&str, &str); 3] = [
    ("GIT_HTTP_LOW_SPEED_LIMIT", "1000"),
    ("GIT_HTTP_LOW_SPEED_TIME", "30"),
    ("GIT_ASKPASS", ""),
];

/// MOD-116 M3 R1a A5: the transports a clone may use, as `GIT_ALLOW_PROTOCOL`. An inherited
/// `GIT_ALLOW_PROTOCOL` replaces every `protocol.<name>.allow` setting, the `-c
/// protocol.ext.allow=never` of [`clone_args`] included, so the clone sets its own: a local path
/// (`file`), `git`, `http`, `https` and `ssh` (scp-like `host:path` too), never `ext`.
pub const CLONE_PROTOCOLS: &str = "file:git:http:https:ssh";

/// The bound on `git --version` inside [`Cli::probe`], which runs synchronously inside
/// `GixIsolator::new`, on a blocking thread when the run runtime builds its isolator (MOD-4 plan
/// D213).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a killed child gets to be reaped before it is abandoned.
///
/// `kill()` is `start_kill()` then `wait()`, and a `wait()` on a child stuck in uninterruptible
/// sleep (a hung NFS mount) does not return; the caller has already decided the child is over.
pub(crate) const KILL_GRACE: Duration = Duration::from_secs(5);

/// How long the pipes are still read after the verb itself exited.
///
/// A hook that daemonises inherits both pipes and holds them open long after `git` returned; the
/// verb's exit is the answer, and whatever the pipes had not delivered by then is not waited for.
const PIPE_GRACE: Duration = Duration::from_secs(1);

/// Bytes kept of each of stdout and stderr: the **last** 64 KiB (plan D30's figure).
///
/// The tail, not `launch.rs`'s head cap (`crates/htui-agent/src/launch.rs:736-740`), because the
/// line that classifies a `git` failure is the last one it wrote, not the first.
pub const CAPTURE_TAIL: usize = 64 * 1024;

/// Bytes kept of [`Cli::diff`]'s stdout: the **first** 64 KiB (MOD-4 milestone 4 D55).
///
/// The head, not the tail [`CAPTURE_TAIL`] keeps: a patch cut at its start loses its first
/// `diff --git`/`---`/`+++` headers and begins mid-hunk, which no reader can place.
pub const DIFF_CAP: usize = 64 * 1024;

/// MOD-166 D8: bytes kept of [`Cli::unified_diff_since`]'s patch: the first 32 KiB, at most what
/// [`DIFF_CAP`] lets the verb capture. A re-validation's whole prompt holds 8,000 tokens, so a
/// larger patch is never read.
pub const PIN_VIEW_DIFF_MAX: usize = 32 * 1024;

const _: () = assert!(PIN_VIEW_DIFF_MAX <= DIFF_CAP);

/// What [`HeadBuffer::into_string`] appends to a capture that overflowed its cap (D55).
const DIFF_TRUNCATED: &str = "\n[diff truncated at 64 KiB]";

/// `git diff`'s `--stat` graph width (MOD-4 milestone 4 A-4, plan D75).
///
/// `git diff --stat` sizes itself from an inherited `COLUMNS` even when its stdout is a pipe, so
/// without this the judge prompt's bytes, and its digest, would depend on the terminal that
/// launched `htui`.
const DIFF_COLUMNS: (&str, &str) = ("COLUMNS", "80");

/// `CREATE_NO_WINDOW`: a TUI must not flash a console window when it spawns a child.
///
/// Named here rather than imported because `htui_agent::launch`'s copy is `pub(crate)`
/// (`crates/htui-agent/src/launch.rs:54`) and because the constant then reads the same on every
/// platform. `verify.rs` shares this one (blueprint F-I, H-16).
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Every environment variable that redirects repository discovery, or the location of the index,
/// the refs or the objects — removed from every `git` child this file spawns.
///
/// `GIT_DIR=/nonexistent` was verified to break `worktree add` outright; the rest are the same
/// class, and an `htui` launched from inside a `git` hook or a `git rebase -x` inherits them all.
/// Everything else is inherited on purpose: `PATH`, `HOME` and the user's `~/.gitconfig` apply by
/// design, which is the inherited-behaviour risk the plan names under Risks.
pub const SCRUBBED_ENV: [&str; 10] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_PREFIX",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];

/// The identity `merge --no-ff` commits under, and only it (plan D25).
///
/// Through the environment rather than `-c user.name=…` because a managed repository may carry no
/// `user.*` at all: this form was verified to commit as `htui <htui@localhost>` with
/// `HOME=/nonexistent` and no configuration anywhere.
pub const IDENTITY_ENV: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "htui"),
    ("GIT_AUTHOR_EMAIL", "htui@localhost"),
    ("GIT_COMMITTER_NAME", "htui"),
    ("GIT_COMMITTER_EMAIL", "htui@localhost"),
];

// The ten failure classes of blueprint §3.3, one named function per sentence, the house style of
// `htui_core::store::traits`'s refusals (`crates/htui-core/src/store/traits.rs:1053-1160`). A
// rewording is a one-line change here and nowhere else.

/// `which::which("git")` found nothing.
pub fn not_on_path() -> String {
    "git not on PATH".to_owned()
}

/// The binary answered `--version` with something older than [`MIN_GIT`].
pub fn too_old(version: (u32, u32, u32)) -> String {
    let (major, minor, patch) = version;
    let (min_major, min_minor, min_patch) = MIN_GIT;
    format!("git {major}.{minor}.{patch} is older than {min_major}.{min_minor}.{min_patch}")
}

/// The `--version` probe itself could not be spawned.
fn version_could_not_run(err: &std::io::Error) -> String {
    format!("git --version could not run: {err}")
}

/// The `--version` probe did not exit within its bound and was killed.
fn version_timed_out(bound: Duration) -> String {
    format!("git --version did not answer within {}", budget_text(bound))
}

/// The `--version` probe ran and printed something [`Cli::parse_version`] does not recognise.
fn version_not_understood(line: &str) -> String {
    format!("git --version output is not understood: {line}")
}

/// The operating system refused the spawn of a verb.
fn cannot_spawn(verb: &str, binary: &Path, err: &std::io::Error) -> String {
    format!("git {verb}: cannot spawn {}: {err}", binary.display())
}

/// A verb outlived its budget and its process group was killed.
fn timed_out(verb: &str, budget: Duration) -> String {
    format!("git {verb} timed out after {}", budget_text(budget))
}

/// A verb exited with no code at all, which on Unix means a signal killed it.
fn killed_by_signal(verb: &str) -> String {
    format!("git {verb}: killed by signal")
}

/// MOD-132: a verb's stdin file could not be opened or positioned.
fn stdin_unreadable(verb: &str, path: &Path, err: &std::io::Error) -> String {
    format!("git {verb}: cannot read {}: {err}", path.display())
}

/// MOD-132: [`Cli::bundle_create`] never overwrites; `out` is already there.
#[must_use]
pub fn bundle_out_exists(out: &Path) -> String {
    format!("git bundle create: {} already exists", out.display())
}

/// MOD-132: `git bundle verify` in `repo` refused `file`; `line` is its classifying stderr line.
#[must_use]
pub fn bundle_unverified(repo: &Path, file: &Path, line: &str) -> String {
    format!(
        "git bundle verify in {}: {} does not verify: {line}",
        repo.display(),
        file.display()
    )
}

/// MOD-132: `git index-pack` in `repo` refused the pack in `file`; `line` is its stderr line.
#[must_use]
pub fn pack_refused(repo: &Path, file: &Path, line: &str) -> String {
    format!(
        "git index-pack in {}: the pack in {} is refused: {line}",
        repo.display(),
        file.display()
    )
}

/// MOD-132: [`Cli::bundle_create`] takes a full ref name and an absolute output path.
#[must_use]
pub fn bundle_args_refused(full_ref: &str, out: &Path) -> String {
    format!(
        "git bundle create: {full_ref} must be a full ref name and {} an absolute path",
        out.display()
    )
}

/// MOD-132: [`Cli::connected`] was handed something that is not a full hash.
#[must_use]
pub fn not_a_hash(repo: &Path, text: &str) -> String {
    format!("in {}: {text} is not a full lowercase hash", repo.display())
}

/// `120s` for the production budget, `200ms` for a test's; never `0s` for a sub-second one.
fn budget_text(budget: Duration) -> String {
    if budget.subsec_millis() == 0 {
        format!("{}s", budget.as_secs())
    } else {
        format!("{}ms", budget.as_millis())
    }
}

/// The `git` binary this process spawns for the six verbs `gix` 0.87.1 lacks.
///
/// Located once and version-checked once by [`Cli::locate`], then cloned freely: no verb
/// re-probes. Plan OQ-1, D23, D25, D47; `docs/ANA-2.md:1777` as amended; `diff` is MOD-4
/// milestone 4's D55, and the one verb whose stdout is the product.
#[derive(Debug, Clone)]
pub struct Cli {
    binary: PathBuf,
    version: (u32, u32, u32),
    /// [`VERB_TIMEOUT`] in production; a test injects a short one through `Cli::with_budget`.
    budget: Duration,
    /// MOD-132 R1b M4: the object quarantine every verb reads and writes through, if any.
    quarantine: Option<ObjectQuarantine>,
}

/// MOD-132 R1b M4: an object directory a verb writes into instead of the repository's, reading
/// the repository's own objects as an alternate, as `git receive-pack` quarantines a push. A
/// [`Cli`] made by [`Cli::in_quarantine`] runs every verb with `GIT_OBJECT_DIRECTORY` set to
/// [`dir`](Self::dir) and `GIT_ALTERNATE_OBJECT_DIRECTORIES` to [`objects`](Self::objects), so
/// nothing it indexes reaches the repository until [`migrate_quarantine`] moves it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectQuarantine {
    /// The quarantine object directory: absolute, and holding a `pack/` directory.
    pub dir: PathBuf,
    /// The repository's own object directory, absolute ([`objects_dir`]).
    pub objects: PathBuf,
}

impl Cli {
    /// Finds `git` on `PATH`, reads its version and checks it against [`MIN_GIT`].
    ///
    /// Synchronous — it spawns `git --version` — because `GixIsolator::new` is, and because the
    /// answer is what decides whether a test runs or prints its skip (plan D40): a test can never
    /// pass on a box where production would refuse.
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with [`not_on_path`], [`too_old`], or the sentence for a
    /// `--version` that could not run or could not be parsed.
    pub fn locate() -> Result<Self, IsolateError> {
        let binary = which::which("git").map_err(|_| IsolateError::Refused(not_on_path()))?;
        Self::probe(binary)
    }

    /// [`locate`](Cli::locate) with the binary already chosen; the version check is the same.
    ///
    /// # Errors
    /// As [`locate`](Cli::locate), minus the `PATH` lookup.
    pub fn probe(binary: PathBuf) -> Result<Self, IsolateError> {
        Self::probe_within(binary, PROBE_TIMEOUT)
    }

    /// The `git --version` command the probe runs. The binary is configurable (a wrapper script is
    /// code htui does not own), so `HTUI_OWN_ENV` is removed beside `SCRUBBED_ENV` (MOD-158 D5,
    /// `R-SEC-2`).
    fn probe_command(binary: &Path) -> std::process::Command {
        let mut probe = std::process::Command::new(binary);
        probe
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for key in SCRUBBED_ENV {
            probe.env_remove(key);
        }
        for key in htui_core::secret::HTUI_OWN_ENV {
            probe.env_remove(key);
        }
        probe.env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
        probe
    }

    /// [`probe`](Cli::probe) under an explicit bound: a `git` that never answers `--version` is
    /// killed and refused rather than hanging the synchronous `GixIsolator::new` with it.
    fn probe_within(binary: PathBuf, bound: Duration) -> Result<Self, IsolateError> {
        use std::io::Read as _;

        let mut child = Self::probe_command(&binary)
            .spawn()
            .map_err(|err| IsolateError::Refused(version_could_not_run(&err)))?;
        // The pipe is drained on its own thread, so neither a chatty binary nor a grandchild that
        // holds the pipe open can stall the bounded wait below.
        let (sender, receiver) = std::sync::mpsc::channel();
        if let Some(mut stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = stdout.read_to_end(&mut bytes);
                let _ = sender.send(bytes);
            });
        }
        let deadline = std::time::Instant::now() + bound;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(IsolateError::Refused(version_timed_out(bound)));
                }
                Err(err) => return Err(IsolateError::Refused(version_could_not_run(&err))),
            }
        }
        let stdout = receiver.recv_timeout(PIPE_GRACE).unwrap_or_default();
        let text = String::from_utf8_lossy(&stdout);
        let line = text.lines().next().unwrap_or_default().trim();
        let version = Self::parse_version(line)
            .ok_or_else(|| IsolateError::Refused(version_not_understood(line)))?;
        if version < MIN_GIT {
            return Err(IsolateError::Refused(too_old(version)));
        }
        Ok(Self {
            binary,
            version,
            budget: VERB_TIMEOUT,
            quarantine: None,
        })
    }

    /// The three leading integers of a `git version …` line, or `None`.
    ///
    /// `git version 2.43.0`, `git version 2.47.1.windows.1` and `git version 2.39.5 (Apple
    /// Git-154)` all parse; everything past the third component is ignored, because every
    /// distributor appends something different there and none of it orders.
    #[must_use]
    pub fn parse_version(line: &str) -> Option<(u32, u32, u32)> {
        let rest = line.trim().strip_prefix("git version ")?;
        let mut parts = rest.split('.');
        let major = leading_u32(parts.next()?)?;
        let minor = leading_u32(parts.next()?)?;
        let patch = leading_u32(parts.next()?)?;
        Some((major, minor, patch))
    }

    /// The version this binary reported, for a caller that wants to say so in a message.
    #[must_use]
    pub fn version(&self) -> (u32, u32, u32) {
        self.version
    }

    /// The binary itself, for the test support's own `git worktree list --porcelain` oracle.
    #[must_use]
    pub fn binary(&self) -> &Path {
        &self.binary
    }

    /// The same `git`, with a shorter per-verb budget — the only way a test can reach the timeout
    /// class without waiting two minutes for it.
    #[cfg(test)]
    fn with_budget(&self, budget: Duration) -> Self {
        Self {
            budget,
            ..self.clone()
        }
    }

    /// MOD-132 plan P10: the same `git` under [`TRANSFER_TIMEOUT`], for the verbs that move a
    /// whole history ([`bundle_create`](Cli::bundle_create), [`index_pack`](Cli::index_pack)).
    /// Every verb runs under the budget of the `Cli` it is called on; this is how a caller asks
    /// for the long one.
    #[must_use]
    pub fn with_transfer_budget(&self) -> Self {
        Self {
            budget: TRANSFER_TIMEOUT,
            ..self.clone()
        }
    }

    /// MOD-132 R1b M4: the same `git`, every verb of it run through `quarantine`: objects are
    /// written into [`ObjectQuarantine::dir`] and read from it and from the repository's own.
    #[must_use]
    pub fn in_quarantine(&self, quarantine: &ObjectQuarantine) -> Self {
        Self {
            quarantine: Some(quarantine.clone()),
            ..self.clone()
        }
    }

    /// The one place a `git` child's environment and stdio are shaped.
    ///
    /// `SCRUBBED_ENV` is removed, and so is `HTUI_OWN_ENV` (MOD-158 D5, `R-SEC-2`: a verb runs
    /// the managed repository's hooks, which are repository code); `LC_ALL=C` pins the English
    /// the classifier and the conflict branch match; `GIT_TERMINAL_PROMPT=0` keeps a verb from
    /// blocking on a tty;
    /// `GIT_OPTIONAL_LOCKS=0` stops `git` refreshing the index opportunistically and taking
    /// `index.lock` under a concurrent `gix` read; `GIT_ADVICE=0` suppresses the `hint:` lines
    /// 2.42+ would otherwise print after the `fatal:` one. The last two are simply ignored by a
    /// `git` that predates them and neither changes an exit status (blueprint H-21). An
    /// [`ObjectQuarantine`] sets its two variables after the scrub, so they are the ones `git`
    /// reads.
    fn command(&self, cwd: &Path) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.binary);
        command.current_dir(cwd);
        for key in SCRUBBED_ENV {
            command.env_remove(key);
        }
        for key in htui_core::secret::HTUI_OWN_ENV {
            command.env_remove(key);
        }
        command
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_ADVICE", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(quarantine) = &self.quarantine {
            command.env("GIT_OBJECT_DIRECTORY", &quarantine.dir).env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                alternate_entry(&quarantine.objects),
            );
        }
        command
    }

    /// Spawns one verb and returns how it exited, whatever that was.
    ///
    /// A non-zero exit is **not** an error here: each verb classifies its own before calling
    /// [`Exited::failure`], because exit 1 means two different things to `git merge` (blueprint
    /// H-8). Both pipes are read concurrently into tail buffers so neither can fill and stall the
    /// child. The budget bounds the verb's own exit; once it has exited, the pipes get
    /// `PIPE_GRACE` more and are then dropped, so a daemonising hook that inherited them cannot
    /// turn a verb that exited 0 into a timeout.
    ///
    /// # Errors
    /// [`IsolateError::Git`] when the spawn is refused, when the wait fails, or when the budget
    /// elapses — in the last case the process group is killed first.
    pub async fn run(
        &self,
        verb: &'static str,
        cwd: &Path,
        args: &[&OsStr],
        extra_env: &[(&str, &str)],
    ) -> Result<Exited, IsolateError> {
        self.run_capturing(verb, cwd, args, extra_env, Capture::Tail)
            .await
    }

    /// [`run`](Cli::run), with stdout kept as `stdout` says: the last [`CAPTURE_TAIL`] bytes for
    /// the five verbs whose stdout is never read, the first [`DIFF_CAP`] for [`diff`](Cli::diff),
    /// whose stdout is the product. Stderr is always tail-captured.
    async fn run_capturing(
        &self,
        verb: &'static str,
        cwd: &Path,
        args: &[&OsStr],
        extra_env: &[(&str, &str)],
        stdout: Capture,
    ) -> Result<Exited, IsolateError> {
        let captured = self
            .run_captured(verb, cwd, args, extra_env, stdout, Input::Null)
            .await?;
        Ok(Exited {
            code: captured.code,
            stdout: captured.stdout.into_string(),
            stderr: captured.stderr,
        })
    }

    /// MOD-9 D130: [`run_capturing`](Cli::run_capturing)'s body, with stdout handed back as the
    /// undecoded sink, so [`name_only`](Cli::name_only) can read bytes where every other verb
    /// reads text. `stdin` is [`Input::Null`] for every verb but
    /// [`index_pack`](Cli::index_pack) and [`connected`](Cli::connected) (MOD-132).
    async fn run_captured(
        &self,
        verb: &'static str,
        cwd: &Path,
        args: &[&OsStr],
        extra_env: &[(&str, &str)],
        stdout: Capture,
        stdin: Input<'_>,
    ) -> Result<Captured, IsolateError> {
        let (file, bytes) = match stdin {
            Input::Null => (None, None),
            Input::File { path, offset } => (
                Some((
                    open_at(path, offset)
                        .map_err(|err| IsolateError::Git(stdin_unreadable(verb, path, &err)))?,
                    path,
                )),
                None,
            ),
            Input::Bytes(bytes) => (None, Some(bytes)),
        };
        // A stdin handle that cannot be cloned fails the verb: run with a null stdin instead, it
        // would read an empty input rather than the file.
        let unreadable = std::sync::Mutex::new(None);
        let spawned = {
            let build = || {
                let mut command = self.command(cwd);
                command.args(args);
                for (key, value) in extra_env {
                    command.env(key, value);
                }
                // A clone of the one open handle, so a second build (Windows' job-object
                // downgrade) reads on from the same offset.
                if let Some((file, path)) = &file {
                    match file.try_clone() {
                        Ok(clone) => {
                            command.stdin(clone);
                        }
                        Err(err) => {
                            let sentence = stdin_unreadable(verb, path, &err);
                            *unreadable
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                Some(sentence);
                            return Err(err);
                        }
                    }
                }
                if bytes.is_some() {
                    command.stdin(Stdio::piped());
                }
                Ok(command)
            };
            spawn_supervised(build)
        };
        let mut child = spawned.map_err(|err| {
            let unreadable = unreadable
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            IsolateError::Git(unreadable.unwrap_or_else(|| cannot_spawn(verb, &self.binary, &err)))
        })?;
        let out = std::sync::Mutex::new(match stdout {
            Capture::Tail => Sink::Tail(TailBuffer::new(CAPTURE_TAIL)),
            Capture::Head => Sink::Head(HeadBuffer::new(DIFF_CAP)),
            Capture::HeadBytes => Sink::HeadBytes(HeadBuffer::new(DIFF_CAP)),
        });
        let err = std::sync::Mutex::new(Sink::Tail(TailBuffer::new(CAPTURE_TAIL)));
        let stdout = child.stdout().take();
        let stderr = child.stderr().take();
        let stdin_pipe = child.stdin().take();
        // Boxed rather than pinned on the stack so that dropping it drops the pipes with it.
        let mut reading = Box::pin(async {
            tokio::join!(
                read_tail(stdout, &out),
                read_tail(stderr, &err),
                write_input(stdin_pipe, bytes)
            );
        });

        let waited = tokio::time::timeout(self.budget, async {
            tokio::select! {
                status = child.wait() => (status, false),
                () = &mut reading => (child.wait().await, true),
            }
        })
        .await;

        match waited {
            Ok((status, drained)) => {
                if !drained {
                    let _ = tokio::time::timeout(PIPE_GRACE, &mut reading).await;
                }
                drop(reading);
                let status = status.map_err(|err| {
                    IsolateError::Git(format!("git {verb}: waiting failed: {err}"))
                })?;
                Ok(Captured {
                    code: status.code(),
                    stdout: into_sink(out),
                    stderr: into_string(err),
                })
            }
            Err(_elapsed) => {
                // The group on Unix, the job object on Windows: a `git` that spawned a hook or a
                // pager must not outlive the verb that started it.
                kill_within_grace(child.as_mut(), verb).await;
                Err(IsolateError::Git(timed_out(verb, self.budget)))
            }
        }
    }
}

/// Which end of a verb's stdout [`Cli::run_capturing`] keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Capture {
    /// The last [`CAPTURE_TAIL`] bytes: the line that classifies a failure is the last one.
    Tail,
    /// The first [`DIFF_CAP`] bytes: a patch is read from its first header (D55).
    Head,
    /// MOD-9 D130: the first [`DIFF_CAP`] bytes, never decoded.
    HeadBytes,
}

/// MOD-132: what a verb reads on stdin.
#[derive(Debug, Clone, Copy)]
enum Input<'a> {
    /// Nothing: every verb but [`Cli::index_pack`] and [`Cli::connected`].
    Null,
    /// These bytes, then end of file ([`Cli::connected`]'s revisions).
    Bytes(&'a [u8]),
    /// A file on this box, read from `offset` to its end.
    File {
        /// The file.
        path: &'a Path,
        /// The first byte read.
        offset: u64,
    },
}

/// Writes `bytes` into the child's stdin pipe and closes it. A write the child refuses (it exited
/// first) is left to the child's exit status to report.
async fn write_input(pipe: Option<tokio::process::ChildStdin>, bytes: Option<&[u8]>) {
    use tokio::io::AsyncWriteExt as _;

    if let (Some(mut pipe), Some(bytes)) = (pipe, bytes) {
        let _ = pipe.write_all(bytes).await;
        let _ = pipe.shutdown().await;
    }
}

/// `path` opened for reading and positioned at `offset`.
fn open_at(path: &Path, offset: u64) -> std::io::Result<std::fs::File> {
    use std::io::{Seek as _, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    Ok(file)
}

/// MOD-9 D130: one verb's exit and its undecoded stdout sink.
#[derive(Debug)]
struct Captured {
    /// `None` when the child was killed by a signal.
    code: Option<i32>,
    /// The stdout capture as [`Capture`] asked for it.
    stdout: Sink,
    /// The last [`CAPTURE_TAIL`] bytes of stderr, lossily decoded.
    stderr: String,
}

// ---------------------------------------------------------------------------------------------
// The six verbs. Each classifies its own exit before building an error, because exit 1 means two
// different things to `git merge` (blueprint H-8) and exit 128 two to `worktree remove`.
// ---------------------------------------------------------------------------------------------

/// What a successful `merge --no-ff` produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    /// The merge commit, which becomes the winner's `after_hash` (ANA-2 `:987-988`).
    pub commit: String,
}

/// MOD-139 M3 D3: what one `merge --no-ff` did — merged, or conflicted (aborted) with its paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeAttempt {
    /// The two-parent post-condition held.
    Merged(Merged),
    /// Exit 1 with no lock signature and a non-empty conflicted-path read; the merge was aborted.
    Conflicted(Vec<String>),
}

/// D25's conflict refusal: the sentence ANA-2 `:983` fixes, with the path list.
///
/// Named here rather than in `isolate/real.rs` because [`Cli::merge_no_ff`] is what detects the
/// conflict and reads the paths; `real.rs` passes the sentence straight through.
pub fn merge_conflict(paths: &[String]) -> String {
    format!("merge_conflict: {}", paths.join(", "))
}

/// D23's two `gix` post-conditions of `worktree add`: the new tree's `HEAD` is `before`, and the
/// main repository lists a locked entry at `path`.
async fn worktree_post_condition(
    repo: &Path,
    path: &Path,
    before: &str,
) -> Result<(), IsolateError> {
    let tree = path.to_path_buf();
    if blocking(move || head(&tree)).await? != before {
        return Err(broken_post_condition(
            "worktree add",
            "created a tree that does not check out",
        ));
    }
    let (main, tree) = (repo.to_path_buf(), path.to_path_buf());
    if !blocking(move || worktree_by_path(&main, &tree))
        .await?
        .is_some_and(|entry| entry.locked)
    {
        return Err(broken_post_condition(
            "worktree add",
            "created a tree that is not listed as locked",
        ));
    }
    Ok(())
}

/// The post-condition of a verb held, but the tree it made does not answer for it.
fn broken_post_condition(verb: &str, what: &str) -> IsolateError {
    IsolateError::Git(format!("git {verb}: {what}"))
}

impl Cli {
    /// D23: `git worktree add --lock --reason "htui run <run>" -b htui/<step> <path> <before>`,
    /// run in the managed checkout.
    ///
    /// Nothing is parsed from its output. Success is exit 0 **plus** two `gix` post-conditions:
    /// the new tree's `HEAD` is `before`, and the main repository lists a locked entry at `path`.
    ///
    /// # Errors
    /// [`IsolateError::Git`] with the last classifying stderr line — a branch that already exists
    /// (exit 255, unreachable after D38's reuse), a path that is already there (exit 128), an
    /// invalid start point (exit 128), or a held ref lock, which [`with_retry`] sleeps over.
    pub async fn add_worktree(
        &self,
        repo: &Path,
        path: &Path,
        step: StepId,
        run: RunId,
        before: &str,
    ) -> Result<(), IsolateError> {
        let branch = format!("htui/{step}");
        let reason = format!("htui run {run}");
        let exited = self
            .run(
                "worktree add",
                repo,
                &[
                    OsStr::new("worktree"),
                    OsStr::new("add"),
                    OsStr::new("--lock"),
                    OsStr::new("--reason"),
                    OsStr::new(&reason),
                    OsStr::new("-b"),
                    OsStr::new(&branch),
                    path.as_os_str(),
                    OsStr::new(before),
                ],
                &[],
            )
            .await?;
        if !exited.ok() {
            return Err(exited.failure("worktree add"));
        }
        worktree_post_condition(repo, path, before).await
    }

    /// `git worktree add --lock --reason "htui run <run>" <path> htui/<step>`: D23's verb onto a
    /// branch that **already exists**, so without `-b`, which refuses one.
    ///
    /// The re-make of a tree whose administrative entry was pruned from under it: the branch — and
    /// with it the step's `before_hash` — survived, the checkout did not. `base` is where the
    /// branch points; the post-conditions are [`add_worktree`](Cli::add_worktree)'s.
    ///
    /// # Errors
    /// As [`add_worktree`](Cli::add_worktree).
    pub async fn add_worktree_on_branch(
        &self,
        repo: &Path,
        path: &Path,
        step: StepId,
        run: RunId,
        base: &str,
    ) -> Result<(), IsolateError> {
        let branch = format!("htui/{step}");
        let reason = format!("htui run {run}");
        let exited = self
            .run(
                "worktree add",
                repo,
                &[
                    OsStr::new("worktree"),
                    OsStr::new("add"),
                    OsStr::new("--lock"),
                    OsStr::new("--reason"),
                    OsStr::new(&reason),
                    path.as_os_str(),
                    OsStr::new(&branch),
                ],
                &[],
            )
            .await?;
        if !exited.ok() {
            return Err(exited.failure("worktree add"));
        }
        worktree_post_condition(repo, path, base).await
    }

    /// MOD-133 M3 D3: `git worktree add --lock --reason "htui run <run>" --detach <path> <at>`,
    /// run in the managed checkout: a run's landing tree, detached at its run branch's tip so the
    /// branch is never checked out anywhere and moves only by compare-and-swap.
    ///
    /// The post-conditions are [`add_worktree`](Cli::add_worktree)'s: the new tree's `HEAD` is
    /// `at`, and the main repository lists a locked entry at `path`.
    ///
    /// # Errors
    /// As [`add_worktree`](Cli::add_worktree).
    pub async fn add_detached_worktree(
        &self,
        repo: &Path,
        path: &Path,
        run: RunId,
        at: &str,
    ) -> Result<(), IsolateError> {
        let reason = format!("htui run {run}");
        let exited = self
            .run(
                "worktree add",
                repo,
                &[
                    OsStr::new("worktree"),
                    OsStr::new("add"),
                    OsStr::new("--lock"),
                    OsStr::new("--reason"),
                    OsStr::new(&reason),
                    OsStr::new("--detach"),
                    path.as_os_str(),
                    OsStr::new(at),
                ],
                &[],
            )
            .await?;
        if !exited.ok() {
            return Err(exited.failure("worktree add"));
        }
        worktree_post_condition(repo, path, at).await
    }

    /// D23 and D46: `git worktree remove --force --force <path>`, run in the managed checkout.
    ///
    /// One `--force` for a dirty tree and the second for a locked one — ours are always both. A
    /// directory that is already gone removes cleanly (the crash-recovery case) and a path `git`
    /// has never heard of reads as already removed.
    ///
    /// # Errors
    /// [`IsolateError::Git`] for any other non-zero exit.
    pub async fn remove_worktree(&self, repo: &Path, path: &Path) -> Result<(), IsolateError> {
        let exited = self
            .run(
                "worktree remove",
                repo,
                &[
                    OsStr::new("worktree"),
                    OsStr::new("remove"),
                    OsStr::new("--force"),
                    OsStr::new("--force"),
                    path.as_os_str(),
                ],
                &[],
            )
            .await?;
        if exited.ok()
            || (exited.code == Some(128) && exited.stderr.contains("is not a working tree"))
        {
            return Ok(());
        }
        Err(exited.failure("worktree remove"))
    }

    /// D47: `git reset --hard <target>` in `tree`, the verb that replaced a hand-composed `gix`
    /// checkout over a populated directory.
    ///
    /// Post-condition: the tree's `HEAD` is `target` and [`is_dirty`] is false. Untracked files
    /// survive unless `target` tracks their path, which is written over them without a word; a
    /// caller that must not lose one asks [`untracked_paths_base_tracks`] first (plan D121).
    ///
    /// Plan D160: the verb runs on a task of its own through `detached`, so a caller whose
    /// future is dropped mid-reset (a preempted or abandoned walk) lets `git` finish rather than
    /// SIGKILLing it with `index.lock` held.
    ///
    /// # Errors
    /// [`IsolateError::Git`] for a non-zero exit — a held `index.lock` among them, which
    /// [`with_retry`] sleeps over — or for a post-condition that does not hold.
    pub async fn reset_hard(&self, tree: &Path, target: &str) -> Result<(), IsolateError> {
        let cli = self.clone();
        let (tree, target) = (tree.to_path_buf(), target.to_owned());
        detached("reset --hard", async move {
            cli.reset_hard_attached(&tree, &target).await
        })
        .await
    }

    /// [`reset_hard`](Cli::reset_hard) on the caller's own task: the body [`detached`] runs.
    async fn reset_hard_attached(&self, tree: &Path, target: &str) -> Result<(), IsolateError> {
        let exited = self
            .run(
                "reset --hard",
                tree,
                &[
                    OsStr::new("reset"),
                    OsStr::new("--hard"),
                    OsStr::new(target),
                ],
                &[],
            )
            .await?;
        if !exited.ok() {
            return Err(exited.failure("reset --hard"));
        }
        let read = tree.to_path_buf();
        let (at, dirty) = blocking(move || Ok((head(&read)?, is_dirty(&read)?))).await?;
        if at != target || dirty {
            return Err(broken_post_condition(
                "reset --hard",
                "left a tree that is not at the target or not clean",
            ));
        }
        Ok(())
    }

    /// MOD-139 M3 D3: D25's merge under any `message`, detached (plan D160) like
    /// [`merge_no_ff`](Cli::merge_no_ff): `git -c merge.log=false merge --no-ff --no-edit -m
    /// <message> <after>` in `path`, onto whatever `HEAD` names there, with the post-condition
    /// that the new `HEAD`'s parents are exactly `[before, after]`.
    ///
    /// The pre-merge of integrate's tree (`htui: premerge <part step>`) and D25's reconcile
    /// (`htui: reconcile <step>`, through `merge_no_ff`) are the two callers.
    ///
    /// # Errors
    /// As [`merge_no_ff`](Cli::merge_no_ff), less the conflict: that is
    /// `Ok(MergeAttempt::Conflicted(paths))`, answered after `--abort` restored the tree.
    pub async fn merge_no_ff_as(
        &self,
        path: &Path,
        message: &str,
        before: &str,
        after: &str,
    ) -> Result<MergeAttempt, IsolateError> {
        let cli = self.clone();
        let (path, message, before, after) = (
            path.to_path_buf(),
            message.to_owned(),
            before.to_owned(),
            after.to_owned(),
        );
        detached("merge", async move {
            cli.merge_no_ff_reading(&path, &message, &before, &after, conflicted_paths)
                .await
        })
        .await
    }

    /// D25: `git -c merge.log=false merge --no-ff --no-edit -m "htui: reconcile <step>" <after>`
    /// in the primary checkout, under the four identity variables. Plan D148: `merge.log` is off
    /// so a primary that sets it still gets D25's exact message; `--no-verify` is not passed, so
    /// the user's hooks stay their policy (plan D147 reads past a body they add).
    ///
    /// Exit 0 is checked against `gix`: the new `HEAD`'s parents must be exactly
    /// `[before, after]`, `before` being the primary's `HEAD` at the call — the step's base, or a
    /// descendant of it once another run has merged (plan D136). Exit 1 is where the care goes — it is both "conflict" and "somebody
    /// holds `index.lock`" (blueprint H-8), and both leave `MERGE_HEAD` behind — so the lock
    /// signature is consulted *first* and only the remainder is a conflict. Every failing path
    /// aborts the half-merge before it returns, and the abort is itself retried, so a caller that
    /// sleeps and tries again does not meet a `MERGE_HEAD` it left there (H-7).
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with [`merge_conflict`] for a real conflict;
    /// [`IsolateError::Git`] for a held lock (retried) or any other non-zero exit; whichever error
    /// `merge --abort` produced, if the abort is what failed — the primary is then mid-merge and
    /// the operator has to be told so; [`IsolateError::Git`] from the conflicted-paths read when
    /// that read failed and the abort after it succeeded.
    ///
    /// Plan D160: the whole merge, its own abort included, runs on a task of its own through
    /// `detached`, so a caller whose future is dropped mid-merge — inside a hook, say — lets
    /// `git` conclude or abort the merge rather than SIGKILLing it and leaving the primary
    /// half-done.
    pub async fn merge_no_ff(
        &self,
        primary: &Path,
        step: StepId,
        before: &str,
        after: &str,
    ) -> Result<Merged, IsolateError> {
        match self
            .merge_no_ff_as(primary, &reconcile_message(step), before, after)
            .await?
        {
            MergeAttempt::Merged(merged) => Ok(merged),
            MergeAttempt::Conflicted(paths) => Err(IsolateError::Refused(merge_conflict(&paths))),
        }
    }

    /// [`merge_no_ff_as`](Cli::merge_no_ff_as) with the conflicted-paths read passed in: the only seam
    /// through which a test can make that read fail while leaving the index `--abort` needs intact.
    /// It runs on the caller's own task — it is the body [`detached`] runs — so its abort is the
    /// attached one.
    async fn merge_no_ff_reading(
        &self,
        primary: &Path,
        message: &str,
        before: &str,
        after: &str,
        read_conflicts: fn(&Path) -> Result<Vec<String>, IsolateError>,
    ) -> Result<MergeAttempt, IsolateError> {
        let exited = self
            .run(
                "merge",
                primary,
                &[
                    OsStr::new("-c"),
                    OsStr::new("merge.log=false"),
                    OsStr::new("merge"),
                    OsStr::new("--no-ff"),
                    OsStr::new("--no-edit"),
                    OsStr::new("-m"),
                    OsStr::new(message),
                    OsStr::new(after),
                ],
                &IDENTITY_ENV,
            )
            .await?;

        if exited.ok() {
            let read = primary.to_path_buf();
            let (parents, commit) =
                blocking(move || Ok((head_parents(&read)?, head(&read)?))).await?;
            if parents != [before, after] {
                return Err(broken_post_condition(
                    "merge",
                    "the merge commit's parents are not [HEAD, after_hash]",
                ));
            }
            return Ok(MergeAttempt::Merged(Merged { commit }));
        }

        // A lock, a conflict or anything else: read the paths first, because `--abort` throws the
        // stage entries away, then restore the primary, then classify. A read that fails must not
        // skip the abort — that would leave `MERGE_HEAD` in the user's tree — so it is held until
        // the primary is restored and surfaced only then.
        let mut read_failed = None;
        let conflicted = if exited.code == Some(1) && lock_signature(&exited.stderr).is_none() {
            let read = primary.to_path_buf();
            blocking(move || read_conflicts(&read))
                .await
                .unwrap_or_else(|err| {
                    tracing::warn!(%err, "the conflicted paths could not be read; aborting anyway");
                    read_failed = Some(err);
                    Vec::new()
                })
        } else {
            Vec::new()
        };
        with_retry("merge --abort", || self.abort_merge_attached(primary)).await?;

        if let Some(err) = read_failed {
            Err(err)
        } else if conflicted.is_empty() {
            Err(exited.failure("merge"))
        } else {
            Ok(MergeAttempt::Conflicted(conflicted))
        }
    }

    /// `git merge --abort` in `primary`; "There is no merge to abort" is success.
    ///
    /// # Errors
    /// [`IsolateError::Git`] for any other non-zero exit, which leaves the primary mid-merge and
    /// is never swallowed (blueprint H-7).
    ///
    /// Plan D160: on a task of its own through `detached`, as [`merge_no_ff`](Cli::merge_no_ff)
    /// is, so a dropped caller cannot leave the abort half-done either.
    pub async fn abort_merge(&self, primary: &Path) -> Result<(), IsolateError> {
        let cli = self.clone();
        let primary = primary.to_path_buf();
        detached("merge --abort", async move {
            cli.abort_merge_attached(&primary).await
        })
        .await
    }

    /// [`abort_merge`](Cli::abort_merge) on the caller's own task: the body [`detached`] runs, and
    /// what [`merge_no_ff_reading`](Cli::merge_no_ff_reading), already detached, calls.
    async fn abort_merge_attached(&self, primary: &Path) -> Result<(), IsolateError> {
        let exited = self
            .run(
                "merge --abort",
                primary,
                &[OsStr::new("merge"), OsStr::new("--abort")],
                &[],
            )
            .await?;
        if exited.ok()
            || (exited.code == Some(128) && exited.stderr.contains("There is no merge to abort"))
        {
            return Ok(());
        }
        Err(exited.failure("merge --abort"))
    }

    /// MOD-4 milestone 4 D55 and A-4: `git diff --no-color --no-ext-diff --no-textconv
    /// --src-prefix=a/ --dst-prefix=b/ [--stat] <before> <after> --` in `repo`, under
    /// `COLUMNS=80`, with stdout head-capped at [`DIFF_CAP`].
    ///
    /// The flags are `git diff --help`'s: `--no-color` because the text is read by an agent, not a
    /// terminal; `--no-ext-diff` and `--no-textconv` keep `diff.external` and textconv drivers
    /// out of an orchestrator path; the explicit `--src-prefix`/`--dst-prefix` defeat
    /// `diff.noprefix` and `diff.mnemonicPrefix`; the trailing `--` keeps a revision from ever
    /// being read as a path. The stdout is the product and is returned verbatim, with
    /// `\n[diff truncated at 64 KiB]` appended when it overflowed. Not retried: a read (M3 D39).
    ///
    /// # Errors
    /// [`IsolateError::Git`] for a spawn or budget failure, or for a non-zero exit (a revision the
    /// repository does not hold, among them).
    pub async fn diff(
        &self,
        repo: &Path,
        before: &str,
        after: &str,
        stat: bool,
    ) -> Result<String, IsolateError> {
        let mut args = vec![
            OsStr::new("diff"),
            OsStr::new("--no-color"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new("--src-prefix=a/"),
            OsStr::new("--dst-prefix=b/"),
        ];
        if stat {
            args.push(OsStr::new("--stat"));
        }
        args.extend([OsStr::new(before), OsStr::new(after), OsStr::new("--")]);
        let exited = self
            .run_capturing("diff", repo, &args, &[DIFF_COLUMNS], Capture::Head)
            .await?;
        if !exited.ok() {
            return Err(exited.failure("diff"));
        }
        Ok(exited.stdout)
    }

    /// MOD-9 D119/D130: `git diff --no-color --name-only -z --no-renames --no-ext-diff
    /// --no-textconv <before> <after> --` in `repo`, stdout head-capped at [`DIFF_CAP`] as bytes.
    ///
    /// The flags are [`diff`](Cli::diff)'s discipline plus `-z`, which removes git's path quoting,
    /// and `--no-renames`, which lists a rename under its old and its new name. The bytes are never
    /// decoded as a whole (`parse_name_only`): a lossy decode would turn a non-UTF-8 name into a
    /// plausible path. Not retried: a read (M3 D39).
    ///
    /// # Errors
    /// [`IsolateError::Git`] for a spawn or budget failure, or for a non-zero exit (a revision the
    /// repository does not hold, among them), named `git diff` as [`diff`](Cli::diff)'s are.
    pub async fn name_only(
        &self,
        repo: &Path,
        before: &str,
        after: &str,
    ) -> Result<NameOnly, IsolateError> {
        let args = [
            OsStr::new("diff"),
            OsStr::new("--no-color"),
            OsStr::new("--name-only"),
            OsStr::new("-z"),
            OsStr::new("--no-renames"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new(before),
            OsStr::new(after),
            OsStr::new("--"),
        ];
        let captured = self
            .run_captured("diff", repo, &args, &[], Capture::HeadBytes, Input::Null)
            .await?;
        if captured.code != Some(0) {
            return Err(Exited {
                code: captured.code,
                stdout: String::new(),
                stderr: captured.stderr,
            }
            .failure("diff"));
        }
        let (bytes, overflowed) = captured.stdout.into_bytes();
        Ok(parse_name_only(&bytes, overflowed))
    }

    /// MOD-166 D7: `git diff --no-color --name-only -z --no-renames --no-ext-diff --no-textconv
    /// <pinned>...<head> -- <paths>` in `repo` under `GIT_LITERAL_PATHSPECS=1`: those of `paths`
    /// the default branch changed since its merge-base with `pinned`, as
    /// [`name_only`](Cli::name_only) reads them.
    ///
    /// Three-dot, so a pin on a run branch that is not merged yet is not flagged by the run's own
    /// work, and a `--no-ff` merge (which makes the pin an ancestor of `head`) compares exactly.
    /// The paths are literal: a `*` or a `:` in one is a name, never a pattern or a magic
    /// pathspec. No path asks nothing, and answers none without spawning git. Not retried: a read.
    ///
    /// # Errors
    /// [`IsolateError::Refused`] when `pinned` or `head` starts with `-` (never an option);
    /// [`IsolateError::Git`] as [`name_only`](Cli::name_only)'s, a revision the repository does
    /// not hold among them.
    pub async fn changed_since(
        &self,
        repo: &Path,
        pinned: &str,
        head: &str,
        paths: &[String],
    ) -> Result<NameOnly, IsolateError> {
        if paths.is_empty() {
            return Ok(NameOnly::default());
        }
        if pinned.starts_with('-') || head.starts_with('-') {
            return Err(IsolateError::Refused(format!(
                "git diff: `{pinned}...{head}` is not a range"
            )));
        }
        let range = format!("{pinned}...{head}");
        let mut args = vec![
            OsStr::new("diff"),
            OsStr::new("--no-color"),
            OsStr::new("--name-only"),
            OsStr::new("-z"),
            OsStr::new("--no-renames"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new(&range),
            OsStr::new("--"),
        ];
        args.extend(paths.iter().map(OsStr::new));
        let captured = self
            .run_captured(
                "diff",
                repo,
                &args,
                &[("GIT_LITERAL_PATHSPECS", "1")],
                Capture::HeadBytes,
                Input::Null,
            )
            .await?;
        if captured.code != Some(0) {
            return Err(Exited {
                code: captured.code,
                stdout: String::new(),
                stderr: captured.stderr,
            }
            .failure("diff"));
        }
        let (bytes, overflowed) = captured.stdout.into_bytes();
        Ok(parse_name_only(&bytes, overflowed))
    }

    /// MOD-166 D8: `git diff --no-color --no-renames --no-ext-diff --no-textconv
    /// <pinned>...<head> -- <paths>` in `repo` under `GIT_LITERAL_PATHSPECS=1`: the unified patch
    /// of those of `paths` the default branch changed since its merge-base with `pinned`, the
    /// range and the literal paths of [`changed_since`](Cli::changed_since). The first
    /// [`PIN_VIEW_DIFF_MAX`] bytes, cut at a character boundary, and whether anything was cut.
    /// No path asks nothing, and answers an empty patch without spawning git. Not retried: a
    /// read.
    ///
    /// # Errors
    /// [`IsolateError::Refused`] when `pinned` or `head` starts with `-` (never an option);
    /// [`IsolateError::Git`] as [`changed_since`](Cli::changed_since)'s.
    pub async fn unified_diff_since(
        &self,
        repo: &Path,
        pinned: &str,
        head: &str,
        paths: &[String],
    ) -> Result<(String, bool), IsolateError> {
        if paths.is_empty() {
            return Ok((String::new(), false));
        }
        if pinned.starts_with('-') || head.starts_with('-') {
            return Err(IsolateError::Refused(format!(
                "git diff: `{pinned}...{head}` is not a range"
            )));
        }
        let range = format!("{pinned}...{head}");
        let mut args = vec![
            OsStr::new("diff"),
            OsStr::new("--no-color"),
            OsStr::new("--no-renames"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new(&range),
            OsStr::new("--"),
        ];
        args.extend(paths.iter().map(OsStr::new));
        let captured = self
            .run_captured(
                "diff",
                repo,
                &args,
                &[("GIT_LITERAL_PATHSPECS", "1")],
                Capture::HeadBytes,
                Input::Null,
            )
            .await?;
        if captured.code != Some(0) {
            return Err(Exited {
                code: captured.code,
                stdout: String::new(),
                stderr: captured.stderr,
            }
            .failure("diff"));
        }
        let (bytes, overflowed) = captured.stdout.into_bytes();
        Ok(cut_patch(&bytes, overflowed))
    }
}

/// [`Cli::unified_diff_since`]'s patch: `bytes` cut to [`PIN_VIEW_DIFF_MAX`] at a character
/// boundary and decoded, with whether it was cut (or `overflowed` the capture before).
fn cut_patch(bytes: &[u8], overflowed: bool) -> (String, bool) {
    let cut = bytes.len() > PIN_VIEW_DIFF_MAX;
    let kept = &bytes[..bytes.len().min(PIN_VIEW_DIFF_MAX)];
    let kept = match std::str::from_utf8(kept) {
        // A character the cut split: drop its start rather than decode it to U+FFFD.
        Err(err) if err.error_len().is_none() && (cut || overflowed) => &kept[..err.valid_up_to()],
        _ => kept,
    };
    (
        String::from_utf8_lossy(kept).into_owned(),
        cut || overflowed,
    )
}

// ---------------------------------------------------------------------------------------------
// MOD-132: the bundle verbs a target's seed and collect are built from. None runs a hook: each
// is spawned under `-c core.hooksPath=/dev/null`, and none of them checks a tree out.
// ---------------------------------------------------------------------------------------------

/// The config pair every bundle verb runs under.
const NO_HOOKS: [&str; 2] = ["-c", "core.hooksPath=/dev/null"];

impl Cli {
    /// MOD-132 plan P5: `git bundle create <out> <full_ref>` in `repo`: every commit `full_ref`
    /// reaches, as one bundle file. `full_ref` must be a full ref name (B3: a bundle tip is a
    /// ref, never a bare hash) and `out` an absolute path that does not exist yet; nothing is ever
    /// overwritten. Runs under this `Cli`'s budget: call it on
    /// [`with_transfer_budget`](Cli::with_transfer_budget).
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with [`bundle_out_exists`] or [`bundle_args_refused`];
    /// [`IsolateError::Git`] for a spawn or budget failure, a non-zero exit (B2's empty bundle
    /// among them), or no file written.
    pub async fn bundle_create(
        &self,
        repo: &Path,
        full_ref: &str,
        out: &Path,
    ) -> Result<(), IsolateError> {
        if !full_ref.starts_with("refs/")
            || gix::validate::reference::name(full_ref.as_bytes().into()).is_err()
            || out.is_relative()
        {
            return Err(IsolateError::Refused(bundle_args_refused(full_ref, out)));
        }
        if out.symlink_metadata().is_ok() {
            return Err(IsolateError::Refused(bundle_out_exists(out)));
        }
        let exited = self
            .run(
                "bundle create",
                repo,
                &[
                    OsStr::new(NO_HOOKS[0]),
                    OsStr::new(NO_HOOKS[1]),
                    OsStr::new("bundle"),
                    OsStr::new("create"),
                    out.as_os_str(),
                    OsStr::new(full_ref),
                ],
                &[],
            )
            .await?;
        if !exited.ok() {
            return Err(exited.failure("bundle create"));
        }
        if !out.is_file() {
            return Err(broken_post_condition(
                "bundle create",
                "no bundle file was written",
            ));
        }
        Ok(())
    }

    /// MOD-132 plan P6: `git bundle verify <file>` in `repo`: the file is a bundle and `repo`
    /// holds every prerequisite it names.
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with [`bundle_unverified`] for a non-zero exit;
    /// [`IsolateError::Git`] for a spawn or budget failure or a signal.
    pub async fn bundle_verify(&self, repo: &Path, file: &Path) -> Result<(), IsolateError> {
        let exited = self
            .run(
                "bundle verify",
                repo,
                &[
                    OsStr::new(NO_HOOKS[0]),
                    OsStr::new(NO_HOOKS[1]),
                    OsStr::new("bundle"),
                    OsStr::new("verify"),
                    file.as_os_str(),
                ],
                &[],
            )
            .await?;
        refused_unless_ok(&exited, "bundle verify", |line| {
            bundle_unverified(repo, file, line)
        })
    }

    /// MOD-132 plan P6: `git index-pack --stdin --fix-thin --strict --max-input-size=<max>` in
    /// `repo`, its stdin the bytes of `file` from `offset` on (a bundle's pack starts after its
    /// header). Every object is fsck'd before any is kept (B6): the check `git fetch` skips on a
    /// bundle (B5). A refused pack leaves no object behind. Runs under this `Cli`'s budget: call
    /// it on [`with_transfer_budget`](Cli::with_transfer_budget), and on
    /// [`in_quarantine`](Cli::in_quarantine) to keep the pack out of `repo` (R1b M4).
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with [`pack_refused`] for a non-zero exit (a pack over
    /// `max_input_size` bytes among them); [`IsolateError::Git`] when `file` cannot be read, for
    /// a spawn or budget failure, or a signal.
    pub async fn index_pack(
        &self,
        repo: &Path,
        file: &Path,
        offset: u64,
        max_input_size: u64,
    ) -> Result<(), IsolateError> {
        let max = format!("--max-input-size={max_input_size}");
        let args = [
            OsStr::new(NO_HOOKS[0]),
            OsStr::new(NO_HOOKS[1]),
            OsStr::new("index-pack"),
            OsStr::new("--stdin"),
            OsStr::new("--fix-thin"),
            OsStr::new("--strict"),
            OsStr::new(&max),
        ];
        let captured = self
            .run_captured(
                "index-pack",
                repo,
                &args,
                &[],
                Capture::Tail,
                Input::File { path: file, offset },
            )
            .await?;
        let exited = Exited {
            code: captured.code,
            stdout: String::new(),
            stderr: captured.stderr,
        };
        refused_unless_ok(&exited, "index-pack", |line| pack_refused(repo, file, line))
    }

    /// MOD-132 plan P6: whether `tip` is connected in `repo`: `git rev-list --objects --quiet
    /// --stdin` fed `<tip>` and `^<not>` for each of `not` exits 0, so every object `tip` reaches,
    /// short of the commits in `not`, is present. A missing parent, tree or blob is `false`. The
    /// revisions go on stdin, so a long `not` list never meets an argv limit. Not retried: a read.
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with [`not_a_hash`] when `tip` or an entry of `not` is not a
    /// full lowercase hash (so none can be read as an option); [`IsolateError::Git`] for a spawn
    /// or budget failure or a signal.
    pub async fn connected(
        &self,
        repo: &Path,
        tip: &str,
        not: &[String],
    ) -> Result<bool, IsolateError> {
        if let Some(bad) = std::iter::once(tip)
            .chain(not.iter().map(String::as_str))
            .find(|hash| !crate::target::bundle::is_full_hash(hash))
        {
            return Err(IsolateError::Refused(not_a_hash(repo, bad)));
        }
        let mut revisions = format!("{tip}\n");
        for hash in not {
            revisions.push('^');
            revisions.push_str(hash);
            revisions.push('\n');
        }
        let args = [
            OsStr::new("rev-list"),
            OsStr::new("--objects"),
            OsStr::new("--quiet"),
            OsStr::new("--stdin"),
        ];
        let captured = self
            .run_captured(
                "rev-list",
                repo,
                &args,
                &[],
                Capture::Tail,
                Input::Bytes(revisions.as_bytes()),
            )
            .await?;
        match captured.code {
            Some(0) => Ok(true),
            Some(_) => Ok(false),
            None => Err(IsolateError::Git(killed_by_signal("rev-list"))),
        }
    }

    /// MOD-132 R1b M1: the kind `git cat-file -t` names for `hash` in `repo` (`"commit"`,
    /// `"tree"`, `"tag"`, `"blob"`), or `None` when `repo` does not hold it. Read through this
    /// `Cli`'s [`ObjectQuarantine`], if it has one. Not retried: a read.
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with [`not_a_hash`] when `hash` is not a full lowercase hash;
    /// [`IsolateError::Git`] for a spawn or budget failure or a signal.
    pub async fn object_kind(
        &self,
        repo: &Path,
        hash: &str,
    ) -> Result<Option<String>, IsolateError> {
        if !crate::target::bundle::is_full_hash(hash) {
            return Err(IsolateError::Refused(not_a_hash(repo, hash)));
        }
        let args = [OsStr::new("cat-file"), OsStr::new("-t"), OsStr::new(hash)];
        let exited = self.run("cat-file", repo, &args, &[]).await?;
        match exited.code {
            Some(0) => Ok(Some(exited.stdout.trim().to_owned())),
            Some(_) => Ok(None),
            None => Err(exited.failure("cat-file")),
        }
    }

    /// MOD-132 R1b M4: whether the commit `ancestor` is reachable from the commit `descendant`
    /// in `repo` (`git merge-base --is-ancestor`), read through this `Cli`'s
    /// [`ObjectQuarantine`], if it has one: the `gix` read [`is_ancestor`] does not see a
    /// quarantine. Not retried: a read.
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with [`not_a_hash`] when either is not a full lowercase hash;
    /// [`IsolateError::Git`] for any exit but 0 and 1 (a missing commit among them), a spawn or
    /// budget failure, or a signal.
    pub async fn is_ancestor_of(
        &self,
        repo: &Path,
        ancestor: &str,
        descendant: &str,
    ) -> Result<bool, IsolateError> {
        if let Some(bad) = [ancestor, descendant]
            .into_iter()
            .find(|hash| !crate::target::bundle::is_full_hash(hash))
        {
            return Err(IsolateError::Refused(not_a_hash(repo, bad)));
        }
        let args = [
            OsStr::new("merge-base"),
            OsStr::new("--is-ancestor"),
            OsStr::new(ancestor),
            OsStr::new(descendant),
        ];
        let exited = self.run("merge-base", repo, &args, &[]).await?;
        match exited.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(exited.failure("merge-base")),
        }
    }
}

/// The `GIT_ALTERNATE_OBJECT_DIRECTORIES` entry naming `dir`: as it is, unless it holds the list
/// separator or starts with `"`, in which case it is C-quoted, as `git` reads such an entry.
fn alternate_entry(dir: &Path) -> OsString {
    let separator = if cfg!(windows) { ';' } else { ':' };
    match dir.to_str() {
        Some(text) if text.contains(separator) || text.starts_with('"') => {
            let mut quoted = String::with_capacity(text.len() + 2);
            quoted.push('"');
            for c in text.chars() {
                if matches!(c, '"' | '\\') {
                    quoted.push('\\');
                }
                quoted.push(c);
            }
            quoted.push('"');
            quoted.into()
        }
        // A non-UTF-8 path is passed as it is: a separator byte in one splits the entry, and
        // the alternate is then simply not found, which fails the verb rather than widening it.
        _ => dir.as_os_str().to_owned(),
    }
}

/// MOD-132 R1b M4: `repo`'s own object directory, absolute (the common directory's `objects`,
/// so a linked worktree names its main repository's).
///
/// # Errors
/// [`IsolateError::Git`] when the repository cannot be opened or its path made absolute.
pub fn objects_dir(repo: &Path) -> Result<PathBuf, IsolateError> {
    let objects = open(repo)?.common_dir().join("objects");
    std::path::absolute(&objects).map_err(|err| {
        IsolateError::Git(format!(
            "cannot resolve the object directory {}: {err}",
            objects.display()
        ))
    })
}

/// MOD-132 R1b M4: moves every pack `quarantine` holds into its repository's `objects/pack/`:
/// the `.pack` and its other files first and the `.idx` last, since a pack is visible once its
/// index is. Each is renamed; across filesystems it is copied beside its destination under a
/// temporary name and renamed from there, so a reader never sees half a file. A synchronous
/// filesystem call: an async caller runs it on the blocking pool.
///
/// # Errors
/// [`IsolateError::Git`] when the quarantine cannot be read or a file cannot be moved.
pub fn migrate_quarantine(quarantine: &ObjectQuarantine) -> Result<(), IsolateError> {
    let from = quarantine.dir.join("pack");
    let to = quarantine.objects.join("pack");
    let failed = |what: &Path, err: &std::io::Error| {
        IsolateError::Git(format!(
            "cannot move {} into {}: {err}",
            what.display(),
            to.display()
        ))
    };
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&from) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<_, _>>()
            .map_err(|err| failed(&from, &err))?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(failed(&from, &err)),
    };
    // Packs only: `index-pack`'s own `tmp_*` leftovers stay behind with the quarantine.
    files.retain(|file| {
        file.file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with("pack-"))
    });
    files.sort_by_key(|file| {
        (
            file.extension().is_some_and(|ext| ext == "idx"),
            file.clone(),
        )
    });
    std::fs::create_dir_all(&to).map_err(|err| failed(&to, &err))?;
    for file in files {
        let name = file.file_name().expect("a directory entry has a name");
        let dest = to.join(name);
        if std::fs::rename(&file, &dest).is_ok() {
            continue;
        }
        let mut staged_name = OsString::from("tmp_htui_");
        staged_name.push(name);
        let staged = to.join(staged_name);
        std::fs::copy(&file, &staged)
            .and_then(|_| std::fs::rename(&staged, &dest))
            .map_err(|err| {
                let _ = std::fs::remove_file(&staged);
                failed(&file, &err)
            })?;
    }
    Ok(())
}

/// `Ok` for exit 0; a signal is [`IsolateError::Git`]; any other exit is
/// [`IsolateError::Refused`] with `sentence` over the classifying stderr line.
fn refused_unless_ok(
    exited: &Exited,
    verb: &str,
    sentence: impl FnOnce(&str) -> String,
) -> Result<(), IsolateError> {
    match exited.code {
        Some(0) => Ok(()),
        None => Err(exited.failure(verb)),
        Some(code) => {
            let fallback = format!("exit status {code} with no stderr");
            Err(IsolateError::Refused(sentence(
                exited.message().unwrap_or(&fallback),
            )))
        }
    }
}

/// MOD-9 D119: one range's changed names, in git's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameOnly {
    /// Repo-relative, `/`-separated names; a non-UTF-8 or empty one was dropped.
    pub paths: Vec<String>,
    /// MOD-132 P9: the non-UTF-8 names [`paths`](Self::paths) dropped, lossily decoded, in git's
    /// order. A lossy decode keeps every ASCII byte, so a reader matching ASCII patterns (collect's
    /// host-executing paths) still sees a name it must not miss; never a path to open.
    pub unreadable: Vec<String>,
    /// The output overflowed [`DIFF_CAP`]; the partial last entry was dropped.
    pub truncated: bool,
}

/// MOD-9 D130: NUL-split; the final segment is always dropped (empty when git finished its last
/// entry, partial when the cap cut it); an empty entry is dropped, a non-UTF-8 one goes to
/// `unreadable` lossily decoded (MOD-132 P9); `truncated = overflowed`.
fn parse_name_only(bytes: &[u8], overflowed: bool) -> NameOnly {
    let mut segments: Vec<&[u8]> = bytes.split(|byte| *byte == 0).collect();
    // `-z` ends every whole entry with a NUL, so the last segment is empty when git finished and
    // the cut entry when the cap stopped it: either way it is not a name.
    segments.pop();
    let mut names = NameOnly {
        truncated: overflowed,
        ..NameOnly::default()
    };
    for segment in segments.into_iter().filter(|segment| !segment.is_empty()) {
        match std::str::from_utf8(segment) {
            Ok(path) => names.paths.push(path.to_owned()),
            Err(_) => names
                .unreadable
                .push(String::from_utf8_lossy(segment).into_owned()),
        }
    }
    names
}

// ---------------------------------------------------------------------------------------------
// MOD-133 D8: landing's two network verbs, `ls-remote` and `push`.
// ---------------------------------------------------------------------------------------------

/// MOD-133 F2 L4: where [`ssh_command`] reads git's own choice of ssh command from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SshSources<'a> {
    /// This process's `GIT_SSH_COMMAND`, which [`SCRUBBED_ENV`] keeps (as it keeps
    /// `SSH_AUTH_SOCK`).
    pub inherited: Option<&'a str>,
    /// This process's `GIT_SSH` (a plink, say).
    pub git_ssh: Option<&'a str>,
    /// The repository's `core.sshCommand`.
    pub configured: Option<&'a str>,
}

impl Cli {
    /// MOD-133 F2 M1: [`LS_REMOTE_TIMEOUT`], or this `git`'s own budget when that is shorter (a
    /// test's).
    fn ls_remote_budget(&self) -> Duration {
        self.budget.min(LS_REMOTE_TIMEOUT)
    }

    /// MOD-133 F2 L4: [`ssh_command`] over this process's `GIT_SSH_COMMAND` and `GIT_SSH` and, when
    /// neither is set, `cwd`'s `core.sshCommand` (`git config --get`, so includes and the global
    /// file count as git counts them; a failed read is an unset one).
    async fn network_ssh(&self, cwd: &Path) -> Option<String> {
        let inherited = inherited_env("GIT_SSH_COMMAND");
        let git_ssh = inherited_env("GIT_SSH");
        let configured = if inherited
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        {
            None
        } else {
            self.run(
                "config",
                cwd,
                &[
                    OsStr::new("config"),
                    OsStr::new("--get"),
                    OsStr::new("core.sshCommand"),
                ],
                &[],
            )
            .await
            .ok()
            .filter(Exited::ok)
            .map(|exited| exited.stdout.trim().to_owned())
        };
        ssh_command(SshSources {
            inherited: inherited.as_deref(),
            git_ssh: git_ssh.as_deref(),
            configured: configured.as_deref(),
        })
    }

    /// MOD-133 D8: `git ls-remote -- <remote> refs/heads/<target>` in `cwd`, under
    /// [`network_env`] and [`LS_REMOTE_TIMEOUT`] (F2 M1): the remote's target tip. `None` when the
    /// remote has no such branch **and** when the verb failed (an unreachable remote, a refused
    /// credential): landing then pushes, and the push's own failure is the one reported.
    ///
    /// # Errors
    /// [`IsolateError::Git`] when the verb cannot be spawned or outlives its budget.
    pub async fn ls_remote(
        &self,
        cwd: &Path,
        remote: &str,
        target: &str,
    ) -> Result<Option<String>, IsolateError> {
        let reference = format!("refs/heads/{target}");
        let ssh = self.network_ssh(cwd).await;
        let bounded = Self {
            budget: self.ls_remote_budget(),
            ..self.clone()
        };
        let exited = bounded
            .run(
                "ls-remote",
                cwd,
                &[
                    OsStr::new("ls-remote"),
                    OsStr::new("--"),
                    OsStr::new(remote),
                    OsStr::new(&reference),
                ],
                &network_env(ssh.as_deref()),
            )
            .await?;
        if !exited.ok() {
            return Ok(None);
        }
        Ok(parse_ls_remote(&exited.stdout, &reference))
    }

    /// MOD-133 D8: [`push_args`] in `cwd`, under [`network_env`] and [`VERB_TIMEOUT`]: the
    /// fast-forward of the remote's `target` to `tip`, classified. A failure that never reached
    /// the remote (`transport_failure`) is [`Pushed::Unreachable`] (F2 L1).
    ///
    /// # Errors
    /// [`IsolateError::Git`] when the verb cannot be spawned or outlives its budget.
    pub async fn push(
        &self,
        cwd: &Path,
        remote: &str,
        tip: &str,
        target: &str,
    ) -> Result<Pushed, IsolateError> {
        let args = push_args(remote, tip, target);
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        let ssh = self.network_ssh(cwd).await;
        let exited = self
            .run("push", cwd, &args, &network_env(ssh.as_deref()))
            .await?;
        Ok(if exited.ok() {
            Pushed::Done
        } else if rejected_as_moved(&exited) {
            Pushed::NonFastForward
        } else if transport_failure(&exited.stderr) {
            Pushed::Unreachable(network_failure(&exited))
        } else {
            Pushed::Failed(network_failure(&exited))
        })
    }
}

impl Cli {
    /// MOD-116 M3 D8: [`CLONE_TIMEOUT`], or this `git`'s own budget when a test shortened it below
    /// [`VERB_TIMEOUT`]. Not [`ls_remote_budget`](Cli::ls_remote_budget)'s `min`: production's
    /// budget is [`VERB_TIMEOUT`], and a clone gets longer than that.
    fn clone_budget(&self) -> Duration {
        if self.budget < VERB_TIMEOUT {
            self.budget
        } else {
            CLONE_TIMEOUT
        }
    }

    /// MOD-116 M3 D8: [`clone_args`] in `dest`'s parent, under [`network_env`],
    /// [`CLONE_PROTOCOLS`] and [`CLONE_TIMEOUT`]: `url` cloned into `dest`, which git creates (or
    /// which exists and is empty). Nothing is parsed; the
    /// caller reads the clone back with [`repo_facts`] (an empty remote clones with exit 0 and an
    /// unborn `HEAD`). A relative `dest` is taken against this process's working directory.
    ///
    /// # Errors
    /// [`IsolateError::Refused`] with `git clone: <git's line, every URL's userinfo dropped>` on
    /// a non-zero exit, or when `dest` has no parent; [`IsolateError::Git`] when the verb cannot
    /// be spawned or outlives its budget.
    pub async fn clone_repo(&self, url: &str, dest: &Path) -> Result<(), IsolateError> {
        let dest = std::path::absolute(dest).map_err(|err| {
            IsolateError::Refused(format!(
                "git clone: cannot resolve {}: {err}",
                dest.display()
            ))
        })?;
        let Some(parent) = dest.parent() else {
            return Err(IsolateError::Refused(format!(
                "git clone: {} has no parent folder",
                dest.display()
            )));
        };
        let args = clone_args(url, &dest);
        let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        let ssh = self.network_ssh(parent).await;
        let bounded = Self {
            budget: self.clone_budget(),
            ..self.clone()
        };
        let mut env = network_env(ssh.as_deref());
        env.push(("GIT_ALLOW_PROTOCOL", CLONE_PROTOCOLS));
        let exited = bounded.run("clone", parent, &args, &env).await?;
        if exited.ok() {
            Ok(())
        } else {
            Err(IsolateError::Refused(format!(
                "git clone: {}",
                redact_urls(&network_failure(&exited))
            )))
        }
    }

    /// MOD-116 M3 D8: a new repository in `dir` (which exists and is empty) whose `HEAD` names
    /// `branch` and holds one empty commit by htui ([`IDENTITY_ENV`]), with no hook run and no
    /// signature asked for ([`commit_args`]). Nothing but `.git` is written. Answers the commit's
    /// hex, read back with `gix`.
    ///
    /// # Errors
    /// [`IsolateError::Git`] when either verb cannot run, outlives its budget or exits non-zero,
    /// or `HEAD` does not read back.
    pub async fn init_with_empty_commit(
        &self,
        dir: &Path,
        branch: &str,
    ) -> Result<String, IsolateError> {
        let init = init_args(branch);
        let init: Vec<&OsStr> = init.iter().map(OsString::as_os_str).collect();
        let exited = self.run("init", dir, &init, &[]).await?;
        if !exited.ok() {
            return Err(exited.failure("init"));
        }
        let commit = commit_args();
        let commit: Vec<&OsStr> = commit.iter().map(OsString::as_os_str).collect();
        let exited = self.run("commit", dir, &commit, &IDENTITY_ENV).await?;
        if !exited.ok() {
            return Err(exited.failure("commit"));
        }
        let dir = dir.to_path_buf();
        blocking(move || head(&dir)).await
    }
}

/// The sleeps between retries (plan D39): 200, 400 and 800 ms, so four attempts in all.
///
/// Entirely ours. `gix::lock` offers `Fail::AfterDurationWithBackoff`, whose backoff is quadratic
/// rather than this, and `gix` itself acquires with `Fail::Immediately` and never retries for us.
pub const RETRY_BACKOFF: [Duration; 3] = [
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
];

/// How one verb ended: the exit code, and the tails of both pipes.
///
/// Returned for **every** exit status, zero or not. `code` is `None` when a signal killed the
/// child, which cannot happen on Windows (blueprint §10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exited {
    /// `None` when the child was killed by a signal.
    pub code: Option<i32>,
    /// Stdout, lossily decoded: the last [`CAPTURE_TAIL`] bytes, or the first [`DIFF_CAP`] for
    /// [`Cli::diff`]. Never parsed, except by [`Cli::diff`], whose stdout is the product: every
    /// other success has a `gix` post-condition instead.
    pub stdout: String,
    /// The last [`CAPTURE_TAIL`] bytes of stderr, lossily decoded.
    pub stderr: String,
}

impl Exited {
    /// Exit status zero.
    #[must_use]
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }

    /// The stderr line a human should be shown.
    ///
    /// The **lock line if there is one**, otherwise the last non-empty line. That order is not
    /// cosmetic: `git merge` under a held `index.lock` prints `error: Unable to write index.` and
    /// *then* `Automatic merge failed; fix conflicts and then commit the result.`, and
    /// `git reset --hard` under one prints the `fatal: Unable to create '…/index.lock': File
    /// exists.` four lines before `remove the file manually to continue.` (both verified on
    /// 2.43.0 under `LC_ALL=C`). Taking the last line would hand [`is_lock_error`] a sentence with
    /// no signature in it and turn every retryable lock collision into a permanent failure.
    #[must_use]
    pub fn message(&self) -> Option<&str> {
        lock_signature(&self.stderr).or_else(|| {
            self.stderr
                .lines()
                .map(str::trim_end)
                .rfind(|line| !line.is_empty())
        })
    }

    /// This exit as a typed error: `git <verb>: <the line [`message`](Exited::message) chose>`.
    #[must_use]
    pub fn failure(&self, verb: &str) -> IsolateError {
        let Some(code) = self.code else {
            return IsolateError::Git(killed_by_signal(verb));
        };
        match self.message() {
            Some(line) => IsolateError::Git(format!("git {verb}: {line}")),
            None => IsolateError::Git(format!("git {verb}: exit status {code} with no stderr")),
        }
    }
}

/// The last `cap` bytes pushed through it, and nothing else.
///
/// A `VecDeque` drained from the front past the cap: the cheap shape for "keep the end", where
/// `Vec` would need either a copy per overflow or a second pass at the end.
#[derive(Debug)]
pub struct TailBuffer {
    bytes: VecDeque<u8>,
    cap: usize,
}

impl TailBuffer {
    /// An empty buffer that will keep at most `cap` bytes.
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            bytes: VecDeque::new(),
            cap,
        }
    }

    /// Appends `chunk`, dropping whatever no longer fits from the front.
    pub fn push(&mut self, chunk: &[u8]) {
        // Only the last `cap` bytes of a chunk can possibly survive, so a 100 MiB write costs one
        // pass and 64 KiB of copying, not 100 MiB of pushing and popping.
        let keep = chunk.len().min(self.cap);
        self.bytes.extend(&chunk[chunk.len() - keep..]);
        while self.bytes.len() > self.cap {
            self.bytes.pop_front();
        }
    }

    /// The buffer as text, lossily.
    ///
    /// A cap that lands mid-codepoint yields a leading replacement character; that is the price of
    /// keeping the end of the output rather than the start.
    #[must_use]
    pub fn into_string(self) -> String {
        let bytes: Vec<u8> = self.bytes.into();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// The first `cap` bytes pushed through it, and whether anything was dropped after them (D55).
#[derive(Debug)]
pub struct HeadBuffer {
    kept: Vec<u8>,
    cap: usize,
    overflowed: bool,
}

impl HeadBuffer {
    /// An empty buffer that will keep at most `cap` bytes.
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            kept: Vec::new(),
            cap,
            overflowed: false,
        }
    }

    /// Appends as much of `chunk` as still fits, and records an overflow for the rest.
    pub fn push(&mut self, chunk: &[u8]) {
        let room = self.cap - self.kept.len();
        if chunk.len() > room {
            self.overflowed = true;
        }
        self.kept.extend_from_slice(&chunk[..chunk.len().min(room)]);
    }

    /// MOD-9 D130: the kept bytes and whether anything was dropped after them.
    #[must_use]
    pub fn into_bytes(self) -> (Vec<u8>, bool) {
        (self.kept, self.overflowed)
    }

    /// The buffer as text, lossily, with `\n[diff truncated at 64 KiB]` appended when it
    /// overflowed.
    ///
    /// A cap that lands mid-codepoint yields a trailing replacement character before the marker.
    #[must_use]
    pub fn into_string(self) -> String {
        let mut text = String::from_utf8_lossy(&self.kept).into_owned();
        if self.overflowed {
            text.push_str(DIFF_TRUNCATED);
        }
        text
    }
}

#[cfg(test)]
thread_local! {
    /// R-37's pin: how many times this thread has called [`open`]. Test builds only; the type is
    /// spelled in full because a top-level `use std::cell::Cell` is unused in the non-test build.
    static OPENS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// MOD-116 M3 D8: what registering an existing repository needs. Never a redacted URL: the
/// caller redacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoFacts {
    /// The short name of the branch `HEAD` names, born or not; `None` when `HEAD` is detached.
    pub branch: Option<String>,
    /// `origin`'s fetch URL as configured, userinfo and all; `None` without an `origin`.
    pub origin: Option<String>,
    /// `HEAD`'s peeled commit as hex; `None` when `HEAD` is unborn.
    pub head: Option<String>,
    /// Whether the repository has no work tree.
    pub bare: bool,
    /// MOD-116 M3 R1a A8: the repository's work tree as `gix` resolves it, whichever of its
    /// folders was opened (its top, its `.git`, a linked worktree's git directory); `None` when
    /// bare. Not canonical: the caller resolves it.
    pub workdir: Option<PathBuf>,
}

/// One entry of `worktrees()`, flattened so it can outlive the `Repository` that read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    /// The checkout's base directory, canonicalised where it still exists.
    pub path: PathBuf,
    /// Whether a `locked` file stands beside the administrative entry.
    pub locked: bool,
    /// The text of that `locked` file — `htui run <run_id>` for one of ours.
    pub lock_reason: Option<String>,
}

mod network;
mod refs;
mod repo;
mod supervise;
mod worktrees;
pub use network::*;
pub use refs::*;
pub use repo::*;
pub use supervise::*;
pub use worktrees::*;

/// Real repositories for tests, built with `gix` alone so they need no `git` on the box (D40).
#[cfg(any(test, feature = "test-support"))]
pub mod testkit;

#[cfg(test)]
mod tests;
