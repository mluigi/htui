//! The skill library behind the Skills tab's library and attachment panes (MOD-9 milestone 3,
//! D81): one snapshot read per scope and the four compare-and-set writes, the
//! [`crate::templates`] shape; and, since milestone 4, the `SKILL.md` import, whose walk and
//! writes are [`crate::skill_import`]'s.
//!
//! One read per event and never one per keystroke, one reply out. Every write re-reads the whole
//! snapshot rather than handing the view the row its outcome carries: the view renders from the
//! snapshot and never patches a row into it. A write that applied answers
//! [`StoreReply::SkillWritten`] naming what it wrote (MOD-59), so the view lands it on its own
//! reply and never by searching the snapshot; a re-read that fails after it still answers
//! `SkillWritten`, carrying the failure, because the write has landed. A write that missed its
//! token, or whose skill, project or phase is gone, answers [`StoreReply::SkillsStale`] naming
//! which write it was, so the view knows which draft keeps its text ([`crate::box_settings`]' rule
//! for a vanished box).
//!
//! The worker fills `created_by` from [`Backend::this_user`] and mints the new skill's id; the
//! render side never holds a `UserId` (`R-NF-3`). Nothing here reads the clock: the store stamps
//! every instant.

use chrono::{DateTime, Utc};
use htui_core::model::{
    Binding, BindingKey, BindingRef, BundleSwitch, Command, CommandId, EnvPreset, EnvPresetId,
    EnvValue, ItemKind, McpServer, McpServerId, McpTransport, NewCommand, NewEnvPreset,
    NewMcpServer, NewSkill, NewSkillVersion, ProjectId, ProjectType, RepoBoxPath, Scope, Skill,
    SkillId, SkillVersion, StepGraph, StepGraphPhase, StoredBundle, WorkspaceId,
};
use htui_core::store::{
    BindingHome, BundleStore as _, CasOutcome, ReadStore as _, Result, StoreError, WriteStore as _,
};
use htui_store::{Backend, DATABASE_UNREACHABLE, PROMPT_ON_SERVER_ONLY, Writer};

use crate::skill_import::{self, SkillImports};
use crate::store_worker::{StoreReply, StoreRequest, WriteOutcome};

/// The whole Skills view in one read (D81): the library, the global attachments, the scope
/// workspace's attachments (MOD-127 M1), and each scope project's attachments, item kinds, graphs
/// and repo names.
///
/// `PartialEq` only: [`StepGraph`] derives no `Eq`.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillsSnapshot {
    /// The library in `name` byte order, each skill with every version.
    pub skills: Vec<SkillEntry>,
    /// The MCP servers in `name` byte order (MOD-127 M2 D2). Their attachments are rows of
    /// [`global`](Self::global), [`workspaces`](Self::workspaces) and
    /// [`projects`](Self::projects) whose [`mcp_server_of`](Self::mcp_server_of) answers `Some`.
    pub mcp_servers: Vec<McpServer>,
    /// The commands in `name` byte order (MOD-127 M3 D3). Their attachments are the rows whose
    /// [`command_of`](Self::command_of) answers `Some`.
    pub commands: Vec<Command>,
    /// The env presets in `name` byte order (MOD-127 M3 D4). Their attachments are the rows whose
    /// [`env_preset_of`](Self::env_preset_of) answers `Some`.
    pub env_presets: Vec<EnvPreset>,
    /// The global attachments (`skill_bindings(BindingHome::Global)`), in D91 order.
    pub global: Vec<Binding>,
    /// One entry per workspace the view attaches at: the scope's workspace
    /// (`skill_bindings(BindingHome::Workspace(w))`, D91 order).
    pub workspaces: Vec<WorkspaceSkills>,
    /// One entry per id of `scope.project_ids`, in that order.
    pub projects: Vec<ProjectSkills>,
    /// The tools entries, the scope projects' switches and what the switches' defaults read
    /// (MOD-128 M1 plan D11): the Tools view's data, riding this read.
    pub bundles: BundleSnapshot,
}

/// The Tools view's side of [`SkillsSnapshot`] (MOD-128 M1 plan D11): the store's desired
/// state only. Definitions stay compiled (`htui_core::model::bundle::bundled`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BundleSnapshot {
    /// The stored entries in key byte order, each with its `mcp_server` links.
    pub entries: Vec<StoredBundle>,
    /// The scope projects' switches, by project id, entry, then part with the entry's own first
    /// (`BundleStore::bundle_switches`' order).
    pub switches: Vec<BundleSwitch>,
    /// One per id of `scope.project_ids`, in that order.
    pub projects: Vec<BundleProject>,
}

/// One scope project as the Tools view's defaults read it (plan D8): an entry whose default is
/// `coding` is on in a project whose type is a coding one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleProject {
    /// Which project.
    pub project: ProjectId,
    /// `project.slug`; the id's first eight chars when the row is gone.
    pub slug: String,
    /// `project.type`, a `project_type` slug; empty when the row is gone.
    pub project_type: String,
    /// That type's `project_type.coding`; `false` for a slug no row holds.
    pub coding: bool,
}

/// One workspace's side of the attachment pane (MOD-127 M1 D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSkills {
    /// Which workspace.
    pub workspace: WorkspaceId,
    /// `workspace.name`, for the row's label; the id's first eight chars when the row is gone.
    pub name: String,
    /// Its attachments, in D91 order.
    pub bindings: Vec<Binding>,
}

/// One skill and its versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillEntry {
    /// The `skill` row.
    pub skill: Skill,
    /// Every version, ascending (R-27: the library is small, so all of them travel).
    pub versions: Vec<SkillVersion>,
}

