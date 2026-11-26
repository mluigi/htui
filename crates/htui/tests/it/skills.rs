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

// --- snapshots ---------------------------------------------------------------------------------

#[tokio::test]
async fn the_library_lists_the_skills_with_body_and_estimate() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    let frame = harness.render();
    assert!(frame.contains(" Skills "), "the list block: {frame}");
    assert!(
        frame.contains("  rust-style             v2"),
        "a library row names its head: {frame}"
    );
    assert!(
        frame.contains("  tests                  v1"),
        "every skill is listed: {frame}"
    );
    assert!(
        frame.contains("rust-style v2 (head v2) \u{b7} ~42 tokens"),
        "the body pane's title carries the estimate: {frame}"
    );
    assert!(
        frame.contains("House Rust conventions"),
        "the description heads the body: {frame}"
    );
    assert!(
        frame.contains("Prefer `expect` with a reason. One error enum per crate."),
        "the head's body: {frame}"
    );
    insta::assert_snapshot!("library", frame);
    // MOD-115 M4 Q2: the list shows its own keys; the shown skill's are the body's, on its
    // bottom border once it is focused.
    harness.key("tab");
    let body = hint(&harness.render());
    for keys in [
        ",/. version",
        "b base",
        "d diff",
        "e edit",
        "i info",
        "a attach",
    ] {
        assert!(body.contains(keys), "`{keys}` on the body: {body}");
    }
}

#[tokio::test]
async fn the_editor_opens_on_the_shown_version() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key("e");
    harness.key("Z");
    let frame = harness.render();
    assert!(hint(&frame).contains("Ctrl+s save"), "{frame}");
    assert!(
        frame.contains("rust-style \u{b7} editing from v2, saves v3"),
        "the editor's title: {frame}"
    );
    assert!(frame.contains("ZPrefer"), "the typed char: {frame}");
    insta::assert_snapshot!("edit", frame);
}

#[tokio::test]
async fn any_two_versions_diff() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key(",");
    harness.key("b");
    harness.key(".");
    harness.key("d");
    let frame = harness.render();
    assert!(
        frame.contains("diff v1 \u{2192} v2"),
        "the pane title: {frame}"
    );
    assert!(
        frame
            .lines()
            .any(|line| line.contains("+Prefer") && line.contains("One error enum per crate.")),
        "the added line: {frame}"
    );
    insta::assert_snapshot!("diff_two_versions", frame);
}

#[tokio::test]
async fn the_attachments_pane_lists_global_projects_and_phases() {
    // MOD-127 M1 T4: a workspace row sits between `global` and the projects.
    let store = MemStore::demo();
    set_binding(
        &store,
        BindingKey::workspace(ids::SKILL_RUST_STYLE, ids::WORKSPACE_PLATFORM),
        None,
        BindingChange::Attach(Attachment {
            position: 3,
            ..always()
        }),
    )
    .await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    let frame = harness.render();
    assert!(
        frame.contains("attachments \u{b7} rust-style"),
        "the pane's title: {frame}"
    );
    for label in [
        "global",
        "workspace Platform",
        "htui",
        "  analysis \u{203a} research",
    ] {
        assert!(frame.contains(label), "row `{label}`: {frame}");
    }
    assert!(
        line_with(&frame, "workspace Platform").ends_with("always \u{b7} latest \u{b7} pos 3"),
        "the workspace row's summary: {frame}"
    );
    let at = |label: &str| {
        frame
            .lines()
            .position(|line| line.contains(label))
            .unwrap_or_else(|| panic!("no row `{label}`: {frame}"))
    };
    assert!(
        at("global") < at("workspace Platform") && at("workspace Platform") < at("htui"),
        "specificity order: {frame}"
    );
    assert!(
        line_with(&frame, "htui").contains("always \u{b7} latest \u{b7} pos 1"),
        "the project row's summary: {frame}"
    );
    assert!(
        line_with(&frame, "global").ends_with('\u{2014}'),
        "no global row: {frame}"
    );
    insta::assert_snapshot!("attachments", frame);
}

/// MOD-127 M1 T4: `Enter` then `Ctrl+S` on the workspace row writes the workspace key, and a
/// qualified glob is refused there before anything is sent.
#[tokio::test]
async fn attaching_on_the_workspace_row_writes_the_workspace_key() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("j");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach rust-style \u{b7} workspace Platform"),
        "the form's title: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = store
        .skill_bindings(BindingHome::Workspace(ids::WORKSPACE_PLATFORM))
        .await
        .expect("the workspace rows");
    assert_eq!(
        rows.iter().map(BindingKey::of).collect::<Vec<_>>(),
        vec![BindingKey::workspace(
            ids::SKILL_RUST_STYLE,
            ids::WORKSPACE_PLATFORM
        )],
        "one workspace row"
    );
    let frame = harness.render();
    assert!(
        line_with(&frame, "workspace Platform").contains("always \u{b7} latest \u{b7} pos 0"),
        "the row shows its attachment: {frame}"
    );
}

#[tokio::test]
async fn the_form_shows_the_effective_globs_before_save() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    harness.key("space");
    for _ in 0..3 {
        harness.key("tab");
    }
    type_text(&mut harness, "rust");
    harness.key("tab");
    type_text(&mut harness, "src/**");
    let frame = harness.render();
    assert!(
        frame.contains("edit tests \u{b7} htui"),
        "the form's title: {frame}"
    );
    assert!(
        frame.contains("activation  \u{2039} by glob"),
        "`space` cycled the activation: {frame}"
    );
    assert!(
        frame.contains("effective:  src/**, **/*.rs, **/Cargo.toml"),
        "typed first, then the language's globs: {frame}"
    );
    insta::assert_snapshot!("attach_form_effective_globs", frame);
}

#[tokio::test]
async fn ctrl_r_picks_a_repo_of_the_project() {
    let store = MemStore::demo();
    add_repo(&store, "core", true).await;
    add_repo(&store, "web", false).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    harness.key("ctrl-r");
    let frame = harness.render();
    assert!(frame.contains("repos of htui"), "the picker: {frame}");
    assert!(
        frame.contains("core") && frame.contains("web"),
        "the project's repos: {frame}"
    );
    insta::assert_snapshot!("repo_picker", frame);
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("globs       core:"),
        "the qualifier went in at the globs cursor: {frame}"
    );
    assert!(
        !frame.contains("repos of htui"),
        "back on the form: {frame}"
    );
}

/// The picker separates the qualifier from a glob already typed before the cursor, and adds no
/// second separator after one the user typed.
#[tokio::test]
async fn ctrl_r_separates_the_qualifier_from_a_typed_glob() {
    let store = MemStore::demo();
    add_repo(&store, "core", true).await;
    add_repo(&store, "web", false).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    for _ in 0..4 {
        harness.key("tab");
    }
    type_text(&mut harness, "src/**");
    harness.key("ctrl-r");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("globs       src/**, core:"),
        "`, ` went in before the qualifier: {frame}"
    );
    type_text(&mut harness, "docs/**, ");
    harness.key("ctrl-r");
    harness.key("j");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("globs       src/**, core:docs/**, web:"),
        "after a typed `, ` nothing more: {frame}"
    );
}

#[tokio::test]
async fn a_save_over_a_moved_head_keeps_the_draft() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    select(&mut harness, "rust-style");
    harness.key("e");
    harness.key("X");
    let elsewhere = store
        .add_skill_version(
            ids::SKILL_RUST_STYLE,
            2,
            NewSkillVersion {
                body: "Saved elsewhere.".to_owned(),
                source: serde_json::json!({}),
                created_by: ids::USER,
            },
        )
        .await
        .expect("the direct write");
    assert!(matches!(elsewhere, CasOutcome::Applied(ref row) if row.version == 3));
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("v3 is now the latest")
            && notice(&frame).contains("saves it as v4"),
        "the stale notice: {frame}"
    );
    assert!(
        hint(&frame).contains("Ctrl+s save"),
        "still editing: {frame}"
    );
    assert!(frame.contains("XPrefer"), "the draft is kept: {frame}");
    assert!(
        frame.contains("saves v4"),
        "the token moved to the new head: {frame}"
    );
    let bodies: Vec<String> = versions(&store, "rust-style")
        .await
        .into_iter()
        .map(|row| row.body)
        .collect();
    assert_eq!(
        bodies.last().map(String::as_str),
        Some("Saved elsewhere."),
        "the stale save wrote nothing"
    );
    insta::assert_snapshot!("changed_elsewhere", frame);
}

// --- asserts -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_new_skill_needs_a_valid_name_and_a_body() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    harness.key("n");
    type_text(&mut harness, "Docs");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("skill.name `Docs`"),
        "the name is refused: {frame}"
    );
    for _ in 0..4 {
        harness.key("backspace");
    }
    type_text(&mut harness, "docs-style");
    harness.key("enter");
    type_text(&mut harness, "How docs read");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("docs-style \u{b7} new, saves v1"),
        "the editor opens for v1: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("a skill needs text"),
        "a blank body is refused: {frame}"
    );
    assert!(
        versions(&store, "docs-style").await.is_empty(),
        "nothing was sent"
    );
    type_text(&mut harness, "Write in the active voice.");
    harness.key("ctrl-s");
    harness.settle().await;
    let saved = versions(&store, "docs-style").await;
    assert_eq!(
        saved
            .iter()
            .map(|row| (row.version, row.body.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "Write in the active voice.")]
    );
    let skills = store.skills().await.expect("the library read");
    let created = skills
        .iter()
        .find(|skill| skill.name == "docs-style")
        .expect("the new skill");
    assert_eq!(created.description, "How docs read");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("created `docs-style` v1"),
        "{frame}"
    );
    assert!(
        titled(&frame, "docs-style v1 (head v1)"),
        "the cursor is on the new skill: {frame}"
    );
    assert!(
        !hint(&frame).contains("Ctrl+s save"),
        "back in Browse: {frame}"
    );
}

#[tokio::test]
async fn an_existing_name_is_refused_at_naming() {
    let mut harness = open().await;
    harness.key("n");
    type_text(&mut harness, "tests");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("`tests` exists \u{2014} select it and press e"),
        "{frame}"
    );
    assert!(!frame.contains("saves v1"), "no editor opened: {frame}");
}

#[tokio::test]
async fn a_saved_version_moves_the_head_and_the_estimate() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    select(&mut harness, "tests");
    let frame = harness.render();
    assert!(
        frame.contains("tests v1 (head v1) \u{b7} ~32 tokens"),
        "{frame}"
    );
    harness.key("e");
    type_text(&mut harness, "Always name the case. ");
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    let title = line_with(&frame, "tests v2 (head v2)");
    let estimate = tokens(&title);
    assert!(estimate > 32, "the estimate moved up: {title}");
    assert!(
        notice(&frame).contains(&format!("saved v2 \u{b7} ~{estimate} tokens")),
        "the notice repeats the estimate: {frame}"
    );
    assert_eq!(
        versions(&store, "tests")
            .await
            .last()
            .map(|row| (row.version, row.body.clone())),
        Some((
            2,
            "Always name the case. Name the case after the rule it pins.".to_owned()
        ))
    );
}

#[tokio::test]
async fn the_info_form_renames_under_compare_and_set() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("i");
    let frame = harness.render();
    assert!(frame.contains("tests \u{b7} rename"), "the form: {frame}");
    for _ in 0..5 {
        harness.key("backspace");
    }
    harness.key("enter");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("skill.name ``"),
        "an empty name is refused before sending: {frame}"
    );
    type_text(&mut harness, "test-rules");
    harness.key("ctrl-s");
    harness.settle().await;
    let names: Vec<String> = store
        .skills()
        .await
        .expect("the library read")
        .into_iter()
        .map(|skill| skill.name)
        .collect();
    assert_eq!(names, ["rust-style", "test-rules"]);
    let frame = harness.render();
    assert!(notice(&frame).contains("saved `test-rules`"), "{frame}");
    assert!(
        titled(&frame, "test-rules v1 (head v1)"),
        "the pane follows the renamed row: {frame}"
    );
}

