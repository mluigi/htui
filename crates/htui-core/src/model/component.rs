//! Workspace components (MOD-117 M2): the services a workspace runs beside its projects (a
//! Postgres, a Redis, floci's clouds…), each made from a [`ComponentKind`] of the catalogue.
//!
//! A [`Component`] is one `component` row: a name unique in its workspace, the kind it was made
//! from, and a **copy** of that kind's spec and format taken when it was added (plan D2), so a
//! catalogue update or a kind edit never changes a component. It belongs to the workspace
//! (`project_id` `None`, every member project uses it unless told otherwise) or to one member
//! project. A `component_use` row holds a member project's exception to a workspace component:
//! its own instance on its own ports ([`ProjectUse::Own`]) or none ([`ProjectUse::Unused`]); no
//! row is the workspace's instance (plan D3).
//!
//! Service, volume and variable names follow component names and frozen instance words, never a
//! slug (plan D7): slugs are free text and change, and a project can be in several workspaces.
//! Every rule a row obeys is here, so both stores and the wizard refuse alike.

use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::model::component_kind::{ComponentKind, ComponentKindSpec, KindContainer, is_tag_word};
use crate::model::ids::{ComponentId, ComponentKindId, ProjectId, WorkspaceId};

/// The longest component name (plan D3): `<name>-<instance>-<key>` stays inside a 63-char DNS
/// label (24 + 1 + 16 + 1 + 16).
pub const COMPONENT_NAME_MAX: usize = 24;

/// The longest [`compose_word`] and instance word (plan D7).
const COMPOSE_WORD_MAX: usize = 16;

static COMPONENT_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{0,23}$").expect("a valid pattern"));

/// One host port of a component (plan D3): the kind's port `port` of the chosen container
/// `container`, published on the host's `host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentPort {
    /// The [`KindContainer::key`] the port is of.
    pub container: String,
    /// The [`KindPort::name`](crate::model::KindPort::name).
    pub port: String,
    /// The host port it is published on, 1 to 65535.
    pub host: u16,
}

/// How a member project uses a workspace component (plan D3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectUse {
    /// The workspace's instance; no `component_use` row.
    Workspace,
    /// Its own instance, on these host ports (the component's `(container, port)` set).
    Own(Vec<ComponentPort>),
    /// None.
    Unused,
}

impl ProjectUse {
    /// Which of the three it is, without the ports.
    #[must_use]
    pub const fn choice(&self) -> UseChoice {
        match self {
            Self::Workspace => UseChoice::Workspace,
            Self::Own(_) => UseChoice::Own,
            Self::Unused => UseChoice::Unused,
        }
    }
}

/// [`ProjectUse`] without its ports: what `u` cycles through on a project's components.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UseChoice {
    /// The workspace's instance.
    Workspace,
    /// The project's own instance.
    Own,
    /// Not used.
    Unused,
}

impl UseChoice {
    /// The next choice: workspace's → own → not used → workspace's.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Workspace => Self::Own,
            Self::Own => Self::Unused,
            Self::Unused => Self::Workspace,
        }
    }

    /// The words a person reads.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Workspace => "workspace's",
            Self::Own => "own",
            Self::Unused => "not used",
        }
    }
}

/// A `component` row (plan D3, D4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Component {
    /// `component.id`.
    pub id: ComponentId,
    /// `component.workspace_id`.
    pub workspace_id: WorkspaceId,
    /// `component.project_id`: `None` for the workspace's, `Some` for one member project's.
    pub project_id: Option<ProjectId>,
    /// `component.name`, unique in the workspace.
    pub name: String,
    /// `component.kind_id`: the kind it was made from, which cannot be deleted while it is.
    pub kind_id: ComponentKindId,
    /// That kind's slug, read with the row.
    pub kind_slug: String,
    /// `component.spec`: the kind's spec as it was when the component was added (plan D2).
    pub spec: ComponentKindSpec,
    /// `component.spec_format`: the copied spec's format.
    pub spec_format: u32,
    /// `component.version`: the image tag.
    pub version: String,
    /// `component.containers`: the chosen container keys, in spec order.
    pub containers: Vec<String>,
    /// `component.services`: the chosen services, in options order.
    pub services: Vec<String>,
    /// `component.ports`: one per port of each chosen container, in spec order.
    pub ports: Vec<ComponentPort>,
    /// `component.created_at`.
    pub created_at: DateTime<Utc>,
    /// `component.updated_at`.
    pub updated_at: DateTime<Utc>,
}

