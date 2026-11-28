//! The Skills tab's Skills view (MOD-9 milestone 3, T5): the library, the editor, the diff, the
//! token estimate, and the attachments pane with its form and repo picker, through a `Harness` over
//! the demo world.
//!
//! The Harness enters the Graphics workspace at startup, whose one project, `vulkan-tutorials`,
//! holds no attachment: every demo attachment is on `htui` (`fixtures.rs`' `skill_bindings`). The
//! attachment tests therefore switch to Platform first (`htui`, `agy`), as `integration.rs` does
//! (blueprint F-O). The library itself is global, so the library tests stay on Graphics.
//!
//! A direct write goes into the same `MemStore` through a clone: `MemStore` shares its state across
//! clones. Every read and write the view makes goes through `StoreRequest`, so "nothing was sent"
//! is checked on the store: a request that was sent is served by `settle` and would have written a
//! row.
//!
//! The demo estimates (blueprint F-I): `rust-style` v2 is ~42 tokens, v1 ~31, `tests` v1 ~32.
#![cfg(feature = "testkit")]

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use htui::agent_worker::AgentRuntime;
use htui::app::register_all;
use htui::editor::{ExternalEdit, ExternalEditOutcome};
use htui::testkit::Harness;
use htui::ui::tabs::SkillsTab;
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::driver::{AgentDriver, DriverCaps};
use htui_agent::event::{DoneEvent, DriverEvent, StopReason, TextChunk};
use htui_agent::fake::FakeAdapter;
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::{edit_agent, ids};
use htui_core::model::{
    Activation, Attachment, Binding, BindingChange, BindingKey, BindingRef, CommandId, EnvPresetId,
    EnvValue, McpServerId, McpTransport, NewCommand, NewEnvPreset, NewMcpServer, NewRepo,
    NewSkillVersion, RepoBoxPath, RepoId, SkillVersion,
};
use htui_core::model::{Agent, AgentBox, AgentId, Billing, EventKind, Scope, Transport};
use htui_core::store::{
    BLANK_SKILL_BODY, BindingHome, BundleStore, CasOutcome, MemStore, ReadStore as _, WriteStore,
};
use serde_json::json;

/// The shell over `store`, every view registered, on the Skills tab's Skills view (the tab opens
/// there, D34).
async fn open_over(store: MemStore) -> Harness {
    let mut harness = Harness::over(store);
    register_all(harness.app());
    harness.settle().await;
    harness.key("3");
    harness.settle().await;
    harness
}

/// The demo world on the Skills view.
async fn open() -> Harness {
    open_over(MemStore::demo()).await
}

/// The shell over `store` in the Platform workspace (`htui`, `agy`), on the Skills view (F-O).
async fn open_platform_over(store: MemStore) -> Harness {
    let mut harness = Harness::over(store);
    register_all(harness.app());
    harness.settle().await;
    harness.key("w");
    harness.settle().await;
    // MOD-116 M1: the Workspaces tab lists Graphics, its overview, Vulkan Tutorials, then
    // Platform; `o` opens the row's workspace and the focus stays on the tab.
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("o");
    harness.settle().await;
    assert_eq!(harness.app().top_bar.workspace, "Platform");
    harness.key("3");
    harness.settle().await;
    harness
}

/// Types `text` one key at a time: a space is `space`, a newline `enter`.
fn type_text(harness: &mut Harness, text: &str) {
    for c in text.chars() {
        match c {
            ' ' => harness.key("space"),
            '\n' => harness.key("enter"),
            c => harness.key(&c.to_string()),
        }
    }
}

/// Whether one line of `frame` holds every word of `words`, in order: a `kit::form` row, its
/// label and its value (MOD-115 M4 E5).
fn line_has(frame: &str, words: &[&str]) -> bool {
    frame.lines().any(|line| {
        let mut rest = line;
        words.iter().all(|word| match rest.find(word) {
            Some(at) => {
                rest = &rest[at + word.len()..];
                true
            }
            None => false,
        })
    })
}

/// Whether `frame` shows a pane titled `title`: a self-drawn `┌ title`, or a kit pane's
/// `╭─ title` (MOD-115 M4 L-skills, D-11: the body pane's title is a kit title; the
/// `tests/reveal.rs` pattern, the corner included so a rule elsewhere does not pass for one).
fn titled(frame: &str, title: &str) -> bool {
    frame.contains(&format!("\u{250c} {title}"))
        || frame.contains(&format!("\u{256d}\u{2500} {title}"))
}

/// Moves the list's cursor onto `name`: to the top, then down until the body pane is titled with
/// it.
fn select(harness: &mut Harness, name: &str) {
    for _ in 0..20 {
        harness.key("k");
    }
    let title = format!("{name} v");
    for _ in 0..20 {
        if titled(&harness.render(), &title) {
            return;
        }
        harness.key("j");
    }
    panic!("`{name}` is not in the library:\n{}", harness.render());
}

