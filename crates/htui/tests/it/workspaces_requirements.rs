//! The Workspaces tab's requirements sub-tab (MOD-118 M1 T4, D7-D13), through a `Harness` over
//! the demo world, registered as the shell registers it.
//!
//! The demo's Platform workspace holds the nested fixture (D15): its scope row's area `PLT` with
//! `W-PLT-1` and its nested `W-PLT-1.1`; `agy`'s `DRV` with `R-DRV-1` refining `W-PLT-1` across
//! owners and its nested `R-DRV-1.1` (covered in progress by `FIX-1`) and `R-DRV-1.2`. Each case
//! opens Platform from the Workspaces tab (`1`, three rows down, `o`), so the Backlog a `↳` row
//! reveals into is Platform's, then switches the detail to the requirements sub-tab (`l`) and
//! focuses it (`tab`): the tree takes `j`/`k` and `Enter` there.
#![cfg(feature = "testkit")]

use chrono::Utc;
use htui::agent_worker::AgentRuntime;
use htui::app::{Action, RevealTarget, register_all};
use htui::testkit::Harness;
use htui::ui::tabs::workspaces::not_in_these_requirements;
use htui::ui::tabs::{BacklogTab, WorkspacesTab};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{RequirementFilter, RequirementId, RequirementState};
use htui_core::store::{MemStore, ReadStore as _};
use htui_store::{Backend, CacheStore, PgStore};

/// The registered shell over `store`, `width` x `height`, with Platform open and the Workspaces
/// tab's cursor on its group row, the overview sub-tab shown and the list focused.
async fn on_platform(store: MemStore, width: u16, height: u16) -> Harness {
    let mut harness = Harness::over(store)
        .size(width, height)
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    register_all(harness.app());
    harness.drive_to_end().await;
    harness.key("1");
    harness.drive_to_end().await;
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));
    // Graphics, its overview, Vulkan Tutorials, then Platform.
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("o");
    harness.drive_to_end().await;
    assert_eq!(harness.app().top_bar.workspace, "Platform");
    harness
}

/// [`on_platform`], then the requirements sub-tab, the cursor moved `down` rows below Platform's
/// group row (`1` its overview, `2` htui, `3` agy) and the detail focused.
async fn requirements_of(store: MemStore, width: u16, height: u16, down: usize) -> Harness {
    let mut harness = on_platform(store, width, height).await;
    harness.key("l");
    for _ in 0..down {
        harness.key("j");
    }
    harness.drive_to_end().await;
    // The shell steps the focus over the panes the tab claimed in the last frame.
    let _ = harness.render();
    harness.key("tab");
    harness.drive_to_end().await;
    harness
}

/// The scope row's tree, wide.
async fn workspace_tree() -> Harness {
    requirements_of(MemStore::demo(), 120, 40, 0).await
}

/// `agy`'s tree, `width` wide.
async fn agy_tree(store: MemStore, width: u16) -> Harness {
    requirements_of(store, width, 40, 3).await
}

/// The list's selected row (the cursor's `▌` in the list's first column).
fn list_cursor(frame: &str) -> String {
    frame
        .lines()
        .find(|line| line.starts_with("\u{2502}\u{258c}"))
        .unwrap_or_else(|| panic!("no list row is selected:\n{frame}"))
        .to_owned()
}

/// The tree's selected row: the detail pane's row that opens with the kit cursor `▌`.
fn tree_cursor(frame: &str) -> String {
    let rows: Vec<&str> = frame
        .lines()
        .filter_map(|line| {
            line.split_once("\u{2502}\u{2502}")
                .map(|(_, detail)| detail)
        })
        .filter(|detail| detail.starts_with('\u{258c}'))
        .collect();
    match rows.as_slice() {
        [row] => (*row).to_owned(),
        _ => panic!("expected one tree cursor, got {rows:?}:\n{frame}"),
    }
}

/// Whether the detail under the tree is the requirement `key`'s: its title rule `─ KEY ─`.
fn detail_of(frame: &str, key: &str) -> bool {
    frame.contains(&format!("\u{2500} {key} \u{2500}"))
}

/// Types `text` one key at a time: a space is `space`.
fn type_text(harness: &mut Harness, text: &str) {
    for c in text.chars() {
        match c {
            ' ' => harness.key("space"),
            c => harness.key(&c.to_string()),
        }
    }
}

/// Moves the tree's cursor onto the requirement `key`: to the top, then down until the detail
/// under the tree is its.
async fn select(harness: &mut Harness, key: &str) {
    harness.key("g");
    harness.drive_to_end().await;
    for _ in 0..20 {
        if detail_of(&harness.render(), key) {
            return;
        }
        harness.key("j");
        harness.drive_to_end().await;
    }
    panic!("`{key}` is not in the tree:\n{}", harness.render());
}