#[tokio::test]
async fn the_winning_row_is_starred_per_project() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    let frame = harness.render();
    assert!(
        line_with(&frame, " htui ").starts_with("* htui"),
        "the project row wins for htui's other phases: {frame}"
    );
    assert!(
        line_with(&frame, "feature \u{203a} implement")
            .starts_with("*   feature \u{203a} implement"),
        "the phase row wins for its phase: {frame}"
    );
    assert!(
        line_with(&frame, "global").starts_with("global"),
        "no star on the empty global row: {frame}"
    );
    assert!(
        line_with(&frame, " agy ").starts_with("agy"),
        "nothing wins for agy: {frame}"
    );

    set_binding(
        &store,
        BindingKey::global(ids::SKILL_RUST_STYLE),
        None,
        BindingChange::Attach(always()),
    )
    .await;
    harness.key("r");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        line_with(&frame, "global").starts_with("* global"),
        "the global row wins for agy's phases: {frame}"
    );
    assert!(
        line_with(&frame, " htui ").starts_with("* htui"),
        "htui's project row still wins there: {frame}"
    );
    assert!(
        line_with(&frame, " agy ").starts_with("agy"),
        "agy's own row is empty: {frame}"
    );
}

/// MOD-9 D126: a project `glob` row whose globs reach a repo with no path on this box says so;
/// the demo box has no `repo_box_path` row for either repo.
#[tokio::test]
async fn a_glob_row_names_repos_with_no_path_here() {
    let store = MemStore::demo();
    add_repo(&store, "htui", true).await;
    add_repo(&store, "web", false).await;
    tests_row_as_glob(&store, &[], &["rust"]).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    let frame = harness.render();
    assert!(
        line_with(&frame, " htui ").contains(
            "by glob \u{b7} latest \u{b7} pos 0 \u{b7} 2 globs \u{b7} no path here: htui, web"
        ),
        "{frame}"
    );
}

/// MOD-9 D126: with every repo rooted on this box there is nothing to warn about.
#[tokio::test]
async fn a_glob_row_with_every_repo_rooted_adds_nothing() {
    let store = MemStore::demo();
    let htui = add_repo(&store, "htui", true).await;
    let web = add_repo(&store, "web", false).await;
    root_on_this_box(&store, htui).await;
    root_on_this_box(&store, web).await;
    tests_row_as_glob(&store, &[], &["rust"]).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    let frame = harness.render();
    let line = line_with(&frame, " htui ");
    assert!(
        line.trim_end().ends_with("\u{b7} 2 globs"),
        "the summary ends at the globs: {frame}"
    );
    assert!(!line.contains("no path here"), "{frame}");
}

/// MOD-9 D126 (D112's reach): a glob qualified with `web` can only fire in `web`, so only `web`
/// is named, though `htui` has no path either.
#[tokio::test]
async fn a_qualified_glob_warns_only_for_its_own_repo() {
    let store = MemStore::demo();
    add_repo(&store, "htui", true).await;
    add_repo(&store, "web", false).await;
    tests_row_as_glob(&store, &["web:**/*.ts"], &[]).await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "tests");
    harness.key("a");
    let frame = harness.render();
    let line = line_with(&frame, " htui ");
    assert!(
        line.contains("by glob \u{b7} latest \u{b7} pos 0 \u{b7} 1 glob \u{b7} no path here: web"),
        "{frame}"
    );
    assert!(!line.contains("no path here: htui"), "{frame}");
}

#[tokio::test]
async fn detach_asks_first() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("x");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("detach `tests` from htui?"),
        "{frame}"
    );
    harness.key("n");
    harness.settle().await;
    let frame = harness.render();
    assert!(notice(&frame).contains("kept"), "{frame}");
    assert!(
        htui_row(&store, ids::SKILL_TESTS).await.is_some(),
        "any key but `y` keeps it"
    );
    harness.key("x");
    harness.key("y");
    harness.settle().await;
    assert!(
        htui_row(&store, ids::SKILL_TESTS).await.is_none(),
        "`y` detached it"
    );
    let frame = harness.render();
    assert!(notice(&frame).contains("detached from htui"), "{frame}");
}

#[tokio::test]
async fn an_attachment_saved_in_the_form_lands_and_the_form_closes() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    harness.key("space");
    harness.key("tab");
    harness.key("backspace");
    harness.key("backspace");
    harness.key("backspace");
    harness.key("backspace");
    harness.key("backspace");
    harness.key("backspace");
    type_text(&mut harness, "1");
    harness.key("tab");
    harness.key("backspace");
    type_text(&mut harness, "3");
    harness.key("tab");
    type_text(&mut harness, "Rust");
    harness.key("ctrl-s");
    harness.settle().await;
    let row = htui_row(&store, ids::SKILL_TESTS)
        .await
        .expect("the row is still there");
    assert_eq!(
        (
            row.activation,
            row.pinned_version,
            row.position,
            row.languages.clone(),
            row.globs.clone()
        ),
        (
            Activation::Glob,
            Some(1),
            3,
            vec!["rust".to_owned()],
            vec!["**/*.rs".to_owned(), "**/Cargo.toml".to_owned()]
        )
    );
    let frame = harness.render();
    assert!(notice(&frame).contains("attached to htui"), "{frame}");
    assert!(
        line_with(&frame, " htui ").contains("by glob \u{b7} v1 \u{b7} pos 3 \u{b7} 2 globs"),
        "the row shows what landed: {frame}"
    );
    assert!(
        !frame.contains("effective:"),
        "the form closed on landing: {frame}"
    );

    // Reopened, the form shows the languages and no typed glob (D102).
    harness.key("enter");
    let frame = harness.render();
    assert!(frame.contains("languages   rust"), "{frame}");
    assert!(
        frame.contains("effective:  **/*.rs, **/Cargo.toml"),
        "{frame}"
    );
    // The form's field sits at the panel's left border, behind the form's gutter (MOD-115 M4);
    // the `htui` row's `2 globs` now ends its line too (MOD-9 D126 dropped `fires from milestone
    // 5`), so the needle carries the border.
    assert!(
        line_with(&frame, "\u{2502} globs       ") == "globs",
        "the stored globs minus the language's are empty: {frame}"
    );
}

#[tokio::test]
async fn a_glob_naming_no_repo_is_shown_before_save_and_refused_by_the_store() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    for _ in 0..4 {
        harness.key("tab");
    }
    type_text(&mut harness, "nosuchrepo:**/*.rs");
    let frame = harness.render();
    assert!(
        frame.contains("names repo `nosuchrepo`, which project `htui` does not have"),
        "the store's sentence, before save: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("which project `htui` does not have"),
        "the store refused it: {frame}"
    );
    assert!(frame.contains("effective:"), "the form is kept: {frame}");
    assert_eq!(
        htui_row(&store, ids::SKILL_TESTS)
            .await
            .map(|row| row.globs),
        Some(Vec::new()),
        "nothing was written"
    );
}

#[tokio::test]
async fn an_attachment_changed_elsewhere_keeps_the_form_and_saves_over_it() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");
    for _ in 0..2 {
        harness.key("tab");
    }
    harness.key("backspace");
    type_text(&mut harness, "7");
    let row = htui_row(&store, ids::SKILL_TESTS)
        .await
        .expect("the demo `tests` row");
    set_binding(
        &store,
        BindingKey::of(&row),
        Some(row.updated_at),
        BindingChange::Attach(Attachment {
            position: 5,
            ..always()
        }),
    )
    .await;
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("this attachment changed elsewhere"),
        "the stale notice: {frame}"
    );
    assert!(frame.contains("position    7"), "the form is kept: {frame}");
    assert_eq!(
        htui_row(&store, ids::SKILL_TESTS)
            .await
            .map(|row| row.position),
        Some(5),
        "the stale save wrote nothing"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    assert_eq!(
        htui_row(&store, ids::SKILL_TESTS)
            .await
            .map(|row| row.position),
        Some(7),
        "the second save carries the row's new token"
    );
    assert!(
        notice(&harness.render()).contains("attached to htui"),
        "{}",
        harness.render()
    );
}

#[tokio::test]
async fn a_global_attachment_refuses_ctrl_r() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach tests \u{b7} global"),
        "a new attachment's form: {frame}"
    );
    harness.key("ctrl-r");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("a global attachment's globs cannot name a repo"),
        "{frame}"
    );
}

#[tokio::test]
async fn external_edit_is_requested_with_the_shown_body() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key(",");
    harness.key("E");
    let Some((tab, edit)) = harness.app().take_external_edit() else {
        panic!("`E` asked for the editor");
    };
    assert_eq!(tab, SkillsTab::ID);
    assert_eq!(
        edit,
        ExternalEdit {
            text: "Prefer `expect` with a reason.".to_owned(),
            stem: "rust-style".to_owned(),
        }
    );
    harness.app().finish_external_edit(
        SkillsTab::ID,
        ExternalEditOutcome::Edited("Prefer `expect`.\n".to_owned()),
    );
    let frame = harness.render();
    assert!(notice(&frame).contains("edited in $EDITOR"), "{frame}");
    assert!(
        frame.contains("rust-style \u{b7} editing from v1, saves v3"),
        "the editor is open on the returned text: {frame}"
    );
}

#[tokio::test]
async fn tab_and_digits_still_switch_tabs_with_a_draft_open() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key("e");
    harness.key("2");
    assert!(
        harness.render().contains("2Prefer"),
        "`2` is text in the editor"
    );
    harness.key("ctrl-pgdn");
    assert_eq!(
        harness.app().tabs.active_id().map(|id| id.0),
        Some("settings"),
        "`Ctrl+PgDn` passes to the shell, and Settings follows Skills (MOD-118 M1 D14)"
    );
    harness.key("3");
    harness.settle().await;
    assert_eq!(harness.app().tabs.active_id(), Some(SkillsTab::ID));
    let frame = harness.render();
    assert!(frame.contains("2Prefer"), "the draft survived: {frame}");
    assert!(hint(&frame).contains("Ctrl+s save"), "{frame}");
}

#[tokio::test]
async fn the_strip_text_is_unchanged() {
    let mut harness = open().await;
    let frame = harness.render();
    assert!(
        frame.contains(
            " \u{b9}Workspaces  \u{b2}Backlog  \u{b3}Skills  \u{2074}Settings  \u{2075}Chat  \
             \u{2076}Logs"
        ),
        "{frame}"
    );
}

// --- the import surface (MOD-9 milestone 4, import plan D102) ----------------------------------

/// A `SKILL.md` under `dir/<name>`, declaring `name`, returning its path.
fn skill_file(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let nested = dir.join(name);
    std::fs::create_dir_all(&nested).expect("mkdir");
    let path = nested.join("SKILL.md");
    std::fs::write(
        &path,
        format!("---\nname: {name}\ndescription: The {name} skill.\n---\n{body}"),
    )
    .expect("write");
    path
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

/// The path, `Enter`, and the reply, for a form a test has already opened. The form returns to
/// Browse at once, so the library is on screen while the worker walks.
async fn submit_path(harness: &mut Harness, path: &std::path::Path) {
    type_text(harness, &path.display().to_string());
    harness.key("enter");
    harness.settle().await;
}

/// `I`, then the path and the reply. A report left open by an earlier import is closed first:
/// `Esc` closes it and is a no-op in Browse, so the `I` reaches the browse map.
async fn import(harness: &mut Harness, path: &std::path::Path) {
    harness.key("esc");
    harness.settle().await;
    harness.key("I");
    harness.settle().await;
    submit_path(harness, path).await;
}

#[tokio::test]
async fn capital_i_opens_a_path_form_and_enter_imports_the_path() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = skill_file(dir.path(), "imported-skill", "# Imported\n");
    let mut harness = open_over(store.clone()).await;
    assert!(
        hint(&harness.render()).contains("I import"),
        "Browse names the key: {}",
        hint(&harness.render())
    );

    harness.key("I");
    harness.settle().await;
    let frame = harness.render();
    assert!(frame.contains(" import skills "), "the form:\n{frame}");
    assert_eq!(hint(&frame).trim(), "Enter import \u{b7} Esc cancel");

    submit_path(&mut harness, &path).await;

    let head = head(&store, "imported-skill")
        .await
        .unwrap_or_else(|| panic!("the skill is in the library:\n{}", harness.render()));
    assert_eq!(head.version, 1, "a new name starts at v1");
    assert_eq!(head.body, "# Imported\n");
    assert_eq!(
        head.source["format"],
        serde_json::json!("skill-md"),
        "the import wrote its provenance: {}",
        head.source
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("imported 1, updated 0, unchanged 0"),
        "a clean import says its counts: {}",
        notice(&frame)
    );
    assert!(
        frame.contains("imported-skill"),
        "and the library shows it:\n{frame}"
    );
}

