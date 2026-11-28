//! The `list` topic of `backlog`.

use super::*;

#[tokio::test]
async fn the_list_groups_the_two_project_workspace_by_project() {
    let mut harness = backlog().await;
    let frame = harness.render();
    assert!(frame.contains("htui"), "the first project header");
    assert!(frame.contains("agy"), "the second project header");
    assert!(
        frame.contains("\u{26a0} needs you") && !frame.contains("awaiting_approval"),
        "every state renders as its mark, never its raw name (MOD-144)"
    );
    insta::assert_snapshot!("list_grouped", frame);
}

/// MOD-81, MOD-115 M4 E4: the list and the detail at 80 columns. The status column is sized for
/// the marks, so the titles keep their room; the detail keeps `KEY · title` first, its chips
/// windowed after it.
#[tokio::test]
async fn the_list_and_the_detail_at_80_columns() {
    let mut harness = backlog_at(80, 24).await;
    down(&mut harness, TO_FEAT_1).await;
    let frame = harness.render();
    assert!(
        frame.contains("\u{25d0} running    TUI scaffold"),
        "{frame}"
    );
    assert!(frame.contains("\u{26a0} needs you"), "{frame}");
    assert!(
        frame.contains("\u{256d}\u{2500} FEAT-1 \u{b7} TUI scaffold "),
        "{frame}"
    );
    insta::assert_snapshot!("list_80", frame);
}

#[tokio::test]
async fn enter_folds_and_unfolds_a_project_group() {
    let mut harness = backlog().await;
    harness.key("k");
    harness.drive_to_end().await;
    harness.key("enter");
    harness.drive_to_end().await;
    let folded = harness.render();
    assert!(
        !folded.contains("TUI scaffold"),
        "the folded group hides its items"
    );
    assert!(folded.contains("agy"), "the other group is untouched");
    insta::assert_snapshot!("list_folded", folded);

    harness.key("enter");
    harness.drive_to_end().await;
    assert!(
        harness.render().contains("TUI scaffold"),
        "Enter unfolds it again"
    );
}

/// `WS-1` minted on Platform's scope row in `store` (MOD-147 M3).
async fn mint_ws_1(store: &MemStore) -> ItemId {
    let item = store
        .mint_item(NewItem {
            id: ItemId::new(),
            project_id: ids::PROJECT_SCOPE_PLATFORM,
            kind_id: ids::KIND_SCOPE_PLATFORM_WS,
            title: "Spans the workspace".to_owned(),
            body: String::new(),
            required_tags: Vec::new(),
            touched_paths: Vec::new(),
            priority: 0,
            step_graph_id: None,
            target_id: None,
            created_by: ids::USER,
            box_id: Some(ids::BOX),
        })
        .await
        .expect("mint WS-1 on the scope row");
    assert_eq!(item.key, "WS-1");
    item.id
}

/// The index of the one list-pane line holding `text` (left of the `││` between the panes).
fn line_of(frame: &str, text: &str) -> usize {
    let at: Vec<usize> = frame
        .lines()
        .enumerate()
        .filter(|(_, line)| {
            line.split_once("\u{2502}\u{2502}")
                .is_some_and(|(list, _)| list.contains(text))
        })
        .map(|(index, _)| index)
        .collect();
    match at.as_slice() {
        [index] => *index,
        _ => panic!("expected one line holding {text:?}, got {at:?}:\n{frame}"),
    }
}

/// MOD-147 M3 D1, D3: the workspace's own items list first, under a group titled with the
/// workspace's name; the cursor arrives on `WS-1`. The header folds and unfolds, and the fold
/// survives a refresh's `Items` reply.
#[tokio::test]
async fn the_workspace_group_lists_first_and_folds() {
    let store = MemStore::demo();
    mint_ws_1(&store).await;
    let mut harness = backlog_over(store.clone()).await;
    let frame = harness.render();
    let header = line_of(&frame, "\u{25be} Platform (1)");
    let item = line_of(&frame, "Spans the workspace");
    assert!(
        header < item && item < line_of(&frame, "\u{25be} htui (8)"),
        "{frame}"
    );
    assert!(on_item(&frame, "WS-1"), "{frame}");

    harness.key("k");
    harness.key("enter");
    harness.drive_to_end().await;
    for _ in 0..4 {
        harness.app().update(Action::Tick);
    }
    harness.drive_to_end().await;
    let folded = harness.render();
    assert!(folded.contains("\u{25b8} Platform (1)"), "{folded}");
    assert!(!folded.contains("Spans the workspace"), "{folded}");

    harness.key("enter");
    harness.drive_to_end().await;
    assert!(harness.render().contains("Spans the workspace"));
}

