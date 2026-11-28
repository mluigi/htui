//! The graph resolver's unit tests: shared fixtures, then one topic per concern.
#![cfg(test)]

use htui_core::fixtures::{DemoData, demo_data, ids};
use htui_core::model::{
    Activation, Binding, EdgeId, EdgeKind, Gate, GraphBody, GraphScope, IntegrateMode,
    IntegrateSnapshot, ItemFilter, ItemPatch, NewRepo, NewStepGraph, NodeBody, PersonaId,
    PhasePatch, PromptTemplateId, RepoId, RepoPatch, RepoScope, ResolveScope, RunScope, Scope,
    SkillBindingId, SnapshotPersona, Split, StepGraphEdge,
};
use htui_core::model::{
    EdgePredicate, NodeRole, PlanScope, RuntimeChanges, SnapshotDivide, SnapshotEdge,
    SnapshotSource, SourceHow, default_snapshot_edges,
};
use htui_core::store::traits::back_asks_you_beside_another_asks_you;
use htui_core::store::{
    BindingHome, MemStore, ReadStore, StoreError, UpdateOutcome, forward_edges_form_a_cycle,
    glob_names_unknown_repo, graph_body_walk_refusal, negative_position, references_no_row,
    split_fan_out_mismatch,
};
use serde_json::json;

use super::{
    Agent, AgentBox, AgentId, BTreeMap, BindingRef, BoundCommand, BoundEnvPreset, BoundMcp,
    BoundSkill, BoxId, CasOutcome, GraphSnapshot, GraphSource, Isolation, Item, ItemId,
    NotRunnable, PhaseAgent, PhaseId, PhasePart, ProjectId, PromptTemplate, ResolveError, Resolved,
    ResolvedGraph, Result, RunBounds, RunMode, SnapshotTemplate, StepGraph, StepGraphId,
    StepGraphPhase, Value, WriteStore, effective_gate, expand_divide, first_decode_failure,
    override_graph, project_settings, read_graph, resolve, resolve_with, run_bounds,
    snapshot_walk_refusal, topology_v2,
};

/// The digest of the seeded `feature` graph, resolved against the demo fixture with one
/// `claude`/`sonnet` candidate per phase. Computed once and pasted, which is the only way a
/// pinned vector means anything.
const FEATURE_TOPOLOGY: &str =
    "sha256:ce0b489ff772a6a1c84c7590dcf6ba60b68121716f6897decf628115bd7c959b";

/// MOD-138 D3 (F14): the v2 digest of the same resolve, over its phases **and** its default
/// edges, which `snapshot.topology` carries since `GraphSnapshot::V = 2`. Computed once and
/// pasted, as [`FEATURE_TOPOLOGY`] is.
const FEATURE_TOPOLOGY_V2: &str =
    "sha256:bdbf786844046bcf4101e4499f27230c2914ec8baa3611117af9cd2c1e076a5e";

/// What a change to [`FEATURE_TOPOLOGY`] or [`FEATURE_TOPOLOGY_V2`] means, said where it will
/// be read.
const TOPOLOGY_MOVED: &str = "\
a `topology` digest of the seeded `feature` graph moved. The v1 one is sha256 over \
`serde_json::to_string` of the **typed** `&[SnapshotPhase]` in declaration order (plan D9); the \
v2 one (MOD-138 D3) is the same over the typed `{ phases, edges }`, edges in snapshot order. Either \
moves only when the phase struct gains or loses a field, when the seeded graph changes, or when a \
resolved value does — the template versions, the `7200` deadline default, the denormalised \
`agent_name`, the project's `token_budget`. Every one of those also changes the digest a *stored* \
snapshot would compute for the same graph, so re-pinning this literal is a `GraphSnapshot::V` \
question and not a test fix. Decide the version bump first, then paste the new digest.";

