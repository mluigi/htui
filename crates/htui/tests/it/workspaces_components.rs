//! The Workspaces tab's components sub-tab (MOD-117 M2 T5, D13), through a `Harness` over the
//! demo world.
//!
//! Components are added by request (`AddComponent`, then `SetComponentUse`), as the wizard sends
//! them. The demo's workspaces have no folder row, so Platform's folder is
//! `<home>/workspaces/platform` under the harness's throwaway home, which the tab shows from `~`.
//! A case that wants `.htui/` written makes that folder only after its components are added: with
//! the folder on this box an add probes its ports here, and a port this machine happens to use
//! would move them.
//!
//! MOD-117 M3 T6: the status, `space` and retire cases serve the component host's requests
//! through a host over a `FakeCompose` and advance with `drive`, polled until the host's task has
//! answered; the M2 cases stay on `settle`, where those requests are refused and absorbed.
#![cfg(feature = "testkit")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use htui::agent_worker::AgentRuntime;
use htui::app::Action;
use htui::component_host::{ComponentHost, MemoryVault};
use htui::store_worker::StoreRequest;
use htui::testkit::Harness;
use htui::ui::tabs::WorkspacesTab;
use htui_agent::target_channel::ExecOutput;
use htui_core::compose::{COMPOSE_FILE, HTUI_DIR, default_ports};
use htui_core::fixtures::ids;
use htui_core::model::{ComponentId, ComponentPort, NewComponent, ProjectUse, UseChoice};
use htui_core::store::{ComponentKindStore as _, ComponentStore as _, MemStore};
use htui_orch::fake::FakeCompose;
use uuid::Uuid;

/// The `db` component's id.
const DB: ComponentId =
    ComponentId::from_uuid(Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0d01));

/// The `cache` component's id.
const CACHE: ComponentId =
    ComponentId::from_uuid(Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0d02));

/// The demo on the Workspaces tab alone, 100 x 30, its paths shown under the harness's home;
/// the store and that home with it.
async fn open() -> (Harness, MemStore, PathBuf) {
    let store = MemStore::demo();
    let harness = Harness::over(store.clone());
    let home = harness.home().to_path_buf();
    let mut harness = harness
        .size(100, 30)
        .with_tab(Box::new(WorkspacesTab::new().with_home(Some(&home))));
    harness.settle().await;
    assert_eq!(harness.app().top_bar.workspace, "Graphics");
    (harness, store, home)
}

/// MOD-117 M3: [`open`] with the component host's requests served through a host over
/// `compose`, a memory vault and the harness's home; the fake is the case's, so it reads the
/// calls.
async fn open_with(compose: Arc<FakeCompose>) -> (Harness, MemStore, PathBuf) {
    let store = MemStore::demo();
    let harness = Harness::over(store.clone());
    let home = harness.home().to_path_buf();
    let host = Arc::new(ComponentHost::new(
        compose,
        Arc::new(MemoryVault::default()),
        None,
        Some(home.clone()),
    ));
    let runtime =
        AgentRuntime::new(htui_agent::registry::DriverFactory::new()).with_components(host);
    let mut harness = harness
        .size(100, 30)
        .with_agent_runtime(runtime)
        .with_tab(Box::new(WorkspacesTab::new().with_home(Some(&home))));
    harness.settle().await;
    assert_eq!(harness.app().top_bar.workspace, "Graphics");
    (harness, store, home)
}

/// `drive` until the frame satisfies `done`: the host answers from a task of its own, so a
/// drive can end before its reply is sent.
async fn drive_until(harness: &mut Harness, done: impl Fn(&str) -> bool) -> String {
    for _ in 0..200 {
        harness.drive().await;
        let frame = harness.render();
        if done(&frame) {
            return frame;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the frame never settled:\n{}", harness.render());
}

/// The detail's table row of `name`, if drawn (the detail pane starts after `││`).
fn table_row<'f>(frame: &'f str, name: &str) -> Option<&'f str> {
    let needle = format!("\u{2502}\u{2502}{name} ");
    frame.lines().find(|line| line.contains(&needle))
}

