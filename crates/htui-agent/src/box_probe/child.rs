//! The probe inside a container (MOD-44 M1 P13): what `htui child-probe` runs.
//!
//! A container target is probed from inside its image: the box that owns the target starts a
//! probe container with this build's `htui` mounted in it, writes one [`ChildProbeInput`] to the
//! hidden verb's stdin and reads one [`ChildProbeReport`] off its stdout. [`probe_here`] is the
//! verb's whole body: the box probe ([`probe_box`]) under the stored spec overlay, then every
//! enabled agent one at a time ([`probe_agent`]), as this box probes itself.
//!
//! Nothing here writes: no store, keyring, log file or network. The box that asked records the
//! report.

use chrono::{DateTime, Utc};
use htui_core::model::{Agent, AgentBox, AgentId, BoxId, BoxProbe, OsFamily};
use serde::{Deserialize, Serialize};

use crate::probe::{ProbeContext, ProbeEnv, ProbeOutcome, Tier2, probe_agent};

use super::hardware::HardwareSource;
use super::{probe_box, spec};

/// The version of the stdin/stdout documents. A child answers only its own.
pub const CHILD_PROBE_PROTOCOL: u32 = 1;

/// What the box that owns the target sends on the verb's stdin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChildProbeInput {
    /// [`CHILD_PROBE_PROTOCOL`] of the sender.
    pub protocol: u32,
    /// The child box: the target's container box, which every row of the report names.
    pub box_id: BoxId,
    /// The stored `box_probe_spec` overlay, if any.
    pub spec_overlay: Option<serde_json::Value>,
    /// The enabled registry rows.
    pub agents: Vec<Agent>,
    /// The child box's existing `agent_box` rows.
    pub existing: Vec<AgentBox>,
    /// What every row and the box probe are stamped with.
    pub now: DateTime<Utc>,
}

/// What the verb prints: one JSON line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChildProbeReport {
    /// [`CHILD_PROBE_PROTOCOL`].
    pub protocol: u32,
    /// The OS family of the build that ran (`linux` inside a container).
    pub os_family: OsFamily,
    /// [`std::env::consts::ARCH`] of the build that ran.
    pub arch: String,
    /// The version of the `htui` that ran.
    pub htui_version: String,
    /// `Some(sentence)` when the overlay was refused and the seed probed.
    pub spec_error: Option<String>,
    /// The box probe of the container.
    pub probe: BoxProbe,
    /// One outcome per enabled agent, in the input's order.
    pub agents: Vec<ChildAgentOutcome>,
}

/// What [`probe_agent`] decided for one agent: [`ProbeOutcome`] on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "as `ProbeOutcome`: one per agent, serialised once and dropped; boxing the row buys \
              an allocation per agent and nothing else"
)]
pub enum ChildAgentOutcome {
    /// Write this row (`WriteStore::upsert_agent_box`); it names the child box.
    Row(AgentBox),
    /// A hand-written row this probe resolved nothing for (MOD-2 plan D51): write nothing.
    Kept {
        /// The agent whose row is kept.
        agent: AgentId,
        /// Why, for the log of the box that asked.
        reason: String,
    },
}

/// The refusal of an input whose protocol is not this build's.
#[must_use]
pub fn protocol_unknown(got: u32) -> String {
    format!(
        "the child probe speaks protocol {CHILD_PROBE_PROTOCOL}, and the input is protocol {got}"
    )
}

