//! Tests of `graph_editor`.
#![cfg(test)]

use chrono::{DateTime, Utc};
use htui_core::fixtures::ids;
use htui_core::model::{
    EdgeId, NodeBody, PersonaId, PhasePart, ProjectRef, Split, StepGraph, StepGraphEdge,
    StepGraphPhase,
};
use htui_core::seed::{PhaseSeed, phase_row};
use htui_core::store::{
    MemStore, WriteStore, loop_edge_runs_forward, references_no_row, reserved_phase_name,
};
use htui_store::Backend;
use ratatui::backend::TestBackend;
use ratatui::{Terminal, TerminalOptions, Viewport};
use uuid::Uuid;

use super::*;
use crossterm::event::{KeyModifiers, MouseButton};
use htui_core::model::SubgraphSource;

use super::part_form::PartTarget;
use crate::app::{Action, Emit, TopBarState};
use crate::keys::{KeyChord, load_str};
use crate::store_worker::{self, Origin};
use crate::ui::Theme;
use crate::ui::tabs::settings::SettingsTab;

/// Everything [`Ctx::new`] borrows, as `testkit::SectionBench` holds it, for the editor alone.
struct Bench {
    scope: Scope,
    projects: Vec<ProjectRef>,
    top_bar: TopBarState,
    theme: Theme,
    emit: Emit,
    keys: Keys,
}

impl Bench {
    /// The demo fixture's first workspace (`Graphics`), the compiled keys.
    async fn new() -> Self {
        let workspaces = MemStore::demo()
            .workspaces()
            .await
            .expect("the memory store never fails");
        Self {
            scope: Scope::from_workspace(workspaces.first().expect("a workspace")),
            projects: Vec::new(),
            top_bar: TopBarState::default(),
            theme: Theme::default(),
            emit: Emit::default(),
            keys: Keys::compiled().clone(),
        }
    }

    fn with_keys(mut self, keys: Keys) -> Self {
        self.keys = keys;
        self
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx::new(
            &self.scope,
            &self.projects,
            &self.top_bar,
            &self.keys,
            &self.theme,
            Origin::Tab(SettingsTab::ID),
            &self.emit,
        )
    }

    /// One chord, written as `KeyChord::parse` reads it.
    fn key(&self, editor: &mut GraphEditor, chord: &str) -> EditorKey {
        let parsed = KeyChord::parse(chord).unwrap_or_else(|| panic!("`{chord}` is no chord"));
        let mut ctx = self.ctx();
        editor.on_key(parsed.to_event(), &mut ctx)
    }

    /// Several chords in order.
    fn keys(&self, editor: &mut GraphEditor, chords: &[&str]) {
        for chord in chords {
            self.key(editor, chord);
        }
    }

    /// Every character of `text` as its own key.
    fn typed(&self, editor: &mut GraphEditor, text: &str) {
        for character in text.chars() {
            self.key(editor, &character.to_string());
        }
    }

    fn reply(&self, editor: &mut GraphEditor, reply: &StoreReply) {
        let mut ctx = self.ctx();
        editor.on_reply(reply, &mut ctx);
    }

    fn drained(&self) -> Vec<Action> {
        self.emit.take()
    }

