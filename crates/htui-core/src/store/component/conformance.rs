//! The workspace components half of the store conformance suite (MOD-117 M2, plan D2-D7): the
//! cases every [`ComponentStore`] shows, written against the demo fixture and no concrete store,
//! as `store::component_kind::conformance`'s are. `MemStore` runs them in `htui-core`'s
//! `component_store` tests, `PgStore` and `Writer` in `htui-store`'s.
//!
//! The factory hands each case the demo fixture with the bundled catalogue applied:
//! `MemStore::demo()` is one; a freshly migrated, bootstrapped and demo-seeded database is
//! another. Workspace `platform` holds `htui` (position 0) and `agy` (position 1), `graphics`
//! holds `vulkan-tutorials`. Times are never compared for equality, except a row's two stamps
//! written by one insert.

use core::future::Future;
use std::collections::BTreeMap;

use crate::fixtures::ids;
use crate::model::component_kind::bundled;
use crate::model::{
    CatalogueSource, Component, ComponentCatalogueUpdate, ComponentId, ComponentKind,
    ComponentKindId, ComponentKindSpec, ComponentPort, ComponentType, EnvTemplate, KindContainer,
    KindPort, NewComponent, NewComponentKind, ProjectId, ProjectPatch, ProjectUse, UseChoice,
    WorkspaceComponents, WorkspaceId, compose_word,
};
use crate::store::{
    CasOutcome, ComponentKindStore, ComponentStore, StoreError, WriteStore,
    component_is_project_only, component_kind_in_use, component_kind_is_bundled,
    component_name_taken, component_port_taken, component_service_clash, project_not_in_workspace,
};

/// The workspace components cases (MOD-117 M2 plan D2-D7), in run order. A name never changes.
///
/// A list of its own, bound to [`ComponentStore`] (with [`ComponentKindStore`] and
/// [`WriteStore`] for the kinds and the hierarchy): only `MemStore`, `PgStore` and `Writer`
/// implement it. Cases write, so [`run_all_components`] builds a fresh store per case.
pub const COMPONENT_CASES: [&str; 13] = [
    "a_workspace_starts_with_no_components",
    "adding_copies_the_kind_spec_and_format",
    "a_kind_edit_or_update_leaves_the_copy",
    "adding_refuses_a_taken_name_a_clash_and_a_taken_port",
    "a_project_only_component_needs_a_member_project",
    "use_moves_workspace_own_unused_and_back",
    "set_component_use_moves_updated_at",
    "an_own_port_is_checked_and_a_project_only_component_takes_no_use",
    "removing_a_component_drops_its_uses",
    "deleting_a_kind_in_use_is_refused_naming_its_components",
    "unlinking_a_project_drops_its_uses_and_own_components",
    "deleting_the_workspace_or_a_project_drops_rows",
    "host_ports_list_every_workspace",
];

/// Runs one [`COMPONENT_CASES`] case by name against a seeded demo store. Every arm is boxed, as
/// `store::conformance::run_case`'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_component_case<S>(name: &str, store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    match name {
        "a_workspace_starts_with_no_components" => {
            Box::pin(a_workspace_starts_with_no_components(store)).await;
        }
        "adding_copies_the_kind_spec_and_format" => {
            Box::pin(adding_copies_the_kind_spec_and_format(store)).await;
        }
        "a_kind_edit_or_update_leaves_the_copy" => {
            Box::pin(a_kind_edit_or_update_leaves_the_copy(store)).await;
        }
        "adding_refuses_a_taken_name_a_clash_and_a_taken_port" => {
            Box::pin(adding_refuses_a_taken_name_a_clash_and_a_taken_port(store)).await;
        }
        "a_project_only_component_needs_a_member_project" => {
            Box::pin(a_project_only_component_needs_a_member_project(store)).await;
        }
        "use_moves_workspace_own_unused_and_back" => {
            Box::pin(use_moves_workspace_own_unused_and_back(store)).await;
        }
        "set_component_use_moves_updated_at" => {
            Box::pin(set_component_use_moves_updated_at(store)).await;
        }
        "an_own_port_is_checked_and_a_project_only_component_takes_no_use" => {
            Box::pin(an_own_port_is_checked_and_a_project_only_component_takes_no_use(store)).await;
        }
        "removing_a_component_drops_its_uses" => {
            Box::pin(removing_a_component_drops_its_uses(store)).await;
        }
        "deleting_a_kind_in_use_is_refused_naming_its_components" => {
            Box::pin(deleting_a_kind_in_use_is_refused_naming_its_components(
                store,
            ))
            .await;
        }
        "unlinking_a_project_drops_its_uses_and_own_components" => {
            Box::pin(unlinking_a_project_drops_its_uses_and_own_components(store)).await;
        }
        "deleting_the_workspace_or_a_project_drops_rows" => {
            Box::pin(deleting_the_workspace_or_a_project_drops_rows(store)).await;
        }
        "host_ports_list_every_workspace" => {
            Box::pin(host_ports_list_every_workspace(store)).await;
        }
        other => panic!(
            "unknown component case `{other}`; COMPONENT_CASES and run_component_case disagree"
        ),
    }
}