/// MOD-147 M3 D3: a workspace with no item of its own draws its group empty, above the members.
#[tokio::test]
async fn an_empty_workspace_group_is_drawn_above_the_members() {
    let mut harness = backlog().await;
    let frame = harness.render();
    assert!(
        line_of(&frame, "\u{25be} Platform (0)") < line_of(&frame, "\u{25be} htui (8)"),
        "{frame}"
    );
    assert!(
        on_item(&frame, "ANA-1"),
        "the cursor still arrives on the first item"
    );
}

/// MOD-147 M3 D3: a reveal of a workspace item, its group folded, unfolds it and lands on it.
#[tokio::test]
async fn a_reveal_lands_on_a_workspace_item() {
    let store = MemStore::demo();
    let ws_1 = mint_ws_1(&store).await;
    let mut harness = backlog_over(store.clone()).await;
    harness.app().reveal_tabs = vec![(RevealKind::Item, BacklogTab::ID)];
    harness.key("k");
    harness.key("enter");
    down(&mut harness, TO_FEAT_1).await;
    assert!(!harness.render().contains("Spans the workspace"));
    harness
        .app()
        .update(Action::Reveal(htui::app::RevealTarget::Item {
            id: ws_1,
            key: "WS-1".to_owned(),
        }));
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(on_item(&frame, "WS-1"), "{frame}");
    assert!(frame.contains("Spans the workspace"), "{frame}");
    assert_eq!(harness.app().status, None);
}

#[tokio::test]
async fn j_k_g_and_shift_g_move_the_selection() {
    let mut harness = backlog().await;
    assert!(
        on_item(&harness.render(), "ANA-1"),
        "the first item is selected on arrival"
    );

    down(&mut harness, TO_FEAT_1).await;
    assert!(on_item(&harness.render(), "FEAT-1"), "three rows down");

    harness.key("k");
    harness.drive_to_end().await;
    assert!(on_item(&harness.render(), "CLEAN-1"), "one row back up");

    harness.key("G");
    harness.drive_to_end().await;
    let last = harness.render();
    assert!(
        on_item(&last, "FIX-1"),
        "G lands on the last row: agy FIX-1"
    );
    insta::assert_snapshot!("list_last_row", last);

    harness.key("g");
    harness.drive_to_end().await;
    let first = harness.render();
    assert!(
        on_item(&first, "Detail") && first.contains("No item selected"),
        "g lands on the first project header, which has no detail"
    );
}

/// Laid out `ide` ([`backlog_ide`]): the default layout's detail pane is too short for the body
/// and the prompt's table, the frames' subject.
#[tokio::test]
async fn the_six_sub_tabs_render_the_selected_item() {
    for (steps, name) in [
        (0, "detail_body"),
        (1, "detail_runs"),
        (2, "detail_graph"),
        (3, "detail_documents"),
        (4, "detail_notes"),
        // The sixth is MOD-2 milestone 9's preview (plan D102), assembled by a task the runtime
        // spawned. Clipped to the pane's 43 columns here; `prompt_preview.rs` renders it wide
        // enough to read and asserts its bytes.
        (5, "detail_prompt"),
    ] {
        let mut harness = backlog_ide().await;
        down(&mut harness, TO_FEAT_1).await;
        sub_tab(&mut harness, steps);
        insta::assert_snapshot!(name, harness.render());
    }
}

