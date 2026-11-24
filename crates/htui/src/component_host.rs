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
//! - **Passwords** (D5) are env vars of the `up` only, never in an argv or a file. An instance's
//!   home is Infisical for an own or project-only instance of a bound project, else the OS
//!   keyring ([`PasswordVault`]). A home that cannot be read refuses; nothing is generated over
//!   an unknown.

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

use crate::components::{FilesOutcome, blocking, bound, folder_of, write_set_files};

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
}

#[cfg(any(test, feature = "testkit"))]
impl MemoryVault {
    /// A vault refusing every read and write with `why`.
    #[must_use]
    pub fn broken(why: &str) -> Self {
        Self {
            held: Mutex::default(),
            broken: Some(why.to_owned()),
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
        if let Some(why) = &self.broken {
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

/// Which containers a retire removes, by label (plan D12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retire {
    /// A removed component's: every instance of it.
    Component(ComponentId),
    /// A project's own instance of a component, after its use left own.
    Instance {
        /// The component.
        component: ComponentId,
        /// The project.
        project: ProjectId,
    },
    /// A deleted workspace's.
    Workspace(WorkspaceId),
    /// A deleted project's: its own instances and its project-only components.
    Project(ProjectId),
}

/// What a retire removed (plan D12).
#[derive(Debug, Clone)]
pub struct RetireReport {
    /// The containers removed, by name.
    pub removed: Vec<String>,
    /// The status line; a failure names the command that removes them by hand.
    pub told: String,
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
            locks: Mutex::default(),
        }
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
            .map_err(StoreError::Constraint)?;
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

    /// Removes the containers `retire` names, by label (plan D12); named volumes stay. Needs no
    /// store; without docker there is nothing to remove here. A failure is told with the
    /// command that removes them by hand.
    pub async fn retire(&self, retire: &Retire) -> RetireReport {
        let filters: Vec<(&str, String)> = match *retire {
            Retire::Component(component) => vec![(LABEL_COMPONENT, component.to_string())],
            Retire::Instance { component, project } => vec![
                (LABEL_COMPONENT, component.to_string()),
                (LABEL_PROJECT, project.to_string()),
            ],
            Retire::Workspace(workspace) => vec![(LABEL_WORKSPACE, workspace.to_string())],
            Retire::Project(project) => vec![(LABEL_PROJECT, project.to_string())],
        };
        match remove_labelled(&*self.compose, &filters).await {
            Ok(removed) if removed.is_empty() => RetireReport {
                removed,
                told: "no container to remove".to_owned(),
            },
            Ok(removed) => RetireReport {
                told: format!("removed {}", removed.join(", ")),
                removed,
            },
            Err(ComposeError::NoDocker(why)) => RetireReport {
                removed: Vec::new(),
                told: format!("{why}: nothing to remove here"),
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
                }
            }
        }
    }

    /// Ensures every password home of the workspace(s), then writes each bound member's
    /// component secrets to its Infisical folder (plan D7): its run env, the passwords of the
    /// instances it uses under their project variables, and the homes of its own instances.
    /// [`ComponentSync::Project`] writes that project's folder only, in each of its workspaces.
    /// Never a value in a line.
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
            for instance in instances(set) {
                if instance.password.is_some() {
                    let got = self.ensure_password(set, &members, &instance).await;
                    passwords.insert(instance_key(&instance), (instance, got));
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
        for (instance, _) in passwords.values() {
            if instance.owner() == Some(member.id)
                && let Some(spec) = &instance.password
            {
                let password = password_of(passwords, instance).map_err(&fail)?;
                values.insert(spec.var.clone(), password.as_str().to_owned());
            }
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

    /// The instance's password from its home, made once (plan D5). An own or project-only
    /// instance of a bound project (in `members`) keeps it in that project's Infisical folder,
    /// under [`InstancePassword::var`](htui_core::instance::InstancePassword::var); every other
    /// in the keyring, which adopts the first copy its bound users' folders hold before
    /// generating. A home or copy that cannot be read refuses (R-SEC-4).
    async fn ensure_password(
        &self,
        set: &WorkspaceComponents,
        members: &[Project],
        instance: &Instance,
    ) -> Result<Zeroizing<String>, String> {
        let label = instance.label(set);
        let unreadable = |why: String| {
            format!("the password of {label} could not be read, so none was made: {why}")
        };
        let unstored = |why: String| format!("the password of {label} could not be stored: {why}");
        let (Some(password), Some(service)) = (&instance.password, instance.services.first())
        else {
            return Err(format!("{label} has no password"));
        };
        let owner = instance
            .owner()
            .and_then(|owner| members.iter().find(|member| member.id == owner));
        if let Some(owner) = owner
            && let Some(scope) = folder_scope(set, owner).map_err(unreadable)?
        {
            let provider = self.provider().await.map_err(unreadable)?;
            if let Some(found) = read_key(&*provider, &scope, &password.var)
                .await
                .map_err(unreadable)?
            {
                return Ok(found);
            }
            let fresh = Zeroizing::new(generate_password());
            let values = ResolvedSecrets::new(BTreeMap::from([(
                password.var.clone(),
                fresh.as_str().to_owned(),
            )]));
            provider
                .write_values(&scope, &values)
                .await
                .map_err(|err| unstored(err.to_string()))?;
            return Ok(fresh);
        }
        let workspace = set.workspace_id;
        if let Some(found) = self
            .vault_call(move |vault, service| vault.get(workspace, service), service)
            .await
            .map_err(unreadable)?
        {
            return Ok(found);
        }
        let mut adopted = None;
        if let Some(var) = &password.project_var {
            for user in users(set, instance) {
                let Some(member) = members.iter().find(|member| member.id == user) else {
                    continue;
                };
                let Some(scope) = folder_scope(set, member).map_err(unreadable)? else {
                    continue;
                };
                let provider = self.provider().await.map_err(unreadable)?;
                adopted = read_key(&*provider, &scope, var)
                    .await
                    .map_err(unreadable)?;
                if adopted.is_some() {
                    break;
                }
            }
        }
        let chosen = adopted.unwrap_or_else(|| Zeroizing::new(generate_password()));
        let value = chosen.clone();
        self.vault_call(
            move |vault, service| vault.set(workspace, service, &value),
            service,
        )
        .await
        .map_err(unstored)?;
        Ok(chosen)
    }

    /// `call` on the vault under `spawn_blocking` (`R-NF-3`).
    async fn vault_call<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn PasswordVault, &str) -> Result<T, String> + Send + 'static,
        service: &str,
    ) -> Result<T, String> {
        let vault = Arc::clone(&self.vault);
        let service = service.to_owned();
        blocking(move || call(&*vault, &service))
            .await
            .map_err(|err| err.to_string())?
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
    ) -> Result<Vec<(String, Zeroizing<String>)>, String> {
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
        let taken = blocking(move || wanted.into_iter().find(|(port, _)| bound(*port)))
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
    /// `up`, each required up after; answers the run's layer.
    async fn bring_up(&self, req: &BringUp<'_>) -> Result<ComponentsUp, String> {
        let set = req.set;
        let workspace = set.workspace_id;
        let home = self.home();
        let folder = req
            .folder_row
            .map(|row| PathBuf::from(&row.folder_path))
            .or_else(|| home.and_then(|home| workspace_folder(&set.workspace_slug, None, home)));
        let files = write_set_files(set, folder.as_deref(), home).await;
        if let Some(told) = files_refusal(&files, home) {
            return Err(told);
        }
        let lock = self.compose_lock(workspace);
        let _held = lock.lock().await;
        let target = compose_target(workspace, folder.as_deref());
        let rows = compose_ps(&*self.compose, &target)
            .await
            .map_err(|err| err.to_string())?;
        let down: Vec<&Instance> = req
            .instances
            .iter()
            .filter(|instance| !instance_state(instance, &rows).is_up())
            .collect();
        self.check_ports(set, &down, &rows).await?;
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
                .map_err(|err| err.to_string())?;
            let rows = compose_ps(&*self.compose, &target)
                .await
                .map_err(|err| err.to_string())?;
            for instance in &down {
                let state = instance_state(instance, &rows);
                if !state.is_up() {
                    return Err(did_not_come_up(&instance.label(set), state));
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
) -> Result<Option<Zeroizing<String>>, String> {
    match provider.resolve(scope).await {
        Ok(values) => Ok(values
            .as_map()
            .get(key)
            .filter(|value| !value.is_empty())
            .map(|value| Zeroizing::new(value.clone()))),
        Err(SecretError::PathNotFound { .. }) => Ok(None),
        Err(err) => Err(err.to_string()),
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
        // MOD-117 M3 R-D2: every failure refuses until the host tells the passing ones apart.
        Box::pin(async move { self.0.bring_up(req).await.map_err(BringUpError::Refused) })
    }
}

#[cfg(test)]
mod tests {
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
    };
    use htui_orch::fake::FakeCompose;
    use htui_orch::target::ops::OpsFuture;
    use htui_store::{Backend, Writer};

    use super::{
        ComponentHost, ComponentSync, KeyringVault, LocalComponents, MemoryVault, PasswordVault,
        REQUEST_NAMES, Retire,
    };
    use crate::components::{ComponentsChange, serve_with_home};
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

    /// D5: a bound project's own instance keeps its password in its Infisical folder, under its
    /// service's variable; the keyring is not touched.
    #[tokio::test]
    async fn a_bound_projects_own_instance_keeps_its_password_in_infisical() {
        let bench = Bench::new();
        let db = bench.add("postgres", "db").await;
        bench.set_use(db.id, ids::PROJECT_AGY, UseChoice::Own).await;
        bench.bind(ids::PROJECT_AGY);
        let set = bench.set().await;
        let own = instance_for(&set, db.id, Some(ids::PROJECT_AGY)).expect("agy's own");
        let var = own.password.as_ref().expect("postgres has one").var.clone();

        let toggled = bench
            .host()
            .start(&bench.writer(), db.id, Some(ids::PROJECT_AGY), None)
            .await
            .expect("started");

        assert_eq!(toggled.of, InstanceOf::Own(ids::PROJECT_AGY));
        let password = bench.up_env(&var);
        let written = bench
            .provider
            .written(&bench.scope_of(ids::PROJECT_AGY).await);
        assert_eq!(written.get(&var), Some(&password));
        assert!(bench.vault.held().is_empty());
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
        let _held = TcpListener::bind((Ipv4Addr::LOCALHOST, ui)).expect("the port is free");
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

        let report = bench.host().retire(&Retire::Component(id)).await;

        assert_eq!(report.removed, ["htui-x-db-1"]);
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
        let report = bench.host().retire(&Retire::Component(id)).await;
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
            .retire(&Retire::Project(ids::PROJECT_AGY))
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
