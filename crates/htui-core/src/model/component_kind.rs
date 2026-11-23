//! The component catalogue (MOD-117 M1): the kinds of workspace component htui knows (Postgres,
//! Redis, floci…), the bundled `catalogue/components.toml` that seeds them, and the pure merge
//! both stores write when a catalogue file is applied (plan D2-D8).
//!
//! A kind is one `component_kind` row: a slug (the merge key) and a [`ComponentKindSpec`] stored
//! as one JSON value, so a later field is a serde default and never a migration. A shape change
//! bumps [`COMPONENT_SPEC_FORMAT`], which every row records: a row written by a newer htui is read
//! (its unknown fields dropped) and never rewritten.
//!
//! The file is strict (`deny_unknown_fields` throughout, through private entry types); the stored
//! spec is not. Every rule a spec obeys is [`ComponentKindSpec::refusal`]'s, so the file, the
//! stores and Settings › Catalogue's form refuse alike.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::ids::ComponentKindId;
use crate::store::has_nul;

/// The shape of a [`ComponentKindSpec`] this build writes and reads in full (plan D3). A catalogue
/// file or a stored row with a higher format comes from a newer htui.
pub const COMPONENT_SPEC_FORMAT: u32 = 1;

/// The published catalogue URL used while `component_catalogue.url` is `NULL` (plan D9). `None`:
/// no update source is built in, so an update applies the bundled file until a URL is set in
/// Settings › Catalogue.
// MAINTAINER: once the public mirror carries the file, set this to
// `https://raw.githubusercontent.com/<owner>/<repo>/main/catalogue/components.toml`.
pub const PUBLISHED_CATALOGUE_URL: Option<&str> = None;

/// The longest catalogue URL stored (plan D9).
pub const CATALOGUE_URL_MAX: usize = 2048;

/// The most registry tags a kind's `max_versions` may ask for (plan D2).
pub const MAX_VERSIONS_LIMIT: u16 = 50;

/// `max_versions` when the file leaves it out (plan D2).
const MAX_VERSIONS_DEFAULT: u16 = 10;

/// The bundled catalogue's text, compiled in (plan D2).
const BUNDLED_TEXT: &str = include_str!("../../../../catalogue/components.toml");

static SLUG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,39}$").expect("a valid pattern"));
static TAG_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$").expect("a valid pattern"));

/// Whether `word` is a docker tag word (plan D2's version rule), for MOD-117 M2's component
/// version (M2 plan D3).
pub(crate) fn is_tag_word(word: &str) -> bool {
    TAG_WORD.is_match(word)
}

static CONTAINER_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9-]{1,16}$").expect("a valid pattern"));
static ENV_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z_][A-Z0-9_]*$").expect("a valid pattern"));
static REPO_SEGMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*$").expect("a valid pattern")
});

str_enum! {
    /// `component_kind.component_type` (plan D4), in the order Settings › Catalogue groups kinds.
    ComponentType {
        /// A database server (Postgres, MySQL).
        Database => "database",
        /// A cache (Redis, Valkey).
        Cache => "cache",
        /// A message queue (RabbitMQ, ElasticMQ).
        Queue => "queue",
        /// An emulator of cloud services (LocalStack, Azurite, floci).
        CloudEmulator => "cloud_emulator",
        /// Object storage (MinIO).
        ObjectStorage => "object_storage",
        /// A search engine (Meilisearch).
        Search => "search",
        /// Any image the person names; no bundled kind has it.
        CustomImage => "custom_image",
    }
}

impl ComponentType {
    /// The words a person reads: "cloud emulator", "object storage", "custom image".
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Cache => "cache",
            Self::Queue => "queue",
            Self::CloudEmulator => "cloud emulator",
            Self::ObjectStorage => "object storage",
            Self::Search => "search",
            Self::CustomImage => "custom image",
        }
    }

    /// This type's place in [`ComponentType::ALL`], the order kinds are listed in.
    #[must_use]
    pub fn position(self) -> usize {
        Self::ALL
            .iter()
            .position(|each| *each == self)
            .expect("ALL holds every variant")
    }
}

str_enum! {
    /// `component_kind.origin` (plan D4): where a kind came from.
    KindOrigin {
        /// Written by a catalogue file; it has a `base`, and a seed or update refreshes it.
        Bundled => "bundled",
        /// Added by a person; no catalogue file touches it.
        User => "user",
    }
}

str_enum! {
    /// `component_catalogue.source` (plan D4): which file the last applied revision came from.
    CatalogueSource {
        /// The file compiled into this build.
        Bundled => "bundled",
        /// The file at the published URL.
        Published => "published",
    }
}

/// One port a container listens on (plan D2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindPort {
    /// The name `{port.<name>}` refers to; unique in the kind.
    pub name: String,
    /// The port inside the container.
    pub container: u16,
    /// The host port a first instance is offered (M2 shifts it to a free one); distinct in the
    /// kind.
    pub host: u16,
}

/// One environment variable a project gets from a component, as a template (plan D2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvTemplate {
    /// The variable's name.
    pub name: String,
    /// The value, over the placeholders [`template_placeholders`] reads.
    pub value: String,
}

/// A container's healthcheck (plan D2), which M3's `up -d --wait` waits on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindHealthcheck {
    /// The command, as arguments; never empty.
    pub test: Vec<String>,
    /// Seconds between checks, at least 1.
    pub interval_s: u16,
    /// Failed checks before the container is unhealthy, at least 1.
    pub retries: u16,
}

/// One container of a kind (plan D2). A kind of several containers ("clouds", floci) lets a
/// person choose each on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindContainer {
    /// The container's key in the kind (`main`, `aws`), unique.
    pub key: String,
    /// What a person reads for it.
    pub label: String,
    /// The image without a tag (plan D7): the chosen version is the tag.
    pub image: String,
    /// The ports it listens on.
    #[serde(default)]
    pub ports: Vec<KindPort>,
    /// An absolute path inside the container kept on a named volume, without `:` or `,`.
    #[serde(default)]
    pub volume: Option<String>,
    /// Whether it mounts the docker socket.
    #[serde(default)]
    pub docker_socket: bool,
    /// Whether it is chosen unless a person unticks it.
    #[serde(default)]
    pub default_on: bool,
    /// The command it runs, when not the image's.
    #[serde(default)]
    pub command: Vec<String>,
    /// What it emulates, for the wizard to list.
    #[serde(default)]
    pub serves: Vec<String>,
    /// Fixed environment of the container; never a secret.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// What a project using it gets.
    #[serde(default)]
    pub project_env: Vec<EnvTemplate>,
    /// Its healthcheck, if it has one.
    #[serde(default)]
    pub healthcheck: Option<KindHealthcheck>,
}

/// A kind's generated password (plan D3): one-container kinds only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordSpec {
    /// The container's variable that receives it (`POSTGRES_PASSWORD`).
    pub container_var: String,
    /// The project's variable it is delivered under through the secret layer (`PGPASSWORD`).
    #[serde(default)]
    pub project_var: Option<String>,
}

/// The emulated services a person picks (LocalStack's `SERVICES`): one-container kinds only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicesSpec {
    /// The container variable the chosen services are joined into.
    pub env_var: String,
    /// Every service offered.
    pub options: Vec<String>,
    /// The ones ticked at first; a subset of `options`.
    #[serde(default)]
    pub defaults: Vec<String>,
}

/// One placeholder of a `project_env` template (plan D2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Placeholder {
    /// `{host}`: where the project reaches the component.
    Host,
    /// `{port}` (`None`: the container's first port) or `{port.<name>}`.
    Port(Option<String>),
    /// `{project}`: [`compose_word`](super::compose_word) of the project's slug (plan D9).
    Project,
    /// `{workspace}`: [`compose_word`](super::compose_word) of the workspace's slug.
    Workspace,
    /// `{component}`: the component's name.
    Component,
    /// `{version}`: the chosen version.
    Version,
}

/// Everything a kind is but its slug (plan D4): `component_kind.spec`. Unknown fields are
/// dropped on read, so a row a newer htui wrote still reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentKindSpec {
    /// What it is, for grouping and the `component_type` column.
    pub component_type: ComponentType,
    /// What a person reads.
    pub name: String,
    /// One line about it.
    #[serde(default)]
    pub description: String,
    /// The docker tags offered, newest first ([`version_order`]).
    pub versions: Vec<String>,
    /// The version chosen unless a person picks another; one of `versions`.
    pub default_version: String,
    /// The registry tags an update offers, as a pattern.
    #[serde(default)]
    pub tag_pattern: Option<String>,
    /// How many of the newest matching tags an update keeps, 1 to [`MAX_VERSIONS_LIMIT`].
    pub max_versions: u16,
    /// The generated password, if the kind takes one.
    #[serde(default)]
    pub password: Option<PasswordSpec>,
    /// The services a person picks, if the kind offers a choice.
    #[serde(default)]
    pub services: Option<ServicesSpec>,
    /// Its containers, at least one.
    pub containers: Vec<KindContainer>,
}

/// One `component_kind` row (plan D4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentKind {
    /// `component_kind.id`.
    pub id: ComponentKindId,
    /// The merge key; never edited.
    pub slug: String,
    /// Where it came from.
    pub origin: KindOrigin,
    /// A bundled kind whose spec differs from its `base`: `base.is_some_and(|b| b != spec)`.
    pub edited: bool,
    /// The kind as it is now.
    pub spec: ComponentKindSpec,
    /// The [`COMPONENT_SPEC_FORMAT`] of the htui that last wrote it.
    pub spec_format: u32,
    /// The catalogue's spec last applied to a bundled kind; `None` on a person's.
    pub base: Option<ComponentKindSpec>,
    /// When it was added.
    pub created_at: DateTime<Utc>,
    /// When it last changed; the edit's compare-and-set token.
    pub updated_at: DateTime<Utc>,
}

/// A kind a person adds (plan D11), or the catalogue inserts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewComponentKind {
    /// The id to write.
    pub id: ComponentKindId,
    /// Its slug.
    pub slug: String,
    /// Its spec.
    pub spec: ComponentKindSpec,
}

