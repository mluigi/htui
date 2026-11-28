//! `Settings > Prompt`, from the worker side out (MOD-15 milestone 5, D16).
//!
//! The worker half drives `htui::store_worker::serve` directly over a `Backend`, exactly as
//! `tests/kinds.rs` does: one request in, one reply out, no channels and no shell. The section
//! half is milestone 5's task 2 and follows it below, through a `Harness` for the frames a user
//! sees and a `SectionBench` for the keys and replies a frame cannot show.
//!
//! The worker half's last case is Postgres-gated and returns without asserting when
//! `HTUI_TEST_DATABASE_URL` is unset, as every other Postgres-backed suite in this crate does: it
//! is the only store where the ten seeded `app_setting` rows exist before anything writes one
//! (`0002_agent_probe.sql:68-79`), and therefore the only one where a set carries a token rather
//! than `expected: None`. MOD-163's `memory_capture`, MOD-141's `compete_fan_out`, MOD-164's
//! `light_model` and MOD-122's `log_retention_days` are the four `App` keys past `0002`'s ten and
//! have no seed row, so each is `expected: None` on both stores.
#![cfg(feature = "testkit")]

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use htui::app::{Action, Handled};
use htui::prompt_settings::{self, REQUEST_NAMES, SettingsSnapshot, project_keys};
use htui::store_worker::{StoreReply, StoreRequest, serve};
use htui::testkit::{Harness, SectionBench};
use htui::ui::Theme;
use htui::ui::kit::label;
use htui::ui::tabs::settings::{
    AgentsSection, HierarchySection, KindsSection, PromptSection, SettingsSection, SettingsTab,
};
use htui_core::fixtures::ids;
use htui_core::model::{
    AgentId, AgentSummary, IntegrateMode, ProjectId, Scope, WorkspaceId, collect_confirm_paths,
};
use htui_core::prompt::settings::{
    resolve_allow_env_files, resolve_box_hostname, resolve_coordinator,
};
use htui_core::prompt::{
    BudgetSource, DEFAULTS, LightModel, Rungs, SettingKey, resolve_light_model,
};
use htui_core::store::{MemStore, SettingRung, StoreError};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};
use serde_json::{Value, json};

/// The demo world behind a memory backend: `MemStore` starts with an empty `app_settings` map and
/// the fixture seeds none (F-7), so every `App` entry is `None` until a test writes one.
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

/// The empty scope every name-only request is built against: the three names are a property of
/// the enum, not of a store.
fn nil_scope() -> Scope {
    Scope {
        workspace_id: WorkspaceId::default(),
        project_ids: Vec::new(),
    }
}

/// The snapshot an applied reply carries, or a panic naming what came back instead.
#[track_caller]
fn settings(reply: StoreReply) -> SettingsSnapshot {
    match reply {
        StoreReply::PromptSettings(snapshot) => *snapshot,
        other => panic!("expected prompt settings: {other:?}"),
    }
}