impl Component {
    /// Why `ports` may not be a project's own instance of this component (plan D3, D6): they are
    /// its `(container, port)` set, once each in its order, on distinct host ports from 1; `None`
    /// when they may.
    #[must_use]
    pub fn own_ports_refusal(&self, ports: &[ComponentPort]) -> Option<String> {
        let expected: Vec<(&str, &str)> = self
            .ports
            .iter()
            .map(|port| (port.container.as_str(), port.port.as_str()))
            .collect();
        check_ports(&expected, ports).err()
    }
}

/// What [`ComponentStore::add_component`](crate::store::ComponentStore::add_component) is given
/// (plan D3): a [`Component`] without the kind's copy and the stamps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewComponent {
    /// The id to mint the row under.
    pub id: ComponentId,
    /// The workspace it is added to.
    pub workspace_id: WorkspaceId,
    /// `None` for the workspace's; `Some` for a member project's alone.
    pub project_id: Option<ProjectId>,
    /// The name, unique in the workspace.
    pub name: String,
    /// The kind it is made from.
    pub kind_id: ComponentKindId,
    /// The image tag; need not be one of the kind's versions.
    pub version: String,
    /// The chosen container keys, in spec order.
    pub containers: Vec<String>,
    /// The chosen services, in options order.
    pub services: Vec<String>,
    /// One per port of each chosen container, in spec order.
    pub ports: Vec<ComponentPort>,
}

impl NewComponent {
    /// Why this component may not be made from `spec` (plan D3), the first rule it breaks; `None`
    /// when it may. Both stores and the wizard ask this.
    #[must_use]
    pub fn refusal(&self, spec: &ComponentKindSpec) -> Option<String> {
        self.check(spec).err()
    }

    /// The row this would be once added from `kind` at `now`: the wizard's candidate.
    #[must_use]
    pub fn preview(&self, kind: &ComponentKind, now: DateTime<Utc>) -> Component {
        Component {
            id: self.id,
            workspace_id: self.workspace_id,
            project_id: self.project_id,
            name: self.name.clone(),
            kind_id: self.kind_id,
            kind_slug: kind.slug.clone(),
            spec: kind.spec.clone(),
            spec_format: kind.spec_format,
            version: self.version.clone(),
            containers: self.containers.clone(),
            services: self.services.clone(),
            ports: self.ports.clone(),
            created_at: now,
            updated_at: now,
        }
    }

    fn check(&self, spec: &ComponentKindSpec) -> Result<(), String> {
        if !COMPONENT_NAME.is_match(&self.name) {
            return Err(format!(
                "`{}` is not a component name: lowercase letters, digits and dashes, at most \
                 {COMPONENT_NAME_MAX}, starting with a letter",
                self.name
            ));
        }
        if !is_tag_word(&self.version) {
            return Err(format!(
                "`{}` is not a docker tag: letters, digits, `_`, `.` and `-`, at most 128, not \
                 starting with `.` or `-`",
                self.version
            ));
        }
        let chosen = self.check_containers(spec)?;
        self.check_services(spec)?;
        let expected: Vec<(&str, &str)> = chosen
            .iter()
            .flat_map(|container| {
                container
                    .ports
                    .iter()
                    .map(|port| (container.key.as_str(), port.name.as_str()))
            })
            .collect();
        check_ports(&expected, &self.ports)
    }

    /// The chosen containers of `spec`, in its order.
    fn check_containers<'s>(
        &self,
        spec: &'s ComponentKindSpec,
    ) -> Result<Vec<&'s KindContainer>, String> {
        if self.containers.is_empty() {
            return Err("a component runs at least one container".to_owned());
        }
        if let [only] = spec.containers.as_slice()
            && self.containers.len() > 1
        {
            return Err(format!(
                "a one-container kind runs its one container `{}`",
                only.key
            ));
        }
        let mut positions = Vec::with_capacity(self.containers.len());
        for key in &self.containers {
            let position = spec
                .containers
                .iter()
                .position(|container| container.key == *key)
                .ok_or_else(|| format!("`{key}` is not a container of this kind"))?;
            positions.push(position);
        }
        if !positions.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err("each container is chosen once, in the kind's order".to_owned());
        }
        Ok(positions
            .into_iter()
            .map(|position| &spec.containers[position])
            .collect())
    }

    fn check_services(&self, spec: &ComponentKindSpec) -> Result<(), String> {
        let Some(offered) = &spec.services else {
            if self.services.is_empty() {
                return Ok(());
            }
            return Err("this kind offers no choice of services".to_owned());
        };
        if self.services.is_empty() {
            return Err("choose at least one service".to_owned());
        }
        let mut positions = Vec::with_capacity(self.services.len());
        for service in &self.services {
            let position = offered
                .options
                .iter()
                .position(|option| option == service)
                .ok_or_else(|| format!("`{service}` is not a service this kind offers"))?;
            positions.push(position);
        }
        if !positions.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err("each service is chosen once, in the kind's order".to_owned());
        }
        Ok(())
    }
}

