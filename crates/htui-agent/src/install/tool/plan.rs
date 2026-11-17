//! The tool pre-flight (plan MOD-179 D7–D9): what this box would run or fetch for one tool, and
//! every refusal that can be said before consent.
//!
//! The order is the order of cost, as the agent pre-flight's is: the spec and the box are asked
//! before the network, the latest read is the one network call every route makes, and an archive
//! route adds exactly one `GET` of the release's checksums file and one `HEAD` of the asset. No
//! asset byte is requested before consent (`R-AGT-10`).

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use tracing::warn;

use super::latest::{self, Latest, is_sha256};
use super::{
    ARCHIVE_ROUTE, ArchiveAsset, Manager, ToolAction, ToolEntry, ToolInstallRecord, ToolManifest,
    ToolPlan, ToolRoute, ToolSource, bin_dir, layout, manifest_path, steps,
};
use crate::box_probe::append_to_path;
use crate::box_probe::spec::EffectiveSpec;
use crate::install::plan::{available_space, cmd_relative, human_bytes};
use crate::install::{ArchiveFormat, Installer, PlanError};
use crate::launch::ToolProbe;
use crate::probe::{INSTALL_ROOT_VAR, ProbeEnv, install_root, resolve_tool, version_key};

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

/// The pre-flight for one tool, cheapest refusal first.
///
/// 1. The spec: the entry's probe key must be a path tool of the box's effective spec
///    ([`PlanError::NoProbe`]), and there must be an install root ([`PlanError::NoRoot`]).
/// 2. The box: the tool, resolved as the box probe resolves it (versions on, `<root>/tools/bin`
///    appended to `PATH`, plan D5), and every manager the entry lists for this platform, resolved
///    by its spec probe with versions off (plan D6).
/// 3. The tool manifest: the recorded install and the accepted terms.
/// 4. The latest read ([`PlanError::LatestUnknown`], plan D8).
/// 5. The action (plan D7): absent is an install; present at the latest is
///    [`PlanError::Current`]; present, older and recorded is an update through the **recorded**
///    route; present and unrecorded is [`PlanError::NotOurs`]. A tool the probe found somewhere
///    other than htui's own link in `<root>/tools/bin` (a copy earlier on `PATH` shadows it) is
///    judged by the archive version htui recorded, so a user's older copy does not make htui
///    offer an update of its current one forever.
/// 6. The route: an install takes the first source whose manager is on the box, else an archive
///    with an asset for this platform, else [`PlanError::NoRoute`] naming the managers that would
///    serve.
/// 7. An archive route: the asset's URL in the release ([`PlanError::NoAsset`]), a version
///    directory that outranks the latest ([`PlanError::Outranked`]), the checksums file
///    ([`PlanError::ChecksumsUnread`]) and its digest for the asset ([`PlanError::NoDigest`],
///    plan D9), the `HEAD`, and the disk at
///    `max(headroom_factor, disk_factor)` ([`PlanError::Disk`]). A manager route: [`steps`] with
///    the resolved program.
///
/// # Errors
///
/// [`PlanError`], one variant per thing the user can act on.
pub async fn plan(installer: &Installer, req: ToolPlanRequest<'_>) -> Result<ToolPlan, PlanError> {
    let ToolPlanRequest {
        key,
        entry,
        spec,
        env,
        now,
    } = req;

    // 1. The spec.
    let probe = match spec.spec.tools.get(&entry.probe) {
        Some(probe @ ToolProbe::Path { .. }) => probe,
        _ => {
            return Err(PlanError::NoProbe {
                key: key.to_owned(),
                probe: entry.probe.clone(),
            });
        }
    };
    let root = install_root(env).ok_or(PlanError::NoRoot {
        var: INSTALL_ROOT_VAR,
    })?;

    // 2. The box.
    let installed = resolve_installed(probe, &with_tools_bin(env, &root)).await;
    let managers = resolve_managers(entry, spec, env).await;

    // 3. The manifest.
    let manifest = ToolManifest::load(&manifest_path(&root, key)).await;
    let consent = manifest
        .consent_covers(entry.license.as_deref(), entry.license_url.as_deref())
        .then(|| manifest.consent.clone())
        .flatten();

    // 4. The latest read.
    let latest = latest::read(installer, &entry.latest)
        .await
        .map_err(|message| PlanError::LatestUnknown {
            key: key.to_owned(),
            message,
        })?;

    // 5. The action.
    let shadowed = match (&installed, htui_link(entry, &env.platform, &root)) {
        (Some(found), Some(link)) => {
            // `metadata` follows the link: a dangling one (htui's tree is gone) is no install
            // of htui's, so the repair update stays on offer.
            found.path != link && tokio::fs::metadata(&link).await.is_ok()
        }
        _ => false,
    };
    let action = decide(
        key,
        installed.as_ref(),
        manifest.installed.as_ref(),
        shadowed,
        &latest.version,
    )?;

    // 6. The route.
    let chosen = match action {
        ToolAction::Install => install_source(key, entry, &managers, &env.platform)?,
        ToolAction::Update => {
            let recorded = manifest.installed.as_ref().map_or("", |r| r.route.as_str());
            recorded_source(key, entry, &managers, &env.platform, recorded)?
        }
    };

    // 7. The route's own facts.
    let route = match chosen {
        Chosen::Manager {
            manager,
            program,
            source,
        } => manager_route(manager, program, source, action, &latest),
        Chosen::Archive {
            asset,
            checksums,
            disk_factor,
        } => {
            let facts = ArchiveFacts {
                key,
                asset,
                checksums,
                disk_factor,
                platform: &env.platform,
                root: &root,
                recorded: manifest.installed.as_ref(),
            };
            archive_route(installer, facts, &latest).await?
        }
    };

    Ok(ToolPlan {
        key: key.to_owned(),
        probe: entry.probe.clone(),
        action,
        installed: installed.and_then(|found| found.version),
        latest: latest.version,
        platform: env.platform.clone(),
        route,
        license: entry.license.clone(),
        license_url: entry.license_url.clone(),
        consent,
        planned_at: now,
    })
}

