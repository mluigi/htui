//! The `filter` topic of `backlog`.

use super::*;

/// `f`, then `l` nine times to `done` on the Status row (`ItemState::ALL`'s attention order,
/// MOD-144; MOD-133 M2 E2 put `landing refused` and `landing` ahead of it), ticked with `space`.
const TICK_DONE: [&str; 11] = ["f", "l", "l", "l", "l", "l", "l", "l", "l", "l", "space"];

/// From the Status row, down to Tags and type `rust`.
const TYPE_RUST: [&str; 6] = ["down", "down", "r", "u", "s", "t"];

/// The list pane's title row: the frame line holding `Backlog (`.
fn list_title(frame: &str) -> &str {
    frame
        .lines()
        .find(|line| line.contains("Backlog ("))
        .expect("the list pane has a title")
}

/// The list pane's first row under its title: the summary band while a filter is applied
/// (MOD-115 M4 E4, D-13).
fn band(frame: &str) -> &str {
    frame
        .lines()
        .skip_while(|line| !line.contains("Backlog ("))
        .nth(1)
        .expect("the list pane has a row under its title")
}

/// D1, D2: a status filter reads only that status.
#[tokio::test]
async fn filtering_by_status_done_lists_only_done_items() {
    let mut harness = backlog().await;
    keys(&mut harness, &TICK_DONE).await;
    keys(&mut harness, &["enter"]).await;
    let frame = harness.render();
    assert!(
        list_title(&frame).contains("Backlog (2) ") && band(&frame).contains(" / status: done "),
        "{frame}"
    );
    assert!(frame.contains("Data model, box registry"), "{frame}");
    assert!(frame.contains("Prompt assembly survey"), "{frame}");
    assert!(!frame.contains("TUI scaffold"), "{frame}");
    assert_eq!(harness.app().status, None);
}

/// D1: a project filter reads only that project's items.
#[tokio::test]
async fn filtering_by_one_project_lists_only_its_items() {
    let mut harness = backlog().await;
    keys(&mut harness, &["f", "j", "space", "enter"]).await;
    let frame = harness.render();
    assert!(
        list_title(&frame).contains("Backlog (8) ") && band(&frame).contains(" / project: htui "),
        "{frame}"
    );
    assert!(!frame.contains("ACP transport upgrade"), "{frame}");
}

/// D3: the capability filter keeps the items whose required tags hold `rust`.
#[tokio::test]
async fn filtering_by_the_rust_tag_lists_only_rust_items() {
    let mut harness = backlog().await;
    keys(&mut harness, &["f"]).await;
    keys(&mut harness, &TYPE_RUST).await;
    keys(&mut harness, &["enter"]).await;
    let frame = harness.render();
    assert!(
        list_title(&frame).contains("Backlog (4) ") && band(&frame).contains(" / tags: rust "),
        "htui FEAT-1/2/3 and agy FEAT-1:\n{frame}"
    );
    assert!(
        frame.contains("ACP transport upgrade"),
        "agy FEAT-1:\n{frame}"
    );
    assert!(
        !frame.contains("Data model, box registry"),
        "untagged htui ANA-1 is gone:\n{frame}"
    );
}

/// D2: "ready here" is `MemStore::ready_items` for this box. The demo plus an open item needing
/// `cuda`, which the store-side half alone would keep (blueprint E1).
#[tokio::test]
async fn ready_here_lists_what_this_box_can_start() {
    let store = MemStore::demo();
    store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_HTUI,
            kind_id: ids::KIND_HTUI_FEAT,
            title: "needs a GPU toolchain".to_owned(),
            body: String::new(),
            required_tags: vec!["cuda".to_owned()],
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("the mint lands");
    let platform = Scope::from_workspace(&workspace("platform").await);
    let ready = store
        .ready_items(&platform, ids::BOX)
        .await
        .expect("the read is total");
    assert_eq!(ready.len(), 3, "htui ANA-2, agy FEAT-1 and agy FIX-1");

    let mut harness = backlog_over(store).await;
    assert!(
        harness.render().contains("needs a GPU toolchain"),
        "unfiltered, the cuda item is listed"
    );
    keys(
        &mut harness,
        &["f", "down", "down", "down", "space", "enter"],
    )
    .await;
    let frame = harness.render();
    assert!(
        list_title(&frame).contains(&format!("Backlog ({}) ", ready.len()))
            && band(&frame).contains(" / ready here "),
        "{frame}"
    );
    for item in &ready {
        let head: String = item.title.chars().take(20).collect();
        assert!(frame.contains(&head), "{} is listed:\n{frame}", item.key);
    }
    assert!(
        !frame.contains("needs a GPU toolchain"),
        "this box has no `cuda`:\n{frame}"
    );
    assert_eq!(harness.app().status, None);
}

