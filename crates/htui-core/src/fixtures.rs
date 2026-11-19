//! Demo fixtures (feature `demo`), blueprint §G.
//!
//! Everything here is deterministic: identifiers come from [`demo_uuid`], timestamps from
//! [`demo_at`], and [`demo_data`] is a pure function with no I/O and no randomness. That is what
//! lets the conformance suite (`store::conformance`) assert against a known graph and lets the
//! TUI snapshot tests of MOD-1 compare byte for byte — a wall clock or a random UUID in a fixture
//! row would show up in a rendered frame.
//!
//! The data set is the one `docs/ANA-9.md` §5.10 seeds, filled out with two workspaces, three
//! projects and thirteen items covering the three statuses and the nine item states (MOD-144:
//! the progress states come from each item's latest graph run). MOD-38 adds `htui`'s
//! requirement set (ANA-11 §5): a spec header, two areas, three requirements and five citations,
//! one of them suspect and one a tombstone.
//!
//! One async helper sits here too, [`edit_agent`], for tests that edit a fixture row (MOD-40 plan
//! D5); it is the only item in this module that touches a store.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::model::{
    Activation, Agent, AppUser, Binding, BindingRef, BoxKind, BoxRow, BoxTool, CitationKind,
    Document, EdgeId, EventKind, EventRole, GateOutcome, GraphSnapshot, Isolation, Item, ItemKind,
    ItemKindId, ItemLink, ItemRequirement, ItemRevision, LinkKind, NodeRole, Note, NoteId,
    OsFamily, Persona, PhaseId, Priority, Project, ProjectId, PromptTemplate, PromptTemplateId,
    Requirement, RequirementArea, RequirementAreaId, RequirementId, RequirementRevision,
    RequirementSpec, RequirementState, Resolution, Run, RunKind, RunMode, RunStatus, RunStep,
    RuntimeChanges, SessionEvent, Skill, SkillVersion, SnapshotCandidate, SnapshotGraph,
    SnapshotPhase, SnapshotSettings, SnapshotTemplate, Status, StepGraph, StepGraphEdge,
    StepGraphId, StepGraphPhase, StepId, StepRole, StepStatus, Workspace, WorkspaceId,
    WorkspaceProject,
};
use crate::prompt::DEFAULT_TEMPLATES;
use crate::seed;
use crate::store::{CasOutcome, Result as StoreResult, WriteStore};

/// Milliseconds of `2026-09-03T00:00:00Z`, the timestamp field of every [`demo_uuid`].
pub const DEMO_EPOCH_MS: u64 = 1_788_393_600_000;

/// Seconds of `2026-09-01T00:00:00Z`, the origin [`demo_at`] counts days and hours from.
const DEMO_AT_EPOCH_SECS: i64 = 1_788_220_800;

/// Class code of a `demo_uuid`, one per §5 table. Kept next to [`demo_uuid`] so a new fixture row
/// picks a free code rather than colliding with an existing one.
mod class {
    /// `app_user`.
    pub const USER: u8 = 1;
    /// `box`.
    pub const BOX: u8 = 2;
    /// `workspace`.
    pub const WORKSPACE: u8 = 3;
    /// `project`.
    pub const PROJECT: u8 = 4;
    /// `step_graph`.
    pub const STEP_GRAPH: u8 = 5;
    /// `step_graph_phase`.
    pub const PHASE: u8 = 6;
    /// `item_kind`.
    pub const ITEM_KIND: u8 = 7;
    /// `item`.
    pub const ITEM: u8 = 8;
    /// `item_note`.
    pub const NOTE: u8 = 10;
    /// `document`.
    pub const DOCUMENT: u8 = 11;
    /// `run`.
    pub const RUN: u8 = 12;
    /// `run_step`.
    pub const RUN_STEP: u8 = 13;
    /// `agent`.
    pub const AGENT: u8 = 14;
    /// `prompt_template`.
    pub const PROMPT_TEMPLATE: u8 = 15;
    /// `skill`.
    pub const SKILL: u8 = 16;
    /// `skill_binding`. `skill_version` needs none: its primary key is `(skill_id, version)`.
    pub const SKILL_BINDING: u8 = 17;
    /// `requirement_area` (MOD-38). `requirement_spec`, `requirement_key_counter`,
    /// `requirement_revision` and `item_requirement` need none: their keys are composite.
    pub const REQUIREMENT_AREA: u8 = 18;
    /// `requirement` (MOD-38).
    pub const REQUIREMENT: u8 = 19;
    /// `persona` (MOD-26).
    pub const PERSONA: u8 = 20;
    /// `step_graph_edge` (MOD-137). `phase_part` needs none: its key is `(phase_id, position)`.
    pub const EDGE: u8 = 21;
}

/// A v7-shaped, fully deterministic UUID: 48-bit timestamp = [`DEMO_EPOCH_MS`] + `class` * 1000 +
/// `n`, version nibble 7, variant `0b10`, `rand_a` zero, and `rand_b` carrying `(class, n)` so a
/// fixture id is readable in a failure message.
///
/// `demo_uuid(1, 0) == 01a06490-b7e8-7000-8000-000000000100`.
#[must_use]
pub const fn demo_uuid(class: u8, n: u8) -> Uuid {
    let ms = DEMO_EPOCH_MS + (class as u64) * 1000 + n as u64;
    let b = ms.to_be_bytes();
    Uuid::from_bytes([
        b[2], b[3], b[4], b[5], b[6], b[7], 0x70, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, class,
        n,
    ])
}

/// `2026-09-01T00:00:00Z + day * 24h + hour * 1h`, so no fixture row and no snapshot ever
/// contains a wall clock.
///
/// # Panics
///
/// Never for the day and hour values this module uses; the range check is on the sum of seconds.
#[must_use]
pub fn demo_at(day: i64, hour: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(DEMO_AT_EPOCH_SECS + day * 86_400 + hour * 3_600, 0)
        .expect("demo timestamps are inside the representable range")
}

/// Every identifier of the fixture, named as in the blueprint §G tables.
///
/// Prompt-template ids are not listed: they are generated from the per-project formula in
/// [`demo_data`] and nothing outside this module refers to one. Phase ids are generated the same
/// way and only one is named — [`ids::PHASE_HTUI_IMPLEMENT`], because a `skill_binding` row has to
/// point at a phase for the `R-SKL-2` override to be exercised at all.
pub mod ids {
    use super::{class, demo_uuid};
    use crate::model::{
        AgentId, BoxId, DocumentId, ItemId, ItemKindId, NoteId, PersonaId, PhaseId, ProjectId,
        RequirementAreaId, RequirementId, RunId, SkillBindingId, SkillId, StepGraphId, StepId,
        UserId, WorkspaceId,
    };

