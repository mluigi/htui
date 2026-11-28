//! Settings tab tests: the section registry and MOD-2's agent section (`R-TUI-8`, plan T10).
//!
//! Everything runs through `Harness` and the tab's public surface, at the 100x30 frame the whole
//! snapshot suite is pinned to.
#![cfg(feature = "testkit")]

use htui::agent_settings::{self, AgentDraft, AgentWrite};
use htui::app::{Action, Ctx, Handled};
use htui::qdrant_settings_info::{QdrantSnapshot, QdrantState, UrlRowState};
use htui::secrets_settings::{DEMO_SESSION, Redacted};
use htui::store_worker::{
    AuthFrame, InstallFrame, Origin, RequestEnvelope, StoreReply, StoreRequest,
};
use htui::testkit::{Harness, SectionBench};
use htui::ui::Theme;
use htui::ui::kit::pane::chip_strip;
use htui::ui::kit::text::{Tone, notice};
use htui::ui::tabs::settings::{
    AgentsSection, BoxesSection, ConnectionSection, HierarchySection, KindsSection,
    PersonasSection, ProjectTypesSection, PromptSection, QdrantSection, QueueSection,
    SecretsSection, SectionId, SettingsSection, SettingsTab,
};
use htui::ui::text_field::PASTE_DOES_NOT_FIT;
use htui_agent::acp::Handshake;
use htui_agent::auth::loopback::{
    self, Advertised, DELIVERY_IN_FLIGHT, DeliverError, ListenerReply, NO_LOOPBACK_REDIRECT,
    PASTE_MAX, PasteError,
};
use htui_agent::auth::{AuthCall, AuthChoice, AuthMethodInfo};
use htui_agent::install::InstallRecord;
use htui_agent::probe::{CredentialTier, ProbeSnapshot, ProbeSource, ProbeStatus, agent_box_row};
use htui_agent::{ArchiveFormat, InstallOutcome, InstallPhase, InstallPlan, ManualSteps};
use htui_core::model::{Agent, AgentBox, AgentId, AgentSummary, Billing, BoxId, Scope, Transport};
use htui_core::store::{MemStore, WriteStore};
use htui_store::{Backend, Started};
use ratatui::Frame;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent};

/// The scope of the demo fixture's first workspace: `Scope` has no `Default`, and a section that
/// ignores the scope should still be handed a real one.
async fn demo_scope() -> Scope {
    let workspaces = MemStore::demo()
        .workspaces()
        .await
        .expect("the memory store never fails");
    Scope::from_workspace(workspaces.first().expect("the fixture has a workspace"))
}

/// How wide this file draws a section: 100 columns, unbordered, the size the whole snapshot suite
/// is pinned to.
const SECTION_WIDE: u16 = 100;

/// How wide the *running app* draws it: the Settings pane's border costs two columns of the same
/// 100 (hazard H-12), and 98 is the width D76's ranking was decided at. The one case that has to be
/// asserted here rather than at 100 is [`the_on_box_column_holds_the_whole_unauthenticated_verdict`]
/// — the eighth column is the `Min` one, so it is the only column whose width differs between the
/// two, and a verdict that fitted at 100 and clipped at 98 would be a pass over a broken screen.
const SECTION_BORDERED: u16 = 98;

/// Draws one section into a `width`x30 buffer.
fn draw_section_at(section: &dyn SettingsSection, ctx: &Ctx<'_>, width: u16) -> Buffer {
    let mut terminal = Terminal::with_options(
        TestBackend::new(width, 30),
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, width, 30)),
        },
    )
    .expect("a test terminal");
    terminal
        .draw(|frame| section.render(frame, frame.area(), ctx))
        .expect("the section draws");
    terminal.backend().buffer().clone()
}

/// Draws one section into a [`SECTION_WIDE`]x30 buffer, the size the whole snapshot suite is
/// pinned to.
fn draw_section(section: &dyn SettingsSection, ctx: &Ctx<'_>) -> Buffer {
    draw_section_at(section, ctx, SECTION_WIDE)
}

