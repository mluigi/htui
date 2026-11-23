//! The Workspaces tab's components sub-tab (MOD-117 M2 T5, D13), through a `Harness` over the
//! demo world.
//!
//! Components are added by request (`AddComponent`, then `SetComponentUse`), as the wizard sends
//! them. The demo's workspaces have no folder row, so Platform's folder is
//! `<home>/workspaces/platform` under the harness's throwaway home, which the tab shows from `~`.
//! A case that wants `.htui/` written makes that folder only after its components are added: with
//! the folder on this box an add probes its ports here, and a port this machine happens to use
//! would move them.
#![cfg(feature = "testkit")]

use std::path::{Path, PathBuf};

use htui::app::Action;
use htui::store_worker::StoreRequest;
use htui::testkit::Harness;
use htui::ui::tabs::WorkspacesTab;
use htui_core::compose::{COMPOSE_FILE, HTUI_DIR, default_ports};
use htui_core::fixtures::ids;
use htui_core::model::{ComponentId, NewComponent, ProjectUse, UseChoice};
use htui_core::store::{ComponentKindStore as _, ComponentStore as _, MemStore};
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

/// Adds `name`, of the bundled `slug` at its default version on its default ports, to Platform
/// by request.
async fn add(harness: &mut Harness, store: &MemStore, id: ComponentId, slug: &str, name: &str) {
    let kind = store
        .component_kinds()
        .await
        .expect("a memory read")
        .into_iter()
        .find(|kind| kind.slug == slug)
        .unwrap_or_else(|| panic!("`{slug}` is bundled"));
    let containers = vec!["main".to_owned()];
    let new = NewComponent {
        id,
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_id: None,
        name: name.to_owned(),
        kind_id: kind.id,
        version: kind.spec.default_version.clone(),
        ports: default_ports(&kind.spec, &containers),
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
