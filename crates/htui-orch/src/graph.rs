//! Resolution: a live `step_graph` becomes the typed `GraphSnapshot` a run is decided by.
//!
//! ANA-2 §4.1's field chains (`docs/ANA-2.md:278-288`), the `topology` digest the snapshot row
//! reserves for this milestone (`crates/htui-core/src/model/run.rs:453`), the call into
//! [`crate::overlap::resolve`] that writes §4.7's scope into the snapshot (plan D79, D81) and
//! refuses an empty scope for an item with a primary repo (plan D14), and the override clone
//! that is deep over `step_graph_phase` and over the source phases' own `skill_binding` rows
//! (ANA-22 §2, MOD-9 D80).
//!
//! Resolution is the **only** place that reads `step_graph_phase`. Once a run exists, the walk
//! reads its own `graph_snapshot` and nothing else (invariant 2, `docs/ANA-2.md:109-113`), which
//! is what makes an edit to a phase mid-run a no-op for that run.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock, PoisonError};

use htui_core::model::{
    Agent, AgentBox, AgentId, Attachment, Binding, BindingChange, BindingKey, BindingKind,
    BindingRef, BoundCommand, BoundEnvPreset, BoundMcp, BoundSkill, BoxId, CapError, EdgeId, Gate,
    GraphBody, GraphSnapshot, Isolation, Item, ItemId, ItemPatch, McpPick, NewStepGraph, NodeBody,
    PhaseAgent, PhaseId, PhasePart, Project, ProjectCaps, ProjectId, ProjectSettings,
    PromptTemplate, Repo, RepoId, ResolveScope, ResolvedGraph, ResolvedPhase, RunMode,
    RuntimeChanges, SnapshotCandidate, SnapshotGraph, SnapshotJudge, SnapshotMcpServer,
    SnapshotPersona, SnapshotPhase, SnapshotSettings, SnapshotTemplate, SnapshotToolbox, StepGraph,
    StepGraphEdge, StepGraphId, StepGraphPhase, Vcs,
};
use htui_core::model::{
    EdgeKind, GraphScope, ItemFilter, NodeRole, PLAN_SUFFIX, Scope, SnapshotDivide, SnapshotEdge,
    SnapshotPart, SnapshotSeat, SnapshotSource, SourceHow, Split, WorkspaceId, edge_sort_key,
    sort_snapshot_edges,
};
use htui_core::model::{
    IntegrateMode, IntegrateSnapshot, MemoryState, PlanScope, SnapshotCapture,
    SnapshotCaptureModel, SnapshotMemory, run_branch_name,
};
use htui_core::model::{SnapshotCommand, SnapshotEnvPreset, TogglePick};
use htui_core::model::{SnapshotSubgraph, SubgraphSource};
use htui_core::prompt::{
    MEMORY_TOKEN_CAP, TokenEstimator, resolve_light_model, select_memory,
    settings::resolve_memory_capture,
};
use htui_core::qdrant::url_configured;
use htui_core::store::{
    BindingFacts, BindingHome, CasOutcome, Result, StoreError, UpdateOutcome, WalkEdge, WalkNode,
    WriteStore, check_attachment, edge_predicate, forward_mask, graph_body_shape_refusal,
    graph_body_topology_refusal, graph_body_walk_refusal, references_no_row, walk_refusal,
};
use serde_json::Value;

/// `deadline_seconds`' built-in default: two hours (`docs/ANA-2.md:286`).
const DEFAULT_DEADLINE_SECONDS: u32 = 7200;
/// `app_setting.max_fan_out`'s built-in default (ANA-2 §10, §5.1's example).
const DEFAULT_MAX_FAN_OUT: u32 = 4;
/// `app_setting.max_agents_per_run`'s built-in default: 8, the maintainer's raise of ANA-2 §10's 6
/// so the seeded `feature` graph with a judged 3-way `implement` (seven agents) runs by default.
/// `0004_max_agents_per_run_default.sql` moves the seeded row to the same figure.
const DEFAULT_MAX_AGENTS_PER_RUN: u32 = 8;

