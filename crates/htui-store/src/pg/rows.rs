//! Row structs for the three Postgres reads that cannot decode straight into a model type
//! (blueprint C.6).
//!
//! Everything else - [`Item`](htui_core::model::Item),
//! [`ItemSummary`](htui_core::model::ItemSummary),
//! [`DocumentHead`](htui_core::model::DocumentHead), [`Note`](htui_core::model::Note),
//! [`SessionEvent`](htui_core::model::SessionEvent),
//! [`ItemRevision`](htui_core::model::ItemRevision),
//! [`ProjectRef`](htui_core::model::ProjectRef), [`BoxInfo`](htui_core::model::BoxInfo) - is
//! produced by `query_as!` with column overrides directly into the model type, which is why this
//! module is this short.
//!
//! The three that remain are the ones whose result shape is not a table row:
//!
//! - [`RunRow`] carries the joined `box.hostname` and leaves `steps` to a second statement, because
//!   [`RunSummary`](htui_core::model::RunSummary) is nested and a run with no steps must still
//!   appear.
//! - [`StepRow`] carries `run_id` so the caller can group the second statement's rows.
//! - [`LinkNodeRow`] carries the recursive CTE's `depth` as the `INTEGER` Postgres produces;
//!   [`LinkNode`](htui_core::model::LinkNode) declares it as a `u8`.
//! - [`UpstreamRow`] does the same for the amended §7.3 walk of `docs/ANA-5.md` §4.3, and joins
//!   `project.slug` into the `qualified_key` the render and the sort both key on.
//! - [`PersonaRow`] keeps `persona`'s two `JSONB` columns wrapped in [`Json`], which `query_as!`
//!   can decode where the model's blob types have no `sqlx::Type` (MOD-26 B-15).
//! - [`MemoryEntryRow`] is `memory_entry` flat (MOD-164 D2): [`MemoryEntry`] nests the run's
//!   provenance, its evidence (`JSONB`, wrapped in [`Json`]), its usage counters and its
//!   freshness (MOD-166 D2).
//!
//! Field order is load-bearing: `query_as!` binds result columns to fields positionally, so the
//! `SELECT` list in `read.rs` is written in the order declared here.

use chrono::{DateTime, Utc};
use htui_core::model::{
    Activation, AgentId, Binding, BindingKey, BindingKind, BindingLevel, BindingRef, BoxId,
    CommandId, EnvPreset, EnvPresetId, EnvValue, GateOutcome, ItemId, ItemKindId, LinkNode,
    McpServer, McpServerId, McpTransport, MemoryBaseline, MemoryEntry, MemoryEntryId,
    MemoryEvidence, MemoryFreshness, MemoryKind, MemoryPin, MemorySource, MemoryState,
    MemorySuspicion, MemoryUsage, ParseEnumError, Persona, PersonaId, PersonaPermission,
    PersonaTools, PhaseId, ProjectId, RepoId, RequirementStamp, RunId, RunKind, RunLanding,
    RunMode, RunProvenance, RunStatus, RunStepSummary, RunSummary, SkillBindingId, SkillId, Status,
    StepId, StepOpening, StepStatus, SuspectReason, TargetId, TargetSource, UpstreamEntry, UserId,
    VerifyOutcome, WorkspaceId,
};
use serde_json::Value;
use sqlx::types::Json;
use uuid::Uuid;

/// One `run` row with the joined `box.hostname`: every [`RunSummary`] field except `steps`.
#[derive(Debug, Clone)]
pub(crate) struct RunRow {
    /// `run.id`.
    pub(crate) id: RunId,
    /// `run.item_id`; `None` for a free-standing chat.
    pub(crate) item_id: Option<ItemId>,
    /// `run.project_id`.
    pub(crate) project_id: ProjectId,
    /// `run.kind`.
    pub(crate) kind: RunKind,
    /// `run.mode`.
    pub(crate) mode: RunMode,
    /// `run.status`.
    pub(crate) status: RunStatus,
    /// `run.target_box_id`.
    pub(crate) target_box_id: BoxId,
    /// `run.target_id`.
    pub(crate) target_id: Option<TargetId>,
    /// `target.name` through the join; `None` with no target.
    pub(crate) target_name: Option<String>,
    /// `run.target_source`.
    pub(crate) target_source: Option<TargetSource>,
    /// `run.executing_box_id`.
    pub(crate) executing_box_id: Option<BoxId>,
    /// `box.hostname` of the executing box, else of the target box; `''` when neither has a row.
    pub(crate) box_hostname: String,
    /// `run.queued_at`.
    pub(crate) queued_at: DateTime<Utc>,
    /// `run.started_at`.
    pub(crate) started_at: Option<DateTime<Utc>>,
    /// `run.finished_at`.
    pub(crate) finished_at: Option<DateTime<Utc>>,
    /// `run.failure`.
    pub(crate) failure: Option<String>,
    /// `run.parent_run_id` (MOD-143 S4).
    pub(crate) parent_run_id: Option<RunId>,
    /// `run.parent_step_id` (MOD-143 S4).
    pub(crate) parent_step_id: Option<StepId>,
}