    /// The store requests emitted since the last call.
    fn requests(&self) -> Vec<StoreRequest> {
        self.drained()
            .into_iter()
            .filter_map(|action| match action {
                Action::Store(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    /// The one `ReplaceGraph` emitted since the last call: graph, revision, body.
    fn write(&self) -> (StepGraphId, i64, GraphBody, StoreRequest) {
        let mut requests = self.requests();
        assert_eq!(requests.len(), 1, "one write: {requests:?}");
        let request = requests.remove(0);
        match &request {
            StoreRequest::ReplaceGraph {
                scope,
                graph,
                expected_revision,
                body,
            } => {
                assert_eq!(scope, &self.scope);
                (
                    *graph,
                    *expected_revision,
                    (**body).clone(),
                    request.clone(),
                )
            }
            other => panic!("not a write: {other:?}"),
        }
    }

    fn hint(&self, editor: &GraphEditor) -> String {
        editor.hint_text(&self.keys)
    }

    /// The editor drawn into 100x30, as text.
    fn render(&self, editor: &GraphEditor) -> String {
        self.render_in(editor, 100, 30)
    }

    /// The editor drawn into `width` x `height`, as text. The shell's 100x30 gives it 98x27
    /// (the Kinds pane's border, the top bar and the hint row).
    fn render_in(&self, editor: &GraphEditor, width: u16, height: u16) -> String {
        let area = Rect::new(0, 0, width, height);
        let mut terminal = Terminal::with_options(
            TestBackend::new(width, height),
            TerminalOptions {
                viewport: Viewport::Fixed(area),
            },
        )
        .expect("a test terminal");
        let ctx = self.ctx();
        terminal
            .draw(|frame| editor.render(frame, frame.area(), &ctx))
            .expect("the editor draws");
        let buffer = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            let mut line = String::new();
            for x in 0..buffer.area.width {
                line.push_str(buffer[(x, y)].symbol());
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }
}

/// Serves `request` on `backend` as the worker would.
async fn served(backend: &Backend, request: &StoreRequest) -> StoreReply {
    store_worker::serve(backend, request).await
}

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_788_393_600, 0).expect("a valid instant")
}

fn phase(n: u128) -> PhaseId {
    PhaseId::from_uuid(Uuid::from_u128(0x0141_0600 + n))
}

fn graph_id(n: u128) -> StepGraphId {
    StepGraphId::from_uuid(Uuid::from_u128(0x0141_0700 + n))
}

/// A step `name` with a template of its name.
fn node(graph: StepGraphId, id: PhaseId, position: i32, name: &str) -> NodeBody {
    let seed = PhaseSeed {
        name: "step",
        input_kinds: &[],
        gate_hard: false,
    };
    NodeBody {
        phase: StepGraphPhase {
            name: name.to_owned(),
            template_name: name.to_owned(),
            output_kind: name.to_owned(),
            ..phase_row(id, graph, position, &seed, now())
        },
        agents: Vec::new(),
        parts: Vec::new(),
    }
}

fn edge(graph: StepGraphId, n: u128, from: PhaseId, to: PhaseId) -> StepGraphEdge {
    StepGraphEdge {
        id: EdgeId::from_uuid(Uuid::from_u128(0x0141_0800 + n)),
        graph_id: graph,
        from,
        to,
        kind: EdgeKind::Next,
        predicate: None,
        loop_limit: None,
    }
}

/// `research -next-> plan -next-> review`, graph `n` of `scope` at `revision`.
fn flow(n: u128, scope: GraphScope, revision: i64) -> GraphBody {
    let graph = graph_id(n);
    GraphBody {
        graph: StepGraph {
            id: graph,
            scope,
            name: "flow".to_owned(),
            description: String::new(),
            is_override: false,
            revision,
            target_id: None,
            created_at: now(),
            updated_at: now(),
        },
        nodes: vec![
            node(graph, phase(1), 0, "research"),
            node(graph, phase(2), 1, "plan"),
            node(graph, phase(3), 2, "review"),
        ],
        edges: vec![
            edge(graph, 1, phase(1), phase(2)),
            edge(graph, 2, phase(2), phase(3)),
        ],
    }
}

/// An editor on [`flow`] in the library at `revision`, its reads drained.
fn library(bench: &Bench, revision: i64) -> GraphEditor {
    let (editor, _) = GraphEditor::open(
        flow(0, GraphScope::Library, revision),
        Vec::new(),
        &bench.scope,
    );
    editor
}

/// The names of `body`'s steps.
fn names(body: &GraphBody) -> Vec<&str> {
    body.nodes
        .iter()
        .map(|node| node.phase.name.as_str())
        .collect()
}

fn notice_text(editor: &GraphEditor) -> Option<&str> {
    match &editor.notice {
        Some(Notice::Info(text) | Notice::Error(text)) => Some(text),
        None => None,
    }
}

fn applied(body: GraphBody) -> StoreReply {
    StoreReply::GraphReplaced {
        outcome: CasOutcome::Applied(Box::new(body)),
        catalogue: Some(Box::new(CatalogueSnapshot {
            projects: Vec::new(),
            personas: Vec::new(),
        })),
    }
}

fn stale(body: GraphBody) -> StoreReply {
    StoreReply::GraphReplaced {
        outcome: CasOutcome::Stale(Box::new(body)),
        catalogue: Some(Box::new(CatalogueSnapshot {
            projects: Vec::new(),
            personas: Vec::new(),
        })),
    }
}

/// `body` as the store answers a write of it: one revision on.
fn stored(mut body: GraphBody) -> GraphBody {
    body.graph.revision += 1;
    body
}

/// The demo store's analysis graph of `vulkan` and the persona registry, from the store.
async fn demo(backend: &Backend, bench: &Bench) -> (GraphBody, Vec<PersonaSummary>) {
    let StoreReply::GraphBody(Some(body)) =
        served(backend, &StoreRequest::GraphBody(ids::GRAPH_VULKAN_ANA)).await
    else {
        panic!("the analysis graph reads");
    };
    let StoreReply::Catalogue(snapshot) =
        served(backend, &StoreRequest::Catalogue(bench.scope.clone())).await
    else {
        panic!("the catalogue reads");
    };
    (*body, snapshot.personas.clone())
}

/// The settings read's answer (M2 D6): the code defaults, the compete switch as given.
fn settings(compete: bool) -> StoreReply {
    StoreReply::GraphEditorSettings(Box::new(EditorSettings {
        bounds: htui_orch::graph::run_bounds(&std::collections::BTreeMap::new()),
        compete,
    }))
}

/// Line `n` of the editor drawn into 100x30.
fn drawn_line(bench: &Bench, editor: &GraphEditor, n: usize) -> String {
    bench
        .render(editor)
        .lines()
        .nth(n)
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn opening_asks_for_agents_templates_and_settings() {
    let bench = Bench::new().await;
    let (editor, requests) =
        GraphEditor::open(flow(0, GraphScope::Library, 0), Vec::new(), &bench.scope);
    let reads = vec![
        StoreRequest::Agents,
        StoreRequest::Templates(bench.scope.clone()),
        StoreRequest::GraphEditorSettings,
    ];
    let reads = format!("{reads:?}");
    assert_eq!(format!("{requests:?}"), reads);
    assert_eq!(format!("{:?}", editor.wants_requests(&bench.scope)), reads);
    assert_eq!(editor.graph(), graph_id(0));
    assert_eq!(editor.selected, Some(phase(1)), "the first flow step");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR);
    assert!(!editor.busy());
}

/// M2 D13: the header's second line is the run limits resolve freezes, read-only; before the
/// settings read answers it says so (D6).
#[tokio::test]
async fn the_header_shows_the_limits_once_read() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    assert_eq!(drawn_line(&bench, &editor, 1), LIMITS_NOT_READ);
    bench.reply(&mut editor, &settings(false));
    assert_eq!(
        drawn_line(&bench, &editor, 1),
        "limits \u{b7} fan-out 4 \u{b7} agents 8 \u{b7} plan revisions 3 \u{b7} parallel 4 \
             \u{b7} child runs 8 \u{b7} run-time changes ask"
    );
    assert!(
        drawn_line(&bench, &editor, 0).starts_with("flow \u{b7} library graph"),
        "the first line is the graph's"
    );
    // Narrower, it is clipped to its one row (Open risk 5), a whole `label value` at a time
    // and ` · …` saying so: no number is cut in half.
    let read = settings(false);
    let StoreReply::GraphEditorSettings(read) = &read else {
        unreachable!("a settings answer");
    };
    let whole = limits_line(Some(read));
    assert_eq!(limits_row(Some(read), 99), whole);
    assert_eq!(
        limits_row(Some(read), 98),
        "limits \u{b7} fan-out 4 \u{b7} agents 8 \u{b7} plan revisions 3 \u{b7} parallel 4 \
             \u{b7} child runs 8 \u{b7} \u{2026}"
    );
    assert_eq!(
        limits_row(Some(read), 30),
        "limits \u{b7} fan-out 4 \u{b7} \u{2026}"
    );
    assert_eq!(limits_row(None, 60), LIMITS_NOT_READ);
    assert_eq!(limits_row(None, 10), "\u{2026}");
    for width in 0..=110 {
        let row = limits_row(Some(read), width);
        assert!(
            cell_width(&row) <= usize::from(width.max(1)),
            "{width}: {row}"
        );
        let kept = row.trim_end_matches(" \u{b7} \u{2026}");
        assert!(
            row == whole || row == "\u{2026}" || whole.starts_with(&format!("{kept} \u{b7} ")),
            "{width}: {row}"
        );
    }
    // In the shell's 98 columns the header stays two rows: the third is the canvas's.
    let screen = bench.render_in(&editor, 98, 27);
    let rows: Vec<&str> = screen.lines().collect();
    assert_eq!(rows[1], limits_row(Some(read), 98));
    assert!(!screen.contains("run-time changes"), "{screen}");
}

/// M2 D6: a refused settings read is said like the other lookups', and the limits stay unread.
#[tokio::test]
async fn a_refused_settings_read_says_so() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    bench.reply(
        &mut editor,
        &StoreReply::Failed {
            request: "graph_editor_settings",
            message: "refused".to_owned(),
        },
    );
    assert_eq!(
        notice_text(&editor),
        Some("run limits unavailable: refused")
    );
    assert_eq!(drawn_line(&bench, &editor, 1), LIMITS_NOT_READ);
    assert!(bench.requests().is_empty(), "nothing asked again");
}

/// The split the step form holds after `e`, the focus on the split row and `presses` times
/// `l`; the form is cancelled after.
fn split_after(bench: &Bench, editor: &mut GraphEditor, presses: usize) -> Split {
    bench.key(editor, "e");
    // M1's 13 rows, the candidates' placeholder, the deadline and the palette.
    bench.keys(editor, &["tab"; 16]);
    bench.keys(editor, &vec!["l"; presses]);
    let Mode::NodeForm(editing) = &editor.mode else {
        panic!("the step form is open");
    };
    let split = editing
        .form
        .build(&editing.base, &editor.lookups)
        .expect("the form builds")
        .phase
        .split;
    bench.key(editor, "esc");
    split
}

/// M2 D5, D7: compete is offered only once the settings read says the switch is on; until
/// then it is off. A form already open keeps the switch it opened with.
#[tokio::test]
async fn compete_is_offered_once_the_switch_reads_on() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    assert_eq!(split_after(&bench, &mut editor, 1), Split::Divide);
    assert_eq!(
        split_after(&bench, &mut editor, 2),
        Split::None,
        "not read yet: off"
    );
    bench.reply(&mut editor, &settings(false));
    assert_eq!(split_after(&bench, &mut editor, 2), Split::None, "off");

    // A form open while the switch reads on keeps it off.
    bench.key(&mut editor, "e");
    bench.reply(&mut editor, &settings(true));
    bench.keys(&mut editor, &["tab"; 16]);
    bench.keys(&mut editor, &["l", "l"]);
    let Mode::NodeForm(editing) = &editor.mode else {
        panic!("the step form is open");
    };
    let built = editing.form.build(&editing.base, &editor.lookups);
    assert_eq!(built.map(|node| node.phase.split), Ok(Split::None));
    bench.key(&mut editor, "esc");