/// Emits a reveal as the search overlay would, and serves what it asked for.
async fn reveal(harness: &mut Harness, id: RequirementId, key: &str) {
    harness
        .app()
        .update(Action::Reveal(RevealTarget::Requirement {
            id,
            key: key.to_owned(),
        }));
    harness.drive_to_end().await;
}

/// D7, D8: a workspace row shows its scope row's tree: `W-PLT-1` in progress, split into agy's
/// `R-DRV-1`, its nested `W-PLT-1.1` open and covered by nobody; the legend over it and the
/// selected requirement's detail under it.
#[tokio::test]
async fn the_workspace_s_requirements_show_nesting_splits_and_coverage() {
    let mut harness = workspace_tree().await;
    let frame = harness.render();
    for text in [
        "\u{25cf} covered \u{b7} \u{25d0} in progress \u{b7} \u{25cb} open",
        "\u{25be} PLT Platform (2)",
        "\u{25d0} W-PLT-1  A run can be stopped",
        "split into",
        "\u{21e2} \u{25d0} R-DRV-1 agy  The driver halts",
        "\u{2514}\u{2500} \u{25cb} W-PLT-1.1  An interrupted run",
        "nobody covers it yet",
    ] {
        assert!(frame.contains(text), "`{text}`:\n{frame}");
    }
    assert!(tree_cursor(&frame).contains("W-PLT-1  "), "{frame}");
    assert!(detail_of(&frame, "W-PLT-1"), "{frame}");
    assert!(!frame.contains("offline:"), "{frame}");
    insta::assert_snapshot!("platform_workspace_120", frame);
}

/// D8: a project row shows its own tree: `R-DRV-1` comes from `W-PLT-1`, `R-DRV-1.1` is covered
/// in progress by `FIX-1`, `R-DRV-1.2` by nobody.
#[tokio::test]
async fn a_project_s_requirements_show_where_they_come_from() {
    let mut harness = agy_tree(MemStore::demo(), 120).await;
    let frame = harness.render();
    for text in [
        "\u{25be} DRV Driver (3)",
        "\u{25d0} R-DRV-1  The driver halts",
        "\u{2191} from W-PLT-1  A run can be stopped",
        "\u{251c}\u{2500} \u{25d0} R-DRV-1.1  A halt request",
        "\u{2502}  \u{21b3} ",
        "FIX-1",
        "\u{2514}\u{2500} \u{25cb} R-DRV-1.2  A resumed session",
        "nobody covers it yet",
    ] {
        assert!(frame.contains(text), "`{text}`:\n{frame}");
    }
    assert!(list_cursor(&frame).contains("agy"), "{frame}");
    insta::assert_snapshot!("agy_project_120", frame);

    let mut narrow = agy_tree(MemStore::demo(), 80).await;
    insta::assert_snapshot!("agy_project_80", narrow.render());
}

/// D9: `Enter` on a `⇢` row lands on the project's requirement, its entry selected in the list,
/// and `backspace` returns to the `⇢` row (R-TUI-13: every jump is a history place).
#[tokio::test]
async fn enter_on_a_split_row_lands_on_the_project_requirement_and_back_returns() {
    let mut harness = workspace_tree().await;
    harness.key("j");
    harness.drive_to_end().await;
    let before = harness.render();
    assert!(
        tree_cursor(&before).contains("\u{21e2}"),
        "on the split: {before}"
    );

    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(list_cursor(&frame).contains("agy"), "{frame}");
    assert!(tree_cursor(&frame).contains("R-DRV-1  "), "{frame}");
    assert!(detail_of(&frame, "R-DRV-1"), "{frame}");

    harness.key("backspace");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(list_cursor(&frame).contains("Platform"), "{frame}");
    assert!(
        tree_cursor(&frame).contains("\u{21e2}"),
        "back on the split: {frame}"
    );
}

/// D9: `Enter` on an `↑` row lands on the scope row's requirement it comes from.
#[tokio::test]
async fn enter_on_a_from_row_lands_on_the_workspace_requirement() {
    let mut harness = agy_tree(MemStore::demo(), 120).await;
    harness.key("j");
    harness.drive_to_end().await;
    assert!(tree_cursor(&harness.render()).contains("\u{2191} from"));

    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(list_cursor(&frame).contains("Platform"), "{frame}");
    assert!(tree_cursor(&frame).contains("W-PLT-1  "), "{frame}");
    assert!(detail_of(&frame, "W-PLT-1"), "{frame}");
}

