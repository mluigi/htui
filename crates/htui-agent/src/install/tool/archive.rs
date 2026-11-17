//! The archive route (plan MOD-179 D5): a release asset through the shared fetch, verify, unpack and
//! promote steps under `<root>/tools/`, linked from `<root>/tools/bin`.
//!
//! The steps are the agent pipeline's own (`run::stage_and_promote`): the download lands in
//! `<root>/tools/.staging/`, a published digest that does not match is refused with nothing
//! unpacked, and a cancel before the promote leaves no residue. What this route adds is the link
//! (`<root>/tools/bin/<cmd file>`, which [`probe_box`](crate::box_probe::probe_box) appends to
//! `PATH`) and the verdict: the whole box probe, never this code, says whether the tool is there
//! (`R-AGT-6`, plan D4).

use std::path::{Component, Path, PathBuf};

use tokio_util::sync::CancellationToken;
use tracing::warn;

use super::latest::{is_sha256, plain_version};
use super::{
    ARCHIVE_ROUTE, ToolInstallRecord, ToolJob, ToolManifest, ToolOutcome, ToolRoute, ToolSource,
    bin_dir, layout, recheck_probe, reprobe,
};
use crate::install::plan::cmd_relative;
use crate::install::run::{
    ArchiveInput, drop_set_aside, newest_version, roll_back_version, stage_and_promote,
};
use crate::install::{Consent, InstallError, InstallPhase, InstallProgress, Installer, Layout};
use crate::probe::install_root;

/// Runs the plan's archive route.
///
/// 1. The re-check (plan D10): the plan's root is this box's install root, its platform is the
///    box's, its probe key is the seed entry's, the seed still lists an archive asset for that
///    platform whose `cmd` is the plan's, the version is a plain version word, the published
///    digest is there and is 64 lowercase hex digits, and the `cmd`, the key and the version are
///    each safe to join under the root.
/// 2. Steps 0–5 of the agent pipeline under `Layout::new(<root>/tools)`, a transport failure
///    being [`InstallError::Transport`].
/// 3. `<root>/tools/bin/<cmd file>` pointed at `<key>/<version>/<cmd>` through a temporary name
///    and a rename: a relative symlink on unix, a hard link (a copy when that fails) elsewhere.
/// 4. The box probe. Found: retention, the tool manifest, and [`ToolOutcome::Installed`], with
///    `shadowed_by` when the probe resolved a file that is not the link. Missing with a previous
///    version: the promoted tree removed, the previous one restored and linked again, the box
///    probed again, and [`ToolOutcome::Failed`] with `restored`. Missing without one: the tree
///    and its link stay (`run.rs`'s rule (c)), and `restored` is `None`.
///
/// # Errors
///
/// [`InstallError::PlanChanged`] when the re-check fails, before any request; every error of the
/// shared steps; [`InstallError::Io`] when the link cannot be made, after the promoted tree has
/// been rolled back.
pub(crate) async fn install(
    installer: &Installer,
    job: ToolJob<'_>,
    progress: &mut (dyn FnMut(InstallProgress) + Send),
    cancel: &CancellationToken,
) -> Result<ToolOutcome, InstallError> {
    let ToolRoute::Archive {
        version,
        url,
        format,
        content_length,
        sha256,
        cmd,
        root,
        recorded,
        ..
    } = &job.plan.route
    else {
        return Err(InstallError::PlanChanged {
            what: "the plan is not an archive route".to_owned(),
        });
    };
    let plan = job.plan;
    let key = plan.key.as_str();

    // 1. The re-check, before any request.
    let sha256 = recheck(&job, root, cmd, version, sha256.as_deref())?;
    let cmd_path = cmd_relative(cmd).map_err(|error| InstallError::PlanChanged {
        what: error.to_string(),
    })?;
    let link_name =
        cmd_path
            .file_name()
            .map(ToOwned::to_owned)
            .ok_or_else(|| InstallError::PlanChanged {
                what: format!("`{cmd}` names no file to link"),
            })?;

    // 2. Steps 0–5.
    let layout = layout(root);
    let network = |message| InstallError::Transport { message };
    let input = ArchiveInput {
        id: key,
        version,
        url,
        content_length: *content_length,
        sha256: Some(sha256),
        format: *format,
        cmd,
        platform: &plan.platform,
        recorded: recorded.as_ref(),
        now: job.now,
        network: &network,
    };
    let promoted = stage_and_promote(installer, &input, &layout, progress, cancel).await?;

    // 3. From here `cancel` is ignored, as in the agent pipeline: the rename already happened.
    let bin = bin_dir(root);
    let link = bin.join(&link_name);
    if let Err(error) = point_link(&bin, &link, key, version, &cmd_path).await {
        roll_back_version(&layout, key, version, promoted.previous.as_deref()).await;
        return Err(error);
    }

    // 4. The box probe decides.
    progress(InstallProgress {
        phase: InstallPhase::Probing,
        done: 0,
        total: None,
    });
    let (probe, found) = reprobe(&job).await;

    if let Some(tool) = found {
        let removed_versions = match layout.retain_only(key, version).await {
            Ok(removed) => removed,
            Err(error) => {
                warn!(
                    %error,
                    key,
                    "a replaced version could not be removed; it is disk, not an install"
                );
                Vec::new()
            }
        };
        drop_set_aside(promoted.previous.as_deref()).await;
        record_install(&job, root, version, &promoted.record).await;
        let shadowed_by = shadowing(&tool.path, &link).await;
        let reported = if tool.version.is_empty() {
            version.clone()
        } else {
            tool.version.clone()
        };
        return Ok(ToolOutcome::Installed {
            key: key.to_owned(),
            action: plan.action,
            version: reported,
            tool,
            probe,
            record: Some(promoted.record),
            removed_versions,
            shadowed_by,
        });
    }

    let reason = format!(
        "{key} {version} was unpacked and linked from {} but the box probe does not find {}",
        bin.display(),
        plan.probe
    );
    if !promoted.had_previous {
        return Ok(ToolOutcome::Failed {
            key: key.to_owned(),
            action: plan.action,
            reason,
            probe,
            restored: None,
            record: Some(promoted.record),
        });
    }

    // Put the box back, then ask it again: the second answer describes what is left.
    roll_back_version(&layout, key, version, promoted.previous.as_deref()).await;
    let restored = newest_version(&layout.existing_versions(key).await);
    if let Some(restored) = &restored {
        relink_restored(&layout, &bin, &link, key, restored, &cmd_path).await;
    }
    let (probe, _) = reprobe(&job).await;
    Ok(ToolOutcome::Failed {
        key: key.to_owned(),
        action: plan.action,
        reason,
        probe,
        restored,
        record: Some(promoted.record),
    })
}