/// A `GraphSource` over `&MemStore` with one scripted candidate per phase.
///
/// T3's `FakeGraphSource` is the real one; this is the smallest thing that makes `graph.rs`
/// testable on its own, and it exists for the reason plan D20 gives: the demo seeds no
/// `phase_agent` row and no `agent_box` row, so rungs 1 and 3 of §4.1's chain are both empty
/// here and a resolution with no stand-in would refuse every phase for a reason that is about
/// the fixture rather than about the walk. Its `phase_agents` answers from `candidates`, not
/// from the store; `resolve_graph` reads the store, so the rows `create_phase_agents` writes
/// reach `override_graph` through it (MOD-37 R-6).
struct TestSource<'a> {
    store: &'a MemStore,
    candidates: Vec<(AgentId, &'static str)>,
    /// MOD-26 B-18: a `persona_id` the first phase names with no `persona` row behind it, a
    /// shape neither store can write.
    unbacked: Option<PersonaId>,
    /// MOD-137 R1b: a graph this source re-writes (one no-op `replace_graph`, so its
    /// `revision` moves) right after it answers `resolve_graph` — an edit landing between the
    /// read and the clone's write.
    race: Option<StepGraphId>,
    /// MOD-138 D10: a phase (by name) this source leaves out of its `resolve_graph` answer
    /// while keeping the edges that name it — a read that raced a delete.
    dropped: Option<&'static str>,
    /// MOD-127 M2 D6: `bound_mcp_servers` fails, as a store that cannot read the set would.
    mcp_fails: bool,
    /// How many times `bound_mcp_servers` was asked.
    mcp_reads: std::sync::atomic::AtomicUsize,
    /// MOD-127 M3 D8: `bound_commands` fails.
    command_fails: bool,
    /// MOD-127 M3 D8: `bound_env_presets` fails.
    env_fails: bool,
    /// How many times `bound_commands` or `bound_env_presets` was asked.
    toolbox_reads: std::sync::atomic::AtomicUsize,
    /// MOD-143: edits this source's `resolve_graph` answer, a row neither store would write.
    tamper: Option<fn(&mut ResolvedGraph)>,
}

impl<'a> TestSource<'a> {
    /// One `claude`/`sonnet` candidate per phase — the pair `RUN_1`'s own steps carry.
    fn claude(store: &'a MemStore) -> Self {
        Self {
            store,
            candidates: vec![(ids::AGENT_CLAUDE, "sonnet")],
            unbacked: None,
            race: None,
            dropped: None,
            mcp_fails: false,
            mcp_reads: std::sync::atomic::AtomicUsize::new(0),
            command_fails: false,
            env_fails: false,
            toolbox_reads: std::sync::atomic::AtomicUsize::new(0),
            tamper: None,
        }
    }

    /// No rung-1 candidate at all, so resolution falls through to the project rung.
    fn barren(store: &'a MemStore) -> Self {
        Self {
            store,
            candidates: Vec::new(),
            unbacked: None,
            race: None,
            dropped: None,
            mcp_fails: false,
            mcp_reads: std::sync::atomic::AtomicUsize::new(0),
            command_fails: false,
            env_fails: false,
            toolbox_reads: std::sync::atomic::AtomicUsize::new(0),
            tamper: None,
        }
    }
}

impl GraphSource for TestSource<'_> {
    async fn resolve_graph(&self, item: ItemId) -> Result<Option<ResolvedGraph>> {
        let mut graph = self.store.resolve_graph(item).await?;
        if let (Some(name), Some(graph)) = (self.dropped, graph.as_mut()) {
            graph.phases.retain(|row| row.phase.name != name);
        }
        if let (Some(id), Some(graph)) = (self.unbacked, graph.as_mut()) {
            let first = graph
                .phases
                .iter_mut()
                .min_by_key(|row| row.phase.position)
                .expect("the graph has a phase");
            first.phase.persona_id = Some(id);
            first.persona = None;
        }
        if let Some(raced) = self.race {
            let body = self
                .store
                .graph_body(raced)
                .await?
                .expect("the raced graph is there");
            let outcome = self
                .store
                .replace_graph(raced, body.graph.revision, body)
                .await?;
            assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
        }
        if let (Some(tamper), Some(graph)) = (self.tamper, graph.as_mut()) {
            tamper(graph);
        }
        Ok(graph)
    }

    async fn resolve_graph_by_id(&self, graph: StepGraphId) -> Result<Option<ResolvedGraph>> {
        self.store.resolve_graph_by_id(graph).await
    }

    async fn phase_agents(&self, phase: PhaseId) -> Result<Vec<PhaseAgent>> {
        Ok(self
            .candidates
            .iter()
            .enumerate()
            .map(|(position, (agent_id, model))| PhaseAgent {
                phase_id: phase,
                position: i32::try_from(position).expect("a handful of candidates"),
                agent_id: *agent_id,
                model: (*model).to_owned(),
            })
            .collect())
    }

    async fn prompt_template(
        &self,
        project: ProjectId,
        name: &str,
        version: Option<i32>,
    ) -> Result<Option<PromptTemplate>> {
        self.store.prompt_template(project, name, version).await
    }

    async fn agent(&self, id: AgentId) -> Result<Option<Agent>> {
        Ok(self
            .store
            .agents()
            .await?
            .into_iter()
            .map(|row| row.agent)
            .find(|agent| agent.id == id))
    }

    async fn agent_boxes(&self, box_id: BoxId) -> Result<Vec<AgentBox>> {
        self.store.agent_boxes(box_id).await
    }

    async fn bound_skills(&self, scope: ResolveScope) -> Result<Vec<BoundSkill>> {
        self.store.bound_skills(scope).await
    }

    async fn bound_mcp_servers(&self, scope: ResolveScope) -> Result<Vec<BoundMcp>> {
        self.mcp_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.mcp_fails {
            return Err(StoreError::Constraint(
                "the servers could not be read".to_owned(),
            ));
        }
        self.store.bound_mcp_servers(scope).await
    }

    async fn bound_commands(&self, scope: ResolveScope) -> Result<Vec<BoundCommand>> {
        self.toolbox_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.command_fails {
            return Err(StoreError::Constraint(
                "the commands could not be read".to_owned(),
            ));
        }
        self.store.bound_commands(scope).await
    }

    async fn bound_env_presets(&self, scope: ResolveScope) -> Result<Vec<BoundEnvPreset>> {
        self.toolbox_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.env_fails {
            return Err(StoreError::Constraint(
                "the presets could not be read".to_owned(),
            ));
        }
        self.store.bound_env_presets(scope).await
    }

    async fn missing_tags(&self, item: ItemId, box_id: BoxId) -> Result<Vec<String>> {
        self.store.missing_tags(item, box_id).await
    }
}

