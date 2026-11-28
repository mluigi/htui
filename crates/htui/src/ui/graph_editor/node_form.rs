//! MOD-141 D8, M2 D7-D10: the node form - every M1 node field, the ordered candidate agents,
//! then the deadline, the palette flag, the split and the split's own rows (compete: fan-out and
//! judge; divide: planner, integrate, part cap, plan scope and the default parts). Key-agnostic:
//! the editor maps its acts onto these methods.

use std::borrow::Cow;

use crossterm::event::KeyEvent;
use htui_core::model::{
    AgentId, AgentSummary, CommandQueue, Gate, GraphBody, Isolation, NodeBody, PersonaId,
    PhaseAgent, PhaseId, PhasePart, PlanScope, Split,
};
use ratatui::style::Style;

use super::part_form::{PartForm, PartTarget};
use super::{Lookups, step_name};
use crate::ui::kit::form::{Field, Form, FormLines, Value};
use crate::ui::kit::label;
use crate::ui::{FieldOutcome, TextField, Theme};

/// The name left empty.
pub(crate) const NAME_REQUIRED: &str = "`name` is required";
/// A retry limit that is not a whole number of at least 0.
pub(crate) const RETRY_IS_A_NUMBER: &str = "`retry limit` is a whole number, 0 or more";
/// A token budget that is neither empty nor a whole number of at least 1.
pub(crate) const BUDGET_IS_A_NUMBER: &str =
    "`token budget` is a whole number of at least 1, or empty";
/// A deadline that is neither empty nor a whole number of at least 1 (M2 D10).
pub(crate) const DEADLINE_IS_A_NUMBER: &str =
    "`deadline` is a whole number of seconds, at least 1, or empty";
/// A compete step's fan-out that is not a whole number of at least 2 (M2 D8).
pub(crate) const FAN_OUT_IS_A_NUMBER: &str = "`fan-out` is a whole number, 2 or more";
/// A divide step's part cap that is neither empty nor a whole number of at least 1 (M2 D9).
pub(crate) const MAX_PARTS_IS_A_NUMBER: &str =
    "`max parts` is a whole number of at least 1, or empty";
/// A part edit with no part row focused (M2 D14).
pub(crate) const NO_PART: &str = "no part is selected";
/// A new part asked for on a step that does not divide (M2 D9).
pub(crate) const PARTS_ON_DIVIDE_ONLY: &str = "only a divide step has parts; choose divide first";
/// No template chosen while the scope has names to choose from.
pub(crate) const TEMPLATE_REQUIRED: &str = "`template` is required; choose one";
/// No template name to choose, and none chosen.
pub(crate) const NO_TEMPLATE: &str = "no template to choose; add one in Skills \u{203a} Templates";
/// The agents' read has not answered yet.
pub(crate) const AGENTS_NOT_READ: &str =
    "agents not read yet; the candidates can be edited once they are";
/// The agents' read answered with none.
pub(crate) const NO_AGENTS: &str = "no agents to choose from; add one in Settings \u{203a} Agents";
/// A candidate edit with no candidate row focused.
pub(crate) const NO_CANDIDATE: &str = "no candidate agent is selected";

/// The placeholder row's text while the node has no candidate, naming `add`, the key the editor
/// binds to adding one (D12, R-TUI-10: the key comes from the key file, never this module), or
/// `none` alone while nothing is bound to it.
pub(crate) fn no_candidates(add: Option<&str>) -> String {
    add.map_or_else(|| "none".to_owned(), |key| format!("none ({key} adds one)"))
}

/// The parts placeholder's text while a divide step has none: `none ({add} adds one)`, or
/// `none` alone while nothing is bound to adding one (R-TUI-10).
pub(crate) fn no_parts(add: Option<&str>) -> String {
    no_candidates(add)
}

/// The split row of a compete step while the compete switch is off (M2 D7): shown, never edited.
const COMPETE_LOCKED: &str =
    "compete \u{b7} read-only while compete is off (Settings \u{203a} Prompt)";
/// The split row's help with the compete switch on.
const SPLIT_HELP_ON: &str = "none, divide into parts, or compete: several agents, one winner";
/// The split row's help with the compete switch off.
const SPLIT_HELP_OFF: &str =
    "none or divide into parts; compete is off in Settings \u{203a} Prompt";

/// The fixed rows before the candidates, in focus order: M1's 13, which M2 never moves (B3).
const FIXED_ROWS: usize = 13;
/// The name row's index, where a form opens.
const NAME: usize = 0;
/// M1's fixed rows in focus order; a row's index here is its index in [`NodeForm::rows`].
const FIXED: [Row; FIXED_ROWS] = [
    Row::Name,
    Row::Template,
    Row::Version,
    Row::Persona,
    Row::Gate,
    Row::HardGate,
    Row::Retry,
    Row::Isolation,
    Row::Commands,
    Row::Verify,
    Row::Budget,
    Row::Inputs,
    Row::Output,
];

/// Which node the form writes back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NodeTarget {
    /// A new node, added after `after` (D10), or into an empty graph.
    New {
        /// The selected node it follows.
        after: Option<PhaseId>,
    },
    /// The body's node with this id.
    Edit(PhaseId),
}

/// The focused row's kind, for the editor's key mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NodeRow {
    /// A text row: it takes typed keys and pastes.
    Text,
    /// A choice row: it cycles.
    Choice,
    /// A toggle (hard gate, palette): it cycles by flipping.
    Toggle,
    /// Candidate `n` (0-based): it cycles over the agent and model pairs.
    Candidate(usize),
    /// The placeholder row shown while there is no candidate.
    NoCandidates,
    /// Default part `n` (0-based) of a divide step: the part form opens it.
    Part(usize),
    /// The placeholder row shown while a divide step has no part.
    NoParts,
}

/// The key labels the form's own words name (R-TUI-10); the editor resolves them from its stack.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FormKeys<'a> {
    /// `graph_editor.candidate_add`'s label: the placeholder rows.
    pub(crate) add: Option<&'a str>,
    /// `graph_editor.open_part`'s label: a part row's help, `None` while nothing is bound to it.
    pub(crate) open: Option<&'a str>,
}