/// A parsed, validated catalogue file (plan D2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentCatalogue {
    /// The file's [`COMPONENT_SPEC_FORMAT`].
    pub format: u32,
    /// Bumped on every change; at most `i32::MAX`.
    pub revision: u32,
    /// Its kinds, in file order.
    pub kinds: Vec<(String, ComponentKindSpec)>,
}

/// The singleton `component_catalogue` row (plan D4, D9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentCatalogueState {
    /// The highest catalogue revision applied.
    pub revision: u32,
    /// Which file it came from.
    pub source: CatalogueSource,
    /// When a catalogue was last applied (tags included).
    pub updated_at: DateTime<Utc>,
    /// The published URL; `None` = [`PUBLISHED_CATALOGUE_URL`].
    pub url: Option<String>,
}

/// A registry image split the OCI way (plan D7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageRef {
    /// The registry the image is named on (`docker.io`, `ghcr.io`, `localhost:5000`).
    pub registry: String,
    /// The host the registry API answers on (`registry-1.docker.io` for `docker.io`).
    pub api_host: String,
    /// The repository path (`library/postgres`).
    pub repository: String,
}

/// What an update applies (plan D8): a file, where it came from, and the registry tags read per
/// slug.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentCatalogueUpdate {
    /// The catalogue file.
    pub file: ComponentCatalogue,
    /// Where `file` came from.
    pub source: CatalogueSource,
    /// The registry tags read, by slug, unfiltered.
    pub tags: BTreeMap<String, Vec<String>>,
}

/// What a catalogue apply did (plan D8), each list by slug.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogueMergeOutcome {
    /// New bundled kinds.
    pub added: Vec<String>,
    /// Bundled kinds the file changed.
    pub updated: Vec<String>,
    /// Edited bundled kinds, with the spec fields whose edit was kept.
    pub kept_edited: BTreeMap<String, Vec<String>>,
    /// Kinds whose merged spec failed [`ComponentKindSpec::refusal`]: left as they were.
    pub conflicted: Vec<String>,
    /// File kinds whose slug a person's kind holds: untouched.
    pub shadowed: Vec<String>,
    /// Bundled kinds the file no longer lists: kept.
    pub unpublished: Vec<String>,
    /// Bundled kinds a newer htui wrote: untouched.
    pub newer_format: Vec<String>,
    /// Registry tags added, by slug.
    pub versions_added: BTreeMap<String, Vec<String>>,
    /// `(file, stored)` revisions when the file was older than the stored one and skipped.
    pub file_skipped: Option<(u32, u32)>,
}

/// One bundled row the merge rewrites (plan D8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindRewrite {
    /// The row.
    pub id: ComponentKindId,
    /// Its new `spec`.
    pub spec: ComponentKindSpec,
    /// Its new `base`.
    pub base: ComponentKindSpec,
}

/// What a store writes for one apply (plan D8): inserts (`bundled`, `base = spec`), rewrites and
/// the new state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CataloguePlan {
    /// New bundled kinds; each `base` is its `spec`.
    pub inserts: Vec<NewComponentKind>,
    /// Bundled kinds rewritten.
    pub updates: Vec<KindRewrite>,
    /// The state's new revision.
    pub revision: u32,
    /// The state's new source.
    pub source: CatalogueSource,
    /// The report.
    pub outcome: CatalogueMergeOutcome,
}

/// Which file an update applied (plan D9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CatalogueSourceUsed {
    /// The published file.
    Published {
        /// Where it was read.
        url: String,
        /// Its revision.
        revision: u32,
    },
    /// The bundled file, and why the published one was not used.
    Bundled {
        /// Its revision.
        revision: u32,
        /// Why: no URL, unreachable, or not a valid catalogue.
        reason: String,
    },
}

/// An update's report (plan D13): the file used, the merge, and the tag reads that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogueUpdateReport {
    /// The file applied.
    pub used: CatalogueSourceUsed,
    /// What the merge did.
    pub outcome: CatalogueMergeOutcome,
    /// `(slug, why)` for each kind whose tags could not be read.
    pub tag_failures: Vec<(String, String)>,
}

// The file's own entries (plan D2): strict, never stored. No serde `flatten`: beside
// `deny_unknown_fields` it reports an unknown key at line 1, column 1, naming no field.

/// The top level of the file, strict.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogueFile {
    #[allow(dead_code)]
    format: i64,
    #[allow(dead_code)]
    revision: i64,
    #[serde(default)]
    kind: Vec<KindEntry>,
}

/// The top level of the file, read first and leniently (plan D2).
#[derive(Deserialize)]
struct Probe {
    format: Option<i64>,
    revision: Option<i64>,
}

/// One `[[kind]]`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KindEntry {
    slug: String,
    #[serde(rename = "type")]
    component_type: ComponentType,
    name: String,
    #[serde(default)]
    description: String,
    versions: Vec<String>,
    default_version: String,
    #[serde(default)]
    tag_pattern: Option<String>,
    #[serde(default = "max_versions_default")]
    max_versions: u16,
    #[serde(default)]
    password: Option<PasswordEntry>,
    #[serde(default)]
    services: Option<ServicesEntry>,
    #[serde(default)]
    container: Vec<ContainerEntry>,
}

