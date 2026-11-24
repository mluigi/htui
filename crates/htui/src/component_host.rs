//! MOD-117 M3: a workspace's components on this box (plan D5, D7, D10-D12). [`ComponentHost`]
//! starts, stops, reads and retires them for the TUI's agent runtime, ensures their passwords
//! and writes the bound projects' component secrets to Infisical; [`LocalComponents`] is the same
//! host as the [`ComponentOps`] a run's components come up by.
//!
//! - **Order of a start** (D11): the set read, the instance, the `.htui/` files written under
//!   M2's per-workspace files lock (released at once), then this host's per-workspace compose
//!   lock around `ps`, the port re-check, the password and `up`. M2's requests, served inline on
//!   the store loop, take the files lock only, so none of them waits on a docker call.
//! - **Refusals**: a start or stop that cannot go on answers
//!   [`StoreError::Constraint`] carrying the sentence (no docker, a folder not on this box, an
//!   unmarked compose file, a port in use, a password that could not be read), which the store
//!   loop answers as `Failed` with the sentence itself (B-11), as M2's requests. A read without
//!   docker is still `Ok`: [`StatusRead::docker`] holds the sentence.
//! - **Passwords** (D5, R-D1) are env vars of the `up` only, never in an argv or a file. Every
//!   instance's home is the OS keyring ([`PasswordVault`], by workspace id and service); the
//!   bound users' Infisical folders hold copies only, written by [`ComponentHost::sync_secrets`].
//!   An empty home adopts the first copy, else one is generated; a home or copy that cannot be
//!   read refuses, and nothing is generated over an unknown.
//! - **A run's bring-up** (R-D2) answers [`BringUpError::Unavailable`] for what may pass (a docker
//!   daemon out of reach, a docker or compose deadline, a keyring or an Infisical that cannot be
//!   read), so the run is tried again, and [`BringUpError::Refused`] for the rest.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use htui_core::compose::{BIND_HOST, COMPOSE_FILE, compose_project};
use htui_core::instance::{
    Instance, InstanceOf, InstanceState, LABEL_COMPONENT, LABEL_PROJECT, LABEL_WORKSPACE, PsRow,
    generate_password, infisical_folder, instance_for, instance_state, instances, orphans,
    project_instances, run_env, running_services, users,
};
use htui_core::model::{
    BoxId, ComponentId, Project, ProjectId, WorkspaceComponents, WorkspaceId, WorkspaceSummary,
    workspace_folder,
};
use htui_core::secret::{
    ResolvedSecrets, SecretError, SecretProvider, SecretScope, SecretSource, WriteReport,
    project_scope,
};
use htui_core::store::{ComponentStore as _, ReadStore as _, StoreError};
use htui_orch::components::{
    BringUp, BringUpError, ComponentOps, ComponentsUp, ComposeCli, ComposeError, ComposeTarget,
    SystemCompose, compose_ps, compose_stop, compose_up, did_not_come_up, not_used_by, port_in_use,
    remove_labelled,
};
use htui_orch::secrets::ComponentLayer;
use htui_orch::target::ops::OpsFuture;
use htui_store::Writer;
use zeroize::Zeroizing;

use crate::components::{FilesOutcome, PortProbe, blocking, folder_of, write_set_files};

/// The five request names the host serves (plan D10), apart from M2's
/// [`components::REQUEST_NAMES`](crate::components::REQUEST_NAMES).
pub const REQUEST_NAMES: [&str; 5] = [
    "component_status",
    "start_component",
    "stop_component",
    "retire_components",
    "sync_component_secrets",
];

/// What a sync line says for a bound project when this box holds no Infisical identity.
const NO_IDENTITY: &str = "no Infisical identity on this box";

/// Where a keyring-homed instance password lives (plan D5): the OS keyring in production
/// ([`KeyringVault`]), memory in tests. Blocking: the host calls it under `spawn_blocking`.
/// An `Err` is a sentence and never carries a value.
pub trait PasswordVault: Send + Sync + fmt::Debug {
    /// The password of `workspace`'s instance of `service`, if one is stored.
    ///
    /// # Errors
    /// The vault cannot be read: never "none stored".
    fn get(
        &self,
        workspace: WorkspaceId,
        service: &str,
    ) -> Result<Option<Zeroizing<String>>, String>;

    /// Stores the password of `workspace`'s instance of `service`.
    ///
    /// # Errors
    /// The vault refused the write.
    fn set(&self, workspace: WorkspaceId, service: &str, password: &str) -> Result<(), String>;
}

/// The OS keyring's component passwords ([`htui_store::secret::get_component_password`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyringVault;

impl PasswordVault for KeyringVault {
    fn get(
        &self,
        workspace: WorkspaceId,
        service: &str,
    ) -> Result<Option<Zeroizing<String>>, String> {
        htui_store::secret::get_component_password(workspace, service)
            .map_err(|err| err.to_string())
    }

    fn set(&self, workspace: WorkspaceId, service: &str, password: &str) -> Result<(), String> {
        htui_store::secret::set_component_password(workspace, service, password)
            .map_err(|err| err.to_string())
    }
}

/// A [`PasswordVault`] in memory, for tests: `broken` refuses every call with its sentence.
/// Its `Debug` prints the entries' names only.
#[cfg(any(test, feature = "testkit"))]
#[derive(Default)]
pub struct MemoryVault {
    held: Mutex<BTreeMap<String, String>>,
    broken: Option<String>,
    read_only: Option<String>,
}

#[cfg(any(test, feature = "testkit"))]
impl MemoryVault {
    /// A vault refusing every read and write with `why`.
    #[must_use]
    pub fn broken(why: &str) -> Self {
        Self {
            broken: Some(why.to_owned()),
            ..Self::default()
        }
    }

    /// A vault that reads (nothing) and refuses every write with `why`.
    #[must_use]
    pub fn read_only(why: &str) -> Self {
        Self {
            read_only: Some(why.to_owned()),
            ..Self::default()
        }
    }

    /// What it holds, keyed `<workspace>/<service>`.
    ///
    /// # Panics
    /// When a panic poisoned its lock.
    #[must_use]
    pub fn held(&self) -> BTreeMap<String, String> {
        self.held.lock().expect("no panic holds the vault").clone()
    }
}

#[cfg(any(test, feature = "testkit"))]
impl fmt::Debug for MemoryVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryVault")
            .field("held", &self.held().keys().cloned().collect::<Vec<_>>())
            .field("broken", &self.broken)
            .field("read_only", &self.read_only)
            .finish()
    }
}

#[cfg(any(test, feature = "testkit"))]
impl PasswordVault for MemoryVault {
    fn get(
        &self,
        workspace: WorkspaceId,
        service: &str,
    ) -> Result<Option<Zeroizing<String>>, String> {
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        Ok(self
            .held()
            .get(&format!("{workspace}/{service}"))
            .map(|value| Zeroizing::new(value.clone())))
    }

    fn set(&self, workspace: WorkspaceId, service: &str, password: &str) -> Result<(), String> {
        if let Some(why) = self.broken.as_ref().or(self.read_only.as_ref()) {
            return Err(why.clone());
        }
        self.held
            .lock()
            .expect("no panic holds the vault")
            .insert(format!("{workspace}/{service}"), password.to_owned());
        Ok(())
    }
}

/// A workspace's instances as `docker compose ps` reports them (plan D13).
#[derive(Debug, Clone)]
pub struct StatusRead {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// Each instance's state, by component and whose instance it is; empty when docker could
    /// not be asked.
    pub states: Vec<(ComponentId, InstanceOf, InstanceState)>,
    /// The services of containers whose component is not stored (plan D4), never removed by a
    /// read.
    pub orphans: Vec<String>,
    /// Why docker could not be asked (no docker CLI, a daemon that is down…), if so.
    pub docker: Option<String>,
}

/// A start or stop done, or found needless (plan D11).
#[derive(Debug, Clone)]
pub struct Toggled {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The component.
    pub component: ComponentId,
    /// Whose instance it was.
    pub of: InstanceOf,
    /// Its state after.
    pub state: InstanceState,
    /// The status line: `db started · healthy · 127.0.0.1:5432`.
    pub told: String,
}

/// Which containers a retire removes, by label (plan D12), and the workspace whose compose lock
/// it takes (C-L2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retire {
    /// A removed component's: every instance of it.
    Component {
        /// The workspace it was in.
        workspace: WorkspaceId,
        /// The component.
        component: ComponentId,
    },
    /// A project's own instance of a component, after its use left own.
    Instance {
        /// The component's workspace.
        workspace: WorkspaceId,
        /// The component.
        component: ComponentId,
        /// The project.
        project: ProjectId,
    },
    /// A deleted workspace's.
    Workspace(WorkspaceId),
    /// A deleted project's: its own instances and its project-only components (found by the
    /// project's label, in whichever workspace they run).
    Project {
        /// The workspace it was deleted from.
        workspace: WorkspaceId,
        /// The project.
        project: ProjectId,
    },
}

impl Retire {
    /// The workspace whose compose lock the retire takes.
    #[must_use]
    pub const fn workspace(&self) -> WorkspaceId {
        match *self {
            Self::Component { workspace, .. }
            | Self::Instance { workspace, .. }
            | Self::Workspace(workspace)
            | Self::Project { workspace, .. } => workspace,
        }
    }
}

/// What a retire removed (plan D12).
#[derive(Debug, Clone)]
pub struct RetireReport {
    /// The containers removed, by name.
    pub removed: Vec<String>,
    /// What the retire says; a failure names the command that removes them by hand.
    pub told: String,
    /// Whether the containers could not be removed.
    pub failed: bool,
}

impl RetireReport {
    /// The status line (C-L6): `None` when nothing was removed and nothing failed, so the line a
    /// write left stays.
    #[must_use]
    pub fn line(&self) -> Option<&str> {
        (self.failed || !self.removed.is_empty()).then_some(self.told.as_str())
    }
}

/// Whether `message`, a component request's refusal, only says that this build or mode runs no
/// component host (`--demo`'s [`COMPONENTS_OFF`](crate::agent_worker::COMPONENTS_OFF), a loop
/// without an agent runtime): the follow-up requests a write sends absorb those, and tell any
/// other (C-L3).
#[must_use]
pub fn no_host(message: &str) -> bool {
    message == crate::agent_worker::COMPONENTS_OFF
        || message == crate::store_worker::NO_AGENT_RUNTIME
}

/// Whose component secrets a sync writes (plan D7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentSync {
    /// Every bound member of the workspace.
    Workspace(WorkspaceId),
    /// That project, in each of its workspaces.
    Project(ProjectId),
}

/// What a sync wrote (plan D7): one line per bound project, key names only.
#[derive(Debug, Clone, Default)]
pub struct SecretsSyncReport {
    /// The lines, in workspace then position order.
    pub lines: Vec<String>,
    /// Whether any line is a failure.
    pub failed: bool,
}

/// The per-workspace compose locks (plan D10), pruned of dead entries when one is added.
type Locks = Mutex<HashMap<WorkspaceId, Weak<tokio::sync::Mutex<()>>>>;

