//! `Settings > Boxes`, from the worker side out (MOD-7 milestone 2, D45, D46).
//!
//! The worker half drives `htui::store_worker::serve` directly over a `Backend`, exactly as
//! `tests/prompt_settings.rs` does: one request in, one reply out, no channels and no shell. The
//! section half is milestone 2's task 4 and follows it below, MOD-51's probe spec editor (D6)
//! included.
//!
//! Every case here runs over `MemStore`, or over an offline `CacheStore` for the refusal case: the
//! Postgres halves of `edit_box` are pinned by the store's own `box_identity` suite, and the
//! end-to-end path by `tests/box_probe_pg.rs`.
#![cfg(feature = "testkit")]

use chrono::{DateTime, Utc};
use htui::agent_worker::BoxProbeReport;
use htui::app::{Action, Handled};
use htui::box_settings::{self, BoxesSnapshot, REQUEST_NAMES, spec_view};
use htui::store_worker::{InstallFrame, StoreReply, StoreRequest, ToolLatest, serve};
use htui::testkit::{Harness, SectionBench};
use htui::ui::Theme;
use htui::ui::tabs::settings::{BoxesSection, PromptSection, SettingsSection, SettingsTab};
use htui_agent::box_probe::spec;
use htui_agent::install::InstallRecord;
use htui_agent::install::tool::{Manager, ToolAction, ToolOutcome, ToolPlan, ToolRoute};
use htui_agent::probe::{ProbeOutcome, ProbeStatus};
use htui_agent::{ArchiveFormat, InstallOutcome, InstallPhase, InstallPlan, ManualSteps};
use htui_core::fixtures::{demo_data, ids};
use htui_core::model::readiness::{EntryStatus, LlmSeen, Readiness};
use htui_core::model::{
    AgentId, BoxEdit, BoxId, BoxKind, BoxProbe, BoxRecord, BoxTool, Executor, LogShipLevel,
    ProbedTool, Scope, canonical_declared_tags,
};
use htui_core::store::traits::BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN;
use htui_core::store::{MemStore, StoreError};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE, PgStore};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

/// The demo world behind a memory backend: one box, `DESKTOP-HTUI`, which is this box.
fn demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// The demo world plus a second box of the demo user, `SECOND-BOX`, whose id sorts before the
/// fixture box's.
fn two_boxes() -> MemStore {
    let mut data = demo_data();
    let mut second = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    second.id = BoxId::from_uuid(Uuid::from_u128(1));
    second.hostname = "SECOND-BOX".to_owned();
    data.boxes.push(second);
    MemStore::from_demo(data)
}

/// [`two_boxes`] with `SECOND-BOX` handed to `htui worker` (MOD-41 plan D10): its settings blob
/// keeps the fixture's admission limit beside `executor`.
fn two_boxes_one_worker() -> MemStore {
    let mut data = demo_data();
    let mut second = data
        .boxes
        .iter()
        .find(|row| row.id == ids::BOX)
        .expect("the fixture box")
        .clone();
    second.id = BoxId::from_uuid(Uuid::from_u128(1));
    second.hostname = "SECOND-BOX".to_owned();
    second.settings = json!({ "max_concurrent_items": 2, "executor": "worker" });
    data.boxes.push(second);
    MemStore::from_demo(data)
}

/// The snapshot a `Boxes` reply carries, or a panic naming what came back instead.
#[track_caller]
fn boxes(reply: StoreReply) -> BoxesSnapshot {
    match reply {
        StoreReply::Boxes(snapshot) => *snapshot,
        other => panic!("expected boxes: {other:?}"),
    }
}