/// Which list the focus is on, for the four list acts (M2 D14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListFocus {
    /// The candidate agents: any row but a part row.
    Candidates,
    /// The divide step's default parts: a part row or their placeholder.
    Parts,
}

/// What [`NodeForm::open_part`] opens (M2 D14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PartOpen {
    /// A blank part, appended on keep.
    New,
    /// The focused part.
    Focused,
}

/// Every row the form can show, in the order it shows them (B3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Name,
    Template,
    Version,
    Persona,
    Gate,
    HardGate,
    Retry,
    Isolation,
    Commands,
    Verify,
    Budget,
    Inputs,
    Output,
    Candidate(usize),
    NoCandidates,
    Deadline,
    Palette,
    Split,
    FanOut,
    Judge,
    PlannerPersona,
    PlannerAgent,
    IntegratePersona,
    IntegrateAgent,
    MaxParts,
    PlanScope,
    Part(usize),
    NoParts,
}

/// A seat: an agent and its model, `None` when the pair's model is empty.
pub(super) type Seat = (AgentId, Option<String>);

/// The open node form (D8, M2 D7-D10).
pub(crate) struct NodeForm {
    /// The node it writes back to.
    target: NodeTarget,
    /// The node's id: what its parts belong to.
    phase_id: PhaseId,
    /// The compete switch (M2 D5) as the form opened: whether the split offers compete.
    compete: bool,
    /// A compete step opened with the switch off: its split, fan-out and judge are shown and
    /// kept byte for byte, never edited (M2 D7).
    locked: bool,
    /// `name`.
    name: TextField,
    /// `retry_limit`, as typed.
    retry_limit: TextField,
    /// `verify_command`, as typed.
    verify_command: TextField,
    /// `token_budget`, as typed.
    token_budget: TextField,
    /// `input_kinds`, comma separated.
    input_kinds: TextField,
    /// `output_kind`.
    output_kind: TextField,
    /// `template_name`.
    template_name: String,
    /// `template_version`; `None` follows the latest.
    template_version: Option<i32>,
    /// `persona_id`.
    persona: Option<PersonaId>,
    /// `gate`.
    gate: Gate,
    /// `gate_hard`.
    gate_hard: bool,
    /// `isolation`; `None` is the project default.
    isolation: Option<Isolation>,
    /// `command_queue`.
    command_queue: CommandQueue,
    /// The candidate agents in priority order: agent and model.
    candidates: Vec<(AgentId, String)>,
    /// `deadline_seconds`, as typed; empty follows the project's.
    deadline: TextField,
    /// `palette`.
    palette: bool,
    /// `split`.
    split: Split,
    /// `fan_out`, as typed; read on a compete step only.
    fan_out: TextField,
    /// `judge_agent_id` and `judge_model`; `None` is the project default.
    judge: Option<Seat>,
    /// `planner_persona_id`.
    planner_persona: Option<PersonaId>,
    /// `planner_agent_id` and `planner_model`.
    planner: Option<Seat>,
    /// `integrate_persona_id`.
    integrate_persona: Option<PersonaId>,
    /// `integrate_agent_id` and `integrate_model`.
    integrate: Option<Seat>,
    /// `max_parts`, as typed; empty for no cap.
    max_parts: TextField,
    /// `plan_scope`.
    plan_scope: Option<PlanScope>,
    /// The default parts in position order.
    parts: Vec<PhasePart>,
    /// The focused row: an index into [`rows`](Self::rows).
    focus: usize,
}

/// The target, the focus, the counts, the split and the lock, never what was typed (H-7).
impl core::fmt::Debug for NodeForm {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NodeForm")
            .field("target", &self.target)
            .field("focus", &self.focus)
            .field("candidates", &self.candidates.len())
            .field("parts", &self.parts.len())
            .field("split", &self.split)
            .field("locked", &self.locked)
            .finish_non_exhaustive()
    }
}

impl NodeForm {
    /// The form prefilled from `node` (D8), writing back to `target`. `compete` is the compete
    /// switch (M2 D5): off, the split offers none and divide only, and a compete `node` keeps its
    /// split, fan-out and judge read-only.
    pub(crate) fn new(node: &NodeBody, target: NodeTarget, compete: bool) -> Self {
        let phase = &node.phase;
        let seat = |agent: Option<AgentId>, model: &Option<String>| {
            agent.map(|agent| (agent, model.clone()))
        };
        let mut parts = node.parts.clone();
        parts.sort_by_key(|part| part.position);
        Self {
            target,
            phase_id: phase.id,
            compete,
            locked: !compete && phase.split == Split::Compete,
            name: TextField::with_text(&phase.name),
            retry_limit: TextField::with_text(&phase.retry_limit.to_string()),
            verify_command: TextField::with_text(phase.verify_command.as_deref().unwrap_or("")),
            token_budget: TextField::with_text(&number_text(phase.token_budget)),
            input_kinds: TextField::with_text(&phase.input_kinds.join(", ")),
            output_kind: TextField::with_text(&phase.output_kind),
            template_name: phase.template_name.clone(),
            template_version: phase.template_version,
            persona: phase.persona_id,
            gate: phase.gate,
            gate_hard: phase.gate_hard,
            isolation: phase.isolation,
            command_queue: phase.command_queue,
            candidates: node
                .agents
                .iter()
                .map(|agent| (agent.agent_id, agent.model.clone()))
                .collect(),
            deadline: TextField::with_text(&number_text(phase.deadline_seconds)),
            palette: phase.palette,
            split: phase.split,
            fan_out: TextField::with_text(&phase.fan_out.to_string()),
            judge: seat(phase.judge_agent_id, &phase.judge_model),
            planner_persona: phase.planner_persona_id,
            planner: seat(phase.planner_agent_id, &phase.planner_model),
            integrate_persona: phase.integrate_persona_id,
            integrate: seat(phase.integrate_agent_id, &phase.integrate_model),
            max_parts: TextField::with_text(&number_text(phase.max_parts)),
            plan_scope: phase.plan_scope,
            parts,
            focus: NAME,
        }
    }

    /// The node the form writes back to.
    pub(crate) const fn target(&self) -> NodeTarget {
        self.target
    }