#[tokio::test]
async fn esc_leaves_the_path_form_and_sends_nothing() {
    let store = MemStore::demo();
    let before = store.skills().await.expect("readable").len();
    let mut harness = open_over(store.clone()).await;

    harness.key("I");
    type_text(&mut harness, "/nowhere/at/all");
    harness.key("esc");
    harness.settle().await;

    let frame = harness.render();
    assert!(!frame.contains(" import skills "), "closed:\n{frame}");
    assert!(hint(&frame).contains("I import"), "browsing: {frame}");
    assert_eq!(
        store.skills().await.expect("readable").len(),
        before,
        "`Esc` sent nothing"
    );
}

#[tokio::test]
async fn an_empty_path_is_refused_before_anything_is_sent() {
    let store = MemStore::demo();
    let before = store.skills().await.expect("readable").len();
    let mut harness = open_over(store.clone()).await;

    harness.key("I");
    harness.key("enter");
    harness.settle().await;

    let frame = harness.render();
    assert!(notice(&frame).contains("type a path"), "{}", notice(&frame));
    assert!(frame.contains(" import skills "), "the form stays open");
    assert_eq!(store.skills().await.expect("readable").len(), before);
}

#[tokio::test]
async fn a_second_import_of_the_same_body_adds_no_version() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = skill_file(dir.path(), "twice-skill", "# Same\n");
    let mut harness = open_over(store.clone()).await;

    import(&mut harness, &path).await;
    import(&mut harness, &path).await;

    assert_eq!(
        versions(&store, "twice-skill").await.len(),
        1,
        "ANA-22 §6 item 12: an identical body appends nothing"
    );
    assert!(
        notice(&harness.render()).contains("unchanged 1"),
        "{}",
        notice(&harness.render())
    );
}

#[tokio::test]
async fn a_changed_body_gets_a_new_version_and_the_description_moves() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = skill_file(dir.path(), "revised-skill", "# One\n");
    let mut harness = open_over(store.clone()).await;
    import(&mut harness, &path).await;

    std::fs::write(
        &path,
        "---\nname: revised-skill\ndescription: Revised.\n---\n# Two\n",
    )
    .expect("write");
    import(&mut harness, &path).await;

    let head = head(&store, "revised-skill").await.expect("present");
    assert_eq!((head.version, head.body.as_str()), (2, "# Two\n"));
    assert_eq!(
        skill_row(&store, "revised-skill")
            .await
            .expect("present")
            .description,
        "Revised."
    );
    assert!(
        notice(&harness.render()).contains("updated 1"),
        "{}",
        notice(&harness.render())
    );
}

#[tokio::test]
async fn a_refused_file_opens_the_report_and_the_rest_still_imports() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    skill_file(dir.path(), "good-skill", "# Good\n");
    let bad = dir.path().join("rules");
    std::fs::create_dir_all(&bad).expect("mkdir");
    std::fs::write(
        bad.join("Bad Name.md"),
        "---\nname: Bad Name\ndescription: d\n---\nB\n",
    )
    .expect("write");
    let mut harness = open_over(store.clone()).await;

    // The directory holds one good skill; its `rules/` child is not the root, so the bad file is
    // not a candidate — importing the rules directory itself is what reaches it.
    import(&mut harness, dir.path()).await;
    assert!(head(&store, "good-skill").await.is_some(), "the good file");
    import(&mut harness, &bad).await;

    let frame = harness.render();
    assert!(
        hint(&frame).contains("Esc back"),
        "a refusal opens the report: {frame}"
    );
    assert!(
        frame.contains('!') && frame.contains("1-64 of a-z"),
        "the writer's own sentence is in the report:\n{frame}"
    );
    harness.key("esc");
    assert!(
        hint(&harness.render()).contains("I import"),
        "`Esc` goes back to Browse"
    );
}

#[tokio::test]
async fn a_missing_path_is_refused_in_one_sentence() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let mut harness = open_over(store).await;

    import(&mut harness, &dir.path().join("nope")).await;

    let frame = harness.render();
    assert!(hint(&frame).contains("Esc back"), "the report: {frame}");
    assert!(
        frame.contains("could not read"),
        "in one sentence:\n{frame}"
    );
}

/// A hidden tool root imports its rules child's files and none of its own markdown — the review
/// finding against PR #10, end to end through the view.
#[tokio::test]
async fn a_tool_root_import_takes_the_rules_files_and_not_the_roots_markdown() {
    let store = MemStore::demo();
    let dir = tempfile::tempdir().expect("a temp dir");
    let cursor = dir.path().join(".cursor");
    std::fs::create_dir_all(cursor.join("rules")).expect("mkdir");
    std::fs::write(
        cursor.join("rules/api_style.mdc"),
        "---\ndescription: API style\nglobs: src/api/**\nalwaysApply: false\n---\nKeep it REST.\n",
    )
    .expect("write");
    std::fs::write(
        cursor.join("stray.md"),
        "---\ndescription: x\n---\nStray.\n",
    )
    .expect("write");
    let mut harness = open_over(store.clone()).await;

    import(&mut harness, &cursor).await;

    assert!(
        head(&store, "api-style").await.is_some(),
        "`.cursor/rules/api_style.mdc` imported under its stem:\n{}",
        harness.render()
    );
    assert!(
        skill_row(&store, "stray").await.is_none(),
        "`.cursor/stray.md` is not a rules file"
    );
    assert!(
        notice(&harness.render()).contains("imported 1"),
        "{}",
        notice(&harness.render())
    );
}

/// The report is the per-file record §9 asks for. The path is a fixed one that cannot exist, so
/// the snapshot is stable: a temporary directory would put a random name in every run.
#[tokio::test]
async fn the_import_report_lists_every_outcome() {
    let mut harness = open().await;

    import(
        &mut harness,
        std::path::Path::new("/nonexistent/htui-import-report"),
    )
    .await;

    let frame = harness.render();
    assert!(frame.contains(" import report "), "{frame}");
    // MOD-115 M4 E5, MOD-85: the cursor is the kit's gutter, no `>` marker.
    assert!(
        frame.contains("\u{258c}! "),
        "the refused file leads: {frame}"
    );
    assert_eq!(
        hint(&frame).trim(),
        "j/k move \u{b7} r reload \u{b7} Esc back"
    );
    insta::assert_snapshot!("import_report", frame);
}

// --- the prefill (import plan D96) -------------------------------------------------------------

/// A `source` as the import writes it: the whole frontmatter, verbatim, under the same keys.
fn imported_source(frontmatter: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "format": "skill-md",
        "path": "/x/skills/rust-style/SKILL.md",
        "imported_at": "2026-09-28T12:00:00+00:00",
        "frontmatter": frontmatter,
        "issues": [],
    })
}

/// Appends `rust-style` v3 carrying `source`, straight into the store, as an import would.
async fn import_rust_style_v3(store: &MemStore, frontmatter: serde_json::Value) {
    let outcome = store
        .add_skill_version(
            ids::SKILL_RUST_STYLE,
            2,
            NewSkillVersion {
                body: "# v3\n".to_owned(),
                source: imported_source(frontmatter),
                created_by: ids::USER,
            },
        )
        .await
        .expect("the direct write");
    assert!(matches!(outcome, CasOutcome::Applied(ref row) if row.version == 3));
}

/// `rust-style` has no global attachment, so the pane's first row opens a new one.
#[tokio::test]
async fn a_new_attachment_is_prefilled_from_the_imported_source() {
    let store = MemStore::demo();
    import_rust_style_v3(
        &store,
        serde_json::json!({
            "name": "rust-style",
            "description": "House style.",
            "globs": ["**/*.rs", "src/**/*.toml"],
        }),
    )
    .await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("enter");

    let frame = harness.render();
    assert!(
        frame.contains("attach rust-style \u{b7} global"),
        "a new attachment: {frame}"
    );
    assert!(
        frame.contains("activation  \u{2039} by glob"),
        "the file's activation: {frame}"
    );
    assert!(
        frame.contains("globs       **/*.rs, src/**/*.toml"),
        "both of the file's globs: {frame}"
    );
}

/// Import plan D96: an existing attachment is never re-seeded. `htui`'s stored `always` row stays
/// `always` with no globs, though the skill's head says `glob`.
#[tokio::test]
async fn an_existing_attachment_is_never_reseeded_from_a_source() {
    let store = MemStore::demo();
    import_rust_style_v3(
        &store,
        serde_json::json!({ "name": "rust-style", "globs": ["**/*.rs"] }),
    )
    .await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("enter");

    let frame = harness.render();
    assert!(
        frame.contains("edit rust-style \u{b7} htui"),
        "the stored row: {frame}"
    );
    assert!(frame.contains("activation  \u{2039} always"), "{frame}");
    assert!(
        line_with(&frame, "globs       ") == "globs",
        "no glob seeded into a stored row: {frame}"
    );
}

/// A skill typed in the TUI carries `source = {}` and prefills nothing, with no hint.
#[tokio::test]
async fn a_skill_with_no_source_prefills_nothing() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("enter");

    let frame = harness.render();
    assert!(frame.contains("attach tests \u{b7} global"), "{frame}");
    assert!(frame.contains("activation  \u{2039} always"), "{frame}");
    assert!(line_with(&frame, "globs       ") == "globs", "{frame}");
    assert!(
        !notice(&frame).contains("prefills"),
        "no hint: {}",
        notice(&frame)
    );
}

/// §7.3's last row: a file with a description and no activation rule prefills `always`, and the
/// form says why beside it.
#[tokio::test]
async fn a_file_with_no_activation_rule_prefills_always_and_says_so() {
    let store = MemStore::demo();
    import_rust_style_v3(
        &store,
        serde_json::json!({ "name": "rust-style", "description": "House style." }),
    )
    .await;
    let mut harness = open_platform_over(store).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("enter");

    let frame = harness.render();
    assert!(frame.contains("activation  \u{2039} always"), "{frame}");
    assert!(
        notice(&frame).contains("names no activation rule; htui prefills `always`"),
        "{}",
        notice(&frame)
    );
}

/// The prefill seeds the *fields*; what the save writes is still built from them, so the stored
/// globs are the effective ones, the language's expansion included, and nothing else is written.
#[tokio::test]
async fn the_prefilled_fields_are_what_the_save_writes() {
    let store = MemStore::demo();
    import_rust_style_v3(
        &store,
        serde_json::json!({
            "name": "rust-style",
            "globs": "custom/**/*.rs",
            "languages": ["rust"],
        }),
    )
    .await;
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "rust-style");
    harness.key("a");
    harness.key("enter");
    harness.key("ctrl-s");
    harness.settle().await;

    let row = store
        .skill_bindings(BindingHome::Global)
        .await
        .expect("the global read")
        .into_iter()
        .find(|row| row.target == BindingRef::Skill(ids::SKILL_RUST_STYLE))
        .unwrap_or_else(|| panic!("the global row landed:\n{}", harness.render()));
    assert_eq!(row.activation, Activation::Glob);
    assert_eq!(row.languages, vec!["rust".to_owned()]);
    assert_eq!(
        row.globs,
        vec![
            "custom/**/*.rs".to_owned(),
            "**/*.rs".to_owned(),
            "**/Cargo.toml".to_owned()
        ],
        "typed first, then the language's globs"
    );
}

// --- MOD-55: agent help over a scripted agent ---------------------------------------------------

/// A registry row the factory reaches by row data alone: `cli` with stream `fake` (`tests/chat.rs`
/// `scripted_row`).
fn scripted_row() -> Agent {
    Agent {
        id: AgentId::new(),
        name: "scripted".to_owned(),
        transport: Transport::Cli,
        billing: Billing::Subscription,
        models: Vec::new(),
        default_model: Some("sonnet".to_owned()),
        launch: json!({ "command": "unused", "args": [] }),
        settings: json!({ "cli": { "stream": "fake", "permission_mode": "ask",
                                   "extra_args": [] } }),
        enabled: true,
        created_at: htui_core::fixtures::demo_at(0, 0),
        updated_at: htui_core::fixtures::demo_at(0, 0),
    }
}

/// Lets the test keep the adapter it loaded a script into.
#[derive(Debug)]
struct SharedAdapter(Arc<FakeAdapter>);

