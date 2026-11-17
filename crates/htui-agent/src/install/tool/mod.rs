//! Plan MOD-179: developer tools installed the way the box already installs things.
//!
//! The second install target beside the agents, with its own types rather than a trait over
//! both (plan D1): [`ToolPlan`], [`ToolJob`] and [`ToolOutcome`] sit beside `InstallPlan`,
//! `InstallJob` and `InstallOutcome`, which stay as they are. A tool comes from one of two kinds
//! of route (plan D2):
//!
//! - a **manager** the box already has ([`Manager`]): the argv is built in code from the seed's
//!   [`ToolSource`] ([`steps`]), shown verbatim before consent and rebuilt and compared at run
//!   time, and the manager changes its own state outside htui's root;
//! - a release **archive** under `<root>/tools/`, through the agent pipeline's fetch, verify,
//!   unpack and promote steps, linked from `<root>/tools/bin` (plan D5).
//!
//! Either way the verdict is the box probe's (`R-AGT-6`, plan D4): `reprobe` runs the whole
//! box probe under the box's effective spec, and the outcome carries the [`BoxProbe`] for the
//! caller to record. The installer never sets a status.
//!
//! Every tool name lives in `tools.json` ([`seed()`]), never in this code (`R-AGT-5`).

pub mod archive;
pub mod latest;
pub mod manager;
pub mod plan;
pub mod seed;

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use htui_core::model::{BoxId, BoxProbe, ProbedTool};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::manifest::{consent_covers, load_json, store_json};
use super::{
    ArchiveFormat, Consent, InstallError, InstallProgress, InstallRecord, Installer, Layout,
};
use crate::box_probe::hardware::HardwareSource;
use crate::box_probe::probe_box;
use crate::box_probe::spec::EffectiveSpec;
use crate::probe::ProbeEnv;

pub use plan::{ToolPlanRequest, older, plan};
pub use seed::{
    ARCHIVE_ROUTE, ArchiveAsset, LatestRead, Manager, ToolAction, ToolEntry, ToolSeed, ToolSource,
    seed, steps, validate,
};

/// The directory under the install root that holds every archive-installed tool (plan D5):
/// `<root>/tools/<key>/<version>/`, with the same `.staging/` and retention as the agents.
pub const TOOLS_DIR: &str = "tools";

/// The directory under [`TOOLS_DIR`] whose links the box probe finds (plan D5). No tool key may
/// be this name ([`validate`]).
pub const BIN_DIR: &str = "bin";

/// The layout archive-installed tools live in: `Layout::new(<root>/tools)`.
#[must_use]
pub fn layout(root: &Path) -> Layout {
    Layout::new(root.join(TOOLS_DIR))
}

/// `<root>/tools/bin`: what the box probe appends to `PATH` (plan D5).
#[must_use]
pub fn bin_dir(root: &Path) -> PathBuf {
    root.join(TOOLS_DIR).join(BIN_DIR)
}

/// `<root>/tools/<key>/manifest.json`, for either kind of route.
#[must_use]
pub fn manifest_path(root: &Path, key: &str) -> PathBuf {
    layout(root).manifest(key)
}

/// The pre-flight's product and the consent evidence (plan D10, hazard H-16).
///
/// What `y` says yes to is what the run executes: it travels back through the confirm request,
/// so it is serialisable, and the run re-checks it against the seed and the box before anything
/// runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPlan {
    /// The seed key.
    pub key: String,
    /// The box probe key whose answer is the verdict.
    pub probe: String,
    /// Install or update (plan D7).
    pub action: ToolAction,
    /// The version the box probe found, when the tool is present.
    pub installed: Option<String>,
    /// The latest version the read found.
    pub latest: String,
    /// [`crate::probe::platform_key`] at plan time.
    pub platform: String,
    /// How it will be installed.
    pub route: ToolRoute,
    /// The licence identifier.
    pub license: Option<String>,
    /// Where the terms are.
    pub license_url: Option<String>,
    /// The tool manifest's recorded consent when it covers these terms; `None` means `y`
    /// accepts them.
    pub consent: Option<Consent>,
    /// When this pre-flight ran.
    pub planned_at: DateTime<Utc>,
}

