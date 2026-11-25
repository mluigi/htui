//! `Action::Reveal` (MOD-64 D235), through a `Harness` over the demo world: the shell focuses the
//! tab registered for the target's kind and the tab selects it, now or when its list lands. A
//! requirement lands on the Workspaces tab's requirements sub-tab (MOD-118 M1 D13).
//!
//! The Harness enters the Graphics workspace at startup; TOOL-1 and every requirement are on
//! Platform's `htui`, so each case moves there first. The agent runtime is installed because a
//! Backlog selection sends a `PromptPreview`, which `settle` would answer `Failed` onto the
//! status line. A selection is read from the detail pane's title, `┌ KEY ` on the Backlog and
//! the detail's title rule `─ KEY ─` on the requirements sub-tab.
#![cfg(feature = "testkit")]

use htui::agent_worker::AgentRuntime;
use htui::app::{Action, RevealTarget, register_all};
use htui::testkit::Harness;
use htui::ui::tabs::backlog::not_in_this_backlog;
use htui::ui::tabs::registry::CLOSE_THE_FIELD_FIRST;
use htui::ui::tabs::workspaces::not_in_these_requirements;
use htui::ui::tabs::{BacklogTab, WorkspacesTab};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{ItemId, RequirementId};

/// The demo shell, moved to Platform through the Workspaces tab and back on the Backlog, nothing
/// served since `o`: the scope change has cleared the Backlog and its `Items` read is still
/// queued.
async fn platform_unserved() -> Harness {
    let mut harness = Harness::demo().with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    register_all(harness.app());
    harness.drive_to_end().await;
    harness.key("w");
    harness.drive_to_end().await;
    // MOD-116 M1: the Workspaces tab lists Graphics, its overview, Vulkan Tutorials, then
    // Platform; `o` opens the row's workspace and the focus stays on the tab.
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("o");
    harness.key("2");
    harness
}

/// The demo shell in Platform, on the Backlog, everything served.
async fn platform() -> Harness {
    let mut harness = platform_unserved().await;
    harness.drive_to_end().await;
    assert_eq!(harness.app().top_bar.workspace, "Platform");
    assert_eq!(harness.app().tabs.active_id(), Some(BacklogTab::ID));
    harness
}

/// Emits the reveal as the search overlay would, and serves what it asked for.
async fn reveal(harness: &mut Harness, target: RevealTarget) {
    harness.app().update(Action::Reveal(target));
    harness.drive_to_end().await;
}

/// `htui` TOOL-1.
fn tool_1() -> RevealTarget {
    RevealTarget::Item {
        id: ids::HTUI_TOOL_1,
        key: "TOOL-1".to_owned(),
    }
}

/// `htui` R-STO-1.
fn r_sto_1() -> RevealTarget {
    RevealTarget::Requirement {
        id: ids::REQ_STO_1,
        key: "R-STO-1".to_owned(),
    }
}

/// Whether `frame` (or a row of it) shows a detail pane titled `key`: the Backlog's self-drawn
/// `┌ KEY `, or a kit pane's `╭─ KEY ` (MOD-115 M3: Requirements; the Backlog in M4).
fn titled(frame: &str, key: &str) -> bool {
    // MOD-115 M3 RV3 (review L5): the kit's title at its corner, so a rule (`─ KEY `) elsewhere
    // in the frame does not pass for one.
    frame.contains(&format!("\u{250c} {key} "))
        || frame.contains(&format!("\u{256d}\u{2500} {key} "))
}

/// Whether the requirements sub-tab's detail is the requirement `key`'s: the title rule over it,
/// `─ KEY ─` (MOD-118 M1 D7).
fn detail_of(frame: &str, key: &str) -> bool {
    frame.contains(&format!("\u{2500} {key} \u{2500}"))
}