/// What `htui-orch` needs from a store to build a [`GraphSnapshot`] and that no `ReadStore`
/// method answers (plan D19).
///
/// The eleven orchestration reads milestone 1 shipped are **inherent** on `MemStore`
/// (`crates/htui-core/src/store/mem.rs:447-662`) and on `htui-store`'s `Backend`, on no trait,
/// because the tables behind them are not mirrored. A crate generic over `S: ReadStore +
/// WriteStore` therefore cannot reach `resolve_graph`, `phase_agents`, `prompt_template` or the
/// agent registry at all, and three `GraphSnapshot` fields — `SnapshotPhase::candidates`,
/// `SnapshotTemplate::version` and the denormalised `SnapshotCandidate::agent_name` — have no
/// generic source whatsoever. This trait is that source, and it lives here rather than in
/// `htui-core` so invariant 10 holds in both directions: the engine never names a concrete store,
/// and `htui-store` never learns that an engine exists. `fake.rs` implements it for `MemStore`
/// (T3). The host cannot implement it for its store handle (both are foreign there, E0117), so
/// `htui_worker::HostGraphs` wraps a `WorkerHost` and implements it (MOD-4 plan D155; it was
/// `run_worker::BackendGraphs` over a `Backend` until MOD-41 T6). MOD-9
/// added `bound_skills` and MOD-7 milestone 3 `missing_tags`, for the same reason.
///
/// `app_setting` is deliberately **not** a method of this trait (blueprint A-2): those reads are
/// inherent too, so [`resolve`] takes the resolved map as a parameter, the shape
/// `htui_core::prompt::settings::resolve_budget` already uses.
///
/// Plain `async fn` with the targeted allow, mirroring `htui-core`'s own store seam
/// (`crates/htui-core/src/store/traits.rs:62`): the engine is already generic over `S: WorkerStore`
/// and takes `G` beside it, so no `dyn GraphSource` is ever formed and a boxed-future alias in the
/// shape of `htui_agent::driver::DriverFuture` would buy an allocation per read and nothing else.
#[allow(async_fn_in_trait)]
pub trait GraphSource: Sync {
    /// The graph an item runs under — `item.step_graph_id`, else the kind's `default_graph_id`
    /// (`docs/ANA-2.md:274-276`) — with its phases in `position` order. `None` when the item, its
    /// kind or the graph is gone.
    ///
    /// # Errors
    /// The backend's own failures.
    async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>>;

    /// MOD-143 S8: one graph by id, as [`Self::resolve_graph`] reads it after its graph-id lookup:
    /// a subgraph node's child graph. `None` when the graph is gone.
    ///
    /// # Errors
    /// The backend's own failures.
    async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>>;

    /// Rung 1 of ANA-2 §4.1's candidate chain (`:288`): the phase's `phase_agent` rows in
    /// `position` order.
    ///
    /// An implementation over `MemStore` answers empty unconditionally — the store holds no such
    /// table — which is why T3's fake folds its stand-in candidates in here (plan D20).
    ///
    /// # Errors
    /// The backend's own failures.
    async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>>;

    /// One `prompt_template` by `(project, name)`: the pinned `version` when there is one, else
    /// the highest. `None` when the pin cannot be honoured.
    ///
    /// # Errors
    /// The backend's own failures.
    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>>;

    /// One `agent` row, for the denormalised `agent_name` of ANA-2 §5.1 and for
    /// `htui_agent::registry::caps_for`, which the stage-1 interlock calls before a driver exists
    /// to ask (plan D6).
    ///
    /// # Errors
    /// The backend's own failures.
    async fn agent(&self, id: AgentId) -> Result<Option<Agent>>;

    /// Every `agent_box` row of one box (plan D60, D62): rung 3 of ANA-2 §4.1's candidate chain
    /// reads it at resolution, and stage 1's `R-AGT-8` walk reads it fresh before every step,
    /// because the recorder latches quota mid-run and a listing taken earlier would be stale.
    ///
    /// # Errors
    /// The backend's own failures.
    async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>>;

    /// One step's skill candidates (MOD-9 D44): the global attachments, `project`'s, and — with
    /// `phase` — that phase's, resolved most-specific-wins by `htui_core::model::skill::resolve`
    /// and ordered `(position, name bytes)`. Inactive winners (`off`, `glob`, a pin with no
    /// version) are **included**: the assembler's `select` decides and records them.
    ///
    /// Inherent on both stores and on `Backend` (`pg/read.rs:1433`, `mem.rs:425`,
    /// `backend.rs:364`) for `prompt_template`'s reason: `skill*` is not mirrored.
    ///
    /// # Errors
    /// The backend's own failures; `Backend` offline refuses with `PROMPT_ON_SERVER_ONLY`.
    async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>>;

