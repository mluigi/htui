//! The `errors` topic of `graph`.

use super::*;

/// Why a graph could not be resolved into a snapshot.
///
/// Every variant is a refusal before a run row exists, which is the cheap end of ANA-2 §4.2's
/// "fail before a token is spent".
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// Neither the item nor its kind names a graph (`docs/ANA-2.md:274-276`).
    #[error("item {0} has no step graph")]
    NoGraph(ItemId),
    /// A phase names a template the project does not hold at any version.
    #[error("phase `{phase}` names template `{name}` which project {project} does not hold")]
    NoTemplate {
        /// `step_graph_phase.name`.
        phase: String,
        /// `step_graph_phase.template_name`.
        name: String,
        /// The project searched.
        project: ProjectId,
    },
    /// ANA-2 §4.1 rung 4: `phase_agent` is empty, the project names no `default_agent_id`, and
    /// nothing else may be guessed (`docs/ANA-2.md:288`).
    #[error("phase `{phase}` has no candidate agent (ANA-2 §4.1 rung 4)")]
    NoCandidate {
        /// `step_graph_phase.name`.
        phase: String,
    },
    /// A cap key in `project.settings` is not a non-negative integer (or the blob is not an
    /// object). A run with an unreadable cap never starts: the cap is a spend guard, and reading
    /// it as absent would run uncapped.
    #[error("project {project}: {cause}")]
    ProjectCaps {
        /// The project whose settings were read.
        project: ProjectId,
        /// The offending key and what was found. Not named `source`: `CapError` is no `Error`.
        cause: CapError,
    },
    /// A candidate names an `agent` row that is not there, so `agent_name` cannot be denormalised.
    #[error("phase `{phase}` candidate {agent} names no agent row")]
    NoAgentRow {
        /// `step_graph_phase.name`.
        phase: String,
        /// The `agent.id` that resolved to nothing.
        agent: AgentId,
    },
    /// `local` isolation shares the maintainer's own working tree, so two candidates would write
    /// over each other (ANA-2 §4.6).
    #[error("phase `{phase}` is `local` with fan_out {fan_out} (ANA-2 §4.6)")]
    LocalFanOut {
        /// `step_graph_phase.name`.
        phase: String,
        /// `step_graph_phase.fan_out`.
        fan_out: i32,
    },
    /// MOD-138 M3 D7: two non-palette nodes that can be live together (neither reaches the other
    /// over forward edges, [`forward_mask`]'s classification) both resolve to `local`, the
    /// maintainer's one working tree. The first pair in position order. Every phase resolves to
    /// `phase.isolation.unwrap_or(default_isolation)`, so a per-phase `worktree` override on
    /// either node is the remedy, a `local` project's included.
    #[error(
        "phases `{first}` and `{second}` are both `local` and can run at the same time (neither \
         reaches the other over forward edges), and `local` shares one working tree; set \
         `worktree` isolation on one of them (MOD-138 M3 D7)"
    )]
    LocalConcurrent {
        /// The earlier node's key, by position.
        first: String,
        /// The later node's key.
        second: String,
    },
    /// Plan D64 (OQ-5): a `review` phase cannot fan out, because the loop's gate reads one review
    /// verdict and a group's review would need a judge of reviews nothing defines. MOD-138 M2 D10
    /// widens it from the name to the rule: any node that reads its verdict (an outgoing
    /// `changes_requested` edge) is refused too, and a phase called `review` still is.
    #[error(
        "phase `{phase}` is a review with fan_out {fan_out}; a review cannot fan out (plan D64)"
    )]
    ReviewFanOut {
        /// `step_graph_phase.name`.
        phase: String,
        /// `step_graph_phase.fan_out`.
        fan_out: i32,
    },
    /// Plan D63: a phase fans out above `app_setting.max_fan_out`, refused at admission and
    /// never silently truncated (ANA-2 `:868`).
    #[error("phase `{phase}` fans out {fan_out}; max_fan_out is {max} (ANA-2 :868)")]
    FanOutCap {
        /// `step_graph_phase.name`.
        phase: String,
        /// `step_graph_phase.fan_out`.
        fan_out: i32,
        /// [`SnapshotSettings::max_fan_out`], resolved.
        max: u32,
    },
    /// Plan D63 (OQ-1): `Σ fan_out` plus one judge per judged phase exceeds
    /// `app_setting.max_agents_per_run` (ANA-2 `:870-875`). Retry attempts are not counted.
    #[error("run plans {planned} agents; max_agents_per_run is {max} (ANA-2 :870-875)")]
    AgentCap {
        /// The planned agent count.
        planned: u32,
        /// [`SnapshotSettings::max_agents_per_run`], resolved.
        max: u32,
    },
    /// Plan D14: an empty `repo_scope` overlaps nothing, because `'{}' && x` is false in Postgres,
    /// while ANA-2 §4.7 intends an empty `touched_paths` to overlap the whole primary repo. An
    /// item queued with an empty scope would silently defeat `claim_run`'s admission predicate, so
    /// resolution — which is where paths become a scope — is where the hole is closed.
    #[error("item {item} names primary repo {repo}; an empty repo_scope is refused (plan D14)")]
    EmptyScopeWithPrimary {
        /// The item being queued.
        item: ItemId,
        /// The project's `is_primary` repo.
        repo: RepoId,
    },
    /// Plan D119: a `touched_paths` entry is qualified with a repo slug the project holds no
    /// `repo` row for (ANA-2 §4.7 `:1025`'s `repo:glob`). Refused whether or not the caller also
    /// requested a scope, because the name is wrong either way.
    #[error(
        "item {item} touches repo `{name}`, which the project does not carry (ANA-2 §4.7 `:1025`)"
    )]
    UnknownTouchedRepo {
        /// The item being queued.
        item: ItemId,
        /// The qualifier, as written before the `:`.
        name: String,
    },
    /// MOD-138 D9: the shared validator refused the live graph, or its frozen expansion. The
    /// reason is the sentence `replace_graph` would give for the same body.
    #[error("graph `{graph}` is not a valid step graph: {reason}")]
    InvalidGraph {
        /// `step_graph.name`.
        graph: String,
        /// The validator's sentence.
        reason: String,
    },
    /// MOD-138 D6: a graph M1 freezes but cannot walk yet; lifted by MOD-139, MOD-140 and M3.
    /// M2 lifted (c), authored edges (D10).
    #[error("phase `{node}` cannot run yet: {reason}")]
    NotYetRunnable {
        /// The node refused: the divided node (its planner agent, no default parts, or a
        /// `plan_scope` past its parts; MOD-139 M3 D10), the palette phase, or the fanned-out node
        /// with an `asks_you` or `fails` edge (blueprint A7). M3 D8 moved R1's mixed `asks_you` node to
        /// the shared validator (W5), so it is an [`ResolveError::InvalidGraph`].
        node: String,
        /// Why.
        reason: NotRunnable,
    },
    /// MOD-139 M3 D10 (blueprint P-11): a default-parts divided node admission would refuse,
    /// refused before any run exists. The sentence is the `RunFailure`'s, which names the node.
    #[error("{reason}")]
    DivideRefused {
        /// The divided node's name.
        node: String,
        /// What `divide::admission_refusal` answered.
        reason: crate::status::RunFailure,
    },
    /// MOD-133 D3: a repo of the run's scope cannot integrate as its mode asks: the project's
    /// `integrate` default is unreadable, a non-`local` repo has no `remote_url`, or (M3 D4) a
    /// `pull_request` repo meets a phase that runs in place or an item key that is no branch
    /// name. The reason is the whole sentence ([`integrate_default_unreadable`],
    /// [`integrate_without_remote`], [`integrate_pull_request_in_place`],
    /// [`integrate_run_branch_invalid`]).
    #[error("{reason}")]
    IntegrateRefused {
        /// `repo.name`.
        repo: String,
        /// The sentence.
        reason: String,
    },
    /// MOD-145 P11: the project has no live repo and a phase of the graph needs one
    /// (`step_graph_phase.needs_repo`; palette and subgraph rows are exempt).
    #[error("`{phase}` needs a repo and this project has none")]
    NeedsRepo {
        /// `step_graph_phase.name`.
        phase: String,
    },
    /// MOD-145 P11: a plain folder of the run's scope under a `shared_serialized` phase, which
    /// needs git ([`htui_core::model::folder_needs_git`]).
    #[error("{}", htui_core::model::folder_needs_git(.repo, .phase))]
    FolderNeedsGit {
        /// The phase's name.
        phase: String,
        /// `repo.name` of the folder.
        repo: String,
    },
    /// MOD-145 P11: a phase fans out over a plain folder of the run's scope that it copies; only
    /// one copy could be copied back, so the candidates' work could not be compared and kept.
    #[error(
        "`{repo}` is a plain folder: phase `{phase}` fans out {fan_out}, and only one copy of a \
         folder can be copied back; set its fan_out to 1"
    )]
    FolderFanOut {
        /// The phase's name.
        phase: String,
        /// `repo.name` of the folder.
        repo: String,
        /// `step_graph_phase.fan_out`.
        fan_out: i32,
    },
    /// MOD-145 P11: a `divide` phase over a plain folder of the run's scope: its premerge and
    /// its parts are git ranges.
    #[error(
        "`{repo}` is a plain folder: divide phase `{phase}` merges its parts with git; take \
         `{repo}` out of the item's touched paths or stop dividing `{phase}`"
    )]
    FolderDivide {
        /// The divided node's name.
        phase: String,
        /// `repo.name` of the folder.
        repo: String,
    },
    /// The store said no.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// MOD-133 D3: the project's `integrate` setting is not a mode; `value` is its JSON text.
