//! The add-component wizard (MOD-117 M2 T6, D14), through a `Harness` over the demo world:
//! `N` on Platform's components sub-tab, a step at a time, the add sent and landed.
//!
//! The demo's workspaces have no folder row, so Platform's folder is
//! `<home>/workspaces/platform` under the harness's throwaway home; no case makes it before the
//! add lands, so the ports are checked against the database only (D10) and no port this machine
//! happens to use moves them. The frames' minted component id is written `<id>`.
#![cfg(feature = "testkit")]

use std::path::PathBuf;

use htui::testkit::Harness;
use htui::ui::tabs::WorkspacesTab;
use htui_core::compose::{COMPOSE_FILE, HTUI_DIR, default_ports};
use htui_core::fixtures::ids;
use htui_core::model::{ComponentId, NewComponent};
use htui_core::store::{ComponentKindStore as _, ComponentStore as _, MemStore};

/// The demo on the Workspaces tab alone, 100 x 30, its paths under the harness's home; the store
/// and that home with it.
async fn open() -> (Harness, MemStore, PathBuf) {
    open_over(MemStore::demo()).await
}

/// `open` over a pre-seeded `store`.
async fn open_over(store: MemStore) -> (Harness, MemStore, PathBuf) {
    let harness = Harness::over(store.clone());
    let home = harness.home().to_path_buf();
    let mut harness = harness
        .size(100, 30)
        .with_tab(Box::new(WorkspacesTab::new().with_home(Some(&home))));
    harness.settle().await;
    (harness, store, home)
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

/// Adds `name` of the bundled `slug` directly to Platform so later additions must move past it.
async fn seed_component(store: &MemStore, slug: &str, name: &str) {
    let kind = store
        .component_kinds()
        .await
        .expect("a memory read")
        .into_iter()
        .find(|kind| kind.slug == slug)
        .unwrap_or_else(|| panic!("`{slug}` is bundled"));
    let containers = vec!["main".to_owned()];
    store
        .add_component(NewComponent {
            id: ComponentId::new(),
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: None,
            name: name.to_owned(),
            kind_id: kind.id,
            version: kind.spec.default_version.clone(),
            ports: default_ports(&kind.spec, &containers),
            containers,
            services: Vec::new(),
        })
        .await
        .expect("the component is seeded");
}

/// The list's selected row (the cursor's `▌` in the list's first column).
fn selected(frame: &str) -> String {
    frame
        .lines()
        .find(|line| line.starts_with("\u{2502}\u{258c}"))
        .unwrap_or_else(|| panic!("no row is selected:\n{frame}"))
        .to_owned()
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

/// Platform's components sub-tab, then `N`: the wizard on its type step, the kinds read.
async fn wizard() -> (Harness, MemStore, PathBuf) {
    let (mut harness, store, home) = open().await;
    select(&mut harness, "Platform").await;
    harness.key("l");
    harness.settle().await;
    harness.key("N");
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("Add component to platform"), "{frame}");
    (harness, store, home)
}

/// Each `key` in turn, served.
async fn keys(harness: &mut Harness, keys: &[&str]) {
    for key in keys {
        harness.key(key);
        harness.settle().await;
    }
}

/// The frame with every hex run of a uuid's shape (whole or cut by the pane's edge) after
/// `"htui.component": "` written `<id>`: the wizard mints the id.
fn masked(frame: &str) -> String {
    const MARK: &str = "\"htui.component\": \"";
    frame
        .lines()
        .map(|line| match line.find(MARK) {
            Some(at) => {
                let start = at + MARK.len();
                let end = line[start..]
                    .find(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
                    .map_or(line.len(), |len| start + len);
                format!("{}<id>{}", &line[..start], &line[end..])
            }
            None => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn wizard_type() {
    let (mut harness, _store, _home) = wizard().await;
    let frame = harness.render();
    assert!(frame.contains("catalogue updated today"), "{frame}");
    assert!(frame.contains("database (2)"), "{frame}");
    assert!(frame.contains("custom image (0)"), "{frame}");
    insta::assert_snapshot!("wizard_type", frame);
}

#[tokio::test]
async fn wizard_clouds_floci() {
    let (mut harness, _store, _home) = wizard().await;
    // The cloud emulators (the fourth type), floci (their fourth kind), its one version.
    keys(
        &mut harness,
        &["j", "j", "j", "enter", "j", "j", "j", "enter", "enter"],
    )
    .await;
    let frame = harness.render();
    assert!(frame.contains("[x] AWS"), "{frame}");
    assert!(frame.contains("[ ] Azure"), "{frame}");
    assert!(frame.contains("[x] Console"), "{frame}");
    insta::assert_snapshot!("wizard_clouds_floci", frame);
}

#[tokio::test]
async fn wizard_name_port() {
    let (mut harness, _store, _home) = wizard().await;
    // The databases, PostgreSQL (the second), its default version.
    keys(&mut harness, &["enter", "j", "enter", "enter"]).await;
    let frame = harness.render();
    assert!(frame.contains("postgres"), "{frame}");
    assert!(frame.contains("5432"), "{frame}");
    assert!(
        frame.contains("checked against the database only"),
        "{frame}"
    );
    insta::assert_snapshot!("wizard_name_port", frame);
}

#[tokio::test]
async fn wizard_preview() {
    let (mut harness, _store, _home) = wizard().await;
    keys(&mut harness, &["enter", "j", "enter", "enter", "enter"]).await;
    let frame = harness.render();
    assert!(
        frame.contains(&format!("{HTUI_DIR}/{COMPOSE_FILE}")),
        "{frame}"
    );
    assert!(frame.contains("+   postgres:"), "{frame}");
    insta::assert_snapshot!("wizard_preview", masked(&frame));
}

#[tokio::test]
async fn adding_postgres_lands_on_its_row() {
    // Seed `cache` first (`"cache" < "postgres"`) so the cursor starts on row 0 (`cache`) and
    // landing on `postgres` genuinely exercises `ComponentsView::select`.
    let store = MemStore::demo();
    seed_component(&store, "redis", "cache").await;
    let (mut harness, store, home) = open_over(store).await;
    select(&mut harness, "Platform").await;
    harness.key("l");
    harness.settle().await;
    harness.key("N");
    harness.settle().await;
    keys(
        &mut harness,
        &["enter", "j", "enter", "enter", "enter", "y"],
    )
    .await;
    let set = store
        .workspace_components(ids::WORKSPACE_PLATFORM)
        .await
        .expect("a memory read");
    assert_eq!(set.components.len(), 2, "{:?}", set.components);
    let row = set
        .components
        .iter()
        .find(|row| row.name == "postgres")
        .expect("postgres added");
    assert_eq!(row.version, "18");
    assert_eq!(row.project_id, None);
    let frame = harness.render();
    assert!(
        !frame.contains("Add component to"),
        "the wizard closed:\n{frame}"
    );
    let detail = detail_text(&frame);
    assert!(detail.contains("cache redis"), "{frame}");
    let band = frame
        .lines()
        .find(|line| line.contains("postgres") && line.contains("postgres:18"))
        .unwrap_or_else(|| panic!("its row is listed:\n{frame}"));
    assert!(band.contains("5432"), "{frame}");
    // Pressing `d` asks to remove `postgres`, proving `select` moved the cursor off `cache`.
    harness.key("d");
    let ask = harness.render();
    assert!(
        ask.contains("Remove `postgres` from platform?"),
        "cursor should land on `postgres` rather than `cache`:\n{ask}"
    );
    harness.key("n");
    // Nothing was written outside the harness's home, and with no folder on this box nothing was
    // written at all.
    assert!(
        !home.join("workspaces").join("platform").exists(),
        "a missing folder is never made"
    );

    // Folder made: the next read writes the compose file under the harness's home.
    std::fs::create_dir_all(home.join("workspaces").join("platform")).expect("the folder");
    harness.key("h");
    harness.settle().await;
    harness.key("l");
    harness.settle().await;
    let compose = home
        .join("workspaces")
        .join("platform")
        .join(HTUI_DIR)
        .join(COMPOSE_FILE);
    let text = std::fs::read_to_string(&compose).expect("the compose file is written");
    assert!(text.contains("  postgres:\n"), "{text}");
}

#[tokio::test]
async fn the_chooser_offers_a_component() {
    let (mut harness, store, _home) = open().await;
    select(&mut harness, "Platform").await;
    harness.key("N");
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains("component in Platform"), "{frame}");
    // The third row: the wizard, for the workspace.
    keys(&mut harness, &["j", "j", "y"]).await;
    let frame = harness.render();
    assert!(frame.contains("Add component to platform"), "{frame}");
    assert!(frame.contains("type \u{203a} kind"), "{frame}");
    keys(
        &mut harness,
        &["enter", "j", "enter", "enter", "enter", "y"],
    )
    .await;
    let set = store
        .workspace_components(ids::WORKSPACE_PLATFORM)
        .await
        .expect("a memory read");
    assert_eq!(set.components.len(), 1, "{:?}", set.components);
    let frame = harness.render();
    assert!(!frame.contains("Add component to"), "{frame}");
    let detail = detail_text(&frame);
    assert!(
        detail.contains("name kind image:tag port status"),
        "switched to the components table:\n{frame}"
    );
    assert!(
        detail.contains("postgres postgres postgres:18 5432"),
        "{frame}"
    );
    assert!(detail.contains(".htui/docker-compose.yml"), "{frame}");
    assert!(!detail.contains("folder on this box"), "{frame}");
    assert!(frame.contains("N new \u{b7} J/K component"), "{frame}");
}