/// One scope project's side of the attachment pane.
///
/// `PartialEq` only: [`StepGraph`] and [`StepGraphPhase`] derive no `Eq`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSkills {
    /// Which project.
    pub project: ProjectId,
    /// Its project, item-kind and phase attachments, `(ref_id, item_kind_id, phase_id)` byte
    /// order with the project row first (D91, MOD-127 D6).
    pub bindings: Vec<Binding>,
    /// Its item kinds, by `position` (the store's order): the rows an item-kind attachment sits
    /// under.
    pub item_kinds: Vec<ItemKind>,
    /// Its graphs in `name` byte order, **override graphs excluded** (a per-item clone is not
    /// where an attachment is authored), each with its phases by `position`.
    pub graphs: Vec<(StepGraph, Vec<StepGraphPhase>)>,
    /// Its repo names, byte order: D79's repo picker and the marks on a glob naming no repo.
    pub repos: Vec<String>,
    /// MOD-9 D126: its repo names with no `repo_box_path` row for this box, byte order; every
    /// repo when the box is unregistered.
    pub unrooted: Vec<String>,
}

impl SkillsSnapshot {
    /// One skill's entry; `None` when the library holds no such skill.
    #[must_use]
    pub fn entry(&self, skill: SkillId) -> Option<&SkillEntry> {
        self.skills.iter().find(|entry| entry.skill.id == skill)
    }

    /// The skill named `name`.
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&SkillEntry> {
        self.skills.iter().find(|entry| entry.skill.name == name)
    }

    /// A skill's highest version: the compare-and-set token a save of that skill passes. `None`
    /// for an unknown skill and for one with no version row.
    #[must_use]
    pub fn head(&self, skill: SkillId) -> Option<&SkillVersion> {
        self.entry(skill)?
            .versions
            .iter()
            .max_by_key(|row| row.version)
    }

    /// One version of a skill.
    #[must_use]
    pub fn version(&self, skill: SkillId, version: i32) -> Option<&SkillVersion> {
        self.entry(skill)?
            .versions
            .iter()
            .find(|row| row.version == version)
    }

    /// A scope project's entry; `None` for a project outside the scope.
    #[must_use]
    pub fn project(&self, project: ProjectId) -> Option<&ProjectSkills> {
        self.projects.iter().find(|entry| entry.project == project)
    }

    /// A scope workspace's entry; `None` for a workspace the view does not attach at.
    #[must_use]
    pub fn workspace(&self, workspace: WorkspaceId) -> Option<&WorkspaceSkills> {
        self.workspaces
            .iter()
            .find(|entry| entry.workspace == workspace)
    }

    /// One MCP server; `None` when none has that id.
    #[must_use]
    pub fn mcp_server(&self, id: McpServerId) -> Option<&McpServer> {
        self.mcp_servers.iter().find(|server| server.id == id)
    }

    /// The MCP server named `name`.
    #[must_use]
    pub fn mcp_by_name(&self, name: &str) -> Option<&McpServer> {
        self.mcp_servers.iter().find(|server| server.name == name)
    }

    /// The server a stored attachment row attaches; `None` for another kind's row, and for a
    /// server this snapshot does not hold.
    #[must_use]
    pub fn mcp_server_of(&self, row: &Binding) -> Option<&McpServer> {
        match row.target {
            BindingRef::McpServer(server) => self.mcp_server(server),
            BindingRef::Skill(_) | BindingRef::Command(_) | BindingRef::EnvPreset(_) => None,
        }
    }

    /// One command; `None` when none has that id.
    #[must_use]
    pub fn command(&self, id: CommandId) -> Option<&Command> {
        self.commands.iter().find(|command| command.id == id)
    }

    /// The command named `name`.
    #[must_use]
    pub fn command_by_name(&self, name: &str) -> Option<&Command> {
        self.commands.iter().find(|command| command.name == name)
    }

    /// The command a stored attachment row attaches; `None` for another kind's row, and for a
    /// command this snapshot does not hold.
    #[must_use]
    pub fn command_of(&self, row: &Binding) -> Option<&Command> {
        match row.target {
            BindingRef::Command(command) => self.command(command),
            BindingRef::Skill(_) | BindingRef::McpServer(_) | BindingRef::EnvPreset(_) => None,
        }
    }

    /// One env preset; `None` when none has that id.
    #[must_use]
    pub fn env_preset(&self, id: EnvPresetId) -> Option<&EnvPreset> {
        self.env_presets.iter().find(|preset| preset.id == id)
    }

    /// The env preset named `name`.
    #[must_use]
    pub fn env_preset_by_name(&self, name: &str) -> Option<&EnvPreset> {
        self.env_presets.iter().find(|preset| preset.name == name)
    }

    /// The env preset a stored attachment row attaches; `None` for another kind's row, and for a
    /// preset this snapshot does not hold.
    #[must_use]
    pub fn env_preset_of(&self, row: &Binding) -> Option<&EnvPreset> {
        match row.target {
            BindingRef::EnvPreset(preset) => self.env_preset(preset),
            BindingRef::Skill(_) | BindingRef::McpServer(_) | BindingRef::Command(_) => None,
        }
    }

    /// The row at `key`: from that workspace's `bindings` when `key.workspace` is set, from
    /// [`global`](Self::global) when `key.project` is `None`, otherwise from that project's
    /// `bindings`. `None` when no row sits there, which is also the `expected: None` a new
    /// attachment passes.
    #[must_use]
    pub fn binding(&self, key: BindingKey) -> Option<&Binding> {
        let rows = match (key.workspace, key.project) {
            (Some(workspace), _) => &self.workspace(workspace)?.bindings,
            (None, None) => &self.global,
            (None, Some(project)) => &self.project(project)?.bindings,
        };
        rows.iter().find(|row| BindingKey::of(row) == key)
    }

