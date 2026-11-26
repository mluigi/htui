//! `htui target-install` (plan MOD-131 M4 P55): an agent install on an ssh or ssh_docker target.
//!
//! The box that installs runs this hidden verb on the target, through the target's channel (over
//! ssh, or in an install container there). It reads one [`TargetInstallInput`] from all of stdin,
//! runs [`serve_here`] on the machine it finds itself on (`ProbeEnv::host(cwd)`,
//! `SpawnTier2::default`, `InstallConfig::default`), and prints one [`TargetInstallReport`] as one
//! JSON line. Stdout is the protocol, so [`run`] is dispatched before any subscriber is installed;
//! it writes no log file and touches no keyring, store or network: the archive was downloaded and
//! verified by the box that asked, and uploaded beside the install root before this runs.
//!
//! [`TargetInstallInput`]: htui_agent::install::target::TargetInstallInput
//! [`TargetInstallReport`]: htui_agent::install::target::TargetInstallReport

use std::io::Write as _;

use htui_agent::install::InstallConfig;
use htui_agent::install::target::{TargetInstallInput, serve_here};
use htui_agent::probe::{ProbeEnv, SpawnTier2};
use tokio::io::AsyncReadExt as _;

/// How `htui target-install` ends when it prints no report; `main` maps it to the exit code and
/// prints the sentence on stderr. Neither arm reaches Sentry: the verb runs on a target for the
/// box that asked, and that box reports what it makes of the failure.
#[derive(Debug)]
pub enum TargetInstallExit {
    /// Exit 2: stdin is not a [`TargetInstallInput`], or its protocol is not this build's.
    /// Nothing was read or written.
    Refused(String),
    /// Exit 1: stdin could not be read, the working directory is unknown, or stdout failed.
    Failed(String),
}

impl TargetInstallExit {
    /// 2 refused, 1 failed.
    #[must_use]
    pub const fn code(&self) -> u8 {
        match self {
            Self::Refused(_) => 2,
            Self::Failed(_) => 1,
        }
    }
}

impl core::fmt::Display for TargetInstallExit {
    /// The sentence, and nothing else.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Refused(sentence) | Self::Failed(sentence) => f.write_str(sentence),
        }
    }
}

impl std::error::Error for TargetInstallExit {}

/// The refusal of a stdin that is not a target install input.
#[must_use]
pub fn input_unreadable(why: &serde_json::Error) -> String {
    format!("the target install input is not readable: {why}")
}

/// The whole verb: stdin, [`serve_here`], one line on stdout.
///
/// # Errors
/// [`TargetInstallExit::Refused`] for an input that does not parse or speaks another protocol;
/// [`TargetInstallExit::Failed`] when stdin, the working directory or stdout fails. A request
/// that could not be carried out is not an error: it is the report's `failed` answer.
pub async fn run() -> Result<(), TargetInstallExit> {
    let mut text = Vec::new();
    tokio::io::stdin()
        .read_to_end(&mut text)
        .await
        .map_err(|error| TargetInstallExit::Failed(format!("cannot read stdin: {error}")))?;
    let input: TargetInstallInput = serde_json::from_slice(&text)
        .map_err(|error| TargetInstallExit::Refused(input_unreadable(&error)))?;
    let cwd = std::env::current_dir().map_err(|error| {
        TargetInstallExit::Failed(format!("cannot read the working directory: {error}"))
    })?;

    let report = serve_here(
        &input,
        &ProbeEnv::host(cwd),
        &SpawnTier2::default(),
        InstallConfig::default(),
    )
    .await
    .map_err(TargetInstallExit::Refused)?;

    let line = serde_json::to_string(&report)
        .map_err(|error| TargetInstallExit::Failed(format!("cannot write the report: {error}")))?;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}")
        .and_then(|()| stdout.flush())
        .map_err(|error| TargetInstallExit::Failed(format!("cannot write stdout: {error}")))
}