/// The demo fixture with `htui`'s `project.settings` replaced.
fn store_with_settings(settings: Value) -> MemStore {
    store_with(|data| {
        for project in &mut data.projects {
            if project.id == ids::PROJECT_HTUI {
                project.settings = settings.clone();
            }
        }
    })
}

/// The demo fixture, edited.
fn store_with(edit: impl FnOnce(&mut DemoData)) -> MemStore {
    let mut data = demo_data();
    edit(&mut data);
    MemStore::from_demo(data)
}

async fn feat_1(store: &MemStore) -> Item {
    store
        .item(ids::HTUI_FEAT_1)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds HTUI_FEAT-1")
}

/// `resolve` with an empty `app_setting` map and no requested scope.
async fn resolve_feat(
    store: &MemStore,
    source: &TestSource<'_>,
) -> std::result::Result<Resolved, ResolveError> {
    let item = feat_1(store).await;
    resolve(
        store,
        source,
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
}

// ---- MOD-127 M2 T5: the run-start toolbox freeze ----

use htui_core::model::{
    BindingChange, BindingKey, BindingLevel, EnvValue, McpServer, McpServerId, McpTransport,
    NewMcpServer, SnapshotMcpServer,
};

/// The seeded `feature` graph with `implement` divided into one `api` part, its planner agent
/// `planner`.
async fn divide_feature(store: &MemStore, planner: Option<AgentId>) {
    replace_feature(store, |body| {
        let node = body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "implement")
            .expect("the feature graph has `implement`");
        node.phase.split = Split::Divide;
        node.phase.fan_out = 1;
        node.phase.planner_agent_id = planner;
        node.parts = vec![PhasePart {
            phase_id: node.phase.id,
            position: 0,
            key: "api".to_owned(),
            title: "The API".to_owned(),
            brief: String::new(),
            owned_paths: vec!["src/api".to_owned()],
            acceptance: None,
            agent_id: None,
            model: None,
            persona_id: None,
        }];
    })
    .await;
}

/// The seeded `feature` resolve's phases and edges, for the pure tests below.
async fn feature_phases_and_edges() -> (Vec<super::SnapshotPhase>, Vec<SnapshotEdge>) {
    let store = MemStore::demo();
    let snapshot = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the seeded feature graph resolves")
        .snapshot;
    (snapshot.phases, snapshot.edges)
}

/// The `feature` graph's phase called `name` in the demo fixture.
fn feature_phase(data: &DemoData, name: &str) -> PhaseId {
    data.phases
        .iter()
        .find(|phase| phase.graph_id == ids::GRAPH_HTUI_FEAT && phase.name == name)
        .map(|phase| phase.id)
        .expect("the seeded feature graph has the phase")
}

/// The seeded `feature` graph, rewritten through `replace_graph` after `edit`.
async fn replace_feature(store: &MemStore, edit: impl FnOnce(&mut GraphBody)) {
    let mut body = store
        .graph_body(ids::GRAPH_HTUI_FEAT)
        .await
        .expect("MemStore never fails a read")
        .expect("the seeded feature graph is there");
    edit(&mut body);
    let outcome = store
        .replace_graph(ids::GRAPH_HTUI_FEAT, body.graph.revision, body)
        .await
        .expect("the store takes the edited graph");
    assert!(matches!(outcome, CasOutcome::Applied(_)), "{outcome:?}");
}