    assert_eq!(split_after(&bench, &mut editor, 2), Split::Compete, "on");
    assert_eq!(split_after(&bench, &mut editor, 3), Split::None);
}

#[tokio::test]
async fn each_scope_saves_its_own_graph_and_revision() {
    let bench = Bench::new().await;
    for (n, scope, revision) in [
        (1, GraphScope::Project(ids::PROJECT_VULKAN), 4),
        (2, GraphScope::Workspace(ids::WORKSPACE_GRAPHICS), 7),
        (3, GraphScope::Library, 9),
    ] {
        let (mut editor, _) = GraphEditor::open(flow(n, scope, revision), Vec::new(), &bench.scope);
        bench.key(&mut editor, "e");
        bench.typed(&mut editor, "2");
        bench.key(&mut editor, "enter");
        let (graph, expected, body, _) = bench.write();
        assert_eq!(graph, graph_id(n), "{scope:?}");
        assert_eq!(expected, revision, "{scope:?}");
        assert_eq!(names(&body), ["research2", "plan", "review"], "{scope:?}");
        assert!(editor.busy());
    }
}

#[tokio::test]
async fn a_refused_body_never_sends_a_request() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    bench.key(&mut editor, "e");
    bench.keys(&mut editor, &["backspace"; 8]);
    bench.typed(&mut editor, "judge");
    bench.key(&mut editor, "enter");
    assert_eq!(
        notice_text(&editor),
        Some(reserved_phase_name("judge").as_str())
    );
    assert_eq!(
        editor.stack(),
        views::GRAPH_EDITOR_NODE_FORM,
        "the form stays open"
    );
    bench.key(&mut editor, "esc");

    // A `fails` link that runs forward: research -> plan.
    bench.keys(&mut editor, &["c", "j", "enter"]);
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_EDGE_FORM);
    bench.keys(&mut editor, &["l", "l", "l", "l", "tab"]);
    bench.typed(&mut editor, "1");
    bench.key(&mut editor, "enter");
    assert_eq!(
        notice_text(&editor),
        Some(loop_edge_runs_forward(EdgeKind::Fails, "research", "plan", graph_id(0)).as_str())
    );
    assert!(
        !bench
            .drained()
            .iter()
            .any(|action| matches!(action, Action::Store(_))),
        "nothing sent"
    );
    assert!(!editor.busy());
}

#[tokio::test]
async fn a_second_edit_is_refused_while_one_is_in_flight() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    bench.key(&mut editor, "e");
    bench.typed(&mut editor, "2");
    bench.key(&mut editor, "enter");
    let _ = bench.write();
    // Enter again re-sends nothing.
    bench.key(&mut editor, "enter");
    assert_eq!(notice_text(&editor), Some(history::IN_FLIGHT));
    bench.key(&mut editor, "esc");
    for chord in ["a", "x", "c", "u", "U"] {
        editor.notice = None;
        bench.key(&mut editor, chord);
        assert_eq!(notice_text(&editor), Some(history::IN_FLIGHT), "{chord}");
        assert_eq!(editor.stack(), views::GRAPH_EDITOR, "{chord}");
    }
    assert!(bench.requests().is_empty());
    assert!(bench.hint(&editor).ends_with(" \u{b7} saving\u{2026}"));
}

#[tokio::test]
async fn no_form_opens_while_a_write_is_in_flight() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    // plan's links list, `plan -> review` removed: a write in flight, list stays.
    bench.keys(&mut editor, &["j", "i", "d"]);
    let (_, _, sent, _) = bench.write();
    assert!(editor.busy());
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_LINKS);
    for chord in ["e", "enter", "h", "l"] {
        editor.notice = None;
        bench.key(&mut editor, chord);
        assert_eq!(notice_text(&editor), Some(history::IN_FLIGHT), "{chord}");
        assert_eq!(editor.stack(), views::GRAPH_EDITOR_LINKS, "{chord}");
    }
    bench.key(&mut editor, "esc");
    editor.notice = None;
    bench.key(&mut editor, "e");
    assert_eq!(notice_text(&editor), Some(history::IN_FLIGHT));
    assert_eq!(editor.stack(), views::GRAPH_EDITOR);
    assert!(bench.requests().is_empty());
    bench.reply(&mut editor, &applied(stored(sent)));
    assert_eq!(
        notice_text(&editor),
        Some("saved: removing the link plan \u{2192} review")
    );
}

#[tokio::test]
async fn applied_adopts_the_body_and_the_header_names_the_undo() {
    let bench = Bench::new().await;
    let backend = Backend::memory(MemStore::demo());
    let (body, personas) = demo(&backend, &bench).await;
    let revision = body.graph.revision;
    let (mut editor, _) = GraphEditor::open(body, personas, &bench.scope);
    assert_eq!(
        step_name(&editor.body, editor.selected.expect("a step")),
        Some("research")
    );
    bench.key(&mut editor, "e");
    bench.typed(&mut editor, "2");
    bench.key(&mut editor, "enter");
    let (_, _, _, request) = bench.write();
    let reply = served(&backend, &request).await;
    bench.reply(&mut editor, &reply);
    assert!(!editor.busy());
    assert_eq!(editor.body.graph.revision, revision + 1);
    assert_eq!(names(&editor.body)[0], "research2");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR);
    assert_eq!(notice_text(&editor), Some("saved: editing research"));
    let screen = bench.render(&editor);
    assert!(screen.contains("u undoes: editing research"), "{screen}");
    assert!(
        screen.contains(&format!("revision {}", revision + 1)),
        "{screen}"
    );
}

#[tokio::test]
async fn undo_sends_the_previous_body_on_the_current_revision_and_redo_returns() {
    let bench = Bench::new().await;
    let backend = Backend::memory(MemStore::demo());
    let (body, personas) = demo(&backend, &bench).await;
    let revision = body.graph.revision;
    let (mut editor, _) = GraphEditor::open(body, personas, &bench.scope);
    bench.key(&mut editor, "e");
    bench.typed(&mut editor, "2");
    bench.key(&mut editor, "enter");
    let (_, _, _, request) = bench.write();
    bench.reply(&mut editor, &served(&backend, &request).await);

    bench.key(&mut editor, "u");
    let (_, expected, sent, request) = bench.write();
    assert_eq!(expected, revision + 1, "on the current revision");
    assert_eq!(names(&sent)[0], "research");
    bench.reply(&mut editor, &served(&backend, &request).await);
    assert_eq!(notice_text(&editor), Some("undid editing research"));
    assert_eq!(names(&editor.body)[0], "research");
    assert!(!bench.render(&editor).contains("undoes"));

    bench.key(&mut editor, "U");
    let (_, expected, sent, request) = bench.write();
    assert_eq!(expected, revision + 2);
    assert_eq!(names(&sent)[0], "research2");
    bench.reply(&mut editor, &served(&backend, &request).await);
    assert_eq!(notice_text(&editor), Some("redid editing research"));
    assert_eq!(editor.body.graph.revision, revision + 3);
    assert!(bench.render(&editor).contains("u undoes: editing research"));
}