/// Starts, stops, reads and retires a workspace's components on this box, and keeps their
/// passwords (plan D5, D7, D10-D12). One per process, shared with [`LocalComponents`] so both
/// take the same compose lock.
#[derive(Debug)]
pub struct ComponentHost {
    compose: Arc<dyn ComposeCli>,
    vault: Arc<dyn PasswordVault>,
    secrets: Option<Arc<dyn SecretSource>>,
    home: Option<PathBuf>,
    probe: PortProbe,
    locks: Locks,
}

impl ComponentHost {
    /// This box's host: the docker CLI on `PATH` (looked for at the first call), the OS
    /// keyring, the user's home, and `secrets` for Infisical.
    #[must_use]
    pub fn production(secrets: Option<Arc<dyn SecretSource>>) -> Self {
        Self::new(
            Arc::new(SystemCompose::detect()),
            Arc::new(KeyringVault),
            secrets,
            dirs::home_dir(),
        )
    }

    /// A host over the given seams.
    #[must_use]
    pub fn new(
        compose: Arc<dyn ComposeCli>,
        vault: Arc<dyn PasswordVault>,
        secrets: Option<Arc<dyn SecretSource>>,
        home: Option<PathBuf>,
    ) -> Self {
        Self {
            compose,
            vault,
            secrets,
            home,
            probe: PortProbe::real(),
            locks: Mutex::default(),
        }
    }

