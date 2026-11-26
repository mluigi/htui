//! The hierarchy the Settings tab edits: one worker-assembled snapshot per read, fourteen served
//! requests (plus MOD-10 M4's project scope write, which answers under its own name), identity
//! filled here and never on the render side (MOD-15 milestone 3, D5/D6/D10).
//!
//! A section names a read and is handed rows (`R-NF-3`): nothing below this module is reachable
//! from `ui/`, and the two identity columns a write needs — `workspace.created_by` and the box a
//! path belongs to — are resolved from [`Backend`] here, so no view ever holds a `UserId` or a
//! `BoxId`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::Utc;
use htui_core::model::{
    BoxId, NewProject, NewRepo, NewWorkspace, Project, ProjectId, ProjectPatch, ProjectRef, Repo,
    RepoBoxPath, RepoId, Vcs, Workspace, WorkspaceBoxPath, WorkspaceId, WorkspaceProject,
    WorkspaceSummary, workspace_folder,
};
use htui_core::root_path::canonical_root;
use htui_core::store::{
    CasOutcome, DeleteReach, DeleteTarget, ReadStore, Result, StoreError, WriteStore,
};
use htui_orch::infer::{Checkout, Choice, MatchedBy};
use htui_store::{Backend, DATABASE_UNREACHABLE, Writer};

use crate::store_worker::{StoreReply, StoreRequest};
use crate::ui::kit::label::plural;

/// A workspace, its projects in position order, their repos by name, and this box's paths.
///
/// One read answers the whole tree (D5): the section re-renders from this and never patches its
/// rows from a single returned row, so there is exactly one source of truth on the render side.
///
/// It carries **no `BoxId`**: the filtering D5 asks for is done by [`snapshot`] against the
/// `this_box` it was handed, and the rows that survive it already name the box they belong to. A
/// field here would be the one thing that made blueprint §15's "no view holds a `UserId` or a
/// `BoxId`" false by ownership rather than by convention.
#[derive(Debug, Clone, PartialEq)]
pub struct HierarchySnapshot {
    /// The workspace row itself; `updated_at` is the CAS token an editor opens on.
    pub workspace: Workspace,
    /// This box's `workspace_box_path` row for the workspace, when one exists (MOD-147 D8: its
    /// `folder_path`). Other boxes' rows are dropped. With none, the folder defaults to
    /// `<home>/workspaces/<slug>` ([`workspace_root`]).
    pub folder_path: Option<WorkspaceBoxPath>,
    /// The workspace's projects, ordered by `workspace_project.position`.
    pub projects: Vec<ProjectEntry>,
    /// The workspace's scope row (MOD-147 D1), which joins no workspace and so is never one of
    /// [`projects`](Self::projects): the Secrets section's workspace row binds its scope (M3 D11).
    /// `None` when the store names none, as the mirror may before it has the row.
    pub scope_row: Option<Project>,
}

/// One project inside a workspace: its link row, the project itself and its repos.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectEntry {
    /// The `workspace_project` row, which carries the position the tree is ordered by.
    pub link: WorkspaceProject,
    /// The project row; `updated_at` is its CAS token.
    pub project: Project,
    /// The project's repos: the live ones by name, then the archived ones (MOD-106), by name.
    pub repos: Vec<RepoEntry>,
}

/// One repo and where it is checked out on this box.
#[derive(Debug, Clone, PartialEq)]
pub struct RepoEntry {
    /// The repo row; `updated_at` is its CAS token.
    pub repo: Repo,
    /// This box's checkout path, when a row exists.
    pub local_path: Option<RepoBoxPath>,
}

/// What the worker did to the mirror after a delete (D10).
///
/// Never a reason to turn the reply into a
/// [`StoreReply::Failed`]: the rows are already gone, and
/// a delete that happened must be reported as done whatever the mirror did afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirrorAfterDelete {
    /// `CacheStore::rebuild()` answered `Ok`.
    Rebuilt,
    /// There is no mirror on this backend (`Backend::Memory`).
    NoMirror,
    /// The rebuild failed; the delete still happened.
    Failed(String),
}

/// What a project scope write did (MOD-10 M4 D6, blueprint A-1): the `outcome` of
/// [`StoreReply::SecretScopeWritten`], which names its own write so that neither Settings section
/// takes another's tree for its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeWrite {
    /// The columns were written.
    Applied,
    /// The token was spent; nothing was written.
    Stale,
}

/// What one `InferRepoPaths` did (MOD-7 milestone 4, plan D116). Carries no URL and no id of a
/// box or a user: repo names, canonical paths and outcomes only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferReport {
    /// This box's workspace root, canonical; `None` when the workspace has no root here, in which
    /// case nothing was walked and `repos` is empty.
    pub root: Option<String>,
    /// The walk hit `htui_orch::infer::MAX_DIRS`; every repo without a row is `ScanTruncated`.
    pub truncated: bool,
    /// One per repo of the workspace, in the tree's order (projects by position, repos by name).
    pub repos: Vec<RepoInference>,
}

/// One repo's line of an [`InferReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInference {
    /// The repo.
    pub repo: RepoId,
    /// `repo.name`, what the notice prints.
    pub name: String,
    /// What happened.
    pub outcome: InferOutcome,
}

/// Why a repo did or did not get a row (plan D116).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InferOutcome {
    /// A row existed before the pass, or a manual write landed first (the insert answered `false`).
    AlreadySet,
    /// A row was written.
    Inferred {
        /// The canonical path stored.
        path: String,
        /// Which rung chose it.
        by: MatchedBy,
    },
    /// No checkout matched.
    NoMatch,
    /// Several did; nothing was written.
    Ambiguous {
        /// How many.
        candidates: usize,
    },
    /// The chosen path was refused by `canonical_root`, or the store refused the row. The
    /// sentence names the path as found, never a link's target.
    Refused(String),
    /// The scan was cut short, so nothing was inferred.
    ScanTruncated,
    /// A plain folder (MOD-145 P19): never walked for, its path is set by hand.
    Folder,
}

impl HierarchySnapshot {
    /// The switcher row for this tree, so a section can emit `Action::SetScope` (D11).
    #[must_use]
    pub fn summary(&self) -> WorkspaceSummary {
        WorkspaceSummary {
            workspace_id: self.workspace.id,
            slug: self.workspace.slug.clone(),
            name: self.workspace.name.clone(),
            projects: self
                .projects
                .iter()
                .map(|entry| ProjectRef {
                    project_id: entry.project.id,
                    slug: entry.project.slug.clone(),
                    name: entry.project.name.clone(),
                    position: entry.link.position,
                })
                .collect(),
        }
    }
}