/// The tool as the box probe found it.
#[derive(Debug, Clone)]
struct Installed {
    /// The resolved file.
    path: PathBuf,
    /// The captured version; `None` for a presence-only probe.
    version: Option<String>,
}

/// `env` with `<root>/tools/bin` appended to `PATH`, as the box probe sees the box (plan D5):
/// appended, so a copy the user installed earlier on `PATH` still wins.
fn with_tools_bin(env: &ProbeEnv, root: &Path) -> ProbeEnv {
    let mut env = env.clone();
    append_to_path(&mut env, bin_dir(root));
    env
}

/// The tool, resolved with versions on exactly as the box probe counts it: a versioned path probe
/// tries its names one at a time and keeps the first whose version was captured; a presence-only
/// probe keeps the first file found.
async fn resolve_installed(probe: &ToolProbe, env: &ProbeEnv) -> Option<Installed> {
    let env = ProbeEnv {
        versions: true,
        ..env.clone()
    };
    let ToolProbe::Path {
        names,
        version: Some(version),
    } = probe
    else {
        return resolved(resolve_tool(probe, &env).await, false);
    };
    for name in names {
        let one = ToolProbe::Path {
            names: vec![name.clone()],
            version: Some(version.clone()),
        };
        if let Some(found) = resolved(resolve_tool(&one, &env).await, true) {
            return Some(found);
        }
    }
    None
}

/// One resolution, counted as the box probe counts it.
fn resolved(
    resolution: crate::error::Result<Option<crate::probe::ToolResolution>>,
    versioned: bool,
) -> Option<Installed> {
    match resolution {
        Ok(Some(found)) if !versioned || found.version.is_some() => Some(Installed {
            path: found.path,
            version: found.version,
        }),
        Ok(_) => None,
        Err(error) => {
            warn!(%error, "the pre-flight could not look for the tool; counted absent");
            None
        }
    }
}