    /// The tools entry and part owning `server` (plan D7), as `(entry, part)`; `None` for a row a
    /// person made, and for one this snapshot does not hold.
    #[must_use]
    pub fn bundle_owner(&self, server: McpServerId) -> Option<(&str, &str)> {
        self.bundles.entries.iter().find_map(|entry| {
            entry
                .parts
                .iter()
                .find(|link| link.server == server)
                .map(|link| (entry.key.as_str(), link.part.as_str()))
        })
    }
}

/// Which write a [`StoreReply::SkillsStale`] answers (D81), so the view knows which draft keeps
/// its text and which row to reload against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleWhat {
    /// [`StoreRequest::EditSkill`]: the row changed since the form opened, or is gone.
    Skill(SkillId),
    /// [`StoreRequest::SaveSkillVersion`]: the head moved, or the skill is gone.
    Version(SkillId),
    /// [`StoreRequest::SetSkillBinding`]: the row at the key changed, appeared or went, or its
    /// skill, workspace, project, item kind or phase is gone.
    Binding(BindingKey),
    /// [`StoreRequest::EditMcpServer`] or [`StoreRequest::DeleteMcpServer`]: the server changed
    /// since the form opened, or is gone.
    McpServer(McpServerId),
    /// [`StoreRequest::EditCommand`] or [`StoreRequest::DeleteCommand`]: the command changed since
    /// the form opened, or is gone (MOD-127 M3).
    Command(CommandId),
    /// [`StoreRequest::EditEnvPreset`] or [`StoreRequest::DeleteEnvPreset`]: the preset changed
    /// since the form opened, or is gone (MOD-127 M3).
    EnvPreset(EnvPresetId),
}

/// One read (D81, D97), through the writer: `skill_bindings(BindingHome::Global)`; the scope
/// workspace's `workspace(w)` and `skill_bindings(BindingHome::Workspace(w))`; then per id of
/// `scope.project_ids`, in that order, `skill_bindings(BindingHome::Project(p))`, `item_kinds(p)`,
/// `step_graphs(p)` without the override graphs, `phases(g)` per graph and `repos(p)`'s names;
/// then `skills()` and
/// `skill_versions(s)` per skill; then the tools (MOD-128 M1 plan D11): `bundle_entries()`,
/// `bundle_switches(&scope.project_ids)`, `project(p)` per scope project and `project_types()`;
/// then `mcp_servers()`, `commands()` and `env_presets()`.
///
/// `box_paths` is this box's `repo_box_path` rows, read by the caller once per request through
/// the `Backend` (never once per repo), empty when the box is unregistered: each project's
/// [`unrooted`](ProjectSkills::unrooted) is its repos with no row there (MOD-9 D126, D131).
///
/// Attachments are read **before** versions (the milestone 2 review's rule): a write landing
/// between the two can then only add a version no attachment names yet, never leave a pin naming
/// a version the read missed. The tools entries are read **before** the servers for the same
/// reason (MOD-128 M1 plan D11): a seed writes a server and its link together, and an owned row
/// refuses delete, so every link the read holds names a server the later list holds; only a seed
/// dropping that part in between can take one away. N+1 reads on purpose, per event and never
/// per keystroke (R-27, R-35).
///
/// # Errors
/// Whatever the store reports.
pub async fn snapshot(
    writer: &Writer,
    scope: &Scope,
    box_paths: &[RepoBoxPath],
) -> Result<SkillsSnapshot> {
    let global = writer.skill_bindings(BindingHome::Global).await?;
    let workspace = scope.workspace_id;
    let name = writer.workspace(workspace).await?.map_or_else(
        || workspace.to_string().chars().take(8).collect(),
        |row| row.name,
    );
    let workspaces = vec![WorkspaceSkills {
        workspace,
        name,
        bindings: writer
            .skill_bindings(BindingHome::Workspace(workspace))
            .await?,
    }];
    let mut projects = Vec::with_capacity(scope.project_ids.len());
    for project in &scope.project_ids {
        let bindings = writer
            .skill_bindings(BindingHome::Project(*project))
            .await?;
        let item_kinds = writer.item_kinds(*project).await?;
        let mut graphs = Vec::new();
        for graph in writer.step_graphs(*project).await? {
            if graph.is_override {
                continue;
            }
            let phases = writer.phases(graph.id).await?;
            graphs.push((graph, phases));
        }
        let rows = writer.repos(*project).await?;
        // MOD-9 D126: the repos a `glob` attachment could never fire in on this box.
        let mut unrooted: Vec<String> = rows
            .iter()
            .filter(|repo| !box_paths.iter().any(|path| path.repo_id == repo.id))
            .map(|repo| repo.name.clone())
            .collect();
        unrooted.sort();
        let repos = rows.into_iter().map(|repo| repo.name).collect();
        projects.push(ProjectSkills {
            project: *project,
            bindings,
            item_kinds,
            graphs,
            repos,
            unrooted,
        });
    }
    let mut skills = Vec::new();
    for skill in writer.skills().await? {
        let versions = writer.skill_versions(skill.id).await?;
        skills.push(SkillEntry { skill, versions });
    }
    let bundles = bundle_snapshot(writer, scope).await?;
    // After the attachments, as the skills are: a server created in between is attached by no
    // row read above, never the other way round. After the tools links too, so every server a
    // link names is in the list.
    let mcp_servers = writer.mcp_servers().await?;
    let commands = writer.commands().await?;
    let env_presets = writer.env_presets().await?;
    Ok(SkillsSnapshot {
        skills,
        mcp_servers,
        commands,
        env_presets,
        global,
        workspaces,
        projects,
        bundles,
    })
}

