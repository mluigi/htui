//! Skills, their versions and their bindings (`docs/ANA-9.md` §5.6), plus the `R-SKL-2`
//! resolution the prompt's skills section renders (`docs/ANA-5.md` §4.2).
//!
//! The writers are MOD-9 milestone 3's (`WriteStore::create_skill` and three others). Since MOD-9
//! milestone 2 (ANA-22 §6-§7) a skill attaches globally, to a project or to one phase; [`resolve`]
//! picks the most specific attachment per skill, and [`select`] decides, per step, which winners
//! render and records why — a `glob` winner against the step's [`StepFiles`] (MOD-9 D111).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::ids::{
    CommandId, EnvPresetId, ItemKindId, McpServerId, PhaseId, ProjectId, SkillBindingId, SkillId,
    UserId, WorkspaceId,
};
use crate::model::skill_glob::SkillGlobs;

str_enum!(
    /// `toolbox_binding.activation` (ANA-22 §6 item 4): whether the winning attachment puts its
    /// skill into a step's prompt.
    Activation {
        /// Always rendered. The column default, so every binding written before `0007` is
        /// unchanged.
        Always => "always",
        /// Rendered when the step's file set matches `globs`: `matched`, else `no_match` or
        /// `no_path` (MOD-9 D111).
        Glob => "glob",
        /// Attached more broadly but not here: a narrower `off` hides a broader attachment.
        Off => "off",
    }
);

/// Which kind of thing a `toolbox_binding` row attaches (MOD-127 D1): `toolbox_binding.kind`.
///
/// Serde and [`as_str`](Self::as_str) spell it as the column does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingKind {
    /// `kind = 'skill'`: `ref_id` is a `skill.id`.
    Skill,
    /// `kind = 'mcp_server'`: `ref_id` is an `mcp_server.id` (MOD-127 M2).
    McpServer,
    /// `kind = 'command'`: `ref_id` is a `command.id` (MOD-127 M3).
    Command,
    /// `kind = 'env_preset'`: `ref_id` is an `env_preset.id` (MOD-127 M3).
    EnvPreset,
}

impl BindingKind {
    /// `skill`, `mcp_server`, `command` or `env_preset`: the column's spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::McpServer => "mcp_server",
            Self::Command => "command",
            Self::EnvPreset => "env_preset",
        }
    }
}

impl core::str::FromStr for BindingKind {
    type Err = crate::model::ParseEnumError;

    /// The column's spelling back to the kind: what a store reads `toolbox_binding.kind` with.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "skill" => Ok(Self::Skill),
            "mcp_server" => Ok(Self::McpServer),
            "command" => Ok(Self::Command),
            "env_preset" => Ok(Self::EnvPreset),
            _ => Err(crate::model::ParseEnumError {
                enum_name: "BindingKind",
                value: value.to_owned(),
            }),
        }
    }
}

/// What a `toolbox_binding` row points at: `ref_id` read together with `kind` (MOD-127 D1). The
/// row has no foreign key on `ref_id` (M1 D3), so the kind is what says which table it names.
///
/// Serde is externally tagged by the kind's spelling: `{"skill": "<uuid>"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingRef {
    /// A `skill` row.
    Skill(SkillId),
    /// An `mcp_server` row (MOD-127 M2).
    McpServer(McpServerId),
    /// A `command` row (MOD-127 M3).
    Command(CommandId),
    /// An `env_preset` row (MOD-127 M3).
    EnvPreset(EnvPresetId),
}

impl BindingRef {
    /// The `kind` column this reference is stored under.
    #[must_use]
    pub const fn kind(self) -> BindingKind {
        match self {
            Self::Skill(_) => BindingKind::Skill,
            Self::McpServer(_) => BindingKind::McpServer,
            Self::Command(_) => BindingKind::Command,
            Self::EnvPreset(_) => BindingKind::EnvPreset,
        }
    }

    /// The reference a row's `kind` and `ref_id` columns spell together.
    #[must_use]
    pub const fn from_parts(kind: BindingKind, ref_id: uuid::Uuid) -> Self {
        match kind {
            BindingKind::Skill => Self::Skill(SkillId::from_uuid(ref_id)),
            BindingKind::McpServer => Self::McpServer(McpServerId::from_uuid(ref_id)),
            BindingKind::Command => Self::Command(CommandId::from_uuid(ref_id)),
            BindingKind::EnvPreset => Self::EnvPreset(EnvPresetId::from_uuid(ref_id)),
        }
    }

    /// The `ref_id` column: the referenced row's id, whatever its kind.
    #[must_use]
    pub fn as_uuid(self) -> uuid::Uuid {
        match self {
            Self::Skill(id) => id.as_uuid(),
            Self::McpServer(id) => id.as_uuid(),
            Self::Command(id) => id.as_uuid(),
            Self::EnvPreset(id) => id.as_uuid(),
        }
    }
}

impl From<SkillId> for BindingRef {
    fn from(skill: SkillId) -> Self {
        Self::Skill(skill)
    }
}

impl From<McpServerId> for BindingRef {
    fn from(server: McpServerId) -> Self {
        Self::McpServer(server)
    }
}

impl From<CommandId> for BindingRef {
    fn from(command: CommandId) -> Self {
        Self::Command(command)
    }
}

impl From<EnvPresetId> for BindingRef {
    fn from(preset: EnvPresetId) -> Self {
        Self::EnvPreset(preset)
    }
}

/// Which level an attachment sits at (ANA-22 §6 item 2, MOD-127 D1). **Declaration order is
/// specificity**: `Global < Workspace < Project < ItemKind < Phase`, so the attachment that wins
/// is the `max` (`R-SKL-2` as amended).
///
/// Not a column — it is derived from the four nullable keys by [`Binding::level`] — so it is
/// a plain enum rather than a `str_enum!`, and its serde spelling is its
/// [`as_str`](Self::as_str).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingLevel {
    /// `project_id IS NULL`: every project.
    Global,
    /// `workspace_id` set, nothing else: every project of one workspace.
    Workspace,
    /// `project_id` set, `item_kind_id` and `phase_id` unset.
    Project,
    /// `project_id` and `item_kind_id` set: one item kind of one project.
    ItemKind,
    /// `project_id` and `phase_id` set: one phase of one project.
    Phase,
}

impl BindingLevel {
    /// `global`, `workspace`, `project`, `item_kind` or `phase`: the record's and the Prompt
    /// sub-tab's spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Workspace => "workspace",
            Self::Project => "project",
            Self::ItemKind => "item_kind",
            Self::Phase => "phase",
        }
    }
}

/// A row of `skill` (§5.6): one entry of the global skill library. Scoping is by binding, so the
/// row itself belongs to no project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    /// `skill.id`.
    pub id: SkillId,
    /// `skill.name`, unique across the library and the tie-break of the render order.
    pub name: String,
    /// `skill.description`; not rendered into a prompt, it is the picker's one-liner.
    pub description: String,
    /// `skill.created_by`.
    pub created_by: UserId,
    /// `skill.created_at`.
    pub created_at: DateTime<Utc>,
    /// `skill.updated_at`.
    pub updated_at: DateTime<Utc>,
}

/// A row of `skill_version` (§5.6): one immutable body of a skill. The primary key is
/// `(skill_id, version)`, so a version number is unique within its skill and nowhere else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillVersion {
    /// `skill_version.skill_id`.
    pub skill_id: SkillId,
    /// `skill_version.version`, `>= 1`.
    pub version: i32,
    /// `skill_version.body`: the text inlined into the prompt's skills section verbatim.
    pub body: String,
    /// `skill_version.source` (ANA-22 §6 item 11): import provenance and the raw frontmatter.
    /// Never read by the prompt builder; `{}` for a version that was not imported.
    pub source: serde_json::Value,
    /// `skill_version.created_by`.
    pub created_by: UserId,
    /// `skill_version.created_at`.
    pub created_at: DateTime<Utc>,
}

