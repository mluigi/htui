//! The tool-host seam (MOD-11 D4): the engine opens one lease per session; the host behind it
//! (`htui_mcp::McpHost`) speaks MCP. `None` in `EngineParts.tools` keeps every spec as before.
//!
//! The engine never learns how the tools are served: it builds a [`ToolScope`] from what it holds
//! (never from tool arguments, MOD-11 I-1), asks a [`ToolHost`] to [`open`](ToolHost::open) it, and
//! puts the [`ToolLease`]'s [`McpServerSpec`] into the session's `SessionSpec.mcp`. Dropping the
//! lease unregisters the session's token, so a call that arrives later answers `session ended`
//! (I-6).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use htui_agent::driver::{
    DriverCaps, McpServerSpec, PermissionDefault, PermissionMatch, PermissionPolicy, PermissionRule,
};
use htui_agent::event::PermissionOptionKind;
use htui_agent::prompt_bridge::PromptPort;
use htui_core::model::{
    BoxId, CoordinatorOwner, EnvValue, ItemId, McpPick, McpTransport, ProjectId, RunId,
    SERVER_NAME, SnapshotEnvPreset, SnapshotMcpServer, SnapshotToolbox, StepId, TogglePick,
    Transport, UserId, WorkspaceId,
};
use htui_core::prompt::render::HostnameLine;
use htui_core::prompt::{
    EnvChoice, EnvKeyChoice, EnvOutcome, EnvSource, FrozenCommand, McpChoice, McpOutcome,
    SkipReason,
};
use htui_core::store::StepFence;

/// Everything a session's tools are scoped to. Built by the engine or the chat runtime; never
/// from tool arguments (I-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolScope {
    /// The run the session works for.
    pub run_id: RunId,
    /// The step the session is: every write names it.
    pub step_id: StepId,
    /// The run's project: the only project an item key resolves in.
    pub project_id: ProjectId,
    /// MOD-112 M1 D1: the workspace the run was queued from (`run.workspace_id`); `None` for a
    /// run with none recorded and for every chat, whose reads then span every workspace of
    /// `project_id`. Reads only: no write tool reads it.
    pub workspace_id: Option<WorkspaceId>,
    /// `run.item_id`; `None` for a fresh chat (OQ-8) or a coordinator turn (MOD-136).
    pub item_id: Option<ItemId>,
    /// This box: the one whose `command_run` rows, class limits and notes the session's tools
    /// write and read (MOD-44 M2 P29a).
    pub box_id: BoxId,
    /// MOD-44 M3 P48: the box the session's agent runs on: `box_profile`'s subject. The run's
    /// target box (`run.target_box_id`) for an item step, which is [`box_id`](Self::box_id)
    /// unless the run is driven on a target; `box_id` in every other scope.
    pub work_box_id: BoxId,
    /// Who the writes are attributed to.
    pub user: UserId,
    /// The lease every write is made under (I-3).
    pub fence: StepFence,
    /// The phase's `output_kind` when non-empty; `None` withholds `document_write` (PRD OQ-5).
    pub output_kind: Option<String>,
    /// `Shown` or `Omitted`, from `settings::resolve_box_hostname` (PRD OQ-3).
    pub hostname: HostnameLine,
    /// D16's resolved exposure; T6 sets `false`, T8 the resolver.
    pub command_queue: bool,
    /// The session's working directory: `command_run`'s cwd root (OQ-7).
    pub cwd: PathBuf,
    /// MOD-152 D11: the session's other trees (`SessionSpec.extra_dirs`): `command_run` and
    /// `command_start` resolve their `repo` argument against it, by final path component.
    pub extra_dirs: Vec<PathBuf>,
    /// B-18: the candidate's transport; `Cli` advertises `permission_prompt`.
    pub transport: Transport,
    /// MOD-127 M3 D11 (`R-AGT-11`): advertises `toolbox_add`, which adds a toolbox entry unasked.
    /// `false` in every scope M3 builds (item steps, chats, help); MOD-121 sets it for the htui
    /// agent.
    pub toolbox_writes: bool,
    /// MOD-136 S10 (`R-ORCH-14`): whose coordinator turn the session is. `Some` only with
    /// `item_id: None`; `None` in every scope built today, since no runtime builds a coordinator
    /// scope before MOD-136 M3. [`owner.project()`](CoordinatorOwner::project) is
    /// [`project_id`](Self::project_id).
    pub coordinator: Option<CoordinatorOwner>,
}

/// Why [`ToolScope::extra_dir`] named no directory (MOD-152 D11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtraDirRefusal {
    /// No extra directory has this final path component; `available` lists the names there are.
    Unknown {
        /// The name asked for.
        name: String,
        /// The final path components of the session's `extra_dirs`, in order.
        available: Vec<String>,
    },
    /// Two or more extra directories share this final path component.
    Ambiguous {
        /// The name asked for.
        name: String,
    },
}

impl ToolScope {
    /// MOD-136 S10: the coordinator whose turn this session is; `None` for an item step and a chat.
    #[must_use]
    pub const fn coordinator_owner(&self) -> Option<CoordinatorOwner> {
        self.coordinator
    }

    /// MOD-152 D11: the extra directory whose final path component is `name`.
    ///
    /// # Errors
    ///
    /// [`ExtraDirRefusal::Unknown`] when none has that name, [`ExtraDirRefusal::Ambiguous`] when
    /// more than one does.
    pub fn extra_dir(&self, name: &str) -> Result<&Path, ExtraDirRefusal> {
        let named = |dir: &&PathBuf| dir.file_name().is_some_and(|last| last == name);
        let mut found = self.extra_dirs.iter().filter(named);
        match (found.next(), found.next()) {
            (Some(dir), None) => Ok(dir.as_path()),
            (Some(_), Some(_)) => Err(ExtraDirRefusal::Ambiguous {
                name: name.to_owned(),
            }),
            (None, _) => Err(ExtraDirRefusal::Unknown {
                name: name.to_owned(),
                available: self
                    .extra_dirs
                    .iter()
                    .filter_map(|dir| dir.file_name())
                    .map(|last| last.to_string_lossy().into_owned())
                    .collect(),
            }),
        }
    }
}

/// The unregister a [`ToolLease`] runs when it drops.
type OnDrop = Box<dyn FnOnce() + Send + Sync>;

/// One registration. Dropping it unregisters the token; later calls answer `session ended`.
pub struct ToolLease {
    /// The server the agent is handed: `SessionSpec.mcp`'s one entry.
    pub spec: McpServerSpec,
    /// B-21: `Some` for a `Transport::Cli` scope.
    pub prompt: Option<PromptPort>,
    /// MOD-11 R1 M2: the tools the scope is advertised, by their bare names, in `tools/list`
    /// order — what [`pre_approve`] reads. Empty unless the host says ([`ToolLease::with_tools`]).
    pub tools: Vec<String>,
    on_drop: Option<OnDrop>,
}

impl ToolLease {
    /// A lease that runs `on_drop` exactly once, when it is dropped.
    #[must_use]
    pub fn new(
        spec: McpServerSpec,
        prompt: Option<PromptPort>,
        on_drop: impl FnOnce() + Send + Sync + 'static,
    ) -> Self {
        Self {
            spec,
            prompt,
            tools: Vec::new(),
            on_drop: Some(Box::new(on_drop)),
        }
    }

    /// MOD-11 R1 M2: this lease, naming `tools` as the ones its scope is advertised.
    #[must_use]
    pub fn with_tools(mut self, tools: Vec<String>) -> Self {
        self.tools = tools;
        self
    }
}

/// MOD-11 R1 M2: htui's tools that are never pre-approved. `command_run` runs any command, so under
/// the default `ask` a human sees it; `permission_prompt` is `claude-cli`'s own permission channel.
/// MOD-152 D9: `command_start` runs one too and `command_cancel` ends one, so both ask;
/// `command_wait` and `command_output_read` run nothing and are pre-approved.
/// MOD-136 M2 S9: `item_enqueue` starts a run, so a person allows it (ANA-34 §7.1).
/// MOD-136 M4 S5: `coordinator_relay` opens a turn in another project, so a person allows it.
pub const ASKING_TOOLS: [&str; 6] = [
    "command_run",
    "command_start",
    "command_cancel",
    "item_enqueue",
    "coordinator_relay",
    "permission_prompt",
];

/// MOD-136 M2 S9: what [`RunStarter::start_run`] answers: the new run's id, or the refusal
/// sentence.
pub type StartFuture<'a> = Pin<Box<dyn Future<Output = Result<RunId, String>> + Send + 'a>>;

/// MOD-136 M2 S9: the host's way to start a run for `item_enqueue`, so the tool server never
/// reaches the store's `create_run` (which skips the engine's checks). Object-safe,
/// `Send + Sync`.
///
/// `start_run` starts a run of `item` as the Runs pane's start does, `Command::StartRun` in
/// `manual` mode over the item's default scope, the engine's deterministic `enqueue_on` checks
/// first; `Err` is the refusal sentence. `workspace` is the workspace the asking session's run
/// was queued from (`ToolScope::workspace_id`).
pub trait RunStarter: Send + Sync {
    /// Starts a run of `item`.
    ///
    /// # Errors
    ///
    /// The refusal sentence, which `item_enqueue` answers as `refused: <sentence>`.
    fn start_run(&self, item: ItemId, workspace: Option<WorkspaceId>) -> StartFuture<'_>;
}

/// MOD-136 M3 S9: what [`LateStarter`] answers until the runtime has bound the real starter.
pub const STARTER_NOT_READY: &str = "htui is still starting: ask again in a moment";

/// MOD-136 M3 S9: the `RunStarter` a production tool host is built with before the run runtime
/// exists. [`bind`](Self::bind) sets the real one once the runtime is configured; until then
/// `item_enqueue` is refused with [`STARTER_NOT_READY`], in words.
#[derive(Default)]
pub struct LateStarter(std::sync::OnceLock<std::sync::Arc<dyn RunStarter>>);

