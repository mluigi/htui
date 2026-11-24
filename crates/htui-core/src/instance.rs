//! What one start or stop of a workspace's components acts on (MOD-117 M3, plan D2, D4-D6, D8):
//! its instances, the states `docker compose ps` reports for them, their generated passwords,
//! the Infisical folder a project's component secrets go to and the variables a run's steps get.
//! Everything here is pure: htui-orch runs compose, htui reads and writes the secrets.
//!
//! An [`Instance`] is a workspace component's workspace instance, a project's own instance of one
//! ([`ProjectUse::Own`], under its frozen instance word), or a project-only component's (its
//! owner's). `compose`'s private enumeration of the same instances writes the compose file; a
//! unit test pins that both list the same services.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

pub use crate::compose::{LABEL_COMPONENT, LABEL_PROJECT, LABEL_WORKSPACE};
use crate::compose::{env_file_names, id8, project_env};
use crate::model::component::{
    Component, ComponentPort, ProjectUse, WorkspaceComponents, compose_word, instance_services,
    password_var,
};
use crate::model::ids::{ComponentId, ProjectId};
use crate::secret::RESERVED_PREFIX;

/// Whose instance of a component it is (plan D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceOf {
    /// A workspace component's workspace instance.
    Workspace,
    /// A project's own instance of a workspace component.
    Own(ProjectId),
    /// A project-only component's, of its owner.
    ProjectOnly(ProjectId),
}

/// An instance's generated password (plan D5, R-D1): a kind with `password` has one container,
/// so an instance has at most one. Its home is the OS keyring
/// (`component-password/<workspace uuid>/<service>`) for every instance; Infisical holds only
/// copies, in each bound user's [`infisical_folder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstancePassword {
    /// The variable it reaches compose under: [`password_var`] of the instance's service.
    pub var: String,
    /// The variable a project using the instance gets it as (`PGPASSWORD`), if the kind names
    /// one.
    pub project_var: Option<String>,
}

/// One instance (plan D2): what one `up` or `stop` acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    /// The component.
    pub component: ComponentId,
    /// Its name.
    pub component_name: String,
    /// Whose instance it is.
    pub of: InstanceOf,
    /// Its compose services, in spec order.
    pub services: Vec<String>,
    /// The host ports it publishes: the component's, or an own instance's.
    pub ports: Vec<ComponentPort>,
    /// Its generated password, when the kind has one.
    pub password: Option<InstancePassword>,
}

impl Instance {
    /// The project an own instance or a project-only component's instance belongs to; `None`
    /// for a workspace instance.
    #[must_use]
    pub const fn owner(&self) -> Option<ProjectId> {
        match self.of {
            InstanceOf::Workspace => None,
            InstanceOf::Own(project) | InstanceOf::ProjectOnly(project) => Some(project),
        }
    }

    /// What a person reads for it: `db`, or `db (own instance of agy)` by the project's slug
    /// (its id when it is no member).
    #[must_use]
    pub fn label(&self, set: &WorkspaceComponents) -> String {
        let InstanceOf::Own(project) = self.of else {
            return self.component_name.clone();
        };
        let slug = set
            .projects
            .iter()
            .find(|each| each.id == project)
            .map_or_else(|| project.to_string(), |each| each.slug.clone());
        format!("{} (own instance of {slug})", self.component_name)
    }
}

/// `component`'s instance `of`, under the instance `word` (`None`: not an own instance), on
/// `ports`.
fn instance_of(
    component: &Component,
    of: InstanceOf,
    word: Option<&str>,
    ports: &[ComponentPort],
) -> Instance {
    let services: Vec<String> = instance_services(component, word)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let password = component.spec.password.as_ref().and_then(|spec| {
        services.first().map(|service| InstancePassword {
            var: password_var(service),
            project_var: spec.project_var.clone(),
        })
    });
    Instance {
        component: component.id,
        component_name: component.name.clone(),
        of,
        services,
        ports: ports.to_vec(),
        password,
    }
}

/// `component`'s workspace instance, or a project-only component's.
fn base_instance(component: &Component) -> Instance {
    let of = component
        .project_id
        .map_or(InstanceOf::Workspace, InstanceOf::ProjectOnly);
    instance_of(component, of, None, &component.ports)
}

/// `project`'s own instance of the workspace component `component`, if its use is own.
fn own_instance(
    set: &WorkspaceComponents,
    component: &Component,
    project: ProjectId,
) -> Option<Instance> {
    set.uses
        .iter()
        .filter(|row| row.component_id == component.id && row.project_id == project)
        .find_map(|row| match (&row.use_, &row.instance) {
            (ProjectUse::Own(ports), Some(word)) => Some(instance_of(
                component,
                InstanceOf::Own(project),
                Some(word),
                ports,
            )),
            _ => None,
        })
}

