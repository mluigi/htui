//! The catalogue every project is born with (MOD-15 milestone 2, plan D1–D3).
//!
//! `R-ENT-6` fixes five item kinds, each with a default step graph; ANA-5 §5.4 fixes ten prompt
//! templates. One table for both of this crate's row sources: `store::mem` and `htui-store`'s
//! `PgStore` build a project's forty-nine rows from it (MOD-137 D9 adds the fourteen edges of
//! [`default_edges`]) with fresh UUIDv7 ids, and the demo
//! fixture builds the same rows with its deterministic `demo_uuid` ids. There is no second copy
//! anywhere, which is what makes PRD risk "seed and fixture drift" structurally impossible.
//!
//! The table is ANA-2 §4.1 as amended (`docs/ANA-2.md:307-319`): `implement` takes `plan` *and*
//! `review` (PRD D5 extends that to `refactor` and `tooling`), `bug`'s `fix` takes `reproduce`
//! and `review`, and `gate_hard` is set on exactly three phases — `feature`'s `prd` and `plan`,
//! `analysis`'s `verdict` (PRD D3, which overrides HANDOFF's "prd, plan and verdict" wording).
//! Every other phase column is ANA-2's frozen default, written by [`phase_row`].
//!
//! The reserved template names `judge` and `handoff` ([`TemplateRole::of_name`]) are never phase
//! names here; the unit tests pin that, and nothing re-checks it at runtime (plan D6).
//!
//! [`TemplateRole::of_name`]: crate::prompt::TemplateRole::of_name

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::model::{
    CommandQueue, EdgeId, EdgeKind, Gate, GraphScope, ItemKind, ItemKindId, PhaseId, ProjectId,
    ProjectType, PromptTemplate, PromptTemplateId, Split, StepGraph, StepGraphEdge, StepGraphId,
    StepGraphPhase, Target, TargetId, TargetKind, UserId,
};

/// One phase of a default graph: the three columns the table varies, in position order within
/// [`KindSeed::phases`]. Everything else on the row is [`phase_row`]'s frozen default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseSeed {
    /// `step_graph_phase.name`; also its `output_kind` and `template_name`.
    pub name: &'static str,
    /// `step_graph_phase.input_kinds`: names of phases of the **same** graph whose documents this
    /// phase reads. Empty at position 0 on every graph.
    pub input_kinds: &'static [&'static str],
    /// `step_graph_phase.gate_hard` (PRD D3).
    pub gate_hard: bool,
}

/// One `R-ENT-6` kind with its default graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindSeed {
    /// `item_kind.prefix`, e.g. `FEAT`; passes [`ItemKind::prefix_is_valid`].
    pub prefix: &'static str,
    /// `item_kind.name`, which is also `step_graph.name`.
    pub name: &'static str,
    /// `item_kind.description`.
    pub description: &'static str,
    /// The default graph's phases, position order.
    pub phases: &'static [PhaseSeed],
}

/// The five kinds, in `item_kind.position` order (plan D3).
pub const KINDS: [KindSeed; 5] = [
    KindSeed {
        prefix: "ANA",
        name: "analysis",
        description: "A question answered in writing",
        phases: &[
            PhaseSeed {
                name: "research",
                input_kinds: &[],
                gate_hard: false,
            },
            PhaseSeed {
                name: "verdict",
                input_kinds: &["research"],
                gate_hard: true,
            },
        ],
    },
    KindSeed {
        prefix: "FEAT",
        name: "feature",
        description: "New behaviour",
        phases: &[
            PhaseSeed {
                name: "prd",
                input_kinds: &[],
                gate_hard: true,
            },
            PhaseSeed {
                name: "plan",
                input_kinds: &["prd"],
                gate_hard: true,
            },
            PhaseSeed {
                name: "implement",
                input_kinds: &["plan", "review"],
                gate_hard: false,
            },
            PhaseSeed {
                name: "review",
                input_kinds: &["implement"],
                gate_hard: false,
            },
        ],
    },
    KindSeed {
        prefix: "FIX",
        name: "bug",
        description: "Behaviour that is wrong",
        phases: &[
            PhaseSeed {
                name: "reproduce",
                input_kinds: &[],
                gate_hard: false,
            },
            PhaseSeed {
                name: "fix",
                input_kinds: &["reproduce", "review"],
                gate_hard: false,
            },
            PhaseSeed {
                name: "review",
                input_kinds: &["fix"],
                gate_hard: false,
            },
        ],
    },
    KindSeed {
        prefix: "CLEAN",
        name: "refactor",
        description: "Behaviour kept, shape improved",
        phases: &[
            PhaseSeed {
                name: "plan",
                input_kinds: &[],
                gate_hard: false,
            },
            PhaseSeed {
                name: "implement",
                input_kinds: &["plan", "review"],
                gate_hard: false,
            },
            PhaseSeed {
                name: "review",
                input_kinds: &["implement"],
                gate_hard: false,
            },
        ],
    },
    KindSeed {
        prefix: "TOOL",
        name: "tooling",
        description: "The workshop rather than the product",
        phases: &[
            PhaseSeed {
                name: "plan",
                input_kinds: &[],
                gate_hard: false,
            },
            PhaseSeed {
                name: "implement",
                input_kinds: &["plan", "review"],
                gate_hard: false,
            },
            PhaseSeed {
                name: "review",
                input_kinds: &["implement"],
                gate_hard: false,
            },
        ],
    },
];