/// The index of the content's bottom border: the lowest frame line that opens with a corner.
/// MOD-115: the hints are drawn on it, no longer on a row of their own.
fn bottom_border(frame: &str) -> usize {
    let lines: Vec<&str> = frame.lines().collect();
    lines
        .iter()
        .rposition(|line| line.starts_with(['\u{2514}', '\u{2570}']))
        .unwrap_or_else(|| panic!("no bottom border:\n{frame}"))
}

/// The hints: the text on the content's bottom border, the rule and corners trimmed off.
fn hint(frame: &str) -> String {
    let line = frame.lines().nth(bottom_border(frame)).unwrap_or_default();
    line.trim_matches([
        '\u{2514}', '\u{2570}', '\u{2518}', '\u{256f}', '\u{2500}', ' ',
    ])
    .to_owned()
}

/// The notice: the rows under the content's bottom border, joined (it wraps).
fn notice(frame: &str) -> String {
    let lines: Vec<&str> = frame.lines().collect();
    lines[bottom_border(frame) + 1..]
        .iter()
        .map(|line| line.trim())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first frame line holding `needle`, trimmed of the pane's borders; panics when none does.
fn line_with(frame: &str, needle: &str) -> String {
    frame
        .lines()
        .find(|line| line.contains(needle))
        // MOD-115 M4 E5: a kit row opens with its gutter, and a scrollbar's thumb may stand
        // for the right border.
        .map(|line| {
            line.trim_matches(['\u{2502}', '\u{2503}', '\u{258c}', ' '])
                .to_owned()
        })
        .unwrap_or_else(|| panic!("no line holds `{needle}`:\n{frame}"))
}

/// The `~N tokens` number in `text`, the first one.
fn tokens(text: &str) -> i64 {
    let at = text
        .find(" tokens")
        .unwrap_or_else(|| panic!("no estimate in {text:?}"));
    let head = &text[..at];
    let tilde = head
        .rfind('~')
        .unwrap_or_else(|| panic!("no `~` before the estimate in {text:?}"));
    head[tilde + 1..]
        .parse()
        .unwrap_or_else(|err| panic!("`{}` is not a number: {err}", &head[tilde + 1..]))
}

/// A skill's versions, straight from the store.
async fn versions(store: &MemStore, name: &str) -> Vec<SkillVersion> {
    let skills = store.skills().await.expect("the library read");
    let Some(skill) = skills.iter().find(|skill| skill.name == name) else {
        return Vec::new();
    };
    store
        .skill_versions(skill.id)
        .await
        .expect("the versions read")
}

/// `htui`'s row for `skill` at the project level, straight from the store.
async fn htui_row(store: &MemStore, skill: htui_core::model::SkillId) -> Option<Binding> {
    store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("the attachments read")
        .into_iter()
        .find(|row| row.target == BindingRef::Skill(skill) && row.phase_id.is_none())
}

/// An `Always`, unpinned, position-0 attachment with no globs.
fn always() -> Attachment {
    Attachment {
        pinned_version: None,
        position: 0,
        activation: Activation::Always,
        globs: Vec::new(),
        languages: Vec::new(),
    }
}

/// Writes `change` at `key` straight into the shared store, as another session would.
async fn set_binding(
    store: &MemStore,
    key: BindingKey,
    expected: Option<DateTime<Utc>>,
    change: BindingChange,
) {
    let outcome = store
        .set_skill_binding(key, expected, change)
        .await
        .expect("the direct write");
    assert!(
        matches!(outcome, CasOutcome::Applied(_)),
        "the direct write applied: {outcome:?}"
    );
}

/// Adds repo `name` to `htui`, answering its id.
async fn add_repo(store: &MemStore, name: &str, is_primary: bool) -> RepoId {
    let id = RepoId::new();
    store
        .create_repo(NewRepo {
            id,
            project_id: ids::PROJECT_HTUI,
            name: name.to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            is_primary,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the repo write");
    id
}

/// Roots `repo` on the demo box, as a `repo_box_path` row (MOD-9 D126).
async fn root_on_this_box(store: &MemStore, repo: RepoId) {
    store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: repo,
            box_id: ids::BOX,
            local_path: format!("/src/{repo}"),
            updated_at: DateTime::UNIX_EPOCH,
        })
        .await
        .expect("the path write");
}

/// Sets `htui`'s demo `tests` row to `glob` over `globs` and `languages`.
async fn tests_row_as_glob(store: &MemStore, globs: &[&str], languages: &[&str]) {
    let row = htui_row(store, ids::SKILL_TESTS)
        .await
        .expect("the demo `tests` row");
    set_binding(
        store,
        BindingKey::of(&row),
        Some(row.updated_at),
        BindingChange::Attach(Attachment {
            activation: Activation::Glob,
            globs: globs.iter().map(|glob| (*glob).to_owned()).collect(),
            languages: languages.iter().map(|lang| (*lang).to_owned()).collect(),
            ..always()
        }),
    )
    .await;
}

// --- the Commands view (MOD-127 M3 T10) ---------------------------------------------------------

/// Switches the open Skills tab to the Commands view: `skills.switch_view` three times, past
/// Templates and MCP servers.
fn to_commands(harness: &mut Harness) {
    for _ in 0..3 {
        harness.key("l");
    }
}

/// One command named `name`, straight into the store, as another session would.
async fn add_command(store: &MemStore, name: &str) -> CommandId {
    let id = CommandId::new();
    store
        .create_command(NewCommand {
            id,
            name: name.to_owned(),
            description: format!("the {name} routine"),
            body: format!("Run the {name} routine.\nReport what it found."),
            created_by: ids::USER,
        })
        .await
        .expect("the command write");
    id
}

/// The commands the store holds, by name.
async fn commands(store: &MemStore) -> Vec<htui_core::model::Command> {
    store.commands().await.expect("the commands read")
}

// --- the MCP servers view (MOD-127 M2 T8) -------------------------------------------------------

/// Switches the open Skills tab to the MCP servers view: `skills.switch_view` twice, past
/// Templates.
fn to_servers(harness: &mut Harness) {
    harness.key("l");
    harness.key("l");
}

/// One stdio server named `name`, straight into the store, as another session would.
async fn add_server(store: &MemStore, name: &str) -> McpServerId {
    let id = McpServerId::new();
    store
        .create_mcp_server(NewMcpServer {
            id,
            name: name.to_owned(),
            description: format!("the {name} tools"),
            transport: McpTransport::Stdio,
            command: format!("mcp-{name}"),
            args: vec!["--stdio".to_owned()],
            url: None,
            headers: Vec::new(),
            env: vec![
                ("LOG".to_owned(), EnvValue::Literal("info".to_owned())),
                (
                    "DOCS_KEY".to_owned(),
                    EnvValue::Secret("DOCS_API_KEY".to_owned()),
                ),
            ],
            allow: vec!["search".to_owned()],
            deny: vec!["delete".to_owned()],
            created_by: ids::USER,
        })
        .await
        .expect("the server write");
    id
}

/// The servers a person made, by name: the rows the seeded tools catalogue owns (MOD-128 M1 T5,
/// the demo is seeded as a database is) are left out.
async fn servers(store: &MemStore) -> Vec<htui_core::model::McpServer> {
    let owned: Vec<McpServerId> = BundleStore::bundle_entries(store)
        .await
        .expect("the tools entries read")
        .into_iter()
        .flat_map(|entry| entry.parts)
        .map(|part| part.server)
        .collect();
    store
        .mcp_servers()
        .await
        .expect("the servers read")
        .into_iter()
        .filter(|row| !owned.contains(&row.id))
        .collect()
}

// --- the Env presets view (MOD-127 M3 T11) ------------------------------------------------------

/// Switches the open Skills tab to the Env presets view: `skills.switch_view` four times, past
/// Templates, MCP servers and Commands.
fn to_env_presets(harness: &mut Harness) {
    for _ in 0..4 {
        harness.key("l");
    }
}

/// One env preset named `name`, straight into the store, as another session would.
async fn add_env_preset(store: &MemStore, name: &str) -> EnvPresetId {
    let id = EnvPresetId::new();
    store
        .create_env_preset(NewEnvPreset {
            id,
            name: name.to_owned(),
            description: format!("the {name} settings"),
            entries: vec![
                (
                    "LOG_LEVEL".to_owned(),
                    EnvValue::Literal("debug".to_owned()),
                ),
                (
                    "DOCS_KEY".to_owned(),
                    EnvValue::Secret("DOCS_API_KEY".to_owned()),
                ),
            ],
            created_by: ids::USER,
        })
        .await
        .expect("the env preset write");
    id
}

/// The env presets the store holds, by name.
async fn env_presets(store: &MemStore) -> Vec<htui_core::model::EnvPreset> {
    store.env_presets().await.expect("the env presets read")
}

/// The head of the skill named `name`, straight from the store.
async fn head(store: &MemStore, name: &str) -> Option<SkillVersion> {
    versions(store, name).await.pop()
}

/// The skill named `name`, straight from the store.
async fn skill_row(store: &MemStore, name: &str) -> Option<htui_core::model::Skill> {
    store
        .skills()
        .await
        .expect("the library read")
        .into_iter()
        .find(|skill| skill.name == name)
}

mod command_editor;
mod deletes;
mod library;
mod presets;
mod proposal;
mod rebound_keys;
mod server_forms;
mod skill_import;
mod source_prefill;
mod tools;