    /// One step's MCP servers (MOD-127 M2 D5): the attachments that apply in `scope`, resolved
    /// most-specific-wins by `htui_core::model::resolve_mcp` and ordered by server name bytes.
    /// An `off` winner is **included**, inactive: the step record shows it.
    ///
    /// # Errors
    /// The backend's own failures.
    async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>>;

    /// One step's commands (MOD-127 M3 D6): the attachments that apply in `scope`, resolved
    /// most-specific-wins by `htui_core::model::resolve_commands` and ordered by name bytes. An
    /// `off` winner is **included**, inactive: the step record shows it.
    ///
    /// # Errors
    /// The backend's own failures.
    async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>>;

    /// One step's env presets (MOD-127 M3 D6): the attachments that apply in `scope`, resolved
    /// per preset by `htui_core::model::resolve_env_presets` and ordered by name bytes. An `off`
    /// winner is **included**, inactive. The key-level merge is the launch's (D7).
    ///
    /// # Errors
    /// The backend's own failures.
    async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>>;

    /// `R-ORCH-10`'s read (MOD-7 milestone 3, D75): the entries of `item.required_tags` that
    /// `box_id` has neither probed nor declared (`box.probed_tags ∪ box.declared_tags`), compared
    /// as exact bytes, sorted by bytes and deduplicated. Empty when the box can run the item, and
    /// for an item that requires nothing. Inherent on both stores and on `Backend` (`mem.rs:678`,
    /// `pg/read.rs:1919`, `backend.rs:561`) for `prompt_template`'s reason: `box` is mirrored,
    /// but the mirror runs no orchestration reads.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown item or box, the item first; the backend's own
    /// failures; `Backend` offline refuses with its orchestration sentence.
    async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>>;

    /// MOD-44 M3 P48: box `id` projected for the prompt's `box` section, read for a driven run,
    /// whose session runs on its target box and not on the box walking it. `None` when no row
    /// has that id, and from every source that does not read boxes (the default): the walk then
    /// describes its own box (`EngineParts::box_profile`).
    ///
    /// # Errors
    /// The backend's own failures.
    async fn box_profile(&self, id: BoxId) -> Result<Option<htui_core::model::BoxProfile>> {
        let _ = id;
        Ok(None)
    }
}

/// What [`resolve`] answers: the snapshot and the scope, ready for
/// `NewRun` (`crates/htui-core/src/model/run.rs:352-378`).
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// `run.graph_snapshot`, with [`topology`] already computed.
    pub snapshot: GraphSnapshot,
    /// `run.repo_scope` (ANA-2 §4.7), from [`crate::overlap::resolve`].
    pub repo_scope: Vec<RepoId>,
    /// The workflow level of the target cascade (MOD-130 M2, P3, D11): `step_graph.target_id` of
    /// the graph resolved (the item's override, else its kind's default). Not in the snapshot:
    /// the target is a run column.
    pub workflow_target: Option<htui_core::model::TargetId>,
}

/// MOD-141 M2 D4: the run limits [`resolve`] freezes into [`SnapshotSettings`], over the same
/// `app_setting` keys and code defaults; the graph editor's header shows exactly these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunBounds {
    /// `app_setting.max_fan_out`, else 4.
    pub max_fan_out: u32,
    /// `app_setting.max_agents_per_run`, else 8.
    pub max_agents_per_run: u32,
    /// `app_setting.max_parallel_sessions`, else
    /// [`SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS`].
    pub max_parallel_sessions: u32,
    /// `app_setting.max_plan_revisions`, else [`SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS`].
    pub max_plan_revisions: u32,
    /// `app_setting.max_child_runs`, else [`SnapshotSettings::DEFAULT_MAX_CHILD_RUNS`].
    pub max_child_runs: u32,
    /// `app_setting.runtime_changes`, else `ask`.
    pub runtime_changes: RuntimeChanges,
}