/// One `[[kind.container]]`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContainerEntry {
    #[serde(default = "main_key")]
    key: String,
    label: String,
    image: String,
    #[serde(default)]
    volume: Option<String>,
    #[serde(default)]
    docker_socket: bool,
    #[serde(default = "on")]
    default_on: bool,
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    serves: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    port: Vec<PortEntry>,
    #[serde(default)]
    project_env: Vec<EnvEntry>,
    #[serde(default)]
    healthcheck: Option<HealthEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PortEntry {
    name: String,
    container: u16,
    host: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvEntry {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HealthEntry {
    test: Vec<String>,
    interval_s: u16,
    retries: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordEntry {
    container_var: String,
    #[serde(default)]
    project_var: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServicesEntry {
    env_var: String,
    options: Vec<String>,
    #[serde(default)]
    defaults: Vec<String>,
}

const fn max_versions_default() -> u16 {
    MAX_VERSIONS_DEFAULT
}

fn main_key() -> String {
    "main".to_owned()
}

const fn on() -> bool {
    true
}

impl KindEntry {
    /// The entry as the `(slug, spec)` it stores.
    fn into_spec(self) -> (String, ComponentKindSpec) {
        let containers = self
            .container
            .into_iter()
            .map(|entry| KindContainer {
                key: entry.key,
                label: entry.label,
                image: entry.image,
                ports: entry
                    .port
                    .into_iter()
                    .map(|port| KindPort {
                        name: port.name,
                        container: port.container,
                        host: port.host,
                    })
                    .collect(),
                volume: entry.volume,
                docker_socket: entry.docker_socket,
                default_on: entry.default_on,
                command: entry.command,
                serves: entry.serves,
                env: entry.env,
                project_env: entry
                    .project_env
                    .into_iter()
                    .map(|env| EnvTemplate {
                        name: env.name,
                        value: env.value,
                    })
                    .collect(),
                healthcheck: entry.healthcheck.map(|check| KindHealthcheck {
                    test: check.test,
                    interval_s: check.interval_s,
                    retries: check.retries,
                }),
            })
            .collect();
        let spec = ComponentKindSpec {
            component_type: self.component_type,
            name: self.name,
            description: self.description,
            versions: self.versions,
            default_version: self.default_version,
            tag_pattern: self.tag_pattern,
            max_versions: self.max_versions,
            password: self.password.map(|password| PasswordSpec {
                container_var: password.container_var,
                project_var: password.project_var,
            }),
            services: self.services.map(|services| ServicesSpec {
                env_var: services.env_var,
                options: services.options,
                defaults: services.defaults,
            }),
            containers,
        };
        (self.slug, spec)
    }
}

/// Whether a string or an object key anywhere in `value` holds a real NUL character (the JSON
/// text's escape `\u0000` is no NUL: a person may write those six characters).
fn holds_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(holds_nul),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| key.contains('\0') || holds_nul(value)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

impl ComponentKindSpec {
    /// Why this spec may not be stored under `slug` (plan D2), the first rule it breaks; `None`
    /// when it may. The file, both stores and the form all ask this.
    #[must_use]
    pub fn refusal(&self, slug: &str) -> Option<String> {
        self.check(slug).err()
    }

    fn check(&self, slug: &str) -> Result<(), String> {
        let has_nul_inside = serde_json::to_value(self).map_or(true, |value| holds_nul(&value));
        if slug.contains('\0') || has_nul_inside {
            return Err(has_nul("component_kind.spec"));
        }
        if !SLUG.is_match(slug) {
            return Err(format!(
                "`{slug}` is not a component kind slug: lowercase letters, digits and dashes, at \
                 most 40, starting with a letter or digit"
            ));
        }
        if self.name.trim().is_empty() {
            return Err("a component kind needs a name".to_owned());
        }
        self.check_versions()?;
        if self.containers.is_empty() {
            return Err("a component kind needs at least one container".to_owned());
        }
        let several = self.containers.len() > 1;
        if several && self.password.is_some() {
            return Err("a generated password is for a one-container kind only".to_owned());
        }
        if several && self.services.is_some() {
            return Err("a choice of services is for a one-container kind only".to_owned());
        }
        if several && !self.containers.iter().any(|container| container.default_on) {
            return Err(
                "a kind of several containers starts at least one of them by default".to_owned(),
            );
        }
        self.check_containers()?;
        if let Some(services) = &self.services {
            env_name(&services.env_var)?;
            if services.options.is_empty() {
                return Err("a choice of services offers at least one".to_owned());
            }
            let mut offered = BTreeSet::new();
            for option in &services.options {
                if option.trim().is_empty() {
                    return Err("a service is named".to_owned());
                }
                if !offered.insert(option.as_str()) {
                    return Err(format!("the service `{option}` is offered twice"));
                }
            }
            if let Some(stray) = services
                .defaults
                .iter()
                .find(|default| !offered.contains(default.as_str()))
            {
                return Err(format!(
                    "the default service `{stray}` is not one of the services offered"
                ));
            }
        }
        if let Some(password) = &self.password {
            env_name(&password.container_var)?;
            if let Some(project_var) = &password.project_var {
                env_name(project_var)?;
                let clash = self
                    .containers
                    .iter()
                    .flat_map(|container| &container.project_env)
                    .any(|env| env.name == *project_var);
                if clash {
                    return Err(format!(
                        "the password's project variable `{project_var}` is also a project env \
                         template"
                    ));
                }
            }
        }
        Ok(())
    }

    fn check_versions(&self) -> Result<(), String> {
        if self.versions.is_empty() {
            return Err("a component kind needs at least one version".to_owned());
        }
        let mut seen = BTreeSet::new();
        for version in &self.versions {
            if !TAG_WORD.is_match(version) {
                return Err(format!(
                    "`{version}` is not a docker tag: letters, digits, `_`, `.` and `-`, at most \
                     128, not starting with `.` or `-`"
                ));
            }
            if !seen.insert(version.as_str()) {
                return Err(format!("the version `{version}` is listed twice"));
            }
        }
        if !seen.contains(self.default_version.as_str()) {
            return Err(format!(
                "the default version `{}` is not one of the versions",
                self.default_version
            ));
        }
        if let Some(pattern) = &self.tag_pattern
            && let Err(error) = Regex::new(pattern)
        {
            return Err(format!(
                "the tag pattern `{pattern}` does not compile: {error}"
            ));
        }
        if !(1..=MAX_VERSIONS_LIMIT).contains(&self.max_versions) {
            return Err(format!(
                "max_versions is 1 to {MAX_VERSIONS_LIMIT}, not {}",
                self.max_versions
            ));
        }
        Ok(())
    }

    fn check_containers(&self) -> Result<(), String> {
        let mut keys = BTreeSet::new();
        let mut port_names = BTreeSet::new();
        let mut host_ports = BTreeSet::new();
        let mut project_names = BTreeSet::new();
        for container in &self.containers {
            if !CONTAINER_KEY.is_match(&container.key) {
                return Err(format!(
                    "`{}` is not a container key: lowercase letters, digits and dashes, 1 to 16",
                    container.key
                ));
            }
            if !keys.insert(container.key.as_str()) {
                return Err(format!(
                    "the container key `{}` is used twice",
                    container.key
                ));
            }
            if container.label.trim().is_empty() {
                return Err(format!("the container `{}` needs a label", container.key));
            }
            ImageRef::parse(&container.image)?;
            for port in &container.ports {
                if !CONTAINER_KEY.is_match(&port.name) {
                    return Err(format!(
                        "`{}` is not a port name: lowercase letters, digits and dashes, 1 to 16",
                        port.name
                    ));
                }
                if !port_names.insert(port.name.as_str()) {
                    return Err(format!(
                        "the port `{}` is named twice in the kind",
                        port.name
                    ));
                }
                if port.container == 0 || port.host == 0 {
                    return Err(format!("the port `{}`: ports are 1 to 65535", port.name));
                }
                if !host_ports.insert(port.host) {
                    return Err(format!("host port {} is used twice in the kind", port.host));
                }
            }
            if let Some(volume) = &container.volume {
                if !volume.starts_with('/') {
                    return Err(format!("the volume `{volume}` is not an absolute path"));
                }
                if volume.contains([':', ',']) {
                    return Err(format!("the volume `{volume}` cannot contain `:` or `,`"));
                }
            }
            for name in container.env.keys() {
                env_name(name)?;
            }
            for env in &container.project_env {
                env_name(&env.name)?;
                if !project_names.insert(env.name.as_str()) {
                    return Err(format!("the project env `{}` is templated twice", env.name));
                }
                for placeholder in template_placeholders(&env.value)? {
                    if let Placeholder::Port(name) = placeholder {
                        let known = match &name {
                            None => !container.ports.is_empty(),
                            Some(name) => container.ports.iter().any(|port| port.name == *name),
                        };
                        if !known {
                            return Err(match name {
                                None => format!(
                                    "`{}` reads `{{port}}`, and the container `{}` has no port",
                                    env.name, container.key
                                ),
                                Some(name) => format!(
                                    "`{}` reads `{{port.{name}}}`, and the container `{}` has no \
                                     port `{name}`",
                                    env.name, container.key
                                ),
                            });
                        }
                    }
                }
            }
            if let Some(check) = &container.healthcheck {
                if check.test.is_empty() {
                    return Err(format!(
                        "the container `{}`'s healthcheck has no test",
                        container.key
                    ));
                }
                if check.interval_s == 0 || check.retries == 0 {
                    return Err(format!(
                        "the container `{}`'s healthcheck needs an interval and retries of at \
                         least 1",
                        container.key
                    ));
                }
            }
        }
        Ok(())
    }
}

/// `Err` naming `name` when it is not an environment variable name (`^[A-Z_][A-Z0-9_]*$`).
fn env_name(name: &str) -> Result<(), String> {
    if ENV_NAME.is_match(name) {
        Ok(())
    } else {
        Err(format!(
            "`{name}` is not an environment variable name: capitals, digits and `_`, not starting \
             with a digit"
        ))
    }
}

/// The placeholders of a `project_env` template, in order (plan D2): `{host}`, `{port}`,
/// `{port.<name>}`, `{project}`, `{workspace}`, `{component}`, `{version}`. `Err` for any other,
/// for `{password}` (a password reaches a project only through the secret layer, `R-SEC-5`), and
/// for a brace without its partner. M2's renderer substitutes what this reads.
///
/// # Errors
///
/// A sentence naming the template and what is wrong with it.
pub fn template_placeholders(value: &str) -> Result<Vec<Placeholder>, String> {
    let mut found = Vec::new();
    let mut rest = value;
    while let Some(at) = rest.find(['{', '}']) {
        if rest[at..].starts_with('}') {
            return Err(format!("`{value}` has a `}}` without its `{{`"));
        }
        let after = &rest[at + 1..];
        let unclosed = || format!("`{value}` opens a `{{` it does not close");
        let close = after.find('}').ok_or_else(unclosed)?;
        let name = &after[..close];
        if name.contains('{') {
            return Err(unclosed());
        }
        found.push(match name {
            "host" => Placeholder::Host,
            "port" => Placeholder::Port(None),
            "project" => Placeholder::Project,
            "workspace" => Placeholder::Workspace,
            "component" => Placeholder::Component,
            "version" => Placeholder::Version,
            "password" => {
                return Err(
                    "`{password}` may not appear in a template: a password reaches the project \
                     only through the secret layer"
                        .to_owned(),
                );
            }
            other => match other.strip_prefix("port.") {
                Some(port) if CONTAINER_KEY.is_match(port) => {
                    Placeholder::Port(Some(port.to_owned()))
                }
                _ => {
                    return Err(format!(
                        "`{value}` holds the unknown placeholder `{{{other}}}`: use {{host}}, \
                         {{port}}, {{port.<name>}}, {{project}}, {{workspace}}, {{component}} or \
                         {{version}}"
                    ));
                }
            },
        });
        rest = &after[close + 1..];
    }
    Ok(found)
}

/// Parses and validates a catalogue file (plan D2): `format` and `revision` first, through a
/// probe that allows unknown fields, so a newer file is refused for what it is; then every entry
/// strictly, then [`ComponentKindSpec::refusal`] on each kind and unique slugs. Each kind's
/// versions are put in [`version_order`].
///
/// # Errors
///
/// A sentence a person reads in Settings › Catalogue's report, naming the kind at fault when
/// there is one.
pub fn parse_catalogue(text: &str) -> Result<ComponentCatalogue, String> {
    let probe: Probe = toml::from_str(text)
        .map_err(|error| format!("the catalogue is not valid TOML: {error}"))?;
    let format = probe
        .format
        .ok_or_else(|| "the catalogue names no `format`".to_owned())?;
    if format > i64::from(COMPONENT_SPEC_FORMAT) {
        return Err(format!(
            "the catalogue needs a newer htui (format {format}, this build reads \
             {COMPONENT_SPEC_FORMAT})"
        ));
    }
    let format = u32::try_from(format)
        .ok()
        .filter(|format| *format >= 1)
        .ok_or_else(|| format!("the catalogue's format {format} is not one htui wrote"))?;
    let revision = probe
        .revision
        .ok_or_else(|| "the catalogue names no `revision`".to_owned())?;
    let revision = u32::try_from(revision)
        .ok()
        .filter(|revision| i32::try_from(*revision).is_ok())
        .ok_or_else(|| {
            format!(
                "the catalogue's revision {revision} is not between 0 and {}",
                i32::MAX
            )
        })?;
    let file: CatalogueFile = toml::from_str(text).map_err(|error| name_the_kind(text, &error))?;
    let mut seen = BTreeSet::new();
    let mut kinds = Vec::with_capacity(file.kind.len());
    for entry in file.kind {
        let (slug, mut spec) = entry.into_spec();
        if !seen.insert(slug.clone()) {
            return Err(format!("kind `{slug}` appears twice"));
        }
        // Refused before the sort, which drops a repeated version (plan D2: no duplicates).
        if let Some(refusal) = spec.refusal(&slug) {
            return Err(format!("kind `{slug}`: {refusal}"));
        }
        sort_versions(&mut spec.versions);
        kinds.push((slug, spec));
    }
    Ok(ComponentCatalogue {
        format,
        revision,
        kinds,
    })
}

/// The strict parse's `error`, prefixed with the kind it is in when one entry fails on its own:
/// `kind `<slug>`` (or `kind #<n>` without a readable slug).
fn name_the_kind(text: &str, error: &toml::de::Error) -> String {
    #[derive(Deserialize)]
    struct Loose {
        #[serde(default)]
        kind: Vec<toml::Value>,
    }
    let culprit = toml::from_str::<Loose>(text).ok().and_then(|loose| {
        loose
            .kind
            .into_iter()
            .enumerate()
            .find_map(|(index, entry)| {
                let slug = entry
                    .get("slug")
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned);
                entry.try_into::<KindEntry>().is_err().then(|| {
                    slug.map_or_else(
                        || format!("kind #{}", index + 1),
                        |slug| format!("kind `{slug}`"),
                    )
                })
            })
    });
    match culprit {
        Some(kind) => format!("{kind}: {error}"),
        None => format!("the catalogue: {error}"),
    }
}

/// The catalogue compiled into this build (`catalogue/components.toml`, plan D2).
///
/// # Panics
///
/// Never in a shipped build: the file is a compile-time constant and a unit test parses it.
#[must_use]
pub fn bundled() -> &'static ComponentCatalogue {
    static BUNDLED: LazyLock<ComponentCatalogue> = LazyLock::new(|| {
        parse_catalogue(BUNDLED_TEXT).expect("the bundled catalogue parses; a unit test pins it")
    });
    &BUNDLED
}

/// Why `url` may not be the published catalogue's (plan D9): not `http://`/`https://` with a
/// host, over [`CATALOGUE_URL_MAX`] bytes, or holding a space or a control character. `None`
/// when it may.
#[must_use]
pub fn catalogue_url_refusal(url: &str) -> Option<String> {
    if url.len() > CATALOGUE_URL_MAX {
        return Some(format!(
            "a catalogue URL is at most {CATALOGUE_URL_MAX} bytes, this one is {}",
            url.len()
        ));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Some("a catalogue URL holds no spaces or control characters".to_owned());
    }
    match url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        None => Some("a catalogue URL starts with `http://` or `https://`".to_owned()),
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            Some("a catalogue URL names a host".to_owned())
        }
        Some(_) => None,
    }
}

