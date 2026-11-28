//! Tests of `node_form`.
#![cfg(test)]

use chrono::{DateTime, Utc};
use crossterm::event::{KeyCode, KeyModifiers};
use htui_core::fixtures::ids;
use htui_core::model::{
    GraphScope, ProjectId, PromptTemplate, PromptTemplateId, StepGraph, StepGraphId,
    SubgraphSource, UserId,
};
use htui_core::seed::{KINDS, phase_row};
use ratatui::style::Color;
use ratatui::text::Line;

use super::*;
use crate::catalogue::PersonaSummary;

// M1's fixed rows by index (B3): unchanged, so M1's drivers reach the same rows.
const TEMPLATE: usize = 1;
const VERSION: usize = 2;
const PERSONA: usize = 3;
const GATE: usize = 4;
const HARD_GATE: usize = 5;
const RETRY: usize = 6;
const ISOLATION: usize = 7;
const COMMANDS: usize = 8;
const VERIFY: usize = 9;
const BUDGET: usize = 10;
const INPUTS: usize = 11;
const OUTPUT: usize = 12;

pub(crate) fn accent() -> Style {
    Style::new().fg(Color::Magenta)
}

/// The candidate-add and part-open keys' labels as the compiled keys write them.
const KEYS: FormKeys<'static> = FormKeys {
    add: Some("Alt+n"),
    open: Some("Alt+e"),
};

pub(crate) fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_788_393_600, 0).expect("a valid instant")
}