/// `instances` in the compose file's order: by first service name, in byte order.
fn by_service(mut instances: Vec<Instance>) -> Vec<Instance> {
    instances.sort_by(|a, b| a.services.first().cmp(&b.services.first()));
    instances
}

/// Every instance the rows run (plan D2): each component's, and each own instance; by first
/// service name, in byte order.
#[must_use]
pub fn instances(set: &WorkspaceComponents) -> Vec<Instance> {
    let mut all = Vec::new();
    for component in &set.components {
        all.push(base_instance(component));
        if component.project_id.is_some() {
            continue;
        }
        all.extend(
            set.uses
                .iter()
                .filter(|row| row.component_id == component.id)
                .filter_map(|row| own_instance(set, component, row.project_id)),
        );
    }
    by_service(all)
}

/// The instance one start or stop names (plan D10): with `project` `None`, the workspace
/// instance of a workspace component or a project-only component's; with `Some`, the instance
/// that member project uses. `None` for an unknown component, a project that is no member, or
/// one that does not use it.
#[must_use]
pub fn instance_for(
    set: &WorkspaceComponents,
    component: ComponentId,
    project: Option<ProjectId>,
) -> Option<Instance> {
    let row = set.components.iter().find(|row| row.id == component)?;
    let Some(project) = project else {
        return Some(base_instance(row));
    };
    if !set.projects.iter().any(|each| each.id == project) {
        return None;
    }
    match set.use_of(component, project) {
        ProjectUse::Workspace => Some(base_instance(row)),
        ProjectUse::Own(_) => own_instance(set, row, project),
        ProjectUse::Unused => None,
    }
}

/// What `project`'s run starts (plan D2): its project-only components' instances and, for each
/// workspace component, the instance its use names; by first service name. Nothing for a
/// project that is no member.
#[must_use]
pub fn project_instances(set: &WorkspaceComponents, project: ProjectId) -> Vec<Instance> {
    by_service(
        set.components
            .iter()
            .filter_map(|component| instance_for(set, component.id, Some(project)))
            .collect(),
    )
}

/// The member projects that use `instance`, in position order: whose folders hold the
/// password's copies (plan D5, R-D1), searched in this order for one to adopt.
#[must_use]
pub fn users(set: &WorkspaceComponents, instance: &Instance) -> Vec<ProjectId> {
    set.projects
        .iter()
        .filter(|project| {
            instance_for(set, instance.component, Some(project.id))
                .is_some_and(|used| used.of == instance.of)
        })
        .map(|project| project.id)
        .collect()
}

/// One row of `docker compose ps --all --format json` (plan D3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsRow {
    /// The container's name.
    pub name: String,
    /// Its compose service (the `com.docker.compose.service` label when the row has no
    /// `Service`).
    pub service: String,
    /// Its state: `running`, `exited`, `created`…
    pub state: String,
    /// Its health: `healthy`, `unhealthy`, `starting`, or empty without a healthcheck.
    pub health: String,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
}

/// The label compose puts a container's service under.
const COMPOSE_SERVICE_LABEL: &str = "com.docker.compose.service";

/// The rows of `docker compose ps --all --format json` (plan D3): one JSON object per line, or
/// one JSON array of them (compose has printed both). `Labels` is read as compose's
/// `k=v,k=v` text or as an object.
///
/// # Errors
///
/// A sentence naming the first line (or the array) that is not a row.
pub fn parse_ps(stdout: &str) -> Result<Vec<PsRow>, String> {
    let text = stdout.trim();
    if text.starts_with('[') {
        let values: Vec<Value> = serde_json::from_str(text).map_err(|err| {
            format!("`docker compose ps` printed an array that is not JSON: {err}")
        })?;
        return values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                ps_row(value).ok_or_else(|| {
                    format!(
                        "`docker compose ps` printed entry {} that is not an object",
                        index + 1
                    )
                })
            })
            .collect();
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            let value: Value = serde_json::from_str(line).map_err(|err| {
                format!(
                    "`docker compose ps` printed line {} that is not JSON: {err}",
                    index + 1
                )
            })?;
            ps_row(&value).ok_or_else(|| {
                format!(
                    "`docker compose ps` printed line {} that is not an object",
                    index + 1
                )
            })
        })
        .collect()
}

