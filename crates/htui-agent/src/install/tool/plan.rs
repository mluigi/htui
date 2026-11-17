//! The tool pre-flight (plan MOD-179 D7–D9): what this box would run or fetch for one tool, and
//! every refusal that can be said before consent.

use chrono::{DateTime, Utc};

use super::{ToolEntry, ToolPlan};
use crate::box_probe::spec::EffectiveSpec;
use crate::install::{Installer, PlanError};
use crate::probe::ProbeEnv;

/// What the pre-flight is asked about.
#[derive(Debug, Clone, Copy)]
pub struct ToolPlanRequest<'a> {
    /// The seed key.
    pub key: &'a str,
    /// Its seed entry.
    pub entry: &'a ToolEntry,
    /// The box's effective probe spec.
    pub spec: &'a EffectiveSpec,
    /// The box as a value.
    pub env: &'a ProbeEnv,
    /// When the pre-flight runs.
    pub now: DateTime<Utc>,
}

/// The pre-flight for one tool.
///
/// # Errors
///
/// [`PlanError`], one variant per thing the user can act on.
pub async fn plan(installer: &Installer, req: ToolPlanRequest<'_>) -> Result<ToolPlan, PlanError> {
    let _ = installer;
    Err(PlanError::LatestUnknown {
        key: req.key.to_owned(),
        message: "the tool pre-flight is not built".to_owned(),
    })
}
