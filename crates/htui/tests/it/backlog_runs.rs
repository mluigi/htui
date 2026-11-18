//! Backlog › Runs on the kit (MOD-115 M4 L-runs), end to end through a `Harness` over the demo
//! world: the steps in words and their marks (E10), the flow's nodes as titled kit panes (D-16),
//! the close-out as a kit question over the pane (C7), and both views at 80 columns (MOD-81).
//! `tests/backlog.rs` keeps the Runs behaviour at the default 100x30.
#![cfg(feature = "testkit")]

use std::sync::Arc;

use htui::agent_worker::AgentRuntime;
use htui::app::Action;
use htui::run_worker::RunRuntime;
use htui::testkit::Harness;
use htui::ui::shell::{Preset, TabLayout};
use htui::ui::state_file::{UiState, UiStore};
use htui::ui::tabs::backlog::{BACKLOG_LAYOUT, BacklogTab};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{LinkKind, Status, WorkspaceSummary};
use htui_core::store::{MemStore, ReadStore};
use htui_orch::fake::{FakeIsolator, FakeVerifier};

/// Rows down from the arrival row (`ANA-1`) to htui `FEAT-1`, whose one run has four steps.
const TO_FEAT_1: usize = 3;

/// The demo fixture's workspace with this slug, as the harness's own store answers it.
async fn workspace(slug: &str) -> WorkspaceSummary {
    MemStore::demo()
        .workspaces()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|workspace| workspace.slug == slug)
        .unwrap_or_else(|| panic!("the demo fixture holds the `{slug}` workspace"))
}

/// A settled Backlog tab scoped to `Platform` on a `width` x `height` terminal, on `ANA-1`.
async fn backlog_at(width: u16, height: u16) -> Harness {
    let mut harness = Harness::demo()
        .size(width, height)
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()));
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    harness
}

/// A settled Backlog tab as [`backlog_at`] makes, at the default 100x30, with a run runtime over
/// fakes that answers the close-out's preview (no session runs: nothing is started).
async fn driving() -> Harness {
    driving_at(100, 30).await
}

/// [`driving`] on a `width` x `height` terminal.
async fn driving_at(width: u16, height: u16) -> Harness {
    driving_laid(width, height, None).await
}

/// [`driving_at`] laid out `ide` (the list beside the detail, no activity pane): for a frame whose
/// subject the default `ide_activity` layout's shorter detail pane cuts off (MOD-122 M3 review).
async fn driving_ide_at(width: u16, height: u16) -> Harness {
    driving_laid(width, height, Some(Preset::Ide)).await
}

/// [`driving_at`] with the Backlog's saved layout set to `preset`, or the default when `None`.
async fn driving_laid(width: u16, height: u16, preset: Option<Preset>) -> Harness {
    let store = UiStore::memory();
    if let Some(preset) = preset {
        let mut state = UiState::default();
        state.layouts.insert(
            BacklogTab::ID.0.to_owned(),
            TabLayout {
                preset,
                ..BACKLOG_LAYOUT
            },
        );
        store.save(&state).expect("a memory store saves");
    }
    let runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    );
    let mut harness = Harness::over(MemStore::demo())
        .size(width, height)
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_run_runtime(runtime)
        .with_ui_store(store);
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    harness
}

/// `harness` moved `down` rows and onto the Runs sub-tab, settled.
async fn on_runs(harness: &mut Harness, down: usize) {
    for _ in 0..down {
        harness.key("j");
        harness.drive_to_end().await;
    }
    harness.key("l");
    harness.drive_to_end().await;
}