/// Runs every case in [`COMPONENT_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_components<S, F, Fut>(make: F)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in COMPONENT_CASES {
        run_component_case(name, &make().await).await;
    }
}

/// A use row without its stamp: `(component, project, use, instance)`.
type UseKey = (ComponentId, ProjectId, ProjectUse, Option<String>);

async fn kind<S: ComponentKindStore>(store: &S, slug: &str) -> ComponentKind {
    store
        .component_kinds()
        .await
        .expect("component_kinds")
        .into_iter()
        .find(|row| row.slug == slug)
        .unwrap_or_else(|| panic!("`{slug}` is listed"))
}

/// `name` in `workspace` (of `project`, when given) made from `kind` with `containers`, on the
/// kind's host ports plus `shift`, at its default version and services.
fn new_component(
    kind: &ComponentKind,
    workspace: WorkspaceId,
    project: Option<ProjectId>,
    name: &str,
    containers: &[&str],
    shift: u16,
) -> NewComponent {
    let ports = kind
        .spec
        .containers
        .iter()
        .filter(|container| containers.contains(&container.key.as_str()))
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
        workspace_id: workspace,
        project_id: project,
        name: name.to_owned(),
        kind_id: kind.id,
        version: kind.spec.default_version.clone(),
        containers: containers.iter().map(|key| (*key).to_owned()).collect(),
        services: kind
            .spec
            .services
            .as_ref()
            .map(|services| services.defaults.clone())
            .unwrap_or_default(),
        ports,
    }
}

/// Adds `slug`'s one-container `main` component `name` and returns it.
async fn add<S: ComponentStore + ComponentKindStore>(
    store: &S,
    case: &str,
    slug: &str,
    workspace: WorkspaceId,
    project: Option<ProjectId>,
    name: &str,
    shift: u16,
) -> Component {
    let kind = kind(store, slug).await;
    let containers: Vec<&str> = if kind.spec.containers.len() == 1 {
        vec![kind.spec.containers[0].key.as_str()]
    } else {
        kind.spec
            .containers
            .iter()
            .filter(|container| container.default_on)
            .map(|container| container.key.as_str())
            .collect()
    };
    store
        .add_component(new_component(
            &kind,
            workspace,
            project,
            name,
            &containers,
            shift,
        ))
        .await
        .unwrap_or_else(|error| panic!("{case}: add `{name}`: {error:?}"))
}

async fn rows<S: ComponentStore>(store: &S, workspace: WorkspaceId) -> WorkspaceComponents {
    store
        .workspace_components(workspace)
        .await
        .expect("workspace_components")
}

fn names(rows: &WorkspaceComponents) -> Vec<&str> {
    rows.components
        .iter()
        .map(|row| row.name.as_str())
        .collect()
}

fn uses(rows: &WorkspaceComponents) -> Vec<UseKey> {
    rows.uses
        .iter()
        .map(|row| {
            (
                row.component_id,
                row.project_id,
                row.use_.clone(),
                row.instance.clone(),
            )
        })
        .collect()
}

/// `component`'s ports on hosts moved by `shift`: an own instance's.
fn own_ports(component: &Component, shift: u16) -> Vec<ComponentPort> {
    component
        .ports
        .iter()
        .map(|port| ComponentPort {
            host: port.host + shift,
            ..port.clone()
        })
        .collect()
}

async fn set_use<S: ComponentStore>(
    store: &S,
    case: &str,
    component: &Component,
    project: ProjectId,
    use_: ProjectUse,
) -> WorkspaceComponents {
    store
        .set_component_use(component.id, project, use_)
        .await
        .unwrap_or_else(|error| panic!("{case}: use of `{}`: {error:?}", component.name))
}