/// The detail pane's text, its rows joined by a space: a sentence the pane wrapped reads whole.
fn detail_text(frame: &str) -> String {
    frame
        .lines()
        .filter_map(|line| {
            line.split_once("\u{2502}\u{2502}")
                .map(|(_, detail)| detail)
        })
        .map(|detail| detail.trim_end_matches('\u{2502}').trim())
        .filter(|detail| !detail.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// MOD-118 M1 D13: the Workspaces tab is in front on its requirements sub-tab, its chips drawn.
fn on_the_requirements_sub_tab(harness: &mut Harness) -> String {
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));
    let frame = harness.render();
    assert!(
        frame.contains("\u{25cf} covered \u{b7} \u{25d0} in progress"),
        "the requirements sub-tab's legend: {frame}"
    );
    frame
}

/// The shell on the Workspaces tab's requirements sub-tab, Platform's group row selected and
/// the tree focused.
async fn requirements_sub_tab(harness: &mut Harness) {
    harness.key("1");
    harness.drive_to_end().await;
    harness.key("l");
    harness.key("l");
    harness.drive_to_end().await;
    // The shell steps the focus over the panes the tab claimed in the last frame.
    let _ = harness.render();
    harness.key("tab");
    harness.drive_to_end().await;
    let _ = on_the_requirements_sub_tab(harness);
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

#[tokio::test]
async fn revealing_a_loaded_item_focuses_the_backlog_and_selects_it() {
    let mut harness = platform().await;
    harness.key("1");
    harness.drive_to_end().await;
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));

    reveal(&mut harness, tool_1()).await;
    assert_eq!(harness.app().tabs.active_id(), Some(BacklogTab::ID));
    let frame = harness.render();
    assert!(titled(&frame, "TOOL-1"), "{frame}");
    // MOD-115 M4 E4: the detail's title is `KEY · title`, Body's head its meta line.
    assert!(
        frame.contains("\u{2500} TOOL-1 \u{b7} CI matrix")
            && frame.contains("\u{2502}\u{26a0} needs you \u{b7} "),
        "the Body pane shows TOOL-1: {frame}"
    );
    assert_eq!(harness.app().status, None);
}

#[tokio::test]
async fn revealing_an_item_under_a_folded_project_unfolds_it() {
    let mut harness = platform().await;
    // `g` is the workspace's own (empty) header since MOD-147 M3; `j` is htui's.
    harness.key("g");
    harness.key("j");
    harness.drive_to_end().await;
    harness.key("enter");
    harness.drive_to_end().await;
    let folded = harness.render();
    assert!(folded.contains("\u{25b8} htui"), "{folded}");

    reveal(&mut harness, tool_1()).await;
    let frame = harness.render();
    assert!(frame.contains("\u{25be} htui"), "{frame}");
    assert!(titled(&frame, "TOOL-1"), "{frame}");
}

#[tokio::test]
async fn revealing_before_the_backlog_has_loaded_selects_on_arrival() {
    let mut harness = platform_unserved().await;
    reveal(&mut harness, tool_1()).await;
    assert_eq!(harness.app().top_bar.workspace, "Platform");
    let frame = harness.render();
    assert!(titled(&frame, "TOOL-1"), "{frame}");
    assert_eq!(harness.app().status, None);
}

#[tokio::test]
async fn revealing_an_unknown_item_says_so_and_keeps_the_cursor() {
    let mut harness = platform().await;
    let before = harness.render();
    let title_row = |frame: &str| frame.lines().nth(1).unwrap_or_default().to_owned();
    assert!(titled(&title_row(&before), "ANA-1"), "{before}");

    reveal(
        &mut harness,
        RevealTarget::Item {
            id: ItemId::new(),
            key: "NOPE-1".to_owned(),
        },
    )
    .await;
    assert_eq!(harness.app().status, Some(not_in_this_backlog("NOPE-1")));
    let after = harness.render();
    assert_eq!(title_row(&after), title_row(&before), "{after}");
}

#[tokio::test]
async fn revealing_a_requirement_focuses_the_requirements_tab_and_opens_it() {
    let mut harness = platform().await;
    reveal(&mut harness, r_sto_1()).await;
    let frame = on_the_requirements_sub_tab(&mut harness);
    assert!(detail_of(&frame, "R-STO-1"), "{frame}");
    assert!(
        frame.contains("Postgres is the source of truth;"),
        "the detail body, not the truncated tree row: {frame}"
    );
}