#[tokio::test]
async fn stale_adopts_the_current_body_and_clears_undo_and_redo() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 4);
    bench.key(&mut editor, "e");
    bench.typed(&mut editor, "2");
    bench.key(&mut editor, "enter");
    let (_, _, sent, _) = bench.write();
    bench.reply(&mut editor, &applied(stored(sent)));
    assert_eq!(editor.history.undo_label(), Some("editing research"));

    bench.keys(&mut editor, &["j", "e"]);
    bench.typed(&mut editor, "2");
    bench.key(&mut editor, "enter");
    let _ = bench.write();
    let mut current = flow(0, GraphScope::Library, 9);
    current.nodes[2].phase.name = "audit".to_owned();
    bench.reply(&mut editor, &stale(current.clone()));
    assert_eq!(editor.body, current);
    assert_eq!(
        editor.notice,
        Some(Notice::Error(STALE_RELOADED.to_owned()))
    );
    assert_eq!(editor.stack(), views::GRAPH_EDITOR);
    assert!(!editor.busy());
    bench.key(&mut editor, "u");
    assert_eq!(notice_text(&editor), Some(history::NOTHING_TO_UNDO));
    bench.key(&mut editor, "U");
    assert_eq!(notice_text(&editor), Some(history::NOTHING_TO_REDO));
    assert!(bench.requests().is_empty());
}

/// The persona the R1 M1 tests reference and then remove from the registry.
fn reviewer() -> PersonaSummary {
    PersonaSummary {
        id: PersonaId::from_uuid(Uuid::from_u128(0x0141_0900)),
        name: "reviewer".to_owned(),
    }
}

/// The sentence the client's rules give for `persona` gone from the registry.
fn no_persona(persona: &PersonaSummary) -> String {
    references_no_row("step_graph_phase.persona_id", persona.id, "persona")
}

/// One `e`, `2`, `enter` rename of the selected step, answered `Applied` with the sent body
/// one revision on, `persona` given to research when `Some`.
fn renamed(bench: &Bench, editor: &mut GraphEditor, persona: Option<PersonaId>) {
    bench.key(editor, "e");
    bench.typed(editor, "2");
    bench.key(editor, "enter");
    let (_, _, sent, _) = bench.write();
    let mut answer = stored(sent);
    if persona.is_some() {
        answer.nodes[0].phase.persona_id = persona;
    }
    bench.reply(editor, &applied(answer));
}

/// MOD-141 R1 M1: an undo entry the client's rules now refuse (its persona was removed) never
/// leaves: nothing is sent, the entry is dropped with a sentence, and the next undo reaches the
/// older entry.
#[tokio::test]
async fn an_undo_the_rules_refuse_is_dropped_and_the_next_undo_reaches_the_older_entry() {
    let bench = Bench::new().await;
    let reviewer = reviewer();
    let (mut editor, _) = GraphEditor::open(
        flow(0, GraphScope::Library, 0),
        vec![reviewer.clone()],
        &bench.scope,
    );
    // Edit one: research renamed, and the store's answer has it played by the reviewer.
    renamed(&bench, &mut editor, Some(reviewer.id));
    // Edit two: plan renamed; its undo entry is the body naming the reviewer.
    bench.key(&mut editor, "j");
    renamed(&bench, &mut editor, None);
    assert_eq!(editor.history.undo_label(), Some("editing plan"));

    editor.set_personas(&[]);
    bench.key(&mut editor, "u");
    assert!(bench.requests().is_empty(), "a refused undo sends nothing");
    let dropped = format!(
        "can't undo editing plan: {}; dropped from history",
        no_persona(&reviewer)
    );
    assert_eq!(notice_text(&editor), Some(dropped.as_str()));
    assert!(!editor.busy());
    assert_eq!(editor.history.depths(), (1, 0), "dropped, not put back");

    bench.key(&mut editor, "u");
    let (_, _, sent, _) = bench.write();
    assert_eq!(names(&sent), ["research", "plan", "review"]);
    assert_eq!(
        editor.history.busy(),
        Some(&Write::Undo("editing research".to_owned()))
    );
}

/// MOD-141 R1 M1: a redo entry the client's rules now refuse is dropped the same way.
#[tokio::test]
async fn a_redo_the_rules_refuse_is_dropped() {
    let bench = Bench::new().await;
    let reviewer = reviewer();
    let (mut editor, _) = GraphEditor::open(
        flow(0, GraphScope::Library, 0),
        vec![reviewer.clone()],
        &bench.scope,
    );
    renamed(&bench, &mut editor, Some(reviewer.id));
    // Undo: the redo entry is the body naming the reviewer.
    bench.key(&mut editor, "u");
    let (_, _, sent, _) = bench.write();
    bench.reply(&mut editor, &applied(stored(sent)));
    assert_eq!(editor.history.depths(), (0, 1));

    editor.set_personas(&[]);
    bench.key(&mut editor, "U");
    assert!(bench.requests().is_empty(), "a refused redo sends nothing");
    let dropped = format!(
        "can't redo editing research: {}; dropped from history",
        no_persona(&reviewer)
    );
    assert_eq!(notice_text(&editor), Some(dropped.as_str()));
    assert!(!editor.busy());
    assert_eq!(editor.history.depths(), (0, 0));
    bench.key(&mut editor, "U");
    assert_eq!(notice_text(&editor), Some(history::NOTHING_TO_REDO));
}

/// MOD-141 R1 M1: the store refusing an undo keeps the entry (the refusal may pass) and asks
/// for the lookups again, so the next undo is judged against the registry as it is now. An
/// edit's refusal asks for nothing.
#[tokio::test]
async fn a_refused_undo_asks_for_the_lookups_again() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    renamed(&bench, &mut editor, None);
    bench.key(&mut editor, "u");
    let _ = bench.write();
    bench.reply(
        &mut editor,
        &StoreReply::Failed {
            request: "replace_graph",
            message: "refused".to_owned(),
        },
    );
    let asked = vec![
        StoreRequest::Catalogue(bench.scope.clone()),
        StoreRequest::Agents,
    ];
    assert_eq!(format!("{:?}", bench.requests()), format!("{asked:?}"));
    assert_eq!(editor.history.undo_label(), Some("editing research"));
    assert_eq!(notice_text(&editor), Some("refused"));

    // A redo refused asks the same.
    bench.key(&mut editor, "u");
    let (_, _, sent, _) = bench.write();
    bench.reply(&mut editor, &applied(stored(sent)));
    bench.key(&mut editor, "U");
    let _ = bench.write();
    bench.reply(
        &mut editor,
        &StoreReply::Failed {
            request: "replace_graph",
            message: "refused".to_owned(),
        },
    );
    assert_eq!(format!("{:?}", bench.requests()), format!("{asked:?}"));
    assert_eq!(editor.history.depths(), (0, 1));
}

/// MOD-141 R1 L2: a key that takes the editor off the canvas mid-gesture ends the gesture,
/// since no drag or release reaches the canvas outside it and the host's mouse stays on.
#[tokio::test]
async fn a_key_that_leaves_the_canvas_ends_the_gesture() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    let _ = bench.render(&editor);
    let area = editor.canvas_area.get().expect("the canvas was drawn");
    // The canvas's bottom-right corner is empty: a press there pans.
    let (column, row) = (area.right() - 2, area.bottom() - 2);
    let mouse = |kind, column, row| MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    {
        let mut ctx = bench.ctx();
        let left = MouseButton::Left;
        editor.on_mouse(mouse(MouseEventKind::Down(left), column, row), &mut ctx);
        editor.on_mouse(
            mouse(MouseEventKind::Drag(left), column - 5, row - 3),
            &mut ctx,
        );
    }
    let gesture = |editor: &GraphEditor| format!("{:?}", editor.canvas.borrow());
    let live = gesture(&editor);
    assert!(!live.contains("drag_state: None"), "a pan is live: {live}");
    assert!(!live.contains("pan: None"), "a pan is live: {live}");

    bench.key(&mut editor, "a");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_NODE_FORM);
    let ended = gesture(&editor);
    assert!(ended.contains("drag_state: None"), "{ended}");
    assert!(ended.contains("edge_preview: None"), "{ended}");
    assert!(ended.contains("pan: None"), "{ended}");
}