/// MOD-147 D8: this box's folder for the tree's workspace — the row's `folder_path`, else
/// `<home>/workspaces/<slug>`; `None` with no row and no home, or with no row and a slug that is
/// not one plain name ([`workspace_folder`], MOD-147 M1 R1). Not canonicalised: the caller
/// resolves it (a row through `canonical`'s guard, as it was stored).
#[must_use]
pub fn workspace_root(tree: &HierarchySnapshot, home: Option<&Path>) -> Option<PathBuf> {
    let row = tree.folder_path.as_ref();
    match (row, home) {
        (_, Some(home)) => workspace_folder(&tree.workspace.slug, row, home),
        (Some(row), None) => Some(PathBuf::from(&row.folder_path)),
        (None, None) => None,
    }
}

/// One read of the whole tree; `None` when the workspace does not exist.
///
/// N+1 reads on purpose (D5): they happen per event — activation, a scope change, after a write —
/// never per keystroke, and a joined reader would be a seam method six implementors would owe for
/// a read nothing else wants. A link whose project is gone is **skipped** rather than failing the
/// read: on Postgres the link cascades with the project, and `MemStore` keeps the two in step, so
/// a widowed link is a torn read rather than a state to render.
///
/// # Errors
/// Whatever the store reports.
pub async fn snapshot<S: ReadStore + WriteStore + ?Sized>(
    store: &S,
    ws: WorkspaceId,
    this_box: Option<BoxId>,
) -> Result<Option<HierarchySnapshot>> {
    let Some(workspace) = store.workspace(ws).await? else {
        return Ok(None);
    };
    let folder_path = store
        .workspace_box_paths(ws)
        .await?
        .into_iter()
        .find(|row| Some(row.box_id) == this_box);

    let mut projects = Vec::new();
    for link in store.workspace_projects(ws).await? {
        let Some(project) = store.project(link.project_id).await? else {
            continue;
        };
        // MOD-106: Settings names archived repos too, after the live ones; the stable sort keeps
        // the store's name order inside each half.
        let mut rows = store.repos_with_archived(project.id).await?;
        rows.sort_by_key(|repo| !repo.is_live());
        let mut repos = Vec::new();
        for repo in rows {
            let local_path = store
                .repo_box_paths(repo.id)
                .await?
                .into_iter()
                .find(|row| Some(row.box_id) == this_box);
            repos.push(RepoEntry { repo, local_path });
        }
        projects.push(ProjectEntry {
            link,
            project,
            repos,
        });
    }

    let scope_row = match store.scope_project(ws).await? {
        Some(id) => store.project(id).await?,
        None => None,
    };

    Ok(Some(HierarchySnapshot {
        workspace,
        folder_path,
        projects,
        scope_row,
    }))
}

/// Serves one hierarchy request, off the UI task and with identity filled in here (D6).
///
/// `Err(StoreError::Unreachable)` on [`Backend::Offline`], whose
/// [`writer`](Backend::writer) is `None`, so the store worker's caller keeps the offline
/// transition it already has for every other request.
///
/// # Errors
/// Whatever the seam reports, plus [`StoreError::Unreachable`] offline,
/// [`StoreError::NotFound`] when this box has no row and a path is being written, and
/// [`StoreError::Constraint`] carrying a [`RootRefusal`](htui_core::root_path::RootRefusal).
///
/// The last arm answers [`StoreError::Backend`] rather than panicking: `try_serve` routes exactly
/// the hierarchy variants below here, so it is unreachable from the shell, and a caller that
/// reached it anyway is better told which request it sent than killed.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    serve_with_home(backend, request, dirs::home_dir().as_deref()).await
}