/// D9: `Enter` on a `↳` row opens the citing item in the Backlog; `backspace` comes back to the
/// row.
#[tokio::test]
async fn enter_on_a_covering_item_opens_it_in_the_backlog_and_back_returns() {
    let mut harness = agy_tree(MemStore::demo(), 120).await;
    // R-DRV-1, its `↑ from`, R-DRV-1.1, then its `↳ FIX-1`.
    for _ in 0..3 {
        harness.key("j");
    }
    harness.drive_to_end().await;
    assert!(tree_cursor(&harness.render()).contains("FIX-1"));

    harness.key("enter");
    harness.drive_to_end().await;
    assert_eq!(harness.app().tabs.active_id(), Some(BacklogTab::ID));
    let frame = harness.render();
    assert!(frame.contains("\u{2500} FIX-1 \u{b7}"), "{frame}");

    harness.key("backspace");
    harness.drive_to_end().await;
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));
    let frame = harness.render();
    assert!(list_cursor(&frame).contains("agy"), "{frame}");
    assert!(tree_cursor(&frame).contains("FIX-1"), "{frame}");
}

/// D13: a reveal of a requirement switches the Workspaces tab to the requirements sub-tab,
/// selects its owner's entry and puts the tree's cursor on it.
#[tokio::test]
async fn a_revealed_requirement_puts_the_cursor_on_it() {
    let mut harness = on_platform(MemStore::demo(), 120, 40).await;
    harness.key("2");
    harness.drive_to_end().await;
    assert_eq!(harness.app().tabs.active_id(), Some(BacklogTab::ID));

    reveal(&mut harness, ids::REQ_DRV_1_2, "R-DRV-1.2").await;
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));
    let frame = harness.render();
    assert!(
        frame.contains("overview  requirements"),
        "the chips are drawn: {frame}"
    );
    assert!(list_cursor(&frame).contains("agy"), "{frame}");
    assert!(detail_of(&frame, "R-DRV-1.2"), "{frame}");
    assert!(
        frame.contains("A resumed session continues from its last saved turn."),
        "its detail: {frame}"
    );
    assert_eq!(harness.app().status, None);
}

/// D13: a requirement no entry of the open workspace holds is said on the sub-tab.
#[tokio::test]
async fn a_requirement_of_no_workspace_here_says_so() {
    let mut harness = workspace_tree().await;
    reveal(&mut harness, RequirementId::new(), "R-NOPE-1").await;
    let frame = harness.render();
    assert!(
        frame.contains(&not_in_these_requirements("R-NOPE-1")),
        "{frame}"
    );
    assert!(detail_of(&frame, "W-PLT-1"), "the cursor stays: {frame}");
}

/// The demo's requirement areas and requirements in the mirror's tables (`0004`, `0012`: TEXT
/// uuids, microsecond stamps); `seed_mirror` writes neither. No citation: offline every
/// requirement reads open.
async fn seed_mirror_requirements(cache: &CacheStore) {
    let demo = htui_core::fixtures::demo_data();
    for area in &demo.requirement_areas {
        sqlx::query(
            "INSERT INTO requirement_area (id, project_id, code, title, description, position, \
                                           updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(area.id.to_string())
        .bind(area.project_id.to_string())
        .bind(&area.code)
        .bind(&area.title)
        .bind(&area.description)
        .bind(i64::from(area.position))
        .bind(area.updated_at.timestamp_micros())
        .execute(cache.pool())
        .await
        .expect("a mirror area row");
    }
    for row in &demo.requirements {
        sqlx::query(
            "INSERT INTO requirement (id, project_id, area_id, area_code, number, key, refines_id, \
                                      child_number, body, rationale, priority, state, version, \
                                      created_by, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(row.id.to_string())
        .bind(row.project_id.to_string())
        .bind(row.area_id.to_string())
        .bind(&row.area_code)
        .bind(row.number.map(i64::from))
        .bind(&row.key)
        .bind(row.refines_id.map(|id| id.to_string()))
        .bind(row.child_number.map(i64::from))
        .bind(&row.body)
        .bind(&row.rationale)
        .bind(row.priority.as_str())
        .bind(row.state.as_str())
        .bind(i64::from(row.version))
        .bind(row.created_by.to_string())
        .bind(row.created_at.timestamp_micros())
        .bind(row.updated_at.timestamp_micros())
        .execute(cache.pool())
        .await
        .expect("a mirror requirement row");
    }
}

/// D4: offline the glyphs are still drawn, dim, and the legend says the coverage is the
/// mirror's.
#[tokio::test]
async fn offline_the_coverage_is_marked_from_the_mirror() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(
        root.path(),
        "requirements-offline",
        PgStore::schema_version(),
    )
    .await
    .expect("a fresh mirror");
    htui_store::testkit::seed_mirror(&cache, &htui_core::fixtures::demo_data())
        .await
        .expect("the mirror is seeded");
    seed_mirror_requirements(&cache).await;
    let mut harness = Harness::over_backend(Backend::Offline {
        cache,
        since: Some(Utc::now()),
    })
    .size(80, 30)
    .with_tab(Box::new(WorkspacesTab::new()))
    .with_store_state("offline \u{b7} 0s", None);
    harness.settle().await;
    // Graphics, its overview, Vulkan Tutorials, then Platform's group row.
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("offline: coverage from this box's"),
        "{frame}"
    );
    assert!(
        frame.contains("\u{25cb} W-PLT-1"),
        "the glyphs stay: {frame}"
    );
    assert!(frame.contains("\u{21e2} \u{25cb} R-DRV-1"), "{frame}");
    insta::assert_snapshot!("offline_80", frame);
}