#[tokio::test]
async fn failed_keeps_the_body_and_the_form_with_the_refusal() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    bench.key(&mut editor, "e");
    bench.typed(&mut editor, "2");
    bench.key(&mut editor, "enter");
    let _ = bench.write();
    let refusal = "step_graph_phase.name `research2` is taken";
    bench.reply(
        &mut editor,
        &StoreReply::Failed {
            request: "replace_graph",
            message: refusal.to_owned(),
        },
    );
    assert!(!editor.busy());
    assert_eq!(editor.body, flow(0, GraphScope::Library, 0));
    assert_eq!(editor.notice, Some(Notice::Error(refusal.to_owned())));
    assert_eq!(
        editor.stack(),
        views::GRAPH_EDITOR_NODE_FORM,
        "the form is kept"
    );
    // Enter retries the same text.
    bench.key(&mut editor, "enter");
    let (_, _, sent, _) = bench.write();
    assert_eq!(names(&sent)[0], "research2");
}

#[tokio::test]
async fn close_is_refused_while_busy_and_answers_close_otherwise() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    bench.keys(&mut editor, &["j", "x", "y"]);
    let _ = bench.write();
    assert_eq!(editor.stack(), views::GRAPH_EDITOR);
    assert_eq!(
        bench.key(&mut editor, "esc"),
        EditorKey::Handled(Handled::Consumed)
    );
    assert_eq!(notice_text(&editor), Some(history::IN_FLIGHT));
    bench.reply(
        &mut editor,
        &StoreReply::Failed {
            request: "replace_graph",
            message: "refused".to_owned(),
        },
    );
    assert_eq!(bench.key(&mut editor, "esc"), EditorKey::Close);
    // `ctrl-c` is the shell's; `q` is nothing here.
    assert_eq!(
        bench.key(&mut editor, "ctrl-c"),
        EditorKey::Handled(Handled::Pass)
    );
    assert_eq!(
        bench.key(&mut editor, "q"),
        EditorKey::Handled(Handled::Consumed)
    );
}

#[tokio::test]
async fn connect_picks_a_target_then_the_edge_form_then_one_write() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 3);
    bench.keys(&mut editor, &["j", "j", "c"]);
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_CONNECT);
    bench.key(&mut editor, "enter");
    assert_eq!(notice_text(&editor), Some(model::SELF_LINK));
    bench.keys(&mut editor, &["k", "k", "enter"]);
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_EDGE_FORM);
    // next -> if -> asks you -> changes requested; then its loop limit.
    bench.keys(&mut editor, &["l", "l", "l", "tab"]);
    bench.typed(&mut editor, "2");
    bench.key(&mut editor, "enter");
    let (_, expected, sent, _) = bench.write();
    assert_eq!(expected, 3);
    let added = sent.edges.last().expect("a link");
    assert_eq!((added.from, added.to), (phase(3), phase(1)));
    assert_eq!(added.kind, EdgeKind::ChangesRequested);
    assert_eq!(added.loop_limit, Some(2));
    assert_eq!(sent.edges.len(), 3);
    assert_eq!(
        editor.history.busy(),
        Some(&Write::Edit("linking review \u{2192} research".to_owned()))
    );

    // A connect given up says so.
    bench.reply(&mut editor, &applied(stored(sent)));
    bench.keys(&mut editor, &["c", "esc"]);
    assert_eq!(notice_text(&editor), Some(NOT_CONNECTED));
    assert_eq!(editor.stack(), views::GRAPH_EDITOR);
    assert!(bench.requests().is_empty());
}

#[tokio::test]
async fn delete_asks_then_rewires_in_one_write() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    bench.keys(&mut editor, &["j", "x"]);
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_CONFIRM);
    assert!(bench.requests().is_empty(), "nothing before the answer");
    let question = "delete step plan? its links go with it, and what led into it now leads to \
                        what came after; undo brings the step back but not its skill bindings. y \
                        delete \u{b7} n/Esc keep";
    let ctx = bench.ctx();
    let shown: Vec<String> = editor
        .bottom_lines(1000, &ctx)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(shown, [question]);
    bench.key(&mut editor, "n");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR);
    assert!(bench.requests().is_empty());

    bench.keys(&mut editor, &["x", "y"]);
    let (_, _, sent, _) = bench.write();
    assert_eq!(names(&sent), ["research", "review"]);
    assert_eq!(sent.edges.len(), 1);
    let rewired = &sent.edges[0];
    assert_eq!(
        (rewired.from, rewired.to, rewired.kind),
        (phase(1), phase(3), EdgeKind::Next)
    );
    assert_eq!(
        editor.history.busy(),
        Some(&Write::Edit("deleting plan".to_owned()))
    );
    assert_eq!(editor.stack(), views::GRAPH_EDITOR);
    bench.reply(&mut editor, &applied(stored(sent)));
    assert_eq!(
        editor.selected,
        Some(phase(1)),
        "the deleted step's selection moves"
    );
}

#[tokio::test]
async fn cycling_a_relation_in_the_links_list_opens_the_edge_form_unsaved() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    bench.keys(&mut editor, &["j", "i"]);
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_LINKS);
    // plan's links: -> review, then <- research.
    bench.keys(&mut editor, &["j", "l"]);
    let Mode::EdgeForm(form) = &editor.mode else {
        panic!("the link form opens");
    };
    assert_eq!(
        form.target(),
        EdgeTarget::Edit(edge(graph_id(0), 1, phase(1), phase(2)).id)
    );
    assert_eq!(form.kind(), EdgeKind::If);
    assert!(
        bench.requests().is_empty(),
        "nothing sent until it is saved"
    );

    // A link removed from the list: one write, the list stays.
    bench.keys(&mut editor, &["esc", "i", "d"]);
    let (_, _, sent, _) = bench.write();
    assert_eq!(sent.edges.len(), 1);
    assert_eq!(
        editor.history.busy(),
        Some(&Write::Edit(
            "removing the link plan \u{2192} review".to_owned()
        ))
    );
    bench.reply(&mut editor, &applied(stored(sent)));
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_LINKS);
    assert_eq!(
        notice_text(&editor),
        Some("saved: removing the link plan \u{2192} review")
    );
}

#[tokio::test]
async fn a_rebound_key_acts_and_the_hint_follows() {
    let keys = load_str("[graph_editor]\nadd = [\"A\"]\ncandidate_add = [\"alt-p\"]\n")
        .expect("the file loads");
    let bench = Bench::new().await.with_keys(keys);
    let mut editor = library(&bench, 0);
    let hint = bench.hint(&editor);
    assert!(hint.contains("A add"), "{hint}");
    assert!(!hint.contains("a add"), "{hint}");
    bench.key(&mut editor, "a");
    assert_eq!(
        editor.stack(),
        views::GRAPH_EDITOR,
        "`a` is no key here now"
    );
    bench.key(&mut editor, "A");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_NODE_FORM);
    // The placeholder names the bound key, never a literal one (R-TUI-10).
    let screen = bench.render(&editor);
    assert!(screen.contains("none (Alt+p adds one)"), "{screen}");
    assert!(bench.hint(&editor).contains("Alt+p add agent"));
}