/// `ports` are `expected`'s `(container, port)` pairs, once each and in its order, on distinct
/// host ports from 1 (plan D3).
fn check_ports(expected: &[(&str, &str)], ports: &[ComponentPort]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for port in ports {
        let key = (port.container.as_str(), port.port.as_str());
        if !expected.contains(&key) {
            return Err(format!(
                "`{}` of `{}` is not a port of a chosen container",
                port.port, port.container
            ));
        }
        if !seen.insert(key) {
            return Err(format!(
                "the port `{}` of `{}` is given twice",
                port.port, port.container
            ));
        }
    }
    if let Some((container, port)) = expected.iter().find(|key| !seen.contains(*key)) {
        return Err(format!(
            "the port `{port}` of `{container}` has no host port"
        ));
    }
    let in_order = ports
        .iter()
        .map(|port| (port.container.as_str(), port.port.as_str()))
        .eq(expected.iter().copied());
    if !in_order {
        return Err("the ports are listed in the kind's order".to_owned());
    }
    let mut hosts = BTreeSet::new();
    for port in ports {
        if port.host == 0 {
            return Err("host port 0 is not a port: 1 to 65535".to_owned());
        }
        if !hosts.insert(port.host) {
            return Err(format!("host port {} is given twice", port.host));
        }
    }
    Ok(())
}

/// A `component_use` row (plan D3): a member project's exception to a workspace component.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentUseRow {
    /// `component_use.component_id`.
    pub component_id: ComponentId,
    /// `component_use.project_id`.
    pub project_id: ProjectId,
    /// `component_use.mode` and `.ports`: [`ProjectUse::Own`] or [`ProjectUse::Unused`], never
    /// [`ProjectUse::Workspace`] (that is no row).
    pub use_: ProjectUse,
    /// `component_use.instance`: the word an own instance's services carry (plan D7), frozen when
    /// the use became own; `Some` exactly when `use_` is [`ProjectUse::Own`].
    pub instance: Option<String>,
    /// `component_use.updated_at`.
    pub updated_at: DateTime<Utc>,
}

/// A member project of the workspace, as the components read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentProject {
    /// `project.id`.
    pub id: ProjectId,
    /// `project.slug`.
    pub slug: String,
    /// `project.name`.
    pub name: String,
    /// Whether the project has a secret binding (`project.secret_provider` set): its env goes
    /// through the secret layer, not a file (plan D11).
    pub bound: bool,
}

/// A workspace's components, their uses and its member projects (plan D3): what the components
/// sub-tab, the generators and both stores' checks read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceComponents {
    /// `workspace.id`.
    pub workspace_id: WorkspaceId,
    /// `workspace.slug`.
    pub workspace_slug: String,
    /// The member projects, by `workspace_project.position`, then slug; never the scope row.
    pub projects: Vec<ComponentProject>,
    /// The components, by name in byte order.
    pub components: Vec<Component>,
    /// The `component_use` rows, by component id, then project id.
    pub uses: Vec<ComponentUseRow>,
}

impl WorkspaceComponents {
    fn component(&self, id: ComponentId) -> Option<&Component> {
        self.components.iter().find(|row| row.id == id)
    }

    fn uses_of(&self, component: ComponentId) -> impl Iterator<Item = &ComponentUseRow> {
        self.uses
            .iter()
            .filter(move |row| row.component_id == component)
    }

    /// How `project` uses `component`: its `component_use` row, or the workspace's instance when
    /// there is none. A project-only component is its owner's ([`ProjectUse::Workspace`]) and
    /// unused by any other project; an unknown component is unused.
    #[must_use]
    pub fn use_of(&self, component: ComponentId, project: ProjectId) -> ProjectUse {
        let Some(row) = self.component(component) else {
            return ProjectUse::Unused;
        };
        if let Some(owner) = row.project_id {
            return if owner == project {
                ProjectUse::Workspace
            } else {
                ProjectUse::Unused
            };
        }
        self.uses_of(component)
            .find(|row| row.project_id == project)
            .map_or(ProjectUse::Workspace, |row| row.use_.clone())
    }