/// Every manager the entry lists that serves this platform and is on the box, with the file its
/// spec probe resolved, in the entry's order (plan D6). Versions off: presence is the question.
async fn resolve_managers(
    entry: &ToolEntry,
    spec: &EffectiveSpec,
    env: &ProbeEnv,
) -> Vec<(Manager, PathBuf)> {
    let env = ProbeEnv {
        versions: false,
        ..env.clone()
    };
    let mut found: Vec<(Manager, PathBuf)> = Vec::new();
    let mut asked: Vec<Manager> = Vec::new();
    for manager in entry.sources.iter().filter_map(ToolSource::manager) {
        if asked.contains(&manager) || !manager.serves(&env.platform) {
            continue;
        }
        asked.push(manager);
        let Some(probe) = spec.spec.tools.get(manager.probe_key()) else {
            continue;
        };
        match resolve_tool(probe, &env).await {
            Ok(Some(resolution)) => found.push((manager, resolution.path)),
            Ok(None) => {}
            Err(error) => {
                warn!(%error, manager = manager.as_str(), "the pre-flight could not look for a manager; counted absent");
            }
        }
    }
    found
}

/// `<root>/tools/bin/<cmd file>`: the link the archive route makes for this platform's asset,
/// when the entry has one.
fn htui_link(entry: &ToolEntry, platform: &str, root: &Path) -> Option<PathBuf> {
    entry.sources.iter().find_map(|source| match source {
        ToolSource::Archive { assets, .. } => {
            let cmd = cmd_relative(&assets.get(platform)?.cmd).ok()?;
            Some(bin_dir(root).join(cmd.file_name()?))
        }
        _ => None,
    })
}

/// Plan D7's action, or the refusal that replaces it. `shadowed`: the probe found a file other
/// than htui's link, which exists.
fn decide(
    key: &str,
    installed: Option<&Installed>,
    recorded: Option<&ToolInstallRecord>,
    shadowed: bool,
    latest: &str,
) -> Result<ToolAction, PlanError> {
    let Some(found) = installed else {
        return Ok(ToolAction::Install);
    };
    // The copy the probe found is not htui's: htui's own install is the one its record describes.
    if shadowed
        && let Some(record) = recorded.filter(|record| record.route == ARCHIVE_ROUTE)
        && !older(&record.version, latest)
    {
        return Err(PlanError::Current {
            key: key.to_owned(),
            version: record.version.clone(),
        });
    }
    // A presence-only probe captures no version; the record says which one htui put there.
    let version = found
        .version
        .clone()
        .or_else(|| recorded.map(|record| record.version.clone()));
    if let Some(version) = version
        && !older(&version, latest)
    {
        return Err(PlanError::Current {
            key: key.to_owned(),
            version,
        });
    }
    if recorded.is_none() {
        return Err(PlanError::NotOurs {
            key: key.to_owned(),
            path: found.path.clone(),
        });
    }
    Ok(ToolAction::Update)
}

/// Whether `installed` is older than `latest`: by semver when both parse, else whenever the two
/// spellings differ (a version that does not parse cannot be ranked, only told apart).
#[must_use]
pub fn older(installed: &str, latest: &str) -> bool {
    match (version_key(installed), version_key(latest)) {
        (Some(installed), Some(latest)) => installed < latest,
        _ => {
            installed.strip_prefix('v').unwrap_or(installed)
                != latest.strip_prefix('v').unwrap_or(latest)
        }
    }
}

/// The source a plan takes.
enum Chosen<'a> {
    /// A manager on the box.
    Manager {
        manager: Manager,
        program: PathBuf,
        source: &'a ToolSource,
    },
    /// The archive, with this platform's asset, its release's checksums file and its disk factor.
    Archive {
        asset: &'a ArchiveAsset,
        checksums: &'a str,
        disk_factor: Option<u64>,
    },
}

