//! The Workspaces tab's overview (MOD-116 M1 D7, `R-TUI-14`): one worker-assembled read per
//! event, never per frame, as the Settings hierarchy's snapshot is.
//!
//! [`serve`] answers [`StoreRequest::WorkspaceOverview`] through the writer: the workspace's
//! tree ([`hierarchy::snapshot`]), this box's folder ([`hierarchy::workspace_root`]), the latest
//! `goals` owner document of its scope row, its run counts (the tally of its unfinished runs and
//! its stop row, as [`WorkspaceRunCounts`]), the default target its scope row names or inherits,
//! and per project the items by state, the running runs and the rows waiting on a person (the
//! rows the header's `⚠ n waiting` counts), and its stop report ([`stop_report::report`], MOD-116
//! M2 D5), and its components (MOD-117 M2 D13). Offline there is no writer and the read is
//! refused with `DATABASE_UNREACHABLE`: neither `workspace_stop` nor `component` is mirrored.
//!
//! MOD-116 M2 D4: [`serve`] also answers the two writes, [`StoreRequest::StopWorkspaces`] and
//! [`StoreRequest::ResumeWorkspace`], through the writer as this user at the worker's clock, each
//! target re-read against the stop row its question was decided on
//! ([`stop_report::write_stop`], [`stop_report::write_resume`]); offline they are refused before
//! any write. A stop target whose write fails is told as [`StopWrite::Failed`] and the next one
//! is still written (R1 F1), unless the store was lost: then it and every untried target are
//! `Failed` and the reply carries the loss (MOD-116 M3 T2).

use std::path::{Path, PathBuf};

use chrono::Utc;
use htui_core::model::document::GOALS_KIND;
use htui_core::model::{
    ItemFilter, ItemState, ProjectId, RunStatus, Scope, WorkspaceComponents, WorkspaceId,
    WorkspaceRunCounts,
};
use htui_core::seed;
use htui_core::store::{ComponentStore as _, ReadStore, Result, StoreError, WriteStore};
use htui_store::{Backend, DATABASE_UNREACHABLE, Writer};

use crate::hierarchy::{self, HierarchySnapshot};
use crate::stop_report::{self, Report, StopTarget, StopWrite};
use crate::store_worker::{StoreReply, StoreRequest, serve_waiting};

/// One workspace as the Workspaces tab's detail pane shows it (D7).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceOverview {
    /// The workspace row, this box's folder row, its projects with their repos, and its scope row.
    pub tree: HierarchySnapshot,
    /// This box's folder for the workspace ([`hierarchy::workspace_root`]); `None` with no row
    /// and no home.
    pub folder: Option<PathBuf>,
    /// The body of the highest-version `goals` owner document of the scope row; `None` without a
    /// scope row or a goals document.
    pub goals: Option<String>,
    /// The workspace's unfinished runs by status, and its stop row.
    pub counts: WorkspaceRunCounts,
    /// The target the workspace runs on by default.
    pub default_target: TargetLine,
    /// One per project, in the tree's order (`workspace_project.position`).
    pub projects: Vec<ProjectOverview>,
    /// MOD-116 M2 D5: the workspace's stop report (`stop_report::report`), its live steps' agents
    /// named.
    pub report: Report,
    /// MOD-117 M2 D13: the workspace's components, their uses and its member projects, as the
    /// components sub-tab and the overview's component lines read them.
    pub components: WorkspaceComponents,
}

/// Where a workspace's runs go by default (D7): the target its scope row names, or the Settings
/// default it inherits (no `app_setting` row is the seeded local target, `this box`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetLine {
    /// The scope row names this target.
    Set(String),
    /// The scope row names none; the Settings default is this target.
    Inherits(String),
}

impl core::fmt::Display for TargetLine {
    /// `<name>`, or `inherits the Settings default (<name>)`.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Set(name) => f.write_str(name),
            Self::Inherits(name) => write!(f, "inherits the Settings default ({name})"),
        }
    }
}

/// One project's counts in a [`WorkspaceOverview`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectOverview {
    /// The project.
    pub project: ProjectId,
    /// Its items by state, in [`ItemState::ALL`] order, non-zero only.
    pub items: Vec<(ItemState, usize)>,
    /// Its `running` runs.
    pub running: u32,
    /// The rows waiting on a person that belong to it.
    pub waiting: usize,
}

impl ProjectOverview {
    /// Every item the project holds, whatever its state.
    #[must_use]
    pub fn item_total(&self) -> usize {
        self.items.iter().map(|(_, count)| count).sum()
    }
}