/// `feature`'s `phase` with `fan_out` set, and `htui`'s settings naming `agy` as the judge.
fn store_fanned(graph: StepGraphId, phase: &str, fan_out: i32) -> MemStore {
    let store = store_with(|data| {
        for row in &mut data.phases {
            if row.graph_id == graph && row.name == phase {
                row.fan_out = fan_out;
                // MOD-138 T4: resolve validates the row, and `ck_phase_split_fan_out` holds
                // `compete` to exactly `fan_out > 1`.
                row.split = Split::for_fan_out(fan_out);
            }
        }
    });
    store.set_project_settings(
        ids::PROJECT_HTUI,
        json!({ "judge_agent_id": ids::AGENT_AGY }),
    );
    store
}

/// `resolve` for any fixture item, with an `app_setting` map and no requested scope.
async fn resolve_item(
    store: &MemStore,
    item: ItemId,
    app: &BTreeMap<String, Value>,
) -> std::result::Result<Resolved, ResolveError> {
    let item = store
        .item(item)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture holds the item");
    resolve(
        store,
        &TestSource::claude(store),
        &item,
        RunMode::Manual,
        app,
        None,
        ids::BOX,
        None,
    )
    .await
}

/// `(from name, to name, kind, loop_limit)` of every edge, in the store's order: what a clone
/// must copy, with the phase ids it must not.
fn named_edges(
    phases: &[StepGraphPhase],
    edges: &[StepGraphEdge],
) -> Vec<(String, String, EdgeKind, Option<i32>)> {
    let name = |id: PhaseId| {
        phases
            .iter()
            .find(|phase| phase.id == id)
            .map(|phase| phase.name.clone())
            .expect("an edge joins two phases of its graph")
    };
    edges
        .iter()
        .map(|edge| (name(edge.from), name(edge.to), edge.kind, edge.loop_limit))
        .collect()
}

/// Every edge of `clone` is the clone's own: its `graph_id`, both endpoints among its phases,
/// an id none of `elsewhere` holds.
async fn assert_edges_are_the_clones(
    store: &MemStore,
    clone: StepGraphId,
    elsewhere: &[StepGraphEdge],
) {
    let phases = store
        .phases(clone)
        .await
        .expect("MemStore never fails a read");
    for edge in store
        .graph_edges(clone)
        .await
        .expect("MemStore never fails a read")
    {
        assert_eq!(edge.graph_id, clone, "the edge belongs to the clone");
        for end in [edge.from, edge.to] {
            assert!(
                phases.iter().any(|phase| phase.id == end),
                "edge {} ends at {end}, a phase of the clone",
                edge.id
            );
        }
        assert!(
            !elsewhere.iter().any(|other| other.id == edge.id),
            "edge {} has a fresh id",
            edge.id
        );
    }
}

/// The `-override` graphs of `htui`.
async fn overrides(store: &MemStore) -> Vec<StepGraph> {
    store
        .step_graphs(ids::PROJECT_HTUI)
        .await
        .expect("MemStore never fails a read")
        .into_iter()
        .filter(|graph| graph.is_override)
        .collect()
}

/// Attaches `key`'s server with `activation`.
async fn attach_mcp(store: &MemStore, key: BindingKey, activation: Activation) {
    store
        .set_skill_binding(
            key,
            None,
            BindingChange::Attach(htui_core::model::Attachment {
                pinned_version: None,
                position: 0,
                activation,
                globs: Vec::new(),
                languages: Vec::new(),
            }),
        )
        .await
        .expect("the attach is legal");
}

/// A primary repo of the HTUI project with a remote, integrating by `mode`.
async fn integrating_repo(store: &MemStore, mode: IntegrateMode) -> RepoId {
    let repo = store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: "core".to_owned(),
            remote_url: Some("https://forge.example/o/core.git".to_owned()),
            default_branch: Some("main".to_owned()),
            is_primary: true,
            vcs: htui_core::model::Vcs::Git,
        })
        .await
        .expect("the fixture project takes a repo");
    let outcome = store
        .update_repo(
            repo.id,
            repo.updated_at,
            RepoPatch {
                integrate: Some(Some(mode)),
                ..RepoPatch::default()
            },
        )
        .await
        .expect("the repo is there");
    assert!(
        matches!(outcome, CasOutcome::Applied(_)),
        "the repo moved under the case: {outcome:?}"
    );
    repo.id
}

/// MOD-127 M3 T5: the run-start freeze of commands and env presets (D8).
mod toolbox_m3;

// ---- MOD-143 T2: subgraph nodes (S7, S8, S10) ----
mod subgraph_nodes;

/// MOD-145 P11, P12: the resolve-time rules of repo-less projects and plain folders.
mod repo_kinds;

mod divide;
mod fan_out;
mod frozen_bounds;
mod integrate;
mod library_graphs;
mod live_graph;
mod memory;
mod override_adoption;
mod override_clone;
mod personas;
mod resolve_chain;
mod settings_warnings;
mod toolbox_freeze;