    /// The compete switch's first reading, for a form opened before the editor's settings read
    /// answered, so with the switch off (M2 D5, Open risk 4). On, the split offers compete and a
    /// compete step's split, fan-out and judge are no longer locked: they hold the step's own
    /// values, so nothing typed is lost, and the rows they add come after every focusable row a
    /// locked form has, so the focus keeps its row. Off changes nothing.
    pub(crate) const fn switch_read(&mut self, compete: bool) {
        if compete {
            self.compete = true;
            self.locked = false;
        }
    }

    /// Every row drawn, in order, each with whether it takes the focus (B3): M1's fixed rows,
    /// the candidates or their placeholder, the deadline, the palette and the split, then the
    /// split's own rows. A locked compete step's split, fan-out and judge are drawn read-only,
    /// and so is a plan scope stored on a step that does not divide (M2 D9).
    fn shown(&self) -> Vec<(Row, bool)> {
        let mut rows: Vec<(Row, bool)> = FIXED.iter().map(|row| (*row, true)).collect();
        if self.candidates.is_empty() {
            rows.push((Row::NoCandidates, true));
        }
        rows.extend((0..self.candidates.len()).map(|at| (Row::Candidate(at), true)));
        rows.extend([
            (Row::Deadline, true),
            (Row::Palette, true),
            (Row::Split, !self.locked),
        ]);
        match self.split {
            Split::Compete => {
                rows.extend([(Row::FanOut, !self.locked), (Row::Judge, !self.locked)]);
            }
            Split::Divide => {
                rows.extend(
                    [
                        Row::PlannerPersona,
                        Row::PlannerAgent,
                        Row::IntegratePersona,
                        Row::IntegrateAgent,
                        Row::MaxParts,
                        Row::PlanScope,
                    ]
                    .map(|row| (row, true)),
                );
                if self.parts.is_empty() {
                    rows.push((Row::NoParts, true));
                }
                rows.extend((0..self.parts.len()).map(|at| (Row::Part(at), true)));
            }
            Split::None => {}
        }
        if self.split != Split::Divide && self.plan_scope.is_some() {
            rows.push((Row::PlanScope, false));
        }
        rows
    }

    /// The rows that take the focus, in order; [`focus`](Self::focus) indexes this list.
    fn rows(&self) -> Vec<Row> {
        self.shown()
            .into_iter()
            .filter_map(|(row, focusable)| focusable.then_some(row))
            .collect()
    }

    /// The focused row; the last one should the focus ever sit past the end.
    fn current(&self) -> Row {
        let rows = self.rows();
        rows.get(self.focus)
            .or_else(|| rows.last())
            .copied()
            .unwrap_or(Row::Name)
    }

    /// The focused row's kind.
    pub(crate) fn focused(&self) -> NodeRow {
        match self.current() {
            Row::Name
            | Row::Retry
            | Row::Verify
            | Row::Budget
            | Row::Inputs
            | Row::Output
            | Row::Deadline
            | Row::FanOut
            | Row::MaxParts => NodeRow::Text,
            Row::HardGate | Row::Palette => NodeRow::Toggle,
            Row::Candidate(at) => NodeRow::Candidate(at),
            Row::NoCandidates => NodeRow::NoCandidates,
            Row::Part(at) => NodeRow::Part(at),
            Row::NoParts => NodeRow::NoParts,
            Row::Template
            | Row::Version
            | Row::Persona
            | Row::Gate
            | Row::Isolation
            | Row::Commands
            | Row::Split
            | Row::Judge
            | Row::PlannerPersona
            | Row::PlannerAgent
            | Row::IntegratePersona
            | Row::IntegrateAgent
            | Row::PlanScope => NodeRow::Choice,
        }
    }

    /// Focus on the next row, wrapping. Read-only rows are never focused.
    pub(crate) fn next_field(&mut self) {
        self.focus = (self.focus + 1) % self.rows().len();
    }

    /// Focus on the previous row, wrapping.
    pub(crate) fn prev_field(&mut self) {
        let rows = self.rows().len();
        self.focus = (self.focus + rows - 1) % rows;
    }

    /// The focused text field, if a text row has the focus.
    fn text_mut(&mut self) -> Option<&mut TextField> {
        match self.current() {
            Row::Name => Some(&mut self.name),
            Row::Retry => Some(&mut self.retry_limit),
            Row::Verify => Some(&mut self.verify_command),
            Row::Budget => Some(&mut self.token_budget),
            Row::Inputs => Some(&mut self.input_kinds),
            Row::Output => Some(&mut self.output_kind),
            Row::Deadline => Some(&mut self.deadline),
            Row::FanOut => Some(&mut self.fan_out),
            Row::MaxParts => Some(&mut self.max_parts),
            _ => None,
        }
    }

    /// The focused text row takes the key; [`FieldOutcome::Pass`] off a text row.
    pub(crate) fn on_text_key(&mut self, key: KeyEvent) -> FieldOutcome {
        self.text_mut()
            .map_or(FieldOutcome::Pass, |field| field.on_key(key))
    }

    /// The focused text row takes the paste; any other row ignores it.
    pub(crate) fn on_paste(&mut self, text: &str) {
        if let Some(field) = self.text_mut() {
            // An unmasked field always takes a paste.
            field.on_paste(text);
        }
    }