impl LateStarter {
    /// Binds `starter`; `false` (and `starter` dropped) when one is bound already, which stays.
    pub fn bind(&self, starter: std::sync::Arc<dyn RunStarter>) -> bool {
        self.0.set(starter).is_ok()
    }
}

impl core::fmt::Debug for LateStarter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("LateStarter")
            .field(&if self.0.get().is_some() {
                "bound"
            } else {
                "unbound"
            })
            .finish()
    }
}

impl RunStarter for LateStarter {
    fn start_run(&self, item: ItemId, workspace: Option<WorkspaceId>) -> StartFuture<'_> {
        match self.0.get() {
            Some(starter) => starter.start_run(item, workspace),
            None => Box::pin(async { Err(STARTER_NOT_READY.to_owned()) }),
        }
    }
}

/// MOD-136 M4 S5: who relays: the workspace coordinator turn whose `coordinator_relay` call it is,
/// from the tool's scope (I-1), never from its arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayFrom {
    /// The relaying turn's run.
    pub run: RunId,
    /// The relaying turn's owner (a workspace's coordinator).
    pub owner: CoordinatorOwner,
    /// The user the relaying turn runs for.
    pub user: UserId,
}

/// MOD-136 M4 S5: the turn a relay opened in the target project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayedOpened {
    /// The new turn's run.
    pub run: RunId,
    /// The new turn's step.
    pub step: StepId,
}

/// MOD-136 M4 S5: what [`TurnRelayer::relay`] answers: the opened turn, or the refusal sentence.
pub type RelayFuture<'a> = Pin<Box<dyn Future<Output = Result<RelayedOpened, String>> + Send + 'a>>;

/// MOD-136 M4 S5: the host's way to open a turn in a member project's coordinator for
/// `coordinator_relay`, so the tool server never reaches the store or a driver. Object-safe,
/// `Send + Sync`.
pub trait TurnRelayer: Send + Sync {
    /// Opens a turn of `project`'s coordinator that reads `text` as information and no consent,
    /// answering as soon as the turn is minted.
    ///
    /// # Errors
    ///
    /// The refusal sentence, which `coordinator_relay` answers as `refused: <sentence>`.
    fn relay(&self, from: RelayFrom, project: ProjectId, text: String) -> RelayFuture<'_>;
}

/// MOD-136 M4 S5: the `TurnRelayer` a production tool host is built with before the run runtime
/// exists ([`LateStarter`]'s shape). [`bind`](Self::bind) sets the real one; until then the relay
/// is refused with [`STARTER_NOT_READY`].
#[derive(Default)]
pub struct LateRelayer(std::sync::OnceLock<std::sync::Arc<dyn TurnRelayer>>);

impl LateRelayer {
    /// Binds `relayer`; `false` (and `relayer` dropped) when one is bound already, which stays.
    pub fn bind(&self, relayer: std::sync::Arc<dyn TurnRelayer>) -> bool {
        self.0.set(relayer).is_ok()
    }
}

impl core::fmt::Debug for LateRelayer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("LateRelayer")
            .field(&if self.0.get().is_some() {
                "bound"
            } else {
                "unbound"
            })
            .finish()
    }
}

impl TurnRelayer for LateRelayer {
    fn relay(&self, from: RelayFrom, project: ProjectId, text: String) -> RelayFuture<'_> {
        match self.0.get() {
            Some(relayer) => relayer.relay(from, project, text),
            None => Box::pin(async { Err(STARTER_NOT_READY.to_owned()) }),
        }
    }
}

/// MOD-136 M4 S5: the relayer's refusal when `slug`'s project has no usable coordinator agent.
#[must_use]
pub fn relay_has_no_agent(slug: &str) -> String {
    format!("`{slug}` has no coordinator agent: Settings sets one")
}

/// MOD-136 M4 S5: the relayer's refusal when `slug`'s coordinator has a live turn.
#[must_use]
pub fn relay_target_busy(slug: &str) -> String {
    format!("the `{slug}` coordinator is in a turn: relay again when it ends")
}

/// MOD-11 R1 M2: `tool` of the MCP server `server` as an agent calls it — and as both transports
/// title the call a permission request names: `mcp__<server>__<tool>`.
#[must_use]
pub fn qualified_tool_name(server: &str, tool: &str) -> String {
    format!("mcp__{server}__{tool}")
}

/// MOD-11 R1 M2: appends to `policy.rules` one `allow_once` per tool `lease` is advertised, except
/// [`ASKING_TOOLS`], matched on the tool's qualified name under the lease's server (whose name the
/// host sets from `htui_mcp::SERVER_NAME`).
///
/// Appended, so they run after every rule already there — the R-MCP-4 denials, a persona's rules
/// and the agent's own — and just ahead of the remembered choices and the default: they only
/// replace the default `ask`, never widen a persona (MOD-26 I-1: a `deny_kinds: [other]` reject
/// still wins on ACP, where htui's tools are kind `other`) nor override an operator's rule. A
/// policy whose default is not `ask` gets none: under `deny` (a persona's or the agent's) they
/// would widen it, and under `allow` the default already answers. Both the engine's `drive_once`
/// and the chat path call this once the lease is open — `drive_once` after the persona's narrowing
/// has set the default.
pub fn pre_approve(policy: &mut PermissionPolicy, lease: &ToolLease) {
    if policy.default != PermissionDefault::Ask {
        return;
    }
    let server = lease.spec.name.as_str();
    policy.rules.extend(
        lease
            .tools
            .iter()
            .filter(|tool| !ASKING_TOOLS.contains(&tool.as_str()))
            .map(|tool| PermissionRule {
                matcher: PermissionMatch {
                    tool_name: Some(qualified_tool_name(server, tool)),
                    ..PermissionMatch::default()
                },
                answer: PermissionOptionKind::AllowOnce,
                reason: format!("htui's own `{tool}` tool (MOD-11)"),
            }),
    );
}

/// MOD-127 M2 D9: the tool lists of one server a session launches: `allow` pre-approves, `deny`
/// removes. Bare tool names, as the server advertises them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpTools {
    /// The server's name: the `<name>` of `mcp__<name>__<tool>`.
    pub server: String,
    /// Tools pre-approved for the server.
    pub allow: Vec<String>,
    /// Tools removed from the agent.
    pub deny: Vec<String>,
}

/// MOD-127 M2 D7, D10: what one step launches of the run's frozen toolbox, and the record of why.
///
/// `specs` and `choices` come from one pass ([`plan_mcp`]), so the prompt's `mcp_choices` and the
/// session's `mcp` cannot disagree. `specs` hold resolved secret **values** and are for the
/// launch only: their `Debug` redacts them, and nothing here is persisted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpPlan {
    /// The servers to start after htui's own, by name bytes.
    pub specs: Vec<McpServerSpec>,
    /// Every resolved server, rendered or skipped, by name bytes.
    pub choices: Vec<McpChoice>,
    /// The lists of the rendered servers, in the order of `specs`.
    pub tools: Vec<McpTools>,
}

/// MOD-127 M2 D3, D7, D10: partitions a phase's frozen picks by what the step's agent can carry
/// and by the secrets the project supplies, and builds a spec for each server that launches.
///
/// Pure: no store, no clock, no secret provider. The rules, in order, per pick:
/// - the winning attachment is `off`: skipped `off`;
/// - the server's name is htui's own: `reserved_name`;
/// - the agent carries neither transport: `agent_unsupported`; carries the other one:
///   `transport_unsupported`;
/// - a `Secret` the transport's own field names (stdio: `env`; http: `headers`; a leftover field
///   of the other transport is neither resolved nor sent) is not in `secrets`: `secret_missing`
///   with that **name** (keys are case-sensitive, as the provider's are). The first one in order.
///
/// A pick whose index is outside the toolbox is dropped: a snapshot is written whole, so none is.
/// `toolbox: None` (a run made before M2) yields no pick and an empty plan.
#[must_use]
pub fn plan_mcp(
    toolbox: Option<&SnapshotToolbox>,
    picks: &[McpPick],
    caps: DriverCaps,
    secrets: &BTreeMap<String, String>,
) -> McpPlan {
    let Some(toolbox) = toolbox else {
        return McpPlan::default();
    };
    let mut rows: Vec<(&SnapshotMcpServer, &McpPick)> = picks
        .iter()
        .filter_map(|pick| {
            toolbox
                .servers
                .get(pick.server)
                .map(|server| (server, pick))
        })
        .collect();
    rows.sort_by(|(a, _), (b, _)| a.name.as_bytes().cmp(b.name.as_bytes()));
    let mut plan = McpPlan::default();
    for (server, pick) in rows {
        let (spec, outcome) = match launch_of(server, pick, caps, secrets) {
            Ok(spec) => (Some(spec), McpOutcome::Rendered),
            Err(reason) => (None, McpOutcome::Skipped(reason)),
        };
        plan.choices.push(McpChoice {
            server: server.id,
            name: server.name.clone(),
            level: pick.level,
            activation: if pick.active {
                htui_core::model::Activation::Always
            } else {
                htui_core::model::Activation::Off
            },
            active: pick.active,
            outcome,
        });
        if let Some(spec) = spec {
            plan.tools.push(McpTools {
                server: server.name.clone(),
                allow: server.allow.clone(),
                deny: server.deny.clone(),
            });
            plan.specs.push(spec);
        }
    }
    plan
}

/// [`plan_mcp`]'s verdict for one pick: the spec to launch, or why not.
fn launch_of(
    server: &SnapshotMcpServer,
    pick: &McpPick,
    caps: DriverCaps,
    secrets: &BTreeMap<String, String>,
) -> Result<McpServerSpec, SkipReason> {
    if !pick.active {
        return Err(SkipReason::Off);
    }
    if server.name == SERVER_NAME {
        return Err(SkipReason::ReservedName);
    }
    let (carries, other) = match server.transport {
        McpTransport::Stdio => (caps.mcp_stdio, caps.mcp_http),
        McpTransport::Http => (caps.mcp_http, caps.mcp_stdio),
    };
    if !carries {
        return Err(if other {
            SkipReason::TransportUnsupported
        } else {
            SkipReason::AgentUnsupported
        });
    }
    // Only the transport's own fields are resolved and sent: a leftover `headers` on a stdio row
    // (or `env` on an http one) cannot cause `secret_missing` and reaches no spec.
    Ok(match server.transport {
        McpTransport::Stdio => McpServerSpec {
            name: server.name.clone(),
            command: server.command.clone(),
            args: server.args.clone(),
            env: substitute(&server.env, secrets)?,
            transport: McpTransport::Stdio,
            url: None,
            headers: BTreeMap::new(),
        },
        McpTransport::Http => McpServerSpec {
            name: server.name.clone(),
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            transport: McpTransport::Http,
            url: server.url.clone(),
            headers: substitute(&server.headers, secrets)?,
        },
    })
}