/// [`serve`] with the home directory a test chooses (MOD-147 V10), so no test reads the real
/// `~/workspaces`; `serve` passes `dirs::home_dir()`. Only `InferRepoPaths` reads it, for the
/// default workspace folder (D8).
///
/// # Errors
/// As [`serve`].
pub async fn serve_with_home(
    backend: &Backend,
    request: &StoreRequest,
    home: Option<&Path>,
) -> Result<StoreReply> {
    let writer = backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))?;
    let this_box = backend.box_info().await?.map(|info| info.box_id);

    match request {
        StoreRequest::Hierarchy(ws) => Ok(StoreReply::Hierarchy(
            snapshot(&writer, *ws, this_box).await?.map(Box::new),
        )),
        // MOD-10 M4 R1 L-3: the same read, answered under the Secrets section's own name.
        StoreRequest::SecretsTree(ws) => Ok(StoreReply::SecretsTree(
            snapshot(&writer, *ws, this_box).await?.map(Box::new),
        )),
        StoreRequest::CreateWorkspace {
            slug,
            name,
            description,
        } => {
            let created_by = backend.this_user().await?;
            let workspace = writer
                .create_workspace(NewWorkspace {
                    id: WorkspaceId::new(),
                    slug: slug.clone(),
                    name: name.clone(),
                    description: description.clone(),
                    created_by,
                })
                .await?;
            reread(&writer, workspace.id, this_box).await
        }
        StoreRequest::UpdateWorkspace {
            id,
            expected,
            patch,
        } => {
            let outcome = writer
                .update_workspace(*id, *expected, patch.clone())
                .await?;
            cas(&writer, *id, this_box, &outcome).await
        }
        StoreRequest::SetWorkspaceRoot { id, path } => {
            // The box first: it is an `Option` already in hand, and a box with no row is refused
            // whatever the path says — paying `canonical`'s `spawn_blocking` stat to answer with
            // the *path's* refusal would both cost a blocking call and name the wrong problem.
            let box_id = box_id(this_box)?;
            let folder_path = canonical(path).await?;
            writer
                .upsert_workspace_box_path(&WorkspaceBoxPath {
                    workspace_id: *id,
                    box_id,
                    folder_path,
                    // The store's trigger stamps the column; nothing here sets `updated_at` by
                    // hand, and the value passed in is overwritten on both backends.
                    updated_at: Utc::now(),
                })
                .await?;
            reread(&writer, *id, this_box).await
        }
        StoreRequest::CreateProject {
            workspace,
            slug,
            name,
            description,
        } => {
            let created_by = backend.this_user().await?;
            let project = create_linked_project(
                &writer,
                *workspace,
                NewProject {
                    id: ProjectId::new(),
                    slug: slug.clone(),
                    name: name.clone(),
                    description: description.clone(),
                    created_by,
                },
            )
            .await?;
            // MOD-147 D6: a prefix the new project shares with the workspace's own kinds is a
            // notice, not a refusal (ANA-35 §7.5): keys then print qualified.
            let shared_prefixes = prefixes_shared_with(&writer, *workspace, project.id).await?;
            Ok(StoreReply::HierarchyJoined {
                tree: Box::new(fresh_tree(&writer, *workspace, this_box).await?),
                project: project.slug,
                shared_prefixes,
            })
        }
        StoreRequest::UpdateProject {
            id,
            expected,
            patch,
        } => {
            // Before the write: a project linked to no workspace has no tree for the reply to
            // re-read, and resolving it afterwards would answer `Failed` for a write that applied.
            // It doubles as the check that the project is linked at all.
            let ws = workspace_of(backend, *id).await?;
            let outcome = writer.update_project(*id, *expected, patch.clone()).await?;
            cas(&writer, ws, this_box, &outcome).await
        }
        // MOD-10 M4 D6: `UpdateProject`'s write with only `secret` set, answered under its own
        // name rather than as `Hierarchy`/`HierarchyStale` (blueprint A-1), and not one of
        // `REQUEST_NAMES` (A-11).
        StoreRequest::SetProjectSecretScope {
            id,
            expected,
            scope,
        } => {
            // Before the write, for `UpdateProject`'s reason above.
            let ws = workspace_of(backend, *id).await?;
            let patch = ProjectPatch {
                secret: Some(scope.clone()),
                ..ProjectPatch::default()
            };
            let outcome = match writer.update_project(*id, *expected, patch).await? {
                CasOutcome::Applied(_) => ScopeWrite::Applied,
                CasOutcome::Stale(_) => ScopeWrite::Stale,
            };
            Ok(StoreReply::SecretScopeWritten {
                project: *id,
                tree: Box::new(fresh_tree(&writer, ws, this_box).await?),
                outcome,
            })
        }
        StoreRequest::CreateRepo {
            project,
            name,
            remote_url,
            default_branch,
            is_primary,
            vcs,
        } => {
            let ws = workspace_of(backend, *project).await?;
            writer
                .create_repo(NewRepo {
                    id: RepoId::new(),
                    project_id: *project,
                    name: name.clone(),
                    remote_url: remote_url.clone(),
                    default_branch: default_branch.clone(),
                    is_primary: *is_primary,
                    vcs: *vcs,
                })
                .await?;
            reread(&writer, ws, this_box).await
        }
        StoreRequest::UpdateRepo {
            project,
            id,
            expected,
            patch,
        } => {
            let ws = workspace_of(backend, *project).await?;
            let outcome = writer.update_repo(*id, *expected, patch.clone()).await?;
            cas(&writer, ws, this_box, &outcome).await
        }
        StoreRequest::SetRepoPath {
            project,
            repo,
            path,
        } => {
            // Everything that can refuse without touching the disk, first; then the stat; then the
            // write. See `SetWorkspaceRoot` and `UpdateProject` above for the two halves of this.
            let box_id = box_id(this_box)?;
            let ws = workspace_of(backend, *project).await?;
            let local_path = canonical(path).await?;
            // MOD-145 P20: what the path holds must match the repo's kind. Review A-L3: a repo the
            // project does not list is not found, rather than written with no check.
            let vcs = writer
                .repos_with_archived(*project)
                .await?
                .into_iter()
                .find(|row| row.id == *repo)
                .map(|row| row.vcs)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "repo",
                    id: repo.to_string(),
                })?;
            // Review A-L8: a folder is told when it holds another repo's path on this box.
            let others = if vcs.is_git() {
                Vec::new()
            } else {
                backend
                    .repo_paths(box_id)
                    .await?
                    .into_iter()
                    .filter(|row| row.repo_id != *repo)
                    .map(|row| PathBuf::from(row.local_path))
                    .collect()
            };
            let hint = registration_check(vcs, path, &local_path, others).await?;
            writer
                .upsert_repo_box_path(&RepoBoxPath {
                    repo_id: *repo,
                    box_id,
                    local_path,
                    updated_at: Utc::now(),
                })
                .await?;
            Ok(StoreReply::HierarchyPathSet {
                tree: Box::new(fresh_tree(&writer, ws, this_box).await?),
                hint,
            })
        }
        StoreRequest::ArchiveRepo {
            project,
            id,
            expected,
            successor,
        } => {
            // Before the write, for `UpdateProject`'s reason above.
            let ws = workspace_of(backend, *project).await?;
            let outcome = writer.archive_repo(*id, *expected, *successor).await?;
            cas(&writer, ws, this_box, &outcome).await
        }
        StoreRequest::DeleteReach(target) => Ok(StoreReply::DeleteReach(
            writer.delete_reach(*target).await?.map(Box::new),
        )),
        StoreRequest::DeleteWorkspace(id) => {
            let reach = writer.delete_workspace(*id).await?;
            // The workspace takes its scope row with it (MOD-147 A1): a project, with its kinds,
            // templates, items and documents, all in per-project mirror tables that no refresh
            // pass empties. So the mirror is rebuilt exactly as for `DeleteProject` (D10).
            Ok(StoreReply::Deleted {
                target: DeleteTarget::Workspace(*id),
                reach: Box::new(reach),
                mirror: rebuild_mirror(backend).await,
            })
        }
        StoreRequest::DeleteProject(id) => {
            let reach = writer.delete_project(*id).await?;
            Ok(StoreReply::Deleted {
                target: DeleteTarget::Project(*id),
                reach: Box::new(reach),
                mirror: rebuild_mirror(backend).await,
            })
        }
        StoreRequest::InferRepoPaths(ws) => infer(backend, &writer, *ws, this_box, home).await,
        other => Err(StoreError::Backend(format!(
            "not a hierarchy request: {}",
            other.name()
        ))),
    }
}

/// `new`, created and linked into `workspace` one past its highest position (factored out of
/// `CreateProject`'s arm for MOD-116 M3 D6, which registers a project the same way).
///
/// # Errors
/// Whatever the seam reports. Two seam calls rather than one transaction:
/// `upsert_workspace_project` is the seam's linker and this milestone adds no seam method, so a
/// failure between them leaves an unlinked project; a caller that must not keep it deletes
/// `new.id` (MOD-116 M3 does).
pub(crate) async fn create_linked_project(
    writer: &Writer,
    workspace: WorkspaceId,
    new: NewProject,
) -> Result<Project> {
    let project = writer.create_project(new).await?;
    let links = writer.workspace_projects(workspace).await?;
    // One past the highest, not the count: a middle project that was deleted leaves `[0, 2]`,
    // where `links.len()` is `2` and `workspace_project` has no unique on `position` to catch the
    // collision (`0001_init.sql:161-166`).
    let position = links
        .iter()
        .map(|link| link.position)
        .max()
        .map_or(0, |highest| highest.saturating_add(1));
    writer
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: workspace,
            project_id: project.id,
            position,
        })
        .await?;
    Ok(project)
}

/// MOD-147 D6: `project`'s kind prefixes that a kind of `workspace`'s scope row also uses, in
/// `project`'s kind order; empty when the workspace has no scope row.
async fn prefixes_shared_with(
    writer: &Writer,
    workspace: WorkspaceId,
    project: ProjectId,
) -> Result<Vec<String>> {
    let Some(scope) = writer.scope_project(workspace).await? else {
        return Ok(Vec::new());
    };
    let own: Vec<String> = writer
        .item_kinds(scope)
        .await?
        .into_iter()
        .map(|kind| kind.prefix)
        .collect();
    Ok(writer
        .item_kinds(project)
        .await?
        .into_iter()
        .map(|kind| kind.prefix)
        .filter(|prefix| own.contains(prefix))
        .collect())
}