/// One drawn buffer as text, the way `Harness::render` returns a whole frame.
fn text_of(buffer: &Buffer) -> String {
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Renders one section into a [`SECTION_WIDE`]x30 buffer and returns it as text.
fn render_section(section: &dyn SettingsSection, ctx: &Ctx<'_>) -> String {
    text_of(&draw_section(section, ctx))
}

/// Renders one section at a width of its own, for the case whose subject *is* the width.
fn render_section_at(section: &dyn SettingsSection, ctx: &Ctx<'_>, width: u16) -> String {
    text_of(&draw_section_at(section, ctx, width))
}

/// The lines a section drew with the cursor's mark: `kit::list`'s gutter (`▌`) in the Settings
/// accent (MOD-115 M3), each without that gutter cell, so a line reads from its first cell.
///
/// The row cursor is a *style*, not a character: nothing in the row's own text says which row is
/// highlighted, so a test that only read [`render_section`] could not tell a moved cursor from a
/// stuck one.
fn accented_lines(section: &dyn SettingsSection, ctx: &Ctx<'_>) -> Vec<String> {
    let accent = ctx.accent().fg.unwrap_or(Color::Reset);
    let buffer = draw_section(section, ctx);
    (0..buffer.area.height)
        .filter(|y| buffer[(0, *y)].symbol() == GUTTER && buffer[(0, *y)].fg == accent)
        .map(|y| {
            (1..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// What the `on this box` cell reads for a probe that found no login (MOD-83, D-18): 13 cells,
/// the column whole.
const NEEDS_LOGIN: &str = "\u{26a0} needs login";

/// `kit::list`'s cursor mark, in front of the cursor's row and the focused form row.
const GUTTER: &str = "\u{258c}";

/// `line` without its first cell, `kit::list`'s gutter (MOD-115 M3): a blank, or [`GUTTER`].
fn content(line: &str) -> &str {
    line.char_indices().nth(1).map_or("", |(at, _)| &line[at..])
}

/// A settled Settings tab over `store`, with the agent section registered.
async fn settings_over(store: MemStore) -> Harness {
    let mut harness =
        Harness::over(store).with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
            AgentsSection::new(),
        )])));
    harness.settle().await;
    harness
}

/// One registry row whose `agent_box` carries `probe`, for the column's own table (MOD-2 D54).
fn probed_row(
    name: &str,
    enabled: bool,
    version: Option<&str>,
    probe: Option<Value>,
) -> AgentSummary {
    let mut summary = AgentSummary {
        agent: Agent {
            id: AgentId::new(),
            name: name.to_owned(),
            transport: Transport::Acp,
            billing: Billing::Subscription,
            models: Vec::new(),
            default_model: None,
            launch: json!({}),
            settings: json!({}),
            enabled: true,
            created_at: htui_core::fixtures::demo_at(0, 0),
            updated_at: htui_core::fixtures::demo_at(0, 0),
        },
        on_box: None,
        user_off: false,
    };
    summary.on_box = Some(AgentBox {
        agent_id: summary.agent.id,
        box_id: BoxId::new(),
        enabled,
        version: version.map(str::to_owned),
        path: None,
        probed_at: Some(htui_core::fixtures::demo_at(0, 0)),
        quota: None,
        quota_at: None,
        updated_at: htui_core::fixtures::demo_at(0, 0),
        probe,
    });
    summary
}

// -------------------------------------------------------------------------------------------
// MOD-20 T8: the row cursor, `i`, and the install pane (blueprint B.12)
// -------------------------------------------------------------------------------------------

/// One registry row, with or without a declared install source.
///
/// The id is made up and so is the tool: `R-AGT-5` says no vendor is named in `src/`, and a test
/// that spelled one would be asserting the seeds rather than the section.
fn registry_row(name: &str, declares: bool) -> AgentSummary {
    let mut discovery = json!({
        "tools": {
            "demo_server": {
                "kind": "glob",
                "patterns": ["%HTUI_AGENTS_ROOT%/demo-acp/*/demo_server"],
            },
        },
        "handshake": true,
    });
    if declares {
        discovery["install"] =
            json!({ "source": "acp_registry", "id": "demo-acp", "tool": "demo_server" });
    }
    let mut summary = probed_row(name, true, None, None);
    summary.on_box = None;
    summary.agent.launch = json!({
        "command": "${demo_server}",
        "args": [],
        "env": {},
        "discovery": discovery,
    });
    summary
}