/// [`snapshot`]'s tools reads (MOD-128 M1 plan D11), in its order.
async fn bundle_snapshot(writer: &Writer, scope: &Scope) -> Result<BundleSnapshot> {
    let entries = writer.bundle_entries().await?;
    let switches = writer.bundle_switches(&scope.project_ids).await?;
    let mut rows = Vec::with_capacity(scope.project_ids.len());
    for project in &scope.project_ids {
        rows.push((*project, writer.project(*project).await?));
    }
    let types = writer.project_types().await?;
    let projects = rows
        .into_iter()
        .map(|(project, row)| match row {
            Some(row) => BundleProject {
                project,
                coding: coding_of(&types, &row.project_type),
                slug: row.slug,
                project_type: row.project_type,
            },
            None => BundleProject {
                project,
                slug: project.to_string().chars().take(8).collect(),
                project_type: String::new(),
                coding: false,
            },
        })
        .collect();
    Ok(BundleSnapshot {
        entries,
        switches,
        projects,
    })
}

/// Plan D8: whether the type `slug` is a coding one; `false` for a slug no row holds.
fn coding_of(types: &[ProjectType], slug: &str) -> bool {
    types.iter().any(|row| row.slug == slug && row.coding)
}

/// The six request names, in [`StoreRequest`] order.
///
/// The view's `Failed` match reads from here. [`StoreRequest::name`]'s arms spell the same six as
/// literals, and the `request_names_match_the_name_arms` test pins them to this list, so a name
/// changed in one place and not the other fails there.
pub const REQUEST_NAMES: [&str; 6] = [
    "skills",
    "create_skill",
    "edit_skill",
    "save_skill_version",
    "set_skill_binding",
    "import_skills",
];

/// The **read**'s name: a refused read leaves the view with no library, where a refused write
/// leaves the form or editor over its text.
pub const READ_NAME: &str = REQUEST_NAMES[0];

/// The three MCP server request names, in [`StoreRequest`] order (MOD-127 M2 T7). Apart from
/// [`REQUEST_NAMES`], which stays the skills six; `request_names_match_the_name_arms`'s sibling
/// pins them to [`StoreRequest::name`].
pub const MCP_REQUEST_NAMES: [&str; 3] =
    ["create_mcp_server", "edit_mcp_server", "delete_mcp_server"];

/// The three command request names, in [`StoreRequest`] order (MOD-127 M3 T9), pinned to
/// [`StoreRequest::name`] as [`MCP_REQUEST_NAMES`] is.
pub const COMMAND_REQUEST_NAMES: [&str; 3] = ["create_command", "edit_command", "delete_command"];

/// The three env preset request names, in [`StoreRequest`] order (MOD-127 M3 T9), pinned to
/// [`StoreRequest::name`] as [`MCP_REQUEST_NAMES`] is.
pub const ENV_PRESET_REQUEST_NAMES: [&str; 3] =
    ["create_env_preset", "edit_env_preset", "delete_env_preset"];

/// The tools write's name (MOD-128 M1 plan D11), pinned to [`StoreRequest::name`] as
/// [`MCP_REQUEST_NAMES`] is.
pub const BUNDLE_REQUEST_NAMES: [&str; 1] = ["set_bundle_switch"];

/// What a new MCP server is made of: [`NewMcpServer`] without the two fields the worker fills,
/// the id it mints and `created_by` (`R-NF-3`). The store's own refusals word the bad shapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerDraft {
    /// `mcp_server.name`.
    pub name: String,
    /// `mcp_server.description`.
    pub description: String,
    /// `mcp_server.transport`.
    pub transport: McpTransport,
    /// `mcp_server.command` (`Stdio`).
    pub command: String,
    /// `mcp_server.args` (`Stdio`).
    pub args: Vec<String>,
    /// `mcp_server.url` (`Http`).
    pub url: Option<String>,
    /// `mcp_server.headers`: secrets by name ([`EnvValue::Secret`]), never by value.
    pub headers: Vec<(String, EnvValue)>,
    /// `mcp_server.env`: secrets by name, never by value.
    pub env: Vec<(String, EnvValue)>,
    /// `mcp_server.allow`.
    pub allow: Vec<String>,
    /// `mcp_server.deny`.
    pub deny: Vec<String>,
}

/// What one MCP server write did, carried by [`StoreReply::McpServerWritten`] beside the snapshot
/// re-read. Ids, names and counts only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerWrite {
    /// [`StoreRequest::CreateMcpServer`]: the server landed.
    Created {
        /// The id the worker minted.
        server: McpServerId,
        /// The name, as stored.
        name: String,
    },
    /// [`StoreRequest::EditMcpServer`]: the patch applied.
    Edited {
        /// Which server.
        server: McpServerId,
        /// The name, as stored.
        name: String,
    },
    /// [`StoreRequest::DeleteMcpServer`]: the server and its attachments are gone.
    Deleted {
        /// Which server.
        server: McpServerId,
        /// How many attachment rows went with it.
        bindings: u64,
    },
}

impl McpServerWrite {
    /// The [`StoreRequest::name`] of the write this answers (what the view's `busy` holds).
    #[must_use]
    pub const fn request_name(&self) -> &'static str {
        match self {
            Self::Created { .. } => MCP_REQUEST_NAMES[0],
            Self::Edited { .. } => MCP_REQUEST_NAMES[1],
            Self::Deleted { .. } => MCP_REQUEST_NAMES[2],
        }
    }
}

/// What a new command is made of: [`NewCommand`] without the id the worker mints and the
/// `created_by` it fills (`R-NF-3`). The store's own refusals word the bad shapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDraft {
    /// `command.name`.
    pub name: String,
    /// `command.description`.
    pub description: String,
    /// `command.body`.
    pub body: String,
}