#[tokio::test]
async fn every_mode_names_its_stack() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    let body = editor.body.clone();
    let node = body.nodes[0].clone();
    for (mode, stack) in [
        (Mode::Canvas, views::GRAPH_EDITOR),
        (
            Mode::Connecting { from: phase(1) },
            views::GRAPH_EDITOR_CONNECT,
        ),
        (
            Mode::NodeForm(Box::new(NodeEditing {
                form: NodeForm::new(&node, NodeTarget::Edit(phase(1)), false),
                base: node.clone(),
            })),
            views::GRAPH_EDITOR_NODE_FORM,
        ),
        (
            Mode::EdgeForm(Box::new(EdgeForm::new(phase(1), phase(3)))),
            views::GRAPH_EDITOR_EDGE_FORM,
        ),
        (
            Mode::PartForm(Box::new(PartEditing {
                form: PartForm::new(None, PartTarget::New, Vec::new()),
                node: Box::new(NodeEditing {
                    form: NodeForm::new(&node, NodeTarget::Edit(phase(1)), false),
                    base: node.clone(),
                }),
            })),
            views::GRAPH_EDITOR_PART_FORM,
        ),
        (Mode::Links(Links::new(phase(1))), views::GRAPH_EDITOR_LINKS),
        (
            Mode::ConfirmDelete { node: phase(1) },
            views::GRAPH_EDITOR_CONFIRM,
        ),
    ] {
        let name = mode.name();
        editor.mode = mode;
        assert_eq!(editor.stack(), stack, "{name}");
        assert!(!bench.hint(&editor).is_empty(), "{name}");
    }
}

#[tokio::test]
async fn debug_never_prints_typed_text() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    bench.key(&mut editor, "e");
    bench.typed(&mut editor, "hunter");
    assert!(editor.takes_paste());
    assert_eq!(editor.on_paste("swordfish"), Handled::Consumed);
    let printed = format!("{editor:?}");
    assert!(!printed.contains("hunter"), "{printed}");
    assert!(!printed.contains("swordfish"), "{printed}");
    assert!(!printed.contains("research"), "{printed}");
    assert!(printed.contains("step form"), "{printed}");

    // M2 D9: the part form's typed text stays out too.
    let (mut editor, _) = GraphEditor::open(divided(&[]), Vec::new(), &bench.scope);
    bench.key(&mut editor, "e");
    bench.keys(&mut editor, &["tab"; FIRST_PART_ROW]);
    bench.key(&mut editor, "alt-n");
    bench.typed(&mut editor, "hunter");
    assert!(editor.takes_paste());
    assert_eq!(editor.on_paste("swordfish"), Handled::Consumed);
    let printed = format!("{editor:?}");
    assert!(!printed.contains("hunter"), "{printed}");
    assert!(!printed.contains("swordfish"), "{printed}");
    assert!(!printed.contains("research"), "{printed}");
    assert!(printed.contains("part form"), "{printed}");
}

/// The step form's row of a divide step's first part (or its placeholder) on [`divided`]:
/// M1's 13 rows, the candidates' placeholder, the deadline, the palette, the split and the
/// six divide rows.
const FIRST_PART_ROW: usize = 23;

/// [`flow`] with research a divide step holding a part per key, titled in capitals.
fn divided(keys: &[&str]) -> GraphBody {
    let mut body = flow(0, GraphScope::Library, 0);
    let research = &mut body.nodes[0];
    research.phase.split = Split::Divide;
    research.parts = keys
        .iter()
        .enumerate()
        .map(|(at, key)| PhasePart {
            phase_id: phase(1),
            position: i32::try_from(at).expect("a few parts"),
            key: (*key).to_owned(),
            title: key.to_uppercase(),
            brief: String::new(),
            owned_paths: Vec::new(),
            acceptance: None,
            agent_id: None,
            model: None,
            persona_id: None,
        })
        .collect();
    body
}

/// The parts of the open step form, as it would save them: `(key, title)`.
fn form_parts(editor: &GraphEditor) -> Vec<(String, String)> {
    let Mode::NodeForm(editing) = &editor.mode else {
        panic!("the step form is open");
    };
    editing
        .form
        .build(&editing.base, &editor.lookups)
        .expect("the form builds")
        .parts
        .into_iter()
        .map(|part| (part.key, part.title))
        .collect()
}

/// The notes under the open step form, each note's wrapped lines joined back.
fn shown_notes(bench: &Bench, editor: &GraphEditor) -> Vec<String> {
    let ctx = bench.ctx();
    let mut shown: Vec<String> = Vec::new();
    for line in editor.panel_lines(PANEL_WIDTH, u16::MAX, &ctx) {
        let line = line.to_string();
        if let Some(first) = line.strip_prefix("! ") {
            shown.push(first.to_owned());
        } else if let (Some(rest), Some(note)) = (line.strip_prefix("  "), shown.last_mut()) {
            note.push(' ');
            note.push_str(rest);
        }
    }
    shown
}

/// M2 D14: on the parts list the add act opens a blank part form; `Enter` keeps the part in
/// the step form (writing nothing), a taken key is refused with the part form kept, and the
/// step form's save writes the part.
#[tokio::test]
async fn alt_n_on_the_parts_list_opens_a_new_part_form_and_enter_keeps_it() {
    let bench = Bench::new().await;
    let (mut editor, _) = GraphEditor::open(divided(&[]), Vec::new(), &bench.scope);
    bench.key(&mut editor, "e");
    bench.keys(&mut editor, &["tab"; FIRST_PART_ROW]);
    bench.key(&mut editor, "alt-n");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_PART_FORM);
    let screen = bench.render(&editor);
    assert!(screen.contains("new part of research"), "{screen}");
    bench.typed(&mut editor, "ui");
    bench.key(&mut editor, "tab");
    bench.typed(&mut editor, "Front");
    bench.key(&mut editor, "enter");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_NODE_FORM);
    assert_eq!(form_parts(&editor), [("ui".to_owned(), "Front".to_owned())]);
    assert!(bench.requests().is_empty(), "keeping a part writes nothing");

    // The focus is on the kept part: the add act opens another, which may not take its key.
    bench.key(&mut editor, "alt-n");
    bench.typed(&mut editor, "ui");
    bench.key(&mut editor, "enter");
    let taken = part_form::part_key_taken("ui");
    assert_eq!(notice_text(&editor), Some(taken.as_str()));
    assert_eq!(
        editor.stack(),
        views::GRAPH_EDITOR_PART_FORM,
        "the part form stays"
    );
    bench.key(&mut editor, "esc");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_NODE_FORM);
    assert_eq!(notice_text(&editor), None);

    bench.key(&mut editor, "enter");
    let (_, _, sent, _) = bench.write();
    let parts = &sent.nodes[0].parts;
    assert_eq!(parts.len(), 1);
    assert_eq!(
        (
            parts[0].key.as_str(),
            parts[0].title.as_str(),
            parts[0].position
        ),
        ("ui", "Front", 0)
    );
}

/// M1's rule for forms holds for the part form: while the step form's save is in flight its
/// reply would close a part form and drop what was typed, so neither list act opens one.
#[tokio::test]
async fn no_part_form_opens_while_a_write_is_in_flight() {
    let bench = Bench::new().await;
    let (mut editor, _) = GraphEditor::open(divided(&["ui"]), Vec::new(), &bench.scope);
    bench.keys(&mut editor, &["e", "enter"]);
    let (_, _, sent, _) = bench.write();
    assert!(editor.busy());
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_NODE_FORM);
    bench.keys(&mut editor, &["tab"; FIRST_PART_ROW]);
    for chord in ["alt-e", "alt-n"] {
        editor.notice = None;
        bench.key(&mut editor, chord);
        assert_eq!(notice_text(&editor), Some(history::IN_FLIGHT), "{chord}");
        assert_eq!(editor.stack(), views::GRAPH_EDITOR_NODE_FORM, "{chord}");
    }
    assert!(bench.requests().is_empty());
    bench.reply(&mut editor, &applied(stored(sent)));
    assert!(!editor.busy());
}