    /// This host with this box's ports probed by `probe` (C-L1): a fake in tests.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_probe(mut self, probe: PortProbe) -> Self {
        self.probe = probe;
        self
    }

    /// `workspace`'s instances as `docker compose ps` reports them, and its orphans (plan D4,
    /// D13). Writes no file and takes no lock: a read never waits on an `up`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown workspace; whatever the store reports. Docker
    /// that cannot be asked is not an error: [`StatusRead::docker`] says why.
    pub async fn status(
        &self,
        writer: &Writer,
        workspace: WorkspaceId,
        this_box: Option<BoxId>,
    ) -> Result<StatusRead, StoreError> {
        let set = writer.workspace_components(workspace).await?;
        let folder = folder_of(writer, workspace, this_box, self.home()).await?;
        let target = compose_target(workspace, folder.as_deref());
        Ok(match compose_ps(&*self.compose, &target).await {
            Ok(rows) => StatusRead {
                workspace,
                states: instances(&set)
                    .iter()
                    .map(|instance| {
                        (
                            instance.component,
                            instance.of,
                            instance_state(instance, &rows),
                        )
                    })
                    .collect(),
                orphans: orphans(&set, &rows),
                docker: None,
            },
            Err(err) => StatusRead {
                workspace,
                states: Vec::new(),
                orphans: Vec::new(),
                docker: Some(err.to_string()),
            },
        })
    }

    /// Starts `component`'s instance `project` uses (`None`: the workspace instance, or a
    /// project-only component's) (plan D11): the files, then under the compose lock `ps`, the
    /// port re-check, the password, `up` and `ps`. An instance already up is told so.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown component; [`StoreError::Constraint`] with the
    /// sentence of a refusal; whatever the store reports.
    pub async fn start(
        &self,
        writer: &Writer,
        component: ComponentId,
        project: Option<ProjectId>,
        this_box: Option<BoxId>,
    ) -> Result<Toggled, StoreError> {
        let set = set_of(writer, component).await?;
        let instance = named_instance(&set, component, project)?;
        let workspace = set.workspace_id;
        let folder = folder_of(writer, workspace, this_box, self.home()).await?;
        let files = write_set_files(&set, folder.as_deref(), self.home()).await;
        if let Some(told) = files_refusal(&files, self.home()) {
            return Err(StoreError::Constraint(told));
        }
        let members = bound_members(writer, &set).await?;
        let lock = self.compose_lock(workspace);
        let _held = lock.lock().await;
        let target = compose_target(workspace, folder.as_deref());
        let rows = compose_ps(&*self.compose, &target)
            .await
            .map_err(compose_refusal)?;
        let label = instance.label(&set);
        let toggled = |state: InstanceState, told: String| Toggled {
            workspace,
            component,
            of: instance.of,
            state,
            told,
        };
        let state = instance_state(&instance, &rows);
        if state.is_up() {
            return Ok(toggled(
                state,
                format!("{label} is already up · {}", state.word()),
            ));
        }
        self.check_ports(&set, &[&instance], &rows)
            .await
            .map_err(StoreError::Constraint)?;
        let env = self
            .up_env(&set, &members, &[&instance])
            .await
            .map_err(|err| StoreError::Constraint(err.to_string()))?;
        compose_up(&*self.compose, &target, &instance.services, &env)
            .await
            .map_err(compose_refusal)?;
        let state = compose_ps(&*self.compose, &target)
            .await
            .map_or(InstanceState::Running, |rows| {
                instance_state(&instance, &rows)
            });
        let mut told = format!("{label} started · {}", state.word());
        if !instance.ports.is_empty() {
            let ports: Vec<String> = instance
                .ports
                .iter()
                .map(|port| format!("{BIND_HOST}:{}", port.host))
                .collect();
            told.push_str(" · ");
            told.push_str(&ports.join(", "));
        }
        Ok(toggled(state, told))
    }

    /// Stops `component`'s instance `project` uses (plan D11): its data stays in its volume. An
    /// instance with nothing running is told so.
    ///
    /// # Errors
    /// As [`Self::start`].
    pub async fn stop(
        &self,
        writer: &Writer,
        component: ComponentId,
        project: Option<ProjectId>,
        this_box: Option<BoxId>,
    ) -> Result<Toggled, StoreError> {
        let set = set_of(writer, component).await?;
        let instance = named_instance(&set, component, project)?;
        let workspace = set.workspace_id;
        let folder = folder_of(writer, workspace, this_box, self.home()).await?;
        let lock = self.compose_lock(workspace);
        let _held = lock.lock().await;
        let target = compose_target(workspace, folder.as_deref());
        let rows = compose_ps(&*self.compose, &target)
            .await
            .map_err(compose_refusal)?;
        let label = instance.label(&set);
        let state = instance_state(&instance, &rows);
        let (state, told) = if running_services(&instance, &rows).is_empty() {
            (state, format!("{label} is not running"))
        } else {
            compose_stop(&*self.compose, &target, &instance.services)
                .await
                .map_err(compose_refusal)?;
            (
                InstanceState::Stopped,
                format!("{label} stopped · its data stays in its volume"),
            )
        };
        Ok(Toggled {
            workspace,
            component,
            of: instance.of,
            state,
            told,
        })
    }

    /// Removes the containers `retire` names, by label (plan D12), under its workspace's compose
    /// lock (C-L2), so no `up` of the workspace runs beside it; named volumes stay. Needs no
    /// store; without docker there is nothing to remove here. A failure is told with the
    /// command that removes them by hand.
    pub async fn retire(&self, retire: &Retire) -> RetireReport {
        let filters: Vec<(&str, String)> = match *retire {
            Retire::Component { component, .. } => vec![(LABEL_COMPONENT, component.to_string())],
            Retire::Instance {
                component, project, ..
            } => vec![
                (LABEL_COMPONENT, component.to_string()),
                (LABEL_PROJECT, project.to_string()),
            ],
            Retire::Workspace(workspace) => vec![(LABEL_WORKSPACE, workspace.to_string())],
            Retire::Project { project, .. } => vec![(LABEL_PROJECT, project.to_string())],
        };
        let lock = self.compose_lock(retire.workspace());
        let _held = lock.lock().await;
        match remove_labelled(&*self.compose, &filters).await {
            Ok(removed) if removed.is_empty() => RetireReport {
                removed,
                told: "no container to remove".to_owned(),
                failed: false,
            },
            Ok(removed) => RetireReport {
                told: format!("removed {}", removed.join(", ")),
                removed,
                failed: false,
            },
            Err(ComposeError::NoDocker(why)) => RetireReport {
                removed: Vec::new(),
                told: format!("{why}: nothing to remove here"),
                failed: false,
            },
            Err(err) => {
                let labels: Vec<String> = filters
                    .iter()
                    .map(|(key, value)| format!("--filter label={key}={value}"))
                    .collect();
                RetireReport {
                    removed: Vec::new(),
                    told: format!(
                        "the containers were not removed: {err}; remove them with `docker rm -f \
                         $(docker ps -aq {})`",
                        labels.join(" ")
                    ),
                    failed: true,
                }
            }
        }
    }

    /// Ensures every password home of the workspace(s), under each workspace's compose lock
    /// (C-M1: a start's password and the sync's are the same one), then writes each bound
    /// member's component secrets to its Infisical folder at its current path (plan D7, R-D1):
    /// its run env and the copies of the passwords of the instances it uses, its own included,
    /// under their project variables. [`ComponentSync::Project`] writes that project's folder
    /// only, in each of its workspaces. Never a value in a line.
    ///
    /// # Errors
    /// Whatever the store reports; a password or a write that fails is a line.
    pub async fn sync_secrets(
        &self,
        writer: &Writer,
        sync: &ComponentSync,
    ) -> Result<SecretsSyncReport, StoreError> {
        let (sets, only) = match *sync {
            ComponentSync::Workspace(workspace) => {
                (vec![writer.workspace_components(workspace).await?], None)
            }
            ComponentSync::Project(project) => {
                let mut sets = Vec::new();
                for summary in workspace_list(writer).await? {
                    if summary
                        .projects
                        .iter()
                        .any(|each| each.project_id == project)
                    {
                        sets.push(writer.workspace_components(summary.workspace_id).await?);
                    }
                }
                (sets, Some(project))
            }
        };
        let mut report = SecretsSyncReport::default();
        for set in &sets {
            let members = bound_members(writer, set).await?;
            let mut passwords = BTreeMap::new();
            {
                let lock = self.compose_lock(set.workspace_id);
                let _held = lock.lock().await;
                for instance in instances(set) {
                    if instance.password.is_some() {
                        let got = self
                            .ensure_password(set, &members, &instance)
                            .await
                            .map_err(|err| err.to_string());
                        passwords.insert(instance_key(&instance), (instance, got));
                    }
                }
            }
            for member in &members {
                if only.is_some_and(|project| project != member.id) {
                    continue;
                }
                let line = self.sync_member(set, member, &passwords).await;
                report.failed |= line.is_err();
                report.lines.push(line.unwrap_or_else(|line| line));
            }
            if only.is_none() {
                // A password no bound member reads failed nowhere else: one line of its own.
                for (instance, got) in passwords.values() {
                    let read = users(set, instance)
                        .iter()
                        .any(|user| members.iter().any(|member| member.id == *user));
                    if let (Err(why), false) = (got, read) {
                        report.failed = true;
                        report.lines.push(format!("{}: {why}", instance.label(set)));
                    }
                }
            }
        }
        Ok(report)
    }

    /// One bound member's sync line: `Ok` what was written, `Err` why nothing was.
    async fn sync_member(
        &self,
        set: &WorkspaceComponents,
        member: &Project,
        passwords: &BTreeMap<String, (Instance, Result<Zeroizing<String>, String>)>,
    ) -> Result<String, String> {
        let slug = set
            .projects
            .iter()
            .find(|each| each.id == member.id)
            .map_or_else(|| member.id.to_string(), |each| each.slug.clone());
        let fail = |why: String| format!("{slug}: {why}");
        if self.secrets.is_none() {
            return Err(fail(NO_IDENTITY.to_owned()));
        }
        let Some(scope) = folder_scope(set, member).map_err(&fail)? else {
            return Err(fail("its secret binding has no folder here".to_owned()));
        };
        let (mut values, _) = run_env(set, member.id);
        for instance in project_instances(set, member.id) {
            let Some(var) = instance
                .password
                .as_ref()
                .and_then(|password| password.project_var.clone())
            else {
                continue;
            };
            let password = password_of(passwords, &instance).map_err(&fail)?;
            values.insert(var, password.as_str().to_owned());
        }
        let provider = self.provider().await.map_err(&fail)?;
        let report = provider
            .write_values(&scope, &ResolvedSecrets::new(values))
            .await
            .map_err(|err| fail(err.to_string()))?;
        Ok(format!(
            "{slug}: wrote {} ({})",
            scope.path(),
            report_words(&report)
        ))
    }

    /// The instance's password from its home, made once (plan D5, R-D1). Every instance's home is
    /// the OS keyring ([`PasswordVault`], by the workspace's id and the service, never a slug):
    /// an empty home adopts the first copy its bound users' folders hold under
    /// [`InstancePassword::project_var`](htui_core::instance::InstancePassword::project_var), in
    /// position order, else a fresh one is generated. The write is create-only: a value stored
    /// meanwhile wins and is returned (C-M1). Infisical gets copies from [`Self::sync_secrets`]
    /// only.
    ///
    /// # Errors
    /// A home or copy that cannot be read refuses and nothing is generated (R-SEC-4):
    /// [`BringUpError::Unavailable`] when the keyring or Infisical cannot be reached for now,
    /// [`BringUpError::Refused`] for a write the keyring refused, a binding that does not parse
    /// or an Infisical that refuses the read.
    async fn ensure_password(
        &self,
        set: &WorkspaceComponents,
        members: &[Project],
        instance: &Instance,
    ) -> Result<Zeroizing<String>, BringUpError> {
        let label = instance.label(set);
        let (Some(password), Some(service)) = (&instance.password, instance.services.first())
        else {
            return Err(BringUpError::Refused(format!("{label} has no password")));
        };
        let workspace = set.workspace_id;
        let read_label = label.clone();
        if let Some(found) = self
            .vault_call(
                move |vault, service| {
                    vault
                        .get(workspace, service)
                        .map_err(|why| BringUpError::Unavailable(unreadable(&read_label, &why)))
                },
                service,
            )
            .await?
        {
            return Ok(found);
        }
        let mut adopted = None;
        if let Some(var) = &password.project_var {
            for user in users(set, instance) {
                let Some(member) = members.iter().find(|member| member.id == user) else {
                    continue;
                };
                let Some(scope) = folder_scope(set, member)
                    .map_err(|why| BringUpError::Refused(unreadable(&label, &why)))?
                else {
                    continue;
                };
                let Some(source) = &self.secrets else {
                    return Err(BringUpError::Refused(unreadable(&label, NO_IDENTITY)));
                };
                let provider = source
                    .provider()
                    .await
                    .map_err(|err| copy_unreadable(&label, &err))?;
                adopted = read_key(&*provider, &scope, var)
                    .await
                    .map_err(|err| copy_unreadable(&label, &err))?;
                if adopted.is_some() {
                    break;
                }
            }
        }
        let chosen = adopted.unwrap_or_else(|| Zeroizing::new(generate_password()));
        self.vault_call(
            move |vault, service| {
                if let Some(theirs) = vault
                    .get(workspace, service)
                    .map_err(|why| BringUpError::Unavailable(unreadable(&label, &why)))?
                {
                    return Ok(theirs);
                }
                vault.set(workspace, service, &chosen).map_err(|why| {
                    BringUpError::Refused(format!(
                        "the password of {label} could not be stored: {why}"
                    ))
                })?;
                Ok(chosen)
            },
            service,
        )
        .await
    }

    /// `call` on the vault under `spawn_blocking` (`R-NF-3`); a vault task that panicked refuses.
    async fn vault_call<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn PasswordVault, &str) -> Result<T, BringUpError> + Send + 'static,
        service: &str,
    ) -> Result<T, BringUpError> {
        let vault = Arc::clone(&self.vault);
        let service = service.to_owned();
        blocking(move || call(&*vault, &service))
            .await
            .map_err(|err| BringUpError::Refused(err.to_string()))?
    }

    /// This box's Infisical provider, or why there is none.
    async fn provider(&self) -> Result<Arc<dyn SecretProvider>, String> {
        let Some(source) = &self.secrets else {
            return Err(NO_IDENTITY.to_owned());
        };
        source.provider().await.map_err(|err| err.to_string())
    }

    /// The `up` env of `instances`: each one's password under its compose variable.
    async fn up_env(
        &self,
        set: &WorkspaceComponents,
        members: &[Project],
        instances: &[&Instance],
    ) -> Result<Vec<(String, Zeroizing<String>)>, BringUpError> {
        let mut env = Vec::new();
        for instance in instances {
            if let Some(password) = &instance.password {
                let value = self.ensure_password(set, members, instance).await?;
                env.push((password.var.clone(), value));
            }
        }
        Ok(env)
    }

    /// D11: the host ports of `instances` that no running service of theirs holds, probed on
    /// this box; the first one bound refuses.
    async fn check_ports(
        &self,
        set: &WorkspaceComponents,
        instances: &[&Instance],
        rows: &[PsRow],
    ) -> Result<(), String> {
        let mut wanted = Vec::new();
        for instance in instances {
            let label = instance.label(set);
            for port in ports_to_check(set, instance, rows) {
                wanted.push((port, label.clone()));
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let probe = self.probe.clone();
        let taken = blocking(move || wanted.into_iter().find(|(port, _)| probe.bound(*port)))
            .await
            .map_err(|err| err.to_string())?;
        match taken {
            Some((port, label)) => Err(port_in_use(port, &label)),
            None => Ok(()),
        }
    }

    /// D10's per-workspace compose lock, shared with [`LocalComponents`].
    fn compose_lock(&self, workspace: WorkspaceId) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self
            .locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(lock) = map.get(&workspace).and_then(Weak::upgrade) {
            return lock;
        }
        map.retain(|_, weak| weak.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        map.insert(workspace, Arc::downgrade(&lock));
        lock
    }

    fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    /// D11 for a run (plan D9): every instance of the run's project that is not up, in one
    /// `up`, each required up after; answers the run's layer. R-D2: what may pass is
    /// [`BringUpError::Unavailable`] ([`compose_failure`], [`Self::ensure_password`]).
    async fn bring_up(&self, req: &BringUp<'_>) -> Result<ComponentsUp, BringUpError> {
        let set = req.set;
        let workspace = set.workspace_id;
        let home = self.home();
        let folder = req
            .folder_row
            .map(|row| PathBuf::from(&row.folder_path))
            .or_else(|| home.and_then(|home| workspace_folder(&set.workspace_slug, None, home)));
        let files = write_set_files(set, folder.as_deref(), home).await;
        if let Some(told) = files_refusal(&files, home) {
            return Err(BringUpError::Refused(told));
        }
        let lock = self.compose_lock(workspace);
        let _held = lock.lock().await;
        let target = compose_target(workspace, folder.as_deref());
        let rows = compose_ps(&*self.compose, &target)
            .await
            .map_err(compose_failure)?;
        let down: Vec<&Instance> = req
            .instances
            .iter()
            .filter(|instance| !instance_state(instance, &rows).is_up())
            .collect();
        self.check_ports(set, &down, &rows)
            .await
            .map_err(BringUpError::Refused)?;
        let mut secrets = BTreeMap::new();
        let mut env = Vec::new();
        for instance in req.instances {
            let Some(password) = &instance.password else {
                continue;
            };
            let value = self.ensure_password(set, req.members, instance).await?;
            if let Some(var) = &password.project_var {
                secrets.insert(var.clone(), value.as_str().to_owned());
            }
            if down.iter().any(|each| std::ptr::eq(*each, instance)) {
                env.push((password.var.clone(), value));
            }
        }
        if !down.is_empty() {
            let services: Vec<String> = down
                .iter()
                .flat_map(|instance| instance.services.iter().cloned())
                .collect();
            compose_up(&*self.compose, &target, &services, &env)
                .await
                .map_err(compose_failure)?;
            let rows = compose_ps(&*self.compose, &target)
                .await
                .map_err(compose_failure)?;
            for instance in &down {
                let state = instance_state(instance, &rows);
                if !state.is_up() {
                    return Err(BringUpError::Refused(did_not_come_up(
                        &instance.label(set),
                        state,
                    )));
                }
            }
        }
        let (vars, dropped) = run_env(set, req.project.id);
        if !dropped.is_empty() {
            tracing::warn!(
                run = %req.run,
                names = ?dropped,
                "component variables with htui's reserved prefix are left out of the run's env"
            );
        }
        Ok(ComponentsUp {
            layer: ComponentLayer {
                vars,
                secrets: ResolvedSecrets::new(secrets),
            },
            started: down.iter().map(|instance| instance.label(set)).collect(),
        })
    }
}

/// `workspace`'s compose target in `folder`; without one, a target whose `up` and `stop` refuse
/// and whose `ps` lists the project by name alone.
fn compose_target(workspace: WorkspaceId, folder: Option<&Path>) -> ComposeTarget {
    folder.map_or_else(
        || ComposeTarget {
            project: compose_project(workspace),
            file: None,
            dir: std::env::temp_dir(),
        },
        |folder| ComposeTarget::of(workspace, folder),
    )
}

/// A compose failure as a start's or stop's refusal.
fn compose_refusal(err: ComposeError) -> StoreError {
    StoreError::Constraint(err.to_string())
}

/// R-D2: a compose failure of a run's bring-up: a daemon out of reach or a deadline passed may
/// pass ([`BringUpError::Unavailable`]); no docker, no compose plugin or a failed verb refuse.
fn compose_failure(err: ComposeError) -> BringUpError {
    match err {
        ComposeError::Unreachable(_) | ComposeError::TimedOut(_) => {
            BringUpError::Unavailable(err.to_string())
        }
        ComposeError::NoDocker(_)
        | ComposeError::NoCompose
        | ComposeError::Spawn(_)
        | ComposeError::Failed { .. } => BringUpError::Refused(err.to_string()),
    }
}

/// What a password that could not be read is refused with: nothing was made over it.
fn unreadable(label: &str, why: &str) -> String {
    format!("the password of {label} could not be read, so none was made: {why}")
}

/// R-D2: a copy that could not be read from Infisical: an Infisical out of reach for now (no
/// answer, a login cooling down after one, a rate limit) or the source's keyring unreadable for
/// now may pass; any other answer refuses.
fn copy_unreadable(label: &str, err: &SecretError) -> BringUpError {
    let sentence = unreadable(label, &err.to_string());
    match err {
        SecretError::Unreachable { .. }
        | SecretError::LoginCoolingDown { .. }
        | SecretError::RateLimited { .. } => BringUpError::Unavailable(sentence),
        err if crate::secrets::is_keyring_failure(err) => BringUpError::Unavailable(sentence),
        _ => BringUpError::Refused(sentence),
    }
}

/// D11: `None` when the files let compose run (written, the compose file htui's own); else the
/// refusal, the files' told.
fn files_refusal(outcome: &FilesOutcome, home: Option<&Path>) -> Option<String> {
    match outcome {
        FilesOutcome::Written { kept_foreign, .. }
            if !kept_foreign.iter().any(|path| path.ends_with(COMPOSE_FILE)) =>
        {
            None
        }
        other => Some(other.told(home)),
    }
}

/// Every workspace, as the switcher lists them: a [`Writer`] has no such read of its own.
async fn workspace_list(writer: &Writer) -> Result<Vec<WorkspaceSummary>, StoreError> {
    match writer {
        Writer::Memory(store) => store.workspaces().await,
        Writer::Online(pg) => htui_core::store::WorkerHost::workspaces(pg).await,
    }
}

/// The workspace holding `component`.
async fn set_of(
    writer: &Writer,
    component: ComponentId,
) -> Result<WorkspaceComponents, StoreError> {
    for summary in workspace_list(writer).await? {
        let set = writer.workspace_components(summary.workspace_id).await?;
        if set.components.iter().any(|row| row.id == component) {
            return Ok(set);
        }
    }
    Err(StoreError::NotFound {
        entity: "component",
        id: component.to_string(),
    })
}

/// The instance a start or stop names; a project that does not use it refuses.
fn named_instance(
    set: &WorkspaceComponents,
    component: ComponentId,
    project: Option<ProjectId>,
) -> Result<Instance, StoreError> {
    instance_for(set, component, project).ok_or_else(|| {
        let name = set
            .components
            .iter()
            .find(|row| row.id == component)
            .map_or_else(|| component.to_string(), |row| row.name.clone());
        let user = project.map_or_else(String::new, |project| {
            set.projects
                .iter()
                .find(|each| each.id == project)
                .map_or_else(|| project.to_string(), |each| each.slug.clone())
        });
        StoreError::Constraint(not_used_by(&user, &name))
    })
}

/// The rows of `set`'s bound members, in position order.
async fn bound_members(
    writer: &Writer,
    set: &WorkspaceComponents,
) -> Result<Vec<Project>, StoreError> {
    let mut members = Vec::new();
    for project in set.projects.iter().filter(|project| project.bound) {
        if let Some(row) = writer.project(project.id).await? {
            members.push(row);
        }
    }
    Ok(members)
}

/// `project`'s Infisical folder in `set` (plan D6) at its binding's project and environment;
/// `None` when it is unbound or no member.
fn folder_scope(
    set: &WorkspaceComponents,
    project: &Project,
) -> Result<Option<SecretScope>, String> {
    let Some(scope) = project_scope(project).map_err(|err| err.to_string())? else {
        return Ok(None);
    };
    let Some(folder) = infisical_folder(set, project.id) else {
        return Ok(None);
    };
    SecretScope::new(scope.project_id(), scope.environment(), folder)
        .map(Some)
        .map_err(|err| err.to_string())
}

/// `key` in `scope`'s folder; a folder not made yet holds nothing.
async fn read_key(
    provider: &dyn SecretProvider,
    scope: &SecretScope,
    key: &str,
) -> Result<Option<Zeroizing<String>>, SecretError> {
    match provider.resolve(scope).await {
        Ok(values) => Ok(values
            .as_map()
            .get(key)
            .filter(|value| !value.is_empty())
            .map(|value| Zeroizing::new(value.clone()))),
        Err(SecretError::PathNotFound { .. }) => Ok(None),
        Err(err) => Err(err),
    }
}

/// An instance's key in a sync's passwords: its first service.
fn instance_key(instance: &Instance) -> String {
    instance.services.first().cloned().unwrap_or_default()
}

/// The ensured password of `instance`, or why it is missing.
fn password_of(
    passwords: &BTreeMap<String, (Instance, Result<Zeroizing<String>, String>)>,
    instance: &Instance,
) -> Result<Zeroizing<String>, String> {
    match passwords.get(&instance_key(instance)) {
        Some((_, Ok(password))) => Ok(password.clone()),
        Some((_, Err(why))) => Err(why.clone()),
        None => Err(format!(
            "the password of {} was not made",
            instance.component_name
        )),
    }
}

/// `2 created, 1 updated, 3 unchanged`: counts only.
fn report_words(report: &WriteReport) -> String {
    let parts: Vec<String> = [
        (report.created.len(), "created"),
        (report.updated.len(), "updated"),
        (report.unchanged.len(), "unchanged"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, word)| format!("{count} {word}"))
    .collect();
    if parts.is_empty() {
        "nothing to write".to_owned()
    } else {
        parts.join(", ")
    }
}

/// The host ports of `instance` whose service is not running (D11: a running service holds its
/// own).
fn ports_to_check(set: &WorkspaceComponents, instance: &Instance, rows: &[PsRow]) -> Vec<u16> {
    let running = running_services(instance, rows);
    let keys: Vec<&str> = set
        .components
        .iter()
        .find(|row| row.id == instance.component)
        .map(|component| {
            component
                .containers
                .iter()
                .filter(|key| {
                    component
                        .spec
                        .containers
                        .iter()
                        .any(|container| container.key == **key)
                })
                .map(String::as_str)
                .collect()
        })
        .unwrap_or_default();
    instance
        .ports
        .iter()
        .filter(|port| {
            keys.iter()
                .position(|key| *key == port.container)
                .and_then(|index| instance.services.get(index))
                .is_none_or(|service| !running.contains(service))
        })
        .map(|port| port.host)
        .collect::<BTreeSet<u16>>()
        .into_iter()
        .collect()
}

/// [`ComponentHost`] as the [`ComponentOps`] of the run runtimes (`spawn_hosted`'s and
/// `htui worker`'s): brings up a run's components before its first step, at the walk top of an
/// ordinary run and before an accept (plan D9). It reads no store: [`BringUp`] lends the rows.
#[derive(Debug, Clone)]
pub struct LocalComponents(Arc<ComponentHost>);

impl LocalComponents {
    /// The run runtime's ops over `host`, sharing its compose lock.
    #[must_use]
    pub const fn new(host: Arc<ComponentHost>) -> Self {
        Self(host)
    }
}

impl ComponentOps for LocalComponents {
    fn bring_up<'a>(
        &'a self,
        req: &'a BringUp<'a>,
    ) -> OpsFuture<'a, Result<ComponentsUp, BringUpError>> {
        Box::pin(self.0.bring_up(req))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_keyring_failure_while_reading_a_copy_may_pass() {
        use crate::secrets::{KEYRING_SILENT, KEYRING_UNREADABLE};
        use htui_core::secret::SecretError;
        for message in [
            KEYRING_SILENT.to_owned(),
            format!("{KEYRING_UNREADABLE}: no secret service"),
        ] {
            let answer = super::copy_unreadable("db", &SecretError::Config(message));
            assert!(
                matches!(answer, super::BringUpError::Unavailable(_)),
                "{answer:?}"
            );
        }
        let other = super::copy_unreadable("db", &SecretError::Config("a bad binding".into()));
        assert!(
            matches!(other, super::BringUpError::Refused(_)),
            "{other:?}"
        );
    }

    use std::collections::BTreeMap;
    use std::net::{Ipv4Addr, TcpListener};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use htui_agent::target_channel::ExecOutput;
    use htui_core::compose::{COMPOSE_FILE, HTUI_DIR, compose_project, default_ports, shift_ports};
    use htui_core::fixtures::ids;
    use htui_core::instance::{
        InstanceOf, InstanceState, LABEL_PROJECT, infisical_folder, instance_for,
        project_instances, run_env,
    };
    use htui_core::model::{
        Component, ComponentId, ComponentKind, NewComponent, Project, ProjectId, UseChoice,
        WorkspaceComponents, password_var,
    };
    use htui_core::secret::fake::{FakeSecretProvider, FakeSecretSource};
    use htui_core::secret::{
        INFISICAL, SecretError, SecretProvider as _, SecretScope, SecretSource,
    };
    use htui_core::store::{
        ComponentKindStore as _, ComponentStore as _, MemStore, ReadStore as _, StoreError,
    };
    use htui_orch::components::{
        BringUp, ComponentOps as _, ComposeCall, ComposeCli, ComposeError, did_not_come_up,
        port_in_use,
    };
    use htui_orch::fake::FakeCompose;
    use htui_orch::target::ops::OpsFuture;
    use htui_store::{Backend, Writer};

    use super::{
        ComponentHost, ComponentSync, KeyringVault, LocalComponents, MemoryVault, PasswordVault,
        REQUEST_NAMES, Retire,
    };
    use crate::components::{ComponentsChange, PortProbe, serve_with_home};
    use crate::store_worker::{StoreReply, StoreRequest};

    const SCOPE: &str = r#"{"project_id":"p1","environment":"dev","path":"/"}"#;

    /// The demo store, a throwaway home holding `workspaces/platform`, a fake compose, a memory
    /// vault and a storing Infisical.
    struct Bench {
        mem: MemStore,
        backend: Backend,
        home: tempfile::TempDir,
        compose: Arc<FakeCompose>,
        vault: Arc<MemoryVault>,
        provider: Arc<FakeSecretProvider>,
    }

    impl Bench {
        fn new() -> Self {
            Self::with(FakeCompose::new(), MemoryVault::default())
        }

        fn with(compose: FakeCompose, vault: MemoryVault) -> Self {
            let home = tempfile::tempdir().expect("a throwaway home");
            std::fs::create_dir_all(home.path().join("workspaces").join("platform"))
                .expect("Platform's folder");
            let mem = MemStore::demo();
            Self {
                backend: Backend::memory(mem.clone()),
                mem,
                home,
                compose: Arc::new(compose),
                vault: Arc::new(vault),
                provider: Arc::new(FakeSecretProvider::storing()),
            }
        }

        fn source(&self) -> Arc<dyn SecretSource> {
            Arc::new(FakeSecretSource::new(self.provider.clone()))
        }

        fn host(&self) -> ComponentHost {
            self.host_over(self.compose.clone(), Some(self.source()))
        }

        fn host_over(
            &self,
            compose: Arc<dyn ComposeCli>,
            secrets: Option<Arc<dyn SecretSource>>,
        ) -> ComponentHost {
            ComponentHost::new(
                compose,
                self.vault.clone(),
                secrets,
                Some(self.home.path().to_path_buf()),
            )
        }

        fn writer(&self) -> Writer {
            self.backend.writer().expect("a memory backend writes")
        }

        fn folder(&self) -> PathBuf {
            self.home.path().join("workspaces").join("platform")
        }

        fn compose_file(&self) -> PathBuf {
            self.folder().join(HTUI_DIR).join(COMPOSE_FILE)
        }

        fn bind(&self, project: ProjectId) {
            self.mem
                .set_project_secret_columns(project, Some(INFISICAL), Some(SCOPE));
        }

        async fn serve(&self, request: StoreRequest) -> Result<StoreReply, StoreError> {
            serve_with_home(&self.backend, &request, Some(self.home.path())).await
        }

        async fn kind(&self, slug: &str) -> ComponentKind {
            self.writer()
                .component_kinds()
                .await
                .expect("a memory read")
                .into_iter()
                .find(|kind| kind.slug == slug)
                .unwrap_or_else(|| panic!("`{slug}` is in the demo catalogue"))
        }

        /// Adds `name`, a `slug` component of Platform on `containers` (the kind's first when
        /// empty), through M2's request, on ports moved past every port stored or bound here.
        async fn add_on(
            &self,
            slug: &str,
            name: &str,
            containers: &[&str],
            project: Option<ProjectId>,
        ) -> Component {
            let kind = self.kind(slug).await;
            let containers: Vec<String> = if containers.is_empty() {
                vec![kind.spec.containers[0].key.clone()]
            } else {
                containers.iter().map(|key| (*key).to_owned()).collect()
            };
            let wanted = shift_ports(&default_ports(&kind.spec, &containers), ephemeral())
                .expect("an ephemeral port leaves room");
            let ports = match self
                .serve(StoreRequest::ProposeComponentPorts {
                    workspace: ids::WORKSPACE_PLATFORM,
                    wanted,
                })
                .await
            {
                Ok(StoreReply::ComponentPortsProposed { ports, .. }) => ports,
                other => panic!("the proposal answered {other:?}"),
            };
            let new = NewComponent {
                id: ComponentId::new(),
                workspace_id: ids::WORKSPACE_PLATFORM,
                project_id: project,
                name: name.to_owned(),
                kind_id: kind.id,
                version: kind.spec.default_version.clone(),
                containers,
                services: Vec::new(),
                ports,
            };
            let id = new.id;
            let change = changed(
                self.serve(StoreRequest::AddComponent { new: Box::new(new) })
                    .await,
            );
            change
                .read
                .set
                .components
                .into_iter()
                .find(|row| row.id == id)
                .expect("the added row")
        }

        async fn add(&self, slug: &str, name: &str) -> Component {
            self.add_on(slug, name, &[], None).await
        }

        async fn set_use(&self, component: ComponentId, project: ProjectId, to: UseChoice) {
            changed(
                self.serve(StoreRequest::SetComponentUse {
                    component,
                    project,
                    to,
                })
                .await,
            );
        }

        async fn set(&self) -> WorkspaceComponents {
            self.writer()
                .workspace_components(ids::WORKSPACE_PLATFORM)
                .await
                .expect("Platform's components")
        }

        async fn project(&self, id: ProjectId) -> Project {
            self.writer()
                .project(id)
                .await
                .expect("a memory read")
                .expect("a demo project")
        }

        /// `project`'s folder scope in the storing Infisical.
        async fn scope_of(&self, project: ProjectId) -> SecretScope {
            let folder = infisical_folder(&self.set().await, project).expect("a member");
            SecretScope::new("p1", "dev", folder).expect("a valid scope")
        }

        fn verbs(&self) -> Vec<&'static str> {
            self.compose.calls().iter().map(|call| call.verb).collect()
        }

        /// The value the first `up` passed as `var`.
        fn up_env(&self, var: &str) -> String {
            let index = self
                .compose
                .calls()
                .iter()
                .position(|call| call.verb == "up")
                .expect("an up");
            self.compose
                .env_of(index, var)
                .unwrap_or_else(|| panic!("the up passed {var}"))
        }
    }

    /// A retire of Platform's `component`.
    fn retire_component(component: ComponentId) -> Retire {
        Retire::Component {
            workspace: ids::WORKSPACE_PLATFORM,
            component,
        }
    }

    /// A port nothing on this box held a moment ago.
    fn ephemeral() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .expect("the kernel hands out a port")
            .port()
    }

    #[track_caller]
    fn changed(reply: Result<StoreReply, StoreError>) -> ComponentsChange {
        match reply {
            Ok(StoreReply::ComponentsChanged(change)) => *change,
            other => panic!("expected `ComponentsChanged`, not {other:?}"),
        }
    }

    #[track_caller]
    fn refusal<T: std::fmt::Debug>(answer: Result<T, StoreError>) -> String {
        match answer {
            Err(StoreError::Constraint(sentence)) => sentence,
            other => panic!("expected a refusal, not {other:?}"),
        }
    }

    fn ok(stdout: &str) -> Result<ExecOutput, ComposeError> {
        Ok(ExecOutput {
            code: Some(0),
            stdout: stdout.to_owned(),
            ..ExecOutput::default()
        })
    }

    /// One `docker compose ps --format json` line.
    fn row(service: &str, component: ComponentId, state: &str, health: &str) -> String {
        format!(
            r#"{{"Name":"htui-x-{service}-1","Service":"{service}","State":"{state}","Health":"{health}","Labels":"htui.component={component}"}}"#
        )
    }

    fn healthy(component: &Component) -> String {
        row(&component.name, component.id, "running", "healthy")
    }

    fn files_under(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).expect("a readable dir") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                out.extend(files_under(&path));
            } else {
                out.push(path);
            }
        }
        out
    }

    /// A compose whose `up` waits for the test to open its gate, counting the calls in flight.
    #[derive(Debug)]
    struct Gated {
        inner: FakeCompose,
        gate: tokio::sync::Semaphore,
        active: AtomicUsize,
        most: AtomicUsize,
        ups: AtomicUsize,
    }

    impl Gated {
        fn new() -> Self {
            Self {
                inner: FakeCompose::new(),
                gate: tokio::sync::Semaphore::new(0),
                active: AtomicUsize::new(0),
                most: AtomicUsize::new(0),
                ups: AtomicUsize::new(0),
            }
        }

        /// Waits (real time, bounded) until `n` ups are in flight or done.
        async fn ups_reached(&self, n: usize) {
            tokio::time::timeout(Duration::from_secs(10), async {
                while self.ups.load(Ordering::SeqCst) < n {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the up was reached");
        }
    }

    impl ComposeCli for Gated {
        fn run<'a>(
            &'a self,
            call: &'a ComposeCall,
        ) -> OpsFuture<'a, Result<ExecOutput, ComposeError>> {
            Box::pin(async move {
                let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.most.fetch_max(now, Ordering::SeqCst);
                if call.verb == "up" {
                    self.ups.fetch_add(1, Ordering::SeqCst);
                    let _open = self.gate.acquire().await.expect("the gate is never closed");
                }
                let out = self.inner.run(call).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                out
            })
        }
    }

    #[test]
    fn the_names_are_the_five_host_requests() {
        assert_eq!(
            REQUEST_NAMES,
            [
                "component_status",
                "start_component",
                "stop_component",
                "retire_components",
                "sync_component_secrets",
            ]
        );
        for name in REQUEST_NAMES {
            assert!(!crate::components::REQUEST_NAMES.contains(&name), "{name}");
        }
    }

    /// D11: the files are written first (a deleted compose file is back), then one `ps`, one
    /// `up` of that instance's services only, one `ps`; the status line names the state and the
    /// host port.
    #[tokio::test]
    async fn start_writes_files_then_ups_only_that_instances_services() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let _cache = bench.add("redis", "cache").await;
        std::fs::remove_file(bench.compose_file()).expect("M2 wrote it");
        bench.compose.answer("ps", ok(""));
        bench.compose.answer("ps", ok(&healthy(&db)));

        let toggled = bench
            .host()
            .start(&bench.writer(), db.id, None, None)
            .await
            .expect("started");

        assert!(bench.compose_file().is_file());
        assert_eq!(bench.verbs(), ["ps", "up", "ps"]);
        let up = &bench.compose.calls()[1];
        assert_eq!(up.args.last().map(String::as_str), Some("db"));
        assert!(!up.args.iter().any(|arg| arg == "cache"), "{:?}", up.args);
        let project = compose_project(ids::WORKSPACE_PLATFORM);
        assert!(up.args.contains(&project), "{:?}", up.args);
        assert_eq!(toggled.component, db.id);
        assert_eq!(toggled.of, InstanceOf::Workspace);
        assert_eq!(toggled.state, InstanceState::Healthy);
        assert_eq!(
            toggled.told,
            format!("db started · healthy · 127.0.0.1:{}", db.ports[0].host)
        );
    }

    /// Q2: the password reaches compose as an env var only: never in an argv, never in a file
    /// under the home.
    #[tokio::test]
    async fn the_password_is_env_only_never_in_args_or_files() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench
            .host()
            .start(&bench.writer(), db.id, None, None)
            .await
            .expect("started");

        let password = bench.up_env(&password_var("db"));
        assert_eq!(password.len(), 64);
        for call in bench.compose.calls() {
            assert!(
                call.args.iter().all(|arg| !arg.contains(&password)),
                "{call:?}"
            );
            assert!(!format!("{call:?}").contains(&password));
        }
        for file in files_under(bench.home.path()) {
            let bytes = std::fs::read(&file).expect("a readable file");
            assert!(
                !String::from_utf8_lossy(&bytes).contains(&password),
                "{} holds the password",
                file.display()
            );
        }
    }

    /// D5: a keyring home is generated at the first start and reused by the next.
    #[tokio::test]
    async fn a_password_is_generated_once_and_reused() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let host = bench.host();
        host.start(&bench.writer(), db.id, None, None)
            .await
            .expect("started");
        let first = bench.up_env(&password_var("db"));
        host.start(&bench.writer(), db.id, None, None)
            .await
            .expect("started again");
        let ups: Vec<usize> = bench
            .compose
            .calls()
            .iter()
            .enumerate()
            .filter(|(_, call)| call.verb == "up")
            .map(|(index, _)| index)
            .collect();
        assert_eq!(ups.len(), 2);
        assert_eq!(
            bench.compose.env_of(ups[1], &password_var("db")),
            Some(first.clone())
        );
        let held = bench.vault.held();
        assert_eq!(held.len(), 1);
        assert_eq!(
            held.get(&format!("{}/db", ids::WORKSPACE_PLATFORM)),
            Some(&first)
        );
    }

    /// R-D1: a bound project's own instance has its home in the keyring like every other; a start
    /// writes no Infisical folder, and the sync writes the copy to the owner's folder under its
    /// project variable, never under the compose variable.
    #[tokio::test]
    async fn a_bound_projects_own_instance_keeps_a_copy_in_infisical_and_its_home_in_the_keyring() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.set_use(db.id, ids::PROJECT_AGY, UseChoice::Own).await;
        bench.bind(ids::PROJECT_AGY);
        let set = bench.set().await;
        let own = instance_for(&set, db.id, Some(ids::PROJECT_AGY)).expect("agy's own");
        let var = own.password.as_ref().expect("postgres has one").var.clone();
        let service = own.services[0].clone();

        let toggled = bench
            .host()
            .start(&bench.writer(), db.id, Some(ids::PROJECT_AGY), None)
            .await
            .expect("started");

        assert_eq!(toggled.of, InstanceOf::Own(ids::PROJECT_AGY));
        let password = bench.up_env(&var);
        assert_eq!(
            bench
                .vault
                .held()
                .get(&format!("{}/{service}", ids::WORKSPACE_PLATFORM)),
            Some(&password)
        );
        let scope = bench.scope_of(ids::PROJECT_AGY).await;
        assert!(bench.provider.written(&scope).is_empty());

        let report = bench
            .host()
            .sync_secrets(
                &bench.writer(),
                &ComponentSync::Workspace(ids::WORKSPACE_PLATFORM),
            )
            .await
            .expect("synced");

        assert!(!report.failed, "{report:?}");
        let written = bench.provider.written(&scope);
        assert_eq!(written.get("PGPASSWORD"), Some(&password));
        assert_eq!(written.get(&var), None, "the compose variable is no copy");
    }

    /// R-D1: the home is keyed by the workspace's id, so a slug rename between two starts keeps
    /// the password; the sync writes its copy to the folder the new slug names.
    #[tokio::test]
    async fn a_rename_keeps_the_password() {
        use htui_core::model::WorkspacePatch;
        use htui_core::store::WriteStore as _;

        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.bind(ids::PROJECT_AGY);
        let host = bench.host();
        host.start(&bench.writer(), db.id, None, None)
            .await
            .expect("started");
        let first = bench.up_env(&password_var("db"));
        let old = bench.scope_of(ids::PROJECT_AGY).await;

        let row = bench
            .mem
            .workspace(ids::WORKSPACE_PLATFORM)
            .await
            .expect("a memory read")
            .expect("Platform");
        bench
            .mem
            .update_workspace(
                ids::WORKSPACE_PLATFORM,
                row.updated_at,
                WorkspacePatch {
                    slug: Some("renamed".to_owned()),
                    ..WorkspacePatch::default()
                },
            )
            .await
            .expect("the rename");
        std::fs::create_dir_all(bench.home.path().join("workspaces").join("renamed"))
            .expect("the renamed folder");
        host.start(&bench.writer(), db.id, None, None)
            .await
            .expect("started again");
        let ups: Vec<usize> = bench
            .compose
            .calls()
            .iter()
            .enumerate()
            .filter(|(_, call)| call.verb == "up")
            .map(|(index, _)| index)
            .collect();
        assert_eq!(ups.len(), 2);
        assert_eq!(
            bench.compose.env_of(ups[1], &password_var("db")),
            Some(first.clone())
        );

        host.sync_secrets(
            &bench.writer(),
            &ComponentSync::Workspace(ids::WORKSPACE_PLATFORM),
        )
        .await
        .expect("synced");

        let new = bench.scope_of(ids::PROJECT_AGY).await;
        assert_ne!(new.path(), old.path());
        assert_eq!(bench.provider.written(&new).get("PGPASSWORD"), Some(&first));
    }

    /// D5: an empty keyring home adopts the copy a bound user's folder holds, so boxes sharing
    /// a database converge.
    #[tokio::test]
    async fn a_keyring_home_adopts_an_infisical_copy() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.bind(ids::PROJECT_AGY);
        let scope = bench.scope_of(ids::PROJECT_AGY).await;
        bench
            .provider
            .write_values(
                &scope,
                &htui_core::secret::ResolvedSecrets::new(BTreeMap::from([(
                    "PGPASSWORD".to_owned(),
                    "copy-of-another-box".to_owned(),
                )])),
            )
            .await
            .expect("planted");

        bench
            .host()
            .start(&bench.writer(), db.id, None, None)
            .await
            .expect("started");

        assert_eq!(bench.up_env(&password_var("db")), "copy-of-another-box");
        assert_eq!(
            bench.vault.held().values().collect::<Vec<_>>(),
            ["copy-of-another-box"]
        );
    }

    /// R-SEC-4: a copy that cannot be read refuses; nothing is generated and nothing is up.
    #[tokio::test]
    async fn an_unreachable_infisical_refuses_instead_of_generating() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.bind(ids::PROJECT_AGY);
        let down: Arc<dyn SecretSource> = Arc::new(FakeSecretSource::new(Arc::new(
            FakeSecretProvider::failing(SecretError::Unreachable {
                endpoint: "/api/v4/secrets",
                cause: "connection refused".to_owned(),
            }),
        )));
        let host = bench.host_over(bench.compose.clone(), Some(down));

        let sentence = refusal(host.start(&bench.writer(), db.id, None, None).await);

        assert!(sentence.contains("connection refused"), "{sentence}");
        assert!(!bench.verbs().contains(&"up"));
        assert!(bench.vault.held().is_empty());
    }

    /// R-SEC-4: a keyring that cannot be read refuses; nothing is up.
    #[tokio::test]
    async fn a_broken_vault_refuses() {
        let bench = Bench::with(
            FakeCompose::new(),
            MemoryVault::broken("the keyring is locked"),
        );
        let db = bench.add("postgres", "db").await;

        let sentence = refusal(bench.host().start(&bench.writer(), db.id, None, None).await);

        assert!(sentence.contains("the keyring is locked"), "{sentence}");
        assert!(!bench.verbs().contains(&"up"));
    }

    /// D11: a host port held on this box refuses the start before any password or `up`.
    #[tokio::test]
    async fn start_refuses_a_port_bound_on_this_box() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let port = db.ports[0].host;
        let _held = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("the port is free");

        let sentence = refusal(bench.host().start(&bench.writer(), db.id, None, None).await);

        assert_eq!(sentence, format!("port {port} of db is in use on this box"));
        assert_eq!(bench.verbs(), ["ps"]);
        assert!(bench.vault.held().is_empty());
    }

    /// D11: a partly running instance's running services hold their own ports: only the others
    /// are re-checked.
    #[tokio::test]
    async fn start_of_a_partial_instance_skips_its_own_ports() {
        let bench = Bench::new();
        let cloud = bench.add_on("floci", "cloud", &["aws", "ui"], None).await;
        let set = bench.set().await;
        let instance = instance_for(&set, cloud.id, None).expect("the workspace instance");
        assert_eq!(instance.services, ["cloud-aws", "cloud-ui"]);
        let ui = cloud
            .ports
            .iter()
            .find(|port| port.container == "ui")
            .expect("the console's port")
            .host;
        bench.compose.answer(
            "ps",
            ok(&[
                row("cloud-aws", cloud.id, "exited", ""),
                row("cloud-ui", cloud.id, "running", ""),
            ]
            .join("\n")),
        );

        bench
            .host()
            .with_probe(PortProbe::holding([ui]))
            .start(&bench.writer(), cloud.id, None, None)
            .await
            .expect("started: the console's port is its own");

        assert!(bench.verbs().contains(&"up"));
    }

    /// D11: an unmarked compose file in `.htui/` is the person's: the start is refused with the
    /// files' told and compose never runs.
    #[tokio::test]
    async fn start_refuses_a_foreign_compose_file() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        std::fs::write(bench.compose_file(), "services: {}\n").expect("a person's file");

        let sentence = refusal(bench.host().start(&bench.writer(), db.id, None, None).await);

        assert!(sentence.contains("docker-compose.yml"), "{sentence}");
        assert!(sentence.contains("not written by htui"), "{sentence}");
        assert!(bench.compose.calls().is_empty());
    }

    /// D11: an instance already up is told so; nothing is started.
    #[tokio::test]
    async fn start_of_a_running_instance_tells_and_ups_nothing() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.compose.answer("ps", ok(&healthy(&db)));

        let toggled = bench
            .host()
            .start(&bench.writer(), db.id, None, None)
            .await
            .expect("told");

        assert_eq!(bench.verbs(), ["ps"]);
        assert_eq!(toggled.state, InstanceState::Healthy);
        assert_eq!(toggled.told, "db is already up · healthy");
        assert!(bench.vault.held().is_empty());
    }

    /// D3: without docker the start is refused with docker's own sentence.
    #[tokio::test]
    async fn start_without_docker_is_a_plain_refusal() {
        let bench = Bench::with(FakeCompose::missing(), MemoryVault::default());
        let db = bench.add("postgres", "db").await;

        let sentence = refusal(bench.host().start(&bench.writer(), db.id, None, None).await);

        assert_eq!(
            sentence,
            htui_agent::docker::no_docker_cli("no `docker` on PATH")
        );
        assert_eq!(bench.verbs(), ["ps"]);
        assert!(bench.vault.held().is_empty());
    }

    /// D11: a workspace whose folder is not on this box is refused with the files' told.
    #[tokio::test]
    async fn start_without_a_folder_refuses_with_its_told() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        std::fs::remove_dir_all(bench.folder()).expect("the folder goes");

        let sentence = refusal(bench.host().start(&bench.writer(), db.id, None, None).await);

        assert_eq!(sentence, "folder ~/workspaces/platform is not on this box");
        assert!(bench.compose.calls().is_empty());
    }

    /// Design §4.1: a stop tells that the data stays.
    #[tokio::test]
    async fn stop_tells_its_data_stays_in_its_volume() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.compose.answer("ps", ok(&healthy(&db)));
        let host = bench.host();

        let toggled = host
            .stop(&bench.writer(), db.id, None, None)
            .await
            .expect("stopped");

        assert_eq!(toggled.told, "db stopped · its data stays in its volume");
        assert_eq!(toggled.state, InstanceState::Stopped);
        assert_eq!(bench.verbs(), ["ps", "stop"]);
        assert_eq!(
            bench.compose.calls()[1].args.last().map(String::as_str),
            Some("db")
        );

        // Not running: told, nothing stopped.
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let toggled = bench
            .host()
            .stop(&bench.writer(), db.id, None, None)
            .await
            .expect("told");
        assert_eq!(toggled.told, "db is not running");
        assert_eq!(bench.verbs(), ["ps"]);
    }

    /// D10: a start for a project that does not use the component names both.
    #[tokio::test]
    async fn an_unused_projects_start_names_it() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench
            .set_use(db.id, ids::PROJECT_AGY, UseChoice::Unused)
            .await;

        let sentence = refusal(
            bench
                .host()
                .start(&bench.writer(), db.id, Some(ids::PROJECT_AGY), None)
                .await,
        );

        assert_eq!(sentence, "agy does not use db");
        assert!(bench.compose.calls().is_empty());
    }

    /// D4, D13: each instance's state from the rows; a container of no stored component is an
    /// orphan.
    #[tokio::test]
    async fn status_maps_rows_and_names_orphans() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let cache = bench.add("redis", "cache").await;
        bench.compose.answer(
            "ps",
            ok(&[
                healthy(&db),
                row("cache", cache.id, "exited", ""),
                row("old", ComponentId::new(), "running", ""),
            ]
            .join("\n")),
        );

        let read = bench
            .host()
            .status(&bench.writer(), ids::WORKSPACE_PLATFORM, None)
            .await
            .expect("read");

        assert_eq!(read.workspace, ids::WORKSPACE_PLATFORM);
        assert!(
            read.states
                .contains(&(db.id, InstanceOf::Workspace, InstanceState::Healthy))
        );
        assert!(
            read.states
                .contains(&(cache.id, InstanceOf::Workspace, InstanceState::Stopped))
        );
        assert_eq!(read.orphans, ["old"]);
        assert_eq!(read.docker, None);
        assert_eq!(bench.verbs(), ["ps"]);
    }

    /// D13: without docker the read is still `Ok`, with the sentence and no state.
    #[tokio::test]
    async fn status_without_docker_is_ok_with_a_line() {
        let bench = Bench::with(FakeCompose::missing(), MemoryVault::default());
        let _db = bench.add("postgres", "db").await;

        let read = bench
            .host()
            .status(&bench.writer(), ids::WORKSPACE_PLATFORM, None)
            .await
            .expect("still a read");

        assert!(read.states.is_empty());
        assert_eq!(
            read.docker,
            Some(htui_agent::docker::no_docker_cli("no `docker` on PATH"))
        );
    }

    /// D12: a retire lists by label and removes what it found; without docker there is nothing
    /// to remove here.
    #[tokio::test]
    async fn retire_removes_by_label_and_answers_without_docker() {
        let bench = Bench::new();
        let id = ComponentId::new();
        bench.compose.answer(
            "ps-labels",
            ok(r#"{"ID":"a1","Names":"htui-x-db-1","Labels":"htui.component=c"}"#),
        );

        let report = bench.host().retire(&retire_component(id)).await;

        assert_eq!(report.removed, ["htui-x-db-1"]);
        assert!(!report.failed);
        assert_eq!(report.line(), Some("removed htui-x-db-1"));
        assert_eq!(report.told, "removed htui-x-db-1");
        let calls = bench.compose.calls();
        assert!(
            calls[0]
                .args
                .contains(&format!("label=htui.component={id}")),
            "{:?}",
            calls[0].args
        );
        assert_eq!(calls[1].args, ["rm", "-f", "a1"]);

        let bench = Bench::with(FakeCompose::missing(), MemoryVault::default());
        let report = bench
            .host()
            .retire(&Retire::Workspace(ids::WORKSPACE_PLATFORM))
            .await;
        assert!(report.removed.is_empty());
        assert!(
            report.told.contains("nothing to remove here"),
            "{}",
            report.told
        );
        assert!(!report.failed);
        assert_eq!(report.line(), None, "C-L6: nothing removed, nothing said");

        // A failure names the command that removes them by hand.
        let bench = Bench::new();
        bench.compose.answer(
            "ps-labels",
            Ok(ExecOutput {
                code: Some(1),
                stderr: "boom\n".to_owned(),
                ..ExecOutput::default()
            }),
        );
        let report = bench.host().retire(&retire_component(id)).await;
        assert!(report.failed);
        assert_eq!(report.line(), Some(report.told.as_str()));
        assert!(report.told.contains("docker rm -f"), "{}", report.told);
        assert!(
            report.told.contains(&format!("label=htui.component={id}")),
            "{}",
            report.told
        );
    }

    /// D12: a deleted project's project-only components carry its label, so a retire by that
    /// label finds them.
    #[tokio::test]
    async fn retire_project_finds_project_only_components() {
        let bench = Bench::new();
        let only = bench
            .add_on("redis", "cache", &[], Some(ids::PROJECT_AGY))
            .await;
        let text = std::fs::read_to_string(bench.compose_file()).expect("the compose file");
        assert!(
            text.contains(&format!("\"{LABEL_PROJECT}\": \"{}\"", ids::PROJECT_AGY))
                || text.contains(&format!("\"{LABEL_PROJECT}\": {}", ids::PROJECT_AGY)),
            "{text}"
        );
        bench
            .compose
            .answer("ps-labels", ok(r#"{"ID":"c1","Names":"htui-x-cache-1"}"#));

        let report = bench
            .host()
            .retire(&Retire::Project {
                workspace: ids::WORKSPACE_PLATFORM,
                project: ids::PROJECT_AGY,
            })
            .await;

        assert_eq!(report.removed, ["htui-x-cache-1"]);
        let args = &bench.compose.calls()[0].args;
        assert!(
            args.contains(&format!("label={LABEL_PROJECT}={}", ids::PROJECT_AGY)),
            "{args:?} for {}",
            only.id
        );
    }

    /// D7: a bound member's folder gets its run env and its password copy; an unbound one gets
    /// nothing and no line.
    #[tokio::test]
    async fn sync_writes_each_bound_projects_env_and_copies_and_skips_unbound() {
        let bench = Bench::new();
        let _db = bench.add("postgres", "db").await;
        bench.bind(ids::PROJECT_AGY);

        let report = bench
            .host()
            .sync_secrets(
                &bench.writer(),
                &ComponentSync::Workspace(ids::WORKSPACE_PLATFORM),
            )
            .await
            .expect("synced");

        assert!(!report.failed, "{report:?}");
        assert_eq!(report.lines.len(), 1, "{report:?}");
        assert!(report.lines[0].starts_with("agy: "), "{report:?}");
        let password = bench
            .vault
            .held()
            .get(&format!("{}/db", ids::WORKSPACE_PLATFORM))
            .cloned()
            .expect("the sync generated the keyring home");
        assert!(!report.lines[0].contains(&password));
        let set = bench.set().await;
        let written = bench
            .provider
            .written(&bench.scope_of(ids::PROJECT_AGY).await);
        let (vars, _) = run_env(&set, ids::PROJECT_AGY);
        assert!(!vars.is_empty());
        for (name, value) in &vars {
            assert_eq!(written.get(name), Some(value), "{name}");
        }
        assert_eq!(written.get("PGPASSWORD"), Some(&password));
        assert!(
            bench
                .provider
                .written(&bench.scope_of(ids::PROJECT_HTUI).await)
                .is_empty()
        );
    }

    /// D7: without an Infisical identity each bound project is told so.
    #[tokio::test]
    async fn sync_without_a_source_tells_per_project() {
        let bench = Bench::new();
        let _db = bench.add("postgres", "db").await;
        bench.bind(ids::PROJECT_AGY);
        bench.bind(ids::PROJECT_HTUI);
        let host = bench.host_over(bench.compose.clone(), None);

        let report = host
            .sync_secrets(&bench.writer(), &ComponentSync::Project(ids::PROJECT_AGY))
            .await
            .expect("a report");

        assert!(report.failed);
        assert_eq!(report.lines, ["agy: no Infisical identity on this box"]);

        let report = host
            .sync_secrets(
                &bench.writer(),
                &ComponentSync::Workspace(ids::WORKSPACE_PLATFORM),
            )
            .await
            .expect("a report");
        assert_eq!(
            report.lines,
            [
                "htui: no Infisical identity on this box",
                "agy: no Infisical identity on this box"
            ]
        );
    }

    /// D8, D11: a bring-up answers the run env's vars and the passwords under their project
    /// variables, which its `Debug` never prints.
    #[tokio::test]
    async fn bring_up_answers_vars_and_masked_passwords() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.compose.answer("ps", ok(""));
        bench.compose.answer("ps", ok(&healthy(&db)));
        let set = bench.set().await;
        let project = bench.project(ids::PROJECT_HTUI).await;
        let instances = project_instances(&set, project.id);
        let ops = LocalComponents::new(Arc::new(bench.host()));

        let up = ops
            .bring_up(&BringUp {
                run: htui_core::model::RunId::new(),
                project: &project,
                set: &set,
                instances: &instances,
                members: &[],
                folder_row: None,
            })
            .await
            .expect("up");

        assert_eq!(up.started, ["db"]);
        assert_eq!(up.layer.vars, run_env(&set, project.id).0);
        let password = bench.up_env(&password_var("db"));
        assert_eq!(
            up.layer.secrets.as_map(),
            &BTreeMap::from([("PGPASSWORD".to_owned(), password.clone())])
        );
        assert!(!format!("{up:?}").contains(&password));
        assert!(bench.compose_file().is_file());
    }

    /// D11: a bring-up's bound users come from `BringUp.members`, not the store: a copy in a
    /// member's folder is adopted although the store says that project is unbound.
    #[tokio::test]
    async fn bring_up_reads_members_not_the_store() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.compose.answer("ps", ok(""));
        bench.compose.answer("ps", ok(&healthy(&db)));
        let set = bench.set().await;
        assert!(set.projects.iter().all(|project| !project.bound));
        let mut agy = bench.project(ids::PROJECT_AGY).await;
        agy.secret_provider = Some(INFISICAL.to_owned());
        agy.secret_scope = Some(SCOPE.to_owned());
        let scope = bench.scope_of(ids::PROJECT_AGY).await;
        bench
            .provider
            .write_values(
                &scope,
                &htui_core::secret::ResolvedSecrets::new(BTreeMap::from([(
                    "PGPASSWORD".to_owned(),
                    "from-a-member".to_owned(),
                )])),
            )
            .await
            .expect("planted");
        let project = bench.project(ids::PROJECT_HTUI).await;
        let instances = project_instances(&set, project.id);
        let ops = LocalComponents::new(Arc::new(bench.host()));

        let up = ops
            .bring_up(&BringUp {
                run: htui_core::model::RunId::new(),
                project: &project,
                set: &set,
                instances: &instances,
                members: std::slice::from_ref(&agy),
                folder_row: None,
            })
            .await
            .expect("up");

        assert_eq!(bench.up_env(&password_var("db")), "from-a-member");
        assert_eq!(
            up.layer
                .secrets
                .as_map()
                .get("PGPASSWORD")
                .map(String::as_str),
            Some("from-a-member")
        );
    }

    /// D11: an instance that is not up after `up` refuses the run, naming its state.
    #[tokio::test]
    async fn bring_up_refuses_an_instance_that_stays_unhealthy() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.compose.answer("ps", ok(""));
        bench
            .compose
            .answer("ps", ok(&row("db", db.id, "running", "unhealthy")));
        let set = bench.set().await;
        let project = bench.project(ids::PROJECT_HTUI).await;
        let instances = project_instances(&set, project.id);
        let ops = LocalComponents::new(Arc::new(bench.host()));

        let refused = ops
            .bring_up(&BringUp {
                run: htui_core::model::RunId::new(),
                project: &project,
                set: &set,
                instances: &instances,
                members: &[],
                folder_row: None,
            })
            .await
            .expect_err("refused");

        assert_eq!(
            refused,
            super::BringUpError::Refused(did_not_come_up("db", InstanceState::Unhealthy))
        );
    }

    /// D10: two starts on one workspace never run compose verbs side by side.
    #[tokio::test]
    async fn two_starts_on_one_workspace_run_one_after_the_other() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let cache = bench.add("redis", "cache").await;
        let gated = Arc::new(Gated::new());
        let host = Arc::new(bench.host_over(gated.clone(), Some(bench.source())));

        let first = tokio::spawn({
            let (host, writer) = (Arc::clone(&host), bench.writer());
            async move { host.start(&writer, db.id, None, None).await }
        });
        gated.ups_reached(1).await;
        let second = tokio::spawn({
            let (host, writer) = (Arc::clone(&host), bench.writer());
            async move { host.start(&writer, cache.id, None, None).await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            gated.inner.calls().len(),
            1,
            "the second waits for the lock"
        );
        gated.gate.add_permits(8);
        first.await.expect("joined").expect("started");
        second.await.expect("joined").expect("started");

        assert_eq!(gated.most.load(Ordering::SeqCst), 1);
        let verbs: Vec<&str> = gated.inner.calls().iter().map(|call| call.verb).collect();
        assert_eq!(verbs, ["ps", "up", "ps", "ps", "up", "ps"]);
    }

    /// D10: M2's inline components read is answered while an `up` is still running.
    #[tokio::test]
    async fn an_inline_components_read_is_not_blocked_by_an_up() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let gated = Arc::new(Gated::new());
        let host = Arc::new(bench.host_over(gated.clone(), Some(bench.source())));

        let start = tokio::spawn({
            let (host, writer) = (Arc::clone(&host), bench.writer());
            async move { host.start(&writer, db.id, None, None).await }
        });
        gated.ups_reached(1).await;
        let read = tokio::time::timeout(
            Duration::from_secs(10),
            bench.serve(StoreRequest::WorkspaceComponents(ids::WORKSPACE_PLATFORM)),
        )
        .await
        .expect("the read is not blocked by the up");
        assert!(matches!(read, Ok(StoreReply::WorkspaceComponents(_))));
        gated.gate.add_permits(8);
        start.await.expect("joined").expect("started");
    }

    /// C-M1: a sync waits for the workspace's compose lock a start holds, so both read the
    /// one password the start stored: the `up`, the keyring and the copy agree.
    #[tokio::test]
    async fn a_sync_and_a_start_agree_on_one_password() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.bind(ids::PROJECT_AGY);
        let gated = Arc::new(Gated::new());
        let host = Arc::new(bench.host_over(gated.clone(), Some(bench.source())));

        let start = tokio::spawn({
            let (host, writer) = (Arc::clone(&host), bench.writer());
            async move { host.start(&writer, db.id, None, None).await }
        });
        gated.ups_reached(1).await;
        let sync = tokio::spawn({
            let (host, writer) = (Arc::clone(&host), bench.writer());
            async move {
                host.sync_secrets(&writer, &ComponentSync::Workspace(ids::WORKSPACE_PLATFORM))
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!sync.is_finished(), "the sync waits for the start's lock");
        gated.gate.add_permits(8);
        start.await.expect("joined").expect("started");
        let report = sync.await.expect("joined").expect("synced");

        assert!(!report.failed, "{report:?}");
        let index = gated
            .inner
            .calls()
            .iter()
            .position(|call| call.verb == "up")
            .expect("an up");
        let up = gated
            .inner
            .env_of(index, &password_var("db"))
            .expect("the up's password");
        assert_eq!(bench.vault.held().values().collect::<Vec<_>>(), [&up]);
        assert_eq!(
            bench
                .provider
                .written(&bench.scope_of(ids::PROJECT_AGY).await)
                .get("PGPASSWORD"),
            Some(&up)
        );
    }

    /// A vault whose first read finds nothing and then holds `theirs`, as when another process
    /// stored a password between this host's read and its write.
    #[derive(Debug, Default)]
    struct Appearing {
        inner: MemoryVault,
        reads: AtomicUsize,
        sets: AtomicUsize,
    }

    impl PasswordVault for Appearing {
        fn get(
            &self,
            workspace: htui_core::model::WorkspaceId,
            service: &str,
        ) -> Result<Option<zeroize::Zeroizing<String>>, String> {
            let got = self.inner.get(workspace, service);
            if self.reads.fetch_add(1, Ordering::SeqCst) == 0 {
                self.inner.set(workspace, service, "theirs")?;
            }
            got
        }

        fn set(
            &self,
            workspace: htui_core::model::WorkspaceId,
            service: &str,
            password: &str,
        ) -> Result<(), String> {
            self.sets.fetch_add(1, Ordering::SeqCst);
            self.inner.set(workspace, service, password)
        }
    }

    /// C-M1: the keyring write is create-only: a value that appeared since the first read wins,
    /// is used and is never overwritten.
    #[tokio::test]
    async fn a_password_that_appears_meanwhile_wins() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let vault = Arc::new(Appearing::default());
        let host = ComponentHost::new(
            bench.compose.clone(),
            vault.clone(),
            Some(bench.source()),
            Some(bench.home.path().to_path_buf()),
        );

        host.start(&bench.writer(), db.id, None, None)
            .await
            .expect("started");

        assert_eq!(bench.up_env(&password_var("db")), "theirs");
        assert_eq!(vault.sets.load(Ordering::SeqCst), 0);
        assert_eq!(vault.inner.held().values().collect::<Vec<_>>(), ["theirs"]);
    }

    /// The Platform `htui` project's bring-up over `host`, with `members` as its bound users.
    async fn bring_up_over(
        bench: &Bench,
        host: ComponentHost,
        members: &[Project],
    ) -> Result<htui_orch::components::ComponentsUp, super::BringUpError> {
        let set = bench.set().await;
        let project = bench.project(ids::PROJECT_HTUI).await;
        let instances = project_instances(&set, project.id);
        LocalComponents::new(Arc::new(host))
            .bring_up(&BringUp {
                run: htui_core::model::RunId::new(),
                project: &project,
                set: &set,
                instances: &instances,
                members,
                folder_row: None,
            })
            .await
    }

    #[track_caller]
    fn unavailable<T: std::fmt::Debug>(answer: Result<T, super::BringUpError>) -> String {
        match answer {
            Err(super::BringUpError::Unavailable(sentence)) => sentence,
            other => panic!("expected Unavailable, not {other:?}"),
        }
    }

    #[track_caller]
    fn refused_up<T: std::fmt::Debug>(answer: Result<T, super::BringUpError>) -> String {
        match answer {
            Err(super::BringUpError::Refused(sentence)) => sentence,
            other => panic!("expected Refused, not {other:?}"),
        }
    }

    /// R-D2: a docker daemon that cannot be reached is passing: the run is retried.
    #[tokio::test]
    async fn bring_up_without_a_daemon_is_unavailable() {
        let bench = Bench::new();
        let _db = bench.add("postgres", "db").await;
        let down = htui_agent::docker::docker_unreachable("Cannot connect to the Docker daemon");
        bench
            .compose
            .answer("ps", Err(ComposeError::Unreachable(down.clone())));

        let sentence = unavailable(bring_up_over(&bench, bench.host(), &[]).await);

        assert_eq!(sentence, down);
        assert!(!bench.verbs().contains(&"up"));
    }

    /// R-D2: a compose call past its deadline is passing.
    #[tokio::test]
    async fn bring_up_past_a_compose_deadline_is_unavailable() {
        let bench = Bench::new();
        let _db = bench.add("postgres", "db").await;
        bench.compose.answer("ps", ok(""));
        bench.compose.answer(
            "up",
            Err(ComposeError::TimedOut(
                "`docker compose up` timed out".to_owned(),
            )),
        );

        let sentence = unavailable(bring_up_over(&bench, bench.host(), &[]).await);

        assert!(sentence.contains("timed out"), "{sentence}");
    }

    /// R-D2: a keyring that cannot be read is passing; nothing is generated, nothing is up.
    #[tokio::test]
    async fn bring_up_with_an_unreadable_keyring_is_unavailable() {
        let bench = Bench::with(
            FakeCompose::new(),
            MemoryVault::broken("the keyring is locked"),
        );
        let _db = bench.add("postgres", "db").await;

        let sentence = unavailable(bring_up_over(&bench, bench.host(), &[]).await);

        assert!(sentence.contains("the keyring is locked"), "{sentence}");
        assert!(!bench.verbs().contains(&"up"));
    }

    /// R-D2: an Infisical that cannot be reached while looking for a copy is passing; nothing is
    /// generated.
    #[tokio::test]
    async fn bring_up_with_infisical_unreachable_is_unavailable() {
        let bench = Bench::new();
        let _db = bench.add("postgres", "db").await;
        bench.bind(ids::PROJECT_AGY);
        let agy = bench.project(ids::PROJECT_AGY).await;
        let down: Arc<dyn SecretSource> = Arc::new(FakeSecretSource::new(Arc::new(
            FakeSecretProvider::failing(SecretError::Unreachable {
                endpoint: "/api/v4/secrets",
                cause: "connection refused".to_owned(),
            }),
        )));
        let host = bench.host_over(bench.compose.clone(), Some(down));

        let sentence = unavailable(bring_up_over(&bench, host, std::slice::from_ref(&agy)).await);

        assert!(sentence.contains("connection refused"), "{sentence}");
        assert!(bench.vault.held().is_empty());
        assert!(!bench.verbs().contains(&"up"));
    }

    /// R-D2: no docker installed refuses the run.
    #[tokio::test]
    async fn bring_up_without_docker_is_refused() {
        let bench = Bench::with(FakeCompose::missing(), MemoryVault::default());
        let _db = bench.add("postgres", "db").await;

        let sentence = refused_up(bring_up_over(&bench, bench.host(), &[]).await);

        assert_eq!(
            sentence,
            htui_agent::docker::no_docker_cli("no `docker` on PATH")
        );
    }

    /// R-D2: a port in use refuses the run (over a fake probe, C-L1).
    #[tokio::test]
    async fn bring_up_on_a_port_in_use_is_refused() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let port = db.ports[0].host;
        let host = bench.host().with_probe(PortProbe::holding([port]));

        let sentence = refused_up(bring_up_over(&bench, host, &[]).await);

        assert_eq!(sentence, port_in_use(port, "db"));
        assert!(!bench.verbs().contains(&"up"));
    }

    /// R-D2: a keyring that refuses the write refuses the run: retrying would not store it.
    #[tokio::test]
    async fn bring_up_whose_password_cannot_be_stored_is_refused() {
        let bench = Bench::with(
            FakeCompose::new(),
            MemoryVault::read_only("the keyring refused the item"),
        );
        let _db = bench.add("postgres", "db").await;

        let sentence = refused_up(bring_up_over(&bench, bench.host(), &[]).await);

        assert!(sentence.contains("could not be stored"), "{sentence}");
        assert!(
            sentence.contains("the keyring refused the item"),
            "{sentence}"
        );
        assert!(!bench.verbs().contains(&"up"));
    }

    /// C-L2: a retire takes its workspace's compose lock, so it never runs beside an `up`.
    #[tokio::test]
    async fn a_retire_waits_for_the_workspaces_compose_lock() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let gated = Arc::new(Gated::new());
        let host = Arc::new(bench.host_over(gated.clone(), Some(bench.source())));

        let start = tokio::spawn({
            let (host, writer) = (Arc::clone(&host), bench.writer());
            async move { host.start(&writer, db.id, None, None).await }
        });
        gated.ups_reached(1).await;
        let retire = tokio::spawn({
            let host = Arc::clone(&host);
            async move { host.retire(&retire_component(db.id)).await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !retire.is_finished(),
            "the retire waits for the start's lock"
        );
        assert!(
            !gated
                .inner
                .calls()
                .iter()
                .any(|call| call.verb == "ps-labels"),
            "nothing was listed beside the up"
        );
        gated.gate.add_permits(8);
        start.await.expect("joined").expect("started");
        let report = retire.await.expect("joined");

        assert_eq!(gated.most.load(Ordering::SeqCst), 1);
        assert!(!report.failed, "{report:?}");
    }

    /// C-L1: the host's port check goes through its probe: a port the fake holds refuses with the
    /// sentence the real-bind test pins.
    #[tokio::test]
    async fn the_port_check_uses_the_hosts_probe() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        let port = db.ports[0].host;

        let sentence = refusal(
            bench
                .host()
                .with_probe(PortProbe::holding([port]))
                .start(&bench.writer(), db.id, None, None)
                .await,
        );

        assert_eq!(sentence, format!("port {port} of db is in use on this box"));
        bench
            .host()
            .with_probe(PortProbe::holding([]))
            .start(&bench.writer(), db.id, None, None)
            .await
            .expect("nothing held: started");
    }

    /// D5: the OS keyring vault round-trips through the fake keyring.
    #[tokio::test]
    async fn keyring_vault_round_trips() {
        let _guard = htui_store::testkit::mock_keyring().await;
        let workspace = ids::WORKSPACE_PLATFORM;
        assert_eq!(KeyringVault.get(workspace, "db").expect("readable"), None);
        KeyringVault.set(workspace, "db", "f00d").expect("stored");
        assert_eq!(
            KeyringVault
                .get(workspace, "db")
                .expect("readable")
                .as_deref()
                .map(String::as_str),
            Some("f00d")
        );
    }
}