/// The route a [`ToolPlan`] takes (plan D2).
#[expect(
    clippy::large_enum_variant,
    reason = "one plan per pre-flight, held by value in a frame; the archive variant's fields are \
              the consent evidence and boxing them would only add an indirection to the wire type"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolRoute {
    /// A release asset through the shared archive pipeline (plan D5).
    Archive {
        /// The release version.
        version: String,
        /// The asset URL, as the release lists it.
        url: String,
        /// What kind of archive that is.
        format: ArchiveFormat,
        /// From the `HEAD`'s `content-length` header, when it carried one.
        content_length: Option<u64>,
        /// Lowercase hex from the release's checksums file (plan D9).
        sha256: Option<String>,
        /// Where that digest was read.
        checksums_url: String,
        /// The executable inside the archive.
        cmd: String,
        /// The install root.
        root: PathBuf,
        /// `<root>/tools/<key>/<version>/`.
        install_dir: PathBuf,
        /// `<root>/tools/bin/`.
        bin_dir: PathBuf,
        /// Version directories under `<root>/tools/<key>/` at plan time.
        existing_versions: Vec<String>,
        /// Free bytes under the root, when known.
        available_bytes: Option<u64>,
        /// The disk factor times the archive size, when the size is known.
        need_bytes: Option<u64>,
        /// The tool manifest's record of this same version, when it was installed before.
        recorded: Option<InstallRecord>,
    },
    /// A package manager's commands (plan D3).
    Manager {
        /// Which manager.
        manager: Manager,
        /// The manager's executable, as the box probe resolved it at plan time.
        program: PathBuf,
        /// Every argv, [`steps`] verbatim.
        steps: Vec<Vec<String>>,
        /// The version pinned in the argv, when the manager takes one.
        version: Option<String>,
        /// `(file name, sha256)` of the one wheel the index publishes, when there is exactly one
        /// (plan D9).
        index_digest: Option<(String, String)>,
    },
}

/// The inputs of [`install`]: the plan `y` accepted and the box it runs on.
pub struct ToolJob<'a> {
    /// What `y` accepted. Re-checked at run time, never trusted (hazard H-16).
    pub plan: &'a ToolPlan,
    /// The seed entry the plan was built from, as the run reads the seed now.
    pub entry: &'a ToolEntry,
    /// This box.
    pub box_id: BoxId,
    /// The box as a value: the managers run in it and the re-probe reads it.
    pub env: &'a ProbeEnv,
    /// The box's effective probe spec (plan D4).
    pub spec: &'a EffectiveSpec,
    /// The hardware seam of the re-probe.
    pub hardware: &'a dyn HardwareSource,
    /// What the re-probe records as `box.htui_version`.
    pub htui_version: &'a str,
    /// The instant every timestamp is stamped with.
    pub now: DateTime<Utc>,
}

/// Hand-written, as `InstallJob`'s is: `env` prints through [`ProbeEnv`]'s own `Debug`, which
/// counts the variables rather than listing them (`R-SEC-2`), and the spec is named by digest.
impl core::fmt::Debug for ToolJob<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ToolJob")
            .field("plan", &self.plan)
            .field("box_id", &self.box_id)
            .field("env", &self.env)
            .field("spec", &self.spec.digest)
            .field("hardware", &self.hardware)
            .field("htui_version", &self.htui_version)
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

/// What a tool install ended with, once the box probe has spoken (`R-AGT-6`, plan D4).
///
/// Both arms carry the whole [`BoxProbe`]: the caller records it with `record_box_probe`, which
/// replaces the box's tool set, so a probe of one tool would leave the set stale.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "a dropped outcome is a box probe nobody recorded"]
pub enum ToolOutcome {
    /// The box probe finds the tool.
    Installed {
        /// The seed key.
        key: String,
        /// What was done.
        action: ToolAction,
        /// The version the box probe reports.
        version: String,
        /// The probe's row for the tool.
        tool: ProbedTool,
        /// The whole re-probe, for the caller to record.
        probe: BoxProbe,
        /// The archive route's download record; `None` on a manager route.
        record: Option<InstallRecord>,
        /// Version directories retention removed, in name order.
        removed_versions: Vec<String>,
        /// The path the box probe resolved when it is not htui's link: a copy earlier on `PATH`
        /// wins, and this says so (plan D5).
        shadowed_by: Option<String>,
    },
    /// The route ran and the box probe does not find the tool.
    Failed {
        /// The seed key.
        key: String,
        /// What was attempted.
        action: ToolAction,
        /// One sentence for the pane.
        reason: String,
        /// The whole re-probe, for the caller to record.
        probe: BoxProbe,
        /// The version the box was left with after a rollback, when there was one.
        restored: Option<String>,
        /// The archive route's download record; `None` on a manager route.
        record: Option<InstallRecord>,
    },
}