/// MOD-44 M3 P46: "ready here" judges an item on its target box. An item needing `cuda`, which
/// this box lacks, names a probed `docker` target bound to a child box declaring `cuda`: it is
/// listed. Beside it, an item needing `cuda` with no target is not.
#[tokio::test]
async fn ready_here_lists_a_docker_item_only_its_child_can_start() {
    use htui_core::model::{BoxEdit, NewChildBox, NewTarget, TargetId, TargetKind};
    use htui_core::store::CasOutcome;

    let store = MemStore::demo();
    let target = store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "child docker".to_owned(),
            kind: TargetKind::Docker,
            locator: json!({}),
        })
        .await
        .expect("the target is created");
    let child = htui_core::model::BoxId::new();
    store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: "child-box".to_owned(),
            target: target.id,
        })
        .await
        .expect("the demo box takes a child");
    assert!(store.set_target_probed(target.id, Utc::now()));
    let declared = store
        .edit_box(
            child,
            0,
            BoxEdit {
                declared_tags: Some(vec!["cuda".to_owned()]),
                quirks: None,
                executor: None,
            },
        )
        .await
        .expect("the child accepts the edit");
    assert!(matches!(declared, CasOutcome::Applied(_)), "{declared:?}");
    for (title, target_id) in [
        ("cuda in a container", Some(target.id)),
        ("cuda on this box", None),
    ] {
        store
            .mint_item(NewItem {
                id: ItemId::new(),
                project_id: ids::PROJECT_HTUI,
                kind_id: ids::KIND_HTUI_FEAT,
                title: title.to_owned(),
                body: String::new(),
                required_tags: vec!["cuda".to_owned()],
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id,
                created_by: ids::USER,
                box_id: Some(ids::BOX),
            })
            .await
            .expect("the mint lands");
    }
    let platform = Scope::from_workspace(&workspace("platform").await);
    let ready = store
        .ready_items(&platform, ids::BOX)
        .await
        .expect("the read is total");
    assert_eq!(ready.len(), 3, "htui ANA-2, agy FEAT-1 and agy FIX-1");

    let mut harness = backlog_over(store).await;
    keys(
        &mut harness,
        &["f", "down", "down", "down", "space", "enter"],
    )
    .await;
    let frame = harness.render();
    assert!(
        list_title(&frame).contains(&format!("Backlog ({}) ", ready.len() + 1))
            && band(&frame).contains(" / ready here "),
        "{frame}"
    );
    assert!(
        frame.contains("cuda in a container"),
        "its child has `cuda`:\n{frame}"
    );
    assert!(
        !frame.contains("cuda on this box"),
        "this box has no `cuda`:\n{frame}"
    );
    assert_eq!(harness.app().status, None);
}

/// MOD-44 M3 P46, M3 review R1 E-C1: offline (no writer) "ready here" resolves no target and
/// judges every row on this box, as before P46. An item needing `cuda`, which this box lacks,
/// filed for a target other than this box's (an id the mirror holds no row for: offline nothing
/// reads it) is not listed, the chip reads as online, and `F` lists it again.
#[tokio::test]
async fn offline_ready_here_judges_a_docker_item_on_this_box() {
    let _keyring = htui_store::testkit::mock_keyring().await;
    let root = tempfile::tempdir().expect("a throwaway config root");
    let (mut harness, cache) = offline_backlog(root.path()).await;
    let mut item = htui_core::fixtures::demo_data()
        .items
        .into_iter()
        .find(|item| item.id == ids::HTUI_ANA_1)
        .expect("the demo holds ANA-1");
    item.id = ItemId::new();
    item.key_number = 99;
    item.key = "ANA-99".to_owned();
    item.title = "cuda in a container".to_owned();
    item.required_tags = vec!["cuda".to_owned()];
    seed_mirror_items(&cache, std::slice::from_ref(&item)).await;
    sqlx::query("UPDATE item SET target_id = ? WHERE id = ?")
        .bind(htui_core::model::TargetId::new().to_string())
        .bind(item.id.to_string())
        .execute(cache.pool())
        .await
        .expect("the item names a target");

    keys(
        &mut harness,
        &["f", "down", "down", "down", "space", "enter"],
    )
    .await;
    let frame = harness.render();
    assert!(band(&frame).contains(" / ready here "), "{frame}");
    assert!(
        !frame.contains("cuda in a container"),
        "judged on this box, which has no `cuda`:\n{frame}"
    );
    harness.app().status = None;
    keys(&mut harness, &["F"]).await;
    assert!(
        harness.render().contains("cuda in a container"),
        "the mirror holds it"
    );
}