impl htui_agent::registry::TransportBuilder for SharedAdapter {
    fn build(
        &self,
        agent: &Agent,
        on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, htui_agent::error::DriverError> {
        self.0.build(agent, on_box, caps)
    }
}

/// The Skills view over the demo world with an agent runtime whose one enabled agent,
/// `scripted`, plays `script`. The fixture's own agents are disabled, as `tests/chat.rs` does.
async fn open_with_agent(script: Script) -> (Harness, MemStore) {
    let store = MemStore::demo();
    for summary in store.agents().await.expect("the fixture's agents") {
        let mut row = summary.agent;
        row.enabled = false;
        edit_agent(&store, &row).await.expect("the row is disabled");
    }
    store
        .upsert_agent(&scripted_row(), None)
        .await
        .expect("the scripted row lands");
    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(script);
    let mut factory = DriverFactory::new();
    factory.register("cli/fake", Box::new(SharedAdapter(Arc::clone(&adapter))));
    let mut harness = Harness::over(store.clone())
        .with_agent_runtime(AgentRuntime::new(factory).with_grace(Duration::from_millis(0)));
    register_all(harness.app());
    harness.drive().await;
    harness.key("3");
    harness.drive().await;
    (harness, store)
}

/// One turn whose reply is `text`, ended on `EndTurn`.
fn reply_script(text: &str) -> Script {
    Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: text.to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ])
}

/// The Harness's startup scope.
fn vulkan() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    }
}

/// `rust-style` in the editor, `Ctrl+G`, `request` asked, the turn driven.
async fn ask_on_rust_style(harness: &mut Harness, request: &str) {
    select(harness, "rust-style");
    harness.key("e");
    harness.key("ctrl-g");
    harness.drive().await;
    type_text(harness, request);
    harness.key("enter");
    harness.drive().await;
}

/// LI-1: `Ctrl+G` in the Library editor, a request, one turn in the active project: the proposal
/// is drawn as a diff against the body sent; accepting it and `Ctrl+S` saves it as the next
/// version. The turn was one chat run, recorded as a skill help (no placeholder section) and
/// closed.
#[tokio::test]
async fn a_proposal_accepted_saves_as_the_next_version() {
    let (mut harness, store) = open_with_agent(reply_script(
        "Shorter:\n```\nPrefer `expect`. One error enum per crate.\n```\n",
    ))
    .await;
    let active = store.active_runs(&vulkan()).await.expect("count");
    ask_on_rust_style(&mut harness, "shorter").await;
    let frame = harness.render();
    assert!(
        frame.contains(" proposal from scripted \u{b7} sent \u{2192} proposed "),
        "{frame}"
    );
    assert!(frame.contains("--- sent"), "the diff's header: {frame}");
    assert!(
        frame.contains("-Prefer `expect` with a reason."),
        "the removed line: {frame}"
    );
    assert!(
        frame.contains("+Prefer `expect`. One error enum per crate."),
        "the added line: {frame}"
    );
    assert!(
        hint(&frame).ends_with("Enter accept · n/Esc discard · J/K scroll · PgUp/PgDn page"),
        "{frame}"
    );
    insta::assert_snapshot!("agent_help_proposal", frame);

    harness.key("enter");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("proposal accepted \u{2014} Ctrl+s saves it"),
        "{frame}"
    );
    assert!(
        hint(&frame).contains(
            // MOD-115 M4 RV3-L3: save and the way out lead, as in the Templates editor.
            "Ctrl+s save \u{b7} Esc cancel \u{b7} Ctrl+g ask agent \u{b7} Ctrl+e $EDITOR"
        ),
        "the editor is back: {frame}"
    );
    harness.key("ctrl-s");
    harness.drive().await;
    let row = head(&store, "rust-style").await.expect("a head");
    assert_eq!(
        (row.version, row.body.as_str()),
        (3, "Prefer `expect`. One error enum per crate.")
    );

    let steps = harness.chat_steps();
    let [step] = steps.as_slice() else {
        panic!("one help turn: {steps:?}");
    };
    let log = store
        .step_events(*step)
        .await
        .expect("the log reads")
        .expect("the help step has a log");
    let prompt = log
        .iter()
        .find(|row| row.kind == EventKind::Prompt)
        .expect("a prompt row");
    let sections: Vec<&str> = prompt.payload["sections"]
        .as_array()
        .expect("sections[]")
        .iter()
        .filter_map(|section| section["name"].as_str())
        .collect();
    assert_eq!(sections, ["instruction", "body", "request"]);
    assert_eq!(
        store.active_runs(&vulkan()).await.expect("count"),
        active,
        "the help's run is closed"
    );
}

/// LI-2: an accepted blank proposal still meets the save gate: `Ctrl+S` is refused with the
/// blank-body sentence and no version is written.
#[tokio::test]
async fn a_blank_proposal_still_meets_the_save_gate() {
    let (mut harness, store) = open_with_agent(reply_script("```\n \n```")).await;
    ask_on_rust_style(&mut harness, "empty").await;
    let frame = harness.render();
    assert!(frame.contains(" proposal from scripted "), "{frame}");
    harness.key("enter");
    harness.key("ctrl-s");
    harness.drive().await;
    let frame = harness.render();
    assert!(notice(&frame).contains(BLANK_SKILL_BODY), "{frame}");
    assert!(
        hint(&frame).contains("Ctrl+s save"),
        "the editor stays: {frame}"
    );
    assert_eq!(
        versions(&store, "rust-style").await.len(),
        2,
        "nothing saved"
    );
}

// --- MOD-67 M4: the Library and the attachments pane on their key stacks ----------------------

/// The Skills view over `store` with `keys` (a key file's text) instead of the defaults.
async fn open_with_keys(store: MemStore, keys: &str) -> Harness {
    let keys = htui::keys::load_str(keys).expect("the key file loads");
    let mut harness = Harness::over(store).with_keys(keys);
    register_all(harness.app());
    harness.settle().await;
    harness.key("3");
    harness.settle().await;
    harness
}

/// MOD-67 M4 D6 (PA-3), D11: a rebound `form.save` saves the Library editor, the rename form and
/// the attachments form, each with one write, and their hints name it.
#[tokio::test]
async fn a_rebound_save_saves_the_library_editor_rename_and_attach_form() {
    let store = MemStore::demo();
    let mut harness = open_with_keys(store.clone(), "[form]\nsave = \"f2\"\n").await;
    select(&mut harness, "tests");

    harness.key("e");
    type_text(&mut harness, "Always name the case. ");
    let frame = harness.render();
    assert!(hint(&frame).contains("F2 save"), "{frame}");
    harness.key("f2");
    assert_eq!(harness.queued(), 1, "one SaveSkillVersion");
    harness.settle().await;
    assert_eq!(versions(&store, "tests").await.len(), 2, "v2 was saved");

    harness.key("i");
    let frame = harness.render();
    assert!(hint(&frame).contains("F2 save"), "{frame}");
    type_text(&mut harness, "-x");
    harness.key("f2");
    assert_eq!(harness.queued(), 1, "one EditSkill");
    harness.settle().await;
    let names: Vec<String> = store
        .skills()
        .await
        .expect("the library read")
        .into_iter()
        .map(|skill| skill.name)
        .collect();
    assert_eq!(names, ["rust-style", "tests-x"]);

    harness.key("a");
    harness.key("enter");
    let frame = harness.render();
    assert!(frame.contains("attach tests-x \u{b7} global"), "{frame}");
    assert!(hint(&frame).contains("F2 save"), "{frame}");
    harness.key("f2");
    assert_eq!(harness.queued(), 1, "one SetSkillBinding");
    harness.settle().await;
    let frame = harness.render();
    assert!(notice(&frame).contains("attached to global"), "{frame}");
}

/// MOD-67 M4 D11: a rebound `skills.ask_agent` opens the agent help from the Library editor;
/// `ctrl-g` no longer does, and the hint names the new key.
#[tokio::test]
async fn a_rebound_ask_agent_opens_help_from_the_library_editor() {
    let mut harness = open_with_keys(MemStore::demo(), "[skills]\nask_agent = \"f3\"\n").await;
    select(&mut harness, "rust-style");
    harness.key("e");
    let frame = harness.render();
    assert!(hint(&frame).contains("F3 ask agent"), "{frame}");
    harness.key("ctrl-g");
    assert_eq!(harness.queued(), 0, "`ctrl-g` asks for no agents");
    assert!(!harness.render().contains(" ask an agent "), "no help");
    harness.key("f3");
    assert_eq!(harness.queued(), 1, "the help asks for the agents");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains(" ask an agent "),
        "the help is open: {frame}"
    );
}

/// MOD-67 M4 PA-2: the Library editor hands `Tab` to the shell, and its status line says so.
#[tokio::test]
async fn the_library_editor_status_line_keeps_tab() {
    let mut harness = open().await;
    select(&mut harness, "rust-style");
    harness.key("e");
    // The status line is gone (MOD-115): the keys it was built from still say `Tab` is the shell's.
    let stack = harness.app().active_stack().expect("a converted view");
    let line = harness.app().keys.status_line(stack, |_| true);
    assert!(
        line.starts_with("Ctrl+c quit · Ctrl+PgDn next tab · Ctrl+PgUp previous tab · F1 help"),
        "{line}"
    );
}

/// MOD-67 M4 (ANA-26 §2.6 defect 3): the detach question answers `confirm.yes` only; `alt-y` is
/// not `y`, so it detaches nothing and the question stays.
#[tokio::test]
async fn alt_y_at_the_detach_question_detaches_nothing() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("j"); // the workspace row sits first (MOD-127 M1 T4)
    harness.key("x");
    harness.key("alt-y");
    assert_eq!(harness.queued(), 0, "no SetSkillBinding");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("detach `tests` from htui?"),
        "the question stays: {frame}"
    );
    assert!(htui_row(&store, ids::SKILL_TESTS).await.is_some());
    harness.key("y");
    harness.settle().await;
    assert!(
        htui_row(&store, ids::SKILL_TESTS).await.is_none(),
        "`y` detached it"
    );
}

/// MOD-67 M4 (§1 item 5): `F1` opens the `?` box over the attachments form, which names the
/// pane's keys and the modal global ones; `F1` again closes it and the form is still open.
#[tokio::test]
async fn f1_opens_help_over_the_attach_form_and_it_stays() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    harness.key("a");
    harness.key("j");
    harness.key("enter");
    harness.key("f1");
    let frame = harness.render();
    assert!(frame.contains("Attachments:"), "{frame}");
    assert!(frame.contains("Global: Ctrl+c quit · F1 help"), "{frame}");
    harness.key("f1");
    let frame = harness.render();
    assert!(!frame.contains("Attachments:"), "the box closed: {frame}");
    assert!(
        frame.contains("effective:"),
        "the form is still open: {frame}"
    );
}

/// MOD-67 M4: `Down` and `Up` are `form.next_field`/`prev_field` through the view defaults, so
/// they move the rename form's and the attachments form's focus.
#[tokio::test]
async fn down_and_up_move_the_rename_and_attach_form_fields() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    select(&mut harness, "tests");
    harness.key("i");
    harness.key("down");
    type_text(&mut harness, "z");
    harness.key("enter");
    harness.settle().await;
    let row = skill_row(&store, "tests").await.expect("the row");
    assert!(row.description.ends_with('z'), "{:?}", row.description);

    harness.key("a");
    harness.key("j");
    harness.key("enter");
    harness.key("down");
    type_text(&mut harness, "z");
    let frame = harness.render();
    assert!(frame.contains("z"), "the pin took the key: {frame}");
    assert!(
        line_with(&frame, "pin").contains("z"),
        "`down` focused the pin: {frame}"
    );
    harness.key("backspace");
    harness.key("up");
    harness.key("space");
    let frame = harness.render();
    assert!(
        frame.contains("activation  \u{2039} by glob"),
        "`up` went back to the activation: {frame}"
    );
}

/// MOD-67 M4 (ANA-26 §2.6 defect 1): a browse key is a chord, modifiers included, so `ctrl-e`,
/// `ctrl-a` and `ctrl-n` hand nothing to `$EDITOR`, open no pane and no prompt; in the pane,
/// `ctrl-x` asks nothing.
#[tokio::test]
async fn ctrl_chords_open_nothing_in_library_browse_or_the_pane() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    select(&mut harness, "tests");
    let browse = hint(&harness.render());
    for chord in ["ctrl-e", "ctrl-a", "ctrl-n"] {
        harness.key(chord);
        assert!(
            harness.app().take_external_edit().is_none(),
            "`{chord}` asked for no editor"
        );
        let frame = harness.render();
        assert_eq!(hint(&frame), browse, "`{chord}` opened nothing: {frame}");
        assert!(!frame.contains(" attachments \u{b7} "), "{frame}");
    }
    assert_eq!(harness.queued(), 0, "nothing sent");

    harness.key("a");
    harness.key("j");
    harness.key("ctrl-x");
    let frame = harness.render();
    assert!(frame.contains(" attachments \u{b7} "), "{frame}");
    assert!(!notice(&frame).contains("detach"), "no question: {frame}");
    harness.key("y");
    harness.settle().await;
    assert!(
        !notice(&harness.render()).contains("detached"),
        "`y` after `ctrl-x` answers nothing"
    );
}

