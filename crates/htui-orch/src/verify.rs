//! Stage 5's other side effect: `verify_command`, and the three outcomes ANA-2 fixes for it.
//!
//! `verify_command` runs after the session and before the gate, in the step's own tree for the
//! project's primary repo (`docs/ANA-2.md:491-493`). What it produces is a three-valued fact —
//! `pass`, `fail`, `unavailable` — that lands in `run_step.verify_outcome` and
//! `run_step.verify_exit_code` (`:508-515`) and, in more detail, in a `command_run` row with
//! `class = 'verify'` (plan D31). This module produces the fact; the engine persists it (T6).
//!
//! **A phase with no `verify_command` is not `unavailable`.** It is the normal case — every
//! seeded phase is one (`crates/htui-core/src/seed.rs`) — and it produces no report at all, so
//! both columns stay `NULL` and milestone 2's settle rule (`ok` is an output document plus
//! `verify_outcome != fail`, `docs/ANA-2.md:438`) is untouched. `unavailable` is reserved for a
//! command that was asked for and could not be run, and it never fails a step (`:443`).
//!
//! The shell is plan D30's: `sh -c` on Unix, `cmd /C` on Windows, with the process environment
//! unchanged (which never holds a resolved secret: MOD-10 D19), stdout and stderr merged and
//! tail-capped at 64 KiB, masked by the engine's `Scrubber` before it is handed back (and
//! re-masked by the engine with the walk's secrets, MOD-10 M3 blueprint A-11), under a semaphore
//! keyed `verify`, and with the step deadline's remainder as the timeout. The process handling is
//! `isolate/git.rs`'s [`Cli`](crate::isolate::git::Cli) contract verb for verb — a supervised
//! child whose whole group a kill reaches, both pipes read concurrently so neither can fill and
//! stall it, and the cap kept at the **tail**, because the end of a build that failed is the part
//! worth reading.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use htui_agent::launch::ResolvedLaunch;
use htui_agent::placement::LaunchDecorator;
use htui_core::model::{StepId, VerifyOutcome};
use htui_core::scrub::Scrubber;
use tokio::io::AsyncReadExt as _;

use crate::isolate::Clock;
use crate::isolate::git::{CAPTURE_TAIL, TailBuffer};
use crate::secrets::StepEnv;

/// `command_run.class` for every row this milestone writes, and the `command_limits` key the
/// class semaphore is sized from (`docs/ANA-2.md:501-505`, `0003_orchestration.sql:129`).
pub const VERIFY_CLASS: &str = "verify";

/// The permit count used when `command_limits` names no `verify` — the shipped default.
pub const DEFAULT_VERIFY_LIMIT: u32 = 1;

/// The shell `verify_command` is handed to, and the flag that makes it read a command string.
///
/// Plan D30: ANA-2 never says how a `TEXT` becomes an argv, and `cargo test --workspace` — the
/// shape every seeded template assumes — only works under a reading where quoting does.
#[cfg(unix)]
const SHELL: (&str, &str) = ("sh", "-c");
/// The Windows shell, same contract (plan D30).
#[cfg(windows)]
const SHELL: (&str, &str) = ("cmd", "/C");

// The reasons an `unavailable` report carries, one named function per sentence — the house style
// of `htui_core::store::traits`'s refusals and of `isolate/git.rs`'s failure classes. The operator
// reads these out of `command_run.output`, so a rewording is a one-line change here.

/// The scope had no tree for the repo that `is_primary`, so there is nowhere to run (plan D30).
#[must_use]
pub fn no_primary_tree() -> String {
    "no primary tree".to_owned()
}

/// The step deadline's remainder ran out — in the class queue, or during the run itself
/// (`docs/ANA-2.md:515`).
///
/// The step still settles `failed` one stage later, and on the deadline rather than on this: the
/// remainder this verifier spent is exactly what was left of `deadline_seconds`, so `settle`'s own
/// elapsed-deadline rule has tripped by the time it reads the outcome. `unavailable` never fails a
/// step (`:443`) and does not have to here.
#[must_use]
pub fn deadline_elapsed() -> String {
    "deadline elapsed".to_owned()
}

/// The child died without an exit code, so there is no `verify_exit_code` to record.
#[must_use]
pub fn killed_by_signal() -> String {
    "killed by signal".to_owned()
}

/// The shell itself could not be started: it is not on `PATH`, or the tree is gone.
fn cannot_spawn(shell: &Path, err: &std::io::Error) -> String {
    format!("cannot spawn {}: {err}", shell.display())
}

/// The child was started and then could not be waited for.
fn cannot_wait(err: &std::io::Error) -> String {
    format!("the shell could not be waited for: {err}")
}

/// `R-SEC-3` is fail-closed: an output the scrubber could not mask is not persistable, so the text
/// is dropped and its size is all that is reported. The exit code is a fact and is kept.
pub(crate) fn scrub_refused(bytes: usize) -> String {
    format!("<scrub refused: {bytes} bytes withheld>")
}

/// MOD-10 R1 L2: the line a verify output's tail opens with once its head was dropped (MOD-11
/// OQ-7's `command_run` marker).
pub(crate) const TRUNCATED: &str = "[… earlier output truncated]\n";

/// MOD-10 R1 L2: a [`VerifyReport::truncated`] output with the first `bytes` of its tail dropped
/// (rounded up to a character boundary) and the drop marked with [`TRUNCATED`]. The tail is the
/// whole output for `pass` and `fail`; an `unavailable` reason line ([`with_output`]) is kept
/// whole, and a reason with no tail after it is returned as it is.
///
/// The tail was decoded lossily, so a cap that landed inside a character opens it with up to three
/// `U+FFFD`s, each three bytes here for one byte of the original. They are dropped first and not
/// counted, so the drop always covers at least `bytes` bytes of what the command printed.
pub(crate) fn without_cut_head(output: &str, outcome: VerifyOutcome, bytes: usize) -> String {
    let start = match outcome {
        VerifyOutcome::Pass | VerifyOutcome::Fail => 0,
        VerifyOutcome::Unavailable => match output.find('\n') {
            Some(newline) => newline + 1,
            None => return output.to_owned(),
        },
    };
    let start_of_tail = start;
    let start = start + output[start..].len()
        - output[start..]
            .trim_start_matches(char::REPLACEMENT_CHARACTER)
            .len();
    let mut cut = (start + bytes).min(output.len());
    while !output.is_char_boundary(cut) {
        cut += 1;
    }
    format!("{}{TRUNCATED}{}", &output[..start_of_tail], &output[cut..])
}

/// The boxed future every [`Verifier`] returns — [`IsolatorFuture`](crate::isolate::IsolatorFuture)'s
/// shape, and infallible: a verify that cannot run is a report, not an error (`docs/ANA-2.md:515`).
pub type VerifierFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What stage 5 hands the verifier (plan D30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyRequest {
    /// `SnapshotPhase::verify_command`; `None` yields no report at all, which is the normal case.
    pub command: Option<String>,
    /// The primary repo's tree; `None` is `unavailable` with [`no_primary_tree`].
    pub cwd: Option<PathBuf>,
    /// The step deadline's remainder; `None` is no deadline, `Some(ZERO)` is already elapsed.
    pub remaining: Option<Duration>,
    /// The step this verify belongs to — `command_run.run_step_id`, and the only thing in a
    /// request that identifies it in a log line.
    pub step: StepId,
    /// MOD-117 D8: the run's step env (its components' vars and passwords), applied beneath the
    /// `HTUI_OWN_ENV` strip. Empty for a run without components.
    pub env: StepEnv,
}

/// One run of the command, in `command_run`'s shape (plan D31 builds the row from this).
///
/// The row's `status` is a function of [`outcome`](VerifyReport::outcome) and the engine is what
/// applies it: `pass` and `fail` are both `CommandRunStatus::Done`, because the queue's question
/// is whether the command completed and `run_step.verify_outcome` is where the two are told apart;
/// `unavailable` is `CommandRunStatus::Failed`, the row behind a command that never ran
/// (`docs/ANA-2.md:515`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    /// `run_step.verify_outcome`.
    pub outcome: VerifyOutcome,
    /// `run_step.verify_exit_code`: the code for [`VerifyOutcome::Pass`] and
    /// [`VerifyOutcome::Fail`], `None` for [`VerifyOutcome::Unavailable`], which never had one.
    pub exit_code: Option<i32>,
    /// Scrubbed and tail-capped: stdout and stderr merged, or the `unavailable` reason.
    pub output: String,
    /// When the command started — after the class permit was taken, so this is the instant the
    /// child existed and not the instant it was queued (`command_run.queued_at` is the engine's).
    pub started_at: DateTime<Utc>,
    /// When it ended, however it ended.
    pub finished_at: DateTime<Utc>,
    /// MOD-10 R1 L2: the command printed more than [`CAPTURE_TAIL`] bytes and `output` holds the
    /// kept tail (after an `unavailable` reason's line, `with_output`), whose start may be the
    /// end of a resolved value the cap cut. `false` when the scrubber withheld the text.
    pub truncated: bool,
}

/// Milestone 2 D6's pattern applied to the walk's other side effect: a seam now, implementations
/// by kind. [`ShellVerifier`] is the real one; `fake::FakeVerifier` scripts outcomes for the
/// conformance suite without a process (plan D41).
pub trait Verifier: Send + Sync + fmt::Debug {
    /// Runs `request`, or answers `None` when it names no command.
    ///
    /// Infallible by construction: every way a command can fail to run is one of the three
    /// outcomes, and `unavailable` is the one that carries the reason.
    fn run<'a>(&'a self, request: VerifyRequest) -> VerifierFuture<'a, Option<VerifyReport>>;
}

/// Plan D30's verifier: the platform shell in the primary tree, one permit of the `verify` class,
/// the deadline's remainder as the timeout, the output merged, capped, scrubbed.
///
/// Built once per process by the caller and shared: the semaphore is what makes a fan-out of four
/// `cargo test` runs on one box queue (`docs/ANA-2.md:502-506`), so a verifier per step would
/// defeat the only thing it is there for.
pub struct ShellVerifier {
    /// The `verify` class semaphore, sized from `command_limits` (`docs/ANA-2.md:504-506`).
    permits: Arc<tokio::sync::Semaphore>,
    /// `R-SEC-3`'s masker, the engine's own, so a verify output and a prompt are masked alike.
    scrubber: Arc<dyn Scrubber>,
    /// Plan D8's clock: every instant in a report comes from the caller's, never from `Utc::now`.
    clock: Arc<dyn Clock>,
    /// The shell binary. A field rather than a constant so a test can point it at something that
    /// does not exist and reach the spawn-refused class; `std::env::set_var` is `unsafe` in
    /// edition 2024 and this workspace forbids `unsafe`, so `PATH=""` is not available to a test.
    shell: PathBuf,
}

