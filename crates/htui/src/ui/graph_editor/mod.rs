//! MOD-141: the one step-graph editor (PRD `mod-141-step-graph-editor`, M1 plan D1-D14).
//!
//! It edits one [`GraphBody`] at a time, of any scope (project, workspace, library): nodes and
//! typed edges drawn with rataflow, a node form, an edge form, a links list, the store's own graph
//! rules run before every write (D5), and in-memory undo and redo where every applied edit is one
//! `StoreRequest::ReplaceGraph` compare-and-set on `step_graph.revision` (D4, D6). Nothing in here
//! names `Settings > Kinds`: the host hands it a body, the persona registry and every reply.
//!
//! - `model`: pure body edits and the client-side validator (D4, D5, D10).
//! - `history`: undo, redo and the one write in flight (D4, D6).
//! - `canvas`: the rataflow projection, layout, selection and mouse (D7, D11).
//! - `node_form`, `edge_form`, `links`: the forms and the links list (D8, D9, D10).
//! - `notes`: what a run of one step would be refused with today, in resolve's own words (M2 D11).
//! - `part_form`: one default part of a divide step (M2 D9).
//! - [`GraphEditor`] (this module): the modes, every key through the key catalogue (D12), the
//!   writes and the replies (D4), the mouse (D11) and the drawing (D2).
//! - `host`: [`GraphEditorHost`], the entry point (M3 D4): opens a graph by id or on a held body,
//!   routes the replies and stands in for the editor while the body is read or was refused.
//!
//! Only this module and `host` name `Act`, `Keys`, `Stack`, `Ctx` or `StoreRequest`.

pub(crate) mod canvas;
pub(crate) mod edge_form;
pub(crate) mod history;
mod host;
pub(crate) mod links;
pub(crate) mod model;
pub(crate) mod node_form;
pub(crate) mod notes;
pub(crate) mod part_form;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use chrono::Utc;
use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use htui_core::model::{
    AgentSummary, EdgeKind, EdgePredicate, GraphBody, GraphScope, PhaseId, PromptTemplate, Scope,
    StepGraphId,
};
use htui_core::store::{CasOutcome, WalkEdge, WalkNode, forward_mask};
use rataflow::Direction;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use self::canvas::{Canvas, CanvasEvent};
use self::edge_form::{EdgeForm, EdgeRow, EdgeTarget, cycle_kind};
use self::history::{History, Write};
use self::links::Links;
use self::node_form::{FormKeys, ListFocus, NodeForm, NodeRow, NodeTarget, PartOpen};
use self::part_form::{PartForm, PartRow};
use crate::app::{Ctx, Handled};
use crate::catalogue::{CatalogueSnapshot, EditorSettings, PersonaSummary};
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::store_worker::{StoreReply, StoreRequest};
use crate::templates::TemplatesSnapshot;
use crate::ui::cells::cell_width;
use crate::ui::kit::form::FormLines;
use crate::ui::kit::modal::modal_rest;
use crate::ui::kit::text::{Tone, notice, wrapped};
use crate::ui::{FieldOutcome, Theme};

pub use self::host::GraphEditorHost;

/// What the host hands the editor beside the body (D1): the persona registry, always known (the
/// catalogue carries it), and the agents and the templates once their reads answered.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Lookups {
    /// The persona registry by name: the node form's persona choice and the validator's persona
    /// references (D5, D8).
    pub(crate) personas: Vec<PersonaSummary>,
    /// `StoreReply::Agents`, by `agent.name`; `None` until it arrived. While `None` the validator
    /// leaves the agent references to the store, and the candidate list cannot be edited.
    pub(crate) agents: Option<Vec<AgentSummary>>,
    /// The templates the graph's scope may use, every version; `None` until
    /// `StoreReply::Templates` arrived.
    pub(crate) templates: Option<Vec<PromptTemplate>>,
}

/// MOD-143 T5 (F3): a graph a subgraph node may name, as the scope's catalogue holds it: the
/// canvas names a node's child graph by it, and the notes judge its nesting by it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KnownGraph {
    /// `step_graph.id`.
    pub(crate) id: StepGraphId,
    /// `step_graph.name`.
    pub(crate) name: String,
    /// Whether a node of it names a subgraph graph; `None` when the catalogue holds its row
    /// without its body (a workspace or library graph).
    pub(crate) holds_subgraph: Option<bool>,
}

/// MOD-143 T5: every graph `catalogue` holds, each once in its first place: per project its own
/// graphs (with their bodies), then its shared and kept rows.
fn known_graphs(catalogue: &CatalogueSnapshot) -> Vec<KnownGraph> {
    let mut known: Vec<KnownGraph> = Vec::new();
    for project in &catalogue.projects {
        let own = project.graphs.iter().map(|body| KnownGraph {
            id: body.graph.id,
            name: body.graph.name.clone(),
            holds_subgraph: Some(
                body.nodes
                    .iter()
                    .any(|node| node.phase.subgraph_graph_id.is_some()),
            ),
        });
        let rows = project
            .shared
            .iter()
            .chain(&project.kept)
            .map(|row| KnownGraph {
                id: row.id,
                name: row.name.clone(),
                holds_subgraph: None,
            });
        for graph in own.chain(rows) {
            if !known.iter().any(|seen| seen.id == graph.id) {
                known.push(graph);
            }
        }
    }
    known
}

/// One link's editable part (D9): what the edge form yields and what `model` writes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EdgeSpec {
    /// `step_graph_edge.kind`.
    pub(crate) kind: EdgeKind,
    /// `step_graph_edge.predicate`: `Some` exactly when `kind` is `if`.
    pub(crate) predicate: Option<EdgePredicate>,
    /// `step_graph_edge.loop_limit`: required on `changes_requested` and `fails`, optional on
    /// `asks_you`, `None` otherwise.
    pub(crate) loop_limit: Option<i32>,
}

/// The relations in picker order (D9).
pub(crate) const RELATIONS: [EdgeKind; 5] = [
    EdgeKind::Next,
    EdgeKind::If,
    EdgeKind::AsksYou,
    EdgeKind::ChangesRequested,
    EdgeKind::Fails,
];

/// A relation in words, never its wire name (MOD-83).
pub(crate) const fn relation_word(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Next => "next",
        EdgeKind::If => "if",
        EdgeKind::AsksYou => "asks you",
        EdgeKind::ChangesRequested => "changes requested",
        EdgeKind::Fails => "fails",
    }
}

/// Per edge of `body`, in `body.edges` order, whether it is forward: `forward_mask` over the body
/// exactly as `graph_body_walk_refusal` builds its walk, so the editor and the store cannot
/// disagree (D7). An edge naming a step the body lacks is `false`.
pub(crate) fn forward_edges(body: &GraphBody) -> Vec<bool> {
    let index: HashMap<PhaseId, usize> = body
        .nodes
        .iter()
        .enumerate()
        .map(|(at, node)| (node.phase.id, at))
        .collect();
    let nodes: Vec<WalkNode<'_>> = body
        .nodes
        .iter()
        .map(|node| WalkNode {
            name: &node.phase.name,
            palette: node.phase.palette,
        })
        .collect();
    // Out of range rather than skipped, so the mask stays aligned with `body.edges`.
    let at = |id: PhaseId| index.get(&id).copied().unwrap_or(usize::MAX);
    let edges: Vec<WalkEdge> = body
        .edges
        .iter()
        .map(|edge| WalkEdge {
            from: at(edge.from),
            to: at(edge.to),
            kind: edge.kind,
        })
        .collect();
    forward_mask(&nodes, &edges)
}

/// The name of step `id` of `body`, or `None` when the body has no such step.
pub(crate) fn step_name(body: &GraphBody, id: PhaseId) -> Option<&str> {
    body.nodes
        .iter()
        .find(|node| node.phase.id == id)
        .map(|node| node.phase.name.as_str())
}