/// What one command write did, carried by [`StoreReply::CommandWritten`] beside the snapshot
/// re-read. Ids, names and counts only: a body stays in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandWrite {
    /// [`StoreRequest::CreateCommand`]: the command landed.
    Created {
        /// The id the worker minted.
        command: CommandId,
        /// The name, as stored.
        name: String,
    },
    /// [`StoreRequest::EditCommand`]: the patch applied.
    Edited {
        /// Which command.
        command: CommandId,
        /// The name, as stored.
        name: String,
    },
    /// [`StoreRequest::DeleteCommand`]: the command and its attachments are gone.
    Deleted {
        /// Which command.
        command: CommandId,
        /// How many attachment rows went with it.
        bindings: u64,
    },
}

impl CommandWrite {
    /// The [`StoreRequest::name`] of the write this answers (what the view's `busy` holds).
    #[must_use]
    pub const fn request_name(&self) -> &'static str {
        match self {
            Self::Created { .. } => COMMAND_REQUEST_NAMES[0],
            Self::Edited { .. } => COMMAND_REQUEST_NAMES[1],
            Self::Deleted { .. } => COMMAND_REQUEST_NAMES[2],
        }
    }
}

/// What a new env preset is made of: [`NewEnvPreset`] without the id the worker mints and the
/// `created_by` it fills (`R-NF-3`). The store's own refusals word the bad shapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvPresetDraft {
    /// `env_preset.name`.
    pub name: String,
    /// `env_preset.description`.
    pub description: String,
    /// `env_preset.entries`, in order: secrets by name ([`EnvValue::Secret`]), never by value.
    pub entries: Vec<(String, EnvValue)>,
}

/// What one env preset write did, carried by [`StoreReply::EnvPresetWritten`] beside the
/// snapshot re-read. Ids, names and counts only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvPresetWrite {
    /// [`StoreRequest::CreateEnvPreset`]: the preset landed.
    Created {
        /// The id the worker minted.
        preset: EnvPresetId,
        /// The name, as stored.
        name: String,
    },
    /// [`StoreRequest::EditEnvPreset`]: the patch applied.
    Edited {
        /// Which preset.
        preset: EnvPresetId,
        /// The name, as stored.
        name: String,
    },
    /// [`StoreRequest::DeleteEnvPreset`]: the preset and its attachments are gone.
    Deleted {
        /// Which preset.
        preset: EnvPresetId,
        /// How many attachment rows went with it.
        bindings: u64,
    },
}

impl EnvPresetWrite {
    /// The [`StoreRequest::name`] of the write this answers (what the view's `busy` holds).
    #[must_use]
    pub const fn request_name(&self) -> &'static str {
        match self {
            Self::Created { .. } => ENV_PRESET_REQUEST_NAMES[0],
            Self::Edited { .. } => ENV_PRESET_REQUEST_NAMES[1],
            Self::Deleted { .. } => ENV_PRESET_REQUEST_NAMES[2],
        }
    }
}

/// What one skill write did (MOD-59 D2), carried by [`StoreReply::SkillWritten`] beside the
/// snapshot re-read. Ids, names, keys and tokens only: a body stays in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillWrite {
    /// [`StoreRequest::CreateSkill`]: the skill and its version 1 landed.
    Created {
        /// The id the worker minted.
        skill: SkillId,
        /// The name, as stored.
        name: String,
    },
    /// [`StoreRequest::SaveSkillVersion`]: a version was appended.
    Versioned {
        /// Which skill.
        skill: SkillId,
        /// The version the store appended.
        version: i32,
    },
    /// [`StoreRequest::EditSkill`]: the rename or re-describe applied.
    Edited {
        /// Which skill.
        skill: SkillId,
        /// The name, as stored.
        name: String,
    },
    /// [`StoreRequest::SetSkillBinding`] with an attach: the row at `key` is the one sent.
    Attached {
        /// The attachment's key.
        key: BindingKey,
        /// The landed row's `updated_at`: the token a kept edit saves over (MOD-59 DV-1), not the
        /// re-read's row, which another session may already have written over.
        updated_at: DateTime<Utc>,
    },
    /// [`StoreRequest::SetSkillBinding`] with a detach: no row at `key`.
    Detached {
        /// The attachment's key.
        key: BindingKey,
    },
}

impl SkillWrite {
    /// The [`StoreRequest::name`] of the write this answers: what the view's `busy` holds while
    /// it is in flight, so only that write lands on it (MOD-59 D4).
    #[must_use]
    pub const fn request_name(&self) -> &'static str {
        match self {
            Self::Created { .. } => REQUEST_NAMES[1],
            Self::Edited { .. } => REQUEST_NAMES[2],
            Self::Versioned { .. } => REQUEST_NAMES[3],
            Self::Attached { .. } | Self::Detached { .. } => REQUEST_NAMES[4],
        }
    }
}