impl fmt::Debug for ShellVerifier {
    /// Hand written for one field: [`Clock`] carries no `Debug` supertrait
    /// (`crates/htui-orch/src/isolate.rs`), so `Arc<dyn Clock>` cannot be derived through. The
    /// same shape `EngineParts` uses for its driver factory.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShellVerifier")
            .field("permits", &self.permits.available_permits())
            .field("scrubber", &self.scrubber)
            .field("shell", &self.shell)
            .finish_non_exhaustive()
    }
}

impl ShellVerifier {
    /// `limits` is the resolved `command_limits` map (`BoxSettings::command_limits`, falling
    /// through to the `app_setting` default `{"build":1,"test":4,"verify":1}`).
    ///
    /// A `verify` of `0` is read as `1`: a zero-permit semaphore never admits anyone, so a run
    /// with no deadline would wait on it forever and one with a deadline would spend its whole
    /// remainder to produce `unavailable`. ANA-2 gives the class limit no "off" meaning, and
    /// `R-MCP-3`'s limits are about queueing, not about disabling a phase's own command.
    #[must_use]
    pub fn new(
        limits: &BTreeMap<String, u32>,
        scrubber: Arc<dyn Scrubber>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let limit = limits
            .get(VERIFY_CLASS)
            .copied()
            .unwrap_or(DEFAULT_VERIFY_LIMIT)
            .max(1);
        Self {
            permits: Arc::new(tokio::sync::Semaphore::new(limit as usize)),
            scrubber,
            clock,
            shell: PathBuf::from(SHELL.0),
        }
    }

    /// The same verifier, spawning `shell` instead of the platform one — the only way a test can
    /// reach the spawn-refused class without touching the process environment.
    #[cfg(test)]
    fn with_shell(self, shell: impl Into<PathBuf>) -> Self {
        Self {
            shell: shell.into(),
            ..self
        }
    }

    /// One report, stamped at a single instant: every outcome that never spawned anything.
    fn without_running(&self, reason: String) -> VerifyReport {
        let at = self.clock.now();
        VerifyReport {
            outcome: VerifyOutcome::Unavailable,
            exit_code: None,
            output: self.scrubbed(reason).unwrap_or_else(|withheld| withheld),
            started_at: at,
            finished_at: at,
            truncated: false,
        }
    }

    /// One report for a command that did start, whatever became of it. `printed` is every byte
    /// the command wrote, so a kept tail is told from a kept whole (MOD-10 R1 L2).
    fn finished(
        &self,
        outcome: VerifyOutcome,
        exit_code: Option<i32>,
        output: String,
        started_at: DateTime<Utc>,
        printed: usize,
    ) -> VerifyReport {
        let (output, kept) = match self.scrubbed(output) {
            Ok(output) => (output, true),
            Err(withheld) => (withheld, false),
        };
        VerifyReport {
            outcome,
            exit_code,
            output,
            started_at,
            finished_at: self.clock.now(),
            truncated: kept && printed > CAPTURE_TAIL,
        }
    }

    /// `text` masked by the engine's scrubber, or, as the `Err`, the [`scrub_refused`] sentence
    /// that replaces it when it refused (`R-SEC-3`).
    ///
    /// The refusal drops the text and keeps the outcome and the exit code: those are facts about
    /// the run, and neither can carry a secret.
    fn scrubbed(&self, text: String) -> Result<String, String> {
        let bytes = text.len();
        let mut value = serde_json::Value::String(text);
        match self.scrubber.scrub(&mut value) {
            Ok(()) => Ok(match value {
                serde_json::Value::String(text) => text,
                other => other.to_string(),
            }),
            Err(refusal) => {
                tracing::warn!(%refusal, "verify output withheld: the scrubber refused it");
                Err(scrub_refused(bytes))
            }
        }
    }

    /// The whole of plan D30, in the order its steps happen.
    async fn execute(&self, request: VerifyRequest) -> Option<VerifyReport> {
        let command = request.command?;
        let Some(cwd) = request.cwd else {
            return Some(self.without_running(no_primary_tree()));
        };
        if request.remaining == Some(Duration::ZERO) {
            return Some(self.without_running(deadline_elapsed()));
        }

        // One permit of the `verify` class, which is what makes a fan-out of four `cargo test`
        // runs on one box queue rather than thrash it (`docs/ANA-2.md:502-506`). Held until the
        // report is stamped, so two runs of a one-permit class never overlap.
        //
        // The wait counts against the remainder (plan D30): a step whose deadline expires while
        // it is queued behind three other `cargo test`s never gets to start one of its own.
        let queued_at = tokio::time::Instant::now();
        let _permit = match request.remaining {
            Some(remaining) => {
                match tokio::time::timeout(remaining, self.permits.acquire()).await {
                    Ok(permit) => permit.ok(),
                    Err(_elapsed) => return Some(self.without_running(deadline_elapsed())),
                }
            }
            None => self.permits.acquire().await.ok(),
        };
        let budget = match request.remaining {
            Some(remaining) => {
                let left = remaining.saturating_sub(queued_at.elapsed());
                if left.is_zero() {
                    return Some(self.without_running(deadline_elapsed()));
                }
                Some(left)
            }
            None => None,
        };

        Some(
            self.spawn_and_wait(&command, &cwd, &request.env, budget, request.step)
                .await,
        )
    }

    /// Steps 3 to 5 of plan D30: the child, its two pipes, the budget, and how it ended.
    async fn spawn_and_wait(
        &self,
        command: &str,
        cwd: &Path,
        env: &StepEnv,
        budget: Option<Duration>,
        step: StepId,
    ) -> VerifyReport {
        let started_at = self.clock.now();
        // The process environment is handed to the child minus htui's own secret variables
        // (plan D30; MOD-158 D5, `R-SEC-2`). ANA-2 `:493` asks for "the agent's environment minus
        // the secrets", and that is what this is: a resolved secret reaches an agent only through
        // `SessionSpec.env` (MOD-10 D12), never this process's own environment, and the one
        // secret htui itself may hold there (`HTUI_QDRANT_API_KEY`, `HTUI_OWN_ENV`) is removed at
        // this spawn, because htui cannot remove it from its own environment (`set_var` and
        // `remove_var` are `unsafe`, `unsafe_code` is forbidden; MOD-10 D19). The request's step
        // env (MOD-117 D8) goes in first, so the strip removes an own variable it names too.
        let build = || {
            let mut shell = tokio::process::Command::new(&self.shell);
            shell
                .arg(SHELL.1)
                .arg(command)
                .current_dir(cwd)
                .envs(env.as_map())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            for key in htui_core::secret::HTUI_OWN_ENV {
                shell.env_remove(key);
            }
            shell
        };

        let mut child = match spawn_supervised(build) {
            // MOD-125 M2 D5: a check dropped mid-run (a stop's or a cancel's token) kills its
            // whole group, as `run_shell`'s does (H-18): `kill_on_drop` reaches only the shell.
            Ok(child) => GroupGuard {
                child,
                ended: false,
            },
            Err(err) => {
                let reason = cannot_spawn(&self.shell, &err);
                return self.finished(VerifyOutcome::Unavailable, None, reason, started_at, 0);
            }
        };
        tracing::debug!(%step, "verify command started");

        // One buffer for both pipes: D30 merges them, and merging at the chunk is the only place
        // the interleaving the command produced still exists. Both are drained concurrently so
        // neither can fill and stall the child, exactly as `Cli::run` does.
        let captured = Arc::new(Mutex::new(TailBuffer::new(CAPTURE_TAIL)));
        let printed = AtomicUsize::new(0);
        let stdout = child.child.stdout().take();
        let stderr = child.child.stderr().take();
        let run = async {
            tokio::join!(
                drain_counting(stdout, &captured, &printed, &|_| {}),
                drain_counting(stderr, &captured, &printed, &|_| {}),
                async { child.child.wait().await }
            )
            .2
        };

        let ended = match budget {
            Some(budget) => tokio::time::timeout(budget, run).await,
            None => Ok(run.await),
        };
        let printed = || printed.load(Ordering::SeqCst);

        let report = match ended {
            Ok(Ok(status)) => {
                let output = take_output(&captured);
                match status.code() {
                    Some(0) => {
                        self.finished(VerifyOutcome::Pass, Some(0), output, started_at, printed())
                    }
                    Some(code) => self.finished(
                        VerifyOutcome::Fail,
                        Some(code),
                        output,
                        started_at,
                        printed(),
                    ),
                    // A signal is not an exit code, so there is nothing to compare against zero
                    // and the run is one that could not be completed (`docs/ANA-2.md:515`).
                    None => self.finished(
                        VerifyOutcome::Unavailable,
                        None,
                        with_output(killed_by_signal(), output),
                        started_at,
                        printed(),
                    ),
                }
            }
            Ok(Err(err)) => {
                let output = take_output(&captured);
                self.finished(
                    VerifyOutcome::Unavailable,
                    None,
                    with_output(cannot_wait(&err), output),
                    started_at,
                    printed(),
                )
            }
            Err(_elapsed) => {
                // The group on Unix, the job object on Windows: a `cargo test` that spawned test
                // binaries must not outlive the verify that started it.
                crate::isolate::git::kill_within_grace(child.child.as_mut(), "verify").await;
                let output = take_output(&captured);
                self.finished(
                    VerifyOutcome::Unavailable,
                    None,
                    with_output(deadline_elapsed(), output),
                    started_at,
                    printed(),
                )
            }
        };
        // An ending was decided: the shell was reaped, or the elapsed arm killed its group.
        child.ended = true;
        report
    }
}

impl Verifier for ShellVerifier {
    fn run<'a>(&'a self, request: VerifyRequest) -> VerifierFuture<'a, Option<VerifyReport>> {
        Box::pin(self.execute(request))
    }
}

/// An `unavailable` reason with whatever the command managed to print before it ended.
///
/// The reason comes first: it is the sentence that explains the row, and the tail below it is
/// context. Keeping the tail is what makes a timed-out `cargo test` readable at all — the last
/// line a killed build wrote is rarely the informative one, so the whole tail is kept rather than
/// a line of it.
fn with_output(reason: String, output: String) -> String {
    if output.is_empty() {
        reason
    } else {
        format!("{reason}\n{output}")
    }
}