/// A key's literal, or the project secret it names; the first name `secrets` lacks is the refusal.
fn substitute(
    values: &[(String, EnvValue)],
    secrets: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, SkipReason> {
    let mut resolved = BTreeMap::new();
    for (key, value) in values {
        let text = match value {
            EnvValue::Literal(text) => text.clone(),
            EnvValue::Secret(name) => secrets
                .get(name)
                .cloned()
                .ok_or_else(|| SkipReason::SecretMissing(name.clone()))?,
        };
        resolved.insert(key.clone(), text);
    }
    Ok(resolved)
}

/// MOD-127 M3 D7: what one step's launch adds to its agent's environment from the run's frozen
/// env presets, and the record of why.
///
/// `env` holds resolved secret **values** and is for the launch only: the `Debug` prints its keys
/// and never a value, and nothing here is persisted but `choices`, which carry names only.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EnvPlan {
    /// The merged variables: for one key, the value of the last preset to apply.
    pub env: BTreeMap<String, String>,
    /// Every resolved preset, applied or skipped, in the order they apply.
    pub choices: Vec<EnvChoice>,
}

impl EnvPlan {
    /// Lays `env` over `base` (the project's secrets map, D7), so a preset's key wins over a
    /// project secret of the same name.
    pub fn apply(self, base: &mut BTreeMap<String, String>) {
        base.extend(self.env);
    }
}

impl core::fmt::Debug for EnvPlan {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("EnvPlan")
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("choices", &self.choices)
            .finish()
    }
}

/// MOD-127 M3 D7, D10: the key-level merge of a phase's frozen env presets, and the record of
/// each.
///
/// Pure: no store, no clock, no secret provider. The presets apply in order of **level
/// ascending, then name bytes** (then id), so for one key the most specific level wins and, at
/// one level, the preset whose name sorts last; `choices` lists them in that order. Per pick:
/// - the winning attachment is `off`: skipped `off`, no key;
/// - a `Secret` an entry names is not in `secrets`: skipped `secret_missing` with that **name**
///   (the first in order), and the preset contributes **no** key, its literals included;
/// - else applied: every entry is set, and each key a later applied preset sets again records
///   that preset's name in `replaced_by` (the last one, whose value the agent gets).
///
/// `secrets` is the project's **unmerged** map, as [`plan_mcp`] reads it, so a preset's key
/// never satisfies another preset's or a server's `Secret`. A pick whose index is outside the
/// toolbox is dropped; `toolbox: None` (a run made before M3) plans nothing.
#[must_use]
pub fn plan_env(
    toolbox: Option<&SnapshotToolbox>,
    picks: &[TogglePick],
    secrets: &BTreeMap<String, String>,
) -> EnvPlan {
    let Some(toolbox) = toolbox else {
        return EnvPlan::default();
    };
    let mut rows: Vec<(&SnapshotEnvPreset, &TogglePick)> = picks
        .iter()
        .filter_map(|pick| {
            toolbox
                .env_presets
                .get(pick.index)
                .map(|preset| (preset, pick))
        })
        .collect();
    rows.sort_by(|(a, x), (b, y)| {
        x.level
            .cmp(&y.level)
            .then_with(|| a.name.as_bytes().cmp(b.name.as_bytes()))
            .then_with(|| a.id.as_uuid().cmp(&b.id.as_uuid()))
    });
    let mut plan = EnvPlan::default();
    // Per key, the choice that set it last: its name goes into every earlier setter's row.
    let mut last: BTreeMap<String, usize> = BTreeMap::new();
    for (preset, pick) in rows {
        let resolved = if pick.active {
            substitute(&preset.entries, secrets)
        } else {
            Err(SkipReason::Off)
        };
        let (outcome, keys) = match resolved {
            Ok(values) => {
                for key in values.keys() {
                    last.insert(key.clone(), plan.choices.len());
                }
                plan.env.extend(values);
                let keys = preset
                    .entries
                    .iter()
                    .map(|(key, value)| EnvKeyChoice {
                        key: key.clone(),
                        from: match value {
                            EnvValue::Literal(_) => EnvSource::Literal,
                            EnvValue::Secret(name) => EnvSource::Secret(name.clone()),
                        },
                        replaced_by: None,
                    })
                    .collect();
                (EnvOutcome::Applied, keys)
            }
            Err(reason) => (EnvOutcome::Skipped(reason), Vec::new()),
        };
        plan.choices.push(EnvChoice {
            preset: preset.id,
            name: preset.name.clone(),
            level: pick.level,
            activation: if pick.active {
                htui_core::model::Activation::Always
            } else {
                htui_core::model::Activation::Off
            },
            active: pick.active,
            outcome,
            keys,
        });
    }
    let winners: Vec<String> = plan.choices.iter().map(|c| c.name.clone()).collect();
    for (index, choice) in plan.choices.iter_mut().enumerate() {
        for key in &mut choice.keys {
            key.replaced_by = last
                .get(&key.key)
                .filter(|winner| **winner != index)
                .map(|winner| winners[*winner].clone());
        }
    }
    plan
}

/// MOD-127 M3 D9: a phase's frozen command picks as the prompt's `commands`, `off` ones
/// included (the assembler records them `off` and renders only the active ones, in name byte
/// order). A pick whose index is outside the toolbox is dropped; `toolbox: None` (a run made
/// before M3) yields none.
#[must_use]
pub fn frozen_commands(
    toolbox: Option<&SnapshotToolbox>,
    picks: &[TogglePick],
) -> Vec<FrozenCommand> {
    let Some(toolbox) = toolbox else {
        return Vec::new();
    };
    picks
        .iter()
        .filter_map(|pick| {
            toolbox
                .commands
                .get(pick.index)
                .map(|command| FrozenCommand {
                    id: command.id,
                    name: command.name.clone(),
                    body: command.body.clone(),
                    level: pick.level,
                    active: pick.active,
                })
        })
        .collect()
}

/// MOD-127 M2 D9: `server`'s `allow` tools pre-approved, as [`pre_approve`] does for htui's own:
/// one `allow_once` per tool, matched on `mcp__<server>__<tool>` and appended after every rule
/// the policy holds, and only under the default `ask`. A tool the server also lists in `deny` is
/// left unapproved. Empty `allow` appends nothing: the existing policy decides.
pub fn pre_approve_server(policy: &mut PermissionPolicy, server: &str, tools: &McpTools) {
    if policy.default != PermissionDefault::Ask {
        return;
    }
    policy.rules.extend(
        tools
            .allow
            .iter()
            .filter(|tool| !tools.deny.contains(tool))
            .map(|tool| PermissionRule {
                matcher: PermissionMatch {
                    tool_name: Some(qualified_tool_name(server, tool)),
                    ..PermissionMatch::default()
                },
                answer: PermissionOptionKind::AllowOnce,
                reason: format!("`{server}`'s `{tool}` tool, allowed on the server (MOD-127)"),
            }),
    );
}

/// MOD-127 M2 D9: applies `plan`'s tool lists to a session. Each rendered server's `deny` becomes
/// a `RejectOnce` rule at the **front** of `policy.rules`, ahead of every allow rule (rules run in
/// order), and its qualified name joins `deny` (`ToolExposure.deny`, which the CLI turns into
/// `--disallowedTools`); then its `allow` list is pre-approved ([`pre_approve_server`]).
/// `ToolExposure.allow` is never touched: it is a real allow-list, and an MCP `allow` must not
/// restrict.
pub fn apply_mcp_tools(policy: &mut PermissionPolicy, deny: &mut Vec<String>, plan: &McpPlan) {
    let mut rejects = Vec::new();
    for tools in &plan.tools {
        for tool in &tools.deny {
            let name = qualified_tool_name(&tools.server, tool);
            rejects.push(PermissionRule {
                matcher: PermissionMatch {
                    tool_name: Some(name.clone()),
                    ..PermissionMatch::default()
                },
                answer: PermissionOptionKind::RejectOnce,
                reason: format!(
                    "`{}`'s `{tool}` tool, denied on the server (MOD-127)",
                    tools.server
                ),
            });
            if !deny.contains(&name) {
                deny.push(name);
            }
        }
    }
    policy.rules.splice(0..0, rejects);
    for tools in &plan.tools {
        pre_approve_server(policy, &tools.server, tools);
    }
}

impl Drop for ToolLease {
    fn drop(&mut self) {
        if let Some(unregister) = self.on_drop.take() {
            unregister();
        }
    }
}

impl core::fmt::Debug for ToolLease {
    /// The spec's own `Debug` redacts every env value, so the token never prints (I-6).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ToolLease")
            .field("spec", &self.spec)
            .field("prompt", &self.prompt.as_ref().map(PromptPort::id))
            .field("tools", &self.tools)
            .finish_non_exhaustive()
    }
}

/// Why a lease could not be opened. The engine fails the step as a driver error (D10).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolHostError {
    /// The host has no store to write to (the TUI's offline backend).
    #[error("htui's tools cannot be hosted offline: no store to write to")]
    Offline,
    /// The listener could not bind, or its directory is not private.
    #[error("htui's MCP listener could not start: {0}")]
    Listener(String),
}

/// Hosts htui's tools for one session at a time. Object-safe, `Send + Sync`.
pub trait ToolHost: Send + Sync + core::fmt::Debug {
    /// Registers `scope` and answers the lease that serves it.
    ///
    /// # Errors
    ///
    /// [`ToolHostError`].
    fn open(&self, scope: ToolScope) -> Result<ToolLease, ToolHostError>;

