//! `Settings > Kinds`, from the worker side out (MOD-15 milestone 4, D18).
//!
//! The worker half drives [`htui::store_worker::serve`] directly over a `Backend`, exactly as
//! `tests/hierarchy.rs` does: one request in, one reply out, no channels and no shell. The section
//! half is milestone 4's task 2 and lands below this one.
#![cfg(feature = "testkit")]

use chrono::{Duration, Utc};
use htui::app::{Action, Handled};
use htui::catalogue::{
    self, CatalogueSnapshot, EditorSettings, GraphEntry, PersonaSummary, REQUEST_NAMES,
};
use htui::hierarchy::MirrorAfterDelete;
use htui::keys::views;
use htui::store_worker::{StoreReply, StoreRequest, serve};
use htui::testkit::{Harness, SectionBench};
use htui::ui::Theme;
use htui::ui::graph_editor::GraphEditor;
use htui::ui::kit::pane::Pane;
use htui::ui::tabs::settings::{
    AgentsSection, HierarchySection, KindsSection, SettingsSection, SettingsTab,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    EdgeId, EdgeKind, GraphBody, GraphScope, Isolation, ItemKind, ItemKindId, ItemKindPatch,
    NewProject, NewStepGraph, NodeBody, PersonaId, PhaseAgent, PhaseId, PhasePart, PhasePatch,
    ProjectId, RuntimeChanges, Scope, Split, StepGraph, StepGraphEdge, StepGraphId, StepGraphPatch,
    StepGraphPhase, WorkspaceId,
};
use htui_core::prompt::SettingKey;
use htui_core::seed::{PHASES_PER_PROJECT, PhaseSeed, phase_row};
use htui_core::store::{
    CasOutcome, MemStore, ReadStore, SettingRung, StoreError, WriteStore, item_kind_is_held,
    palette_phase_has_edges, plan_suffix_phase_name, reserved_phase_name,
};
use htui_orch::graph::RunBounds;
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};
use serde_json::json;

/// The demo world behind a memory backend: a `Writer::Memory` and the seeded catalogue M2 gave
/// every project (F-9), so no worker test here writes a row by hand.
fn demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// The scope the section renders in the demo world: the Graphics workspace and its one project.
fn vulkan_scope() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    }
}

/// The catalogue a reply carries, or a panic naming what came back instead.
#[track_caller]
fn catalogue(reply: StoreReply) -> CatalogueSnapshot {
    match reply {
        StoreReply::Catalogue(snapshot) => *snapshot,
        other => panic!("expected a catalogue: {other:?}"),
    }
}

/// The `Failed` reply's `(request, message)`, or a panic naming what came back instead.
#[track_caller]
fn refusal(reply: StoreReply) -> (&'static str, String) {
    match reply {
        StoreReply::Failed { request, message } => (request, message),
        other => panic!("expected a refusal: {other:?}"),
    }
}

/// `ReplaceGraph`'s answer (MOD-141 D13): the write's outcome with the body, and the scope's
/// catalogue re-read after it, or a panic naming what came back instead.
#[track_caller]
fn replaced(reply: StoreReply) -> (CasOutcome<Box<GraphBody>>, CatalogueSnapshot) {
    match reply {
        StoreReply::GraphReplaced {
            outcome,
            catalogue: Some(catalogue),
        } => (outcome, *catalogue),
        other => panic!("expected a replaced graph: {other:?}"),
    }
}

/// One read of the demo scope.
async fn demo_catalogue(backend: &Backend) -> CatalogueSnapshot {
    catalogue(serve(backend, &StoreRequest::Catalogue(vulkan_scope())).await)
}

/// The empty scope every name-only request is built against: the thirteen names are a property of
/// the enum, not of a store.
fn nil_scope() -> Scope {
    Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: Vec::new(),
    }
}

/// Types one key per char into a section, as a user would: the focused field is the only thing that
/// sees them.
fn type_at(bench: &SectionBench, section: &mut dyn SettingsSection, text: &str) {
    for c in text.chars() {
        bench.key(section, &c.to_string());
    }
}

/// The index of the editor row labelled `label` (MOD-115 M3: a `kit::form` row reads
/// `[gutter][label column][two blanks][value]`), or `None` when no row carries it.
fn field_line(frame: &str, label: &str) -> Option<usize> {
    frame.lines().position(|line| {
        past_gutter(line)
            .strip_prefix(label)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("  "))
    })
}

/// What the editor row labelled `label` shows, trimmed; `""` for a blank field.
fn field_value(frame: &str, label: &str) -> Option<String> {
    let line = frame.lines().nth(field_line(frame, label)?)?;
    Some(past_gutter(line)[label.len()..].trim().to_owned())
}

/// The frame's words joined by single spaces, so a wrapped sentence reads as one.
fn flat(frame: &str) -> String {
    frame.split_whitespace().collect::<Vec<_>>().join(" ")
}

// -------------------------------------------------------------------------------------------
// ---- section (T2) ----
//
// The same catalogue from the other end: a `Harness` for the frames a user sees and a
// `SectionBench` for the keys and replies a frame cannot show (a request that was emitted, a
// scope that moved).
// -------------------------------------------------------------------------------------------