/// An install's source: the first whose manager is on the box, else an archive with an asset
/// for this platform.
fn install_source<'a>(
    key: &str,
    entry: &'a ToolEntry,
    managers: &[(Manager, PathBuf)],
    platform: &str,
) -> Result<Chosen<'a>, PlanError> {
    for source in &entry.sources {
        if let Some(chosen) = manager_source(source, managers) {
            return Ok(chosen);
        }
    }
    if let Some(chosen) = entry
        .sources
        .iter()
        .find_map(|source| archive_source(source, platform))
    {
        return Ok(chosen);
    }
    let mut wants: Vec<String> = Vec::new();
    for manager in entry.sources.iter().filter_map(ToolSource::manager) {
        let name = manager.as_str().to_owned();
        if manager.serves(platform) && !wants.contains(&name) {
            wants.push(name);
        }
    }
    Err(PlanError::NoRoute {
        key: key.to_owned(),
        platform: platform.to_owned(),
        wants,
    })
}

/// An update's source: the one the manifest recorded, which must still be in the seed and still
/// be able to run here (plan D7).
fn recorded_source<'a>(
    key: &str,
    entry: &'a ToolEntry,
    managers: &[(Manager, PathBuf)],
    platform: &str,
    recorded: &str,
) -> Result<Chosen<'a>, PlanError> {
    entry
        .sources
        .iter()
        .filter(|source| source.route_name() == recorded)
        .find_map(|source| {
            manager_source(source, managers).or_else(|| archive_source(source, platform))
        })
        .ok_or_else(|| PlanError::NoRoute {
            key: key.to_owned(),
            platform: platform.to_owned(),
            wants: vec![recorded.to_owned()],
        })
}

/// `source` when it runs a manager that is on the box.
fn manager_source<'a>(
    source: &'a ToolSource,
    managers: &[(Manager, PathBuf)],
) -> Option<Chosen<'a>> {
    let manager = source.manager()?;
    let (_, program) = managers.iter().find(|(found, _)| *found == manager)?;
    Some(Chosen::Manager {
        manager,
        program: program.clone(),
        source,
    })
}

/// `source` when it is an archive with an asset for `platform`.
fn archive_source<'a>(source: &'a ToolSource, platform: &str) -> Option<Chosen<'a>> {
    match source {
        ToolSource::Archive {
            assets,
            checksums,
            disk_factor,
        } => assets.get(platform).map(|asset| Chosen::Archive {
            asset,
            checksums,
            disk_factor: *disk_factor,
        }),
        _ => None,
    }
}

/// A manager route: the argv built from the seed and the latest version (plan D3, D10).
fn manager_route(
    manager: Manager,
    program: PathBuf,
    source: &ToolSource,
    action: ToolAction,
    latest: &Latest,
) -> ToolRoute {
    // uv and mise take a pin; brew and scoop install what their own index serves.
    let pinned = matches!(
        source,
        ToolSource::UvTool { .. } | ToolSource::MiseGithub { .. } | ToolSource::MisePipx { .. }
    );
    let version = pinned.then(|| latest.version.clone());
    let from_index = matches!(
        source,
        ToolSource::UvTool { .. } | ToolSource::MisePipx { .. }
    );
    ToolRoute::Manager {
        manager,
        steps: steps(&program, source, action, version.as_deref()).unwrap_or_default(),
        program,
        version,
        index_digest: if from_index {
            latest.wheel_digest.clone()
        } else {
            None
        },
    }
}

/// What the archive route is built from.
struct ArchiveFacts<'a> {
    key: &'a str,
    asset: &'a ArchiveAsset,
    checksums: &'a str,
    disk_factor: Option<u64>,
    platform: &'a str,
    root: &'a Path,
    recorded: Option<&'a ToolInstallRecord>,
}