/// MOD-81, E10: `FEAT-1`'s Runs at 80 columns. The phase leads each step, and the run and step
/// statuses read their marks; the Runs grid is the 43 cells of a 100-column detail pane, so the
/// narrower pane shows its left part (the redesign for narrow panes is MOD-119's). Two rows over
/// the default 24: `RUN_4`'s liveness label (MOD-43 M3 P12, `? unknown · no lease held`) takes
/// two lines above `RUN_1`, and `review` must still show.
#[tokio::test]
async fn the_runs_list_at_80_columns() {
    let mut harness = backlog_at(80, 26).await;
    on_runs(&mut harness, TO_FEAT_1).await;
    // MOD-144: the pane opens on the demo's stepless rework run `RUN_4`; `J` steps to `RUN_1`'s
    // `prd`.
    harness.key("J");
    harness.drive().await;
    let frame = harness.render();
    for phase in ["\u{25b8} prd", "  plan", "  implement", "  review"] {
        assert!(frame.contains(phase), "`{phase}` leads its step:\n{frame}");
    }
    assert!(frame.contains("graph  \u{25cf} done"), "{frame}");
    assert!(frame.contains("approved"), "{frame}");
    assert!(!frame.contains("0.1"), "no slot id:\n{frame}");
    insta::assert_snapshot!("runs_80", frame);
}

/// MOD-81, D-16, E10: `ANA-1`'s fan-out run as a flow at 80 columns: each candidate a rounded
/// node titled by its place, its phase then its status mark inside.
#[tokio::test]
async fn the_flow_at_80_columns() {
    let mut harness = backlog_at(80, 24).await;
    on_runs(&mut harness, 0).await;
    harness.key("v");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        frame.contains("\u{256d}\u{2500} candidate 1 "),
        "the first candidate's node is titled by its place:\n{frame}"
    );
    assert!(frame.contains("\u{25cf} done \u{2713}"), "{frame}");
    assert!(!frame.contains("0.1/"), "no slot id:\n{frame}");
    insta::assert_snapshot!("flow_80", frame);
}

/// C7 end to end: `C` on `ANA-1` (done, no live run) shows its checklist in a kit modal drawn
/// inside the detail pane, over the run list; its keys are on the modal's border (the row keys
/// too: `ANA-1` has a suspect citation, MOD-135 M2 D4) and the detail pane's own bottom border
/// carries none while it is up. `n` answers and the hints come back.
#[tokio::test]
async fn the_close_out_asks_inside_the_detail_pane() {
    let mut harness = driving().await;
    on_runs(&mut harness, 0).await;
    harness.key("C");
    harness.drive_to_end().await;
    let frame = harness.render();
    let lines: Vec<&str> = frame.lines().collect();
    let top = lines
        .iter()
        .position(|line| line.contains("\u{256d} Close out "))
        .unwrap_or_else(|| panic!("the close-out question is drawn:\n{frame}"));
    let column = lines[top]
        .find("\u{256d} Close out ")
        .map(|byte| lines[top][..byte].chars().count())
        .expect("the title is on its row");
    assert!(
        column > 56,
        "inside the detail pane, right of the list:\n{frame}"
    );
    assert!(
        frame.contains("\u{2570} j/k row \u{b7} \u{2190}/\u{2192} pick \u{b7} y next "),
        "the checklist's keys, whole, on its border:\n{frame}"
    );
    let bottom = lines.last().expect("a frame has rows");
    assert!(
        !bottom.contains("y next") && !bottom.contains("pick"),
        "the pane draws no hint under the question:\n{frame}"
    );
    assert!(
        frame.contains("kind   status"),
        "the run list stays under the question:\n{frame}"
    );

    harness.key("n");
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(!frame.contains("Close out"), "`n` answered:\n{frame}");
}