#[tokio::test]
async fn revealing_a_requirement_the_filter_hides_clears_the_filter() {
    let mut harness = platform().await;
    requirements_sub_tab(&mut harness).await;
    harness.key("/");
    type_text(&mut harness, "resumed");
    harness.key("enter");
    harness.drive_to_end().await;
    let filtered = harness.render();
    // MOD-115 M3 D6: the applied filter is the tree's band.
    assert!(filtered.contains(" / resumed "), "{filtered}");
    assert!(!filtered.contains("W-PLT-1.1"), "{filtered}");

    reveal(
        &mut harness,
        RevealTarget::Requirement {
            id: ids::REQ_PLT_1_1,
            key: "W-PLT-1.1".to_owned(),
        },
    )
    .await;
    let frame = on_the_requirements_sub_tab(&mut harness);
    assert!(!frame.contains("/ resumed"), "the filter is gone: {frame}");
    assert!(detail_of(&frame, "W-PLT-1.1"), "{frame}");
}

#[tokio::test]
async fn revealing_an_unknown_requirement_says_so_on_the_tab() {
    let mut harness = platform().await;
    requirements_sub_tab(&mut harness).await;

    reveal(
        &mut harness,
        RevealTarget::Requirement {
            id: RequirementId::new(),
            key: "R-NOPE-1".to_owned(),
        },
    )
    .await;
    let frame = on_the_requirements_sub_tab(&mut harness);
    assert!(
        detail_text(&frame).contains(&not_in_these_requirements("R-NOPE-1")),
        "{frame}"
    );
    assert!(detail_of(&frame, "W-PLT-1"), "the cursor stays: {frame}");
}

/// MOD-118 M3 R3: a reveal over the new-requirement modal keeps the Workspaces tab in front and
/// the modal with its text, and says why on the modal's own line (D-L1), not on the pane it covers.
#[tokio::test]
async fn a_reveal_over_an_open_form_keeps_the_form() {
    let mut harness = platform().await;
    requirements_sub_tab(&mut harness).await;
    harness.key("n");
    type_text(&mut harness, "Keys are short.");
    let open = harness.render();
    assert!(open.contains("new requirement \u{b7} Platform"), "{open}");

    reveal(&mut harness, r_sto_1()).await;
    let frame = harness.render();
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));
    assert!(
        frame.contains("new requirement \u{b7} Platform"),
        "the modal stays: {frame}"
    );
    assert!(
        frame.contains("Keys are short."),
        "the text is kept: {frame}"
    );
    let foot = frame
        .lines()
        .position(|line| line.contains("close the open field (Esc) first"))
        .unwrap_or_else(|| panic!("the refusal is on screen: {frame}"));
    let hint = frame
        .lines()
        .position(|line| line.contains("new requirement \u{b7} Platform"))
        .expect("the title");
    assert!(
        foot > hint,
        "said inside the modal, under its title: {frame}"
    );
    harness.key("esc");
    harness.key("y");
    let frame = harness.render();
    assert!(
        !frame.contains(CLOSE_THE_FIELD_FIRST),
        "not left behind once the modal closes: {frame}"
    );
}

/// The same over the amend form (`e`): the form and its text stay, the pane says why.
#[tokio::test]
async fn a_reveal_over_the_amend_form_keeps_the_form() {
    let mut harness = platform().await;
    requirements_sub_tab(&mut harness).await;
    harness.key("e");
    harness.key("end");
    type_text(&mut harness, " Short.");
    let open = harness.render();
    assert!(open.contains("Amend W-PLT-1"), "{open}");

    reveal(&mut harness, r_sto_1()).await;
    let frame = harness.render();
    assert_eq!(harness.app().tabs.active_id(), Some(WorkspacesTab::ID));
    assert!(
        detail_text(&frame).contains(CLOSE_THE_FIELD_FIRST),
        "{frame}"
    );
    assert!(frame.contains("Amend W-PLT-1"), "{frame}");
    assert!(frame.contains(" Short."), "the text is kept: {frame}");
}

