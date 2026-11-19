//! `htui child-probe` (MOD-44 M1 P13): the probe inside a container target's image.
//!
//! The box that owns the target mounts this build's `htui` into a probe container and runs this
//! hidden verb there. It reads one [`ChildProbeInput`] from all of stdin, runs
//! [`probe_here`] on the machine it finds itself on (`SystemHardware::host`,
//! `ProbeEnv::host(cwd)`, `SpawnTier2::default`), and prints one [`ChildProbeReport`] as one JSON
//! line. Stdout is the protocol, so [`run`] is dispatched before any subscriber is installed; it
//! writes no log file and touches no keyring, store, cache or network.
//!
//! [`ChildProbeInput`]: htui_agent::box_probe::child::ChildProbeInput
//! [`ChildProbeReport`]: htui_agent::box_probe::child::ChildProbeReport

use std::io::Write as _;

use htui_agent::box_probe::child::{ChildProbeInput, probe_here};
use htui_agent::box_probe::hardware::SystemHardware;
use htui_agent::probe::{ProbeEnv, SpawnTier2};
use tokio::io::AsyncReadExt as _;

/// How `htui child-probe` ends when it prints no report; `main` maps it to the exit code and
/// prints the sentence on stderr. Neither arm reaches Sentry: the verb runs inside a container
/// for the box that asked, and that box reports what it makes of the failure.
#[derive(Debug)]
pub enum ChildProbeExit {
    /// Exit 2: stdin is not a [`ChildProbeInput`], or its protocol is not this build's. Nothing
    /// was probed.
    Refused(String),
    /// Exit 1: stdin could not be read, the working directory is unknown, or stdout failed.
    Failed(String),
}

impl ChildProbeExit {
    /// 2 refused, 1 failed.
    #[must_use]
    pub const fn code(&self) -> u8 {
        match self {
            Self::Refused(_) => 2,
            Self::Failed(_) => 1,
        }
    }
}

impl core::fmt::Display for ChildProbeExit {
    /// The sentence, and nothing else.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Refused(sentence) | Self::Failed(sentence) => f.write_str(sentence),
        }
    }
}

impl std::error::Error for ChildProbeExit {}

/// The refusal of a stdin that is not a child probe input.
#[must_use]
pub fn input_unreadable(why: &serde_json::Error) -> String {
    format!("the child probe input is not readable: {why}")
}

/// The whole verb: stdin, the probe, one line on stdout.
///
/// # Errors
/// [`ChildProbeExit::Refused`] for an input that does not parse or speaks another protocol;
/// [`ChildProbeExit::Failed`] when stdin, the working directory or stdout fails.
pub async fn run() -> Result<(), ChildProbeExit> {
    let mut text = Vec::new();
    tokio::io::stdin()
        .read_to_end(&mut text)
        .await
        .map_err(|error| ChildProbeExit::Failed(format!("cannot read stdin: {error}")))?;
    let input: ChildProbeInput = serde_json::from_slice(&text)
        .map_err(|error| ChildProbeExit::Refused(input_unreadable(&error)))?;
    let cwd = std::env::current_dir().map_err(|error| {
        ChildProbeExit::Failed(format!("cannot read the working directory: {error}"))
    })?;

    let report = probe_here(
        &input,
        &ProbeEnv::host(cwd),
        &SystemHardware::host(),
        &SpawnTier2::default(),
        htui_store::HTUI_VERSION,
    )
    .await
    .map_err(ChildProbeExit::Refused)?;

    let line = serde_json::to_string(&report)
        .map_err(|error| ChildProbeExit::Failed(format!("cannot write the report: {error}")))?;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}")
        .and_then(|()| stdout.flush())
        .map_err(|error| ChildProbeExit::Failed(format!("cannot write stdout: {error}")))
}
