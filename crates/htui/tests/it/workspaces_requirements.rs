//! The Workspaces tab's requirements sub-tab (MOD-118 M1 T4, D7-D13), through a `Harness` over
//! the demo world, registered as the shell registers it.
//!
//! The demo's Platform workspace holds the nested fixture (D15): its scope row's area `PLT` with
//! `W-PLT-1` and its nested `W-PLT-1.1`; `agy`'s `DRV` with `R-DRV-1` refining `W-PLT-1` across
//! owners and its nested `R-DRV-1.1` (covered in progress by `FIX-1`) and `R-DRV-1.2`. Each case
//! opens Platform from the Workspaces tab (`1`, three rows down, `o`), so the Backlog a `↳` row
//! reveals into is Platform's, then switches the detail to the requirements sub-tab (`l`) and
//! focuses it (`tab`): the tree takes `j`/`k` and `Enter` there.
//!
//! The writes the removed Requirements tab pinned on `htui` (MOD-39 T3: the gate's refusal
//! words, a mint, an amend, a withdraw and a new area landing, a stale amend keeping its form) are
//! pinned here on the sub-tab since MOD-118 M1 T5. A direct write goes into the same `MemStore`
//! through a clone (`MemStore` shares its state across clones). `MemStore` stamps a write with the
//! wall clock, so a frame that shows a revision written here goes through [`STAMP_FILTER`] before
//! it is compared.
#![cfg(feature = "testkit")]

use chrono::{TimeDelta, Utc};
use htui::agent_worker::AgentRuntime;
use htui::app::{Action, RevealTarget, register_all};
use htui::requirements::not_the_maintainer;
use htui::testkit::Harness;
use htui::ui::tabs::workspaces::not_in_these_requirements;
use htui::ui::tabs::{BacklogTab, WorkspacesTab};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::{self, ids};
use htui_core::model::{
    AppUser, Priority, Requirement, RequirementFilter, RequirementId, RequirementPatch,
    RequirementState, RequirementUpdate, UserId,
};
use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
use htui_store::{Backend, CacheStore, PgStore};

/// The detail's `%m-%d %H:%M` stamps: a revision written by a case carries today's.
const STAMP_FILTER: (&str, &str) = (r"\d{2}-\d{2} \d{2}:\d{2}", "MM-DD hh:mm");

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

/// R1 F6 (maintainer, 2026-11-19): `Enter` on an `↑` row whose parent lives in another workspace
/// moves the list's cursor to that workspace's row, keeps the requirements sub-tab and lands on
/// the parent there; nothing is opened. `backspace` returns to the `↑` row (a history place).
/// `agy` is moved to Graphics, so its `R-DRV-1` comes from Platform's `W-PLT-1`.
#[tokio::test]
async fn enter_on_an_outside_parent_lands_on_it_in_its_workspace() {
    let mut data = fixtures::demo_data();
    for row in &mut data.workspace_projects {
        if row.project_id == ids::PROJECT_AGY {
            row.workspace_id = ids::WORKSPACE_GRAPHICS;
        }
    }
    let mut harness = Harness::over(MemStore::from_demo(data))
        .size(120, 40)
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    register_all(harness.app());
    harness.drive_to_end().await;
    harness.key("1");
    harness.drive_to_end().await;
    let open = harness.app().top_bar.workspace.clone();
    // Graphics, its overview, Vulkan Tutorials, then agy.
    harness.key("g");
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("l");
    harness.key("l");
    harness.drive_to_end().await;
    let _ = harness.render();
    harness.key("tab");
    harness.key("j");
    harness.drive_to_end().await;
    let before = harness.render();
    assert!(list_cursor(&before).contains("agy"), "{before}");
    assert!(
        tree_cursor(&before).contains("\u{2191} from W-PLT-1"),
        "on the outside parent: {before}"
    );

    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(list_cursor(&frame).contains("Platform"), "{frame}");
    assert!(tree_cursor(&frame).contains("W-PLT-1  "), "{frame}");
    assert!(detail_of(&frame, "W-PLT-1"), "{frame}");
    assert!(!frame.contains("lives in workspace"), "no notice: {frame}");
    assert_eq!(harness.app().top_bar.workspace, open, "nothing is opened");
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));

    harness.key("backspace");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(list_cursor(&frame).contains("agy"), "{frame}");
    assert!(
        tree_cursor(&frame).contains("\u{2191} from W-PLT-1"),
        "back on the outside parent: {frame}"
    );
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
        frame.contains("overview  components  requirements"),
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