/// The tree as it is now, for a write that applied. A workspace that vanished between the write
/// and this read is a [`StoreError::NotFound`] rather than a `Hierarchy(None)`: the write just
/// succeeded against it.
async fn reread(writer: &Writer, ws: WorkspaceId, this_box: Option<BoxId>) -> Result<StoreReply> {
    Ok(StoreReply::Hierarchy(Some(Box::new(
        fresh_tree(writer, ws, this_box).await?,
    ))))
}

/// A compare-and-set outcome as a reply: `Applied` answers the fresh tree, `Stale` answers the
/// same tree under [`StoreReply::HierarchyStale`] so the editor reloads and retries by hand (D7).
///
/// The worker re-reads rather than handing the section the single row `Stale` carries: the section
/// renders a tree, and a row patched in locally would be a second source of truth.
async fn cas<T>(
    writer: &Writer,
    ws: WorkspaceId,
    this_box: Option<BoxId>,
    outcome: &CasOutcome<T>,
) -> Result<StoreReply> {
    let tree = Box::new(fresh_tree(writer, ws, this_box).await?);
    Ok(match outcome {
        CasOutcome::Applied(_) => StoreReply::Hierarchy(Some(tree)),
        CasOutcome::Stale(_) => StoreReply::HierarchyStale(tree),
    })
}

/// The tree for a write, or [`StoreError::NotFound`] when the workspace vanished under it: the
/// write was just made against it, so `None` is not an answer. The one place that refusal is
/// built: `reread`, `cas` and `infer` all re-read through here (CLEAN-8 #6).
async fn fresh_tree(
    writer: &Writer,
    ws: WorkspaceId,
    this_box: Option<BoxId>,
) -> Result<HierarchySnapshot> {
    snapshot(writer, ws, this_box)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "workspace",
            id: ws.to_string(),
        })
}

/// This box's id, or the refusal a path write gets on a box with no row.
pub(crate) fn box_id(this_box: Option<BoxId>) -> Result<BoxId> {
    this_box.ok_or_else(|| StoreError::NotFound {
        entity: "box",
        id: "(this box)".to_owned(),
    })
}

/// The guard of D8, off the async task: `canonical_root` is `std::fs` and may block on a cold
/// mount, and this is the first `spawn_blocking` in `crates/htui/src`.
///
/// A refusal becomes a [`StoreError::Constraint`], so it reaches the status line as
/// ``set_repo_path: constraint violated: `/x` is a link to nothing``.
///
/// A canonical path that is not UTF-8 is a refusal of the same shape rather than a
/// `to_string_lossy` that stores a string naming nothing on disk. What was typed is a `String` and
/// so always UTF-8; only what a link resolves to can get here, and the sentence names the path as
/// typed — never the target (`R-BOX-4`).
pub(crate) async fn canonical(path: &str) -> Result<String> {
    let typed = path.to_owned();
    let resolved = tokio::task::spawn_blocking({
        let typed = typed.clone();
        move || canonical_root(Path::new(&typed))
    })
    .await
    .map_err(|err| StoreError::Backend(err.to_string()))?
    .map_err(|refusal| StoreError::Constraint(refusal.to_string()))?;
    resolved.into_os_string().into_string().map_err(|_| {
        StoreError::Constraint(format!(
            "`{typed}` resolves to a path that is not valid UTF-8"
        ))
    })
}

/// MOD-145 P20: a git repo's path that does not open as a repository; names the path as typed.
#[must_use]
pub fn not_a_git_repository(typed: &str) -> String {
    format!("`{typed}` is not a git repository: run `git init` there or register it as a folder")
}

/// MOD-145 review A-L4: a git repo's path holding a `.git` that does not open; names the path as
/// typed, then why it does not open.
#[must_use]
pub fn git_does_not_open(typed: &str, reason: &str) -> String {
    format!("`{typed}` holds `.git` but does not open as a git repository: {reason}")
}

/// MOD-145 P20: the hint a folder whose path holds `.git` is stored with; names the path as typed.
#[must_use]
pub fn folder_holds_git(typed: &str) -> String {
    format!("`{typed}` holds `.git`: register it as a git repo to get worktrees and commits")
}

/// MOD-145 review A-L8: the hint a folder holding a git checkout below its top is stored with;
/// names the path as typed.
#[must_use]
pub fn folder_holds_nested_git(typed: &str) -> String {
    format!(
        "`{typed}` holds a git checkout below it: register that checkout as a git repo of its own"
    )
}

/// MOD-145 review A-L8: the hint a folder holding the path another repo is registered at on this
/// box is stored with; names the path as typed.
#[must_use]
pub fn folder_holds_registered_repo(typed: &str) -> String {
    format!(
        "`{typed}` holds the path another repo is registered at on this box: a run here can change its files"
    )
}

/// What [`registration_check`] found on disk.
enum Registration {
    /// A git repo's path opens, or a folder's holds nothing to say about.
    Fine,
    /// A git repo's path holds no `.git`.
    NotGit,
    /// A git repo's path holds a `.git` that does not open; why, as `gix` says it.
    Unopenable(String),
    /// A folder's hint.
    Hint(fn(&str) -> String),
}

/// MOD-145 P20, off the async task (`gix::open`, a stat and a walk are `std::fs`): a git repo's
/// canonical `path` must open as a repository, else [`not_a_git_repository`] (no `.git`) or
/// [`git_does_not_open`] (review A-L4) as a [`StoreError::Constraint`]. A folder's is accepted,
/// with [`folder_holds_git`] when it holds `.git`, else [`folder_holds_registered_repo`] when one
/// of `others` (the other repos' paths on this box, canonical) is inside it, else
/// [`folder_holds_nested_git`] when a checkout is below it (review A-L8). `typed` is what the
/// sentences name (`R-BOX-4`).
async fn registration_check(
    vcs: Vcs,
    typed: &str,
    path: &str,
    others: Vec<PathBuf>,
) -> Result<Option<String>> {
    let canonical = path.to_owned();
    let path = PathBuf::from(path);
    let found = tokio::task::spawn_blocking(move || match vcs {
        Vcs::Git => match htui_orch::isolate::git::open(&path) {
            Ok(_) => Registration::Fine,
            Err(_) if !path.join(".git").exists() => Registration::NotGit,
            Err(err) => Registration::Unopenable(err.to_string()),
        },
        Vcs::Folder => {
            if path.join(".git").exists() {
                Registration::Hint(folder_holds_git)
            } else if others.iter().any(|other| other.starts_with(&path)) {
                Registration::Hint(folder_holds_registered_repo)
            } else if !htui_orch::infer::find_checkouts(&path).checkouts.is_empty() {
                Registration::Hint(folder_holds_nested_git)
            } else {
                Registration::Fine
            }
        }
    })
    .await
    .map_err(|err| StoreError::Backend(err.to_string()))?;
    match found {
        Registration::Fine => Ok(None),
        Registration::NotGit => Err(StoreError::Constraint(not_a_git_repository(typed))),
        // The reason names the canonical path; the sentence names only what was typed.
        Registration::Unopenable(reason) => Err(StoreError::Constraint(git_does_not_open(
            typed,
            &reason.replace(&canonical, typed),
        ))),
        Registration::Hint(hint) => Ok(Some(hint(typed))),
    }
}