/// The snapshot a `BoxesStale` reply carries, or a panic naming what came back instead.
#[track_caller]
fn stale(reply: StoreReply) -> BoxesSnapshot {
    match reply {
        StoreReply::BoxesStale(snapshot) => *snapshot,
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

/// An `EditBox` request: only the fields given are `Some`.
fn edit(box_id: BoxId, expected: i32, tags: Option<&[&str]>, quirks: Option<&str>) -> StoreRequest {
    StoreRequest::EditBox {
        box_id,
        expected,
        edit: BoxEdit {
            declared_tags: tags.map(|tags| tags.iter().map(|&tag| tag.to_owned()).collect()),
            quirks: quirks.map(str::to_owned),
            executor: None,
        },
    }
}

/// A `SetProbeSpec` request (MOD-51 D4): `overlay: None` clears, `expected: None` expects no row.
fn set_spec(overlay: Option<Value>, expected: Option<DateTime<Utc>>) -> StoreRequest {
    StoreRequest::SetProbeSpec { overlay, expected }
}

/// The token of the stored overlay row a snapshot carries, or a panic when there is no row.
#[track_caller]
fn spec_token(snapshot: &BoxesSnapshot) -> DateTime<Utc> {
    snapshot
        .spec
        .stored
        .as_ref()
        .map(|row| row.updated_at)
        .unwrap_or_else(|| panic!("a stored overlay row: {:?}", snapshot.spec))
}

/// The record of `id` in a snapshot, or a panic listing what the snapshot holds.
#[track_caller]
fn record(snapshot: &BoxesSnapshot, id: BoxId) -> &BoxRecord {
    snapshot
        .boxes
        .iter()
        .find(|record| record.row.id == id)
        .unwrap_or_else(|| panic!("no box {id} in {:?}", snapshot.boxes))
}

/// A stored overlay adding `terraform`: the `terraform_spec()` document of `tests/box_probe_pg.rs`.
fn terraform_spec() -> Value {
    json!({
        "tools": {
            "terraform": {
                "kind": "path",
                "names": ["terraform"],
                "version": { "args": ["version"], "pattern": "^Terraform v(\\S+)" }
            }
        }
    })
}

// -------------------------------------------------------------------------------------------
// ---- section (T4) ----
//
// The same boxes from the other end: a `SectionBench` for the keys and replies a frame cannot show
// (a request that was emitted, the token it carried), and a `Harness` or `render_section` for the
// frames a user sees. The section holds no store (`R-NF-3`), so every snapshot it is handed came
// out of `box_settings::serve`, or is one of those edited by hand to stand for a later read.
//
// Every frame snapshot runs under the digest filter (D57): the seed's digest moves whenever
// `spec.json` does, for a reason that has nothing to do with this section.
// -------------------------------------------------------------------------------------------

/// The `(filter, replacement)` every `box_settings__*` frame snapshot runs under (D57).
const DIGEST_FILTER: (&str, &str) = (r"\b[0-9a-f]{12}\b", "<digest>");

/// The snapshot a `Boxes` read answers over `store`.
async fn snap_of(store: MemStore) -> BoxesSnapshot {
    boxes(serve(&Backend::memory(store), &StoreRequest::Boxes).await)
}

/// Hands the section one read's reply and drops whatever it emitted.
fn feed(bench: &SectionBench, section: &mut BoxesSection, snapshot: &BoxesSnapshot) {
    bench.reply(section, &StoreReply::Boxes(Box::new(snapshot.clone())));
    let _ = bench.drained();
}

/// A bench and a section with `snapshot` already delivered as a read's reply.
async fn bench_with(snapshot: &BoxesSnapshot) -> (SectionBench, BoxesSection) {
    let bench = SectionBench::new().await;
    let mut section = BoxesSection::new();
    feed(&bench, &mut section, snapshot);
    (bench, section)
}

/// A settled Settings tab over `store` with the boxes section alone registered.
async fn boxes_over(store: MemStore) -> Harness {
    let mut harness =
        Harness::over(store).with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
            BoxesSection::new(),
        )])));
    harness.settle().await;
    harness
}

/// Every request the section emitted since the last drain.
fn requests(bench: &SectionBench) -> Vec<StoreRequest> {
    bench
        .drained()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect()
}

/// The request names, for assertions that care only which requests went out.
fn names(requests: &[StoreRequest]) -> Vec<&'static str> {
    requests.iter().map(StoreRequest::name).collect()
}

/// The one `EditBox` in `requests`, or a panic naming what went out instead.
#[track_caller]
fn only_edit(requests: &[StoreRequest]) -> (BoxId, i32, BoxEdit) {
    match requests {
        [
            StoreRequest::EditBox {
                box_id,
                expected,
                edit,
            },
        ] => (*box_id, *expected, edit.clone()),
        other => panic!("expected exactly one edit_box: {other:?}"),
    }
}

/// Types one key per char, as a user would: a space is `space` and a newline is `enter`, because
/// the chord parser trims a bare `" "` to nothing.
fn type_at(bench: &SectionBench, section: &mut BoxesSection, text: &str) {
    for c in text.chars() {
        let chord = match c {
            ' ' => "space".to_owned(),
            '\n' => "enter".to_owned(),
            other => other.to_string(),
        };
        bench.key(section, &chord);
    }
}