/// Everything the cap kept, leaving the buffer empty.
///
/// Lossily decoded: a command's output is bytes and `command_run.output` is `TEXT`.
fn take_output(captured: &Mutex<TailBuffer>) -> String {
    let mut guard = captured
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::mem::replace(&mut *guard, TailBuffer::new(CAPTURE_TAIL)).into_string()
}

// -- MOD-11 OQ-7 (blueprint B-15): `command_run`'s executor -------------------------------------

/// MOD-11 R1 M1: how long [`run_shell`] keeps reading the pipes after the shell exited, for the
/// output still in flight; a background child that holds them longer is killed with the group.
const PIPE_GRACE: Duration = Duration::from_secs(2);

/// How a [`run_shell`] child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEnd {
    /// It exited with a code ([`ShellRun::exit_code`]).
    Exited,
    /// The budget elapsed first: its process group (job object) was killed.
    TimedOut,
    /// It ended without an exit code: a signal, a wait that failed, or a kill because `stop`
    /// resolved (the queue's claim was lost, MOD-11 D14).
    Signalled,
    /// The shell could not be started at all; [`ShellRun::output`] says why.
    SpawnFailed,
}

/// OQ-7's executor's answer: `sh -c` / `cmd /C` in `cwd`, stdin null, stdout and stderr merged
/// into a 64 KiB tail ([`CAPTURE_TAIL`]), supervised like a verify (process group / job object),
/// killed at `budget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellRun {
    /// The exit code, when it [`Exited`](ShellEnd::Exited).
    pub exit_code: Option<i32>,
    /// The merged output's last [`CAPTURE_TAIL`] bytes, lossily decoded and **not** scrubbed (the
    /// caller scrubs before storing or returning it, `R-SEC-3`); a spawn failure's reason.
    pub output: String,
    /// Whether more was printed than [`output`](Self::output) kept.
    pub truncated: bool,
    /// How it ended.
    pub ended: ShellEnd,
}

/// MOD-11 OQ-7 (blueprint B-15): runs `command` through the platform shell in `cwd` with the
/// process environment minus htui's own secret variables (`HTUI_OWN_ENV`, MOD-158 D5), both
/// pipes drained into one tail, until it exits, `budget` elapses, or `stop` resolves — each of
/// the three kills the whole process group (job object on Windows), so a `cargo test`'s test
/// binaries die with it, and a background child the shell left behind does not outlive the call
/// (R1 M1: after an exit the pipes get `PIPE_GRACE`, then the output read so far is the answer).
/// Infallible: a shell that cannot start is [`ShellEnd::SpawnFailed`].
pub async fn run_shell(
    command: &str,
    cwd: &Path,
    budget: Duration,
    stop: impl Future<Output = ()> + Send,
) -> ShellRun {
    run_shell_with(command, cwd, budget, stop, &|_| {}).await
}

/// [`run_shell`] with a streaming `sink` (MOD-152 D6): every chunk either pipe yields is handed
/// to `sink`, in arrival order, after it is pushed to the tail buffer and outside its lock, so a
/// caller sees all the output while [`ShellRun::output`] still holds only the last
/// [`CAPTURE_TAIL`] bytes. The sink is synchronous and must not block: it runs on the drain.
pub async fn run_shell_with(
    command: &str,
    cwd: &Path,
    budget: Duration,
    stop: impl Future<Output = ()> + Send,
    sink: &(dyn Fn(&[u8]) + Send + Sync),
) -> ShellRun {
    run_shell_in(command, cwd, &BTreeMap::new(), budget, stop, sink).await
}

/// [`run_shell_with`] with `env` set on the child (MOD-117 D8: a run's step env, for a
/// shell-less command of a session that has one) before htui's own secret variables are
/// stripped, so `env` can never hand one on.
pub async fn run_shell_in(
    command: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    budget: Duration,
    stop: impl Future<Output = ()> + Send,
    sink: &(dyn Fn(&[u8]) + Send + Sync),
) -> ShellRun {
    let shell = Path::new(SHELL.0);
    let build = || {
        let mut child = tokio::process::Command::new(shell);
        child
            .arg(SHELL.1)
            .arg(command)
            .current_dir(cwd)
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in htui_core::secret::HTUI_OWN_ENV {
            child.env_remove(key);
        }
        child
    };
    let mut child = match spawn_supervised(build) {
        Ok(child) => GroupGuard {
            child,
            ended: false,
        },
        Err(err) => {
            return ShellRun {
                exit_code: None,
                output: cannot_spawn(shell, &err),
                truncated: false,
                ended: ShellEnd::SpawnFailed,
            };
        }
    };

    /// How the race below ended; the child is killed after it, once `wait` is no longer polled.
    enum Race {
        Waited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Stopped,
    }

    let captured = Mutex::new(TailBuffer::new(CAPTURE_TAIL));
    let printed = AtomicUsize::new(0);
    let stdout = child.child.stdout().take();
    let stderr = child.child.stderr().take();
    let race = {
        let run = async {
            let mut drains = std::pin::pin!(async {
                tokio::join!(
                    drain_counting(stdout, &captured, &printed, sink),
                    drain_counting(stderr, &captured, &printed, sink),
                );
            });
            let mut drained = false;
            let waited = {
                let mut wait = std::pin::pin!(child.child.wait());
                loop {
                    tokio::select! {
                        waited = &mut wait => break waited,
                        () = &mut drains, if !drained => drained = true,
                    }
                }
            };
            // MOD-11 R1 M1: the shell is gone, but a background child that inherited a pipe
            // (`sleep 600 & echo ok`) would hold its EOF — and the call, and the class slot —
            // until the budget. The drains get a short grace, then stop: what was read is kept,
            // and the group kill below ends the holder.
            if !drained {
                let _ = tokio::time::timeout(PIPE_GRACE, &mut drains).await;
            }
            waited
        };
        let stop = std::pin::pin!(stop);
        tokio::select! {
            waited = run => Race::Waited(waited),
            () = tokio::time::sleep(budget) => Race::TimedOut,
            () = stop => Race::Stopped,
        }
    };
    if matches!(race, Race::Waited(_)) {
        // MOD-11 R1 M1: the shell exited, cleanly or not; whatever it left in its group — a
        // background child, redirected or not — dies with the call rather than outliving it.
        // The group may already be empty, which is the usual case and not an error.
        let _ = child.child.start_kill();
    }
    let (exit_code, ended, reason) = match race {
        Race::Waited(Ok(status)) => match status.code() {
            Some(code) => (Some(code), ShellEnd::Exited, None),
            None => (None, ShellEnd::Signalled, None),
        },
        Race::Waited(Err(err)) => (None, ShellEnd::Signalled, Some(cannot_wait(&err))),
        Race::TimedOut | Race::Stopped => {
            crate::isolate::git::kill_within_grace(child.child.as_mut(), "command_run").await;
            let ended = if matches!(race, Race::TimedOut) {
                ShellEnd::TimedOut
            } else {
                ShellEnd::Signalled
            };
            (None, ended, None)
        }
    };
    child.ended = true;
    let output = take_output(&captured);
    ShellRun {
        exit_code,
        output: match reason {
            Some(reason) => with_output(reason, output),
            None => output,
        },
        truncated: printed.load(Ordering::SeqCst) > CAPTURE_TAIL,
        ended,
    }
}

// -- MOD-44 P29a: `command_run` somewhere else -------------------------------------------------

/// MOD-44 P29a: where a `command_run` runs when it is not this box's shell (a run's container).
///
/// The session's tool host holds one for a placed session; with none, `command_run` calls
/// [`run_shell_with`] here as before.
pub trait CommandShell: Send + Sync + fmt::Debug {
    /// [`run_shell_with`]'s contract, somewhere else: merged output streamed to `sink`, killed at
    /// `budget` or when `stop` resolves, infallible.
    fn run<'a>(
        &'a self,
        command: &'a str,
        cwd: &'a Path,
        budget: Duration,
        stop: Pin<Box<dyn Future<Output = ()> + Send + 'a>>,
        sink: &'a (dyn Fn(&[u8]) + Send + Sync),
    ) -> Pin<Box<dyn Future<Output = ShellRun> + Send + 'a>>;

    /// Whether `dir` is a directory there (`command_run`'s `cwd` check).
    fn is_dir<'a>(&'a self, dir: &'a Path) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
}

/// How long [`PlacedShell::is_dir`]'s one exec may take before it answers `false`.
const IS_DIR_BUDGET: Duration = Duration::from_secs(30);

/// MOD-44 P29a: a [`CommandShell`] that carries every command to a place through its
/// [`LaunchDecorator`] (a run's container: one `docker exec` each).
///
/// The launch is `sh -c "exec 2>&1\n<command>"` with no environment of its own (P22: the
/// container's stands in for htui's), wrapped without stdin, spawned here; the command's stdout
/// and stderr are merged **there**, so the client's own stderr is the transport's alone, which
/// [`LaunchDecorator::classify`] reads. Every kill — the budget, `stop`, the end of a clean exit
/// and a dropped call — kills the remote group first, then the client.
#[derive(Debug)]
pub struct PlacedShell {
    decorator: Arc<dyn LaunchDecorator>,
}

impl PlacedShell {
    /// The shell that runs every command through `decorator`.
    #[must_use]
    pub fn new(decorator: Arc<dyn LaunchDecorator>) -> Self {
        Self { decorator }
    }

    /// `launch` wrapped by the decorator (no stdin) and spawned here, with its remote stop.
    async fn spawn(&self, launch: &ResolvedLaunch, cwd: &Path) -> Result<PlacedGuard, String> {
        let wrapped = self
            .decorator
            .wrap(launch, cwd, false)
            .map_err(driver_sentence)?;
        // MOD-131 P22: a decorator answers a preamble only for a launch with stdin.
        debug_assert!(
            wrapped.preamble.is_none(),
            "a launch wrapped without stdin carries no preamble"
        );
        let spawned = htui_agent::launch::spawn(&wrapped.local, &wrapped.local_cwd)
            .await
            .map_err(driver_sentence)?
            .with_remote(wrapped.remote);
        Ok(PlacedGuard {
            spawned,
            ended: false,
        })
    }