    /// The projects that use `component`, in project order, with how; the ones that do not are
    /// left out.
    #[must_use]
    pub fn used_by(&self, component: ComponentId) -> Vec<(&ComponentProject, UseChoice)> {
        self.projects
            .iter()
            .map(|project| (project, self.use_of(component, project.id).choice()))
            .filter(|(_, choice)| *choice != UseChoice::Unused)
            .collect()
    }

    /// Every compose service the rows generate (plan D7): per component in name order, its
    /// instance's, then each own instance's in `uses` order.
    #[must_use]
    pub fn service_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for component in &self.components {
            names.extend(
                instance_services(component, None)
                    .into_iter()
                    .map(|(name, _)| name),
            );
            if component.project_id.is_some() {
                continue;
            }
            for row in self.uses_of(component.id) {
                if let (ProjectUse::Own(_), Some(instance)) = (&row.use_, &row.instance) {
                    names.extend(
                        instance_services(component, Some(instance))
                            .into_iter()
                            .map(|(name, _)| name),
                    );
                }
            }
        }
        names
    }

    /// The first service name [`Self::service_names`] lists twice, if any.
    #[must_use]
    pub fn service_clash(&self) -> Option<String> {
        let mut seen = HashSet::new();
        self.service_names()
            .into_iter()
            .find(|name| !seen.insert(name.clone()))
    }

    /// The instance word a new own instance of `component` takes (plan D7): the first of
    /// `project_word`, `<word>-2`, `<word>-3`… (cut to keep 16 characters) whose services clash
    /// with no service the rows generate. Asked only for a project with no own instance of it.
    #[must_use]
    pub fn free_instance_word(&self, component: ComponentId, project_word: &str) -> String {
        let Some(row) = self.component(component) else {
            return instance_word(project_word, 1);
        };
        let taken: HashSet<String> = self.service_names().into_iter().collect();
        (1_u32..)
            .map(|n| instance_word(project_word, n))
            .find(|word| {
                instance_services(row, Some(word))
                    .iter()
                    .all(|(name, _)| !taken.contains(name))
            })
            .expect("finitely many names are taken")
    }

    /// Every host port the rows hold, with its owner as a refusal names it (plan D6): "`db` of
    /// platform", "`db` (own instance of agy) of platform". Per component in name order: its
    /// ports, then each own instance's.
    #[must_use]
    pub fn host_ports(&self) -> Vec<(u16, String)> {
        let mut ports = Vec::new();
        for component in &self.components {
            let owner = format!("`{}` of {}", component.name, self.workspace_slug);
            ports.extend(
                component
                    .ports
                    .iter()
                    .map(|port| (port.host, owner.clone())),
            );
            for row in self.uses_of(component.id) {
                let ProjectUse::Own(own) = &row.use_ else {
                    continue;
                };
                let project = self
                    .projects
                    .iter()
                    .find(|project| project.id == row.project_id)
                    .map_or_else(
                        || row.project_id.to_string(),
                        |project| project.slug.clone(),
                    );
                let owner = format!(
                    "`{}` (own instance of {project}) of {}",
                    component.name, self.workspace_slug
                );
                ports.extend(own.iter().map(|port| (port.host, owner.clone())));
            }
        }
        ports
    }
}

/// `word` as the `n`th instance word candidate: `word` itself, then `word-n`, cut so it keeps
/// 16 characters.
fn instance_word(word: &str, n: u32) -> String {
    if n == 1 {
        return cut_word(word, COMPOSE_WORD_MAX).to_owned();
    }
    let suffix = format!("-{n}");
    let base = cut_word(word, COMPOSE_WORD_MAX.saturating_sub(suffix.len()));
    format!("{base}{suffix}")
}

/// `word`'s first `max` characters (a compose word is ASCII), a trailing `-` trimmed.
fn cut_word(word: &str, max: usize) -> &str {
    let end = word
        .char_indices()
        .nth(max)
        .map_or(word.len(), |(index, _)| index);
    word[..end].trim_end_matches('-')
}