/// D4: what a write that met another one's revision says; undo and redo are gone with it.
pub(crate) const STALE_RELOADED: &str = "changed elsewhere, reloaded; undo history cleared";
/// An edit, delete, connect or links key with no step selected.
pub(crate) const NO_STEP_SELECTED: &str = "no step is selected";
/// MOD-143 T5 (F3): the edit key on a subgraph node, whose form is a follow-up MOD.
pub(crate) const SUBGRAPH_FORM: &str =
    "a subgraph node is edited through the store for now; its form is a follow-up";
/// What a connect left with `close` says.
pub(crate) const NOT_CONNECTED: &str = "not connected";
/// What connecting from a palette step says: a palette step takes no link (D7).
pub(crate) const PALETTE_HAS_NO_LINKS: &str = "a palette step has no links";

/// The notice after an edit landed.
fn saved(label: &str) -> String {
    format!("saved: {label}")
}

/// The notice after an undo landed.
fn undid(label: &str) -> String {
    format!("undid {label}")
}

/// The notice after a redo landed.
fn redid(label: &str) -> String {
    format!("redid {label}")
}

/// An undo or redo the client's rules refused before it left (MOD-141 R1 M1): it is dropped
/// from the history.
fn cannot(write: &Write, refusal: &str) -> String {
    let (verb, label) = match write {
        Write::Undo(label) => ("undo", label),
        Write::Redo(label) => ("redo", label),
        Write::Edit(label) => ("save", label),
    };
    format!("can't {verb} {label}: {refusal}; dropped from history")
}

/// The delete question (D10, C3): the editor cannot see the step's skill bindings, so it always
/// says what undo does not bring back. Since M2 (M-3, C13) the body carries the deadline and the
/// judge, so undo brings those back. `answers` is the question's own keys.
fn delete_question(name: &str, answers: &str) -> String {
    format!(
        "delete step {name}? its links go with it, and what led into it now leads to what came \
         after; undo brings the step back but not its skill bindings. {answers}"
    )
}

/// The line under the canvas while connecting: what the pick is for.
fn connecting(from: &str) -> String {
    format!("linking from {from}: pick the step it leads to")
}

/// The notice of a lookup read the store refused (`agents`, `templates`, the run limits): the
/// editor still works without it.
fn unavailable(what: &str, message: &str) -> String {
    format!("{what} unavailable: {message}")
}

/// The header's second line before the settings read answered (M2 D6).
const LIMITS_NOT_READ: &str = "limits not read yet";

/// What ends a [`limits_row`] that had to drop part of the line.
const LIMITS_MORE: &str = " \u{b7} \u{2026}";

/// M2 D13: the run limits resolve freezes, read-only (M-1): exactly what a run would freeze.
fn limits_line(settings: Option<&EditorSettings>) -> String {
    settings.map_or_else(
        || LIMITS_NOT_READ.to_owned(),
        |settings| {
            let bounds = &settings.bounds;
            format!(
                "limits \u{b7} fan-out {} \u{b7} agents {} \u{b7} plan revisions {} \u{b7} parallel {} \
                 \u{b7} child runs {} \u{b7} run-time changes {}",
                bounds.max_fan_out,
                bounds.max_agents_per_run,
                bounds.max_plan_revisions,
                bounds.max_parallel_sessions,
                bounds.max_child_runs,
                bounds.runtime_changes.as_str(),
            )
        },
    )
}

/// [`limits_line`] in its one row, `width` cells wide: the editor clips it, it never wraps
/// (Open risk 5). What does not fit goes a whole `label value` at a time and ` · …` says so,
/// so no number is cut in half; a row too narrow for the first is `…`.
fn limits_row(settings: Option<&EditorSettings>, width: u16) -> String {
    let line = limits_line(settings);
    let width = usize::from(width);
    if cell_width(&line) <= width {
        return line;
    }
    let mut kept = String::new();
    for segment in line.split(" \u{b7} ") {
        let longer = if kept.is_empty() {
            segment.to_owned()
        } else {
            format!("{kept} \u{b7} {segment}")
        };
        if cell_width(&longer) + cell_width(LIMITS_MORE) > width {
            break;
        }
        kept = longer;
    }
    if kept.is_empty() {
        "\u{2026}".to_owned()
    } else {
        kept + LIMITS_MORE
    }
}

/// The step form's rows and its notes in `height` rows (M2 D11, D14), all of them when they fit.
/// Else the notes stay on screen under the rows, taking at most half of them (`…` ending the
/// notes when some were cut), and the rows above scroll the focused row into view.
fn fitted(
    form: FormLines,
    mut notes: Vec<Line<'static>>,
    height: u16,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let height = usize::from(height);
    if form.lines.len() + notes.len() <= height {
        let mut lines = form.lines;
        lines.extend(notes);
        return lines;
    }
    let room = height / 2;
    if notes.len() > room {
        notes.truncate(room.saturating_sub(1));
        if room > 0 {
            notes.push(notice("  \u{2026}", Tone::Error, theme));
        }
    }
    let rows = height - notes.len();
    let offset = form.offset(u16::try_from(rows).unwrap_or(u16::MAX));
    let mut lines: Vec<Line<'static>> = form.lines.into_iter().skip(offset).take(rows).collect();
    lines.extend(notes);
    lines
}

/// The canvas's keys.
const HINT_CANVAS: HintSpec = &[
    Hint::Pair(Act::GraphEditorDown, Act::GraphEditorUp, "select"),
    Hint::One(Act::GraphEditorAdd, "add"),
    Hint::One(Act::GraphEditorEdit, "edit"),
    Hint::One(Act::GraphEditorDelete, "delete"),
    Hint::One(Act::GraphEditorConnect, "connect"),
    Hint::One(Act::GraphEditorOpenLinks, "links"),
    Hint::One(Act::GraphEditorUndo, "undo"),
    Hint::One(Act::GraphEditorRedo, "redo"),
    Hint::One(Act::GraphEditorFit, "fit"),
    Hint::One(Act::GraphEditorClose, "close"),
];

/// Connecting's keys.
const HINT_CONNECT: HintSpec = &[
    Hint::Pair(Act::GraphEditorDown, Act::GraphEditorUp, "pick"),
    Hint::One(Act::GraphEditorEdit, "connect here"),
    Hint::One(Act::GraphEditorClose, "cancel"),
];

/// The step form's keys while any row but a part row has the focus.
const HINT_NODE_FORM: HintSpec = &[
    Hint::Pair(Act::FormNextField, Act::FormPrevField, "field"),
    Hint::Pair(Act::ChoicePrev, Act::ChoiceNext, "value"),
    Hint::One(Act::GraphEditorCandidateAdd, "add agent"),
    Hint::One(Act::GraphEditorCandidateRemove, "remove agent"),
    Hint::Pair(
        Act::GraphEditorCandidateUp,
        Act::GraphEditorCandidateDown,
        "order",
    ),
    Hint::One(Act::FieldSubmit, "save"),
    Hint::One(Act::FieldCancel, "cancel"),
];

/// The step form's keys while a part row has the focus (M2 D14): the list acts name parts.
const HINT_NODE_FORM_PARTS: HintSpec = &[
    Hint::Pair(Act::FormNextField, Act::FormPrevField, "field"),
    Hint::Pair(Act::ChoicePrev, Act::ChoiceNext, "value"),
    Hint::One(Act::GraphEditorCandidateAdd, "add part"),
    Hint::One(Act::GraphEditorOpenPart, "edit part"),
    Hint::One(Act::GraphEditorCandidateRemove, "remove part"),
    Hint::Pair(
        Act::GraphEditorCandidateUp,
        Act::GraphEditorCandidateDown,
        "order",
    ),
    Hint::One(Act::FieldSubmit, "save"),
    Hint::One(Act::FieldCancel, "cancel"),
];