/// MOD-147 D5: the one kind a workspace's scope row is seeded with — `plan` (soft gate) then
/// `review` (hard gate), reusing the `plan` and `review` templates until MOD-148 adds the workspace
/// `plan` body. Not in [`KINDS`]: a user project never gets it. Its default edges are one `next`
/// (plan → review) and one `changes_requested` (review → plan, `loop_limit` 1: no `implement`, so
/// the rule falls back to the previous phase).
pub const WORKSPACE_KIND: KindSeed = KindSeed {
    prefix: "WS",
    name: "workspace",
    description: "Work that spans the workspace's projects",
    phases: &[
        PhaseSeed {
            name: "plan",
            input_kinds: &[],
            gate_hard: false,
        },
        PhaseSeed {
            name: "review",
            input_kinds: &["plan"],
            gate_hard: true,
        },
    ],
};

/// `project.type` of every scope row: MOD-146's built-in `workspace` (`selectable: false`).
pub const SCOPE_ROW_TYPE: &str = "workspace";

/// MOD-147 D3: `@<workspace slug>`, the scope row's slug. `@` is reserved: no user slug starts
/// with it.
#[must_use]
pub fn scope_row_slug(workspace_slug: &str) -> String {
    format!("@{workspace_slug}")
}

/// MOD-147 D3: whether `slug` has the scope-row form.
#[must_use]
pub fn is_scope_row_slug(slug: &str) -> bool {
    slug.starts_with('@')
}

/// Phases across all of [`KINDS`]: fifteen. The fixture's per-project phase id stride.
pub const PHASES_PER_PROJECT: usize = {
    let mut total = 0;
    let mut i = 0;
    while i < KINDS.len() {
        total += KINDS[i].phases.len();
        i += 1;
    }
    total
};

/// `step_graph.description` of a kind's default graph.
#[must_use]
pub fn graph_description(kind_name: &str) -> String {
    format!("Default graph for {kind_name} items")
}

/// A kind's default `step_graph` row. `now` fills both timestamp columns; a Postgres seeder
/// leaves those to the database and discards it (plan D10).
#[must_use]
pub fn graph_row(
    id: StepGraphId,
    project_id: ProjectId,
    kind: &KindSeed,
    now: DateTime<Utc>,
) -> StepGraph {
    StepGraph {
        id,
        scope: GraphScope::Project(project_id),
        name: kind.name.to_owned(),
        description: graph_description(kind.name),
        is_override: false,
        revision: 0,
        target_id: None,
        created_at: now,
        updated_at: now,
    }
}

/// A `step_graph_phase` row at `position` of `graph_id`: the seed's three columns plus ANA-2
/// §4.1's frozen defaults — `fan_out 1`, `gate Always`, `retry_limit 1`, `isolation None`,
/// `command_queue FanOutOnly`, `verify_command None`, `output_kind` and `template_name` equal to
/// the name, `template_version None` (follow latest), `token_budget None` (project default),
/// and MOD-137 D7's node defaults: `split None`, not a palette node, no plan scope, no divide
/// columns, and MOD-141 M2's three: no deadline, no judge.
#[must_use]
pub fn phase_row(
    id: PhaseId,
    graph_id: StepGraphId,
    position: i32,
    phase: &PhaseSeed,
    now: DateTime<Utc>,
) -> StepGraphPhase {
    StepGraphPhase {
        id,
        graph_id,
        position,
        name: phase.name.to_owned(),
        fan_out: 1,
        gate: Gate::Always,
        gate_hard: phase.gate_hard,
        retry_limit: 1,
        input_kinds: phase
            .input_kinds
            .iter()
            .map(|kind| (*kind).to_owned())
            .collect(),
        output_kind: phase.name.to_owned(),
        isolation: None,
        command_queue: CommandQueue::FanOutOnly,
        verify_command: None,
        template_name: phase.name.to_owned(),
        template_version: None,
        token_budget: None,
        persona_id: None,
        split: Split::None,
        palette: false,
        plan_scope: None,
        planner_persona_id: None,
        planner_agent_id: None,
        planner_model: None,
        integrate_persona_id: None,
        integrate_agent_id: None,
        integrate_model: None,
        max_parts: None,
        deadline_seconds: None,
        judge_agent_id: None,
        judge_model: None,
        subgraph_graph_id: None,
        subgraph_source: None,
        updated_at: now,
        needs_repo: false,
    }
}

/// The phase the default rule's review loop prefers to send work back to (D9). Only the rule
/// reads this name: since MOD-138 M2 a run follows the edge it writes
/// (`htui_orch::gate::edge_loop`).
const IMPLEMENT: &str = "implement";

/// The phase the default rule gives a `changes_requested` loop (D9). At run time a node reads its
/// verdict because it has such an edge (`GraphSnapshot::reads_verdict`, MOD-138 Q-D), not because
/// of its name.
const REVIEW: &str = "review";

