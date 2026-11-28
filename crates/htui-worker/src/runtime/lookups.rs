//! The `lookups` topic of `runtime`.

use super::*;

/// This box's id, or the refusal that says it has never been registered.
pub(super) async fn registered_box<H: htui_core::store::WorkerHost>(
    host: &H,
) -> StoreResult<BoxId> {
    Ok(registered_box_info(host).await?.box_id)
}

/// This box's row (MOD-131 P29: its `hostname` names it to an ssh target's sentences), or the
/// refusal that says it has never been registered.
pub(super) async fn registered_box_info<H: htui_core::store::WorkerHost>(
    host: &H,
) -> StoreResult<BoxInfo> {
    host.box_info().await?.ok_or_else(|| StoreError::NotFound {
        entity: "box",
        id: "this box is not registered".to_owned(),
    })
}

/// Blueprint D202: every repo of every project of every workspace, joined on this box's checkout
/// paths. A repo with no checkout here is not isolatable here and is left out.
pub(super) async fn repo_map<H: htui_core::store::WorkerHost>(
    host: &H,
    writer: &H::Store,
    box_id: BoxId,
) -> StoreResult<BTreeMap<RepoId, RepoCheckout>> {
    Ok(checked_out(host, writer, box_id)
        .await?
        .into_iter()
        .map(|(repo, local_path)| {
            (
                repo.id,
                RepoCheckout {
                    name: repo.name,
                    local_path,
                    is_primary: repo.is_primary,
                    vcs: repo.vcs,
                },
            )
        })
        .collect())
}

/// MOD-166 D8: [`repo_map`]'s sibling for the memory sweep's [`GitPinProbe`]: each checked-out
/// repo's path on this box with its default branch.
pub(super) async fn pin_checkouts<H: htui_core::store::WorkerHost>(
    host: &H,
    writer: &H::Store,
    box_id: BoxId,
) -> StoreResult<BTreeMap<RepoId, PinCheckout>> {
    Ok(checked_out(host, writer, box_id)
        .await?
        .into_iter()
        // MOD-145: a folder has no branch and is never pinned.
        .filter_map(|(repo, path)| {
            Some((
                repo.id,
                PinCheckout {
                    path,
                    default_branch: repo.default_branch?,
                },
            ))
        })
        .collect())
}

/// Every repo of every project of every workspace that has a checkout on this box, with its path
/// ([`repo_map`] and [`pin_checkouts`]).
pub(super) async fn checked_out<H: htui_core::store::WorkerHost>(
    host: &H,
    writer: &H::Store,
    box_id: BoxId,
) -> StoreResult<Vec<(htui_core::model::Repo, PathBuf)>> {
    let paths: BTreeMap<RepoId, String> = host
        .repo_paths(box_id)
        .await?
        .into_iter()
        .map(|path| (path.repo_id, path.local_path))
        .collect();
    let mut repos = Vec::new();
    for project in workspace_projects(host).await? {
        for repo in htui_core::store::WorkerStore::repos(writer, project).await? {
            if let Some(path) = paths.get(&repo.id) {
                let path = PathBuf::from(path);
                repos.push((repo, path));
            }
        }
    }
    Ok(repos)
}

/// The projects of every workspace, once each.
pub(super) async fn workspace_projects<H: htui_core::store::WorkerHost>(
    host: &H,
) -> StoreResult<BTreeSet<ProjectId>> {
    let mut projects = BTreeSet::new();
    for workspace in host.workspaces().await? {
        projects.extend(workspace.projects.iter().map(|project| project.project_id));
    }
    Ok(projects)
}

/// MOD-11 D15 and MOD-76 B-1 (R-55): the two raw layers of the box's command limits, the box row's
/// `settings.command_limits` (`None` for no row or no key) and the `app_setting.command_limits`
/// value. [`Shared::singletons`] compares them raw, so a value that does not parse is parsed (and
/// warned) once per build, not once per sweep. The limits are read at every walking `StartRun`
/// and every worker sweep, and the verifier is rebuilt from an edit once no walk of the process is
/// live (MOD-76 D4).
///
/// D216 (review L7): a read that fails is not the default. `singletons` passes it up like the
/// reads beside it, so no verifier is cached from it and the next command reads again.
///
/// [`resolve_command_limits`]: htui_core::model::kind::resolve_command_limits
///
/// # Errors
/// The store's own read failures (the box row, then the app settings).
pub(super) async fn stored_limits<H: htui_core::store::WorkerHost>(
    host: &H,
    box_id: BoxId,
) -> StoreResult<StoredLimits> {
    let stored = host
        .box_row(box_id)
        .await?
        .and_then(|row| row.settings.get("command_limits").cloned());
    let app = host.app_settings().await?.remove("command_limits");
    Ok((stored, app))
}

/// MOD-76 B-1 (R-55) over MOD-11 D15: `stored` resolved, the box's keys over the app setting's. A
/// box value that does not parse as a map of `u32` is warned.
pub(super) fn parse_limits(box_id: BoxId, stored: &StoredLimits) -> BTreeMap<String, u32> {
    let (stored, app) = stored;
    if let Some(stored) = stored
        && let Err(err) = serde_json::from_value::<BTreeMap<String, u32>>(stored.clone())
    {
        tracing::warn!(%box_id, %err, "box.settings.command_limits does not parse; the app setting stands where it does not");
    }
    let app: BTreeMap<String, Value> = app
        .iter()
        .map(|value| ("command_limits".to_owned(), value.clone()))
        .collect();
    htui_core::model::kind::resolve_command_limits(stored.as_ref(), &app)
}