/// A row of `toolbox_binding` (§5.6 as amended by ANA-22 §7.1 and MOD-127): one
/// attachment of a skill, or of an MCP server (M2), globally, to a workspace, a project, an item kind or one phase of it.
/// `UNIQUE NULLS NOT DISTINCT (kind, ref_id, workspace_id, project_id, item_kind_id, phase_id)`
/// allows one attachment per skill per level, which is why [`resolve`] has to pick one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    /// `toolbox_binding.id`.
    pub id: SkillBindingId,
    /// `toolbox_binding.ref_id` read together with `toolbox_binding.kind` (MOD-127 M3 D1): which
    /// entry the row attaches, and of which kind. The stores keep the skill and server id spaces
    /// disjoint (`create_skill` and `create_mcp_server` refuse an id the other kind holds).
    pub target: BindingRef,
    /// `toolbox_binding.workspace_id`; `Some` is a workspace attachment and excludes every other
    /// key.
    pub workspace_id: Option<WorkspaceId>,
    /// `toolbox_binding.project_id`; `None` with no workspace is a global attachment (every
    /// project).
    pub project_id: Option<ProjectId>,
    /// `toolbox_binding.item_kind_id`; `Some` requires `project_id` and no `phase_id`.
    pub item_kind_id: Option<ItemKindId>,
    /// `toolbox_binding.phase_id`; `None` is the project (or global) level. `Some` requires
    /// `project_id` (`toolbox_binding_phase_needs_project`).
    pub phase_id: Option<PhaseId>,
    /// `toolbox_binding.pinned_version`; `None` follows the latest version.
    pub pinned_version: Option<i32>,
    /// `toolbox_binding.position`: ascending render order, `skill.name` bytes breaking the tie.
    pub position: i32,
    /// `toolbox_binding.activation`.
    pub activation: Activation,
    /// `toolbox_binding.globs`: the effective globs, non-empty when `activation` is `Glob`
    /// (`toolbox_binding_glob_needs_globs`); `select` matches them against the step's files (MOD-9
    /// D111).
    pub globs: Vec<String>,
    /// `toolbox_binding.languages`: as authored, display only; the matcher reads `globs`.
    pub languages: Vec<String>,
    /// `toolbox_binding.updated_at`.
    pub updated_at: DateTime<Utc>,
}

impl Binding {
    /// The `skill_version` this binding puts in force (`docs/ANA-5.md` §4.2): `pinned_version`
    /// when set, otherwise the highest `version` of the skill.
    ///
    /// `versions` may hold any skill's rows — rows of another skill are ignored — so a backend can
    /// pass one query's worth of `skill_version` and resolve every binding against it. `None` when
    /// the skill has no version row at all, when `pinned_version` names one that does not exist
    /// (a pin that cannot be honoured renders nothing rather than quietly falling back to a body
    /// the binding did not ask for), and for a binding of another kind, which has no versions.
    #[must_use]
    pub fn version_in_force<'a>(&self, versions: &'a [SkillVersion]) -> Option<&'a SkillVersion> {
        let mut mine = versions
            .iter()
            .filter(|v| self.target == BindingRef::Skill(v.skill_id));
        match self.pinned_version {
            Some(pinned) => mine.find(|v| v.version == pinned),
            None => mine.max_by_key(|v| v.version),
        }
    }

    /// The level this attachment sits at, from its four nullable keys. A phase row with no
    /// project is refused by `toolbox_binding_phase_needs_project`; were one ever read, it is
    /// `Global`, the same answer `PgStore`'s `WHERE b.project_id IS NULL` gives it.
    #[must_use]
    pub fn level(&self) -> BindingLevel {
        BindingKey::of(self).level()
    }
}

/// D71: a skill name is 1-64 bytes of `[a-z0-9-]` with no leading, trailing or doubled hyphen
/// (ANA-22 §6 item 12, the Agent Skills rule). `true` when `name` may be stored.
///
/// Checked by the writers and the Skills view, not by a constraint, so a hand-written row still
/// loads; [`invalid_skill_name`](crate::store::invalid_skill_name) phrases the refusal.
#[must_use]
pub fn validate_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
}

/// Arguments of `WriteStore::create_skill` (D75, D77): the `skill` row **and** its version 1,
/// written together so no skill exists without a body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSkill {
    /// `skill.id`, minted client-side as a UUIDv7.
    pub id: SkillId,
    /// `skill.name`; must pass [`validate_name`].
    pub name: String,
    /// `skill.description`, the picker's one-liner; may be empty.
    pub description: String,
    /// Version 1's `skill_version.body`; refused when blank (D77, OQ-20).
    pub body: String,
    /// Version 1's `skill_version.source`: `{}` from the Skills view; milestone 4's import fills it.
    pub source: serde_json::Value,
    /// `skill.created_by` and version 1's `created_by`.
    pub created_by: UserId,
}

/// Edit passed to `WriteStore::update_skill` (D76); `None` leaves the column.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPatch {
    /// `skill.name`; must pass [`validate_name`] and be free (OQ-17: a rename is allowed).
    pub name: Option<String>,
    /// `skill.description`.
    pub description: Option<String>,
}

/// Arguments of `WriteStore::add_skill_version` (D75, D77); the version number is the store's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSkillVersion {
    /// `skill_version.body`; refused when blank.
    pub body: String,
    /// `skill_version.source`, `{}` from the Skills view.
    pub source: serde_json::Value,
    /// `skill_version.created_by`.
    pub created_by: UserId,
}

/// The natural key of one attachment (D78, MOD-127 D2): `UNIQUE NULLS NOT DISTINCT (skill_id,
/// workspace_id, project_id, item_kind_id, phase_id)`. The valid shapes are `()` global,
/// `(workspace)`, `(project)`, `(project, item_kind)` and `(project, phase)`; the constructors
/// build exactly those.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BindingKey {
    /// `toolbox_binding.ref_id` with `toolbox_binding.kind`.
    pub target: BindingRef,
    /// `toolbox_binding.workspace_id`.
    pub workspace: Option<WorkspaceId>,
    /// `toolbox_binding.project_id`.
    pub project: Option<ProjectId>,
    /// `toolbox_binding.item_kind_id`.
    pub item_kind: Option<ItemKindId>,
    /// `toolbox_binding.phase_id`.
    pub phase: Option<PhaseId>,
}

impl BindingKey {
    /// The key a stored row sits under, of whichever kind its `target` is.
    #[must_use]
    pub fn of(binding: &Binding) -> Self {
        Self {
            target: binding.target,
            workspace: binding.workspace_id,
            project: binding.project_id,
            item_kind: binding.item_kind_id,
            phase: binding.phase_id,
        }
    }

    /// The key of a global attachment: every project.
    #[must_use]
    pub fn global(target: impl Into<BindingRef>) -> Self {
        Self {
            target: target.into(),
            workspace: None,
            project: None,
            item_kind: None,
            phase: None,
        }
    }

    /// The key of a workspace attachment.
    #[must_use]
    pub fn workspace(target: impl Into<BindingRef>, workspace: WorkspaceId) -> Self {
        Self {
            workspace: Some(workspace),
            ..Self::global(target)
        }
    }

    /// The key of a project attachment.
    #[must_use]
    pub fn project(target: impl Into<BindingRef>, project: ProjectId) -> Self {
        Self {
            project: Some(project),
            ..Self::global(target)
        }
    }

    /// The key of an item-kind attachment: one kind of one project.
    #[must_use]
    pub fn item_kind(
        target: impl Into<BindingRef>,
        project: ProjectId,
        item_kind: ItemKindId,
    ) -> Self {
        Self {
            item_kind: Some(item_kind),
            ..Self::project(target, project)
        }
    }

    /// The key of a phase attachment: one phase of one project.
    #[must_use]
    pub fn phase(target: impl Into<BindingRef>, project: ProjectId, phase: PhaseId) -> Self {
        Self {
            phase: Some(phase),
            ..Self::project(target, project)
        }
    }

    /// The level this key names, by [`Binding::level`]'s rule. A shape outside the valid
    /// ones reports the narrowest level its keys imply (a phase over an item kind over a
    /// project); a phase or item kind with no project reads as `Workspace` or `Global`, as the
    /// project-less rows do. `check_attachment` refuses those shapes.
    #[must_use]
    pub fn level(self) -> BindingLevel {
        match (self.project, self.phase, self.item_kind) {
            (None, ..) if self.workspace.is_some() => BindingLevel::Workspace,
            (None, ..) => BindingLevel::Global,
            (Some(_), Some(_), _) => BindingLevel::Phase,
            (Some(_), None, Some(_)) => BindingLevel::ItemKind,
            (Some(_), None, None) => BindingLevel::Project,
        }
    }
}

/// What an attachment says (D75, D78): the editable columns, `globs` **as typed** — the writer
/// stores `canonical_globs(globs, languages)` and the normalised languages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// `toolbox_binding.pinned_version`; `None` follows the latest.
    pub pinned_version: Option<i32>,
    /// `toolbox_binding.position`, `>= 0`.
    pub position: i32,
    /// `toolbox_binding.activation`.
    pub activation: Activation,
    /// Typed globs: `<glob>` or `<repo>:<glob>` (D74).
    pub globs: Vec<String>,
    /// Typed language names (D73).
    pub languages: Vec<String>,
}