/// M2 D14: the open act edits the focused part (off a part row it says there is none); `Esc`
/// leaves the part as it was, `Enter` keeps the edit, and the order acts move the part.
#[tokio::test]
async fn alt_e_edits_the_focused_part_and_esc_leaves_it_unchanged() {
    let bench = Bench::new().await;
    let (mut editor, _) = GraphEditor::open(divided(&["ui", "store"]), Vec::new(), &bench.scope);
    bench.key(&mut editor, "e");
    bench.key(&mut editor, "alt-e");
    assert_eq!(notice_text(&editor), Some(node_form::NO_PART));
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_NODE_FORM);

    bench.keys(&mut editor, &["tab"; FIRST_PART_ROW + 1]);
    bench.key(&mut editor, "alt-e");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_PART_FORM);
    assert_eq!(notice_text(&editor), None);
    let screen = bench.render(&editor);
    assert!(screen.contains("part store of research"), "{screen}");
    bench.typed(&mut editor, "x");
    bench.key(&mut editor, "esc");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_NODE_FORM);
    let unchanged = [
        ("ui".to_owned(), "UI".to_owned()),
        ("store".to_owned(), "STORE".to_owned()),
    ];
    assert_eq!(form_parts(&editor), unchanged);

    bench.key(&mut editor, "alt-e");
    bench.key(&mut editor, "tab");
    bench.typed(&mut editor, "d");
    bench.key(&mut editor, "enter");
    bench.key(&mut editor, "alt-up");
    assert_eq!(
        form_parts(&editor),
        [
            ("store".to_owned(), "STOREd".to_owned()),
            ("ui".to_owned(), "UI".to_owned()),
        ]
    );
    bench.key(&mut editor, "alt-d");
    assert_eq!(form_parts(&editor), [("ui".to_owned(), "UI".to_owned())]);
    assert!(
        bench.requests().is_empty(),
        "nothing is written until saved"
    );
}

/// M2 D14: the hint row names the focused list's noun, from the editor's own words.
#[tokio::test]
async fn the_hint_names_the_focused_lists_noun() {
    let bench = Bench::new().await;
    let (mut editor, _) = GraphEditor::open(divided(&["ui"]), Vec::new(), &bench.scope);
    bench.key(&mut editor, "e");
    let hint = bench.hint(&editor);
    assert!(hint.contains("Alt+n add agent"), "{hint}");
    assert!(hint.contains("Alt+d remove agent"), "{hint}");
    assert!(!hint.contains("part"), "{hint}");

    bench.keys(&mut editor, &["tab"; FIRST_PART_ROW]);
    let hint = bench.hint(&editor);
    for words in ["Alt+n add part", "Alt+e edit part", "Alt+d remove part"] {
        assert!(hint.contains(words), "{words}: {hint}");
    }
    assert!(!hint.contains("agent"), "{hint}");

    bench.key(&mut editor, "alt-e");
    let hint = bench.hint(&editor);
    assert!(hint.contains("done"), "{hint}");
    assert!(!hint.contains("part"), "{hint}");
}

/// M2 D11, D12 (B5): a step a run would refuse today is marked `!` on the canvas, and its
/// form lists resolve's sentences under its rows, live as the form changes. A warning never
/// refuses the save.
#[tokio::test]
async fn a_noted_step_is_marked_and_its_form_lists_the_notes() {
    let bench = Bench::new().await;
    let body = divided(&[]);
    let expected = notes::notes(&body.nodes[0], None, &[]);
    assert!(!expected.is_empty(), "a part-less divide step cannot run");
    let (mut editor, _) = GraphEditor::open(body, Vec::new(), &bench.scope);
    let screen = bench.render(&editor);
    assert!(screen.contains("! research"), "{screen}");
    assert!(!screen.contains("! plan"), "{screen}");

    bench.key(&mut editor, "e");
    assert_eq!(shown_notes(&bench, &editor), expected);
    // Divide to none: nothing to say; back to divide: the notes again.
    bench.keys(&mut editor, &["tab"; 16]);
    bench.key(&mut editor, "h");
    assert_eq!(shown_notes(&bench, &editor), Vec::<String>::new());
    bench.key(&mut editor, "l");
    assert_eq!(shown_notes(&bench, &editor), expected);

    bench.key(&mut editor, "enter");
    let (_, _, sent, _) = bench.write();
    assert_eq!(sent.nodes[0].phase.split, Split::Divide);
    assert!(sent.nodes[0].parts.is_empty());
}

/// M2 D11, D14: a divide step's form is taller than the panel in the shell's 98x27 (and in
/// less), so the panel scrolls the focused row into view and keeps the notes under it.
#[tokio::test]
async fn a_tall_step_form_scrolls_to_its_focus_and_keeps_its_notes() {
    let bench = Bench::new().await;
    let note = "! phase `research` cannot run yet";
    for (width, height) in [(98, 27), (98, 18)] {
        let (mut editor, _) = GraphEditor::open(divided(&[]), Vec::new(), &bench.scope);
        bench.reply(&mut editor, &settings(false));
        bench.key(&mut editor, "e");
        let screen = bench.render_in(&editor, width, height);
        for shown in ["step research", "\u{258c}name", note, "MOD-140"] {
            assert!(
                screen.contains(shown),
                "{width}x{height} {shown}:\n{screen}"
            );
        }

        bench.keys(&mut editor, &["tab"; FIRST_PART_ROW]);
        let screen = bench.render_in(&editor, width, height);
        for shown in ["step research", "\u{258c}parts", note, "MOD-140"] {
            assert!(
                screen.contains(shown),
                "{width}x{height} {shown}:\n{screen}"
            );
        }
        assert!(!screen.contains("\u{258c}name"), "{screen}");
    }
}

/// M2 D11: notes taller than half the panel keep the rows' half, and `…` says some were cut.
#[test]
fn notes_past_half_the_panel_end_in_an_ellipsis() {
    let theme = Theme::default();
    let row = |n: usize| Line::raw(format!("row {n}"));
    let form = FormLines {
        lines: (0..10).map(row).collect(),
        focus: Some(9..10),
    };
    let notes: Vec<Line<'static>> = (0..6)
        .map(|n| notice(&format!("! note {n}"), Tone::Error, &theme))
        .collect();
    let shown: Vec<String> = fitted(form, notes, 8, &theme)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        shown,
        [
            "row 6",
            "row 7",
            "row 8",
            "row 9",
            "! note 0",
            "! note 1",
            "! note 2",
            "  \u{2026}"
        ]
    );
}