async fn project_slug<S: WriteStore>(store: &S, id: ProjectId) -> String {
    store
        .project(id)
        .await
        .expect("project")
        .expect("a demo project")
        .slug
}

fn refused<T>(text: String) -> Result<T, StoreError> {
    Err(StoreError::Constraint(text))
}

fn not_found<T>(entity: &'static str, id: impl ToString) -> Result<T, StoreError> {
    Err(StoreError::NotFound {
        entity,
        id: id.to_string(),
    })
}

fn owner(name: &str, workspace: &str) -> String {
    format!("`{name}` of {workspace}")
}

fn own_owner(name: &str, project: &str, workspace: &str) -> String {
    format!("`{name}` (own instance of {project}) of {workspace}")
}

/// A person's kind no catalogue has: one container, one port.
fn kafka_spec() -> ComponentKindSpec {
    ComponentKindSpec {
        component_type: ComponentType::Queue,
        name: "Kafka".to_owned(),
        description: "A broker of our own.".to_owned(),
        versions: vec!["4.0".to_owned()],
        default_version: "4.0".to_owned(),
        tag_pattern: None,
        max_versions: 10,
        password: None,
        services: None,
        containers: vec![KindContainer {
            key: "main".to_owned(),
            label: "Kafka".to_owned(),
            image: "apache/kafka".to_owned(),
            ports: vec![KindPort {
                name: "broker".to_owned(),
                container: 9092,
                host: 9092,
            }],
            volume: None,
            docker_socket: false,
            default_on: true,
            command: Vec::new(),
            serves: Vec::new(),
            env: BTreeMap::new(),
            project_env: vec![EnvTemplate {
                name: "KAFKA_BOOTSTRAP".to_owned(),
                value: "{host}:{port}".to_owned(),
            }],
            healthcheck: None,
        }],
    }
}

async fn a_workspace_starts_with_no_components<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "a_workspace_starts_with_no_components";
    let platform = rows(store, ids::WORKSPACE_PLATFORM).await;
    assert_eq!(platform.workspace_id, ids::WORKSPACE_PLATFORM, "{case}");
    assert_eq!(platform.workspace_slug, "platform", "{case}");
    let members: Vec<ProjectId> = platform.projects.iter().map(|row| row.id).collect();
    assert_eq!(
        members,
        [ids::PROJECT_HTUI, ids::PROJECT_AGY],
        "{case}: members in position order, no scope row"
    );
    for member in &platform.projects {
        let project = store
            .project(member.id)
            .await
            .expect("project")
            .expect("a demo project");
        assert_eq!(member.slug, project.slug, "{case}");
        assert_eq!(member.name, project.name, "{case}");
        assert_eq!(member.bound, project.secret_provider.is_some(), "{case}");
    }
    assert!(platform.components.is_empty(), "{case}");
    assert!(platform.uses.is_empty(), "{case}");
    let graphics = rows(store, ids::WORKSPACE_GRAPHICS).await;
    assert_eq!(graphics.workspace_slug, "graphics", "{case}");
    let members: Vec<ProjectId> = graphics.projects.iter().map(|row| row.id).collect();
    assert_eq!(members, [ids::PROJECT_VULKAN], "{case}");
    let unknown = WorkspaceId::new();
    assert_eq!(
        store.workspace_components(unknown).await,
        not_found("workspace", unknown),
        "{case}"
    );
    assert_eq!(store.component_host_ports().await, Ok(Vec::new()), "{case}");
}

async fn adding_copies_the_kind_spec_and_format<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "adding_copies_the_kind_spec_and_format";
    let postgres = kind(store, "postgres").await;
    let new = new_component(&postgres, ids::WORKSPACE_PLATFORM, None, "db", &["main"], 0);
    let db = store
        .add_component(new.clone())
        .await
        .expect("add_component");
    assert_eq!(db.created_at, db.updated_at, "{case}: one insert");
    assert_eq!(
        db,
        new.preview(&postgres, db.created_at),
        "{case}: the kind's spec and format, copied"
    );
    let floci = kind(store, "floci").await;
    let new = new_component(
        &floci,
        ids::WORKSPACE_PLATFORM,
        None,
        "cloud",
        &["aws", "ui"],
        0,
    );
    let cloud = store
        .add_component(new.clone())
        .await
        .expect("add_component");
    assert_eq!(cloud, new.preview(&floci, cloud.created_at), "{case}");
    assert_eq!(cloud.containers, ["aws", "ui"], "{case}");
    let platform = rows(store, ids::WORKSPACE_PLATFORM).await;
    assert_eq!(
        platform.components,
        [cloud, db],
        "{case}: listed in name order"
    );
    assert!(platform.uses.is_empty(), "{case}");
    assert!(
        rows(store, ids::WORKSPACE_GRAPHICS)
            .await
            .components
            .is_empty(),
        "{case}: another workspace's"
    );
}