impl Attachment {
    /// A stored row's attachment, as D80's clone copies it: the stored `globs` passed as typed with
    /// the stored `languages`, which `canonical_globs` leaves unchanged (it is idempotent).
    #[must_use]
    pub fn of(binding: &Binding) -> Self {
        Self {
            pinned_version: binding.pinned_version,
            position: binding.position,
            activation: binding.activation,
            globs: binding.globs.clone(),
            languages: binding.languages.clone(),
        }
    }
}

/// What `WriteStore::set_skill_binding` does to the row at its key (D75).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BindingChange {
    /// Insert (`expected: None`) or replace (`expected: Some(updated_at)`) the row.
    Attach(Attachment),
    /// Delete the row.
    Detach,
}

/// What a read resolves skills for (MOD-127 D5): the keys that decide which rows apply. A row
/// applies when its keys match the scope exactly at its level; a `None` here matches no row of
/// that level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ResolveScope {
    /// The run's workspace; `None` for a chat run, a run with no scope, or a project in none or
    /// several workspaces, so the workspace level does not apply.
    pub workspace: Option<WorkspaceId>,
    /// The project every level but global and workspace is under.
    pub project: ProjectId,
    /// The item's kind, when the read is for an item.
    pub item_kind: Option<ItemKindId>,
    /// The phase, when the read is for a phase.
    pub phase: Option<PhaseId>,
}

impl ResolveScope {
    /// A project's scope as it stood before the workspace and item-kind levels: no workspace, no
    /// item kind.
    #[must_use]
    pub const fn project(project: ProjectId, phase: Option<PhaseId>) -> Self {
        Self {
            workspace: None,
            project,
            item_kind: None,
            phase,
        }
    }
}

/// One step's candidate skill: the winning attachment of one skill, resolved to a version and a
/// body. Not a table.
///
/// This is what the prompt's skills section is built from, so it carries the joined `skill.name`
/// and `skill_version.body` rather than the ids to look them up by: the assembler is pure and
/// cannot reach a store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundSkill {
    /// `skill.id`, the key the most-specific-wins collapse is resolved on.
    pub skill_id: SkillId,
    /// `skill.name`, rendered as the `<skill name="..">` attribute and the order's tie-break.
    pub name: String,
    /// `skill_version.version` in force, rendered as `version="N"`. `None` when the winning
    /// attachment's pin names no version, or the skill has none: the skill then renders nothing
    /// and records `missing_version`, with no fallback to a broader attachment (plan D39, OQ-9).
    pub version: Option<i32>,
    /// `toolbox_binding.position` of the attachment that won.
    pub position: i32,
    /// `skill_version.body`, inlined verbatim; empty when `version` is `None`.
    pub body: String,
    /// The level of the attachment that won.
    pub level: BindingLevel,
    /// The winning attachment's activation, which [`select`] reads.
    pub activation: Activation,
    /// The winning attachment's globs, matched by `select` against `StepFiles`, MOD-9 D111.
    pub globs: Vec<String>,
}

impl BoundSkill {
    /// `R-SKL-2` as amended (ANA-22 §6 item 3): per `skill_id`, the candidate at the **most
    /// specific** level wins (phase over project over global) with its own pin, position and
    /// activation; the result is ordered by `(position, name bytes)`; and **each skill appears
    /// exactly once**.
    ///
    /// That last clause is the dedup OpenHands had to add after a reviewer asked "whether the
    /// microagent prompt would be included twice"
    /// (<https://github.com/OpenHands/OpenHands/pull/7516>).
    ///
    /// Pure, and the single definition of the order: every backend's reader and the assembler call
    /// this rather than each sorting its own way, because the skills section is protected from
    /// trimming and its bytes land in the prompt digest.
    ///
    /// Two candidates of one skill at one level cannot come from a store — `UNIQUE NULLS NOT
    /// DISTINCT (skill_id, project_id, phase_id)` and one project and at most one phase per read —
    /// but the assembler re-collapses a caller's list, so the tie is defined: the first in input
    /// order wins.
    #[must_use]
    pub fn collapse(mut skills: Vec<Self>) -> Vec<Self> {
        // Most specific first. `sort_by_key` is stable, so equal levels keep their input order.
        skills.sort_by_key(|skill| core::cmp::Reverse(skill.level));
        let mut resolved: Vec<Self> = Vec::with_capacity(skills.len());
        for skill in skills {
            if !resolved.iter().any(|kept| kept.skill_id == skill.skill_id) {
                resolved.push(skill);
            }
        }
        // `str`'s own `Ord` is byte order, and `as_bytes` says so where a reader would otherwise
        // have to remember it: Postgres would order these by collation.
        resolved.sort_by(|a, b| {
            a.position
                .cmp(&b.position)
                .then_with(|| a.name.as_bytes().cmp(b.name.as_bytes()))
        });
        resolved
    }
}

/// One step's candidates from its attachment rows (plan D39): each row, paired with its joined
/// `skill.name`, becomes a [`BoundSkill`] at its own level with the version its own pin puts in
/// force, and [`BoundSkill::collapse`] keeps the most specific per skill.
///
/// `rows` are every attachment that applies to the step — the global ones, the project's, and the
/// phase's — and `versions` may hold any skill's rows, as [`Binding::version_in_force`]
/// allows. **The winner is picked by level before its version is looked at**: a winning pin that
/// names no version yields `version: None` rather than the broader attachment's body (OQ-9). Both
/// stores call this, so "which attachment wins" has one definition. A row whose `target` is not a
/// skill is not a skill candidate and is skipped.
#[must_use]
pub fn resolve(rows: Vec<(Binding, String)>, versions: &[SkillVersion]) -> Vec<BoundSkill> {
    let candidates = rows
        .into_iter()
        .filter_map(|(binding, name)| {
            let BindingRef::Skill(skill_id) = binding.target else {
                return None;
            };
            let in_force = binding.version_in_force(versions);
            Some(BoundSkill {
                skill_id,
                name,
                version: in_force.map(|version| version.version),
                position: binding.position,
                body: in_force
                    .map(|version| version.body.clone())
                    .unwrap_or_default(),
                level: binding.level(),
                activation: binding.activation,
                globs: binding.globs,
            })
        })
        .collect();
    BoundSkill::collapse(candidates)
}

/// One record a toolbox kind without pins or positions resolved to (MOD-127 M3 D6): the winning
/// attachment's record, level and activation, borrowed from the candidates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MostSpecific<'a, T> {
    /// The record the winning attachment names.
    pub record: &'a T,
    /// The level of the attachment that won.
    pub level: BindingLevel,
    /// The winning attachment's activation.
    pub activation: Activation,
    /// Whether the record applies: `activation` is not `off`.
    pub active: bool,
}

/// The resolution rule of every toolbox kind without pins or positions (MCP servers, commands, env
/// presets: MOD-127 M2 D5, M3 D6): per record (`id_of`), the candidate at the **most specific**
/// level wins whole, with its own activation; an `off` winner hides the record and is returned
/// inactive; the result is ordered by `name_of` bytes.
///
/// A candidate is `(record, level, activation)`. Two candidates of one record at one level cannot
/// come from a store (the binding key is unique), but a caller's list is re-collapsed, so the tie
/// is defined: the first in input order wins. `BoundSkill::collapse` is the skill's own rule.
#[must_use]
pub fn resolve_most_specific<'a, T, I: PartialEq>(
    candidates: impl IntoIterator<Item = (&'a T, BindingLevel, Activation)>,
    id_of: impl Fn(&'a T) -> I,
    name_of: impl Fn(&'a T) -> &'a str,
) -> Vec<MostSpecific<'a, T>> {
    let mut ordered: Vec<(&'a T, BindingLevel, Activation)> = candidates.into_iter().collect();
    // Most specific first; `sort_by_key` is stable, so equal levels keep their input order.
    ordered.sort_by_key(|&(_, level, _)| core::cmp::Reverse(level));
    let mut resolved: Vec<(I, MostSpecific<'a, T>)> = Vec::with_capacity(ordered.len());
    for (record, level, activation) in ordered {
        let id = id_of(record);
        if resolved.iter().any(|(kept, _)| *kept == id) {
            continue;
        }
        resolved.push((
            id,
            MostSpecific {
                record,
                level,
                activation,
                active: activation != Activation::Off,
            },
        ));
    }
    let mut resolved: Vec<MostSpecific<'a, T>> =
        resolved.into_iter().map(|(_, winner)| winner).collect();
    // `str`'s own `Ord` is byte order; Postgres would order these by collation.
    resolved.sort_by(|a, b| {
        name_of(a.record)
            .as_bytes()
            .cmp(name_of(b.record).as_bytes())
    });
    resolved
}

/// Why a candidate did or did not render (plan D40, ANA-22 §6 item 8). Serialised snake_case into
/// `trim_record.skill_choices[].reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceReason {
    /// `activation = always`: rendered. Active; `Matched` is the other active reason.
    Always,
    /// `activation = off` on the winning attachment.
    Off,
    /// `activation = glob` and no repo the globs can reach was listed for the step (MOD-9 D112).
    NoPath,
    /// The winning attachment's pin names no version, or the skill has none.
    MissingVersion,
    /// The template body places no `{{skills}}`, so nothing could render.
    NotPlaced,
    /// MOD-9 D109: `activation = glob` and a file of the step's set matched; the choice carries
    /// the file as `path`. Active, like `Always`.
    Matched,
    /// MOD-9 D109/D112: `activation = glob`, a repo the globs can reach was listed, and nothing in
    /// it matched (or the stored globs no longer compile, R-53).
    NoMatch,
}

impl ChoiceReason {
    /// The serde spelling: `always`, `off`, `no_path`, `missing_version`, `not_placed`, `matched`,
    /// `no_match`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Off => "off",
            Self::NoPath => "no_path",
            Self::MissingVersion => "missing_version",
            Self::NotPlaced => "not_placed",
            Self::Matched => "matched",
            Self::NoMatch => "no_match",
        }
    }
}