/// R1 F1: the held snapshot is Platform's, read on the requirements sub-tab; back on the overview
/// the cursor moves to Graphics, and a reveal of `R-DRV-1` (held) lands on it in Platform's `agy`
/// rather than reading Graphics and missing it.
#[tokio::test]
async fn a_reveal_after_moving_on_the_overview_lands_on_the_held_requirement() {
    let mut harness = on_platform(MemStore::demo(), 120, 40).await;
    harness.key("l");
    harness.key("l");
    harness.drive_to_end().await;
    harness.key("h");
    harness.key("h");
    harness.drive_to_end().await;
    // Platform, Vulkan Tutorials, Graphics' overview, then Graphics.
    for _ in 0..3 {
        harness.key("k");
    }
    harness.drive_to_end().await;
    assert!(list_cursor(&harness.render()).contains("Graphics"));

    reveal(&mut harness, ids::REQ_DRV_1, "R-DRV-1").await;
    let frame = harness.render();
    assert!(
        !frame.contains(&not_in_these_requirements("R-DRV-1")),
        "no miss: {frame}"
    );
    assert!(list_cursor(&frame).contains("agy"), "{frame}");
    assert!(tree_cursor(&frame).contains("R-DRV-1  "), "{frame}");
    assert!(detail_of(&frame, "R-DRV-1"), "{frame}");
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
/// uuids, microsecond stamps); `seed_mirror` writes neither. One citation (R1 F10), with its
/// item: `FIX-1` addresses `R-DRV-1.1` at v1, so a mirror batch read that lost it would turn the glyphs of
/// `R-DRV-1.1`, its parent and `W-PLT-1` it splits from back to open.
async fn seed_mirror_requirements(cache: &CacheStore) {
    let demo = fixtures::demo_data();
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
    // The citing item: `seed_mirror` writes no item (a cursor-driven table).
    let fix = demo
        .items
        .iter()
        .find(|item| item.id == ids::AGY_FIX_1)
        .expect("the demo's FIX-1");
    sqlx::query(
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, key, title, status, \
                           created_by, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(fix.id.to_string())
    .bind(fix.project_id.to_string())
    .bind(fix.kind_id.to_string())
    .bind(&fix.key_prefix)
    .bind(i64::from(fix.key_number))
    .bind(&fix.key)
    .bind(&fix.title)
    .bind(fix.status.as_str())
    .bind(fix.created_by.to_string())
    .bind(fix.created_at.timestamp_micros())
    .bind(fix.updated_at.timestamp_micros())
    .execute(cache.pool())
    .await
    .expect("a mirror item row");
    let cited = fixtures::demo_at(3, 5).timestamp_micros();
    sqlx::query(
        "INSERT INTO item_requirement (item_id, requirement_id, kind, requirement_version, \
                                       proposed_by_step_id, created_at, updated_at) \
         VALUES (?, ?, 'addresses', 1, NULL, ?, ?)",
    )
    .bind(ids::AGY_FIX_1.to_string())
    .bind(ids::REQ_DRV_1_1.to_string())
    .bind(cited)
    .bind(cited)
    .execute(cache.pool())
    .await
    .expect("a mirror citation row");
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
    htui_store::testkit::seed_mirror(&cache, &fixtures::demo_data())
        .await
        .expect("the mirror is seeded");
    seed_mirror_requirements(&cache).await;
    let batch = cache
        .project_requirement_coverage(ids::PROJECT_AGY)
        .await
        .expect("the mirror's batch read");
    assert_eq!(
        batch
            .iter()
            .map(|(id, row)| (*id, row.item.key.as_str()))
            .collect::<Vec<_>>(),
        [(ids::REQ_DRV_1_1, "FIX-1")],
        "the mirror's batch read finds the citation"
    );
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
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("offline: coverage from this box's"),
        "{frame}"
    );
    assert!(
        frame.contains("\u{25d0} W-PLT-1"),
        "the glyphs stay, from the mirror's citation: {frame}"
    );
    assert!(frame.contains("\u{21e2} \u{25d0} R-DRV-1"), "{frame}");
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

// ---- MOD-118 M1 T5: the removed tab's write cases, on the sub-tab ----------------------------

/// `htui`'s tree over `store`, 120 x 40.
async fn htui_tree(store: MemStore) -> Harness {
    requirements_of(store, 120, 40, 2).await
}

/// The demo with a second user created a day before the fixture's, so `MemStore::this_user` (the
/// earliest row) is the stranger and `htui`'s spec owner is not.
fn stranger_first() -> MemStore {
    let mut data = fixtures::demo_data();
    let at = fixtures::demo_at(0, 0) - TimeDelta::days(1);
    data.users.push(AppUser {
        id: UserId::new(),
        name: "stranger".to_owned(),
        email: None,
        created_at: at,
        updated_at: at,
    });
    MemStore::from_demo(data)
}

/// Every requirement of `htui`, every state.
async fn htui_requirements(store: &MemStore) -> Vec<Requirement> {
    store
        .requirements(ids::PROJECT_HTUI, &RequirementFilter::default())
        .await
        .expect("the memory store never fails")
}

/// `htui`'s requirement `key` in `store`.
async fn htui_requirement(store: &MemStore, key: &str) -> Requirement {
    htui_requirements(store)
        .await
        .into_iter()
        .find(|row| row.key == key)
        .unwrap_or_else(|| panic!("{key} is in the store"))
}

/// MOD-39 PRD D1 on the sub-tab: a write key where this user does not own the spec is answered
/// with the gate's words on the header, no form opens and nothing is written.
#[tokio::test]
async fn a_non_maintainer_is_answered_and_nothing_is_written() {
    let store = stranger_first();
    let before = htui_requirements(&store).await;
    let mut harness = htui_tree(store.clone()).await;
    harness.key("n");
    harness.drive_to_end().await;
    let frame = harness.render();
    let header = frame.lines().next().unwrap_or_default();
    assert!(header.contains(&not_the_maintainer("htui")), "{frame}");
    assert!(
        !frame.contains("New requirement"),
        "no form opened: {frame}"
    );
    assert_eq!(
        htui_requirements(&store).await,
        before,
        "nothing was written"
    );
    insta::assert_snapshot!("read_only", frame);
}

/// R1 F2, the PRD metric "ANA-1's citation shows a suspect marker" on a standard 80x24 terminal:
/// `R-ENT-1` is at v2 and `ANA-1` cites v1, so its `↳` row ends with the marker; the title gives
/// way first.
#[tokio::test]
async fn the_suspect_marker_fits_an_80_column_terminal() {
    let mut harness = requirements_of(MemStore::demo(), 80, 24, 2).await;
    let frame = harness.render();
    let row = frame
        .lines()
        .find(|line| line.contains("ANA-1"))
        .unwrap_or_else(|| panic!("ANA-1's citation is drawn:\n{frame}"));
    assert!(row.contains("! suspect"), "{frame}");
}

/// `n` on an area row mints the area's next key; the minted row is selected.
#[tokio::test]
async fn n_on_an_area_mints_the_next_key_in_it() {
    let store = MemStore::demo();
    let mut harness = htui_tree(store.clone()).await;
    harness.key("g");
    harness.drive_to_end().await;
    assert!(tree_cursor(&harness.render()).contains("ENT"));
    harness.key("n");
    let frame = harness.render();
    assert!(frame.contains("New requirement in ENT"), "{frame}");
    type_text(&mut harness, "Every item has a title.");
    harness.key("tab");
    type_text(&mut harness, "Titles are what people read.");
    harness.key("ctrl-s");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("minted R-ENT-3"), "{frame}");
    assert!(
        detail_of(&frame, "R-ENT-3"),
        "the minted row is selected: {frame}"
    );
    let minted = htui_requirement(&store, "R-ENT-3").await;
    assert_eq!(minted.body, "Every item has a title.");
    assert_eq!(minted.rationale, "Titles are what people read.");
    assert_eq!(minted.priority, Priority::Must);
    assert_eq!(minted.refines_id, None);
    insta::with_settings!({ filters => vec![STAMP_FILTER] }, {
        insta::assert_snapshot!("minted", frame);
    });
}

/// `e` amends the selected requirement with a deciding item; the detail shows the new version.
#[tokio::test]
async fn e_amends_with_a_deciding_item() {
    let store = MemStore::demo();
    let mut harness = htui_tree(store.clone()).await;
    select(&mut harness, "R-ENT-1").await;
    harness.key("e");
    assert!(
        harness.render().contains("Amend R-ENT-1 (v2)"),
        "{}",
        harness.render()
    );
    harness.key("end");
    type_text(&mut harness, " Keys never change.");
    for _ in 0..3 {
        harness.key("tab");
    }
    type_text(&mut harness, "ANA-2");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("amended R-ENT-1 to v3"), "{frame}");
    assert!(
        frame.contains("must \u{b7} \u{25cf} active \u{b7} v3"),
        "{frame}"
    );
    let amended = htui_requirement(&store, "R-ENT-1").await;
    assert_eq!(amended.version, 3);
    assert_eq!(
        amended.body,
        "Every item has a stable key of the form PREFIX-N. Keys never change."
    );
    insta::with_settings!({ filters => vec![STAMP_FILTER] }, {
        insta::assert_snapshot!("amended", frame);
    });
}