/// D5: `F` restores the whole list and its plain title.
#[tokio::test]
async fn shift_f_restores_the_whole_list() {
    let mut harness = backlog().await;
    keys(&mut harness, &TICK_DONE).await;
    keys(&mut harness, &["enter"]).await;
    assert!(band(&harness.render()).contains(" / status: done "));
    keys(&mut harness, &["F"]).await;
    let frame = harness.render();
    let title = list_title(&frame);
    assert!(title.contains("Backlog (11) "), "{frame}");
    assert!(
        !band(&frame).contains(" / "),
        "no summary band without a filter:\n{frame}"
    );
    assert!(frame.contains("TUI scaffold"), "{frame}");
}

/// Blueprint E4: `f` and `F` are on the Backlog's help line, next to `m` (MOD-67 M5 PA-3: the
/// `?` box).
#[tokio::test]
async fn f_and_shift_f_are_on_the_backlog_help_line() {
    let mut harness = Harness::demo();
    htui::app::register_all(harness.app());
    harness.key("?");
    let help = harness.render();
    assert!(help.contains("f filter"), "{help}");
    assert!(help.contains("F clear filter"), "{help}");
}

/// D1: the open form at the bottom of the list pane, `done` ticked and `rust` typed, nothing
/// applied yet: the title is still the whole list's.
#[tokio::test]
async fn the_filter_form_renders_in_the_list_pane() {
    let mut harness = backlog().await;
    keys(&mut harness, &TICK_DONE).await;
    keys(&mut harness, &TYPE_RUST).await;
    let frame = harness.render();
    assert!(list_title(&frame).contains("Backlog (11) "), "{frame}");
    assert!(frame.contains("Filter"), "{frame}");
    assert!(frame.contains("[x] done"), "{frame}");
    assert!(frame.contains("\u{258c}tags      rust"), "{frame}");
    insta::assert_snapshot!("filter_form", frame);
}

/// D5: a filtered list names its filter in the title; the cursor lands on its first item.
#[tokio::test]
async fn the_filtered_list_names_its_filter() {
    let mut harness = backlog().await;
    keys(&mut harness, &TICK_DONE).await;
    keys(&mut harness, &["enter"]).await;
    let frame = harness.render();
    assert!(
        list_title(&frame).contains("\u{256d}\u{2500} Backlog (2) ")
            && band(&frame).contains(" / status: done "),
        "{frame}"
    );
    assert!(on_item(&frame, "ANA-1"), "{frame}");
    insta::assert_snapshot!("filtered_list", frame);
}

/// D5, blueprint E3: a filter nothing matches says so, even though the project headers remain.
#[tokio::test]
async fn a_filter_nothing_matches_says_so() {
    let mut harness = backlog().await;
    keys(&mut harness, &TICK_DONE).await;
    keys(&mut harness, &TYPE_RUST).await;
    keys(&mut harness, &["enter"]).await;
    let frame = harness.render();
    assert!(frame.contains("No items match the filter."), "{frame}");
    // MOD-115 M4 RV, repair 2: no item row is there for the list's motion to choose, so the
    // detail's no-item state names none; the list's own step clears the filter.
    assert!(frame.contains("No item selected."), "{frame}");
    assert!(frame.contains("a chosen item shows here"), "{frame}");
    assert!(!frame.contains("chooses one"), "{frame}");
    insta::assert_snapshot!("filter_no_match", frame);
}

/// The activity pane's title row: `─ Activity · <filter>`.
fn activity_title(frame: &str) -> String {
    frame
        .lines()
        .find(|line| line.contains("\u{2500} Activity \u{b7}"))
        .unwrap_or_else(|| panic!("the activity pane:\n{frame}"))
        .to_owned()
}