/// A slug as a word compose names may hold (plan D7): lowercase; every character outside
/// `[a-z0-9]` a `-`, runs collapsed, ends trimmed; cut at 16 characters with a trailing `-`
/// trimmed again; `x` when nothing is left.
#[must_use]
pub fn compose_word(slug: &str) -> String {
    let mut word = String::with_capacity(slug.len());
    for ch in slug.chars().map(|ch| ch.to_ascii_lowercase()) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            word.push(ch);
        } else if !word.is_empty() && !word.ends_with('-') {
            word.push('-');
        }
    }
    let word = cut_word(word.trim_end_matches('-'), COMPOSE_WORD_MAX);
    if word.is_empty() {
        "x".to_owned()
    } else {
        word.to_owned()
    }
}

/// A compose service name (plan D7): `<component>`, then `-<instance>` for a project's own
/// instance, then `-<container key>` for a kind of several containers.
#[must_use]
pub fn service_name(component: &str, instance: Option<&str>, container: Option<&str>) -> String {
    let mut name = component.to_owned();
    for part in [instance, container].into_iter().flatten() {
        name.push('-');
        name.push_str(part);
    }
    name
}

/// One instance's services (plan D7): one per chosen container, in spec order, with the
/// container it runs; `instance` is `None` for the workspace's (or a project-only component's)
/// instance and the frozen word for a project's own.
#[must_use]
pub fn instance_services<'c>(
    component: &'c Component,
    instance: Option<&str>,
) -> Vec<(String, &'c KindContainer)> {
    let several = component.spec.containers.len() > 1;
    component
        .containers
        .iter()
        .filter_map(|key| {
            component
                .spec
                .containers
                .iter()
                .find(|container| container.key == *key)
        })
        .map(|container| {
            let key = several.then_some(container.key.as_str());
            (service_name(&component.name, instance, key), container)
        })
        .collect()
}

