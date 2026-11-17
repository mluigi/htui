//! The archive route (plan MOD-179 D5): a release asset through the shared fetch, verify, unpack and
//! promote steps under `<root>/tools/`, linked from `<root>/tools/bin`.

use tokio_util::sync::CancellationToken;

use super::{ToolJob, ToolOutcome};
use crate::install::{InstallError, InstallProgress, Installer};

/// Runs the plan's archive route.
///
/// # Errors
///
/// [`InstallError`] when the route stopped short of the probe.
pub(crate) async fn install(
    installer: &Installer,
    job: ToolJob<'_>,
    progress: &mut (dyn FnMut(InstallProgress) + Send),
    cancel: &CancellationToken,
) -> Result<ToolOutcome, InstallError> {
    let _ = (installer, job, progress, cancel);
    Err(InstallError::Io {
        what: "tool route".to_owned(),
        message: "not built".to_owned(),
    })
}