/// A left click on the activity pane's first row inside its border, which focuses it (the
/// shell's mouse, MOD-115 M2 §7) whatever holds the keys.
async fn click_activity(harness: &mut Harness) {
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

/// MOD-115 M2 §7 (T7 repair), MOD-122 M3 D10: the filter form takes every key, so it stays on
/// screen when a click moves the focus to the activity pane, and `Esc` still closes it there.
///
/// It once opened the form with `f` while the activity pane was zoomed. `f` no longer gets there:
/// the focused activity pane holds the keys, so `f` is the panel's filter (pinned below), and once
/// the form is open it takes the zoom key too. A form whose data comes back after the zoom does
/// (the item form, pinned by
/// `an_item_form_whose_data_returns_after_the_activity_zoom_is_drawn_over_it`); this pins the
/// filter's nearest state: the form open, the focus on the activity pane beside it.
#[tokio::test]
async fn the_filter_stays_on_screen_when_a_click_focuses_the_activity_pane() {
    let mut harness = backlog().await;
    press(&mut harness, &["f"]).await;
    let open = harness.render();
    assert!(
        open.contains("\u{256d}\u{2500} Filter "),
        "the form is open:\n{open}"
    );
    click_activity(&mut harness).await;
    let frame = harness.render();
    assert!(
        frame.contains("\u{256d}\u{2500} Filter ") && frame.contains("\u{2500} Activity \u{b7}"),
        "the form is drawn beside the activity pane:\n{frame}"
    );
    press(&mut harness, &["esc"]).await;
    let closed = harness.render();
    assert!(
        !closed.contains("\u{256d}\u{2500} Filter "),
        "the form took `Esc`:\n{closed}"
    );
    assert!(
        closed.contains("Enter open \u{b7} f filter"),
        "the click had focused the activity pane, which has the keys once the form closes:\n{closed}"
    );
}

/// MOD-115 M2 §7, RV3 (review M3): the filter form takes the bottom of the list it filters, and
/// that list is drawn above it, not a blank body, while the activity pane has the focus.
///
/// It once pinned this with the activity pane zoomed; with the form open the zoom key is the
/// form's, so it pins the filter's nearest state: the focus moved to the activity pane by a
/// click. (A zoomed pane under a form is reachable through a form whose data returns late:
/// `an_item_form_whose_data_returns_after_the_activity_zoom_is_drawn_over_it`.)
#[tokio::test]
async fn the_list_is_drawn_above_the_filter_while_the_activity_pane_has_the_focus() {
    let mut harness = backlog().await;
    press(&mut harness, &["f"]).await;
    click_activity(&mut harness).await;
    let frame = harness.render();
    let lines: Vec<&str> = frame.lines().collect();
    let form = lines
        .iter()
        .position(|line| line.contains("\u{256d}\u{2500} Filter "))
        .unwrap_or_else(|| panic!("the form is drawn:\n{frame}"));
    let list = lines
        .iter()
        .position(|line| line.contains("htui"))
        .unwrap_or_else(|| panic!("the list is drawn:\n{frame}"));
    assert!(list < form, "the list is above the form:\n{frame}");
    assert!(
        frame.contains("\u{2500} Activity \u{b7}"),
        "the activity pane is shown:\n{frame}"
    );
}

/// MOD-122 M3 D10 (blueprint F8): with the activity pane focused, the Backlog's filter key is the
/// panel's: `f` cycles the panel's filter (`activity.filter`), and the tab's filter form does not
/// open.
#[tokio::test]
async fn f_in_the_focused_activity_pane_cycles_its_filter_not_the_backlogs() {
    let mut harness = backlog().await;
    // The pane key moves the focus among the panes the last frame drew.
    harness.render();
    press(&mut harness, &["tab", "tab"]).await;
    let focused = harness.render();
    assert!(
        focused.contains("Enter open \u{b7} f filter"),
        "the activity pane is focused:\n{focused}"
    );
    assert!(
        activity_title(&focused).contains("all workspaces"),
        "{focused}"
    );
    press(&mut harness, &["f"]).await;
    let frame = harness.render();
    let title = activity_title(&frame);
    assert!(
        title.contains("Activity \u{b7} needs you"),
        "the panel's filter moved: {title}"
    );
    assert!(
        !frame.contains("\u{256d}\u{2500} Filter "),
        "the Backlog's filter form did not open:\n{frame}"
    );
}