/// MOD-64 review 7: by the time a tab refuses a reveal the search overlay has closed, and `Ctrl+F`
/// opens an empty one, so the sentence asks for a new search rather than for the same hit.
#[test]
fn the_refusal_asks_for_a_new_search_not_the_same_hit() {
    assert!(
        CLOSE_THE_FIELD_FIRST.ends_with("then search again"),
        "{CLOSE_THE_FIELD_FIRST}"
    );
}

// ---- MOD-69 plan D8: a reveal to a run's step (blueprint §4.6) ------------------------------

/// `htui` FEAT-1's `RUN_1` at `step`.
fn feat_1_at(step: htui_core::model::StepId) -> RevealTarget {
    RevealTarget::Step {
        item: ids::HTUI_FEAT_1,
        key: "FEAT-1".to_owned(),
        run: Some(ids::RUN_1),
        step: Some(step),
    }
}

/// The Runs pane's cursor line: the detail pane's row that starts with the pane's `▸`, past the
/// list's right border and the detail's left one.
fn cursor_line(frame: &str) -> String {
    let rows: Vec<&str> = frame
        .lines()
        .filter_map(|line| {
            line.split_once("\u{2502}\u{2502}")
                .map(|(_, detail)| detail)
        })
        .filter(|detail| detail.starts_with('\u{25b8}'))
        .collect();
    match rows.as_slice() {
        [row] => (*row).to_owned(),
        _ => panic!("expected one cursor line in the detail pane, got {rows:?}:\n{frame}"),
    }
}

/// The Runs pane is the one drawn: its run grid's header.
fn shows_runs(frame: &str) -> bool {
    frame.contains("\u{2502}kind   status      box")
}

#[tokio::test]
async fn revealing_a_step_lands_on_the_runs_pane_with_that_step_selected() {
    let mut harness = platform().await;
    reveal(&mut harness, feat_1_at(ids::STEP_REVIEW)).await;
    assert_eq!(harness.app().tabs.active_id(), Some(BacklogTab::ID));
    let frame = harness.render();
    assert!(titled(&frame, "FEAT-1"), "{frame}");
    assert!(shows_runs(&frame), "the Runs sub-tab is open: {frame}");
    let line = cursor_line(&frame);
    assert!(line.contains("review"), "{line}\n{frame}");
    assert!(!line.contains("prd"), "{line}\n{frame}");
    assert_eq!(harness.app().status, None);
}

#[tokio::test]
async fn revealing_a_step_of_the_already_selected_item_moves_the_cursor() {
    let mut harness = platform().await;
    reveal(
        &mut harness,
        RevealTarget::Item {
            id: ids::HTUI_FEAT_1,
            key: "FEAT-1".to_owned(),
        },
    )
    .await;
    harness.key("l");
    harness.drive_to_end().await;
    // MOD-144: the pane opens on the demo's stepless rework run `RUN_4`; `J` steps to `RUN_1`'s
    // `prd`.
    harness.key("J");
    harness.drive_to_end().await;
    let before = harness.render();
    assert!(shows_runs(&before), "l lands on Runs: {before}");
    assert!(cursor_line(&before).contains("prd"), "{before}");

    reveal(&mut harness, feat_1_at(ids::STEP_IMPL)).await;
    let frame = harness.render();
    assert!(titled(&frame, "FEAT-1"), "{frame}");
    assert!(shows_runs(&frame), "{frame}");
    let line = cursor_line(&frame);
    assert!(line.contains("implement"), "{line}\n{frame}");
    assert_eq!(harness.app().status, None);
}

#[tokio::test]
async fn revealing_a_step_before_the_list_lands_selects_it_on_arrival() {
    let mut harness = platform_unserved().await;
    reveal(&mut harness, feat_1_at(ids::STEP_REVIEW)).await;
    assert_eq!(harness.app().top_bar.workspace, "Platform");
    let frame = harness.render();
    assert!(titled(&frame, "FEAT-1"), "{frame}");
    assert!(shows_runs(&frame), "{frame}");
    let line = cursor_line(&frame);
    assert!(line.contains("review"), "{line}\n{frame}");
    assert!(!line.contains("prd"), "{line}\n{frame}");
    assert_eq!(harness.app().status, None);
}