/// The lines as text, trailing blanks dropped.
pub(crate) fn text(lines: &[Line<'_>]) -> String {
    lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The analysis graph's seeded `research` node, no candidates; the same ids on every call.
fn research() -> NodeBody {
    let id = PhaseId::from_uuid(uuid::Uuid::from_u128(0x0141_0001));
    let graph = StepGraphId::from_uuid(uuid::Uuid::from_u128(0x0141_0002));
    NodeBody {
        phase: phase_row(id, graph, 0, &KINDS[0].phases[0], now()),
        agents: Vec::new(),
        parts: Vec::new(),
    }
}

fn summary(id: AgentId, name: &str, models: &[&str], default: Option<&str>) -> AgentSummary {
    let mut agent = htui_core::model::agent::seed_rows(now())
        .into_iter()
        .next()
        .expect("a seeded agent");
    agent.id = id;
    agent.name = name.to_owned();
    agent.models = models.iter().map(|model| (*model).to_owned()).collect();
    agent.default_model = default.map(str::to_owned);
    AgentSummary {
        agent,
        on_box: None,
        user_off: false,
    }
}

fn template(name: &str, version: i32) -> PromptTemplate {
    PromptTemplate {
        id: PromptTemplateId::new(),
        project_id: ProjectId::new(),
        name: name.to_owned(),
        version,
        body: String::new(),
        created_by: UserId::new(),
        created_at: now(),
        updated_at: now(),
    }
}

/// Two personas, two agents (claude with two models, agy with a default only) and the
/// templates plan v1, research v1 and v2, verdict v1.
pub(crate) fn lookups() -> Lookups {
    Lookups {
        personas: vec![
            PersonaSummary {
                id: ids::PERSONA_REVIEWER,
                name: "reviewer".to_owned(),
            },
            PersonaSummary {
                id: ids::PERSONA_ARCHITECT,
                name: "architect".to_owned(),
            },
        ],
        agents: Some(vec![
            summary(
                ids::AGENT_CLAUDE,
                "claude",
                &["opus", "sonnet"],
                Some("opus"),
            ),
            summary(ids::AGENT_AGY, "agy", &[], Some("gemini")),
        ]),
        templates: Some(vec![
            template("verdict", 1),
            template("research", 1),
            template("plan", 1),
            template("research", 2),
        ]),
    }
}

fn candidate(node: &NodeBody, position: i32, agent: AgentId, model: &str) -> PhaseAgent {
    PhaseAgent {
        phase_id: node.phase.id,
        position,
        agent_id: agent,
        model: model.to_owned(),
    }
}

/// `research` with persona `reviewer` and two candidates.
fn research_bound() -> NodeBody {
    let mut node = research();
    node.phase.persona_id = Some(ids::PERSONA_REVIEWER);
    node.agents = vec![
        candidate(&node, 0, ids::AGENT_CLAUDE, "sonnet"),
        candidate(&node, 1, ids::AGENT_AGY, "gemini"),
    ];
    node
}

fn part(node: &NodeBody, position: i32, key: &str, title: &str) -> PhasePart {
    PhasePart {
        phase_id: node.phase.id,
        position,
        key: key.to_owned(),
        title: title.to_owned(),
        brief: String::new(),
        owned_paths: Vec::new(),
        acceptance: None,
        agent_id: None,
        model: None,
        persona_id: None,
    }
}

/// `research_bound` as a store-valid divide step: planner `architect` on `claude · opus`,
/// integrate `reviewer` on `agy` (no model), at most 4 parts, plan scope parts, the parts
/// `ui · UI` and `store · Store`, a 600 s deadline.
fn research_divide() -> NodeBody {
    let mut node = research_bound();
    let phase = &mut node.phase;
    phase.split = Split::Divide;
    phase.deadline_seconds = Some(600);
    phase.plan_scope = Some(PlanScope::Parts);
    phase.planner_persona_id = Some(ids::PERSONA_ARCHITECT);
    phase.planner_agent_id = Some(ids::AGENT_CLAUDE);
    phase.planner_model = Some("opus".to_owned());
    phase.integrate_persona_id = Some(ids::PERSONA_REVIEWER);
    phase.integrate_agent_id = Some(ids::AGENT_AGY);
    phase.integrate_model = None;
    phase.max_parts = Some(4);
    node.parts = vec![part(&node, 0, "ui", "UI"), part(&node, 1, "store", "Store")];
    node
}

/// `research_bound` as a compete step: fan-out 3, judged by `judge`.
fn research_compete(judge: (AgentId, &str)) -> NodeBody {
    let mut node = research_bound();
    node.phase.split = Split::Compete;
    node.phase.fan_out = 3;
    node.phase.judge_agent_id = Some(judge.0);
    node.phase.judge_model = Some(judge.1.to_owned());
    node
}

/// The form on `node` with the compete switch `compete`.
fn open(node: &NodeBody, compete: bool) -> NodeForm {
    NodeForm::new(node, NodeTarget::Edit(node.phase.id), compete)
}

/// The form on `node` with the compete switch off.
fn edit(node: &NodeBody) -> NodeForm {
    open(node, false)
}

fn focus(form: &mut NodeForm, row: usize) {
    form.focus = row;
}

/// Focuses `row`, which must take the focus.
fn focus_on(form: &mut NodeForm, row: Row) {
    form.focus = form
        .rows()
        .iter()
        .position(|each| *each == row)
        .unwrap_or_else(|| panic!("{row:?} takes the focus"));
}

/// Replaces what the focused text row holds by typing `text` into it.
fn retype(form: &mut NodeForm, text: &str) {
    for _ in 0..64 {
        let key = KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(form.on_text_key(key), FieldOutcome::Consumed);
    }
    for c in text.chars() {
        let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(form.on_text_key(key), FieldOutcome::Consumed);
    }
}

/// Replaces what text row `row` holds by typing `text` into it.
fn set_text(form: &mut NodeForm, row: usize, text: &str) {
    focus(form, row);
    retype(form, text);
}

/// Replaces what text row `row` holds by typing `text` into it.
fn set_row_text(form: &mut NodeForm, row: Row, text: &str) {
    focus_on(form, row);
    retype(form, text);
}

/// The node `form` builds over `research()`'s columns.
fn built(form: &NodeForm) -> Result<NodeBody, String> {
    form.build(&research(), &lookups())
}

fn cycle_at(form: &mut NodeForm, row: usize, lookups: &Lookups) {
    focus(form, row);
    form.cycle(true, lookups).expect("a choice row cycles");
}

#[test]
fn the_form_prefills_every_m1_field_from_the_node() {
    let mut node = research_bound();
    node.phase.gate = Gate::OnFailure;
    node.phase.gate_hard = true;
    node.phase.retry_limit = 3;
    node.phase.isolation = Some(Isolation::Copy);
    node.phase.command_queue = CommandQueue::Always;
    node.phase.verify_command = Some("cargo test".to_owned());
    node.phase.token_budget = Some(5000);
    node.phase.input_kinds = vec!["plan".to_owned(), "notes".to_owned()];
    node.phase.output_kind = "findings".to_owned();
    node.phase.template_version = Some(2);
    let form = edit(&node);
    assert_eq!(form.target(), NodeTarget::Edit(node.phase.id));
    assert_eq!(form.focused(), NodeRow::Text, "the name has the focus");
    assert_eq!(form.name.text(), Some("research"));
    assert_eq!(form.retry_limit.text(), Some("3"));
    assert_eq!(form.verify_command.text(), Some("cargo test"));
    assert_eq!(form.token_budget.text(), Some("5000"));
    assert_eq!(form.input_kinds.text(), Some("plan, notes"));
    assert_eq!(form.output_kind.text(), Some("findings"));
    assert_eq!(form.template_name, "research");
    assert_eq!(form.template_version, Some(2));
    assert_eq!(form.persona, Some(ids::PERSONA_REVIEWER));
    assert_eq!(form.gate, Gate::OnFailure);
    assert!(form.gate_hard);
    assert_eq!(form.isolation, Some(Isolation::Copy));
    assert_eq!(form.command_queue, CommandQueue::Always);
    assert_eq!(
        form.candidates,
        [
            (ids::AGENT_CLAUDE, "sonnet".to_owned()),
            (ids::AGENT_AGY, "gemini".to_owned()),
        ]
    );
    // Untouched, the form writes back exactly what it opened on.
    assert_eq!(form.build(&node, &lookups()), Ok(node));

    // M2: the deadline, the palette, the split and the split's columns prefill too.
    let mut node = research_divide();
    node.phase.palette = true;
    let form = edit(&node);
    assert_eq!(form.deadline.text(), Some("600"));
    assert!(form.palette);
    assert_eq!(form.split, Split::Divide);
    assert_eq!(form.fan_out.text(), Some("1"));
    assert_eq!(form.judge, None);
    assert_eq!(form.planner_persona, Some(ids::PERSONA_ARCHITECT));
    assert_eq!(
        form.planner,
        Some((ids::AGENT_CLAUDE, Some("opus".to_owned())))
    );
    assert_eq!(form.integrate_persona, Some(ids::PERSONA_REVIEWER));
    assert_eq!(form.integrate, Some((ids::AGENT_AGY, None)));
    assert_eq!(form.max_parts.text(), Some("4"));
    assert_eq!(form.plan_scope, Some(PlanScope::Parts));
    assert_eq!(form.parts, node.parts);
    let compete = research_compete((ids::AGENT_AGY, "gemini"));
    let form = open(&compete, true);
    assert_eq!(form.fan_out.text(), Some("3"));
    assert_eq!(
        form.judge,
        Some((ids::AGENT_AGY, Some("gemini".to_owned())))
    );
    assert_eq!(form.deadline.text(), Some(""), "no deadline: empty");

    // Untouched, a divide step with parts and a compete step with a judge build back as
    // they are, the switch on or off.
    for node in [research_divide(), compete] {
        for switch in [false, true] {
            assert_eq!(
                open(&node, switch).build(&node, &lookups()),
                Ok(node.clone()),
                "{:?}, switch {switch}",
                node.phase.split
            );
        }
    }
}

#[test]
fn the_parts_prefill_in_position_order() {
    let mut node = research_divide();
    node.parts.reverse();
    let form = edit(&node);
    let keys: Vec<&str> = form.parts.iter().map(|part| part.key.as_str()).collect();
    assert_eq!(keys, ["ui", "store"]);
}

#[test]
fn build_writes_every_m1_field_and_keeps_the_m2_fields_it_opened_with() {
    let lookups = lookups();
    let mut base = research();
    base.phase.position = 4;
    base.phase.split = Split::Divide;
    base.phase.plan_scope = Some(PlanScope::Parts);
    base.phase.planner_persona_id = Some(ids::PERSONA_ARCHITECT);
    base.phase.planner_agent_id = Some(ids::AGENT_CLAUDE);
    base.phase.planner_model = Some("opus".to_owned());
    base.phase.integrate_persona_id = Some(ids::PERSONA_REVIEWER);
    base.phase.integrate_agent_id = Some(ids::AGENT_AGY);
    base.phase.integrate_model = Some("gemini".to_owned());
    base.phase.max_parts = Some(3);
    base.phase.deadline_seconds = Some(600);
    base.parts = vec![part(&base, 0, "ui", "UI")];

    let mut form = edit(&base);
    set_text(&mut form, NAME, "  dig  ");
    cycle_at(&mut form, TEMPLATE, &lookups); // research → verdict
    cycle_at(&mut form, VERSION, &lookups); // latest → v1
    cycle_at(&mut form, PERSONA, &lookups); // none → reviewer
    cycle_at(&mut form, GATE, &lookups); // always → on failure
    cycle_at(&mut form, HARD_GATE, &lookups);
    set_text(&mut form, RETRY, "2");
    cycle_at(&mut form, ISOLATION, &lookups); // project default → worktree
    cycle_at(&mut form, COMMANDS, &lookups); // fan-out only → always
    set_text(&mut form, VERIFY, "make check");
    set_text(&mut form, BUDGET, "1200");
    set_text(&mut form, INPUTS, "plan");
    set_text(&mut form, OUTPUT, "dig");
    form.candidate_add(&lookups).expect("agents read");
    let node = form.build(&base, &lookups).expect("a valid form");

    let mut want = base.clone();
    want.phase.name = "dig".to_owned();
    want.phase.template_name = "verdict".to_owned();
    want.phase.template_version = Some(1);
    want.phase.persona_id = Some(ids::PERSONA_REVIEWER);
    want.phase.gate = Gate::OnFailure;
    want.phase.gate_hard = true;
    want.phase.retry_limit = 2;
    want.phase.isolation = Some(Isolation::Worktree);
    want.phase.command_queue = CommandQueue::Always;
    want.phase.verify_command = Some("make check".to_owned());
    want.phase.token_budget = Some(1200);
    want.phase.input_kinds = vec!["plan".to_owned()];
    want.phase.output_kind = "dig".to_owned();
    want.agents = vec![candidate(&base, 0, ids::AGENT_CLAUDE, "opus")];
    assert_eq!(node, want);
}

/// MOD-143 T5 (F3): the form edits no subgraph column, so a build keeps both as the node
/// opened with them.
#[test]
fn build_keeps_the_subgraph_columns() {
    let lookups = lookups();
    let mut base = research();
    base.phase.subgraph_graph_id = Some(StepGraphId::new());
    base.phase.subgraph_source = Some(SubgraphSource::Planner);
    let mut form = edit(&base);
    set_text(&mut form, NAME, "dig");
    let node = form.build(&base, &lookups).expect("a valid form");
    assert_eq!(node.phase.subgraph_graph_id, base.phase.subgraph_graph_id);
    assert_eq!(node.phase.subgraph_source, Some(SubgraphSource::Planner));
    let mut want = base.clone();
    want.phase.name = "dig".to_owned();
    assert_eq!(node, want);
}

#[test]
fn an_empty_name_is_refused() {
    let mut form = edit(&research());
    set_text(&mut form, NAME, "   ");
    assert_eq!(built(&form), Err(NAME_REQUIRED.to_owned()));
}

#[test]
fn retry_limit_is_a_whole_number_0_or_more() {
    for (typed, want) in [
        ("0", Ok(0)),
        (" 4 ", Ok(4)),
        ("", Err(RETRY_IS_A_NUMBER.to_owned())),
        ("-1", Err(RETRY_IS_A_NUMBER.to_owned())),
        ("two", Err(RETRY_IS_A_NUMBER.to_owned())),
    ] {
        let mut form = edit(&research());
        set_text(&mut form, RETRY, typed);
        assert_eq!(
            built(&form).map(|node| node.phase.retry_limit),
            want,
            "{typed:?}"
        );
    }
}

#[test]
fn token_budget_empty_is_none_and_below_1_is_refused() {
    for (typed, want) in [
        ("", Ok(None)),
        ("  ", Ok(None)),
        ("1", Ok(Some(1))),
        ("0", Err(BUDGET_IS_A_NUMBER.to_owned())),
        ("-5", Err(BUDGET_IS_A_NUMBER.to_owned())),
        ("lots", Err(BUDGET_IS_A_NUMBER.to_owned())),
    ] {
        let mut form = edit(&research());
        set_text(&mut form, BUDGET, typed);
        assert_eq!(
            built(&form).map(|node| node.phase.token_budget),
            want,
            "{typed:?}"
        );
    }
}

#[test]
fn verify_empty_is_none() {
    let mut form = edit(&research());
    set_text(&mut form, VERIFY, "   ");
    assert_eq!(built(&form).map(|node| node.phase.verify_command), Ok(None));
    set_text(&mut form, VERIFY, " cargo test ");
    assert_eq!(
        built(&form).map(|node| node.phase.verify_command),
        Ok(Some("cargo test".to_owned()))
    );
}

#[test]
fn inputs_split_on_commas_trimmed_in_order() {
    let mut form = edit(&research());
    set_text(&mut form, INPUTS, " plan, ,review ,notes,plan,");
    assert_eq!(
        built(&form).map(|node| node.phase.input_kinds),
        Ok(vec![
            "plan".to_owned(),
            "review".to_owned(),
            "notes".to_owned(),
            "plan".to_owned(),
        ])
    );
    set_text(&mut form, INPUTS, "");
    assert_eq!(
        built(&form).map(|node| node.phase.input_kinds),
        Ok(Vec::new())
    );
}

#[test]
fn output_empty_is_the_name() {
    let mut form = edit(&research());
    set_text(&mut form, NAME, " survey ");
    set_text(&mut form, OUTPUT, "  ");
    assert_eq!(
        built(&form).map(|node| node.phase.output_kind),
        Ok("survey".to_owned())
    );
}

#[test]
fn template_cycles_through_the_scope_templates_and_keeps_an_unknown_current() {
    let lookups = lookups();
    let mut form = edit(&research());
    focus(&mut form, TEMPLATE);
    assert_eq!(form.focused(), NodeRow::Choice);
    let mut seen = Vec::new();
    for _ in 0..3 {
        form.cycle(true, &lookups).expect("names to choose");
        seen.push(form.template_name.clone());
    }
    assert_eq!(
        seen,
        ["verdict", "plan", "research"],
        "sorted, unique, wrapping"
    );
    form.cycle(false, &lookups).expect("names to choose");
    assert_eq!(form.template_name, "plan");

    // A name the scope lacks stays a choice while it is the current one.
    let mut node = research();
    node.phase.template_name = "legacy".to_owned();
    let mut form = edit(&node);
    focus(&mut form, TEMPLATE);
    assert!(
        text(&form.lines(&node, &lookups, KEYS, 56, accent(), &Theme::default()))
            .contains("legacy")
    );
    form.cycle(false, &lookups).expect("names to choose");
    assert_eq!(
        form.template_name, "verdict",
        "legacy sorts first, back wraps"
    );
    let mut form = edit(&node);
    focus(&mut form, TEMPLATE);
    form.cycle(true, &lookups).expect("names to choose");
    assert_eq!(form.template_name, "plan");

    // Nothing to choose and nothing chosen.
    let mut node = research();
    node.phase.template_name = String::new();
    let empty = Lookups {
        templates: Some(Vec::new()),
        ..lookups.clone()
    };
    let mut form = edit(&node);
    focus(&mut form, TEMPLATE);
    assert_eq!(form.cycle(true, &empty), Err(NO_TEMPLATE.to_owned()));
    assert_eq!(
        form.cycle(true, &Lookups::default()),
        Err(NO_TEMPLATE.to_owned())
    );
    assert_eq!(form.build(&node, &empty), Err(NO_TEMPLATE.to_owned()));
    assert_eq!(
        form.build(&node, &Lookups::default()),
        Err(NO_TEMPLATE.to_owned())
    );
    // Names to choose, none chosen: choose one, not "add one".
    assert_eq!(built(&form), Err(TEMPLATE_REQUIRED.to_owned()));
}

#[test]
fn version_resets_to_latest_when_the_template_changes() {
    let lookups = lookups();
    let mut form = edit(&research());
    focus(&mut form, VERSION);
    let mut seen = Vec::new();
    for _ in 0..3 {
        form.cycle(true, &lookups).expect("versions to choose");
        seen.push(form.template_version);
    }
    assert_eq!(
        seen,
        [Some(2), Some(1), None],
        "latest, then descending, wrapping"
    );
    form.cycle(false, &lookups).expect("versions to choose");
    assert_eq!(form.template_version, Some(1));

    cycle_at(&mut form, TEMPLATE, &lookups);
    assert_eq!(form.template_name, "verdict");
    assert_eq!(form.template_version, None, "a new name starts at latest");
}

#[test]
fn persona_cycles_none_then_the_registry_and_shows_an_unknown_id() {
    let lookups = lookups();
    let mut form = edit(&research());
    focus(&mut form, PERSONA);
    let mut seen = Vec::new();
    for _ in 0..3 {
        form.cycle(true, &lookups).expect("a choice");
        seen.push(form.persona);
    }
    assert_eq!(
        seen,
        [
            Some(ids::PERSONA_REVIEWER),
            Some(ids::PERSONA_ARCHITECT),
            None
        ]
    );

    let unknown = PersonaId::new();
    let mut node = research();
    node.phase.persona_id = Some(unknown);
    let mut form = edit(&node);
    let shown = text(&form.lines(&node, &lookups, KEYS, 80, accent(), &Theme::default()));
    assert!(shown.contains(&unknown.to_string()), "{shown}");
    focus(&mut form, PERSONA);
    form.cycle(true, &lookups).expect("a choice");
    assert_eq!(
        form.persona, None,
        "the unknown id sits last; forward wraps to none"
    );
}

#[test]
fn gate_cycles_and_hard_gate_toggles() {
    let lookups = lookups();
    let mut form = edit(&research());
    focus(&mut form, GATE);
    let mut seen = Vec::new();
    for _ in 0..3 {
        form.cycle(true, &lookups).expect("a choice");
        seen.push(form.gate);
    }
    assert_eq!(seen, [Gate::OnFailure, Gate::Never, Gate::Always]);
    focus(&mut form, HARD_GATE);
    assert_eq!(form.focused(), NodeRow::Toggle);
    form.cycle(true, &lookups).expect("a toggle");
    assert!(form.gate_hard);
    form.cycle(false, &lookups).expect("a toggle");
    assert!(!form.gate_hard);
}

#[test]
fn isolation_cycles_project_default_then_the_four() {
    let lookups = lookups();
    let mut form = edit(&research());
    focus(&mut form, ISOLATION);
    let mut seen = Vec::new();
    for _ in 0..5 {
        form.cycle(true, &lookups).expect("a choice");
        seen.push(form.isolation);
    }
    assert_eq!(
        seen,
        [
            Some(Isolation::Worktree),
            Some(Isolation::Copy),
            Some(Isolation::SharedSerialized),
            Some(Isolation::Local),
            None,
        ]
    );
}

#[test]
fn commands_cycles_the_three() {
    let lookups = lookups();
    let mut form = edit(&research());
    focus(&mut form, COMMANDS);
    let mut seen = Vec::new();
    for _ in 0..3 {
        form.cycle(true, &lookups).expect("a choice");
        seen.push(form.command_queue);
    }
    assert_eq!(
        seen,
        [
            CommandQueue::Always,
            CommandQueue::Off,
            CommandQueue::FanOutOnly
        ]
    );
}

#[test]
fn candidates_add_remove_and_move_renumber_positions() {
    let lookups = lookups();
    let node = research();
    let mut form = edit(&node);
    assert_eq!(form.candidates.len(), 0);
    form.candidate_add(&lookups).expect("agents read");
    assert_eq!(form.focused(), NodeRow::Candidate(0));
    form.candidate_add(&lookups).expect("agents read");
    assert_eq!(
        form.focused(),
        NodeRow::Candidate(1),
        "focus moves to the new one"
    );
    form.cycle(false, &lookups).expect("pairs to choose"); // claude · opus → agy · gemini
    form.candidate_move(true).expect("a candidate row");
    assert_eq!(
        form.focused(),
        NodeRow::Candidate(0),
        "focus follows the move"
    );
    assert_eq!(
        built(&form).map(|node| node.agents),
        Ok(vec![
            candidate(&node, 0, ids::AGENT_AGY, "gemini"),
            candidate(&node, 1, ids::AGENT_CLAUDE, "opus"),
        ])
    );
    form.candidate_move(true).expect("the top stays put");
    assert_eq!(form.focused(), NodeRow::Candidate(0));
    form.candidate_remove().expect("a candidate row");
    assert_eq!(
        built(&form).map(|node| node.agents),
        Ok(vec![candidate(&node, 0, ids::AGENT_CLAUDE, "opus")])
    );
    form.candidate_remove().expect("a candidate row");
    assert_eq!(form.focused(), NodeRow::NoCandidates);
    assert_eq!(built(&form).map(|node| node.agents), Ok(Vec::new()));
}

#[test]
fn a_candidate_cycles_through_every_agent_model_pair() {
    let lookups = lookups();
    let pairs = agent_pairs(lookups.agents.as_deref().expect("agents"));
    assert_eq!(
        pairs,
        [
            (ids::AGENT_CLAUDE, "opus".to_owned()),
            (ids::AGENT_CLAUDE, "sonnet".to_owned()),
            (ids::AGENT_AGY, "gemini".to_owned()),
        ]
    );
    let bare = summary(AgentId::new(), "bare", &[], None);
    assert_eq!(
        agent_pairs(core::slice::from_ref(&bare)),
        [(bare.agent.id, String::new())]
    );

    let mut form = edit(&research());
    form.candidate_add(&lookups).expect("agents read");
    let mut seen = Vec::new();
    for _ in 0..3 {
        form.cycle(true, &lookups).expect("pairs");
        seen.push(form.candidates[0].clone());
    }
    assert_eq!(seen, [pairs[1].clone(), pairs[2].clone(), pairs[0].clone()]);
    form.cycle(false, &lookups).expect("pairs");
    assert_eq!(form.candidates[0], pairs[2]);
}

#[test]
fn candidates_need_the_agents_read_and_some_agent() {
    let unread = Lookups {
        agents: None,
        ..lookups()
    };
    let none = Lookups {
        agents: Some(Vec::new()),
        ..lookups()
    };
    let node = research_bound();
    let mut form = edit(&node);
    assert_eq!(form.candidate_add(&unread), Err(AGENTS_NOT_READ.to_owned()));
    assert_eq!(form.candidate_add(&none), Err(NO_AGENTS.to_owned()));
    focus(&mut form, FIXED_ROWS);
    assert_eq!(form.focused(), NodeRow::Candidate(0));
    assert_eq!(form.cycle(true, &unread), Err(AGENTS_NOT_READ.to_owned()));
    assert_eq!(form.cycle(true, &none), Err(NO_AGENTS.to_owned()));
    // The candidates the node had are kept as they are while the agents are unread.
    assert_eq!(
        form.build(&node, &lookups()).map(|built| built.agents),
        Ok(node.agents.clone())
    );

    focus(&mut form, NAME);
    assert_eq!(form.candidate_remove(), Err(NO_CANDIDATE.to_owned()));
    assert_eq!(form.candidate_move(false), Err(NO_CANDIDATE.to_owned()));
    let mut form = edit(&research());
    focus(&mut form, FIXED_ROWS);
    assert_eq!(form.focused(), NodeRow::NoCandidates);
    assert_eq!(form.candidate_remove(), Err(NO_CANDIDATE.to_owned()));
}

#[test]
fn next_field_skips_the_read_only_rows() {
    use NodeRow::{Candidate, Choice, Text, Toggle};
    let mut form = edit(&research_bound());
    let mut seen = vec![form.focused()];
    for _ in 0..FIXED_ROWS + 5 {
        form.next_field();
        seen.push(form.focused());
    }
    assert_eq!(
        seen,
        [
            Text,
            Choice,
            Choice,
            Choice,
            Choice,
            Toggle,
            Text,
            Choice,
            Choice,
            Text,
            Text,
            Text,
            Text,
            Candidate(0),
            Candidate(1),
            Text,
            Toggle,
            Choice,
            Text,
        ],
        "after the candidates come deadline, palette and split, then the name again"
    );
    form.prev_field();
    assert_eq!(form.focused(), Choice);
    assert_eq!(form.current(), Row::Split);

    let mut form = edit(&research());
    form.prev_field();
    assert_eq!(form.current(), Row::Split);
    form.next_field();
    assert_eq!(form.focused(), Text);
    assert_eq!(form.current(), Row::Name);

    // A compete step with the switch off draws its split, fan-out and judge read-only: the
    // focus goes from the palette straight back to the name, and back again.
    let mut form = edit(&research_compete((ids::AGENT_AGY, "gemini")));
    for row in [Row::Split, Row::FanOut, Row::Judge] {
        assert!(form.shown().contains(&(row, false)), "{row:?} is drawn");
    }
    focus_on(&mut form, Row::Palette);
    form.next_field();
    assert_eq!(
        form.current(),
        Row::Name,
        "split, fan-out and judge skipped"
    );
    form.prev_field();
    assert_eq!(form.current(), Row::Palette);

    // A plan scope stored off divide is drawn read-only: the split is the last focus.
    let mut node = research();
    node.phase.plan_scope = Some(PlanScope::Successors);
    let mut form = edit(&node);
    assert!(form.shown().contains(&(Row::PlanScope, false)), "drawn");
    focus_on(&mut form, Row::Split);
    form.next_field();
    assert_eq!(form.current(), Row::Name, "the plan scope skipped");
    form.prev_field();
    assert_eq!(form.current(), Row::Split);
}

#[test]
fn deadline_empty_is_none_and_below_1_is_refused() {
    for (typed, want) in [
        ("", Ok(None)),
        ("  ", Ok(None)),
        ("1", Ok(Some(1))),
        ("7200", Ok(Some(7200))),
        ("0", Err(DEADLINE_IS_A_NUMBER.to_owned())),
        ("-3", Err(DEADLINE_IS_A_NUMBER.to_owned())),
        ("soon", Err(DEADLINE_IS_A_NUMBER.to_owned())),
    ] {
        let mut form = edit(&research());
        set_row_text(&mut form, Row::Deadline, typed);
        assert_eq!(form.focused(), NodeRow::Text);
        assert_eq!(
            built(&form).map(|node| node.phase.deadline_seconds),
            want,
            "{typed:?}"
        );
    }
}

#[test]
fn palette_toggles() {
    let lookups = lookups();
    let mut form = edit(&research());
    focus_on(&mut form, Row::Palette);
    assert_eq!(form.focused(), NodeRow::Toggle);
    form.cycle(true, &lookups).expect("a toggle");
    assert_eq!(built(&form).map(|node| node.phase.palette), Ok(true));
    form.cycle(false, &lookups).expect("a toggle");
    assert_eq!(built(&form).map(|node| node.phase.palette), Ok(false));
}

#[test]
fn split_offers_compete_only_with_the_switch_on() {
    let lookups = lookups();
    for (switch, want, help) in [
        (
            false,
            [Split::Divide, Split::None, Split::Divide],
            SPLIT_HELP_OFF,
        ),
        (
            true,
            [Split::Divide, Split::Compete, Split::None],
            SPLIT_HELP_ON,
        ),
    ] {
        let node = research();
        let mut form = open(&node, switch);
        focus_on(&mut form, Row::Split);
        assert_eq!(form.focused(), NodeRow::Choice);
        let shown = text(&form.lines(&node, &lookups, KEYS, 120, accent(), &Theme::default()));
        assert!(shown.contains(help), "switch {switch}: {shown}");
        let mut seen = Vec::new();
        for _ in 0..want.len() {
            form.cycle(true, &lookups).expect("a choice");
            seen.push(form.split);
        }
        assert_eq!(seen, want, "switch {switch}");
    }
}

#[test]
fn leaving_divide_clears_the_divide_columns_parts_and_plan_scope() {
    let lookups = lookups();
    let node = research_divide();
    let mut form = edit(&node);
    focus_on(&mut form, Row::Split);
    form.cycle(false, &lookups).expect("a choice"); // divide → none
    assert_eq!(form.split, Split::None);
    assert_eq!(form.current(), Row::Split, "the focus stays on the split");
    assert_eq!(
        (
            form.planner_persona,
            &form.planner,
            form.integrate_persona,
            &form.integrate
        ),
        (None, &None, None, &None)
    );
    assert_eq!(form.max_parts.text(), Some(""));
    assert_eq!(form.plan_scope, None);
    assert!(form.parts.is_empty());

    let mut want = node.clone();
    let phase = &mut want.phase;
    phase.split = Split::None;
    phase.plan_scope = None;
    phase.planner_persona_id = None;
    phase.planner_agent_id = None;
    phase.planner_model = None;
    phase.integrate_persona_id = None;
    phase.integrate_agent_id = None;
    phase.integrate_model = None;
    phase.max_parts = None;
    want.parts = Vec::new();
    assert_eq!(form.build(&node, &lookups), Ok(want.clone()));

    // Back to divide: nothing comes back.
    form.cycle(true, &lookups).expect("a choice");
    assert_eq!(form.split, Split::Divide);
    want.phase.split = Split::Divide;
    assert_eq!(form.build(&node, &lookups), Ok(want));
}

#[test]
fn entering_compete_sets_fan_out_2_and_leaving_it_sets_1_and_clears_the_judge() {
    let lookups = lookups();
    let node = research();
    let mut form = open(&node, true);
    focus_on(&mut form, Row::Split);
    form.cycle(false, &lookups).expect("a choice"); // none → compete
    assert_eq!(form.split, Split::Compete);
    assert_eq!(form.fan_out.text(), Some("2"));
    let phase = |form: &NodeForm| {
        form.build(&node, &lookups).map(|node| {
            (
                node.phase.split,
                node.phase.fan_out,
                node.phase.judge_agent_id,
                node.phase.judge_model,
            )
        })
    };
    assert_eq!(phase(&form), Ok((Split::Compete, 2, None, None)));
    form.judge = Some((ids::AGENT_AGY, Some("gemini".to_owned())));
    assert_eq!(
        phase(&form),
        Ok((
            Split::Compete,
            2,
            Some(ids::AGENT_AGY),
            Some("gemini".to_owned())
        ))
    );

    form.cycle(true, &lookups).expect("a choice"); // compete → none
    assert_eq!(form.split, Split::None);
    assert_eq!(form.fan_out.text(), Some("1"));
    assert_eq!(form.judge, None);
    assert_eq!(phase(&form), Ok((Split::None, 1, None, None)));
}

#[test]
fn entering_divide_clears_the_judge() {
    let lookups = lookups();
    // A split-none step with a judge: the store ties the judge to no split.
    let mut node = research();
    node.phase.judge_agent_id = Some(ids::AGENT_AGY);
    node.phase.judge_model = Some("gemini".to_owned());
    let mut form = edit(&node);
    assert_eq!(
        form.judge,
        Some((ids::AGENT_AGY, Some("gemini".to_owned())))
    );
    // Review R1 F3: the split left at none, an edit of another row saves the step with no
    // judge and fan-out 1 (plan M-3/D7, blueprint §5.4, W2): only compete keeps a judge.
    let mut renamed = edit(&node);
    set_text(&mut renamed, NAME, "dig");
    assert_eq!(
        renamed.build(&node, &lookups).map(|node| (
            node.phase.name,
            node.phase.split,
            node.phase.fan_out,
            node.phase.judge_agent_id,
            node.phase.judge_model
        )),
        Ok(("dig".to_owned(), Split::None, 1, None, None))
    );
    focus_on(&mut form, Row::Split);
    form.cycle(true, &lookups).expect("a choice"); // none → divide
    assert_eq!(form.split, Split::Divide);
    assert_eq!(form.judge, None);

    // From compete, the switch on: the judge goes and the fan-out is 1.
    let node = research_compete((ids::AGENT_AGY, "gemini"));
    let mut form = open(&node, true);
    focus_on(&mut form, Row::Split);
    form.cycle(false, &lookups).expect("a choice"); // compete → divide
    assert_eq!(form.split, Split::Divide);
    assert_eq!(form.judge, None);
    assert_eq!(
        form.build(&node, &lookups).map(|node| (
            node.phase.split,
            node.phase.fan_out,
            node.phase.judge_agent_id,
            node.phase.judge_model
        )),
        Ok((Split::Divide, 1, None, None))
    );
}

#[test]
fn a_compete_node_with_the_switch_off_is_read_only_and_kept_byte_for_byte() {
    let lookups = lookups();
    let base = research_compete((ids::AGENT_AGY, "gemini"));
    let mut form = edit(&base);
    let rows = form.rows();
    for row in [Row::Split, Row::FanOut, Row::Judge] {
        assert!(!rows.contains(&row), "{row:?} takes no focus");
        assert!(form.shown().contains(&(row, false)), "{row:?} is drawn");
    }
    let shown = text(&form.lines(&base, &lookups, KEYS, 120, accent(), &Theme::default()));
    assert!(shown.contains(COMPETE_LOCKED), "{shown}");
    assert!(shown.contains("agy \u{b7} gemini"), "{shown}");

    set_text(&mut form, NAME, "dig");
    let node = form.build(&base, &lookups).expect("a valid form");
    let mut want = base.clone();
    want.phase.name = "dig".to_owned();
    assert_eq!(node, want, "split, fan-out and judge as they were");

    // The switch on, the same step edits them.
    let rows = open(&base, true).rows();
    for row in [Row::Split, Row::FanOut, Row::Judge] {
        assert!(rows.contains(&row), "{row:?} takes the focus");
    }
}

#[test]
fn fan_out_is_a_whole_number_2_or_more() {
    let node = research_compete((ids::AGENT_AGY, "gemini"));
    for (typed, want) in [
        ("2", Ok(2)),
        (" 5 ", Ok(5)),
        ("1", Err(FAN_OUT_IS_A_NUMBER.to_owned())),
        ("0", Err(FAN_OUT_IS_A_NUMBER.to_owned())),
        ("x", Err(FAN_OUT_IS_A_NUMBER.to_owned())),
    ] {
        let mut form = open(&node, true);
        set_row_text(&mut form, Row::FanOut, typed);
        assert_eq!(form.focused(), NodeRow::Text);
        assert_eq!(
            form.build(&node, &lookups()).map(|node| node.phase.fan_out),
            want,
            "{typed:?}"
        );
    }
}

#[test]
fn the_judge_cycles_project_default_then_every_pair_and_needs_the_agents_read() {
    let lookups = lookups();
    let mut node = research_bound();
    node.phase.split = Split::Compete;
    node.phase.fan_out = 2;
    let mut form = open(&node, true);
    focus_on(&mut form, Row::Judge);
    assert_eq!(form.focused(), NodeRow::Choice);
    let mut seen = Vec::new();
    for _ in 0..4 {
        form.cycle(true, &lookups).expect("the agents read");
        seen.push(form.judge.clone());
    }
    assert_eq!(
        seen,
        [
            Some((ids::AGENT_CLAUDE, Some("opus".to_owned()))),
            Some((ids::AGENT_CLAUDE, Some("sonnet".to_owned()))),
            Some((ids::AGENT_AGY, Some("gemini".to_owned()))),
            None,
        ],
        "project default first, then every pair, wrapping"
    );
    form.cycle(false, &lookups).expect("the agents read");
    assert_eq!(
        form.build(&node, &lookups)
            .map(|node| (node.phase.judge_agent_id, node.phase.judge_model)),
        Ok((Some(ids::AGENT_AGY), Some("gemini".to_owned())))
    );

    // Unread agents: refused, the judge kept.
    let unread = Lookups {
        agents: None,
        ..lookups.clone()
    };
    assert_eq!(form.cycle(true, &unread), Err(AGENTS_NOT_READ.to_owned()));
    assert_eq!(
        form.judge,
        Some((ids::AGENT_AGY, Some("gemini".to_owned())))
    );

    // An agent with no model is a judge with no model.
    let bare = summary(AgentId::new(), "bare", &[], None);
    let only_bare = Lookups {
        agents: Some(vec![bare.clone()]),
        ..lookups.clone()
    };
    let mut form = open(&node, true);
    focus_on(&mut form, Row::Judge);
    form.cycle(true, &only_bare).expect("the agents read");
    assert_eq!(form.judge, Some((bare.agent.id, None)));

    // A judge the agents lack is kept, shown by id, and sits last.
    let ghost = AgentId::new();
    node.phase.judge_agent_id = Some(ghost);
    node.phase.judge_model = Some("old".to_owned());
    let mut form = open(&node, true);
    focus_on(&mut form, Row::Judge);
    let shown = text(&form.lines(&node, &lookups, KEYS, 120, accent(), &Theme::default()));
    assert!(shown.contains(&ghost.to_string()), "{shown}");
    form.cycle(true, &lookups).expect("the agents read");
    assert_eq!(
        form.judge, None,
        "forward from the last wraps to the default"
    );
}

#[test]
fn divide_seats_cycle_personas_and_pairs() {
    let lookups = lookups();
    let node = research_divide();
    let mut form = edit(&node);
    for row in [
        Row::PlannerPersona,
        Row::PlannerAgent,
        Row::IntegratePersona,
        Row::IntegrateAgent,
    ] {
        focus_on(&mut form, row);
        assert_eq!(form.focused(), NodeRow::Choice, "{row:?}");
        form.cycle(true, &lookups).expect("a choice");
    }
    // architect → none; claude · opus → claude · sonnet; reviewer → architect; agy with no
    // model is none of the pairs, so it sits last and forward wraps to none.
    assert_eq!(form.planner_persona, None);
    assert_eq!(
        form.planner,
        Some((ids::AGENT_CLAUDE, Some("sonnet".to_owned())))
    );
    assert_eq!(form.integrate_persona, Some(ids::PERSONA_ARCHITECT));
    assert_eq!(form.integrate, None);
    let built = form.build(&node, &lookups).expect("a valid form");
    let phase = &built.phase;
    assert_eq!(
        (
            phase.planner_persona_id,
            phase.planner_agent_id,
            phase.planner_model.as_deref(),
            phase.integrate_persona_id,
            phase.integrate_agent_id,
            phase.integrate_model.as_deref(),
        ),
        (
            None,
            Some(ids::AGENT_CLAUDE),
            Some("sonnet"),
            Some(ids::PERSONA_ARCHITECT),
            None,
            None,
        )
    );
    form.cycle(true, &lookups).expect("a choice");
    assert_eq!(
        form.integrate,
        Some((ids::AGENT_CLAUDE, Some("opus".to_owned())))
    );

    let unread = Lookups {
        agents: None,
        ..lookups.clone()
    };
    for row in [Row::PlannerAgent, Row::IntegrateAgent] {
        focus_on(&mut form, row);
        assert_eq!(
            form.cycle(true, &unread),
            Err(AGENTS_NOT_READ.to_owned()),
            "{row:?}"
        );
    }
    focus_on(&mut form, Row::PlannerPersona);
    form.cycle(true, &unread).expect("personas need no read");
}

#[test]
fn max_parts_empty_is_none_and_below_1_is_refused() {
    let node = research_divide();
    for (typed, want) in [
        ("", Ok(None)),
        ("  ", Ok(None)),
        ("1", Ok(Some(1))),
        ("4", Ok(Some(4))),
        ("0", Err(MAX_PARTS_IS_A_NUMBER.to_owned())),
        ("-2", Err(MAX_PARTS_IS_A_NUMBER.to_owned())),
        ("many", Err(MAX_PARTS_IS_A_NUMBER.to_owned())),
    ] {
        let mut form = edit(&node);
        set_row_text(&mut form, Row::MaxParts, typed);
        assert_eq!(form.focused(), NodeRow::Text);
        assert_eq!(
            form.build(&node, &lookups())
                .map(|node| node.phase.max_parts),
            want,
            "{typed:?}"
        );
    }
}

#[test]
fn plan_scope_cycles_none_parts_successors_graph() {
    let lookups = lookups();
    let mut node = research_divide();
    node.phase.plan_scope = None;
    let mut form = edit(&node);
    focus_on(&mut form, Row::PlanScope);
    assert_eq!(form.focused(), NodeRow::Choice);
    let mut seen = Vec::new();
    for _ in 0..4 {
        form.cycle(true, &lookups).expect("a choice");
        seen.push(form.plan_scope);
    }
    assert_eq!(
        seen,
        [
            Some(PlanScope::Parts),
            Some(PlanScope::Successors),
            Some(PlanScope::Graph),
            None,
        ]
    );
    form.cycle(false, &lookups).expect("a choice");
    assert_eq!(
        form.build(&node, &lookups)
            .map(|node| node.phase.plan_scope),
        Ok(Some(PlanScope::Graph))
    );
}

#[test]
fn a_stored_plan_scope_off_divide_is_read_only_and_kept() {
    let lookups = lookups();
    let mut node = research();
    node.phase.plan_scope = Some(PlanScope::Successors);
    let mut form = edit(&node);
    assert!(!form.rows().contains(&Row::PlanScope), "no focus");
    assert!(form.shown().contains(&(Row::PlanScope, false)), "drawn");
    let shown = text(&form.lines(&node, &lookups, KEYS, 56, accent(), &Theme::default()));
    assert!(shown.contains("its successors"), "{shown}");
    set_text(&mut form, NAME, "dig");
    assert_eq!(
        form.build(&node, &lookups)
            .map(|node| node.phase.plan_scope),
        Ok(Some(PlanScope::Successors))
    );
    // A step with none draws no plan scope row off divide.
    assert!(
        !edit(&research())
            .shown()
            .iter()
            .any(|(row, _)| *row == Row::PlanScope)
    );
    // Divide makes it a choice again.
    focus_on(&mut form, Row::Split);
    form.cycle(true, &lookups).expect("a choice");
    assert!(form.rows().contains(&Row::PlanScope));
    assert_eq!(form.plan_scope, Some(PlanScope::Successors));
}

#[test]
fn the_divide_rows_follow_the_split_and_the_parts_name_their_keys() {
    let node = research_divide();
    let form = edit(&node);
    let tail: Vec<Row> = form.rows().split_off(FIXED_ROWS + node.agents.len());
    assert_eq!(
        tail,
        [
            Row::Deadline,
            Row::Palette,
            Row::Split,
            Row::PlannerPersona,
            Row::PlannerAgent,
            Row::IntegratePersona,
            Row::IntegrateAgent,
            Row::MaxParts,
            Row::PlanScope,
            Row::Part(0),
            Row::Part(1),
        ]
    );
    let mut form = edit(&node);
    focus_on(&mut form, Row::Part(1));
    assert_eq!(form.focused(), NodeRow::Part(1));
    let shown = text(&form.lines(&node, &lookups(), KEYS, 56, accent(), &Theme::default()));
    assert!(shown.contains("store \u{b7} Store"), "{shown}");
    assert!(shown.contains("Alt+e edits it"), "{shown}");
    let quiet = FormKeys {
        add: None,
        open: None,
    };
    let shown = text(&form.lines(&node, &lookups(), quiet, 56, accent(), &Theme::default()));
    assert!(
        !shown.contains("edits it"),
        "nothing bound, no help: {shown}"
    );

    // A part with no title is its key alone; none shows the placeholder.
    let mut bare = node.clone();
    bare.parts[0].title = String::new();
    let shown = text(&edit(&bare).lines(&bare, &lookups(), KEYS, 56, accent(), &Theme::default()));
    assert!(
        shown
            .lines()
            .any(|line| line.trim_start().starts_with("part 1") && line.ends_with(" ui")),
        "{shown}"
    );
    bare.parts.clear();
    let mut form = edit(&bare);
    focus_on(&mut form, Row::NoParts);
    assert_eq!(form.focused(), NodeRow::NoParts);
    let shown = text(&form.lines(&bare, &lookups(), KEYS, 56, accent(), &Theme::default()));
    assert!(shown.contains("none (Alt+n adds one)"), "{shown}");
    assert_eq!(no_parts(None), "none");

    // A compete step shows fan-out and judge; none shows neither.
    let compete = open(&research_compete((ids::AGENT_AGY, "gemini")), true);
    let tail: Vec<Row> = compete.rows().split_off(FIXED_ROWS + 2);
    assert_eq!(
        tail,
        [
            Row::Deadline,
            Row::Palette,
            Row::Split,
            Row::FanOut,
            Row::Judge
        ]
    );
}

/// The keys of `form`'s parts, in order.
fn keys_of(form: &NodeForm) -> Vec<&str> {
    form.parts.iter().map(|part| part.key.as_str()).collect()
}

/// Types `text` into the focused row of `form` after clearing it.
fn type_part(form: &mut PartForm, text: &str) {
    for _ in 0..64 {
        let key = KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(form.on_text_key(key), FieldOutcome::Consumed);
    }
    for c in text.chars() {
        let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(form.on_text_key(key), FieldOutcome::Consumed);
    }
}

#[test]
fn the_list_acts_follow_the_focus() {
    let node = research_divide();
    let mut form = edit(&node);

    // A part row: the parts.
    focus_on(&mut form, Row::Part(0));
    assert_eq!(form.list_focus(), ListFocus::Parts);
    form.list_move(true).expect("the top stays put");
    assert_eq!(form.current(), Row::Part(0));
    form.list_move(false).expect("a part row");
    assert_eq!(keys_of(&form), ["store", "ui"]);
    assert_eq!(form.current(), Row::Part(1), "focus follows the move");
    form.list_move(false).expect("the bottom stays put");
    assert_eq!(form.current(), Row::Part(1));
    form.list_remove().expect("a part row");
    assert_eq!(keys_of(&form), ["store"]);
    assert_eq!(form.current(), Row::Part(0), "the last row now");
    assert_eq!(form.candidates.len(), 2, "the candidates untouched");
    form.list_remove().expect("a part row");
    assert_eq!(form.current(), Row::NoParts);
    assert_eq!(form.list_focus(), ListFocus::Parts);
    assert_eq!(form.list_remove(), Err(NO_PART.to_owned()));
    assert_eq!(form.list_move(true), Err(NO_PART.to_owned()));
    assert_eq!(
        form.open_part(PartOpen::Focused).map(|part| part.target()),
        Err(NO_PART.to_owned())
    );
    assert_eq!(
        form.open_part(PartOpen::New).map(|part| part.target()),
        Ok(PartTarget::New),
        "the placeholder adds"
    );

    // A candidate row: the candidates.
    focus(&mut form, FIXED_ROWS + 1);
    assert_eq!(form.list_focus(), ListFocus::Candidates);
    form.list_move(true).expect("a candidate row");
    assert_eq!(
        form.candidates,
        [
            (ids::AGENT_AGY, "gemini".to_owned()),
            (ids::AGENT_CLAUDE, "sonnet".to_owned()),
        ]
    );
    form.list_remove().expect("a candidate row");
    assert_eq!(form.candidates.len(), 1);
    assert!(form.parts.is_empty(), "the parts untouched");

    // Any other row: M1's refusal.
    focus(&mut form, NAME);
    assert_eq!(form.list_focus(), ListFocus::Candidates);
    assert_eq!(form.list_remove(), Err(NO_CANDIDATE.to_owned()));
    assert_eq!(form.list_move(false), Err(NO_CANDIDATE.to_owned()));
    assert_eq!(
        form.open_part(PartOpen::Focused).map(|part| part.target()),
        Err(NO_PART.to_owned())
    );

    // Off divide there are no parts to add.
    let plain = edit(&research());
    assert_eq!(
        plain.open_part(PartOpen::New).map(|part| part.target()),
        Err(PARTS_ON_DIVIDE_ONLY.to_owned())
    );
    let mut form = edit(&node);
    focus_on(&mut form, Row::Part(1));
    assert_eq!(
        form.open_part(PartOpen::Focused).map(|part| part.target()),
        Ok(PartTarget::Edit(1))
    );
}

#[test]
fn put_part_appends_replaces_and_renumbers() {
    let lookups = lookups();
    let node = research_divide();
    let mut form = edit(&node);

    // New: appended, the focus on it.
    let mut part = form.open_part(PartOpen::New).expect("a divide step");
    type_part(&mut part, "api");
    form.put_part(&part).expect("a free key");
    assert_eq!(keys_of(&form), ["ui", "store", "api"]);
    assert_eq!(form.current(), Row::Part(2));

    // Edit: replaced in place, its own key free to keep.
    focus_on(&mut form, Row::Part(0));
    let mut part = form.open_part(PartOpen::Focused).expect("a part row");
    type_part(&mut part, "web");
    form.put_part(&part).expect("a free key");
    assert_eq!(keys_of(&form), ["web", "store", "api"]);
    assert_eq!(form.current(), Row::Part(0));
    focus_on(&mut form, Row::Part(1));
    let part = form.open_part(PartOpen::Focused).expect("a part row");
    form.put_part(&part).expect("its own key");
    assert_eq!(keys_of(&form), ["web", "store", "api"]);

    // A taken key is refused and nothing moves.
    let mut part = form.open_part(PartOpen::New).expect("a divide step");
    type_part(&mut part, "store");
    assert_eq!(
        form.put_part(&part),
        Err(crate::ui::graph_editor::part_form::part_key_taken("store"))
    );
    assert_eq!(keys_of(&form), ["web", "store", "api"]);
    assert_eq!(form.current(), Row::Part(1));

    // Moved and built: positions 0..n on the node's id.
    form.part_move(true).expect("a part row");
    let built = form.build(&node, &lookups).expect("a valid form");
    let rows: Vec<(PhaseId, i32, &str)> = built
        .parts
        .iter()
        .map(|part| (part.phase_id, part.position, part.key.as_str()))
        .collect();
    let id = node.phase.id;
    assert_eq!(rows, [(id, 0, "store"), (id, 1, "web"), (id, 2, "api")]);

    // An edit of a part the step no longer has.
    focus_on(&mut form, Row::Part(2));
    let part = form.open_part(PartOpen::Focused).expect("a part row");
    form.part_remove().expect("a part row");
    assert_eq!(form.put_part(&part), Err(NO_PART.to_owned()));

    // A blank part's key is required.
    let part = form.open_part(PartOpen::New).expect("a divide step");
    assert_eq!(
        form.put_part(&part),
        Err(crate::ui::graph_editor::part_form::PART_KEY_REQUIRED.to_owned())
    );
}

#[test]
fn the_part_form_offers_the_step_forms_candidates_as_they_are_now() {
    let lookups = lookups();
    let node = research_divide();
    let mut form = edit(&node);
    focus(&mut form, FIXED_ROWS + 1);
    form.candidate_remove().expect("a candidate row");
    let mut part = form.open_part(PartOpen::New).expect("a divide step");
    type_part(&mut part, "api");
    for _ in 0..5 {
        part.next_field();
    }
    part.cycle(true, &lookups);
    form.put_part(&part).expect("a free key");
    let built = form.build(&node, &lookups).expect("a valid form");
    let api = built.parts.last().expect("the new part");
    assert_eq!(
        (api.agent_id, api.model.as_deref()),
        (Some(ids::AGENT_CLAUDE), Some("sonnet")),
        "the one candidate left"
    );
}

#[test]
fn debug_never_prints_typed_text() {
    let mut form = edit(&research());
    set_text(&mut form, NAME, "hunter2");
    set_text(&mut form, VERIFY, "swordfish");
    set_row_text(&mut form, Row::Deadline, "31337");
    let printed = format!("{form:?}");
    assert!(!printed.contains("hunter2"), "{printed}");
    assert!(!printed.contains("swordfish"), "{printed}");
    assert!(!printed.contains("31337"), "{printed}");
    assert!(printed.contains("NodeForm"), "{printed}");
}

/// A body of the `research` node and one after it.
fn body(node: &NodeBody) -> GraphBody {
    GraphBody {
        graph: StepGraph {
            id: node.phase.graph_id,
            scope: GraphScope::Project(ProjectId::new()),
            name: "analysis".to_owned(),
            description: String::new(),
            is_override: false,
            revision: 1,
            target_id: None,
            created_at: now(),
            updated_at: now(),
        },
        nodes: vec![node.clone()],
        edges: Vec::new(),
    }
}

#[test]
fn the_title_names_the_step() {
    let node = research();
    let graph = body(&node);
    assert_eq!(edit(&node).title(&graph), "step research");
    let after = NodeTarget::New {
        after: Some(node.phase.id),
    };
    assert_eq!(
        NodeForm::new(&node, after, false).title(&graph),
        "new step after research"
    );
    assert_eq!(
        NodeForm::new(&node, NodeTarget::New { after: None }, false).title(&graph),
        "new step"
    );
}

#[test]
fn node_form_edit() {
    let node = research_bound();
    let form = edit(&node);
    let lines = form.lines(&node, &lookups(), KEYS, 56, accent(), &Theme::default());
    insta::assert_snapshot!("node_form_edit", text(&lines));
}

#[test]
fn node_form_new() {
    let mut node = research();
    node.phase.id = PhaseId::new();
    node.phase.name = String::new();
    node.phase.output_kind = String::new();
    node.phase.gate = Gate::Never;
    node.phase.retry_limit = 0;
    node.phase.input_kinds = Vec::new();
    let target = NodeTarget::New {
        after: Some(PhaseId::new()),
    };
    let form = NodeForm::new(&node, target, false);
    let lines = form.lines(&node, &lookups(), KEYS, 56, accent(), &Theme::default());
    insta::assert_snapshot!("node_form_new", text(&lines));
}

#[test]
fn node_form_divide() {
    let node = research_divide();
    let mut form = edit(&node);
    focus_on(&mut form, Row::Part(0));
    let lines = form.lines(&node, &lookups(), KEYS, 56, accent(), &Theme::default());
    insta::assert_snapshot!("node_form_divide", text(&lines));
}

#[test]
fn node_form_compete_switch_on() {
    let node = research_compete((ids::AGENT_CLAUDE, "opus"));
    let mut form = open(&node, true);
    focus_on(&mut form, Row::Judge);
    let lines = form.lines(&node, &lookups(), KEYS, 56, accent(), &Theme::default());
    insta::assert_snapshot!("node_form_compete_switch_on", text(&lines));
}

#[test]
fn node_form_compete_switch_off() {
    let node = research_compete((ids::AGENT_CLAUDE, "opus"));
    let form = edit(&node);
    let lines = form.lines(&node, &lookups(), KEYS, 56, accent(), &Theme::default());
    insta::assert_snapshot!("node_form_compete_switch_off", text(&lines));
}