#[must_use]
pub fn integrate_default_unreadable(value: &str) -> String {
    format!("project setting `integrate` is {value}, not one of local, push, pull_request")
}

/// F2 O-L2: a git repo row with no `default_branch` (`chk_repo_git_fields` forbids it).
#[must_use]
pub fn integrate_without_default_branch(repo: &str) -> String {
    format!("`{repo}` is a git repo with no default branch: set one in Settings › Hierarchy")
}

/// F2 O-L2: the branch a git repo's work lands on, its `default_branch`; a row without one (which
/// `chk_repo_git_fields` forbids) refuses the resolve naming the repo.
pub(super) fn target_branch(repo: &Repo) -> std::result::Result<String, ResolveError> {
    repo.default_branch
        .clone()
        .ok_or_else(|| ResolveError::IntegrateRefused {
            repo: repo.name.clone(),
            reason: integrate_without_default_branch(&repo.name),
        })
}

/// MOD-133 D3: a non-`local` repo with no `remote_url` has nowhere to land.
#[must_use]
pub fn integrate_without_remote(repo: &str, mode: IntegrateMode) -> String {
    format!("`{repo}` integrates by `{mode}` but has no remote URL: set one, or set it to `local`")
}

/// MOD-133 M3 D4: a `pull_request` repo's steps reconcile into its run branch, which a phase
/// that runs in place (`local`, `shared_serialized`) cannot do; `phase` is the first such phase in
/// snapshot order.
#[must_use]
pub fn integrate_pull_request_in_place(repo: &str, phase: &str, isolation: Isolation) -> String {
    format!(
        "`{repo}` integrates by `pull_request`, which needs `worktree` or `copy` isolation, but \
         phase `{phase}` runs `{isolation}`: set the phase's isolation, or set the repo to \
         `local` or `push`"
    )
}