/// MOD-67 M4 D11, the lane's rebinding test: `[skills.library] import = "M"` opens the import form
/// on `M`, `I` opens nothing, and the browse hint names the new key.
#[tokio::test]
async fn a_rebound_library_import_opens_the_form_and_i_is_inert() {
    let mut harness = open_with_keys(MemStore::demo(), "[skills.library]\nimport = \"M\"\n").await;
    let frame = harness.render();
    assert!(hint(&frame).contains("M import"), "{frame}");
    assert!(!hint(&frame).contains("I import"), "{frame}");
    harness.key("I");
    let frame = harness.render();
    assert!(!frame.contains(" import skills "), "`I` is inert: {frame}");
    harness.key("M");
    let frame = harness.render();
    assert!(
        frame.contains(" import skills "),
        "`M` opens the form: {frame}"
    );
}

/// MOD-67 M6 D4: a rebound save key is the one the Library's notices name, after an `$EDITOR`
/// return and after a stale save alike.
#[tokio::test]
async fn a_rebound_save_key_is_named_by_the_skills_notices() {
    let store = MemStore::demo();
    let mut harness = open_with_keys(store.clone(), "[form]\nsave = \"f2\"\n").await;
    select(&mut harness, "rust-style");
    harness.key("E");
    let Some((tab, _)) = harness.app().take_external_edit() else {
        panic!("`E` asked for the editor");
    };
    harness.app().finish_external_edit(
        tab,
        ExternalEditOutcome::Edited("Prefer `expect`.\n".to_owned()),
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("edited in $EDITOR \u{2014} F2 saves"),
        "{frame}"
    );

    let elsewhere = store
        .add_skill_version(
            ids::SKILL_RUST_STYLE,
            2,
            NewSkillVersion {
                body: "Saved elsewhere.".to_owned(),
                source: serde_json::json!({}),
                created_by: ids::USER,
            },
        )
        .await
        .expect("the direct write");
    assert!(matches!(elsewhere, CasOutcome::Applied(ref row) if row.version == 3));
    harness.key("f2");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        notice(&frame).contains("your draft is kept and F2 saves it as v4"),
        "{frame}"
    );
}

/// MOD-67 M6 D4: a rebound edit key is the one a refused name sends the user to.
#[tokio::test]
async fn a_rebound_reload_and_edit_key_are_named() {
    let mut harness = open_with_keys(
        MemStore::demo(),
        "[skills.library]\nreload = \"f5\"\nedit = \"o\"\n",
    )
    .await;
    harness.key("n");
    type_text(&mut harness, "tests");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("`tests` exists \u{2014} select it and press o"),
        "{frame}"
    );
}

/// MOD-115 M2 §7, §8 (T7): `Tab` focuses the pane, where `k` leaves the library's cursor where
/// it is; a view switch is a place in the history, and Back returns to the library and the skill
/// it was on.
#[tokio::test]
async fn the_pane_takes_motion_and_back_returns_to_the_skill_left() {
    let mut harness = open().await;
    select(&mut harness, "tests");
    harness.key("tab");
    harness.key("k");
    harness.key("g");
    harness.settle().await;
    let frame = harness.render();
    assert!(titled(&frame, "tests v"), "the cursor stayed:\n{frame}");

    harness.key("tab");
    harness.key("l");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !titled(&frame, "tests v"),
        "on the Templates view:\n{frame}"
    );
    // RV3 (review M1): back on the library, its cursor moves off `tests`, so the Back that
    // returns there has to put the row back, not only the view.
    harness.key("h");
    harness.key("k");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !titled(&frame, "tests v"),
        "the cursor left `tests`:\n{frame}"
    );
    harness.key("backspace");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !titled(&frame, "tests v"),
        "back on the Templates view:\n{frame}"
    );
    harness.key("backspace");
    harness.settle().await;
    let frame = harness.render();
    assert!(titled(&frame, "tests v"), "back on `tests`:\n{frame}");
}

/// MOD-115 M2 §7 (T7 repair): the name prompt takes every key, so with the list zoomed `n`
/// draws it, and what is typed, over the zoomed list.
#[tokio::test]
async fn the_name_prompt_opened_with_the_list_zoomed_is_on_screen() {
    let mut harness = open().await;
    harness.key("z");
    harness.settle().await;
    harness.render();
    harness.key("n");
    type_text(&mut harness, "qwe");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        titled(&frame, "new skill ") && line_has(&frame, &["name", "qwe"]),
        "the prompt is drawn:\n{frame}"
    );
}

/// MOD-115 M2 §8, RV3 (review M2): the history names the skill left, not its row. A skill
/// created between leaving and Back sorts before `tests` and moves its row down one; Back still
/// lands on `tests`, not on the skill that took its row.
#[tokio::test]
async fn back_lands_on_the_skill_left_after_a_create_moved_its_row() {
    let mut harness = open().await;
    select(&mut harness, "tests");
    // To the Templates view and back: the library's place is in the history.
    harness.key("l");
    harness.key("h");
    harness.settle().await;
    harness.key("n");
    type_text(&mut harness, "aaa-docs");
    harness.key("enter");
    type_text(&mut harness, "How docs read");
    harness.key("enter");
    type_text(&mut harness, "Write in the active voice.");
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        titled(&frame, "aaa-docs v1 (head v1)"),
        "the new skill, first in the library, is under the cursor:\n{frame}"
    );
    harness.key("backspace");
    harness.settle().await;
    harness.render();
    harness.key("backspace");
    harness.settle().await;
    let frame = harness.render();
    assert!(titled(&frame, "tests v"), "back on `tests`:\n{frame}");
}

// ---- MOD-115 M4 L-skills: the view on the kit --------------------------------------------------

/// MOD-81, MOD-115 M4 E5: the Library at 80 columns: the list with the view chips on its top
/// border and its own keys on its bottom one, the body beside it with its title and estimate.
#[tokio::test]
async fn the_library_at_80_columns() {
    let mut harness = Harness::over(MemStore::demo()).size(80, 24);
    register_all(harness.app());
    harness.settle().await;
    harness.key("3");
    harness.settle().await;
    select(&mut harness, "rust-style");
    let frame = harness.render();
    assert!(
        frame.contains(" Skills  Templates "),
        "the view chips: {frame}"
    );
    assert!(
        !frame.contains("Skills \u{2502} Templates"),
        "no switch line: {frame}"
    );
    assert!(
        frame.contains("rust-style v2 (head v2) \u{b7} ~42 tokens"),
        "{frame}"
    );
    assert!(
        hint(&frame).contains("I import"),
        "the list's keys: {frame}"
    );
    insta::assert_snapshot!("library_80", frame);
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

/// MOD-127 M2 T8: `n` opens the form, its fields take the record's columns (env entries as
/// `NAME=value`, a secret as `NAME=@SECRET`), and `Ctrl+S` creates the server.
#[tokio::test]
async fn create_a_stdio_server_through_the_form() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_servers(&mut harness);
    let frame = harness.render();
    assert!(
        line_with(&frame, "  gortex ").contains("part of gortex"),
        "the demo holds only the seeded tools servers: {frame}"
    );
    harness.key("n");
    let frame = harness.render();
    assert!(
        titled(&frame, "new MCP server"),
        "the form's title: {frame}"
    );
    type_text(&mut harness, "docs");
    harness.key("tab");
    type_text(&mut harness, "Docs lookup");
    harness.key("tab"); // the transport: stdio stays
    harness.key("tab");
    type_text(&mut harness, "mcp-docs");
    harness.key("tab");
    type_text(&mut harness, "--stdio --root \"/srv/my docs\"");
    harness.key("tab");
    type_text(&mut harness, "LOG=info DOCS_KEY=@DOCS_API_KEY");
    harness.key("tab");
    type_text(&mut harness, "search fetch");
    harness.key("tab");
    type_text(&mut harness, "delete");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = servers(&store).await;
    assert_eq!(rows.len(), 1, "one server: {rows:?}");
    let row = &rows[0];
    assert_eq!(row.name, "docs");
    assert_eq!(row.description, "Docs lookup");
    assert_eq!(row.transport, McpTransport::Stdio);
    assert_eq!(row.command, "mcp-docs");
    assert_eq!(row.args, ["--stdio", "--root", "/srv/my docs"]);
    assert_eq!(row.url, None);
    assert_eq!(
        row.env,
        vec![
            ("LOG".to_owned(), EnvValue::Literal("info".to_owned())),
            (
                "DOCS_KEY".to_owned(),
                EnvValue::Secret("DOCS_API_KEY".to_owned())
            ),
        ]
    );
    assert_eq!(row.allow, ["search", "fetch"]);
    assert_eq!(row.deny, ["delete"]);
    let frame = harness.render();
    assert!(notice(&frame).contains("created `docs`"), "{frame}");
    assert!(
        !frame.contains("transport   \u{2039}"),
        "the form closed on landing: {frame}"
    );
    assert!(line_with(&frame, "docs").contains("stdio"), "{frame}");
    assert!(frame.contains("mcp-docs --stdio"), "the command: {frame}");
    assert!(
        frame.contains("DOCS_KEY=@DOCS_API_KEY"),
        "the secret by name: {frame}"
    );
}

/// MOD-127 M2 T8: a literal value under a key that looks secret is refused on the form, in the
/// store's own sentence, before anything is sent; the same entry as a reference saves.
#[tokio::test]
async fn a_literal_secret_is_refused_inline() {
    const SENTINEL: &str = "sentinel-value-0451";
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_servers(&mut harness);
    harness.key("n");
    type_text(&mut harness, "wiki");
    harness.key("tab");
    harness.key("tab");
    harness.key("tab");
    type_text(&mut harness, "mcp-wiki");
    harness.key("tab");
    harness.key("tab");
    type_text(&mut harness, &format!("API_TOKEN={SENTINEL}"));
    let frame = harness.render();
    assert!(
        frame.contains("looks like a secret") && frame.contains("secret reference"),
        "the refusal is on the form while typing: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    assert!(servers(&store).await.is_empty(), "nothing was written");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("looks like a secret"),
        "the notice repeats it: {frame}"
    );
    // The entry as a reference: the field holds the name and the form saves.
    for _ in 0..(SENTINEL.len()) {
        harness.key("backspace");
    }
    type_text(&mut harness, "@WIKI_TOKEN");
    let frame = harness.render();
    assert!(
        !frame.contains("looks like a secret"),
        "a reference is no refusal: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = servers(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.env.clone()).collect::<Vec<_>>(),
        vec![vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("WIKI_TOKEN".to_owned())
        )]]
    );
    let stored = format!("{rows:?}");
    assert!(!stored.contains(SENTINEL), "no value anywhere: {stored}");
    let frame = harness.render();
    assert!(!frame.contains(SENTINEL), "no value on screen: {frame}");
}