/// `"sha256:"` + hex over `serde_json::to_string` of the **typed** phase slice (plan D9).
///
/// ANA-2 defines the hash as "over the canonical serialisation of `phases[]`" (`:1479`) and never
/// defines "canonical", so this is where it is defined: the envelope (`v`, `graph`, `mode`,
/// `settings`, `scope`, `personas`, `memory`, `toolbox`) is excluded, as are the nodes' frozen
/// toolbox picks (`SnapshotPhase::mcp`, MOD-127 M2 D6; `commands` and `env`, M3 D8), field order is [`SnapshotPhase`]'s
/// declaration order and nulls are emitted, **except `persona`** (MOD-26 D9), which is skipped
/// when `None`, so a persona-less phase serialises exactly as before and only a bound phase's
/// digest names its persona. Any other field added to `SnapshotPhase` changes every digest and is a
/// `GraphSnapshot::V` question.
///
/// **Never route this through `serde_json::Value`.** `serde_json`'s `preserve_order` feature is
/// enabled in a whole-workspace build — `schemars` ← `agent-client-protocol-schema` ←
/// `htui-agent`, and Cargo feature unification hands it to `htui-core` too — and disabled under
/// `cargo test -p htui-orch`. A `Value` round trip therefore serialises in declaration order in
/// one build and alphabetical order in the other, yielding two digests for one graph. Serialising
/// the struct directly is immune, and this is a measured trap rather than a style preference.
///
/// # Errors
/// [`ResolveError::Store`] carrying the serialiser's own sentence. `SnapshotPhase` has no map keys
/// and no floats, so nothing in the shipped type can trip it — but a `.expect` here would be a
/// panic on a production path, and a field added to `SnapshotPhase` later is exactly the change
/// that would reach it.
pub fn topology(phases: &[SnapshotPhase]) -> std::result::Result<String, ResolveError> {
    let json = serde_json::to_string(&*without_picks(phases)).map_err(|err| {
        ResolveError::Store(StoreError::Constraint(format!(
            "the graph's phases do not serialise: {err}"
        )))
    })?;
    Ok(format!(
        "sha256:{}",
        htui_core::prompt::digest::sha256_hex(&json)
    ))
}

/// MOD-127 M2 D6: `phases` as the digests read them, with each node's frozen toolbox picks left
/// out (`mcp`; `commands` and `env`, M3 D8): editing a server, a command or a preset never parks
/// a run, and a snapshot's own digest is recomputed over phases that carry their picks
/// (`resume_window`), so the picks must not be hashed. Borrowed when no node holds a pick, which
/// is every snapshot written before M2 and every run with an empty toolbox.
///
/// MOD-143 S7: a subgraph node's frozen child graph is read through
/// [`GraphSnapshot::digest_view`], so its envelope stays outside the parent's digest as it is
/// outside its own.
fn without_picks(phases: &[SnapshotPhase]) -> std::borrow::Cow<'_, [SnapshotPhase]> {
    if phases.iter().all(|phase| {
        phase.mcp.is_empty()
            && phase.commands.is_empty()
            && phase.env.is_empty()
            && phase.subgraph.is_none()
    }) {
        return std::borrow::Cow::Borrowed(phases);
    }
    std::borrow::Cow::Owned(
        phases
            .iter()
            .cloned()
            .map(|mut phase| {
                phase.mcp.clear();
                phase.commands.clear();
                phase.env.clear();
                if let Some(subgraph) = phase.subgraph.as_mut() {
                    *subgraph.graph = subgraph.graph.digest_view();
                }
                phase
            })
            .collect(),
    )
}

/// Builds ANA-2 §5.1's snapshot from the live graph, walking §4.1's chains once per field.
///
/// `app` is the resolved `app_setting` map — `MemStore::app_settings()` in a harness,
/// `Backend::app_settings()` at milestone 6 — passed rather than read through [`GraphSource`],
/// because the `app_setting` reads are inherent too (blueprint A-2).
///
/// `box_id` is the box the run will target: rung 3 of the candidate chain is "the single enabled
/// agent on the box" (plan D62), so which box is a resolution input.
///
/// `mode` is recorded on the snapshot and decides `gate_effective`: in auto mode every phase whose
/// gate is not hard is snapshotted `never` (`effective_gate`, MOD-12 D10). `resume` re-resolves
/// under the run's own mode (`engine.rs:3036-3044`), so the topology an auto run is compared
/// against is downgraded the same way (H-3).
///
/// The graph may be a workspace or library graph (MOD-138 D12): its scope is frozen in
/// `graph.scope`, and its phases' templates and personas still resolve in the **item's** project
/// (`prompt_template(project.id, ..)`), so one shared graph runs with each project's templates.
///
/// A resolved graph's snapshot also freezes the item's project memory (MOD-163 D11, D12): its
/// `Active` entries under the cap, copied with their text, so every step, retry and resume of the
/// run renders the same bytes.
///
/// The graph is read once (`read_graph`) and resolved by [`resolve_with`] (MOD-130 M3, P3).
///
/// MOD-127 M2 D6: the snapshot also freezes the MCP servers each phase binds
/// ([`GraphSnapshot::toolbox`]), resolved for `workspace`, the run's workspace (`None` for a
/// caller with none, so the workspace level does not apply).
///
/// # Errors
/// Any [`ResolveError`]; a missing `project` row is [`StoreError::NotFound`].
#[expect(
    clippy::too_many_arguments,
    reason = "`resolve_with`'s inputs less the graph it reads itself"
)]
pub async fn resolve<S: htui_core::store::WorkerStore, G: GraphSource>(
    store: &S,
    source: &G,
    item: &Item,
    mode: RunMode,
    app: &BTreeMap<String, Value>,
    requested_scope: Option<&[RepoId]>,
    box_id: BoxId,
    workspace: Option<WorkspaceId>,
) -> std::result::Result<Resolved, ResolveError> {
    let graph = read_graph(source, item).await?;
    Box::pin(resolve_with(
        store,
        source,
        item,
        graph,
        mode,
        app,
        requested_scope,
        box_id,
        workspace,
    ))
    .await
}