/// `<root>/tools/<key>/manifest.json`: what this box accepted and installed for one tool.
///
/// The update route is read from here (plan D7): htui updates only what it installed, and the
/// method it was installed with is only knowable from its own record.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolManifest {
    /// The terms this box accepted, when it did.
    pub consent: Option<Consent>,
    /// The last install htui made, when it made one.
    pub installed: Option<ToolInstallRecord>,
}

/// One install htui made of a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInstallRecord {
    /// [`ARCHIVE_ROUTE`] or the manager's name ([`ToolSource::route_name`]).
    pub route: String,
    /// The version htui installed: on the archive route the release's, whatever a copy earlier
    /// on `PATH` reports; on a manager route the one the box probe reported after it (the
    /// manager, not the plan, chooses what it installs), the plan's latest when it reported none.
    pub version: String,
    /// The archive route's download record.
    pub record: Option<InstallRecord>,
    /// When it was installed.
    pub installed_at: DateTime<Utc>,
}

impl ToolManifest {
    /// The manifest at `path`; [`Default`] when it is absent or does not parse.
    pub async fn load(path: &Path) -> Self {
        load_json(path).await
    }

    /// Writes the manifest through a temporary and a rename.
    ///
    /// # Errors
    ///
    /// [`InstallError::Io`] when the directory, the temporary or the rename fails.
    pub async fn store(&self, path: &Path) -> Result<(), InstallError> {
        store_json(self, path).await
    }

    /// Whether the recorded consent covers these terms: the licence and its URL both match.
    #[must_use]
    pub fn consent_covers(&self, license: Option<&str>, license_url: Option<&str>) -> bool {
        consent_covers(self.consent.as_ref(), license, license_url)
    }
}

/// The whole box probe under the job's spec, and the tool's row in it when the probe found it
/// (plan D4).
///
/// Both routes share this one definition of "found": the row named by the seed entry's probe key,
/// never the plan's (the plan is data, hazard H-16; [`recheck_probe`] refuses one that differs).
pub(crate) async fn reprobe(job: &ToolJob<'_>) -> (BoxProbe, Option<ProbedTool>) {
    let probe = probe_box(
        job.box_id,
        job.env,
        job.hardware,
        job.spec,
        job.htui_version,
        job.now,
    )
    .await;
    let tool = probe
        .tools
        .iter()
        .find(|tool| tool.name == job.entry.probe)
        .cloned();
    (probe, tool)
}

/// Plan D10 for both routes: the probe key `y` saw is the one the seed entry names now.
pub(crate) fn recheck_probe(job: &ToolJob<'_>) -> Result<(), InstallError> {
    if job.plan.probe == job.entry.probe {
        Ok(())
    } else {
        Err(InstallError::PlanChanged {
            what: format!(
                "the plan judges `{}` by the probe `{}` and the seed by `{}`",
                job.plan.key, job.plan.probe, job.entry.probe
            ),
        })
    }
}

/// Executes the plan `y` accepted, on the route it names.
///
/// # Errors
///
/// [`InstallError`] when the route stopped short of the probe: cancelled, a command or the
/// transport failed, or the plan no longer matches the seed or the box. Everything the probe got
/// to say, including "not found", is `Ok`.
pub async fn install(
    installer: &Installer,
    job: ToolJob<'_>,
    progress: &mut (dyn FnMut(InstallProgress) + Send),
    cancel: &CancellationToken,
) -> Result<ToolOutcome, InstallError> {
    match job.plan.route {
        ToolRoute::Archive { .. } => archive::install(installer, job, progress, cancel).await,
        ToolRoute::Manager { .. } => manager::install(installer, job, progress, cancel).await,
    }
}