/// A settled Settings tab over `store`, all three sections registered and the strip already cycled
/// onto `Kinds` — the product's own registration order (D17), so two `l` are what reach it.
async fn kinds_over(store: MemStore) -> Harness {
    let mut harness = Harness::over(store).with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(HierarchySection::new()),
        Box::new(KindsSection::new()),
    ])));
    harness.settle().await;
    harness.key("l");
    harness.key("l");
    harness.settle().await;
    harness
}

/// The scope a [`SectionBench`] issues against: the demo fixture's first workspace, exactly as the
/// bench builds it (the field itself is private).
async fn bench_scope() -> Scope {
    let workspaces = MemStore::demo()
        .workspaces()
        .await
        .expect("the memory store never fails");
    Scope::from_workspace(workspaces.first().expect("the fixture has a workspace"))
}

/// A bench, a section and the demo catalogue already delivered to it.
async fn bench_with_demo() -> (SectionBench, KindsSection, CatalogueSnapshot) {
    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    let snapshot = demo_catalogue(&demo()).await;
    bench.reply(
        &mut section,
        &StoreReply::Catalogue(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();
    (bench, section, snapshot)
}

/// One section drawn into a `width`x30 buffer.
///
/// [`SectionBench::render_section`] answers text, and the thing below is a *style*: a refusal that
/// is not in `theme.error` reads as a row of the tree, and a snapshot records symbols only.
fn drawn(bench: &SectionBench, section: &dyn SettingsSection, width: u16) -> Buffer {
    let area = Rect::new(0, 0, width, 30);
    let mut terminal = Terminal::with_options(
        TestBackend::new(width, 30),
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    let ctx = bench.ctx();
    terminal
        .draw(|frame| section.render(frame, frame.area(), &ctx))
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// What the section drew in the theme's error colour, one entry per row that has any.
fn error_text(bench: &SectionBench, section: &dyn SettingsSection, width: u16) -> Vec<String> {
    let error = Theme::default().error.fg.unwrap_or(Color::Reset);
    let buffer = drawn(bench, section, width);
    (0..buffer.area.height)
        .filter_map(|y| {
            let text: String = (0..width)
                .filter(|x| buffer[(*x, y)].fg == error)
                .map(|x| buffer[(x, y)].symbol())
                .collect();
            let text = text.trim().to_owned();
            (!text.is_empty()).then_some(text)
        })
        .collect()
}

/// MOD-80 review L1, MOD-115 M3: the rows a section drew in the kit's selection band, as
/// `(y, text)`: the `▌` gutter in the tab's accent at column 0, then the row black on cyan over
/// the whole width so no span's own colour shows through the cursor.
fn selected_rows(buffer: &Buffer) -> Vec<(u16, String)> {
    let selected = Theme::default().selected;
    let accent = Theme::default().tab_accent("settings");
    let (fg, bg) = (
        selected.fg.expect("selected has a foreground"),
        selected.bg.expect("selected has a background"),
    );
    (0..buffer.area.height)
        .filter(|y| buffer[(1, *y)].bg == bg)
        .map(|y| {
            let gutter = &buffer[(0, y)];
            assert_eq!(gutter.symbol(), "\u{258c}", "the gutter marks row {y}");
            assert_eq!(gutter.fg, accent.fg.unwrap_or(Color::Reset), "row {y}");
            let text: String = (1..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned();
            for x in 1..buffer.area.width {
                let cell = &buffer[(x, y)];
                assert_eq!((cell.fg, cell.bg), (fg, bg), "{text:?} at x = {x}");
            }
            (y, text)
        })
        .collect()
}

/// Presses `j` until the cursor's row reads `needle`.
#[track_caller]
fn cursor_to(bench: &SectionBench, section: &mut KindsSection, needle: &str) {
    for _ in 0..64 {
        let rows = selected_rows(&drawn(bench, section, 100));
        if rows.iter().any(|(_, text)| text.contains(needle)) {
            return;
        }
        bench.key(section, "j");
    }
    panic!(
        "no row reads `{needle}`: {}",
        bench.render_section(section, 100)
    );
}

/// The demo catalogue with the ANA kind pointed away from its graph, so `analysis` is listed on
/// its own `Graph` row, its phases under it, at the end of the tree.
async fn bench_with_unreferenced_analysis() -> (SectionBench, KindsSection) {
    let bench = SectionBench::new().await;
    let mut section = KindsSection::new();
    let mut snapshot = demo_catalogue(&demo()).await;
    snapshot.projects[0].kinds[0].default_graph_id = StepGraphId::new();
    bench.reply(&mut section, &StoreReply::Catalogue(Box::new(snapshot)));
    let _ = bench.drained();
    (bench, section)
}

/// A frame line with the kit's one-cell gutter (`▌` on the focused row, blank elsewhere) taken
/// off the front.
fn past_gutter(line: &str) -> &str {
    let mut chars = line.chars();
    chars.next();
    chars.as_str()
}

/// The kind of a snapshot's one project, by id.
#[track_caller]
fn kind(snapshot: &CatalogueSnapshot, id: ItemKindId) -> &ItemKind {
    snapshot.projects[0]
        .kinds
        .iter()
        .find(|k| k.id == id)
        .unwrap_or_else(|| panic!("the catalogue still names {id}"))
}

mod browse;
mod editor;
mod graph_editor;
mod requests;