/// Plan D10 for the archive route: what the plan names is what the seed and the box still say.
/// Answers the published digest, which the route verifies the download against.
fn recheck<'p>(
    job: &ToolJob<'_>,
    root: &Path,
    cmd: &str,
    version: &str,
    sha256: Option<&'p str>,
) -> Result<&'p str, InstallError> {
    let changed = |what: String| Err(InstallError::PlanChanged { what });
    let plan = job.plan;
    recheck_probe(job)?;
    // The pre-flight refuses an asset without a published digest (plan D9); a plan that arrives
    // without one, or with one the checksums file could not have given, is not what `y` read.
    let Some(sha256) = sha256.filter(|digest| {
        is_sha256(digest) && !digest.bytes().any(|byte| byte.is_ascii_uppercase())
    }) else {
        return changed(format!(
            "the plan for `{}` carries no published sha256 to verify the download against",
            plan.key
        ));
    };
    if let Err(what) = plain_version("the plan", version) {
        return changed(what);
    }
    match install_root(job.env) {
        Some(now) if now == root => {}
        Some(now) => {
            return changed(format!(
                "the install root was {} at consent and is {} now",
                root.display(),
                now.display()
            ));
        }
        None => return changed("this box names no install root now".to_owned()),
    }
    if plan.platform != job.env.platform {
        return changed(format!(
            "the plan is for {} and this box is {}",
            plan.platform, job.env.platform
        ));
    }
    let listed = job.entry.sources.iter().any(|source| match source {
        ToolSource::Archive { assets, .. } => assets
            .get(&plan.platform)
            .is_some_and(|asset| asset.cmd == cmd),
        _ => false,
    });
    if !listed {
        return changed(format!(
            "the seed no longer lists an archive for `{}` on {} whose command is `{cmd}`",
            plan.key, plan.platform
        ));
    }
    for (what, name) in [("key", plan.key.as_str()), ("version", version)] {
        if !one_component(name) {
            return changed(format!("the {what} `{name}` is not one directory name"));
        }
    }
    Ok(sha256)
}