#[tokio::test]
async fn every_sub_tab_says_so_when_it_has_nothing() {
    for (steps, name) in [
        (0, "empty_body"),
        (1, "empty_runs"),
        (2, "empty_graph"),
        (3, "empty_documents"),
        (4, "empty_notes"),
        // Not the Prompt sub-tab: htui `ANA-2` has no document and no link, but it still *has* a
        // prompt — that is the whole point of the preview — so "this item has nothing" is not a
        // state it can be in. Its own empty state is the next case.
    ] {
        let mut harness = backlog().await;
        down(&mut harness, TO_ANA_2).await;
        sub_tab(&mut harness, steps);
        let frame = harness.render();
        assert!(
            on_item(&frame, "ANA-2"),
            "the empty cases all sit on htui ANA-2"
        );
        assert!(
            frame.contains("No "),
            "an empty sub-tab renders a message, never a blank pane (plan D11)"
        );
        insta::assert_snapshot!(name, frame);
    }
}

#[tokio::test]
async fn the_prompt_sub_tab_says_so_with_no_item_selected() {
    // The Prompt sub-tab's empty state is not "this item has no rows" — every item has a prompt —
    // but "there is no item": the cursor is on a project header. Plan D11 all the same, a message
    // and never a blank pane.
    let mut harness = backlog().await;
    harness.key("g");
    harness.drive_to_end().await;
    sub_tab(&mut harness, 5);
    let frame = harness.render();
    assert!(
        on_item(&frame, "Detail") && frame.contains("No item selected"),
        "g lands on the first project header:\n{frame}"
    );
    insta::assert_snapshot!("empty_prompt", frame);
}

#[tokio::test]
async fn h_and_l_cycle_the_sub_tabs_both_ways() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    harness.key("h");
    assert!(
        harness.render().contains("R-STO-1 addresses v1"),
        "h from Body wraps around to Reqs, the seventh since MOD-39 (blueprint F-5)"
    );
    harness.key("h");
    assert!(
        harness.render().contains("digest"),
        "a second h lands on Prompt, the sixth since MOD-2 milestone 9"
    );
    harness.key("l");
    harness.key("]");
    assert!(
        harness
            .render()
            .contains("Stand up the terminal application"),
        "] wraps forward to Body again"
    );
    harness.key("l");
    assert!(harness.render().contains("manual"), "l lands on Runs");
    harness.key("[");
    assert!(
        harness
            .render()
            .contains("Stand up the terminal application"),
        "[ goes back to Body"
    );
}

/// MOD-14 D8: `m` opens the Graph from the Backlog's own act, listed in the `?` box next to the
/// `Enter` miss it mirrors (MOD-67 M5 PA-3: the box reads the focused pane's stack, not a legacy
/// keymap row).
#[tokio::test]
async fn m_is_on_the_backlog_help_line() {
    let mut harness = Harness::demo();
    htui::app::register_all(harness.app());
    harness.key("?");
    let help = harness.render();
    assert!(help.contains("m open graph"), "{help}");
    assert!(help.contains("Enter replay step"), "{help}");
}

// ---------------------------------------------------------------------------------------------
// The Reqs sub-tab (MOD-39 PRD D3, D4; plan P12; blueprint §5).
// ---------------------------------------------------------------------------------------------

/// Steps right of Body to the Reqs sub-tab, registered after Prompt.
const TO_REQS: usize = 6;

/// Rows down to htui `CLEAN-1`, the item that cites no requirement.
const TO_CLEAN_1: usize = 2;

/// On htui `FEAT-1`'s Reqs sub-tab, `c` opens the picker over htui's active requirements but
/// `R-STO-1`, which `FEAT-1` already addresses, and `j` puts its cursor on `R-ENT-2`, the second:
/// the harness and the frame at the Pick stage.
async fn picking_r_ent_2() -> (Harness, String) {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    sub_tab(&mut harness, TO_REQS);
    harness.key("c");
    harness.drive_to_end().await;
    harness.key("j");
    let frame = harness.render();
    (harness, frame)
}

/// [`picking_r_ent_2`], then `Enter` picks it and `a` cites it as `addresses`.
async fn cited_r_ent_2() -> Harness {
    let (mut harness, _) = picking_r_ent_2().await;
    harness.key("enter");
    harness.key("a");
    harness.drive_to_end().await;
    harness
}