/// The snapshot a compare-and-set miss carries, or a panic naming what came back instead.
#[track_caller]
fn stale(reply: StoreReply) -> SettingsSnapshot {
    match reply {
        StoreReply::PromptSettingsStale(snapshot) => *snapshot,
        other => panic!("expected a stale reply: {other:?}"),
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

/// One read of the demo scope.
async fn demo_settings(backend: &Backend) -> SettingsSnapshot {
    settings(serve(backend, &StoreRequest::PromptSettings(vulkan_scope())).await)
}

/// The `App` rung's compare-and-set token for one key, or a panic: a test that asks for it has
/// just applied a write, so the entry must carry one.
#[track_caller]
fn app_token(snapshot: &SettingsSnapshot, key: SettingKey) -> DateTime<Utc> {
    snapshot
        .app_entry(key)
        .expect("the snapshot carries all fifteen keys")
        .updated_at
        .expect("an applied write leaves the row a token")
}

/// A set of `token_budget` on the `App` rung against the token held (or `None` for "no row").
fn set_budget(expected: Option<DateTime<Utc>>) -> StoreRequest {
    StoreRequest::SetSetting {
        scope: vulkan_scope(),
        rung: SettingRung::App,
        key: SettingKey::TokenBudget,
        value: json!(5_000),
        expected,
    }
}

/// One of each of the three, in [`REQUEST_NAMES`] order. The scope is nil where the request never
/// reaches a store.
fn prompt_requests() -> Vec<StoreRequest> {
    vec![
        StoreRequest::PromptSettings(nil_scope()),
        StoreRequest::SetSetting {
            scope: nil_scope(),
            rung: SettingRung::App,
            key: SettingKey::TokenBudget,
            value: json!(1),
            expected: None,
        },
        StoreRequest::ClearSetting {
            scope: nil_scope(),
            rung: SettingRung::App,
            key: SettingKey::TokenBudget,
            expected: Utc::now(),
        },
    ]
}

// -------------------------------------------------------------------------------------------
// ---- section (T2) ----
//
// The same settings from the other end: a `Harness` for the frames a user sees and a
// `SectionBench` for the keys and replies a frame cannot show (a request that was emitted, a
// scope that moved).
//
// A section holds no store (`R-NF-3`), so a test that needs a stored value seeds it through
// `store_worker::serve` and hands the section the snapshot that came back — exactly the path the
// shell takes.
// -------------------------------------------------------------------------------------------

/// A settled Settings tab over `store`, all four sections registered and the strip already cycled
/// onto `Prompt` — the product's own registration order (D15), so three `l` are what reach it.
async fn prompt_over(store: MemStore) -> Harness {
    let mut harness = Harness::over(store).with_tab(Box::new(SettingsTab::with_sections(vec![
        Box::new(AgentsSection::new()),
        Box::new(HierarchySection::new()),
        Box::new(KindsSection::new()),
        Box::new(PromptSection::new()),
    ])));
    harness.settle().await;
    harness.key("l");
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

/// A bench and a section with `snapshot` already delivered as a read's reply.
async fn bench_from(snapshot: &SettingsSnapshot) -> (SectionBench, PromptSection) {
    let bench = SectionBench::new().await;
    let mut section = PromptSection::new();
    feed(&bench, &mut section, snapshot);
    (bench, section)
}

/// A bench, a section and the demo settings already delivered to it.
async fn bench_with(backend: &Backend) -> (SectionBench, PromptSection, SettingsSnapshot) {
    let snapshot = demo_settings(backend).await;
    let (bench, section) = bench_from(&snapshot).await;
    (bench, section, snapshot)
}

/// Hands the section one read's reply and drops whatever it emitted.
fn feed(bench: &SectionBench, section: &mut PromptSection, snapshot: &SettingsSnapshot) {
    bench.reply(
        section,
        &StoreReply::PromptSettings(Box::new(snapshot.clone())),
    );
    let _ = bench.drained();
}

/// One write through the worker, and the settings it left behind.
async fn applied(backend: &Backend, request: StoreRequest) -> SettingsSnapshot {
    settings(serve(backend, &request).await)
}

/// A set on the `App` rung of the demo scope.
fn set_app(key: SettingKey, value: Value, expected: Option<DateTime<Utc>>) -> StoreRequest {
    StoreRequest::SetSetting {
        scope: vulkan_scope(),
        rung: SettingRung::App,
        key,
        value,
        expected,
    }
}

/// A set on the demo project's rung.
fn set_project(key: SettingKey, value: Value, expected: DateTime<Utc>) -> StoreRequest {
    StoreRequest::SetSetting {
        scope: vulkan_scope(),
        rung: SettingRung::Project(ids::PROJECT_VULKAN),
        key,
        value,
        expected: Some(expected),
    }
}

/// A clear on the demo project's rung.
fn clear_project(key: SettingKey, expected: DateTime<Utc>) -> StoreRequest {
    StoreRequest::ClearSetting {
        scope: vulkan_scope(),
        rung: SettingRung::Project(ids::PROJECT_VULKAN),
        key,
        expected,
    }
}

/// The demo project's compare-and-set token as the snapshot carries it.
fn project_token(snapshot: &SettingsSnapshot) -> DateTime<Utc> {
    snapshot.projects[0].project.updated_at
}

/// Which row of the tree one `App` key is: the `app` header is row 0 and the fifteen keys follow in
/// `SettingKey::app_keys` order (D9).
fn app_row(key: SettingKey) -> usize {
    1 + SettingKey::app_keys()
        .position(|candidate| candidate == key)
        .expect("one of the fifteen")
}

/// Which row of the tree one `Project`-rung key of the scope's single project is: the fifteen `App`
/// rows and their header, then the `project` header.
fn project_row(key: SettingKey) -> usize {
    SettingKey::app_keys().count()
        + 2
        + project_keys()
            .position(|candidate| candidate == key)
            .expect("a key the project rung accepts")
}

/// Which row of the tree the workspace's scope row's `coordinator` is (MOD-136 M1 S11): the scope's
/// projects come first, so after the project group and the scope row's own heading.
fn scope_row_row() -> usize {
    SettingKey::app_keys().count() + 2 + project_keys().count() + 1
}

/// Puts the cursor on `row`, from the top.
fn move_to(bench: &SectionBench, section: &mut PromptSection, row: usize) {
    for _ in 0..row {
        bench.key(section, "j");
    }
}

/// Types one key per char into a section, as a user would; a blank is the `space` chord.
fn type_at(bench: &SectionBench, section: &mut dyn SettingsSection, text: &str) {
    for c in text.chars() {
        let chord = if c == ' ' {
            "space".to_owned()
        } else {
            c.to_string()
        };
        bench.key(section, &chord);
    }
}

/// Empties the focused field, whatever it was prefilled with.
fn clear_field(bench: &SectionBench, section: &mut PromptSection) {
    for _ in 0..40 {
        bench.key(section, "backspace");
    }
}

/// One section drawn into a `width`x30 buffer.
///
/// [`SectionBench::render_section`] answers text, and the thing below is a *style*: a clamp line
/// that is not in `theme.error` reads as a row of the tree, and a snapshot records symbols only.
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
    error_lines(&drawn(bench, section, width))
}

/// The cells of a drawn buffer that carry the theme's error foreground, one entry per row that has
/// any — whoever drew it. Shared by the bench-level [`error_text`] and the shell-level
/// [`shell_error_text`], so the two cannot disagree on what "in the error colour" means.
fn error_lines(buffer: &Buffer) -> Vec<String> {
    let error = Theme::default().error.fg.unwrap_or(Color::Reset);
    (0..buffer.area.height)
        .filter_map(|y| {
            let text: String = (0..buffer.area.width)
                .filter(|x| buffer[(*x, y)].fg == error)
                .map(|x| buffer[(x, y)].symbol())
                .collect();
            let text = text.trim().to_owned();
            (!text.is_empty()).then_some(text)
        })
        .collect()
}

/// What the **shell** drew in the theme's error colour: the whole app, not one section on a bench.
///
/// [`Harness::render`] answers text alone, and a sentence that reached the screen in the ordinary
/// colour is a sentence nobody is being asked to act on. Drawn at the harness's own 100x30 so the
/// layout is the one every other `Harness` case photographs.
fn shell_error_text(harness: &mut Harness) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("a test terminal");
    terminal
        .draw(|frame| harness.app().render(frame))
        .expect("the shell draws");
    error_lines(terminal.backend().buffer())
}

/// One frame's lines with the Settings block's border stripped, so a `Harness` frame and a
/// `SectionBench` frame read the same. The right border is `│`, or the scroll bar's `┃` on a row
/// it covers once the tree is taller than the pane.
fn body(frame: &str) -> Vec<&str> {
    frame
        .lines()
        .map(|line| line.strip_prefix('\u{2502}').unwrap_or(line))
        .map(|line| line.strip_suffix(['\u{2502}', '\u{2503}']).unwrap_or(line))
        .collect()
}

/// The kit form's gutter on the focused row (MOD-115 M3 D3).
const GUTTER: char = '\u{258c}';

/// A form row's text after its one-cell gutter (blank, or `▌` on the focused row) and, for a
/// group's row, the two cells it sits in from its heading (RV2 L4); `None` for a line that is not
/// a row: the help and error lines under a row are indented to its value column.
fn row_text(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix(GUTTER)
        .or_else(|| line.strip_prefix(' '))?;
    let rest = ungrouped(rest);
    (!rest.is_empty() && !rest.starts_with(' ')).then_some(rest)
}

/// The cells a group's rows sit in from its heading (RV2 L4).
const GROUP_INDENT: &str = "  ";

/// `rest` without a group row's indent, when it has one.
fn ungrouped(rest: &str) -> &str {
    rest.strip_prefix(GROUP_INDENT)
        .filter(|row| !row.starts_with(' '))
        .unwrap_or(rest)
}

/// The value rows of the frame: every form row whose label is a registry key.
fn value_rows(frame: &str) -> Vec<&str> {
    body(frame)
        .into_iter()
        .filter_map(row_text)
        .filter(|line| SettingKey::from_key(line.split_whitespace().next().unwrap_or("")).is_some())
        .collect()
}

/// Whether the frame heads a group `name` (the kit form's heading row).
fn has_heading(frame: &str, name: &str) -> bool {
    body(frame)
        .into_iter()
        .filter_map(row_text)
        .any(|line| line.trim_end() == name)
}

/// The text of the open editor's row for `key`: the focused row, its label the key, its value the
/// field (MOD-115 M3: the field is on the row it edits, not in a pane under the tree).
#[track_caller]
fn field_of(frame: &str, key: SettingKey) -> String {
    body(frame)
        .into_iter()
        .filter_map(|line| line.strip_prefix(GUTTER))
        .find_map(|line| ungrouped(line).strip_prefix(key.key()))
        .map(|rest| rest.trim().to_owned())
        .unwrap_or_else(|| panic!("no open field for `{key}`: {frame}"))
}

/// The frame as one line of words: a help line wraps under its row, so a sentence is asserted
/// across the wrap.
fn flat(frame: &str) -> String {
    body(frame)
        .into_iter()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The body lines from the focused row on: the row, then what the form put under it.
#[track_caller]
fn from_focus(frame: &str) -> Vec<&str> {
    let lines = body(frame);
    let at = lines
        .iter()
        .position(|line| line.starts_with(GUTTER))
        .unwrap_or_else(|| panic!("no focused row: {frame}"));
    lines[at..].to_vec()
}

/// The row of one key, or a panic naming the frame that has none.
#[track_caller]
fn row_of(frame: &str, key: SettingKey, nth: usize) -> &str {
    let rows: Vec<&str> = value_rows(frame)
        .into_iter()
        .filter(|line| line.split_whitespace().next() == Some(key.key()))
        .collect();
    rows.get(nth)
        .unwrap_or_else(|| panic!("no row {nth} for `{key}`: {frame}"))
}

/// Acceptance line 4: every row, label, unit, range and doc line is read from `SPECS`, so no key
/// name is spelled in the section at all.
#[test]
fn no_key_name_is_spelled_in_the_section() {
    let source = include_str!("../../src/ui/tabs/settings/prompt.rs");

    for key in SettingKey::ALL {
        let literal = format!("\"{}\"", key.key());
        assert!(
            !source.contains(&literal),
            "`{key}` is spelled in the section; rows come from the registry"
        );
    }
}

/// The `light_model` value naming `agent` and `model` (MOD-164 D7's shape).
fn light(agent: AgentId, model: &str) -> Value {
    json!({ "agent_id": agent.to_string(), "model": model })
}

/// `base` re-made as a fresh agent `name` with `models`, `default` and the `enabled` switch.
fn agent_like(
    base: &AgentSummary,
    name: &str,
    models: &[&str],
    default: Option<&str>,
    enabled: bool,
) -> AgentSummary {
    let mut summary = base.clone();
    summary.agent.id = AgentId::new();
    summary.agent.name = name.to_owned();
    summary.agent.models = models.iter().map(|model| (*model).to_owned()).collect();
    summary.agent.default_model = default.map(str::to_owned);
    summary.agent.enabled = enabled;
    summary
}

/// The demo agent called `name`.
#[track_caller]
fn demo_agent<'a>(snapshot: &'a SettingsSnapshot, name: &str) -> &'a AgentSummary {
    snapshot
        .agents
        .iter()
        .find(|summary| summary.agent.name == name)
        .unwrap_or_else(|| panic!("the demo registry has `{name}`"))
}

mod chrome;
mod confirm_paths;
mod coordinator;
mod edit_keys;
mod integrate;
mod light_model;
mod panes;
mod render;
mod seam;
mod stale_replies;
mod validation;