/// Serves one skill request, off the UI task (D97).
///
/// The read answers [`StoreReply::Skills`]. A write answers [`StoreReply::SkillWritten`] when it
/// applied, with the [`SkillWrite`] the store's own return names, even when only the re-read
/// after it failed (MOD-59 D1, D5); and [`StoreReply::SkillsStale`] when its token was spent or
/// the row it names is gone: `NotFound` of the skill for `EditSkill`; of the skill or
/// `skill_version` for `SaveSkillVersion`; of the skill, workspace, project, `item_kind` or `step_graph_phase` for
/// `SetSkillBinding`. Every other refusal stays an error, so [`crate::store_worker::serve`]
/// answers `Failed` with the store's sentence (`BindingFailed`, with the key's kind, for
/// `SetSkillBinding`: MOD-127 M3 R2).
///
/// # Errors
/// Whatever the seam reports; offline, [`StoreError::Unreachable`] with `PROMPT_ON_SERVER_ONLY`
/// for the read (skills are not mirrored, the Templates read's sentence) and
/// `DATABASE_UNREACHABLE` for the four writes and the import; [`StoreError::Backend`] for a
/// request that is not one of this module's.
///
/// The import answers [`StoreReply::SkillImports`]: the report of every file and a fresh snapshot.
/// A file that lost its token is a row of the report while the rest of the batch lands, so an
/// import never answers `SkillsStale`.
///
/// [`StoreRequest::SetBundleSwitch`] (MOD-128 M1 plan D11) answers [`StoreReply::BundleSwitched`]
/// with the project's switches re-read (or the re-read's failure: the switch landed either way),
/// not a snapshot; a store `Constraint` is `Ok(Failed)`
/// carrying its sentence bare (B-11), and offline it is refused with `DATABASE_UNREACHABLE`.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    match request {
        StoreRequest::Skills(scope) => {
            let writer = backend
                .writer()
                .ok_or_else(|| StoreError::Unreachable(PROMPT_ON_SERVER_ONLY.to_owned()))?;
            let box_paths = this_box_paths(backend).await?;
            Ok(StoreReply::Skills(Box::new(
                snapshot(&writer, scope, &box_paths).await?,
            )))
        }
        StoreRequest::CreateSkill {
            scope,
            name,
            description,
            body,
        } => {
            let writer = write_access(backend)?;
            let created_by = backend.this_user().await?;
            // A refusal (a bad name, a blank body, a taken name) stays an error: there is no token
            // to have spent, so it is `Failed` with the store's sentence, never `SkillsStale`.
            let (skill, _) = writer
                .create_skill(NewSkill {
                    id: SkillId::new(),
                    name: name.clone(),
                    description: description.clone(),
                    body: body.as_str().to_owned(),
                    source: empty_source(),
                    created_by,
                })
                .await?;
            let landed = WriteOutcome::Applied(SkillWrite::Created {
                skill: skill.id,
                name: skill.name,
            });
            answer(backend, &writer, scope, landed).await
        }
        StoreRequest::EditSkill {
            scope,
            skill,
            expected,
            patch,
        } => {
            let writer = write_access(backend)?;
            let landed = match writer.update_skill(*skill, *expected, patch.clone()).await {
                Ok(CasOutcome::Applied(row)) => WriteOutcome::Applied(SkillWrite::Edited {
                    skill: row.id,
                    name: row.name,
                }),
                Ok(CasOutcome::Stale(_))
                | Err(StoreError::NotFound {
                    entity: "skill", ..
                }) => WriteOutcome::Stale(StaleWhat::Skill(*skill)),
                Err(other) => return Err(other),
            };
            answer(backend, &writer, scope, landed).await
        }
        StoreRequest::SaveSkillVersion {
            scope,
            skill,
            expected,
            body,
        } => {
            let writer = write_access(backend)?;
            let created_by = backend.this_user().await?;
            let new = NewSkillVersion {
                body: body.as_str().to_owned(),
                source: empty_source(),
                created_by,
            };
            let landed = match writer.add_skill_version(*skill, *expected, new).await {
                Ok(CasOutcome::Applied(row)) => WriteOutcome::Applied(SkillWrite::Versioned {
                    skill: *skill,
                    version: row.version,
                }),
                Ok(CasOutcome::Stale(_))
                | Err(StoreError::NotFound {
                    entity: "skill" | "skill_version",
                    ..
                }) => WriteOutcome::Stale(StaleWhat::Version(*skill)),
                Err(other) => return Err(other),
            };
            answer(backend, &writer, scope, landed).await
        }
        StoreRequest::SetSkillBinding {
            scope,
            key,
            expected,
            change,
        } => {
            let writer = write_access(backend)?;
            let landed = match writer
                .set_skill_binding(*key, *expected, change.clone())
                .await
            {
                Ok(CasOutcome::Applied(Some(row))) => WriteOutcome::Applied(SkillWrite::Attached {
                    key: *key,
                    updated_at: row.updated_at,
                }),
                Ok(CasOutcome::Applied(None)) => {
                    WriteOutcome::Applied(SkillWrite::Detached { key: *key })
                }
                Ok(CasOutcome::Stale(_))
                | Err(StoreError::NotFound {
                    entity:
                        "skill" | "mcp_server" | "command" | "env_preset" | "project"
                        | "step_graph_phase" | "workspace" | "item_kind",
                    ..
                }) => WriteOutcome::Stale(StaleWhat::Binding(*key)),
                Err(other) => return Err(other),
            };
            answer(backend, &writer, scope, landed).await
        }
        StoreRequest::CreateMcpServer { scope, draft } => {
            let writer = write_access(backend)?;
            let created_by = backend.this_user().await?;
            // As a skill create: a refusal has no token to have spent, so it is `Failed`.
            let server = writer
                .create_mcp_server(NewMcpServer {
                    id: McpServerId::new(),
                    name: draft.name.clone(),
                    description: draft.description.clone(),
                    transport: draft.transport,
                    command: draft.command.clone(),
                    args: draft.args.clone(),
                    url: draft.url.clone(),
                    headers: draft.headers.clone(),
                    env: draft.env.clone(),
                    allow: draft.allow.clone(),
                    deny: draft.deny.clone(),
                    created_by,
                })
                .await?;
            let landed = WriteOutcome::Applied(McpServerWrite::Created {
                server: server.id,
                name: server.name,
            });
            answer_mcp(backend, &writer, scope, landed).await
        }
        StoreRequest::EditMcpServer {
            scope,
            id,
            expected,
            patch,
        } => {
            let writer = write_access(backend)?;
            let landed = match writer
                .update_mcp_server(*id, *expected, (**patch).clone())
                .await
            {
                Ok(CasOutcome::Applied(row)) => WriteOutcome::Applied(McpServerWrite::Edited {
                    server: row.id,
                    name: row.name,
                }),
                Ok(CasOutcome::Stale(_))
                | Err(StoreError::NotFound {
                    entity: "mcp_server",
                    ..
                }) => WriteOutcome::Stale(StaleWhat::McpServer(*id)),
                Err(other) => return Err(other),
            };
            answer_mcp(backend, &writer, scope, landed).await
        }
        StoreRequest::DeleteMcpServer { scope, id } => {
            let writer = write_access(backend)?;
            let landed = match writer.delete_mcp_server(*id).await {
                Ok(bindings) => WriteOutcome::Applied(McpServerWrite::Deleted {
                    server: *id,
                    bindings,
                }),
                Err(StoreError::NotFound {
                    entity: "mcp_server",
                    ..
                }) => WriteOutcome::Stale(StaleWhat::McpServer(*id)),
                Err(other) => return Err(other),
            };
            answer_mcp(backend, &writer, scope, landed).await
        }
        StoreRequest::CreateCommand { scope, draft } => {
            let writer = write_access(backend)?;
            let created_by = backend.this_user().await?;
            // As a skill create: a refusal has no token to have spent, so it is `Failed`.
            let command = writer
                .create_command(NewCommand {
                    id: CommandId::new(),
                    name: draft.name.clone(),
                    description: draft.description.clone(),
                    body: draft.body.clone(),
                    created_by,
                })
                .await?;
            let landed = WriteOutcome::Applied(CommandWrite::Created {
                command: command.id,
                name: command.name,
            });
            answer_kind(backend, &writer, scope, landed, command_written).await
        }
        StoreRequest::EditCommand {
            scope,
            id,
            expected,
            patch,
        } => {
            let writer = write_access(backend)?;
            let landed = match writer
                .update_command(*id, *expected, (**patch).clone())
                .await
            {
                Ok(CasOutcome::Applied(row)) => WriteOutcome::Applied(CommandWrite::Edited {
                    command: row.id,
                    name: row.name,
                }),
                Ok(CasOutcome::Stale(_))
                | Err(StoreError::NotFound {
                    entity: "command", ..
                }) => WriteOutcome::Stale(StaleWhat::Command(*id)),
                Err(other) => return Err(other),
            };
            answer_kind(backend, &writer, scope, landed, command_written).await
        }
        StoreRequest::DeleteCommand { scope, id } => {
            let writer = write_access(backend)?;
            let landed = match writer.delete_command(*id).await {
                Ok(bindings) => WriteOutcome::Applied(CommandWrite::Deleted {
                    command: *id,
                    bindings,
                }),
                Err(StoreError::NotFound {
                    entity: "command", ..
                }) => WriteOutcome::Stale(StaleWhat::Command(*id)),
                Err(other) => return Err(other),
            };
            answer_kind(backend, &writer, scope, landed, command_written).await
        }
        StoreRequest::CreateEnvPreset { scope, draft } => {
            let writer = write_access(backend)?;
            let created_by = backend.this_user().await?;
            let preset = writer
                .create_env_preset(NewEnvPreset {
                    id: EnvPresetId::new(),
                    name: draft.name.clone(),
                    description: draft.description.clone(),
                    entries: draft.entries.clone(),
                    created_by,
                })
                .await?;
            let landed = WriteOutcome::Applied(EnvPresetWrite::Created {
                preset: preset.id,
                name: preset.name,
            });
            answer_kind(backend, &writer, scope, landed, env_preset_written).await
        }
        StoreRequest::EditEnvPreset {
            scope,
            id,
            expected,
            patch,
        } => {
            let writer = write_access(backend)?;
            let landed = match writer
                .update_env_preset(*id, *expected, (**patch).clone())
                .await
            {
                Ok(CasOutcome::Applied(row)) => WriteOutcome::Applied(EnvPresetWrite::Edited {
                    preset: row.id,
                    name: row.name,
                }),
                Ok(CasOutcome::Stale(_))
                | Err(StoreError::NotFound {
                    entity: "env_preset",
                    ..
                }) => WriteOutcome::Stale(StaleWhat::EnvPreset(*id)),
                Err(other) => return Err(other),
            };
            answer_kind(backend, &writer, scope, landed, env_preset_written).await
        }
        StoreRequest::DeleteEnvPreset { scope, id } => {
            let writer = write_access(backend)?;
            let landed = match writer.delete_env_preset(*id).await {
                Ok(bindings) => WriteOutcome::Applied(EnvPresetWrite::Deleted {
                    preset: *id,
                    bindings,
                }),
                Err(StoreError::NotFound {
                    entity: "env_preset",
                    ..
                }) => WriteOutcome::Stale(StaleWhat::EnvPreset(*id)),
                Err(other) => return Err(other),
            };
            answer_kind(backend, &writer, scope, landed, env_preset_written).await
        }
        StoreRequest::SetBundleSwitch {
            project,
            entry,
            part,
            enabled,
        } => {
            let writer = write_access(backend)?;
            match writer
                .set_bundle_switch(*project, entry, part.as_deref(), *enabled)
                .await
            {
                Ok(()) => {}
                // B-11: the store's sentence bare, never `constraint violated: …`.
                Err(StoreError::Constraint(sentence)) => {
                    return Ok(StoreReply::Failed {
                        request: request.name(),
                        message: sentence,
                    });
                }
                Err(other) => return Err(other),
            }
            let reread = writer.bundle_switches(&[*project]).await;
            Ok(bundle_switched(*project, reread))
        }
        StoreRequest::ImportSkills { scope, paths } => {
            // The filesystem is read here and not in the view (`R-NF-3`): the walk is unbounded
            // work and the UI task must not carry it. The reply re-reads the whole snapshot, so the
            // report travels beside a library the view renders from rather than a row it patches.
            let report = skill_import::import(backend, paths).await?;
            let writer = write_access(backend)?;
            let box_paths = this_box_paths(backend).await?;
            Ok(StoreReply::SkillImports(Box::new(SkillImports {
                snapshot: snapshot(&writer, scope, &box_paths).await?,
                report,
            })))
        }
        // `try_serve` routes exactly this module's variants here, so the last arm is
        // unreachable from the shell; a caller that reached it anyway is better told which request
        // it sent than killed.
        other => Err(StoreError::Backend(format!(
            "not a skills request: {}",
            other.name()
        ))),
    }
}