/// The part form's keys (M2 D9): `Enter` keeps the part in the step form, nothing is written.
const HINT_PART_FORM: HintSpec = &[
    Hint::Pair(Act::FormNextField, Act::FormPrevField, "field"),
    Hint::Pair(Act::ChoicePrev, Act::ChoiceNext, "value"),
    Hint::One(Act::FieldSubmit, "done"),
    Hint::One(Act::FieldCancel, "cancel"),
];

/// The link form's keys.
const HINT_EDGE_FORM: HintSpec = &[
    Hint::Pair(Act::FormNextField, Act::FormPrevField, "field"),
    Hint::Pair(Act::ChoicePrev, Act::ChoiceNext, "relation"),
    Hint::One(Act::FieldSubmit, "save"),
    Hint::One(Act::FieldCancel, "cancel"),
];

/// The links list's keys.
const HINT_LINKS: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "select"),
    Hint::Pair(Act::ChoicePrev, Act::ChoiceNext, "relation"),
    Hint::One(Act::LinksEdit, "edit"),
    Hint::One(Act::LinksDelete, "delete"),
    Hint::One(Act::LinksClose, "back"),
];

/// The delete question's keys, on the hint row and at the end of the question.
const HINT_CONFIRM: HintSpec = &[
    Hint::One(Act::ConfirmYes, "delete"),
    Hint::All(Act::ConfirmNo, "keep"),
];

/// The panel's widest: the forms and the links list are drawn at most this wide.
const PANEL_WIDTH: u16 = 56;

/// The canvas's narrowest beside a panel.
const CANVAS_MIN: u16 = 30;

/// The most rows the notice (or the delete question) takes under the canvas.
const NOTICE_ROWS: usize = 3;

/// What one key did: handled (or passed) inside the editor, or the editor asks its host to close
/// it (`graph_editor.close` with nothing in flight).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorKey {
    /// The editor's answer, as a section's.
    Handled(Handled),
    /// The host goes back to its own view.
    Close,
}

/// The step form and the node it was opened on (the columns the form does not edit).
struct NodeEditing {
    /// The form.
    form: NodeForm,
    /// The node as it was (an edit) or the draft (an add).
    base: htui_core::model::NodeBody,
}

/// The part form over the step form it came from (M2 D9).
struct PartEditing {
    /// The part form.
    form: PartForm,
    /// The step form it returns to, unchanged until the part is kept.
    node: Box<NodeEditing>,
}

/// What the editor is doing.
enum Mode {
    /// The canvas has the keys.
    Canvas,
    /// Picking a link's target from `from`.
    Connecting {
        /// The step the link leaves.
        from: PhaseId,
    },
    /// The step form is open.
    NodeForm(Box<NodeEditing>),
    /// The part form is open over the step form (M2 D9).
    PartForm(Box<PartEditing>),
    /// The link form is open.
    EdgeForm(Box<EdgeForm>),
    /// The links list of one step.
    Links(Links),
    /// The delete question about `node`.
    ConfirmDelete {
        /// The step to delete.
        node: PhaseId,
    },
}

impl Mode {
    /// The mode's name, for `Debug`: no typed text.
    const fn name(&self) -> &'static str {
        match self {
            Self::Canvas => "canvas",
            Self::Connecting { .. } => "connecting",
            Self::NodeForm(_) => "step form",
            Self::PartForm(_) => "part form",
            Self::EdgeForm(_) => "link form",
            Self::Links(_) => "links",
            Self::ConfirmDelete { .. } => "delete question",
        }
    }
}

/// One line under the canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Notice {
    /// Something to read and move on.
    Info(String),
    /// A refusal, or a write that met another one's revision.
    Error(String),
}

/// MOD-141 D1: the step-graph editor on one graph of any scope. Holds no store handle
/// (`R-NF-3`): every write leaves through `Ctx::request`, every reply comes back through
/// `on_reply`.
pub struct GraphEditor {
    /// The body on screen: the store's, as the last reply left it.
    body: GraphBody,
    /// The selected step.
    selected: Option<PhaseId>,
    /// What the keys do.
    mode: Mode,
    /// Undo, redo and the write in flight (D4, D6).
    history: History,
    /// The personas, agents and templates (D1).
    lookups: Lookups,
    /// The run limits and the compete switch (M2 D6, C8); `None` until the settings read
    /// answered, which reads as the switch off and the limits not read.
    settings: Option<EditorSettings>,
    /// MOD-143 T5: the graphs the scope's last catalogue held ([`GraphEditor::set_graphs`]);
    /// empty until one arrived.
    graphs: Vec<KnownGraph>,
    /// The canvas; rataflow draws through `&mut`, so `render(&self)` borrows it.
    canvas: RefCell<Canvas>,
    /// The body, the selection or the lookups changed since the canvas last synced.
    resync: Cell<bool>,
    /// Where the canvas was last drawn, for the mouse.
    canvas_area: Cell<Option<Rect>>,
    /// The step to select when the write in flight lands (an add's new step).
    after_save: Option<PhaseId>,
    /// The line under the canvas.
    notice: Option<Notice>,
}

/// The graph, its revision, the mode's name, the selection and whether a write is in flight;
/// never the step names or anything typed (H-7).
impl core::fmt::Debug for GraphEditor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GraphEditor")
            .field("graph", &self.body.graph.id)
            .field("revision", &self.body.graph.revision)
            .field("mode", &self.mode.name())
            .field("selected", &self.selected)
            .field("busy", &self.busy())
            .finish_non_exhaustive()
    }
}

impl GraphEditor {
    /// Opens on `body` with the host's persona registry, and answers the reads to send now:
    /// `[StoreRequest::Agents, StoreRequest::Templates(scope), StoreRequest::GraphEditorSettings]`.
    /// Selects the first flow step (position order), else none.
    #[must_use]
    pub fn open(
        body: GraphBody,
        personas: Vec<PersonaSummary>,
        scope: &Scope,
    ) -> (Self, Vec<StoreRequest>) {
        let selected = first_step(&body);
        let editor = Self {
            body,
            selected,
            mode: Mode::Canvas,
            history: History::default(),
            lookups: Lookups {
                personas,
                agents: None,
                templates: None,
            },
            settings: None,
            graphs: Vec::new(),
            canvas: RefCell::new(Canvas::new()),
            resync: Cell::new(true),
            canvas_area: Cell::new(None),
            after_save: None,
            notice: None,
        };
        let requests = editor.wants_requests(scope);
        (editor, requests)
    }

    /// The graph on screen.
    #[must_use]
    pub const fn graph(&self) -> StepGraphId {
        self.body.graph.id
    }

    /// Selects step `node` (the host opens on a phase row); unknown ids are ignored.
    pub fn select(&mut self, node: PhaseId) {
        if step_name(&self.body, node).is_some() {
            self.selected = Some(node);
            self.resync.set(true);
        }
    }

    /// Opens the step form on the selected step (`e` on a phase row, D14); with none selected,
    /// says so. Refused while a write is in flight: its reply would close the form. MOD-143 T5
    /// (F3): a subgraph node opens no form, and says so (`SUBGRAPH_FORM`).
    pub fn open_node_form(&mut self) {
        if self.busy() {
            self.refuse(history::IN_FLIGHT);
            return;
        }
        let Some(node) = self
            .selected
            .and_then(|id| self.body.nodes.iter().find(|node| node.phase.id == id))
        else {
            self.refuse(NO_STEP_SELECTED);
            return;
        };
        if node.phase.subgraph_graph_id.is_some() {
            self.notice = Some(Notice::Info(SUBGRAPH_FORM.to_owned()));
            return;
        }
        let form = NodeForm::new(node, NodeTarget::Edit(node.phase.id), self.compete());
        self.mode = Mode::NodeForm(Box::new(NodeEditing {
            form,
            base: node.clone(),
        }));
        self.notice = None;
    }