/// The graph `item` runs (its override, else its kind's default), read once so that the workflow
/// level of the target cascade and the snapshot come from one revision (MOD-130 M3, P3).
///
/// # Errors
/// [`ResolveError::NoGraph`] when the item resolves to no graph; [`ResolveError::Store`] for the
/// read itself.
pub(crate) async fn read_graph<G: GraphSource>(
    source: &G,
    item: &Item,
) -> std::result::Result<ResolvedGraph, ResolveError> {
    // Boxed: PgStore's read now holds a transaction, and the engine awaits this inside its own
    // futures (MOD-138 blueprint §4, the 2 MiB debug stack).
    Box::pin(source.resolve_graph(item.id))
        .await?
        .ok_or(ResolveError::NoGraph(item.id))
}

/// [`resolve`] over a graph already read by `read_graph` (MOD-130 M3, P3): the engine reads the
/// graph once, takes the workflow level of the target cascade from it, and resolves the same read.
/// `Resolved::workflow_target` is `graph.graph.target_id`.
///
/// # Errors
/// As [`resolve`], less [`ResolveError::NoGraph`], which only the read raises.
#[expect(
    clippy::too_many_arguments,
    reason = "`resolve`'s inputs plus the graph it already read; a struct for them would be named \
              once and read once"
)]
pub async fn resolve_with<S: htui_core::store::WorkerStore, G: GraphSource>(
    store: &S,
    source: &G,
    item: &Item,
    graph: ResolvedGraph,
    mode: RunMode,
    app: &BTreeMap<String, Value>,
    requested_scope: Option<&[RepoId]>,
    box_id: BoxId,
    workspace: Option<WorkspaceId>,
) -> std::result::Result<Resolved, ResolveError> {
    // MOD-127 M2 D6: the live rows' ids by node key, read before the graph is handed on, so the
    // toolbox freeze below can scope each frozen node to its own phase.
    let live: Vec<(String, PhaseId)> = graph
        .phases
        .iter()
        .map(|row| (row.phase.name.clone(), row.phase.id))
        .collect();
    // MOD-143 S8: each subgraph node's child graph and source by node key, read here for the same
    // reason, in position order.
    let mut subgraphs: Vec<&ResolvedPhase> = graph
        .phases
        .iter()
        .filter(|row| row.phase.subgraph_graph_id.is_some())
        .collect();
    subgraphs.sort_by_key(|row| row.phase.position);
    let subgraphs: Vec<SubgraphRef> = subgraphs
        .into_iter()
        .filter_map(|row| {
            Some(SubgraphRef {
                node: row.phase.name.clone(),
                graph: row.phase.subgraph_graph_id?,
                source: row.phase.subgraph_source,
            })
        })
        .collect();
    let parent_name = graph.graph.name.clone();
    match Box::pin(resolve_or_refused_with(
        store,
        source,
        item,
        graph,
        mode,
        app,
        requested_scope,
        box_id,
    ))
    .await?
    {
        Resolution::Resolved(resolved) => {
            let mut resolved = *resolved;
            // MOD-143 S8: each subgraph node's child graph, frozen for this item before the
            // parent's own memory, then the parent's digest again, since the block is hashed.
            if !subgraphs.is_empty() {
                Box::pin(freeze_subgraphs(
                    store,
                    source,
                    item,
                    &parent_name,
                    &subgraphs,
                    SubgraphInputs {
                        mode,
                        app,
                        box_id,
                        workspace,
                    },
                    &mut resolved.snapshot,
                ))
                .await?;
            }
            // MOD-163 D11, D12 (maintainer decision P-1): the project's active memory is read
            // here, on a resolved graph only, so neither a refused resolution nor a v1 run's
            // resume (`resolve_or_refused`, phases only) reads it or can fail on it. Boxed for
            // the 2 MiB debug stack, as the graph read is.
            resolved.snapshot.memory = Box::pin(frozen_memory(store, item.project_id, app)).await?;
            // MOD-133 D3: here, on a resolved graph only, so a v1 run's resume
            // (`resolve_or_refused`) never meets an integrate refusal.
            resolved.snapshot.integrate = Box::pin(frozen_integrate(
                store,
                item.project_id,
                &resolved.repo_scope,
                &item.key,
                &resolved.snapshot.phases,
            ))
            .await?;
            // MOD-127 M2 D6: here, on a resolved graph only, as the memory is, so a v1 run's
            // resume (`resolve_or_refused`) never reads a server and a failed read cannot park
            // it; a failed read here refuses the run start instead of freezing an empty set.
            Box::pin(freeze_toolbox(
                source,
                item,
                workspace,
                &live,
                &mut resolved.snapshot,
            ))
            .await?;
            Ok(resolved)
        }
        Resolution::Refused { refusal, .. } => Err(refusal),
    }
}