async fn a_kind_edit_or_update_leaves_the_copy<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "a_kind_edit_or_update_leaves_the_copy";
    let db = add(
        store,
        case,
        "postgres",
        ids::WORKSPACE_PLATFORM,
        None,
        "db",
        0,
    )
    .await;
    let postgres = kind(store, "postgres").await;
    let mut ours = postgres.spec.clone();
    ours.description = "Ours.".to_owned();
    ours.versions.push("15".to_owned());
    let outcome = store
        .edit_component_kind(postgres.id, postgres.updated_at, ours)
        .await
        .expect("edit_component_kind");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{case}");
    let mut file = bundled().clone();
    file.revision += 1;
    for (slug, spec) in &mut file.kinds {
        if slug == "postgres" {
            spec.name = "PostgreSQL server".to_owned();
        }
    }
    store
        .apply_component_catalogue(ComponentCatalogueUpdate {
            file,
            source: CatalogueSource::Published,
            tags: BTreeMap::new(),
        })
        .await
        .expect("apply_component_catalogue");
    let now = kind(store, "postgres").await;
    assert_eq!(now.spec.name, "PostgreSQL server", "{case}: the kind moved");
    assert_eq!(now.spec.description, "Ours.", "{case}: the kind moved");
    assert_eq!(
        rows(store, ids::WORKSPACE_PLATFORM).await.components,
        std::slice::from_ref(&db),
        "{case}: the component did not"
    );
    assert_eq!(db.spec, postgres.spec, "{case}");
}

async fn adding_refuses_a_taken_name_a_clash_and_a_taken_port<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "adding_refuses_a_taken_name_a_clash_and_a_taken_port";
    let platform = ids::WORKSPACE_PLATFORM;
    let redis = kind(store, "redis").await;
    let postgres = kind(store, "postgres").await;
    add(store, case, "postgres", platform, None, "db", 0).await;
    let floci = kind(store, "floci").await;
    store
        .add_component(new_component(
            &floci,
            platform,
            None,
            "cloud",
            &["aws", "ui"],
            0,
        ))
        .await
        .expect("add_component");
    add(
        store,
        case,
        "redis",
        ids::WORKSPACE_GRAPHICS,
        None,
        "cache",
        0,
    )
    .await;
    let before = rows(store, platform).await;
    assert_eq!(
        store
            .add_component(new_component(&redis, platform, None, "db", &["main"], 0))
            .await,
        refused(component_name_taken("db")),
        "{case}: a taken name"
    );
    assert_eq!(
        store
            .add_component(new_component(
                &redis,
                platform,
                None,
                "cloud-ui",
                &["main"],
                100
            ))
            .await,
        refused(component_service_clash("cloud-ui")),
        "{case}: `cloud-ui` is floci's console service"
    );
    assert_eq!(
        store
            .add_component(new_component(&redis, platform, None, "cache", &["main"], 0))
            .await,
        refused(component_port_taken(6379, &owner("cache", "graphics"))),
        "{case}: a port taken in the other workspace"
    );
    assert_eq!(
        store
            .add_component(new_component(&postgres, platform, None, "pg", &["main"], 0))
            .await,
        refused(component_port_taken(5432, &owner("db", "platform"))),
        "{case}: a port taken in this one"
    );
    let bad = new_component(&redis, platform, None, "Cache", &["main"], 1);
    let refusal = bad.refusal(&redis.spec).expect("an upper-case name");
    assert_eq!(store.add_component(bad).await, refused(refusal), "{case}");
    let unknown = WorkspaceId::new();
    assert_eq!(
        store
            .add_component(new_component(&redis, unknown, None, "cache", &["main"], 1))
            .await,
        not_found("workspace", unknown),
        "{case}"
    );
    let mut stray = new_component(&redis, platform, None, "cache", &["main"], 1);
    stray.kind_id = ComponentKindId::new();
    assert_eq!(
        store.add_component(stray.clone()).await,
        not_found("component_kind", stray.kind_id),
        "{case}"
    );
    assert_eq!(
        rows(store, platform).await,
        before,
        "{case}: a refusal writes nothing"
    );
    assert_eq!(
        names(&rows(store, ids::WORKSPACE_GRAPHICS).await),
        ["cache"],
        "{case}"
    );
}

