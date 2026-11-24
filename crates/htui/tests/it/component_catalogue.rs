//! `Settings › Catalogue` (MOD-117 M1 D13): the component kinds the demo store seeds from the
//! bundled catalogue, grouped by type under the source row, and the keys that add and edit them,
//! driven through a [`Harness`] as a user sees them.
#![cfg(feature = "testkit")]

use htui::testkit::Harness;
use htui::ui::tabs::settings::component_catalogue::{BUNDLED_EDITED, UNAVAILABLE, USER};
use htui::ui::tabs::settings::{ComponentCatalogueSection, SettingsTab};
use htui_store::{Backend, CacheStore, PgStore};

/// The browse hint with the default keys.
const BROWSE_KEYS: &str = "U update";

/// The product's Settings tab on Catalogue, the thirteenth section (Targets follows it, MOD-44 M3
/// P37).
async fn on_catalogue() -> Harness {
    let mut harness = Harness::demo();
    htui::app::register_all(harness.app());
    harness.settle().await;
    // Settings is the fourth tab (MOD-116 M1 D11 put Workspaces first; MOD-118 M1 T5 removed
    // Requirements).
    harness.key("4");
    harness.settle().await;
    // Catalogue is the thirteenth section of fourteen: twelve `l` reach it.
    for _ in 0..12 {
        harness.key("l");
    }
    harness.settle().await;
    harness
}

/// `text` typed one key at a time (no spaces).
fn type_text(harness: &mut Harness, text: &str) {
    for c in text.chars() {
        harness.key(&c.to_string());
    }
}

/// The frame's words joined by single spaces, the pane border read as a blank.
fn flat(frame: &str) -> String {
    frame
        .replace('\u{2502}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// D13: the product registers Catalogue after Logging (and before Targets, MOD-44 M3 P37); it
/// lists the bundled kinds grouped by type.
#[tokio::test]
async fn catalogue_section() {
    let mut harness = on_catalogue().await;
    let frame = harness.render();
    assert!(frame.contains(" Catalogue "), "{frame}");
    assert!(frame.contains("bundled only"), "{frame}");
    assert!(
        frame.contains("MySQL \u{b7} mysql \u{b7} mysql:8.4 \u{b7} :3306 \u{b7} bundled"),
        "{frame}"
    );
    assert!(
        frame.contains(BROWSE_KEYS),
        "the active section is Catalogue: {frame}"
    );
    insta::assert_snapshot!("catalogue_section", frame);
}

/// D13: `n` opens the empty form; a saved kind is a person's and the list shows it.
#[tokio::test]
async fn n_adds_a_user_kind_and_the_list_shows_it() {
    let mut harness = on_catalogue().await;
    harness.key("n");
    type_text(&mut harness, "myapp");
    harness.key("tab");
    type_text(&mut harness, "MyApp");
    // The type is `custom_image` already.
    harness.key("tab");
    harness.key("tab");
    type_text(&mut harness, "example/myapp");
    harness.key("tab");
    type_text(&mut harness, "1.0");
    harness.key("tab");
    type_text(&mut harness, "1.0");
    harness.key("tab");
    type_text(&mut harness, "8080");
    harness.key("enter");
    harness.settle().await;

    let frame = harness.render();
    let row = format!("MyApp \u{b7} myapp \u{b7} example/myapp:1.0 \u{b7} :8080 \u{b7} {USER}");
    assert!(frame.contains(&row), "{frame}");
    assert!(frame.contains("custom image"), "under its type: {frame}");
}

/// D11, D13: `e` on PostgreSQL edits it; the row reads `bundled, edited`.
#[tokio::test]
async fn e_on_postgres_marks_it_edited() {
    let mut harness = on_catalogue().await;
    // Row 1 is MySQL (the database kinds by name), row 2 PostgreSQL.
    harness.key("j");
    harness.key("j");
    harness.key("e");
    type_text(&mut harness, "!");
    harness.key("enter");
    harness.settle().await;

    let frame = harness.render();
    assert!(
        frame.contains(&format!(
            "PostgreSQL! \u{b7} postgres \u{b7} postgres:18 \u{b7} :5432 \u{b7} {BUNDLED_EDITED}"
        )),
        "{frame}"
    );
}

/// D5: neither table is mirrored, so offline the read is refused and the section says so.
#[tokio::test]
async fn offline_the_section_says_unavailable() {
    // `App::start` issues `ConnectionInfo`, which over a non-`Memory` backend reaches the keyring.
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), "catalogue-section", PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    let mut harness = Harness::over_backend(Backend::Offline {
        cache,
        since: Some(chrono::Utc::now()),
    })
    .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
        ComponentCatalogueSection::new(),
    )])))
    .with_store_state("offline \u{b7} 0s", None);
    harness.settle().await;

    let frame = harness.render();
    assert!(frame.contains(" Catalogue "), "{frame}");
    assert!(
        flat(&frame).contains(&format!("{UNAVAILABLE}: store unreachable")),
        "{frame}"
    );
    assert!(!frame.contains(BROWSE_KEYS), "no keys are offered: {frame}");
    let header = frame.lines().next().unwrap_or_default();
    assert!(
        !header.contains("component_kinds:"),
        "the section absorbs its refused read: {header:?}"
    );
    harness.key("U");
    harness.settle().await;
    assert_eq!(harness.queued(), 0, "offline `U` sends nothing");
}