impl ComponentCatalogueState {
    /// How long ago the catalogue was applied, in whole days: "today", "1 day ago",
    /// "n days ago". A `now` before `updated_at` (another box's clock) reads "today".
    #[must_use]
    pub fn updated_ago(&self, now: DateTime<Utc>) -> String {
        match (now - self.updated_at).num_days() {
            ..=0 => "today".to_owned(),
            1 => "1 day ago".to_owned(),
            days => format!("{days} days ago"),
        }
    }
}

impl ImageRef {
    /// Splits an image name the OCI way (plan D7): a first segment holding `.` or `:`, or
    /// `localhost`, names the registry, else `docker.io` (where a one-segment name is under
    /// `library/`). The API host is `registry-1.docker.io` for `docker.io`, else the registry.
    ///
    /// # Errors
    ///
    /// For a tag or a digest (the version is the tag) and for a name that is not an image path.
    pub fn parse(image: &str) -> Result<Self, String> {
        if image.contains('@') {
            return Err(format!(
                "`{image}`: name the image without a digest; the version is its tag"
            ));
        }
        let mut segments: Vec<&str> = image.split('/').collect();
        let first = segments[0];
        let registry = if segments.len() > 1
            && (first.contains('.') || first.contains(':') || first == "localhost")
        {
            segments.remove(0);
            first.to_owned()
        } else {
            "docker.io".to_owned()
        };
        if segments.last().is_some_and(|last| last.contains(':')) {
            return Err(format!(
                "`{image}`: name the image without a tag; the version is its tag"
            ));
        }
        if registry
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '@')
            || segments
                .iter()
                .any(|segment| !REPO_SEGMENT.is_match(segment))
        {
            return Err(format!(
                "`{image}` is not an image name: lowercase path segments split by `/`"
            ));
        }
        let repository = if registry == "docker.io" && segments.len() == 1 {
            format!("library/{}", segments[0])
        } else {
            segments.join("/")
        };
        let api_host = if registry == "docker.io" {
            "registry-1.docker.io".to_owned()
        } else {
            registry.clone()
        };
        Ok(Self {
            registry,
            api_host,
            repository,
        })
    }
}

/// Plan D6, newer first ("newer is `Less`"): a tag without a digit (`latest`, `nightly`) before
/// any with one, two of them `Equal` (a stable sort keeps file order); then by `.`/`-` chunks,
/// numeric chunks as integers and others lexically, a numeric chunk newer than a word and a
/// longer tag newer than its prefix (`18 > 17.6 > 17 > 9.4`). Tags equal chunk for chunk
/// (`08`, `8`) fall back to text order, so the order is total.
#[must_use]
pub fn version_order(a: &str, b: &str) -> Ordering {
    let digits = |tag: &str| tag.bytes().any(|byte| byte.is_ascii_digit());
    match (digits(a), digits(b)) {
        (false, false) => Ordering::Equal,
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        (true, true) => ascending(b, a).then_with(|| a.cmp(b)),
    }
}