async fn a_project_only_component_needs_a_member_project<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "a_project_only_component_needs_a_member_project";
    let platform = ids::WORKSPACE_PLATFORM;
    let redis = kind(store, "redis").await;
    let vulkan = project_slug(store, ids::PROJECT_VULKAN).await;
    assert_eq!(
        store
            .add_component(new_component(
                &redis,
                platform,
                Some(ids::PROJECT_VULKAN),
                "cache",
                &["main"],
                0
            ))
            .await,
        refused(project_not_in_workspace(&vulkan, "platform")),
        "{case}: a project of another workspace"
    );
    let unknown = ProjectId::new();
    assert_eq!(
        store
            .add_component(new_component(
                &redis,
                platform,
                Some(unknown),
                "cache",
                &["main"],
                0
            ))
            .await,
        not_found("project", unknown),
        "{case}"
    );
    assert!(rows(store, platform).await.components.is_empty(), "{case}");
    let cache = add(
        store,
        case,
        "redis",
        platform,
        Some(ids::PROJECT_AGY),
        "cache",
        0,
    )
    .await;
    assert_eq!(cache.project_id, Some(ids::PROJECT_AGY), "{case}");
    let platform_rows = rows(store, platform).await;
    assert_eq!(
        platform_rows.components,
        std::slice::from_ref(&cache),
        "{case}"
    );
    assert!(platform_rows.uses.is_empty(), "{case}");
    assert_eq!(
        platform_rows.use_of(cache.id, ids::PROJECT_AGY),
        ProjectUse::Workspace,
        "{case}: its project's"
    );
    assert_eq!(
        platform_rows.use_of(cache.id, ids::PROJECT_HTUI),
        ProjectUse::Unused,
        "{case}: no other project's"
    );
    let used_by: Vec<(ProjectId, UseChoice)> = platform_rows
        .used_by(cache.id)
        .into_iter()
        .map(|(project, choice)| (project.id, choice))
        .collect();
    assert_eq!(
        used_by,
        [(ids::PROJECT_AGY, UseChoice::Workspace)],
        "{case}"
    );
}

async fn use_moves_workspace_own_unused_and_back<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "use_moves_workspace_own_unused_and_back";
    let agy = ids::PROJECT_AGY;
    let db = add(
        store,
        case,
        "postgres",
        ids::WORKSPACE_PLATFORM,
        None,
        "db",
        0,
    )
    .await;
    let after = set_use(store, case, &db, agy, ProjectUse::Own(own_ports(&db, 1))).await;
    assert_eq!(
        uses(&after),
        [(
            db.id,
            agy,
            ProjectUse::Own(own_ports(&db, 1)),
            Some("agy".to_owned())
        )],
        "{case}: own, under the project's word"
    );
    assert_eq!(
        after.use_of(db.id, agy),
        ProjectUse::Own(own_ports(&db, 1)),
        "{case}"
    );
    assert_eq!(after.service_names(), ["db", "db-agy"], "{case}");
    assert_eq!(
        after,
        rows(store, ids::WORKSPACE_PLATFORM).await,
        "{case}: the reply is the fresh rows"
    );
    let project = store
        .project(agy)
        .await
        .expect("project")
        .expect("a demo project");
    let renamed = store
        .update_project(
            agy,
            project.updated_at,
            ProjectPatch {
                slug: Some("agy-renamed".to_owned()),
                ..ProjectPatch::default()
            },
        )
        .await
        .expect("update_project");
    assert!(matches!(renamed, CasOutcome::Applied(_)), "{case}");
    let after = set_use(store, case, &db, agy, ProjectUse::Own(own_ports(&db, 2))).await;
    assert_eq!(
        uses(&after),
        [(
            db.id,
            agy,
            ProjectUse::Own(own_ports(&db, 2)),
            Some("agy".to_owned())
        )],
        "{case}: a second own keeps the word, through a rename"
    );
    let after = set_use(store, case, &db, agy, ProjectUse::Unused).await;
    assert_eq!(
        uses(&after),
        [(db.id, agy, ProjectUse::Unused, None)],
        "{case}"
    );
    assert_eq!(after.use_of(db.id, agy), ProjectUse::Unused, "{case}");
    assert_eq!(after.service_names(), ["db"], "{case}");
    let after = set_use(store, case, &db, agy, ProjectUse::Workspace).await;
    assert!(after.uses.is_empty(), "{case}: the workspace's is no row");
    assert_eq!(after.use_of(db.id, agy), ProjectUse::Workspace, "{case}");
    let after = set_use(store, case, &db, agy, ProjectUse::Own(own_ports(&db, 1))).await;
    assert_eq!(
        uses(&after),
        [(
            db.id,
            agy,
            ProjectUse::Own(own_ports(&db, 1)),
            Some(compose_word("agy-renamed"))
        )],
        "{case}: a new own instance takes the slug of now"
    );
}