/// The probe of the box this runs on, for `input`'s child box (MOD-44 P13).
///
/// The spec is [`spec::effective`] over the seed and `input.spec_overlay`, exactly as this box
/// computes its own, so a container under the same overlay records the same digest. Then
/// [`probe_box`], then [`probe_agent`] for each **enabled** agent of `input.agents`, one at a time,
/// each with its row among `input.existing` (matched on agent and box), as `probe_agents_on` walks
/// this box's. Every row and the box probe carry `input.box_id` and `input.now`.
///
/// It never writes. `os_family` and `arch` are the build's own: `linux` in a container, and
/// another family on a build for another OS, which the box that asked refuses.
///
/// # Errors
/// [`protocol_unknown`] for an input whose protocol is not [`CHILD_PROBE_PROTOCOL`]; nothing is
/// probed then.
pub async fn probe_here(
    input: &ChildProbeInput,
    env: &ProbeEnv,
    hardware: &dyn HardwareSource,
    tier2: &dyn Tier2,
    htui_version: &str,
) -> Result<ChildProbeReport, String> {
    if input.protocol != CHILD_PROBE_PROTOCOL {
        return Err(protocol_unknown(input.protocol));
    }
    let effective = spec::effective(spec::seed(), input.spec_overlay.as_ref());
    let probe = probe_box(
        input.box_id,
        env,
        hardware,
        &effective,
        htui_version,
        input.now,
    )
    .await;

    let ctx = ProbeContext {
        env: env.clone(),
        now: input.now,
    };
    let mut agents = Vec::with_capacity(input.agents.len());
    for agent in input.agents.iter().filter(|agent| agent.enabled) {
        let existing = input
            .existing
            .iter()
            .find(|row| row.agent_id == agent.id && row.box_id == input.box_id);
        agents.push(
            match probe_agent(agent, input.box_id, existing, &ctx, tier2).await {
                ProbeOutcome::Row(row) => ChildAgentOutcome::Row(row),
                ProbeOutcome::Kept { reason } => ChildAgentOutcome::Kept {
                    agent: agent.id,
                    reason: reason.to_owned(),
                },
            },
        );
    }

    Ok(ChildProbeReport {
        protocol: CHILD_PROBE_PROTOCOL,
        os_family: this_os_family(),
        arch: std::env::consts::ARCH.to_owned(),
        htui_version: htui_version.to_owned(),
        spec_error: effective.error,
        probe,
        agents,
    })
}

/// The tool every run's prepare needs on a target (MOD-44 plan P13 step 7).
const GIT: &str = "git";

/// `place` lacks `git`, which every run's prepare needs. `place` is how a sentence names where
/// the probe ran: `image <reference>` for a docker target, the destination for an ssh one.
#[must_use]
pub fn lacks_git(place: &str) -> String {
    format!("{place} has no git on its PATH: a run prepares its clone with git")
}

/// Refuses a report of another protocol, another OS, another box than `child`, or one whose
/// tools lack `git` (MOD-44 plan P13 step 7, MOD-131 plan P8 step 7), the one check both target
/// kinds share.
///
/// Each kind keeps its own words: `place` names where the probe ran (`image <reference>` for
/// docker, the destination for ssh), `not_linux` is the kind's "Linux only" sentence, and
/// `unreadable` words a report that cannot be taken, given why.
pub(crate) fn check_report(
    report: &ChildProbeReport,
    child: BoxId,
    place: &str,
    not_linux: &str,
    unreadable: &(dyn Fn(&str) -> String + Sync),
) -> Result<(), String> {
    if report.protocol != CHILD_PROBE_PROTOCOL {
        return Err(unreadable(&format!(
            "it speaks protocol {}, and this build protocol {CHILD_PROBE_PROTOCOL}",
            report.protocol
        )));
    }
    if report.os_family != OsFamily::Linux {
        return Err(format!(
            "{not_linux} (the probe in {place} reports {})",
            report.os_family
        ));
    }
    if report.probe.box_id != child {
        return Err(unreadable(&format!(
            "it reports box {}, and the target's box is {child}",
            report.probe.box_id
        )));
    }
    if !report.probe.tools.iter().any(|tool| tool.name == GIT) {
        return Err(lacks_git(place));
    }
    Ok(())
}

/// The build target's family: Windows, macOS, or Linux for every other Unix.
const fn this_os_family() -> OsFamily {
    if cfg!(target_os = "windows") {
        OsFamily::Windows
    } else if cfg!(target_os = "macos") {
        OsFamily::Macos
    } else {
        OsFamily::Linux
    }
}