/// The plan the consent pane draws, for the row `agent_id` names.
///
/// Hand-built rather than produced by `plan()`: this file's subject is what the section does with
/// a plan, and a pre-flight in front of every case would put a registry read on the path of a
/// test about rendering. It is exactly the value `StoreReply::Install(Plan)` carries.
fn demo_plan(agent_id: AgentId, agent_name: &str, sha256: Option<&str>) -> InstallPlan {
    InstallPlan {
        agent_id,
        agent_name: agent_name.to_owned(),
        tool: "demo_server".to_owned(),
        registry_id: "demo-acp".to_owned(),
        registry_name: "Demo".to_owned(),
        version: "1.2.3".to_owned(),
        platform: "linux-x86_64".to_owned(),
        archive_url: "http://127.0.0.1:1/archive.zip".to_owned(),
        format: ArchiveFormat::Zip,
        content_length: Some(4 * 1024 * 1024),
        sha256: sha256.map(str::to_owned),
        cmd: "./demo_server".to_owned(),
        args: Vec::new(),
        env: BTreeMap::new(),
        license: Some("proprietary".to_owned()),
        license_url: Some("http://127.0.0.1:1/terms".to_owned()),
        root: PathBuf::from("/tmp/htui-agents"),
        install_dir: PathBuf::from("/tmp/htui-agents/demo-acp/1.2.3"),
        existing_versions: vec!["1.2.2".to_owned()],
        available_bytes: Some(64 * 1024 * 1024),
        need_bytes: Some(16 * 1024 * 1024),
        args_differ: false,
        consent: None,
        recorded: None,
        registry_cached_age_secs: None,
        planned_at: htui_core::fixtures::demo_at(0, 0),
    }
}

fn section_over(bench: &SectionBench, rows: Vec<AgentSummary>) -> AgentsSection {
    let mut section = AgentsSection::new();
    bench.reply(&mut section, &StoreReply::Agents(rows));
    section
}

/// The `on this box` cell of one row, which is the last column of its line.
///
/// By character offset since D73's `quota` column landed in front of it: that cell holds spaces of
/// its own, so the columns after it can no longer be counted in words.
fn on_box_cell(rendered: &str, name: &str) -> String {
    row_line(rendered, name)
        .chars()
        .skip(ON_BOX_AT)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// One `on this box` expectation as the eighth column can actually draw it.
///
/// [`ON_BOX_WIDTH`] characters, at **every** render width since D89 made this the donor column and
/// `name` the flexible one. That is a wider net than it used to be: under D76 this column grew with
/// the terminal and only the bordered 98 clipped, so an expectation written whole passed at 100 and
/// the one case that mattered was asserted at 98. Now `unauthenticated` and `choose a method` (15
/// each) clip everywhere, and [`the_name_column_holds_the_whole_row_name_and_on_this_box_pays`] is
/// where that is recorded as the price rather than as damage. The install progress cells
/// (`downloading 12.0 MB`, 19) were already over the line before D76 and no width was ever spent on
/// them.
///
/// So the expectations stay written **whole**, because they are what the section computed and a
/// test with `unauthenticat` inlined in it would read as a bug rather than as a packing decision;
/// this clips them the way the frame does.
fn as_drawn(expected: &str) -> String {
    // Since MOD-115 M3 a cell is fitted with `…` (`cells::fit`): one cell less, then the mark.
    if expected.chars().count() > ON_BOX_WIDTH {
        let kept: String = expected.chars().take(ON_BOX_WIDTH - 1).collect();
        return format!("{kept}\u{2026}");
    }
    expected.trim_end().to_owned()
}

/// How wide the `default` column is since D76: exactly `gemini-3.7-flash-high`, the longest id the
/// seeds carry. D89 did not touch it — it is D76's #1 and the one column D89's donor search was
/// forbidden to reach.
const DEFAULT_WIDTH: usize = 21;

/// How wide `on this box` draws — **13 at every width since D89**, which is the price D89 states.
///
/// It was the `Min` column under D76 and grew with the terminal; it is fixed now, because D89 made
/// `name` the flexible one and `on this box` the donor that paid for it. So `unauthenticated` (15)
/// and `choose a method` (15) clip at *every* width rather than at the narrow one only, which is
/// what [`the_name_column_holds_the_whole_row_name_and_on_this_box_pays`] records.
const ON_BOX_WIDTH: usize = 13;

const ON_BOX_AT: usize = on_box_at(SECTION_WIDE as usize);

/// The eight headers, in order.
///
/// D76 made them the floor of the packing: the width for a whole model id came out of the other
/// seven columns, and a column shrunk past its own header would have bought that width with a word
/// nobody can read. Asserted as a set rather than as one pinned line so that a ninth column
/// (MOD-23's editor, MOD-12's caps section) fails this on the word it clipped.
const HEADERS: [&str; 8] = [
    "name",
    "transport",
    "billing",
    "models",
    "default",
    "enabled",
    "quota",
    "on this box",
];

/// `agy`'s seeded `default_model` (`crates/htui-core/seeds/agent_agy.json`), and the longest id in
/// the fixture at 21 characters.
const SEEDED_MODEL: &str = "gemini-3.7-flash-high";

/// One cell of a row rendered at a width of this file's own choosing, for the one case whose
/// subject *is* the width.
///
/// Needed since D89: `name` is the flexible column, so every column after it starts somewhere that
/// depends on the render, and the constants above are only true at [`SECTION_WIDE`].
fn cell_at(rendered: &str, name: &str, section: usize, from: usize, width: usize) -> String {
    let drawn = name.chars().take(name_width(section)).collect::<String>();
    rendered
        .lines()
        .map(content)
        .find(|line| line.starts_with(&drawn))
        .unwrap_or_else(|| panic!("the `{name}` row is rendered:\n{rendered}"))
        .chars()
        .skip(from)
        .take(width)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// The rendered line one row drew, by the name in its first column **as the column drew it**.
///
/// Clipped to [`NAME_WIDTH`] because four of this file's made-up row names are longer than that
/// (`needs-auth`, `spend-only`, `unparsable`, `loginable`) and no registry name is. A case keeps
/// naming its row the way it registered it; this is where the difference between the two is
/// absorbed, once, instead of in every call site.
fn row_line<'a>(rendered: &'a str, name: &str) -> &'a str {
    let drawn = name.chars().take(NAME_WIDTH).collect::<String>();
    rendered
        .lines()
        .map(content)
        .find(|line| line.starts_with(&drawn))
        .unwrap_or_else(|| panic!("the `{name}` row is rendered:\n{rendered}"))
}