/// MOD-133 M3 D4: the item's key does not make a run branch name
/// ([`htui_core::model::run_branch_name`]); real keys always do, so this is only a guard.
#[must_use]
pub fn integrate_run_branch_invalid(repo: &str, key: &str) -> String {
    format!("`{repo}` integrates by `pull_request` but item key `{key}` is not a branch name")
}

/// MOD-138 D6: why a graph this version cannot walk is refused before its run exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotRunnable {
    /// MOD-139 M2 D17 (PRD Q1): a divided node with a planner agent configured; MOD-140 runs it.
    #[error("a divided node's planner agent runs from MOD-140 on")]
    PlannerAgent,
    /// MOD-139 M3 D10: a divided node with no default parts; only its planner can plan them.
    #[error("a divided node with no default parts needs its planner, which runs from MOD-140 on")]
    NoParts,
    /// MOD-139 M3 D10: a divided node whose planner may plan past its own parts.
    #[error(
        "a divided node that plans past its own parts (`plan_scope` `successors` or `graph`) runs from MOD-140 and MOD-141 on"
    )]
    PlanScope,
    /// (b) A palette node.
    #[error("a palette node is placed by a planner, which runs from MOD-140 on")]
    Palette,
    /// Blueprint A7 (MOD-138 M2): a fanned-out node with an outgoing `asks_you` or `fails`
    /// edge. Group routing runs neither the `asks_you` stop nor the `fails` loop, so its winner
    /// would decline every `asks_you` edge in silence and a group failure would never loop. (M2
    /// lifted D6(c): authored edges otherwise resolve.)
    #[error("a fanned-out node's `asks_you` or `fails` edge runs from MOD-138 M3")]
    FanOutEdge,
    /// MOD-143 S8: a subgraph node whose children a planner names (`subgraph_source` `planner`).
    #[error("a subgraph node that runs the items a planner names runs from MOD-140 on")]
    SubgraphPlanner,
    /// MOD-143 S8: a subgraph node whose child graph holds a subgraph node (depth 1).
    #[error("a subgraph node's graph holds a subgraph node; subgraphs nest one level deep")]
    NestedSubgraph,
    /// MOD-143 S8: a subgraph node that splits or is a palette node; a guard, since the validator
    /// refuses both at save.
    #[error("a subgraph node runs with split `none` and is never a palette node")]
    SubgraphSplit,
}

/// MOD-143 S8: a subgraph node's child graph is gone between the parent's read and its own.
#[must_use]
pub fn subgraph_graph_gone(node: &str) -> String {
    format!("subgraph node `{node}` names a graph that is gone")
}