    /// [`CommandShell::run`]'s body.
    async fn execute(
        &self,
        command: &str,
        cwd: &Path,
        budget: Duration,
        stop: Pin<Box<dyn Future<Output = ()> + Send + '_>>,
        sink: &(dyn Fn(&[u8]) + Send + Sync),
    ) -> ShellRun {
        let launch = ResolvedLaunch {
            command: "sh".to_owned(),
            args: vec!["-c".to_owned(), format!("exec 2>&1\n{command}")],
            env: BTreeMap::new(),
            env_remove: Vec::new(),
        };
        let mut child = match self.spawn(&launch, cwd).await {
            Ok(child) => child,
            Err(reason) => {
                return ShellRun {
                    exit_code: None,
                    output: reason,
                    truncated: false,
                    ended: ShellEnd::SpawnFailed,
                };
            }
        };

        /// How the race below ended, as in [`run_shell_with`].
        enum Race {
            Waited(htui_agent::Result<std::process::ExitStatus>),
            TimedOut,
            Stopped,
        }

        let captured = Mutex::new(TailBuffer::new(CAPTURE_TAIL));
        let printed = AtomicUsize::new(0);
        let said = Mutex::new(Vec::<String>::new());
        // The command is told end of file by the wrapper; the client's stdin is closed here.
        drop(child.spawned.take_stdin());
        let stdout = child
            .spawned
            .take_stdout()
            .map(|stdout| stdout.into_inner());
        let mut stderr = child.spawned.tap_stderr();
        let race = {
            let run = async {
                let mut drains = std::pin::pin!(async {
                    tokio::join!(drain_counting(stdout, &captured, &printed, sink), async {
                        while let Some(line) = stderr.recv().await {
                            let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
                            if said.len() < CLIENT_STDERR_LINES {
                                said.push(line);
                            }
                        }
                    },);
                });
                let mut drained = false;
                let waited = {
                    let mut wait = std::pin::pin!(child.spawned.wait());
                    loop {
                        tokio::select! {
                            waited = &mut wait => break waited,
                            () = &mut drains, if !drained => drained = true,
                        }
                    }
                };
                if !drained {
                    let _ = tokio::time::timeout(PIPE_GRACE, &mut drains).await;
                }
                waited
            };
            tokio::select! {
                waited = run => Race::Waited(waited),
                () = tokio::time::sleep(budget) => Race::TimedOut,
                () = stop => Race::Stopped,
            }
        };
        // Every path ends with the group killed there, then the client (P29a).
        child.kill().await;
        let stderr = said
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .join("\n");
        let (exit_code, ended, reason) = match race {
            Race::Waited(Ok(status)) => {
                if let Some(sentence) = self.decorator.classify(status.code(), &stderr) {
                    return spawn_failed(sentence);
                }
                if status.code() == Some(127)
                    && let Some(program) = wrapper_not_found(&stderr)
                {
                    return spawn_failed(program_not_there(program, &self.decorator.describe()));
                }
                match status.code() {
                    Some(code) => (Some(code), ShellEnd::Exited, None),
                    None => (None, ShellEnd::Signalled, None),
                }
            }
            Race::Waited(Err(err)) => (
                None,
                ShellEnd::Signalled,
                Some(placed_wait_failed(&driver_sentence(err))),
            ),
            Race::TimedOut => (None, ShellEnd::TimedOut, None),
            Race::Stopped => (None, ShellEnd::Signalled, None),
        };
        let output = take_output(&captured);
        ShellRun {
            exit_code,
            output: match reason {
                Some(reason) => with_output(reason, output),
                None => output,
            },
            truncated: printed.load(Ordering::SeqCst) > CAPTURE_TAIL,
            ended,
        }
    }

    /// [`CommandShell::is_dir`]'s body: `test -d .` run in `dir` there, so a `dir` the place
    /// cannot enter answers `false` as surely as one that is not a directory.
    async fn directory(&self, dir: &Path) -> bool {
        let launch = ResolvedLaunch {
            command: "test".to_owned(),
            args: vec!["-d".to_owned(), ".".to_owned()],
            env: BTreeMap::new(),
            env_remove: Vec::new(),
        };
        let Ok(mut child) = self.spawn(&launch, dir).await else {
            return false;
        };
        drop(child.spawned.take_stdin());
        let answer = match tokio::time::timeout(IS_DIR_BUDGET, child.spawned.wait()).await {
            Ok(Ok(status)) => status.success(),
            Ok(Err(_)) | Err(_) => false,
        };
        child.kill().await;
        answer
    }
}

impl CommandShell for PlacedShell {
    fn run<'a>(
        &'a self,
        command: &'a str,
        cwd: &'a Path,
        budget: Duration,
        stop: Pin<Box<dyn Future<Output = ()> + Send + 'a>>,
        sink: &'a (dyn Fn(&[u8]) + Send + Sync),
    ) -> Pin<Box<dyn Future<Output = ShellRun> + Send + 'a>> {
        Box::pin(self.execute(command, cwd, budget, stop, sink))
    }

    fn is_dir<'a>(&'a self, dir: &'a Path) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(self.directory(dir))
    }
}

/// How many lines of the client's own stderr a [`PlacedShell`] keeps for
/// [`LaunchDecorator::classify`], which reads the first.
const CLIENT_STDERR_LINES: usize = 64;

/// The program the exec wrapper said it could not find (`htui-exec: <prog>: not found`).
fn wrapper_not_found(stderr: &str) -> Option<&str> {
    stderr.lines().map(str::trim).find_map(|line| {
        line.strip_prefix("htui-exec: ")
            .and_then(|rest| rest.strip_suffix(": not found"))
    })
}

/// A [`ShellRun`] that never ran: `reason` is the whole output.
fn spawn_failed(reason: String) -> ShellRun {
    ShellRun {
        exit_code: None,
        output: reason,
        truncated: false,
        ended: ShellEnd::SpawnFailed,
    }
}

/// A driver error's own sentence, without the driver's prefix.
fn driver_sentence(err: htui_agent::DriverError) -> String {
    match err {
        htui_agent::DriverError::Spawn(said) | htui_agent::DriverError::Transport(said) => said,
        other => other.to_string(),
    }
}

/// MOD-44 P29a: the place has no `program` on its `PATH` (the exec wrapper answered 127).
#[must_use]
pub fn program_not_there(program: &str, place: &str) -> String {
    format!("{program} is not installed in {place} (not found on its PATH)")
}

/// MOD-44 P29a: the client of a placed command could not be waited for.
fn placed_wait_failed(said: &str) -> String {
    format!("the shell could not be waited for: {said}")
}

/// A [`PlacedShell`] child: dropped before it ended (an aborted call), it kills the remote group
/// on a detached task and the client at once, as [`GroupGuard`] does here.
struct PlacedGuard {
    spawned: htui_agent::launch::Spawned,
    ended: bool,
}

impl PlacedGuard {
    /// Kills the remote group, then the client, and reaps it. A failed client kill is only
    /// logged (the client has usually exited already); a remote failure is `kill_tree`'s warning,
    /// and the run's end removes whatever is left there.
    async fn kill(&mut self) {
        if let Err(error) = self.spawned.kill_tree().await {
            tracing::debug!(%error, "a placed command's client was already gone");
        }
        self.ended = true;
    }
}

impl Drop for PlacedGuard {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.spawned.start_kill();
        }
    }
}

/// H-18: [`run_shell`]'s and the verifier's child (MOD-125 M2 D5), whose whole process group
/// (job object) is killed when the future is dropped before the child ended — a `command_run`
/// call aborted by `notifications/cancelled` or by its connection closing, or a check whose walk
/// a stop or a cancel dropped, must not leave a build running.
struct GroupGuard {
    /// The supervised child.
    child: Box<dyn process_wrap::tokio::ChildWrapper>,
    /// Set once the child exited or was killed and reaped: nothing left to kill.
    ended: bool,
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.child.start_kill();
        }
    }
}

/// Drains `reader` into the shared tail, stopping at end of stream or at the first pipe error,
/// and adds every byte read to `printed`, so the caller can tell a kept whole from a kept tail
/// (a verify, MOD-10 R1 L2, and [`run_shell`]).
///
/// The lock is taken per chunk and never held across an `.await`, so the two drains interleave in
/// the order the bytes arrived.
async fn drain_counting(
    reader: Option<impl tokio::io::AsyncRead + Unpin>,
    captured: &Mutex<TailBuffer>,
    printed: &AtomicUsize,
    sink: &(dyn Fn(&[u8]) + Send + Sync),
) {
    let Some(mut reader) = reader else {
        return;
    };
    let mut chunk = vec![0_u8; 8 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                printed.fetch_add(read, Ordering::SeqCst);
                captured
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(&chunk[..read]);
                sink(&chunk[..read]);
            }
        }
    }
}

/// Builds the wrapped command and spawns it, mirroring `isolate/git.rs`'s `spawn_supervised` and
/// `crates/htui-agent/src/launch.rs:1106-1164` verb for verb.
///
/// Unix: a process group, so a kill reaches every process the verify command started. Windows:
/// `CREATE_NO_WINDOW` — `isolate/git.rs`'s constant, shared (blueprint F-I) — and a job object,
/// with the same refused-job-object downgrade `launch.rs` takes.
fn spawn_supervised(
    build: impl Fn() -> tokio::process::Command,
) -> std::io::Result<Box<dyn process_wrap::tokio::ChildWrapper>> {
    use process_wrap::tokio::CommandWrap;

    #[cfg(unix)]
    {
        let mut wrapped = CommandWrap::from(build());
        wrapped.wrap(process_wrap::tokio::ProcessGroup::leader());
        wrapped.spawn()
    }

    #[cfg(windows)]
    {
        use process_wrap::tokio::{CreationFlags, JobObject};
        use windows::Win32::System::Threading::PROCESS_CREATION_FLAGS;

        let mut wrapped = CommandWrap::from(build());
        wrapped.wrap(CreationFlags(PROCESS_CREATION_FLAGS(
            crate::isolate::git::CREATE_NO_WINDOW,
        )));
        wrapped.wrap(JobObject);
        match wrapped.spawn() {
            Ok(child) => Ok(child),
            Err(error) => {
                tracing::warn!(%error, "job object assignment refused; spawning the verify without it");
                let mut wrapped = CommandWrap::from(build());
                wrapped.wrap(CreationFlags(PROCESS_CREATION_FLAGS(
                    crate::isolate::git::CREATE_NO_WINDOW,
                )));
                wrapped.spawn()
            }
        }
    }
}

#[cfg(test)]
mod shell_tests {
    use std::time::Duration;

    use super::{ShellEnd, run_shell, run_shell_in, run_shell_with};
    use crate::isolate::git::CAPTURE_TAIL;

    /// A `stop` that never fires.
    async fn never() {
        std::future::pending::<()>().await;
    }

    /// The value the MOD-158 D5 cases plant. Never a real key.
    #[cfg(unix)]
    pub(super) const QDRANT_KEY_SENTINEL: &str = "SENTINEL-QK";