/// The environment variable an instance's generated password travels under (plan D7):
/// `db-agy` → `DB_AGY_PASSWORD`.
#[must_use]
pub fn password_var(service: &str) -> String {
    format!(
        "{}_PASSWORD",
        service.to_ascii_uppercase().replace('-', "_")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::component_kind::bundled;
    use crate::model::{COMPONENT_SPEC_FORMAT, KindOrigin};

    fn t0() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).expect("a valid instant")
    }

    fn kind(slug: &str) -> ComponentKind {
        let spec = bundled()
            .kinds
            .iter()
            .find(|(each, _)| each == slug)
            .map(|(_, spec)| spec.clone())
            .unwrap_or_else(|| panic!("`{slug}` is bundled"));
        ComponentKind {
            id: ComponentKindId::new(),
            slug: slug.to_owned(),
            origin: KindOrigin::Bundled,
            edited: false,
            base: Some(spec.clone()),
            spec,
            spec_format: COMPONENT_SPEC_FORMAT,
            created_at: t0(),
            updated_at: t0(),
        }
    }

    /// `name` made from `kind` with `containers`, its ports on the kind's host ports plus `shift`.
    fn new_of(kind: &ComponentKind, name: &str, containers: &[&str], shift: u16) -> NewComponent {
        let containers: Vec<String> = containers.iter().map(|key| (*key).to_owned()).collect();
        let ports = kind
            .spec
            .containers
            .iter()
            .filter(|container| containers.contains(&container.key))
            .flat_map(|container| {
                container.ports.iter().map(|port| ComponentPort {
                    container: container.key.clone(),
                    port: port.name.clone(),
                    host: port.host + shift,
                })
            })
            .collect();
        NewComponent {
            id: ComponentId::new(),
            workspace_id: WorkspaceId::new(),
            project_id: None,
            name: name.to_owned(),
            kind_id: kind.id,
            version: kind.spec.default_version.clone(),
            containers,
            services: kind
                .spec
                .services
                .as_ref()
                .map(|services| services.defaults.clone())
                .unwrap_or_default(),
            ports,
        }
    }

    fn component(slug: &str, name: &str, containers: &[&str], shift: u16) -> Component {
        let kind = kind(slug);
        new_of(&kind, name, containers, shift).preview(&kind, t0())
    }

    fn project(slug: &str) -> ComponentProject {
        ComponentProject {
            id: ProjectId::new(),
            slug: slug.to_owned(),
            name: slug.to_owned(),
            bound: false,
        }
    }

    fn own(
        component: &Component,
        project: &ComponentProject,
        instance: &str,
        shift: u16,
    ) -> ComponentUseRow {
        ComponentUseRow {
            component_id: component.id,
            project_id: project.id,
            use_: ProjectUse::Own(
                component
                    .ports
                    .iter()
                    .map(|port| ComponentPort {
                        host: port.host + shift,
                        ..port.clone()
                    })
                    .collect(),
            ),
            instance: Some(instance.to_owned()),
            updated_at: t0(),
        }
    }

    fn set(
        projects: Vec<ComponentProject>,
        mut components: Vec<Component>,
        uses: Vec<ComponentUseRow>,
    ) -> WorkspaceComponents {
        components.sort_by(|a, b| a.name.cmp(&b.name));
        WorkspaceComponents {
            workspace_id: WorkspaceId::new(),
            workspace_slug: "platform".to_owned(),
            projects,
            components,
            uses,
        }
    }

    #[test]
    fn compose_words_sanitise_slugs() {
        assert_eq!(compose_word("Vulkan Tutorials"), "vulkan-tutorials");
        assert_eq!(compose_word("a..b"), "a-b");
        assert_eq!(compose_word("@x"), "x");
        assert_eq!(compose_word(""), "x");
        assert_eq!(compose_word("--"), "x");
        assert_eq!(compose_word("agy"), "agy");
        let twenty = "abcdefghijklmno-qrst";
        assert_eq!(twenty.len(), 20);
        assert_eq!(compose_word(twenty), "abcdefghijklmno");
        assert_eq!(compose_word("ÀB_c"), "b-c");
    }

    #[test]
    fn free_instance_words_skip_clashes() {
        let agy = project("agy");
        let db = component("postgres", "db", &["main"], 0);
        let rows = set(vec![agy.clone()], vec![db.clone()], Vec::new());
        assert_eq!(rows.free_instance_word(db.id, "agy"), "agy");
        let squatter = component("redis", "db-agy", &["main"], 0);
        let rows = set(vec![agy], vec![db.clone(), squatter], Vec::new());
        assert_eq!(rows.free_instance_word(db.id, "agy"), "agy-2");
        let long = "abcdefghijklmnop";
        assert_eq!(instance_word(long, 1), long);
        assert_eq!(instance_word(long, 2), "abcdefghijklmn-2");
        assert_eq!(instance_word("abcdefghijklm-op", 2), "abcdefghijklm-2");
        assert_eq!(instance_word("abcdefghijklmn-p", 2), "abcdefghijklmn-2");
    }

    #[test]
    fn service_names_cover_one_and_many_containers_and_own_instances() {
        let htui = project("htui");
        let agy = project("agy");
        let db = component("postgres", "db", &["main"], 0);
        let cloud = component("floci", "cloud", &["aws", "ui"], 0);
        let mut cache = component("redis", "cache", &["main"], 0);
        cache.project_id = Some(htui.id);
        let rows = set(
            vec![htui, agy.clone()],
            vec![db.clone(), cloud.clone(), cache],
            vec![own(&cloud, &agy, "agy", 10)],
        );
        assert_eq!(
            rows.service_names(),
            [
                "cache",
                "cloud-aws",
                "cloud-ui",
                "cloud-agy-aws",
                "cloud-agy-ui",
                "db"
            ]
        );
        assert_eq!(rows.service_clash(), None);
        assert_eq!(service_name("db", Some("agy"), None), "db-agy");
        assert_eq!(
            service_name("cloud", Some("agy"), Some("aws")),
            "cloud-agy-aws"
        );
        let services = instance_services(&cloud, Some("agy"));
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].1.key, "aws");
        let clashing = component("redis", "cloud-ui", &["main"], 100);
        let rows = set(Vec::new(), vec![db, cloud, clashing], Vec::new());
        assert_eq!(rows.service_clash().as_deref(), Some("cloud-ui"));
    }

    #[test]
    fn password_vars_follow_services() {
        assert_eq!(password_var("db"), "DB_PASSWORD");
        assert_eq!(password_var("db-agy"), "DB_AGY_PASSWORD");
        assert_eq!(password_var("cloud-agy-aws"), "CLOUD_AGY_AWS_PASSWORD");
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "one row per rule")]
    fn new_component_refusals_cover_each_rule() {
        let postgres = kind("postgres");
        let floci = kind("floci");
        let localstack = kind("localstack");
        let good = new_of(&postgres, "db", &["main"], 0);
        assert_eq!(good.refusal(&postgres.spec), None);
        assert_eq!(
            new_of(&floci, "cloud", &["aws", "ui"], 0).refusal(&floci.spec),
            None
        );
        assert_eq!(
            new_of(&localstack, "aws", &["main"], 0).refusal(&localstack.spec),
            None
        );
        let with = |base: &NewComponent, edit: &dyn Fn(&mut NewComponent)| {
            let mut new = base.clone();
            edit(&mut new);
            new
        };
        let port = |container: &str, name: &str, host: u16| ComponentPort {
            container: container.to_owned(),
            port: name.to_owned(),
            host,
        };
        let cases: Vec<(&str, NewComponent, &ComponentKindSpec, String)> = vec![
            (
                "bad name",
                with(&good, &|new| new.name = "Db".to_owned()),
                &postgres.spec,
                "`Db` is not a component name: lowercase letters, digits and dashes, at most 24, \
                 starting with a letter"
                    .to_owned(),
            ),
            (
                "a name too long",
                with(&good, &|new| new.name = "a".repeat(25)),
                &postgres.spec,
                format!(
                    "`{}` is not a component name: lowercase letters, digits and dashes, at most \
                     24, starting with a letter",
                    "a".repeat(25)
                ),
            ),
            (
                "bad version",
                with(&good, &|new| new.version = "-18".to_owned()),
                &postgres.spec,
                "`-18` is not a docker tag: letters, digits, `_`, `.` and `-`, at most 128, not \
                 starting with `.` or `-`"
                    .to_owned(),
            ),
            (
                "no container",
                with(&good, &|new| {
                    new.containers.clear();
                    new.ports.clear();
                }),
                &postgres.spec,
                "a component runs at least one container".to_owned(),
            ),
            (
                "unknown container",
                with(&good, &|new| new.containers = vec!["side".to_owned()]),
                &postgres.spec,
                "`side` is not a container of this kind".to_owned(),
            ),
            (
                "two containers of a one-container kind",
                with(&good, &|new| {
                    new.containers = vec!["main".to_owned(), "main".to_owned()];
                }),
                &postgres.spec,
                "a one-container kind runs its one container `main`".to_owned(),
            ),
            (
                "containers out of order",
                with(&new_of(&floci, "cloud", &["aws", "ui"], 0), &|new| {
                    new.containers.reverse();
                }),
                &floci.spec,
                "each container is chosen once, in the kind's order".to_owned(),
            ),
            (
                "unknown service",
                with(&new_of(&localstack, "aws", &["main"], 0), &|new| {
                    new.services = vec!["s3".to_owned(), "ftp".to_owned()];
                }),
                &localstack.spec,
                "`ftp` is not a service this kind offers".to_owned(),
            ),
            (
                "no service of a services spec",
                with(&new_of(&localstack, "aws", &["main"], 0), &|new| {
                    new.services.clear();
                }),
                &localstack.spec,
                "choose at least one service".to_owned(),
            ),
            (
                "services out of order",
                with(&new_of(&localstack, "aws", &["main"], 0), &|new| {
                    new.services = vec!["sqs".to_owned(), "s3".to_owned()];
                }),
                &localstack.spec,
                "each service is chosen once, in the kind's order".to_owned(),
            ),
            (
                "services without a spec",
                with(&good, &|new| new.services = vec!["s3".to_owned()]),
                &postgres.spec,
                "this kind offers no choice of services".to_owned(),
            ),
            (
                "missing port",
                with(&good, &|new| new.ports.clear()),
                &postgres.spec,
                "the port `db` of `main` has no host port".to_owned(),
            ),
            (
                "extra port",
                with(&good, &|new| new.ports.push(port("main", "admin", 5433))),
                &postgres.spec,
                "`admin` of `main` is not a port of a chosen container".to_owned(),
            ),
            (
                "a port of an unchosen container",
                with(&new_of(&floci, "cloud", &["aws"], 0), &|new| {
                    new.ports.push(port("ui", "ui", 4500));
                }),
                &floci.spec,
                "`ui` of `ui` is not a port of a chosen container".to_owned(),
            ),
            (
                "a port given twice",
                with(&good, &|new| new.ports.push(port("main", "db", 5433))),
                &postgres.spec,
                "the port `db` of `main` is given twice".to_owned(),
            ),
            (
                "ports out of order",
                with(&new_of(&floci, "cloud", &["aws", "ui"], 0), &|new| {
                    new.ports.reverse();
                }),
                &floci.spec,
                "the ports are listed in the kind's order".to_owned(),
            ),
            (
                "duplicate host",
                with(&new_of(&floci, "cloud", &["aws", "ui"], 0), &|new| {
                    new.ports[1].host = new.ports[0].host;
                }),
                &floci.spec,
                "host port 4566 is given twice".to_owned(),
            ),
            (
                "host 0",
                with(&good, &|new| new.ports[0].host = 0),
                &postgres.spec,
                "host port 0 is not a port: 1 to 65535".to_owned(),
            ),
        ];
        for (rule, new, spec, expected) in cases {
            assert_eq!(new.refusal(spec), Some(expected), "{rule}");
        }
        let db = good.preview(&postgres, t0());
        assert_eq!(db.own_ports_refusal(&[port("main", "db", 5433)]), None);
        assert_eq!(
            db.own_ports_refusal(&[port("main", "admin", 5433)]),
            Some("`admin` of `main` is not a port of a chosen container".to_owned())
        );
        assert_eq!(
            db.own_ports_refusal(&[]),
            Some("the port `db` of `main` has no host port".to_owned())
        );
    }

    #[test]
    fn a_preview_copies_the_kind() {
        let postgres = kind("postgres");
        let new = new_of(&postgres, "db", &["main"], 0);
        let row = new.preview(&postgres, t0());
        assert_eq!(row.spec, postgres.spec);
        assert_eq!(row.spec_format, postgres.spec_format);
        assert_eq!(row.kind_slug, "postgres");
        assert_eq!(row.ports, new.ports);
        assert_eq!((row.created_at, row.updated_at), (t0(), t0()));
    }

    #[test]
    fn use_choice_cycles_three_ways() {
        let start = UseChoice::Workspace;
        assert_eq!(start.next(), UseChoice::Own);
        assert_eq!(start.next().next(), UseChoice::Unused);
        assert_eq!(start.next().next().next(), start);
        assert_eq!(
            [UseChoice::Workspace, UseChoice::Own, UseChoice::Unused].map(UseChoice::label),
            ["workspace's", "own", "not used"]
        );
        assert_eq!(ProjectUse::Workspace.choice(), UseChoice::Workspace);
        assert_eq!(ProjectUse::Own(Vec::new()).choice(), UseChoice::Own);
        assert_eq!(ProjectUse::Unused.choice(), UseChoice::Unused);
    }

    #[test]
    fn use_of_reads_rows_and_defaults() {
        let htui = project("htui");
        let agy = project("agy");
        let db = component("postgres", "db", &["main"], 0);
        let mut only = component("redis", "only", &["main"], 0);
        only.project_id = Some(agy.id);
        let unused = ComponentUseRow {
            component_id: db.id,
            project_id: htui.id,
            use_: ProjectUse::Unused,
            instance: None,
            updated_at: t0(),
        };
        let mine = own(&db, &agy, "agy", 1);
        let rows = set(
            vec![htui.clone(), agy.clone()],
            vec![db.clone(), only.clone()],
            Vec::new(),
        );
        assert_eq!(rows.use_of(db.id, htui.id), ProjectUse::Workspace, "no row");
        assert_eq!(rows.use_of(only.id, agy.id), ProjectUse::Workspace, "owner");
        assert_eq!(
            rows.use_of(only.id, htui.id),
            ProjectUse::Unused,
            "another project"
        );
        assert_eq!(rows.use_of(ComponentId::new(), htui.id), ProjectUse::Unused);
        assert_eq!(
            rows.used_by(db.id),
            [(&htui, UseChoice::Workspace), (&agy, UseChoice::Workspace)]
        );
        assert_eq!(rows.used_by(only.id), [(&agy, UseChoice::Workspace)]);
        let rows = set(
            vec![htui.clone(), agy.clone()],
            vec![db.clone(), only],
            vec![unused, mine.clone()],
        );
        assert_eq!(rows.use_of(db.id, htui.id), ProjectUse::Unused);
        assert_eq!(rows.use_of(db.id, agy.id), mine.use_);
        assert_eq!(rows.used_by(db.id), [(&agy, UseChoice::Own)]);
    }

    #[test]
    fn host_ports_name_their_owner() {
        let agy = project("agy");
        let db = component("postgres", "db", &["main"], 0);
        let cloud = component("floci", "cloud", &["aws", "ui"], 0);
        let rows = set(
            vec![agy.clone()],
            vec![db.clone(), cloud],
            vec![own(&db, &agy, "agy", 1)],
        );
        assert_eq!(
            rows.host_ports(),
            [
                (4566, "`cloud` of platform".to_owned()),
                (4500, "`cloud` of platform".to_owned()),
                (5432, "`db` of platform".to_owned()),
                (5433, "`db` (own instance of agy) of platform".to_owned()),
            ]
        );
    }
}
