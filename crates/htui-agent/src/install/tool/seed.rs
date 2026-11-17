//! The tool seed (plan MOD-179 D3, D6, D13, D14): which developer tools the installer offers, how
//! the box probe recognises each, where its latest version is read, and which sources install it.
//!
//! `tools.json` is compiled in and parsed once. It is the only place a tool, a package, a repo or
//! a bucket is named (`R-AGT-5`): the code here knows **managers**, a closed vocabulary of
//! mechanisms, and builds every argv from a [`ToolSource`] variant's fields. There is no argv
//! template in the data, so a seed cannot inject a flag, and a source kind the code does not know
//! (an `npm` one, say) does not deserialise at all.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use super::BIN_DIR;
use crate::box_probe::spec::Spec;
use crate::install::ArchiveFormat;
use crate::install::plan::cmd_relative;
use crate::launch::ToolProbe;

/// The installable tools, by key (plan MOD-179 D3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSeed {
    /// Tool key → entry. The key names the tool's directory under `<root>/tools/`.
    pub tools: BTreeMap<String, ToolEntry>,
}

/// One installable tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolEntry {
    /// The box probe spec's `tools` key that recognises this tool: the verdict on an install
    /// (`R-AGT-6`, plan D4).
    pub probe: String,
    /// The licence identifier, for the consent text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Where the terms are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license_url: Option<String>,
    /// Where the latest version is read (plan D8).
    pub latest: LatestRead,
    /// In preference order: the first source whose manager is on the box and serves its platform
    /// wins, the archive last.
    pub sources: Vec<ToolSource>,
}

/// Where a tool's latest version is read (plan D8): two closed kinds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LatestRead {
    /// `<github_api_base>/repos/<repo>/releases/latest`; its assets carry the archive URLs.
    GithubRelease {
        /// `owner/name`.
        repo: String,
    },
    /// `<pypi_base>/pypi/<package>/json`.
    Pypi {
        /// The distribution name.
        package: String,
    },
}

/// How a tool is installed (plan D3): a closed vocabulary, one variant per mechanism.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolSource {
    /// A release asset unpacked under `<root>/tools/` (plan D5). Needs a
    /// [`LatestRead::GithubRelease`], whose assets carry the URLs.
    Archive {
        /// Platform key → the asset for it. A platform without one has no archive route.
        assets: BTreeMap<String, ArchiveAsset>,
        /// The release asset that lists `<sha256>  <asset>` lines (plan D9).
        checksums: String,
        /// The pre-flight's disk factor when it exceeds the installer's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disk_factor: Option<u64>,
    },
    /// `brew install --cask <cask>`.
    BrewCask {
        /// The fully qualified cask, `owner/tap/name`.
        cask: String,
    },
    /// `scoop bucket add <bucket> <url>`, then `scoop install <bucket>/<app>`.
    ScoopBucket {
        /// The local bucket name.
        bucket: String,
        /// The bucket's repository.
        url: String,
        /// The app's manifest name in the bucket.
        app: String,
    },
    /// `mise use -g github:<repo>@<version>`.
    MiseGithub {
        /// `owner/name`.
        repo: String,
    },
    /// `mise use -g pipx:<package>@<version>`.
    MisePipx {
        /// The distribution name.
        package: String,
    },
    /// `uv tool install [-p <python>] <package>[<extras>]==<version>`.
    UvTool {
        /// The distribution name.
        package: String,
        /// The interpreter request handed to `-p`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        python: Option<String>,
        /// The extras installed with it (plan D14).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        extras: Vec<String>,
    },
}

/// One platform's release asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveAsset {
    /// The asset's file name in the release.
    pub asset: String,
    /// The executable inside the archive, relative to its root.
    pub cmd: String,
}

wire_enum!(
    /// The package managers a tool can be installed through (plan D3): mechanisms, not vendors.
    Manager {
        /// Homebrew, on Linux and macOS.
        Brew => "brew",
        /// Scoop, on Windows.
        Scoop => "scoop",
        /// mise, everywhere.
        Mise => "mise",
        /// uv, everywhere.
        Uv => "uv",
    }
);

impl Manager {
    /// The box probe spec key that finds this manager on the box (plan D6).
    #[must_use]
    pub const fn probe_key(self) -> &'static str {
        self.as_str()
    }

    /// Whether this manager runs on `platform`, a [`crate::probe::platform_key`] (`<os>-<arch>`).
    #[must_use]
    pub fn serves(self, platform: &str) -> bool {
        let os = platform.split_once('-').map_or(platform, |(os, _)| os);
        match self {
            Self::Brew => matches!(os, "linux" | "darwin"),
            Self::Scoop => os == "windows",
            Self::Mise | Self::Uv => true,
        }
    }
}

wire_enum!(
    /// What a tool plan does (plan D7).
    ToolAction {
        /// The tool is absent.
        Install => "install",
        /// htui installed an older version.
        Update => "update",
    }
);