/// PRD D3: the arrival row `ANA-1` cites `R-ENT-1` at v1, and `ANA-2` amended it to v2 since, so
/// the citation is the demo's one suspect citation.
#[tokio::test]
async fn the_reqs_sub_tab_shows_ana_1_s_suspect_citation() {
    let mut harness = backlog().await;
    sub_tab(&mut harness, TO_REQS);
    let frame = harness.render();
    assert!(on_item(&frame, "ANA-1"), "the arrival row:\n{frame}");
    assert!(
        frame.contains("R-ENT-1 addresses v1 ! suspect"),
        "the citation, its stamp and the marker:\n{frame}"
    );
    assert!(
        frame.contains("Every item has a stable key"),
        "the requirement's first line under it:\n{frame}"
    );
    insta::assert_snapshot!("detail_reqs", frame);
}

/// Plan P9: `r` re-stamps the suspect citation at the requirement's current version.
#[tokio::test]
async fn r_reconfirms_the_suspect_citation() {
    let mut harness = backlog().await;
    sub_tab(&mut harness, TO_REQS);
    harness.key("r");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert_eq!(harness.app().status, None, "the re-confirm applied");
    assert!(
        frame.contains("R-ENT-1 addresses v2"),
        "stamped at v2:\n{frame}"
    );
    assert!(
        !frame.contains("! suspect"),
        "and no longer suspect:\n{frame}"
    );
    insta::assert_snapshot!("detail_reqs_reconfirmed", frame);
}

/// PRD D4: `c` offers the active requirements of the item's own project that it does not cite
/// yet, `Enter` picks one and `a` cites it as `addresses`; the list cursor never moves while the
/// picker captures, and lands on the new citation once it is made.
#[tokio::test]
async fn c_cites_a_requirement_of_the_item_s_project() {
    let (mut harness, picker) = picking_r_ent_2().await;
    assert!(
        on_item(&picker, "FEAT-1"),
        "the list cursor stayed:\n{picker}"
    );
    assert!(
        picker.contains("\u{258c} R-ENT-2 later An item may carry"),
        "the picker's cursor is on R-ENT-2:\n{picker}"
    );
    assert!(
        !picker.contains("R-STO-1 must"),
        "R-STO-1, already cited, is not offered:\n{picker}"
    );
    insta::assert_snapshot!("detail_reqs_cite_picker", picker);

    harness.key("enter");
    harness.key("a");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert_eq!(harness.app().status, None, "the cite applied");
    assert!(
        frame.contains("\u{258c} R-ENT-2 addresses v1"),
        "the new citation, under the cursor:\n{frame}"
    );
    assert!(
        frame.contains("R-STO-1 addresses v1"),
        "next to the one FEAT-1 already had:\n{frame}"
    );
}

/// Plan P9: `u` asks, `y` uncites; the row is gone.
#[tokio::test]
async fn u_then_y_uncites() {
    let mut harness = cited_r_ent_2().await;
    assert!(
        harness.render().contains("\u{258c} R-ENT-2 addresses v1"),
        "the new citation is under the cursor"
    );
    harness.key("u");
    let asking = harness.render();
    assert!(
        asking.contains("uncite R-ENT-2 (addresses)?"),
        "`u` asks first:\n{asking}"
    );
    harness.key("y");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert_eq!(harness.app().status, None, "the uncite applied");
    assert!(!frame.contains("R-ENT-2"), "the citation is gone:\n{frame}");
    assert!(
        frame.contains("R-STO-1 addresses v1"),
        "and the other one stays:\n{frame}"
    );
}

/// Plan P9: `ANA-2`'s `amends` citation records a decision, so `u` answers the status line and
/// asks nothing.
#[tokio::test]
async fn u_on_an_amends_citation_is_answered_on_the_status_line() {
    let mut harness = backlog().await;
    down(&mut harness, TO_ANA_2).await;
    sub_tab(&mut harness, TO_REQS);
    harness.key("u");
    harness.drive_to_end().await;
    assert_eq!(
        harness.app().status,
        Some(decision_citation_stays(CitationKind::Amends))
    );
    let frame = harness.render();
    assert!(
        frame.contains("R-ENT-1 amends v2"),
        "the citation stays:\n{frame}"
    );
    assert!(!frame.contains("uncite R-"), "and nothing asks:\n{frame}");
}