/// `W` withdraws once the requirement's key is typed back; a wrong key is refused and the
/// withdrawn row stays listed.
#[tokio::test]
async fn shift_w_withdraws_after_the_key_is_typed_back() {
    let store = MemStore::demo();
    let mut harness = htui_tree(store.clone()).await;
    select(&mut harness, "R-ENT-2").await;
    harness.key("W");
    assert!(harness.render().contains("Withdraw R-ENT-2"));
    type_text(&mut harness, "ANA-2");
    harness.key("enter");
    type_text(&mut harness, "R-ENT-1");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("that is not the requirement's key"),
        "{frame}"
    );
    type_text(&mut harness, "R-ENT-2");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("withdrew R-ENT-2"), "{frame}");
    assert!(
        frame.contains("withdrawn R-ENT-2"),
        "a withdrawn row stays listed: {frame}"
    );
    assert!(
        frame.contains("later \u{b7} \u{2715} withdrawn \u{b7} v2"),
        "{frame}"
    );
    assert_eq!(
        htui_requirement(&store, "R-ENT-2").await.state,
        RequirementState::Withdrawn
    );
    insta::with_settings!({ filters => vec![STAMP_FILTER] }, {
        insta::assert_snapshot!("withdrawn", frame);
    });
}

/// `a` adds an area after the project's last; its row is selected, empty.
#[tokio::test]
async fn a_creates_an_area() {
    let store = MemStore::demo();
    let mut harness = htui_tree(store.clone()).await;
    harness.key("a");
    assert!(harness.render().contains("New area in htui"));
    type_text(&mut harness, "UI");
    harness.key("tab");
    type_text(&mut harness, "User interface");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("added area UI"), "{frame}");
    assert!(
        tree_cursor(&frame).contains("UI User interface (0)"),
        "{frame}"
    );
    let areas = store
        .requirement_areas(ids::PROJECT_HTUI)
        .await
        .expect("the memory store never fails");
    assert!(
        areas
            .iter()
            .any(|area| area.code == "UI" && area.position == 2),
        "{areas:?}"
    );
    insta::assert_snapshot!("new_area", frame);
}