async fn set_component_use_moves_updated_at<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "set_component_use_moves_updated_at";
    let agy = ids::PROJECT_AGY;
    let db = add(
        store,
        case,
        "postgres",
        ids::WORKSPACE_PLATFORM,
        None,
        "db",
        0,
    )
    .await;
    let first = set_use(store, case, &db, agy, ProjectUse::Own(own_ports(&db, 1)))
        .await
        .uses[0]
        .updated_at;
    assert!(first >= db.created_at, "{case}: stamped on insert");
    let second = set_use(store, case, &db, agy, ProjectUse::Own(own_ports(&db, 2)))
        .await
        .uses[0]
        .updated_at;
    assert!(
        second > first,
        "{case}: Own -> Own moved updated_at ({first} -> {second})"
    );
    let third = set_use(store, case, &db, agy, ProjectUse::Unused)
        .await
        .uses[0]
        .updated_at;
    assert!(
        third > second,
        "{case}: Own -> Unused moved updated_at ({second} -> {third})"
    );
    let fourth = set_use(store, case, &db, agy, ProjectUse::Unused)
        .await
        .uses[0]
        .updated_at;
    assert!(
        fourth > third,
        "{case}: Unused -> Unused moved updated_at ({third} -> {fourth})"
    );
    let fifth = set_use(store, case, &db, agy, ProjectUse::Own(own_ports(&db, 3)))
        .await
        .uses[0]
        .updated_at;
    assert!(
        fifth > fourth,
        "{case}: Unused -> Own moved updated_at ({fourth} -> {fifth})"
    );
}

async fn an_own_port_is_checked_and_a_project_only_component_takes_no_use<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "an_own_port_is_checked_and_a_project_only_component_takes_no_use";
    let platform = ids::WORKSPACE_PLATFORM;
    let (htui, agy) = (ids::PROJECT_HTUI, ids::PROJECT_AGY);
    let db = add(store, case, "postgres", platform, None, "db", 0).await;
    let only = add(store, case, "redis", platform, Some(agy), "only", 0).await;
    add(
        store,
        case,
        "redis",
        ids::WORKSPACE_GRAPHICS,
        None,
        "cache",
        1,
    )
    .await;
    let own = |ports: Vec<ComponentPort>| ProjectUse::Own(ports);
    assert_eq!(
        store
            .set_component_use(db.id, agy, own(own_ports(&db, 0)))
            .await,
        refused(component_port_taken(5432, &owner("db", "platform"))),
        "{case}: the workspace instance's own port"
    );
    let wrong = vec![ComponentPort {
        container: "main".to_owned(),
        port: "admin".to_owned(),
        host: 5440,
    }];
    let refusal = db
        .own_ports_refusal(&wrong)
        .expect("not the component's set");
    assert_eq!(
        store.set_component_use(db.id, agy, own(wrong)).await,
        refused(refusal),
        "{case}"
    );
    let cache_port = vec![ComponentPort {
        host: 6380,
        ..db.ports[0].clone()
    }];
    assert_eq!(
        store.set_component_use(db.id, htui, own(cache_port)).await,
        refused(component_port_taken(6380, &owner("cache", "graphics"))),
        "{case}: a port of another workspace"
    );
    set_use(store, case, &db, agy, own(own_ports(&db, 1))).await;
    assert_eq!(
        store
            .set_component_use(db.id, htui, own(own_ports(&db, 1)))
            .await,
        refused(component_port_taken(
            5433,
            &own_owner("db", "agy", "platform")
        )),
        "{case}: another project's own instance"
    );
    set_use(store, case, &db, agy, own(own_ports(&db, 1))).await;
    for project in [htui, agy] {
        assert_eq!(
            store
                .set_component_use(only.id, project, ProjectUse::Unused)
                .await,
            refused(component_is_project_only("only")),
            "{case}"
        );
    }
    let vulkan = project_slug(store, ids::PROJECT_VULKAN).await;
    assert_eq!(
        store
            .set_component_use(db.id, ids::PROJECT_VULKAN, ProjectUse::Unused)
            .await,
        refused(project_not_in_workspace(&vulkan, "platform")),
        "{case}"
    );
    let unknown = ComponentId::new();
    assert_eq!(
        store
            .set_component_use(unknown, htui, ProjectUse::Unused)
            .await,
        not_found("component", unknown),
        "{case}"
    );
    let stranger = ProjectId::new();
    assert_eq!(
        store
            .set_component_use(db.id, stranger, ProjectUse::Unused)
            .await,
        not_found("project", stranger),
        "{case}"
    );
    assert_eq!(
        uses(&rows(store, platform).await),
        [(
            db.id,
            agy,
            ProjectUse::Own(own_ports(&db, 1)),
            Some("agy".to_owned())
        )],
        "{case}: refusals wrote nothing"
    );
}