/// One row from a JSON object; `None` for anything else.
fn ps_row(value: &Value) -> Option<PsRow> {
    let object = value.as_object()?;
    let text = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let labels: BTreeMap<String, String> = match object.get("Labels") {
        Some(Value::String(text)) => text
            .split(',')
            .filter_map(|pair| pair.split_once('='))
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect(),
        Some(Value::Object(map)) => map
            .iter()
            .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_owned())))
            .collect(),
        _ => BTreeMap::new(),
    };
    let name = Some(text("Name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| text("Names"));
    let service = Some(text("Service"))
        .filter(|service| !service.is_empty())
        .or_else(|| labels.get(COMPOSE_SERVICE_LABEL).cloned())
        .unwrap_or_default();
    Some(PsRow {
        name,
        service,
        state: text("State"),
        health: text("Health"),
        labels,
    })
}

/// An instance's state from its services' `ps` rows (plan D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceState {
    /// No container.
    Absent,
    /// Containers, none running.
    Stopped,
    /// Every service running, one still starting its healthcheck.
    Starting,
    /// Every service running, not all with a healthcheck, none unhealthy or starting.
    Running,
    /// Every service running and healthy.
    Healthy,
    /// Every service running, one unhealthy.
    Unhealthy,
    /// `up` of the instance's `of` services running.
    Partial {
        /// The services running.
        up: usize,
        /// The instance's services.
        of: usize,
    },
}

impl InstanceState {
    /// What a person reads: `healthy`, `stopped`, `2 of 3 up`…
    #[must_use]
    pub fn word(self) -> String {
        match self {
            Self::Absent => "absent".to_owned(),
            Self::Stopped => "stopped".to_owned(),
            Self::Starting => "starting".to_owned(),
            Self::Running => "running".to_owned(),
            Self::Healthy => "healthy".to_owned(),
            Self::Unhealthy => "unhealthy".to_owned(),
            Self::Partial { up, of } => format!("{up} of {of} up"),
        }
    }

    /// Whether the instance is up and usable: [`Self::Running`] or [`Self::Healthy`]. One
    /// starting, unhealthy or partly running is not.
    #[must_use]
    pub const fn is_up(self) -> bool {
        matches!(self, Self::Running | Self::Healthy)
    }
}

/// `instance`'s rows: those of its services whose component label, when present, is its own (a
/// re-added component's name can meet a removed one's container).
fn rows_of<'r>(instance: &Instance, rows: &'r [PsRow]) -> Vec<&'r PsRow> {
    let component = instance.component.to_string();
    rows.iter()
        .filter(|row| instance.services.contains(&row.service))
        .filter(|row| {
            row.labels
                .get(LABEL_COMPONENT)
                .is_none_or(|label| *label == component)
        })
        .collect()
}

fn is_running(row: &PsRow) -> bool {
    row.state.eq_ignore_ascii_case("running")
}

/// `instance`'s state from `rows` (plan D4): no row → absent; none running → stopped; every
/// service running → unhealthy if one is, starting if one is, healthy if all are, else running;
/// some running → partial.
#[must_use]
pub fn instance_state(instance: &Instance, rows: &[PsRow]) -> InstanceState {
    let mine = rows_of(instance, rows);
    if mine.is_empty() {
        return InstanceState::Absent;
    }
    let up = running_services(instance, rows).len();
    if up == 0 {
        return InstanceState::Stopped;
    }
    if up < instance.services.len() {
        return InstanceState::Partial {
            up,
            of: instance.services.len(),
        };
    }
    let running: Vec<&PsRow> = mine.into_iter().filter(|row| is_running(row)).collect();
    let health = |word: &str| {
        running
            .iter()
            .any(|row| row.health.eq_ignore_ascii_case(word))
    };
    if health("unhealthy") {
        InstanceState::Unhealthy
    } else if health("starting") {
        InstanceState::Starting
    } else if running
        .iter()
        .all(|row| row.health.eq_ignore_ascii_case("healthy"))
    {
        InstanceState::Healthy
    } else {
        InstanceState::Running
    }
}

/// `instance`'s services with a running container, in its order (plan D11's port re-check
/// leaves their ports alone).
#[must_use]
pub fn running_services(instance: &Instance, rows: &[PsRow]) -> Vec<String> {
    let mine = rows_of(instance, rows);
    instance
        .services
        .iter()
        .filter(|service| {
            mine.iter()
                .any(|row| row.service == **service && is_running(row))
        })
        .cloned()
        .collect()
}