/// Plan D11: `CLEAN-1` cites nothing, and the pane says so rather than going blank.
#[tokio::test]
async fn the_reqs_sub_tab_says_so_when_it_has_nothing() {
    let mut harness = backlog().await;
    down(&mut harness, TO_CLEAN_1).await;
    sub_tab(&mut harness, TO_REQS);
    let frame = harness.render();
    assert!(on_item(&frame, "CLEAN-1"), "the empty case:\n{frame}");
    assert!(
        frame.contains("No requirements cited."),
        "a message, never a blank pane:\n{frame}"
    );
    insta::assert_snapshot!("empty_reqs", frame);
}

#[tokio::test]
async fn a_scope_change_clears_the_list_and_the_detail() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    assert!(harness.render().contains("TUI scaffold"));

    harness.app().update(Action::SetScope {
        workspace: workspace("graphics").await,
    });
    harness.drive_to_end().await;

    let frame = harness.render();
    assert!(
        !frame.contains("TUI scaffold"),
        "the other workspace's rows are gone"
    );
    assert!(
        frame.contains("Chapter 12 parity"),
        "the new scope was re-queried"
    );
}

/// The row of `frame` that holds `needle`, from the top.
fn row_of(frame: &str, needle: &str) -> Option<usize> {
    frame.lines().position(|row| row.contains(needle))
}

/// MOD-115 M2 §7 (T7): `Tab` focuses the detail, where `j` scrolls the Body and the list cursor
/// stays on its item; focused again, the list takes `j` as before. Under the Backlog's
/// `ide_activity` default (MOD-122 M3 D11) the cycle passes the activity pane on its way back.
#[tokio::test]
async fn with_the_detail_focused_j_scrolls_the_body_and_the_list_stays() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    let before = harness.render();
    // The head block stays; the body below it scrolls.
    let first = "Stand up the terminal application";
    let second = "workspace-scoped shell with a tab strip";
    let at = row_of(&before, second).expect("the body's second row");
    assert!(before.contains(first), "{before}");

    harness.key("tab");
    harness.drive_to_end().await;
    harness.key("j");
    harness.drive_to_end().await;
    let after = harness.render();
    assert!(
        on_item(&after, "FEAT-1"),
        "the list cursor stayed:\n{after}"
    );
    assert!(
        !after.contains(first),
        "the body's first row scrolled off:\n{after}"
    );
    assert_eq!(row_of(&after, second), Some(at - 1), "a row:\n{after}");

    // Detail -> activity -> list: the panes cycle, and `j` is the list's again.
    harness.key("tab");
    harness.drive_to_end().await;
    harness.key("tab");
    harness.drive_to_end().await;
    harness.key("j");
    harness.drive_to_end().await;
    assert!(
        !on_item(&harness.render(), "FEAT-1"),
        "the list moved on:\n{}",
        harness.render()
    );
}

/// FEAT-1's Body head, its meta line (MOD-115 M4 E4): what says the Body is FEAT-1's.
const FEAT_1_META: &str = "\u{25d0} running \u{b7} rust \u{b7} priority 2 \u{b7} version 1";

/// MOD-115 M2 D5 (T7): a sub-tab change is a place in the history; Back returns to the sub-tab
/// left and the item the cursor was on then, and Forward to the one it moved to since.
#[tokio::test]
async fn back_returns_to_the_sub_tab_and_the_item_left() {
    let mut harness = backlog().await;
    down(&mut harness, TO_FEAT_1).await;
    sub_tab(&mut harness, 1);
    harness.drive_to_end().await;
    down(&mut harness, 1).await;
    let runs = harness.render();
    assert!(!on_item(&runs, "FEAT-1"), "the cursor moved on:\n{runs}");
    assert!(
        runs.contains("\u{232b} back"),
        "the header offers the way back:\n{runs}"
    );

    harness.key("backspace");
    harness.drive_to_end().await;
    let body = harness.render();
    assert!(on_item(&body, "FEAT-1"), "back on FEAT-1:\n{body}");
    assert!(body.contains(FEAT_1_META), "on its Body:\n{body}");

    harness.key("alt-right");
    harness.drive_to_end().await;
    let forward = harness.render();
    assert!(
        !on_item(&forward, "FEAT-1"),
        "forward to the item left:\n{forward}"
    );
    assert!(
        !forward.contains(FEAT_1_META),
        "and off the Body:\n{forward}"
    );
}
