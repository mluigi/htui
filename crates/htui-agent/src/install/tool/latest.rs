//! The latest-version read (plan MOD-179 D8): a GitHub release or a PyPI project, on the
//! installer's configurable bases.
//!
//! One `GET` of a small document on the short client, nothing else: the archive URL and the
//! checksums file come from the release's own asset list, so the seed names assets rather than
//! URLs, and a PyPI project's wheel digest comes from the same page as its version. Caching the
//! answer is not this module's (M2).

use std::collections::BTreeMap;

use serde::Deserialize;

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

/// GitHub's media type for its REST API.
const GITHUB_ACCEPT: &str = "application/vnd.github+json";

/// What a PyPI JSON page is served as.
const PYPI_ACCEPT: &str = "application/json";

/// The file-name tail of a wheel that installs on any Python 3 interpreter and platform.
const UNIVERSAL_WHEEL: &str = "-py3-none-any.whl";

/// Reads the latest version `read` names.
///
/// - [`LatestRead::GithubRelease`]: `<github_api_base>/repos/<repo>/releases/latest`; the version
///   is `tag_name` with one leading `v` stripped, and every asset is listed by name.
/// - [`LatestRead::Pypi`]: `<pypi_base>/pypi/<package>/json`; the version is `info.version`, and
///   the wheel digest is the `sha256` of the one `py3-none-any` `bdist_wheel` among `urls`, when
///   there is exactly one (plan D9).
///
/// The version is refused unless it is a plain version word: it becomes a directory name under
/// the install root and a word of a manager's argv, so a release cannot smuggle a path or a flag
/// into either.
///
/// # Errors
///
/// What the transport or the document said, as one sentence.
pub async fn read(installer: &Installer, read: &LatestRead) -> Result<Latest, String> {
    let config = installer.config();
    match read {
        LatestRead::GithubRelease { repo } => {
            let url = format!(
                "{}/repos/{repo}/releases/latest",
                config.github_api_base.trim_end_matches('/')
            );
            let body = installer
                .http()
                .get_small(&url, Some(GITHUB_ACCEPT))
                .await
                .map_err(|error| error.message)?;
            github_release(&url, &body)
        }
        LatestRead::Pypi { package } => {
            let url = format!(
                "{}/pypi/{package}/json",
                config.pypi_base.trim_end_matches('/')
            );
            let body = installer
                .http()
                .get_small(&url, Some(PYPI_ACCEPT))
                .await
                .map_err(|error| error.message)?;
            pypi_project(&url, &body)
        }
    }
}

/// The fields of a GitHub release this read uses.
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

/// One release asset.
#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

/// The fields of a PyPI project page this read uses.
#[derive(Deserialize)]
struct Project {
    info: ProjectInfo,
    /// The files of the latest release.
    #[serde(default)]
    urls: Vec<ProjectFile>,
}

/// `info`.
#[derive(Deserialize)]
struct ProjectInfo {
    version: String,
}

/// One file of the release.
#[derive(Deserialize)]
struct ProjectFile {
    filename: String,
    packagetype: String,
    #[serde(default)]
    digests: BTreeMap<String, String>,
}

/// A release document, read.
fn github_release(url: &str, body: &[u8]) -> Result<Latest, String> {
    let release: Release = serde_json::from_slice(body)
        .map_err(|error| format!("{url} is not a release document: {error}"))?;
    let version = plain_version(
        url,
        release
            .tag_name
            .strip_prefix('v')
            .unwrap_or(&release.tag_name),
    )?;
    let assets = release
        .assets
        .into_iter()
        .map(|asset| (asset.name, asset.browser_download_url))
        .collect();
    Ok(Latest {
        version,
        assets,
        wheel_digest: None,
    })
}

/// A project page, read.
fn pypi_project(url: &str, body: &[u8]) -> Result<Latest, String> {
    let project: Project = serde_json::from_slice(body)
        .map_err(|error| format!("{url} is not a package index page: {error}"))?;
    let version = plain_version(url, &project.info.version)?;
    let mut universal = project.urls.into_iter().filter(|file| {
        file.packagetype == "bdist_wheel" && file.filename.ends_with(UNIVERSAL_WHEEL)
    });
    let wheel_digest = match (universal.next(), universal.next()) {
        (Some(only), None) => only
            .digests
            .get("sha256")
            .filter(|digest| is_sha256(digest))
            .map(|digest| (only.filename.clone(), digest.to_ascii_lowercase())),
        _ => None,
    };
    Ok(Latest {
        version,
        assets: BTreeMap::new(),
        wheel_digest,
    })
}

/// `version` when it is one plain word: ASCII letters, digits and `.+-_`, starting with a letter
/// or a digit. `url` names where it was read, for the refusal.
///
/// The run applies it again to the plan it was handed (plan D10): the plan is data.
pub(crate) fn plain_version(url: &str, version: &str) -> Result<String, String> {
    let plain = version
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '_'));
    if plain {
        Ok(version.to_owned())
    } else {
        Err(format!(
            "{url} names the version `{version}`, which is not a version"
        ))
    }
}

/// Sixty-four hex digits.
pub(crate) fn is_sha256(digest: &str) -> bool {
    digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit())
}