    /// The focused choice, toggle or candidate row moves one option, wrapping. A template change
    /// resets the version to latest; a split change runs the M2 D7 transitions
    /// ([`set_split`](Self::set_split)). A text row and the placeholder row do nothing.
    ///
    /// # Errors
    /// [`NO_TEMPLATE`] on the template row with no name to choose; [`AGENTS_NOT_READ`] or
    /// [`NO_AGENTS`] on a candidate row; [`AGENTS_NOT_READ`] on the judge, planner agent and
    /// integrate agent rows.
    pub(crate) fn cycle(&mut self, forward: bool, lookups: &Lookups) -> Result<(), String> {
        match self.current() {
            Row::Name
            | Row::Retry
            | Row::Verify
            | Row::Budget
            | Row::Inputs
            | Row::Output
            | Row::Deadline
            | Row::FanOut
            | Row::MaxParts
            | Row::NoCandidates
            | Row::Part(_)
            | Row::NoParts => {}
            Row::HardGate => self.gate_hard = !self.gate_hard,
            Row::Palette => self.palette = !self.palette,
            Row::Candidate(at) => {
                let pairs = pairs_of(lookups)?;
                if let Some(candidate) = self.candidates.get_mut(at) {
                    *candidate = step(&pairs, candidate, forward);
                }
            }
            Row::Template => {
                let names = self.template_names(lookups);
                if names.is_empty() {
                    return Err(NO_TEMPLATE.to_owned());
                }
                let name = step(&names, &self.template_name, forward);
                if name != self.template_name {
                    self.template_name = name;
                    self.template_version = None;
                }
            }
            Row::Version => {
                self.template_version =
                    step(&self.versions(lookups), &self.template_version, forward);
            }
            Row::Persona => {
                self.persona = step(
                    &persona_options(lookups, self.persona),
                    &self.persona,
                    forward,
                );
            }
            Row::Gate => self.gate = step(Gate::ALL, &self.gate, forward),
            Row::Isolation => {
                let options: Vec<Option<Isolation>> = core::iter::once(None)
                    .chain(Isolation::ALL.iter().copied().map(Some))
                    .collect();
                self.isolation = step(&options, &self.isolation, forward);
            }
            Row::Commands => {
                self.command_queue = step(CommandQueue::ALL, &self.command_queue, forward);
            }
            Row::Split => {
                let options: &[Split] = if self.compete {
                    &[Split::None, Split::Divide, Split::Compete]
                } else {
                    &[Split::None, Split::Divide]
                };
                let split = step(options, &self.split, forward);
                self.set_split(split);
            }
            Row::Judge => {
                self.judge = step(&seat_options(lookups, &self.judge)?, &self.judge, forward);
            }
            Row::PlannerAgent => {
                self.planner = step(
                    &seat_options(lookups, &self.planner)?,
                    &self.planner,
                    forward,
                );
            }
            Row::IntegrateAgent => {
                self.integrate = step(
                    &seat_options(lookups, &self.integrate)?,
                    &self.integrate,
                    forward,
                );
            }
            Row::PlannerPersona => {
                self.planner_persona = step(
                    &persona_options(lookups, self.planner_persona),
                    &self.planner_persona,
                    forward,
                );
            }
            Row::IntegratePersona => {
                self.integrate_persona = step(
                    &persona_options(lookups, self.integrate_persona),
                    &self.integrate_persona,
                    forward,
                );
            }
            Row::PlanScope => {
                let options = [
                    None,
                    Some(PlanScope::Parts),
                    Some(PlanScope::Successors),
                    Some(PlanScope::Graph),
                ];
                self.plan_scope = step(&options, &self.plan_scope, forward);
            }
        }
        Ok(())
    }

    /// M2 D7, moving the split from what it is to `split`: leaving divide clears the divide
    /// columns, the parts and the plan scope; entering compete sets the fan-out to 2; leaving
    /// compete sets it to 1 and clears the judge; entering divide clears the judge. Only rows
    /// after the split change, so the focus stays on it.
    fn set_split(&mut self, split: Split) {
        let from = self.split;
        if from == split {
            return;
        }
        if from == Split::Divide {
            self.planner_persona = None;
            self.planner = None;
            self.integrate_persona = None;
            self.integrate = None;
            self.max_parts = TextField::new();
            self.parts.clear();
            self.plan_scope = None;
        }
        if split == Split::Compete {
            self.fan_out = TextField::with_text("2");
        }
        if from == Split::Compete {
            self.fan_out = TextField::with_text("1");
            self.judge = None;
        }
        if split == Split::Divide {
            self.judge = None;
        }
        self.split = split;
    }

    /// The template names to choose from: the scope's, sorted and unique, with the current name
    /// kept even when the scope lacks it.
    fn template_names(&self, lookups: &Lookups) -> Vec<String> {
        let mut names: Vec<String> = lookups
            .templates
            .iter()
            .flatten()
            .map(|template| template.name.clone())
            .collect();
        if !self.template_name.is_empty() {
            names.push(self.template_name.clone());
        }
        names.sort();
        names.dedup();
        names
    }

    /// The versions to choose from: latest, then every version of the chosen name, newest first,
    /// the current one kept even when the scope lacks it.
    fn versions(&self, lookups: &Lookups) -> Vec<Option<i32>> {
        let mut versions: Vec<i32> = lookups
            .templates
            .iter()
            .flatten()
            .filter(|template| template.name == self.template_name)
            .map(|template| template.version)
            .chain(self.template_version)
            .collect();
        versions.sort_unstable_by(|a, b| b.cmp(a));
        versions.dedup();
        core::iter::once(None)
            .chain(versions.into_iter().map(Some))
            .collect()
    }

    /// The row index of candidate `at` (or of the placeholder when there is none).
    const fn candidate_row(at: usize) -> usize {
        FIXED_ROWS + at
    }

    /// Appends the first (agent, model) pair; focus moves to it.
    ///
    /// # Errors
    /// [`AGENTS_NOT_READ`] or [`NO_AGENTS`].
    pub(crate) fn candidate_add(&mut self, lookups: &Lookups) -> Result<(), String> {
        let first = pairs_of(lookups)?.swap_remove(0);
        self.candidates.push(first);
        self.focus = Self::candidate_row(self.candidates.len() - 1);
        Ok(())
    }

    /// The focused candidate's index.
    fn candidate_at(&self) -> Result<usize, String> {
        match self.focused() {
            NodeRow::Candidate(at) => Ok(at),
            _ => Err(NO_CANDIDATE.to_owned()),
        }
    }

    /// Removes the focused candidate; focus stays on the row now there, or the last.
    ///
    /// # Errors
    /// [`NO_CANDIDATE`] off a candidate row.
    pub(crate) fn candidate_remove(&mut self) -> Result<(), String> {
        let at = self.candidate_at()?;
        self.candidates.remove(at);
        self.focus = Self::candidate_row(at.min(self.candidates.len().saturating_sub(1)));
        Ok(())
    }

    /// Moves the focused candidate one place up or down; focus follows it. At either end it
    /// stays.
    ///
    /// # Errors
    /// [`NO_CANDIDATE`] off a candidate row.
    pub(crate) fn candidate_move(&mut self, up: bool) -> Result<(), String> {
        let at = self.candidate_at()?;
        let to = if up {
            at.checked_sub(1)
        } else {
            Some(at + 1).filter(|to| *to < self.candidates.len())
        };
        if let Some(to) = to {
            self.candidates.swap(at, to);
            self.focus = Self::candidate_row(to);
        }
        Ok(())
    }