/// Rebuilds the mirror after a delete whose rows the refresher cannot drop (D10).
///
/// The rows are gone before this runs, so a failed rebuild is reported *inside* a successful
/// reply rather than turning the delete into a `Failed` that claims nothing happened.
pub(crate) async fn rebuild_mirror(backend: &Backend) -> MirrorAfterDelete {
    match backend.cache() {
        Some(cache) => match cache.rebuild().await {
            Ok(()) => MirrorAfterDelete::Rebuilt,
            Err(err) => MirrorAfterDelete::Failed(err.to_string()),
        },
        None => MirrorAfterDelete::NoMirror,
    }
}

/// Which workspace a project belongs to.
///
/// The seam has **no reverse reader** — no `workspace_of(project)` and no `repo(id)` — so this
/// resolves it from [`Backend::workspaces`], which already carries every workspace with its
/// `ProjectRef`s. A project linked into two workspaces resolves to the first by name; the section
/// always passes the scope's own workspace for the requests where that would be visible, so the
/// ambiguity only ever picks which tree a reply re-reads.
///
/// A workspace's scope row joins no workspace (MOD-147), so it is in no `ProjectRef` list: with no
/// membership match, the project's own `owner_workspace_id` answers (D9).
async fn workspace_of(backend: &Backend, project: ProjectId) -> Result<WorkspaceId> {
    let member = backend
        .workspaces()
        .await?
        .into_iter()
        .find(|summary| summary.projects.iter().any(|row| row.project_id == project))
        .map(|summary| summary.workspace_id);
    let owner = match member {
        Some(ws) => Some(ws),
        None => backend
            .project(project)
            .await?
            .and_then(|row| row.owner_workspace_id),
    };
    owner.ok_or_else(|| StoreError::NotFound {
        entity: "workspace_project",
        id: project.to_string(),
    })
}

/// `InferRepoPaths` (MOD-7 milestone 4, PRD D5, plan D114, D116, D124): this box's filesystem,
/// this box's rows, this workspace only.
///
/// The box first, then the tree, then this box's root, canonicalised (a legacy link row walks its
/// target): the row's `folder_path`, else the default `<home>/workspaces/<slug>` (MOD-147 D8,
/// [`workspace_root`]). With no root — no row and no home, no row and a slug that is not one plain
/// name, or a default folder that does not resolve — the answer is `root: None` and nothing is
/// walked; a *row* that no longer resolves is still refused. With every repo already set, nothing
/// is walked either. Otherwise one `find_checkouts` under `spawn_blocking`, then per repo without a
/// row, in tree order: `choose` against the paths already held on this box (each row as stored and
/// as it resolves), `canonical` of the chosen path, and `infer_repo_box_path`. A path this pass
/// writes is held for every later repo. A truncated scan infers nothing. The reply is the re-read
/// tree and the report.
async fn infer(
    backend: &Backend,
    writer: &Writer,
    ws: WorkspaceId,
    this_box: Option<BoxId>,
    home: Option<&Path>,
) -> Result<StoreReply> {
    let box_id = box_id(this_box)?;
    let tree = fresh_tree(writer, ws, this_box).await?;
    let no_root = |tree: HierarchySnapshot| StoreReply::RepoPathsInferred {
        tree: Box::new(tree),
        report: InferReport {
            root: None,
            truncated: false,
            repos: Vec::new(),
        },
    };
    let root = match &tree.folder_path {
        // A root that no longer resolves is a `Constraint`, which the status line reads as
        // `infer_repo_paths: constraint violated: …`.
        Some(row) => canonical(&row.folder_path).await?,
        // MOD-147 D8: the default folder. Absent (or not a usable directory) is the ordinary
        // state of a box rather than an error: nothing is walked.
        None => {
            let Some(folder) = workspace_root(&tree, home) else {
                return Ok(no_root(tree));
            };
            let Some(folder) = folder.to_str() else {
                return Ok(no_root(tree));
            };
            match canonical(folder).await {
                Ok(root) => root,
                Err(StoreError::Constraint(_)) => return Ok(no_root(tree)),
                Err(err) => return Err(err),
            }
        }
    };

    // MOD-106: an archived repo is out of every scope, so it is neither walked for nor reported.
    let entries: Vec<&RepoEntry> = tree
        .projects
        .iter()
        .flat_map(|entry| entry.repos.iter())
        .filter(|entry| entry.repo.is_live())
        .collect();
    // Walk only when some git repo has no row here: a workspace whose repos are all set answers
    // without touching the disk, and a folder is never walked for (MOD-145 P19).
    let mut walk = if entries
        .iter()
        .all(|entry| entry.local_path.is_some() || !entry.repo.vcs.is_git())
    {
        None
    } else {
        // Every live repo's row on this box, not only this workspace's: a checkout another repo
        // already owns is never a candidate. Review A-L5: an archived repo owns nothing.
        let mut rows = backend.repo_paths(box_id).await?;
        let archived = archived_repos(backend, writer, &tree, &rows).await?;
        rows.retain(|row| !archived.contains(&row.repo_id));
        let (scan, held) = tokio::task::spawn_blocking({
            let root = PathBuf::from(&root);
            move || {
                // Each row as stored and as it resolves: a legacy row stored as a link (before
                // F-102) names a checkout the walk yields by its target, and must hold it too.
                let mut held = BTreeSet::new();
                for row in rows {
                    let raw = PathBuf::from(row.local_path);
                    if let Ok(resolved) = canonical_root(&raw) {
                        held.insert(resolved);
                    }
                    held.insert(raw);
                }
                (htui_orch::infer::find_checkouts(&root), held)
            }
        })
        .await
        .map_err(|err| StoreError::Backend(err.to_string()))?;
        Some((scan, held))
    };

    let truncated = walk.as_ref().is_some_and(|(scan, _)| scan.truncated);
    let mut repos = Vec::with_capacity(entries.len());
    for entry in entries {
        let outcome = match &mut walk {
            // MOD-145 P19: a folder without a row here is set by hand.
            _ if entry.local_path.is_none() && !entry.repo.vcs.is_git() => InferOutcome::Folder,
            // D134: sequentially, in tree order, so a path written for one repo is held for the
            // next. A truncated scan writes nothing.
            Some((scan, held)) if entry.local_path.is_none() => {
                if scan.truncated {
                    InferOutcome::ScanTruncated
                } else {
                    infer_one(writer, &entry.repo, box_id, &scan.checkouts, held).await?
                }
            }
            // A row on this box before the pass; with no walk at all, every repo had one.
            _ => InferOutcome::AlreadySet,
        };
        repos.push(RepoInference {
            repo: entry.repo.id,
            name: entry.repo.name.clone(),
            outcome,
        });
    }

    let fresh = fresh_tree(writer, ws, this_box).await?;
    Ok(StoreReply::RepoPathsInferred {
        tree: Box::new(fresh),
        report: InferReport {
            root: Some(root),
            truncated,
            repos,
        },
    })
}