/// An absolute path under the temp directory. Built rather than written out, because `/opt/x` is
/// not absolute on Windows (blueprint H-17). Never created: the form checks the shape, and whether
/// it is a file is the worker's check.
fn tool_path(leaf: &str) -> String {
    std::env::temp_dir().join(leaf).display().to_string()
}

/// [`paths_row`] with the probe's verdict chosen.
fn paths_row_with(
    name: &str,
    tools: &[&str],
    stored: &[(&str, &str)],
    source: ProbeSource,
    status: ProbeStatus,
) -> AgentSummary {
    let mut summary = registry_row(name, false);
    let declared: serde_json::Map<String, Value> = tools
        .iter()
        .map(|tool| {
            (
                (*tool).to_owned(),
                json!({ "kind": "path", "names": [tool] }),
            )
        })
        .collect();
    summary.agent.launch = json!({
        "command": format!("${{{}}}", tools.first().copied().unwrap_or("none")),
        "args": [],
        "env": {},
        "discovery": { "tools": declared, "handshake": true },
    });
    // Through `agent_box_row`, as `login_row` goes through `ProbeSnapshot`: the section reads the
    // map back with `ProbeSnapshot::from_row`, and a hand-written document might not parse.
    let snapshot = paths_snapshot(stored, source, status);
    summary.on_box = Some(agent_box_row(
        &summary.agent,
        BoxId::new(),
        &snapshot,
        htui_core::fixtures::demo_at(0, 0),
    ));
    summary
}

// -------------------------------------------------------------------------------------------
// MOD-22 T3: p, the paste field and the delivery (plan D270-D272; blueprint §4)
// -------------------------------------------------------------------------------------------

/// The authorization code every paste here carries: a sentinel, so that its **absence** can be
/// asserted from every render and every emitted request (the credential rule, plan D273). No
/// assertion message in this block prints a pasted text or a request that carries one.
const CODE: &str = "CODE-SENTINEL-4f1c";

/// The `state` the link advertises and a good paste repeats.
const STATE: &str = "STATE-SENTINEL-9a2e";

/// The keys line while the paste field is open (D270).
const HINT_PASTING: &str = "Enter sends \u{b7} Esc cancels";