    /// MOD-44 P29a: [`open`](Self::open), with the session's `command_run` carried by `shell`
    /// (a run's container) when it is `Some`. A host with no command queue of its own ignores
    /// `shell`.
    ///
    /// # Errors
    ///
    /// [`ToolHostError`].
    fn open_placed(
        &self,
        scope: ToolScope,
        shell: Option<std::sync::Arc<dyn crate::verify::CommandShell>>,
    ) -> Result<ToolLease, ToolHostError>;

    /// MOD-117 D8: [`open_placed`](Self::open_placed) for a run step, whose session also gets
    /// `env` (the run's components' vars and passwords) for the commands it runs and `env`'s
    /// mask over its scrubber. A host whose commands never run here (a placed shell, a test
    /// host) ignores `env`: the default is `open_placed`. A chat never calls it (Q-C).
    ///
    /// # Errors
    ///
    /// [`ToolHostError`].
    fn open_step(
        &self,
        scope: ToolScope,
        shell: Option<std::sync::Arc<dyn crate::verify::CommandShell>>,
        env: crate::secrets::StepEnv,
    ) -> Result<ToolLease, ToolHostError> {
        let _ = env;
        self.open_placed(scope, shell)
    }

    /// B-19: stops the listener, removes the socket and its directory, ends every session.
    fn close(&self);

    /// MOD-44 M2 P24: this box's listener address, binding it on first use; `None` for a host
    /// with none. A run on a container target mounts this socket file as its relay.
    ///
    /// # Errors
    ///
    /// [`ToolHostError::Listener`] when the listener cannot bind.
    fn relay_address(&self) -> Result<Option<String>, ToolHostError> {
        Ok(None)
    }