/// MOD-39 review: an amend another session overtook answers stale; the form stays open at the
/// new head with its text, and a second save lands on it.
#[tokio::test]
async fn a_stale_amend_keeps_the_form() {
    let store = MemStore::demo();
    let mut harness = htui_tree(store.clone()).await;
    select(&mut harness, "R-ENT-1").await;
    harness.key("e");
    harness.key("end");
    type_text(&mut harness, " Mine.");
    for _ in 0..3 {
        harness.key("tab");
    }
    type_text(&mut harness, "ANA-2");

    // Someone else amends R-ENT-1 while the form is open.
    let patch = RequirementPatch {
        body: Some("Theirs.".to_owned()),
        rationale: None,
        priority: None,
        author_id: ids::USER,
        box_id: None,
        reason: "amended".to_owned(),
    };
    let update = store
        .amend_requirement(ids::REQ_ENT_1, 2, patch, ids::HTUI_ANA_2)
        .await
        .expect("the direct amend applies");
    assert!(matches!(update, RequirementUpdate::Updated(_)));

    harness.key("ctrl-s");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("now v3"), "{frame}");
    assert!(
        frame.contains("Amend R-ENT-1 (v3)"),
        "the form stays open: {frame}"
    );
    assert!(frame.contains("Mine."), "the text is kept: {frame}");

    harness.key("ctrl-s");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(frame.contains("amended R-ENT-1 to v4"), "{frame}");
    let head = htui_requirement(&store, "R-ENT-1").await;
    assert_eq!(head.version, 4);
    assert!(head.body.ends_with("Mine."), "{}", head.body);
}

// ---- R1 F4: the removed tab's key, zoom and focus cases, on the sub-tab ----------------------