/// MOD-127 M2 T8: the attachments pane over a server: a workspace row and an item-kind row write
/// keys of the `mcp_server` kind; the activation cycles `always` and `off` and never `glob`; no
/// pin, position or glob is asked.
#[tokio::test]
async fn attach_a_server_at_workspace_and_item_kind_level() {
    let store = MemStore::demo();
    let server = add_server(&store, "docs").await;
    let mut harness = open_platform_over(store.clone()).await;
    to_servers(&mut harness);
    harness.key("a");
    let frame = harness.render();
    assert!(
        frame.contains("attachments \u{b7} docs"),
        "the pane's title: {frame}"
    );
    for label in ["global", "workspace Platform", "htui", "item kind ANA"] {
        assert!(frame.contains(label), "row `{label}`: {frame}");
    }
    harness.key("j");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach docs \u{b7} workspace Platform"),
        "the form's title: {frame}"
    );
    assert!(
        !frame.contains("pin") && !frame.contains("globs") && !frame.contains("position"),
        "a server has no pin, position or globs: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = store
        .skill_bindings(BindingHome::Workspace(ids::WORKSPACE_PLATFORM))
        .await
        .expect("the workspace rows");
    assert_eq!(rows.len(), 1, "one workspace row: {rows:?}");
    assert_eq!(rows[0].target, BindingRef::McpServer(server));
    assert_eq!(
        (rows[0].activation, rows[0].pinned_version, rows[0].position),
        (Activation::Always, None, 0)
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("attached to workspace Platform"),
        "{frame}"
    );
    assert!(
        line_with(&frame, "workspace Platform").contains("always"),
        "{frame}"
    );

    // The item-kind row: `Space` cycles always, off, always, never glob.
    harness.key("j");
    harness.key("j");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach docs \u{b7} htui item kind ANA"),
        "{frame}"
    );
    harness.key("space");
    let frame = harness.render();
    assert!(
        line_has(&frame, &["activation", "off"]) && !frame.contains("by glob"),
        "off after always: {frame}"
    );
    harness.key("space");
    let frame = harness.render();
    assert!(
        line_has(&frame, &["activation", "always"]) && !frame.contains("by glob"),
        "back to always, never by glob: {frame}"
    );
    harness.key("space");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("the project rows");
    let row = rows
        .iter()
        .find(|row| row.item_kind_id == Some(ids::KIND_HTUI_ANA))
        .unwrap_or_else(|| panic!("the item-kind row: {rows:?}"));
    assert_eq!(row.activation, Activation::Off);
    assert_eq!(row.target, BindingRef::McpServer(server));
    let frame = harness.render();
    assert!(
        line_with(&frame, "item kind ANA").contains("off"),
        "the row says off: {frame}"
    );
}

/// MOD-127 M2 T8: `d` asks first and names how many attachments the delete takes with it; any
/// other key keeps the server, `y` deletes it and them.
#[tokio::test]
async fn deleting_a_server_names_its_bindings() {
    let store = MemStore::demo();
    let server = add_server(&store, "docs").await;
    let other = add_server(&store, "build").await;
    for key in [
        BindingKey::global(server),
        BindingKey::workspace(server, ids::WORKSPACE_PLATFORM),
        BindingKey::global(other),
    ] {
        set_binding(&store, key, None, BindingChange::Attach(always())).await;
    }
    let mut harness = open_platform_over(store.clone()).await;
    to_servers(&mut harness);
    // `build` sorts before `docs`.
    harness.key("j");
    harness.key("d");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("delete `docs`")
            && notice(&frame).contains("2 attachments here")
            && notice(&frame).contains("other workspaces or projects"),
        "the question names the count seen here and that others may exist: {frame}"
    );
    harness.key("n");
    harness.settle().await;
    assert_eq!(servers(&store).await.len(), 2, "any other key keeps it");
    assert!(notice(&harness.render()).contains("kept"));
    harness.key("d");
    harness.key("y");
    harness.settle().await;
    let rows = servers(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["build"]
    );
    let global = store
        .skill_bindings(BindingHome::Global)
        .await
        .expect("the global rows");
    assert_eq!(
        global.iter().map(|row| row.target).collect::<Vec<_>>(),
        [BindingRef::McpServer(other)],
        "only the other server's row is left"
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("deleted `docs`") && notice(&frame).contains("2 attachments"),
        "{frame}"
    );
}

/// MOD-127 M2 T8: the list, and the record beside it: a stdio server with a secret by name, an
/// http server with a header.
#[tokio::test]
async fn mcp_servers() {
    let store = MemStore::demo();
    add_server(&store, "docs").await;
    store
        .create_mcp_server(NewMcpServer {
            id: McpServerId::new(),
            name: "wiki".to_owned(),
            description: String::new(),
            transport: McpTransport::Http,
            command: String::new(),
            args: Vec::new(),
            url: Some("https://wiki.example.test/mcp".to_owned()),
            headers: vec![(
                "Authorization".to_owned(),
                EnvValue::Secret("WIKI_TOKEN".to_owned()),
            )],
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by: ids::USER,
        })
        .await
        .expect("the http server");
    let mut harness = open_over(store).await;
    to_servers(&mut harness);
    let frame = harness.render();
    assert!(titled(&frame, "docs \u{b7} stdio"), "{frame}");
    insta::assert_snapshot!("mcp_servers", frame);
    harness.key("j");
    let frame = harness.render();
    assert!(
        titled(&frame, "gortex \u{b7} stdio"),
        "the seeded servers sort between them: {frame}"
    );
    for _ in 0..4 {
        harness.key("j");
    }
    let frame = harness.render();
    assert!(titled(&frame, "wiki \u{b7} http"), "{frame}");
    assert!(
        frame.contains("Authorization=@WIKI_TOKEN"),
        "the header's secret by name: {frame}"
    );
}

/// MOD-128 M1 T5 (plan D7, D11): the demo is seeded with the tools catalogue, so its servers are
/// the entries' `mcp` parts, each list line ending `part of <entry>` and its record naming the
/// entry; edit, delete and attach on one send nothing and say the store's sentence.
#[tokio::test]
async fn mcp_part_marker() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_servers(&mut harness);
    let frame = harness.render();
    for name in ["gortex", "graphify", "headroom", "serena"] {
        assert!(
            line_with(&frame, &format!("  {name} ")).contains(&format!("part of {name}")),
            "{name} is marked: {frame}"
        );
    }
    assert!(titled(&frame, "gortex \u{b7} stdio"), "{frame}");
    assert!(
        frame.contains("switched in Tools"),
        "the record names where it is switched: {frame}"
    );
    insta::assert_snapshot!("mcp_part_marker", frame);
    let before = store.mcp_servers().await.expect("the servers read");
    for (key, sentence) in [
        ("e", "comes from the tools catalogue and is not edited"),
        ("d", "is deleted only with it"),
        ("a", "is switched in the Tools view, not attached"),
    ] {
        harness.key(key);
        harness.settle().await;
        let frame = harness.render();
        assert!(notice(&frame).contains(sentence), "{key}: {frame}");
        assert!(
            !frame.contains("\u{b7} edit"),
            "{key}: no form opens: {frame}"
        );
    }
    harness.key("y");
    harness.settle().await;
    assert_eq!(
        store.mcp_servers().await.expect("the servers read"),
        before,
        "nothing was written"
    );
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

/// MOD-127 M3 T10: `n` opens the editor: a name, a description and a multi-line body (`Enter`
/// breaks the line), and `Ctrl+S` creates the command.
#[tokio::test]
async fn create_a_command_through_the_editor() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    let frame = harness.render();
    assert!(
        frame.contains("no commands"),
        "the empty state says so: {frame}"
    );
    harness.key("n");
    let frame = harness.render();
    assert!(titled(&frame, "new command"), "the editor's title: {frame}");
    type_text(&mut harness, "review");
    harness.key("tab");
    type_text(&mut harness, "Review the diff");
    harness.key("tab");
    type_text(&mut harness, "Read the diff.\nList each finding.");
    let frame = harness.render();
    assert!(
        frame.contains("Read the diff.") && frame.contains("List each finding."),
        "the body keeps its two lines: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = commands(&store).await;
    assert_eq!(rows.len(), 1, "one command: {rows:?}");
    let row = &rows[0];
    assert_eq!(row.name, "review");
    assert_eq!(row.description, "Review the diff");
    assert_eq!(row.body, "Read the diff.\nList each finding.");
    let frame = harness.render();
    assert!(notice(&frame).contains("created `review`"), "{frame}");
    assert!(
        titled(&frame, "/review"),
        "the editor closed on landing and the record shows: {frame}"
    );
    assert!(
        frame.contains("List each finding."),
        "the body is shown: {frame}"
    );
}

/// MOD-127 M3 T10: a blank body is refused on the editor, in the store's own sentence, before
/// anything is sent; a body typed in saves.
#[tokio::test]
async fn an_empty_body_is_refused_inline() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    harness.key("n");
    type_text(&mut harness, "review");
    harness.key("tab");
    harness.key("tab");
    let frame = harness.render();
    assert!(
        frame.contains("a command needs a body"),
        "the refusal is on the editor: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    assert!(commands(&store).await.is_empty(), "nothing was written");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("a command needs a body"),
        "the notice repeats it: {frame}"
    );
    type_text(&mut harness, "Read the diff.");
    let frame = harness.render();
    assert!(
        !frame.contains("a command needs a body"),
        "a body is no refusal: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = commands(&store).await;
    assert_eq!(
        rows.iter()
            .map(|row| (row.name.as_str(), row.body.as_str()))
            .collect::<Vec<_>>(),
        [("review", "Read the diff.")]
    );
}

/// MOD-127 M3 T10: the attachments pane over a command: an item-kind row writes a key of the
/// `command` kind; the activation cycles `always` and `off` and never `glob`; no pin, position or
/// glob is asked.
#[tokio::test]
async fn attach_a_command_at_item_kind_level() {
    let store = MemStore::demo();
    let command = add_command(&store, "review").await;
    let mut harness = open_platform_over(store.clone()).await;
    to_commands(&mut harness);
    harness.key("a");
    let frame = harness.render();
    assert!(
        frame.contains("attachments \u{b7} review"),
        "the pane's title: {frame}"
    );
    for label in ["global", "workspace Platform", "htui", "item kind ANA"] {
        assert!(frame.contains(label), "row `{label}`: {frame}");
    }
    for _ in 0..3 {
        harness.key("j");
    }
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach review \u{b7} htui item kind ANA"),
        "the form's title: {frame}"
    );
    assert!(
        !frame.contains("pin") && !frame.contains("globs") && !frame.contains("position"),
        "a command has no pin, position or globs: {frame}"
    );
    harness.key("space");
    let frame = harness.render();
    assert!(
        line_has(&frame, &["activation", "off"]) && !frame.contains("by glob"),
        "off after always: {frame}"
    );
    harness.key("space");
    let frame = harness.render();
    assert!(
        line_has(&frame, &["activation", "always"]) && !frame.contains("by glob"),
        "back to always, never by glob: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = store
        .skill_bindings(BindingHome::Project(ids::PROJECT_HTUI))
        .await
        .expect("the project rows");
    let row = rows
        .iter()
        .find(|row| row.item_kind_id == Some(ids::KIND_HTUI_ANA))
        .unwrap_or_else(|| panic!("the item-kind row: {rows:?}"));
    assert_eq!(row.target, BindingRef::Command(command));
    assert_eq!(
        (row.activation, row.pinned_version, row.position),
        (Activation::Always, None, 0)
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("attached to htui item kind ANA"),
        "{frame}"
    );
    assert!(
        line_with(&frame, "item kind ANA").contains("always"),
        "the row says always: {frame}"
    );
}

/// MOD-127 M3 T10: `d` asks first and names how many attachments the delete takes with it; any
/// other key keeps the command, `y` deletes it and them.
#[tokio::test]
async fn deleting_a_command_names_its_bindings() {
    let store = MemStore::demo();
    let command = add_command(&store, "review").await;
    let other = add_command(&store, "build").await;
    for key in [
        BindingKey::global(command),
        BindingKey::workspace(command, ids::WORKSPACE_PLATFORM),
        BindingKey::global(other),
    ] {
        set_binding(&store, key, None, BindingChange::Attach(always())).await;
    }
    let mut harness = open_platform_over(store.clone()).await;
    to_commands(&mut harness);
    // `build` sorts before `review`.
    harness.key("j");
    harness.key("d");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("delete `review`")
            && notice(&frame).contains("2 attachments here")
            && notice(&frame).contains("other workspaces or projects"),
        "the question names the count seen here and that others may exist: {frame}"
    );
    harness.key("n");
    harness.settle().await;
    assert_eq!(commands(&store).await.len(), 2, "any other key keeps it");
    assert!(notice(&harness.render()).contains("kept"));
    harness.key("d");
    harness.key("y");
    harness.settle().await;
    let rows = commands(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["build"]
    );
    let global = store
        .skill_bindings(BindingHome::Global)
        .await
        .expect("the global rows");
    assert_eq!(
        global.iter().map(|row| row.target).collect::<Vec<_>>(),
        [BindingRef::Command(other)],
        "only the other command's row is left"
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("deleted `review`") && notice(&frame).contains("2 attachments"),
        "{frame}"
    );
}

