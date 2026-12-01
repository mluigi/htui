//! MOD-117 M3 D9: a run's components, brought up on this box before its first step.
//!
//! A run whose project uses components ([`project_instances`]) gets them started through the
//! engine's [`ComponentOps`] once per walk's [`RunSecrets`](crate::secrets::RunSecrets), and the
//! layer it answers (the components' vars and passwords) bound there for every step. Three call
//! sites: the walk's top (`run_to_rest`), a driven run's prepare (which refuses a run with
//! components: they start on this box only) and `AcceptArtifact` (before its lease).

use futures::future::Either;
use htui_core::instance::{Instance, project_instances, users};
use htui_core::model::{Project, ProjectId, Run, RunStatus, WorkspaceBoxPath, WorkspaceComponents};
use htui_core::store::{ComponentStore, StoreError, WorkerStore};

use super::{AgentSelector, Engine, EngineError, GraphSource, Isolator, SessionSink, Verifier};
use crate::command::Rest;
use crate::components::{BringUp, BringUpError, components_failed, no_component_ops};
use crate::isolate::Clock;
use crate::secrets::ComponentLayer;

/// What a run's components are, as [`Engine::run_instances`] read them.
#[derive(Debug)]
pub(super) struct RunComponents {
    /// The run's workspace's components.
    pub(super) set: WorkspaceComponents,
    /// The run's project's instances (plan D2); empty when it uses none.
    pub(super) instances: Vec<Instance>,
    /// The bound member projects using any of them (plan D5's password copies); empty when
    /// there is no instance.
    pub(super) members: Vec<Project>,
    /// This box's folder row of the workspace, if any; `None` when there is no instance.
    pub(super) folder_row: Option<WorkspaceBoxPath>,
}