/// Serves [`StoreRequest::WorkspaceOverview`] (D7) with this user's home directory, and the
/// MOD-116 M2 D4 writes [`StoreRequest::StopWorkspaces`] and [`StoreRequest::ResumeWorkspace`].
///
/// # Errors
/// [`StoreError::Unreachable`] offline (`DATABASE_UNREACHABLE`), whatever the store reports, and
/// [`StoreError::Backend`] for a request that is not this module's: `try_serve` routes only these
/// three here, so a caller that reached it anyway is told which request it sent.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    serve_with_home(backend, request, dirs::home_dir().as_deref()).await
}

/// [`serve`] with the home directory a test chooses, so no test reads the real
/// `~/workspaces`: the default folder of a workspace with no row is `<home>/workspaces/<slug>`.
///
/// # Errors
/// As [`serve`].
pub async fn serve_with_home(
    backend: &Backend,
    request: &StoreRequest,
    home: Option<&Path>,
) -> Result<StoreReply> {
    let writer = || {
        backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))
    };
    match request {
        StoreRequest::WorkspaceOverview(workspace) => {
            let workspace = *workspace;
            let overview = overview(backend, &writer()?, workspace, home).await?;
            Ok(StoreReply::WorkspaceOverview {
                workspace,
                overview: overview.map(Box::new),
            })
        }
        StoreRequest::StopWorkspaces { mode, targets } => {
            let writer = writer()?;
            let user = backend.this_user().await?;
            // Taken when the request is served: after the question was answered (M4 R1).
            let at = Utc::now();
            let (outcomes, lost) = stop_batch(targets, |target| {
                stop_report::write_stop(
                    &writer,
                    target.workspace,
                    *mode,
                    target.decided_on.as_ref(),
                    user,
                    at,
                )
            })
            .await;
            Ok(StoreReply::StopsWritten {
                mode: *mode,
                outcomes,
                lost,
            })
        }
        StoreRequest::ResumeWorkspace {
            workspace,
            decided_on,
        } => {
            let outcome =
                stop_report::write_resume(&writer()?, *workspace, decided_on.as_ref()).await?;
            Ok(StoreReply::ResumeWritten {
                workspace: *workspace,
                outcome,
            })
        }
        other => Err(StoreError::Backend(format!(
            "`{}` is not a workspaces request",
            other.name()
        ))),
    }
}