/// MOD-127 M3 T10: the list, and the record beside it: the description, then the body.
#[tokio::test]
async fn commands_view() {
    let store = MemStore::demo();
    add_command(&store, "review").await;
    add_command(&store, "build").await;
    let mut harness = open_over(store).await;
    to_commands(&mut harness);
    let frame = harness.render();
    assert!(titled(&frame, "/build"), "{frame}");
    insta::assert_snapshot!("commands", frame);
    harness.key("j");
    let frame = harness.render();
    assert!(titled(&frame, "/review"), "{frame}");
    assert!(
        frame.contains("Run the review routine."),
        "the body: {frame}"
    );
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

/// MOD-127 M3 T11: `n` opens the form: a name, a description and the entries, one `NAME=value`
/// per line (`Enter` breaks the line), `NAME=@SECRET` a secret reference and `@@` a literal `@`;
/// `Ctrl+S` creates the preset.
#[tokio::test]
async fn create_a_preset_through_the_form() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    let frame = harness.render();
    assert!(
        frame.contains("no env presets"),
        "the empty state says so: {frame}"
    );
    harness.key("n");
    let frame = harness.render();
    assert!(
        titled(&frame, "new env preset"),
        "the form's title: {frame}"
    );
    type_text(&mut harness, "docs");
    harness.key("tab");
    type_text(&mut harness, "Docs site settings");
    harness.key("tab");
    type_text(
        &mut harness,
        "LOG_LEVEL=info\nDOCS_KEY=@DOCS_API_KEY\nMAIL=@@home",
    );
    let frame = harness.render();
    assert!(
        frame.contains("LOG_LEVEL=info") && frame.contains("DOCS_KEY=@DOCS_API_KEY"),
        "the entries keep their lines: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = env_presets(&store).await;
    assert_eq!(rows.len(), 1, "one preset: {rows:?}");
    let row = &rows[0];
    assert_eq!(row.name, "docs");
    assert_eq!(row.description, "Docs site settings");
    assert_eq!(
        row.entries,
        vec![
            ("LOG_LEVEL".to_owned(), EnvValue::Literal("info".to_owned())),
            (
                "DOCS_KEY".to_owned(),
                EnvValue::Secret("DOCS_API_KEY".to_owned())
            ),
            ("MAIL".to_owned(), EnvValue::Literal("@home".to_owned())),
        ]
    );
    let frame = harness.render();
    assert!(notice(&frame).contains("created `docs`"), "{frame}");
    assert!(
        titled(&frame, "docs"),
        "the form closed on landing and the record shows: {frame}"
    );
    assert!(
        frame.contains("DOCS_KEY=@DOCS_API_KEY") && frame.contains("MAIL=@@home"),
        "the entries are shown in the form's syntax: {frame}"
    );
}

/// MOD-127 M3 T11: a literal value under a key that looks secret is refused on the form, in the
/// store's own sentence and without the value, before anything is sent; the key as a secret
/// reference saves. (M2 T8's `a_literal_secret_is_refused_inline` holds the server form's.)
#[tokio::test]
async fn a_literal_secret_is_refused_inline_in_a_preset() {
    const VALUE: &str = "sentinel-value-0451";
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("n");
    type_text(&mut harness, "docs");
    harness.key("tab");
    harness.key("tab");
    type_text(&mut harness, &format!("API_TOKEN={VALUE}"));
    let refusal = "the env `API_TOKEN` looks like a secret";
    let frame = harness.render();
    assert!(
        frame.contains(refusal),
        "the refusal is on the form: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    assert!(env_presets(&store).await.is_empty(), "nothing was written");
    let frame = harness.render();
    assert!(
        notice(&frame).contains(refusal) && !notice(&frame).contains(VALUE),
        "the notice repeats it, never the value: {frame}"
    );
    for _ in 0..VALUE.len() {
        harness.key("backspace");
    }
    type_text(&mut harness, "@API_TOKEN");
    let frame = harness.render();
    assert!(
        !frame.contains(refusal),
        "a reference is no refusal: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = env_presets(&store).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0].entries,
        vec![(
            "API_TOKEN".to_owned(),
            EnvValue::Secret("API_TOKEN".to_owned())
        )]
    );
}

/// MOD-127 M3 T11: a key under htui's reserved prefix is refused on the form, whatever its case,
/// in the store's own sentence; nothing is sent.
#[tokio::test]
async fn a_reserved_prefix_key_is_refused_inline() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("n");
    type_text(&mut harness, "docs");
    harness.key("tab");
    harness.key("tab");
    type_text(&mut harness, "LOG_LEVEL=info\nhtui_mode=fast");
    let refusal = "starts with the reserved prefix `HTUI_`";
    let frame = harness.render();
    assert!(
        frame.contains("env name `htui_mode` starts with the reserved"),
        "the refusal is on the form: {frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    assert!(env_presets(&store).await.is_empty(), "nothing was written");
    assert!(
        notice(&harness.render()).contains(refusal),
        "the notice repeats it"
    );
}

/// MOD-127 M3 T11: the attachments pane over a preset: the workspace row writes a key of the
/// `env_preset` kind; the activation cycles `always` and `off` and never `glob`; no pin,
/// position or glob is asked.
#[tokio::test]
async fn attach_a_preset_at_workspace_level() {
    let store = MemStore::demo();
    let preset = add_env_preset(&store, "docs").await;
    let mut harness = open_platform_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("a");
    let frame = harness.render();
    assert!(
        frame.contains("attachments \u{b7} docs"),
        "the pane's title: {frame}"
    );
    harness.key("j");
    harness.key("enter");
    let frame = harness.render();
    assert!(
        frame.contains("attach docs \u{b7} workspace Platform"),
        "the form's title: {frame}"
    );
    assert!(
        !frame.contains("pin") && !frame.contains("globs") && !frame.contains("position"),
        "a preset has no pin, position or globs: {frame}"
    );
    assert!(
        frame.contains("an attached env preset is set in every step"),
        "the form says what an attachment does: {frame}"
    );
    harness.key("space");
    let frame = harness.render();
    assert!(
        line_has(&frame, &["activation", "off"]) && !frame.contains("by glob"),
        "off after always: {frame}"
    );
    harness.key("space");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = store
        .skill_bindings(BindingHome::Workspace(ids::WORKSPACE_PLATFORM))
        .await
        .expect("the workspace rows");
    let row = rows
        .iter()
        .find(|row| row.target == BindingRef::EnvPreset(preset))
        .unwrap_or_else(|| panic!("the preset's row: {rows:?}"));
    assert_eq!(
        (row.activation, row.pinned_version, row.position),
        (Activation::Always, None, 0)
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("attached to workspace Platform"),
        "{frame}"
    );
    assert!(
        line_with(&frame, "workspace Platform").contains("always"),
        "the row says always: {frame}"
    );
}

/// MOD-127 M3 T11: `d` asks first and names how many attachments the delete takes with it; any
/// other key keeps the preset, `y` deletes it and them.
#[tokio::test]
async fn deleting_a_preset_names_its_bindings() {
    let store = MemStore::demo();
    let preset = add_env_preset(&store, "docs").await;
    let other = add_env_preset(&store, "build").await;
    for key in [
        BindingKey::global(preset),
        BindingKey::workspace(preset, ids::WORKSPACE_PLATFORM),
        BindingKey::global(other),
    ] {
        set_binding(&store, key, None, BindingChange::Attach(always())).await;
    }
    let mut harness = open_platform_over(store.clone()).await;
    to_env_presets(&mut harness);
    // `build` sorts before `docs`.
    harness.key("j");
    harness.key("d");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("delete `docs`")
            && notice(&frame).contains("2 attachments here")
            && notice(&frame).contains("other workspaces or projects"),
        "the question names the count seen here and that others may exist: {frame}"
    );
    harness.key("n");
    harness.settle().await;
    assert_eq!(env_presets(&store).await.len(), 2, "any other key keeps it");
    assert!(notice(&harness.render()).contains("kept"));
    harness.key("d");
    harness.key("y");
    harness.settle().await;
    let rows = env_presets(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["build"]
    );
    let global = store
        .skill_bindings(BindingHome::Global)
        .await
        .expect("the global rows");
    assert_eq!(
        global.iter().map(|row| row.target).collect::<Vec<_>>(),
        [BindingRef::EnvPreset(other)],
        "only the other preset's row is left"
    );
    let frame = harness.render();
    assert!(
        notice(&frame).contains("deleted `docs`") && notice(&frame).contains("2 attachments"),
        "{frame}"
    );
}

/// MOD-127 M3 T11: the list, and the record beside it: the description, then the entries one per
/// line, a secret by its name only.
#[tokio::test]
async fn env_presets_view() {
    let store = MemStore::demo();
    add_env_preset(&store, "docs").await;
    add_env_preset(&store, "build").await;
    let mut harness = open_over(store).await;
    to_env_presets(&mut harness);
    let frame = harness.render();
    assert!(titled(&frame, "build"), "{frame}");
    insta::assert_snapshot!("env_presets", frame);
    harness.key("j");
    let frame = harness.render();
    assert!(titled(&frame, "docs"), "{frame}");
    assert!(
        frame.contains("the docs settings") && frame.contains("DOCS_KEY=@DOCS_API_KEY"),
        "the record: {frame}"
    );
}

// --- MOD-127 M3 R2: a delete in flight and an editor on another record ---------------------------

/// The cursor is on the first record: `d`, `y` sends its delete; before it is answered, `j` and
/// `e` open the editor on the second, `Tab` moves to its description and `qq9` is typed. Then the
/// delete's answer lands (or, `stale`, finds the record already gone). Returns the frame after.
async fn delete_then_edit_another(harness: &mut Harness) -> String {
    harness.key("d");
    harness.key("y");
    harness.key("j");
    harness.key("e");
    harness.key("tab");
    type_text(harness, "qq9");
    harness.settle().await;
    harness.render()
}

/// What an editor left open over another record shows: its own title and the text typed.
fn assert_editor_kept(frame: &str) {
    assert!(
        frame.contains("\u{b7} edit"),
        "the other record's editor is still open: {frame}"
    );
    assert!(frame.contains("qq9"), "its typed text survives: {frame}");
}

/// MOD-127 M3 R2 (M2): `build`'s delete lands while the editor is open on `review`: the editor
/// and its text stay, and the notice names the delete; a save then writes `review`.
#[tokio::test]
async fn a_landing_delete_leaves_another_commands_editor_open() {
    let store = MemStore::demo();
    add_command(&store, "build").await;
    add_command(&store, "review").await;
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(notice(&frame).contains("deleted `build`"), "{frame}");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = commands(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["review"]
    );
    assert!(rows[0].description.contains("qq9"), "{rows:?}");
}

/// MOD-127 M3 R2 (M2): `build` was deleted elsewhere, so its delete answers stale while the
/// editor is open on `review`: the editor and its text stay, and the notice says it was gone.
#[tokio::test]
async fn a_stale_delete_leaves_another_commands_editor_open() {
    let store = MemStore::demo();
    let build = add_command(&store, "build").await;
    add_command(&store, "review").await;
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    store
        .delete_command(build)
        .await
        .expect("deleted elsewhere");
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(
        notice(&frame).contains("already deleted elsewhere"),
        "{frame}"
    );
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = commands(&store).await;
    assert!(rows[0].description.contains("qq9"), "{rows:?}");
}

/// MOD-127 M3 R2 (M2): `build`'s delete lands while the attachments pane is open on `review`:
/// the pane stays.
#[tokio::test]
async fn a_landing_delete_leaves_another_commands_pane_open() {
    let store = MemStore::demo();
    add_command(&store, "build").await;
    add_command(&store, "review").await;
    let mut harness = open_over(store.clone()).await;
    to_commands(&mut harness);
    harness.key("d");
    harness.key("y");
    harness.key("j");
    harness.key("a");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("attachments \u{b7} review"),
        "the pane on `review` stays: {frame}"
    );
    assert!(notice(&frame).contains("deleted `build`"), "{frame}");
}

/// MOD-127 M3 R2 (M2): as for a command, `build`'s delete lands while the form is open on
/// `docs`.
#[tokio::test]
async fn a_landing_delete_leaves_another_presets_form_open() {
    let store = MemStore::demo();
    add_env_preset(&store, "build").await;
    add_env_preset(&store, "docs").await;
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(notice(&frame).contains("deleted `build`"), "{frame}");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = env_presets(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["docs"]
    );
    assert!(rows[0].description.contains("qq9"), "{rows:?}");
}

/// MOD-127 M3 R2 (M2): as for a command, a stale delete of `build` leaves the form on `docs`.
#[tokio::test]
async fn a_stale_delete_leaves_another_presets_form_open() {
    let store = MemStore::demo();
    let build = add_env_preset(&store, "build").await;
    add_env_preset(&store, "docs").await;
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    store
        .delete_env_preset(build)
        .await
        .expect("deleted elsewhere");
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(
        notice(&frame).contains("already deleted elsewhere"),
        "{frame}"
    );
}