/// M2 D5 (Open risk 4): Kinds' `e` on a phase row opens the step form before the editor's
/// reads leave, so before the switch is read. The first read reaches that form: on, the
/// split offers compete and a compete step is no longer locked. A later read does not.
#[tokio::test]
async fn a_form_opened_before_the_first_settings_read_takes_its_switch() {
    let bench = Bench::new().await;
    // As `KindsSection::open_editor` opens it.
    let opened = |body: GraphBody| {
        let (mut editor, _) = GraphEditor::open(body, Vec::new(), &bench.scope);
        editor.select(phase(1));
        editor.open_node_form();
        editor
    };
    let built = |editor: &GraphEditor| {
        let Mode::NodeForm(editing) = &editor.mode else {
            panic!("the step form is open");
        };
        editing
            .form
            .build(&editing.base, &editor.lookups)
            .expect("the form builds")
    };

    let mut editor = opened(flow(0, GraphScope::Library, 0));
    bench.reply(&mut editor, &settings(true));
    bench.keys(&mut editor, &["tab"; 16]);
    bench.keys(&mut editor, &["l", "l"]);
    assert_eq!(built(&editor).phase.split, Split::Compete);

    let mut body = flow(0, GraphScope::Library, 0);
    body.nodes[0].phase.split = Split::Compete;
    body.nodes[0].phase.fan_out = 2;
    let locked = "read-only while";
    let mut editor = opened(body.clone());
    assert!(bench.render(&editor).contains(locked));
    bench.reply(&mut editor, &settings(true));
    let screen = bench.render(&editor);
    assert!(!screen.contains(locked), "{screen}");
    // The fan-out row (after the split) takes a key now.
    bench.keys(&mut editor, &["tab"; 17]);
    bench.keys(&mut editor, &["backspace"]);
    bench.typed(&mut editor, "3");
    assert_eq!(built(&editor).phase.fan_out, 3);

    // Read off first, then on: the form keeps the switch it had read.
    let mut editor = opened(body);
    bench.reply(&mut editor, &settings(false));
    bench.reply(&mut editor, &settings(true));
    assert!(bench.render(&editor).contains(locked));
}

/// M2 D14: a focused part row names the open act's key under it, from the editor's keys.
#[tokio::test]
async fn a_focused_part_names_the_key_that_edits_it() {
    let bench = Bench::new().await;
    let (mut editor, _) = GraphEditor::open(divided(&["ui"]), Vec::new(), &bench.scope);
    bench.key(&mut editor, "e");
    bench.keys(&mut editor, &["tab"; FIRST_PART_ROW]);
    let screen = bench.render(&editor);
    assert!(screen.contains("\u{258c}part 1"), "{screen}");
    assert!(screen.contains("Alt+e edits it"), "{screen}");

    let keys = load_str("[graph_editor]\nopen_part = [\"alt-o\"]\n").expect("the file loads");
    let rebound = Bench::new().await.with_keys(keys);
    let screen = rebound.render(&editor);
    assert!(screen.contains("Alt+o edits it"), "{screen}");
    assert!(!screen.contains("Alt+e"), "{screen}");
    assert!(rebound.hint(&editor).contains("Alt+o edit part"));
    rebound.key(&mut editor, "alt-o");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_PART_FORM);
}

#[tokio::test]
async fn editor_canvas() {
    let bench = Bench::new().await;
    let editor = library(&bench, 2);
    insta::assert_snapshot!(bench.render(&editor));
}

#[tokio::test]
async fn editor_node_form() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 2);
    bench.keys(&mut editor, &["j", "e"]);
    insta::assert_snapshot!(bench.render(&editor));
}

#[tokio::test]
async fn editor_links() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 2);
    bench.keys(&mut editor, &["j", "i"]);
    insta::assert_snapshot!(bench.render(&editor));
}

#[tokio::test]
async fn editor_confirm() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 2);
    bench.keys(&mut editor, &["j", "x"]);
    insta::assert_snapshot!(bench.render(&editor));
}

#[tokio::test]
async fn editor_connecting() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 2);
    bench.keys(&mut editor, &["c", "j", "j"]);
    insta::assert_snapshot!(bench.render(&editor));
}

/// M2 D9: the open act on a divide step's second part.
#[tokio::test]
async fn editor_part_form() {
    let bench = Bench::new().await;
    let (mut editor, _) = GraphEditor::open(divided(&["ui", "store"]), Vec::new(), &bench.scope);
    bench.key(&mut editor, "e");
    bench.keys(&mut editor, &["tab"; FIRST_PART_ROW + 1]);
    bench.key(&mut editor, "alt-e");
    insta::assert_snapshot!(bench.render(&editor));
}

/// MOD-143 T5 (F3): a subgraph node is edited through the store for now: `e` on it shows a
/// status line and opens no form, and a save of another step writes it back unchanged.
#[tokio::test]
async fn the_form_does_not_open_on_a_subgraph_node() {
    let bench = Bench::new().await;
    let mut body = flow(0, GraphScope::Library, 0);
    let plan = &mut body.nodes[1].phase;
    plan.subgraph_graph_id = Some(graph_id(9));
    plan.subgraph_source = Some(SubgraphSource::Children);
    let subgraph = body.nodes[1].clone();
    let (mut editor, _) = GraphEditor::open(body, Vec::new(), &bench.scope);

    editor.select(phase(2));
    bench.key(&mut editor, "e");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR, "no form opens");
    assert_eq!(notice_text(&editor), Some(SUBGRAPH_FORM));
    assert!(bench.requests().is_empty(), "nothing is written");
    editor.open_node_form();
    assert_eq!(editor.stack(), views::GRAPH_EDITOR);

    // Another step's save round-trips the subgraph node.
    editor.select(phase(1));
    bench.key(&mut editor, "e");
    assert_eq!(editor.stack(), views::GRAPH_EDITOR_NODE_FORM);
    bench.key(&mut editor, "enter");
    let (_, _, sent, _) = bench.write();
    assert_eq!(sent.nodes[1], subgraph);
}

/// MOD-143 T5: the scope's catalogue after a save names the graphs a subgraph node may run:
/// each project's own (whose body says whether it holds a subgraph node), then the shared
/// and kept rows, each once.
#[tokio::test]
async fn a_saved_catalogue_names_the_known_graphs() {
    let bench = Bench::new().await;
    let mut editor = library(&bench, 0);
    assert!(editor.graphs.is_empty(), "none before a catalogue");
    bench.key(&mut editor, "e");
    bench.key(&mut editor, "enter");
    let (_, _, sent, _) = bench.write();
    let backend = Backend::memory(MemStore::demo());
    let StoreReply::Catalogue(catalogue) =
        served(&backend, &StoreRequest::Catalogue(bench.scope.clone())).await
    else {
        panic!("the demo catalogue reads");
    };
    let reply = StoreReply::GraphReplaced {
        outcome: CasOutcome::Applied(Box::new(stored(sent))),
        catalogue: Some(catalogue.clone()),
    };
    bench.reply(&mut editor, &reply);
    let own = catalogue
        .projects
        .iter()
        .flat_map(|project| &project.graphs)
        .next()
        .expect("the demo has a project graph");
    let known = editor
        .graphs
        .iter()
        .find(|graph| graph.id == own.graph.id)
        .expect("a project's own graph is known");
    assert_eq!(known.name, own.graph.name);
    assert_eq!(known.holds_subgraph, Some(false));
    let mut ids: Vec<StepGraphId> = editor.graphs.iter().map(|graph| graph.id).collect();
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), count, "each graph once");
}

/// M2 D11, D12: a part-less divide step's form with its notes, its canvas node marked.
#[tokio::test]
async fn editor_notes() {
    let bench = Bench::new().await;
    let (mut editor, _) = GraphEditor::open(divided(&[]), Vec::new(), &bench.scope);
    bench.key(&mut editor, "e");
    insta::assert_snapshot!(bench.render(&editor));
}

/// The mask is the store's: `next` forward, `changes_requested` never (the seeded bug
/// graph: reproduce -> fix -> review, review -changes_requested-> fix).
#[tokio::test]
async fn forward_edges_is_the_stores_mask() {
    let body = MemStore::demo()
        .graph_body(ids::GRAPH_VULKAN_FIX)
        .await
        .expect("a memory read")
        .expect("the bug graph");
    let mask = forward_edges(&body);
    for (edge, forward) in body.edges.iter().zip(&mask) {
        assert_eq!(*forward, edge.kind == EdgeKind::Next, "{:?}", edge.kind);
    }
}