/// Older first over `.`/`-` chunks (see [`version_order`]).
fn ascending(a: &str, b: &str) -> Ordering {
    let mut left = a.split(['.', '-']);
    let mut right = b.split(['.', '-']);
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let numeric = |chunk: &str| {
                    !chunk.is_empty() && chunk.bytes().all(|byte| byte.is_ascii_digit())
                };
                let order = match (numeric(x), numeric(y)) {
                    (true, true) => {
                        let x = x.trim_start_matches('0');
                        let y = y.trim_start_matches('0');
                        x.len().cmp(&y.len()).then_with(|| x.cmp(y))
                    }
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// Puts `versions` in [`version_order`] and drops repeats (the first kept), as every stored
/// `versions` list is (plan D6).
pub fn sort_versions(versions: &mut Vec<String>) {
    let mut seen = HashSet::new();
    versions.retain(|version| seen.insert(version.clone()));
    versions.sort_by(|a, b| version_order(a, b));
}

/// Plan D8 rule 7: of the newest `max` tags of `raw` that are docker tag words and match
/// `pattern`, those `have` does not hold, newest first.
#[must_use]
pub fn select_tags(raw: &[String], pattern: &Regex, max: usize, have: &[String]) -> Vec<String> {
    let mut matching: Vec<String> = raw
        .iter()
        .filter(|tag| TAG_WORD.is_match(tag) && pattern.is_match(tag))
        .cloned()
        .collect();
    sort_versions(&mut matching);
    matching.truncate(max);
    matching.retain(|tag| !have.contains(tag));
    matching
}

/// `first`'s versions and then `second`'s, each once, in [`version_order`].
fn union_versions(first: &[String], second: &[String]) -> Vec<String> {
    let mut all: Vec<String> = first.iter().chain(second).cloned().collect();
    sort_versions(&mut all);
    all
}

/// Plan D8 rule 5: over the top-level keys of the three specs, a key the person left as `base`
/// takes `file`'s value, any other keeps the person's; `versions` is `file`'s (already the
/// union). Returns the merged spec and the keys kept.
fn field_wise(
    spec: &ComponentKindSpec,
    base: &ComponentKindSpec,
    file: &ComponentKindSpec,
) -> Option<(ComponentKindSpec, Vec<String>)> {
    let (Ok(Value::Object(spec)), Ok(Value::Object(base)), Ok(Value::Object(file))) = (
        serde_json::to_value(spec),
        serde_json::to_value(base),
        serde_json::to_value(file),
    ) else {
        return None;
    };
    let mut merged = serde_json::Map::new();
    let mut kept = Vec::new();
    for (key, theirs) in file {
        let mine = spec.get(&key);
        let value = if key == "versions" || mine == base.get(&key) {
            theirs
        } else {
            kept.push(key.clone());
            mine.cloned().unwrap_or(Value::Null)
        };
        merged.insert(key, value);
    }
    let merged = serde_json::from_value(Value::Object(merged)).ok()?;
    Some((merged, kept))
}

/// Plan D8 rule 7 on one bundled kind: the tags read for `slug` that `spec` may gain. Empty
/// without a pattern or tags.
fn tags_for(
    slug: &str,
    spec: &ComponentKindSpec,
    tags: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let (Some(raw), Some(pattern)) = (tags.get(slug), spec.tag_pattern.as_deref()) else {
        return Vec::new();
    };
    let Ok(pattern) = Regex::new(pattern) else {
        return Vec::new();
    };
    select_tags(
        raw,
        &pattern,
        usize::from(spec.max_versions),
        &spec.versions,
    )
}

/// The rows a merge rewrites, by index into `current`.
struct Rewritten {
    spec: ComponentKindSpec,
    base: ComponentKindSpec,
    /// Conflicted (rule 5): the row is kept as is, spec and `base` alike; it gains no tags and
    /// is never rewritten, so the conflict is reported again on every update until resolved.
    frozen: bool,
}

/// Plan D8: what applying `update` over `current` and `state` writes, and its report. Pure; both
/// stores write the plan in one transaction, stamping it with their own clock. `mint` names
/// each inserted row.
pub fn merge(
    current: &[ComponentKind],
    state: Option<&ComponentCatalogueState>,
    update: &ComponentCatalogueUpdate,
    mut mint: impl FnMut() -> ComponentKindId,
) -> CataloguePlan {
    let file = &update.file;
    let applies = state.is_none_or(|state| file.revision >= state.revision);
    let mut outcome = CatalogueMergeOutcome::default();
    let by_slug: HashMap<&str, usize> = current
        .iter()
        .enumerate()
        .map(|(index, row)| (row.slug.as_str(), index))
        .collect();
    let newer = |row: &ComponentKind| row.spec_format > COMPONENT_SPEC_FORMAT;
    let mut rewritten: BTreeMap<usize, Rewritten> = BTreeMap::new();
    let mut inserts: Vec<(String, ComponentKindSpec)> = Vec::new();

    if applies {
        for (slug, theirs) in &file.kinds {
            let Some(&index) = by_slug.get(slug.as_str()) else {
                inserts.push((slug.clone(), theirs.clone()));
                continue;
            };
            let row = &current[index];
            if row.origin == KindOrigin::User {
                outcome.shadowed.push(slug.clone());
                continue;
            }
            if newer(row) {
                continue;
            }
            let base = row.base.as_ref().unwrap_or(&row.spec);
            let mut new_base = theirs.clone();
            new_base.versions = union_versions(&theirs.versions, &row.spec.versions);
            let merged = if row.spec == *base {
                Some((new_base.clone(), Vec::new()))
            } else {
                field_wise(&row.spec, base, &new_base)
            };
            let entry = match merged {
                Some((spec, kept)) if spec.refusal(slug).is_none() => {
                    if !kept.is_empty() {
                        outcome.kept_edited.insert(slug.clone(), kept);
                    }
                    Rewritten {
                        spec,
                        base: new_base,
                        frozen: false,
                    }
                }
                _ => {
                    outcome.conflicted.push(slug.clone());
                    rewritten.insert(
                        index,
                        Rewritten {
                            spec: row.spec.clone(),
                            base: base.clone(),
                            frozen: true,
                        },
                    );
                    continue;
                }
            };
            if entry.spec != row.spec || Some(&entry.base) != row.base.as_ref() {
                outcome.updated.push(slug.clone());
            }
            rewritten.insert(index, entry);
        }
        let listed: HashSet<&str> = file.kinds.iter().map(|(slug, _)| slug.as_str()).collect();
        outcome.unpublished = current
            .iter()
            .filter(|row| row.origin == KindOrigin::Bundled && !newer(row))
            .filter(|row| !listed.contains(row.slug.as_str()))
            .map(|row| row.slug.clone())
            .collect();
    } else {
        outcome.file_skipped = Some((file.revision, state.map_or(0, |state| state.revision)));
    }
    outcome.newer_format = current
        .iter()
        .filter(|row| row.origin == KindOrigin::Bundled && newer(row))
        .map(|row| row.slug.clone())
        .collect();

    // Rule 7: tags, on every bundled kind a newer htui did not write and no conflict froze.
    for (index, row) in current.iter().enumerate() {
        if row.origin != KindOrigin::Bundled || newer(row) {
            continue;
        }
        let entry = rewritten.entry(index).or_insert_with(|| Rewritten {
            spec: row.spec.clone(),
            base: row.base.clone().unwrap_or_else(|| row.spec.clone()),
            frozen: false,
        });
        if entry.frozen {
            continue;
        }
        let added = tags_for(&row.slug, &entry.spec, &update.tags);
        if !added.is_empty() {
            entry.spec.versions = union_versions(&entry.spec.versions, &added);
            entry.base.versions = union_versions(&entry.base.versions, &added);
            outcome.versions_added.insert(row.slug.clone(), added);
        }
    }
    let mut updates = Vec::new();
    for (index, entry) in rewritten {
        let row = &current[index];
        if entry.frozen || (entry.spec == row.spec && Some(&entry.base) == row.base.as_ref()) {
            continue;
        }
        if entry.spec != row.spec && entry.spec.refusal(&row.slug).is_some() {
            outcome.conflicted.push(row.slug.clone());
            outcome.updated.retain(|slug| *slug != row.slug);
            outcome.versions_added.remove(&row.slug);
            continue;
        }
        updates.push(KindRewrite {
            id: row.id,
            spec: entry.spec,
            base: entry.base,
        });
    }
    let mut new_rows = Vec::new();
    for (slug, mut spec) in inserts {
        sort_versions(&mut spec.versions);
        let added = tags_for(&slug, &spec, &update.tags);
        if !added.is_empty() {
            spec.versions = union_versions(&spec.versions, &added);
        }
        if spec.refusal(&slug).is_some() {
            outcome.conflicted.push(slug);
            continue;
        }
        if !added.is_empty() {
            outcome.versions_added.insert(slug.clone(), added);
        }
        outcome.added.push(slug.clone());
        new_rows.push(NewComponentKind {
            id: mint(),
            slug,
            spec,
        });
    }
    let (revision, source) = match state {
        Some(state) if !applies => (state.revision, state.source),
        Some(state) => (state.revision.max(file.revision), update.source),
        None => (file.revision, update.source),
    };
    CataloguePlan {
        inserts: new_rows,
        updates,
        revision,
        source,
        outcome,
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;

    fn kind(slug: &str) -> ComponentKindSpec {
        bundled()
            .kinds
            .iter()
            .find(|(each, _)| each == slug)
            .map(|(_, spec)| spec.clone())
            .unwrap_or_else(|| panic!("`{slug}` is bundled"))
    }

    fn with(spec: &ComponentKindSpec, f: impl FnOnce(&mut ComponentKindSpec)) -> ComponentKindSpec {
        let mut spec = spec.clone();
        f(&mut spec);
        spec
    }

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn t0() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).expect("a valid instant")
    }

    fn row(
        slug: &str,
        origin: KindOrigin,
        spec: ComponentKindSpec,
        base: Option<ComponentKindSpec>,
    ) -> ComponentKind {
        ComponentKind {
            id: ComponentKindId::new(),
            slug: slug.to_owned(),
            origin,
            edited: base.as_ref().is_some_and(|base| *base != spec),
            spec,
            spec_format: COMPONENT_SPEC_FORMAT,
            base,
            created_at: t0(),
            updated_at: t0(),
        }
    }

    fn bundled_row(slug: &str) -> ComponentKind {
        row(slug, KindOrigin::Bundled, kind(slug), Some(kind(slug)))
    }

    fn state(revision: u32) -> ComponentCatalogueState {
        ComponentCatalogueState {
            revision,
            source: CatalogueSource::Bundled,
            updated_at: t0(),
            url: None,
        }
    }

    fn update(
        revision: u32,
        kinds: Vec<(&str, ComponentKindSpec)>,
        tags: &[(&str, &[&str])],
    ) -> ComponentCatalogueUpdate {
        ComponentCatalogueUpdate {
            file: ComponentCatalogue {
                format: COMPONENT_SPEC_FORMAT,
                revision,
                kinds: kinds
                    .into_iter()
                    .map(|(slug, spec)| (slug.to_owned(), spec))
                    .collect(),
            },
            source: CatalogueSource::Published,
            tags: tags
                .iter()
                .map(|(slug, tags)| ((*slug).to_owned(), strings(tags)))
                .collect(),
        }
    }

    fn merged(
        current: &[ComponentKind],
        state: Option<&ComponentCatalogueState>,
        update: &ComponentCatalogueUpdate,
    ) -> CataloguePlan {
        merge(current, state, update, ComponentKindId::new)
    }

    #[test]
    fn the_bundled_catalogue_parses_and_validates() {
        let catalogue = parse_catalogue(BUNDLED_TEXT).expect("the bundled file parses");
        assert_eq!(&catalogue, bundled());
        assert_eq!(catalogue.format, COMPONENT_SPEC_FORMAT);
        assert!(catalogue.revision >= 1);
        let slugs: Vec<&str> = catalogue
            .kinds
            .iter()
            .map(|(slug, _)| slug.as_str())
            .collect();
        assert_eq!(
            slugs,
            [
                "postgres",
                "mysql",
                "redis",
                "valkey",
                "rabbitmq",
                "elasticmq",
                "localstack",
                "azurite",
                "gcp-pubsub",
                "minio",
                "meilisearch",
                "floci"
            ]
        );
        for (slug, spec) in &catalogue.kinds {
            assert_eq!(spec.refusal(slug), None, "{slug}");
            assert_ne!(spec.component_type, ComponentType::CustomImage, "{slug}");
            if let Some(pattern) = &spec.tag_pattern {
                Regex::new(pattern).unwrap_or_else(|error| panic!("{slug}: {error}"));
            }
            let mut sorted = spec.versions.clone();
            sort_versions(&mut sorted);
            assert_eq!(sorted, spec.versions, "{slug}: versions are newest first");
        }
        let floci = kind("floci");
        let shape: Vec<(&str, &str, u16, u16, bool, bool)> = floci
            .containers
            .iter()
            .map(|container| {
                (
                    container.key.as_str(),
                    container.image.as_str(),
                    container.ports[0].container,
                    container.ports[0].host,
                    container.default_on,
                    container.docker_socket,
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("aws", "floci/floci", 4566, 4566, true, false),
                ("az", "floci/floci-az", 4577, 4577, false, true),
                ("gcp", "floci/floci-gcp", 4588, 4588, false, false),
                ("oci", "floci/floci-oci", 4599, 4599, false, false),
                ("ui", "floci/floci-ui", 4500, 4500, true, false),
            ]
        );
        assert_eq!(floci.versions, ["latest", "nightly"]);
        let project_vars: Vec<(&str, &str)> = catalogue
            .kinds
            .iter()
            .filter_map(|(slug, spec)| {
                let var = spec.password.as_ref()?.project_var.as_deref()?;
                Some((slug.as_str(), var))
            })
            .collect();
        assert_eq!(
            project_vars,
            [("postgres", "PGPASSWORD"), ("mysql", "MYSQL_PWD")]
        );
        let checked: Vec<&str> = catalogue
            .kinds
            .iter()
            .filter(|(_, spec)| {
                spec.containers.iter().any(|container| {
                    container
                        .healthcheck
                        .as_ref()
                        .is_some_and(|check| check.interval_s == 5 && check.retries == 10)
                })
            })
            .map(|(slug, _)| slug.as_str())
            .collect();
        assert_eq!(
            checked,
            ["postgres", "mysql", "redis", "valkey", "rabbitmq"]
        );
        assert_eq!(
            kind("postgres").containers[0]
                .healthcheck
                .as_ref()
                .map(|check| check.test.clone()),
            Some(strings(&["pg_isready", "-U", "postgres"]))
        );
    }

    const TWO_KINDS: &str = r#"
format = 1
revision = 3

[[kind]]
slug = "one"
type = "cache"
name = "One"
versions = ["1"]
default_version = "1"

[[kind.container]]
label = "One"
image = "one"
ONE_CONTAINER_EXTRA

[[kind]]
slug = "two"
type = "cache"
name = "Two"
versions = ["1"]
default_version = "1"
TWO_EXTRA

[[kind.container]]
label = "Two"
image = "two"
"#;

    fn two_kinds(one_container: &str, two: &str) -> String {
        TWO_KINDS
            .replace("ONE_CONTAINER_EXTRA", one_container)
            .replace("TWO_EXTRA", two)
    }

    #[test]
    fn a_catalogue_refuses_unknown_fields_and_names_the_kind() {
        let parsed = parse_catalogue(&two_kinds("", "")).expect("a plain file parses");
        assert_eq!(parsed.revision, 3);
        let one = &parsed.kinds[0].1;
        assert_eq!(one.max_versions, 10);
        assert_eq!(one.containers[0].key, "main");
        assert!(one.containers[0].default_on);

        let error = parse_catalogue(&two_kinds("", "bogus = true")).unwrap_err();
        assert!(error.contains("kind `two`"), "{error}");
        assert!(error.contains("bogus"), "{error}");

        let error = parse_catalogue(&two_kinds("colour = \"red\"", "")).unwrap_err();
        assert!(error.contains("kind `one`"), "{error}");
        assert!(error.contains("colour"), "{error}");

        let error = parse_catalogue(&two_kinds("", "").replace(
            "type = \"cache\"\nname = \"Two\"",
            "type = \"cachet\"\nname = \"Two\"",
        ))
        .unwrap_err();
        assert!(error.contains("kind `two`"), "{error}");

        let error = parse_catalogue(&format!("extra = 1\n{}", two_kinds("", ""))).unwrap_err();
        assert!(error.contains("extra"), "{error}");

        let error = parse_catalogue(&two_kinds("", "").replace("\"two\"", "\"one\"")).unwrap_err();
        assert!(error.contains("kind `one` appears twice"), "{error}");

        let error = parse_catalogue(&two_kinds("", "").replace(
            "name = \"Two\"\nversions = [\"1\"]\ndefault_version = \"1\"",
            "name = \"Two\"\nversions = [\"1\"]\ndefault_version = \"2\"",
        ))
        .unwrap_err();
        assert!(error.starts_with("kind `two`: "), "{error}");
        assert!(error.contains("default version `2`"), "{error}");
    }

    #[test]
    fn a_catalogue_refuses_a_repeated_version() {
        let error = parse_catalogue(&two_kinds("", "").replace(
            "name = \"Two\"\nversions = [\"1\"]\ndefault_version = \"1\"",
            "name = \"Two\"\nversions = [\"18\", \"18\", \"17\"]\ndefault_version = \"18\"",
        ))
        .unwrap_err();
        assert!(error.starts_with("kind `two`: "), "{error}");
        assert!(error.contains("`18` is listed twice"), "{error}");
    }

    #[test]
    fn a_newer_format_or_an_oversized_revision_is_refused() {
        let newer =
            two_kinds("", "a_field_from_the_future = 1").replace("format = 1", "format = 2");
        assert_eq!(
            parse_catalogue(&newer),
            Err("the catalogue needs a newer htui (format 2, this build reads 1)".to_owned())
        );
        let error =
            parse_catalogue(&two_kinds("", "").replace("format = 1", "format = 0")).unwrap_err();
        assert!(error.contains("format"), "{error}");
        let error =
            parse_catalogue(&two_kinds("", "").replace("revision = 3", "revision = 2147483648"))
                .unwrap_err();
        assert!(error.contains("revision 2147483648"), "{error}");
        let error = parse_catalogue(&two_kinds("", "").replace("revision = 3", "revision = -1"))
            .unwrap_err();
        assert!(error.contains("revision -1"), "{error}");
        let largest =
            parse_catalogue(&two_kinds("", "").replace("revision = 3", "revision = 2147483647"))
                .expect("i32::MAX is a revision");
        assert_eq!(largest.revision, 2_147_483_647);
        let error = parse_catalogue("revision = 1").unwrap_err();
        assert!(error.contains("format"), "{error}");
    }

    #[test]
    fn a_stored_spec_reads_with_unknown_fields() {
        let spec = kind("postgres");
        let mut value = serde_json::to_value(&spec).expect("a spec serialises");
        value["a_field_from_the_future"] = Value::from(7);
        value["containers"][0]["another_one"] = Value::from("x");
        value["containers"][0]["healthcheck"]["and_another"] = Value::Bool(true);
        let read: ComponentKindSpec = serde_json::from_value(value).expect("unknown fields drop");
        assert_eq!(read, spec);
    }

    #[test]
    fn template_placeholders_parse() {
        use Placeholder::{Component, Host, Port, Project, Version, Workspace};
        assert_eq!(
            template_placeholders("postgres://postgres@{host}:{port}/{project}"),
            Ok(vec![Host, Port(None), Project])
        );
        assert_eq!(
            template_placeholders("{port.db}-{workspace}-{component}-{version}"),
            Ok(vec![
                Port(Some("db".to_owned())),
                Workspace,
                Component,
                Version
            ])
        );
        assert_eq!(template_placeholders("plain text"), Ok(vec![]));
        let error = template_placeholders("x{nope}").unwrap_err();
        assert!(error.contains("{nope}"), "{error}");
        let error = template_placeholders("{password}").unwrap_err();
        assert!(error.contains("secret layer"), "{error}");
        for bad in [
            "http://{host",
            "{host{port}}",
            "a}b",
            "{port.}",
            "{}",
            "{Host}",
        ] {
            assert!(template_placeholders(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn spec_refusals_cover_each_rule() {
        let pg = kind("postgres");
        let azurite = kind("azurite");
        let localstack = kind("localstack");
        let floci = kind("floci");
        let long_slug = "x".repeat(41);
        let cases: Vec<(&str, &str, ComponentKindSpec, &str)> = vec![
            ("slug", "Postgres", pg.clone(), "slug"),
            ("long slug", &long_slug, pg.clone(), "slug"),
            (
                "blank name",
                "postgres",
                with(&pg, |s| s.name = " ".into()),
                "name",
            ),
            (
                "no version",
                "postgres",
                with(&pg, |s| s.versions.clear()),
                "at least one version",
            ),
            (
                "default not listed",
                "postgres",
                with(&pg, |s| s.default_version = "15".into()),
                "default version `15`",
            ),
            (
                "bad tag word",
                "postgres",
                with(&pg, |s| s.versions.push("-rc".into())),
                "docker tag",
            ),
            (
                "duplicate version",
                "postgres",
                with(&pg, |s| s.versions.push("18".into())),
                "twice",
            ),
            (
                "tag pattern",
                "postgres",
                with(&pg, |s| s.tag_pattern = Some("(".into())),
                "tag pattern",
            ),
            (
                "max_versions 0",
                "postgres",
                with(&pg, |s| s.max_versions = 0),
                "max_versions",
            ),
            (
                "max_versions 51",
                "postgres",
                with(&pg, |s| s.max_versions = 51),
                "max_versions",
            ),
            (
                "no container",
                "postgres",
                with(&pg, |s| s.containers.clear()),
                "at least one container",
            ),
            (
                "bad container key",
                "postgres",
                with(&pg, |s| s.containers[0].key = "Main".into()),
                "container key",
            ),
            (
                "duplicate container key",
                "floci",
                with(&floci, |s| s.containers[1].key = "aws".into()),
                "container key",
            ),
            (
                "blank label",
                "postgres",
                with(&pg, |s| s.containers[0].label = String::new()),
                "label",
            ),
            (
                "image with a tag",
                "postgres",
                with(&pg, |s| s.containers[0].image = "postgres:18".into()),
                "tag",
            ),
            (
                "image with a digest",
                "postgres",
                with(&pg, |s| s.containers[0].image = "postgres@sha256:00".into()),
                "digest",
            ),
            (
                "duplicate port name",
                "azurite",
                with(&azurite, |s| s.containers[0].ports[1].name = "blob".into()),
                "port `blob`",
            ),
            (
                "duplicate host port",
                "azurite",
                with(&azurite, |s| s.containers[0].ports[1].host = 10000),
                "host port 10000",
            ),
            (
                "port 0",
                "postgres",
                with(&pg, |s| s.containers[0].ports[0].container = 0),
                "1 to 65535",
            ),
            (
                "host port 0",
                "postgres",
                with(&pg, |s| s.containers[0].ports[0].host = 0),
                "1 to 65535",
            ),
            (
                "relative volume",
                "postgres",
                with(&pg, |s| s.containers[0].volume = Some("data".into())),
                "absolute",
            ),
            (
                "volume with colon",
                "postgres",
                with(&pg, |s| s.containers[0].volume = Some("/data:ro".into())),
                "`:` or `,`",
            ),
            (
                "volume with comma",
                "postgres",
                with(&pg, |s| s.containers[0].volume = Some("/data,ro".into())),
                "`:` or `,`",
            ),
            (
                "bad env name",
                "postgres",
                with(&pg, |s| {
                    s.containers[0].env.insert("lower".into(), "x".into());
                }),
                "`lower` is not an environment variable name",
            ),
            (
                "bad project env name",
                "postgres",
                with(&pg, |s| s.containers[0].project_env[0].name = "1X".into()),
                "`1X` is not an environment variable name",
            ),
            (
                "duplicate project env",
                "floci",
                with(&floci, |s| {
                    s.containers[1].project_env[0].name = "AWS_ENDPOINT_URL".into()
                }),
                "AWS_ENDPOINT_URL",
            ),
            (
                "password placeholder",
                "postgres",
                with(&pg, |s| {
                    s.containers[0].project_env[0].value = "{password}".into()
                }),
                "secret layer",
            ),
            (
                "unknown placeholder",
                "postgres",
                with(&pg, |s| {
                    s.containers[0].project_env[0].value = "{nope}".into()
                }),
                "{nope}",
            ),
            (
                "unknown port",
                "postgres",
                with(&pg, |s| {
                    s.containers[0].project_env[0].value = "{port.web}".into()
                }),
                "no port `web`",
            ),
            (
                "port of a portless container",
                "postgres",
                with(&pg, |s| s.containers[0].ports.clear()),
                "no port",
            ),
            (
                "services on several containers",
                "floci",
                with(&floci, |s| s.services = localstack.services.clone()),
                "one-container",
            ),
            (
                "password on several containers",
                "floci",
                with(&floci, |s| s.password = pg.password.clone()),
                "one-container",
            ),
            (
                "services default not offered",
                "localstack",
                with(&localstack, |s| {
                    s.services.as_mut().unwrap().defaults.push("ec2".into())
                }),
                "`ec2` is not one of",
            ),
            (
                "services env var",
                "localstack",
                with(&localstack, |s| {
                    s.services.as_mut().unwrap().env_var = "services".into()
                }),
                "environment variable name",
            ),
            (
                "bad container_var",
                "postgres",
                with(&pg, |s| {
                    s.password.as_mut().unwrap().container_var = "pg-pass".into()
                }),
                "environment variable name",
            ),
            (
                "bad project_var",
                "postgres",
                with(&pg, |s| {
                    s.password.as_mut().unwrap().project_var = Some("pg pass".into())
                }),
                "environment variable name",
            ),
            (
                "clashing project_var",
                "postgres",
                with(&pg, |s| {
                    s.password.as_mut().unwrap().project_var = Some("DATABASE_URL".into())
                }),
                "`DATABASE_URL`",
            ),
            (
                "empty healthcheck",
                "postgres",
                with(&pg, |s| {
                    s.containers[0].healthcheck.as_mut().unwrap().test.clear()
                }),
                "healthcheck",
            ),
            (
                "healthcheck interval",
                "postgres",
                with(&pg, |s| {
                    s.containers[0].healthcheck.as_mut().unwrap().interval_s = 0
                }),
                "healthcheck",
            ),
            (
                "healthcheck retries",
                "postgres",
                with(&pg, |s| {
                    s.containers[0].healthcheck.as_mut().unwrap().retries = 0
                }),
                "healthcheck",
            ),
            (
                "no default_on",
                "floci",
                with(&floci, |s| {
                    s.containers.iter_mut().for_each(|c| c.default_on = false)
                }),
                "by default",
            ),
            (
                "NUL",
                "postgres",
                with(&pg, |s| s.description = "a\0b".into()),
                "NUL",
            ),
            (
                "NUL in an env value",
                "postgres",
                with(&pg, |s| {
                    s.containers[0].env.insert("X".into(), "\0".into());
                }),
                "NUL",
            ),
        ];
        for (label, slug, spec, want) in cases {
            let refusal = spec
                .refusal(slug)
                .unwrap_or_else(|| panic!("{label}: accepted"));
            assert!(refusal.contains(want), "{label}: {refusal}");
        }
        assert_eq!(pg.refusal("postgres"), None);
        assert_eq!(
            with(&pg, |s| s.containers[0].project_env[0].value =
                "{port.db}".into())
            .refusal("pg"),
            None
        );
        assert_eq!(
            with(&floci, |s| s.containers[0].default_on = false).refusal("floci"),
            None
        );
    }

    #[test]
    fn only_a_real_nul_is_refused() {
        let pg = kind("postgres");
        let nul = Some(has_nul("component_kind.spec"));
        let literal = with(&pg, |s| s.description = "a \\u0000 b".into());
        assert_eq!(literal.description, r"a \u0000 b");
        assert_eq!(literal.refusal("postgres"), None);
        let real = with(&pg, |s| s.description = "a \0 b".into());
        assert_eq!(real.refusal("postgres"), nul);
        let in_a_key = with(&pg, |s| {
            s.containers[0].env.insert("X\0".into(), "v".into());
        });
        assert_eq!(in_a_key.refusal("postgres"), nul);
    }

    #[test]
    fn image_refs_parse() {
        let image = |registry: &str, api_host: &str, repository: &str| ImageRef {
            registry: registry.to_owned(),
            api_host: api_host.to_owned(),
            repository: repository.to_owned(),
        };
        assert_eq!(
            ImageRef::parse("postgres"),
            Ok(image(
                "docker.io",
                "registry-1.docker.io",
                "library/postgres"
            ))
        );
        assert_eq!(
            ImageRef::parse("floci/floci"),
            Ok(image("docker.io", "registry-1.docker.io", "floci/floci"))
        );
        assert_eq!(
            ImageRef::parse("docker.io/redis"),
            Ok(image("docker.io", "registry-1.docker.io", "library/redis"))
        );
        assert_eq!(
            ImageRef::parse("ghcr.io/o/r"),
            Ok(image("ghcr.io", "ghcr.io", "o/r"))
        );
        assert_eq!(
            ImageRef::parse("mcr.microsoft.com/azure-storage/azurite"),
            Ok(image(
                "mcr.microsoft.com",
                "mcr.microsoft.com",
                "azure-storage/azurite"
            ))
        );
        assert_eq!(
            ImageRef::parse("gcr.io/google.com/cloudsdktool/google-cloud-cli"),
            Ok(image(
                "gcr.io",
                "gcr.io",
                "google.com/cloudsdktool/google-cloud-cli"
            ))
        );
        assert_eq!(
            ImageRef::parse("localhost:5000/x"),
            Ok(image("localhost:5000", "localhost:5000", "x"))
        );
        assert_eq!(
            ImageRef::parse("localhost/x"),
            Ok(image("localhost", "localhost", "x"))
        );
        let error = ImageRef::parse("postgres:18").unwrap_err();
        assert!(error.contains("tag"), "{error}");
        let error = ImageRef::parse("localhost:5000/x:1").unwrap_err();
        assert!(error.contains("tag"), "{error}");
        let error = ImageRef::parse("postgres@sha256:abc").unwrap_err();
        assert!(error.contains("digest"), "{error}");
        for bad in ["", "Postgres", "ghcr.io/", "a//b", "a b", "/x"] {
            assert!(ImageRef::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn version_order_sorts_words_then_numbers_descending() {
        let mut versions = strings(&["9.4", "17", "latest", "18", "17.6", "nightly", "17", "10"]);
        sort_versions(&mut versions);
        assert_eq!(
            versions,
            ["latest", "nightly", "18", "17.6", "17", "10", "9.4"]
        );
        let mut versions = strings(&["v1.2", "v1.15", "v1.9"]);
        sort_versions(&mut versions);
        assert_eq!(versions, ["v1.15", "v1.9", "v1.2"]);
        let mut versions = strings(&["1.2.3-emulators", "emulators", "1.10.0-emulators"]);
        sort_versions(&mut versions);
        assert_eq!(
            versions,
            ["emulators", "1.10.0-emulators", "1.2.3-emulators"]
        );
        assert_eq!(version_order("18", "17"), Ordering::Less);
        assert_eq!(version_order("17", "18"), Ordering::Greater);
        assert_eq!(version_order("latest", "18"), Ordering::Less);
        assert_eq!(version_order("latest", "nightly"), Ordering::Equal);
        assert_eq!(version_order("18", "18"), Ordering::Equal);
        assert_ne!(version_order("08", "8"), Ordering::Equal);
        assert_eq!(version_order("08", "8"), version_order("8", "08").reverse());
    }

    #[test]
    fn select_tags_keeps_the_newest_matches_not_held() {
        let digits = Regex::new(r"^\d+$").expect("a valid pattern");
        let raw = strings(&["16", "17", "18", "19", "latest", "18-alpine", "20", "19"]);
        assert_eq!(
            select_tags(&raw, &digits, 3, &strings(&["18", "17"])),
            ["20", "19"]
        );
        assert_eq!(
            select_tags(&raw, &digits, 2, &strings(&["20", "19"])),
            Vec::<String>::new()
        );
        let any = Regex::new(".*").expect("a valid pattern");
        let raw = strings(&["1.0", "bad tag", "-x", ".x", "2.0", &"y".repeat(129)]);
        assert_eq!(select_tags(&raw, &any, 10, &[]), ["2.0", "1.0"]);
    }

    #[test]
    fn updated_ago_reads_days() {
        let at = state(1);
        assert_eq!(at.updated_ago(t0()), "today");
        assert_eq!(at.updated_ago(t0() + TimeDelta::hours(23)), "today");
        assert_eq!(at.updated_ago(t0() + TimeDelta::days(1)), "1 day ago");
        assert_eq!(
            at.updated_ago(t0() + TimeDelta::days(3) + TimeDelta::hours(5)),
            "3 days ago"
        );
        assert_eq!(at.updated_ago(t0() - TimeDelta::days(2)), "today");
    }

    #[test]
    fn catalogue_url_refusals() {
        assert_eq!(
            catalogue_url_refusal("https://example.com/components.toml"),
            None
        );
        assert_eq!(catalogue_url_refusal("http://localhost:8080/c.toml"), None);
        let longest = format!("https://example.com/{}", "a".repeat(CATALOGUE_URL_MAX - 20));
        assert_eq!(longest.len(), CATALOGUE_URL_MAX);
        assert_eq!(catalogue_url_refusal(&longest), None);
        for bad in [
            "",
            "ftp://example.com/c.toml",
            "example.com/c.toml",
            "https://",
            "https:///c.toml",
            "https://example.com/a b",
            "https://example.com/\0",
            &format!("{longest}a"),
        ] {
            assert!(catalogue_url_refusal(bad).is_some(), "{bad:?}");
        }
        assert!(
            catalogue_url_refusal(&format!("{longest}a"))
                .is_some_and(|refusal| refusal.contains("2048"))
        );
    }

    #[test]
    fn merge_follows_d8() {
        let pg = kind("postgres");

        // No state yet: every file kind is added, the state takes the file's revision.
        let plan = merged(
            &[],
            None,
            &update(
                1,
                vec![("postgres", pg.clone()), ("redis", kind("redis"))],
                &[],
            ),
        );
        let added: Vec<&str> = plan.inserts.iter().map(|new| new.slug.as_str()).collect();
        assert_eq!(added, ["postgres", "redis"]);
        assert_eq!(plan.inserts[0].spec, pg);
        assert_eq!(plan.outcome.added, ["postgres", "redis"]);
        assert!(plan.updates.is_empty());
        assert_eq!(
            (plan.revision, plan.source),
            (1, CatalogueSource::Published)
        );
        assert_eq!(plan.outcome.file_skipped, None);

        // An inserted kind's versions are stored newest first, whatever the file's order.
        let plan = merged(
            &[],
            None,
            &update(
                1,
                vec![("redis", with(&kind("redis"), |s| s.versions.reverse()))],
                &[],
            ),
        );
        assert_eq!(plan.inserts[0].spec.versions, ["8", "7"]);

        // A new slug is added; an unchanged kind writes nothing.
        let current = [bundled_row("postgres")];
        let plan = merged(
            &current,
            Some(&state(1)),
            &update(
                2,
                vec![("postgres", pg.clone()), ("redis", kind("redis"))],
                &[],
            ),
        );
        assert_eq!(plan.outcome.added, ["redis"]);
        assert_eq!(plan.inserts.len(), 1);
        assert!(plan.updates.is_empty());
        assert!(plan.outcome.updated.is_empty());
        assert_eq!(plan.revision, 2);

        // A person's kind holding the slug shadows the file's.
        let mine = with(&pg, |s| s.name = "My Postgres".into());
        let current = [row("postgres", KindOrigin::User, mine, None)];
        let plan = merged(
            &current,
            Some(&state(1)),
            &update(2, vec![("postgres", pg.clone())], &[("postgres", &["19"])]),
        );
        assert_eq!(plan.outcome.shadowed, ["postgres"]);
        assert!(plan.inserts.is_empty() && plan.updates.is_empty());
        assert!(
            plan.outcome.versions_added.is_empty(),
            "a person's kind gets no tags"
        );

        // Unedited: the file's spec, versions the union, base = the written spec.
        let tagged = with(&pg, |s| s.versions.push("15".into()));
        let current = [row(
            "postgres",
            KindOrigin::Bundled,
            tagged.clone(),
            Some(tagged),
        )];
        let file = with(&pg, |s| {
            s.versions = strings(&["19", "18"]);
            s.default_version = "19".into();
            s.description = "Newer words.".into();
        });
        let plan = merged(
            &current,
            Some(&state(1)),
            &update(2, vec![("postgres", file)], &[]),
        );
        assert_eq!(plan.outcome.updated, ["postgres"]);
        let [rewrite] = plan.updates.as_slice() else {
            panic!("one rewrite: {:?}", plan.updates)
        };
        assert_eq!(rewrite.id, current[0].id);
        assert_eq!(rewrite.spec.versions, ["19", "18", "17", "16", "15"]);
        assert_eq!(rewrite.spec.description, "Newer words.");
        assert_eq!(rewrite.spec.default_version, "19");
        assert_eq!(rewrite.base, rewrite.spec);
        assert!(plan.outcome.kept_edited.is_empty());

        // Edited: field-wise, the edited fields kept and named; tags added to spec and base.
        let edited = with(&pg, |s| s.description = "Mine.".into());
        let current = [row(
            "postgres",
            KindOrigin::Bundled,
            edited,
            Some(pg.clone()),
        )];
        let file = with(&pg, |s| {
            s.name = "PostgreSQL server".into();
            s.description = "Theirs.".into();
        });
        let plan = merged(
            &current,
            Some(&state(1)),
            &update(
                2,
                vec![("postgres", file.clone())],
                &[("postgres", &["20", "19", "18", "x y"])],
            ),
        );
        let [rewrite] = plan.updates.as_slice() else {
            panic!("one rewrite: {:?}", plan.updates)
        };
        assert_eq!(rewrite.spec.name, "PostgreSQL server");
        assert_eq!(rewrite.spec.description, "Mine.");
        assert_eq!(rewrite.spec.versions, ["20", "19", "18", "17", "16"]);
        assert_eq!(
            rewrite.base,
            with(&file, |s| s.versions =
                strings(&["20", "19", "18", "17", "16"]))
        );
        assert_eq!(
            plan.outcome.kept_edited,
            BTreeMap::from([("postgres".to_owned(), strings(&["description"]))])
        );
        assert_eq!(
            plan.outcome.versions_added,
            BTreeMap::from([("postgres".to_owned(), strings(&["20", "19"]))])
        );
        assert_eq!(plan.outcome.updated, ["postgres"]);
        assert!(plan.outcome.conflicted.is_empty());

        // Edited, the merge failing `refusal`: the row kept as is (no rewrite), reported
        // conflicted and never updated.
        let edited = with(&pg, |s| {
            s.password.as_mut().unwrap().project_var = Some("DB_PASS".into());
        });
        let current = [row(
            "postgres",
            KindOrigin::Bundled,
            edited.clone(),
            Some(pg.clone()),
        )];
        let file = with(&pg, |s| {
            s.containers[0].project_env.push(EnvTemplate {
                name: "DB_PASS".into(),
                value: "{host}".into(),
            });
        });
        let plan = merged(
            &current,
            Some(&state(1)),
            &update(2, vec![("postgres", file.clone())], &[]),
        );
        assert_eq!(plan.outcome.conflicted, ["postgres"]);
        assert!(plan.outcome.kept_edited.is_empty());
        assert!(
            plan.outcome.updated.is_empty(),
            "{:?}",
            plan.outcome.updated
        );
        assert!(
            plan.updates.is_empty(),
            "a conflict writes no row: {:?}",
            plan.updates
        );

        // A bundled kind the file lacks is kept and reported.
        let current = [bundled_row("postgres"), bundled_row("elasticmq")];
        let plan = merged(
            &current,
            Some(&state(1)),
            &update(2, vec![("postgres", pg.clone())], &[]),
        );
        assert_eq!(plan.outcome.unpublished, ["elasticmq"]);
        assert!(plan.updates.is_empty() && plan.inserts.is_empty());

        // A row a newer htui wrote is untouched by every rule.
        let mut newer = bundled_row("postgres");
        newer.spec_format = COMPONENT_SPEC_FORMAT + 1;
        let plan = merged(
            &[newer],
            Some(&state(1)),
            &update(
                2,
                vec![("postgres", with(&pg, |s| s.name = "New".into()))],
                &[("postgres", &["19"])],
            ),
        );
        assert_eq!(plan.outcome.newer_format, ["postgres"]);
        assert!(plan.updates.is_empty() && plan.inserts.is_empty());
        assert!(plan.outcome.updated.is_empty() && plan.outcome.versions_added.is_empty());

        // An older file is skipped and reported; tags still apply; the state keeps its revision
        // and source.
        let current = [bundled_row("postgres")];
        let plan = merged(
            &current,
            Some(&state(5)),
            &update(
                4,
                vec![
                    ("postgres", with(&pg, |s| s.name = "Old".into())),
                    ("redis", kind("redis")),
                ],
                &[("postgres", &["19"])],
            ),
        );
        assert_eq!(plan.outcome.file_skipped, Some((4, 5)));
        assert!(plan.inserts.is_empty() && plan.outcome.added.is_empty());
        assert_eq!((plan.revision, plan.source), (5, CatalogueSource::Bundled));
        let [rewrite] = plan.updates.as_slice() else {
            panic!("one rewrite: {:?}", plan.updates)
        };
        assert_eq!(
            rewrite.spec,
            with(&pg, |s| s.versions.insert(0, "19".into()))
        );
        assert_eq!(rewrite.base, rewrite.spec);
        assert!(plan.outcome.unpublished.is_empty() && plan.outcome.updated.is_empty());

        // A person's kind gets no tags, even with a pattern.
        let current = [row("pg2", KindOrigin::User, pg.clone(), None)];
        let plan = merged(
            &current,
            Some(&state(1)),
            &update(2, vec![], &[("pg2", &["19"])]),
        );
        assert!(plan.updates.is_empty() && plan.outcome.versions_added.is_empty());

        // An equal revision applies (D8 rule 1: `>=`).
        let current = [bundled_row("postgres")];
        let plan = merged(
            &current,
            Some(&state(2)),
            &update(
                2,
                vec![("postgres", with(&pg, |s| s.name = "Same rev".into()))],
                &[],
            ),
        );
        assert_eq!(plan.outcome.updated, ["postgres"]);
        assert_eq!(plan.outcome.file_skipped, None);
    }

    /// `rows` after a store writes `plan`'s rewrites (the plans here insert nothing).
    fn written(rows: &[ComponentKind], plan: &CataloguePlan) -> Vec<ComponentKind> {
        rows.iter()
            .map(|row| {
                let mut row = row.clone();
                if let Some(rewrite) = plan.updates.iter().find(|rewrite| rewrite.id == row.id) {
                    row.edited = rewrite.spec != rewrite.base;
                    row.spec = rewrite.spec.clone();
                    row.base = Some(rewrite.base.clone());
                }
                row
            })
            .collect()
    }

    #[test]
    fn a_conflict_writes_nothing_and_is_reported_until_resolved() {
        let pg = kind("postgres");
        let edited = with(&pg, |s| {
            s.password.as_mut().unwrap().project_var = Some("DB_PASS".into());
        });
        let file = with(&pg, |s| {
            s.description = "From revision 2.".into();
            s.containers[0].project_env.push(EnvTemplate {
                name: "DB_PASS".into(),
                value: "{host}".into(),
            });
        });
        let r2 = update(2, vec![("postgres", file.clone())], &[]);
        let mut rows = vec![row(
            "postgres",
            KindOrigin::Bundled,
            edited.clone(),
            Some(pg.clone()),
        )];
        let before = rows.clone();
        let mut stored = state(1);
        for apply in 1..=2 {
            let plan = merged(&rows, Some(&stored), &r2);
            assert_eq!(plan.outcome.conflicted, ["postgres"], "apply {apply}");
            assert!(plan.outcome.updated.is_empty(), "apply {apply}");
            assert!(plan.outcome.kept_edited.is_empty(), "apply {apply}");
            assert!(plan.updates.is_empty(), "apply {apply}: {:?}", plan.updates);
            rows = written(&rows, &plan);
            assert_eq!(rows, before, "apply {apply}: the row is as it was");
            stored.revision = plan.revision;
        }

        // The person undoes the edit (spec == base): the next apply takes the file's changes.
        rows[0].spec = pg.clone();
        rows[0].edited = false;
        let plan = merged(&rows, Some(&stored), &r2);
        assert!(plan.outcome.conflicted.is_empty());
        assert_eq!(plan.outcome.updated, ["postgres"]);
        let [rewrite] = plan.updates.as_slice() else {
            panic!("one rewrite: {:?}", plan.updates)
        };
        assert_eq!(rewrite.spec, file);
        assert_eq!(rewrite.base, file);
    }
}