/// One candidate's line in `trim_record.skill_choices` (plan D42): what was attached, at which
/// level, and whether it rendered. `name` is the masked name — the assembler scrubs every
/// candidate before it selects (plan D43).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillChoice {
    /// `skill.id`.
    pub skill: SkillId,
    /// `skill.name`, masked.
    pub name: String,
    /// The version in force; `null` in the record when none is.
    pub version: Option<i32>,
    /// The winning attachment's level.
    pub level: BindingLevel,
    /// The winning attachment's activation.
    pub activation: Activation,
    /// Whether the skill rendered.
    pub active: bool,
    /// Why.
    pub reason: ChoiceReason,
    /// MOD-9 D109: `<repo>:<path>` of the file that woke a `matched` choice, masked like `name`;
    /// `None` for every other reason, and then absent from the JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// MOD-9 D110: one step's file set for `glob` matching (ANA-22 §5.4 F2): per repo slug, the
/// repo-relative paths, and which repos were reached (listed, even to zero files). Byte order
/// throughout (`str`'s `Ord`), so the first match never depends on walk order (D113).
/// `Default` reaches nothing, which is `no_path` for every `glob` winner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepFiles {
    /// Every reached repo, keyed by slug, and the paths inserted under it.
    repos: BTreeMap<String, BTreeSet<String>>,
}

impl StepFiles {
    /// Marks `repo` as listed, with no file added.
    pub fn reach(&mut self, repo: &str) {
        self.repos.entry(repo.to_owned()).or_default();
    }

    /// Adds `repo:path`, reaching `repo`.
    pub fn insert(&mut self, repo: &str, path: &str) {
        self.repos
            .entry(repo.to_owned())
            .or_default()
            .insert(path.to_owned());
    }

    /// Whether `repo` was reached.
    #[must_use]
    pub fn is_reached(&self, repo: &str) -> bool {
        self.repos.contains_key(repo)
    }

    /// Every reached repo and its paths, in repo byte order, paths in byte order.
    pub fn repos(&self) -> impl Iterator<Item = (&str, &BTreeSet<String>)> {
        self.repos
            .iter()
            .map(|(repo, paths)| (repo.as_str(), paths))
    }

    /// Keeps the `(repo, path)` pairs `keep` answers `true` for; a repo stays reached even when
    /// every path under it goes (MOD-9 D132).
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &str) -> bool) {
        for (repo, paths) in &mut self.repos {
            paths.retain(|path| keep(repo, path));
        }
    }

    /// Whether no repo was reached (MOD-9 D137).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.repos.is_empty()
    }
}

/// Plan D40, MOD-9 D111: decides every candidate, in order, for one step. Pure.
///
/// The rules, first match wins: a body that does not place `{{skills}}` (`placed == false`) makes
/// every candidate `not_placed`; `version: None` is `missing_version`; `Off` is `off`; `Always` is
/// `always`; a `Glob` whose stored globs no longer compile is `no_match` (R-53); a `Glob` matching
/// a file of `files` is `matched`, with the first match in `(repo bytes, path bytes)` order as
/// its `path` (D113); any other `Glob` is `no_match` when `files` reached a repo its globs can
/// match in (D112), else `no_path`. `always` and `matched` are the active outcomes. Returns the
/// active candidates in input order — which is collapse order, the render order — and one
/// [`SkillChoice`] per candidate in the same order.
#[must_use]
pub fn select(
    candidates: Vec<BoundSkill>,
    placed: bool,
    files: &StepFiles,
) -> (Vec<BoundSkill>, Vec<SkillChoice>) {
    let mut active = Vec::with_capacity(candidates.len());
    let mut choices = Vec::with_capacity(candidates.len());
    for skill in candidates {
        let (reason, path) = if !placed {
            (ChoiceReason::NotPlaced, None)
        } else if skill.version.is_none() {
            (ChoiceReason::MissingVersion, None)
        } else {
            match skill.activation {
                Activation::Off => (ChoiceReason::Off, None),
                Activation::Glob => glob_reason(&skill.globs, files),
                Activation::Always => (ChoiceReason::Always, None),
            }
        };
        let is_active = matches!(reason, ChoiceReason::Always | ChoiceReason::Matched);
        choices.push(SkillChoice {
            skill: skill.skill_id,
            name: skill.name.clone(),
            version: skill.version,
            level: skill.level,
            activation: skill.activation,
            active: is_active,
            reason,
            path,
        });
        if is_active {
            active.push(skill);
        }
    }
    (active, choices)
}

/// MOD-9 D111-D113: one `glob` winner's reason over the step's files, and the matched
/// `<repo>:<path>`. `files.repos()` is byte order, so the first hit is the deterministic one.
fn glob_reason(globs: &[String], files: &StepFiles) -> (ChoiceReason, Option<String>) {
    // MOD-9 D111 (R-53): globs stored before a refusal rule changed are a quiet `no_match`.
    let Ok(compiled) = SkillGlobs::compile(globs) else {
        return (ChoiceReason::NoMatch, None);
    };
    for (repo, paths) in files.repos() {
        if let Some(path) = compiled.first_match(repo, paths.iter().map(String::as_str)) {
            return (ChoiceReason::Matched, Some(format!("{repo}:{path}")));
        }
    }
    if files.repos().any(|(repo, _)| compiled.reaches(repo)) {
        (ChoiceReason::NoMatch, None)
    } else {
        (ChoiceReason::NoPath, None)
    }
}