impl RunRow {
    /// This run with its steps attached, in the order the second statement returned them.
    pub(crate) fn into_summary(self, steps: Vec<RunStepSummary>) -> RunSummary {
        RunSummary {
            id: self.id,
            item_id: self.item_id,
            project_id: self.project_id,
            kind: self.kind,
            mode: self.mode,
            status: self.status,
            target_box_id: self.target_box_id,
            target_id: self.target_id,
            target_name: self.target_name,
            target_source: self.target_source,
            executing_box_id: self.executing_box_id,
            box_hostname: self.box_hostname,
            queued_at: self.queued_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            failure: self.failure,
            parent_run_id: self.parent_run_id,
            parent_step_id: self.parent_step_id,
            steps,
        }
    }
}

/// One `run_step` projected for [`RunSummary::steps`], plus the `run_id` it is grouped by.
#[derive(Debug, Clone)]
pub(crate) struct StepRow {
    /// `run_step.run_id`: the grouping key, not a [`RunStepSummary`] field.
    pub(crate) run_id: RunId,
    /// `run_step.id`.
    pub(crate) id: StepId,
    /// `run_step.position`.
    pub(crate) position: i32,
    /// `run_step.attempt`.
    pub(crate) attempt: i32,
    /// `run_step.fanout_index`.
    pub(crate) fanout_index: i32,
    /// `run_step.phase_name`.
    pub(crate) phase_name: String,
    /// `run_step.agent_id`.
    pub(crate) agent_id: Option<AgentId>,
    /// `run_step.model`.
    pub(crate) model: Option<String>,
    /// `run_step.status`.
    pub(crate) status: StepStatus,
    /// `run_step.gate_outcome`.
    pub(crate) gate_outcome: Option<GateOutcome>,
    /// `run_step.started_at`.
    pub(crate) started_at: Option<DateTime<Utc>>,
    /// `run_step.finished_at`.
    pub(crate) finished_at: Option<DateTime<Utc>>,
    /// `run_step.trim_record->>'estimated_after'`, the statement's own projection (plan D106).
    ///
    /// Appended, never inserted: `query_as!` binds a struct's fields **positionally**, so a new
    /// field in the middle would silently re-map every column after it.
    pub(crate) prompt_tokens: Option<i32>,
    /// Whether any `run_step.trim_record->'sections'` entry has `trimmed: true` (plan D106).
    pub(crate) trimmed: bool,
    /// `run_step.usage` (ANA-2 §6.2), whole.
    ///
    /// This and the five below are [`RunStepSummary`]'s MOD-4 fields, appended in the summary's
    /// own order for the positional reason two fields up. `run_step.verify_exit_code` is
    /// deliberately **absent**: it is a `RunStep` column and not a [`RunStepSummary`] one, so a
    /// field here would be bound by the statement and read by nothing.
    pub(crate) usage: Option<Value>,
    /// `run_step.selected`.
    pub(crate) selected: Option<bool>,
    /// `run_step.exit_code`.
    pub(crate) exit_code: Option<i32>,
    /// `run_step.verify_outcome` (ANA-2 §4.2).
    pub(crate) verify_outcome: Option<VerifyOutcome>,
    /// `run_step.promoted_at` (ANA-2 §4.8).
    pub(crate) promoted_at: Option<DateTime<Utc>>,
    /// `agent.name` of `agent_id`, joined: `MemStore` denormalises it out of its agent map, so the
    /// statement `LEFT JOIN`s `agent` to answer the same thing (MOD-4 milestone 1).
    pub(crate) agent_name: Option<String>,
    /// `run_step.gate_note`, appended last (positional).
    pub(crate) gate_note: Option<String>,
    /// `run_step.opening` (MOD-37 M5), appended last (positional).
    pub(crate) opening: Option<StepOpening>,
}