/// `docker compose ps` printing `rows` of `(service, state, health)`, one JSON line each.
fn ps(rows: &[(&str, &str, &str)]) -> Result<ExecOutput, htui_orch::components::ComposeError> {
    let stdout = rows
        .iter()
        .map(|(service, state, health)| {
            serde_json::json!({
                "Name": format!("htui-test-{service}-1"),
                "Service": service,
                "State": state,
                "Health": health,
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(ExecOutput {
        code: Some(0),
        stdout,
        ..ExecOutput::default()
    })
}

/// A port free on this box now: the start's re-check binds it, so a default one this machine
/// happens to use would refuse the start.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port()
}

/// Adds `name`, of the bundled `slug` at its default version on its default ports, to Platform
/// by request.
async fn add(harness: &mut Harness, store: &MemStore, id: ComponentId, slug: &str, name: &str) {
    add_on(harness, store, id, slug, name, None).await;
}

/// [`add`], its first host port `port` when given.
async fn add_on(
    harness: &mut Harness,
    store: &MemStore,
    id: ComponentId,
    slug: &str,
    name: &str,
    port: Option<u16>,
) {
    let kind = store
        .component_kinds()
        .await
        .expect("a memory read")
        .into_iter()
        .find(|kind| kind.slug == slug)
        .unwrap_or_else(|| panic!("`{slug}` is bundled"));
    let containers = vec!["main".to_owned()];
    let mut ports = default_ports(&kind.spec, &containers);
    if let (Some(port), Some(first)) = (port, ports.first_mut()) {
        *first = ComponentPort {
            host: port,
            ..first.clone()
        };
    }
    let new = NewComponent {
        id,
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_id: None,
        name: name.to_owned(),
        kind_id: kind.id,
        version: kind.spec.default_version.clone(),
        ports,
        containers,
        services: Vec::new(),
    };
    harness
        .app()
        .update(Action::Store(StoreRequest::AddComponent {
            new: Box::new(new),
        }));
    harness.settle().await;
    assert!(
        store
            .workspace_components(ids::WORKSPACE_PLATFORM)
            .await
            .expect("a memory read")
            .components
            .iter()
            .any(|row| row.id == id),
        "`{name}` was added"
    );
}

/// Platform with `db` (postgres) and `cache` (redis).
async fn with_two(harness: &mut Harness, store: &MemStore) {
    add(harness, store, DB, "postgres", "db").await;
    add(harness, store, CACHE, "redis", "cache").await;
}

/// The list's selected row (the cursor's `▌` in the list's first column).
fn selected(frame: &str) -> String {
    frame
        .lines()
        .find(|line| line.starts_with("\u{2502}\u{258c}"))
        .unwrap_or_else(|| panic!("no row is selected:\n{frame}"))
        .to_owned()
}

/// The frame's row that holds `needle`.
fn row_with<'f>(frame: &'f str, needle: &str) -> &'f str {
    frame
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no row holds `{needle}`:\n{frame}"))
}

/// `j` until the selected row holds `needle`, then what that asks for is served.
async fn select(harness: &mut Harness, needle: &str) {
    for _ in 0..12 {
        if selected(&harness.render()).contains(needle) {
            harness.settle().await;
            return;
        }
        harness.key("j");
    }
    panic!("no row holds `{needle}`:\n{}", harness.render());
}

/// The detail pane's words, one space between each.
fn detail_text(frame: &str) -> String {
    let words: Vec<&str> = frame
        .lines()
        .filter_map(|line| {
            line.split_once("\u{2502}\u{2502}")
                .map(|(_, detail)| detail)
        })
        .flat_map(|detail| detail.trim_end_matches('\u{2502}').split_whitespace())
        .collect();
    words.join(" ")
}

/// Platform's `.htui/` under `home`.
fn htui_dir(home: &Path) -> PathBuf {
    home.join("workspaces").join("platform").join(HTUI_DIR)
}

/// How agy uses `component`, as the store holds it.
async fn agy_use(store: &MemStore, component: ComponentId) -> UseChoice {
    store
        .workspace_components(ids::WORKSPACE_PLATFORM)
        .await
        .expect("a memory read")
        .use_of(component, ids::PROJECT_AGY)
        .choice()
}

#[tokio::test]
async fn components_workspace_100() {
    let (mut harness, store, _home) = open().await;
    with_two(&mut harness, &store).await;
    select(&mut harness, "Platform").await;
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    let detail = detail_text(&frame);
    assert!(
        row_with(&frame, "\u{2500} Platform \u{2500}").contains("overview  components"),
        "{frame}"
    );
    assert!(detail.contains("cache redis"), "{frame}");
    assert!(detail.contains("db postgres"), "{frame}");
    assert!(
        detail.contains("status") && detail.contains("used"),
        "{frame}"
    );
    assert!(
        detail.contains("~/workspaces/platform/.htui/docker-compose.yml"),
        "{frame}"
    );
    assert!(detail.contains("name: \"htui-"), "{frame}");
    insta::assert_snapshot!("components_workspace_100", frame);
}

#[tokio::test]
async fn components_project_100() {
    let (mut harness, store, _home) = open().await;
    with_two(&mut harness, &store).await;
    harness
        .app()
        .update(Action::Store(StoreRequest::SetComponentUse {
            component: CACHE,
            project: ids::PROJECT_AGY,
            to: UseChoice::Own,
        }));
    harness.settle().await;
    assert_eq!(agy_use(&store, CACHE).await, UseChoice::Own);
    select(&mut harness, "agy").await;
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    let detail = detail_text(&frame);
    assert!(detail.contains("cache redis own :6380"), "{frame}");
    assert!(detail.contains("db postgres workspace's :5432"), "{frame}");
    assert!(detail.contains("env of `cache` for agy"), "{frame}");
    assert!(detail.contains("6380"), "{frame}");
    insta::assert_snapshot!("components_project_100", frame);
}

#[tokio::test]
async fn u_cycles_agy_and_writes_its_env_file() {
    let (mut harness, store, home) = open().await;
    add(&mut harness, &store, DB, "postgres", "db").await;
    // The folder now: the add above probed nothing on this box.
    let htui = htui_dir(&home);
    std::fs::create_dir_all(htui.parent().expect("a parent")).expect("the folder is made");
    select(&mut harness, "agy").await;
    harness.key("l");
    harness.settle().await;
    // The read wrote the files.
    let env = htui.join("agy.env");
    let text = std::fs::read_to_string(&env).expect("agy's env file");
    assert!(text.starts_with("# Generated by htui"), "{text}");
    assert!(text.contains("127.0.0.1:5432/agy"), "{text}");
    assert!(htui.join(COMPOSE_FILE).is_file());

    // Workspace's → own: on ports of its own, which agy's env follows.
    harness.key("u");
    harness.settle().await;
    let set = store
        .workspace_components(ids::WORKSPACE_PLATFORM)
        .await
        .expect("a memory read");
    let ProjectUse::Own(ports) = set.use_of(DB, ids::PROJECT_AGY) else {
        panic!("agy is on its own instance: {set:?}");
    };
    let own = ports[0].host;
    assert_ne!(own, 5432);
    let text = std::fs::read_to_string(&env).expect("agy's env file");
    assert!(text.contains(&format!("127.0.0.1:{own}/agy")), "{text}");
    assert!(
        detail_text(&harness.render()).contains(&format!("db postgres own :{own}")),
        "{}",
        harness.render()
    );
    let compose = std::fs::read_to_string(htui.join(COMPOSE_FILE)).expect("the compose file");
    assert!(compose.contains("db-agy:"), "{compose}");

    // Own → not used: agy gets no variable, so its file goes.
    harness.key("u");
    harness.settle().await;
    assert_eq!(agy_use(&store, DB).await, UseChoice::Unused);
    assert!(!env.exists(), "agy.env is removed");

    // Not used → the workspace's again.
    harness.key("u");
    harness.settle().await;
    assert_eq!(agy_use(&store, DB).await, UseChoice::Workspace);
    let text = std::fs::read_to_string(&env).expect("agy's env file");
    assert!(text.contains("127.0.0.1:5432/agy"), "{text}");
}

#[tokio::test]
async fn d_removes_a_component() {
    let (mut harness, store, _home) = open().await;
    with_two(&mut harness, &store).await;
    select(&mut harness, "Platform").await;
    harness.key("l");
    harness.settle().await;
    // `cache` first, `db` second.
    harness.key("J");
    harness.key("d");
    let frame = harness.render();
    assert!(frame.contains("Remove component"), "{frame}");
    assert!(frame.contains("Remove `db` from platform?"), "{frame}");
    harness.key("y");
    harness.settle().await;
    let set = store
        .workspace_components(ids::WORKSPACE_PLATFORM)
        .await
        .expect("a memory read");
    assert_eq!(
        set.components
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["cache"]
    );
    let detail = detail_text(&harness.render());
    assert!(detail.contains("cache redis"), "{detail}");
    assert!(!detail.contains("db postgres"), "{detail}");
}

/// MOD-117 M3 D13: the workspace rows' `status` is each instance's state as `ps` reports it.
#[tokio::test]
async fn components_status_100() {
    let compose = Arc::new(FakeCompose::new());
    compose.answer(
        "ps",
        ps(&[("db", "running", "healthy"), ("cache", "exited", "")]),
    );
    let (mut harness, store, _home) = open_with(Arc::clone(&compose)).await;
    with_two(&mut harness, &store).await;
    select(&mut harness, "Platform").await;
    harness.key("l");
    let frame = drive_until(&mut harness, |frame| detail_text(frame).contains("healthy")).await;
    let detail = detail_text(&frame);
    assert!(detail.contains("db postgres"), "{frame}");
    assert!(
        table_row(&frame, "db").is_some_and(|row| row.contains("healthy")),
        "{frame}"
    );
    assert!(
        table_row(&frame, "cache").is_some_and(|row| row.contains("stopped")),
        "{frame}"
    );
    assert!(
        compose.calls().iter().any(|call| call.verb == "ps"),
        "{:?}",
        compose.calls()
    );
    insta::assert_snapshot!("components_status_100", frame);
}

/// MOD-117 M3 D11, D13: `space` on a stopped `db` starts it: the status line says so while the
/// start is out, then the host's sentence, and the cell moves to the state read after.
#[tokio::test]
async fn space_starts_db_and_the_status_moves() {
    let compose = Arc::new(FakeCompose::new());
    let stopped = || ps(&[("db", "exited", "")]);
    // The status read on entering, the start's own `ps`, then every one after the `up`.
    compose.answer("ps", stopped());
    compose.answer("ps", stopped());
    compose.answer("ps", ps(&[("db", "running", "healthy")]));
    let (mut harness, store, home) = open_with(Arc::clone(&compose)).await;
    let port = free_port();
    add_on(&mut harness, &store, DB, "postgres", "db", Some(port)).await;
    // The folder now, so the start writes `.htui/` (nothing was probed on this box).
    std::fs::create_dir_all(htui_dir(&home).parent().expect("a parent"))
        .expect("the folder is made");
    select(&mut harness, "Platform").await;
    harness.key("l");
    let frame = drive_until(&mut harness, |frame| {
        table_row(frame, "db").is_some_and(|row| row.contains("stopped"))
    })
    .await;
    assert!(!frame.contains("healthy"), "{frame}");

    harness.key("space");
    assert!(
        harness.render().contains("starting db\u{2026}"),
        "{}",
        harness.render()
    );
    let frame = drive_until(&mut harness, |frame| {
        table_row(frame, "db").is_some_and(|row| row.contains("healthy"))
    })
    .await;
    assert!(
        frame.contains(&format!(
            "db started \u{b7} healthy \u{b7} 127.0.0.1:{port}"
        )),
        "{frame}"
    );
    let verbs: Vec<&str> = compose.calls().iter().map(|call| call.verb).collect();
    assert!(verbs.contains(&"up"), "{verbs:?}");
    assert!(htui_dir(&home).join(COMPOSE_FILE).is_file());
}

/// MOD-117 M3 D12: removing `db` retires its containers by its component label once the store
/// write has landed.
#[tokio::test]
async fn removing_db_retires_its_container() {
    let compose = Arc::new(FakeCompose::new());
    compose.answer(
        "ps-labels",
        Ok(ExecOutput {
            code: Some(0),
            stdout: serde_json::json!({"ID": "c0ffee", "Names": "htui-test-db-1"}).to_string(),
            ..ExecOutput::default()
        }),
    );
    let (mut harness, store, _home) = open_with(Arc::clone(&compose)).await;
    with_two(&mut harness, &store).await;
    select(&mut harness, "Platform").await;
    harness.key("l");
    harness.drive().await;
    // `cache` first, `db` second.
    harness.key("J");
    harness.key("d");
    harness.key("y");
    let frame = drive_until(&mut harness, |frame| {
        frame.contains("removed htui-test-db-1")
    })
    .await;
    assert!(!detail_text(&frame).contains("db postgres"), "{frame}");
    let calls = compose.calls();
    let listed = calls
        .iter()
        .find(|call| call.verb == "ps-labels")
        .unwrap_or_else(|| panic!("no container list: {calls:?}"));
    assert!(
        listed
            .args
            .iter()
            .any(|arg| *arg == format!("label=htui.component={DB}")),
        "{:?}",
        listed.args
    );
    let removed = calls
        .iter()
        .find(|call| call.verb == "rm")
        .unwrap_or_else(|| panic!("no rm: {calls:?}"));
    assert!(
        removed.args.iter().any(|arg| arg == "c0ffee"),
        "{:?}",
        removed.args
    );
    assert!(
        !removed.args.iter().any(|arg| arg == "-v"),
        "volumes stay: {:?}",
        removed.args
    );
}