/// `htui`'s tree over the demo with `file` as the keys file.
async fn htui_tree_with_keys(file: &str) -> Harness {
    let keys = htui::keys::load_str(file).expect("the keys load");
    let mut harness = Harness::over(MemStore::demo())
        .size(120, 40)
        .with_keys(keys)
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    register_all(harness.app());
    harness.drive_to_end().await;
    harness.key("1");
    harness.drive_to_end().await;
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("o");
    harness.drive_to_end().await;
    harness.key("l");
    harness.key("l");
    for _ in 0..2 {
        harness.key("j");
    }
    harness.drive_to_end().await;
    let _ = harness.render();
    harness.key("tab");
    harness.drive_to_end().await;
    harness
}

/// The panes after `keys`, a frame drawn before the first and after each as the app draws one,
/// so the shell's focus cycle reads the panes on screen.
async fn after(harness: &mut Harness, keys: &[&str]) -> String {
    harness.render();
    for key in keys {
        harness.key(key);
        harness.drive_to_end().await;
        harness.render();
    }
    harness.render()
}

/// MOD-67 M4 (the Requirements tab's, ported): `[requirements] amend = "E"` moves the amend to
/// `E`; `e` opens nothing and the hint names the new chord.
#[tokio::test]
async fn a_rebound_amend_amends_and_e_is_inert() {
    let mut harness = htui_tree_with_keys("version = 1\n[requirements]\namend = \"E\"\n").await;
    let frame = harness.render();
    assert!(frame.contains("E amend"), "{frame}");
    assert!(!frame.contains("e amend"), "{frame}");
    harness.key("e");
    assert!(
        !harness.render().contains("Amend R-ENT-1"),
        "`e` opens nothing: {}",
        harness.render()
    );
    harness.key("E");
    let frame = harness.render();
    assert!(frame.contains("Amend R-ENT-1 (v2)"), "{frame}");
}

/// MOD-67 M4 (the Requirements tab's, ported): a rebound `form.save` saves a mint, the form's
/// hint names it, and `ctrl-s` no longer saves.
#[tokio::test]
async fn a_rebound_save_saves_a_requirements_draft() {
    let mut harness = htui_tree_with_keys("version = 1\n[form]\nsave = \"f2\"\n").await;
    harness.key("g");
    harness.key("n");
    type_text(&mut harness, "Every item has a title.");
    let frame = harness.render();
    assert!(frame.contains("F2 save"), "{frame}");
    harness.key("ctrl-s");
    assert_eq!(harness.queued(), 0, "`ctrl-s` sends nothing");
    assert!(
        harness.render().contains("Every item has a title."),
        "the draft is kept"
    );
    harness.key("f2");
    harness.drive_to_end().await;
    assert!(harness.render().contains("minted R-ENT-3"));
}

/// MOD-67 M4 (the Requirements tab's, ported): `F1` opens the `?` box over a form and closes it;
/// the form keeps its text.
#[tokio::test]
async fn f1_opens_help_from_a_form_and_the_form_stays() {
    let mut harness = htui_tree(MemStore::demo()).await;
    harness.key("g");
    harness.key("n");
    type_text(&mut harness, "hello");
    harness.key("f1");
    assert!(harness.app().help_visible, "`F1` opens the box");
    let frame = harness.render();
    assert!(frame.contains("Requirements: "), "{frame}");
    assert!(frame.contains("Form: "), "{frame}");
    harness.key("f1");
    assert!(!harness.app().help_visible, "`F1` closes it");
    let frame = harness.render();
    assert!(frame.contains("New requirement in ENT"), "{frame}");
    assert!(frame.contains("hello"), "{frame}");
}

/// MOD-67 M4 (the Requirements tab's, ported): while a write is in flight the form swallows
/// plain keys and `form.save` says the write is in flight, sending nothing more.
#[tokio::test]
async fn a_write_in_flight_swallows_keys_but_save_says_so() {
    let mut harness = htui_tree(MemStore::demo()).await;
    harness.key("g");
    harness.key("n");
    type_text(&mut harness, "Body");
    harness.key("ctrl-s");
    assert_eq!(harness.queued(), 1, "the mint is in flight");
    harness.key("x");
    let frame = harness.render();
    assert!(!frame.contains("Bodyx"), "`x` was swallowed: {frame}");
    harness.key("ctrl-s");
    let frame = harness.render();
    assert!(frame.contains("is still in flight"), "{frame}");
    assert_eq!(harness.queued(), 1, "nothing more was sent");
}