impl StepRow {
    /// This row as the summary the Runs sub-tab lists, dropping the grouping key.
    pub(crate) fn into_summary(self) -> RunStepSummary {
        RunStepSummary {
            id: self.id,
            position: self.position,
            attempt: self.attempt,
            fanout_index: self.fanout_index,
            phase_name: self.phase_name,
            agent_id: self.agent_id,
            model: self.model,
            status: self.status,
            gate_outcome: self.gate_outcome,
            started_at: self.started_at,
            finished_at: self.finished_at,
            prompt_tokens: self.prompt_tokens,
            trimmed: self.trimmed,
            usage: self.usage,
            selected: self.selected,
            exit_code: self.exit_code,
            verify_outcome: self.verify_outcome,
            promoted_at: self.promoted_at,
            agent_name: self.agent_name,
            gate_note: self.gate_note,
            opening: self.opening,
        }
    }
}

/// One node of the `links` traversal, with `project.slug` joined and the CTE's `INTEGER` depth.
#[derive(Debug, Clone)]
pub(crate) struct LinkNodeRow {
    /// `item.id`.
    pub(crate) item_id: ItemId,
    /// `item.project_id`.
    pub(crate) project_id: ProjectId,
    /// `project.slug`, so the graph view can label a cross-project node.
    pub(crate) project_slug: String,
    /// `item.key`.
    pub(crate) key: String,
    /// `item.title`.
    pub(crate) title: String,
    /// `item.status`.
    pub(crate) status: Status,
    /// Hops from the root, as `MIN(depth)` over the recursive walk.
    pub(crate) depth: i32,
    /// MOD-144: the latest graph run's status, `cancelled` skipped (the `lr` LATERAL).
    pub(crate) latest_run_status: Option<RunStatus>,
    /// MOD-133 M2 E3: the landing of that same run's `integration` records.
    pub(crate) latest_run_landing: Option<RunLanding>,
}

impl LinkNodeRow {
    /// This row as a [`LinkNode`], narrowing `depth` to the `u8` the caller asked for.
    ///
    /// The walk never goes past the `hops: u8` bound, so the cast cannot lose information; it is
    /// saturating rather than a `try_into().expect(...)` so a future widening of `hops` degrades
    /// into a clamped depth instead of a panic in a read path.
    pub(crate) fn into_node(self) -> LinkNode {
        LinkNode {
            item_id: self.item_id,
            project_id: self.project_id,
            project_slug: self.project_slug,
            key: self.key,
            title: self.title,
            status: self.status,
            depth: u8::try_from(self.depth).unwrap_or(u8::MAX),
            latest_run_status: self.latest_run_status,
            latest_run_landing: self.latest_run_landing,
        }
    }
}

/// One row of the amended §7.3 walk (`docs/ANA-5.md` §4.3): an [`UpstreamEntry`] whose `depth` is
/// still the `INTEGER` the recursive CTE produces.
///
/// Every column arrives through a `!` / `?` override, because `query_as!` infers a recursive
/// CTE's whole projection as nullable ([`LinkNodeRow`]'s statement is the same case).
#[derive(Debug, Clone)]
pub(crate) struct UpstreamRow {
    /// `item.id`.
    pub(crate) item_id: ItemId,
    /// `project.slug || ':' || item.key`.
    pub(crate) qualified_key: String,
    /// `item.title`, raw.
    pub(crate) title: String,
    /// `item.status`.
    pub(crate) status: Status,
    /// `MIN(depth)` over every path the walk took to this item.
    pub(crate) depth: i32,
    /// `s.project_id IS NOT NULL`: whether the item's project is inside the bound.
    pub(crate) in_scope: bool,
    /// The latest `document.kind = 'summary'` body, read only for an in-scope item.
    pub(crate) summary: Option<String>,
    /// MOD-144: the latest graph run's status, `cancelled` skipped (the `lr` LATERAL).
    pub(crate) latest_run_status: Option<RunStatus>,
    /// MOD-133 M2 E3: the landing of that same run's `integration` records.
    pub(crate) latest_run_landing: Option<RunLanding>,
}