/// MOD-137 D9: today's implied topology as edges, the rule `0020_step_graph_v2.sql`'s backfill
/// applies. Phases sorted by `position` (any slice order): a `next` edge between each adjacent
/// pair, then for each phase named `review` a `changes_requested` edge to the greatest earlier
/// phase named `implement`, else to the phase just before it in position order (blueprint F4:
/// positions may have gaps), with `loop_limit` = the target's `retry_limit`; a `review` first in
/// order gets none. All `phases` share one `graph_id` (`debug_assert!`); empty in, empty out.
/// `mint` names each edge (UUIDv7 in the stores, `demo_uuid` in the fixture).
///
/// The output lists every `next` edge in position order, then the loop edges in review-position
/// order. Nothing at run time reads a name any more: MOD-138's edge walker retired the name rule
/// and follows these edges (`htui_orch::gate::edge_loop`, `GraphSnapshot::reads_verdict`), and a
/// v1 snapshot is lifted through [`default_edge_plan`], this function's rule.
#[must_use]
pub fn default_edges(
    phases: &[StepGraphPhase],
    mut mint: impl FnMut() -> EdgeId,
) -> Vec<StepGraphEdge> {
    debug_assert!(
        phases
            .windows(2)
            .all(|pair| pair[0].graph_id == pair[1].graph_id),
        "default_edges takes the phases of one graph"
    );
    let projection: Vec<(i32, &str, i32)> = phases
        .iter()
        .map(|phase| (phase.position, phase.name.as_str(), phase.retry_limit))
        .collect();
    default_edge_plan(&projection)
        .into_iter()
        .map(|edge| StepGraphEdge {
            id: mint(),
            graph_id: phases[edge.from].graph_id,
            from: phases[edge.from].id,
            to: phases[edge.to].id,
            kind: edge.kind,
            predicate: None,
            loop_limit: edge.loop_limit,
        })
        .collect()
}

/// One edge [`default_edges`]' rule derives, by index into the projection it was given
/// (MOD-138 D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultEdge {
    /// Index of the source phase in the projection.
    pub from: usize,
    /// Index of the target phase in the projection.
    pub to: usize,
    /// `next` or `changes_requested`.
    pub kind: EdgeKind,
    /// The target's `retry_limit` on a loop edge; `None` on `next`.
    pub loop_limit: Option<i32>,
}

/// MOD-138 D4: MOD-137 D9's rule (see [`default_edges`]) over any projection
/// `(position, name, retry_limit)`, so the stored graph and a run's frozen snapshot share one
/// rule. The output order is `default_edges`' (every `next` in position order, then the loops in
/// review-position order); indices are into `phases` as given, not sorted. Equal positions keep
/// their slice order (a stable sort), as `default_edges` always did.
#[must_use]
pub fn default_edge_plan(phases: &[(i32, &str, i32)]) -> Vec<DefaultEdge> {
    let mut sorted: Vec<usize> = (0..phases.len()).collect();
    sorted.sort_by_key(|&index| phases[index].0);
    let mut edges: Vec<DefaultEdge> = sorted
        .windows(2)
        .map(|pair| DefaultEdge {
            from: pair[0],
            to: pair[1],
            kind: EdgeKind::Next,
            loop_limit: None,
        })
        .collect();
    for (rank, &review) in sorted.iter().enumerate() {
        if phases[review].1 != REVIEW {
            continue;
        }
        // The phases before this review; a review first in order has none and gets no loop.
        let earlier = &sorted[..rank];
        let Some(&previous) = earlier.last() else {
            continue;
        };
        let target = earlier
            .iter()
            .rev()
            .copied()
            .find(|&index| phases[index].1 == IMPLEMENT)
            .unwrap_or(previous);
        edges.push(DefaultEdge {
            from: review,
            to: target,
            kind: EdgeKind::ChangesRequested,
            loop_limit: Some(phases[target].2),
        });
    }
    edges
}

/// An `item_kind` row whose default graph is `graph_id` (the row [`graph_row`] built for the
/// same `kind`) and whose `position` is the kind's index in [`KINDS`].
#[must_use]
pub fn kind_row(
    id: ItemKindId,
    project_id: ProjectId,
    graph_id: StepGraphId,
    position: i32,
    kind: &KindSeed,
    now: DateTime<Utc>,
) -> ItemKind {
    ItemKind {
        id,
        project_id,
        prefix: kind.prefix.to_owned(),
        name: kind.name.to_owned(),
        description: kind.description.to_owned(),
        default_graph_id: graph_id,
        position,
        updated_at: now,
    }
}

/// A version-1 `prompt_template` row. Callers iterate [`crate::prompt::DEFAULT_TEMPLATES`] and
/// pass its `(name, _, body)`; `created_by` is the project's creator on the stores and the
/// fixture user in `fixtures.rs`.
#[must_use]
pub fn template_row(
    id: PromptTemplateId,
    project_id: ProjectId,
    name: &str,
    body: &str,
    created_by: UserId,
    now: DateTime<Utc>,
) -> PromptTemplate {
    PromptTemplate {
        id,
        project_id,
        name: name.to_owned(),
        version: 1,
        body: body.to_owned(),
        created_by,
        created_at: now,
        updated_at: now,
    }
}

/// One built-in `project_type` row (MOD-146 D3): the five columns the six vary. Every built-in is
/// `builtin`, has no `seed` (code holds its recipe, ANA-35 §7.4), `seed_version` 1 and no author;
/// [`project_type_row`] writes those.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinProjectType {
    /// `project_type.slug`.
    pub slug: &'static str,
    /// `project_type.name`.
    pub name: &'static str,
    /// `project_type.description`.
    pub description: &'static str,
    /// `project_type.coding`.
    pub coding: bool,
    /// `project_type.selectable`.
    pub selectable: bool,
}

/// The type every project takes until MOD-148's picker chooses one (MOD-146 D4): the column
/// default of `project.type` in `0021_project_type.sql`.
pub const DEFAULT_PROJECT_TYPE: &str = "software";