    /// MOD-44 M2 P24: `spec` as an agent on a target reaches it: `binary` started, `address`
    /// dialled; the name, the arguments and the token unchanged. A host with no relay answers
    /// `spec` as it is.
    fn relayed(&self, spec: &McpServerSpec, binary: &str, address: &str) -> McpServerSpec {
        let _ = (binary, address);
        spec.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use htui_agent::driver::{
        DriverCaps, McpServerSpec, PermissionMatch, PermissionPolicy, PermissionRule,
    };
    use htui_agent::event::{PermissionOption, PermissionOptionKind, ToolCallEvent, ToolKind};
    use htui_agent::permission::evaluate;
    use htui_core::model::{
        Activation, BindingLevel, EnvValue, McpPick, McpTransport, SERVER_NAME, SnapshotCommand,
        SnapshotEnvPreset, SnapshotMcpServer, SnapshotToolbox, TogglePick,
    };
    use htui_core::prompt::{EnvKeyChoice, EnvOutcome, EnvSource, McpOutcome, SkipReason};

    use std::path::{Path, PathBuf};

    use super::{
        ASKING_TOOLS, EnvPlan, ExtraDirRefusal, LateRelayer, McpPlan, McpTools, RelayFrom,
        RelayFuture, RelayedOpened, RunStarter, STARTER_NOT_READY, StartFuture, ToolLease,
        ToolScope, TurnRelayer, apply_mcp_tools, frozen_commands, plan_env, plan_mcp, pre_approve,
        pre_approve_server, relay_has_no_agent, relay_target_busy,
    };

    const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn spec() -> McpServerSpec {
        McpServerSpec {
            name: "htui".to_owned(),
            command: "/proc/1/exe".to_owned(),
            args: vec!["mcp".to_owned()],
            env: BTreeMap::from([
                (
                    "HTUI_MCP_ADDR".to_owned(),
                    "/run/user/1/htui-mcp-1-abcd/s".to_owned(),
                ),
                ("HTUI_MCP_TOKEN".to_owned(), SECRET.to_owned()),
            ]),
            ..McpServerSpec::default()
        }
    }

    #[test]
    fn dropping_a_lease_runs_its_unregister_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let lease = ToolLease::new(spec(), None, move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "nothing runs before the drop"
        );
        drop(lease);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "the drop runs the unregister once"
        );
    }

    fn advertising(tools: &[&str]) -> ToolLease {
        ToolLease::new(spec(), None, || {})
            .with_tools(tools.iter().map(|tool| (*tool).to_owned()).collect())
    }

    fn call(title: &str) -> ToolCallEvent {
        ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: title.to_owned(),
            tool_kind: ToolKind::Other,
            input: serde_json::json!({}),
            locations: Vec::new(),
        }
    }

    fn options() -> Vec<PermissionOption> {
        [
            ("allow-once", PermissionOptionKind::AllowOnce),
            ("reject-once", PermissionOptionKind::RejectOnce),
        ]
        .into_iter()
        .map(|(id, kind)| PermissionOption {
            id: id.to_owned(),
            label: id.to_owned(),
            kind,
        })
        .collect()
    }

    /// MOD-11 R1 M2, MOD-152 D9: one `allow_once` per advertised tool, named as both transports
    /// title it, appended after every rule the policy already holds; the [`ASKING_TOOLS`] get
    /// none, and neither does a tool the scope does not advertise.
    #[test]
    fn pre_approve_appends_one_allow_per_advertised_tool_but_the_asking_ones() {
        let operator = PermissionRule {
            matcher: PermissionMatch {
                tool_name: Some("Write".to_owned()),
                ..PermissionMatch::default()
            },
            answer: PermissionOptionKind::RejectOnce,
            reason: "the operator's".to_owned(),
        };
        let mut policy = PermissionPolicy {
            rules: vec![operator.clone()],
            ..PermissionPolicy::default()
        };
        let lease = advertising(&[
            "box_profile",
            "document_write",
            "command_run",
            "command_start",
            "command_wait",
            "command_cancel",
            "command_output_read",
            "item_enqueue",
            "permission_prompt",
        ]);
        pre_approve(&mut policy, &lease);

        assert_eq!(
            policy.rules.first(),
            Some(&operator),
            "the operator's rule stays first"
        );
        let named: Vec<(Option<&str>, PermissionOptionKind)> = policy.rules[1..]
            .iter()
            .map(|rule| (rule.matcher.tool_name.as_deref(), rule.answer))
            .collect();
        assert_eq!(
            named,
            [
                (
                    Some("mcp__htui__box_profile"),
                    PermissionOptionKind::AllowOnce
                ),
                (
                    Some("mcp__htui__document_write"),
                    PermissionOptionKind::AllowOnce
                ),
                (
                    Some("mcp__htui__command_wait"),
                    PermissionOptionKind::AllowOnce
                ),
                (
                    Some("mcp__htui__command_output_read"),
                    PermissionOptionKind::AllowOnce
                ),
            ]
        );
        assert!(
            policy.rules[1..].iter().all(|rule| rule.matcher
                == PermissionMatch {
                    tool_name: rule.matcher.tool_name.clone(),
                    ..PermissionMatch::default()
                }),
            "a name rule only"
        );

        let answer = |title: &str| evaluate(&policy, Some(&call(title)), &options());
        assert_eq!(
            answer("mcp__htui__document_write").map(|answer| answer.kind),
            Some(PermissionOptionKind::AllowOnce)
        );
        for asking in ASKING_TOOLS {
            assert_eq!(
                answer(&format!("mcp__htui__{asking}")),
                None,
                "{asking} asks"
            );
        }
        assert_eq!(
            answer("mcp__htui__note_add"),
            None,
            "an unadvertised tool asks"
        );
        assert_eq!(
            answer("mcp__other__document_write"),
            None,
            "another server's asks"
        );
    }

    /// MOD-152 D9, MOD-136 M2 S9, M4 S5: the asking set is exactly the tools that run or stop a
    /// command, the CLI's own permission channel, the request to start a run and the request to
    /// open a turn in another project (ANA-34 §7.1: a person allows both); the two read-only
    /// command tools are pre-approved.
    #[test]
    fn the_asking_tools_are_the_command_runners_the_permission_channel_the_enqueue_and_the_relay_requests()
     {
        assert_eq!(
            ASKING_TOOLS,
            [
                "command_run",
                "command_start",
                "command_cancel",
                "item_enqueue",
                "coordinator_relay",
                "permission_prompt"
            ]
        );
    }

    /// MOD-136 M4 S5: `coordinator_relay` opens a turn in another project, so a lease that
    /// advertises it still leaves it to ask while its neighbours are pre-approved.
    #[test]
    fn pre_approve_leaves_coordinator_relay_asking() {
        let mut policy = PermissionPolicy::default();
        pre_approve(
            &mut policy,
            &advertising(&["run_query", "coordinator_relay"]),
        );
        let named: Vec<Option<&str>> = policy
            .rules
            .iter()
            .map(|rule| rule.matcher.tool_name.as_deref())
            .collect();
        assert_eq!(named, [Some("mcp__htui__run_query")]);
        assert_eq!(
            evaluate(
                &policy,
                Some(&call("mcp__htui__coordinator_relay")),
                &options()
            ),
            None,
            "the relay asks"
        );
    }

    fn relay_from() -> RelayFrom {
        RelayFrom {
            run: htui_core::fixtures::ids::RUN_1,
            owner: htui_core::model::CoordinatorOwner::Workspace {
                workspace: htui_core::fixtures::ids::WORKSPACE_PLATFORM,
                scope_row: htui_core::fixtures::ids::PROJECT_HTUI,
            },
            user: htui_core::fixtures::ids::USER,
        }
    }

    /// MOD-136 M4 S5: `TurnRelayer` is object safe; a [`LateRelayer`] refuses with
    /// [`STARTER_NOT_READY`] until bound, then delegates, and a second `bind` answers `false`
    /// and keeps the first.
    #[tokio::test]
    async fn a_late_relayer_refuses_until_bound_then_delegates_and_keeps_the_first() {
        use htui_core::fixtures::ids;

        struct Opening(htui_core::model::RunId);
        impl TurnRelayer for Opening {
            fn relay(
                &self,
                from: RelayFrom,
                project: htui_core::model::ProjectId,
                text: String,
            ) -> RelayFuture<'_> {
                let run = self.0;
                Box::pin(async move {
                    assert_eq!(from, relay_from());
                    assert_eq!(project, ids::PROJECT_HTUI);
                    assert_eq!(text, "hello");
                    Ok(RelayedOpened {
                        run,
                        step: ids::STEP_PRD,
                    })
                })
            }
        }

        let late = LateRelayer::default();
        assert_eq!(format!("{late:?}"), "LateRelayer(\"unbound\")");
        assert_eq!(
            late.relay(relay_from(), ids::PROJECT_HTUI, "hello".to_owned())
                .await,
            Err(STARTER_NOT_READY.to_owned())
        );

        assert!(late.bind(Arc::new(Opening(ids::RUN_2))));
        assert_eq!(format!("{late:?}"), "LateRelayer(\"bound\")");
        assert!(
            !late.bind(Arc::new(Opening(ids::RUN_3))),
            "a second bind is refused"
        );
        assert_eq!(
            late.relay(relay_from(), ids::PROJECT_HTUI, "hello".to_owned())
                .await,
            Ok(RelayedOpened {
                run: ids::RUN_2,
                step: ids::STEP_PRD
            }),
            "the first binding stays"
        );
    }

    /// MOD-136 M4 S5: the relayer's two refusal sentences.
    #[test]
    fn the_relay_sentences_are_pinned() {
        assert_eq!(
            relay_has_no_agent("htui"),
            "`htui` has no coordinator agent: Settings sets one"
        );
        assert_eq!(
            relay_target_busy("htui"),
            "the `htui` coordinator is in a turn: relay again when it ends"
        );
    }

    /// MOD-136 M2 S9: `RunStarter` is object safe, so a host hands the tool server an
    /// `Arc<dyn RunStarter>`, and its refusal sentence reaches the caller as it was written.
    #[tokio::test]
    async fn a_run_starter_is_object_safe_and_answers_its_refusal() {
        use htui_core::fixtures::ids;

        struct Refusing;
        impl RunStarter for Refusing {
            fn start_run(
                &self,
                _item: htui_core::model::ItemId,
                _workspace: Option<htui_core::model::WorkspaceId>,
            ) -> StartFuture<'_> {
                Box::pin(async { Err("item `HTUI-FEAT-1` is closed".to_owned()) })
            }
        }

        let starter: Arc<dyn RunStarter> = Arc::new(Refusing);
        assert_eq!(
            starter
                .start_run(ids::HTUI_FEAT_1, Some(ids::WORKSPACE_PLATFORM))
                .await,
            Err("item `HTUI-FEAT-1` is closed".to_owned())
        );
    }

    /// MOD-127 M3 D11 (`R-AGT-11`): `toolbox_add` adds an entry unasked, so it is not one of the
    /// [`ASKING_TOOLS`] and a lease that advertises it pre-approves it under `ask`.
    #[test]
    fn it_is_pre_approved_not_asked() {
        assert!(!ASKING_TOOLS.contains(&"toolbox_add"));
        let mut policy = PermissionPolicy::default();
        pre_approve(&mut policy, &advertising(&["box_profile", "toolbox_add"]));
        let named: Vec<(Option<&str>, PermissionOptionKind)> = policy
            .rules
            .iter()
            .map(|rule| (rule.matcher.tool_name.as_deref(), rule.answer))
            .collect();
        assert_eq!(
            named,
            [
                (
                    Some("mcp__htui__box_profile"),
                    PermissionOptionKind::AllowOnce
                ),
                (
                    Some("mcp__htui__toolbox_add"),
                    PermissionOptionKind::AllowOnce
                ),
            ]
        );
    }

    fn scope_with(extra_dirs: &[&str]) -> ToolScope {
        use htui_core::fixtures::ids;
        use htui_core::model::Transport;
        use htui_core::prompt::render::HostnameLine;
        use htui_core::store::StepFence;
        ToolScope {
            run_id: ids::RUN_2,
            step_id: ids::STEP_R2_PRD,
            project_id: ids::PROJECT_HTUI,
            workspace_id: None,
            item_id: None,
            box_id: ids::BOX,
            work_box_id: ids::BOX,
            user: ids::USER,
            fence: StepFence::Unleased,
            output_kind: None,
            hostname: HostnameLine::Omitted,
            command_queue: true,
            cwd: PathBuf::from("/work/main"),
            extra_dirs: extra_dirs.iter().map(PathBuf::from).collect(),
            transport: Transport::Acp,
            toolbox_writes: false,
            coordinator: None,
        }
    }

    /// MOD-152 D11: a repo name is the directory's final path component.
    #[test]
    fn extra_dir_resolves_by_the_final_path_component() {
        let scope = scope_with(&["/work/docs", "/srv/other/api"]);
        assert_eq!(scope.extra_dir("api"), Ok(Path::new("/srv/other/api")));
        assert_eq!(scope.extra_dir("docs"), Ok(Path::new("/work/docs")));
    }

    /// MOD-152 D11: an unknown name lists the names there are; two directories with one name are
    /// refused rather than guessed.
    #[test]
    fn extra_dir_refuses_unknown_and_ambiguous_names() {
        let scope = scope_with(&["/work/docs", "/srv/a/api", "/srv/b/api"]);
        assert_eq!(
            scope.extra_dir("nope"),
            Err(ExtraDirRefusal::Unknown {
                name: "nope".to_owned(),
                available: vec!["docs".to_owned(), "api".to_owned(), "api".to_owned()],
            })
        );
        assert_eq!(
            scope.extra_dir("api"),
            Err(ExtraDirRefusal::Ambiguous {
                name: "api".to_owned()
            })
        );
        assert_eq!(scope.extra_dir("docs"), Ok(Path::new("/work/docs")));
        assert_eq!(
            scope_with(&[]).extra_dir("docs"),
            Err(ExtraDirRefusal::Unknown {
                name: "docs".to_owned(),
                available: Vec::new(),
            })
        );
    }

    /// MOD-136 S10: a scope names its coordinator owner and answers it from
    /// `coordinator_owner()`; the owner's project is the run's (a workspace's scope row). A scope
    /// built the way every runtime builds one today names none.
    #[test]
    fn a_scope_names_its_coordinator_owner() {
        use htui_core::fixtures::ids;
        use htui_core::model::CoordinatorOwner;
        assert_eq!(scope_with(&[]).coordinator_owner(), None);

        let scope_row = htui_core::model::ProjectId::new();
        let owner = CoordinatorOwner::Workspace {
            workspace: ids::WORKSPACE_PLATFORM,
            scope_row,
        };
        let scope = ToolScope {
            project_id: scope_row,
            workspace_id: Some(ids::WORKSPACE_PLATFORM),
            coordinator: Some(owner),
            ..scope_with(&[])
        };
        assert_eq!(scope.coordinator_owner(), Some(owner));
        assert_eq!(
            scope.coordinator_owner().map(CoordinatorOwner::project),
            Some(scope.project_id),
            "the owner's project is the run's"
        );

        let project = ToolScope {
            coordinator: Some(CoordinatorOwner::Project(ids::PROJECT_HTUI)),
            ..scope_with(&[])
        };
        assert_eq!(
            project.coordinator_owner(),
            Some(CoordinatorOwner::Project(ids::PROJECT_HTUI))
        );
    }

    /// MOD-11 R1 M2, MOD-26 I-1: a rule already in the policy — a persona's `other` reject, an
    /// operator's — wins over the pre-approval, which only replaces the default `ask`.
    #[test]
    fn a_persona_other_reject_still_wins() {
        let mut policy = PermissionPolicy {
            rules: vec![PermissionRule {
                matcher: PermissionMatch {
                    tool_kind: Some("other".to_owned()),
                    ..PermissionMatch::default()
                },
                answer: PermissionOptionKind::RejectOnce,
                reason: "persona reviewer denies other".to_owned(),
            }],
            ..PermissionPolicy::default()
        };
        pre_approve(&mut policy, &advertising(&["document_write"]));
        let answer = evaluate(
            &policy,
            Some(&call("mcp__htui__document_write")),
            &options(),
        )
        .expect("a rule answers");
        assert_eq!(answer.kind, PermissionOptionKind::RejectOnce);
        assert_eq!(answer.reason, "persona reviewer denies other");
    }

    /// MOD-11 R1 M2: a policy whose default is not `ask` gets no pre-approval. Under `deny` — a
    /// persona's `permission-default: deny`, an agent row's — htui's tools stay rejected by the
    /// default (MOD-26 I-1: never widened); under `allow` the default already allows them.
    #[test]
    fn a_default_that_does_not_ask_gets_no_pre_approval() {
        use htui_agent::driver::PermissionDefault;
        use htui_agent::permission::PolicyStage;

        for (default, kind) in [
            (PermissionDefault::Deny, PermissionOptionKind::RejectOnce),
            (PermissionDefault::Allow, PermissionOptionKind::AllowOnce),
        ] {
            let mut policy = PermissionPolicy {
                default,
                ..PermissionPolicy::default()
            };
            pre_approve(&mut policy, &advertising(&["document_write", "note_add"]));
            assert!(policy.rules.is_empty(), "{default:?}: {:?}", policy.rules);
            let answer = evaluate(
                &policy,
                Some(&call("mcp__htui__document_write")),
                &options(),
            )
            .expect("the default answers");
            assert_eq!(answer.kind, kind, "{default:?}");
            assert_eq!(answer.stage, PolicyStage::Default, "{default:?}");
        }
    }

    #[test]
    fn lease_debug_prints_no_env_value() {
        let (port, _ask) = htui_agent::prompt_bridge::bridge();
        let id = port.id();
        let lease = ToolLease::new(spec(), Some(port), || {});
        let debug = format!("{lease:?}");
        assert!(!debug.contains(SECRET), "the token leaked: {debug}");
        assert!(
            debug.contains("HTUI_MCP_TOKEN"),
            "the key stays visible: {debug}"
        );
        assert!(
            debug.contains(&id.to_string()),
            "the prompt id is shown: {debug}"
        );
    }

    // -- MOD-127 M2 T6: `plan_mcp`, `pre_approve_server`, `apply_mcp_tools` ---------------------

    const DOCS_TOKEN: &str = "sentinel-docs-token-value-0001";

    fn frozen(name: &str, transport: McpTransport) -> SnapshotMcpServer {
        SnapshotMcpServer {
            id: htui_core::model::McpServerId::new(),
            name: name.to_owned(),
            description: String::new(),
            transport,
            command: if transport == McpTransport::Stdio {
                format!("{name}-server")
            } else {
                String::new()
            },
            args: if transport == McpTransport::Stdio {
                vec!["--stdio".to_owned()]
            } else {
                Vec::new()
            },
            url: (transport == McpTransport::Http).then(|| format!("https://{name}.test/rpc")),
            headers: Vec::new(),
            env: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
        }
    }

    fn toolbox(servers: Vec<SnapshotMcpServer>) -> (SnapshotToolbox, Vec<McpPick>) {
        let picks = (0..servers.len())
            .map(|server| McpPick {
                server,
                level: BindingLevel::Project,
                active: true,
            })
            .collect();
        (
            SnapshotToolbox {
                servers,
                commands: Vec::new(),
                env_presets: Vec::new(),
            },
            picks,
        )
    }

    fn caps(stdio: bool, http: bool) -> DriverCaps {
        DriverCaps {
            mcp_stdio: stdio,
            mcp_http: http,
            ..DriverCaps::default()
        }
    }

    fn names(plan: &McpPlan) -> Vec<&str> {
        plan.specs.iter().map(|spec| spec.name.as_str()).collect()
    }

    fn outcomes(plan: &McpPlan) -> Vec<(&str, McpOutcome)> {
        plan.choices
            .iter()
            .map(|choice| (choice.name.as_str(), choice.outcome.clone()))
            .collect()
    }

    #[test]
    fn renders_servers_by_name_bytes() {
        let (toolbox, picks) = toolbox(vec![
            frozen("zulu", McpTransport::Stdio),
            frozen("alpha", McpTransport::Stdio),
            frozen("Mid", McpTransport::Stdio),
        ]);
        let plan = plan_mcp(Some(&toolbox), &picks, caps(true, true), &BTreeMap::new());
        assert_eq!(names(&plan), ["Mid", "alpha", "zulu"], "byte order");
        assert!(
            plan.choices
                .iter()
                .all(|choice| choice.outcome == McpOutcome::Rendered)
        );
        let alpha = &plan.specs[1];
        assert_eq!(
            (alpha.command.as_str(), alpha.args.as_slice()),
            ("alpha-server", ["--stdio".to_owned()].as_slice())
        );
        assert_eq!(alpha.transport, McpTransport::Stdio);
    }

    #[test]
    fn an_off_server_is_listed_not_rendered() {
        let (toolbox, mut picks) = toolbox(vec![
            frozen("docs", McpTransport::Stdio),
            frozen("wiki", McpTransport::Stdio),
        ]);
        picks[0].active = false;
        let plan = plan_mcp(Some(&toolbox), &picks, caps(true, true), &BTreeMap::new());
        assert_eq!(names(&plan), ["wiki"]);
        assert_eq!(
            outcomes(&plan),
            [
                ("docs", McpOutcome::Skipped(SkipReason::Off)),
                ("wiki", McpOutcome::Rendered)
            ]
        );
        assert!(!plan.choices[0].active);
        assert_eq!(plan.choices[0].activation, Activation::Off);
    }

    #[test]
    fn a_cli_agent_gets_http() {
        let (toolbox, picks) = toolbox(vec![frozen("web", McpTransport::Http)]);
        let plan = plan_mcp(Some(&toolbox), &picks, caps(true, true), &BTreeMap::new());
        let spec = &plan.specs[0];
        assert_eq!(spec.transport, McpTransport::Http);
        assert_eq!(spec.url.as_deref(), Some("https://web.test/rpc"));
        assert_eq!(spec.command, "");
    }

    #[test]
    fn an_acp_agent_skips_http_with_a_reason() {
        let (toolbox, picks) = toolbox(vec![
            frozen("local", McpTransport::Stdio),
            frozen("web", McpTransport::Http),
        ]);
        let plan = plan_mcp(Some(&toolbox), &picks, caps(true, false), &BTreeMap::new());
        assert_eq!(names(&plan), ["local"]);
        assert_eq!(
            outcomes(&plan),
            [
                ("local", McpOutcome::Rendered),
                ("web", McpOutcome::Skipped(SkipReason::TransportUnsupported))
            ]
        );
    }

    #[test]
    fn an_unsupported_agent_skips_every_server_and_the_run_starts() {
        let (toolbox, picks) = toolbox(vec![
            frozen("local", McpTransport::Stdio),
            frozen("web", McpTransport::Http),
        ]);
        let plan = plan_mcp(Some(&toolbox), &picks, caps(false, false), &BTreeMap::new());
        assert!(plan.specs.is_empty() && plan.tools.is_empty());
        assert_eq!(
            outcomes(&plan),
            [
                ("local", McpOutcome::Skipped(SkipReason::AgentUnsupported)),
                ("web", McpOutcome::Skipped(SkipReason::AgentUnsupported))
            ]
        );
    }

    #[test]
    fn a_missing_secret_skips_that_server_only() {
        let mut docs = frozen("docs", McpTransport::Stdio);
        docs.env = vec![("API".to_owned(), EnvValue::Secret("DOCS_TOKEN".to_owned()))];
        let mut web = frozen("web", McpTransport::Http);
        web.headers = vec![(
            "X-Api".to_owned(),
            EnvValue::Secret("docs_token".to_owned()),
        )];
        let (toolbox, picks) = toolbox(vec![docs, frozen("plain", McpTransport::Stdio), web]);
        // The provider supplies `DOCS_TOKEN` only: names are case-sensitive.
        let secrets = BTreeMap::from([("DOCS_TOKEN".to_owned(), DOCS_TOKEN.to_owned())]);
        let plan = plan_mcp(Some(&toolbox), &picks, caps(true, true), &secrets);
        assert_eq!(names(&plan), ["docs", "plain"]);
        assert_eq!(
            outcomes(&plan)[2],
            (
                "web",
                McpOutcome::Skipped(SkipReason::SecretMissing("docs_token".to_owned()))
            )
        );
        // An empty map (a provider-less project) skips every secret-bearing server.
        let bare = plan_mcp(Some(&toolbox), &picks, caps(true, true), &BTreeMap::new());
        assert_eq!(names(&bare), ["plain"]);
    }

    /// R2: a server resolves its own transport's fields only. A leftover `headers` on a stdio
    /// row, or a leftover `env` on an http row, is neither resolved nor sent, so it cannot cause
    /// `secret_missing` and cannot put a value in a spec that has no use for it.
    #[test]
    fn a_leftover_field_of_the_other_transport_is_neither_resolved_nor_sent() {
        let mut stdio = frozen("local", McpTransport::Stdio);
        stdio.headers = vec![(
            "Authorization".to_owned(),
            EnvValue::Secret("LEFTOVER_HEADER".to_owned()),
        )];
        stdio.env = vec![("MODE".to_owned(), EnvValue::Literal("fast".to_owned()))];
        let mut http = frozen("web", McpTransport::Http);
        http.env = vec![(
            "API".to_owned(),
            EnvValue::Secret("LEFTOVER_ENV".to_owned()),
        )];
        http.headers = vec![("X-Mode".to_owned(), EnvValue::Literal("fast".to_owned()))];
        let (toolbox, picks) = toolbox(vec![stdio, http]);
        // Neither leftover secret is supplied; a value is supplied under both names to show it is
        // never read either.
        let secrets = BTreeMap::from([
            ("LEFTOVER_HEADER".to_owned(), DOCS_TOKEN.to_owned()),
            ("LEFTOVER_ENV".to_owned(), DOCS_TOKEN.to_owned()),
        ]);
        for secrets in [&BTreeMap::new(), &secrets] {
            let plan = plan_mcp(Some(&toolbox), &picks, caps(true, true), secrets);
            assert_eq!(
                outcomes(&plan),
                [
                    ("local", McpOutcome::Rendered),
                    ("web", McpOutcome::Rendered)
                ]
            );
            let (local, web) = (&plan.specs[0], &plan.specs[1]);
            assert!(local.headers.is_empty(), "stdio sends no headers");
            assert_eq!(local.env.get("MODE").map(String::as_str), Some("fast"));
            assert!(web.env.is_empty(), "http sends no env");
            assert_eq!(web.headers.get("X-Mode").map(String::as_str), Some("fast"));
            assert!(!format!("{plan:?}").contains(DOCS_TOKEN));
        }
    }

    #[test]
    fn a_missing_secret_in_the_transports_own_field_still_skips() {
        let mut stdio = frozen("local", McpTransport::Stdio);
        stdio.env = vec![("API".to_owned(), EnvValue::Secret("GONE_ENV".to_owned()))];
        let mut http = frozen("web", McpTransport::Http);
        http.headers = vec![(
            "Authorization".to_owned(),
            EnvValue::Secret("GONE_HEADER".to_owned()),
        )];
        let (toolbox, picks) = toolbox(vec![stdio, http]);
        let plan = plan_mcp(Some(&toolbox), &picks, caps(true, true), &BTreeMap::new());
        assert_eq!(
            outcomes(&plan),
            [
                (
                    "local",
                    McpOutcome::Skipped(SkipReason::SecretMissing("GONE_ENV".to_owned()))
                ),
                (
                    "web",
                    McpOutcome::Skipped(SkipReason::SecretMissing("GONE_HEADER".to_owned()))
                )
            ]
        );
    }

    #[test]
    fn a_secret_value_reaches_the_spec_and_no_record() {
        let mut docs = frozen("docs", McpTransport::Stdio);
        docs.env = vec![
            ("API".to_owned(), EnvValue::Secret("DOCS_TOKEN".to_owned())),
            ("MODE".to_owned(), EnvValue::Literal("fast".to_owned())),
        ];
        let mut web = frozen("web", McpTransport::Http);
        web.headers = vec![(
            "Authorization".to_owned(),
            EnvValue::Secret("DOCS_TOKEN".to_owned()),
        )];
        let (toolbox, picks) = toolbox(vec![docs, web]);
        let secrets = BTreeMap::from([("DOCS_TOKEN".to_owned(), DOCS_TOKEN.to_owned())]);
        let plan = plan_mcp(Some(&toolbox), &picks, caps(true, true), &secrets);

        assert_eq!(
            plan.specs[0].env,
            BTreeMap::from([
                ("API".to_owned(), DOCS_TOKEN.to_owned()),
                ("MODE".to_owned(), "fast".to_owned())
            ])
        );
        assert_eq!(
            plan.specs[1]
                .headers
                .get("Authorization")
                .map(String::as_str),
            Some(DOCS_TOKEN)
        );
        // The record, the tool lists and every Debug leave the value out.
        let record = serde_json::to_string(&plan.choices).expect("encodes");
        assert!(!record.contains(DOCS_TOKEN), "{record}");
        assert!(!format!("{plan:?}").contains(DOCS_TOKEN), "{plan:?}");
        assert!(
            !serde_json::to_string(&toolbox.servers)
                .expect("encodes")
                .contains(DOCS_TOKEN),
            "the frozen set holds names only"
        );
    }

    #[test]
    fn a_reserved_name_is_dropped() {
        let (toolbox, picks) = toolbox(vec![
            frozen(SERVER_NAME, McpTransport::Stdio),
            frozen("docs", McpTransport::Stdio),
        ]);
        let plan = plan_mcp(Some(&toolbox), &picks, caps(true, true), &BTreeMap::new());
        assert_eq!(names(&plan), ["docs"]);
        assert_eq!(
            outcomes(&plan)[1],
            (SERVER_NAME, McpOutcome::Skipped(SkipReason::ReservedName))
        );
    }

    #[test]
    fn a_snapshot_without_a_toolbox_plans_nothing() {
        let (_, picks) = toolbox(vec![frozen("docs", McpTransport::Stdio)]);
        assert_eq!(
            plan_mcp(None, &picks, caps(true, true), &BTreeMap::new()),
            McpPlan::default()
        );
    }

    #[test]
    fn allow_pre_approves_only_under_ask_and_skips_denied_tools() {
        let tools = McpTools {
            server: "docs".to_owned(),
            allow: vec!["search".to_owned(), "drop".to_owned()],
            deny: vec!["drop".to_owned()],
        };
        let mut ask = PermissionPolicy::default();
        pre_approve_server(&mut ask, "docs", &tools);
        let answer = |policy: &PermissionPolicy, title: &str| {
            evaluate(policy, Some(&call(title)), &options()).map(|answer| answer.kind)
        };
        assert_eq!(
            answer(&ask, "mcp__docs__search"),
            Some(PermissionOptionKind::AllowOnce)
        );
        assert_eq!(answer(&ask, "mcp__docs__drop"), None);
        assert_eq!(
            answer(&ask, "mcp__docs__other"),
            None,
            "empty means unlisted asks"
        );

        let mut allow_all = PermissionPolicy {
            default: htui_agent::driver::PermissionDefault::Deny,
            ..PermissionPolicy::default()
        };
        pre_approve_server(&mut allow_all, "docs", &tools);
        assert!(allow_all.rules.is_empty(), "never widens a non-ask default");
    }

    #[test]
    fn deny_rules_precede_allow_rules() {
        let (mut toolbox, picks) = toolbox(vec![frozen("docs", McpTransport::Stdio)]);
        toolbox.servers[0].allow = vec!["search".to_owned(), "wipe".to_owned()];
        toolbox.servers[0].deny = vec!["wipe".to_owned()];
        let plan = plan_mcp(Some(&toolbox), &picks, caps(true, true), &BTreeMap::new());
        let operator = PermissionRule {
            matcher: PermissionMatch {
                tool_name: Some("mcp__docs__wipe".to_owned()),
                ..PermissionMatch::default()
            },
            answer: PermissionOptionKind::AllowOnce,
            reason: "a persona's allow".to_owned(),
        };
        let mut policy = PermissionPolicy {
            rules: vec![operator],
            ..PermissionPolicy::default()
        };
        let mut deny = vec!["Write".to_owned()];
        apply_mcp_tools(&mut policy, &mut deny, &plan);

        assert_eq!(deny, ["Write", "mcp__docs__wipe"]);
        assert_eq!(
            policy.rules[0].answer,
            PermissionOptionKind::RejectOnce,
            "the reject is the first rule"
        );
        let answer = |title: &str| {
            evaluate(&policy, Some(&call(title)), &options()).map(|answer| answer.kind)
        };
        assert_eq!(
            answer("mcp__docs__wipe"),
            Some(PermissionOptionKind::RejectOnce),
            "ahead of an earlier allow too"
        );
        assert_eq!(
            answer("mcp__docs__search"),
            Some(PermissionOptionKind::AllowOnce)
        );
        // `deny` is never an allow-list.
        let again = {
            let mut twice = deny.clone();
            apply_mcp_tools(&mut PermissionPolicy::default(), &mut twice, &plan);
            twice
        };
        assert_eq!(again, deny, "a name is listed once");
    }

    // -- MOD-127 M3 D7: plan_env --------------------------------------------------------------

    const TEAM_TOKEN: &str = "sentinel-team-token-value-0002";

    fn preset(name: &str, entries: &[(&str, EnvValue)]) -> SnapshotEnvPreset {
        SnapshotEnvPreset {
            id: htui_core::model::EnvPresetId::new(),
            name: name.to_owned(),
            description: String::new(),
            entries: entries
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone()))
                .collect(),
        }
    }

    fn literal(text: &str) -> EnvValue {
        EnvValue::Literal(text.to_owned())
    }

    /// A toolbox of `presets`, each picked active at its paired level.
    fn presets(rows: Vec<(SnapshotEnvPreset, BindingLevel)>) -> (SnapshotToolbox, Vec<TogglePick>) {
        let picks = rows
            .iter()
            .enumerate()
            .map(|(index, (_, level))| TogglePick {
                index,
                level: *level,
                active: true,
            })
            .collect();
        (
            SnapshotToolbox {
                servers: Vec::new(),
                commands: Vec::new(),
                env_presets: rows.into_iter().map(|(preset, _)| preset).collect(),
            },
            picks,
        )
    }

    fn env_outcomes(plan: &EnvPlan) -> Vec<(&str, EnvOutcome)> {
        plan.choices
            .iter()
            .map(|choice| (choice.name.as_str(), choice.outcome.clone()))
            .collect()
    }

    fn key_of<'p>(plan: &'p EnvPlan, preset: &str, key: &str) -> &'p EnvKeyChoice {
        plan.choices
            .iter()
            .find(|choice| choice.name == preset)
            .and_then(|choice| choice.keys.iter().find(|row| row.key == key))
            .unwrap_or_else(|| panic!("{preset} records {key}: {:?}", plan.choices))
    }

    #[test]
    fn the_most_specific_level_wins_a_key() {
        // Listed most specific first, so the order of the picks cannot be what decides.
        let (toolbox, picks) = presets(vec![
            (
                preset("phase-env", &[("MODE", literal("phase"))]),
                BindingLevel::Phase,
            ),
            (
                preset("aaa-global", &[("MODE", literal("global"))]),
                BindingLevel::Global,
            ),
            (
                preset(
                    "project-env",
                    &[("MODE", literal("project")), ("ONLY", literal("p"))],
                ),
                BindingLevel::Project,
            ),
        ]);
        let plan = plan_env(Some(&toolbox), &picks, &BTreeMap::new());
        assert_eq!(
            plan.env,
            BTreeMap::from([
                ("MODE".to_owned(), "phase".to_owned()),
                ("ONLY".to_owned(), "p".to_owned()),
            ])
        );
        let applied: Vec<&str> = plan.choices.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            applied,
            ["aaa-global", "project-env", "phase-env"],
            "the record lists them in the order they apply: level ascending"
        );
        assert_eq!(
            key_of(&plan, "aaa-global", "MODE").replaced_by.as_deref(),
            Some("phase-env"),
            "replaced by the preset whose value the agent got, not the next one"
        );
        assert_eq!(
            key_of(&plan, "project-env", "MODE").replaced_by.as_deref(),
            Some("phase-env")
        );
        assert_eq!(key_of(&plan, "project-env", "ONLY").replaced_by, None);
        assert_eq!(key_of(&plan, "phase-env", "MODE").replaced_by, None);
    }

    #[test]
    fn at_one_level_the_later_name_wins_and_the_record_says_replaced() {
        let (toolbox, picks) = presets(vec![
            (
                preset("zz-late", &[("MODE", literal("late"))]),
                BindingLevel::Project,
            ),
            (
                preset("Early", &[("MODE", literal("early"))]),
                BindingLevel::Project,
            ),
        ]);
        let plan = plan_env(Some(&toolbox), &picks, &BTreeMap::new());
        assert_eq!(plan.env.get("MODE").map(String::as_str), Some("late"));
        assert_eq!(
            env_outcomes(&plan),
            [
                ("Early", EnvOutcome::Applied),
                ("zz-late", EnvOutcome::Applied)
            ],
            "name bytes: `E` sorts before `z`"
        );
        let early = key_of(&plan, "Early", "MODE");
        assert_eq!(early.from, EnvSource::Literal);
        assert_eq!(early.replaced_by.as_deref(), Some("zz-late"));
        assert_eq!(key_of(&plan, "zz-late", "MODE").replaced_by, None);
    }

    #[test]
    fn an_off_preset_is_listed_and_sets_nothing() {
        let (toolbox, mut picks) = presets(vec![
            (
                preset("quiet", &[("MODE", literal("quiet"))]),
                BindingLevel::Phase,
            ),
            (
                preset("loud", &[("LEVEL", literal("high"))]),
                BindingLevel::Project,
            ),
        ]);
        picks[0].active = false;
        let plan = plan_env(Some(&toolbox), &picks, &BTreeMap::new());
        assert_eq!(
            plan.env,
            BTreeMap::from([("LEVEL".to_owned(), "high".to_owned())])
        );
        let quiet = plan
            .choices
            .iter()
            .find(|choice| choice.name == "quiet")
            .expect("an off preset is listed");
        assert_eq!(quiet.outcome, EnvOutcome::Skipped(SkipReason::Off));
        assert_eq!((quiet.active, quiet.activation), (false, Activation::Off));
        assert!(quiet.keys.is_empty(), "{quiet:?}");
    }

    #[test]
    fn a_missing_secret_skips_the_whole_preset() {
        let (toolbox, picks) = presets(vec![
            (
                preset(
                    "team",
                    &[
                        ("MODE", literal("team")),
                        ("TEAM_TOKEN", EnvValue::Secret("NOT_THERE".to_owned())),
                    ],
                ),
                BindingLevel::Phase,
            ),
            (
                preset("base", &[("MODE", literal("base"))]),
                BindingLevel::Project,
            ),
        ]);
        let plan = plan_env(Some(&toolbox), &picks, &BTreeMap::new());
        assert_eq!(
            plan.env,
            BTreeMap::from([("MODE".to_owned(), "base".to_owned())]),
            "not even the literal of a skipped preset is set"
        );
        assert_eq!(
            env_outcomes(&plan),
            [
                ("base", EnvOutcome::Applied),
                (
                    "team",
                    EnvOutcome::Skipped(SkipReason::SecretMissing("NOT_THERE".to_owned()))
                ),
            ]
        );
        assert_eq!(
            key_of(&plan, "base", "MODE").replaced_by,
            None,
            "a skipped preset replaces nothing"
        );
        assert!(plan.choices[1].keys.is_empty());
    }

    #[test]
    fn a_secret_value_reaches_the_env_and_no_record() {
        let (toolbox, picks) = presets(vec![(
            preset(
                "team",
                &[("TEAM_TOKEN", EnvValue::Secret("TEAM_SECRET".to_owned()))],
            ),
            BindingLevel::Project,
        )]);
        let secrets = BTreeMap::from([("TEAM_SECRET".to_owned(), TEAM_TOKEN.to_owned())]);
        let plan = plan_env(Some(&toolbox), &picks, &secrets);
        assert_eq!(
            plan.env.get("TEAM_TOKEN").map(String::as_str),
            Some(TEAM_TOKEN)
        );
        assert_eq!(
            key_of(&plan, "team", "TEAM_TOKEN").from,
            EnvSource::Secret("TEAM_SECRET".to_owned()),
            "the record names the secret"
        );
        let record = serde_json::to_string(&plan.choices).expect("encodes");
        assert!(!record.contains(TEAM_TOKEN), "{record}");
        assert!(!format!("{plan:?}").contains(TEAM_TOKEN), "{plan:?}");
        assert!(
            !serde_json::to_string(&toolbox.env_presets)
                .expect("encodes")
                .contains(TEAM_TOKEN),
            "the frozen set holds names only"
        );
    }

    #[test]
    fn presets_apply_over_project_secrets() {
        let (toolbox, picks) = presets(vec![(
            preset(
                "team",
                &[
                    ("SHARED", literal("from-the-preset")),
                    ("COPY", EnvValue::Secret("SHARED".to_owned())),
                ],
            ),
            BindingLevel::Project,
        )]);
        let secrets = BTreeMap::from([
            ("SHARED".to_owned(), "from-the-project".to_owned()),
            ("OTHER".to_owned(), "kept".to_owned()),
        ]);
        let plan = plan_env(Some(&toolbox), &picks, &secrets);
        assert_eq!(
            plan.env.get("COPY").map(String::as_str),
            Some("from-the-project"),
            "a preset's `Secret` reads the unmerged project map"
        );
        let mut env = secrets.clone();
        plan.apply(&mut env);
        assert_eq!(
            env,
            BTreeMap::from([
                ("COPY".to_owned(), "from-the-project".to_owned()),
                ("OTHER".to_owned(), "kept".to_owned()),
                ("SHARED".to_owned(), "from-the-preset".to_owned()),
            ]),
            "the preset's key wins over the project secret of the same name"
        );
    }

    #[test]
    fn a_snapshot_without_presets_plans_no_env() {
        let (_, picks) = presets(vec![(
            preset("team", &[("MODE", literal("team"))]),
            BindingLevel::Project,
        )]);
        assert_eq!(plan_env(None, &picks, &BTreeMap::new()), EnvPlan::default());
        let empty = SnapshotToolbox {
            servers: Vec::new(),
            commands: Vec::new(),
            env_presets: Vec::new(),
        };
        assert_eq!(
            plan_env(Some(&empty), &picks, &BTreeMap::new()),
            EnvPlan::default(),
            "a pick outside the toolbox is dropped"
        );
    }

    // -- MOD-127 M3 D9: frozen_commands ------------------------------------------------------

    #[test]
    fn frozen_commands_carry_each_pick_with_its_body() {
        let command = |name: &str| SnapshotCommand {
            id: htui_core::model::CommandId::new(),
            name: name.to_owned(),
            description: String::new(),
            body: format!("Do {name}."),
        };
        let toolbox = SnapshotToolbox {
            servers: Vec::new(),
            commands: vec![command("review"), command("ship")],
            env_presets: Vec::new(),
        };
        let picks = [
            TogglePick {
                index: 1,
                level: BindingLevel::Phase,
                active: false,
            },
            TogglePick {
                index: 0,
                level: BindingLevel::Project,
                active: true,
            },
            TogglePick {
                index: 7,
                level: BindingLevel::Project,
                active: true,
            },
        ];
        let frozen = frozen_commands(Some(&toolbox), &picks);
        let rows: Vec<(&str, &str, BindingLevel, bool)> = frozen
            .iter()
            .map(|c| (c.name.as_str(), c.body.as_str(), c.level, c.active))
            .collect();
        assert_eq!(
            rows,
            [
                ("ship", "Do ship.", BindingLevel::Phase, false),
                ("review", "Do review.", BindingLevel::Project, true),
            ],
            "every pick inside the toolbox, `off` included; the assembler orders them"
        );
        assert_eq!(frozen[1].id, toolbox.commands[0].id);
        assert!(frozen_commands(None, &picks).is_empty());
    }

    /// A host that overrides nothing but the two required methods.
    #[derive(Debug)]
    struct Bare;

    impl super::ToolHost for Bare {
        fn open(&self, _scope: ToolScope) -> Result<ToolLease, super::ToolHostError> {
            Err(super::ToolHostError::Offline)
        }

        fn open_placed(
            &self,
            scope: ToolScope,
            _shell: Option<Arc<dyn crate::verify::CommandShell>>,
        ) -> Result<ToolLease, super::ToolHostError> {
            self.open(scope)
        }

        fn close(&self) {}
    }

    /// A host that records what its `open_placed` was handed.
    #[derive(Debug, Default)]
    struct Placing {
        placed: std::sync::Mutex<Vec<(ToolScope, bool)>>,
    }

    impl super::ToolHost for Placing {
        fn open(&self, _scope: ToolScope) -> Result<ToolLease, super::ToolHostError> {
            Err(super::ToolHostError::Listener("open".to_owned()))
        }

        fn open_placed(
            &self,
            scope: ToolScope,
            shell: Option<Arc<dyn crate::verify::CommandShell>>,
        ) -> Result<ToolLease, super::ToolHostError> {
            self.placed
                .lock()
                .expect("not poisoned")
                .push((scope, shell.is_some()));
            Err(super::ToolHostError::Listener("placed".to_owned()))
        }

        fn close(&self) {}
    }

    /// A shell that is never asked to run anything.
    #[derive(Debug)]
    struct Idle;

    impl crate::verify::CommandShell for Idle {
        fn run<'a>(
            &'a self,
            _command: &'a str,
            _cwd: &'a Path,
            _budget: std::time::Duration,
            _stop: std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'a>>,
            _sink: &'a (dyn Fn(&[u8]) + Send + Sync),
        ) -> std::pin::Pin<Box<dyn Future<Output = crate::verify::ShellRun> + Send + 'a>> {
            Box::pin(std::future::pending())
        }

        fn is_dir<'a>(
            &'a self,
            _dir: &'a Path,
        ) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            Box::pin(std::future::ready(false))
        }
    }

    /// MOD-117 D8: a host that does not override `open_step` opens the session as
    /// `open_placed` does, scope and shell as given, the step env dropped.
    #[test]
    fn open_step_defaults_to_open_placed() {
        use super::ToolHost as _;

        let host = Placing::default();
        let secrets = crate::secrets::RunSecrets::none();
        secrets
            .bind_components(
                htui_core::fixtures::ids::PROJECT_HTUI,
                crate::secrets::ComponentLayer {
                    vars: BTreeMap::from([("A".to_owned(), "1".to_owned())]),
                    secrets: htui_core::secret::ResolvedSecrets::new(BTreeMap::new()),
                },
            )
            .expect("binds");
        let shell: Arc<dyn crate::verify::CommandShell> = Arc::new(Idle);
        assert_eq!(
            host.open_step(scope_with(&[]), Some(shell), secrets.component_env())
                .err(),
            Some(super::ToolHostError::Listener("placed".to_owned()))
        );
        assert_eq!(
            host.open_step(scope_with(&[]), None, crate::secrets::StepEnv::default())
                .err(),
            Some(super::ToolHostError::Listener("placed".to_owned()))
        );
        assert_eq!(
            *host.placed.lock().expect("not poisoned"),
            vec![(scope_with(&[]), true), (scope_with(&[]), false)]
        );
    }

    /// MOD-44 M2 P24: a host with no listener answers no relay address, and its `relayed`
    /// hands the spec back as it was.
    #[test]
    fn the_default_relay_bodies_leave_the_spec_unchanged() {
        use super::ToolHost as _;

        assert_eq!(Bare.relay_address(), Ok(None));
        let spec = spec();
        assert_eq!(
            Bare.relayed(&spec, "/opt/htui/bin/htui", "/opt/htui/mcp.sock"),
            spec
        );
    }
}