/// An archive route: the asset's URL, the published digest, the size and the disk (plan D5, D9).
async fn archive_route(
    installer: &Installer,
    facts: ArchiveFacts<'_>,
    latest: &Latest,
) -> Result<ToolRoute, PlanError> {
    let ArchiveFacts {
        key,
        asset,
        checksums,
        disk_factor,
        platform,
        root,
        recorded,
    } = facts;
    let config = installer.config();
    let version = latest.version.clone();

    // The release: the asset and its checksums file are named in its asset list.
    let url = latest
        .assets
        .get(&asset.asset)
        .ok_or_else(|| PlanError::NoAsset {
            key: key.to_owned(),
            version: version.clone(),
            platform: platform.to_owned(),
        })?
        .clone();
    let format = ArchiveFormat::for_url(&asset.asset)
        .or_else(|| ArchiveFormat::for_url(&url))
        .ok_or_else(|| PlanError::Unsupported { url: url.clone() })?;
    // Checked here and again at run time: the plan is data (hazard H-16).
    cmd_relative(&asset.cmd)?;

    // The disk as it already is.
    let layout = layout(root);
    let existing_versions = layout.existing_versions(key).await;
    if let Some(offered) = version_key(&version) {
        for found in &existing_versions {
            if version_key(found).is_some_and(|found| found > offered) {
                return Err(PlanError::Outranked {
                    installed: found.clone(),
                    offered: version.clone(),
                    path: layout.version_dir(key, found),
                });
            }
        }
    }

    // The published digest (plan D9): one GET of the checksums file.
    let no_digest = || PlanError::NoDigest {
        asset: asset.asset.clone(),
        checksums: checksums.to_owned(),
    };
    let checksums_url = latest.assets.get(checksums).ok_or_else(no_digest)?.clone();
    let listing = installer
        .http()
        .get_small(&checksums_url, None)
        .await
        .map_err(|error| PlanError::ChecksumsUnread {
            url: checksums_url.clone(),
            message: error.message,
        })?;
    let sha256 =
        digest_for(&String::from_utf8_lossy(&listing), &asset.asset).ok_or_else(no_digest)?;

    // The size: one HEAD. A failure is "size unknown", not a refusal.
    let content_length = match installer.http().head(&url).await {
        Ok(info) if (200..300).contains(&info.status) => info.content_length,
        Ok(info) => {
            warn!(
                status = info.status,
                "the asset HEAD did not answer 2xx; the size stays unknown"
            );
            None
        }
        Err(error) => {
            warn!(
                message = error.message,
                "the asset HEAD failed; the size stays unknown"
            );
            None
        }
    };

    // The disk at the larger factor.
    let factor = config.headroom_factor.max(disk_factor.unwrap_or(0));
    let available_bytes = match config.disk_override {
        Some(injected) => Some(injected),
        None => available_space(root.to_path_buf()).await,
    };
    let need_bytes = content_length.map(|size| size.saturating_mul(factor));
    if let (Some(available), Some(need)) = (available_bytes, need_bytes)
        && available < need
    {
        return Err(PlanError::Disk {
            need,
            available,
            factor,
            root: root.to_path_buf(),
        });
    }

    let recorded = recorded
        .filter(|record| record.route == ARCHIVE_ROUTE && record.version == version)
        .and_then(|record| record.record.clone());
    Ok(ToolRoute::Archive {
        install_dir: layout.version_dir(key, &version),
        version,
        url,
        format,
        content_length,
        sha256: Some(sha256),
        checksums_url,
        cmd: asset.cmd.clone(),
        root: root.to_path_buf(),
        bin_dir: bin_dir(root),
        existing_versions,
        available_bytes,
        need_bytes,
        recorded,
    })
}