/// MOD-9 D111: whether a walk could change any choice — the collapsed winners hold a `Glob`
/// with a version. `BoundSkill::collapse` first, so a project `glob` under a phase `off` is not one.
#[must_use]
pub fn needs_files(candidates: &[BoundSkill]) -> bool {
    BoundSkill::collapse(candidates.to_vec())
        .iter()
        .any(|skill| skill.activation == Activation::Glob && skill.version.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{ItemKindId, WorkspaceId};

    fn at() -> DateTime<Utc> {
        DateTime::from_timestamp(1_788_393_600, 0).expect("a valid timestamp")
    }

    /// One resolved candidate, as a backend hands it to [`BoundSkill::collapse`]: `Always`, with a
    /// version and no globs.
    fn bound(
        skill_id: SkillId,
        name: &str,
        version: i32,
        position: i32,
        level: BindingLevel,
    ) -> BoundSkill {
        BoundSkill {
            skill_id,
            name: name.to_owned(),
            version: Some(version),
            position,
            body: format!("# {name} v{version}"),
            level,
            activation: Activation::Always,
            globs: Vec::new(),
        }
    }

    /// MOD-9 D111: a project-level `glob` candidate with a version.
    fn glob(name: &str, globs: &[&str]) -> BoundSkill {
        BoundSkill {
            activation: Activation::Glob,
            globs: globs.iter().map(|&glob| glob.to_owned()).collect(),
            ..bound(SkillId::new(), name, 1, 0, BindingLevel::Project)
        }
    }

    /// MOD-9 D110: a step's file set holding each `(repo, path)`, in the order given.
    fn files(entries: &[(&str, &str)]) -> StepFiles {
        let mut files = StepFiles::default();
        for &(repo, path) in entries {
            files.insert(repo, path);
        }
        files
    }

    fn binding(skill_id: SkillId, pinned_version: Option<i32>) -> Binding {
        Binding {
            id: SkillBindingId::new(),
            target: BindingRef::Skill(skill_id),
            workspace_id: None,
            project_id: Some(ProjectId::new()),
            item_kind_id: None,
            phase_id: None,
            pinned_version,
            position: 0,
            activation: Activation::Always,
            globs: Vec::new(),
            languages: Vec::new(),
            updated_at: at(),
        }
    }

    /// One attachment row as a store hands it to [`resolve`]: the binding and its joined name.
    fn attach(
        skill_id: SkillId,
        name: &str,
        keys: (Option<ProjectId>, Option<PhaseId>),
        pinned_version: Option<i32>,
        position: i32,
        activation: Activation,
    ) -> (Binding, String) {
        let (project_id, phase_id) = keys;
        let globs = if activation == Activation::Glob {
            vec!["**/*.rs".to_owned()]
        } else {
            Vec::new()
        };
        (
            Binding {
                id: SkillBindingId::new(),
                target: BindingRef::Skill(skill_id),
                workspace_id: None,
                project_id,
                item_kind_id: None,
                phase_id,
                pinned_version,
                position,
                activation,
                globs,
                languages: Vec::new(),
                updated_at: at(),
            },
            name.to_owned(),
        )
    }

    /// One attachment row at the level `key` names, `Always`, unpinned, at position 0.
    fn attach_at(key: BindingKey, name: &str) -> (Binding, String) {
        let BindingRef::Skill(skill) = key.target else {
            panic!("a skill key");
        };
        let (mut row, name) = attach(
            skill,
            name,
            (key.project, key.phase),
            None,
            0,
            Activation::Always,
        );
        row.workspace_id = key.workspace;
        row.item_kind_id = key.item_kind;
        (row, name)
    }

    fn version(skill_id: SkillId, version: i32) -> SkillVersion {
        SkillVersion {
            skill_id,
            version,
            body: format!("v{version}"),
            source: serde_json::json!({}),
            created_by: UserId::new(),
            created_at: at(),
        }
    }

    /// §4.2's dedup: a skill bound at both project and phase level appears **once**, at the phase
    /// binding's version and position. This is the bug OpenHands had to fix after a reviewer asked
    /// whether a microagent prompt would be included twice
    /// (<https://github.com/OpenHands/OpenHands/pull/7516>).
    #[test]
    fn phase_overrides_project_once() {
        let rust_style = SkillId::new();
        let tests = SkillId::new();
        let project = vec![
            bound(rust_style, "rust-style", 1, 0, BindingLevel::Project),
            bound(tests, "tests", 2, 1, BindingLevel::Project),
        ];
        let phase = vec![bound(rust_style, "rust-style", 3, 5, BindingLevel::Phase)];

        let resolved = BoundSkill::collapse([project, phase].concat());

        assert_eq!(
            resolved.iter().filter(|s| s.skill_id == rust_style).count(),
            1,
            "a skill bound at both levels is rendered exactly once"
        );
        assert_eq!(
            resolved,
            vec![
                bound(tests, "tests", 2, 1, BindingLevel::Project),
                bound(rust_style, "rust-style", 3, 5, BindingLevel::Phase),
            ],
            "the phase binding's version and position are the ones in force"
        );
    }

    /// Ties on `toolbox_binding.position` break on `skill.name` **byte** order, not locale order:
    /// an ICU collation would read these as `apple`, `Ångström`, `Zebra`.
    #[test]
    fn equal_positions_break_on_name_bytes() {
        let project = vec![
            bound(SkillId::new(), "apple", 1, 0, BindingLevel::Project),
            bound(SkillId::new(), "Ångström", 1, 0, BindingLevel::Project),
            bound(SkillId::new(), "Zebra", 1, 0, BindingLevel::Project),
        ];

        let names: Vec<String> = BoundSkill::collapse(project)
            .into_iter()
            .map(|s| s.name)
            .collect();

        assert_eq!(names, vec!["Zebra", "apple", "Ångström"]);
    }

    /// `pinned_version` when set, otherwise the highest `skill_version.version` (§4.2). A pin that
    /// names no row resolves to nothing rather than silently falling back to the latest, which
    /// would render a body the binding did not ask for.
    #[test]
    fn pinned_version_wins_over_latest() {
        let skill_id = SkillId::new();
        let other = SkillId::new();
        let versions = vec![
            version(skill_id, 1),
            version(skill_id, 3),
            version(skill_id, 2),
            version(other, 9),
        ];

        assert_eq!(
            binding(skill_id, Some(2))
                .version_in_force(&versions)
                .map(|v| v.version),
            Some(2),
            "the pin wins"
        );
        assert_eq!(
            binding(skill_id, None)
                .version_in_force(&versions)
                .map(|v| v.version),
            Some(3),
            "no pin follows the latest"
        );
        assert_eq!(
            binding(skill_id, Some(7)).version_in_force(&versions),
            None,
            "a pin naming no row resolves to nothing"
        );
        assert_eq!(
            binding(SkillId::new(), None).version_in_force(&versions),
            None,
            "another skill's rows are not this skill's versions"
        );
    }

    /// ANA-22 §6 item 3: phase over project over global, each level with its own pin and
    /// position. Dropping the most specific row hands the skill to the next level down.
    #[test]
    fn phase_beats_project_beats_global() {
        let skill = SkillId::new();
        let project = ProjectId::new();
        let phase = PhaseId::new();
        let versions: Vec<SkillVersion> = (1..=3).map(|n| version(skill, n)).collect();
        let global_row = attach(skill, "house", (None, None), Some(1), 7, Activation::Always);
        let project_row = attach(
            skill,
            "house",
            (Some(project), None),
            Some(2),
            5,
            Activation::Always,
        );
        let phase_row = attach(
            skill,
            "house",
            (Some(project), Some(phase)),
            Some(3),
            2,
            Activation::Always,
        );
        let summary = |rows: Vec<(Binding, String)>| {
            resolve(rows, &versions)
                .into_iter()
                .map(|s| (s.level, s.version, s.position, s.body))
                .collect::<Vec<_>>()
        };

        assert_eq!(
            summary(vec![
                global_row.clone(),
                project_row.clone(),
                phase_row.clone()
            ]),
            vec![(BindingLevel::Phase, Some(3), 2, "v3".to_owned())],
            "the phase attachment wins, with its own pin and position"
        );
        assert_eq!(
            summary(vec![phase_row, global_row.clone(), project_row.clone()]),
            vec![(BindingLevel::Phase, Some(3), 2, "v3".to_owned())],
            "input order does not pick the winner; the level does"
        );
        assert_eq!(
            summary(vec![global_row.clone(), project_row]),
            vec![(BindingLevel::Project, Some(2), 5, "v2".to_owned())],
            "without a phase row the project attachment wins"
        );
        assert_eq!(
            summary(vec![global_row]),
            vec![(BindingLevel::Global, Some(1), 7, "v1".to_owned())],
            "without either, the global attachment stands"
        );
    }

    /// ANA-22 §6 item 4: a narrower `off` wins like any other attachment, so the skill is out of
    /// the step even though a broader level would have rendered it.
    #[test]
    fn off_at_a_narrower_level_wins_and_keeps_the_skill_out_of_broader_levels() {
        let skill = SkillId::new();
        let project = ProjectId::new();
        let versions = vec![version(skill, 1)];
        let candidates = resolve(
            vec![
                attach(skill, "house", (None, None), None, 0, Activation::Always),
                attach(
                    skill,
                    "house",
                    (Some(project), None),
                    None,
                    0,
                    Activation::Off,
                ),
            ],
            &versions,
        );
        assert_eq!(candidates.len(), 1, "one candidate per skill");
        assert_eq!(
            (candidates[0].level, candidates[0].activation),
            (BindingLevel::Project, Activation::Off),
            "the project's off wins over the global always"
        );

        let (active, choices) = select(candidates, true, &StepFiles::default());
        assert!(active.is_empty(), "an off winner renders nothing");
        assert_eq!(
            choices
                .iter()
                .map(|c| (c.active, c.reason, c.level))
                .collect::<Vec<_>>(),
            vec![(false, ChoiceReason::Off, BindingLevel::Project)],
            "and is recorded off, at the level that switched it off"
        );
    }

    /// OQ-9 (plan D39): the winner is chosen by level first; a winning pin that names no version
    /// yields `version: None`, never the broader attachment's body.
    #[test]
    fn a_missing_pin_on_the_winner_does_not_fall_back() {
        let skill = SkillId::new();
        let project = ProjectId::new();
        let phase = PhaseId::new();
        let versions = vec![version(skill, 1)];
        let resolved = resolve(
            vec![
                attach(
                    skill,
                    "house",
                    (Some(project), None),
                    Some(1),
                    0,
                    Activation::Always,
                ),
                attach(
                    skill,
                    "house",
                    (Some(project), Some(phase)),
                    Some(7),
                    4,
                    Activation::Always,
                ),
            ],
            &versions,
        );
        assert_eq!(
            resolved
                .iter()
                .map(|s| (s.level, s.version, s.body.as_str(), s.position))
                .collect::<Vec<_>>(),
            vec![(BindingLevel::Phase, None, "", 4)],
            "the phase attachment wins with no version, not the project's v1"
        );
    }

    /// Global rows order like any other: `(position, name bytes)`, a negative position first.
    #[test]
    fn global_rows_order_by_position_then_name_bytes() {
        let ids: Vec<SkillId> = (0..4).map(|_| SkillId::new()).collect();
        let versions: Vec<SkillVersion> = ids.iter().map(|id| version(*id, 1)).collect();
        let rows = vec![
            attach(ids[0], "apple", (None, None), None, 0, Activation::Always),
            attach(
                ids[1],
                "Ångström",
                (None, None),
                None,
                0,
                Activation::Always,
            ),
            attach(ids[2], "Zebra", (None, None), None, 0, Activation::Always),
            attach(ids[3], "last", (None, None), None, -1, Activation::Always),
        ];
        let names: Vec<String> = resolve(rows, &versions)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, vec!["last", "Zebra", "apple", "Ångström"]);
    }

    /// `level` reads the two nullable keys; the row the check constraint refuses reads `Global`,
    /// as `PgStore`'s `WHERE b.project_id IS NULL` would.
    #[test]
    fn level_of_a_binding_follows_its_nullable_keys() {
        let level = |project_id: Option<ProjectId>, phase_id: Option<PhaseId>| {
            Binding {
                project_id,
                phase_id,
                ..binding(SkillId::new(), None)
            }
            .level()
        };
        let project = Some(ProjectId::new());
        let phase = Some(PhaseId::new());
        assert_eq!(level(None, None), BindingLevel::Global);
        assert_eq!(level(project, None), BindingLevel::Project);
        assert_eq!(level(project, phase), BindingLevel::Phase);
        assert_eq!(
            level(None, phase),
            BindingLevel::Global,
            "a phase row with no project is refused by toolbox_binding_phase_needs_project; were \
             one read, it is global"
        );
    }

    /// Plan D40: `not_placed` first, then `missing_version`, then the activation.
    #[test]
    fn select_applies_its_rules_in_order() {
        let with = |name: &str, activation: Activation, version: Option<i32>| BoundSkill {
            activation,
            version,
            ..bound(SkillId::new(), name, 1, 0, BindingLevel::Project)
        };
        let candidates = vec![
            with("a", Activation::Always, Some(1)),
            with("b", Activation::Off, Some(1)),
            with("c", Activation::Glob, Some(1)),
            with("d", Activation::Always, None),
        ];

        let (active, choices) = select(candidates.clone(), true, &StepFiles::default());
        assert_eq!(
            choices.iter().map(|c| c.reason).collect::<Vec<_>>(),
            vec![
                ChoiceReason::Always,
                ChoiceReason::Off,
                ChoiceReason::NoPath,
                ChoiceReason::MissingVersion,
            ]
        );
        assert_eq!(
            choices.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "c", "d"],
            "one choice per candidate, in input order"
        );
        assert_eq!(
            choices.iter().map(|c| c.active).collect::<Vec<_>>(),
            vec![true, false, false, false]
        );
        assert_eq!(active, vec![candidates[0].clone()], "only `always` renders");

        let (active, choices) = select(candidates, false, &StepFiles::default());
        assert!(active.is_empty(), "nothing renders where nothing is placed");
        assert!(
            choices
                .iter()
                .all(|c| c.reason == ChoiceReason::NotPlaced && !c.active),
            "every candidate is not_placed: {choices:?}"
        );

        // MOD-9 D111: a matching file never beats `not_placed`, `missing_version` or `off`.
        let rust = files(&[("htui", "src/lib.rs")]);
        let versionless = BoundSkill {
            version: None,
            ..glob("e", &["**/*.rs"])
        };
        let (_, choices) = select(vec![versionless], true, &rust);
        assert_eq!(choices[0].reason, ChoiceReason::MissingVersion);
        assert_eq!(choices[0].path, None);
        let (active, choices) = select(vec![glob("f", &["**/*.rs"])], false, &rust);
        assert!(active.is_empty());
        assert_eq!(choices[0].reason, ChoiceReason::NotPlaced);
        let off = BoundSkill {
            activation: Activation::Off,
            ..glob("g", &["**/*.rs"])
        };
        let (active, choices) = select(vec![off], true, &rust);
        assert!(active.is_empty());
        assert_eq!(choices[0].reason, ChoiceReason::Off);
        assert_eq!(choices[0].path, None);
    }

    /// MOD-9 D109/D111: a `glob` winner whose globs match a file of the step's set is `matched`,
    /// active, and names the file.
    #[test]
    fn select_matches_a_glob_against_the_step_files() {
        let candidate = glob("g", &["**/*.rs"]);
        let (active, choices) = select(
            vec![candidate.clone()],
            true,
            &files(&[("htui", "src/lib.rs")]),
        );
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].reason, ChoiceReason::Matched);
        assert!(choices[0].active, "matched is active");
        assert_eq!(choices[0].path.as_deref(), Some("htui:src/lib.rs"));
        assert_eq!(active, vec![candidate], "a matched skill renders");
    }

    /// MOD-9 D113: the recorded path is the first in `(repo bytes, path bytes)` order, never the
    /// order the files arrived in.
    #[test]
    fn the_first_match_is_the_first_in_repo_then_path_byte_order() {
        let candidate = glob("g", &["**/*.rs"]);
        let set = files(&[("htui", "a/x.rs"), ("htui", "a.rs"), ("api", "z.rs")]);
        let (_, choices) = select(vec![candidate.clone()], true, &set);
        assert_eq!(
            choices[0].path.as_deref(),
            Some("api:z.rs"),
            "`api` sorts before `htui`"
        );
        let set = files(&[("htui", "a/x.rs"), ("htui", "a.rs")]);
        let (_, choices) = select(vec![candidate], true, &set);
        assert_eq!(
            choices[0].path.as_deref(),
            Some("htui:a.rs"),
            "`.` (0x2E) sorts before `/` (0x2F), whatever the walk's order"
        );
    }

    /// MOD-9 D112: a reached repo the globs can match in, with nothing matching — even with no file
    /// at all — is `no_match`.
    #[test]
    fn a_glob_over_a_reached_repo_with_no_match_records_no_match() {
        let candidate = glob("g", &["**/*.rs"]);
        let (active, choices) = select(
            vec![candidate.clone()],
            true,
            &files(&[("htui", "README.md")]),
        );
        assert!(active.is_empty());
        assert_eq!(choices[0].reason, ChoiceReason::NoMatch);
        assert!(!choices[0].active);
        assert_eq!(choices[0].path, None);

        let mut reached = StepFiles::default();
        reached.reach("htui");
        let (_, choices) = select(vec![candidate], true, &reached);
        assert_eq!(
            choices[0].reason,
            ChoiceReason::NoMatch,
            "a repo listed to zero files is still reached"
        );
    }

    /// MOD-9 D112: no reached repo the globs can match in is `no_path`.
    #[test]
    fn a_glob_reaching_no_listed_repo_records_no_path() {
        let (_, choices) = select(vec![glob("g", &["**/*.rs"])], true, &StepFiles::default());
        assert_eq!(choices[0].reason, ChoiceReason::NoPath);
        let (_, choices) = select(
            vec![glob("g", &["web:**/*.ts"])],
            true,
            &files(&[("htui", "a.ts")]),
        );
        assert_eq!(
            choices[0].reason,
            ChoiceReason::NoPath,
            "`web:` cannot match in `htui`, the only repo listed"
        );
        assert_eq!(choices[0].path, None);
    }

    /// MOD-9 D111 (R-53): stored globs that no longer compile are `no_match`, checked before reach.
    #[test]
    fn a_glob_that_does_not_compile_records_no_match() {
        let (active, choices) = select(vec![glob("g", &["[a"])], true, &StepFiles::default());
        assert!(active.is_empty());
        assert_eq!(choices[0].reason, ChoiceReason::NoMatch);
        assert_eq!(choices[0].path, None);
    }

    /// MOD-9 D111: only a collapsed `glob` winner with a version needs the step's files.
    #[test]
    fn needs_files_sees_only_a_glob_winner_with_a_version() {
        let project = glob("g", &["**/*.rs"]);
        let phase_off = BoundSkill {
            level: BindingLevel::Phase,
            activation: Activation::Off,
            ..project.clone()
        };
        assert!(
            !needs_files(&[project.clone(), phase_off]),
            "a narrower `off` hides the project `glob`"
        );
        let versionless = BoundSkill {
            version: None,
            ..project.clone()
        };
        assert!(!needs_files(&[versionless]));
        assert!(!needs_files(&[bound(
            SkillId::new(),
            "a",
            1,
            0,
            BindingLevel::Project
        )]));
        assert!(needs_files(&[project]));
    }

    /// Plan D55: the record's keys, and the snake_case spellings of the two plain enums.
    #[test]
    fn choices_serialize_their_documented_keys() {
        let choice = SkillChoice {
            skill: SkillId::new(),
            name: "house".to_owned(),
            version: None,
            level: BindingLevel::Phase,
            activation: Activation::Glob,
            active: false,
            reason: ChoiceReason::MissingVersion,
            path: None,
        };
        let value = serde_json::to_value(&choice).expect("a choice serialises");
        let keys: BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "skill",
                "name",
                "version",
                "level",
                "activation",
                "active",
                "reason"
            ]
            .into_iter()
            .collect(),
        );
        assert_eq!(value["reason"], serde_json::json!("missing_version"));
        assert_eq!(value["level"], serde_json::json!("phase"));
        assert_eq!(value["activation"], serde_json::json!("glob"));
        assert_eq!(value["version"], serde_json::Value::Null);
        for reason in [
            ChoiceReason::Always,
            ChoiceReason::Off,
            ChoiceReason::NoPath,
            ChoiceReason::MissingVersion,
            ChoiceReason::NotPlaced,
            ChoiceReason::Matched,
            ChoiceReason::NoMatch,
        ] {
            assert_eq!(
                serde_json::to_value(reason).expect("a reason serialises"),
                serde_json::json!(reason.as_str()),
                "as_str is the serde spelling"
            );
        }
        for (level, spelling) in [
            (BindingLevel::Global, "global"),
            (BindingLevel::Workspace, "workspace"),
            (BindingLevel::Project, "project"),
            (BindingLevel::ItemKind, "item_kind"),
            (BindingLevel::Phase, "phase"),
        ] {
            assert_eq!(
                serde_json::to_value(level).expect("a level serialises"),
                serde_json::json!(level.as_str()),
                "as_str is the serde spelling"
            );
            assert_eq!(level.as_str(), spelling);
            assert_eq!(
                serde_json::from_value::<BindingLevel>(serde_json::json!(spelling))
                    .expect("a level reads back"),
                level
            );
        }
        assert!(
            BindingLevel::Global < BindingLevel::Project
                && BindingLevel::Project < BindingLevel::Phase
        );

        // MOD-9 D109: a matched choice adds `path`, last; a v 2 choice reads back with none.
        let matched = SkillChoice {
            version: Some(1),
            active: true,
            reason: ChoiceReason::Matched,
            path: Some("htui:src/lib.rs".to_owned()),
            ..choice.clone()
        };
        let value = serde_json::to_value(&matched).expect("a matched choice serialises");
        let object = value.as_object().expect("an object");
        assert_eq!(object.len(), 8, "the seven keys plus `path`");
        assert_eq!(value["path"], serde_json::json!("htui:src/lib.rs"));
        assert_eq!(value["reason"], serde_json::json!("matched"));
        let v2 = serde_json::to_value(&choice).expect("a choice serialises");
        let read: SkillChoice = serde_json::from_value(v2).expect("a v 2 choice reads back");
        assert_eq!(read.path, None);
        assert_eq!(read, choice);
    }

    /// D71: the Agent Skills rule, byte for byte; the demo names pass.
    #[test]
    fn skill_names_follow_the_agent_skills_rule() {
        for name in ["rust-style", "tests", "a", "a1-b2", &"a".repeat(64)] {
            assert!(validate_name(name), "`{name}` may be stored");
        }
        for name in [
            "",
            &"a".repeat(65),
            "Rust",
            "-a",
            "a-",
            "a--b",
            "a_b",
            "a b",
            "ä",
        ] {
            assert!(!validate_name(name), "`{name}` is refused");
        }
    }

    /// D80's copy reads a stored row back as a key and an attachment; nothing is lost.
    #[test]
    fn a_key_and_an_attachment_copy_a_row() {
        let project = ProjectId::new();
        let phase = PhaseId::new();
        let row = Binding {
            project_id: Some(project),
            phase_id: Some(phase),
            pinned_version: Some(2),
            position: 3,
            activation: Activation::Glob,
            globs: vec!["htui:src/**".to_owned(), "**/*.rs".to_owned()],
            languages: vec!["rust".to_owned()],
            ..binding(SkillId::new(), None)
        };

        let key = BindingKey::of(&row);
        assert_eq!(
            key,
            BindingKey {
                target: row.target,
                workspace: None,
                project: Some(project),
                item_kind: None,
                phase: Some(phase),
            }
        );
        assert_eq!(key.level(), BindingLevel::Phase);
        assert_eq!(key.level(), row.level(), "one rule for both");
        assert_eq!(
            BindingKey { phase: None, ..key }.level(),
            BindingLevel::Project
        );
        assert_eq!(
            BindingKey {
                project: None,
                phase: None,
                ..key
            }
            .level(),
            BindingLevel::Global
        );

        // The two new keys are copied too.
        let workspace = WorkspaceId::new();
        let kind = ItemKindId::new();
        let row = Binding {
            workspace_id: Some(workspace),
            project_id: None,
            item_kind_id: None,
            phase_id: None,
            ..row
        };
        assert_eq!(
            BindingKey::of(&row),
            BindingKey::workspace(row.target, workspace)
        );
        assert_eq!(BindingKey::of(&row).level(), BindingLevel::Workspace);
        let row = Binding {
            workspace_id: None,
            project_id: Some(project),
            item_kind_id: Some(kind),
            ..row
        };
        let key = BindingKey::of(&row);
        assert_eq!(key, BindingKey::item_kind(row.target, project, kind));
        assert_eq!(key.item_kind, Some(kind));
        assert_eq!(key.level(), row.level(), "one rule for both");
        assert_eq!(key.level(), BindingLevel::ItemKind);

        assert_eq!(
            Attachment::of(&row),
            Attachment {
                pinned_version: Some(2),
                position: 3,
                activation: Activation::Glob,
                globs: row.globs.clone(),
                languages: row.languages.clone(),
            }
        );
    }

    /// D1: declaration order is specificity, five levels.
    #[test]
    fn five_levels_order_by_specificity() {
        let ascending = [
            BindingLevel::Global,
            BindingLevel::Workspace,
            BindingLevel::Project,
            BindingLevel::ItemKind,
            BindingLevel::Phase,
        ];
        for pair in ascending.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{:?} is broader than {:?}",
                pair[0],
                pair[1]
            );
        }
        let mut shuffled = [
            ascending[3],
            ascending[0],
            ascending[4],
            ascending[2],
            ascending[1],
        ];
        shuffled.sort();
        assert_eq!(shuffled, ascending);
    }

    /// D2: the level is derived from the four nullable keys.
    #[test]
    fn level_of_a_key_follows_d2_shapes() {
        let skill = SkillId::new();
        let workspace = WorkspaceId::new();
        let project = ProjectId::new();
        let kind = ItemKindId::new();
        let phase = PhaseId::new();
        assert_eq!(BindingKey::global(skill).level(), BindingLevel::Global);
        assert_eq!(
            BindingKey::workspace(skill, workspace).level(),
            BindingLevel::Workspace
        );
        assert_eq!(
            BindingKey::project(skill, project).level(),
            BindingLevel::Project
        );
        assert_eq!(
            BindingKey::item_kind(skill, project, kind).level(),
            BindingLevel::ItemKind
        );
        assert_eq!(
            BindingKey::phase(skill, project, phase).level(),
            BindingLevel::Phase
        );
        let key = BindingKey::global(skill);
        assert_eq!(
            (key.workspace, key.project, key.item_kind, key.phase),
            (None, None, None, None)
        );
        let key = BindingKey::item_kind(skill, project, kind);
        assert_eq!(
            (key.workspace, key.project, key.item_kind, key.phase),
            (None, Some(project), Some(kind), None)
        );

        // Shapes outside D2 report the narrowest level the keys imply (T2 refuses them).
        let odd = BindingKey::project(skill, project);
        assert_eq!(
            BindingKey {
                workspace: Some(workspace),
                ..odd
            }
            .level(),
            BindingLevel::Project,
            "a workspace beside a project reads as the project"
        );
        assert_eq!(
            BindingKey {
                item_kind: Some(kind),
                phase: Some(phase),
                ..odd
            }
            .level(),
            BindingLevel::Phase,
            "an item kind beside a phase reads as the phase"
        );
        assert_eq!(
            BindingKey {
                item_kind: Some(kind),
                ..BindingKey::global(skill)
            }
            .level(),
            BindingLevel::Global,
            "an item kind with no project reads as global, like a phase with none"
        );
    }

    /// D1: a workspace row beats global and loses to project.
    #[test]
    fn workspace_loses_to_project_and_wins_over_global() {
        let skill = SkillId::new();
        let workspace = WorkspaceId::new();
        let project = ProjectId::new();
        let versions: Vec<SkillVersion> = (1..=3).map(|n| version(skill, n)).collect();
        let global = {
            let mut row = attach_at(BindingKey::global(skill), "house");
            row.0.pinned_version = Some(1);
            row
        };
        let ws = {
            let mut row = attach_at(BindingKey::workspace(skill, workspace), "house");
            row.0.pinned_version = Some(2);
            row
        };
        let proj = {
            let mut row = attach_at(BindingKey::project(skill, project), "house");
            row.0.pinned_version = Some(3);
            row
        };
        let winner = |rows: Vec<(Binding, String)>| {
            resolve(rows, &versions)
                .into_iter()
                .map(|s| (s.level, s.version))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            winner(vec![global.clone(), ws.clone()]),
            vec![(BindingLevel::Workspace, Some(2))]
        );
        assert_eq!(
            winner(vec![proj.clone(), ws.clone(), global.clone()]),
            vec![(BindingLevel::Project, Some(3))]
        );
        assert_eq!(winner(vec![global]), vec![(BindingLevel::Global, Some(1))]);
    }

    /// D1: an item-kind row beats project and loses to phase.
    #[test]
    fn item_kind_beats_project_and_loses_to_phase() {
        let skill = SkillId::new();
        let project = ProjectId::new();
        let kind = ItemKindId::new();
        let phase = PhaseId::new();
        let versions: Vec<SkillVersion> = (1..=3).map(|n| version(skill, n)).collect();
        let pinned = |key: BindingKey, pin: i32| {
            let mut row = attach_at(key, "house");
            row.0.pinned_version = Some(pin);
            row
        };
        let proj = pinned(BindingKey::project(skill, project), 1);
        let item_kind = pinned(BindingKey::item_kind(skill, project, kind), 2);
        let phased = pinned(BindingKey::phase(skill, project, phase), 3);
        let winner = |rows: Vec<(Binding, String)>| {
            resolve(rows, &versions)
                .into_iter()
                .map(|s| (s.level, s.version))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            winner(vec![proj.clone(), item_kind.clone()]),
            vec![(BindingLevel::ItemKind, Some(2))]
        );
        assert_eq!(
            winner(vec![phased.clone(), item_kind, proj]),
            vec![(BindingLevel::Phase, Some(3))]
        );
    }

    /// ANA-22 §6 item 4 at the new level: an item-kind `off` hides the project's attachment.
    #[test]
    fn off_at_item_kind_hides_a_project_attachment() {
        let skill = SkillId::new();
        let project = ProjectId::new();
        let kind = ItemKindId::new();
        let versions = vec![version(skill, 1)];
        let mut off = attach_at(BindingKey::item_kind(skill, project, kind), "house");
        off.0.activation = Activation::Off;
        let candidates = resolve(
            vec![attach_at(BindingKey::project(skill, project), "house"), off],
            &versions,
        );
        assert_eq!(
            candidates
                .iter()
                .map(|c| (c.level, c.activation))
                .collect::<Vec<_>>(),
            vec![(BindingLevel::ItemKind, Activation::Off)]
        );
        let (active, choices) = select(candidates, true, &StepFiles::default());
        assert!(active.is_empty(), "an off winner renders nothing");
        assert_eq!(
            choices
                .iter()
                .map(|c| (c.active, c.reason, c.level))
                .collect::<Vec<_>>(),
            vec![(false, ChoiceReason::Off, BindingLevel::ItemKind)]
        );
    }

    /// OQ-9 at the new level: a winning item-kind pin that names no version does not fall back to
    /// the project's body.
    #[test]
    fn an_item_kind_pin_that_names_no_version_does_not_fall_back() {
        let skill = SkillId::new();
        let project = ProjectId::new();
        let kind = ItemKindId::new();
        let versions = vec![version(skill, 1)];
        let mut project_row = attach_at(BindingKey::project(skill, project), "house");
        project_row.0.pinned_version = Some(1);
        let mut kind_row = attach_at(BindingKey::item_kind(skill, project, kind), "house");
        kind_row.0.pinned_version = Some(7);
        kind_row.0.position = 4;
        let resolved = resolve(vec![project_row, kind_row], &versions);
        assert_eq!(
            resolved
                .iter()
                .map(|s| (s.level, s.version, s.body.as_str(), s.position))
                .collect::<Vec<_>>(),
            vec![(BindingLevel::ItemKind, None, "", 4)]
        );
    }

    /// D5: the resolve scope's project helper leaves the other two keys empty.
    #[test]
    fn a_project_scope_names_no_workspace_and_no_item_kind() {
        let project = ProjectId::new();
        let phase = PhaseId::new();
        assert_eq!(
            ResolveScope::project(project, Some(phase)),
            ResolveScope {
                workspace: None,
                project,
                item_kind: None,
                phase: Some(phase),
            }
        );
        assert_eq!(ResolveScope::project(project, None).phase, None);
    }

    #[test]
    fn a_binding_ref_knows_its_kind() {
        let skill = SkillId::new();
        assert_eq!(BindingRef::Skill(skill).kind(), BindingKind::Skill);
        assert_eq!(BindingRef::from(skill), BindingRef::Skill(skill));
        assert_eq!(BindingKey::global(skill).target.kind(), BindingKind::Skill);
    }

    #[test]
    fn a_binding_kind_spells_itself_as_the_column_does() {
        for (kind, word) in [
            (BindingKind::Skill, "skill"),
            (BindingKind::McpServer, "mcp_server"),
            (BindingKind::Command, "command"),
            (BindingKind::EnvPreset, "env_preset"),
        ] {
            assert_eq!(kind.as_str(), word);
            assert_eq!(
                serde_json::to_string(&kind).expect("serialises"),
                format!("\"{word}\"")
            );
            assert_eq!(
                serde_json::from_str::<BindingKind>(&format!("\"{word}\"")).expect("parses"),
                kind
            );
        }
        assert!(serde_json::from_str::<BindingKind>("\"persona\"").is_err());
    }

    #[test]
    fn a_binding_ref_is_rebuilt_from_its_kind_and_ref_id_columns() {
        let skill = SkillId::new();
        let server = McpServerId::new();
        for target in [
            BindingRef::Skill(skill),
            BindingRef::McpServer(server),
            BindingRef::from(CommandId::new()),
            BindingRef::from(EnvPresetId::new()),
        ] {
            let kind: BindingKind = target.kind().as_str().parse().expect("parses");
            assert_eq!(BindingRef::from_parts(kind, target.as_uuid()), target);
        }
        assert_eq!(BindingRef::Skill(skill).as_uuid(), skill.as_uuid());
        assert_eq!(
            "persona".parse::<BindingKind>(),
            Err(crate::model::ParseEnumError {
                enum_name: "BindingKind",
                value: "persona".to_owned(),
            })
        );
    }

    #[test]
    fn a_binding_ref_serialises_tagged_by_kind() {
        let skill = SkillId::new();
        let json = serde_json::to_value(BindingRef::Skill(skill)).expect("serialises");
        assert_eq!(json, serde_json::json!({ "skill": skill }));
        let back: BindingRef = serde_json::from_value(json).expect("parses");
        assert_eq!(back, BindingRef::Skill(skill));
        let command = CommandId::new();
        let preset = EnvPresetId::new();
        assert_eq!(
            serde_json::to_value(BindingRef::Command(command)).expect("serialises"),
            serde_json::json!({ "command": command })
        );
        assert_eq!(
            serde_json::to_value(BindingRef::EnvPreset(preset)).expect("serialises"),
            serde_json::json!({ "env_preset": preset })
        );
    }
}
