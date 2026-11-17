//! The latest-version read (plan MOD-179 D8): a GitHub release or a PyPI project, on the
//! installer's configurable bases.

use std::collections::BTreeMap;

use super::LatestRead;
use crate::install::Installer;

/// What one latest read found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latest {
    /// The version, without a leading `v`.
    pub version: String,
    /// Release asset name → download URL; empty for PyPI.
    pub assets: BTreeMap<String, String>,
    /// `(file name, sha256)` of the one `py3-none-any` wheel, when there is exactly one.
    pub wheel_digest: Option<(String, String)>,
}

/// Reads the latest version `read` names.
///
/// # Errors
///
/// What the transport or the document said, as one sentence.
pub async fn read(installer: &Installer, read: &LatestRead) -> Result<Latest, String> {
    let _ = (installer, read);
    Err("the latest-version read is not built".to_owned())
}