/// ANA-35 §7.4's six built-in types, in `slug` byte order, which is the order
/// [`crate::store::WriteStore::project_types`] answers (MOD-146 D5). `0021_project_type.sql`
/// inserts the same six, and `htui-store`'s `tests/migrations.rs` pins the two equal.
pub const PROJECT_TYPES: [BuiltinProjectType; 6] = [
    BuiltinProjectType {
        slug: "docs",
        name: "Documents",
        description: "Documents outlined, drafted and reviewed.",
        coding: false,
        selectable: true,
    },
    BuiltinProjectType {
        slug: "general",
        name: "General",
        description: "Tasks carried out and reviewed.",
        coding: false,
        selectable: true,
    },
    BuiltinProjectType {
        slug: "ops",
        name: "Operations",
        description: "Operations planned, executed and verified; incidents investigated.",
        coding: false,
        selectable: true,
    },
    BuiltinProjectType {
        slug: "research",
        name: "Research",
        description: "Questions answered and research concluded with a verdict.",
        coding: false,
        selectable: true,
    },
    BuiltinProjectType {
        slug: "software",
        name: "Software",
        description: "Code in repositories: analyses, features, fixes.",
        coding: true,
        selectable: true,
    },
    BuiltinProjectType {
        slug: "workspace",
        name: "Workspace",
        description: "A workspace's own items; not offered for new projects.",
        coding: false,
        selectable: false,
    },
];

/// A built-in's `project_type` row, `at` in both stamps. Only `MemStore` calls it, with the
/// epoch; Postgres's rows are the migration's own, stamped by its `now()`.
#[must_use]
pub fn project_type_row(builtin: &BuiltinProjectType, at: DateTime<Utc>) -> ProjectType {
    ProjectType {
        slug: builtin.slug.to_owned(),
        name: builtin.name.to_owned(),
        description: builtin.description.to_owned(),
        coding: builtin.coding,
        builtin: true,
        selectable: builtin.selectable,
        seed: None,
        seed_version: 1,
        created_by: None,
        created_at: at,
        updated_at: at,
    }
}

/// `target.id` of the one built-in `local` target (MOD-130 M1, D2, P2): the box that starts the
/// run. `0040_execution_targets.sql` inserts this row; `MemStore` answers it from its readers.
pub const LOCAL_TARGET_ID: TargetId =
    TargetId::from_uuid(Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0001));

/// `target.name` of the built-in `local` target (MOD-130 M1, D2, P2).
pub const LOCAL_TARGET_NAME: &str = "this box";