/// The services of `rows` whose [`LABEL_COMPONENT`] names no component of `set` (plan D4): a
/// removal on another box, a failed retire. Listed in byte order, once each; never removed by a
/// read. A row without the label is not htui's and not listed.
#[must_use]
pub fn orphans(set: &WorkspaceComponents, rows: &[PsRow]) -> Vec<String> {
    let known: BTreeSet<String> = set
        .components
        .iter()
        .map(|component| component.id.to_string())
        .collect();
    rows.iter()
        .filter(|row| {
            row.labels
                .get(LABEL_COMPONENT)
                .is_some_and(|label| !known.contains(label))
        })
        .map(|row| row.service.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// A new instance password (plan D5): 64 lowercase hex digits from two random UUIDs.
#[must_use]
pub fn generate_password() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// The Infisical folder `project`'s component password **copies** go to (plan D6, R-D1):
/// `/<compose word of the workspace's slug>-<workspace id8>/<its env file's word>`, e.g.
/// `/platform-a1b2c3d4/api`, the word M2's [`env_file_names`] gives it (two colliding slugs get
/// distinct words). The id8 keeps two workspaces whose slugs share a word apart. The folder
/// follows the slugs, so a rename moves only where the copies go; the password's home is the
/// OS keyring, keyed by the workspace id and the frozen service name. `None` when it is no
/// member.
#[must_use]
pub fn infisical_folder(set: &WorkspaceComponents, project: ProjectId) -> Option<String> {
    let names = env_file_names(set);
    let file = names.get(&project)?;
    let word = file.strip_suffix(".env").unwrap_or(file);
    Some(format!(
        "/{}-{}/{word}",
        compose_word(&set.workspace_slug),
        id8(set.workspace_id.as_uuid())
    ))
}

/// The variables `project`'s run steps get from the components (plan D8): its
/// [`project_env`] variables, without any whose name starts with [`RESERVED_PREFIX`] (ASCII case
/// ignored); those names are answered second, for the caller to log.
#[must_use]
pub fn run_env(
    set: &WorkspaceComponents,
    project: ProjectId,
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut vars = BTreeMap::new();
    let mut dropped = Vec::new();
    for (name, value) in project_env(set, project).vars {
        let reserved = name
            .get(..RESERVED_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(RESERVED_PREFIX));
        if reserved {
            dropped.push(name);
        } else {
            vars.insert(name, value);
        }
    }
    (vars, dropped)
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use serde_json::json;

    use super::*;
    use crate::compose::default_ports;
    use crate::model::COMPONENT_SPEC_FORMAT;
    use crate::model::component::{ComponentProject, ComponentUseRow};
    use crate::model::component_kind::{ComponentKindSpec, EnvTemplate, bundled};
    use crate::model::ids::{ComponentKindId, WorkspaceId};

    fn t0() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).expect("a valid instant")
    }

    fn spec(slug: &str) -> ComponentKindSpec {
        bundled()
            .kinds
            .iter()
            .find(|(each, _)| each == slug)
            .map(|(_, spec)| spec.clone())
            .unwrap_or_else(|| panic!("`{slug}` is bundled"))
    }

    fn component(slug: &str, name: &str, containers: &[&str]) -> Component {
        let spec = spec(slug);
        let containers: Vec<String> = containers.iter().map(|key| (*key).to_owned()).collect();
        Component {
            id: ComponentId::new(),
            workspace_id: WorkspaceId::new(),
            project_id: None,
            name: name.to_owned(),
            kind_id: ComponentKindId::new(),
            kind_slug: slug.to_owned(),
            ports: default_ports(&spec, &containers),
            services: spec
                .services
                .as_ref()
                .map(|services| services.defaults.clone())
                .unwrap_or_default(),
            version: spec.default_version.clone(),
            spec,
            spec_format: COMPONENT_SPEC_FORMAT,
            containers,
            created_at: t0(),
            updated_at: t0(),
        }
    }

    fn project(slug: &str, bound: bool) -> ComponentProject {
        ComponentProject {
            id: ProjectId::new(),
            slug: slug.to_owned(),
            name: slug.to_owned(),
            bound,
        }
    }

    fn moved(ports: &[ComponentPort], by: u16) -> Vec<ComponentPort> {
        ports
            .iter()
            .map(|port| ComponentPort {
                host: port.host + by,
                ..port.clone()
            })
            .collect()
    }

    fn own(component: &Component, project: &ComponentProject, word: &str) -> ComponentUseRow {
        ComponentUseRow {
            component_id: component.id,
            project_id: project.id,
            use_: ProjectUse::Own(moved(&component.ports, 1000)),
            instance: Some(word.to_owned()),
            updated_at: t0(),
        }
    }

    fn unused(component: &Component, project: &ComponentProject) -> ComponentUseRow {
        ComponentUseRow {
            component_id: component.id,
            project_id: project.id,
            use_: ProjectUse::Unused,
            instance: None,
            updated_at: t0(),
        }
    }

    /// M2's compose fixture shape: `platform` with `htui`, `agy` and `web` (bound); `db` postgres
    /// (agy's own, web's unused); `cloud` floci with AWS, Azure and the console (htui's own);
    /// `search` meilisearch, `web`'s alone.
    #[derive(Clone)]
    struct Fixture {
        set: WorkspaceComponents,
        htui: ProjectId,
        agy: ProjectId,
        web: ProjectId,
        db: ComponentId,
        cloud: ComponentId,
        search: ComponentId,
    }

    fn fixture() -> Fixture {
        let htui = project("htui", false);
        let agy = project("agy", false);
        let web = project("web", true);
        let db = component("postgres", "db", &["main"]);
        let cloud = component("floci", "cloud", &["aws", "az", "ui"]);
        let mut search = component("meilisearch", "search", &["main"]);
        search.project_id = Some(web.id);
        let uses = vec![
            own(&db, &agy, "agy"),
            unused(&db, &web),
            own(&cloud, &htui, "htui"),
        ];
        let mut components = vec![db.clone(), cloud.clone(), search.clone()];
        components.sort_by(|a, b| a.name.cmp(&b.name));
        Fixture {
            set: WorkspaceComponents {
                workspace_id: WorkspaceId::new(),
                workspace_slug: "platform".to_owned(),
                projects: vec![htui.clone(), agy.clone(), web.clone()],
                components,
                uses,
            },
            htui: htui.id,
            agy: agy.id,
            web: web.id,
            db: db.id,
            cloud: cloud.id,
            search: search.id,
        }
    }

    fn services(instances: &[Instance]) -> Vec<Vec<&str>> {
        instances
            .iter()
            .map(|instance| instance.services.iter().map(String::as_str).collect())
            .collect()
    }

    #[test]
    fn instances_cover_workspace_own_and_project_only() {
        let f = fixture();
        let all = instances(&f.set);
        assert_eq!(
            services(&all),
            [
                vec!["cloud-aws", "cloud-az", "cloud-ui"],
                vec!["cloud-htui-aws", "cloud-htui-az", "cloud-htui-ui"],
                vec!["db"],
                vec!["db-agy"],
                vec!["search"],
            ]
        );
        assert_eq!(
            all.iter().map(|each| each.of).collect::<Vec<_>>(),
            [
                InstanceOf::Workspace,
                InstanceOf::Own(f.htui),
                InstanceOf::Workspace,
                InstanceOf::Own(f.agy),
                InstanceOf::ProjectOnly(f.web),
            ]
        );
        assert_eq!(all[3].ports, moved(&all[2].ports, 1000), "own ports");
        assert_eq!(all[3].component, f.db);
        assert_eq!(all[3].component_name, "db");
        assert_eq!(all[3].owner(), Some(f.agy));
        assert_eq!(all[2].owner(), None);
        assert_eq!(all[4].owner(), Some(f.web));
        assert_eq!(all[2].label(&f.set), "db");
        assert_eq!(all[3].label(&f.set), "db (own instance of agy)");
        assert_eq!(all[4].label(&f.set), "search");
    }

    #[test]
    fn instances_list_every_service_name() {
        let f = fixture();
        let listed: BTreeSet<String> = instances(&f.set)
            .into_iter()
            .flat_map(|instance| instance.services)
            .collect();
        let generated: BTreeSet<String> = f.set.service_names().into_iter().collect();
        assert_eq!(
            listed, generated,
            "compose's enumeration and this one agree"
        );
        assert_eq!(listed.len(), f.set.service_names().len(), "once each");
    }

    #[test]
    fn a_projects_instances_follow_its_use() {
        let f = fixture();
        let of = |project| {
            project_instances(&f.set, project)
                .into_iter()
                .map(|instance| (instance.component, instance.of))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of(f.htui),
            [
                (f.cloud, InstanceOf::Own(f.htui)),
                (f.db, InstanceOf::Workspace)
            ]
        );
        assert_eq!(
            of(f.agy),
            [
                (f.cloud, InstanceOf::Workspace),
                (f.db, InstanceOf::Own(f.agy))
            ]
        );
        assert_eq!(
            of(f.web),
            [
                (f.cloud, InstanceOf::Workspace),
                (f.search, InstanceOf::ProjectOnly(f.web))
            ],
            "db unused, search its own"
        );
        assert!(
            project_instances(&f.set, ProjectId::new()).is_empty(),
            "no member"
        );
        let workspace_db = instance_for(&f.set, f.db, None).expect("the workspace's");
        assert_eq!(users(&f.set, &workspace_db), [f.htui]);
        let cloud = instance_for(&f.set, f.cloud, None).expect("the workspace's");
        assert_eq!(users(&f.set, &cloud), [f.agy, f.web], "position order");
        let agy_db = instance_for(&f.set, f.db, Some(f.agy)).expect("agy's own");
        assert_eq!(users(&f.set, &agy_db), [f.agy]);
        let search = instance_for(&f.set, f.search, None).expect("web's");
        assert_eq!(users(&f.set, &search), [f.web]);
    }

    #[test]
    fn instance_for_none_is_the_workspace_or_project_only_instance() {
        let f = fixture();
        let of = |component, project| instance_for(&f.set, component, project).map(|i| i.of);
        assert_eq!(of(f.db, None), Some(InstanceOf::Workspace));
        assert_eq!(of(f.search, None), Some(InstanceOf::ProjectOnly(f.web)));
        assert_eq!(of(f.db, Some(f.htui)), Some(InstanceOf::Workspace));
        assert_eq!(of(f.db, Some(f.agy)), Some(InstanceOf::Own(f.agy)));
        assert_eq!(of(f.db, Some(f.web)), None, "unused");
        assert_eq!(
            of(f.search, Some(f.web)),
            Some(InstanceOf::ProjectOnly(f.web))
        );
        assert_eq!(
            of(f.search, Some(f.agy)),
            None,
            "another's project-only component"
        );
        assert_eq!(of(f.db, Some(ProjectId::new())), None, "no member");
        assert_eq!(of(ComponentId::new(), None), None, "no component");
        let own = instance_for(&f.set, f.db, Some(f.agy)).expect("agy's own");
        assert_eq!(own.services, ["db-agy"]);
    }

    #[test]
    fn passwords_ride_one_container_kinds_only() {
        let f = fixture();
        let password = |component, project| {
            instance_for(&f.set, component, project)
                .expect("an instance")
                .password
        };
        assert_eq!(
            password(f.db, None),
            Some(InstancePassword {
                var: "DB_PASSWORD".to_owned(),
                project_var: Some("PGPASSWORD".to_owned()),
            })
        );
        assert_eq!(
            password(f.db, Some(f.agy)),
            Some(InstancePassword {
                var: "DB_AGY_PASSWORD".to_owned(),
                project_var: Some("PGPASSWORD".to_owned()),
            })
        );
        assert_eq!(
            password(f.search, None),
            Some(InstancePassword {
                var: "SEARCH_PASSWORD".to_owned(),
                project_var: None,
            }),
            "meilisearch names no project variable"
        );
        assert_eq!(
            password(f.cloud, None),
            None,
            "floci has several containers"
        );
    }

    fn row(service: &str, state: &str, health: &str) -> PsRow {
        PsRow {
            name: format!("htui-3f9a2c41-{service}-1"),
            service: service.to_owned(),
            state: state.to_owned(),
            health: health.to_owned(),
            labels: BTreeMap::new(),
        }
    }

    #[test]
    fn ps_parses_ndjson_and_an_array_and_both_label_shapes() {
        let first = json!({
            "Name": "htui-3f9a2c41-db-1", "Service": "db", "State": "running",
            "Health": "healthy", "Labels": "htui.component=c1,com.docker.compose.project=htui-x",
        });
        let second = json!({
            "Name": "htui-3f9a2c41-search-1", "Service": "search", "State": "exited",
            "Health": "", "Labels": {"htui.component": "c2", "htui.project": "p1"},
        });
        let expected = vec![
            PsRow {
                labels: BTreeMap::from([
                    ("htui.component".to_owned(), "c1".to_owned()),
                    ("com.docker.compose.project".to_owned(), "htui-x".to_owned()),
                ]),
                ..row("db", "running", "healthy")
            },
            PsRow {
                labels: BTreeMap::from([
                    ("htui.component".to_owned(), "c2".to_owned()),
                    ("htui.project".to_owned(), "p1".to_owned()),
                ]),
                ..row("search", "exited", "")
            },
        ];
        let ndjson = format!("{first}\n\n{second}\n");
        assert_eq!(parse_ps(&ndjson), Ok(expected.clone()));
        let array = json!([first, second]).to_string();
        assert_eq!(parse_ps(&array), Ok(expected));
        assert_eq!(parse_ps(""), Ok(Vec::new()), "no container");
        assert_eq!(parse_ps("[]\n"), Ok(Vec::new()));
        let labelled = json!({
            "Names": "x", "State": "running", "Labels": "com.docker.compose.service=db",
        });
        let only = parse_ps(&labelled.to_string()).expect("a row");
        assert_eq!(
            (only[0].name.as_str(), only[0].service.as_str()),
            ("x", "db")
        );
    }

    #[test]
    fn ps_garbage_is_an_err_naming_the_line() {
        let good = json!({"Name": "a", "Service": "db", "State": "running"});
        let text = format!("{good}\nnot json\n");
        let err = parse_ps(&text).expect_err("garbage");
        assert!(err.contains("line 2"), "{err}");
        let err = parse_ps(&format!("{good}\n42\n")).expect_err("not an object");
        assert!(err.contains("line 2"), "{err}");
        let err = parse_ps("[1, 2").expect_err("a broken array");
        assert!(err.contains("array"), "{err}");
    }

    #[test]
    fn states_follow_rows() {
        let f = fixture();
        let db = instance_for(&f.set, f.db, None).expect("db");
        let cloud = instance_for(&f.set, f.cloud, None).expect("cloud");
        let state = |instance: &Instance, rows: &[PsRow]| instance_state(instance, rows);
        assert_eq!(state(&db, &[]), InstanceState::Absent);
        assert_eq!(
            state(&db, &[row("db-agy", "running", "healthy")]),
            InstanceState::Absent,
            "another instance's row"
        );
        assert_eq!(
            state(&db, &[row("db", "exited", "")]),
            InstanceState::Stopped
        );
        assert_eq!(
            state(&db, &[row("db", "running", "healthy")]),
            InstanceState::Healthy
        );
        assert_eq!(
            state(&db, &[row("db", "running", "")]),
            InstanceState::Running
        );
        assert_eq!(
            state(&db, &[row("db", "running", "starting")]),
            InstanceState::Starting
        );
        assert_eq!(
            state(&db, &[row("db", "running", "unhealthy")]),
            InstanceState::Unhealthy
        );
        let mut foreign = row("db", "running", "healthy");
        foreign
            .labels
            .insert(LABEL_COMPONENT.to_owned(), ComponentId::new().to_string());
        assert_eq!(
            state(&db, &[foreign]),
            InstanceState::Absent,
            "a removed component's container under the same name"
        );
        let two_of_three = [
            row("cloud-aws", "running", "healthy"),
            row("cloud-az", "exited", ""),
            row("cloud-ui", "running", ""),
        ];
        assert_eq!(
            state(&cloud, &two_of_three),
            InstanceState::Partial { up: 2, of: 3 }
        );
        assert_eq!(
            state(&cloud, &two_of_three[..1]),
            InstanceState::Partial { up: 1, of: 3 },
            "a service with no row is not up"
        );
        assert_eq!(
            state(
                &cloud,
                &[
                    row("cloud-aws", "running", "healthy"),
                    row("cloud-az", "running", "starting"),
                    row("cloud-ui", "running", "unhealthy"),
                ]
            ),
            InstanceState::Unhealthy,
            "unhealthy over starting"
        );
        assert_eq!(
            state(
                &cloud,
                &[
                    row("cloud-aws", "running", "healthy"),
                    row("cloud-az", "running", ""),
                    row("cloud-ui", "running", "healthy"),
                ]
            ),
            InstanceState::Running,
            "not all healthy"
        );
        assert_eq!(InstanceState::Partial { up: 2, of: 3 }.word(), "2 of 3 up");
        assert_eq!(InstanceState::Healthy.word(), "healthy");
        assert!(InstanceState::Healthy.is_up() && InstanceState::Running.is_up());
        for down in [
            InstanceState::Absent,
            InstanceState::Stopped,
            InstanceState::Starting,
            InstanceState::Unhealthy,
            InstanceState::Partial { up: 2, of: 3 },
        ] {
            assert!(!down.is_up(), "{down:?}");
        }
    }

    #[test]
    fn running_services_names_only_running() {
        let f = fixture();
        let cloud = instance_for(&f.set, f.cloud, None).expect("cloud");
        let rows = [
            row("cloud-ui", "running", ""),
            row("cloud-az", "exited", ""),
            row("cloud-aws", "running", "healthy"),
            row("cloud-htui-az", "running", ""),
        ];
        assert_eq!(running_services(&cloud, &rows), ["cloud-aws", "cloud-ui"]);
        assert!(running_services(&cloud, &[]).is_empty());
    }

    #[test]
    fn orphans_are_labels_with_no_component() {
        let f = fixture();
        let labelled = |service: &str, component: String| {
            let mut each = row(service, "exited", "");
            each.labels.insert(LABEL_COMPONENT.to_owned(), component);
            each
        };
        let gone = ComponentId::new().to_string();
        let rows = [
            labelled("db", f.db.to_string()),
            labelled("old", gone.clone()),
            labelled("old", gone),
            labelled("older", ComponentId::new().to_string()),
            row("unlabelled", "running", ""),
        ];
        assert_eq!(orphans(&f.set, &rows), ["old", "older"]);
        assert!(orphans(&f.set, &rows[..1]).is_empty());
    }

    #[test]
    fn passwords_are_64_hex_and_differ() {
        let first = generate_password();
        let second = generate_password();
        for password in [&first, &second] {
            assert_eq!(password.len(), 64, "{password}");
            assert!(
                password
                    .chars()
                    .all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch)),
                "{password}"
            );
        }
        assert_ne!(first, second);
    }

    #[test]
    fn infisical_folders_use_env_file_words() {
        let mut f = fixture();
        f.set.workspace_slug = "Vulkan Tutorials".to_owned();
        let vulkan = project("Vulkan Tutorials", true);
        let newline = project("one\ntwo", true);
        let web = project("Web", true);
        f.set
            .projects
            .extend([vulkan.clone(), newline.clone(), web.clone()]);
        let folder = |project| infisical_folder(&f.set, project).expect("a member");
        let workspace = format!("/vulkan-tutorials-{}", id8(f.set.workspace_id.as_uuid()));
        assert_eq!(folder(f.htui), format!("{workspace}/htui"));
        assert_eq!(folder(vulkan.id), format!("{workspace}/vulkan-tutorials"));
        assert_eq!(folder(newline.id), format!("{workspace}/one-two"));
        let colliding = [folder(f.web), folder(web.id)];
        for (folder, id) in colliding.iter().zip([f.web, web.id]) {
            assert_eq!(*folder, format!("{workspace}/web-{}", id8(id.as_uuid())));
        }
        assert_ne!(colliding[0], colliding[1]);
        assert_eq!(
            infisical_folder(&f.set, ProjectId::new()),
            None,
            "no member"
        );
    }

    /// The last 8 hex digits of `id`, spelled out here so the tests pin the shape.
    fn id8(id: uuid::Uuid) -> String {
        id.simple().to_string()[24..].to_owned()
    }

    #[test]
    fn infisical_folders_end_the_workspace_word_with_its_id8() {
        let mut f = fixture();
        f.set.workspace_id = WorkspaceId::from_uuid(
            uuid::Uuid::parse_str("00000000-0000-4000-8000-0000a1b2c3d4").expect("a uuid"),
        );
        assert_eq!(
            infisical_folder(&f.set, f.htui).as_deref(),
            Some("/platform-a1b2c3d4/htui")
        );
    }

    #[test]
    fn two_workspaces_with_one_word_get_two_folders() {
        let first = fixture();
        let mut second = first.clone();
        second.set.workspace_id = WorkspaceId::new();
        second.set.workspace_slug = "Platform".to_owned();
        let one = infisical_folder(&first.set, first.htui).expect("a member");
        let two = infisical_folder(&second.set, second.htui).expect("a member");
        assert_ne!(one, two, "two workspaces share a folder");
        assert!(one.starts_with("/platform-") && two.starts_with("/platform-"));
        assert!(one.ends_with("/htui") && two.ends_with("/htui"));
    }

    #[test]
    fn a_rename_moves_only_the_folder_word() {
        // The folder follows the slugs (a rename moves the copies, R-D1); the keyring home
        // (`component-password/<workspace uuid>/<service>`) is keyed by the workspace id and the
        // frozen service names, which a rename leaves alone.
        let before = fixture();
        let mut after = before.clone();
        after.set.workspace_slug = "core".to_owned();
        let htui = after
            .set
            .projects
            .iter_mut()
            .find(|project| project.id == before.htui)
            .expect("htui");
        htui.slug = "renamed".to_owned();
        htui.name = "renamed".to_owned();

        let id8 = id8(before.set.workspace_id.as_uuid());
        assert_eq!(
            infisical_folder(&before.set, before.htui).expect("a member"),
            format!("/platform-{id8}/htui")
        );
        assert_eq!(
            infisical_folder(&after.set, after.htui).expect("a member"),
            format!("/core-{id8}/renamed")
        );
        assert_eq!(after.set.workspace_id, before.set.workspace_id);
        assert_eq!(instances(&after.set), instances(&before.set));
    }

    #[test]
    fn run_env_drops_reserved_names() {
        let mut f = fixture();
        let kind = &mut f
            .set
            .components
            .iter_mut()
            .find(|component| component.id == f.search)
            .expect("search")
            .spec
            .containers[0];
        for (name, value) in [("HTUI_X", "1"), ("htui_y", "2"), ("SEARCH_KEEP", "3")] {
            kind.project_env.push(EnvTemplate {
                name: name.to_owned(),
                value: value.to_owned(),
            });
        }
        let (vars, dropped) = run_env(&f.set, f.web);
        assert_eq!(dropped, ["HTUI_X", "htui_y"]);
        assert_eq!(vars.get("SEARCH_KEEP").map(String::as_str), Some("3"));
        assert!(
            vars.keys()
                .all(|name| !name.to_ascii_uppercase().starts_with("HTUI_")),
            "{vars:?}"
        );
        let full = project_env(&f.set, f.web).vars;
        assert_eq!(
            vars.len() + dropped.len(),
            full.len(),
            "nothing else dropped"
        );
        assert_eq!(
            run_env(&f.set, ProjectId::new()),
            (BTreeMap::new(), Vec::new())
        );
    }
}