/// Review A-L5: the archived repos among `rows`' owners. The tree answers for its own workspace's;
/// only a row it does not know sends a read of every other project's repos (the seam has no
/// `repo(id)`), and a row whose repo no workspace lists counts as live.
async fn archived_repos(
    backend: &Backend,
    writer: &Writer,
    tree: &HierarchySnapshot,
    rows: &[RepoBoxPath],
) -> Result<BTreeSet<RepoId>> {
    let mut archived: BTreeSet<RepoId> = BTreeSet::new();
    let mut known: BTreeSet<RepoId> = BTreeSet::new();
    let mut read: BTreeSet<ProjectId> = BTreeSet::new();
    for entry in &tree.projects {
        read.insert(entry.project.id);
        for repo in &entry.repos {
            known.insert(repo.repo.id);
            if !repo.repo.is_live() {
                archived.insert(repo.repo.id);
            }
        }
    }
    if rows.iter().all(|row| known.contains(&row.repo_id)) {
        return Ok(archived);
    }
    for summary in backend.workspaces().await? {
        for project in summary.projects {
            if !read.insert(project.project_id) {
                continue;
            }
            for repo in writer.repos_with_archived(project.project_id).await? {
                if !repo.is_live() {
                    archived.insert(repo.id);
                }
            }
        }
    }
    Ok(archived)
}

/// One repo without a row on this box: `choose`, `canonical` of the chosen path, then the
/// insert-if-absent write (plan D116). A refusal, by the guard or by the store's constraints, is
/// the repo's outcome rather than the request's; any other error fails the request.
async fn infer_one(
    writer: &Writer,
    repo: &Repo,
    box_id: BoxId,
    checkouts: &[Checkout],
    held: &mut BTreeSet<PathBuf>,
) -> Result<InferOutcome> {
    let (path, by) = match htui_orch::infer::choose(repo, checkouts, held) {
        Choice::NoMatch => return Ok(InferOutcome::NoMatch),
        Choice::Ambiguous { candidates } => return Ok(InferOutcome::Ambiguous { candidates }),
        Choice::Inferred { path, by } => (path, by),
    };
    let Some(found) = path.to_str() else {
        return Ok(InferOutcome::Refused(
            "the checkout's path is not valid UTF-8".to_owned(),
        ));
    };
    // The same guard `SetRepoPath` runs (F-102): the walk never follows a link, so this is the
    // path as found, and a refusal names it and never a target.
    let local_path = match canonical(found).await {
        Ok(local_path) => local_path,
        Err(StoreError::Constraint(message)) => return Ok(InferOutcome::Refused(message)),
        Err(err) => return Err(err),
    };
    let written = writer
        .infer_repo_box_path(&RepoBoxPath {
            repo_id: repo.id,
            box_id,
            local_path: local_path.clone(),
            // The store's trigger stamps the column, as for every other path write.
            updated_at: Utc::now(),
        })
        .await;
    match written {
        Ok(true) => {
            held.insert(path);
            held.insert(PathBuf::from(&local_path));
            Ok(InferOutcome::Inferred {
                path: local_path,
                by,
            })
        }
        // A row landed between the tree read and this insert, a manual write most likely: it wins.
        Ok(false) => Ok(InferOutcome::AlreadySet),
        Err(StoreError::Constraint(message)) => Ok(InferOutcome::Refused(message)),
        Err(err) => Err(err),
    }
}

/// The fourteen request names, in [`StoreRequest`] order.
///
/// [`StoreRequest::name`]'s arms and the section's
/// `Failed` match both read from here, so a
/// fifteenth request cannot be named in one place and matched in the other.
pub const REQUEST_NAMES: [&str; 14] = [
    "hierarchy",
    "create_workspace",
    "update_workspace",
    "set_workspace_root",
    "create_project",
    "update_project",
    "create_repo",
    "update_repo",
    "set_repo_path",
    "delete_reach",
    "delete_workspace",
    "delete_project",
    "infer_repo_paths",
    "archive_repo",
];

/// Every count of a [`DeleteReach`] with the words the warning pane uses for one and for any
/// other number (MOD-83: `1 link`, never `1 links`), in the struct's **field order**
/// (`htui-core`'s `store::traits`).
///
/// The destructuring carries no `..`, and the array's length is written out: a field added to
/// [`DeleteReach`] fails to compile here rather than being silently left out of a warning that
/// claims to list everything a delete removes (the zero-omission rule, PRD D13). Shared by
/// [`reach_parts`] and [`reach_totals`] so the two cannot disagree about what they counted.
fn labelled(reach: &DeleteReach) -> [(u64, &'static str, &'static str); 33] {
    let DeleteReach {
        workspace_links,
        workspace_box_paths,
        items,
        item_key_counters,
        item_kinds,
        step_graphs,
        phases,
        phase_agents,
        prompt_templates,
        repos,
        repo_box_paths,
        skill_bindings,
        runs,
        run_steps,
        session_events,
        run_step_commits,
        run_step_trees,
        command_runs,
        notes,
        revisions,
        links,
        documents,
        document_links,
        requirement_specs,
        requirement_areas,
        requirement_key_counters,
        requirement_child_counters,
        requirements,
        requirement_revisions,
        item_requirements,
        memory_entries,
        memory_revisions,
        run_plans,
    } = *reach;
    [
        (workspace_links, "workspace link", "workspace links"),
        (workspace_box_paths, "box root path", "box root paths"),
        (items, "item", "items"),
        (item_key_counters, "key counter", "key counters"),
        (item_kinds, "kind", "kinds"),
        (step_graphs, "graph", "graphs"),
        (phases, "phase", "phases"),
        (phase_agents, "phase agent", "phase agents"),
        (prompt_templates, "template", "templates"),
        (repos, "repo", "repos"),
        (repo_box_paths, "repo path", "repo paths"),
        (skill_bindings, "skill binding", "skill bindings"),
        (runs, "run", "runs"),
        (run_steps, "run step", "run steps"),
        (session_events, "session event", "session events"),
        (run_step_commits, "run step commit", "run step commits"),
        (run_step_trees, "run step tree", "run step trees"),
        (command_runs, "command run", "command runs"),
        (notes, "note", "notes"),
        (revisions, "revision", "revisions"),
        (links, "link", "links"),
        (documents, "document", "documents"),
        (document_links, "document link", "document links"),
        (requirement_specs, "requirement spec", "requirement specs"),
        (requirement_areas, "requirement area", "requirement areas"),
        (
            requirement_key_counters,
            "requirement key counter",
            "requirement key counters",
        ),
        (
            requirement_child_counters,
            "requirement child counter",
            "requirement child counters",
        ),
        (requirements, "requirement", "requirements"),
        (
            requirement_revisions,
            "requirement revision",
            "requirement revisions",
        ),
        (item_requirements, "citation", "citations"),
        (memory_entries, "memory entry", "memory entries"),
        (memory_revisions, "memory revision", "memory revisions"),
        (run_plans, "run plan", "run plans"),
    ]
}