    /// Which list the four list acts work on (M2 D14): the parts on a part row or their
    /// placeholder, else the candidates.
    pub(crate) fn list_focus(&self) -> ListFocus {
        match self.current() {
            Row::Part(_) | Row::NoParts => ListFocus::Parts,
            _ => ListFocus::Candidates,
        }
    }

    /// Removes the focused list's focused entry: a part, else a candidate.
    ///
    /// # Errors
    /// [`NO_PART`] on the parts placeholder; [`NO_CANDIDATE`] off both lists.
    pub(crate) fn list_remove(&mut self) -> Result<(), String> {
        match self.list_focus() {
            ListFocus::Parts => self.part_remove(),
            ListFocus::Candidates => self.candidate_remove(),
        }
    }

    /// Moves the focused list's focused entry one place up or down: a part, else a candidate.
    ///
    /// # Errors
    /// [`NO_PART`] on the parts placeholder; [`NO_CANDIDATE`] off both lists.
    pub(crate) fn list_move(&mut self, up: bool) -> Result<(), String> {
        match self.list_focus() {
            ListFocus::Parts => self.part_move(up),
            ListFocus::Candidates => self.candidate_move(up),
        }
    }

    /// The focused part's index.
    fn part_at(&self) -> Result<usize, String> {
        match self.current() {
            Row::Part(at) => Ok(at),
            _ => Err(NO_PART.to_owned()),
        }
    }

    /// Focus on part `at`, or on the placeholder when there is no part; unchanged when the step
    /// shows no part rows.
    fn focus_part(&mut self, at: usize) {
        let row = if self.parts.is_empty() {
            Row::NoParts
        } else {
            Row::Part(at.min(self.parts.len() - 1))
        };
        if let Some(focus) = self.rows().iter().position(|each| *each == row) {
            self.focus = focus;
        }
    }

    /// Removes the focused part; focus stays on the row now there, or the last.
    ///
    /// # Errors
    /// [`NO_PART`] off a part row.
    pub(crate) fn part_remove(&mut self) -> Result<(), String> {
        let at = self.part_at()?;
        self.parts.remove(at);
        self.focus_part(at);
        Ok(())
    }

    /// Moves the focused part one place up or down; focus follows it. At either end it stays.
    ///
    /// # Errors
    /// [`NO_PART`] off a part row.
    pub(crate) fn part_move(&mut self, up: bool) -> Result<(), String> {
        let at = self.part_at()?;
        let to = if up {
            at.checked_sub(1)
        } else {
            Some(at + 1).filter(|to| *to < self.parts.len())
        };
        if let Some(to) = to {
            self.parts.swap(at, to);
            self.focus_part(to);
        }
        Ok(())
    }

    /// The part form (M2 D9): [`PartOpen::New`] a blank part, [`PartOpen::Focused`] the focused
    /// one ([`PartTarget::Edit`]). It offers the step form's own candidates as they are now,
    /// since admission refuses a part agent the step does not list.
    ///
    /// # Errors
    /// [`PARTS_ON_DIVIDE_ONLY`] for a new part off divide; [`NO_PART`] for the focused part off a
    /// part row.
    pub(crate) fn open_part(&self, open: PartOpen) -> Result<PartForm, String> {
        let candidates = self.candidates.clone();
        match open {
            PartOpen::New if self.split == Split::Divide => {
                Ok(PartForm::new(None, PartTarget::New, candidates))
            }
            PartOpen::New => Err(PARTS_ON_DIVIDE_ONLY.to_owned()),
            PartOpen::Focused => {
                let at = self.part_at()?;
                Ok(PartForm::new(
                    self.parts.get(at),
                    PartTarget::Edit(at),
                    candidates,
                ))
            }
        }
    }

    /// Keeps the part `form` built: [`PartTarget::New`] appends it, [`PartTarget::Edit`]
    /// replaces that part. Positions are renumbered `0..n` and the focus moves onto its row.
    ///
    /// # Errors
    /// What [`PartForm::build`] refuses (the key, against every other part's); [`NO_PART`] for an
    /// edit of a part the step no longer has.
    pub(crate) fn put_part(&mut self, form: &PartForm) -> Result<(), String> {
        let edited = match form.target() {
            PartTarget::New => None,
            PartTarget::Edit(at) if at < self.parts.len() => Some(at),
            PartTarget::Edit(_) => return Err(NO_PART.to_owned()),
        };
        let others: Vec<PhasePart> = self
            .parts
            .iter()
            .enumerate()
            .filter(|(at, _)| Some(*at) != edited)
            .map(|(_, part)| part.clone())
            .collect();
        let part = form.build(self.phase_id, &others)?;
        let at = match edited {
            Some(at) => {
                self.parts[at] = part;
                at
            }
            None => {
                self.parts.push(part);
                self.parts.len() - 1
            }
        };
        for (at, part) in self.parts.iter_mut().enumerate() {
            part.phase_id = self.phase_id;
            part.position = position(at);
        }
        self.focus_part(at);
        Ok(())
    }

