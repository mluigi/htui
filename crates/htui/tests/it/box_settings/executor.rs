//! The `executor` topic of `box_settings`.

use super::*;

/// MOD-41 plan D10: the detail pane shows the selected box's executor: `tui` when the key is
/// missing, `worker` as written, and an unknown value as its text.
#[tokio::test]
async fn the_boxes_section_shows_each_box_s_executor() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes_one_worker()).await).await;

    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&host_row("DESKTOP-HTUI (this box)")),
        "{frame}"
    );
    assert!(
        frame.contains(&executor_row("tui")),
        "a box without the key is a TUI box: {frame}"
    );

    bench.key(&mut section, "k");
    let frame = bench.render_section(&section, 100);
    assert!(frame.contains(&host_row("SECOND-BOX")), "{frame}");
    assert!(
        frame.contains(&executor_row("worker")),
        "the planted worker box: {frame}"
    );

    let mut snapshot = snap_of(MemStore::demo()).await;
    snapshot.boxes[0].row.settings = json!({ "executor": "container" });
    let (bench, section) = bench_with(&snapshot).await;
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains(&executor_row("container")),
        "an unknown executor shows its text: {frame}"
    );
}

/// MOD-41 plan D10: `w` asks first and writes nothing; `y` sends the executor alone against the
/// row's token, and the reply to it closes the confirmation; `n` and `Esc` send nothing.
#[tokio::test]
async fn w_flips_the_executor_after_confirmation() {
    let (bench, mut section) = bench_with(&demo_at_version(3).await).await;

    assert_eq!(bench.key(&mut section, "w"), Handled::Consumed);
    assert!(section.captures_input(), "the confirmation takes the keys");
    assert!(requests(&bench).is_empty(), "`w` alone writes nothing");
    let frame = bench.render_section(&section, 100);
    assert!(
        words(&frame).contains("executor of `DESKTOP-HTUI`: `tui` \u{2192} `worker`?"),
        "{frame}"
    );
    let hint = bench.key_hint(&section);
    assert!(hint.contains("y write \u{b7} n/Esc cancel"), "{hint}");

    assert_eq!(bench.key(&mut section, "y"), Handled::Consumed);
    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 3, "the row's edit_version");
    assert_eq!(
        edit,
        BoxEdit {
            executor: Some(Executor::Worker),
            ..BoxEdit::default()
        },
        "the executor alone"
    );
    feed(&bench, &mut section, &demo_at_version(4).await);
    assert!(
        !section.captures_input(),
        "the reply to the write closes the confirmation"
    );

    for cancel in ["n", "esc"] {
        let (bench, mut section) = bench_with(&demo_at_version(3).await).await;
        bench.key(&mut section, "w");
        assert_eq!(bench.key(&mut section, cancel), Handled::Consumed);
        assert!(!section.captures_input(), "`{cancel}` returns to browse");
        assert!(requests(&bench).is_empty(), "`{cancel}` sends nothing");
    }
}

/// MOD-41 blueprint F-35: `edit_box` refuses an unknown executor, so from `worker` or from any
/// value this build does not know, `w` proposes `tui`, the default.
#[tokio::test]
async fn w_from_worker_or_an_unknown_executor_proposes_tui() {
    for settings in [
        json!({ "executor": "worker" }),
        json!({ "executor": "container" }),
        json!({ "executor": 7 }),
    ] {
        let mut snapshot = snap_of(MemStore::demo()).await;
        snapshot.boxes[0].row.settings = settings.clone();
        let (bench, mut section) = bench_with(&snapshot).await;

        bench.key(&mut section, "w");
        let frame = bench.render_section(&section, 100);
        assert!(
            words(&frame).contains("\u{2192} `tui`? The TUI walks this box's runs again."),
            "{settings}: {frame}"
        );
        bench.key(&mut section, "y");
        let (_, _, edit) = only_edit(&requests(&bench));
        assert_eq!(
            edit.executor,
            Some(Executor::Tui),
            "{settings} flips to tui"
        );
    }
}