impl UpstreamRow {
    /// This row as an [`UpstreamEntry`], narrowing `depth` to the `u8` the model declares.
    ///
    /// Saturating rather than `expect`, for [`LinkNodeRow::into_node`]'s reason: the walk is
    /// bounded by `hops <= 2`, so the cast cannot lose information today and degrades into a
    /// clamped depth rather than a panic in a read path if that bound ever widens.
    pub(crate) fn into_entry(self) -> UpstreamEntry {
        UpstreamEntry {
            item_id: self.item_id,
            qualified_key: self.qualified_key,
            title: self.title,
            status: self.status,
            depth: u8::try_from(self.depth).unwrap_or(u8::MAX),
            in_scope: self.in_scope,
            summary: self.summary,
            latest_run_status: self.latest_run_status,
            latest_run_landing: self.latest_run_landing,
        }
    }
}

/// The `toolbox_binding` columns every [`Binding`] read selects, `kind` excepted: the row a
/// query keyed on one [`BindingKey`] returns, so its kind is the key's (MOD-127 M3 D1).
/// `query_as!` cannot map a column into the [`BindingRef`] enum, so the reads decode here and
/// [`with_kind`](Self::with_kind) builds the target.
#[derive(Debug, Clone)]
pub(crate) struct KeyedBindingRow {
    /// `toolbox_binding.id`.
    pub(crate) id: SkillBindingId,
    /// `toolbox_binding.ref_id`, typed as a [`SkillId`] by the query's alias whatever the kind.
    pub(crate) skill_id: SkillId,
    /// `toolbox_binding.workspace_id`.
    pub(crate) workspace_id: Option<WorkspaceId>,
    /// `toolbox_binding.project_id`.
    pub(crate) project_id: Option<ProjectId>,
    /// `toolbox_binding.item_kind_id`.
    pub(crate) item_kind_id: Option<ItemKindId>,
    /// `toolbox_binding.phase_id`.
    pub(crate) phase_id: Option<PhaseId>,
    /// `toolbox_binding.pinned_version`.
    pub(crate) pinned_version: Option<i32>,
    /// `toolbox_binding.position`.
    pub(crate) position: i32,
    /// `toolbox_binding.activation`.
    pub(crate) activation: Activation,
    /// `toolbox_binding.globs`.
    pub(crate) globs: Vec<String>,
    /// `toolbox_binding.languages`.
    pub(crate) languages: Vec<String>,
    /// `toolbox_binding.updated_at`.
    pub(crate) updated_at: DateTime<Utc>,
}

impl KeyedBindingRow {
    /// The row as the model's [`Binding`], its `ref_id` read as a `kind` reference.
    pub(crate) fn with_kind(self, kind: BindingKind) -> Binding {
        Binding {
            id: self.id,
            target: BindingRef::from_parts(kind, self.skill_id.as_uuid()),
            workspace_id: self.workspace_id,
            project_id: self.project_id,
            item_kind_id: self.item_kind_id,
            phase_id: self.phase_id,
            pinned_version: self.pinned_version,
            position: self.position,
            activation: self.activation,
            globs: self.globs,
            languages: self.languages,
            updated_at: self.updated_at,
        }
    }
}

/// A listed `toolbox_binding` row of any kind: [`KeyedBindingRow`]'s columns with `kind`, which a
/// read over one home needs because it returns every kind (MOD-127 M3 D1).
#[derive(Debug, Clone)]
pub(crate) struct ListedBindingRow {
    /// `toolbox_binding.id`.
    pub(crate) id: SkillBindingId,
    /// `toolbox_binding.kind`.
    pub(crate) kind: String,
    /// `toolbox_binding.ref_id`.
    pub(crate) ref_id: Uuid,
    /// `toolbox_binding.workspace_id`.
    pub(crate) workspace_id: Option<WorkspaceId>,
    /// `toolbox_binding.project_id`.
    pub(crate) project_id: Option<ProjectId>,
    /// `toolbox_binding.item_kind_id`.
    pub(crate) item_kind_id: Option<ItemKindId>,
    /// `toolbox_binding.phase_id`.
    pub(crate) phase_id: Option<PhaseId>,
    /// `toolbox_binding.pinned_version`.
    pub(crate) pinned_version: Option<i32>,
    /// `toolbox_binding.position`.
    pub(crate) position: i32,
    /// `toolbox_binding.activation`.
    pub(crate) activation: Activation,
    /// `toolbox_binding.globs`.
    pub(crate) globs: Vec<String>,
    /// `toolbox_binding.languages`.
    pub(crate) languages: Vec<String>,
    /// `toolbox_binding.updated_at`.
    pub(crate) updated_at: DateTime<Utc>,
}