async fn removing_a_component_drops_its_uses<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "removing_a_component_drops_its_uses";
    let platform = ids::WORKSPACE_PLATFORM;
    let db = add(store, case, "postgres", platform, None, "db", 0).await;
    let cache = add(store, case, "redis", platform, None, "cache", 0).await;
    set_use(
        store,
        case,
        &db,
        ids::PROJECT_AGY,
        ProjectUse::Own(own_ports(&db, 1)),
    )
    .await;
    set_use(store, case, &db, ids::PROJECT_HTUI, ProjectUse::Unused).await;
    set_use(store, case, &cache, ids::PROJECT_HTUI, ProjectUse::Unused).await;
    let after = store
        .remove_component(db.id)
        .await
        .expect("remove_component");
    assert_eq!(after.components, std::slice::from_ref(&cache), "{case}");
    assert_eq!(
        uses(&after),
        [(cache.id, ids::PROJECT_HTUI, ProjectUse::Unused, None)],
        "{case}: its uses went with it"
    );
    assert_eq!(after, rows(store, platform).await, "{case}");
    assert_eq!(
        store.component_host_ports().await,
        Ok(vec![(6379, owner("cache", "platform"))]),
        "{case}"
    );
    assert_eq!(
        store.remove_component(db.id).await,
        not_found("component", db.id),
        "{case}"
    );
}

async fn deleting_a_kind_in_use_is_refused_naming_its_components<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "deleting_a_kind_in_use_is_refused_naming_its_components";
    let kafka = store
        .add_component_kind(NewComponentKind {
            id: ComponentKindId::new(),
            slug: "kafka".to_owned(),
            spec: kafka_spec(),
        })
        .await
        .expect("add_component_kind");
    let queue = add(
        store,
        case,
        "kafka",
        ids::WORKSPACE_PLATFORM,
        None,
        "queue",
        0,
    )
    .await;
    let bus = add(
        store,
        case,
        "kafka",
        ids::WORKSPACE_GRAPHICS,
        None,
        "bus",
        1,
    )
    .await;
    add(
        store,
        case,
        "postgres",
        ids::WORKSPACE_PLATFORM,
        None,
        "db",
        0,
    )
    .await;
    let unknown = ComponentKindId::new();
    assert_eq!(
        store.delete_component_kind(unknown).await,
        not_found("component_kind", unknown),
        "{case}"
    );
    let postgres = kind(store, "postgres").await;
    assert_eq!(
        store.delete_component_kind(postgres.id).await,
        refused(component_kind_is_bundled("postgres")),
        "{case}: bundled comes before in use"
    );
    assert_eq!(
        store.delete_component_kind(kafka.id).await,
        refused(component_kind_in_use(
            "kafka",
            &[
                ("bus".to_owned(), "graphics".to_owned()),
                ("queue".to_owned(), "platform".to_owned()),
            ]
        )),
        "{case}: by workspace slug, then name"
    );
    assert_eq!(kind(store, "kafka").await, kafka, "{case}: still there");
    store
        .remove_component(queue.id)
        .await
        .expect("remove_component");
    assert_eq!(
        store.delete_component_kind(kafka.id).await,
        refused(component_kind_in_use(
            "kafka",
            &[("bus".to_owned(), "graphics".to_owned())]
        )),
        "{case}"
    );
    store
        .remove_component(bus.id)
        .await
        .expect("remove_component");
    store
        .delete_component_kind(kafka.id)
        .await
        .expect("no component holds it now");
}