/// Whether `name` joins under a directory as exactly one ordinary component.
fn one_component(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

/// Points `link` at `<key>/<version>/<cmd>` under `bin`'s parent, through a temporary name in
/// `bin` and one rename, so a box probe never sees the link missing.
async fn point_link(
    bin: &Path,
    link: &Path,
    key: &str,
    version: &str,
    cmd: &Path,
) -> Result<(), InstallError> {
    let io = |what: String, error: &std::io::Error| InstallError::Io {
        what,
        message: error.to_string(),
    };
    tokio::fs::create_dir_all(bin)
        .await
        .map_err(|error| io(format!("create {}", bin.display()), &error))?;
    let name = link
        .file_name()
        .map_or_else(|| "link".into(), |name| name.to_string_lossy().into_owned());
    let tmp = bin.join(format!(".{name}.{}.tmp", crate::install::layout::nonce()));
    let relative = Path::new("..").join(key).join(version).join(cmd);
    let target = bin
        .parent()
        .unwrap_or(bin)
        .join(key)
        .join(version)
        .join(cmd);

    if let Err(error) = make_link(&tmp, &relative, &target).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(io(format!("link {}", link.display()), &error));
    }
    if let Err(error) = tokio::fs::rename(&tmp, link).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(io(format!("link {}", link.display()), &error));
    }
    Ok(())
}

/// A relative symlink: the tree can move with its root.
#[cfg(unix)]
async fn make_link(tmp: &Path, relative: &Path, _target: &Path) -> std::io::Result<()> {
    tokio::fs::symlink(relative, tmp).await
}

/// A hard link, which needs no privilege, and a copy when the filesystem refuses one.
#[cfg(not(unix))]
async fn make_link(tmp: &Path, _relative: &Path, target: &Path) -> std::io::Result<()> {
    match tokio::fs::hard_link(target, tmp).await {
        Ok(()) => Ok(()),
        Err(_) => tokio::fs::copy(target, tmp).await.map(|_| ()),
    }
}

/// After a rollback: the link at the version the box was left with, when its `cmd` is there.
/// Failures are logged, not returned — the route is already reporting the probe's miss.
async fn relink_restored(
    layout: &Layout,
    bin: &Path,
    link: &Path,
    key: &str,
    restored: &str,
    cmd: &Path,
) {
    if !layout.version_dir(key, restored).join(cmd).exists() {
        warn!(
            key,
            restored, "the restored version does not carry the command; the link is left as it is"
        );
        return;
    }
    if let Err(error) = point_link(bin, link, key, restored, cmd).await {
        warn!(%error, key, restored, "the link could not be pointed back at the restored version");
    }
}

/// The probed path when it is not htui's link: a copy earlier on `PATH` wins (plan D5).
async fn shadowing(probed: &str, link: &Path) -> Option<String> {
    let probed_path = PathBuf::from(probed);
    if probed_path == link {
        return None;
    }
    let same = match (
        tokio::fs::canonicalize(&probed_path).await,
        tokio::fs::canonicalize(link).await,
    ) {
        (Ok(probed), Ok(link)) => probed == link,
        _ => false,
    };
    (!same).then(|| probed.to_owned())
}

/// The tool manifest: the terms `y` accepted and this install, under the archive route's name.
///
/// A failure is logged and not returned: the tree is installed and the box probe found it, and a
/// manifest that would not write costs a repeated consent question, not the install.
async fn record_install(
    job: &ToolJob<'_>,
    root: &Path,
    version: &str,
    record: &crate::install::InstallRecord,
) {
    let plan = job.plan;
    let path = super::manifest_path(root, &plan.key);
    let mut manifest = ToolManifest::load(&path).await;
    if plan.consent.is_none() {
        manifest.consent = Some(Consent {
            license: plan.license.clone(),
            license_url: plan.license_url.clone(),
            accepted_at: job.now,
            version: version.to_owned(),
        });
    }
    manifest.installed = Some(ToolInstallRecord {
        route: ARCHIVE_ROUTE.to_owned(),
        version: version.to_owned(),
        record: Some(record.clone()),
        installed_at: job.now,
    });
    if let Err(error) = manifest.store(&path).await {
        warn!(
            manifest = %path.display(),
            %error,
            "the tool manifest could not be written; consent will be asked again"
        );
    }
}