impl TryFrom<ListedBindingRow> for Binding {
    type Error = ParseEnumError;

    /// Refuses a `kind` this build does not know (the column's `CHECK` admits only known ones).
    fn try_from(row: ListedBindingRow) -> Result<Self, Self::Error> {
        Ok(Self {
            id: row.id,
            target: BindingRef::from_parts(row.kind.parse()?, row.ref_id),
            workspace_id: row.workspace_id,
            project_id: row.project_id,
            item_kind_id: row.item_kind_id,
            phase_id: row.phase_id,
            pinned_version: row.pinned_version,
            position: row.position,
            activation: row.activation,
            globs: row.globs,
            languages: row.languages,
            updated_at: row.updated_at,
        })
    }
}

/// One skill `toolbox_binding` row with `skill.name` joined: one attachment
/// [`PgStore::bound_skills`](crate::PgStore::bound_skills) hands to
/// `htui_core::model::skill::resolve`.
///
/// Every `toolbox_binding` column is carried, so [`into_binding`](SkillBindingRow::into_binding)
/// rebuilds the real [`Binding`] and `resolve` applies the level and pin rules to it rather
/// than a second copy of them living here.
#[derive(Debug, Clone)]
pub(crate) struct SkillBindingRow {
    /// `toolbox_binding.id`.
    pub(crate) id: SkillBindingId,
    /// `toolbox_binding.ref_id`: the skill.
    pub(crate) skill_id: SkillId,
    /// `toolbox_binding.workspace_id`.
    pub(crate) workspace_id: Option<WorkspaceId>,
    /// `toolbox_binding.project_id`; `None` with no other key is a global attachment.
    pub(crate) project_id: Option<ProjectId>,
    /// `toolbox_binding.item_kind_id`.
    pub(crate) item_kind_id: Option<ItemKindId>,
    /// `toolbox_binding.phase_id`.
    pub(crate) phase_id: Option<PhaseId>,
    /// `toolbox_binding.pinned_version`; `None` follows the latest version.
    pub(crate) pinned_version: Option<i32>,
    /// `toolbox_binding.position`.
    pub(crate) position: i32,
    /// `toolbox_binding.activation`.
    pub(crate) activation: Activation,
    /// `toolbox_binding.globs`.
    pub(crate) globs: Vec<String>,
    /// `toolbox_binding.languages`.
    pub(crate) languages: Vec<String>,
    /// `toolbox_binding.updated_at`.
    pub(crate) updated_at: DateTime<Utc>,
    /// `skill.name`, joined: the `<skill name="..">` attribute and the order's tie-break.
    pub(crate) name: String,
}

impl SkillBindingRow {
    /// The row as the model's [`Binding`], paired with its joined `skill.name`: the shape
    /// `resolve` takes.
    pub(crate) fn into_binding(self) -> (Binding, String) {
        (
            Binding {
                id: self.id,
                target: BindingRef::Skill(self.skill_id),
                workspace_id: self.workspace_id,
                project_id: self.project_id,
                item_kind_id: self.item_kind_id,
                phase_id: self.phase_id,
                pinned_version: self.pinned_version,
                position: self.position,
                activation: self.activation,
                globs: self.globs,
                languages: self.languages,
                updated_at: self.updated_at,
            },
            self.name,
        )
    }
}

/// One `persona` row with its two `JSONB` columns still wrapped (MOD-26 B-15).
///
/// A hand-written blob that does not decode (an unknown key, I-2) is the driver's decode error,
/// which [`map_sqlx`](crate::error::map_sqlx) answers as a backend failure: a read refuses rather
/// than hand out half a persona.
#[derive(Debug)]
pub(crate) struct PersonaRow {
    /// `persona.id`.
    pub(crate) id: PersonaId,
    /// `persona.name`.
    pub(crate) name: String,
    /// `persona.description`.
    pub(crate) description: String,
    /// `persona.body`.
    pub(crate) body: String,
    /// `persona.tools`.
    pub(crate) tools: Json<PersonaTools>,
    /// `persona.permission`.
    pub(crate) permission: Json<PersonaPermission>,
    /// `persona.created_at`.
    pub(crate) created_at: DateTime<Utc>,
    /// `persona.updated_at`.
    pub(crate) updated_at: DateTime<Utc>,
}