impl ToolSource {
    /// The manager this source runs; `None` for the archive.
    #[must_use]
    pub fn manager(&self) -> Option<Manager> {
        match self {
            Self::Archive { .. } => None,
            Self::BrewCask { .. } => Some(Manager::Brew),
            Self::ScoopBucket { .. } => Some(Manager::Scoop),
            Self::MiseGithub { .. } | Self::MisePipx { .. } => Some(Manager::Mise),
            Self::UvTool { .. } => Some(Manager::Uv),
        }
    }

    /// The route name a tool manifest records: `archive`, or the manager's name.
    #[must_use]
    pub fn route_name(&self) -> &'static str {
        self.manager().map_or(ARCHIVE_ROUTE, Manager::as_str)
    }
}

/// [`ToolSource::route_name`] of the archive.
pub const ARCHIVE_ROUTE: &str = "archive";

/// The commands a manager source runs for `action`, each a whole argv with `program` first (plan
/// D3, D10). `None` for the archive, which runs no command.
///
/// Pure: the pre-flight shows exactly this, and the run rebuilds it from the seed and compares
/// before anything executes. `version` pins uv and mise; brew and scoop install what their own
/// index serves, so they ignore it. `None` leaves the pin off.
#[must_use]
pub fn steps(
    program: &Path,
    source: &ToolSource,
    action: ToolAction,
    version: Option<&str>,
) -> Option<Vec<Vec<String>>> {
    let program = program.to_string_lossy().into_owned();
    let argv = |rest: &[&str]| -> Vec<String> {
        std::iter::once(program.clone())
            .chain(rest.iter().map(|arg| (*arg).to_owned()))
            .collect()
    };
    let pinned = |name: String, separator: &str| match version {
        Some(version) => format!("{name}{separator}{version}"),
        None => name,
    };
    let steps = match source {
        ToolSource::Archive { .. } => return None,
        ToolSource::UvTool {
            package,
            python,
            extras,
        } => {
            let requirement = if extras.is_empty() {
                package.clone()
            } else {
                format!("{package}[{}]", extras.join(","))
            };
            let mut command = argv(&["tool", "install"]);
            if let Some(python) = python {
                command.extend(["-p".to_owned(), python.clone()]);
            }
            command.push(pinned(requirement, "=="));
            vec![command]
        }
        ToolSource::MiseGithub { repo } => {
            vec![argv(&["use", "-g", &pinned(format!("github:{repo}"), "@")])]
        }
        ToolSource::MisePipx { package } => {
            vec![argv(&[
                "use",
                "-g",
                &pinned(format!("pipx:{package}"), "@"),
            ])]
        }
        ToolSource::BrewCask { cask } => {
            let verb = match action {
                ToolAction::Install => "install",
                ToolAction::Update => "upgrade",
            };
            vec![argv(&[verb, "--cask", cask])]
        }
        ToolSource::ScoopBucket { bucket, url, app } => match action {
            ToolAction::Install => vec![
                argv(&["bucket", "add", bucket, url]),
                argv(&["install", &format!("{bucket}/{app}")]),
            ],
            ToolAction::Update => vec![argv(&["update", app])],
        },
    };
    Some(steps)
}

/// The seed, parsed on first use. `the_tool_seed_parses_and_validates_against_the_probe_seed` pins
/// that it parses and passes [`validate`], so the `expect` is a build-time fact.
static SEED: LazyLock<ToolSeed> = LazyLock::new(|| {
    serde_json::from_str(include_str!("tools.json")).expect("the compiled tool seed parses")
});

/// The compiled tool seed, parsed once.
#[must_use]
pub fn seed() -> &'static ToolSeed {
    &SEED
}

/// The checks the seed must pass against the box probe spec it is probed under.
///
/// # Errors
/// The first fault, as one sentence naming its key.
pub fn validate(seed: &ToolSeed, probe: &Spec) -> Result<(), String> {
    for (key, entry) in &seed.tools {
        check_entry(key, entry, probe)?;
    }
    Ok(())
}

/// One entry: a layout-safe key, a path probe, a latest read and at least one well-formed source.
fn check_entry(key: &str, entry: &ToolEntry, probe: &Spec) -> Result<(), String> {
    let layout_safe = key
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && key != BIN_DIR;
    if !layout_safe {
        return Err(format!(
            "tools: `{key}` is not a tool key (lowercase letters, digits, `-` and `_`, not `{BIN_DIR}`)"
        ));
    }
    let at = format!("tools.{key}");
    let Some(ToolProbe::Path { names, .. }) = probe.tools.get(&entry.probe) else {
        return Err(format!(
            "{at}.probe: `{}` is not a path tool of the box probe spec",
            entry.probe
        ));
    };
    match &entry.latest {
        LatestRead::GithubRelease { repo } => repository(&format!("{at}.latest.repo"), repo)?,
        LatestRead::Pypi { package } => coordinate(&format!("{at}.latest.package"), package)?,
    }
    if entry.sources.is_empty() {
        return Err(format!("{at}.sources: the tool lists no source"));
    }
    for source in &entry.sources {
        check_source(&at, entry, names, source)?;
    }
    Ok(())
}