/// The same, with the paste field open over [`LOOPBACK_LINK`].
fn pasting_over(bench: &SectionBench) -> AgentsSection {
    let mut section = running_over(bench, LOOPBACK_LINK);
    assert_eq!(bench.key(&mut section, "p"), Handled::Consumed);
    let _ = bench.drained();
    section
}

/// The idle keys line (D245), written out rather than read from the section: this is the pin.
const IDLE_KEYS: &str = "j/k select \u{b7} n new \u{b7} e edit \u{b7} m paths \u{b7} t this box \u{b7} r probe \u{b7} i install \u{b7} a authenticate";

/// The idle note line, the one limit of this section that is not a key (MOD-2 D73).
const IDLE_NOTE: &str = "quota latches per chat, r cannot refresh it";

/// What an edit that changed nothing says (blueprint §5.1).
const UNCHANGED: &str = "nothing changed; nothing was written";

/// `settings/mod.rs`'s `changed_elsewhere(retry)` under the compiled keys, which is `pub(crate)`:
/// the section's own sentence for a spent token under an open editor.
const CHANGED_ELSEWHERE: &str = "changed elsewhere since you opened it \u{2014} reloaded; Enter retries against the current row";

/// Types `text` into a section one character at a time, as a terminal delivers it.
fn typed(bench: &SectionBench, section: &mut AgentsSection, text: &str) {
    for c in text.chars() {
        let mut ctx = bench.ctx();
        section.on_key(KeyEvent::from(KeyCode::Char(c)), &mut ctx);
    }
}

/// Presses `chord` `times` times.
fn pressed(bench: &SectionBench, section: &mut AgentsSection, chord: &str, times: usize) {
    for _ in 0..times {
        bench.key(section, chord);
    }
}

/// The text of one form field as drawn, or `None` when the form has no such field.
fn field_of(rendered: &str, label: &str) -> Option<String> {
    form_value(rendered, label, LABEL_WIDTH)
}

/// The value of the `kit::form` row labelled `label` in a label column `column` cells wide
/// (MOD-115 M3): behind the gutter, the label padded to the column, then two blanks. An empty
/// field draws its label alone, which the trimmed line ends on.
fn form_value(rendered: &str, label: &str, column: usize) -> Option<String> {
    let prefix = format!("{label:<column$}  ");
    rendered.lines().map(content).find_map(|line| {
        if line == label {
            return Some(String::new());
        }
        line.strip_prefix(prefix.as_str())
            .map(|rest| rest.trim().to_owned())
    })
}

/// The section's last line: the note (D245).
fn note_line(rendered: &str) -> String {
    content(
        rendered
            .lines()
            .last()
            .expect("the section always draws a note line"),
    )
    .to_owned()
}

/// A registry row carrying a model list, a default and a stamp of its own, so an edit has
/// something to prefill and a token to send.
fn editable_row(name: &str) -> AgentSummary {
    let mut row = registry_row(name, false);
    row.agent.models = vec!["m1".to_owned(), "m2".to_owned()];
    row.agent.default_model = Some("m1".to_owned());
    row.agent.launch["args"] = json!(["--flag", "a b"]);
    row.agent.updated_at = htui_core::fixtures::demo_at(1, 0);
    row
}

/// The `AgentWritten` reply a write is answered with.
fn written(agents: Vec<AgentSummary>, outcome: AgentWrite) -> StoreReply {
    StoreReply::AgentWritten { agents, outcome }
}

/// One manifest record, for an outcome a test hands the section.
fn demo_record() -> InstallRecord {
    InstallRecord {
        sha256: "ab".repeat(32),
        published: true,
        archive: "http://127.0.0.1:1/archive.zip".to_owned(),
        platform: "linux-x86_64".to_owned(),
        installed_at: htui_core::fixtures::demo_at(0, 0),
    }
}

/// The `agent_box` row a probe would have written for `agent_id`.
fn probed_box(agent_id: AgentId) -> AgentBox {
    AgentBox {
        agent_id,
        box_id: BoxId::new(),
        enabled: true,
        version: Some("9.9.9".to_owned()),
        path: None,
        probed_at: Some(htui_core::fixtures::demo_at(0, 0)),
        quota: None,
        quota_at: None,
        updated_at: htui_core::fixtures::demo_at(0, 0),
        probe: Some(json!({ "status": "ready", "source": "probe" })),
    }
}