/// One `"{n} {label}"` per **non-zero** count, in [`DeleteReach`] field order, singular for one
/// ([`plural`]).
///
/// A zero is omitted rather than printed: the pane lists what a delete takes, and "0 runs" is not
/// something being taken.
#[must_use]
pub fn reach_parts(reach: &DeleteReach) -> Vec<String> {
    labelled(reach)
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
        .map(|(count, one, many)| plural(usize::try_from(count).unwrap_or(usize::MAX), one, many))
        .collect()
}

/// The headline of a workspace delete's warning (MOD-147 A1; MOD-116 M3 D10 moved it here so the
/// Workspaces tab and Settings › Hierarchy say the same words): its project links and box root
/// paths, then everything else the delete takes with it, named as a project delete names them.
#[must_use]
pub fn workspace_delete_warning(slug: &str, reach: &DeleteReach) -> String {
    let mut headline = format!(
        "This deletes workspace `{slug}`: {} and {}. Its projects survive and stay reachable from other workspaces.",
        plural(
            usize::try_from(reach.workspace_links).unwrap_or(usize::MAX),
            "project link",
            "project links"
        ),
        plural(
            usize::try_from(reach.workspace_box_paths).unwrap_or(usize::MAX),
            "box root path",
            "box root paths"
        ),
    );
    // MOD-147 A1: the rest of the reach goes with the workspace, named as a project delete
    // names them: everything its scope row owns, summed with the workspace's own
    // workspace-scoped graphs (their step graphs, phases and phase agents). Only the two
    // counts above are left out here, rather than said twice.
    let owned = reach_parts(&DeleteReach {
        workspace_links: 0,
        workspace_box_paths: 0,
        ..*reach
    });
    if !owned.is_empty() {
        headline.push_str(&format!(" Gone for good with it: {}.", owned.join(", ")));
    }
    headline
}