/// The tags an edit sets, as `&str`s.
fn tags_of(edit: &BoxEdit) -> Option<Vec<&str>> {
    edit.declared_tags
        .as_ref()
        .map(|tags| tags.iter().map(String::as_str).collect())
}

/// The detail pane's `host` row for `hostname`: the 14-wide label column and the form's two-cell
/// gap (MOD-115 M3), then the value.
fn host_row(hostname: &str) -> String {
    format!("{:<16}{hostname}", "host")
}

/// The detail pane's `executor` row for `executor`: the 14-wide label column and the form's
/// two-cell gap (MOD-115 M3), then the value.
fn executor_row(executor: &str) -> String {
    format!("{:<16}{executor}", "executor")
}

/// A frame's words joined by single spaces, so a sentence the detail pane wrapped reads whole. The
/// kit form's `▌` marks every row of its focused field (MOD-115 M3), so it is read as a blank.
fn words(frame: &str) -> String {
    frame
        .replace('\u{258c}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The last line of a frame that is not blank: the notice when one shows, else the hint.
fn last_line(frame: &str) -> &str {
    frame
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
}

/// The demo snapshot with the fixture box's token set to `version`.
async fn demo_at_version(version: i32) -> BoxesSnapshot {
    let mut snapshot = snap_of(MemStore::demo()).await;
    snapshot.boxes[0].row.edit_version = version;
    snapshot
}

/// A snapshot whose fixture box moved everywhere a reconnect and a probe write, but whose token
/// did not: the read a reconnect issues after an editor opened.
fn reconnected(snapshot: &BoxesSnapshot) -> BoxesSnapshot {
    let mut later = snapshot.clone();
    let row = &mut later.boxes[0].row;
    let moved = row.updated_at + chrono::Duration::hours(3);
    row.updated_at = moved;
    row.last_seen_at = moved;
    row.last_probed_at = Some(moved);
    row.os_version = "10.0.26300".to_owned();
    later
}

// ---- the probe spec editor (MOD-51 D6) ----

/// The demo world with the terraform overlay stored, so the spec editor opens over a row.
fn terraform_store() -> MemStore {
    let store = MemStore::demo();
    store.set_app_setting(spec::SETTING_KEY, terraform_spec());
    store
}

/// The demo read with its box list emptied: the spec is app-wide, so `s` still works over it.
async fn no_boxes() -> BoxesSnapshot {
    let mut snapshot = snap_of(MemStore::demo()).await;
    snapshot.boxes.clear();
    snapshot
}

/// The one `SetProbeSpec` in `requests` as `(overlay, expected)`, or a panic naming what went out.
#[track_caller]
fn only_spec(requests: &[StoreRequest]) -> (Option<Value>, Option<DateTime<Utc>>) {
    match requests {
        [StoreRequest::SetProbeSpec { overlay, expected }] => (overlay.clone(), *expected),
        other => panic!("expected exactly one set_probe_spec: {other:?}"),
    }
}

/// `keys` loaded, or a panic naming the file.
fn rebound(file: &str) -> htui::keys::Keys {
    htui::keys::load_str(file).expect("the key file loads")
}

// -------------------------------------------------------------------------------------------
// MOD-179 M2: this box's code tools (M2-D1 to M2-D4). The latest rows, the plans and the
// outcomes are built by hand with made-up keys; the runtime half is `agent_worker`'s own.
// -------------------------------------------------------------------------------------------

/// One latest row for `key`, whose box probe key is `key` too.
fn latest(key: &str, latest: Result<&str, &str>) -> ToolLatest {
    ToolLatest {
        key: key.to_owned(),
        probe: key.to_owned(),
        latest: latest.map(str::to_owned).map_err(str::to_owned),
        read_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

/// The demo snapshot with `tools` (`(name, version)`; an empty version is presence-only) added
/// to this box's probed tools.
async fn demo_with_tools(tools: &[(&str, &str)]) -> BoxesSnapshot {
    let mut snapshot = snap_of(MemStore::demo()).await;
    let record = &mut snapshot.boxes[0];
    for (name, version) in tools {
        record.tools.push(BoxTool {
            box_id: record.row.id,
            name: (*name).to_owned(),
            version: (*version).to_owned(),
            path: format!("/usr/local/bin/{name}"),
            probed_at: DateTime::<Utc>::UNIX_EPOCH,
        });
    }
    snapshot
}

/// The two rows most cases read: `faketool` 1.0.0 is installed and 1.2.0 is out; `othertool` is
/// not installed.
fn two_rows() -> StoreReply {
    StoreReply::ToolVersions(vec![
        latest("faketool", Ok("1.2.0")),
        latest("othertool", Ok("2.0.0")),
    ])
}

/// A section over the demo box with `faketool` 1.0.0 probed and [`two_rows`] read.
async fn tools_bench() -> (SectionBench, BoxesSection) {
    let snapshot = demo_with_tools(&[("faketool", "1.0.0")]).await;
    let (bench, mut section) = bench_with(&snapshot).await;
    bench.reply(&mut section, &two_rows());
    let _ = bench.drained();
    (bench, section)
}

/// A manager-route plan for `key`: `action`, from `installed` to 1.2.0.
fn tool_plan(key: &str, action: ToolAction, installed: Option<&str>) -> ToolPlan {
    ToolPlan {
        key: key.to_owned(),
        probe: key.to_owned(),
        action,
        installed: installed.map(str::to_owned),
        latest: "1.2.0".to_owned(),
        platform: "linux-x86_64".to_owned(),
        route: ToolRoute::Manager {
            manager: Manager::Mise,
            program: PathBuf::from("/usr/local/bin/mise"),
            steps: vec![vec![
                "mise".to_owned(),
                "use".to_owned(),
                "--global".to_owned(),
                format!("{key}@1.2.0"),
            ]],
            version: Some("1.2.0".to_owned()),
            index_digest: None,
        },
        license: Some("MIT".to_owned()),
        license_url: None,
        consent: None,
        planned_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

/// The frame a tool plan arrives in.
fn plan_frame(plan: &ToolPlan) -> StoreReply {
    StoreReply::Install(InstallFrame::ToolPlan(Box::new(plan.clone())))
}

/// An install of `key` that the box probe confirmed at `version`.
fn installed(
    key: &str,
    action: ToolAction,
    version: &str,
    shadowed_by: Option<&str>,
) -> StoreReply {
    StoreReply::Install(InstallFrame::ToolDone(Box::new(ToolOutcome::Installed {
        key: key.to_owned(),
        action,
        version: version.to_owned(),
        tool: ProbedTool {
            name: key.to_owned(),
            version: version.to_owned(),
            path: format!("/usr/local/bin/{key}"),
        },
        probe: some_probe(),
        record: None,
        removed_versions: Vec::new(),
        shadowed_by: shadowed_by.map(str::to_owned),
    })))
}

/// An install of `key` the box probe did not confirm.
fn failed_install(
    key: &str,
    action: ToolAction,
    reason: &str,
    restored: Option<&str>,
) -> StoreReply {
    StoreReply::Install(InstallFrame::ToolDone(Box::new(ToolOutcome::Failed {
        key: key.to_owned(),
        action,
        reason: reason.to_owned(),
        probe: some_probe(),
        restored: restored.map(str::to_owned),
        record: None,
    })))
}

/// One progress frame.
fn progress(phase: InstallPhase, done: u64, total: Option<u64>) -> StoreReply {
    StoreReply::Install(InstallFrame::Progress { phase, done, total })
}

/// `c`, `i` on the first row, the plan, `y`: a running install of `faketool` (an update).
fn run_faketool(bench: &SectionBench, section: &mut BoxesSection) {
    bench.key(section, "c");
    bench.key(section, "i");
    bench.reply(
        section,
        &plan_frame(&tool_plan("faketool", ToolAction::Update, Some("1.0.0"))),
    );
    bench.key(section, "y");
    let _ = bench.drained();
}

/// A re-probe that found nothing in particular: the outcomes carry one, nobody reads it here.
fn some_probe() -> BoxProbe {
    BoxProbe {
        box_id: ids::BOX,
        os_version: String::new(),
        cpu: String::new(),
        ram_mb: None,
        gpu_present: false,
        gpu_vendor: None,
        tools: Vec::new(),
        probed_tags: Vec::new(),
        htui_version: String::new(),
        spec_digest: String::new(),
        probed_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

mod editor;
mod executor;
mod log_level;
mod probe_spec;
mod render;
mod store;
mod tool_install;
mod tool_ready;
mod tools;