/// MOD-143 S8: a subgraph node of the live graph, read before the graph is handed on.
struct SubgraphRef {
    /// The node key.
    node: String,
    /// `step_graph_phase.subgraph_graph_id`.
    graph: StepGraphId,
    /// `step_graph_phase.subgraph_source`.
    source: Option<SubgraphSource>,
}

/// MOD-143 S8: the parent's resolution inputs a child graph is frozen under.
#[derive(Clone, Copy)]
struct SubgraphInputs<'a> {
    mode: RunMode,
    app: &'a BTreeMap<String, Value>,
    box_id: BoxId,
    workspace: Option<WorkspaceId>,
}

/// MOD-127 M3 D8: what [`freeze_toolbox`] read for one live phase.
struct PhaseToolbox {
    servers: Vec<BoundMcp>,
    commands: Vec<BoundCommand>,
    presets: Vec<BoundEnvPreset>,
}

/// What [`resolve_or_refused`] found (MOD-138 blueprint A6).
pub(crate) enum Resolution {
    /// The graph resolved: what [`resolve`] returns.
    Resolved(Box<Resolved>),
    /// A D6, D9 or M3 D7 refusal raised once the phases were built: a
    /// [`ResolveError::NotYetRunnable`], a [`ResolveError::InvalidGraph`] or a
    /// [`ResolveError::LocalConcurrent`]. `phases` are the live phases in position order,
    /// before any `divide` expansion (MOD-138 D11), which is the shape a v1 run is compared on.
    Refused {
        /// The live phases, as built.
        phases: Vec<SnapshotPhase>,
        /// The refusal [`resolve`] raises.
        refusal: ResolveError,
    },
}

/// [`resolve`], with its D6 and D9 refusals (blueprint A6) and M3 D7's `local` refusal handed
/// back beside the live phases built before them, so a v1 run's resume can compare those phases
/// on the v1 digest. Every other error is [`resolve`]'s, in its order. The shared validator's
/// refusal of the stored body comes before the phases are built, so it is held while they are; a
/// phase that then fails to build raises the validator's refusal, as [`resolve`] always has, with
/// no phases to compare.
///
/// # Errors
/// As [`resolve`], less the refusals carried by [`Resolution::Refused`].
pub(crate) async fn resolve_or_refused<S: htui_core::store::WorkerStore, G: GraphSource>(
    store: &S,
    source: &G,
    item: &Item,
    mode: RunMode,
    app: &BTreeMap<String, Value>,
    requested_scope: Option<&[RepoId]>,
    box_id: BoxId,
) -> std::result::Result<Resolution, ResolveError> {
    let graph = read_graph(source, item).await?;
    Box::pin(resolve_or_refused_with(
        store,
        source,
        item,
        graph,
        mode,
        app,
        requested_scope,
        box_id,
    ))
    .await
}