    /// Parses and assembles the node. `base` supplies every column the form does not edit (id,
    /// graph id, position, `updated_at`), and a locked compete step's split, fan-out and judge,
    /// byte for byte (M2 D7). `lookups` tells an unchosen template with names to choose
    /// ([`TEMPLATE_REQUIRED`]) from one with none ([`NO_TEMPLATE`]).
    ///
    /// Off compete the fan-out is 1 and there is no judge; off divide there are no divide
    /// columns and no parts. The plan scope is written as the form holds it.
    ///
    /// # Errors
    /// The first refusal in row order.
    pub(crate) fn build(&self, base: &NodeBody, lookups: &Lookups) -> Result<NodeBody, String> {
        let name = text_of(&self.name);
        if name.is_empty() {
            return Err(NAME_REQUIRED.to_owned());
        }
        if self.template_name.is_empty() {
            return Err(if self.template_names(lookups).is_empty() {
                NO_TEMPLATE
            } else {
                TEMPLATE_REQUIRED
            }
            .to_owned());
        }
        let retry_limit = match text_of(&self.retry_limit).parse::<i32>() {
            Ok(limit) if limit >= 0 => limit,
            _ => return Err(RETRY_IS_A_NUMBER.to_owned()),
        };
        let verify = text_of(&self.verify_command);
        let token_budget = at_least(text_of(&self.token_budget), 1, BUDGET_IS_A_NUMBER)?;
        let deadline_seconds = at_least(text_of(&self.deadline), 1, DEADLINE_IS_A_NUMBER)?;
        let compete = self.split == Split::Compete && !self.locked;
        let fan_out = if compete {
            match text_of(&self.fan_out).parse::<i32>() {
                Ok(fan_out) if fan_out >= 2 => fan_out,
                _ => return Err(FAN_OUT_IS_A_NUMBER.to_owned()),
            }
        } else {
            1
        };
        let divide = self.split == Split::Divide;
        let max_parts = if divide {
            at_least(text_of(&self.max_parts), 1, MAX_PARTS_IS_A_NUMBER)?
        } else {
            None
        };
        let output = text_of(&self.output_kind);
        let mut node = base.clone();
        let phase = &mut node.phase;
        phase.name = name.to_owned();
        phase.template_name.clone_from(&self.template_name);
        phase.template_version = self.template_version;
        phase.persona_id = self.persona;
        phase.gate = self.gate;
        phase.gate_hard = self.gate_hard;
        phase.retry_limit = retry_limit;
        phase.isolation = self.isolation;
        phase.command_queue = self.command_queue;
        phase.verify_command = (!verify.is_empty()).then(|| verify.to_owned());
        phase.token_budget = token_budget;
        phase.input_kinds = comma_list(text_of(&self.input_kinds));
        phase.output_kind = if output.is_empty() { name } else { output }.to_owned();
        phase.deadline_seconds = deadline_seconds;
        phase.palette = self.palette;
        if !self.locked {
            let judge = self.judge.clone().filter(|_| compete);
            phase.split = self.split;
            phase.fan_out = fan_out;
            phase.judge_agent_id = judge.as_ref().map(|(agent, _)| *agent);
            phase.judge_model = judge.and_then(|(_, model)| model);
        }
        let planner = self.planner.clone().filter(|_| divide);
        let integrate = self.integrate.clone().filter(|_| divide);
        phase.planner_persona_id = self.planner_persona.filter(|_| divide);
        phase.planner_agent_id = planner.as_ref().map(|(agent, _)| *agent);
        phase.planner_model = planner.and_then(|(_, model)| model);
        phase.integrate_persona_id = self.integrate_persona.filter(|_| divide);
        phase.integrate_agent_id = integrate.as_ref().map(|(agent, _)| *agent);
        phase.integrate_model = integrate.and_then(|(_, model)| model);
        phase.max_parts = max_parts;
        phase.plan_scope = self.plan_scope;
        node.agents = self
            .candidates
            .iter()
            .enumerate()
            .map(|(at, (agent_id, model))| PhaseAgent {
                phase_id: base.phase.id,
                position: position(at),
                agent_id: *agent_id,
                model: model.clone(),
            })
            .collect();
        node.parts = if divide {
            self.parts
                .iter()
                .enumerate()
                .map(|(at, part)| PhasePart {
                    phase_id: base.phase.id,
                    position: position(at),
                    ..part.clone()
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok(node)
    }

    /// The form's title: `step research`, `new step after research` or `new step`.
    pub(crate) fn title(&self, body: &GraphBody) -> String {
        match self.target {
            NodeTarget::Edit(id) => {
                let name = step_name(body, id).unwrap_or_else(|| text_of(&self.name));
                format!("step {name}")
            }
            NodeTarget::New { after } => after.and_then(|id| step_name(body, id)).map_or_else(
                || "new step".to_owned(),
                |name| format!("new step after {name}"),
            ),
        }
    }

    /// [`layout`](Self::layout)'s lines alone.
    #[cfg(test)]
    pub(crate) fn lines(
        &self,
        base: &NodeBody,
        lookups: &Lookups,
        keys: FormKeys<'_>,
        width: u16,
        accent: Style,
        theme: &Theme,
    ) -> Vec<ratatui::text::Line<'static>> {
        self.layout(base, lookups, keys, width, accent, theme).lines
    }

    /// The form's rows `width` cells wide, the focused one being edited, and the focused row's
    /// lines among them, so a panel shorter than the form scrolls the focus into view. Read-only
    /// rows are dim. `base` is the node the form opened on: a locked compete step's split rows
    /// show its values, the ones [`build`](Self::build) keeps. `keys` names the keys the
    /// placeholder rows cite.
    pub(crate) fn layout(
        &self,
        base: &NodeBody,
        lookups: &Lookups,
        keys: FormKeys<'_>,
        width: u16,
        accent: Style,
        theme: &Theme,
    ) -> FormLines {
        let shown = self.shown();
        let views: Vec<View<'_>> = shown
            .iter()
            .map(|(row, focusable)| self.view(*row, *focusable, base, lookups, keys))
            .collect();
        let mut form = Form::new().editing(true);
        for view in &views {
            form = form.field(view.field(theme));
        }
        let current = self.current();
        let focus = shown
            .iter()
            .position(|(row, _)| *row == current)
            .unwrap_or(0);
        form.focus(focus).layout(width, accent, theme)
    }

    /// How `row` is drawn; `focusable` is `false` for a read-only row.
    fn view(
        &self,
        row: Row,
        focusable: bool,
        base: &NodeBody,
        lookups: &Lookups,
        keys: FormKeys<'_>,
    ) -> View<'_> {
        match row {
            Row::Name => View::text("name", &self.name),
            Row::Template => {
                let template = if self.template_name.is_empty() {
                    "none".to_owned()
                } else {
                    self.template_name.clone()
                };
                View::choice("template", template).help(if lookups.templates.is_none() {
                    "templates not read yet; the current name is kept"
                } else {
                    "the prompt template this step runs"
                })
            }
            Row::Version => View::choice(
                "version",
                self.template_version
                    .map_or_else(|| "latest".to_owned(), |version| format!("v{version}")),
            )
            .help("latest follows every new version"),
            Row::Persona => View::choice("persona", persona_word(self.persona, lookups)),
            Row::Gate => View::choice("gate", label::gate(self.gate)),
            Row::HardGate => View::toggle("hard gate", self.gate_hard),
            Row::Retry => View::text("retry limit", &self.retry_limit),
            Row::Isolation => View::choice(
                "isolation",
                self.isolation.map_or("project default", label::isolation),
            ),
            Row::Commands => View::choice("commands", label::command_queue(self.command_queue)),
            Row::Verify => View::text("verify", &self.verify_command).help("empty for none"),
            Row::Budget => View::text("token budget", &self.token_budget)
                .help("empty for the project's budget"),
            Row::Inputs => {
                View::text("inputs", &self.input_kinds).help("document kinds, comma separated")
            }
            Row::Output => View::text("output", &self.output_kind).help("empty for the name"),
            Row::Candidate(at) => {
                let (agent, model) = self.candidates.get(at).cloned().unwrap_or_default();
                View::choice(
                    format!("agent {}", at + 1),
                    pair_word(agent, &model, lookups),
                )
                .help("agent and model, tried in this order")
            }
            Row::NoCandidates => View::read_only("agents", no_candidates(keys.add)),
            Row::Deadline => View::text("deadline", &self.deadline)
                .help("seconds; empty for the project's deadline"),
            Row::Palette => {
                View::toggle("palette", self.palette).help("a planner places it; it has no links")
            }
            Row::Split if focusable => {
                View::choice("split", split_word(self.split)).help(if self.compete {
                    SPLIT_HELP_ON
                } else {
                    SPLIT_HELP_OFF
                })
            }
            Row::Split => View::read_only("split", COMPETE_LOCKED).dim(),
            Row::FanOut if focusable => {
                View::text("fan-out", &self.fan_out).help("agents that compete, 2 or more")
            }
            Row::FanOut => View::read_only("fan-out", base.phase.fan_out.to_string()).dim(),
            Row::Judge if focusable => {
                View::choice("judge", seat_word(&self.judge, "project default", lookups))
                    .help("picks the winner; project default asks the project's judge, else you")
            }
            Row::Judge => {
                let phase = &base.phase;
                let judge = phase
                    .judge_agent_id
                    .map(|agent| (agent, phase.judge_model.clone()));
                View::read_only("judge", seat_word(&judge, "project default", lookups)).dim()
            }
            Row::PlannerPersona => {
                View::choice("planner", persona_word(self.planner_persona, lookups))
                    .help("the persona that plans the parts")
            }
            Row::PlannerAgent => {
                View::choice("planner agent", seat_word(&self.planner, "none", lookups))
                    .help("an agent and model, or none")
            }
            Row::IntegratePersona => {
                View::choice("integrate", persona_word(self.integrate_persona, lookups))
                    .help("the persona that merges the parts")
            }
            Row::IntegrateAgent => View::choice(
                "integrate agent",
                seat_word(&self.integrate, "none", lookups),
            )
            .help("an agent and model, or none"),
            Row::MaxParts => {
                View::text("max parts", &self.max_parts).help("empty for no cap, else at least 1")
            }
            Row::PlanScope if focusable => {
                View::choice("plan scope", plan_scope_word(self.plan_scope))
                    .help("what the planner may plan")
            }
            Row::PlanScope => View::read_only("plan scope", plan_scope_word(self.plan_scope)).dim(),
            Row::Part(at) => {
                let words = self.parts.get(at).map_or_else(String::new, |part| {
                    if part.title.is_empty() {
                        part.key.clone()
                    } else {
                        format!("{} \u{b7} {}", part.key, part.title)
                    }
                });
                let view = View::read_only(format!("part {}", at + 1), words);
                match keys.open {
                    Some(open) => view.help(format!("{open} edits it")),
                    None => view,
                }
            }
            Row::NoParts => View::read_only("parts", no_parts(keys.add)),
        }
    }
}

/// One drawn row of the node form: label, value, help and whether it is read-only (dim). No
/// `Debug`: a text row holds what was typed (H-7).
struct View<'f> {
    /// The label column's words.
    label: Cow<'static, str>,
    /// The value column.
    value: Shown<'f>,
    /// Shown under the row while it has the focus.
    help: Option<Cow<'static, str>>,
    /// A read-only row: `theme.dim`.
    dim: bool,
}