/// The stop writes of one batch, `write` per target in order: each target's outcome, and the loss
/// that ended the batch, if one did.
///
/// R1 F1: a target whose write fails is its outcome, and the next target is still written, so the
/// answer tells every target: the ones written before it stand. M3 T2 (M2 R1 carried): a lost
/// connection ends the batch instead: that target and every untried one are `Failed` in its
/// words, and the loss rides beside the outcomes so `lost_the_store` still drops the backend onto
/// the mirror. No target after the loss is tried (R1a A9).
async fn stop_batch<'a, W, F>(
    targets: &'a [StopTarget],
    mut write: W,
) -> (Vec<(WorkspaceId, StopWrite)>, Option<StoreError>)
where
    W: FnMut(&'a StopTarget) -> F,
    F: Future<Output = Result<StopWrite>>,
{
    let mut outcomes = Vec::with_capacity(targets.len());
    let mut lost: Option<StoreError> = None;
    for target in targets {
        let outcome = match &lost {
            Some(err) => StopWrite::Failed(err.to_string()),
            None => match write(target).await {
                Ok(outcome) => outcome,
                Err(err) => {
                    let failed = StopWrite::Failed(err.to_string());
                    if matches!(err, StoreError::Unreachable(_)) {
                        lost = Some(err);
                    }
                    failed
                }
            },
        };
        outcomes.push((target.workspace, outcome));
    }
    (outcomes, lost)
}

/// The N+1 reads of one overview; `None` when the workspace does not exist.
async fn overview(
    backend: &Backend,
    writer: &Writer,
    workspace: WorkspaceId,
    home: Option<&Path>,
) -> Result<Option<WorkspaceOverview>> {
    let this_box = backend.box_info().await?.map(|info| info.box_id);
    let Some(tree) = hierarchy::snapshot(writer, workspace, this_box).await? else {
        return Ok(None);
    };
    let folder = hierarchy::workspace_root(&tree, home);
    let goals = match &tree.scope_row {
        Some(row) => latest_goals(writer, row.id).await?,
        None => None,
    };

    let runs = writer.workspace_live_runs(workspace).await?;
    let stop = writer.workspace_stop(workspace).await?;
    let counts = WorkspaceRunCounts::tally(workspace, runs.iter().map(|run| run.status), stop);

    let default_target = default_target(writer, &tree).await?;

    let agents = backend.agents().await?;
    let names = stop_report::agent_names(&agents);
    let caps = stop_report::caps_map(agents);
    let report =
        stop_report::report(writer, &caps, Some(&names), workspace, &tree.workspace.slug).await?;

    let scope = Scope {
        workspace_id: workspace,
        project_ids: tree.projects.iter().map(|entry| entry.project.id).collect(),
    };
    let waiting = if scope.is_empty() {
        Vec::new()
    } else {
        match serve_waiting(backend, &scope, async |writer, scope| {
            WriteStore::open_permissions(writer, scope).await
        })
        .await?
        {
            StoreReply::Waiting { view, .. } => view.rows,
            _ => Vec::new(),
        }
    };
    let items = if scope.is_empty() {
        Vec::new()
    } else {
        ReadStore::items(writer, &scope, &ItemFilter::default()).await?
    };

    let projects = scope
        .project_ids
        .iter()
        .map(|&project| ProjectOverview {
            project,
            items: ItemState::ALL
                .iter()
                .map(|&state| {
                    let count = items
                        .iter()
                        .filter(|item| item.project_id == project && item.state() == state)
                        .count();
                    (state, count)
                })
                .filter(|&(_, count)| count > 0)
                .collect(),
            running: u32::try_from(
                runs.iter()
                    .filter(|run| run.project_id == project && run.status == RunStatus::Running)
                    .count(),
            )
            .unwrap_or(u32::MAX),
            waiting: waiting.iter().filter(|row| row.project == project).count(),
        })
        .collect();
    let components = writer.workspace_components(workspace).await?;

    Ok(Some(WorkspaceOverview {
        tree,
        folder,
        goals,
        counts,
        default_target,
        projects,
        report,
        components,
    }))
}

/// The body of `owner`'s highest-version `goals` document, if it has one.
async fn latest_goals(writer: &Writer, owner: ProjectId) -> Result<Option<String>> {
    Ok(ReadStore::owner_documents(writer, owner)
        .await?
        .into_iter()
        .filter(|document| document.kind == GOALS_KIND)
        .max_by_key(|document| document.version)
        .map(|document| document.body))
}

/// The scope row's target by name, else the Settings default it inherits (D7). MOD-130's
/// resolver is not on the tree: this names the workspace level only.
async fn default_target(writer: &Writer, tree: &HierarchySnapshot) -> Result<TargetLine> {
    if let Some(target) = tree.scope_row.as_ref().and_then(|row| row.target_id) {
        return Ok(TargetLine::Set(
            ReadStore::target(writer, target).await?.name,
        ));
    }
    Ok(TargetLine::Inherits(settings_default_name(writer).await?))
}

/// The Settings default target's name: the `app_setting` row's target, else the seeded local
/// target (`this box`). Shared with MOD-116 M3 D9's `TargetChoices`.
///
/// # Errors
/// Whatever the store reports.
pub(crate) async fn settings_default_name(writer: &Writer) -> Result<String> {
    Ok(match WriteStore::default_target(writer).await? {
        Some(default) => ReadStore::target(writer, default.target).await?.name,
        None => seed::LOCAL_TARGET_NAME.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use htui_core::fixtures::ids;
    use htui_core::model::{DocumentId, ItemState, NewOwnerDocument, Scope, WorkspaceSummary};
    use htui_core::seed;
    use htui_core::store::{CasOutcome, MemStore, ReadStore as _, StoreError, WriteStore as _};
    use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE};

    use super::{ProjectOverview, TargetLine, WorkspaceOverview, serve, serve_with_home};
    use crate::stop_report::{ResumeWrite, RunResume, StopTarget, StopWrite};
    use crate::store_worker::{StoreReply, StoreRequest};
    use htui_core::model::StopMode;

    /// The overview of `workspace` over `backend`, with `home` as the home directory.
    async fn overview_of(
        backend: &Backend,
        workspace: htui_core::model::WorkspaceId,
        home: &std::path::Path,
    ) -> Option<Box<WorkspaceOverview>> {
        let reply = serve_with_home(
            backend,
            &StoreRequest::WorkspaceOverview(workspace),
            Some(home),
        )
        .await
        .expect("the overview is served");
        let StoreReply::WorkspaceOverview {
            workspace: asked,
            overview,
        } = reply
        else {
            panic!("expected an overview, got {reply:?}");
        };
        assert_eq!(asked, workspace);
        overview
    }

    /// The demo's `workspace` summary.
    async fn summary(
        backend: &Backend,
        workspace: htui_core::model::WorkspaceId,
    ) -> WorkspaceSummary {
        backend
            .workspaces()
            .await
            .expect("a memory read")
            .into_iter()
            .find(|summary| summary.workspace_id == workspace)
            .expect("the demo holds it")
    }

    /// `project`'s line of `overview`.
    fn project(
        overview: &WorkspaceOverview,
        project: htui_core::model::ProjectId,
    ) -> &ProjectOverview {
        overview
            .projects
            .iter()
            .find(|line| line.project == project)
            .unwrap_or_else(|| panic!("a line for {project}: {:?}", overview.projects))
    }

    /// D7 over the demo's Platform: `htui` and `agy` in position order; `RUN_2` queued, `RUN_4`
    /// running and `RUN_5` parked, all on `htui`; no stop row; no folder row, so the folder is
    /// `<home>/workspaces/platform`; no goals; no target anywhere, so the seeded local target.
    #[tokio::test]
    async fn the_platform_overview_has_its_tree_counts_projects_and_target() {
        let backend = Backend::memory(MemStore::demo());
        let home = tempfile::tempdir().expect("a throwaway home");
        let overview = overview_of(&backend, ids::WORKSPACE_PLATFORM, home.path())
            .await
            .expect("Platform exists");

        assert_eq!(overview.tree.workspace.name, "Platform");
        assert_eq!(
            overview
                .projects
                .iter()
                .map(|line| line.project)
                .collect::<Vec<_>>(),
            [ids::PROJECT_HTUI, ids::PROJECT_AGY]
        );
        assert_eq!(
            overview.folder,
            Some(home.path().join("workspaces").join("platform"))
        );
        assert_eq!(overview.goals, None);
        let counts = &overview.counts;
        assert_eq!(
            (
                counts.queued,
                counts.running,
                counts.awaiting_approval,
                counts.stopped,
                counts.stop.clone()
            ),
            (1, 1, 1, 0, None)
        );
        assert_eq!(
            overview.default_target,
            TargetLine::Inherits(seed::LOCAL_TARGET_NAME.to_owned())
        );
        assert_eq!(
            overview.default_target.to_string(),
            "inherits the Settings default (this box)"
        );

        let htui = project(&overview, ids::PROJECT_HTUI);
        let agy = project(&overview, ids::PROJECT_AGY);
        assert_eq!((htui.running, agy.running), (1, 0));

        // The header's rows, grouped by project: the overview counts the same ones.
        let scope = Scope::from_workspace(&summary(&backend, ids::WORKSPACE_PLATFORM).await);
        let StoreReply::Waiting { view, .. } = crate::store_worker::serve(
            &backend,
            &StoreRequest::Waiting {
                scope: scope.clone(),
            },
        )
        .await
        else {
            panic!("the waiting list is served");
        };
        let waiting_on = |project| {
            view.rows
                .iter()
                .filter(|row| row.project == project)
                .count()
        };
        assert!(waiting_on(ids::PROJECT_HTUI) > 0, "{:?}", view.rows);
        assert_eq!(htui.waiting, waiting_on(ids::PROJECT_HTUI));
        assert_eq!(agy.waiting, waiting_on(ids::PROJECT_AGY));

        // Items by state, non-zero only, in `ItemState::ALL` order.
        let items = backend
            .items(&scope, &htui_core::model::ItemFilter::default())
            .await
            .expect("a memory read");
        for line in [htui, agy] {
            let expected: Vec<(ItemState, usize)> = ItemState::ALL
                .iter()
                .map(|&state| {
                    let count = items
                        .iter()
                        .filter(|item| item.project_id == line.project && item.state() == state)
                        .count();
                    (state, count)
                })
                .filter(|&(_, count)| count > 0)
                .collect();
            assert_eq!(line.items, expected, "{}", line.project);
            assert!(!line.items.is_empty(), "{}", line.project);
        }
        assert!(
            htui.items.contains(&(ItemState::Running, 1))
                && htui.items.contains(&(ItemState::NeedsYou, 1)),
            "{:?}",
            htui.items
        );
    }

    /// D7: the goals are the highest version's body, whatever order the store lists them in.
    #[tokio::test]
    async fn the_latest_goals_version_is_the_overview_s_goals() {
        let backend = Backend::memory(MemStore::demo());
        let writer = backend.writer().expect("a memory backend writes");
        for body in ["first goals", "second goals"] {
            writer
                .write_owner_document(NewOwnerDocument {
                    id: DocumentId::new(),
                    project_id: ids::PROJECT_SCOPE_PLATFORM,
                    kind: htui_core::model::document::GOALS_KIND.to_owned(),
                    title: "Goals".to_owned(),
                    body: body.to_owned(),
                    created_by: ids::USER,
                    created_at: Utc::now(),
                })
                .await
                .expect("a goals document is written");
        }
        let home = tempfile::tempdir().expect("a throwaway home");
        let overview = overview_of(&backend, ids::WORKSPACE_PLATFORM, home.path())
            .await
            .expect("Platform exists");
        assert_eq!(overview.goals.as_deref(), Some("second goals"));
    }

    /// D7: a target on the scope row is named, not inherited.
    #[tokio::test]
    async fn a_scope_row_target_is_named() {
        let backend = Backend::memory(MemStore::demo());
        let writer = backend.writer().expect("a memory backend writes");
        let row = writer
            .project(ids::PROJECT_SCOPE_PLATFORM)
            .await
            .expect("a memory read")
            .expect("Platform's scope row");
        let outcome = writer
            .set_project_target(row.id, row.updated_at, Some(seed::LOCAL_TARGET_ID))
            .await
            .expect("the target is set");
        assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
        let home = tempfile::tempdir().expect("a throwaway home");
        let overview = overview_of(&backend, ids::WORKSPACE_PLATFORM, home.path())
            .await
            .expect("Platform exists");
        assert_eq!(
            overview.default_target,
            TargetLine::Set(seed::LOCAL_TARGET_NAME.to_owned())
        );
        assert_eq!(overview.default_target.to_string(), "this box");
    }

    #[tokio::test]
    async fn an_unknown_workspace_has_no_overview() {
        let backend = Backend::memory(MemStore::demo());
        let home = tempfile::tempdir().expect("a throwaway home");
        assert_eq!(
            overview_of(&backend, htui_core::model::WorkspaceId::new(), home.path()).await,
            None
        );
    }

    /// D7: offline there is no writer, so the overview is refused before any read, named
    /// `workspace_overview`.
    #[tokio::test]
    async fn offline_the_overview_is_refused() {
        let _keyring = htui_store::testkit::mock_keyring().await;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "overview-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline {
            cache: cache.clone(),
            since: Some(Utc::now()),
        };
        let request = StoreRequest::WorkspaceOverview(ids::WORKSPACE_PLATFORM);
        assert!(matches!(
            serve(&backend, &request).await,
            Err(StoreError::Unreachable(message)) if message == DATABASE_UNREACHABLE
        ));
        let reply = crate::store_worker::serve(&backend, &request).await;
        assert!(
            matches!(
                &reply,
                StoreReply::Failed {
                    request: "workspace_overview",
                    message,
                } if message.ends_with(DATABASE_UNREACHABLE)
            ),
            "{reply:?}"
        );
        cache.close().await;
    }

    /// A request that is not this module's is refused by name, not served.
    #[tokio::test]
    async fn another_request_is_refused_by_name() {
        let backend = Backend::memory(MemStore::demo());
        let reply = serve(&backend, &StoreRequest::Workspaces).await;
        assert!(
            matches!(&reply, Err(StoreError::Backend(message)) if message.contains("`workspaces`")),
            "{reply:?}"
        );
    }

    /// MOD-116 M2 D5: the overview carries the workspace's stop report: Platform's three runs in
    /// `(queued_at, id)` order and no stop row; Graphics's box-less stopped `RUN_8`.
    #[tokio::test]
    async fn the_overview_carries_the_stop_report() {
        let backend = Backend::memory(MemStore::demo());
        let home = tempfile::tempdir().expect("a throwaway home");
        let platform = overview_of(&backend, ids::WORKSPACE_PLATFORM, home.path())
            .await
            .expect("Platform exists");
        let report = &platform.report;
        assert_eq!(report.slug, platform.tree.workspace.slug);
        assert_eq!(report.stop, None);
        assert_eq!(
            report
                .lines
                .iter()
                .map(|line| (line.run, line.resume.clone()))
                .collect::<Vec<_>>(),
            [
                (ids::RUN_2, RunResume::Held),
                (ids::RUN_4, RunResume::Stopping),
                (ids::RUN_5, RunResume::AtGate),
            ]
        );

        let graphics = overview_of(&backend, ids::WORKSPACE_GRAPHICS, home.path())
            .await
            .expect("Graphics exists");
        assert_eq!(
            graphics
                .report
                .lines
                .iter()
                .map(|line| (line.run, line.resume.clone()))
                .collect::<Vec<_>>(),
            [(ids::RUN_8, RunResume::NoBox)]
        );
    }

    /// MOD-117 M2 D13: the overview carries the workspace's components as the store reads them:
    /// none in the demo, then the one added.
    #[tokio::test]
    async fn the_overview_carries_the_workspace_components() {
        use htui_core::model::{ComponentId, ComponentPort, NewComponent};
        use htui_core::store::{ComponentKindStore as _, ComponentStore as _};

        let backend = Backend::memory(MemStore::demo());
        let home = tempfile::tempdir().expect("a throwaway home");
        let before = overview_of(&backend, ids::WORKSPACE_PLATFORM, home.path())
            .await
            .expect("Platform exists");
        assert!(before.components.components.is_empty());
        assert_eq!(before.components.workspace_id, ids::WORKSPACE_PLATFORM);
        assert_eq!(
            before
                .components
                .projects
                .iter()
                .map(|project| project.id)
                .collect::<Vec<_>>(),
            [ids::PROJECT_HTUI, ids::PROJECT_AGY]
        );

        let writer = backend.writer().expect("a memory backend writes");
        let kind = writer
            .component_kinds()
            .await
            .expect("a memory read")
            .into_iter()
            .find(|kind| kind.slug == "postgres")
            .expect("postgres is bundled");
        writer
            .add_component(NewComponent {
                id: ComponentId::new(),
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_id: None,
                name: "db".to_owned(),
                kind_id: kind.id,
                version: "18".to_owned(),
                containers: vec!["main".to_owned()],
                services: Vec::new(),
                ports: vec![ComponentPort {
                    container: "main".to_owned(),
                    port: "db".to_owned(),
                    host: 5432,
                }],
            })
            .await
            .expect("the component is added");

        let after = overview_of(&backend, ids::WORKSPACE_PLATFORM, home.path())
            .await
            .expect("Platform exists");
        assert_eq!(
            after.components,
            writer
                .workspace_components(ids::WORKSPACE_PLATFORM)
                .await
                .expect("a memory read")
        );
        assert_eq!(after.components.components[0].name, "db");
    }

    /// The stop row of `workspace`, read through the writer.
    async fn stop_of(
        backend: &Backend,
        workspace: htui_core::model::WorkspaceId,
    ) -> Option<htui_core::model::WorkspaceStop> {
        backend
            .writer()
            .expect("a memory backend writes")
            .workspace_stop(workspace)
            .await
            .expect("a memory read")
    }

    /// MOD-116 M2 D4: one request stops each target, in order, as this user; routed by the
    /// store worker under `stop_workspaces`.
    #[tokio::test]
    async fn a_stop_request_writes_each_target_by_this_user() {
        let backend = Backend::memory(MemStore::demo());
        let request = StoreRequest::StopWorkspaces {
            mode: StopMode::Graceful,
            targets: vec![
                StopTarget {
                    workspace: ids::WORKSPACE_PLATFORM,
                    decided_on: None,
                },
                StopTarget {
                    workspace: ids::WORKSPACE_GRAPHICS,
                    decided_on: None,
                },
            ],
        };
        let before = Utc::now();
        let reply = crate::store_worker::serve(&backend, &request).await;
        let StoreReply::StopsWritten {
            mode,
            outcomes,
            lost: None,
        } = reply
        else {
            panic!("expected the stops written, got {reply:?}");
        };
        assert_eq!(mode, StopMode::Graceful);
        assert_eq!(
            outcomes,
            [
                (ids::WORKSPACE_PLATFORM, StopWrite::Written),
                (ids::WORKSPACE_GRAPHICS, StopWrite::Written),
            ]
        );
        let user = backend.this_user().await.expect("the demo has a user");
        for workspace in [ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS] {
            let row = stop_of(&backend, workspace).await.expect("stopped");
            assert_eq!((row.mode, row.requested_by), (StopMode::Graceful, user));
            assert!(row.requested_at >= before, "{row:?}");
        }
    }

    /// MOD-116 M2 R1 F1: a target whose write fails (a workspace deleted meanwhile) is an
    /// outcome, and the targets after it are still written, so the reply tells every one.
    #[tokio::test]
    async fn a_failing_target_is_told_and_the_others_are_still_written() {
        let backend = Backend::memory(MemStore::demo());
        let gone = htui_core::model::WorkspaceId::new();
        let request = StoreRequest::StopWorkspaces {
            mode: StopMode::Graceful,
            targets: [ids::WORKSPACE_PLATFORM, gone, ids::WORKSPACE_GRAPHICS]
                .into_iter()
                .map(|workspace| StopTarget {
                    workspace,
                    decided_on: None,
                })
                .collect(),
        };
        let reply = crate::store_worker::serve(&backend, &request).await;
        let StoreReply::StopsWritten { outcomes, .. } = reply else {
            panic!("expected the stops written, got {reply:?}");
        };
        let refusal = StoreError::NotFound {
            entity: "workspace",
            id: gone.to_string(),
        }
        .to_string();
        assert_eq!(
            outcomes,
            [
                (ids::WORKSPACE_PLATFORM, StopWrite::Written),
                (gone, StopWrite::Failed(refusal)),
                (ids::WORKSPACE_GRAPHICS, StopWrite::Written),
            ]
        );
        for workspace in [ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS] {
            assert!(stop_of(&backend, workspace).await.is_some(), "{workspace}");
        }
    }

    /// MOD-116 M3 T2 (M2 R1 carried): a lost connection ends the batch. The target it struck and
    /// every untried one are `Failed` in the loss's words, and the reply carries the loss itself
    /// so the store worker's `lost_the_store` still drops the backend onto the mirror.
    #[tokio::test]
    async fn a_lost_connection_ends_the_batch_and_rides_in_the_reply() {
        let identity = htui_store::Identity {
            box_id: htui_core::model::BoxId::new(),
            hostname: "HTUI-TEST".to_owned(),
        };
        let pg = htui_store::PgStore::lazy(
            "postgres://nobody:nothing@127.0.0.1:1/none",
            &identity,
            std::time::Duration::from_millis(250),
        )
        .expect("a lazy pool opens no socket");
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "stop-lost", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Online {
            pg,
            cache: cache.clone(),
        };
        let request = StoreRequest::StopWorkspaces {
            mode: StopMode::Graceful,
            targets: [ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS]
                .into_iter()
                .map(|workspace| StopTarget {
                    workspace,
                    decided_on: None,
                })
                .collect(),
        };
        let reply = serve(&backend, &request).await.expect("served as a reply");
        let StoreReply::StopsWritten { outcomes, lost, .. } = reply else {
            panic!("expected the stops written, got {reply:?}");
        };
        let Some(lost @ StoreError::Unreachable(_)) = lost else {
            panic!("the loss rides in the reply: {lost:?}");
        };
        assert_eq!(
            outcomes,
            [
                (ids::WORKSPACE_PLATFORM, StopWrite::Failed(lost.to_string())),
                (ids::WORKSPACE_GRAPHICS, StopWrite::Failed(lost.to_string())),
            ]
        );
        cache.close().await;
    }

    /// MOD-116 M3 R1a A9: the batch tries no target after the one that lost the connection; a
    /// counting writer proves it, since a lost server answers every try alike.
    #[tokio::test]
    async fn a_lost_connection_tries_no_target_after_it() {
        let targets: Vec<StopTarget> = [
            ids::WORKSPACE_PLATFORM,
            ids::WORKSPACE_GRAPHICS,
            htui_core::model::WorkspaceId::new(),
        ]
        .into_iter()
        .map(|workspace| StopTarget {
            workspace,
            decided_on: None,
        })
        .collect();
        let lost = StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned());
        let refused = StoreError::NotFound {
            entity: "workspace",
            id: "x".to_owned(),
        };
        let tried = std::cell::RefCell::new(Vec::new());

        let (outcomes, carried) = super::stop_batch(&targets, |target| {
            tried.borrow_mut().push(target.workspace);
            // The first refuses (the batch goes on), the second loses the store.
            let answer = match tried.borrow().len() {
                1 => Err(refused.clone()),
                _ => Err(lost.clone()),
            };
            async move { answer }
        })
        .await;

        assert_eq!(
            tried.into_inner(),
            [ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS],
            "the third target is never tried"
        );
        assert_eq!(carried, Some(lost.clone()));
        assert_eq!(
            outcomes,
            [
                (
                    ids::WORKSPACE_PLATFORM,
                    StopWrite::Failed(refused.to_string())
                ),
                (ids::WORKSPACE_GRAPHICS, StopWrite::Failed(lost.to_string())),
                (targets[2].workspace, StopWrite::Failed(lost.to_string())),
            ]
        );
    }

    /// MOD-116 M2 D3/D4: a target decided on no stop row, when one was written meanwhile, writes
    /// nothing.
    #[tokio::test]
    async fn a_stop_over_a_changed_stop_writes_nothing() {
        let backend = Backend::memory(MemStore::demo());
        let writer = backend.writer().expect("a memory backend writes");
        let meanwhile = writer
            .stop_workspace(
                ids::WORKSPACE_PLATFORM,
                StopMode::Graceful,
                ids::USER,
                Utc::now(),
            )
            .await
            .expect("a stop is written");
        let reply = serve(
            &backend,
            &StoreRequest::StopWorkspaces {
                mode: StopMode::Forced,
                targets: vec![StopTarget {
                    workspace: ids::WORKSPACE_PLATFORM,
                    decided_on: None,
                }],
            },
        )
        .await
        .expect("served");
        assert!(
            matches!(
                &reply,
                StoreReply::StopsWritten { mode: StopMode::Forced, outcomes, lost: None }
                    if outcomes == &[(ids::WORKSPACE_PLATFORM, StopWrite::Changed)]
            ),
            "{reply:?}"
        );
        assert_eq!(
            stop_of(&backend, ids::WORKSPACE_PLATFORM).await,
            Some(meanwhile)
        );
    }

    /// MOD-116 M2 D3/D4: a resume deletes the stop row it was decided on, routed by the store
    /// worker under `resume_workspace`; asked again, the workspace is not stopped.
    #[tokio::test]
    async fn a_resume_request_resumes_the_stop_it_was_decided_on() {
        let backend = Backend::memory(MemStore::demo());
        let writer = backend.writer().expect("a memory backend writes");
        let row = writer
            .stop_workspace(
                ids::WORKSPACE_GRAPHICS,
                StopMode::Forced,
                ids::USER,
                Utc::now(),
            )
            .await
            .expect("a stop is written");
        let request = StoreRequest::ResumeWorkspace {
            workspace: ids::WORKSPACE_GRAPHICS,
            decided_on: Some(row),
        };
        let reply = crate::store_worker::serve(&backend, &request).await;
        assert!(
            matches!(
                reply,
                StoreReply::ResumeWritten {
                    workspace: ids::WORKSPACE_GRAPHICS,
                    outcome: ResumeWrite::Resumed,
                }
            ),
            "{reply:?}"
        );
        assert_eq!(stop_of(&backend, ids::WORKSPACE_GRAPHICS).await, None);

        let again = StoreRequest::ResumeWorkspace {
            workspace: ids::WORKSPACE_GRAPHICS,
            decided_on: None,
        };
        let reply = crate::store_worker::serve(&backend, &again).await;
        assert!(
            matches!(
                reply,
                StoreReply::ResumeWritten {
                    outcome: ResumeWrite::NotStopped,
                    ..
                }
            ),
            "{reply:?}"
        );
    }

    /// MOD-116 M2 D4: offline there is no writer, so both writes are refused before any write,
    /// each under its own name.
    #[tokio::test]
    async fn offline_stop_and_resume_are_refused_before_any_write() {
        let _keyring = htui_store::testkit::mock_keyring().await;
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "stop-offline", 1)
            .await
            .expect("open a throwaway mirror");
        let backend = Backend::Offline {
            cache: cache.clone(),
            since: Some(Utc::now()),
        };
        let stop = StoreRequest::StopWorkspaces {
            mode: StopMode::Graceful,
            targets: vec![StopTarget {
                workspace: ids::WORKSPACE_PLATFORM,
                decided_on: None,
            }],
        };
        let resume = StoreRequest::ResumeWorkspace {
            workspace: ids::WORKSPACE_PLATFORM,
            decided_on: None,
        };
        for (request, name) in [(stop, "stop_workspaces"), (resume, "resume_workspace")] {
            assert!(matches!(
                serve(&backend, &request).await,
                Err(StoreError::Unreachable(message)) if message == DATABASE_UNREACHABLE
            ));
            let reply = crate::store_worker::serve(&backend, &request).await;
            assert!(
                matches!(
                    &reply,
                    StoreReply::Failed { request, message }
                        if *request == name && message.ends_with(DATABASE_UNREACHABLE)
                ),
                "{reply:?}"
            );
        }
        cache.close().await;
    }
}