/// MOD-127 M3 R2 (M2): as for a command, `build`'s delete lands while the form is open on
/// `docs`.
#[tokio::test]
async fn a_landing_delete_leaves_another_servers_form_open() {
    let store = MemStore::demo();
    add_server(&store, "build").await;
    add_server(&store, "docs").await;
    let mut harness = open_over(store.clone()).await;
    to_servers(&mut harness);
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(notice(&frame).contains("deleted `build`"), "{frame}");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = servers(&store).await;
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["docs"]
    );
    assert!(rows[0].description.contains("qq9"), "{rows:?}");
}

/// MOD-127 M3 R2 (M2): as for a command, a stale delete of `build` leaves the form on `docs`.
#[tokio::test]
async fn a_stale_delete_leaves_another_servers_form_open() {
    let store = MemStore::demo();
    let build = add_server(&store, "build").await;
    add_server(&store, "docs").await;
    let mut harness = open_over(store.clone()).await;
    to_servers(&mut harness);
    store
        .delete_mcp_server(build)
        .await
        .expect("deleted elsewhere");
    let frame = delete_then_edit_another(&mut harness).await;
    assert_editor_kept(&frame);
    assert!(
        notice(&frame).contains("already deleted elsewhere"),
        "{frame}"
    );
}

/// MOD-127 M3 R2 (L1): an entry is a line, so a value with a space saves whole; two entries on
/// one line are refused naming the line, and nothing is written.
#[tokio::test]
async fn a_preset_value_keeps_its_spaces() {
    let store = MemStore::demo();
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("n");
    type_text(&mut harness, "greet");
    harness.key("tab");
    harness.key("tab");
    type_text(&mut harness, "GREETING=hello world LOG=info");
    harness.key("ctrl-s");
    harness.settle().await;
    assert!(env_presets(&store).await.is_empty(), "nothing was written");
    let frame = harness.render();
    assert!(
        notice(&frame).contains("line 1 holds more than one entry"),
        "{frame}"
    );
    for _ in 0.." LOG=info".len() {
        harness.key("backspace");
    }
    harness.key("enter");
    type_text(&mut harness, "\nLOG=info");
    harness.key("ctrl-s");
    harness.settle().await;
    let rows = env_presets(&store).await;
    assert_eq!(rows.len(), 1, "one preset: {rows:?}");
    assert_eq!(
        rows[0].entries,
        vec![
            (
                "GREETING".to_owned(),
                EnvValue::Literal("hello world".to_owned())
            ),
            ("LOG".to_owned(), EnvValue::Literal("info".to_owned())),
        ],
        "a blank line is skipped"
    );
    let frame = harness.render();
    assert!(
        frame.contains("GREETING=hello world"),
        "the record shows the line as typed: {frame}"
    );
}

/// MOD-127 M3 R2 (repair): a preset whose value holds a later `NAME=` word opens with the value in
/// double quotes and saves back unchanged; typed bare, such a line is refused as two entries.
#[tokio::test]
async fn a_preset_value_holding_a_name_word_opens_and_saves() {
    let store = MemStore::demo();
    let entries = vec![(
        "PGOPTIONS".to_owned(),
        EnvValue::Literal("-c search_path=foo".to_owned()),
    )];
    store
        .create_env_preset(NewEnvPreset {
            id: EnvPresetId::new(),
            name: "pg".to_owned(),
            description: "the pg settings".to_owned(),
            entries: entries.clone(),
            created_by: ids::USER,
        })
        .await
        .expect("the env preset write");
    let mut harness = open_over(store.clone()).await;
    to_env_presets(&mut harness);
    harness.key("e");
    let frame = harness.render();
    assert!(
        frame.contains("PGOPTIONS=\"-c search_path=foo\""),
        "the editor shows the value quoted: {frame}"
    );
    harness.key("tab");
    type_text(&mut harness, "qq9");
    harness.key("ctrl-s");
    harness.settle().await;
    let frame = harness.render();
    assert!(
        !notice(&frame).contains("more than one entry"),
        "the unchanged entries save: {frame}"
    );
    let rows = env_presets(&store).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(
        rows[0].description.contains("qq9"),
        "the save landed: {rows:?}"
    );
    assert_eq!(rows[0].entries, entries, "the value reads back the same");
}

// --- the Tools view (MOD-128 M1 T6) ---------------------------------------------------------------

/// Switches the open Skills tab to the Tools view: `skills.prev_view` once, wrapping back from
/// the Library to the last view.
fn to_tools(harness: &mut Harness) {
    harness.key("h");
}

/// One project's stored tools switches, as `(entry, part, enabled)`.
async fn tool_switches(
    store: &MemStore,
    project: htui_core::model::ProjectId,
) -> Vec<(String, Option<String>, bool)> {
    store
        .bundle_switches(&[project])
        .await
        .expect("the switches read")
        .into_iter()
        .map(|row| (row.entry, row.part, row.enabled))
        .collect()
}

/// MOD-128 M1 T6 (plan D8, D11): in the Platform workspace (`htui`, `agy`, both coding) Gortex is
/// on by default; `space` on its row switches it off for the chosen project only, `p` moves to
/// the next project where it is still on, and a reopened view reads the switch back.
#[tokio::test]
async fn switching_gortex_off_for_one_project_leaves_the_other_on() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    to_tools(&mut harness);
    let frame = harness.render();
    assert!(titled(&frame, "for htui (software)"), "{frame}");
    assert!(
        line_with(&frame, "  Gortex ").contains("on \u{b7} default for coding"),
        "{frame}"
    );

    harness.key("space");
    harness.settle().await;
    assert_eq!(
        tool_switches(&store, ids::PROJECT_HTUI).await,
        [("gortex".to_owned(), None, false)]
    );
    assert!(tool_switches(&store, ids::PROJECT_AGY).await.is_empty());
    let frame = harness.render();
    assert!(
        line_with(&frame, "  Gortex ").contains("off \u{b7} switched"),
        "{frame}"
    );

    harness.key("p");
    let frame = harness.render();
    assert!(titled(&frame, "for agy (software)"), "{frame}");
    assert!(
        line_with(&frame, "  Gortex ").contains("on \u{b7} default for coding"),
        "{frame}"
    );

    let mut reopened = open_platform_over(store.clone()).await;
    to_tools(&mut reopened);
    let frame = reopened.render();
    assert!(titled(&frame, "for htui (software)"), "{frame}");
    assert!(
        line_with(&frame, "  Gortex ").contains("off \u{b7} switched"),
        "the reopened view reads the switch: {frame}"
    );
}

/// MOD-128 M1 T6 (plan D8): a part's own off is a row of its own, so switching its entry off and
/// on again (which clears the entry's row, back at its default) leaves the part off.
#[tokio::test]
async fn a_part_switched_off_survives_an_entry_off_and_on() {
    let store = MemStore::demo();
    let mut harness = open_platform_over(store.clone()).await;
    to_tools(&mut harness);
    harness.key("j");
    harness.key("space");
    harness.settle().await;
    assert_eq!(
        tool_switches(&store, ids::PROJECT_HTUI).await,
        [("gortex".to_owned(), Some("mcp".to_owned()), false)]
    );
    let frame = harness.render();
    assert!(
        line_with(&frame, "    mcp ").contains("mcp \u{b7} off \u{b7} switched"),
        "{frame}"
    );
    insta::assert_snapshot!("tools_part_off", frame);

    harness.key("k");
    harness.key("space");
    harness.settle().await;
    assert_eq!(
        tool_switches(&store, ids::PROJECT_HTUI).await,
        [
            ("gortex".to_owned(), None, false),
            ("gortex".to_owned(), Some("mcp".to_owned()), false),
        ]
    );
    harness.key("space");
    harness.settle().await;
    assert_eq!(
        tool_switches(&store, ids::PROJECT_HTUI).await,
        [("gortex".to_owned(), Some("mcp".to_owned()), false)],
        "the entry is back at its default, the part still off"
    );
    harness.key("j");
    let frame = harness.render();
    assert!(
        line_with(&frame, "    mcp ").contains("mcp \u{b7} off \u{b7} switched"),
        "{frame}"
    );
}

/// MOD-128 M1 T6: the entries in key order, each with its parts indented beneath, the chosen
/// project in the record pane's title.
#[tokio::test]
async fn tools_view() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    to_tools(&mut harness);
    harness.settle().await;
    let frame = harness.render();
    for name in ["Gortex", "Graphify", "Headroom", "Serena"] {
        assert!(frame.contains(&format!("  {name} ")), "{name}: {frame}");
    }
    assert!(frame.contains("mandatory reader"), "{frame}");
    // MOD-128 M2 T4: the harness has no agent runtime, so both reads are refused: the row says
    // `unknown`, the record says why, and the latest release is unknown too.
    assert!(
        line_with(&frame, "  Gortex ").contains("\u{b7} unknown \u{25cf} on"),
        "{frame}"
    );
    assert!(
        frame.contains("unknown (no agent runtime in this build)"),
        "{frame}"
    );
    assert!(
        frame.contains("latest unknown: no agent runtime in this build"),
        "{frame}"
    );
    assert!(
        !frame.contains("next milestone"),
        "readiness is no longer the next milestone's: {frame}"
    );
    insta::assert_snapshot!("tools", frame);
}

/// MOD-128 M2 T4 (D10): the Tools view asks for the readiness and the latest versions when first
/// shown, once and never by itself; `skills.tools_probe` (`t`) asks again, and neither request is
/// a daemon's start: the harness refuses both for want of a runtime and the view says so in its
/// own rows, not on the shell's status line.
#[tokio::test]
async fn the_tools_view_reads_the_box_once_and_t_reads_it_again() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    assert_eq!(
        harness.queued(),
        0,
        "the Skills view asks nothing of the box"
    );
    to_tools(&mut harness);
    assert_eq!(harness.queued(), 2, "readiness and latest versions");
    harness.settle().await;
    harness.key("l");
    harness.key("h");
    assert_eq!(harness.queued(), 0, "shown again: nothing new");
    harness.key("t");
    assert_eq!(harness.queued(), 2, "`t` reads both again");
    harness.key("t");
    assert_eq!(
        harness.queued(),
        2,
        "and not twice while the answers are out"
    );
    harness.settle().await;
    let frame = harness.render();
    assert!(
        frame.contains("unknown (no agent runtime in this build)"),
        "{frame}"
    );
    assert!(
        !frame.contains("still in flight"),
        "the answers landed, so the second `t`'s notice is gone: {frame}"
    );
    let lowered = frame.to_lowercase();
    for banned in ["start", "launch", "not configured"] {
        assert!(
            !lowered.contains(banned),
            "the pane says `{banned}`: {frame}"
        );
    }
    insta::assert_snapshot!("tools_probed", frame);
}

/// MOD-128 M2 T4 (D6, D7): the daemon and binary parts have their own word, and the entry that
/// has an LLM probe says its provider was not read, never `not configured`.
#[tokio::test]
async fn the_parts_and_the_llm_fact_say_what_was_read() {
    let mut harness = open_platform_over(MemStore::demo()).await;
    to_tools(&mut harness);
    harness.settle().await;
    let frame = harness.render();
    assert!(
        line_with(&frame, "llm provider").contains("not read"),
        "{frame}"
    );
    harness.key("j");
    harness.key("j");
    let frame = harness.render();
    assert!(frame.contains("Gortex \u{203a} daemon"), "{frame}");
    assert!(
        line_with(&frame, "status").contains("unknown (no agent runtime in this build)"),
        "{frame}"
    );
    insta::assert_snapshot!("tools_daemon_part", frame);
}

/// MOD-128 M1 T6: the view at 80 columns, in the Graphics workspace. MOD-128 M2 T4: drawn before
/// the two reads are answered, so every readiness and the latest versions say `reading…`.
#[tokio::test]
async fn tools_view_at_80_columns() {
    let mut harness = Harness::over(MemStore::demo()).size(80, 24);
    register_all(harness.app());
    harness.settle().await;
    harness.key("3");
    harness.settle().await;
    to_tools(&mut harness);
    let frame = harness.render();
    assert!(titled(&frame, "for vulkan-tutorials"), "{frame}");
    insta::assert_snapshot!("tools_80", frame);
}