    /// The reads the host re-sends on activation: `Agents`, `Templates(scope)` and (M2 D6) the
    /// run limits and the compete switch, `GraphEditorSettings`.
    #[must_use]
    pub fn wants_requests(&self, scope: &Scope) -> Vec<StoreRequest> {
        vec![
            StoreRequest::Agents,
            StoreRequest::Templates(scope.clone()),
            StoreRequest::GraphEditorSettings,
        ]
    }

    /// The compete switch as last read (M2 D5): off until the settings read answers. A step form
    /// keeps the switch it opened with, but one opened before the first read takes that read.
    fn compete(&self) -> bool {
        self.settings.is_some_and(|settings| settings.compete)
    }

    /// The persona registry changed (every catalogue the host adopts).
    pub fn set_personas(&mut self, personas: &[PersonaSummary]) {
        personas.clone_into(&mut self.lookups.personas);
    }

    /// MOD-143 T5: the scope's catalogue arrived (a save's re-read, or one the host adopts): the
    /// graphs a subgraph node is named and judged by.
    pub fn set_graphs(&mut self, catalogue: &CatalogueSnapshot) {
        self.graphs = known_graphs(catalogue);
        self.canvas.get_mut().set_graphs(self.graphs.clone());
        self.resync.set(true);
    }