// -------------------------------------------------------------------------------------------
// MOD-21 T7: `a`, the chooser and the login stream (plan D20, blueprint B.10)
// -------------------------------------------------------------------------------------------

/// The method id the chooser is fed with, and the one `Enter` sends back.
///
/// Made up, like every other id in this file (`R-AGT-5`): the chooser is fed by the agent's own
/// live `initialize` answer, so a case only ever needs *an* id and never a real one.
const METHOD: &str = "m-one";

/// A registry row a login may be offered on: `acp`, probed, and advertising `auth_methods`.
///
/// Built through [`ProbeSnapshot`] rather than as hand-written JSON because the section reads it
/// back through `ProbeSnapshot::from_row`: a case that spelled the document by hand would pass on
/// a section that read a field the probe does not write.
fn login_row(name: &str, status: ProbeStatus, auth_methods: &[&str]) -> AgentSummary {
    let snapshot = ProbeSnapshot {
        transport: Transport::Acp,
        resolved: None,
        tools: BTreeMap::new(),
        handshake: Some(Handshake {
            at: htui_core::fixtures::demo_at(0, 0),
            protocol_version: 1,
            agent_name: Some(name.to_owned()),
            agent_version: Some("0.0.0".to_owned()),
            capabilities: json!({}),
            auth_methods: auth_methods.iter().map(|id| (*id).to_owned()).collect(),
        }),
        credential: Some(CredentialTier::Absent),
        status,
        stderr_tail: None,
        source: ProbeSource::Probe,
        manual: BTreeMap::new(),
    };
    probed_row(name, true, Some("1.1.1"), Some(snapshot.to_value()))
}

/// The error texts of one drain, without emptying the queue a second time.
fn errors_of(emitted: &[Action]) -> Vec<String> {
    emitted
        .iter()
        .filter_map(|action| match action {
            Action::Error(message) => Some(message.clone()),
            _ => None,
        })
        .collect()
}

/// Whether a drain asked the store for anything at all.
fn asked_anything(emitted: &[Action]) -> bool {
    emitted
        .iter()
        .any(|action| matches!(action, Action::Store(_)))
}

/// A section with one row a login is offered on, already past `a` and past the method list.
fn chooser_over(bench: &SectionBench, logout: bool, hidden: usize) -> AgentsSection {
    let mut section = section_over(
        bench,
        vec![login_row(
            "loginable",
            ProbeStatus::Unauthenticated,
            &[METHOD, OTHER_METHOD],
        )],
    );
    bench.key(&mut section, "a");
    bench.reply(&mut section, &methods_frame(logout, hidden));
    let _ = bench.drained();
    section
}

/// The store requests a section sent since the queue was last drained, but the Qdrant probe the
/// Qdrant section asks for after each snapshot (MOD-160 P-11): `tests/qdrant_settings.rs` asserts
/// that one.
fn requests_of(bench: &SectionBench) -> Vec<StoreRequest> {
    bench
        .drained()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(StoreRequest::ProbeQdrant) => None,
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect()
}

/// A second section, so the strip has something to cycle between whichever product sections are
/// registered.
#[derive(Debug, Default)]
struct ProbeSection;

/// The `name` column at the width this file's snapshot suite renders in.
const NAME_WIDTH: usize = name_width(SECTION_WIDE as usize);

/// The snapshot a probe wrote over `stored`, with `0.48.0` as the handshake's version.
fn paths_snapshot(
    stored: &[(&str, &str)],
    source: ProbeSource,
    status: ProbeStatus,
) -> ProbeSnapshot {
    ProbeSnapshot {
        transport: Transport::Acp,
        resolved: None,
        tools: BTreeMap::new(),
        handshake: Some(Handshake {
            at: htui_core::fixtures::demo_at(0, 0),
            protocol_version: 1,
            agent_name: None,
            agent_version: Some("0.48.0".to_owned()),
            capabilities: json!({}),
            auth_methods: Vec::new(),
        }),
        credential: None,
        status,
        stderr_tail: None,
        source,
        manual: stored
            .iter()
            .map(|(tool, path)| ((*tool).to_owned(), (*path).to_owned()))
            .collect(),
    }
}

/// A link advertising a loopback redirect. The port is fixed so the snapshot is deterministic;
/// nothing in this block connects to it.
const LOOPBACK_LINK: &str =
    "https://h.invalid/o?redirect_uri=http%3A%2F%2F127.0.0.1%3A39879%2F&state=STATE-SENTINEL-9a2e";