    /// The shell line the D5 cases run: the key if the shell sees it, `absent` if not.
    #[cfg(unix)]
    pub(super) const PRINT_THE_KEY: &str = "printenv HTUI_QDRANT_API_KEY || echo absent";

    /// MOD-158 D5: a test cannot plant a variable in its own process (`set_var` is `unsafe`,
    /// `unsafe_code = "forbid"`), so it re-runs itself, alone, as a child test binary that
    /// inherits `HTUI_QDRANT_API_KEY`, and the child does the spawn and asserts
    /// (`htui/src/editor.rs`'s pattern). Answers `true` in the parent, which must then return;
    /// `false` in the child, which must then run the case.
    #[cfg(unix)]
    pub(super) fn reran_with_the_qdrant_key(name: &str) -> bool {
        const CHILD: &str = "HTUI_ORCH_VERIFY_TEST_ENV_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(
                std::env::var(htui_core::secret::QDRANT_KEY_ENV).as_deref(),
                Ok(QDRANT_KEY_SENTINEL),
                "the child inherits the key, so without the strip the shell would see it"
            );
            return false;
        }
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([name, "--exact", "--test-threads=1"])
            .env(CHILD, "1")
            .env(htui_core::secret::QDRANT_KEY_ENV, QDRANT_KEY_SENTINEL)
            .output()
            .expect("re-run the test binary");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "child failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // A filter that matched nothing would also succeed.
        assert!(stdout.contains("1 passed"), "child ran no test:\n{stdout}");
        true
    }

    /// MOD-158 D5 (`R-SEC-2`): a step or tool shell never sees htui's own secret variables,
    /// though it inherits the rest of the process environment.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_shell_hides_an_inherited_htui_qdrant_api_key() {
        if reran_with_the_qdrant_key(
            "verify::shell_tests::run_shell_hides_an_inherited_htui_qdrant_api_key",
        ) {
            return;
        }
        let dir = tempfile::tempdir().expect("a scratch dir");
        let ran = run_shell(PRINT_THE_KEY, dir.path(), Duration::from_secs(30), never()).await;
        assert_eq!((ran.exit_code, ran.ended), (Some(0), ShellEnd::Exited));
        assert!(ran.output.contains("absent"), "{:?}", ran.output);
        assert!(
            !ran.output.contains(QDRANT_KEY_SENTINEL),
            "{:?}",
            ran.output
        );
    }

    /// MOD-117 D8: the step env reaches the shell, and htui's own secret variables are stripped
    /// after it, so a step env that names one cannot hand it on.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_shell_in_layers_env_under_the_own_strip() {
        let dir = tempfile::tempdir().expect("a scratch dir");
        let env = std::collections::BTreeMap::from([
            ("A".to_owned(), "1".to_owned()),
            (
                htui_core::secret::QDRANT_KEY_ENV.to_owned(),
                QDRANT_KEY_SENTINEL.to_owned(),
            ),
        ]);
        let ran = run_shell_in(
            &format!("echo A=$A; {PRINT_THE_KEY}"),
            dir.path(),
            &env,
            Duration::from_secs(30),
            never(),
            &|_| {},
        )
        .await;
        assert_eq!((ran.exit_code, ran.ended), (Some(0), ShellEnd::Exited));
        assert!(ran.output.contains("A=1\n"), "{:?}", ran.output);
        assert!(ran.output.contains("absent"), "{:?}", ran.output);
        assert!(
            !ran.output.contains(QDRANT_KEY_SENTINEL),
            "{:?}",
            ran.output
        );
    }

    /// MOD-117 D8: a verify command sees its request's step env.
    #[cfg(unix)]
    #[tokio::test]
    async fn shell_verifier_sees_the_component_env() {
        use std::collections::BTreeMap;
        use std::sync::Arc;

        use super::{ShellVerifier, Verifier as _, VerifyRequest};
        use crate::secrets::{ComponentLayer, RunSecrets};

        let secrets = RunSecrets::none();
        secrets
            .bind_components(
                htui_core::model::ProjectId::new(),
                ComponentLayer {
                    vars: BTreeMap::from([("A".to_owned(), "from-the-layer".to_owned())]),
                    secrets: htui_core::secret::ResolvedSecrets::new(BTreeMap::new()),
                },
            )
            .expect("binds");
        let dir = tempfile::tempdir().expect("a scratch dir");
        let verifier = ShellVerifier::new(
            &BTreeMap::new(),
            Arc::new(htui_core::scrub::MinimalScrubber::new([])),
            Arc::new(crate::isolate::SystemClock),
        );
        let report = verifier
            .run(VerifyRequest {
                command: Some("printenv A".to_owned()),
                cwd: Some(dir.path().to_path_buf()),
                remaining: None,
                step: htui_core::model::StepId::new(),
                env: secrets.component_env(),
            })
            .await
            .expect("a report");
        assert_eq!(report.exit_code, Some(0), "{report:?}");
        assert!(report.output.contains("from-the-layer"), "{report:?}");
    }

    /// MOD-11 OQ-7: an exit code and both pipes, merged, in `cwd`.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_shell_reports_the_exit_code_and_merged_output() {
        let dir = tempfile::tempdir().expect("a scratch dir");
        let ran = run_shell(
            "echo out; echo err >&2; pwd -P; exit 3",
            dir.path(),
            Duration::from_secs(30),
            never(),
        )
        .await;
        assert_eq!((ran.exit_code, ran.ended), (Some(3), ShellEnd::Exited));
        assert!(ran.output.contains("out\n"), "{:?}", ran.output);
        assert!(ran.output.contains("err\n"), "{:?}", ran.output);
        let here = dir.path().canonicalize().expect("canonical");
        assert!(
            ran.output.contains(here.to_str().expect("utf-8")),
            "runs in `cwd`: {:?}",
            ran.output
        );
        assert!(!ran.truncated);
    }

    /// MOD-152 D6: the sink sees every byte, past the tail cap, while `output` keeps the tail.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_shell_with_streams_every_byte_to_the_sink() {
        let seen = std::sync::Mutex::new(Vec::<u8>::new());
        let dir = tempfile::tempdir().expect("a scratch dir");
        let ran = run_shell_with(
            "head -c 100000 /dev/zero | tr '\\0' a; echo; echo the-end",
            dir.path(),
            Duration::from_secs(30),
            never(),
            &|chunk| seen.lock().expect("sink lock").extend_from_slice(chunk),
        )
        .await;
        assert_eq!(ran.exit_code, Some(0));
        let seen = seen.into_inner().expect("sink lock");
        assert_eq!(seen.len(), 100_000 + "\nthe-end\n".len());
        assert!(seen.len() > CAPTURE_TAIL);
        assert!(seen.ends_with(b"the-end\n"));
        assert_eq!(
            ran.output.len(),
            CAPTURE_TAIL,
            "the row keeps only the tail"
        );
        assert!(ran.truncated);
    }

    /// MOD-152 D6: the sink is fed by stdout and by stderr.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_shell_with_streams_stdout_and_stderr() {
        let seen = std::sync::Mutex::new(Vec::<u8>::new());
        let dir = tempfile::tempdir().expect("a scratch dir");
        let ran = run_shell_with(
            "echo out; echo err >&2",
            dir.path(),
            Duration::from_secs(30),
            never(),
            &|chunk| seen.lock().expect("sink lock").extend_from_slice(chunk),
        )
        .await;
        assert_eq!(ran.exit_code, Some(0));
        let seen = String::from_utf8(seen.into_inner().expect("sink lock")).expect("utf-8");
        assert!(seen.contains("out\n"), "{seen:?}");
        assert!(seen.contains("err\n"), "{seen:?}");
    }

    /// MOD-11 OQ-7: the last 64 KiB are kept, and `truncated` says something was dropped.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_shell_keeps_the_tail_and_says_it_truncated() {
        let dir = tempfile::tempdir().expect("a scratch dir");
        let ran = run_shell(
            "head -c 100000 /dev/zero | tr '\\0' a; echo; echo the-end",
            dir.path(),
            Duration::from_secs(30),
            never(),
        )
        .await;
        assert_eq!(ran.exit_code, Some(0));
        assert!(ran.truncated, "100 kB is past the cap");
        assert_eq!(ran.output.len(), CAPTURE_TAIL);
        assert!(ran.output.ends_with("the-end\n"), "the tail is kept");
    }

    /// MOD-11 OQ-7: the budget kills the shell's whole process group.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_shell_kills_the_group_at_the_budget() {
        let dir = tempfile::tempdir().expect("a scratch dir");
        let started = std::time::Instant::now();
        let ran = run_shell(
            "echo begun; sleep 30 & sleep 30",
            dir.path(),
            Duration::from_millis(500),
            never(),
        )
        .await;
        assert_eq!((ran.exit_code, ran.ended), (None, ShellEnd::TimedOut));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "killed, not waited"
        );
        assert!(ran.output.contains("begun"), "{:?}", ran.output);
    }

    /// MOD-11 D14: `stop` (a lost claim) kills the child too.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_shell_stops_when_told() {
        let dir = tempfile::tempdir().expect("a scratch dir");
        let ran = run_shell(
            "sleep 30",
            dir.path(),
            Duration::from_secs(60),
            tokio::time::sleep(Duration::from_millis(200)),
        )
        .await;
        assert_eq!((ran.exit_code, ran.ended), (None, ShellEnd::Signalled));
    }

    /// H-18: a dropped `run_shell` (an aborted call) kills the child's whole process group.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_run_shell_kills_its_group() {
        const PATTERN: &str = "sleep 30.4216";
        let dir = tempfile::tempdir().expect("a scratch dir");
        let command = format!("{PATTERN} & {PATTERN}");
        let run = run_shell(&command, dir.path(), Duration::from_secs(60), never());
        assert!(
            tokio::time::timeout(Duration::from_millis(500), run)
                .await
                .is_err(),
            "still running when dropped"
        );
        until_gone(PATTERN, "the group outlived the dropped future").await;
    }

    /// MOD-125 M2 D5: a verify dropped mid-run (a stop's or a cancel's token dropping the walk)
    /// kills its check's whole process group, as a dropped `run_shell` does: `kill_on_drop`
    /// reached only the shell, so a backgrounded process (the binaries `cargo test` starts)
    /// outlived it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_check_kills_its_process_group() {
        use std::collections::BTreeMap;
        use std::sync::Arc;

        use super::{ShellVerifier, Verifier as _, VerifyRequest};

        const PATTERN: &str = "sleep 30.4307";
        let dir = tempfile::tempdir().expect("a scratch dir");
        let verifier = ShellVerifier::new(
            &BTreeMap::new(),
            Arc::new(htui_core::scrub::MinimalScrubber::new([])),
            Arc::new(crate::isolate::SystemClock),
        );
        let check = verifier.run(VerifyRequest {
            command: Some(format!("{PATTERN} & {PATTERN}")),
            cwd: Some(dir.path().to_path_buf()),
            remaining: None,
            step: htui_core::model::StepId::new(),
            env: crate::secrets::StepEnv::default(),
        });
        // MOD-125 M2 R1 (review L-5): drop the check only once both backgrounded sleeps are seen
        // running, by a pattern anchored on the exec'd `sleep` (the `sh -c` line, which also
        // contains PATTERN, never matches it), while the check is still pending; otherwise a slow
        // fork would let `until_gone` pass with nothing to kill.
        let mut check = Box::pin(check);
        let started = std::time::Instant::now();
        loop {
            tokio::select! {
                _ = &mut check => panic!("the check ended before it was dropped"),
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
            let seen = std::process::Command::new("pgrep")
                .args(["-f", r"^sleep 30\.4307"])
                .output()
                .expect("`pgrep` runs: without it this check would pass vacuously");
            if String::from_utf8_lossy(&seen.stdout).lines().count() >= 2 {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "both sleeps of the check never started"
            );
        }
        drop(check);
        until_gone(PATTERN, "the check's group outlived the dropped verify").await;
    }

    /// Polls until no process matches `pattern`, or fails after five seconds. A host without
    /// `pgrep` fails the check rather than passing it vacuously (R1 ADV-1).
    #[cfg(unix)]
    pub(super) async fn until_gone(pattern: &str, why: &str) {
        let started = std::time::Instant::now();
        while std::process::Command::new("pgrep")
            .args(["-f", pattern])
            .output()
            .expect("`pgrep` runs: without it this check would pass vacuously")
            .status
            .success()
        {
            assert!(started.elapsed() < Duration::from_secs(5), "{why}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Whether `pid` is a live process; a zombie (killed, not yet reaped by its new parent) is
    /// not. Linux reads `/proc/<pid>/stat`; elsewhere `kill -0`, which must be spawnable.
    #[cfg(unix)]
    fn pid_alive(pid: u32) -> bool {
        #[cfg(target_os = "linux")]
        {
            assert!(
                std::path::Path::new("/proc/self/stat").exists(),
                "`/proc` is mounted: without it this check would pass vacuously"
            );
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(')')
                    .and_then(|(_, rest)| rest.trim_start().chars().next())
                    .is_some_and(|state| !matches!(state, 'Z' | 'X'))
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .expect("`kill` runs: without it this check would pass vacuously")
                .success()
        }
    }

    /// Polls until `pid` is no longer a live process, or fails after five seconds.
    #[cfg(unix)]
    async fn until_pid_gone(pid: u32, why: &str) {
        let started = std::time::Instant::now();
        while pid_alive(pid) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{why}: pid {pid}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The liveness probe itself: this process is alive, a pid past `pid_max` is not.
    #[cfg(unix)]
    #[test]
    fn pid_alive_tells_a_live_pid_from_a_gone_one() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(u32::MAX >> 1));
    }

    /// MOD-11 R1 M1: a background child that inherited stdout does not hold the call until the
    /// budget: once the shell exits the pipes get a short grace, then the group is killed and the
    /// output read so far is the answer.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_background_child_holding_the_pipe_does_not_hold_the_call() {
        const PATTERN: &str = "sleep 30.4231";
        let dir = tempfile::tempdir().expect("a scratch dir");
        let started = std::time::Instant::now();
        let ran = run_shell(
            &format!("{PATTERN} & echo ok"),
            dir.path(),
            Duration::from_secs(60),
            never(),
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "answered after the grace, not the budget: {:?}",
            started.elapsed()
        );
        assert_eq!((ran.exit_code, ran.ended), (Some(0), ShellEnd::Exited));
        assert_eq!(ran.output, "ok\n");
        until_gone(PATTERN, "the background child outlived the call").await;
    }

    /// MOD-11 R1 M1: on a clean exit the group is killed too, so a background child with its
    /// output redirected away (which never held the pipes) does not outlive the call.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_redirected_background_child_dies_with_the_group() {
        const PATTERN: &str = "sleep 30.4232";
        let dir = tempfile::tempdir().expect("a scratch dir");
        let ran = run_shell(
            &format!("{PATTERN} >/dev/null 2>&1 & echo $!"),
            dir.path(),
            Duration::from_secs(60),
            never(),
        )
        .await;
        assert_eq!((ran.exit_code, ran.ended), (Some(0), ShellEnd::Exited));
        let pid: u32 = ran
            .output
            .trim()
            .parse()
            .expect("the shell printed the pid");
        assert_ne!(pid, 0);
        until_pid_gone(pid, "the redirected background child outlived the call").await;
        until_gone(PATTERN, "the redirected background child outlived the call").await;
    }

    /// MOD-11 OQ-7: a `cwd` that is gone is a spawn failure, reported, not a panic.
    #[tokio::test]
    async fn run_shell_reports_a_spawn_failure() {
        let ran = run_shell(
            "true",
            std::path::Path::new("/nonexistent/htui-run-shell"),
            Duration::from_secs(5),
            never(),
        )
        .await;
        assert_eq!((ran.exit_code, ran.ended), (None, ShellEnd::SpawnFailed));
        assert!(ran.output.starts_with("cannot spawn "), "{:?}", ran.output);
    }
}