/// The writer, or the refusal every skill write answers offline.
fn write_access(backend: &Backend) -> Result<Writer> {
    backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))
}

/// This box's `repo_box_path` rows, or none when the box is unregistered (every repo then
/// unrooted). Read after the writer check, so an offline arm still refuses with its own sentence
/// first (the `hierarchy::serve` order; MOD-9 D131).
async fn this_box_paths(backend: &Backend) -> Result<Vec<RepoBoxPath>> {
    match backend.box_info().await? {
        Some(info) => backend.repo_paths(info.box_id).await,
        None => Ok(Vec::new()),
    }
}

/// `skill_version.source` for a version written from the view: `{}` (D77, D87).
fn empty_source() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

/// The re-read after a write (MOD-59 D1, D5): `SkillWritten` naming what `landed` wrote, or
/// `SkillsStale` naming the write that missed. A re-read that fails after an applied write still
/// answers `SkillWritten`, because the write landed; after a stale one it stays an error (D3).
async fn answer(
    backend: &Backend,
    writer: &Writer,
    scope: &Scope,
    landed: WriteOutcome<SkillWrite, StaleWhat>,
) -> Result<StoreReply> {
    let fresh = reread(backend, writer, scope).await;
    landed.answer(fresh, written, |snapshot, what| StoreReply::SkillsStale {
        snapshot: Box::new(snapshot),
        what,
    })
}