/// [`resolve_or_refused`] over a graph already read by [`read_graph`] (MOD-130 M3, P3).
///
/// # Errors
/// As [`resolve_or_refused`], less [`ResolveError::NoGraph`], which only the read raises.
#[expect(
    clippy::too_many_arguments,
    reason = "`resolve_or_refused`'s inputs plus the graph it already read; a struct for them \
              would be named once and read once"
)]
pub(crate) async fn resolve_or_refused_with<S: htui_core::store::WorkerStore, G: GraphSource>(
    store: &S,
    source: &G,
    item: &Item,
    resolved: ResolvedGraph,
    mode: RunMode,
    app: &BTreeMap<String, Value>,
    requested_scope: Option<&[RepoId]>,
    box_id: BoxId,
) -> std::result::Result<Resolution, ResolveError> {
    let project = store
        .project(item.project_id)
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "project",
            id: item.project_id.to_string(),
        })?;
    // The caps are read strictly and first: a malformed cap refuses the resolve, and a malformed
    // *other* key must not turn the caps into `None` (the lenient decode below defaults the whole
    // struct), so the snapshot's caps never come from `project_settings`.
    let caps = ProjectCaps::from_settings(&project.settings).map_err(|cause| {
        ResolveError::ProjectCaps {
            project: project.id,
            cause,
        }
    })?;
    let settings = project_settings(&project);

    let ResolvedGraph {
        graph,
        phases: mut rows,
        edges: stored,
    } = resolved;
    // MOD-138 D10, D9: the body the store would hold, judged by the shared validator before a
    // phase is resolved. Blueprint A6: its refusal is held until the phases are built.
    let invalid = match live_graph_refusal(&graph, &rows, &stored) {
        Ok(()) => None,
        Err(refusal @ ResolveError::InvalidGraph { .. }) => Some(refusal),
        Err(err) => return Err(err),
    };

    // `UNIQUE (graph_id, position)` permits gaps, so the snapshot builder is what makes positions
    // dense `0..n-1` (`docs/ANA-2.md:269-272`). Sorting first means a gapped or out-of-order table
    // still yields the graph's own order rather than the store's.
    rows.sort_by_key(|row| row.phase.position);

    let built = async {
        let mut phases = Vec::with_capacity(rows.len());
        // MOD-26 D9 (B-18): each bound persona frozen once, by name and content.
        let mut personas: Vec<SnapshotPersona> = Vec::new();
        for (dense, row) in rows.iter().enumerate() {
            let position = i32::try_from(dense).map_err(|_| {
                StoreError::Constraint(format!("graph {} has more phases than i32", graph.id))
            })?;
            let mut phase = snapshot_phase(
                source, row, position, project.id, &settings, app, box_id, mode,
            )
            .await?;
            phase.persona = frozen_persona(row, &mut personas)?;
            phases.push(phase);
        }
        personas.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
        Ok::<_, ResolveError>((phases, personas))
    }
    .await;
    let (phases, personas) = match (built, invalid) {
        (Ok(built), None) => built,
        (Ok((phases, _)), Some(refusal)) => return Ok(Resolution::Refused { phases, refusal }),
        // `resolve`'s order: the validator's refusal is raised before any phase's.
        (Err(_), Some(refusal)) | (Err(refusal), None) => return Err(refusal),
    };

    // MOD-138 D2: the stored edges by node key, in the one snapshot order (F13). Every end names
    // a row of this read: `live_graph_refusal` refused the rest as a graph that moved.
    let key = |id: PhaseId| {
        rows.iter()
            .find(|row| row.phase.id == id)
            .map(|row| row.phase.name.clone())
            .unwrap_or_default()
    };
    let mut edges: Vec<SnapshotEdge> = stored
        .iter()
        .map(|edge| SnapshotEdge {
            from: key(edge.from),
            to: key(edge.to),
            kind: edge.kind,
            predicate: edge_predicate(edge).cloned(),
            loop_limit: edge.loop_limit,
        })
        .collect();
    sort_snapshot_edges(&mut edges, &phases);

    // MOD-138 D11, then PRD Q1: the expansion is frozen and the validator checks it, before D6
    // refuses what this version cannot walk. Each refusal carries the unexpanded phases (A6).
    let unexpanded = phases.clone();
    let (phases, edges) = match expand_divide(&graph.name, phases, edges) {
        Ok(expanded) => expanded,
        Err(refusal @ ResolveError::InvalidGraph { .. }) => {
            return Ok(Resolution::Refused {
                phases: unexpanded,
                refusal,
            });
        }
        Err(err) => return Err(err),
    };
    if let Some(reason) = snapshot_walk_refusal(graph.id, &phases, &edges) {
        return Ok(Resolution::Refused {
            phases: unexpanded,
            refusal: ResolveError::InvalidGraph {
                graph: graph.name,
                reason,
            },
        });
    }
    // MOD-138 M2 D10, blueprint A7: a fanned-out node that reads its verdict is the plain
    // `ReviewFanOut` error; one with an `asks_you` or `fails` edge cannot run yet.
    match fan_out_edge_refusal(&phases, &edges) {
        Ok(()) => {}
        Err(refusal @ ResolveError::NotYetRunnable { .. }) => {
            return Ok(Resolution::Refused {
                phases: unexpanded,
                refusal,
            });
        }
        Err(err) => return Err(err),
    }
    if let Err(refusal) = not_yet_runnable(&phases) {
        return Ok(Resolution::Refused {
            phases: unexpanded,
            refusal,
        });
    }

    // M3 D7: carried like D6's, so a v1 run walking a `local` graph M2 resolved is still compared
    // on its phases at resume, and walks on while they match.
    if let Err(refusal) = local_concurrent_refusal(&phases, &edges) {
        return Ok(Resolution::Refused {
            phases: unexpanded,
            refusal,
        });
    }

    let bounds = run_bounds(app);
    let settings = SnapshotSettings {
        default_isolation: settings.default_isolation,
        per_token_cap_run: caps.run_micros,
        per_token_cap_batch: caps.batch_micros,
        max_fan_out: bounds.max_fan_out,
        max_agents_per_run: bounds.max_agents_per_run,
        // MOD-138 D13: the bounds, frozen over their code defaults like the caps above.
        max_parallel_sessions: bounds.max_parallel_sessions,
        max_plan_revisions: bounds.max_plan_revisions,
        max_child_runs: bounds.max_child_runs,
        runtime_changes: bounds.runtime_changes,
    };
    check_fan_out_caps(&phases, &settings)?;

    // Read before the literal: §4.7's scope is written into the snapshot (plan D79), and it is
    // resolved from the same `touched_paths` as `repo_scope`, so the two cannot disagree.
    let repos = store.repos(item.project_id).await?;
    let (repo_scope, scope) = crate::overlap::resolve(item, &repos, &phases, requested_scope)?;
    // MOD-145 P11: what the scope's repos cannot carry, before the snapshot is built.
    if let Some(refusal) = repo_refusal(
        rows.iter().map(|row| &row.phase),
        &phases,
        &repos,
        &repo_scope,
    ) {
        return Err(refusal);
    }

    let snapshot = GraphSnapshot {
        v: GraphSnapshot::V,
        graph: SnapshotGraph {
            id: graph.id,
            name: graph.name,
            is_override: graph.is_override,
            scope: Some(graph.scope),
            revision: Some(graph.revision),
        },
        // MOD-138 D1: `item.step_graph_id` (an override included) pins the graph.
        source: Some(SnapshotSource {
            how: if item.step_graph_id.is_some() {
                SourceHow::Pin
            } else {
                SourceHow::KindDefault
            },
        }),
        topology: topology_v2(&phases, &edges)?,
        mode,
        phases,
        edges,
        settings,
        scope: Some(scope),
        personas,
        // MOD-163 maintainer decision P-1: [`resolve`] freezes the memory on a resolved graph;
        // a v1 run's resume, which keeps only these phases, never reads it.
        memory: None,
        capture: frozen_capture(source, &project, app).await?,
        integrate: BTreeMap::new(),
        toolbox: None,
    };
    // MOD-139 M3 D10 (blueprint P-11): what admission would refuse, over the frozen settings and
    // expanded phases; after every `NotYetRunnable`, so each of those outranks it.
    if let Some(refusal) = divide_refusal(&snapshot) {
        return Err(refusal);
    }

    Ok(Resolution::Resolved(Box::new(Resolved {
        snapshot,
        repo_scope,
        workflow_target: graph.target_id,
    })))
}

mod bounds;
mod divide;
mod errors;
mod freeze;
mod overrides;
mod phases;
mod refusals;
pub use bounds::*;
pub use divide::*;
pub use errors::*;
pub(crate) use freeze::*;
pub use overrides::*;
use phases::*;
use refusals::*;

#[cfg(test)]
mod tests;