/// MOD-44 P29a, P35: [`PlacedShell`] over `placement::testkit::Hop`, a decorator whose target is
/// this box: the same wrapper and pid file as a `docker exec`, a recorded and real group kill.
#[cfg(all(test, unix))]
mod placed_tests {
    use std::future::Future;
    use std::path::Path;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use htui_agent::launch::ResolvedLaunch;
    use htui_agent::placement::testkit::Hop;
    use htui_agent::placement::{LaunchDecorator, Wrapped};

    use super::{CommandShell, PlacedShell, ShellEnd, ShellRun, shell_tests};
    use crate::isolate::git::CAPTURE_TAIL;

    /// A `stop` that never fires.
    fn never<'a>() -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(std::future::pending())
    }

    /// `command` through a [`PlacedShell`] over `hop` in `cwd`, every chunk into `seen`.
    async fn run_on(
        hop: &Arc<Hop>,
        command: &str,
        cwd: &Path,
        budget: Duration,
        seen: &Mutex<Vec<u8>>,
    ) -> ShellRun {
        let shell = PlacedShell::new(Arc::clone(hop) as Arc<dyn LaunchDecorator>);
        shell
            .run(command, cwd, budget, never(), &|chunk| {
                seen.lock().expect("sink lock").extend_from_slice(chunk);
            })
            .await
    }

    /// A hop whose wrapped program is not there: the wrapper answers 127 with its own line. With
    /// `classified`, the decorator tells that failure as its own sentence.
    #[derive(Debug)]
    struct Missing {
        hop: Arc<Hop>,
        classified: bool,
    }

    impl LaunchDecorator for Missing {
        fn describe(&self) -> String {
            "a missing place".to_owned()
        }

        fn wrap(
            &self,
            launch: &ResolvedLaunch,
            cwd: &Path,
            stdin: bool,
        ) -> htui_agent::Result<Wrapped> {
            let mut missing = launch.clone();
            missing.command = "htui-no-such-shell-7311".to_owned();
            self.hop.wrap(&missing, cwd, stdin)
        }

        fn classify(&self, code: Option<i32>, stderr: &str) -> Option<String> {
            (self.classified && code == Some(127) && stderr.contains("htui-exec: "))
                .then(|| "the place is gone".to_owned())
        }
    }

    /// P29a: stdout and stderr reach the sink merged, every byte, in the target's `cwd`; the
    /// answer keeps the 64 KiB tail and says it truncated; the launch is `sh -c` with no stdin
    /// and no environment of its own (P22).
    #[tokio::test]
    async fn a_placed_shell_streams_merged_output_and_keeps_the_tail() {
        let hop = Hop::new();
        let dir = tempfile::tempdir().expect("a scratch dir");
        let seen = Mutex::new(Vec::new());
        let ran = run_on(
            &hop,
            "echo out; echo err >&2; pwd -P; exit 3",
            dir.path(),
            Duration::from_secs(30),
            &seen,
        )
        .await;
        assert_eq!((ran.exit_code, ran.ended), (Some(3), ShellEnd::Exited));
        let seen = String::from_utf8(seen.into_inner().expect("sink lock")).expect("utf-8");
        let here = dir.path().canonicalize().expect("canonical");
        for said in ["out\n", "err\n", here.to_str().expect("utf-8")] {
            assert!(seen.contains(said), "the sink saw {said:?}: {seen:?}");
            assert!(
                ran.output.contains(said),
                "the tail kept {said:?}: {:?}",
                ran.output
            );
        }
        assert!(!ran.truncated);
        let wraps = hop.wraps();
        assert_eq!(wraps.len(), 1, "one exec");
        assert_eq!(wraps[0].launch.command, "sh");
        assert_eq!(wraps[0].launch.args[0], "-c");
        assert!(wraps[0].launch.env.is_empty(), "no `-e` (P22)");
        assert_eq!(
            (wraps[0].cwd.as_path(), wraps[0].stdin),
            (dir.path(), false)
        );

        let seen = Mutex::new(Vec::new());
        let ran = run_on(
            &hop,
            "head -c 100000 /dev/zero | tr '\\0' a; echo; echo the-end",
            dir.path(),
            Duration::from_secs(30),
            &seen,
        )
        .await;
        assert_eq!(ran.exit_code, Some(0));
        assert_eq!(
            seen.into_inner().expect("sink lock").len(),
            100_000 + "\nthe-end\n".len()
        );
        assert_eq!(
            ran.output.len(),
            CAPTURE_TAIL,
            "the row keeps only the tail"
        );
        assert!(ran.output.ends_with("the-end\n"));
        assert!(ran.truncated);
    }

    /// P29a: the budget kills the remote group (the hop records the kill, and the group is gone)
    /// and answers `TimedOut`.
    #[tokio::test]
    async fn the_budget_kills_the_remote_group() {
        const PATTERN: &str = "sleep 30.7312";
        let hop = Hop::new();
        let dir = tempfile::tempdir().expect("a scratch dir");
        let started = std::time::Instant::now();
        let seen = Mutex::new(Vec::new());
        let ran = run_on(
            &hop,
            &format!("echo begun; {PATTERN} & {PATTERN}"),
            dir.path(),
            Duration::from_millis(800),
            &seen,
        )
        .await;
        assert_eq!((ran.exit_code, ran.ended), (None, ShellEnd::TimedOut));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "killed, not waited"
        );
        assert!(ran.output.contains("begun"), "{:?}", ran.output);
        assert!(hop.kills() >= 1, "the remote group was killed");
        shell_tests::until_gone(PATTERN, "the remote group outlived the budget").await;
    }

    /// P29a: `stop` kills the remote group and answers `Signalled`.
    #[tokio::test]
    async fn stop_kills_the_remote_group_and_answers_signalled() {
        const PATTERN: &str = "sleep 30.7313";
        let hop = Hop::new();
        let dir = tempfile::tempdir().expect("a scratch dir");
        let shell = PlacedShell::new(Arc::clone(&hop) as Arc<dyn LaunchDecorator>);
        let ran = shell
            .run(
                PATTERN,
                dir.path(),
                Duration::from_secs(60),
                Box::pin(tokio::time::sleep(Duration::from_millis(500))),
                &|_| {},
            )
            .await;
        assert_eq!((ran.exit_code, ran.ended), (None, ShellEnd::Signalled));
        assert!(hop.kills() >= 1, "the remote group was killed");
        shell_tests::until_gone(PATTERN, "the remote group outlived the stop").await;
    }

    /// P29a: 127 from the wrapper (its program is not there) is `SpawnFailed` naming the
    /// program and the place; a decorator's own classification wins; 127 from the command itself
    /// is the command's exit.
    #[tokio::test]
    async fn a_127_from_the_wrapper_is_a_spawn_failure() {
        let dir = tempfile::tempdir().expect("a scratch dir");
        let seen = Mutex::new(Vec::new());
        let shell = PlacedShell::new(Arc::new(Missing {
            hop: Hop::new(),
            classified: false,
        }));
        let ran = shell
            .run(
                "true",
                dir.path(),
                Duration::from_secs(30),
                never(),
                &|_| {},
            )
            .await;
        assert_eq!((ran.exit_code, ran.ended), (None, ShellEnd::SpawnFailed));
        assert_eq!(
            ran.output,
            super::program_not_there("htui-no-such-shell-7311", "a missing place")
        );

        let shell = PlacedShell::new(Arc::new(Missing {
            hop: Hop::new(),
            classified: true,
        }));
        let ran = shell
            .run(
                "true",
                dir.path(),
                Duration::from_secs(30),
                never(),
                &|_| {},
            )
            .await;
        assert_eq!((ran.exit_code, ran.ended), (None, ShellEnd::SpawnFailed));
        assert_eq!(ran.output, "the place is gone");

        let ran = run_on(
            &Hop::new(),
            "htui-no-such-command-7314",
            dir.path(),
            Duration::from_secs(30),
            &seen,
        )
        .await;
        assert_eq!(
            (ran.exit_code, ran.ended),
            (Some(127), ShellEnd::Exited),
            "the command's own 127: {:?}",
            ran.output
        );
        assert!(
            ran.output.contains("htui-no-such-command-7314"),
            "{:?}",
            ran.output
        );
    }

    /// MOD-44 R1 A-H1 over the fake docker CLI: a `command_run` that prints docker's own
    /// messages is the command's answer, and docker's failure before the command started (one no
    /// pattern knows) is a spawn failure naming the container, not an exit code.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_lookalike_is_the_commands_and_dockers_own_failure_is_not() {
        use htui_agent::docker::cli::DockerCli;
        use htui_agent::docker::launch::DockerLauncher;
        use htui_agent::docker::testkit::FakeDocker;

        const CTR: &str = "htui-run-placed";
        let scratch = tempfile::tempdir().expect("a scratch dir");
        let fake = FakeDocker::new(scratch.path().join("docker"));
        fake.set_status(CTR, "running");
        let launcher = DockerLauncher::new(DockerCli::at(fake.program()), CTR.to_owned(), None);
        let shell = PlacedShell::new(Arc::new(launcher));
        let run = |command: &'static str| {
            shell.run(
                command,
                Path::new("/htui"),
                Duration::from_secs(30),
                never(),
                &|_| {},
            )
        };

        let ran = run(
            "echo 'Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the \
             docker daemon running?' >&2; echo 'Error: postgres is not running' >&2; exit 1",
        )
        .await;
        assert_eq!(
            (ran.exit_code, ran.ended),
            (Some(1), ShellEnd::Exited),
            "{:?}",
            ran.output
        );
        assert!(ran.output.contains("Cannot connect"), "{:?}", ran.output);
        assert!(!ran.output.contains("htui-exec"), "{:?}", ran.output);

        fake.fail_next(
            "exec",
            1,
            "Error response from daemon: Container 3f2a9c is restarting, wait until the \
             container is running\n",
        );
        let ran = run("true").await;
        assert_eq!(
            (ran.exit_code, ran.ended),
            (None, ShellEnd::SpawnFailed),
            "{:?}",
            ran.output
        );
        assert!(ran.output.contains(CTR), "{:?}", ran.output);
    }

    /// P29a: `is_dir` is one exec on the target: a directory is, a file and a missing path are not.
    #[tokio::test]
    async fn is_dir_asks_the_target() {
        let hop = Hop::new();
        let dir = tempfile::tempdir().expect("a scratch dir");
        std::fs::write(dir.path().join("file"), "x").expect("a file");
        let shell = PlacedShell::new(Arc::clone(&hop) as Arc<dyn LaunchDecorator>);
        assert!(shell.is_dir(dir.path()).await);
        assert!(!shell.is_dir(&dir.path().join("file")).await);
        assert!(!shell.is_dir(&dir.path().join("missing")).await);
        let wraps = hop.wraps();
        assert_eq!(wraps.len(), 3, "one exec each");
        assert_eq!(wraps[0].launch.command, "test");
        assert_eq!(wraps[0].cwd, dir.path());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use htui_core::model::{StepId, VerifyOutcome};
    use htui_core::scrub::MinimalScrubber;

    #[cfg(unix)]
    use super::shell_tests::{PRINT_THE_KEY, QDRANT_KEY_SENTINEL, reran_with_the_qdrant_key};
    use super::{ShellVerifier, Verifier, VerifyRequest};
    use crate::isolate::SystemClock;

    /// A verifier with no secrets to mask and the shipped `verify = 1`.
    fn verifier() -> ShellVerifier {
        ShellVerifier::new(
            &BTreeMap::new(),
            Arc::new(MinimalScrubber::new([])),
            Arc::new(SystemClock),
        )
    }

    /// A verifier that masks `secrets`, `verify = 1` as shipped.
    fn verifier_masking(secrets: &[&str]) -> ShellVerifier {
        ShellVerifier::new(
            &BTreeMap::new(),
            Arc::new(MinimalScrubber::new(
                secrets.iter().copied().map(str::to_owned),
            )),
            Arc::new(SystemClock),
        )
    }

    /// A request for `command` in this test's own directory, with no deadline.
    fn request(command: &str, cwd: PathBuf) -> VerifyRequest {
        VerifyRequest {
            command: Some(command.to_owned()),
            cwd: Some(cwd),
            remaining: None,
            step: StepId::new(),
            env: crate::secrets::StepEnv::default(),
        }
    }

    /// The normal case, and the one that is **not** `unavailable`: a phase with no
    /// `verify_command` produces no report, so both columns stay `NULL` and milestone 2's settle
    /// rule is untouched (`docs/ANA-2.md:438`, `:514`).
    #[tokio::test]
    async fn no_verify_command_yields_no_report() {
        let report = verifier()
            .run(VerifyRequest {
                command: None,
                cwd: Some(PathBuf::from(".")),
                remaining: None,
                step: StepId::new(),
                env: crate::secrets::StepEnv::default(),
            })
            .await;
        assert_eq!(report, None, "a phase with no verify_command is not a run");
    }

    /// MOD-158 D5 (`R-SEC-2`): a phase's `verify_command` never sees htui's own secret
    /// variables, though it inherits the rest of the process environment.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_verify_command_never_sees_htui_qdrant_api_key() {
        if reran_with_the_qdrant_key(
            "verify::tests::a_verify_command_never_sees_htui_qdrant_api_key",
        ) {
            return;
        }
        let dir = tempfile::tempdir().expect("a temporary directory");
        let report = verifier()
            .run(request(PRINT_THE_KEY, dir.path().to_path_buf()))
            .await
            .expect("a report");
        assert_eq!(report.outcome, VerifyOutcome::Pass, "{report:?}");
        assert!(report.output.contains("absent"), "{:?}", report.output);
        assert!(
            !report.output.contains(QDRANT_KEY_SENTINEL),
            "{:?}",
            report.output
        );
    }

    /// `docs/ANA-2.md:512`: exit 0 is `pass`, and the code that says so is recorded.
    #[cfg(unix)]
    #[tokio::test]
    async fn exit_zero_is_pass_with_code_zero() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let report = verifier()
            .run(request("true", dir.path().to_path_buf()))
            .await
            .expect("a command was named, so there is a report");
        assert_eq!(report.outcome, VerifyOutcome::Pass);
        assert_eq!(report.exit_code, Some(0));
        assert!(report.started_at <= report.finished_at);
    }

    /// `:513`: a non-zero exit is `fail` with *the* code, which is what settles the step `failed`
    /// one stage later (milestone 2 D2).
    #[cfg(unix)]
    #[tokio::test]
    async fn nonzero_exit_is_fail_with_the_code() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let report = verifier()
            .run(request("exit 3", dir.path().to_path_buf()))
            .await
            .expect("a report");
        assert_eq!(report.outcome, VerifyOutcome::Fail);
        assert_eq!(report.exit_code, Some(3));
    }

    /// The command runs **in the primary tree**, not in this process's directory
    /// (`docs/ANA-2.md:491-492`).
    #[cfg(unix)]
    #[tokio::test]
    async fn the_command_runs_in_the_tree_it_was_given() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        std::fs::write(dir.path().join("marker"), "here\n").expect("the marker is written");
        let report = verifier()
            .run(request("cat marker", dir.path().to_path_buf()))
            .await
            .expect("a report");
        assert_eq!(report.outcome, VerifyOutcome::Pass);
        assert!(report.output.contains("here"), "output: {}", report.output);
    }

    /// A command whose binary is missing is **not** `unavailable`: the shell ran, reported it and
    /// exited 127, so the outcome is `fail` with that code and the shell's own sentence is what
    /// the operator reads (the plan's reading, "the shell reports it").
    #[cfg(unix)]
    #[tokio::test]
    async fn a_missing_binary_is_the_shells_own_failure() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let report = verifier()
            .run(request(
                "definitely-not-a-binary-htui",
                dir.path().to_path_buf(),
            ))
            .await
            .expect("a report");
        assert_eq!(report.outcome, VerifyOutcome::Fail);
        assert_eq!(report.exit_code, Some(127));
        assert!(
            report.output.contains("not found"),
            "the shell's sentence is the output: {}",
            report.output
        );
    }

    /// Plan D30: a scope with no tree for the primary repo has nowhere to run, and that is one of
    /// `unavailable`'s causes — no exit code, the reason in the output.
    #[tokio::test]
    async fn no_primary_tree_is_unavailable() {
        let report = verifier()
            .run(VerifyRequest {
                command: Some("true".to_owned()),
                cwd: None,
                remaining: None,
                step: StepId::new(),
                env: crate::secrets::StepEnv::default(),
            })
            .await
            .expect("a report");
        assert_eq!(report.outcome, VerifyOutcome::Unavailable);
        assert_eq!(report.exit_code, None);
        assert_eq!(report.output, "no primary tree");
    }

    /// `:515`'s "the command could not run": no shell, no child, no exit code — `unavailable`,
    /// with the reason naming what could not be spawned.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_verifier_without_a_shell_is_unavailable() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let report = verifier()
            .with_shell("/nonexistent/htui-no-shell-here")
            .run(request("true", dir.path().to_path_buf()))
            .await
            .expect("a report");
        assert_eq!(report.outcome, VerifyOutcome::Unavailable);
        assert_eq!(report.exit_code, None);
        assert!(
            report
                .output
                .starts_with("cannot spawn /nonexistent/htui-no-shell-here: "),
            "unexpected reason: {}",
            report.output
        );
    }

    /// `docs/ANA-2.md:515` lists an elapsed deadline among `unavailable`'s causes, and a remainder
    /// of zero has already elapsed: there is nothing left to run the command in, so nothing is
    /// spawned at all. The step still settles `failed` one stage later, on the deadline itself.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_zero_remainder_never_spawns() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let marker = dir.path().join("spawned");
        let report = verifier()
            .run(VerifyRequest {
                command: Some(format!("touch {}", marker.display())),
                cwd: Some(dir.path().to_path_buf()),
                remaining: Some(Duration::ZERO),
                step: StepId::new(),
                env: crate::secrets::StepEnv::default(),
            })
            .await
            .expect("a report");
        assert_eq!(report.outcome, VerifyOutcome::Unavailable);
        assert_eq!(report.exit_code, None);
        assert_eq!(report.output, "deadline elapsed");
        assert!(!marker.exists(), "an elapsed deadline spawns nothing");
    }

    /// Plan D30's timeout is the step deadline's remainder, and on expiry the **group** is killed:
    /// a `cargo test` that spawned test binaries must not outlive the verify that started it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_timeout_is_unavailable_and_kills_the_group() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let pidfile = dir.path().join("pid");
        let report = verifier()
            .run(VerifyRequest {
                command: Some(format!("sleep 30 & echo $! > {}; wait", pidfile.display())),
                cwd: Some(dir.path().to_path_buf()),
                remaining: Some(Duration::from_millis(500)),
                step: StepId::new(),
                env: crate::secrets::StepEnv::default(),
            })
            .await
            .expect("a report");
        assert_eq!(report.outcome, VerifyOutcome::Unavailable);
        assert_eq!(report.exit_code, None);
        assert!(
            report.output.starts_with("deadline elapsed"),
            "unexpected reason: {}",
            report.output
        );

        // The grandchild is the one the group kill has to reach: the shell would have died with
        // its own kill either way, and `sleep 30` is what a runaway build looks like.
        let pid = std::fs::read_to_string(&pidfile).expect("the shell recorded its child's pid");
        let pid: u32 = pid.trim().parse().expect("a pid");
        #[cfg(target_os = "linux")]
        {
            let alive = PathBuf::from(format!("/proc/{pid}"));
            for _ in 0..40 {
                if !alive.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(!alive.exists(), "the group survived the timeout: {pid}");
        }
    }

    /// Plan D30 again: the wait for a class permit counts against the remainder, so a step whose
    /// deadline expires while it is queued behind another `cargo test` never starts one of its own.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_queue_wait_counts_against_the_remainder() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let verifier = verifier();
        let marker = dir.path().join("second");

        let holding = verifier.run(request("sleep 2", dir.path().to_path_buf()));
        let queued = async {
            // Long enough for the first request to be holding the one permit.
            tokio::time::sleep(Duration::from_millis(200)).await;
            verifier
                .run(VerifyRequest {
                    command: Some(format!("touch {}", marker.display())),
                    cwd: Some(dir.path().to_path_buf()),
                    remaining: Some(Duration::from_millis(300)),
                    step: StepId::new(),
                    env: crate::secrets::StepEnv::default(),
                })
                .await
        };
        let (_first, second) = tokio::join!(holding, queued);

        let second = second.expect("a report");
        assert_eq!(second.outcome, VerifyOutcome::Unavailable);
        assert_eq!(second.output, "deadline elapsed");
        assert!(!marker.exists(), "the queued command never ran");
    }

    /// `docs/ANA-2.md:502-506`: the class limit is the whole point of running verify through the
    /// queue, so two requests of a one-permit class do not overlap.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_verify_semaphore_admits_one() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let verifier = verifier();
        let (first, second) = tokio::join!(
            verifier.run(request("sleep 0.3", dir.path().to_path_buf())),
            verifier.run(request("sleep 0.3", dir.path().to_path_buf()))
        );
        let first = first.expect("a report");
        let second = second.expect("a report");
        assert_eq!(first.outcome, VerifyOutcome::Pass);
        assert_eq!(second.outcome, VerifyOutcome::Pass);
        assert!(
            first.finished_at <= second.started_at || second.finished_at <= first.started_at,
            "the two runs overlapped: {first:?} and {second:?}"
        );
    }

    /// Plan D30's 64 KiB is a **tail** cap — the end of a failing build is the part worth
    /// keeping — and what survives it is masked before anyone can persist it (`R-SEC-3`).
    #[cfg(unix)]
    #[tokio::test]
    async fn output_is_tail_capped_and_masked() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let report = verifier_masking(&["s3cret"])
            .run(request(
                "echo START-MARKER; yes filler-line | head -c 100000; echo; echo s3cret",
                dir.path().to_path_buf(),
            ))
            .await
            .expect("a report");

        assert_eq!(report.outcome, VerifyOutcome::Pass);
        assert!(
            !report.output.contains("START-MARKER"),
            "the head was kept, so the cap is not a tail cap"
        );
        assert!(
            !report.output.contains("s3cret"),
            "an unmasked secret reached the report"
        );
        assert!(
            report.output.contains("[REDACTED]"),
            "the secret was not masked, it was lost"
        );
    }

    /// `R-SEC-3` is fail-closed: an output the scrubber refuses is not persistable at all, so the
    /// text is dropped. The outcome and the exit code are facts about the run and survive.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_scrub_refusal_withholds_the_output_and_keeps_the_outcome() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let report = verifier()
            .run(request(
                "echo token=sk-ant-notarealkeynotarealkey00; exit 2",
                dir.path().to_path_buf(),
            ))
            .await
            .expect("a report");

        assert_eq!(report.outcome, VerifyOutcome::Fail);
        assert_eq!(report.exit_code, Some(2));
        assert!(
            report.output.starts_with("<scrub refused: ")
                && report.output.ends_with(" bytes withheld>"),
            "unexpected output: {}",
            report.output
        );
    }

    /// MOD-10 R1 L2: a verify that printed past the cap says its output is a cut tail.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_output_past_the_cap_is_truncated() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let long = verifier()
            .run(request(
                "head -c 100000 /dev/zero | tr '\\0' a; echo; echo the-end; exit 1",
                dir.path().to_path_buf(),
            ))
            .await
            .expect("a report");
        assert_eq!(long.outcome, VerifyOutcome::Fail);
        assert!(long.truncated, "100 kB is past the cap");
        assert!(long.output.ends_with("the-end\n"), "the tail is kept");

        let short = verifier()
            .run(request("echo short", dir.path().to_path_buf()))
            .await
            .expect("a report");
        assert!(!short.truncated, "{}", short.output);
    }

    /// MOD-10 R1 L2: an output the scrubber withheld holds no tail, so it is not `truncated`.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_withheld_output_is_not_truncated() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let report = verifier()
            .run(request(
                "head -c 100000 /dev/zero | tr '\\0' a; echo; \
                 echo token=sk-ant-notarealkeynotarealkey00",
                dir.path().to_path_buf(),
            ))
            .await
            .expect("a report");
        assert!(
            report.output.starts_with("<scrub refused: "),
            "{}",
            report.output
        );
        assert!(!report.truncated);
    }

    /// MOD-10 R1 L2: the first `bytes` of a cut tail are dropped, rounded up to a character
    /// boundary, and the drop is marked; an `unavailable` reason line is kept whole.
    #[test]
    fn a_cut_head_is_dropped_and_marked() {
        use super::{TRUNCATED, without_cut_head};

        assert_eq!(
            without_cut_head("abcdefgh", VerifyOutcome::Pass, 3),
            format!("{TRUNCATED}defgh")
        );
        assert_eq!(
            without_cut_head("abcdefgh", VerifyOutcome::Fail, 3),
            format!("{TRUNCATED}defgh")
        );
        // `é` is two bytes: a drop of 2 ends inside it and is rounded up past it.
        assert_eq!(
            without_cut_head("aébc", VerifyOutcome::Fail, 2),
            format!("{TRUNCATED}bc")
        );
        assert_eq!(
            without_cut_head("the reason\nabcdefgh", VerifyOutcome::Unavailable, 3),
            format!("the reason\n{TRUNCATED}defgh")
        );
        assert_eq!(
            without_cut_head("the reason alone", VerifyOutcome::Unavailable, 3),
            "the reason alone"
        );
        assert_eq!(
            without_cut_head("abc", VerifyOutcome::Pass, 10),
            TRUNCATED.to_owned()
        );
        // A cap inside a 4-byte character leaves up to three `U+FFFD`s (9 decoded bytes for 3
        // original ones): they are dropped uncounted, so the 3-byte drop still covers `abc`.
        assert_eq!(
            without_cut_head("\u{FFFD}\u{FFFD}\u{FFFD}abcdef", VerifyOutcome::Fail, 3),
            format!("{TRUNCATED}def")
        );
        assert_eq!(
            without_cut_head("the reason\n\u{FFFD}abcdef", VerifyOutcome::Unavailable, 3),
            format!("the reason\n{TRUNCATED}def")
        );
    }
}