/// MOD-115 M2 §7 (the Requirements tab's, ported): a form takes every key, so it is on screen
/// whichever pane is zoomed. With the list zoomed (the tree hidden), `a` draws the new-area form
/// over the list.
#[tokio::test]
async fn a_form_opened_with_the_list_zoomed_is_on_screen() {
    let mut harness = htui_tree(MemStore::demo()).await;
    let zoomed = after(&mut harness, &["tab", "z"]).await;
    assert!(!zoomed.contains("R-ENT-2"), "the tree is hidden:\n{zoomed}");
    let frame = after(&mut harness, &["a"]).await;
    assert!(
        frame.contains("New area in htui"),
        "the form is drawn:\n{frame}"
    );
}

/// R1 F4, MOD-115 M3 RV3 (the Requirements tab's, ported): with the list zoomed the tree is
/// hidden, and `/` draws it over the list while the filter is typed, the band and the tree on
/// screen and following it; applied, the tree is hidden again.
#[tokio::test]
async fn a_filter_typed_with_the_tree_hidden_is_on_screen() {
    let mut harness = htui_tree(MemStore::demo()).await;
    let zoomed = after(&mut harness, &["tab", "z"]).await;
    assert!(!zoomed.contains("R-ENT-2"), "the tree is hidden:\n{zoomed}");
    let frame = after(&mut harness, &["/", "S", "T", "O"]).await;
    assert!(
        frame.contains("/ STO"),
        "the band shows the filter typed:\n{frame}"
    );
    assert!(
        frame.contains("R-STO-1") && !frame.contains("R-ENT-2"),
        "the tree follows it:\n{frame}"
    );
    assert!(
        frame.contains("Enter apply"),
        "the filter's hints:\n{frame}"
    );
    let frame = after(&mut harness, &["enter"]).await;
    assert!(
        !frame.contains("R-STO-1"),
        "applied, the tree is hidden again:\n{frame}"
    );
}

/// A left click on the activity pane's first row inside its border, which focuses it whatever
/// holds the keys; a frame drawn after it.
async fn click_activity(harness: &mut Harness) {
    use crossterm::event::{MouseButton, MouseEventKind};
    let frame = harness.render();
    let row = frame
        .lines()
        .position(|line| line.contains("\u{2500} Activity \u{b7}"))
        .unwrap_or_else(|| panic!("the activity pane:\n{frame}"));
    let row = u16::try_from(row + 1).expect("on screen");
    harness.mouse(MouseEventKind::Down(MouseButton::Left), 4, row);
    harness.mouse(MouseEventKind::Up(MouseButton::Left), 4, row);
    harness.drive_to_end().await;
    harness.render();
}

/// MOD-115 M2 §7 (the Requirements tab's, ported): the new-area form stays on screen when a
/// click moves the focus to the activity pane, and `Esc` still closes it there.
#[tokio::test]
async fn a_form_stays_on_screen_when_a_click_focuses_the_activity_pane() {
    let mut harness = htui_tree(MemStore::demo()).await;
    let opened = after(&mut harness, &["p", "a"]).await;
    assert!(
        opened.contains("New area in htui"),
        "the form is open:\n{opened}"
    );
    click_activity(&mut harness).await;
    let frame = harness.render();
    assert!(
        frame.contains("New area in htui") && frame.contains("\u{2500} Activity \u{b7}"),
        "the form is drawn beside the activity pane:\n{frame}"
    );
    let closed = after(&mut harness, &["esc"]).await;
    assert!(
        !closed.contains("New area in htui"),
        "the form took `Esc`:\n{closed}"
    );
}

/// MOD-115 M2 §7, RV3 (the Requirements tab's, ported): the tree a filter narrows follows what
/// is typed while the activity pane has the focus.
#[tokio::test]
async fn the_tree_follows_the_filter_while_the_activity_pane_has_the_focus() {
    let mut harness = htui_tree(MemStore::demo()).await;
    after(&mut harness, &["p", "/"]).await;
    click_activity(&mut harness).await;
    let frame = harness.render();
    assert!(
        frame.contains("R-ENT-2") && frame.contains("\u{2500} Activity \u{b7}"),
        "the tree is drawn beside the activity pane:\n{frame}"
    );
    type_text(&mut harness, "STO");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("R-STO-1") && !frame.contains("R-ENT-2"),
        "and it follows the filter typed:\n{frame}"
    );
}