/// `(rows, tables)`: the sum of every count and how many of them are non-zero.
#[must_use]
pub fn reach_totals(reach: &DeleteReach) -> (u64, usize) {
    let counts = labelled(reach);
    let rows = counts.iter().map(|(count, _, _)| *count).sum();
    let tables = counts.iter().filter(|(count, _, _)| *count > 0).count();
    (rows, tables)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use chrono::Utc;
    use htui_core::fixtures::ids;
    use std::path::{Path, PathBuf};

    use htui_core::model::{BoxId, RepoBoxPath, WorkspaceBoxPath};
    use htui_core::store::{DeleteReach, MemStore, StoreError, WriteStore};
    use htui_orch::infer::Checkout;
    use htui_store::Backend;

    use super::{
        InferOutcome, box_id, infer_one, labelled, reach_parts, reach_totals, snapshot,
        workspace_delete_warning, workspace_root,
    };
    use crate::store_worker::{StoreRequest, serve};

    /// A path write on a box with no row is refused by name rather than stored under a nil id.
    /// There is no backend this is reachable from in a test — a `MemStore` either has a
    /// `this_box` or has no `box` row for a path to reference either way — so the refusal is
    /// pinned here, where the worker builds it.
    #[test]
    fn a_box_without_a_row_cannot_set_a_path() {
        assert_eq!(box_id(Some(BoxId::default())), Ok(BoxId::default()));
        assert_eq!(
            box_id(None),
            Err(StoreError::NotFound {
                entity: "box",
                id: "(this box)".to_owned(),
            })
        );
        assert_eq!(
            box_id(None).unwrap_err().to_string(),
            "box `(this box)` not found"
        );
    }

    /// A row that lands between the tree read and `infer_one`'s insert — a manual write, most
    /// likely — wins: the insert-if-absent answers `Ok(false)`, the repo is `AlreadySet`, the row
    /// keeps the typed path, and nothing is held for a later repo (plan D116). Reached only by a
    /// race through `InferRepoPaths`, so it is pinned here by calling `infer_one` after the row.
    #[tokio::test]
    async fn a_row_that_lands_before_the_insert_is_already_set_and_kept() {
        let backend = Backend::memory(MemStore::demo());
        let writer = backend.writer().expect("a memory backend writes");
        let _ = serve(
            &backend,
            &StoreRequest::CreateRepo {
                project: ids::PROJECT_VULKAN,
                name: "core".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
                is_primary: false,
                vcs: htui_core::model::Vcs::Git,
            },
        )
        .await;
        let repo = writer
            .repos(ids::PROJECT_VULKAN)
            .await
            .expect("the repos read")
            .into_iter()
            .find(|repo| repo.name == "core")
            .expect("`core` was created");
        let dir = tempfile::tempdir().expect("a throwaway root");
        let found = dir.path().join("core");
        let typed = dir.path().join("typed");
        std::fs::create_dir(&found).expect("the checkout's directory");
        std::fs::create_dir(&typed).expect("the typed directory");
        let typed = typed.display().to_string();
        writer
            .upsert_repo_box_path(&RepoBoxPath {
                repo_id: repo.id,
                box_id: ids::BOX,
                local_path: typed.clone(),
                updated_at: Utc::now(),
            })
            .await
            .expect("the manual row is written");
        let checkouts = [Checkout {
            path: found,
            name: "core".to_owned(),
            remote_keys: Vec::new(),
        }];
        let mut held = BTreeSet::new();

        let outcome = infer_one(&writer, &repo, ids::BOX, &checkouts, &mut held)
            .await
            .expect("a lost race is an outcome, not an error");

        assert_eq!(outcome, InferOutcome::AlreadySet);
        assert!(
            held.is_empty(),
            "a path this pass did not write holds nothing: {held:?}"
        );
        let rows = writer.repo_box_paths(repo.id).await.expect("the rows read");
        assert_eq!(
            rows.iter()
                .map(|row| row.local_path.as_str())
                .collect::<Vec<_>>(),
            vec![typed.as_str()],
            "the manual row is untouched"
        );
    }

    /// MOD-147 D8: this box's row wins; without one the folder is `<home>/workspaces/<slug>`, and
    /// with neither there is none.
    #[tokio::test]
    async fn workspace_root_prefers_the_row_then_the_default_under_home() {
        let store = MemStore::demo();
        let mut tree = snapshot(&store, ids::WORKSPACE_GRAPHICS, Some(ids::BOX))
            .await
            .expect("the store answers")
            .expect("the demo has Graphics");
        let home = Path::new("/home/someone");
        assert_eq!(
            workspace_root(&tree, Some(home)),
            Some(PathBuf::from("/home/someone/workspaces/graphics"))
        );
        assert_eq!(workspace_root(&tree, None), None);

        // R1 M1: a slug that is not one plain name never becomes a folder — no escape from
        // `<home>/workspaces`, and `infer` then walks nothing.
        let slug = std::mem::replace(&mut tree.workspace.slug, "../escape".to_owned());
        assert_eq!(workspace_root(&tree, Some(home)), None);
        tree.workspace.slug = slug;

        tree.folder_path = Some(WorkspaceBoxPath {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            box_id: ids::BOX,
            folder_path: "/srv/graphics".to_owned(),
            updated_at: Utc::now(),
        });
        for home in [Some(home), None] {
            assert_eq!(
                workspace_root(&tree, home),
                Some(PathBuf::from("/srv/graphics"))
            );
        }
    }

    /// Zeros are dropped and what is left reads in the struct's field order, not in the order the
    /// warning happens to mention them.
    #[test]
    fn reach_parts_omits_zeros_and_keeps_field_order() {
        let reach = DeleteReach {
            items: 12,
            phases: 15,
            documents: 2,
            ..DeleteReach::default()
        };
        assert_eq!(
            reach_parts(&reach),
            vec![
                "12 items".to_owned(),
                "15 phases".to_owned(),
                "2 documents".to_owned()
            ]
        );
        assert!(reach_parts(&DeleteReach::default()).is_empty());
    }

    /// MOD-38 (blueprint F1): the six requirement tables a project delete cascades are named in
    /// the warning, after `documents` and in field order, with `item_requirement` read as
    /// citations. MOD-149's `requirement_child_counter` follows the key counters.
    #[test]
    fn reach_parts_names_the_requirement_tables() {
        let reach = DeleteReach {
            items: 12,
            documents: 2,
            requirement_specs: 1,
            requirement_areas: 2,
            requirement_key_counters: 2,
            requirement_child_counters: 1,
            requirements: 3,
            requirement_revisions: 4,
            item_requirements: 6,
            ..DeleteReach::default()
        };
        assert_eq!(
            reach_parts(&reach),
            vec![
                "12 items".to_owned(),
                "2 documents".to_owned(),
                "1 requirement spec".to_owned(),
                "2 requirement areas".to_owned(),
                "2 requirement key counters".to_owned(),
                "1 requirement child counter".to_owned(),
                "3 requirements".to_owned(),
                "4 requirement revisions".to_owned(),
                "6 citations".to_owned(),
            ]
        );
        assert_eq!(reach_totals(&reach), (33, 9));
    }

    /// MOD-115 M3 RV2 (MOD-83): one of a thing reads singular (`1 workspace link`, `1 link`),
    /// through `kit::label::plural`; every label has a singular of its own.
    #[test]
    fn reach_parts_say_one_in_the_singular() {
        for (_, one, many) in labelled(&DeleteReach::default()) {
            assert_ne!(one, many, "`{many}` has a singular");
            assert!(!one.ends_with('s'), "`{one}` reads as one");
        }
        let reach = DeleteReach {
            workspace_links: 1,
            links: 1,
            phases: 2,
            ..DeleteReach::default()
        };
        assert_eq!(
            reach_parts(&reach),
            vec![
                "1 workspace link".to_owned(),
                "2 phases".to_owned(),
                "1 link".to_owned()
            ]
        );
    }

    /// MOD-163 plan D8: a project delete's memory entries and their revisions are named in the
    /// warning, last and in field order.
    #[test]
    fn reach_parts_names_the_memory_tables() {
        let reach = DeleteReach {
            documents: 2,
            memory_entries: 3,
            memory_revisions: 5,
            ..DeleteReach::default()
        };
        assert_eq!(
            reach_parts(&reach),
            vec![
                "2 documents".to_owned(),
                "3 memory entries".to_owned(),
                "5 memory revisions".to_owned(),
            ]
        );
        assert_eq!(reach_totals(&reach), (10, 3));
    }

    /// MOD-139 plan D5: a project delete's run plans are named in the warning, last and in field
    /// order.
    #[test]
    fn reach_parts_names_the_run_plans() {
        let reach = DeleteReach {
            runs: 1,
            run_steps: 4,
            run_plans: 2,
            ..DeleteReach::default()
        };
        assert_eq!(
            reach_parts(&reach),
            vec![
                "1 run".to_owned(),
                "4 run steps".to_owned(),
                "2 run plans".to_owned(),
            ]
        );
        assert_eq!(reach_totals(&reach), (7, 3));
    }

    #[test]
    fn reach_totals_counts_rows_and_tables() {
        let reach = DeleteReach {
            items: 12,
            phases: 15,
            documents: 2,
            ..DeleteReach::default()
        };
        assert_eq!(reach_totals(&reach), (29, 3));
        assert_eq!(reach_totals(&DeleteReach::default()), (0, 0));
    }

    /// MOD-116 M3 D10: the headline Settings › Hierarchy drew is the one the Workspaces tab
    /// draws, word for word (`a_workspace_delete_names_what_its_scope_row_takes` pins it on
    /// screen).
    #[test]
    fn the_workspace_delete_warning_reads_as_before() {
        let reach = DeleteReach {
            workspace_links: 1,
            items: 1,
            item_kinds: 1,
            step_graphs: 1,
            phases: 2,
            prompt_templates: 10,
            documents: 1,
            ..DeleteReach::default()
        };
        assert_eq!(
            workspace_delete_warning("graphics", &reach),
            "This deletes workspace `graphics`: 1 project link and 0 box root paths. Its projects \
             survive and stay reachable from other workspaces. Gone for good with it: 1 item, 1 \
             kind, 1 graph, 2 phases, 10 templates, 1 document."
        );
        let bare = DeleteReach {
            workspace_links: 2,
            workspace_box_paths: 1,
            ..DeleteReach::default()
        };
        assert_eq!(
            workspace_delete_warning("graphics", &bare),
            "This deletes workspace `graphics`: 2 project links and 1 box root path. Its projects \
             survive and stay reachable from other workspaces."
        );
    }
}
