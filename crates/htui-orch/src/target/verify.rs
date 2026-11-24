//! MOD-44 M2 P27: a driven run's `verify_command` in its tree on the target.
//!
//! [`ChannelVerifier`] is [`ShellVerifier`](crate::verify::ShellVerifier)'s contract over a
//! [`TargetChannel`]: `sh -c` in the tree, stdout and stderr merged into the channel's tail, the
//! step deadline's remainder as the channel's timeout. There is no class semaphore: the container
//! is the run's own, so nothing else queues for it.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use htui_agent::target_channel::{
    ChannelError, ExecSpec, OUTPUT_TAIL, StdinFrom, StdoutTo, TargetChannel,
};
use htui_core::model::VerifyOutcome;
use htui_core::scrub::Scrubber;

use super::isolate::{not_under_root, relative_to};
use super::util::escape_controls;
use crate::isolate::Clock;
use crate::verify::{
    Verifier, VerifierFuture, VerifyReport, VerifyRequest, deadline_elapsed, killed_by_signal,
    no_primary_tree,
};

/// The script every verify runs: into the tree (printing [`TREE_GONE_MARKER`] on stderr and
/// exiting 125 when it is gone), stderr onto stdout, then the command. `$1` is the tree, `$2` the
/// command, so neither is ever re-quoted.
const SCRIPT: &str = r#"cd -- "$1" 2>/dev/null || { printf '%s\n' 'htui-verify: tree-gone' >&2; exit 125; }; exec 2>&1; eval "$2""#;

/// `$0` of [`SCRIPT`], which a shell names its own errors by.
const ARGV0: &str = "htui-verify";

/// The exit [`SCRIPT`] answers when the tree is gone.
const TREE_GONE_EXIT: i32 = 125;

/// MOD-44 R1 O-L1: the marker [`SCRIPT`] writes to stderr before `exec 2>&1` when `cd` fails, so
/// a command of its own exiting 125 with no output fails instead of passing as a gone tree.
const TREE_GONE_MARKER: &str = "htui-verify: tree-gone";

/// The channel's timeout for a request with no deadline: a channel always takes one.
const NO_DEADLINE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The step's tree is not on the target any more, so the command never ran.
#[must_use]
pub fn tree_gone(cwd: &Path) -> String {
    format!("the tree {} is gone from the target", cwd.display())
}

/// P27's verifier: `verify_command` in the step's tree on the target, through `channel`.
///
/// It ignores [`VerifyRequest::env`](crate::verify::VerifyRequest::env) (MOD-117 D8): a driven
/// run that has component instances is refused before it walks, so a request reaching a target
/// never carries a step env.
pub struct ChannelVerifier {
    channel: Arc<dyn TargetChannel>,
    root: PathBuf,
    scrubber: Arc<dyn Scrubber>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for ChannelVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelVerifier")
            .field("channel", &self.channel.describe())
            .field("root", &self.root)
            .field("scrubber", &self.scrubber)
            .finish_non_exhaustive()
    }
}

impl ChannelVerifier {
    /// `channel` reaches the run's target, whose run root is `root` (a request's `cwd` is under
    /// it); `scrubber` masks each output, as [`ShellVerifier`](crate::verify::ShellVerifier)'s
    /// does, and `clock` stamps each report.
    #[must_use]
    pub fn new(
        channel: Arc<dyn TargetChannel>,
        root: PathBuf,
        scrubber: Arc<dyn Scrubber>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            channel,
            root,
            scrubber,
            clock,
        }
    }

    /// `text` masked, or the refusal sentence that replaces it (`R-SEC-3`), with whether it was
    /// kept.
    fn scrubbed(&self, text: String) -> (String, bool) {
        let bytes = text.len();
        let mut value = serde_json::Value::String(text);
        match self.scrubber.scrub(&mut value) {
            Ok(()) => (
                match value {
                    serde_json::Value::String(text) => text,
                    other => other.to_string(),
                },
                true,
            ),
            Err(refusal) => {
                tracing::warn!(%refusal, "verify output withheld: the scrubber refused it");
                (crate::verify::scrub_refused(bytes), false)
            }
        }
    }

    fn report(
        &self,
        outcome: VerifyOutcome,
        exit_code: Option<i32>,
        output: String,
        started_at: DateTime<Utc>,
        printed: u64,
    ) -> VerifyReport {
        let (output, kept) = self.scrubbed(output);
        VerifyReport {
            outcome,
            exit_code,
            output,
            started_at,
            finished_at: self.clock.now(),
            truncated: kept && printed > OUTPUT_TAIL as u64,
        }
    }

    fn without_running(&self, reason: String) -> VerifyReport {
        let at = self.clock.now();
        self.report(VerifyOutcome::Unavailable, None, reason, at, 0)
    }

    async fn execute(&self, request: VerifyRequest) -> Option<VerifyReport> {
        let command = request.command?;
        let Some(cwd) = request.cwd else {
            return Some(self.without_running(no_primary_tree()));
        };
        if request.remaining == Some(Duration::ZERO) {
            return Some(self.without_running(deadline_elapsed()));
        }
        let Some(rel) = relative_to(&self.root, &cwd) else {
            return Some(self.without_running(not_under_root(&cwd)));
        };
        let spec = ExecSpec {
            verb: "verify",
            argv: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                SCRIPT.to_owned(),
                ARGV0.to_owned(),
                rel,
                command,
            ],
            stdin: StdinFrom::Null,
            stdout: StdoutTo::Tail,
            timeout: request.remaining.unwrap_or(NO_DEADLINE),
        };
        let started_at = self.clock.now();
        tracing::debug!(step = %request.step, "verify command started on the target");
        let report = match self.channel.exec(&spec).await {
            Ok(out) => match out.code {
                Some(0) => self.report(
                    VerifyOutcome::Pass,
                    Some(0),
                    out.stdout,
                    started_at,
                    out.stdout_bytes,
                ),
                Some(TREE_GONE_EXIT)
                    if out.stdout_bytes == 0
                        && out
                            .stderr
                            .lines()
                            .any(|line| line.trim() == TREE_GONE_MARKER) =>
                {
                    self.report(
                        VerifyOutcome::Unavailable,
                        None,
                        tree_gone(&cwd),
                        started_at,
                        0,
                    )
                }
                Some(code) => self.report(
                    VerifyOutcome::Fail,
                    Some(code),
                    out.stdout,
                    started_at,
                    out.stdout_bytes,
                ),
                None => self.report(
                    VerifyOutcome::Unavailable,
                    None,
                    with_output(killed_by_signal(), out.stdout),
                    started_at,
                    out.stdout_bytes,
                ),
            },
            Err(ChannelError::TimedOut { .. }) => self.report(
                VerifyOutcome::Unavailable,
                None,
                deadline_elapsed(),
                started_at,
                0,
            ),
            Err(err) => self.report(
                VerifyOutcome::Unavailable,
                None,
                escape_controls(&err.to_string()),
                started_at,
                0,
            ),
        };
        Some(report)
    }
}

impl Verifier for ChannelVerifier {
    fn run<'a>(&'a self, request: VerifyRequest) -> VerifierFuture<'a, Option<VerifyReport>> {
        Box::pin(self.execute(request))
    }
}

/// An `unavailable` reason with whatever the command printed before it ended.
fn with_output(reason: String, output: String) -> String {
    if output.is_empty() {
        reason
    } else {
        format!("{reason}\n{output}")
    }
}