/// A [`View`]'s value, owned where the form computes it. No `Debug`, as [`View`].
enum Shown<'f> {
    /// A text field of the form.
    Text(&'f TextField),
    /// `● on` / `○ off`.
    Toggle(bool),
    /// `‹ word ›`.
    Choice(String),
    /// Plain words.
    ReadOnly(String),
}

impl<'f> View<'f> {
    /// A row with no help, not dim.
    fn new(label: impl Into<Cow<'static, str>>, value: Shown<'f>) -> Self {
        Self {
            label: label.into(),
            value,
            help: None,
            dim: false,
        }
    }

    /// A text row.
    fn text(label: &'static str, field: &'f TextField) -> Self {
        Self::new(label, Shown::Text(field))
    }

    /// A toggle row.
    fn toggle(label: &'static str, on: bool) -> Self {
        Self::new(label, Shown::Toggle(on))
    }

    /// A choice row showing `word`.
    fn choice(label: impl Into<Cow<'static, str>>, word: impl Into<String>) -> Self {
        Self::new(label, Shown::Choice(word.into()))
    }

    /// A row of plain words.
    fn read_only(label: impl Into<Cow<'static, str>>, words: impl Into<String>) -> Self {
        Self::new(label, Shown::ReadOnly(words.into()))
    }

    /// The help shown under the row while it has the focus.
    fn help(mut self, help: impl Into<Cow<'static, str>>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Drawn `theme.dim`: a read-only row.
    const fn dim(mut self) -> Self {
        self.dim = true;
        self
    }

    /// The row as a kit form field.
    fn field(&self, theme: &Theme) -> Field<'_> {
        let value = match &self.value {
            Shown::Text(field) => Value::Text(field),
            Shown::Toggle(on) => Value::Toggle(*on),
            Shown::Choice(word) => Value::Choice(word),
            Shown::ReadOnly(words) => Value::ReadOnly(Cow::Borrowed(words)),
        };
        let field = Field::new(&self.label, value);
        let field = match &self.help {
            Some(help) => field.help(help.as_ref()),
            None => field,
        };
        if self.dim {
            field.style(theme.dim)
        } else {
            field
        }
    }
}

