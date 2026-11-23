//! Goldens of the generated files (MOD-117 M2, plan D8, D9, D11): a workspace's compose file and
//! its projects' env files over one fixture of bundled kinds, every id fixed so the bytes are.
#![cfg(feature = "test-support")]

use chrono::{DateTime, Utc};
use htui_core::compose::{compose_file, default_ports, env_file_names, env_file_text, project_env};
use htui_core::model::component_kind::bundled;
use htui_core::model::ids::{ComponentId, ComponentKindId, ProjectId, WorkspaceId};
use htui_core::model::{
    COMPONENT_SPEC_FORMAT, Component, ComponentPort, ComponentProject, ComponentUseRow, ProjectUse,
    WorkspaceComponents,
};
use htui_core::store::component::component_service_clash;
use uuid::Uuid;

const WORKSPACE: u128 = 0x0190_0000_0000_7000_8000_0000_3f9a_2c41;
const HTUI: u128 = 0x0190_0000_0000_7000_8000_0000_0000_0101;
const AGY: u128 = 0x0190_0000_0000_7000_8000_0000_0000_0102;
const WEB: u128 = 0x0190_0000_0000_7000_8000_0000_0000_0103;

fn t0() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).expect("a valid instant")
}

fn project(id: u128, slug: &str, bound: bool) -> ComponentProject {
    ComponentProject {
        id: ProjectId::from_uuid(Uuid::from_u128(id)),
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

/// `name` made from the bundled `slug` at `version` running `containers` (with the kind's default
/// services), on the kind's host ports moved by `by`; its id ends in `n`.
fn component(
    n: u128,
    slug: &str,
    name: &str,
    version: &str,
    containers: &[&str],
    by: u16,
) -> Component {
    let spec = bundled()
        .kinds
        .iter()
        .find(|(each, _)| each == slug)
        .map(|(_, spec)| spec.clone())
        .unwrap_or_else(|| panic!("`{slug}` is bundled"));
    let containers: Vec<String> = containers.iter().map(|key| (*key).to_owned()).collect();
    Component {
        id: ComponentId::from_uuid(Uuid::from_u128(
            0x0190_0000_0000_7000_8000_0000_0000_0200 + n,
        )),
        workspace_id: WorkspaceId::from_uuid(Uuid::from_u128(WORKSPACE)),
        project_id: None,
        name: name.to_owned(),
        kind_id: ComponentKindId::from_uuid(Uuid::from_u128(
            0x0190_0000_0000_7000_8000_0000_0000_0300 + n,
        )),
        kind_slug: slug.to_owned(),
        ports: moved(&default_ports(&spec, &containers), by),
        services: spec
            .services
            .as_ref()
            .map(|services| services.defaults.clone())
            .unwrap_or_default(),
        version: version.to_owned(),
        spec,
        spec_format: COMPONENT_SPEC_FORMAT,
        containers,
        created_at: t0(),
        updated_at: t0(),
    }
}

fn own(
    component: &Component,
    project: &ComponentProject,
    word: &str,
    ports: Vec<ComponentPort>,
) -> ComponentUseRow {
    ComponentUseRow {
        component_id: component.id,
        project_id: project.id,
        use_: ProjectUse::Own(ports),
        instance: Some(word.to_owned()),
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
        workspace_id: WorkspaceId::from_uuid(Uuid::from_u128(WORKSPACE)),
        workspace_slug: "platform".to_owned(),
        projects,
        components,
        uses,
    }
}

/// Workspace `platform`, projects `htui` and `agy` (unbound) and `web` (bound): `db` postgres 18
/// (agy's own on 5433, web's unused); `cache` redis 8; `aws` localstack with `s3,sqs`; `cloud`
/// floci `latest` with AWS, Azure and the console one port up (htui's own a thousand above it);
/// `store` minio; `search` meilisearch, `web`'s alone.
fn fixture() -> WorkspaceComponents {
    let htui = project(HTUI, "htui", false);
    let agy = project(AGY, "agy", false);
    let web = project(WEB, "web", true);
    let db = component(1, "postgres", "db", "18", &["main"], 0);
    let cache = component(2, "redis", "cache", "8", &["main"], 0);
    let aws = component(3, "localstack", "aws", "latest", &["main"], 0);
    let cloud = component(4, "floci", "cloud", "latest", &["aws", "az", "ui"], 1);
    let store = component(5, "minio", "store", "latest", &["main"], 0);
    let mut search = component(6, "meilisearch", "search", "v1.15", &["main"], 0);
    search.project_id = Some(web.id);
    let uses = vec![
        own(&db, &agy, "agy", moved(&db.ports, 1)),
        ComponentUseRow {
            component_id: db.id,
            project_id: web.id,
            use_: ProjectUse::Unused,
            instance: None,
            updated_at: t0(),
        },
        own(&cloud, &htui, "htui", moved(&cloud.ports, 1000)),
    ];
    set(
        vec![htui, agy, web],
        vec![db, cache, aws, cloud, store, search],
        uses,
    )
}

fn file(set: &WorkspaceComponents) -> String {
    compose_file(set)
        .expect("no clash")
        .expect("components, so a file")
}

fn env_of(slug: &str) -> String {
    let rows = fixture();
    let project = rows
        .projects
        .iter()
        .find(|project| project.slug == slug)
        .expect("a fixture project");
    env_file_text(&rows.workspace_slug, &project_env(&rows, project.id))
}

#[test]
fn compose_of_the_fixture() {
    let text = file(&fixture());
    assert!(text.contains("\nname: \"htui-3f9a2c41\"\n"), "{text}");
    insta::assert_snapshot!(text);
}

#[test]
fn env_of_htui() {
    let rows = fixture();
    let env = project_env(&rows, rows.projects[0].id);
    assert_eq!(
        env.clashes.len(),
        1,
        "cloud's AWS_ENDPOINT_URL gives way to aws's: {env:?}"
    );
    assert_eq!(env.clashes[0].kept, "aws");
    assert_eq!(env.clashes[0].dropped, "cloud");
    insta::assert_snapshot!(env_of("htui"));
}

#[test]
fn env_of_agy() {
    insta::assert_snapshot!(env_of("agy"));
}

#[test]
fn env_of_web() {
    insta::assert_snapshot!(env_of("web"));
}

#[test]
fn compose_of_floci_alone() {
    let cloud = component(
        4,
        "floci",
        "cloud",
        "nightly",
        &["aws", "az", "gcp", "oci", "ui"],
        0,
    );
    insta::assert_snapshot!(file(&set(Vec::new(), vec![cloud], Vec::new())));
}

#[test]
fn the_same_rows_give_the_same_bytes() {
    let rows = fixture();
    let mut shuffled = rows.clone();
    shuffled.components.reverse();
    shuffled.components.swap(1, 3);
    shuffled.uses.reverse();
    shuffled.projects.reverse();
    assert_eq!(compose_file(&shuffled), compose_file(&rows));
    for project in &rows.projects {
        assert_eq!(
            project_env(&shuffled, project.id),
            project_env(&rows, project.id),
            "{}",
            project.slug
        );
    }
    assert_eq!(env_file_names(&shuffled), env_file_names(&rows));
}

#[test]
fn no_component_no_file() {
    let rows = set(vec![project(HTUI, "htui", false)], Vec::new(), Vec::new());
    assert_eq!(compose_file(&rows), Ok(None));
    assert!(project_env(&rows, rows.projects[0].id).vars.is_empty());
}

#[test]
fn a_service_clash_is_an_err_not_a_file() {
    let mut rows = fixture();
    rows.components
        .push(component(7, "redis", "db-agy", "8", &["main"], 100));
    rows.components.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(compose_file(&rows), Err(component_service_clash("db-agy")));
}

#[test]
fn colliding_project_words_get_distinct_env_files() {
    let rows = set(
        vec![
            project(HTUI, "htui", false),
            project(AGY, "Web App", false),
            project(WEB, "web-app", true),
        ],
        Vec::new(),
        Vec::new(),
    );
    let names = env_file_names(&rows);
    assert_eq!(names.len(), 3);
    assert_eq!(names[&rows.projects[0].id], "htui.env");
    assert_eq!(names[&rows.projects[1].id], "web-app-00000102.env");
    assert_eq!(names[&rows.projects[2].id], "web-app-00000103.env");
}

/// A slug that is itself another project's suffixed name (`agy-<last 8 hex of Agy's id>`) still
/// gets a file of its own: repeats are suffixed again until every name is unique.
#[test]
fn a_slug_shaped_like_a_suffixed_name_gets_its_own_env_file() {
    let rows = set(
        vec![
            project(HTUI, "agy", false),
            project(AGY, "Agy", false),
            project(WEB, "agy-00000102", true),
        ],
        Vec::new(),
        Vec::new(),
    );
    let names = env_file_names(&rows);
    assert_eq!(names.len(), 3);
    let distinct: std::collections::BTreeSet<&String> = names.values().collect();
    assert_eq!(distinct.len(), 3, "{names:?}");
    assert_eq!(names[&rows.projects[0].id], "agy-00000101.env");
    assert_eq!(names[&rows.projects[1].id], "agy-00000102-00000102.env");
    assert_eq!(names[&rows.projects[2].id], "agy-00000102-00000103.env");

    // Even if two distinct projects happen to share their last 8 hex digits, every project still
    // receives a distinct file name and the function terminates.
    let same_tail_a = 0x0190_0000_0000_7000_8000_0001_0000_0102;
    let same_tail_b = 0x0190_0000_0000_7000_8000_0002_0000_0102;
    let rows = set(
        vec![
            project(same_tail_a, "agy", false),
            project(same_tail_b, "Agy", false),
        ],
        Vec::new(),
        Vec::new(),
    );
    let names = env_file_names(&rows);
    let distinct: std::collections::BTreeSet<&String> = names.values().collect();
    assert_eq!(distinct.len(), 2, "{names:?}");
}

/// `DATABASE_URL` of `db` (postgres), plus a `WHERE` of `{workspace}/{project}`, for the only
/// project, `project` of workspace `workspace`.
fn database_url_of(project_slug: &str, workspace: &str) -> (String, String) {
    let htui = project(HTUI, project_slug, false);
    let mut db = component(1, "postgres", "db", "18", &["main"], 0);
    db.spec.containers[0]
        .project_env
        .push(htui_core::model::component_kind::EnvTemplate {
            name: "WHERE".to_owned(),
            value: "{workspace}/{project}".to_owned(),
        });
    let mut rows = set(vec![htui], vec![db], Vec::new());
    rows.workspace_slug = workspace.to_owned();
    let vars = project_env(&rows, rows.projects[0].id).vars;
    let value = |wanted: &str| {
        vars.iter()
            .find(|(name, _)| name == wanted)
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| panic!("{wanted} in {vars:?}"))
    };
    (value("DATABASE_URL"), value("WHERE"))
}

/// `{project}` and `{workspace}` render as the slug's compose word (plan D9, amended after review):
/// only `[a-z0-9-]` (at most 16 characters), so a slug with a space or URL syntax cannot break or
/// reshape a URL.
#[test]
fn project_and_workspace_render_as_their_compose_word() {
    assert_eq!(
        database_url_of("Vulkan Tutorials", "Platform Team"),
        (
            "postgres://postgres@127.0.0.1:5432/vulkan-tutorials".to_owned(),
            "platform-team/vulkan-tutorials".to_owned()
        )
    );
    assert_eq!(
        database_url_of("x?sslmode=disable", "a/b@c#d"),
        (
            "postgres://postgres@127.0.0.1:5432/x-sslmode-disabl".to_owned(),
            "a-b-c-d/x-sslmode-disabl".to_owned()
        )
    );
}