/// D12: from the sub-tab `a` adds an area, `n` on it mints top-level, `n` on a requirement nests
/// under it, `e` amends with a deciding item and `W` withdraws once the key is typed back.
#[tokio::test]
async fn area_new_nested_amend_and_withdraw_work_from_the_sub_tab() {
    let store = MemStore::demo();
    let mut harness = agy_tree(store.clone(), 120).await;

    harness.key("a");
    type_text(&mut harness, "TST");
    harness.key("tab");
    type_text(&mut harness, "Testing");
    harness.key("ctrl-s");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("added area TST"), "{frame}");
    assert!(tree_cursor(&frame).contains("TST Testing"), "{frame}");

    harness.key("n");
    assert!(harness.render().contains("New requirement in TST"));
    type_text(&mut harness, "Tests run on every change.");
    harness.key("ctrl-s");
    harness.drive_to_end().await;
    assert!(harness.render().contains("minted R-TST-1"));

    select(&mut harness, "R-DRV-1").await;
    harness.key("n");
    assert!(harness.render().contains("New requirement under R-DRV-1"));
    type_text(&mut harness, "A third way to halt.");
    harness.key("ctrl-s");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("minted R-DRV-1.3"), "{frame}");
    assert!(
        frame.contains("\u{2514}\u{2500} \u{25cb} R-DRV-1.3"),
        "nested last: {frame}"
    );

    select(&mut harness, "R-DRV-1").await;
    harness.key("e");
    harness.key("end");
    type_text(&mut harness, " Again.");
    for _ in 0..3 {
        harness.key("tab");
    }
    type_text(&mut harness, "FIX-1");
    harness.key("enter");
    harness.drive_to_end().await;
    assert!(harness.render().contains("amended R-DRV-1 to v2"));

    select(&mut harness, "R-DRV-1.2").await;
    harness.key("W");
    type_text(&mut harness, "FIX-1");
    harness.key("enter");
    type_text(&mut harness, "R-DRV-1.2");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("withdrew R-DRV-1.2"), "{frame}");
    assert!(frame.contains("withdrawn R-DRV-1.2"), "{frame}");

    let rows = store
        .requirements(ids::PROJECT_AGY, &RequirementFilter::default())
        .await
        .expect("the memory store never fails");
    let row = |key: &str| {
        rows.iter()
            .find(|row| row.key == key)
            .unwrap_or_else(|| panic!("{key}: {rows:?}"))
    };
    assert_eq!(row("R-TST-1").refines_id, None);
    assert_eq!(row("R-DRV-1.3").refines_id, Some(ids::REQ_DRV_1));
    assert_eq!(row("R-DRV-1").version, 2);
    assert!(row("R-DRV-1").body.ends_with(" Again."));
    assert_eq!(row("R-DRV-1.2").state, RequirementState::Withdrawn);
}

/// D8: the filter narrows the tree to the matches and their ancestors.
#[tokio::test]
async fn the_filter_narrows_the_tree() {
    let mut harness = agy_tree(MemStore::demo(), 80).await;
    harness.key("/");
    type_text(&mut harness, "halt request");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("R-DRV-1.1"), "{frame}");
    assert!(frame.contains("R-DRV-1 "), "its ancestor stays: {frame}");
    assert!(!frame.contains("R-DRV-1.2"), "{frame}");
    insta::assert_snapshot!("filter_80", frame);
}