/// One source's fields. `names` are the file names the entry's probe looks for.
fn check_source(
    at: &str,
    entry: &ToolEntry,
    names: &[String],
    source: &ToolSource,
) -> Result<(), String> {
    let at = format!("{at}.sources.{}", source_kind(source));
    match source {
        ToolSource::Archive {
            assets,
            checksums,
            disk_factor,
        } => {
            if !matches!(entry.latest, LatestRead::GithubRelease { .. }) {
                return Err(format!(
                    "{at}: an archive needs a `github_release` latest read, whose assets carry its URLs"
                ));
            }
            if assets.is_empty() {
                return Err(format!("{at}.assets: no platform has an asset"));
            }
            for (platform, asset) in assets {
                let here = format!("{at}.assets.{platform}");
                coordinate(&here, platform)?;
                bare_file(&format!("{here}.asset"), &asset.asset)?;
                if ArchiveFormat::for_url(&asset.asset).is_none() {
                    return Err(format!(
                        "{here}.asset: `{}` is not a .zip, .tar.gz or .tgz archive",
                        asset.asset
                    ));
                }
                let Ok(cmd) = cmd_relative(&asset.cmd) else {
                    return Err(format!(
                        "{here}.cmd: `{}` is not a relative path inside the archive",
                        asset.cmd
                    ));
                };
                // The link in `<root>/tools/bin` is named after the file, and the box probe
                // looks for the probe's names: any other name installs a tool nothing finds.
                let probed = [cmd.file_name(), cmd.file_stem()]
                    .into_iter()
                    .flatten()
                    .any(|file| names.iter().any(|name| file == name.as_str()));
                if !probed {
                    return Err(format!(
                        "{here}.cmd: `{}` is not named as `{}` looks for it ({})",
                        asset.cmd,
                        entry.probe,
                        names.join(", ")
                    ));
                }
            }
            bare_file(&format!("{at}.checksums"), checksums)?;
            if *disk_factor == Some(0) {
                return Err(format!("{at}.disk_factor: zero"));
            }
        }
        ToolSource::BrewCask { cask } => repository(&format!("{at}.cask"), cask)?,
        ToolSource::ScoopBucket { bucket, url, app } => {
            coordinate(&format!("{at}.bucket"), bucket)?;
            coordinate(&format!("{at}.app"), app)?;
            let well_formed = url.strip_prefix("https://").is_some_and(|rest| {
                !rest.is_empty() && !rest.chars().any(|c| c.is_whitespace() || c.is_control())
            });
            if !well_formed {
                return Err(format!("{at}.url: `{url}` is not an https URL"));
            }
        }
        ToolSource::MiseGithub { repo } => repository(&format!("{at}.repo"), repo)?,
        ToolSource::MisePipx { package } => coordinate(&format!("{at}.package"), package)?,
        ToolSource::UvTool {
            package,
            python,
            extras,
        } => {
            coordinate(&format!("{at}.package"), package)?;
            if let Some(python) = python {
                coordinate(&format!("{at}.python"), python)?;
            }
            for extra in extras {
                let plain = !extra.is_empty()
                    && extra
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
                if !plain {
                    return Err(format!("{at}.extras: `{extra}` is not an extra's name"));
                }
            }
        }
    }
    Ok(())
}

/// The `kind` a source is spelled with in the seed.
fn source_kind(source: &ToolSource) -> &'static str {
    match source {
        ToolSource::Archive { .. } => "archive",
        ToolSource::BrewCask { .. } => "brew_cask",
        ToolSource::ScoopBucket { .. } => "scoop_bucket",
        ToolSource::MiseGithub { .. } => "mise_github",
        ToolSource::MisePipx { .. } => "mise_pipx",
        ToolSource::UvTool { .. } => "uv_tool",
    }
}

/// A name that becomes one argv word or one URL path: non-empty, ASCII letters, digits and
/// `-_./@+:`, no leading `-` (it would read as an option) and no `.`/`..` segment.
fn coordinate(at: &str, value: &str) -> Result<(), String> {
    let plain = !value.is_empty()
        && !value.starts_with('-')
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '@' | '+' | ':')
        })
        && value.split('/').all(|part| part != "." && part != "..");
    if plain {
        Ok(())
    } else {
        Err(format!("{at}: `{value}` is not a plain name"))
    }
}

/// A [`coordinate`] of slash-separated, non-empty parts: `owner/name` or `owner/tap/name`.
fn repository(at: &str, value: &str) -> Result<(), String> {
    coordinate(at, value)?;
    if value.contains('/') && value.split('/').all(|part| !part.is_empty()) {
        Ok(())
    } else {
        Err(format!("{at}: `{value}` is not `owner/name`"))
    }
}

/// A [`coordinate`] with no separator: one file name.
fn bare_file(at: &str, value: &str) -> Result<(), String> {
    coordinate(at, value)?;
    if value.contains(['/', '\\']) {
        Err(format!("{at}: `{value}` is not a bare file name"))
    } else {
        Ok(())
    }
}