    /// Declares the fixture identifiers of one §5 table.
    macro_rules! demo_ids {
        ($( $(#[$meta:meta])* $name:ident : $ty:ident = ($class:expr, $n:expr) ),* $(,)?) => {
            $(
                $(#[$meta])*
                pub const $name: $ty = $ty::from_uuid(demo_uuid($class, $n));
            )*
        };
    }

    demo_ids!(
        /// `app_user` `htui-demo-user`.
        USER: UserId = (class::USER, 0),
        /// `box` `DESKTOP-HTUI`, the box `MemStore::this_box` points at.
        BOX: BoxId = (class::BOX, 0),
        /// `agent` `claude` (`acp`, `subscription`).
        AGENT_CLAUDE: AgentId = (class::AGENT, 0),
        /// `agent` `agy` (`acp`, `subscription` — ANA-4 §5.3; it was `cli`/`per_token` before
        /// MOD-2 corrected the fixture to the seed).
        AGENT_AGY: AgentId = (class::AGENT, 1),
        /// `agent` `claude-cli` (`cli`, `subscription`), MOD-2 D79's third seed row.
        AGENT_CLAUDE_CLI: AgentId = (class::AGENT, 2),
        /// `persona` `reviewer`, the first seed persona (MOD-26 D7).
        PERSONA_REVIEWER: PersonaId = (class::PERSONA, 0),
        /// `persona` `architect`, the second seed persona (MOD-26 D7).
        PERSONA_ARCHITECT: PersonaId = (class::PERSONA, 1),
        /// `workspace` `Platform`.
        WORKSPACE_PLATFORM: WorkspaceId = (class::WORKSPACE, 0),
        /// `workspace` `Graphics`.
        WORKSPACE_GRAPHICS: WorkspaceId = (class::WORKSPACE, 1),
        /// `project` `htui`.
        PROJECT_HTUI: ProjectId = (class::PROJECT, 0),
        /// `project` `agy`.
        PROJECT_AGY: ProjectId = (class::PROJECT, 1),
        /// `project` `vulkan-tutorials`.
        PROJECT_VULKAN: ProjectId = (class::PROJECT, 2),
    );

    demo_ids!(
        /// `item_kind` `ANA` of `htui`.
        KIND_HTUI_ANA: ItemKindId = (class::ITEM_KIND, 0),
        /// `item_kind` `FEAT` of `htui`.
        KIND_HTUI_FEAT: ItemKindId = (class::ITEM_KIND, 1),
        /// `item_kind` `FIX` of `htui`.
        KIND_HTUI_FIX: ItemKindId = (class::ITEM_KIND, 2),
        /// `item_kind` `CLEAN` of `htui`.
        KIND_HTUI_CLEAN: ItemKindId = (class::ITEM_KIND, 3),
        /// `item_kind` `TOOL` of `htui`.
        KIND_HTUI_TOOL: ItemKindId = (class::ITEM_KIND, 4),
        /// `item_kind` `ANA` of `agy`.
        KIND_AGY_ANA: ItemKindId = (class::ITEM_KIND, 5),
        /// `item_kind` `FEAT` of `agy`.
        KIND_AGY_FEAT: ItemKindId = (class::ITEM_KIND, 6),
        /// `item_kind` `FIX` of `agy`.
        KIND_AGY_FIX: ItemKindId = (class::ITEM_KIND, 7),
        /// `item_kind` `CLEAN` of `agy`.
        KIND_AGY_CLEAN: ItemKindId = (class::ITEM_KIND, 8),
        /// `item_kind` `TOOL` of `agy`.
        KIND_AGY_TOOL: ItemKindId = (class::ITEM_KIND, 9),
        /// `item_kind` `ANA` of `vulkan-tutorials`.
        KIND_VULKAN_ANA: ItemKindId = (class::ITEM_KIND, 10),
        /// `item_kind` `FEAT` of `vulkan-tutorials`.
        KIND_VULKAN_FEAT: ItemKindId = (class::ITEM_KIND, 11),
        /// `item_kind` `FIX` of `vulkan-tutorials`.
        KIND_VULKAN_FIX: ItemKindId = (class::ITEM_KIND, 12),
        /// `item_kind` `CLEAN` of `vulkan-tutorials`.
        KIND_VULKAN_CLEAN: ItemKindId = (class::ITEM_KIND, 13),
        /// `item_kind` `TOOL` of `vulkan-tutorials`.
        KIND_VULKAN_TOOL: ItemKindId = (class::ITEM_KIND, 14),
    );

    demo_ids!(
        /// `project` `@platform`, workspace `Platform`'s scope row (MOD-147), in the scope rows'
        /// own id block (`SCOPE_BLOCK`).
        PROJECT_SCOPE_PLATFORM: ProjectId = (class::PROJECT, 200),
        /// `project` `@graphics`, workspace `Graphics`'s scope row (MOD-147).
        PROJECT_SCOPE_GRAPHICS: ProjectId = (class::PROJECT, 201),
        /// `item_kind` `WS` of `@platform`.
        KIND_SCOPE_PLATFORM_WS: ItemKindId = (class::ITEM_KIND, 200),
        /// `item_kind` `WS` of `@graphics`.
        KIND_SCOPE_GRAPHICS_WS: ItemKindId = (class::ITEM_KIND, 201),
        /// Default `step_graph` of `WS` in `@platform`.
        GRAPH_SCOPE_PLATFORM_WS: StepGraphId = (class::STEP_GRAPH, 200),
        /// Default `step_graph` of `WS` in `@graphics`.
        GRAPH_SCOPE_GRAPHICS_WS: StepGraphId = (class::STEP_GRAPH, 201),
    );

    demo_ids!(
        /// Default `step_graph` of `ANA` in `htui`.
        GRAPH_HTUI_ANA: StepGraphId = (class::STEP_GRAPH, 0),
        /// Default `step_graph` of `FEAT` in `htui`.
        GRAPH_HTUI_FEAT: StepGraphId = (class::STEP_GRAPH, 1),
        /// Default `step_graph` of `FIX` in `htui`.
        GRAPH_HTUI_FIX: StepGraphId = (class::STEP_GRAPH, 2),
        /// Default `step_graph` of `CLEAN` in `htui`.
        GRAPH_HTUI_CLEAN: StepGraphId = (class::STEP_GRAPH, 3),
        /// Default `step_graph` of `TOOL` in `htui`.
        GRAPH_HTUI_TOOL: StepGraphId = (class::STEP_GRAPH, 4),
        /// Default `step_graph` of `ANA` in `agy`.
        GRAPH_AGY_ANA: StepGraphId = (class::STEP_GRAPH, 5),
        /// Default `step_graph` of `FEAT` in `agy`.
        GRAPH_AGY_FEAT: StepGraphId = (class::STEP_GRAPH, 6),
        /// Default `step_graph` of `FIX` in `agy`.
        GRAPH_AGY_FIX: StepGraphId = (class::STEP_GRAPH, 7),
        /// Default `step_graph` of `CLEAN` in `agy`.
        GRAPH_AGY_CLEAN: StepGraphId = (class::STEP_GRAPH, 8),
        /// Default `step_graph` of `TOOL` in `agy`.
        GRAPH_AGY_TOOL: StepGraphId = (class::STEP_GRAPH, 9),
        /// Default `step_graph` of `ANA` in `vulkan-tutorials`.
        GRAPH_VULKAN_ANA: StepGraphId = (class::STEP_GRAPH, 10),
        /// Default `step_graph` of `FEAT` in `vulkan-tutorials`.
        GRAPH_VULKAN_FEAT: StepGraphId = (class::STEP_GRAPH, 11),
        /// Default `step_graph` of `FIX` in `vulkan-tutorials`.
        GRAPH_VULKAN_FIX: StepGraphId = (class::STEP_GRAPH, 12),
        /// Default `step_graph` of `CLEAN` in `vulkan-tutorials`.
        GRAPH_VULKAN_CLEAN: StepGraphId = (class::STEP_GRAPH, 13),
        /// Default `step_graph` of `TOOL` in `vulkan-tutorials`.
        GRAPH_VULKAN_TOOL: StepGraphId = (class::STEP_GRAPH, 14),
    );

    demo_ids!(
        /// `htui` `ANA-1`, open over a `done` run ([`RUN_3`]): state `done`.
        HTUI_ANA_1: ItemId = (class::ITEM, 0),
        /// `htui` `ANA-2`, open.
        HTUI_ANA_2: ItemId = (class::ITEM, 1),
        /// `htui` `FEAT-1`, open over a `running` rework run ([`RUN_4`]) after a `done` one
        /// ([`RUN_1`]): state `running`, and the item every detail sub-tab has data for.
        HTUI_FEAT_1: ItemId = (class::ITEM, 2),
        /// `htui` `FEAT-2`, blocked by `FEAT-1`.
        HTUI_FEAT_2: ItemId = (class::ITEM, 3),
        /// `htui` `FEAT-3`, open over a `queued` run ([`RUN_2`]): state `queued`.
        HTUI_FEAT_3: ItemId = (class::ITEM, 4),
        /// `htui` `FIX-1`, closed.
        HTUI_FIX_1: ItemId = (class::ITEM, 5),
        /// `htui` `TOOL-1`, open over an `awaiting_approval` run ([`RUN_5`]): state `needs you`.
        HTUI_TOOL_1: ItemId = (class::ITEM, 6),
        /// `htui` `CLEAN-1`, open over a `failed` run ([`RUN_6`]): state `failed`.
        HTUI_CLEAN_1: ItemId = (class::ITEM, 7),
        /// `agy` `ANA-1`, open over a `done` run ([`RUN_7`]): state `done`.
        AGY_ANA_1: ItemId = (class::ITEM, 8),
        /// `agy` `FEAT-1`, open; links across projects to `htui` `FEAT-2`.
        AGY_FEAT_1: ItemId = (class::ITEM, 9),
        /// `agy` `FIX-1`, open.
        AGY_FIX_1: ItemId = (class::ITEM, 10),
        /// `vulkan-tutorials` `FEAT-1`, open over a `stopped` run ([`RUN_8`]): state `stopped`.
        VULKAN_FEAT_1: ItemId = (class::ITEM, 11),
        /// `vulkan-tutorials` `TOOL-1`, open.
        VULKAN_TOOL_1: ItemId = (class::ITEM, 12),
    );

    demo_ids!(
        /// First note on `htui` `FEAT-1`.
        NOTE_1: NoteId = (class::NOTE, 0),
        /// Second note on `htui` `FEAT-1`.
        NOTE_2: NoteId = (class::NOTE, 1),
        /// `research` v1 of `htui` `ANA-1`, hand-written.
        DOC_ANA_1_RESEARCH: DocumentId = (class::DOCUMENT, 0),
        /// `verdict` v1 of `htui` `ANA-1`, hand-written.
        DOC_ANA_1_VERDICT: DocumentId = (class::DOCUMENT, 1),
        /// `summary` v1 of `htui` `ANA-1`, hand-written.
        DOC_ANA_1_SUMMARY: DocumentId = (class::DOCUMENT, 2),
        /// `prd` v1 of `htui` `FEAT-1`, hand-written.
        DOC_FEAT_1_PRD: DocumentId = (class::DOCUMENT, 3),
        /// `plan` v1 of `htui` `FEAT-1`, produced by [`STEP_PLAN`].
        DOC_FEAT_1_PLAN_V1: DocumentId = (class::DOCUMENT, 4),
        /// `plan` v2 of `htui` `FEAT-1`, produced by [`STEP_PLAN`].
        DOC_FEAT_1_PLAN_V2: DocumentId = (class::DOCUMENT, 5),
        /// `research` v2 of `htui` `ANA-1`, produced by the fan-out winner
        /// [`STEP_R3_RESEARCH_A`].
        DOC_ANA_1_RESEARCH_V2: DocumentId = (class::DOCUMENT, 6),
        /// `research` v3 of `htui` `ANA-1`, produced by the fan-out loser [`STEP_R3_RESEARCH_B`]:
        /// the highest version of its kind and the one ANA-2 §4.2's resolver must skip.
        DOC_ANA_1_RESEARCH_V3: DocumentId = (class::DOCUMENT, 7),
    );

    demo_ids!(
        /// The finished graph run on `htui` `FEAT-1`.
        RUN_1: RunId = (class::RUN, 0),
        /// The queued graph run on `htui` `FEAT-3`.
        RUN_2: RunId = (class::RUN, 1),
        /// `prd` step of [`RUN_1`].
        STEP_PRD: StepId = (class::RUN_STEP, 0),
        /// `plan` step of [`RUN_1`]: the only step with a cached event log.
        STEP_PLAN: StepId = (class::RUN_STEP, 1),
        /// `implement` step of [`RUN_1`].
        STEP_IMPL: StepId = (class::RUN_STEP, 2),
        /// `review` step of [`RUN_1`].
        STEP_REVIEW: StepId = (class::RUN_STEP, 3),
        /// The pending `prd` step of [`RUN_2`].
        STEP_R2_PRD: StepId = (class::RUN_STEP, 4),
        /// The finished fan-out run of `htui` `ANA-1`: one `research` phase, two candidates, a
        /// winner and a loser (blueprint F-P).
        RUN_3: RunId = (class::RUN, 2),
        /// The winning `research` candidate of [`RUN_3`] (`fanout_index` 0).
        STEP_R3_RESEARCH_A: StepId = (class::RUN_STEP, 5),
        /// The losing `research` candidate of [`RUN_3`] (`fanout_index` 1): the fixture's only
        /// `selected = false` row.
        STEP_R3_RESEARCH_B: StepId = (class::RUN_STEP, 6),
        /// MOD-144: the `running` rework run on `htui` `FEAT-1`, after [`RUN_1`]; it holds
        /// `FEAT-2` (a rework un-releases its dependents). Not executing anywhere, no lease.
        RUN_4: RunId = (class::RUN, 3),
        /// MOD-144: the `awaiting_approval` run on `htui` `TOOL-1`, so the item reads `needs you`.
        /// It has no step, so it is not a judge park: a resume walks it as an interrupted run.
        RUN_5: RunId = (class::RUN, 4),
        /// MOD-144: the `failed` run on `htui` `CLEAN-1`.
        RUN_6: RunId = (class::RUN, 5),
        /// MOD-144: the `done` run on `agy` `ANA-1`.
        RUN_7: RunId = (class::RUN, 6),
        /// MOD-144: the `stopped` run on `vulkan-tutorials` `FEAT-1` (MOD-125).
        RUN_8: RunId = (class::RUN, 7),
    );

    demo_ids!(
        /// `step_graph_phase` `implement` of `htui`'s default `FEAT` graph.
        ///
        /// The one phase id the fixture names, for [`BINDING_HTUI_IMPLEMENT_RUST_STYLE`]. `4` is
        /// what the per-project formula in `catalogue` assigns it: `htui` starts at `0`, `ANA`
        /// spends `0..=1` on `research` / `verdict`, and `FEAT`'s four phases run `2..=5`.
        PHASE_HTUI_IMPLEMENT: PhaseId = (class::PHASE, 4),
        /// `skill` `rust-style`, two versions.
        SKILL_RUST_STYLE: SkillId = (class::SKILL, 0),
        /// `skill` `tests`, one version.
        SKILL_TESTS: SkillId = (class::SKILL, 1),
        /// `skill_binding`: `rust-style` on project `htui`, unpinned, position 1.
        BINDING_HTUI_RUST_STYLE: SkillBindingId = (class::SKILL_BINDING, 0),
        /// `skill_binding`: `tests` on project `htui`, unpinned, position 0.
        BINDING_HTUI_TESTS: SkillBindingId = (class::SKILL_BINDING, 1),
        /// `skill_binding`: `rust-style` on `htui`'s `implement` phase, pinned to v1, position 2.
        /// The `R-SKL-2` override of [`BINDING_HTUI_RUST_STYLE`].
        BINDING_HTUI_IMPLEMENT_RUST_STYLE: SkillBindingId = (class::SKILL_BINDING, 2),
    );

    demo_ids!(
        /// `requirement_area` `ENT` of project `htui` (MOD-38 blueprint §8).
        AREA_ENT: RequirementAreaId = (class::REQUIREMENT_AREA, 0),
        /// `requirement_area` `STO` of project `htui`.
        AREA_STO: RequirementAreaId = (class::REQUIREMENT_AREA, 1),
        /// `R-ENT-1`, at v2: amended once by `htui` `ANA-2`, so `ANA-1`'s v1 citation is suspect.
        REQ_ENT_1: RequirementId = (class::REQUIREMENT, 0),
        /// `R-ENT-2`, `later`; `htui` `FEAT-2` holds a tombstoned `reserves` citation of it.
        REQ_ENT_2: RequirementId = (class::REQUIREMENT, 1),
        /// `R-STO-1`, cited by `htui` `FEAT-1` and the closed `FIX-1`.
        REQ_STO_1: RequirementId = (class::REQUIREMENT, 2),
        /// `requirement_area` `PLT` of the Platform workspace's scope row (MOD-149 L8).
        AREA_PLT: RequirementAreaId = (class::REQUIREMENT_AREA, 2),
        /// `requirement_area` `DRV` of project `agy` (MOD-149 L8).
        AREA_DRV: RequirementAreaId = (class::REQUIREMENT_AREA, 3),
        /// `W-PLT-1` in the Platform scope row, split by `agy`'s `R-DRV-1` and nested `W-PLT-1.1`.
        REQ_PLT_1: RequirementId = (class::REQUIREMENT, 3),
        /// `W-PLT-1.1`, nested under `W-PLT-1`; nobody cites it.
        REQ_PLT_1_1: RequirementId = (class::REQUIREMENT, 4),
        /// `R-DRV-1` of `agy`, refining `W-PLT-1` across owners; split into `R-DRV-1.1` and `.2`.
        REQ_DRV_1: RequirementId = (class::REQUIREMENT, 5),
        /// `R-DRV-1.1`, addressed by `agy` `FIX-1` at v1 (in progress).
        REQ_DRV_1_1: RequirementId = (class::REQUIREMENT, 6),
        /// `R-DRV-1.2`; nobody cites it.
        REQ_DRV_1_2: RequirementId = (class::REQUIREMENT, 7),
    );
}

/// The whole fixture: one collection per §5 table `MemStore`'s state holds.
///
/// A store loads it wholesale (`MemStore::from_demo`); nothing here is derived at load time, so
/// two backends loading the same `DemoData` hold the same rows.
#[derive(Debug, Clone, PartialEq)]
pub struct DemoData {
    /// `app_user` rows.
    pub users: Vec<AppUser>,
    /// `box` rows.
    pub boxes: Vec<BoxRow>,
    /// The box this process runs on, for the top bar.
    pub this_box: Option<crate::model::BoxId>,
    /// `workspace` rows.
    pub workspaces: Vec<Workspace>,
    /// `workspace_project` rows.
    pub workspace_projects: Vec<WorkspaceProject>,
    /// `project` rows.
    pub projects: Vec<Project>,
    /// `item_kind` rows.
    pub kinds: Vec<ItemKind>,
    /// `step_graph` rows.
    pub graphs: Vec<StepGraph>,
    /// `step_graph_phase` rows.
    pub phases: Vec<StepGraphPhase>,
    /// `step_graph_edge` rows (MOD-137 D9): each graph's [`seed::default_edges`].
    pub edges: Vec<StepGraphEdge>,
    /// `prompt_template` rows.
    pub templates: Vec<PromptTemplate>,
    /// `agent` rows.
    pub agents: Vec<Agent>,
    /// `persona` rows (MOD-26 D7): the two seeds, re-stamped.
    pub personas: Vec<Persona>,
    /// `skill` rows (§5.6); read-only in MOD-2 (plan D105).
    pub skills: Vec<Skill>,
    /// `skill_version` rows (§5.6).
    pub skill_versions: Vec<SkillVersion>,
    /// `skill_binding` rows (§5.6): project-level and one phase-level override.
    pub skill_bindings: Vec<Binding>,
    /// `box_tool` rows (§5.2): what the prompt's `box` section lists.
    pub box_tools: Vec<BoxTool>,
    /// `item_key_counter` rows, keyed by `(project_id, prefix)` (§4.1).
    pub item_key_counter: HashMap<(ProjectId, String), i32>,
    /// `item` rows.
    pub items: Vec<Item>,
    /// `item_revision` rows: version 1 for every item, so §4.2's ancestor always exists.
    pub revisions: Vec<ItemRevision>,
    /// `item_link` rows, tombstones included.
    pub links: Vec<ItemLink>,
    /// `item_note` rows.
    pub notes: Vec<Note>,
    /// `document` rows, bodies included.
    pub documents: Vec<Document>,
    /// `run` rows.
    pub runs: Vec<Run>,
    /// `run_step` rows.
    pub steps: Vec<RunStep>,
    /// `session_event` rows.
    pub events: Vec<SessionEvent>,
    /// `requirement_spec` rows (ANA-11 §5): HTUI only.
    pub requirement_specs: Vec<RequirementSpec>,
    /// `requirement_area` rows.
    pub requirement_areas: Vec<RequirementArea>,
    /// `requirement_key_counter` rows, keyed by area.
    pub requirement_key_counter: HashMap<RequirementAreaId, i32>,
    /// `requirement_child_counter` rows (MOD-149 D5), keyed by parent: the highest
    /// `child_number` minted.
    pub requirement_child_counter: HashMap<RequirementId, i32>,
    /// `requirement` rows.
    pub requirements: Vec<Requirement>,
    /// `requirement_revision` rows.
    pub requirement_revisions: Vec<RequirementRevision>,
    /// `item_requirement` rows, tombstones included.
    pub item_requirements: Vec<ItemRequirement>,
}

/// Builds the fixture. Pure: no I/O, no randomness, no clock.
#[must_use]
pub fn demo_data() -> DemoData {
    let (kinds, graphs, phases, edges, templates) = catalogue();
    DemoData {
        users: users(),
        boxes: boxes(),
        this_box: Some(ids::BOX),
        workspaces: workspaces(),
        workspace_projects: workspace_projects(),
        projects: projects(),
        kinds,
        graphs,
        phases,
        edges,
        templates,
        agents: agents(),
        personas: personas(),
        skills: skills(),
        skill_versions: skill_versions(),
        skill_bindings: skill_bindings(),
        box_tools: box_tools(),
        item_key_counter: counters(),
        items: items(),
        revisions: revisions(),
        links: links(),
        notes: notes(),
        documents: documents(),
        runs: runs(),
        steps: steps(),
        events: events(),
        requirement_specs: requirement_specs(),
        requirement_areas: requirement_areas(),
        requirement_key_counter: requirement_counters(),
        requirement_child_counter: requirement_child_counters(),
        requirements: requirements(),
        requirement_revisions: requirement_revisions(),
        item_requirements: item_requirements(),
    }
}

/// The moment every catalogue row was created.
fn epoch() -> DateTime<Utc> {
    demo_at(0, 0)
}

/// `app_user` (§5.2): version one seeds exactly one row.
fn users() -> Vec<AppUser> {
    vec![AppUser {
        id: ids::USER,
        name: "htui-demo-user".to_owned(),
        email: Some("htui-demo-user@example.invalid".to_owned()),
        created_at: epoch(),
        updated_at: epoch(),
    }]
}

/// `box` (§5.2): the one box the demo runs on.
fn boxes() -> Vec<BoxRow> {
    vec![BoxRow {
        id: ids::BOX,
        user_id: ids::USER,
        hostname: "DESKTOP-HTUI".to_owned(),
        os_family: Some(OsFamily::Windows),
        os_version: "10.0.26200".to_owned(),
        arch: "x86_64".to_owned(),
        cpu: "AMD Ryzen 9 7950X".to_owned(),
        ram_mb: Some(65_536),
        gpu_present: true,
        gpu_vendor: Some("nvidia".to_owned()),
        htui_version: "0.1.0".to_owned(),
        probed_tags: strings(&["rust", "msvc", "cmake"]),
        declared_tags: strings(&["gpu"]),
        quirks: String::new(),
        settings: json!({ "max_concurrent_items": 2 }),
        registered_at: epoch(),
        last_seen_at: demo_at(2, 8),
        last_probed_at: Some(epoch()),
        updated_at: demo_at(2, 8),
        edit_version: 0,
        kind: BoxKind::Machine,
        parent_box_id: None,
    }]
}

/// `agent` (§5.7, §5.10): every agent the seed installs.
///
/// **The real seed rows, re-stamped** — [`seed_rows`](crate::model::agent::seed_rows) with the
/// fixture's deterministic ids and epoch in place of the minted id and wall clock. The fixture
/// used to carry its own hand-written pair (`claude` with `["claude","--acp"]`, `agy` as
/// `cli`/`per_token`/`["agy","run"]`), which was wrong in every field ANA-4 §5.3 settles: the
/// argv shape predates §5.1, and `claude-agent-acp` is the one artifact `htui` must never spawn by
/// name. A demo agent that cannot launch is a trap for MOD-2's own tests, so the fixture is
/// derived from the seed rather than kept beside it.
///
/// # Panics
/// When the id array and the seed no longer have the same length. The pairing used to be a plain
/// `zip`, which stops at the shorter side **silently**: a seed row added by a later milestone
/// simply vanished from the demo registry, and every fixture-based test went on passing over a
/// registry smaller than the one a real box seeds. The length is therefore checked first, so
/// adding a seed without an id fails loudly here rather than quietly everywhere else.
fn agents() -> Vec<Agent> {
    let ids = [ids::AGENT_CLAUDE, ids::AGENT_AGY, ids::AGENT_CLAUDE_CLI];
    let seeds = crate::model::agent::seed_rows(epoch());
    assert_eq!(
        seeds.len(),
        ids.len(),
        "every seed row owns a fixture id, or `zip` would drop it"
    );
    seeds
        .into_iter()
        .zip(ids)
        .map(|(agent, id)| Agent { id, ..agent })
        .collect()
}

/// `persona` (MOD-26 D7, B-3): every persona the seed installs, re-stamped with the fixture's ids
/// and epoch exactly as [`agents`] re-stamps the agent seeds.
///
/// # Panics
/// When the id array and the seed no longer have the same length, for [`agents`]' reason: a seed
/// persona without a fixture id must fail here rather than vanish from the demo registry.
fn personas() -> Vec<Persona> {
    let ids = [ids::PERSONA_REVIEWER, ids::PERSONA_ARCHITECT];
    let seeds = crate::model::persona::seed_rows(epoch());
    assert_eq!(
        seeds.len(),
        ids.len(),
        "every seed persona owns a fixture id, or `zip` would drop it"
    );
    seeds
        .into_iter()
        .zip(ids)
        .map(|(persona, id)| Persona { id, ..persona })
        .collect()
}

/// `skill` (§5.6): two library entries, read-only in this milestone (plan D105).
fn skills() -> Vec<Skill> {
    [
        (
            ids::SKILL_RUST_STYLE,
            "rust-style",
            "House Rust conventions: no `unwrap` off the test path, one error enum per crate",
        ),
        (
            ids::SKILL_TESTS,
            "tests",
            "How this workspace writes tests: named cases, assertions that carry their reason",
        ),
    ]
    .into_iter()
    .map(|(id, name, description)| Skill {
        id,
        name: name.to_owned(),
        description: description.to_owned(),
        created_by: ids::USER,
        created_at: epoch(),
        updated_at: epoch(),
    })
    .collect()
}

/// `skill_version` (§5.6): `rust-style` at v1 and v2, `tests` at v1.
///
/// Two versions of one skill is what makes a `pinned_version` observable — an unpinned binding
/// follows v2 and the phase-level pin holds v1, so
/// [`Binding::version_in_force`](crate::model::Binding::version_in_force) has something
/// to resolve.
fn skill_versions() -> Vec<SkillVersion> {
    [
        (ids::SKILL_RUST_STYLE, 1, "Prefer `expect` with a reason."),
        (
            ids::SKILL_RUST_STYLE,
            2,
            "Prefer `expect` with a reason. One error enum per crate.",
        ),
        (ids::SKILL_TESTS, 1, "Name the case after the rule it pins."),
    ]
    .into_iter()
    .map(|(skill_id, version, body)| SkillVersion {
        skill_id,
        version,
        body: body.to_owned(),
        source: json!({}),
        created_by: ids::USER,
        created_at: epoch(),
    })
    .collect()
}

/// `skill_binding` (§5.6): two project-level bindings on `htui` and one phase-level override.
///
/// The override is the `R-SKL-2` case of `docs/ANA-5.md` §4.2: `rust-style` is bound at the
/// project **and** at `htui`'s `implement` phase, so a resolution that forgot to collapse would
/// render it twice. The positions are deliberately not the render order — `tests` sits at 0 and
/// the phase binding at 2 — so a read that kept the project order would be caught.
fn skill_bindings() -> Vec<Binding> {
    [
        (
            ids::BINDING_HTUI_RUST_STYLE,
            ids::SKILL_RUST_STYLE,
            None,
            None,
            1,
        ),
        (ids::BINDING_HTUI_TESTS, ids::SKILL_TESTS, None, None, 0),
        (
            ids::BINDING_HTUI_IMPLEMENT_RUST_STYLE,
            ids::SKILL_RUST_STYLE,
            Some(ids::PHASE_HTUI_IMPLEMENT),
            Some(1),
            2,
        ),
    ]
    .into_iter()
    .map(
        |(id, skill_id, phase_id, pinned_version, position)| Binding {
            id,
            target: BindingRef::Skill(skill_id),
            workspace_id: None,
            project_id: Some(ids::PROJECT_HTUI),
            item_kind_id: None,
            phase_id,
            pinned_version,
            position,
            activation: Activation::Always,
            globs: Vec::new(),
            languages: Vec::new(),
            updated_at: epoch(),
        },
    )
    .collect()
}

/// `box_tool` (§5.2): what the probe found on the one demo box.
///
/// Deliberately not in name order, and one row with an empty version:
/// [`BoxProfile::project`](crate::model::BoxProfile::project) sorts by name bytes and renders a
/// version-less tool as the bare name, and a fixture already sorted would prove neither.
fn box_tools() -> Vec<BoxTool> {
    [
        ("rustc", "1.98.0"),
        ("cargo", "1.98.0"),
        ("git", "2.51.0"),
        ("cmake", ""),
    ]
    .into_iter()
    .map(|(name, version)| BoxTool {
        box_id: ids::BOX,
        name: name.to_owned(),
        version: version.to_owned(),
        path: format!("/usr/bin/{name}"),
        probed_at: epoch(),
    })
    .collect()
}

/// `workspace` (§5.3).
fn workspaces() -> Vec<Workspace> {
    vec![
        Workspace {
            id: ids::WORKSPACE_PLATFORM,
            slug: "platform".to_owned(),
            name: "Platform".to_owned(),
            description: "The agent platform and its driver".to_owned(),
            created_by: ids::USER,
            created_at: epoch(),
            updated_at: epoch(),
        },
        Workspace {
            id: ids::WORKSPACE_GRAPHICS,
            slug: "graphics".to_owned(),
            name: "Graphics".to_owned(),
            description: "Rendering experiments".to_owned(),
            created_by: ids::USER,
            created_at: epoch(),
            updated_at: epoch(),
        },
    ]
}

/// `workspace_project` (§5.3): membership and order.
fn workspace_projects() -> Vec<WorkspaceProject> {
    vec![
        WorkspaceProject {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: ids::PROJECT_HTUI,
            position: 0,
        },
        WorkspaceProject {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: ids::PROJECT_AGY,
            position: 1,
        },
        WorkspaceProject {
            workspace_id: ids::WORKSPACE_GRAPHICS,
            project_id: ids::PROJECT_VULKAN,
            position: 0,
        },
    ]
}

/// `(id, slug, name, description)` of the three demo projects, in `demo_uuid` order.
const PROJECT_SPECS: [(ProjectId, &str, &str, &str); 3] = [
    (
        ids::PROJECT_HTUI,
        "htui",
        "htui",
        "The terminal UI and orchestrator",
    ),
    (ids::PROJECT_AGY, "agy", "agy", "The agent driver"),
    (
        ids::PROJECT_VULKAN,
        "vulkan-tutorials",
        "Vulkan Tutorials",
        "Renderer walkthroughs",
    ),
];

/// `(workspace, scope row, workspace slug, workspace name)` of the two demo scope rows (MOD-147),
/// in `demo_uuid` order.
const SCOPE_SPECS: [(WorkspaceId, ProjectId, &str, &str); 2] = [
    (
        ids::WORKSPACE_PLATFORM,
        ids::PROJECT_SCOPE_PLATFORM,
        "platform",
        "Platform",
    ),
    (
        ids::WORKSPACE_GRAPHICS,
        ids::PROJECT_SCOPE_GRAPHICS,
        "graphics",
        "Graphics",
    ),
];

/// First `n` of the scope rows' id block (MOD-147): above every per-project stride (the highest
/// is the phases', 45 for three projects), so no project's rows reach it.
const SCOPE_BLOCK: u8 = 200;

/// `project` (§5.3): the three demo projects, then the two workspaces' scope rows (MOD-147), as
/// `create_workspace` writes one — `@<slug>`, the workspace's name, type `workspace`, `{}`
/// settings, no secret.
fn projects() -> Vec<Project> {
    let scope_rows = SCOPE_SPECS
        .iter()
        .map(|(workspace, id, slug, name)| Project {
            id: *id,
            slug: seed::scope_row_slug(slug),
            name: (*name).to_owned(),
            description: String::new(),
            project_type: seed::SCOPE_ROW_TYPE.to_owned(),
            owner_workspace_id: Some(*workspace),
            secret_provider: None,
            secret_scope: None,
            settings: json!({}),
            target_id: None,
            created_by: ids::USER,
            created_at: epoch(),
            updated_at: epoch(),
        });
    PROJECT_SPECS
        .iter()
        .map(|(id, slug, name, description)| Project {
            id: *id,
            slug: (*slug).to_owned(),
            name: (*name).to_owned(),
            description: (*description).to_owned(),
            project_type: seed::DEFAULT_PROJECT_TYPE.to_owned(),
            owner_workspace_id: None,
            secret_provider: None,
            secret_scope: None,
            settings: json!({
                "token_budget": 120_000,
                "retention_days": null,
                "keep_raw_events": false,
            }),
            target_id: None,
            created_by: ids::USER,
            created_at: epoch(),
            updated_at: epoch(),
        })
        .chain(scope_rows)
        .collect()
}

/// [`catalogue`]'s rows: kinds, graphs, phases, edges (MOD-137 D9) and templates.
type Catalogue = (
    Vec<ItemKind>,
    Vec<StepGraph>,
    Vec<StepGraphPhase>,
    Vec<StepGraphEdge>,
    Vec<PromptTemplate>,
);

/// Kinds, their default graphs, the graphs' phases and edges, and one template version per default
/// template name, all built through [`seed`]'s constructors with [`demo_uuid`] ids.
///
/// Ids follow blueprint §G: kind and graph `n` are `project_index * KINDS.len() + kind_index`,
/// phases are numbered across the whole project ([`seed::PHASES_PER_PROJECT`] per project),
/// templates are `project_index * DEFAULT_TEMPLATES.len() + template_index`. Edges (MOD-137 D9)
/// are [`seed::default_edges`] per graph, numbered by one running counter across the fixture:
/// fourteen per project, forty-two in all, below the `u8` ceiling of [`demo_uuid`].
///
/// Every stride is the length of the table it indexes and not a literal, because it is a
/// primary-key input and not a formatting choice: [`demo_uuid`] is a pure function of
/// `(class, n)`, so a stride below the number of rows per project hands project *i*'s first row
/// the id project *i−1*'s late rows already hold, and `load_demo` fails on the second insert
/// (blueprint E-5, when the template stride was `8` for eight names).
///
/// The two workspaces' scope rows (MOD-147) follow, seeded as `create_workspace` seeds one (the
/// [`seed::WORKSPACE_KIND`], its graph, two phases, two default edges, the ten templates), in
/// their own id block from [`SCOPE_BLOCK`]: kind and graph `SCOPE_BLOCK + scope_index`, phases
/// `SCOPE_BLOCK + scope_index * 2 + position`, edges one counter from `SCOPE_BLOCK`, templates
/// `SCOPE_BLOCK + scope_index * DEFAULT_TEMPLATES.len() + template_index` (highest 219).
fn catalogue() -> Catalogue {
    let kinds_per_project = seed::KINDS.len() as u8;
    let phases_per_project = seed::PHASES_PER_PROJECT as u8;
    let templates_per_project = DEFAULT_TEMPLATES.len() as u8;

    let mut kinds = Vec::new();
    let mut graphs = Vec::new();
    let mut phases = Vec::new();
    let mut edges = Vec::new();
    let mut templates = Vec::new();
    let mut edge_n: u8 = 0;

    for (project_index, (project_id, _, _, _)) in PROJECT_SPECS.iter().enumerate() {
        let project_index = project_index as u8;
        let mut phase_n = project_index * phases_per_project;

        for (kind_index, kind) in seed::KINDS.iter().enumerate() {
            let n = project_index * kinds_per_project + kind_index as u8;
            let graph = seed::graph_row(
                StepGraphId::from_uuid(demo_uuid(class::STEP_GRAPH, n)),
                *project_id,
                kind,
                epoch(),
            );
            let graph_id = graph.id;
            graphs.push(graph);
            kinds.push(seed::kind_row(
                ItemKindId::from_uuid(demo_uuid(class::ITEM_KIND, n)),
                *project_id,
                graph_id,
                kind_index as i32,
                kind,
                epoch(),
            ));

            let graph_phases: Vec<StepGraphPhase> = kind
                .phases
                .iter()
                .enumerate()
                .map(|(position, phase)| {
                    let row = seed::phase_row(
                        PhaseId::from_uuid(demo_uuid(class::PHASE, phase_n)),
                        graph_id,
                        position as i32,
                        phase,
                        epoch(),
                    );
                    phase_n += 1;
                    row
                })
                .collect();
            edges.extend(seed::default_edges(&graph_phases, || {
                let id = EdgeId::from_uuid(demo_uuid(class::EDGE, edge_n));
                edge_n += 1;
                id
            }));
            phases.extend(graph_phases);
        }

        for (template_index, (name, _, body)) in DEFAULT_TEMPLATES.iter().enumerate() {
            templates.push(seed::template_row(
                PromptTemplateId::from_uuid(demo_uuid(
                    class::PROMPT_TEMPLATE,
                    project_index * templates_per_project + template_index as u8,
                )),
                *project_id,
                name,
                body,
                ids::USER,
                epoch(),
            ));
        }
    }

    // MOD-147: each workspace's scope row, in its own id block so no per-project stride reaches it.
    let kind = &seed::WORKSPACE_KIND;
    let ws_phases = kind.phases.len() as u8;
    let mut scope_edge_n = SCOPE_BLOCK;
    for (scope_index, (_, project_id, _, _)) in SCOPE_SPECS.iter().enumerate() {
        let scope_index = scope_index as u8;
        let n = SCOPE_BLOCK + scope_index;
        let graph = seed::graph_row(
            StepGraphId::from_uuid(demo_uuid(class::STEP_GRAPH, n)),
            *project_id,
            kind,
            epoch(),
        );
        let graph_id = graph.id;
        graphs.push(graph);
        kinds.push(seed::kind_row(
            ItemKindId::from_uuid(demo_uuid(class::ITEM_KIND, n)),
            *project_id,
            graph_id,
            0,
            kind,
            epoch(),
        ));
        let graph_phases: Vec<StepGraphPhase> = kind
            .phases
            .iter()
            .enumerate()
            .map(|(position, phase)| {
                seed::phase_row(
                    PhaseId::from_uuid(demo_uuid(
                        class::PHASE,
                        SCOPE_BLOCK + scope_index * ws_phases + position as u8,
                    )),
                    graph_id,
                    position as i32,
                    phase,
                    epoch(),
                )
            })
            .collect();
        edges.extend(seed::default_edges(&graph_phases, || {
            let id = EdgeId::from_uuid(demo_uuid(class::EDGE, scope_edge_n));
            scope_edge_n += 1;
            id
        }));
        phases.extend(graph_phases);
        for (template_index, (name, _, body)) in DEFAULT_TEMPLATES.iter().enumerate() {
            templates.push(seed::template_row(
                PromptTemplateId::from_uuid(demo_uuid(
                    class::PROMPT_TEMPLATE,
                    SCOPE_BLOCK + scope_index * templates_per_project + template_index as u8,
                )),
                *project_id,
                name,
                body,
                ids::USER,
                epoch(),
            ));
        }
    }

    (kinds, graphs, phases, edges, templates)
}

/// `item_key_counter` (§4.1) after the fixture is loaded: the highest number ever minted per
/// `(project, prefix)`, so the next mint continues rather than collides.
fn counters() -> HashMap<(ProjectId, String), i32> {
    [
        (ids::PROJECT_HTUI, "ANA", 2),
        (ids::PROJECT_HTUI, "FEAT", 3),
        (ids::PROJECT_HTUI, "FIX", 1),
        (ids::PROJECT_HTUI, "TOOL", 1),
        (ids::PROJECT_HTUI, "CLEAN", 1),
        (ids::PROJECT_AGY, "ANA", 1),
        (ids::PROJECT_AGY, "FEAT", 1),
        (ids::PROJECT_AGY, "FIX", 1),
        (ids::PROJECT_VULKAN, "FEAT", 1),
        (ids::PROJECT_VULKAN, "TOOL", 1),
    ]
    .into_iter()
    .map(|(project_id, prefix, last_value)| ((project_id, prefix.to_owned()), last_value))
    .collect()
}

/// One row of the blueprint §G item table.
struct ItemSpec {
    /// `demo_uuid(8, n)`.
    n: u8,
    /// `item.project_id`.
    project_id: ProjectId,
    /// `item.kind_id`.
    kind_id: ItemKindId,
    /// `item.key_prefix`.
    prefix: &'static str,
    /// `item.key_number`.
    number: i32,
    /// `item.title`.
    title: &'static str,
    /// `item.status`.
    status: Status,
    /// `item.priority`.
    priority: i16,
    /// `item.required_tags`.
    tags: &'static [&'static str],
    /// `item.body`.
    body: &'static str,
    /// Whether `item.closed_at` is set.
    closed: bool,
}

/// Body of `htui` `ANA-1`: three short paragraphs.
const ANA_1_BODY: &str = "\
The store seam is the one interface every other module reaches through, so it is settled first.

Postgres holds the truth; every box keeps a read-only cache it refreshes on connect. Writes are
compare-and-set on a version column, so a losing edit is shown against its common ancestor rather
than silently dropped.

Item keys are minted from a per-project counter table, which keeps numbers gapless and lets the
legacy importer align the counter above the numbers it brings in.";

/// Body of `htui` `FEAT-1`: long enough that the detail pane has to scroll.
const FEAT_1_BODY: &str = "\
Stand up the terminal application: a workspace-scoped shell with a tab strip, a top bar and a
backlog tab, all reading through the store seam.

Shape
- Two crates: `htui-core` holds the domain model and the store traits, `htui` holds the terminal
  application. Nothing in the view layer holds a store handle.
- A store worker task owns the backend. The UI sends a request, the worker replies, the event
  loop folds the reply into state. Three select arms: terminal events, store replies, a tick.
- Tabs, detail sub-tabs and overlays are trait objects in registries, so a later module adds a
  screen by registering it rather than by editing the loop.

Scope
- Backlog list grouped by project and key prefix, with the five detail sub-tabs: body, runs,
  graph, documents, notes.
- A workspace switcher overlay, opened with `w`.
- The top bar reads workspace, box, store label and the active run count.

Out of scope
- Editing anything. Filters, actions and the item editor are MOD-13.
- Driving an agent; the chat tab is MOD-2.
- Any real database. MOD-1 runs against the in-memory store and its demo fixture.

Done when
- `cargo run -- --demo` opens on the backlog of the Platform workspace.
- The snapshot tests render at 100x30 and every sub-tab has an empty state.
- The terminal is restored on quit, on panic and on an error out of the run loop.";

/// The thirteen items of blueprint §G, in `demo_uuid` order.
const ITEM_SPECS: [ItemSpec; 13] = [
    ItemSpec {
        n: 0,
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_ANA,
        prefix: "ANA",
        number: 1,
        title: "Data model, box registry and sync topology",
        status: Status::Open,
        priority: 0,
        tags: &[],
        body: ANA_1_BODY,
        closed: false,
    },
    ItemSpec {
        n: 1,
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_ANA,
        prefix: "ANA",
        number: 2,
        title: "Orchestrator step graphs and gates",
        status: Status::Open,
        priority: 0,
        tags: &[],
        body: "",
        closed: false,
    },
    ItemSpec {
        n: 2,
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_FEAT,
        prefix: "FEAT",
        number: 1,
        title: "TUI scaffold",
        status: Status::Open,
        priority: 2,
        tags: &["rust"],
        body: FEAT_1_BODY,
        closed: false,
    },
    ItemSpec {
        n: 3,
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_FEAT,
        prefix: "FEAT",
        number: 2,
        title: "Agent driver and chat tab",
        status: Status::Blocked,
        priority: 0,
        tags: &["rust"],
        body: "",
        closed: false,
    },
    ItemSpec {
        n: 4,
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_FEAT,
        prefix: "FEAT",
        number: 3,
        title: "Postgres store and cache",
        status: Status::Open,
        priority: 1,
        tags: &["rust"],
        body: "",
        closed: false,
    },
    ItemSpec {
        n: 5,
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_FIX,
        prefix: "FIX",
        number: 1,
        title: "Terminal left raw after panic",
        status: Status::Closed,
        priority: 0,
        tags: &[],
        body: "",
        closed: true,
    },
    ItemSpec {
        n: 6,
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_TOOL,
        prefix: "TOOL",
        number: 1,
        title: "CI matrix for the three OSes",
        status: Status::Open,
        priority: 0,
        tags: &["docker"],
        body: "",
        closed: false,
    },
    ItemSpec {
        n: 7,
        project_id: ids::PROJECT_HTUI,
        kind_id: ids::KIND_HTUI_CLEAN,
        prefix: "CLEAN",
        number: 1,
        title: "Drop the legacy markdown exporter",
        status: Status::Open,
        priority: 0,
        tags: &[],
        body: "",
        closed: false,
    },
    ItemSpec {
        n: 8,
        project_id: ids::PROJECT_AGY,
        kind_id: ids::KIND_AGY_ANA,
        prefix: "ANA",
        number: 1,
        title: "Prompt assembly survey",
        status: Status::Open,
        priority: 0,
        tags: &[],
        body: "",
        closed: false,
    },
    ItemSpec {
        n: 9,
        project_id: ids::PROJECT_AGY,
        kind_id: ids::KIND_AGY_FEAT,
        prefix: "FEAT",
        number: 1,
        title: "ACP transport upgrade",
        status: Status::Open,
        priority: 0,
        tags: &["rust"],
        body: "",
        closed: false,
    },
    ItemSpec {
        n: 10,
        project_id: ids::PROJECT_AGY,
        kind_id: ids::KIND_AGY_FIX,
        prefix: "FIX",
        number: 1,
        title: "Session leak on cancel",
        status: Status::Open,
        priority: 0,
        tags: &[],
        body: "",
        closed: false,
    },
    ItemSpec {
        n: 11,
        project_id: ids::PROJECT_VULKAN,
        kind_id: ids::KIND_VULKAN_FEAT,
        prefix: "FEAT",
        number: 1,
        title: "Chapter 12 parity",
        status: Status::Open,
        priority: 0,
        tags: &["gpu", "vulkan"],
        body: "",
        closed: false,
    },
    ItemSpec {
        n: 12,
        project_id: ids::PROJECT_VULKAN,
        kind_id: ids::KIND_VULKAN_TOOL,
        prefix: "TOOL",
        number: 1,
        title: "Shader build script",
        status: Status::Open,
        priority: 0,
        tags: &["cmake"],
        body: "",
        closed: false,
    },
];

/// `item` (§5.5). `created_at` is `demo_at(0, n)` and `updated_at` `demo_at(1, n)`, so the rows
/// are distinguishable without a clock.
fn items() -> Vec<Item> {
    ITEM_SPECS
        .iter()
        .map(|spec| Item {
            id: crate::model::ItemId::from_uuid(demo_uuid(class::ITEM, spec.n)),
            project_id: spec.project_id,
            kind_id: spec.kind_id,
            key_prefix: spec.prefix.to_owned(),
            key_number: spec.number,
            key: format!("{}-{}", spec.prefix, spec.number),
            title: spec.title.to_owned(),
            body: spec.body.to_owned(),
            status: spec.status,
            priority: spec.priority,
            required_tags: strings(spec.tags),
            touched_paths: Vec::new(),
            step_graph_id: None,
            target_id: None,
            version: 1,
            created_by: ids::USER,
            created_at: demo_at(0, i64::from(spec.n)),
            updated_at: demo_at(1, i64::from(spec.n)),
            closed_at: spec.closed.then(|| demo_at(1, i64::from(spec.n))),
            resolution: (spec.status == Status::Closed).then_some(Resolution::Done),
        })
        .collect()
}

/// `item_revision` (§5.5): version 1 for every item, `reason = "created"` (§4.2).
fn revisions() -> Vec<ItemRevision> {
    items()
        .into_iter()
        .map(|item| ItemRevision {
            item_id: item.id,
            version: 1,
            title: item.title,
            body: item.body,
            required_tags: item.required_tags,
            author_id: ids::USER,
            box_id: Some(ids::BOX),
            reason: "created".to_owned(),
            created_at: item.created_at,
        })
        .collect()
}

/// `item_link` (§5.5): eleven live edges and one tombstone.
///
/// Rows eight to twelve are `docs/ANA-5.md` §4.3's walk made testable, all five hanging off
/// `agy` `FIX-1` so no pinned set of the first seven moves:
///
/// ```text
///                 AGY_FIX_1
///    blocked_by /     | origin      \ origin
///    AGY_ANA_1        HTUI_TOOL_1    VULKAN_FEAT_1   (depth 1)
///  blocked_by \       / blocked_by
///              HTUI_ANA_1                            (depth 2, by two paths)
/// ```
///
/// `HTUI_ANA_1` is the diamond: reached at depth 2 down both arms, it must appear **once**.
/// `AGY_ANA_1` and `HTUI_TOOL_1` are in the Platform workspace with no `summary` document, so they
/// are the amended query's third render state (`in_scope`, no summary). `VULKAN_FEAT_1` is in the
/// Graphics workspace, so it is the `R-PRM-2` stub.
///
/// Nothing here disturbs what is already pinned. `links_hops_1_vs_2` pins the exact hop-1 and
/// hop-2 sets of `HTUI_FEAT_2` and no new edge touches `FEAT_2`, `FEAT_1` or `AGY_FEAT_1`. The
/// ready list keeps `AGY_FIX_1`, because the only `blocked_by` added from an **open** item points
/// at `AGY_ANA_1`, which is `done` and so terminal (§7.4).
fn links() -> Vec<ItemLink> {
    let specs: [(crate::model::ItemId, LinkKind, crate::model::ItemId, bool); 12] = [
        (ids::HTUI_FEAT_1, LinkKind::Origin, ids::HTUI_ANA_1, false),
        (
            ids::HTUI_FEAT_2,
            LinkKind::BlockedBy,
            ids::HTUI_FEAT_1,
            false,
        ),
        (ids::HTUI_FEAT_3, LinkKind::Origin, ids::HTUI_ANA_1, false),
        (ids::HTUI_FEAT_3, LinkKind::Relates, ids::HTUI_FEAT_1, false),
        (
            ids::HTUI_CLEAN_1,
            LinkKind::Supersedes,
            ids::HTUI_FIX_1,
            false,
        ),
        (ids::AGY_FEAT_1, LinkKind::Relates, ids::HTUI_FEAT_2, false),
        (ids::HTUI_TOOL_1, LinkKind::Relates, ids::HTUI_FEAT_1, true),
        // ANA-5 §4.3's walk, rooted at `agy` FIX-1.
        (ids::AGY_FIX_1, LinkKind::BlockedBy, ids::AGY_ANA_1, false),
        (ids::AGY_FIX_1, LinkKind::Origin, ids::HTUI_TOOL_1, false),
        (ids::AGY_ANA_1, LinkKind::BlockedBy, ids::HTUI_ANA_1, false),
        (
            ids::HTUI_TOOL_1,
            LinkKind::BlockedBy,
            ids::HTUI_ANA_1,
            false,
        ),
        (ids::AGY_FIX_1, LinkKind::Origin, ids::VULKAN_FEAT_1, false),
    ];
    specs
        .into_iter()
        .enumerate()
        .map(|(index, (from_item_id, kind, to_item_id, tombstoned))| {
            let created_at = demo_at(2, index as i64);
            let deleted_at = tombstoned.then(|| demo_at(2, 9));
            ItemLink {
                from_item_id,
                to_item_id,
                kind,
                proposed_by_step_id: None,
                created_at,
                updated_at: deleted_at.unwrap_or(created_at),
                deleted_at,
            }
        })
        .collect()
}

/// `item_note` (§5.5): two notes on `htui` `FEAT-1`, ascending.
fn notes() -> Vec<Note> {
    let bodies: [(NoteId, &str, i64); 2] = [
        (
            ids::NOTE_1,
            "Skeleton only — filters, actions and editing are MOD-13.",
            9,
        ),
        (ids::NOTE_2, "Snapshot sizes fixed at 100x30.", 14),
    ];
    bodies
        .into_iter()
        .map(|(id, body, hour)| Note {
            id,
            item_id: ids::HTUI_FEAT_1,
            body: body.to_owned(),
            created_by: ids::USER,
            box_id: Some(ids::BOX),
            via_step_id: None,
            created_at: demo_at(1, hour),
        })
        .collect()
}

/// `document` (§5.5): three hand-written documents on `ANA-1` plus the two `research` versions its
/// fan-out produced, and a hand-written `prd` plus two step-produced `plan` versions on `FEAT-1`,
/// so the Documents sub-tab can show both origins.
///
/// `ANA-1`'s `research` line is what ANA-2 §4.2's resolver is asserted against: v1 hand-written,
/// v2 by the fan-out winner, v3 by the loser (blueprint F-P).
fn documents() -> Vec<Document> {
    vec![
        document(
            ids::DOC_ANA_1_RESEARCH,
            ids::HTUI_ANA_1,
            "research",
            1,
            "Research: store topology",
            None,
            12,
        ),
        document(
            ids::DOC_ANA_1_RESEARCH_V2,
            ids::HTUI_ANA_1,
            "research",
            2,
            "Research: store topology (claude)",
            Some(ids::STEP_R3_RESEARCH_A),
            15,
        ),
        document(
            ids::DOC_ANA_1_RESEARCH_V3,
            ids::HTUI_ANA_1,
            "research",
            3,
            "Research: store topology (agy)",
            Some(ids::STEP_R3_RESEARCH_B),
            16,
        ),
        document(
            ids::DOC_ANA_1_VERDICT,
            ids::HTUI_ANA_1,
            "verdict",
            1,
            "Verdict: Postgres with a per-box cache",
            None,
            13,
        ),
        document(
            ids::DOC_ANA_1_SUMMARY,
            ids::HTUI_ANA_1,
            "summary",
            1,
            "Summary: ANA-1",
            None,
            14,
        ),
        document(
            ids::DOC_FEAT_1_PRD,
            ids::HTUI_FEAT_1,
            "prd",
            1,
            "PRD: TUI scaffold",
            None,
            15,
        ),
        document(
            ids::DOC_FEAT_1_PLAN_V1,
            ids::HTUI_FEAT_1,
            "plan",
            1,
            "Plan: TUI scaffold",
            Some(ids::STEP_PLAN),
            16,
        ),
        document(
            ids::DOC_FEAT_1_PLAN_V2,
            ids::HTUI_FEAT_1,
            "plan",
            2,
            "Plan: TUI scaffold (revised)",
            Some(ids::STEP_PLAN),
            17,
        ),
    ]
}

/// One `document` row; the body is a one-line stand-in, MOD-1 never renders it.
fn document(
    id: crate::model::DocumentId,
    item_id: crate::model::ItemId,
    kind: &str,
    version: i32,
    title: &str,
    produced_by_step_id: Option<StepId>,
    hour: i64,
) -> Document {
    Document {
        id,
        item_id,
        kind: kind.to_owned(),
        version,
        title: title.to_owned(),
        body: format!("# {title}\n\nDemo body for the {kind} document, version {version}.\n"),
        produced_by_step_id,
        created_by: ids::USER,
        created_at: demo_at(1, hour),
    }
}

/// The §5.1 snapshot every fixture `graph` run carries: the `htui` `feature` graph's phases as
/// [`catalogue`] seeds them, one candidate per phase (the agent that phase's [`ids::RUN_1`] step
/// ran on), no judge, and the default project settings.
///
/// `topology` is a fixed literal rather than a digest of the phases because MOD-4 milestone 1 has
/// no builder to compute one; milestone 2's builder replaces the literal, not the shape. Built
/// from the **typed** [`GraphSnapshot`] and serialised here, which is what keeps the fixture and
/// `NewRun::graph_snapshot` from drifting apart (plan D13).
///
/// # Panics
///
/// Never for the fixture: the assertions name rows [`catalogue`] and [`steps`] always seed.
fn demo_graph_snapshot() -> Value {
    let (_, graphs, phases, _, _) = catalogue();
    let graph = graphs
        .into_iter()
        .find(|row| row.id == ids::GRAPH_HTUI_FEAT)
        .expect("the catalogue seeds `htui`'s default FEAT graph");
    let registry = agents();
    let run_1 = steps();

    let phases = phases
        .into_iter()
        .filter(|phase| phase.graph_id == graph.id)
        .map(|phase| {
            let step = run_1
                .iter()
                .find(|step| step.run_id == ids::RUN_1 && step.phase_name == phase.name)
                .expect("every phase of the FEAT graph has a `RUN_1` step");
            let agent_id = step.agent_id.expect("every `RUN_1` step names an agent");
            let agent_name = registry
                .iter()
                .find(|agent| agent.id == agent_id)
                .map(|agent| agent.name.clone())
                .expect("every fixture agent id is in the registry");
            SnapshotPhase {
                position: phase.position,
                name: phase.name.clone(),
                fan_out: phase.fan_out,
                gate: phase.gate,
                // Nothing downgrades a gate in the fixture (`R-ORCH-6`), so the two agree.
                gate_effective: phase.gate,
                gate_hard: phase.gate_hard,
                retry_limit: phase.retry_limit,
                input_kinds: phase.input_kinds.clone(),
                output_kind: phase.output_kind.clone(),
                // Resolved against the project rung, which the seed leaves at `worktree`.
                isolation: phase.isolation.unwrap_or(Isolation::Worktree),
                command_queue: phase.command_queue,
                verify_command: phase.verify_command.clone(),
                deadline_seconds: Some(7200),
                template: SnapshotTemplate {
                    name: phase.template_name.clone(),
                    version: phase.template_version.unwrap_or(1),
                },
                token_budget: phase.token_budget,
                candidates: vec![SnapshotCandidate {
                    agent_id,
                    agent_name,
                    model: step
                        .model
                        .clone()
                        .expect("every `RUN_1` step names a model"),
                }],
                judge: None,
                persona: None,
                role: NodeRole::Step,
                palette: false,
                plan_scope: None,
                divide: None,
                subgraph: None,
                mcp: Vec::new(),
                commands: Vec::new(),
                env: Vec::new(),
            }
        })
        .collect();

    serde_json::to_value(GraphSnapshot {
        // MOD-138 F4: the fixture's runs stand for runs written before MOD-138, so they are v1
        // (`topology` is no digest at all, and a v2 resume would recompute it and park every
        // one as tampered). Readers get them through `snapshot_of`'s lift.
        v: GraphSnapshot::V1,
        graph: SnapshotGraph {
            id: graph.id,
            name: graph.name,
            is_override: graph.is_override,
            scope: None,
            revision: None,
        },
        source: None,
        topology: "sha256:demo".to_owned(),
        mode: RunMode::Manual,
        phases,
        edges: Vec::new(),
        settings: SnapshotSettings {
            default_isolation: Isolation::Worktree,
            per_token_cap_run: None,
            per_token_cap_batch: None,
            max_fan_out: 4,
            max_agents_per_run: 8,
            max_parallel_sessions: SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS,
            max_plan_revisions: SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS,
            max_child_runs: SnapshotSettings::DEFAULT_MAX_CHILD_RUNS,
            runtime_changes: RuntimeChanges::Ask,
        },
        scope: None,
        personas: Vec::new(),
        memory: None,
        capture: None,
        integrate: std::collections::BTreeMap::new(),
        toolbox: None,
    })
    .expect("a literal this module owns serialises")
}

/// `run` (§5.8): one finished graph run on `FEAT-1`, one still-queued run on `FEAT-3` and one
/// finished fan-out run on `ANA-1` (blueprint F-P); MOD-144 adds the runs every progress state of
/// [`ItemState`](crate::model::ItemState) reads from: a `running` rework run on `FEAT-1`, an
/// `awaiting_approval` run with no step on `TOOL-1`, a `failed` run on `CLEAN-1`, a `done` run on
/// `agy` `ANA-1` and a `stopped` run on `vulkan-tutorials` `FEAT-1`. Every new live run executes
/// nowhere and holds no lease, so no box's slot or overlap set and no startup sweep sees it (PD11).
/// Every one carries the `R-ORCH-11` snapshot [`demo_graph_snapshot`] builds.
fn runs() -> Vec<Run> {
    let graph_run = |id, workspace, project, item, status, queued: (i64, i64)| Run {
        workspace_id: Some(workspace),
        id,
        project_id: project,
        item_id: Some(item),
        kind: RunKind::Graph,
        mode: RunMode::Manual,
        status,
        target_box_id: ids::BOX,
        executing_box_id: None,
        graph_snapshot: Some(demo_graph_snapshot()),
        started_by: ids::USER,
        queued_at: demo_at(queued.0, queued.1),
        started_at: (status != RunStatus::Queued).then(|| demo_at(queued.0, queued.1)),
        finished_at: status
            .is_terminal()
            .then(|| demo_at(queued.0, queued.1 + 1)),
        failure: (status == RunStatus::Failed).then(|| "verify failed".to_owned()),
        repo_scope: Vec::new(),
        lease_box_id: None,
        lease_expires_at: None,
        updated_at: demo_at(queued.0, queued.1 + i64::from(status.is_terminal())),
        target_id: None,
        target_source: None,
        parent_run_id: None,
        parent_step_id: None,
    };
    vec![
        Run {
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            id: ids::RUN_1,
            project_id: ids::PROJECT_HTUI,
            item_id: Some(ids::HTUI_FEAT_1),
            kind: RunKind::Graph,
            mode: RunMode::Manual,
            status: RunStatus::Done,
            target_box_id: ids::BOX,
            executing_box_id: Some(ids::BOX),
            graph_snapshot: Some(demo_graph_snapshot()),
            started_by: ids::USER,
            queued_at: demo_at(1, 8),
            started_at: Some(demo_at(1, 8)),
            finished_at: Some(demo_at(1, 12)),
            failure: None,
            repo_scope: Vec::new(),
            lease_box_id: None,
            lease_expires_at: None,
            updated_at: demo_at(1, 12),
            target_id: None,
            target_source: None,
            parent_run_id: None,
            parent_step_id: None,
        },
        Run {
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            id: ids::RUN_2,
            project_id: ids::PROJECT_HTUI,
            item_id: Some(ids::HTUI_FEAT_3),
            kind: RunKind::Graph,
            mode: RunMode::Auto,
            status: RunStatus::Queued,
            target_box_id: ids::BOX,
            executing_box_id: None,
            graph_snapshot: Some(demo_graph_snapshot()),
            started_by: ids::USER,
            queued_at: demo_at(2, 8),
            started_at: None,
            finished_at: None,
            failure: None,
            repo_scope: Vec::new(),
            lease_box_id: None,
            lease_expires_at: None,
            updated_at: demo_at(2, 8),
            target_id: None,
            target_source: None,
            parent_run_id: None,
            parent_step_id: None,
        },
        Run {
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            id: ids::RUN_3,
            project_id: ids::PROJECT_HTUI,
            item_id: Some(ids::HTUI_ANA_1),
            kind: RunKind::Graph,
            mode: RunMode::Manual,
            status: RunStatus::Done,
            target_box_id: ids::BOX,
            executing_box_id: Some(ids::BOX),
            graph_snapshot: Some(demo_graph_snapshot()),
            started_by: ids::USER,
            queued_at: demo_at(1, 14),
            started_at: Some(demo_at(1, 14)),
            finished_at: Some(demo_at(1, 17)),
            failure: None,
            repo_scope: Vec::new(),
            lease_box_id: None,
            lease_expires_at: None,
            updated_at: demo_at(1, 17),
            target_id: None,
            target_source: None,
            parent_run_id: None,
            parent_step_id: None,
        },
        graph_run(
            ids::RUN_4,
            ids::WORKSPACE_PLATFORM,
            ids::PROJECT_HTUI,
            ids::HTUI_FEAT_1,
            RunStatus::Running,
            (2, 9),
        ),
        graph_run(
            ids::RUN_5,
            ids::WORKSPACE_PLATFORM,
            ids::PROJECT_HTUI,
            ids::HTUI_TOOL_1,
            RunStatus::AwaitingApproval,
            (2, 10),
        ),
        graph_run(
            ids::RUN_6,
            ids::WORKSPACE_PLATFORM,
            ids::PROJECT_HTUI,
            ids::HTUI_CLEAN_1,
            RunStatus::Failed,
            (1, 18),
        ),
        graph_run(
            ids::RUN_7,
            ids::WORKSPACE_PLATFORM,
            ids::PROJECT_AGY,
            ids::AGY_ANA_1,
            RunStatus::Done,
            (1, 20),
        ),
        graph_run(
            ids::RUN_8,
            ids::WORKSPACE_GRAPHICS,
            ids::PROJECT_VULKAN,
            ids::VULKAN_FEAT_1,
            RunStatus::Stopped,
            (2, 11),
        ),
    ]
}

/// `run_step` (§5.8): the four approved steps of `RUN_1`, the pending step of `RUN_2` and the two
/// `research` candidates of `RUN_3`. Every `attempt` is `1`: ANA-2 §4.4 counts retries from one,
/// so a first attempt is `1` and never `0` (plan D13).
fn steps() -> Vec<RunStep> {
    let mut steps = vec![
        done_step(ids::STEP_PRD, 0, "prd", ids::AGENT_CLAUDE, "sonnet", 8),
        done_step(ids::STEP_PLAN, 1, "plan", ids::AGENT_CLAUDE, "sonnet", 9),
        done_step(
            ids::STEP_IMPL,
            2,
            "implement",
            ids::AGENT_CLAUDE,
            "opus",
            10,
        ),
        done_step(ids::STEP_REVIEW, 3, "review", ids::AGENT_AGY, "default", 11),
    ];
    if let Some(plan) = steps.get_mut(1) {
        plan.prompt_digest = Some(PROMPT_DIGEST.to_owned());
        plan.usage = Some(json!({
            "input_tokens": 12_000,
            "output_tokens": 2_400,
            "cache_read_tokens": 0,
            "cache_write_tokens": 0,
        }));
    }
    if let Some(implement) = steps.get_mut(2) {
        implement.trim_record = Some(
            serde_json::from_str(IMPL_TRIM_RECORD)
                .expect("`IMPL_TRIM_RECORD` is a literal this module owns"),
        );
    }
    steps.push(RunStep {
        id: ids::STEP_R2_PRD,
        run_id: ids::RUN_2,
        position: 0,
        attempt: 1,
        fanout_index: 0,
        phase_name: "prd".to_owned(),
        agent_id: Some(ids::AGENT_CLAUDE),
        model: Some("sonnet".to_owned()),
        status: StepStatus::Pending,
        gate_outcome: None,
        gate_note: None,
        selected: None,
        exit_code: None,
        prompt_digest: None,
        trim_record: None,
        usage: None,
        isolation_path: None,
        started_at: None,
        finished_at: None,
        verify_outcome: None,
        verify_exit_code: None,
        promoted_at: None,
        branch: None,
        role: StepRole::Step,
        parent_step_id: None,
        node_key: None,
        updated_at: demo_at(2, 8),
    });
    steps.push(fanout_candidate(
        ids::STEP_R3_RESEARCH_A,
        0,
        ids::AGENT_CLAUDE,
        "opus",
        true,
        15,
    ));
    steps.push(fanout_candidate(
        ids::STEP_R3_RESEARCH_B,
        1,
        ids::AGENT_AGY,
        "default",
        false,
        16,
    ));
    steps
}

/// One `research` candidate of `RUN_3`, settled: the winner is `done` and gate-approved, the loser
/// `superseded` with no gate answer of its own (ANA-2 §4.5). Both start at hour 14 and finish at
/// `hour`; the run's own `updated_at` is when the selection landed.
fn fanout_candidate(
    id: StepId,
    fanout_index: i32,
    agent_id: crate::model::AgentId,
    model: &str,
    won: bool,
    hour: i64,
) -> RunStep {
    RunStep {
        id,
        run_id: ids::RUN_3,
        position: 0,
        attempt: 1,
        fanout_index,
        phase_name: "research".to_owned(),
        agent_id: Some(agent_id),
        model: Some(model.to_owned()),
        status: if won {
            StepStatus::Done
        } else {
            StepStatus::Superseded
        },
        gate_outcome: won.then_some(GateOutcome::Approved),
        gate_note: None,
        selected: Some(won),
        exit_code: Some(0),
        prompt_digest: None,
        trim_record: None,
        usage: None,
        isolation_path: None,
        started_at: Some(demo_at(1, 14)),
        finished_at: Some(demo_at(1, hour)),
        verify_outcome: None,
        verify_exit_code: None,
        promoted_at: None,
        branch: None,
        role: StepRole::Step,
        parent_step_id: None,
        node_key: None,
        updated_at: demo_at(1, 17),
    }
}

/// One finished, gate-approved step of `RUN_1`, running for an hour from `hour`.
fn done_step(
    id: StepId,
    position: i32,
    phase_name: &str,
    agent_id: crate::model::AgentId,
    model: &str,
    hour: i64,
) -> RunStep {
    RunStep {
        id,
        run_id: ids::RUN_1,
        position,
        attempt: 1,
        fanout_index: 0,
        phase_name: phase_name.to_owned(),
        agent_id: Some(agent_id),
        model: Some(model.to_owned()),
        status: StepStatus::Done,
        gate_outcome: Some(GateOutcome::Approved),
        gate_note: None,
        selected: None,
        exit_code: None,
        prompt_digest: None,
        trim_record: None,
        usage: None,
        isolation_path: None,
        started_at: Some(demo_at(1, hour)),
        finished_at: Some(demo_at(1, hour + 1)),
        verify_outcome: None,
        verify_exit_code: None,
        promoted_at: None,
        branch: None,
        role: StepRole::Step,
        parent_step_id: None,
        node_key: None,
        updated_at: demo_at(1, hour + 1),
    }
}

/// `run_step.prompt_digest` of [`ids::STEP_PLAN`], also the `digest` key of its `prompt` event: a
/// fixed literal, because a real sha256 of a fixture body would move whenever the body is
/// reworded (§4.3).
const PROMPT_DIGEST: &str = "9f2c1b7e4a08d3556c9e1af0b74d28e63c05a91f7d4b8e2016a3c5d7f908b1e2";

/// `run_step.trim_record` of [`ids::STEP_IMPL`] (`docs/ANA-5.md` §5.1; plan D106, T68).
///
/// Not a plausible-looking literal: this is byte for byte what
/// `prompt::fixtures::demo_trim_record()` produces — `assemble()` run over the oversize `implement`
/// spec — and `tests::step_impl_carries_the_golden_trim_record` fails the moment the two drift.
/// It is spelled out here because this module is the `demo` feature and `crate::prompt::fixtures`
/// is `test-support`: the `htui` binary builds the first without the second, and the Runs pane's
/// `~36k !` has to render in the binary rather than only under a test profile.
///
/// The `implement` step rather than `plan` because a record with nothing trimmed would exercise
/// half of what the pane renders: this one drops four sections and head-tails a fifth, so both
/// indicators have something to say.
const IMPL_TRIM_RECORD: &str = r#"{
  "v": 2,
  "template": { "name": "implement", "version": 3, "role": "phase" },
  "budget": 40000,
  "budget_source": "project",
  "reserve": 0.1,
  "target": 36000,
  "estimator": "chars-v2",
  "estimated_before": 60404,
  "estimated_after": 35988,
  "sections": [
    { "name": "template",         "tokens_before": 156,   "tokens_after": 156,   "strategy": "none",      "trimmed": false },
    { "name": "item",             "tokens_before": 3508,  "tokens_after": 3508,  "strategy": "none",      "trimmed": false },
    { "name": "documents:plan",   "tokens_before": 30383, "tokens_after": 29696, "strategy": "head_tail", "trimmed": true,
      "elided_lines": 22, "elided_bytes": 1760 },
    { "name": "documents:review", "tokens_before": 2357,  "tokens_after": 2357,  "strategy": "none",      "trimmed": false },
    { "name": "verify_failure",   "tokens_before": 428,   "tokens_after": 0,     "strategy": "dropped",   "trimmed": true },
    { "name": "previous_diff",    "tokens_before": 6425,  "tokens_after": 0,     "strategy": "dropped",   "trimmed": true },
    { "name": "upstream",         "tokens_before": 5021,  "tokens_after": 0,     "strategy": "dropped",   "trimmed": true,
      "stubbed": 3, "dropped": 2 },
    { "name": "box",              "tokens_before": 116,   "tokens_after": 116,   "strategy": "none",      "trimmed": false },
    { "name": "skills",           "tokens_before": 56,    "tokens_after": 56,    "strategy": "none",      "trimmed": false },
    { "name": "excerpts",         "tokens_before": 11855, "tokens_after": 0,     "strategy": "dropped",   "trimmed": true,
      "dropped": 2 },
    { "name": "command_queue",    "tokens_before": 99,    "tokens_after": 99,    "strategy": "none",      "trimmed": false }
  ],
  "skill_choices": [
    { "skill": "00000000-0000-0000-0000-000000005111", "name": "rust-style", "version": 2,
      "level": "project", "activation": "always", "active": true, "reason": "always" }
  ],
  "excerpts": {
    "provider_set": ["builtin@1"],
    "roots": [{ "repo": "htui", "source": "run_step_tree", "scan_truncated": false }],
    "considered": 143,
    "selected": 2,
    "caps": { "max_files": 12, "file_line_cap": 400, "head_lines": 200, "max_file_bytes": 524288 },
    "files": []
  },
  "notes": []
}"#;

/// The `tool_call_id` pairing seq 3 with seq 4 (§4.3).
const TOOL_CALL_ID: &str = "call_1";

/// `session_event` (§4.3): the replay log of the `plan` step, `turn = 0` throughout.
///
/// MOD-1 renders none of this; it exists so `step_events` has real data and so MOD-2 has a stream
/// to replay. No `raw` payloads: `keep_raw_events` is off for the demo projects.
fn events() -> Vec<SessionEvent> {
    let rows: [(EventKind, EventRole, Option<&str>, Value); 8] = [
        (
            EventKind::Prompt,
            EventRole::Htui,
            None,
            json!({
                "text": "Plan the TUI scaffold against the store seam.",
                "digest": PROMPT_DIGEST,
                "sections": [
                    { "name": "documents:prd", "tokens": 800, "trimmed": false },
                    { "name": "skills", "tokens": 300, "trimmed": false },
                ],
            }),
        ),
        (
            EventKind::AssistantText,
            EventRole::Agent,
            None,
            json!({ "text": "Reading the PRD and the ANA-9 seam." }),
        ),
        (
            EventKind::Thought,
            EventRole::Agent,
            None,
            json!({ "text": "The store trait is the only seam that matters here." }),
        ),
        (
            EventKind::ToolCall,
            EventRole::Agent,
            Some(TOOL_CALL_ID),
            json!({
                "title": "Read docs/ANA-9.md",
                "tool_kind": "read",
                "input": { "path": "docs/ANA-9.md", "offset": 824, "limit": 24 },
                "locations": [{ "path": "docs/ANA-9.md", "line": 824 }],
            }),
        ),
        (
            EventKind::ToolResult,
            EventRole::Agent,
            Some(TOOL_CALL_ID),
            json!({
                "status": "completed",
                "output": "pub trait ReadStore: Send + Sync { ... }",
                "locations": [{ "path": "docs/ANA-9.md", "line": 824 }],
            }),
        ),
        (
            EventKind::Plan,
            EventRole::Agent,
            None,
            json!({
                "entries": [
                    { "content": "Split the crates", "status": "completed", "priority": "high" },
                    { "content": "Fix the store seam", "status": "in_progress", "priority": "high" },
                    { "content": "Snapshot the shell", "status": "pending", "priority": "medium" },
                ],
            }),
        ),
        (
            EventKind::Usage,
            EventRole::Agent,
            None,
            json!({
                "input_tokens": 12_000,
                "output_tokens": 2_400,
                "cache_read_tokens": 0,
                "cache_write_tokens": 0,
                "cost_micros": null,
            }),
        ),
        (
            EventKind::Done,
            EventRole::Agent,
            None,
            json!({ "stop_reason": "end_turn" }),
        ),
    ];

    rows.into_iter()
        .enumerate()
        .map(|(seq, (kind, role, tool_call_id, payload))| SessionEvent {
            run_step_id: ids::STEP_PLAN,
            seq: seq as i32,
            turn: 0,
            kind,
            role,
            tool_call_id: tool_call_id.map(ToOwned::to_owned),
            payload,
            raw: None,
            at: demo_at(1, 9) + chrono::TimeDelta::minutes(seq as i64),
        })
        .collect()
}

/// `&[&str]` to `Vec<String>`, for the array columns of §5.
fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

// ---- MOD-38: the requirement set (blueprint §8) ---------------------------------------------
//
// `htui` holds a spec header, two areas and three requirements. `R-ENT-1` was amended once, by
// `ANA-2`, so `ANA-1`'s citation stamped at v1 is the demo's one suspect citation (plan D11).

/// `requirement_spec` (ANA-11 §4.4): `htui` only, so a project without a header is exercised too.
fn requirement_specs() -> Vec<RequirementSpec> {
    vec![RequirementSpec {
        project_id: ids::PROJECT_HTUI,
        owner_id: ids::USER,
        preamble: "Requirements of the htui demo project.".to_owned(),
        version: 1,
        updated_at: demo_at(2, 9),
    }]
}

/// `requirement_area`: `htui`'s `ENT` then `STO`, positions 0 and 1; MOD-149 L8's `PLT` of the
/// Platform scope row and `DRV` of `agy`, each its project's first.
fn requirement_areas() -> Vec<RequirementArea> {
    [
        (ids::AREA_ENT, ids::PROJECT_HTUI, "ENT", "Entity model", 0),
        (ids::AREA_STO, ids::PROJECT_HTUI, "STO", "Storage", 1),
        (
            ids::AREA_PLT,
            ids::PROJECT_SCOPE_PLATFORM,
            "PLT",
            "Platform",
            0,
        ),
        (ids::AREA_DRV, ids::PROJECT_AGY, "DRV", "Driver", 0),
    ]
    .into_iter()
    .map(|(id, project_id, code, title, position)| RequirementArea {
        id,
        project_id,
        code: code.to_owned(),
        title: title.to_owned(),
        description: String::new(),
        position,
        updated_at: demo_at(2, 9),
    })
    .collect()
}

/// `requirement_key_counter`: the highest number minted per area, so the next mint continues.
fn requirement_counters() -> HashMap<RequirementAreaId, i32> {
    HashMap::from([
        (ids::AREA_ENT, 2),
        (ids::AREA_STO, 1),
        (ids::AREA_PLT, 1),
        (ids::AREA_DRV, 1),
    ])
}

/// `requirement_child_counter` (MOD-149 D5): the highest `child_number` minted per parent.
fn requirement_child_counters() -> HashMap<RequirementId, i32> {
    HashMap::from([(ids::REQ_PLT_1, 1), (ids::REQ_DRV_1, 2)])
}

/// `R-ENT-1`'s body before `ANA-2` amended it: revision 1's text.
const ENT_1_V1_BODY: &str = "Every item has a key.";

/// `requirement`: `(id, area, code, number, body, rationale, priority, version, created, updated)`
/// for `htui`'s rows, then MOD-149 L8's nested set ([`nested_requirements`]).
fn requirements() -> Vec<Requirement> {
    type Spec = (
        RequirementId,
        RequirementAreaId,
        &'static str,
        i32,
        &'static str,
        &'static str,
        Priority,
        i32,
        DateTime<Utc>,
        DateTime<Utc>,
    );
    let specs: [Spec; 3] = [
        (
            ids::REQ_ENT_1,
            ids::AREA_ENT,
            "ENT",
            1,
            "Every item has a stable key of the form PREFIX-N.",
            "Keys are what people type.",
            Priority::Must,
            2,
            demo_at(2, 10),
            demo_at(4, 10),
        ),
        (
            ids::REQ_ENT_2,
            ids::AREA_ENT,
            "ENT",
            2,
            "An item may carry a free-form priority.",
            "",
            Priority::Later,
            1,
            demo_at(2, 11),
            demo_at(2, 11),
        ),
        (
            ids::REQ_STO_1,
            ids::AREA_STO,
            "STO",
            1,
            "Postgres is the source of truth; the cache is a read-only mirror.",
            "",
            Priority::Must,
            1,
            demo_at(2, 12),
            demo_at(2, 12),
        ),
    ];
    specs
        .into_iter()
        .map(
            |(id, area_id, code, number, body, rationale, priority, version, created, updated)| {
                Requirement {
                    id,
                    project_id: ids::PROJECT_HTUI,
                    area_id,
                    area_code: code.to_owned(),
                    number: Some(number),
                    key: Requirement::top_level_key(false, code, number),
                    refines_id: None,
                    child_number: None,
                    body: body.to_owned(),
                    rationale: rationale.to_owned(),
                    priority,
                    state: RequirementState::Active,
                    version,
                    created_by: ids::USER,
                    created_at: created,
                    updated_at: updated,
                }
            },
        )
        .chain(nested_requirements())
        .collect()
}

/// MOD-149 L8: `W-PLT-1` in the Platform scope row with its nested `W-PLT-1.1`, and `agy`'s
/// `R-DRV-1` refining it across owners (the split), with nested `R-DRV-1.1` and `R-DRV-1.2`.
/// Each a parent before its children, all at v1.
fn nested_requirements() -> Vec<Requirement> {
    /// Where a row sits: top-level with its number and the requirement it refines across
    /// owners, or nested under a parent `(id, key)` with its child number.
    enum Place {
        Top(i32, Option<RequirementId>),
        Child(RequirementId, &'static str, i32),
    }
    /// `(id, project, area, code, place, body, created)`.
    type Spec = (
        RequirementId,
        ProjectId,
        RequirementAreaId,
        &'static str,
        Place,
        &'static str,
        DateTime<Utc>,
    );
    let specs: [Spec; 5] = [
        (
            ids::REQ_PLT_1,
            ids::PROJECT_SCOPE_PLATFORM,
            ids::AREA_PLT,
            "PLT",
            Place::Top(1, None),
            "A run can be stopped and resumed from any screen.",
            demo_at(2, 13),
        ),
        (
            ids::REQ_PLT_1_1,
            ids::PROJECT_SCOPE_PLATFORM,
            ids::AREA_PLT,
            "PLT",
            Place::Child(ids::REQ_PLT_1, "W-PLT-1", 1),
            "A stopped run says where it stopped.",
            demo_at(2, 14),
        ),
        (
            ids::REQ_DRV_1,
            ids::PROJECT_AGY,
            ids::AREA_DRV,
            "DRV",
            Place::Top(1, Some(ids::REQ_PLT_1)),
            "The driver stops and resumes an agent session on request.",
            demo_at(2, 15),
        ),
        (
            ids::REQ_DRV_1_1,
            ids::PROJECT_AGY,
            ids::AREA_DRV,
            "DRV",
            Place::Child(ids::REQ_DRV_1, "R-DRV-1", 1),
            "A stop request ends the session within five seconds.",
            demo_at(2, 16),
        ),
        (
            ids::REQ_DRV_1_2,
            ids::PROJECT_AGY,
            ids::AREA_DRV,
            "DRV",
            Place::Child(ids::REQ_DRV_1, "R-DRV-1", 2),
            "A resumed session continues from its last saved turn.",
            demo_at(2, 17),
        ),
    ];
    specs
        .into_iter()
        .map(|(id, project_id, area_id, code, place, body, created)| {
            let (number, key, refines_id, child_number) = match place {
                Place::Top(number, across) => (
                    Some(number),
                    Requirement::top_level_key(
                        project_id == ids::PROJECT_SCOPE_PLATFORM,
                        code,
                        number,
                    ),
                    across,
                    None,
                ),
                Place::Child(parent, parent_key, n) => (
                    None,
                    Requirement::child_key(parent_key, n),
                    Some(parent),
                    Some(n),
                ),
            };
            Requirement {
                id,
                project_id,
                area_id,
                area_code: code.to_owned(),
                number,
                key,
                refines_id,
                child_number,
                body: body.to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                state: RequirementState::Active,
                version: 1,
                created_by: ids::USER,
                created_at: created,
                updated_at: created,
            }
        })
        .collect()
}

/// `requirement_revision`: v1 of every requirement, plus `R-ENT-1`'s v2 by `ANA-2`.
fn requirement_revisions() -> Vec<RequirementRevision> {
    let heads = requirements();
    let head = |id: RequirementId| {
        heads
            .iter()
            .find(|row| row.id == id)
            .expect("every revised requirement is a fixture row")
    };
    /// `(requirement, version, body if not the head's, reason, amended_by, created_at)`.
    type Spec = (
        RequirementId,
        i32,
        Option<&'static str>,
        &'static str,
        Option<crate::model::ItemId>,
        DateTime<Utc>,
    );
    let specs: [Spec; 9] = [
        (
            ids::REQ_ENT_1,
            1,
            Some(ENT_1_V1_BODY),
            "created",
            None,
            demo_at(2, 10),
        ),
        (
            ids::REQ_ENT_1,
            2,
            None,
            "amended",
            Some(ids::HTUI_ANA_2),
            demo_at(4, 10),
        ),
        (ids::REQ_ENT_2, 1, None, "created", None, demo_at(2, 11)),
        (ids::REQ_STO_1, 1, None, "created", None, demo_at(2, 12)),
        (ids::REQ_PLT_1, 1, None, "created", None, demo_at(2, 13)),
        (ids::REQ_PLT_1_1, 1, None, "created", None, demo_at(2, 14)),
        (ids::REQ_DRV_1, 1, None, "created", None, demo_at(2, 15)),
        (ids::REQ_DRV_1_1, 1, None, "created", None, demo_at(2, 16)),
        (ids::REQ_DRV_1_2, 1, None, "created", None, demo_at(2, 17)),
    ];
    specs
        .into_iter()
        .map(|(id, version, body, reason, amended_by, created_at)| {
            let row = head(id);
            RequirementRevision {
                requirement_id: id,
                version,
                body: body.map_or_else(|| row.body.clone(), str::to_owned),
                rationale: row.rationale.clone(),
                priority: row.priority,
                state: row.state,
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: reason.to_owned(),
                amended_by_item_id: amended_by,
                created_at,
            }
        })
        .collect()
}

/// `item_requirement`, tombstone included. `created_at` is `demo_at(3, n)` in list order; the
/// `amends` row was re-stamped by the amend and the tombstone's `updated_at` is its `deleted_at`,
/// as a store's own write leaves them.
fn item_requirements() -> Vec<ItemRequirement> {
    let specs: [(crate::model::ItemId, RequirementId, CitationKind, i32); 6] = [
        (ids::HTUI_ANA_1, ids::REQ_ENT_1, CitationKind::Addresses, 1),
        (ids::HTUI_ANA_2, ids::REQ_ENT_1, CitationKind::Amends, 2),
        (ids::HTUI_FEAT_1, ids::REQ_STO_1, CitationKind::Addresses, 1),
        (ids::HTUI_FIX_1, ids::REQ_STO_1, CitationKind::Addresses, 1),
        (ids::HTUI_FEAT_2, ids::REQ_ENT_2, CitationKind::Reserves, 1),
        (ids::AGY_FIX_1, ids::REQ_DRV_1_1, CitationKind::Addresses, 1),
    ];
    specs
        .into_iter()
        .enumerate()
        .map(|(index, (item_id, requirement_id, kind, stamp))| {
            let created_at = demo_at(3, index as i64);
            let deleted_at = (item_id == ids::HTUI_FEAT_2).then(|| demo_at(5, 9));
            let updated_at = if kind == CitationKind::Amends {
                demo_at(4, 10)
            } else {
                deleted_at.unwrap_or(created_at)
            };
            ItemRequirement {
                item_id,
                requirement_id,
                kind,
                requirement_version: stamp,
                proposed_by_step_id: None,
                created_at,
                updated_at,
                deleted_at,
            }
        })
        .collect()
}

/// Writes `edited` over the stored `agent` row it was read from, passing the `updated_at` it was
/// read with as the compare-and-set token (MOD-40 plan D5, blueprint B13), and answers the row
/// as stored.
///
/// For tests that read a registry row (`agents()`), change some columns and write it back — the
/// "disable every fixture agent" and "make every row unresolvable" set-ups. The token is the one
/// the row carries, so `edited` must come from a store read, not be built by hand.
///
/// # Errors
///
/// Whatever [`WriteStore::upsert_agent`] refuses with: `NotFound` for an id with no row,
/// `Constraint` for a name another id holds.
///
/// # Panics
///
/// When the token is spent (`Stale`): something wrote the row between the test's read and this
/// write, which in a test is a bug in the test. The message names the row and what is stored.
pub async fn edit_agent<S: WriteStore + ?Sized>(store: &S, edited: &Agent) -> StoreResult<Agent> {
    match store.upsert_agent(edited, Some(edited.updated_at)).await? {
        CasOutcome::Applied(row) => Ok(row),
        CasOutcome::Stale(stored) => panic!(
            "agent `{}` ({}) changed since it was read; stored now: {stored:?}",
            edited.name, edited.id
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{DemoData, demo_at, demo_data, demo_uuid, ids};
    use crate::model::{
        Project, ProjectId, Requirement, RequirementId, Resolution, Status, StepGraphId,
    };
    use serde_json::json;
    use std::collections::{HashMap, HashSet};

    /// MOD-26 D7 (B-3): the demo registry's personas are the two seed files, re-stamped with the
    /// fixture's ids and epoch, the way `agents()` re-stamps the agent seeds.
    #[test]
    fn the_fixture_personas_are_the_seeds_re_stamped() {
        let personas = demo_data().personas;
        let names: Vec<&str> = personas.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["reviewer", "architect"]);
        let fixture_ids: Vec<_> = personas.iter().map(|row| row.id).collect();
        assert_eq!(fixture_ids, [ids::PERSONA_REVIEWER, ids::PERSONA_ARCHITECT]);
        for (row, seed) in personas
            .iter()
            .zip(crate::model::persona::seed_rows(super::epoch()))
        {
            assert_eq!(
                (row.created_at, row.updated_at),
                (super::epoch(), super::epoch()),
                "{}",
                row.name
            );
            assert_eq!(
                (&row.name, &row.description, &row.body),
                (&seed.name, &seed.description, &seed.body)
            );
            assert_eq!(
                (&row.tools, &row.permission),
                (&seed.tools, &seed.permission)
            );
        }
    }

    #[test]
    fn demo_uuid_matches_the_blueprint() {
        assert_eq!(
            demo_uuid(1, 0).hyphenated().to_string(),
            "01a06490-b7e8-7000-8000-000000000100"
        );
        assert_eq!(
            demo_uuid(8, 3).hyphenated().to_string(),
            "01a06490-d343-7000-8000-000000000803"
        );
        assert_eq!(demo_uuid(4, 2).get_version_num(), 7, "v7 shaped");
    }

    /// MOD-9 D59 (plan R-23): the demo loader (`htui-store`'s `pg/demo.rs`) writes none of the
    /// four `0007_skill_attachments.sql` columns, so Postgres reads their defaults. A fixture row
    /// that differed would make `inherent_prompt_reads_answer_the_fixture` compare two different
    /// stores.
    #[test]
    fn demo_skill_rows_use_the_column_defaults() {
        let data = demo_data();
        for binding in &data.skill_bindings {
            assert_eq!(
                (
                    binding.activation,
                    binding.globs.is_empty(),
                    binding.languages.is_empty()
                ),
                (crate::model::Activation::Always, true, true),
                "the demo loader writes no activation, globs or languages: {binding:?}"
            );
        }
        for version in &data.skill_versions {
            assert_eq!(
                version.source,
                serde_json::json!({}),
                "the demo loader writes no source: {version:?}"
            );
        }
    }

    #[test]
    fn demo_at_is_anchored_at_the_first_of_september() {
        assert_eq!(demo_at(0, 0).to_rfc3339(), "2026-09-01T00:00:00+00:00");
        assert_eq!(demo_at(1, 9).to_rfc3339(), "2026-09-02T09:00:00+00:00");
    }

    #[test]
    fn every_id_is_distinct() {
        let data = demo_data();
        let mut seen = HashSet::new();
        let mut push = |uuid: uuid::Uuid| assert!(seen.insert(uuid), "duplicate fixture id {uuid}");
        for row in &data.items {
            push(row.id.as_uuid());
        }
        for row in &data.kinds {
            push(row.id.as_uuid());
        }
        for row in &data.graphs {
            push(row.id.as_uuid());
        }
        for row in &data.phases {
            push(row.id.as_uuid());
        }
        for row in &data.templates {
            push(row.id.as_uuid());
        }
        for row in &data.documents {
            push(row.id.as_uuid());
        }
        for row in &data.notes {
            push(row.id.as_uuid());
        }
        for row in &data.runs {
            push(row.id.as_uuid());
        }
        for row in &data.steps {
            push(row.id.as_uuid());
        }
        for row in &data.requirement_areas {
            push(row.id.as_uuid());
        }
        for row in &data.requirements {
            push(row.id.as_uuid());
        }
    }

    /// The demo registry is **every** seed row, one fixture id each.
    ///
    /// [`super::agents`] used to pair the seed rows with a fixed id array by `zip`, which is
    /// silently lossy in whichever direction is shorter: a seed row past the end of the array
    /// vanished, and the demo store would have come up holding a registry smaller than the one a
    /// real box seeds — every fixture-based test then passing over the wrong registry. This is the
    /// guard, and it is why the array and the rows are length-checked before they are paired.
    #[test]
    fn the_demo_registry_carries_one_row_per_seed() {
        let data = demo_data();
        let seeds = crate::model::agent::seed_rows(super::epoch());

        assert_eq!(
            data.agents.len(),
            seeds.len(),
            "the fixture drops no seed row"
        );
        let names: Vec<&str> = data.agents.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["claude", "agy", "claude-cli"]);
        assert_eq!(
            data.agents.iter().map(|row| row.id).collect::<Vec<_>>(),
            [ids::AGENT_CLAUDE, ids::AGENT_AGY, ids::AGENT_CLAUDE_CLI],
            "in seed order, each under its own fixture id"
        );
    }

    #[test]
    fn counters_sit_above_every_minted_number() {
        let data: DemoData = demo_data();
        for item in &data.items {
            let key = (item.project_id, item.key_prefix.clone());
            let last = data.item_key_counter.get(&key).copied().unwrap_or(0);
            assert!(
                last >= item.key_number,
                "counter for {key:?} is {last}, below {}",
                item.key_number
            );
        }
        assert_eq!(
            data.item_key_counter.len(),
            10,
            "one counter row per (project, prefix) in use"
        );
    }

    /// MOD-38 blueprint §8: the requirement mint continues from the fixture's counters, so no
    /// counter sits below a number a fixture requirement already holds. Nested rows carry no
    /// `number`: [`child_counters_sit_at_every_parent_s_highest_child`] covers them.
    #[test]
    fn requirement_counters_sit_above_every_minted_number() {
        let data: DemoData = demo_data();
        for requirement in data.requirements.iter().filter(|row| !row.is_nested()) {
            let last = data
                .requirement_key_counter
                .get(&requirement.area_id)
                .copied()
                .unwrap_or(0);
            let number = requirement
                .number
                .expect("a top-level requirement has a number");
            assert!(
                last >= number,
                "counter for {} is {last}, below {number}",
                requirement.area_code,
            );
        }
        assert_eq!(
            data.requirement_key_counter.len(),
            data.requirement_areas.len(),
            "one counter row per area"
        );
    }

    /// MOD-149 D5 over the fixture (MOD-118 M1 D15): a parent's child counter is its highest
    /// `child_number`, so the next nested mint continues; only parents hold a counter.
    #[test]
    fn child_counters_sit_at_every_parent_s_highest_child() {
        let data: DemoData = demo_data();
        let mut highest: HashMap<RequirementId, i32> = HashMap::new();
        for row in data.requirements.iter().filter(|row| row.is_nested()) {
            let parent = row.refines_id.expect("a nested row names its parent");
            let n = row.child_number.expect("a nested row has a child number");
            let slot = highest.entry(parent).or_insert(0);
            *slot = (*slot).max(n);
        }
        assert_eq!(data.requirement_child_counter, highest);
        assert_eq!(
            data.requirement_child_counter,
            HashMap::from([(ids::REQ_PLT_1, 1), (ids::REQ_DRV_1, 2)])
        );
    }

    /// MOD-149 D4 over the fixture: a child shares its parent's project and area and its key
    /// continues the parent's; `R-DRV-1` is top-level in a member project of the workspace whose
    /// scope row holds `W-PLT-1`, the one cross-owner split; parents come before their children.
    #[test]
    fn the_nested_rows_obey_mint_s_reach_rules() {
        let data: DemoData = demo_data();
        let row = |id: RequirementId| {
            data.requirements
                .iter()
                .find(|row| row.id == id)
                .expect("a fixture requirement")
        };
        for (index, child) in data.requirements.iter().enumerate() {
            let Some(parent_id) = child.refines_id else {
                continue;
            };
            let parent = row(parent_id);
            assert!(
                data.requirements[..index].iter().any(|r| r.id == parent_id),
                "{} follows its parent {}",
                child.key,
                parent.key
            );
            if child.is_nested() {
                assert_eq!(child.project_id, parent.project_id, "{}", child.key);
                assert_eq!(child.area_id, parent.area_id, "{}", child.key);
                assert_eq!(
                    child.key,
                    Requirement::child_key(
                        &parent.key,
                        child.child_number.expect("a child number")
                    )
                );
            }
        }
        let split = row(ids::REQ_DRV_1);
        let target = row(ids::REQ_PLT_1);
        assert!(!split.is_nested(), "R-DRV-1 is top-level");
        assert_eq!(split.key, "R-DRV-1");
        assert_eq!(target.key, "W-PLT-1");
        assert_eq!(row(ids::REQ_PLT_1_1).key, "W-PLT-1.1");
        assert_eq!(row(ids::REQ_DRV_1_1).key, "R-DRV-1.1");
        assert_eq!(row(ids::REQ_DRV_1_2).key, "R-DRV-1.2");
        let workspace = data
            .projects
            .iter()
            .find(|project| project.id == target.project_id)
            .and_then(|project| project.owner_workspace_id)
            .expect("W-PLT-1 sits in a workspace's scope row");
        assert!(
            data.workspace_projects
                .iter()
                .any(|m| m.workspace_id == workspace && m.project_id == split.project_id),
            "R-DRV-1's project is a member of W-PLT-1's workspace"
        );
        let crossing: Vec<&str> = data
            .requirements
            .iter()
            .filter(|row| {
                row.refines_id
                    .is_some_and(|parent| row_project(&data, parent) != row.project_id)
            })
            .map(|row| row.key.as_str())
            .collect();
        assert_eq!(crossing, ["R-DRV-1"], "one cross-owner split");
    }

    fn row_project(data: &DemoData, id: RequirementId) -> ProjectId {
        data.requirements
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.project_id)
            .expect("a fixture requirement")
    }

    /// Plan D11: `R-ENT-1` is at v2 after `ANA-2` amended it, so `ANA-1`'s citation stamped at v1
    /// is the demo's one suspect citation. The tombstoned `FEAT-2` row does not count.
    #[test]
    fn the_fixture_has_one_suspect_citation() {
        let data = demo_data();
        let suspect: Vec<_> = data
            .item_requirements
            .iter()
            .filter(|citation| citation.deleted_at.is_none())
            .filter(|citation| {
                data.requirements
                    .iter()
                    .find(|row| row.id == citation.requirement_id)
                    .expect("every citation names a fixture requirement")
                    .makes_suspect(citation.requirement_version)
            })
            .map(|citation| (citation.item_id, citation.requirement_id))
            .collect();
        assert_eq!(suspect, [(ids::HTUI_ANA_1, ids::REQ_ENT_1)]);
    }

    /// ANA-11 §4.2: the one closed demo item closed through close-out as `done` (MOD-38 T1).
    #[test]
    fn fix_1_is_closed_as_done() {
        let data = demo_data();
        let fix = data
            .items
            .iter()
            .find(|item| item.id == ids::HTUI_FIX_1)
            .expect("FIX-1 is a fixture item");
        assert_eq!(fix.status, Status::Closed);
        assert_eq!(fix.resolution, Some(Resolution::Done));
    }

    /// MOD-144 (PD11): every derived [`ItemState`](crate::model::ItemState) appears somewhere in
    /// the demo, each item's state read from its status and its latest graph run.
    ///
    /// MOD-133 M2 E9: but `landing` and `landing refused`. The demo holds no repo, integration or
    /// `run_step_commit` (plan D110), and both `done` demo items have live `blocked_by`
    /// dependents, so planting a record would move rows the TUI snapshots pin. The conformance
    /// cases and the cache's case cover those two states instead, seeding records through the
    /// store.
    #[test]
    fn every_item_state_appears_in_the_demo() {
        use crate::model::{ItemState, latest_graph_run};
        let data = demo_data();
        let state_of = |item: &crate::model::Item| {
            let runs = data.runs.iter().filter(|run| run.item_id == Some(item.id));
            ItemState::of(item.status, latest_graph_run(runs).map(|run| run.status))
        };
        for state in ItemState::ALL
            .iter()
            .filter(|state| !matches!(state, ItemState::Landing | ItemState::LandRefused))
        {
            assert!(
                data.items.iter().any(|item| state_of(item) == *state),
                "the backlog renders every item state: {state} is missing"
            );
        }
        for status in Status::ALL {
            assert!(
                data.items
                    .iter()
                    .any(|item| item.project_id == ids::PROJECT_HTUI && item.status == *status),
                "the htui project carries every stored status: {status} is missing"
            );
        }
        let expected = [
            (ids::HTUI_ANA_1, ItemState::Done),
            (ids::HTUI_ANA_2, ItemState::Open),
            (ids::HTUI_FEAT_1, ItemState::Running),
            (ids::HTUI_FEAT_2, ItemState::Blocked),
            (ids::HTUI_FEAT_3, ItemState::Queued),
            (ids::HTUI_FIX_1, ItemState::Closed),
            (ids::HTUI_TOOL_1, ItemState::NeedsYou),
            (ids::HTUI_CLEAN_1, ItemState::Failed),
            (ids::AGY_ANA_1, ItemState::Done),
            (ids::AGY_FEAT_1, ItemState::Open),
            (ids::AGY_FIX_1, ItemState::Open),
            (ids::VULKAN_FEAT_1, ItemState::Stopped),
            (ids::VULKAN_TOOL_1, ItemState::Open),
        ];
        let actual: Vec<_> = data
            .items
            .iter()
            .map(|item| (item.id, state_of(item)))
            .collect();
        assert_eq!(actual, expected);
    }

    /// PD11, `uq_run_item_live`: at most one live graph run per item, and every live run the
    /// demo adds for MOD-144 executes nowhere and holds no lease.
    #[test]
    fn the_demo_holds_one_live_graph_run_per_item_at_most() {
        let data = demo_data();
        for item in &data.items {
            let live = data
                .runs
                .iter()
                .filter(|run| run.item_id == Some(item.id) && run.status.is_active())
                .count();
            assert!(live <= 1, "{} has {live} live graph runs", item.key);
        }
        for run in [ids::RUN_4, ids::RUN_5, ids::RUN_8] {
            let row = data
                .runs
                .iter()
                .find(|row| row.id == run)
                .expect("a fixture run");
            assert_eq!(row.executing_box_id, None);
            assert_eq!(row.lease_box_id, None);
            assert_eq!(row.lease_expires_at, None);
        }
    }

    #[test]
    fn each_project_carries_the_five_seeded_kinds() {
        let data = demo_data();
        for (project_id, ..) in super::PROJECT_SPECS {
            let kinds = data
                .kinds
                .iter()
                .filter(|kind| kind.project_id == project_id)
                .count();
            assert_eq!(kinds, 5, "R-ENT-6 seeds five kinds per project");
        }
        // MOD-147 D5: each scope row carries exactly one kind, `WS`.
        for (_, scope_id, ..) in super::SCOPE_SPECS {
            let prefixes: Vec<&str> = data
                .kinds
                .iter()
                .filter(|kind| kind.project_id == scope_id)
                .map(|kind| kind.prefix.as_str())
                .collect();
            assert_eq!(
                prefixes,
                ["WS"],
                "a scope row is seeded with the WS kind only"
            );
        }
        assert_eq!(
            data.graphs.len(),
            17,
            "one default graph per kind: 3 × 5 + 2 scope rows × 1"
        );
        assert_eq!(
            data.phases.len(),
            49,
            "fifteen phases per project, two per scope row"
        );
        assert_eq!(
            data.edges.len(),
            46,
            "fourteen edges per project, two per scope row"
        );
        assert_eq!(
            data.templates.len(),
            50,
            "one template version per default template name per project and scope row"
        );
    }

    /// MOD-147: each demo workspace has one scope row — `@<slug>`, type `workspace`, owned by the
    /// workspace, named after it — and no workspace lists one as a member.
    #[test]
    fn each_workspace_has_one_scope_row_outside_membership() {
        let data = demo_data();
        for workspace in &data.workspaces {
            let rows: Vec<&Project> = data
                .projects
                .iter()
                .filter(|project| project.owner_workspace_id == Some(workspace.id))
                .collect();
            assert_eq!(rows.len(), 1, "`{}` has one scope row", workspace.slug);
            let row = rows[0];
            assert_eq!(row.slug, crate::seed::scope_row_slug(&workspace.slug));
            assert_eq!(row.name, workspace.name);
            assert_eq!(row.project_type, crate::seed::SCOPE_ROW_TYPE);
            assert_eq!(row.settings, json!({}));
            assert_eq!(
                (row.secret_provider.as_deref(), row.secret_scope.as_deref()),
                (None, None)
            );
            assert!(
                data.workspace_projects
                    .iter()
                    .all(|link| link.project_id != row.id),
                "a scope row joins no workspace"
            );
        }
        assert_eq!(
            data.projects
                .iter()
                .filter(|project| project.owner_workspace_id.is_some())
                .map(|project| project.id)
                .collect::<Vec<_>>(),
            [ids::PROJECT_SCOPE_PLATFORM, ids::PROJECT_SCOPE_GRAPHICS]
        );
        for project in &data.projects {
            assert_eq!(
                project.owner_workspace_id.is_some(),
                crate::seed::is_scope_row_slug(&project.slug),
                "`{}`: owner set <=> `@` slug",
                project.slug
            );
        }
    }

    /// The demo corpus is the shipped bodies, not a stand-in: `fixtures.rs` seeds from
    /// [`crate::prompt::DEFAULT_TEMPLATES`] (plan D104).
    ///
    /// Before this, every fixture body was `"You are running the `{name}` phase.\n\n{{item}}\n"` —
    /// one placeholder, so no fixture ever exercised a section and no golden prompt could.
    #[test]
    fn ten_templates_per_project_from_the_default_bodies() {
        let data = demo_data();
        let expected: Vec<&str> = crate::prompt::DEFAULT_TEMPLATES
            .iter()
            .map(|(name, ..)| *name)
            .collect();

        for (project_id, ..) in super::PROJECT_SPECS {
            let names: Vec<&str> = data
                .templates
                .iter()
                .filter(|template| template.project_id == project_id)
                .map(|template| template.name.as_str())
                .collect();
            assert_eq!(names, expected, "ten per project, in order");
        }
        for (_, scope_id, ..) in super::SCOPE_SPECS {
            let names: Vec<&str> = data
                .templates
                .iter()
                .filter(|template| template.project_id == scope_id)
                .map(|template| template.name.as_str())
                .collect();
            assert_eq!(names, expected, "ten per scope row, in order (MOD-147 D5)");
        }

        for template in &data.templates {
            let role = crate::prompt::TemplateRole::of_name(&template.name);
            assert_eq!(
                Some(template.body.as_str()),
                crate::prompt::body_of(&template.name),
                "`{}` is not the shipped body",
                template.name
            );
            crate::prompt::parse(role, &template.body)
                .unwrap_or_else(|error| panic!("`{}` does not parse: {error}", template.name));
            assert_eq!(template.version, 1, "one version each (§5.10)");
        }
    }

    /// The fixture's phases are `seed::KINDS`' rows and not a second table that happens to look
    /// like them (plan D2): same names, same `input_kinds`, same `gate_hard`, graph by graph.
    ///
    /// The named id is pinned alongside because the phase strides are what place it: a stride
    /// edit that shifted [`ids::PHASE_HTUI_IMPLEMENT`] onto `feature`'s `review` would leave
    /// every count right and the `skill_binding` row pointing at the wrong step.
    #[test]
    fn the_fixture_phases_are_the_seed_rows() {
        let data = demo_data();
        for (kind_index, kind) in crate::seed::KINDS.iter().enumerate() {
            let graph_id =
                StepGraphId::from_uuid(demo_uuid(super::class::STEP_GRAPH, kind_index as u8));
            let got: Vec<(&str, Vec<&str>, bool)> = data
                .phases
                .iter()
                .filter(|phase| phase.graph_id == graph_id)
                .map(|phase| {
                    (
                        phase.name.as_str(),
                        phase.input_kinds.iter().map(String::as_str).collect(),
                        phase.gate_hard,
                    )
                })
                .collect();
            let want: Vec<(&str, Vec<&str>, bool)> = kind
                .phases
                .iter()
                .map(|phase| (phase.name, phase.input_kinds.to_vec(), phase.gate_hard))
                .collect();
            assert_eq!(got, want, "`{}`'s graph is the seed's", kind.name);
        }

        let implement = data
            .phases
            .iter()
            .find(|phase| phase.id == ids::PHASE_HTUI_IMPLEMENT)
            .expect("the named fixture phase");
        assert_eq!(implement.name, "implement");
        assert_eq!(
            implement.input_kinds,
            ["plan", "review"],
            "ANA-2 §4.1's amendment, in the fixture the snapshots render"
        );
    }

    /// `demo_uuid` is a pure function of `(class, n)`, so the per-project stride **is** the id
    /// space: a stride below the number of templates per project makes project *i*'s first
    /// template share a primary key with project *i−1*'s last ones, and `load_demo` fails on the
    /// second insert. At eight names the two numbers agreed by accident; at ten they only agree
    /// because the stride is `DEFAULT_TEMPLATES.len()` (blueprint E-5).
    #[test]
    fn template_ids_are_distinct_across_projects() {
        let data = demo_data();
        let ids: HashSet<uuid::Uuid> = data
            .templates
            .iter()
            .map(|template| template.id.as_uuid())
            .collect();
        assert_eq!(
            ids.len(),
            data.templates.len(),
            "three projects and two scope rows × ten templates is fifty distinct \
             `prompt_template` ids"
        );
        assert_eq!(ids.len(), 50);
    }

    /// The `implement` step is the one fixture step with a `run_step.trim_record`, and plan
    /// D106's two projection fields are what the Runs pane renders from it (T68).
    ///
    /// Pinned as a pair rather than as two numbers because the pane renders them as one string:
    /// a record that lost its trimmed sections would still show `~36k` and look right.
    #[test]
    fn step_impl_carries_a_trim_record_the_runs_pane_can_render() {
        let data = demo_data();
        let with_record: Vec<_> = data
            .steps
            .iter()
            .filter(|step| step.trim_record.is_some())
            .map(|step| step.id)
            .collect();
        assert_eq!(
            with_record,
            [ids::STEP_IMPL],
            "exactly one fixture step carries a record, so the Runs snapshot shows the marker \
             on one row and the absence of one on the other three"
        );
        let step = data
            .steps
            .iter()
            .find(|step| step.id == ids::STEP_IMPL)
            .expect("the demo run has an `implement` step");
        assert_eq!(
            crate::model::prompt_summary(step.trim_record.as_ref()),
            (Some(35_988), true),
            "D106's projection of the golden record: `~36k` and the `!`"
        );
    }

    /// Plan D13's two corrections: `run_step.attempt` is 1-based everywhere, and every `graph`
    /// run carries a §5.1 snapshot rather than the `NULL` the pre-`0003` rows had.
    #[test]
    fn every_graph_run_carries_a_snapshot_and_counts_its_attempts_from_one() {
        let data = demo_data();
        let attempts: Vec<i32> = data.steps.iter().map(|step| step.attempt).collect();
        assert!(
            attempts.iter().all(|attempt| *attempt == 1),
            "ANA-2 §4.4 counts attempts from one, got {attempts:?}"
        );
        for run in &data.runs {
            assert_eq!(
                run.kind,
                crate::model::RunKind::Graph,
                "the fixture holds graph runs only"
            );
            let snapshot: crate::model::GraphSnapshot = serde_json::from_value(
                run.graph_snapshot
                    .clone()
                    .unwrap_or_else(|| panic!("run {} carries a snapshot", run.id)),
            )
            .expect("the fixture snapshot decodes as §5.1's type");
            assert_eq!(
                snapshot.v,
                crate::model::GraphSnapshot::V1,
                "run {}: the fixture's runs predate MOD-138 (F4), so their snapshots are v1",
                run.id
            );
            assert_eq!(
                snapshot.phases.len(),
                4,
                "run {}: the `feature` graph's four phases",
                run.id
            );
            assert!(
                snapshot
                    .phases
                    .iter()
                    .all(|phase| phase.candidates.len() == 1),
                "run {}: one candidate per phase",
                run.id
            );
        }
    }

    /// Blueprint F-P: `ANA-1` owns a finished fan-out run, the only fixture rows that carry a
    /// `selected` verdict and the only step-produced documents outside `FEAT-1`.
    #[test]
    fn ana_1_owns_a_finished_fan_out_run_with_a_winner_and_a_loser() {
        let data = demo_data();
        let run = data
            .runs
            .iter()
            .find(|run| run.id == ids::RUN_3)
            .expect("the fixture holds the ANA-1 fan-out run");
        assert_eq!(
            (run.item_id, run.status),
            (Some(ids::HTUI_ANA_1), crate::model::RunStatus::Done),
            "RUN_3 is a finished run of ANA-1"
        );

        let steps: Vec<_> = data
            .steps
            .iter()
            .filter(|step| step.run_id == ids::RUN_3)
            .collect();
        assert_eq!(
            steps
                .iter()
                .map(|step| (step.id, step.fanout_index, step.selected, step.status))
                .collect::<Vec<_>>(),
            vec![
                (
                    ids::STEP_R3_RESEARCH_A,
                    0,
                    Some(true),
                    crate::model::StepStatus::Done
                ),
                (
                    ids::STEP_R3_RESEARCH_B,
                    1,
                    Some(false),
                    crate::model::StepStatus::Superseded
                ),
            ],
            "the winner sorts before the loser and only the winner is `selected`"
        );

        let research: Vec<_> = data
            .documents
            .iter()
            .filter(|row| row.item_id == ids::HTUI_ANA_1 && row.kind == "research")
            .map(|row| (row.id, row.version, row.produced_by_step_id))
            .collect();
        assert_eq!(
            research,
            vec![
                (ids::DOC_ANA_1_RESEARCH, 1, None),
                (ids::DOC_ANA_1_RESEARCH_V2, 2, Some(ids::STEP_R3_RESEARCH_A)),
                (ids::DOC_ANA_1_RESEARCH_V3, 3, Some(ids::STEP_R3_RESEARCH_B)),
            ],
            "hand-written v1, the winner's v2 and the loser's v3: what `resolve_inputs` has to \
             rank and `documents_of_kinds` has to ignore"
        );
    }

    /// The fixture record **is** `prompt::fixtures::demo_trim_record()`, byte for byte but for `v`
    /// and `undigested` (MOD-9 D118: written before `0008`, it stays `v 2`; the assembler writes
    /// `v 5`; `undigested` (v 4) postdates the literal, MOD-33 D270, and v 5's `memory` is absent
    /// from a memory-less record, MOD-163 D17).
    ///
    /// It is spelled out as a literal rather than computed because `crate::fixtures` is the
    /// `demo` feature and `crate::prompt::fixtures` is `test-support`, and the `htui` binary
    /// builds the first without the second (`htui/Cargo.toml`). This test is the seam between
    /// the two: it fails the moment `assemble()`, the oversize spec or the estimator move, which
    /// is the only thing that keeps the demo's `~36k` an assembler output rather than a number
    /// somebody typed.
    #[cfg(feature = "test-support")]
    #[test]
    fn step_impl_carries_the_golden_trim_record() {
        let data = demo_data();
        let step = data
            .steps
            .iter()
            .find(|step| step.id == ids::STEP_IMPL)
            .expect("the demo run has an `implement` step");
        let mut live = crate::prompt::fixtures::demo_trim_record()
            .to_value(&crate::scrub::MinimalScrubber::new([]))
            .expect("the demo record is plain data and carries nothing credential-shaped");
        // MOD-9 D118: the demo's record was written before `0008`, so it stays `v 2` while the
        // assembler writes `v 5`; v 3 only adds reasons and an optional `path` it does not use,
        // v 4 adds `undigested`, stripped below, and v 5's `memory` is absent from a memory-less
        // record (MOD-163 D17). Every other byte is still the assembler's.
        assert_eq!(
            step.trim_record.as_ref().map(|record| &record["v"]),
            Some(&serde_json::json!(2)),
            "MOD-9 D118: the demo record predates 0008 and stays v 2"
        );
        live["v"] = serde_json::json!(2);
        // MOD-33 D270: `undigested` is v 4's; the demo literal predates it.
        live.as_object_mut()
            .expect("a record is an object")
            .remove("undigested");
        assert_eq!(
            step.trim_record.as_ref(),
            Some(&live),
            "the fixture literal and the assembler's own record must not drift"
        );
    }

    /// ANA-5 §5.2's `sections[]` names a section by its vocabulary — `documents:<kind>` for a
    /// document block — not by the bare kind. The demo `prompt` payload is the only place in the
    /// tree that spells one out, and MOD-2's assembler now owns the spelling.
    #[test]
    fn the_demo_prompt_payload_uses_the_section_vocabulary() {
        let data = demo_data();
        let prompt = data
            .events
            .iter()
            .find(|event| event.kind == crate::model::EventKind::Prompt)
            .expect("the fixture replay opens with the prompt");
        let names: Vec<&str> = prompt.payload["sections"]
            .as_array()
            .expect("`sections` is an array")
            .iter()
            .map(|section| section["name"].as_str().expect("a name per section"))
            .collect();
        assert_eq!(names, ["documents:prd", "skills"]);
    }
}