/// MOD-115 M3 RV3 (the Requirements tab's, ported): with `field.line_down` on `ctrl-n` the
/// shell hands the filter's field the canonical `Down`, which a one-line field passes on;
/// `ctrl-n` is that row's alone, so nothing else moves and the filter still takes what is typed.
#[tokio::test]
async fn a_rebound_field_chord_in_the_filter_is_only_that_row_s() {
    let mut harness = htui_tree_with_keys("version = 2\n[field]\nline_down = [\"ctrl-n\"]\n").await;
    let typed = after(&mut harness, &["/", "S", "T", "O"]).await;
    assert!(typed.contains("/ STO"), "the filter is typed: {typed}");
    harness.key("ctrl-n");
    harness.drive_to_end().await;
    assert_eq!(
        harness.render(),
        typed,
        "`ctrl-n` is `field.line_down`'s alone: nothing else moved"
    );
    harness.key("1");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("/ STO1"),
        "the filter is still open: {frame}"
    );
}

/// MOD-67 M4 (the Requirements tab's, ported): the filter's stack offers no `form.save`, so
/// `ctrl-s` there sends nothing and types nothing.
#[tokio::test]
async fn ctrl_s_on_the_filter_saves_nothing_and_types_nothing() {
    let mut harness = htui_tree(MemStore::demo()).await;
    harness.key("/");
    type_text(&mut harness, "ST");
    harness.key("ctrl-s");
    assert_eq!(harness.queued(), 0, "nothing was sent");
    let frame = harness.render();
    assert!(frame.contains("/ ST"), "{frame}");
    assert!(!frame.contains("/ STs"), "{frame}");
    assert!(frame.contains("Enter apply \u{b7} Esc clear"), "{frame}");
}

// ---- MOD-118 M2 T3: the graph view -----------------------------------------------------------

/// Whether the frame's hint row leads with the tree's key: the graph is drawn.
fn on_graph(frame: &str) -> bool {
    frame.contains("\u{2500}v tree \u{b7}")
}

/// D5, D8: on `agy`'s `↳ FIX-1` row `v` draws the graph (the cursor's card is `FIX-1`'s), and `v`
/// again is back on the very row it left, not on another row of `FIX-1`.
#[tokio::test]
async fn v_shows_the_graph_and_v_again_keeps_the_tree_cursor() {
    let mut harness = agy_tree(MemStore::demo(), 120).await;
    // R-DRV-1, its `↑ from`, R-DRV-1.1, then its `↳ FIX-1`.
    for _ in 0..3 {
        harness.key("j");
    }
    harness.drive_to_end().await;
    assert!(tree_cursor(&harness.render()).contains("FIX-1"));

    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(on_graph(&frame), "{frame}");
    // R1 F1: agy's whole graph fits the canvas, so it is drawn whole: `W-PLT-1` (titled
    // `@platform`) two ranks over `R-DRV-1.1` too.
    for text in [
        "\u{2500} @platform \u{2500}",
        "\u{25d0} W-PLT-1 ",
        "\u{25d0} R-DRV-1 ",
        "\u{25d0} R-DRV-1.1 ",
        "\u{25cb} FIX-1 ",
        "\u{25cb} R-DRV-1.2 ",
    ] {
        assert!(frame.contains(text), "`{text}`:\n{frame}");
    }
    assert!(detail_of(&frame, "R-DRV-1.1"), "the row's detail: {frame}");
    insta::assert_snapshot!("agy_graph_120", frame);

    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(!on_graph(&frame), "{frame}");
    assert!(tree_cursor(&frame).contains("FIX-1"), "{frame}");
}

/// D1: the workspace entry's graph: `W-PLT-1` over agy's `R-DRV-1` (titled `agy`) and its own
/// `W-PLT-1.1`.
#[tokio::test]
async fn the_workspace_graph_draws_its_split() {
    let mut harness = workspace_tree().await;
    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(on_graph(&frame), "{frame}");
    for text in [
        "\u{25d0} W-PLT-1 ",
        "\u{2500} agy \u{2500}",
        "\u{25d0} R-DRV-1 ",
        "\u{25cb} W-PLT-1.1 ",
    ] {
        assert!(frame.contains(text), "`{text}`:\n{frame}");
    }
    insta::assert_snapshot!("platform_graph_120", frame);
}