/// MOD-41 plan D10, D48: a spent token keeps the confirmation open with the current row's token
/// and the stale notice, which names `y` as the retry; `y` retries against the new token.
#[tokio::test]
async fn a_stale_executor_edit_says_so() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "w");
    bench.key(&mut section, "y");
    only_edit(&requests(&bench));
    bench.reply(
        &mut section,
        &StoreReply::BoxesStale(Box::new(demo_at_version(5).await)),
    );

    assert!(section.captures_input(), "the confirmation stays open");
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("changed elsewhere since you opened it"),
        "{frame}"
    );
    assert!(frame.contains("y retries"), "{frame}");
    assert!(!frame.contains("Enter retries"), "{frame}");

    bench.key(&mut section, "y");
    let (box_id, expected, edit) = only_edit(&requests(&bench));
    assert_eq!(box_id, ids::BOX);
    assert_eq!(expected, 5, "the current row's token");
    assert_eq!(edit.executor, Some(Executor::Worker));
}

/// MOD-41 plan D10, D48: a plain read that drops the flip's own box moves the selection, but the
/// confirmation still names the box `y` writes to, never the newly selected one.
#[tokio::test]
async fn the_executor_confirmation_names_its_own_box_after_it_leaves_the_list() {
    let (bench, mut section) = bench_with(&snap_of(two_boxes_one_worker()).await).await;

    bench.key(&mut section, "k");
    bench.key(&mut section, "w");
    feed(&bench, &mut section, &snap_of(MemStore::demo()).await);

    let frame = words(&bench.render_section(&section, 100));
    assert!(
        frame.contains("executor of `SECOND-BOX`: `worker` \u{2192} `tui`?"),
        "{frame}"
    );
    assert!(!frame.contains("executor of `DESKTOP-HTUI`"), "{frame}");

    bench.key(&mut section, "y");
    let (box_id, _, edit) = only_edit(&requests(&bench));
    assert_eq!(
        box_id,
        BoxId::from_uuid(Uuid::from_u128(1)),
        "the flip's own box"
    );
    assert_eq!(edit.executor, Some(Executor::Tui));
}

/// MOD-41 plan D10: `w` over a save in flight opens nothing and says so, like `t` and `e`.
#[tokio::test]
async fn w_while_a_save_is_in_flight_opens_nothing() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "t");
    type_at(&bench, &mut section, ", vulkan");
    bench.key(&mut section, "enter");
    only_edit(&requests(&bench));
    bench.key(&mut section, "esc");
    assert_eq!(bench.key(&mut section, "w"), Handled::Consumed);

    assert!(!section.captures_input(), "no confirmation opened");
    assert!(requests(&bench).is_empty());
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("still saving the box \u{2014} wait for the store's answer"),
        "{frame}"
    );
}

/// MOD-41 plan D10: `w` shadows the global `w` (the Workspaces tab since MOD-116 M1) only over a
/// listed box. Before the first read, over a refused read and over an empty list it passes, so
/// `w` still reaches the Workspaces tab.
#[tokio::test]
async fn w_passes_to_the_workspaces_tab_with_no_box_to_act_on() {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    assert_eq!(bench.key(&mut section, "w"), Handled::Pass, "not read yet");

    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;
    bench.reply(
        &mut section,
        &StoreReply::Failed {
            request: "boxes",
            message: "store unreachable".to_owned(),
        },
    );
    assert_eq!(
        bench.key(&mut section, "w"),
        Handled::Pass,
        "a refused read"
    );
    assert!(!section.captures_input());

    let mut empty = snap_of(MemStore::demo()).await;
    empty.boxes.clear();
    let (bench, mut section) = bench_with(&empty).await;
    let frame = bench.render_section(&section, 100);
    assert!(
        frame.contains("no box is registered for this user yet"),
        "{frame}"
    );
    assert_eq!(bench.key(&mut section, "w"), Handled::Pass, "an empty list");
    assert!(!section.captures_input());
    assert!(requests(&bench).is_empty());
}

/// MOD-41 plan D10: a `CONTROL` chord passes through the confirmation, so `ctrl-c` still quits.
#[tokio::test]
async fn ctrl_c_passes_through_the_executor_confirmation() {
    let (bench, mut section) = bench_with(&snap_of(MemStore::demo()).await).await;

    bench.key(&mut section, "w");
    assert_eq!(bench.key(&mut section, "ctrl-c"), Handled::Pass);
    assert!(section.captures_input(), "the confirmation is still open");
}