impl<S, G, I, V, C, A, K> Engine<'_, S, G, I, V, C, A, K>
where
    S: WorkerStore,
    G: GraphSource,
    I: Isolator + ?Sized,
    V: Verifier + ?Sized,
    C: Clock + ?Sized,
    A: AgentSelector + ?Sized,
    K: SessionSink + ?Sized,
{
    /// D9: `run`'s components up and their layer bound to this walk's secrets. `Ok(Ok)` = the
    /// layer bound, already bound for `run`'s project, nothing to start, or a driven run (its
    /// prepare refuses one with components); `Ok(Err(why))` = the caller's to settle its own way,
    /// `why`'s sentence already the run's (`components_failed`, `no_component_ops`):
    /// [`BringUpError::Refused`] or (R-D2) [`BringUpError::Unavailable`].
    ///
    /// A bound layer is checked first, a driven run's included: a `RunSecrets` holds one
    /// project's layer per walk and every step's env carries it, so a walk of another project
    /// is refused. A run without instances binds nothing, so a harness or a sweep may walk
    /// several projects' runs over one `RunSecrets` until one of them binds a layer.
    ///
    /// # Errors
    /// The store's own; [`EngineError::Cancelled`] when the run's control asks it to stop before
    /// or during the bring-up (B-L2: the bring-up is dropped); [`EngineError::Secrets`] when the
    /// secrets are another project's.
    pub(super) async fn components_ready(
        &self,
        row: &Run,
    ) -> Result<Result<(), BringUpError>, EngineError> {
        if self.parts.secrets.components_bound() {
            // Bound already: a bind for the same project is ignored, another project's refused.
            return self.bind_layer(row.project_id, empty_layer()).map(Ok);
        }
        // MOD-47 M3 D2: staged, not only driven: components start on this box only.
        if self.staged(row).await? {
            return Ok(Ok(()));
        }
        let Some(read) = self.run_instances(row).await? else {
            return Ok(Ok(()));
        };
        if read.instances.is_empty() {
            return Ok(Ok(()));
        }
        let Some(ops) = self.parts.components else {
            return Ok(Err(BringUpError::Refused(no_component_ops())));
        };
        let mut control = (self.parts.control)(row.id);
        if control.signal().is_cancel() {
            return Err(EngineError::Cancelled { run: row.id });
        }
        let project = self.project(row.project_id).await?;
        let request = BringUp {
            run: row.id,
            project: &project,
            set: &read.set,
            instances: &read.instances,
            members: &read.members,
            folder_row: read.folder_row.as_ref(),
        };
        // B-L2: raced against the run's cancel, which drops the bring-up where it stands. Boxed:
        // `select` needs `Unpin`, and the walk's debug-stack headroom (blueprint H-1).
        let cancelled = async move {
            // R-8: `changed()` is edge-triggered, so the current signal is read before each wait.
            while !control.signal().is_cancel() {
                control.changed().await;
            }
        };
        let up =
            match futures::future::select(Box::pin(ops.bring_up(&request)), Box::pin(cancelled))
                .await
            {
                Either::Left((up, _)) => up,
                Either::Right(((), _)) => return Err(EngineError::Cancelled { run: row.id }),
            };
        match up {
            Ok(up) => {
                tracing::info!(run = %row.id, started = ?up.started, "the run's components are up");
                self.bind_layer(row.project_id, up.layer).map(Ok)
            }
            Err(BringUpError::Refused(reason)) => {
                Ok(Err(BringUpError::Refused(components_failed(&reason))))
            }
            Err(BringUpError::Unavailable(reason)) => {
                tracing::warn!(
                    run = %row.id,
                    %reason,
                    "the run's components are out of reach; the walk is tried again later"
                );
                Ok(Err(BringUpError::Unavailable(components_failed(&reason))))
            }
        }
    }

    /// D9: a driven run past its prepare starts nothing here (prepare refused it if it had
    /// components then); instances added since are warned once per walk, by name. Best-effort:
    /// a read that fails is warned too.
    pub(super) async fn warn_driven_components(&self, row: &Run) {
        match self.instance_set(row).await {
            Ok(Some((set, instances))) if !instances.is_empty() => {
                let names: Vec<String> = instances
                    .iter()
                    .map(|instance| instance.label(&set))
                    .collect();
                tracing::warn!(
                    run = %row.id,
                    components = ?names,
                    "the driven run's project uses components, which start on this box only; \
                     its steps run without them"
                );
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(run = %row.id, %err, "reading the driven run's components failed");
            }
        }
    }

    /// `layer` bound to this walk's secrets for `project`.
    fn bind_layer(&self, project: ProjectId, layer: ComponentLayer) -> Result<(), EngineError> {
        self.parts
            .secrets
            .bind_components(project, layer)
            .map_err(EngineError::Secrets)
    }

    /// B-L4: whether `row`'s project uses any component, by the cheap read alone (the set and
    /// its instances, never the members or the folder row): a driven run's prepare refusal.
    ///
    /// # Errors
    /// The store's own.
    pub(super) async fn has_instances(&self, row: &Run) -> Result<bool, EngineError> {
        Ok(self
            .instance_set(row)
            .await?
            .is_some_and(|(_, instances)| !instances.is_empty()))
    }

    /// `row`'s workspace's components and its project's instances: `None` for a run without a
    /// workspace or whose workspace is gone.
    ///
    /// # Errors
    /// The store's own.
    async fn instance_set(
        &self,
        row: &Run,
    ) -> Result<Option<(WorkspaceComponents, Vec<Instance>)>, EngineError> {
        let Some(workspace) = row.workspace_id else {
            return Ok(None);
        };
        let set = match ComponentStore::workspace_components(self.parts.store, workspace).await {
            Ok(set) => set,
            Err(StoreError::NotFound { .. }) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let instances = project_instances(&set, row.project_id);
        Ok(Some((set, instances)))
    }

    /// `row`'s components ([`Self::instance_set`]): `None` for a run without a workspace or whose
    /// workspace is gone. The members and this box's folder row (`parts.box_id`, never the run's
    /// target box) are read only when the project has an instance.
    ///
    /// # Errors
    /// The store's own.
    pub(super) async fn run_instances(
        &self,
        row: &Run,
    ) -> Result<Option<RunComponents>, EngineError> {
        let Some(workspace) = row.workspace_id else {
            return Ok(None);
        };
        let Some((set, instances)) = self.instance_set(row).await? else {
            return Ok(None);
        };
        if instances.is_empty() {
            return Ok(Some(RunComponents {
                set,
                instances,
                members: Vec::new(),
                folder_row: None,
            }));
        }
        let mut members = Vec::new();
        for member in set.projects.iter().filter(|member| {
            member.bound
                && instances
                    .iter()
                    .any(|instance| users(&set, instance).contains(&member.id))
        }) {
            if let Some(project) = WorkerStore::project(self.parts.store, member.id).await? {
                members.push(project);
            }
        }
        let folder_row = WorkerStore::workspace_box_paths(self.parts.store, workspace)
            .await?
            .into_iter()
            .find(|path| path.box_id == self.parts.box_id);
        Ok(Some(RunComponents {
            set,
            instances,
            members,
            folder_row,
        }))
    }

    /// D9's walk-top refusal: the run ends `failed` with `sentence`, every row a resumed walk
    /// left unsettled is cancelled, and its trees are cleaned up.
    ///
    /// # Errors
    /// The store's own.
    pub(super) async fn components_refusal(
        &self,
        row: &Run,
        sentence: &str,
    ) -> Result<Rest, EngineError> {
        self.end_run(row.id, RunStatus::Failed, Some(sentence), self.now())
            .await?;
        let ended = self.run(row.id).await?;
        Box::pin(self.cancel_unsettled(&ended, None)).await?;
        self.cleanup_walk(row.id).await?;
        Ok(Rest {
            run: RunStatus::Failed,
            position: None,
            failure: None,
        })
    }
}

/// A layer that adds nothing: the probe [`Engine::components_ready`] binds over a bound one.
fn empty_layer() -> ComponentLayer {
    ComponentLayer {
        vars: std::collections::BTreeMap::new(),
        secrets: htui_core::secret::ResolvedSecrets::new(std::collections::BTreeMap::new()),
    }
}