/// A split in words.
const fn split_word(split: Split) -> &'static str {
    match split {
        Split::None => "none",
        Split::Divide => "divide",
        Split::Compete => "compete",
    }
}

/// What a planner node may plan, in words; `none` for none.
const fn plan_scope_word(scope: Option<PlanScope>) -> &'static str {
    match scope {
        None => "none",
        Some(PlanScope::Parts) => "its parts",
        Some(PlanScope::Successors) => "its successors",
        Some(PlanScope::Graph) => "the whole graph",
    }
}

/// A seat in words: `claude · opus`, the agent alone with no model, `none` for none.
fn seat_word(seat: &Option<Seat>, none: &str, lookups: &Lookups) -> String {
    seat.as_ref().map_or_else(
        || none.to_owned(),
        |(agent, model)| pair_word(*agent, model.as_deref().unwrap_or(""), lookups),
    )
}

/// The seats to choose from: none, every (agent, model) pair (an empty model is `None`), then
/// `current` when the pairs lack it.
///
/// # Errors
/// [`AGENTS_NOT_READ`] while the agents' read has not answered.
fn seat_options(lookups: &Lookups, current: &Option<Seat>) -> Result<Vec<Option<Seat>>, String> {
    let agents = lookups
        .agents
        .as_deref()
        .ok_or_else(|| AGENTS_NOT_READ.to_owned())?;
    let mut options: Vec<Option<Seat>> = core::iter::once(None)
        .chain(
            agent_pairs(agents)
                .into_iter()
                .map(|(agent, model)| Some((agent, (!model.is_empty()).then_some(model)))),
        )
        .collect();
    if !options.contains(current) {
        options.push(current.clone());
    }
    Ok(options)
}

/// An optional whole number as a text row holds it: empty for `None`.
fn number_text(number: Option<i32>) -> String {
    number.map_or_else(String::new, |number| number.to_string())
}

/// `text` as an optional whole number of at least `min`: empty is `None`; anything else that is
/// not such a number is `refusal`.
fn at_least(text: &str, min: i32, refusal: &str) -> Result<Option<i32>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<i32>() {
        Ok(number) if number >= min => Ok(Some(number)),
        _ => Err(refusal.to_owned()),
    }
}

/// A list index as a stored `position`.
fn position(at: usize) -> i32 {
    i32::try_from(at).unwrap_or(i32::MAX)
}

/// What a text field holds, trimmed.
pub(super) fn text_of(field: &TextField) -> &str {
    field.text().unwrap_or_default().trim()
}

/// A comma-separated row as `kinds.rs` reads `input_kinds`: split on `,`, each part trimmed,
/// empty parts dropped, order kept, no de-duplication.
pub(super) fn comma_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// One step from `current` through `options`, wrapping; from a value the options lack, forward
/// goes to the first and back to the last.
pub(super) fn step<T: Clone + PartialEq>(options: &[T], current: &T, forward: bool) -> T {
    let len = options.len();
    let next = match options.iter().position(|option| option == current) {
        Some(at) if forward => (at + 1) % len,
        Some(at) => (at + len - 1) % len,
        None if forward => 0,
        None => len.saturating_sub(1),
    };
    options
        .get(next)
        .cloned()
        .unwrap_or_else(|| current.clone())
}

/// The (agent, model) pairs to choose from.
fn pairs_of(lookups: &Lookups) -> Result<Vec<(AgentId, String)>, String> {
    let agents = lookups
        .agents
        .as_deref()
        .ok_or_else(|| AGENTS_NOT_READ.to_owned())?;
    let pairs = agent_pairs(agents);
    if pairs.is_empty() {
        return Err(NO_AGENTS.to_owned());
    }
    Ok(pairs)
}

/// Every (agent, model) pair, agents in reply order, models in `agent.models` order; an agent
/// with no models gives `(agent, default_model or "")`.
pub(crate) fn agent_pairs(agents: &[AgentSummary]) -> Vec<(AgentId, String)> {
    agents
        .iter()
        .flat_map(|summary| {
            let agent = &summary.agent;
            if agent.models.is_empty() {
                vec![(agent.id, agent.default_model.clone().unwrap_or_default())]
            } else {
                agent
                    .models
                    .iter()
                    .map(|model| (agent.id, model.clone()))
                    .collect()
            }
        })
        .collect()
}

/// An agent by name, or its id when the agents are unread or lack it.
fn agent_word(agent: AgentId, lookups: &Lookups) -> String {
    lookups
        .agents
        .iter()
        .flatten()
        .find(|summary| summary.agent.id == agent)
        .map_or_else(|| agent.to_string(), |summary| summary.agent.name.clone())
}

/// A candidate: `claude · opus`, or the agent alone when the model is empty.
pub(super) fn pair_word(agent: AgentId, model: &str, lookups: &Lookups) -> String {
    let agent = agent_word(agent, lookups);
    if model.is_empty() {
        agent
    } else {
        format!("{agent} \u{b7} {model}")
    }
}

/// A persona by name, its id when the registry lacks it, `none` for none.
pub(super) fn persona_word(persona: Option<PersonaId>, lookups: &Lookups) -> String {
    persona.map_or_else(
        || "none".to_owned(),
        |id| {
            lookups
                .personas
                .iter()
                .find(|persona| persona.id == id)
                .map_or_else(|| id.to_string(), |persona| persona.name.clone())
        },
    )
}

/// The personas to choose from: none, the registry in its order, then `current` when the
/// registry lacks it.
pub(super) fn persona_options(
    lookups: &Lookups,
    current: Option<PersonaId>,
) -> Vec<Option<PersonaId>> {
    let mut personas: Vec<Option<PersonaId>> = core::iter::once(None)
        .chain(lookups.personas.iter().map(|persona| Some(persona.id)))
        .collect();
    if !personas.contains(&current) {
        personas.push(current);
    }
    personas
}

#[cfg(test)]
pub(super) mod tests;