/// [`answer`] for an MCP server write: `McpServerWritten`, or `SkillsStale` naming the server.
async fn answer_mcp(
    backend: &Backend,
    writer: &Writer,
    scope: &Scope,
    landed: WriteOutcome<McpServerWrite, StaleWhat>,
) -> Result<StoreReply> {
    answer_kind(backend, writer, scope, landed, |snapshot, outcome| {
        StoreReply::McpServerWritten { snapshot, outcome }
    })
    .await
}

/// [`answer`] for a write of a toolbox kind with its own reply (MOD-127 M2 T7, M3 T9): `wrap`
/// builds that reply from the re-read (or its failure, rendered through `Display`: the write
/// landed either way) and the outcome; a stale write answers `SkillsStale`.
async fn answer_kind<W>(
    backend: &Backend,
    writer: &Writer,
    scope: &Scope,
    landed: WriteOutcome<W, StaleWhat>,
    wrap: fn(std::result::Result<Box<SkillsSnapshot>, String>, W) -> StoreReply,
) -> Result<StoreReply> {
    let fresh = reread(backend, writer, scope).await;
    landed.answer(
        fresh,
        |snapshot, outcome| {
            wrap(
                snapshot.map(Box::new).map_err(|err| err.to_string()),
                outcome,
            )
        },
        |snapshot, what| StoreReply::SkillsStale {
            snapshot: Box::new(snapshot),
            what,
        },
    )
}

/// The reply to a command write that applied.
fn command_written(
    snapshot: std::result::Result<Box<SkillsSnapshot>, String>,
    outcome: CommandWrite,
) -> StoreReply {
    StoreReply::CommandWritten { snapshot, outcome }
}

/// The reply to an env preset write that applied.
fn env_preset_written(
    snapshot: std::result::Result<Box<SkillsSnapshot>, String>,
    outcome: EnvPresetWrite,
) -> StoreReply {
    StoreReply::EnvPresetWritten { snapshot, outcome }
}

/// The snapshot after a write. Its callers are past `write_access`, so this box's paths are read
/// here (MOD-9 D131).
async fn reread(backend: &Backend, writer: &Writer, scope: &Scope) -> Result<SkillsSnapshot> {
    let box_paths = this_box_paths(backend).await?;
    snapshot(writer, scope, &box_paths).await
}

/// MOD-59 D5: the reply to a write that applied, whatever its re-read came to. A failed re-read
/// travels as its `StoreError` rendered through `Display`, the sentence `Failed` would carry.
/// An unreachable re-read is then no `Err` to the worker loop: it reaches neither its `go_offline`
/// nor the status line, and the refresher's health pass takes the backend offline instead.
fn written(reread: Result<SkillsSnapshot>, outcome: SkillWrite) -> StoreReply {
    StoreReply::SkillWritten {
        snapshot: reread.map(Box::new).map_err(|err| err.to_string()),
        outcome,
    }
}

/// [`written`] for a switch (MOD-128 M1 R1c): the switch landed, whatever `project`'s re-read
/// came to; a failed re-read travels as its `StoreError` rendered through `Display`.
fn bundle_switched(project: ProjectId, reread: Result<Vec<BundleSwitch>>) -> StoreReply {
    StoreReply::BundleSwitched {
        project,
        switches: reread.map_err(|err| err.to_string()),
    }
}

#[cfg(test)]
mod tests;