/// D7, D9: the split's node shows agy's `R-DRV-1` (R1 F2); `Enter` lands on it, still in the graph, and
/// `backspace` returns to the workspace's graph, whose cursor is still the `⇢` row.
#[tokio::test]
async fn enter_on_a_split_node_lands_on_the_project_requirement_and_back_returns_to_the_graph() {
    let mut harness = workspace_tree().await;
    harness.key("v");
    harness.key("j");
    harness.drive_to_end().await;
    // R1 F2: the `R-DRV-1` card's detail is its own, not the split's anchor `W-PLT-1`.
    assert!(
        detail_of(&harness.render(), "R-DRV-1"),
        "the card's requirement"
    );

    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(list_cursor(&frame).contains("agy"), "{frame}");
    assert!(on_graph(&frame), "still the graph: {frame}");
    assert!(detail_of(&frame, "R-DRV-1"), "{frame}");

    harness.key("backspace");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(list_cursor(&frame).contains("Platform"), "{frame}");
    assert!(on_graph(&frame), "back on the graph: {frame}");

    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        tree_cursor(&frame).contains("\u{21e2}"),
        "the split row: {frame}"
    );
}

/// D7, D9: `Enter` on the item's node opens it in the Backlog; `backspace` comes back to the
/// graph with its node selected.
#[tokio::test]
async fn enter_on_an_item_node_opens_it_and_back_returns_to_the_graph() {
    let mut harness = agy_tree(MemStore::demo(), 120).await;
    harness.key("v");
    // R-DRV-1, W-PLT-1, R-DRV-1.1, then FIX-1.
    for _ in 0..3 {
        harness.key("j");
    }
    harness.drive_to_end().await;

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
    assert!(on_graph(&frame), "{frame}");

    harness.key("v");
    harness.drive_to_end().await;
    assert!(tree_cursor(&harness.render()).contains("FIX-1"));
}

/// D4, D10: at 80 columns one card fits across; walking to `FIX-1` keeps its card whole on the
/// canvas.
#[tokio::test]
async fn the_graph_follows_the_cursor_at_80_columns() {
    let mut harness = agy_tree(MemStore::demo(), 80).await;
    harness.key("v");
    for _ in 0..3 {
        harness.key("j");
    }
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(on_graph(&frame), "{frame}");
    let card: Vec<&str> = frame
        .lines()
        .filter(|line| line.contains("\u{25cb} FIX-1 "))
        .collect();
    let [line] = card.as_slice() else {
        panic!("one `FIX-1` card line: {card:?}\n{frame}");
    };
    let (_, card) = line
        .split_once("\u{2502}\u{2502}")
        .unwrap_or_else(|| panic!("in the detail pane: {line}"));
    assert!(
        card.trim_start().starts_with('\u{2502}') && card.matches('\u{2502}').count() >= 3,
        "the card's both borders are on screen: {line}"
    );
    insta::assert_snapshot!("agy_graph_80", frame);
}

/// D10: Graphics' scope row holds no area: the graph says so, as the tree does.
#[tokio::test]
async fn a_graph_with_no_requirements_says_so() {
    let mut harness = on_platform(MemStore::demo(), 120, 40).await;
    harness.key("g");
    harness.key("l");
    harness.key("l");
    harness.drive_to_end().await;
    let _ = harness.render();
    harness.key("tab");
    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(list_cursor(&frame).contains("Graphics"), "{frame}");
    assert!(on_graph(&frame), "{frame}");
    assert!(frame.contains("No requirement areas here yet."), "{frame}");
}

/// D10: offline the graph keeps the legend's mirror sentence and the glyphs, from the mirror's
/// citation.
#[tokio::test]
async fn offline_the_graph_keeps_the_mirror_sentence() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(
        root.path(),
        "requirements-offline-graph",
        PgStore::schema_version(),
    )
    .await
    .expect("a fresh mirror");
    htui_store::testkit::seed_mirror(&cache, &fixtures::demo_data())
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
    harness.key("l");
    harness.settle().await;
    harness.key("v");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("offline: coverage from this box's"),
        "{frame}"
    );
    assert!(
        frame.contains("\u{25d0} W-PLT-1 "),
        "the glyphs stay, from the mirror's citation: {frame}"
    );
}

/// D10: the filter keeps the tree's rows in the graph: the match and its ancestor, not its
/// sibling.
#[tokio::test]
async fn the_filter_narrows_the_graph() {
    let mut harness = agy_tree(MemStore::demo(), 120).await;
    harness.key("v");
    harness.key("/");
    type_text(&mut harness, "halt request");
    harness.key("enter");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(on_graph(&frame), "{frame}");
    assert!(frame.contains("R-DRV-1.1 "), "{frame}");
    assert!(frame.contains("R-DRV-1 "), "its ancestor stays: {frame}");
    assert!(!frame.contains("R-DRV-1.2"), "{frame}");
}