/// A section past `a`, the method list and `Enter`, whose flow has printed `link`.
fn running_over(bench: &SectionBench, link: &str) -> AgentsSection {
    let mut section = chooser_over(bench, false, 0);
    bench.key(&mut section, "Enter");
    bench.reply(
        &mut section,
        &StoreReply::Auth(AuthFrame::Url(link.to_owned())),
    );
    let _ = bench.drained();
    section
}

// -------------------------------------------------------------------------------------------
// MOD-23 T3: the registry editor (plan D230-D232, D244, D245; blueprint §5)
// -------------------------------------------------------------------------------------------

/// The label column of the form: `default model` and `enabled (y/n)` are both 13 wide (D231);
/// MOD-91's `mods (y/n)` (10) fits inside it. `kit::form` adds one cell to the longest label
/// (MOD-115 M3), so the column is 14.
const LABEL_WIDTH: usize = 14;

/// A second one, so `j` has somewhere to go.
const OTHER_METHOD: &str = "m-two";

/// The method list a live flow answers `AuthStart` with.
fn methods_frame(logout: bool, hidden: usize) -> StoreReply {
    StoreReply::Auth(AuthFrame::Methods {
        methods: vec![
            AuthMethodInfo {
                id: METHOD.to_owned(),
                name: "One".to_owned(),
                description: Some("the first way in".to_owned()),
            },
            AuthMethodInfo {
                id: OTHER_METHOD.to_owned(),
                name: "Two".to_owned(),
                description: None,
            },
        ],
        logout,
        hidden: (0..hidden)
            .map(|n| AuthMethodInfo {
                id: format!("t-{n}"),
                name: format!("Terminal {n}"),
                description: None,
            })
            .collect(),
    })
}

/// How wide the `name` column draws at a given section width — D89's reversal of D76's ranking.
///
/// `name` is `Constraint::Fill(1)` and therefore the column that absorbs the slack, so its width is
/// a **function of the render** rather than a constant, and so is the position of every column
/// after it. 10 at [`SECTION_BORDERED`], 12 at [`SECTION_WIDE`], 32 at a 120-column terminal, 112 at
/// 200. There is no cap and no tuned floor: "as wide as the terminal allows" is the whole rule.
///
/// It is also why [`row_line`] finds a row by the name **as drawn**: four of this file's made-up
/// row names are longer than the narrow widths (`needs-auth`, `spend-only`, `unparsable`,
/// `loginable`), and no registry name is.
const fn name_width(section: usize) -> usize {
    section - GUTTER_CELLS - FIXED_TOTAL - GAPS
}

/// Where the `default` column starts: `name`'s own width, then `transport`'s 9, `billing`'s 12 and
/// `models`' 6, plus one space of `column_spacing` after each.
const fn default_at(section: usize) -> usize {
    name_width(section) + 1 + 9 + 1 + 12 + 1 + 6 + 1
}

/// Where `on this box` starts: [`quota_at`] plus the quota column's own 13 (D76) and its space.
const fn on_box_at(section: usize) -> usize {
    quota_at(section) + 13 + 1
}

/// What the seven **fixed** columns cost together since D89: `transport` 9, `billing` 12, `models`
/// 6, `default` 21, `enabled` 7, `quota` 13, `on this box` 13.
///
/// Seven, not eight, because D89 made `name` the flexible one. Every other column sits at its own
/// longest string, which is the arithmetic behind "widening `name` is never free": there is nothing
/// in this figure that is not already being spent.
const FIXED_TOTAL: usize = 80;

/// The `column_spacing` this table draws: one column between each pair of eight, so seven.
const GAPS: usize = 7;

/// `kit::list`'s gutter, in front of every row and the header (MOD-115 M3).
const GUTTER_CELLS: usize = 1;

/// Where the `quota` column starts: [`default_at`] plus `default`'s 21 and `enabled`'s 7, each with
/// its space.
const fn quota_at(section: usize) -> usize {
    default_at(section) + DEFAULT_WIDTH + 1 + 6 + 1
}

mod agent_form;
mod columns;
mod install;
mod keys;
mod login;
mod login_paste;
mod navigation;
mod qdrant;
mod registry;
mod row_switch;
mod table;
mod tool_paths;