/// The built-in `local` target's row, `at` in both stamps (MOD-130 M1, D2, P2). Only `MemStore`
/// calls it, with the epoch; Postgres's row is the migration's own, stamped by its `now()`.
#[must_use]
pub fn local_target(at: DateTime<Utc>) -> Target {
    Target {
        id: LOCAL_TARGET_ID,
        name: LOCAL_TARGET_NAME.to_owned(),
        kind: TargetKind::Local,
        locator: serde_json::Value::Object(serde_json::Map::new()),
        box_id: None,
        probed_at: None,
        probed_by: None,
        probe_error: None,
        image_digest: None,
        retired_at: None,
        created_at: at,
        updated_at: at,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{
        DEFAULT_PROJECT_TYPE, KINDS, PHASES_PER_PROJECT, PROJECT_TYPES, PhaseSeed, default_edges,
        graph_row, kind_row, phase_row, project_type_row, template_row,
    };
    use crate::model::{
        CommandQueue, EdgeId, EdgeKind, Gate, GraphScope, ItemKind, ItemKindId, PhaseId, ProjectId,
        PromptTemplateId, Split, StepGraphEdge, StepGraphId, StepGraphPhase, UserId,
    };
    use crate::prompt::{DEFAULT_TEMPLATES, TemplateRole, body_of};
    use chrono::Utc;

    /// `R-ENT-6`'s five kinds and ANA-2 §4.1's fifteen phases, which are what the seeders count
    /// out and what `PHASES_PER_PROJECT` has to agree with — the fixture mints phase ids from it.
    #[test]
    fn five_kinds_and_fifteen_phases() {
        assert_eq!(KINDS.len(), 5, "R-ENT-6 fixes five kinds");
        assert_eq!(PHASES_PER_PROJECT, 15);
        assert_eq!(
            KINDS
                .iter()
                .map(|kind| kind.phases.len())
                .collect::<Vec<_>>(),
            [2, 4, 3, 3, 3],
            "analysis 2, feature 4, bug/refactor/tooling 3 each"
        );
    }

    /// Both columns are unique per project in the schema (`uq_item_kind_prefix`,
    /// `uq_item_kind_name`), so a duplicate here would refuse the seed on Postgres and go
    /// unnoticed on `MemStore`, whose maps are keyed by id.
    #[test]
    fn kind_names_and_prefixes_are_unique() {
        let names: HashSet<&str> = KINDS.iter().map(|kind| kind.name).collect();
        let prefixes: HashSet<&str> = KINDS.iter().map(|kind| kind.prefix).collect();
        assert_eq!(names.len(), KINDS.len(), "five distinct names");
        assert_eq!(prefixes.len(), KINDS.len(), "five distinct prefixes");
    }

    /// The `item_kind.prefix` CHECK, applied to the table rather than to a request: the seed is
    /// the one writer that never goes through `create_item_kind`'s validation (plan D5).
    #[test]
    fn every_prefix_passes_the_check() {
        for kind in &KINDS {
            assert!(
                ItemKind::prefix_is_valid(kind.prefix),
                "`{}` is not a legal item_kind.prefix",
                kind.prefix
            );
        }
    }

    /// D6.1: `judge` and `handoff` are template roles, never phase names. Nothing refuses a
    /// seed phase called `judge` at runtime — the editor's refusal is milestone 4's — so this
    /// constant-table test is the whole enforcement.
    #[test]
    fn no_seed_phase_is_a_reserved_template_role() {
        for kind in &KINDS {
            for phase in kind.phases {
                assert_eq!(
                    TemplateRole::of_name(phase.name),
                    TemplateRole::Phase,
                    "`{}`/`{}` is a reserved template name",
                    kind.name,
                    phase.name
                );
            }
        }
    }

    /// D6.3: a seeded phase always has the template the seed also writes, so a fresh project can
    /// render every step of every default graph without a hand-written body.
    #[test]
    fn every_phase_name_has_a_shipped_body() {
        for kind in &KINDS {
            for phase in kind.phases {
                assert!(
                    body_of(phase.name).is_some(),
                    "`{}`/`{}` has no DEFAULT_TEMPLATES body",
                    kind.name,
                    phase.name
                );
            }
        }
        assert_eq!(DEFAULT_TEMPLATES.len(), 10, "ANA-5 §5.4's ten");
        for reserved in ["judge", "handoff"] {
            assert!(
                DEFAULT_TEMPLATES.iter().any(|(name, ..)| *name == reserved),
                "the seed writes the reserved `{reserved}` template too"
            );
        }
    }

    /// Phase positions are dense by construction — [`phase_row`] takes the enumeration index —
    /// so what is left to check is that no graph names a phase twice, which would make
    /// `input_kinds` ambiguous and `template_name` collide.
    #[test]
    fn no_graph_names_a_phase_twice() {
        for kind in &KINDS {
            let names: HashSet<&str> = kind.phases.iter().map(|phase| phase.name).collect();
            assert_eq!(
                names.len(),
                kind.phases.len(),
                "`{}` names a phase twice",
                kind.name
            );
        }
    }

    /// The first phase of a graph has nothing upstream to read: it is the step that turns an
    /// item's own body into the graph's first document.
    #[test]
    fn position_zero_takes_no_inputs() {
        for kind in &KINDS {
            assert!(
                kind.phases[0].input_kinds.is_empty(),
                "`{}`'s first phase reads something",
                kind.name
            );
        }
    }

    /// PRD D3 names three and says "none elsewhere", explicitly against HANDOFF's wording, which
    /// would have flagged `plan` on `refactor` and `tooling` too.
    #[test]
    fn gate_hard_is_exactly_the_three_prd_flags() {
        let flagged: Vec<(&str, &str)> = KINDS
            .iter()
            .flat_map(|kind| {
                kind.phases
                    .iter()
                    .filter(|phase| phase.gate_hard)
                    .map(move |phase| (kind.name, phase.name))
            })
            .collect();
        assert_eq!(
            flagged,
            [
                ("analysis", "verdict"),
                ("feature", "prd"),
                ("feature", "plan"),
            ],
            "PRD D3's three hard gates and no fourth"
        );
    }

    /// `input_kinds` holds phase names of the *same* graph (ANA-2 §4.1), so a typo or a name
    /// borrowed from another kind's graph would resolve to no document at all.
    #[test]
    fn every_input_kind_names_a_phase_of_the_same_graph() {
        for kind in &KINDS {
            let names: HashSet<&str> = kind.phases.iter().map(|phase| phase.name).collect();
            for phase in kind.phases {
                for input in phase.input_kinds {
                    assert!(
                        names.contains(input),
                        "`{}`/`{}` reads `{input}`, which is no phase of that graph",
                        kind.name,
                        phase.name
                    );
                }
            }
        }
    }

    /// The four constructors, column by column: what the seeders write and never re-derive.
    #[test]
    fn rows_carry_the_frozen_defaults() {
        let now = Utc::now();
        let project = ProjectId::new();
        let graph_id = StepGraphId::new();
        let feature = &KINDS[1];
        let implement = &feature.phases[2];

        let phase = phase_row(PhaseId::new(), graph_id, 2, implement, now);
        assert_eq!(
            (
                phase.fan_out,
                phase.gate,
                phase.retry_limit,
                phase.isolation,
                phase.command_queue,
                phase.verify_command.as_deref(),
                phase.template_version,
                phase.token_budget,
            ),
            (
                1,
                Gate::Always,
                1,
                None,
                CommandQueue::FanOutOnly,
                None,
                None,
                None
            ),
            "ANA-2 §4.1's frozen defaults"
        );
        assert_eq!(phase.output_kind, "implement");
        assert_eq!(phase.template_name, "implement");
        assert_eq!(phase.input_kinds, ["plan", "review"], "in table order");
        assert_eq!(phase.graph_id, graph_id);
        assert_eq!(phase.position, 2);
        assert_eq!(phase.updated_at, now);
        assert_eq!(
            (
                phase.split,
                phase.palette,
                phase.plan_scope,
                phase.max_parts
            ),
            (Split::None, false, None, None),
            "MOD-137 D7's node defaults"
        );
        assert_eq!(
            (
                phase.planner_persona_id,
                phase.planner_agent_id,
                phase.planner_model.as_deref(),
                phase.integrate_persona_id,
                phase.integrate_agent_id,
                phase.integrate_model.as_deref(),
            ),
            (None, None, None, None, None, None),
            "no divide columns"
        );
        assert_eq!(
            (
                phase.deadline_seconds,
                phase.judge_agent_id,
                phase.judge_model.as_deref()
            ),
            (None, None, None),
            "no deadline and no judge"
        );

        let graph = graph_row(StepGraphId::new(), project, feature, now);
        assert_eq!(graph.name, "feature");
        assert_eq!(graph.description, "Default graph for feature items");
        assert_eq!((graph.created_at, graph.updated_at), (now, now));
        assert_eq!(graph.scope, GraphScope::Project(project));
        assert_eq!(graph.revision, 0, "a seeded graph starts at revision 0");

        let kind = kind_row(ItemKindId::new(), project, graph_id, 1, feature, now);
        assert_eq!(
            (kind.prefix.as_str(), kind.name.as_str()),
            ("FEAT", "feature")
        );
        assert_eq!(kind.description, "New behaviour");
        assert_eq!(kind.default_graph_id, graph_id);
        assert_eq!(kind.position, 1);
        assert_eq!(kind.updated_at, now);

        let author = UserId::new();
        let (name, _, body) = DEFAULT_TEMPLATES[0];
        let template = template_row(PromptTemplateId::new(), project, name, body, author, now);
        assert_eq!(template.name, "prd");
        assert_eq!(template.version, 1, "the seed writes version 1 only");
        assert_eq!(template.body, body);
        assert_eq!(template.created_by, author, "the caller's, not a constant");
        assert_eq!((template.created_at, template.updated_at), (now, now));
    }

    /// `(name, position, retry_limit)` rows of one graph, through [`phase_row`].
    fn graph_of(rows: &[(&'static str, i32, i32)]) -> Vec<StepGraphPhase> {
        let graph = StepGraphId::new();
        rows.iter()
            .map(|&(name, position, retry_limit)| {
                let seed = PhaseSeed {
                    name,
                    input_kinds: &[],
                    gate_hard: false,
                };
                let mut row = phase_row(PhaseId::new(), graph, position, &seed, Utc::now());
                row.retry_limit = retry_limit;
                row
            })
            .collect()
    }

    /// The edges as `(from name, to name, kind, loop_limit)`, ids and predicates aside.
    fn shape(
        phases: &[StepGraphPhase],
        edges: &[StepGraphEdge],
    ) -> Vec<(String, String, EdgeKind, Option<i32>)> {
        let name = |id| {
            phases
                .iter()
                .find(|phase| phase.id == id)
                .map(|phase| phase.name.clone())
                .expect("an endpoint of the graph")
        };
        edges
            .iter()
            .map(|edge| {
                assert_eq!(edge.predicate, None, "default edges carry no predicate");
                (name(edge.from), name(edge.to), edge.kind, edge.loop_limit)
            })
            .collect()
    }

    fn row(
        from: &str,
        to: &str,
        kind: EdgeKind,
        limit: Option<i32>,
    ) -> (String, String, EdgeKind, Option<i32>) {
        (from.to_owned(), to.to_owned(), kind, limit)
    }

    #[test]
    fn default_edges_link_adjacent_phases() {
        let phases = graph_of(&[("a", 0, 1), ("b", 1, 1), ("c", 2, 1), ("d", 3, 1)]);
        let edges = default_edges(&phases, EdgeId::new);
        assert_eq!(
            shape(&phases, &edges),
            [
                row("a", "b", EdgeKind::Next, None),
                row("b", "c", EdgeKind::Next, None),
                row("c", "d", EdgeKind::Next, None),
            ]
        );
        assert!(edges.iter().all(|edge| edge.graph_id == phases[0].graph_id));
        let ids: HashSet<EdgeId> = edges.iter().map(|edge| edge.id).collect();
        assert_eq!(ids.len(), 3, "each edge minted its own id");
    }

    #[test]
    fn default_edges_loop_review_to_the_greatest_earlier_implement() {
        let phases = graph_of(&[("implement", 0, 4), ("docs", 5, 1), ("review", 9, 1)]);
        assert_eq!(
            shape(&phases, &default_edges(&phases, EdgeId::new)),
            [
                row("implement", "docs", EdgeKind::Next, None),
                row("docs", "review", EdgeKind::Next, None),
                row("review", "implement", EdgeKind::ChangesRequested, Some(4)),
            ]
        );
        let twice = graph_of(&[
            ("implement", 0, 2),
            ("x", 1, 1),
            ("implement2", 2, 1),
            ("review", 3, 1),
        ]);
        let loops: Vec<_> = shape(&twice, &default_edges(&twice, EdgeId::new))
            .into_iter()
            .filter(|edge| edge.2 == EdgeKind::ChangesRequested)
            .collect();
        assert_eq!(
            loops,
            [row(
                "review",
                "implement",
                EdgeKind::ChangesRequested,
                Some(2)
            )],
            "only the name `implement` counts"
        );
    }

    #[test]
    fn default_edges_fall_back_to_the_previous_phase() {
        let bug = &KINDS[2];
        assert_eq!(bug.name, "bug");
        let graph = StepGraphId::new();
        let phases: Vec<StepGraphPhase> = bug
            .phases
            .iter()
            .zip(0..)
            .map(|(seed, position)| phase_row(PhaseId::new(), graph, position, seed, Utc::now()))
            .collect();
        assert_eq!(
            shape(&phases, &default_edges(&phases, EdgeId::new)),
            [
                row("reproduce", "fix", EdgeKind::Next, None),
                row("fix", "review", EdgeKind::Next, None),
                row("review", "fix", EdgeKind::ChangesRequested, Some(1)),
            ]
        );
        let gap = graph_of(&[("draft", 0, 2), ("review", 4, 1)]);
        assert_eq!(
            shape(&gap, &default_edges(&gap, EdgeId::new)),
            [
                row("draft", "review", EdgeKind::Next, None),
                row("review", "draft", EdgeKind::ChangesRequested, Some(2)),
            ],
            "previous in position order, not position - 1 (F4)"
        );
    }

    #[test]
    fn default_edges_give_a_first_review_no_loop() {
        let phases = graph_of(&[("review", 0, 1)]);
        assert_eq!(default_edges(&phases, EdgeId::new), []);
        assert_eq!(default_edges(&[], EdgeId::new), []);
    }

    #[test]
    fn default_edges_ignore_slice_order() {
        let phases = graph_of(&[
            ("plan", 0, 1),
            ("implement", 3, 3),
            ("review", 7, 1),
            ("docs", 9, 1),
        ]);
        let mut shuffled = phases.clone();
        shuffled.reverse();
        shuffled.swap(0, 2);
        assert_eq!(
            shape(&phases, &default_edges(&shuffled, EdgeId::new)),
            shape(&phases, &default_edges(&phases, EdgeId::new))
        );
    }

    #[test]
    fn every_seeded_graph_has_its_default_edges() {
        let (mut next, mut loops) = (0, 0);
        for kind in &KINDS {
            let graph = StepGraphId::new();
            let phases: Vec<StepGraphPhase> = kind
                .phases
                .iter()
                .zip(0..)
                .map(|(seed, position)| {
                    phase_row(PhaseId::new(), graph, position, seed, Utc::now())
                })
                .collect();
            let edges = default_edges(&phases, EdgeId::new);
            next += edges
                .iter()
                .filter(|edge| edge.kind == EdgeKind::Next)
                .count();
            loops += edges
                .iter()
                .filter(|edge| edge.kind == EdgeKind::ChangesRequested)
                .count();
        }
        assert_eq!(
            (next, loops),
            (10, 4),
            "fifteen phases in five graphs, four reviews"
        );
    }

    /// MOD-147 D5: a scope row's one kind, `WS`: `plan` (soft gate) then `review` (hard gate),
    /// both with a shipped body, linked by one `next` and one `changes_requested` back to `plan`
    /// (no `implement`, so the rule falls back to the previous phase) at `retry_limit` 1.
    #[test]
    fn the_workspace_kind_is_plan_then_a_hard_review() {
        use super::WORKSPACE_KIND;

        assert!(ItemKind::prefix_is_valid(WORKSPACE_KIND.prefix));
        assert_eq!(
            (WORKSPACE_KIND.prefix, WORKSPACE_KIND.name),
            ("WS", "workspace")
        );
        assert!(
            KINDS
                .iter()
                .all(|kind| kind.prefix != WORKSPACE_KIND.prefix),
            "a user project never gets the WS kind"
        );
        assert_eq!(
            WORKSPACE_KIND.phases,
            &[
                PhaseSeed {
                    name: "plan",
                    input_kinds: &[],
                    gate_hard: false,
                },
                PhaseSeed {
                    name: "review",
                    input_kinds: &["plan"],
                    gate_hard: true,
                },
            ]
        );
        for phase in WORKSPACE_KIND.phases {
            assert!(body_of(phase.name).is_some(), "`{}` has a body", phase.name);
        }
        let graph = StepGraphId::new();
        let phases: Vec<StepGraphPhase> = WORKSPACE_KIND
            .phases
            .iter()
            .zip(0..)
            .map(|(seed, position)| phase_row(PhaseId::new(), graph, position, seed, Utc::now()))
            .collect();
        let edges = default_edges(&phases, EdgeId::new);
        assert_eq!(
            edges
                .iter()
                .map(|edge| (edge.from, edge.to, edge.kind, edge.loop_limit))
                .collect::<Vec<_>>(),
            [
                (phases[0].id, phases[1].id, EdgeKind::Next, None),
                (
                    phases[1].id,
                    phases[0].id,
                    EdgeKind::ChangesRequested,
                    Some(1)
                ),
            ],
            "plan -> review, and review loops back to plan once"
        );
    }

    /// MOD-147 D3: a scope row's slug is `@<workspace slug>`, the one form no user slug takes.
    #[test]
    fn scope_row_slug_is_at_slug() {
        use super::{SCOPE_ROW_TYPE, is_scope_row_slug, scope_row_slug};

        assert_eq!(scope_row_slug("platform"), "@platform");
        assert!(is_scope_row_slug(&scope_row_slug("platform")));
        assert!(!is_scope_row_slug("platform"));
        assert!(!is_scope_row_slug("plat@form"));
        assert!(
            PROJECT_TYPES
                .iter()
                .any(|builtin| builtin.slug == SCOPE_ROW_TYPE && !builtin.selectable),
            "the scope row's type is the hidden built-in"
        );
    }

    /// MOD-138 D4: the projection rule and `default_edges` give the same edges in the same order
    /// (every `next` in position order, then the loops), indices into the slice as given.
    #[test]
    fn default_edge_plan_matches_default_edges_order() {
        use super::{DefaultEdge, default_edge_plan};

        let mut shapes: Vec<Vec<StepGraphPhase>> = KINDS
            .iter()
            .map(|kind| {
                let graph = StepGraphId::new();
                kind.phases
                    .iter()
                    .zip(0..)
                    .map(|(seed, position)| {
                        phase_row(PhaseId::new(), graph, position, seed, Utc::now())
                    })
                    .collect()
            })
            .collect();
        shapes.push(graph_of(&[("draft", 0, 2), ("review", 4, 1)]));
        shapes.push(graph_of(&[
            ("docs", 9, 1),
            ("review", 7, 1),
            ("implement", 3, 3),
            ("plan", 0, 1),
        ]));
        for phases in shapes {
            let projection: Vec<(i32, &str, i32)> = phases
                .iter()
                .map(|phase| (phase.position, phase.name.as_str(), phase.retry_limit))
                .collect();
            let plan: Vec<(PhaseId, PhaseId, EdgeKind, Option<i32>)> =
                default_edge_plan(&projection)
                    .iter()
                    .map(|edge| {
                        (
                            phases[edge.from].id,
                            phases[edge.to].id,
                            edge.kind,
                            edge.loop_limit,
                        )
                    })
                    .collect();
            let edges: Vec<(PhaseId, PhaseId, EdgeKind, Option<i32>)> =
                default_edges(&phases, EdgeId::new)
                    .iter()
                    .map(|edge| (edge.from, edge.to, edge.kind, edge.loop_limit))
                    .collect();
            assert_eq!(plan, edges, "{projection:?}");
        }

        let gap = default_edge_plan(&[(4, "review", 1), (0, "draft", 2)]);
        assert_eq!(
            gap,
            [
                DefaultEdge {
                    from: 1,
                    to: 0,
                    kind: EdgeKind::Next,
                    loop_limit: None,
                },
                DefaultEdge {
                    from: 0,
                    to: 1,
                    kind: EdgeKind::ChangesRequested,
                    loop_limit: Some(2),
                },
            ],
            "indices are into the slice as given, not the sorted order"
        );
        assert_eq!(default_edge_plan(&[]), []);
    }

    /// MOD-146 D3: ANA-35 §7.4's six, unique and in the order the stores answer, each slug
    /// passing `0021_project_type.sql`'s `chk_project_type_slug` (`^[a-z][a-z0-9-]{0,31}$`).
    #[test]
    fn six_project_types_in_slug_byte_order_pass_the_check() {
        assert_eq!(PROJECT_TYPES.len(), 6, "ANA-35 §7.4 fixes six built-ins");
        for pair in PROJECT_TYPES.windows(2) {
            assert!(
                pair[0].slug.as_bytes() < pair[1].slug.as_bytes(),
                "`{}` sorts before `{}` by bytes, so the slugs are unique and in read order",
                pair[0].slug,
                pair[1].slug
            );
        }
        for builtin in &PROJECT_TYPES {
            let bytes = builtin.slug.as_bytes();
            assert!(
                (1..=32).contains(&bytes.len()),
                "`{}` is 1-32 bytes",
                builtin.slug
            );
            assert!(
                bytes[0].is_ascii_lowercase(),
                "`{}` starts with a-z",
                builtin.slug
            );
            assert!(
                bytes
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-'),
                "`{}` is a-z, 0-9 and hyphens",
                builtin.slug
            );
            assert!(
                !builtin.name.trim().is_empty() && !builtin.description.trim().is_empty(),
                "`{}` has a name and a description",
                builtin.slug
            );
        }
    }

    /// MOD-146 D3, D4: `coding` is software's alone, `selectable` is false for workspace alone,
    /// and the default type is a coding type a picker offers.
    #[test]
    fn software_is_the_one_coding_default_and_workspace_the_one_hidden() {
        let coding: Vec<_> = PROJECT_TYPES
            .iter()
            .filter(|builtin| builtin.coding)
            .map(|builtin| builtin.slug)
            .collect();
        assert_eq!(coding, ["software"]);
        let hidden: Vec<_> = PROJECT_TYPES
            .iter()
            .filter(|builtin| !builtin.selectable)
            .map(|builtin| builtin.slug)
            .collect();
        assert_eq!(hidden, ["workspace"]);
        let default = PROJECT_TYPES
            .iter()
            .find(|builtin| builtin.slug == DEFAULT_PROJECT_TYPE)
            .expect("DEFAULT_PROJECT_TYPE names a built-in");
        assert!(default.selectable && default.coding);
    }

    /// MOD-146 D3: a built-in row carries no recipe, version 1, no author and `at` twice.
    #[test]
    fn project_type_row_carries_the_builtin_columns() {
        let at = chrono::DateTime::UNIX_EPOCH;
        let builtin = &PROJECT_TYPES[0];
        let row = project_type_row(builtin, at);
        assert_eq!(
            (
                row.slug.as_str(),
                row.name.as_str(),
                row.description.as_str(),
                row.coding,
                row.selectable,
            ),
            (
                builtin.slug,
                builtin.name,
                builtin.description,
                builtin.coding,
                builtin.selectable,
            )
        );
        assert!(row.builtin);
        assert_eq!(row.seed, None);
        assert_eq!(row.seed_version, 1);
        assert_eq!(row.created_by, None);
        assert_eq!((row.created_at, row.updated_at), (at, at));
    }
}