    /// Whether a write is in flight.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.history.busy().is_some()
    }

    /// The current mode's stack: the canvas `GRAPH_EDITOR`, connecting `GRAPH_EDITOR_CONNECT`,
    /// the step form `GRAPH_EDITOR_NODE_FORM`, the part form `GRAPH_EDITOR_PART_FORM` (M2 D14),
    /// the link form `GRAPH_EDITOR_EDGE_FORM`, the links list `GRAPH_EDITOR_LINKS` and the delete
    /// question `GRAPH_EDITOR_CONFIRM`.
    #[must_use]
    pub const fn stack(&self) -> Stack<'static> {
        match self.mode {
            Mode::Canvas => views::GRAPH_EDITOR,
            Mode::Connecting { .. } => views::GRAPH_EDITOR_CONNECT,
            Mode::NodeForm(_) => views::GRAPH_EDITOR_NODE_FORM,
            Mode::PartForm(_) => views::GRAPH_EDITOR_PART_FORM,
            Mode::EdgeForm(_) => views::GRAPH_EDITOR_EDGE_FORM,
            Mode::Links(_) => views::GRAPH_EDITOR_LINKS,
            Mode::ConfirmDelete { .. } => views::GRAPH_EDITOR_CONFIRM,
        }
    }

    /// The mode's keys through its stack, plus ` · saving…` while a write is in flight. The step
    /// form's list acts name the focused list's noun (M2 D14).
    #[must_use]
    pub fn hint_text(&self, keys: &Keys) -> String {
        let spec = match &self.mode {
            Mode::Canvas => HINT_CANVAS,
            Mode::Connecting { .. } => HINT_CONNECT,
            Mode::NodeForm(editing) => match editing.form.list_focus() {
                ListFocus::Candidates => HINT_NODE_FORM,
                ListFocus::Parts => HINT_NODE_FORM_PARTS,
            },
            Mode::PartForm(_) => HINT_PART_FORM,
            Mode::EdgeForm(_) => HINT_EDGE_FORM,
            Mode::Links(_) => HINT_LINKS,
            Mode::ConfirmDelete { .. } => HINT_CONFIRM,
        };
        let hint = keys.hint(self.stack(), spec);
        if self.busy() {
            format!("{hint} \u{b7} saving\u{2026}")
        } else {
            hint
        }
    }

    /// Whether a paste lands: a form's focused text row.
    #[must_use]
    pub fn takes_paste(&self) -> bool {
        match &self.mode {
            Mode::NodeForm(editing) => editing.form.focused() == NodeRow::Text,
            Mode::PartForm(editing) => editing.form.focused() == PartRow::Text,
            Mode::EdgeForm(form) => form.focused() != EdgeRow::Relation,
            _ => false,
        }
    }

    /// A bracketed paste into the focused text row. A form's other rows drop it; outside a form it
    /// is the host's.
    pub fn on_paste(&mut self, text: &str) -> Handled {
        match &mut self.mode {
            Mode::NodeForm(editing) => editing.form.on_paste(text),
            Mode::PartForm(editing) => editing.form.on_paste(text),
            Mode::EdgeForm(form) => form.on_paste(text),
            _ => return Handled::Pass,
        }
        Handled::Consumed
    }

    /// One key (the host hands every key while the editor is open). A form's focused text row
    /// takes it first; then the mode's acts through its stack; a chord nothing takes is swallowed
    /// unless the modal global layer lets it through (`ctrl-c`, `F1`).
    pub fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> EditorKey {
        self.sync_canvas(ctx);
        if let Some(handled) = self.on_text_key(key, ctx) {
            return EditorKey::Handled(handled);
        }
        let stack = self.stack();
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(stack, chord) {
            if let Some(answer) = self.on_act(act, ctx) {
                return answer;
            }
        }
        EditorKey::Handled(modal_rest(stack, chord))
    }

    /// One mouse event on the canvas (D11), in Canvas mode only: a press or the wheel off the
    /// canvas is `Pass`; a drag or a release is the canvas's wherever it lands, so a gesture that
    /// left the canvas still ends.
    pub fn on_mouse(&mut self, mouse: MouseEvent, ctx: &mut Ctx<'_>) -> Handled {
        if !matches!(self.mode, Mode::Canvas) {
            return Handled::Pass;
        }
        let Some(area) = self.canvas_area.get() else {
            return Handled::Pass;
        };
        let inside = area.contains(Position::new(mouse.column, mouse.row));
        let gesture = matches!(mouse.kind, MouseEventKind::Drag(_) | MouseEventKind::Up(_));
        if !inside && !gesture {
            return Handled::Pass;
        }
        self.sync_canvas(ctx);
        let event = self.canvas.get_mut().on_mouse(mouse);
        match event {
            Some(CanvasEvent::Select(id)) => self.select(id),
            Some(CanvasEvent::EditNode(id)) => {
                self.select(id);
                self.open_node_form();
            }
            Some(CanvasEvent::OpenLinks(edge)) => {
                if let Some(links) = Links::on_edge(&self.body, edge) {
                    self.mode = Mode::Links(links);
                    self.notice = None;
                }
            }
            Some(CanvasEvent::Connect { from, to }) => {
                if self.busy() {
                    self.refuse(history::IN_FLIGHT);
                } else {
                    self.mode = Mode::EdgeForm(Box::new(EdgeForm::new(from, to)));
                    self.notice = None;
                }
            }
            None => {}
        }
        // The links list (and the step form) open on a press: that gesture's drag and release
        // never reach the canvas once its mode is gone.
        self.end_gesture_off_canvas();
        Handled::Consumed
    }

    /// The mouse went away mid-gesture.
    pub fn on_mouse_lost(&mut self) {
        self.canvas.get_mut().end_gesture();
    }

    /// MOD-141 R1 L2: once the editor has left the canvas, a live gesture is ended. Outside
    /// [`Mode::Canvas`] no drag or release reaches the canvas, and the host keeps the mouse on
    /// while the editor is open, so nothing else would end it.
    fn end_gesture_off_canvas(&mut self) {
        if !matches!(self.mode, Mode::Canvas) {
            self.canvas.get_mut().end_gesture();
        }
    }

    /// Every reply the host receives; the editor takes its own: its write's answer, and the
    /// agents, templates and settings it reads.
    pub fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        if let StoreReply::GraphReplaced {
            catalogue: Some(catalogue),
            ..
        } = reply
        {
            self.set_graphs(catalogue);
        }
        match reply {
            StoreReply::GraphReplaced { outcome, .. } => match outcome {
                CasOutcome::Applied(body) if body.graph.id == self.graph() && self.busy() => {
                    self.applied(body);
                }
                CasOutcome::Stale(current) if current.graph.id == self.graph() && self.busy() => {
                    self.stale(current);
                }
                // Another graph's, or nothing pending.
                CasOutcome::Applied(_) | CasOutcome::Stale(_) => {}
            },
            StoreReply::Failed { request, message } if *request == "replace_graph" => {
                let Some(write) = self.history.failed() else {
                    return;
                };
                self.after_save = None;
                self.refuse(message);
                // MOD-141 R1 M1: the entry stays (the refusal may pass), but the registry may have
                // lost what it names: the lookups are read again, so the next try is judged on
                // them and dropped before it leaves. The catalogue goes to the host, which hands
                // its personas on.
                if matches!(write, Write::Undo(_) | Write::Redo(_)) {
                    ctx.request(StoreRequest::Catalogue(ctx.scope.clone()));
                    ctx.request(StoreRequest::Agents);
                }
            }
            StoreReply::Agents(agents) => {
                self.lookups.agents = Some(agents.clone());
                self.resync.set(true);
            }
            StoreReply::Templates(snapshot) => {
                self.lookups.templates = Some(scope_templates(snapshot, self.body.graph.scope));
            }
            StoreReply::Failed { request, message } if *request == "agents" => {
                self.notice = Some(Notice::Info(unavailable("agents", message)));
            }
            StoreReply::Failed { request, message } if *request == "templates" => {
                self.notice = Some(Notice::Info(unavailable("templates", message)));
            }
            // M2 D6: the limits on the header, the switch for the next step form, and the
            // canvas's markers, which need `max_fan_out`.
            StoreReply::GraphEditorSettings(settings) => {
                // Open risk 4: a step form opened before the first read (Kinds' `e` opens it
                // before the reads leave) opened with the switch off; that read reaches it.
                if self.settings.is_none() {
                    match &mut self.mode {
                        Mode::NodeForm(editing) => editing.form.switch_read(settings.compete),
                        Mode::PartForm(editing) => {
                            editing.node.form.switch_read(settings.compete);
                        }
                        _ => {}
                    }
                }
                self.settings = Some(**settings);
                self.resync.set(true);
            }
            StoreReply::Failed { request, message } if *request == "graph_editor_settings" => {
                self.notice = Some(Notice::Info(unavailable("run limits", message)));
            }
            _ => {}
        }
    }

    /// Draws over the whole `area` (D2): the header and its limits line (M2 D13), the canvas
    /// (and the open panel beside it), then the notice or the delete question.
    pub fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let mut bottom = self.bottom_lines(area.width, ctx);
        bottom.truncate(NOTICE_ROWS);
        let heading = vec![
            Line::styled(self.header(ctx.keys()), theme.title),
            Line::styled(limits_row(self.settings.as_ref(), area.width), theme.dim),
        ];
        let [header, middle, foot] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(0),
            Constraint::Length(u16::try_from(bottom.len()).unwrap_or(0)),
        ])
        .areas(area);
        frame.render_widget(Paragraph::new(heading), header);
        let panel = match &self.mode {
            Mode::NodeForm(_) | Mode::PartForm(_) | Mode::EdgeForm(_) | Mode::Links(_) => true,
            Mode::Canvas | Mode::Connecting { .. } | Mode::ConfirmDelete { .. } => false,
        };
        if panel {
            let [canvas, side] = Layout::horizontal([
                Constraint::Min(CANVAS_MIN),
                Constraint::Length(PANEL_WIDTH.min(middle.width / 2)),
            ])
            .areas(middle);
            self.draw_canvas(frame, canvas, ctx);
            frame.render_widget(
                Paragraph::new(self.panel_lines(side.width, side.height, ctx)),
                side,
            );
        } else {
            self.draw_canvas(frame, middle, ctx);
        }
        frame.render_widget(Paragraph::new(bottom), foot);
    }

    /// The header: `{name} · {scope} graph · revision {n}`, then what undo would take back.
    fn header(&self, keys: &Keys) -> String {
        let graph = &self.body.graph;
        let scope = match graph.scope {
            GraphScope::Project(_) => "project graph",
            GraphScope::Workspace(_) => "workspace graph",
            GraphScope::Library => "library graph",
        };
        let mut header = format!(
            "{} \u{b7} {scope} \u{b7} revision {}",
            graph.name, graph.revision
        );
        if let Some(label) = self.history.undo_label() {
            match keys.label(views::GRAPH_EDITOR, Act::GraphEditorUndo) {
                Some(key) => header.push_str(&format!(" \u{b7} {key} undoes: {label}")),
                None => header.push_str(&format!(" \u{b7} undo: {label}")),
            }
        }
        header
    }

    /// The panel beside the canvas, `width` x `height`: the open form's or the links list's title,
    /// then its rows; the step form's notes under its rows (M2 D11), the rows scrolled to the
    /// focused one when the step form is taller than the panel.
    fn panel_lines(&self, width: u16, height: u16, ctx: &Ctx<'_>) -> Vec<Line<'static>> {
        let theme = ctx.theme;
        let (title, rows) = match &self.mode {
            Mode::NodeForm(editing) => {
                let label = |act| ctx.keys().label(views::GRAPH_EDITOR_NODE_FORM, act);
                let (add, open) = (
                    label(Act::GraphEditorCandidateAdd),
                    label(Act::GraphEditorOpenPart),
                );
                let form = editing.form.layout(
                    &editing.base,
                    &self.lookups,
                    FormKeys {
                        add: add.as_deref(),
                        open: open.as_deref(),
                    },
                    width,
                    ctx.accent(),
                    theme,
                );
                let notes = self.note_lines(editing, width, theme);
                // The title takes the panel's first row.
                let rows = fitted(form, notes, height.saturating_sub(1), theme);
                (editing.form.title(&self.body), rows)
            }
            Mode::PartForm(editing) => {
                let step =
                    step_name(&self.body, editing.node.base.phase.id).unwrap_or("the new step");
                (
                    editing.form.title(step),
                    editing
                        .form
                        .lines(&self.lookups, width, ctx.accent(), theme),
                )
            }
            Mode::EdgeForm(form) => (
                form.title(&self.body),
                form.lines(width, ctx.accent(), theme),
            ),
            Mode::Links(links) => {
                let name = step_name(&self.body, links.node()).unwrap_or("a missing step");
                (
                    format!("links of {name}"),
                    links.lines(&self.body, width, ctx.accent(), theme),
                )
            }
            Mode::Canvas | Mode::Connecting { .. } | Mode::ConfirmDelete { .. } => {
                return Vec::new();
            }
        };
        let mut lines = vec![Line::styled(title, theme.title)];
        lines.extend(rows);
        lines
    }

    /// M2 D11 (B5): what a run of the step as the form holds it would be refused with today,
    /// `width` cells wide, `! ` before each note's first line. While the form does not build, the
    /// notes are the node's as it opened.
    fn note_lines(&self, editing: &NodeEditing, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        let node = editing
            .form
            .build(&editing.base, &self.lookups)
            .unwrap_or_else(|_| editing.base.clone());
        let width = usize::from(width.saturating_sub(2)).max(1);
        let mut lines = Vec::new();
        for note in notes::notes(&node, self.max_fan_out(), &self.graphs) {
            for (at, line) in wrapped(&note, width).iter().enumerate() {
                let lead = if at == 0 { "! " } else { "  " };
                lines.push(notice(&format!("{lead}{line}"), Tone::Error, theme));
            }
        }
        lines
    }

    /// `max_fan_out` once the settings read answered (M2 D11, C9): the notes skip the checks that
    /// need it until then.
    fn max_fan_out(&self) -> Option<u32> {
        self.settings.map(|settings| settings.bounds.max_fan_out)
    }

    /// The rows under the canvas: the delete question, else the notice, wrapped to `width`.
    fn bottom_lines(&self, width: u16, ctx: &Ctx<'_>) -> Vec<Line<'static>> {
        let (text, tone) = match (&self.mode, &self.notice) {
            (Mode::ConfirmDelete { node }, _) => {
                let name = step_name(&self.body, *node).unwrap_or("a missing step");
                let answers = ctx.keys().hint(views::GRAPH_EDITOR_CONFIRM, HINT_CONFIRM);
                (delete_question(name, &answers), Tone::Error)
            }
            (Mode::Connecting { from }, None) => {
                let name = step_name(&self.body, *from).unwrap_or("a missing step");
                (connecting(name), Tone::Info)
            }
            (_, Some(Notice::Error(text))) => (text.clone(), Tone::Error),
            (_, Some(Notice::Info(text))) => (text.clone(), Tone::Info),
            (_, None) => return Vec::new(),
        };
        wrapped(&text, usize::from(width).max(1))
            .iter()
            .map(|line| notice(line, tone, ctx.theme))
            .collect()
    }

    /// Draws the canvas into `area`, synced first when anything changed.
    fn draw_canvas(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        self.sync_canvas(ctx);
        self.canvas.borrow_mut().render(frame, area);
        self.canvas_area.set(Some(area));
    }

    /// Rebuilds the canvas from the body, the selection and the agents when any changed; a step
    /// a run would refuse today is marked (M2 D11, D12).
    fn sync_canvas(&self, ctx: &Ctx<'_>) {
        if self.resync.replace(false) {
            let agents = self.lookups.agents.as_deref().unwrap_or(&[]);
            let max_fan_out = self.max_fan_out();
            let warned = self
                .body
                .nodes
                .iter()
                .filter(|node| !notes::notes(node, max_fan_out, &self.graphs).is_empty())
                .map(|node| node.phase.id)
                .collect();
            let mut canvas = self.canvas.borrow_mut();
            canvas.set_warned(warned);
            canvas.sync(&self.body, self.selected, agents, ctx.theme);
        }
    }

    /// A form's focused text row takes `key` first; `None` when it passes it on (or no text row
    /// has the focus).
    fn on_text_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Option<Handled> {
        let (outcome, part) = match &mut self.mode {
            Mode::NodeForm(editing) if editing.form.focused() == NodeRow::Text => {
                (editing.form.on_text_key(key), false)
            }
            Mode::PartForm(editing) if editing.form.focused() == PartRow::Text => {
                (editing.form.on_text_key(key), true)
            }
            Mode::EdgeForm(form) if form.focused() != EdgeRow::Relation => {
                (form.on_text_key(key), false)
            }
            _ => return None,
        };
        match outcome {
            FieldOutcome::Consumed => {}
            // The part form's `Enter` keeps the part and its `Esc` drops it: back to the step form.
            FieldOutcome::Submit if part => self.keep_part(),
            FieldOutcome::Cancel if part => self.back_to_step_form(),
            FieldOutcome::Submit => self.save(ctx),
            FieldOutcome::Cancel => self.back_to_canvas(),
            FieldOutcome::Pass => return None,
        }
        Some(Handled::Consumed)
    }

    /// One act of the current mode's stack; `None` when this mode declines it.
    fn on_act(&mut self, act: Act, ctx: &mut Ctx<'_>) -> Option<EditorKey> {
        let handled = match self.mode {
            Mode::Canvas => {
                let answer = self.on_canvas_act(act, ctx);
                self.end_gesture_off_canvas();
                return answer;
            }
            Mode::Connecting { from } => self.on_connecting_act(from, act),
            Mode::NodeForm(_) => self.on_node_form_act(act, ctx),
            Mode::PartForm(_) => self.on_part_form_act(act),
            Mode::EdgeForm(_) => self.on_edge_form_act(act, ctx),
            Mode::Links(_) => self.on_links_act(act, ctx),
            Mode::ConfirmDelete { node } => self.on_confirm_act(node, act, ctx),
        };
        handled.then_some(EditorKey::Handled(Handled::Consumed))
    }

    /// The canvas's acts.
    fn on_canvas_act(&mut self, act: Act, ctx: &mut Ctx<'_>) -> Option<EditorKey> {
        match act {
            Act::GraphEditorAdd => {
                if self.busy() {
                    self.refuse(history::IN_FLIGHT);
                } else {
                    let base = model::draft_node(&self.body, self.selected, Utc::now());
                    let form = NodeForm::new(
                        &base,
                        NodeTarget::New {
                            after: self.selected,
                        },
                        self.compete(),
                    );
                    self.mode = Mode::NodeForm(Box::new(NodeEditing { form, base }));
                    self.notice = None;
                }
            }
            Act::GraphEditorEdit => self.open_node_form(),
            Act::GraphEditorDelete => {
                if self.busy() {
                    self.refuse(history::IN_FLIGHT);
                } else if let Some(node) = self.selected_step() {
                    self.mode = Mode::ConfirmDelete { node };
                    self.notice = None;
                }
            }
            Act::GraphEditorConnect => {
                if self.busy() {
                    self.refuse(history::IN_FLIGHT);
                } else if let Some(from) = self.selected_step() {
                    if self.is_palette(from) {
                        self.refuse(PALETTE_HAS_NO_LINKS);
                    } else {
                        self.mode = Mode::Connecting { from };
                        self.notice = None;
                    }
                }
            }
            Act::GraphEditorOpenLinks => {
                if let Some(node) = self.selected_step() {
                    self.mode = Mode::Links(Links::new(node));
                    self.notice = None;
                }
            }
            Act::GraphEditorUndo => match self.history.begin_undo(&self.body) {
                Ok(previous) => self.step_back_or_forth(previous, ctx),
                Err(refusal) => self.refuse(refusal.sentence()),
            },
            Act::GraphEditorRedo => match self.history.begin_redo(&self.body) {
                Ok(next) => self.step_back_or_forth(next, ctx),
                Err(refusal) => self.refuse(refusal.sentence()),
            },
            Act::GraphEditorClose => {
                if self.busy() {
                    self.refuse(history::IN_FLIGHT);
                } else {
                    return Some(EditorKey::Close);
                }
            }
            _ => {
                if !self.on_view_act(act) {
                    return None;
                }
            }
        }
        Some(EditorKey::Handled(Handled::Consumed))
    }

    /// The selection and zoom acts the canvas and connecting share; `false` for any other.
    fn on_view_act(&mut self, act: Act) -> bool {
        let direction = match act {
            Act::GraphEditorLeft => Direction::Left,
            Act::GraphEditorRight => Direction::Right,
            Act::GraphEditorUp => Direction::Up,
            Act::GraphEditorDown => Direction::Down,
            Act::GraphEditorZoomIn => {
                self.canvas.get_mut().zoom_in();
                return true;
            }
            Act::GraphEditorZoomOut => {
                self.canvas.get_mut().zoom_out();
                return true;
            }
            Act::GraphEditorFit => {
                self.canvas.get_mut().fit();
                return true;
            }
            _ => return false,
        };
        if let Some(id) = self.canvas.get_mut().select_toward(direction) {
            self.selected = Some(id);
            self.resync.set(true);
        }
        true
    }

    /// Connecting's acts: the directions pick the target, `edit` opens the link form on it,
    /// `close` gives up.
    fn on_connecting_act(&mut self, from: PhaseId, act: Act) -> bool {
        match act {
            Act::GraphEditorEdit => match self.selected_step() {
                Some(to) if to == from => self.refuse(model::SELF_LINK),
                Some(to) => {
                    self.mode = Mode::EdgeForm(Box::new(EdgeForm::new(from, to)));
                    self.notice = None;
                }
                None => {}
            },
            Act::GraphEditorClose => {
                self.mode = Mode::Canvas;
                self.notice = Some(Notice::Info(NOT_CONNECTED.to_owned()));
            }
            _ => return self.on_view_act(act),
        }
        true
    }

    /// The step form's acts, once its focused text row passed the key on.
    fn on_node_form_act(&mut self, act: Act, ctx: &mut Ctx<'_>) -> bool {
        let Mode::NodeForm(editing) = &mut self.mode else {
            return false;
        };
        let form = &mut editing.form;
        let result = match act {
            Act::FormNextField => {
                form.next_field();
                Ok(())
            }
            Act::FormPrevField => {
                form.prev_field();
                Ok(())
            }
            Act::ChoicePrev | Act::ChoiceNext => form.cycle(act == Act::ChoiceNext, &self.lookups),
            // M2 D14: the four list acts work on the focused list, candidates or parts.
            Act::GraphEditorCandidateAdd => match form.list_focus() {
                ListFocus::Candidates => form.candidate_add(&self.lookups),
                ListFocus::Parts => return self.open_part(PartOpen::New),
            },
            Act::GraphEditorOpenPart => return self.open_part(PartOpen::Focused),
            Act::GraphEditorCandidateRemove => form.list_remove(),
            Act::GraphEditorCandidateUp => form.list_move(true),
            Act::GraphEditorCandidateDown => form.list_move(false),
            Act::FieldSubmit => {
                self.save(ctx);
                return true;
            }
            Act::FieldCancel => {
                self.back_to_canvas();
                return true;
            }
            _ => return false,
        };
        if let Err(refusal) = result {
            self.refuse(&refusal);
        }
        true
    }

    /// The step form's part form (M2 D9): [`PartOpen::New`] a blank part, [`PartOpen::Focused`]
    /// the focused one; the step form waits under it. What the step form refuses is said and it
    /// stays open. Refused while a write is in flight, as [`Self::open_node_form`] is: its reply
    /// would close the part form and drop what was typed.
    fn open_part(&mut self, open: PartOpen) -> bool {
        let Mode::NodeForm(editing) = &self.mode else {
            return false;
        };
        if self.busy() {
            self.refuse(history::IN_FLIGHT);
            return true;
        }
        match editing.form.open_part(open) {
            Ok(form) => {
                self.mode = match core::mem::replace(&mut self.mode, Mode::Canvas) {
                    Mode::NodeForm(node) => Mode::PartForm(Box::new(PartEditing { form, node })),
                    other => other,
                };
                self.notice = None;
            }
            Err(refusal) => self.refuse(&refusal),
        }
        true
    }

    /// The part form's acts, once its focused text row passed the key on: `Enter` keeps the
    /// part, `Esc` drops the edit; neither writes.
    fn on_part_form_act(&mut self, act: Act) -> bool {
        let Mode::PartForm(editing) = &mut self.mode else {
            return false;
        };
        match act {
            Act::FormNextField => editing.form.next_field(),
            Act::FormPrevField => editing.form.prev_field(),
            Act::ChoicePrev | Act::ChoiceNext => {
                editing.form.cycle(act == Act::ChoiceNext, &self.lookups);
            }
            Act::FieldSubmit => self.keep_part(),
            Act::FieldCancel => self.back_to_step_form(),
            _ => return false,
        }
        true
    }

    /// The part form's `Enter`: the step form takes the part (nothing is written until the step
    /// is saved) and has the focus again. A refusal (a key that is empty or taken) is said and
    /// the part form stays.
    fn keep_part(&mut self) {
        let editing = match core::mem::replace(&mut self.mode, Mode::Canvas) {
            Mode::PartForm(editing) => editing,
            other => {
                self.mode = other;
                return;
            }
        };
        let PartEditing { form, mut node } = *editing;
        match node.form.put_part(&form) {
            Ok(()) => {
                self.mode = Mode::NodeForm(node);
                self.notice = None;
            }
            Err(refusal) => {
                self.mode = Mode::PartForm(Box::new(PartEditing { form, node }));
                self.refuse(&refusal);
            }
        }
    }

    /// The part form's `Esc`: back to the step form as it was, the notice cleared.
    fn back_to_step_form(&mut self) {
        self.mode = match core::mem::replace(&mut self.mode, Mode::Canvas) {
            Mode::PartForm(editing) => Mode::NodeForm(editing.node),
            other => other,
        };
        self.notice = None;
    }

    /// The link form's acts, once its focused text row passed the key on.
    fn on_edge_form_act(&mut self, act: Act, ctx: &mut Ctx<'_>) -> bool {
        let Mode::EdgeForm(form) = &mut self.mode else {
            return false;
        };
        match act {
            Act::FormNextField => form.next_field(),
            Act::FormPrevField => form.prev_field(),
            Act::ChoicePrev | Act::ChoiceNext => form.cycle(act == Act::ChoiceNext),
            Act::FieldSubmit => self.save(ctx),
            Act::FieldCancel => self.back_to_canvas(),
            _ => return false,
        }
        true
    }

    /// The links list's acts. Cycling a relation opens the link form on the link with the next
    /// relation chosen: nothing is sent until it is saved, one write per edit.
    fn on_links_act(&mut self, act: Act, ctx: &mut Ctx<'_>) -> bool {
        let busy = self.busy();
        let Mode::Links(links) = &mut self.mode else {
            return false;
        };
        let edge = links
            .selected(&self.body)
            .and_then(|id| self.body.edges.iter().find(|edge| edge.id == id));
        match act {
            Act::ListDown => links.down(&self.body),
            Act::ListUp => links.up(),
            // The reply to the write in flight would close the form these open.
            Act::ChoicePrev | Act::ChoiceNext | Act::LinksEdit if busy => {
                self.refuse(history::IN_FLIGHT);
            }
            Act::ChoicePrev | Act::ChoiceNext => {
                if let Some(edge) = edge {
                    let kind = cycle_kind(edge.kind, act == Act::ChoiceNext);
                    let form = EdgeForm::edit(edge).with_kind(kind);
                    self.mode = Mode::EdgeForm(Box::new(form));
                    self.notice = None;
                }
            }
            Act::LinksEdit => {
                if let Some(edge) = edge {
                    self.mode = Mode::EdgeForm(Box::new(EdgeForm::edit(edge)));
                    self.notice = None;
                }
            }
            Act::LinksDelete => {
                if let Some(edge) = edge {
                    let label = format!("removing the link {}", self.ends(edge.from, edge.to));
                    let id = edge.id;
                    if self.busy() {
                        self.refuse(history::IN_FLIGHT);
                    } else {
                        match model::remove_edge(&self.body, id) {
                            Ok(next) => {
                                self.write(label, next, ctx);
                            }
                            Err(refusal) => self.refuse(&refusal),
                        }
                    }
                }
            }
            Act::LinksClose => self.back_to_canvas(),
            _ => return false,
        }
        true
    }

    /// The delete question's answers: `yes` deletes in one write (the links rewired, D10), `no`
    /// keeps the step.
    fn on_confirm_act(&mut self, node: PhaseId, act: Act, ctx: &mut Ctx<'_>) -> bool {
        match act {
            Act::ConfirmYes => {
                self.mode = Mode::Canvas;
                if self.busy() {
                    self.refuse(history::IN_FLIGHT);
                    return true;
                }
                let name = step_name(&self.body, node).unwrap_or("a missing step");
                let label = format!("deleting {name}");
                match model::delete_node(&self.body, node) {
                    Ok(next) => {
                        self.write(label, next, ctx);
                    }
                    Err(refusal) => self.refuse(&refusal),
                }
            }
            Act::ConfirmNo => self.mode = Mode::Canvas,
            _ => return false,
        }
        true
    }

    /// `Enter` in a form: the form's body, the store's rules, then one write.
    fn save(&mut self, ctx: &mut Ctx<'_>) {
        if self.busy() {
            self.refuse(history::IN_FLIGHT);
            return;
        }
        let built = match &self.mode {
            Mode::NodeForm(editing) => self.node_write(editing),
            Mode::EdgeForm(form) => self.edge_write(form),
            _ => return,
        };
        match built {
            Ok((label, next, added)) => {
                if self.write(label, next, ctx) {
                    self.after_save = added;
                }
            }
            Err(refusal) => self.refuse(&refusal),
        }
    }

    /// The step form's write: its label, the next body and, for an add, the new step.
    fn node_write(
        &self,
        editing: &NodeEditing,
    ) -> Result<(String, GraphBody, Option<PhaseId>), String> {
        let node = editing.form.build(&editing.base, &self.lookups)?;
        match editing.form.target() {
            NodeTarget::New { after } => {
                let label = format!("adding {}", node.phase.name);
                let id = node.phase.id;
                Ok((label, model::add_after(&self.body, after, node)?, Some(id)))
            }
            NodeTarget::Edit(_) => {
                let label = format!("editing {}", editing.base.phase.name);
                Ok((label, model::replace_node(&self.body, node)?, None))
            }
        }
    }

    /// The link form's write: its label and the next body.
    fn edge_write(&self, form: &EdgeForm) -> Result<(String, GraphBody, Option<PhaseId>), String> {
        let spec = form.build()?;
        match form.target() {
            EdgeTarget::New { from, to } => {
                let label = format!("linking {}", self.ends(from, to));
                Ok((label, model::connect(&self.body, from, to, spec)?, None))
            }
            EdgeTarget::Edit(id) => {
                let edge = self
                    .body
                    .edges
                    .iter()
                    .find(|edge| edge.id == id)
                    .ok_or_else(|| model::NO_SUCH_LINK.to_owned())?;
                let label = format!("changing the link {}", self.ends(edge.from, edge.to));
                Ok((label, model::edit_edge(&self.body, id, spec)?, None))
            }
        }
    }

    /// One edit: the store's rules first (D5), so a body they refuse never leaves; then the
    /// history takes the write and it goes out. `false` when refused.
    fn write(&mut self, label: String, next: GraphBody, ctx: &Ctx<'_>) -> bool {
        if let Some(refusal) = model::validate(&next, &self.lookups) {
            self.refuse(&refusal);
            return false;
        }
        if let Err(refusal) = self.history.begin_edit(label, &self.body) {
            self.refuse(refusal.sentence());
            return false;
        }
        self.notice = None;
        self.send(next, ctx);
        true
    }

    /// An undo or redo the history began (MOD-141 R1 M1): the store's rules first, as for an edit
    /// (D5), since the registry may have lost what the entry names since it was pushed. A body
    /// they refuse never leaves: the entry is dropped from the history, not put back, and the
    /// notice says so.
    fn step_back_or_forth(&mut self, body: GraphBody, ctx: &Ctx<'_>) {
        if let Some(refusal) = model::validate(&body, &self.lookups) {
            if let Some(write) = self.history.dropped() {
                self.refuse(&cannot(&write, &refusal));
            }
            return;
        }
        self.notice = None;
        self.send(body, ctx);
    }

    /// The one request every write is (D4): the whole body, compare-and-set on the revision the
    /// editor shows. The editor keeps showing the current body until the reply.
    fn send(&self, next: GraphBody, ctx: &Ctx<'_>) {
        ctx.request(StoreRequest::ReplaceGraph {
            scope: ctx.scope.clone(),
            graph: self.body.graph.id,
            expected_revision: self.body.graph.revision,
            body: Box::new(next),
        });
    }

    /// `Applied`: the stored body is adopted, the history moves, the notice says what landed.
    fn applied(&mut self, body: &GraphBody) {
        self.body = body.clone();
        self.notice = self.history.applied().map(|write| {
            Notice::Info(match write {
                Write::Edit(label) => saved(&label),
                Write::Undo(label) => undid(&label),
                Write::Redo(label) => redid(&label),
            })
        });
        match &mut self.mode {
            // A links delete stays in the list.
            Mode::Links(links) if step_name(&self.body, links.node()).is_some() => {
                links.clamp(&self.body);
            }
            _ => self.mode = Mode::Canvas,
        }
        let added = self.after_save.take();
        self.reselect(added);
    }

    /// `Stale` (D4): the body as it is now replaces the shown one, undo and redo go.
    fn stale(&mut self, current: &GraphBody) {
        self.body = current.clone();
        self.history.stale();
        self.after_save = None;
        self.mode = Mode::Canvas;
        self.notice = Some(Notice::Error(STALE_RELOADED.to_owned()));
        self.reselect(None);
    }

    /// After the body changed: `preferred` when it is in the body, else the selection when it
    /// still is, else the first step.
    fn reselect(&mut self, preferred: Option<PhaseId>) {
        let present = |id: &PhaseId| step_name(&self.body, *id).is_some();
        self.selected = preferred
            .filter(present)
            .or_else(|| self.selected.filter(present))
            .or_else(|| first_step(&self.body));
        self.resync.set(true);
    }

    /// Back to the canvas, the notice cleared.
    fn back_to_canvas(&mut self) {
        self.mode = Mode::Canvas;
        self.notice = None;
    }

    /// The selected step, or the refusal saying there is none.
    fn selected_step(&mut self) -> Option<PhaseId> {
        if self.selected.is_none() {
            self.refuse(NO_STEP_SELECTED);
        }
        self.selected
    }

    /// Whether step `id` is a palette step.
    fn is_palette(&self, id: PhaseId) -> bool {
        self.body
            .nodes
            .iter()
            .any(|node| node.phase.id == id && node.phase.palette)
    }

    /// `{from} → {to}` by step name.
    fn ends(&self, from: PhaseId, to: PhaseId) -> String {
        let name = |id| step_name(&self.body, id).unwrap_or("a missing step");
        format!("{} \u{2192} {}", name(from), name(to))
    }

    /// A refusal on the notice row.
    fn refuse(&mut self, text: &str) {
        self.notice = Some(Notice::Error(text.to_owned()));
    }
}

/// The first flow step in position order, else none.
fn first_step(body: &GraphBody) -> Option<PhaseId> {
    body.nodes
        .iter()
        .filter(|node| !node.phase.palette)
        .min_by_key(|node| node.phase.position)
        .map(|node| node.phase.id)
}

/// The templates a graph of `scope` may use (T5's rule): a project graph its project's, every
/// version; a workspace or library graph every scope project's, one row per `(name, version)`.
fn scope_templates(snapshot: &TemplatesSnapshot, scope: GraphScope) -> Vec<PromptTemplate> {
    let rows = snapshot
        .projects
        .iter()
        .filter(|project| match scope {
            GraphScope::Project(id) => project.project_id == id,
            GraphScope::Workspace(_) | GraphScope::Library => true,
        })
        .flat_map(|project| project.templates.iter());
    let mut seen = HashSet::new();
    rows.filter(|row| seen.insert((row.name.clone(), row.version)))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests;