impl From<PersonaRow> for Persona {
    fn from(row: PersonaRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            description: row.description,
            body: row.body,
            tools: row.tools.0,
            permission: row.permission.0,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// One `mcp_server` row with its two `JSONB` columns still wrapped (MOD-127 M2 D2, D3).
///
/// A hand-written blob that does not decode is the driver's decode error, which
/// [`map_sqlx`](crate::error::map_sqlx) answers as a backend failure: a read refuses rather than
/// hand out half a server.
#[derive(Debug)]
pub(crate) struct McpServerRow {
    /// `mcp_server.id`.
    pub(crate) id: McpServerId,
    /// `mcp_server.name`.
    pub(crate) name: String,
    /// `mcp_server.description`.
    pub(crate) description: String,
    /// `mcp_server.transport`.
    pub(crate) transport: McpTransport,
    /// `mcp_server.command`.
    pub(crate) command: String,
    /// `mcp_server.args`.
    pub(crate) args: Vec<String>,
    /// `mcp_server.url`.
    pub(crate) url: Option<String>,
    /// `mcp_server.headers`.
    pub(crate) headers: Json<Vec<(String, EnvValue)>>,
    /// `mcp_server.env`.
    pub(crate) env: Json<Vec<(String, EnvValue)>>,
    /// `mcp_server.allow`.
    pub(crate) allow: Vec<String>,
    /// `mcp_server.deny`.
    pub(crate) deny: Vec<String>,
    /// `mcp_server.created_by`.
    pub(crate) created_by: UserId,
    /// `mcp_server.created_at`.
    pub(crate) created_at: DateTime<Utc>,
    /// `mcp_server.updated_at`.
    pub(crate) updated_at: DateTime<Utc>,
}

impl From<McpServerRow> for McpServer {
    fn from(row: McpServerRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            description: row.description,
            transport: row.transport,
            command: row.command,
            args: row.args,
            url: row.url,
            headers: row.headers.0,
            env: row.env.0,
            allow: row.allow,
            deny: row.deny,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// One `kind = 'mcp_server'` `toolbox_binding` row, reduced to what
/// [`PgStore::bound_mcp_servers`](crate::PgStore::bound_mcp_servers) resolves on: the server, the
/// four scope keys (the level is derived from them) and the activation.
#[derive(Debug, Clone)]
pub(crate) struct McpBindingRow {
    /// `toolbox_binding.ref_id`: the server.
    pub(crate) server_id: McpServerId,
    /// `toolbox_binding.workspace_id`.
    pub(crate) workspace_id: Option<WorkspaceId>,
    /// `toolbox_binding.project_id`.
    pub(crate) project_id: Option<ProjectId>,
    /// `toolbox_binding.item_kind_id`.
    pub(crate) item_kind_id: Option<ItemKindId>,
    /// `toolbox_binding.phase_id`.
    pub(crate) phase_id: Option<PhaseId>,
    /// `toolbox_binding.activation`.
    pub(crate) activation: Activation,
}

impl McpBindingRow {
    /// The level this attachment sits at, by the model's one rule for the four keys.
    pub(crate) fn level(&self) -> BindingLevel {
        BindingKey {
            target: BindingRef::McpServer(self.server_id),
            workspace: self.workspace_id,
            project: self.project_id,
            item_kind: self.item_kind_id,
            phase: self.phase_id,
        }
        .level()
    }
}

/// One `kind = 'command'` `toolbox_binding` row, reduced to what
/// [`PgStore::bound_commands`](crate::PgStore::bound_commands) resolves on: [`McpBindingRow`]'s
/// shape with the command in place of the server (MOD-127 M3 D6).
#[derive(Debug, Clone)]
pub(crate) struct CommandBindingRow {
    /// `toolbox_binding.ref_id`: the command.
    pub(crate) command_id: CommandId,
    /// `toolbox_binding.workspace_id`.
    pub(crate) workspace_id: Option<WorkspaceId>,
    /// `toolbox_binding.project_id`.
    pub(crate) project_id: Option<ProjectId>,
    /// `toolbox_binding.item_kind_id`.
    pub(crate) item_kind_id: Option<ItemKindId>,
    /// `toolbox_binding.phase_id`.
    pub(crate) phase_id: Option<PhaseId>,
    /// `toolbox_binding.activation`.
    pub(crate) activation: Activation,
}

impl CommandBindingRow {
    /// The level this attachment sits at, by the model's one rule for the four keys.
    pub(crate) fn level(&self) -> BindingLevel {
        BindingKey {
            target: BindingRef::Command(self.command_id),
            workspace: self.workspace_id,
            project: self.project_id,
            item_kind: self.item_kind_id,
            phase: self.phase_id,
        }
        .level()
    }
}

/// One `env_preset` row with its `entries` `JSONB` still wrapped (MOD-127 M3 D4): ordered
/// `[name, {"literal": ..} | {"secret": ..}]` pairs, [`McpServerRow::env`]'s encoding.
///
/// A hand-written blob that does not decode is the driver's decode error, which
/// [`map_sqlx`](crate::error::map_sqlx) answers as a backend failure.
#[derive(Debug)]
pub(crate) struct EnvPresetRow {
    /// `env_preset.id`.
    pub(crate) id: EnvPresetId,
    /// `env_preset.name`.
    pub(crate) name: String,
    /// `env_preset.description`.
    pub(crate) description: String,
    /// `env_preset.entries`.
    pub(crate) entries: Json<Vec<(String, EnvValue)>>,
    /// `env_preset.created_by`.
    pub(crate) created_by: UserId,
    /// `env_preset.created_at`.
    pub(crate) created_at: DateTime<Utc>,
    /// `env_preset.updated_at`.
    pub(crate) updated_at: DateTime<Utc>,
}

impl From<EnvPresetRow> for EnvPreset {
    fn from(row: EnvPresetRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            description: row.description,
            entries: row.entries.0,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// One `kind = 'env_preset'` `toolbox_binding` row, reduced to what
/// [`PgStore::bound_env_presets`](crate::PgStore::bound_env_presets) resolves on:
/// [`CommandBindingRow`]'s shape with the preset in place of the command (MOD-127 M3 D6).
#[derive(Debug, Clone)]
pub(crate) struct EnvPresetBindingRow {
    /// `toolbox_binding.ref_id`: the preset.
    pub(crate) preset_id: EnvPresetId,
    /// `toolbox_binding.workspace_id`.
    pub(crate) workspace_id: Option<WorkspaceId>,
    /// `toolbox_binding.project_id`.
    pub(crate) project_id: Option<ProjectId>,
    /// `toolbox_binding.item_kind_id`.
    pub(crate) item_kind_id: Option<ItemKindId>,
    /// `toolbox_binding.phase_id`.
    pub(crate) phase_id: Option<PhaseId>,
    /// `toolbox_binding.activation`.
    pub(crate) activation: Activation,
}

impl EnvPresetBindingRow {
    /// The level this attachment sits at, by the model's one rule for the four keys.
    pub(crate) fn level(&self) -> BindingLevel {
        BindingKey {
            target: BindingRef::EnvPreset(self.preset_id),
            workspace: self.workspace_id,
            project: self.project_id,
            item_kind: self.item_kind_id,
            phase: self.phase_id,
        }
        .level()
    }
}

/// One `memory_entry` row, flat (MOD-164 D2): the four memory reads decode into it, and
/// [`MemoryEntry`] nests its provenance, evidence and usage. The `evidence` `JSONB` stays wrapped
/// in [`Json`]; one that does not decode is the driver's decode error, a backend failure.
#[derive(Debug)]
pub(crate) struct MemoryEntryRow {
    /// `memory_entry.id`.
    pub(crate) id: MemoryEntryId,
    /// `memory_entry.project_id`.
    pub(crate) project_id: ProjectId,
    /// `memory_entry.kind`.
    pub(crate) kind: MemoryKind,
    /// `memory_entry.subject`.
    pub(crate) subject: String,
    /// `memory_entry.body`.
    pub(crate) body: String,
    /// `memory_entry.state`.
    pub(crate) state: MemoryState,
    /// `memory_entry.version`.
    pub(crate) version: i32,
    /// `memory_entry.confirmed_at`.
    pub(crate) confirmed_at: DateTime<Utc>,
    /// `memory_entry.superseded_by`.
    pub(crate) superseded_by: Option<MemoryEntryId>,
    /// `memory_entry.created_by`.
    pub(crate) created_by: UserId,
    /// `memory_entry.created_at`.
    pub(crate) created_at: DateTime<Utc>,
    /// `memory_entry.updated_at`.
    pub(crate) updated_at: DateTime<Utc>,
    /// `memory_entry.source`.
    pub(crate) source: MemorySource,
    /// `memory_entry.run_id`.
    pub(crate) run_id: Option<RunId>,
    /// `memory_entry.step_id`.
    pub(crate) step_id: Option<StepId>,
    /// `memory_entry.item_id`.
    pub(crate) item_id: Option<ItemId>,
    /// `memory_entry.agent_id`.
    pub(crate) agent_id: Option<AgentId>,
    /// `memory_entry.model`.
    pub(crate) model: Option<String>,
    /// `memory_entry.commit_hash`.
    pub(crate) commit_hash: Option<String>,
    /// `memory_entry.evidence`.
    pub(crate) evidence: Option<Json<MemoryEvidence>>,
    /// `memory_entry.shown_steps`.
    pub(crate) shown_steps: i32,
    /// `memory_entry.shown_done`.
    pub(crate) shown_done: i32,
    /// `memory_entry.shown_failed`.
    pub(crate) shown_failed: i32,
    /// `memory_entry.trusted` (MOD-166 D1).
    pub(crate) trusted: bool,
    /// `memory_entry.person_touched` (MOD-166 D3).
    pub(crate) person_touched: bool,
    /// `memory_entry.suspect_reason`.
    pub(crate) suspect_reason: Option<SuspectReason>,
    /// `memory_entry.suspect_since`.
    pub(crate) suspect_since: Option<DateTime<Utc>>,
    /// `memory_entry.suspect_note` (0050, MOD-166 M2 D3).
    pub(crate) suspect_note: Option<String>,
    /// `memory_entry.pin_repo_id`.
    pub(crate) pin_repo_id: Option<RepoId>,
    /// `memory_entry.pin_commit`.
    pub(crate) pin_commit: Option<String>,
    /// `memory_entry.pin_paths`.
    pub(crate) pin_paths: Option<Vec<String>>,
    /// `memory_entry.pin_box_id`.
    pub(crate) pin_box_id: Option<BoxId>,
    /// `memory_entry.requirement_stamps`.
    pub(crate) requirement_stamps: Json<Vec<RequirementStamp>>,
    /// `memory_entry.baseline_shown`.
    pub(crate) baseline_shown: i32,
    /// `memory_entry.baseline_failed`.
    pub(crate) baseline_failed: i32,
}

impl From<MemoryEntryRow> for MemoryEntry {
    /// `provenance` is `Some` iff the entry is a run's (`chk_memory_entry_person_has_no_run` keeps
    /// a person's columns NULL, and its `item_id` is not read as provenance). `freshness.suspect`
    /// is `Some` iff both suspect columns are set, and `freshness.pin` iff the commit and the
    /// paths are (`chk_memory_entry_suspect` and `chk_memory_entry_pin` set each pair together).
    fn from(row: MemoryEntryRow) -> Self {
        let provenance = (row.source == MemorySource::Run).then_some(RunProvenance {
            run_id: row.run_id,
            step_id: row.step_id,
            item_id: row.item_id,
            agent_id: row.agent_id,
            model: row.model,
            commit: row.commit_hash,
        });
        Self {
            id: row.id,
            project_id: row.project_id,
            kind: row.kind,
            subject: row.subject,
            body: row.body,
            state: row.state,
            version: row.version,
            confirmed_at: row.confirmed_at,
            superseded_by: row.superseded_by,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
            source: row.source,
            provenance,
            evidence: row.evidence.map(|json| json.0),
            usage: MemoryUsage {
                shown: row.shown_steps,
                done: row.shown_done,
                failed: row.shown_failed,
            },
            freshness: MemoryFreshness {
                trusted: row.trusted,
                person_touched: row.person_touched,
                suspect: row
                    .suspect_reason
                    .zip(row.suspect_since)
                    .map(|(reason, since)| MemorySuspicion { reason, since }),
                suspect_note: row.suspect_note,
                pin: row
                    .pin_commit
                    .zip(row.pin_paths)
                    .map(|(commit, paths)| MemoryPin {
                        repo_id: row.pin_repo_id,
                        commit,
                        paths,
                        box_id: row.pin_box_id,
                    }),
                stamps: row.requirement_stamps.0,
                baseline: MemoryBaseline {
                    shown: row.baseline_shown,
                    failed: row.baseline_failed,
                },
            },
        }
    }
}