async fn unlinking_a_project_drops_its_uses_and_own_components<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "unlinking_a_project_drops_its_uses_and_own_components";
    let platform = ids::WORKSPACE_PLATFORM;
    let (htui, agy) = (ids::PROJECT_HTUI, ids::PROJECT_AGY);
    let db = add(store, case, "postgres", platform, None, "db", 0).await;
    add(store, case, "redis", platform, Some(agy), "only", 0).await;
    set_use(store, case, &db, agy, ProjectUse::Own(own_ports(&db, 1))).await;
    set_use(store, case, &db, htui, ProjectUse::Unused).await;
    store
        .remove_workspace_project(platform, agy)
        .await
        .expect("remove_workspace_project");
    let after = rows(store, platform).await;
    let members: Vec<ProjectId> = after.projects.iter().map(|row| row.id).collect();
    assert_eq!(members, [htui], "{case}");
    assert_eq!(after.components, [db], "{case}: its own component went");
    assert_eq!(
        uses(&after),
        [(after.components[0].id, htui, ProjectUse::Unused, None)],
        "{case}: its use went, another's stayed"
    );
    assert_eq!(
        store.component_host_ports().await,
        Ok(vec![(5432, owner("db", "platform"))]),
        "{case}"
    );
}

async fn deleting_the_workspace_or_a_project_drops_rows<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "deleting_the_workspace_or_a_project_drops_rows";
    let platform = ids::WORKSPACE_PLATFORM;
    let graphics = ids::WORKSPACE_GRAPHICS;
    let (htui, agy) = (ids::PROJECT_HTUI, ids::PROJECT_AGY);
    let db = add(store, case, "postgres", platform, None, "db", 0).await;
    add(store, case, "redis", platform, Some(htui), "mine", 0).await;
    set_use(store, case, &db, agy, ProjectUse::Own(own_ports(&db, 1))).await;
    set_use(store, case, &db, htui, ProjectUse::Unused).await;
    let cache = add(store, case, "redis", graphics, None, "cache", 1).await;
    let gfx = add(
        store,
        case,
        "postgres",
        graphics,
        Some(ids::PROJECT_VULKAN),
        "gfx",
        10,
    )
    .await;
    store.delete_project(htui).await.expect("delete_project");
    let after = rows(store, platform).await;
    assert_eq!(
        after.components,
        std::slice::from_ref(&db),
        "{case}: its own component went"
    );
    assert_eq!(
        uses(&after),
        [(
            db.id,
            agy,
            ProjectUse::Own(own_ports(&db, 1)),
            Some("agy".to_owned())
        )],
        "{case}: its use went"
    );
    store
        .delete_workspace(platform)
        .await
        .expect("delete_workspace");
    assert_eq!(
        store.workspace_components(platform).await,
        not_found("workspace", platform),
        "{case}"
    );
    assert_eq!(
        rows(store, graphics).await.components,
        [cache, gfx.clone()],
        "{case}: another workspace's stay"
    );
    assert_eq!(
        store.component_host_ports().await,
        Ok(vec![
            (5442, owner("gfx", "graphics")),
            (6380, owner("cache", "graphics")),
        ]),
        "{case}: the workspace's ports went with it"
    );
    store
        .delete_project(ids::PROJECT_VULKAN)
        .await
        .expect("delete_project");
    assert_eq!(names(&rows(store, graphics).await), ["cache"], "{case}");
}

async fn host_ports_list_every_workspace<S>(store: &S)
where
    S: ComponentStore + ComponentKindStore + WriteStore,
{
    let case = "host_ports_list_every_workspace";
    let platform = ids::WORKSPACE_PLATFORM;
    let db = add(store, case, "postgres", platform, None, "db", 0).await;
    set_use(
        store,
        case,
        &db,
        ids::PROJECT_AGY,
        ProjectUse::Own(own_ports(&db, 1)),
    )
    .await;
    add(
        store,
        case,
        "redis",
        ids::WORKSPACE_GRAPHICS,
        None,
        "cache",
        0,
    )
    .await;
    add(store, case, "floci", platform, None, "cloud", 0).await;
    assert_eq!(
        store.component_host_ports().await,
        Ok(vec![
            (4500, owner("cloud", "platform")),
            (4566, owner("cloud", "platform")),
            (5432, owner("db", "platform")),
            (5433, own_owner("db", "agy", "platform")),
            (6379, owner("cache", "graphics")),
        ]),
        "{case}: by port, then owner"
    );
}