/// C7 at 80 columns (MOD-81): the close-out's typed stage shows the key as it is typed, whole,
/// on its own row under the question that names it; the question's prompt does not leave the
/// field a few cells beside it.
#[tokio::test]
async fn the_typed_close_out_shows_the_key_typed_at_80_columns() {
    // Laid out `ide`: the default layout's shorter detail pane lets the question cover the run it
    // counts (MOD-122 M3 review, R1-tui verifier).
    let mut harness = driving_ide_at(80, 24).await;
    on_runs(&mut harness, 0).await;
    for key in ["C", "y"] {
        harness.key(key);
        harness.drive_to_end().await;
    }
    for key in ["A", "N", "A", "-", "1"] {
        harness.key(key);
    }
    harness.drive_to_end().await;
    let frame = harness.render();
    let lines: Vec<&str> = frame.lines().collect();
    let top = lines
        .iter()
        .position(|line| line.contains("\u{256d} Close out "))
        .unwrap_or_else(|| panic!("the close-out question is drawn:\n{frame}"));
    let left = lines[top]
        .find("\u{256d} Close out ")
        .map(|byte| lines[top][..byte].chars().count())
        .expect("the corner is on the row");
    // The modal's content, row by row, between its side borders.
    let inside: Vec<String> = lines[top + 1..]
        .iter()
        .take_while(|line| !line.chars().nth(left).is_some_and(|c| c == '\u{2570}'))
        .map(|line| {
            line.chars()
                .skip(left + 1)
                .take_while(|c| *c != '\u{2502}')
                .collect::<String>()
        })
        .collect();
    assert!(
        inside.iter().any(|row| row.contains("to close it")),
        "the question names the key:\n{frame}"
    );
    assert!(
        inside.iter().any(|row| row.trim() == "ANA-1"),
        "the key typed is whole on its own row:\n{frame}"
    );
    insta::assert_snapshot!("closeout_typed_80", frame);
}

/// MOD-150 M2 D8 end to end: `ANA-1` closes as `duplicate` of `ANA-2`. With no canonical
/// standing, the question asks which item it duplicates before the typed key; once closed, the
/// store holds the `duplicates` link the close-out recorded.
#[tokio::test]
async fn a_duplicate_close_out_names_its_canonical() {
    let store = MemStore::demo();
    let runtime = RunRuntime::with_parts(
        Arc::new(FakeIsolator::new()),
        Arc::new(FakeVerifier::new()),
        DriverFactory::new(),
    );
    let mut harness = Harness::over(store.clone())
        .with_tab(Box::new(BacklogTab::new()))
        .with_agent_runtime(AgentRuntime::new(DriverFactory::new()))
        .with_run_runtime(runtime);
    harness.drive_to_end().await;
    harness.app().update(Action::SetScope {
        workspace: workspace("platform").await,
    });
    harness.drive_to_end().await;
    on_runs(&mut harness, 0).await;
    // `ANA-1` finished, so the warning starts on `done`; `←` wraps to `duplicate`.
    for key in ["C", "left", "y"] {
        harness.key(key);
        harness.drive_to_end().await;
    }
    let frame = harness.render();
    assert!(
        frame.contains("duplicate of which item?"),
        "the question asks for the canonical:\n{frame}"
    );
    insta::assert_snapshot!("closeout_naming", frame);

    for key in ["A", "N", "A", "-", "2", "enter"] {
        harness.key(key);
    }
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        !frame.contains("which item?") && frame.contains("to close it"),
        "the name is taken and the key is asked for:\n{frame}"
    );
    for key in ["A", "N", "A", "-", "1", "enter"] {
        harness.key(key);
    }
    harness.drive_to_end().await;
    let frame = harness.render();
    assert!(
        !frame.contains("Close out"),
        "the close-out ended:\n{frame}"
    );

    let item = store
        .item(ids::HTUI_ANA_1)
        .await
        .expect("the memory store never fails")
        .expect("the fixture holds ANA-1");
    assert_eq!(item.status, Status::Closed, "{item:?}");
    let links = store
        .links(ids::HTUI_ANA_1, 1)
        .await
        .expect("the memory store never fails");
    assert!(
        links
            .edges
            .iter()
            .any(|edge| edge.from_item_id == ids::HTUI_ANA_1
                && edge.to_item_id == ids::HTUI_ANA_2
                && edge.kind == LinkKind::Duplicates),
        "the close-out recorded the canonical: {links:?}"
    );
}