/// The lowercase sha256 a checksums listing gives `asset`: lines of `<hex>  <name>`, the name
/// optionally marked binary with a leading `*`.
fn digest_for(listing: &str, asset: &str) -> Option<String> {
    listing.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let (digest, name) = (words.next()?, words.next()?);
        let name = name.strip_prefix('*').unwrap_or(name);
        let name = name.strip_prefix("./").unwrap_or(name);
        (words.next().is_none() && name == asset && is_sha256(digest))
            .then(|| digest.to_ascii_lowercase())
    })
}

impl ToolPlan {
    /// Every consent line, ready to draw (plan D9, D10).
    ///
    /// Composed here and not in the pane, as the agent plan's are: what the user reads and what
    /// the run executes come from the same value. A manager route shows each argv on its own
    /// `run` line exactly as it will be executed; an archive route says where it fetches from and
    /// where it unpacks to.
    #[must_use]
    pub fn consent_lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "{} {} {} ({})",
            self.action.as_str(),
            self.key,
            self.latest,
            self.platform
        )];
        if let Some(installed) = &self.installed {
            lines.push(format!("now     {installed}"));
        }
        match &self.route {
            ToolRoute::Manager {
                manager,
                steps,
                index_digest,
                ..
            } => {
                lines.extend(
                    steps
                        .iter()
                        .map(|argv| format!("run     {}", shown_argv(argv))),
                );
                lines.push(self.licence_line());
                let mut digest =
                    format!("digest  no pinned digest: {manager} checks its own index");
                if let Some((file, sha256)) = index_digest {
                    digest.push_str(&format!("; the index publishes sha256 {sha256} for {file}"));
                }
                lines.push(digest);
                lines.push(format!("outside htui: {manager} changes its own state"));
            }
            ToolRoute::Archive {
                url,
                content_length,
                sha256,
                checksums_url,
                install_dir,
                bin_dir,
                existing_versions,
                available_bytes,
                need_bytes,
                ..
            } => {
                lines.push(match content_length {
                    Some(size) => format!("from    {url} — {}", human_bytes(*size)),
                    None => format!("from    {url} — size unknown"),
                });
                lines.push(format!("into    {}", install_dir.display()));
                lines.push(format!("link    {}", bin_dir.display()));
                lines.push(self.licence_line());
                lines.push(match sha256 {
                    Some(sha256) => format!(
                        "digest  sha256 {sha256} from {checksums_url}: verified before unpacking"
                    ),
                    None => "digest  none published: not installed".to_owned(),
                });
                lines.push(match (available_bytes, need_bytes) {
                    (Some(available), Some(need)) => format!(
                        "disk    {} free, {} needed",
                        human_bytes(*available),
                        human_bytes(*need)
                    ),
                    (None, Some(need)) => {
                        format!("disk    {} needed, free space unknown", human_bytes(*need))
                    }
                    _ => "disk    need unknown".to_owned(),
                });
                lines.push(if existing_versions.is_empty() {
                    "existing none".to_owned()
                } else {
                    format!(
                        "existing {} replaced and deleted once the new version probes usable",
                        existing_versions.join(", ")
                    )
                });
            }
        }
        lines
    }

    /// `licence <id> — <url> — <what y means>`, in the agent plan's wording.
    fn licence_line(&self) -> String {
        let mut line = format!(
            "licence {}",
            self.license.as_deref().unwrap_or("not stated")
        );
        if let Some(url) = &self.license_url {
            line.push_str(" — ");
            line.push_str(url);
        }
        match &self.consent {
            Some(consent) => line.push_str(&format!(
                " — accepted on {}",
                consent.accepted_at.format("%Y-%m-%d")
            )),
            None => line.push_str(" — y accepts these terms"),
        }
        line
    }
}

/// An argv as one line: each word as it is, single-quoted only when a space or an empty word
/// would otherwise make the line ambiguous.
fn shown_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|word| {
            if word.is_empty() || word.chars().any(char::is_whitespace) {
                format!("'{word}'")
            } else {
                word.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
