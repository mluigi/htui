//! The store seam of `docs/ANA-9.md` §6.1, quoted verbatim.
//!
//! Method names, parameter names, parameter order and the return types are copied from §6.1, not
//! paraphrased (plan V2). `PgStore: WriteStore`, `CacheStore: ReadStore` only,
//! [`MemStore`](crate::store::MemStore)`: WriteStore`. Nothing is added to these two traits in
//! MOD-1.
//!
//! **MOD-2 (plan D3)** adds six [`WriteStore`] methods and nothing to [`ReadStore`]: the four of
//! `docs/ANA-4.md` §4.1 that the session recorder writes through, plus the chat-run pair of the
//! MOD-2 PRD. They are the *whole* store seam MOD-2 needs before its milestone 9, so milestones 2
//! to 8 do not reopen this file. Milestone 7 reopens it once, for a seventh:
//! [`WriteStore::set_agent_box_quota`], the two-column latch of `docs/ANA-4.md` §7 that plan D67
//! keeps out of `upsert_agent_box` and plan D74 makes those two columns' only writer. The registry
//! read that goes with them, `agents()`, is **not**
//! here: `agent` and `agent_box` are not mirrored (`docs/ANA-9.md` §4.4), so it is inherent on
//! `MemStore` / `PgStore` and dispatched by `Backend`, following the `workspaces` / `box_info` /
//! `active_runs` / `projects` precedent.
//!
//! **MOD-2 milestone 9** reopens it a second time, and this time [`ReadStore`] grows too: the
//! prompt assembler of `docs/ANA-5.md` needs a document's **body**, the latest document per kind,
//! the amended §7.3 upstream walk and a project's `settings`. All four are reads of tables the
//! cache mirrors, which is ANA-2 §8's test for a trait method rather than an inherent one — and
//! that is what lets `CacheStore` answer them and `store::conformance`'s `READ_CASES` run over the
//! mirror (plan D96). [`WriteStore`] gains one: [`WriteStore::set_step_prompt`], the pre-flight
//! audit row. The prompt inputs that are **not** mirrored — `prompt_template`, `skill`,
//! `skill_version`, `toolbox_binding`, `box_tool` — stay inherent on `MemStore` / `PgStore` for the
//! same reason `agents()` does.
//!
//! **MOD-9 milestone 3** adds the skill readers to `WriteStore` beside their writers (plan D75),
//! as MOD-15 did; the bound-skill read the prompt uses stays inherent.
//!
//! **MOD-23** adds one narrow writer, [`WriteStore::set_agent_box_enabled`], the per-box switch
//! (plan D242).
//!
//! **MOD-42** (plan D1-D5, D12-D14) adds nine writer methods over two tables, `step_permission`
//! and `run_command`: the permission and control relay. Neither table is mirrored (plan OQ-4), so
//! all nine are online and writer-only, by the `command_runs` precedent; `RelayStore` and
//! `WorkerStore` forward seven of them, and `relay_view` / `answer_permission` stay here alone.
//!
//! **MOD-70** (plan D1-D5, D9) adds six writer methods for follow-ups to a running engine step's
//! live session, over `run_command` (a second kind) and `follow_up_window`; neither is mirrored
//! (plan D1). `RelayStore` forwards five of them; `request_follow_up`, the answer side, stays here
//! alone, as `answer_permission` does.
//!
//! **MOD-163** (plan D6, D7) adds two `ReadStore` reads and four `WriteStore` writers over
//! `memory_entry` and `memory_entry_revision`. Neither table is mirrored, so `CacheStore` answers both
//! reads `None` ("not available here"), as it answers `requirement_revisions`.
//!
//! **MOD-133** (plan D6) adds three `WriteStore` methods over `integration`, beside `repos`'
//! writer-side reads: [`WriteStore::integrations`], [`WriteStore::take_integrations`] and
//! [`WriteStore::settle_integration`]. The mirror holds the table for its readiness read only, so
//! neither `ReadStore` nor `CacheStore` grows.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use uuid::Uuid;

use crate::model::ItemState;
use crate::model::StoredCommandLog;
use crate::model::command::{Command, CommandPatch, NewCommand};
use crate::model::env_preset::{EnvPreset, EnvPresetPatch, NewEnvPreset};
use crate::model::ids::{CommandId, EnvPresetId};
use crate::model::link::{
    ArtifactLinkKind, DocumentLink, DocumentRef, ItemLink, LinkKind, ProposeDocumentLink,
    ProposeLink, WithdrawDocumentLink, WithdrawLink,
};
use crate::model::mcp::{McpServer, McpServerPatch, NewMcpServer};
use crate::model::skill::validate_name;
use crate::model::skill_glob::{SkillGlob, canonical_globs};
use crate::model::skill_language;
use crate::model::{
    Activation, Agent, AgentBox, AgentId, AnswerOutcome, Attachment, Binding, BindingChange,
    BindingKey, BindingKind, BindingLevel, BindingRef, BoxEdit, BoxId, BoxProbe, BoxRecord, BoxRow,
    CancelRequest, ChatRunSpec, CitationKind, Claim, CommandLog, CommandRun, CommandRunId,
    CommandRunStatus, CoordinatorRunSpec, CoordinatorStart, CoverageRow, CoverageState, Document,
    DocumentHead, DocumentId, FollowUpRequest, FollowUpSettle, GateOutcome, Item, ItemCitation,
    ItemFilter, ItemId, ItemKind, ItemKindId, ItemKindPatch, ItemPatch, ItemRequirement,
    ItemRevision, ItemSummary, LinkGraph, McpServerId, MemoryEntry, MemoryEntryId, MemoryPatch,
    MemoryReconfirm, MemoryRevalidation, MemoryRevision, MemorySource, MemoryState,
    MemorySupersede, MemoryUpdate, NewCommandRun, NewDocument, NewFollowUp, NewItem, NewItemKind,
    NewMemoryEntry, NewNote, NewOwnerDocument, NewPersona, NewProject, NewPromptTemplate, NewRepo,
    NewRequirement, NewRequirementArea, NewRun, NewRunMemory, NewRunPlan, NewRunStep, NewSkill,
    NewSkillVersion, NewStepGraph, NewWorkspace, Note, OpenPermission, OwnerDocument, PendingStop,
    PermissionChoice, PermissionId, PermissionStatus, Persona, PersonaId, PersonaPatch, PhaseAgent,
    PhaseId, PhasePatch, Project, ProjectId, ProjectPatch, ProjectType, PromptScope,
    PromptTemplate, QueueSetting, QueuedFollowUp, RelaySessionId, RelayView, Repo, RepoBoxPath,
    RepoId, RepoPatch, Requirement, RequirementArea, RequirementAreaId, RequirementFilter,
    RequirementId, RequirementPatch, RequirementRevision, RequirementSpec, RequirementState,
    RequirementUpdate, Resolution, ResolvedInput, Run, RunCommand, RunCommandId, RunCommandStatus,
    RunId, RunMemoryWrite, RunPlan, RunStatus, RunStep, RunStepCommit, RunStepTree, RunSummary,
    Scope, SessionEvent, SettleOutcome, Skill, SkillId, SkillPatch, SkillVersion, Status,
    StepGraph, StepGraphId, StepGraphPatch, StepGraphPhase, StepId, StepOpening, StepOutcome,
    StepPermission, StepStatus, StepTail, StopMode, SuspectReason, ToolCallCount, UpstreamEntry,
    UserId, WaitingCandidate, WaitingPermission, Workspace, WorkspaceBoxPath, WorkspaceId,
    WorkspacePatch, WorkspaceProject, WorkspaceRunCounts, WorkspaceStop,
};
use crate::model::{
    ChecklistDue, CoordinatorGroup, CoordinatorTurn, RelayedTurn, TurnLease, TurnStart,
};
use crate::model::{CloseOutAccept, CloseOutChecklist};
use crate::model::{CollectConsent, CollectSettle, NewRunCollect, RequestCollect, RunCollect};
use crate::model::{EdgeId, EdgeKind, GraphBody, GraphScope, PhasePart, Split, StepGraphEdge};
use crate::model::{IntegrateMode, Vcs};
use crate::model::{Integration, IntegrationState, LandOutcome};
use crate::model::{PLAN_SUFFIX, STAGE_KEYS, StepRole};
use crate::model::{PlanAdmission, PlanStatus, PlanToAdmit, RunPlanId};
use crate::prompt::settings::{Rungs, SettingKey, validate};
use crate::prompt::template::{TemplateRole, parse};
use crate::store::error::Result;

/// The hop ceiling of [`ReadStore::upstream_summaries`], the amended §7.3 upstream walk
/// (`docs/ANA-5.md` §4.3).
///
/// `R-PRM-1` says "one to two hops", so `2` is the ceiling and `0` is answered without a round
/// trip: the anchor term of the SQL backends' recursive CTE has no depth guard of its own, and
/// unlike [`ReadStore::links`]`(id, 0)` the root is the step's own item and is never an upstream
/// entry.
///
/// It lives beside the trait rather than in a backend because all three backends clamp and they
/// must clamp alike — a caller that did not sanitise `hops` gets the same answer from
/// `MemStore`, `PgStore` and `CacheStore` (T68, F-52 review, L2: the memory backend used to spell
/// it as a literal `2` while `htui-store` had the named constant, so the two could drift without
/// anything failing).
pub const MAX_UPSTREAM_HOPS: u8 = 2;

/// MOD-150 D2 (ANA-35 §7.6): a parent chain holds at most this many items, the bottom child and
/// the top parent included. `from parent to` is refused when the ancestors of `to` (`to`
/// included) plus the height of `from`'s subtree (`from` included) exceed it: attaching a subtree
/// moves every descendant down. Both stores walk at most `MAX_PARENT_DEPTH + 1` levels each way,
/// so the depth the refusal names is the same on both.
pub const MAX_PARENT_DEPTH: u8 = 8;

/// Everything a view can ask for. Implemented by every backend, online or offline.
#[allow(async_fn_in_trait)] // D2 / plan V3: rustc 1.98 warns on async fn in public traits; the
// signatures are ANA-9 §6.1 verbatim and `Backend` is concrete, so
// Send-ness is inferred at the call site instead of specified.
pub trait ReadStore: Send + Sync {
    /// Items of the scope that match the filter.
    async fn items(&self, scope: &Scope, filter: &ItemFilter) -> Result<Vec<ItemSummary>>;
    /// One item with its body.
    async fn item(&self, id: ItemId) -> Result<Option<Item>>;
    /// The link neighbourhood of an item, up to `hops` hops.
    async fn links(&self, id: ItemId, hops: u8) -> Result<LinkGraph>;
    /// The item's documents without their bodies.
    async fn documents(&self, id: ItemId) -> Result<Vec<DocumentHead>>;
    /// The item's notes.
    async fn notes(&self, id: ItemId) -> Result<Vec<Note>>;
    /// The item's runs with their steps.
    async fn runs(&self, id: ItemId) -> Result<Vec<RunSummary>>;
    /// The replay log of one step.
    async fn step_events(&self, step: StepId) -> Result<Option<Vec<SessionEvent>>>; // None = not cached
    /// The step's run and status with its log's rows from `seq` `from` on, in `seq` order
    /// (MOD-43 M2 P3); a negative `from` reads as 0, and the rows may be empty.
    ///
    /// `None` means this backend has no `run_step` row for `step`, which is not what
    /// [`step_events`](ReadStore::step_events)' `None` ("no event rows") says: a follower needs
    /// the status of a step that has not logged yet. The status and the rows come from one
    /// snapshot, so a terminal status never comes with rows read before the last flush.
    async fn step_tail(&self, step: StepId, from: i32) -> Result<Option<StepTail>>;

    /// One document **with its body**, or `None` when no row has that id (`docs/ANA-5.md` §8).
    ///
    /// [`documents`](ReadStore::documents) answers heads, which is what a list needs; the prompt
    /// assembler needs the text. On `ReadStore` rather than inherent because `document` is
    /// mirrored body and all (`cache_migrations/0001_mirror.sql:97-101`), so every backend can
    /// answer it.
    async fn document(&self, id: DocumentId) -> Result<Option<Document>>;

    /// The **latest version of each `kind`**, in `kinds` order, kinds the item has no row for
    /// omitted. An empty `kinds` means every kind the item has, in kind byte order.
    ///
    /// The order is the caller's because `docs/ANA-5.md` §4.7 rule 3 renders documents in the
    /// phase's `input_kinds` order and the prompt digest is a function of that order; sorting here
    /// would make the store the authority on something the graph owns. Byte order for the empty
    /// case for the reason [`UpstreamEntry::sort_canonical`](crate::model::UpstreamEntry::sort_canonical)
    /// gives: Postgres would otherwise order by collation and the mirror by bytes.
    ///
    /// This is **not** ANA-2 §8's resolver: it prefers no run's output and excludes no loser,
    /// because both need `run_step` rows MOD-4 owns. MOD-4 layers that on top (blueprint P-12).
    async fn documents_of_kinds(&self, item: ItemId, kinds: &[String]) -> Result<Vec<Document>>;

    /// Upstream items reached over `blocked_by`, `origin` and `parent` edges, up to `hops` (clamped
    /// to `1..=2`; `0` returns nothing), **one row per item at its minimum depth**, classified
    /// against `scope` (`R-PRM-1`, `R-PRM-2`).
    ///
    /// `docs/ANA-9.md` §7.3 as amended by `docs/ANA-5.md` §4.3, returned in canonical order
    /// ([`UpstreamEntry::sort_canonical`](crate::model::UpstreamEntry::sort_canonical)) so the
    /// three backends hand the assembler the same bytes.
    ///
    /// Directed, unlike [`links`](ReadStore::links): only `to_item_id` is followed, and only the
    /// kinds [`LinkKind::walks_upstream`](crate::model::LinkKind::walks_upstream) names (MOD-150
    /// D6). `in_scope` and `summary.is_some()` are separable facts — an in-scope item
    /// with no summary renders as `no summary yet`, an out-of-scope one as the `R-PRM-2` stub
    /// whose summary is not read at all.
    async fn upstream_summaries(
        &self,
        id: ItemId,
        hops: u8,
        scope: &PromptScope,
    ) -> Result<Vec<UpstreamEntry>>;

    /// One project row with its `settings`, or `None` when no row has that id
    /// (`docs/ANA-5.md` §8).
    ///
    /// `project.settings` is mirrored (`cache_migrations/0001_mirror.sql:57-61`), which is why
    /// this is a trait method while
    /// [`MemStore::project_settings`](crate::store::MemStore::project_settings) — the column
    /// alone, for the per-run token cap — stays inherent beside it.
    async fn project(&self, id: ProjectId) -> Result<Option<Project>>;

    // ---- ANA-2 §8: the run tables (MOD-4 milestone 1, plan D1) -------------------------------
    //
    // All five read a table the cache mirrors, which is §8's test for a trait method rather than
    // an inherent one: `run`, `run_step` and `run_step_commit` are mirrored already, and
    // `run_step_tree` becomes mirrored in this milestone.

    /// One `run` row, or `None`. Mirrored (`cache_migrations/0001_mirror.sql:103`), so every
    /// backend answers it.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn run(&self, id: RunId) -> Result<Option<Run>>;

    /// Every `run_step` of a run in `(position, attempt, fanout_index)` order — the judge
    /// (`fanout_index = -1`) sorts before its candidates. Empty for an unknown run: a list read is
    /// total, like [`documents`](ReadStore::documents).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn run_steps(&self, run: RunId) -> Result<Vec<RunStep>>;

    /// The step's `run_step_tree` rows in `repo_id` order; empty for an unknown step.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn step_trees(&self, step: StepId) -> Result<Vec<RunStepTree>>;

    /// The step's `run_step_commit` rows in `repo_id` order; empty for an unknown step.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn step_commits(&self, step: StepId) -> Result<Vec<RunStepCommit>>;

    /// ANA-2 §4.2's resolver as amended by MOD-73, which
    /// [`documents_of_kinds`](ReadStore::documents_of_kinds) is not (plan D2): per requested kind,
    /// the newer (higher `version`) of two picks over the item's documents of that kind. The
    /// **step-produced** pick takes rows whose producing step is not a fan-out loser
    /// (`selected IS NOT FALSE`), preferring one produced by a step of `run`, then another run's,
    /// each by version. The **hand-written** pick is the latest version with no producing step,
    /// which is any such document and not only a person's edit: the close-out `summary` is
    /// written with no producing step too. So an edit written at a gate, after this run's output, is what the next step reads, and a
    /// hand-written version older than this run's output is not. One entry per kind in `kinds`
    /// order, a missing kind carried as `document: None`. An empty `kinds` means every kind the
    /// item has, in kind byte order.
    ///
    /// Total, like the two list reads above: an unknown item resolves every requested kind to
    /// `None` rather than refusing, because a caller that asks for inputs of an item that is gone
    /// has the same problem either way and the step's own failure names the missing kinds.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn resolve_inputs(
        &self,
        item: ItemId,
        run: RunId,
        kinds: &[String],
    ) -> Result<Vec<ResolvedInput>>;

    // ---- ANA-11 §5.1: requirements (MOD-38) --------------------------------------------------

    /// The project's spec header, or `None` when it has none (mirrored, plan D12).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn requirement_spec(&self, project: ProjectId) -> Result<Option<RequirementSpec>>;

    /// The project's areas in `(position, code)` order, code by bytes; empty for an unknown
    /// project.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn requirement_areas(&self, project: ProjectId) -> Result<Vec<RequirementArea>>;

    /// The project's requirements matching `filter` (plan D14), in MOD-149 D6's list order
    /// ([`Requirement::list_cmp`](crate::model::Requirement::list_cmp): area_code by bytes, the
    /// key's number path, key by bytes), so a nested child follows its parent. The text filter is a literal substring of `key` or `body`, case-folded
    /// per backend as [`items`](Self::items)' is ([`RequirementFilter::text`]).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn requirements(
        &self,
        project: ProjectId,
        filter: &RequirementFilter,
    ) -> Result<Vec<Requirement>>;

    /// One requirement, or `None`.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn requirement(&self, id: RequirementId) -> Result<Option<Requirement>>;

    /// The requirement's revisions in `version` order; `Some(vec![])` for an unknown id on
    /// `MemStore`/`PgStore`, and `None` = not cached (the mirror holds no revisions, plan D12).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn requirement_revisions(
        &self,
        id: RequirementId,
    ) -> Result<Option<Vec<RequirementRevision>>>;

    /// The item's live citations with `suspect` derived (plan D11), in the requirement's list
    /// order ([`requirements`](Self::requirements)), then `kind` by bytes; empty for an unknown
    /// item.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn item_requirements(&self, item: ItemId) -> Result<Vec<ItemCitation>>;

    /// The requirement's live citations with each citing item's status and resolution, in
    /// `(item.key_prefix, item.key_number, item.id, kind)` order, text by bytes; empty for an
    /// unknown id.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn requirement_coverage(&self, requirement: RequirementId) -> Result<Vec<CoverageRow>>;

    /// MOD-118 M1 D2: every live citation of every requirement of `project`, with the
    /// requirement's id: per requirement exactly [`requirement_coverage`](Self::requirement_coverage)'s
    /// rows and order, requirements in [`requirements`](Self::requirements)' list order; empty
    /// for an unknown project. One statement on Postgres.
    ///
    /// Required on every implementor, never defaulted: a default looping `requirement_coverage`
    /// would hide one read per requirement behind a forward.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn project_requirement_coverage(
        &self,
        project: ProjectId,
    ) -> Result<Vec<(RequirementId, CoverageRow)>>;

    /// MOD-135 M1 S5: the item's close-out checklist. Each backend gathers a
    /// [`CloseOutFacts`](crate::model::CloseOutFacts) (the item, every run of it, every
    /// integration record of those runs with its repo's name, its own
    /// [`item_requirements`](Self::item_requirements) answer, and every live `parent` link into
    /// the item with the child's status), then answers
    /// [`CloseOutChecklist::assemble`](crate::model::CloseOutChecklist::assemble) over it. A
    /// closed item still answers, with `closable` empty.
    ///
    /// A display read: its statements need not share a snapshot. On `ReadStore` because `item`,
    /// `item_link`, `run`, `integration`, `repo` and the requirement tables are mirrored.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "item" }` for an
    /// unknown item; the backend's own failures.
    async fn close_out_checklist(&self, item: ItemId) -> Result<CloseOutChecklist>;

    /// MOD-149 D7: every requirement whose `refines_id` is `id`, nested children and cross-owner
    /// refinements alike, from any project, in [`requirements`](Self::requirements)' list order
    /// then `id`; empty for an unknown id. On the mirror, only rows of mirrored projects.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn requirement_refinements(&self, id: RequirementId) -> Result<Vec<Requirement>>;

    // ---- MOD-72: per-step tool-call counts (ANA-12 §3.2) ------------------------------------

    /// How many `tool_call` rows each step of the item's runs recorded, per `payload.tool_kind`
    /// (MOD-72 plan D1-D3): one row per `(step, tool_kind)` with `calls >= 1`, in
    /// [`ToolCallCount::sort_canonical`](crate::model::ToolCallCount::sort_canonical) order. A
    /// `tool_kind` that is missing or not a JSON string counts as `"other"`; a `tool_result` is
    /// half of a call and is not counted. Empty for an unknown item, or one whose steps recorded
    /// no call.
    ///
    /// On `ReadStore` because `session_event` is mirrored (`cache_migrations/0001_mirror.sql:125-128`):
    /// offline the mirror answers from its last-N-steps window, and a step outside it has no row,
    /// which reads as "no calls" (plan D2).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn tool_call_counts(&self, item: ItemId) -> Result<Vec<ToolCallCount>>;

    // ---- MOD-69: the waiting-on-you list (ANA-27 §5.1 T8) ------------------------------------

    /// The scope's candidates for the waiting-on-you list (MOD-69 plan D2): every item of a scope
    /// project that is `blocked`, **or** owns a run at `awaiting_approval` (MOD-144: a park never
    /// moves the item, so run status is the anchor), **or** is `open` over a `done` latest graph
    /// run holding a `refused` record (MOD-133 M2 E4, with those records), **or** waits for its
    /// close-out (MOD-135 S1, [`waits_for_close_out`](crate::model::waits_for_close_out): `open`,
    /// latest graph run `done`, no live graph run, every record of that run settled; with its
    /// [`CloseOutWaiting`](crate::model::CloseOutWaiting)), each with its live runs (`queued |
    /// running | awaiting_approval | stopped`) and each such run's steps. A finished
    /// run of a candidate is not carried; a chat run (no item) never is. In
    /// [`WaitingCandidate::sort_canonical`](crate::model::WaitingCandidate::sort_canonical) order.
    /// Empty for an empty scope.
    ///
    /// Rows only: what waits, and why, is `htui-worker`'s classification over them (plan D1),
    /// because the Resume case needs `status::cursor` over the run's snapshot. A display read: its
    /// statements need not share a snapshot, and the next refresh corrects a park that landed
    /// between them.
    ///
    /// On `ReadStore` because `item`, `run` and `run_step` are mirrored: offline the mirror answers
    /// from its last refresh.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn waiting_candidates(&self, scope: &Scope) -> Result<Vec<WaitingCandidate>>;

    // ---- MOD-163 M1: project memory entries (plan D6, D7) ------------------------------------

    /// The project's memory entries whose `state` is in `states` (`None`: every state; an empty
    /// list: none), in `(updated_at DESC, id)` order. `Some(vec![])` for an unknown project on
    /// `MemStore`/`PgStore`. `None` means "not available here": `memory_entry` is not mirrored
    /// (plan D7), so the offline mirror answers `None` and the M3 pane says so.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn memory_entries(
        &self,
        project: ProjectId,
        states: Option<Vec<MemoryState>>,
    ) -> Result<Option<Vec<MemoryEntry>>>;

    /// The entry's revisions in `version` order. `Some(vec![])` for an unknown id on
    /// `MemStore`/`PgStore`; `None` = not available here (the mirror, plan D7), as
    /// [`requirement_revisions`](Self::requirement_revisions) answers.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn memory_revisions(&self, id: MemoryEntryId) -> Result<Option<Vec<MemoryRevision>>>;

    // ---- MOD-147 M1 ----

    /// The workspace's scope row (MOD-147 D1): the one `project` with `owner_workspace_id =
    /// workspace`. `None` for an unknown workspace, and on the mirror for one whose scope row is
    /// not mirrored yet (the store worker adds it to the refresher's projects). Mirrored, so every
    /// backend answers.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn scope_project(&self, workspace: WorkspaceId) -> Result<Option<ProjectId>>;

    /// The project's owner documents (`item_id IS NULL`, MOD-147 D2), every version, bodies
    /// included, in `(kind bytes, version)` order; empty for an unknown project. Item documents
    /// never appear here, and owner documents never appear in [`documents`](Self::documents),
    /// [`document`](Self::document), [`documents_of_kinds`](Self::documents_of_kinds) or
    /// [`resolve_inputs`](Self::resolve_inputs).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn owner_documents(&self, project: ProjectId) -> Result<Vec<OwnerDocument>>;

    // ---- MOD-139 M1: run plans (plan D4) ------------------------------------------------------

    /// The run's `run_plan` revisions in `revision` order; empty for an unknown run. Mirrored
    /// (plan D2), so the offline mirror answers from its last refresh, as MOD-142's parts tree
    /// needs. On [`WorkerStore`](crate::store::WorkerStore) too: MOD-139 M2's admission and
    /// recovery read it.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn run_plans(&self, run: RunId) -> Result<Vec<RunPlan>>;

    // ---- MOD-130 M1: execution targets (D1-D4, D15, P10) ----------------------------------------

    /// Every target, the built-in `local` one included and retired ones too, ordered by `name`
    /// byte order, then `id` (MOD-130 M1, P10). Pickers filter retired targets themselves.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn targets(&self) -> Result<Vec<crate::model::Target>>;

    /// One target (MOD-130 M1).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with entity `"target"` when
    /// no row has that id.
    async fn target(&self, id: crate::model::TargetId) -> Result<crate::model::Target>;
}

/// Everything a write path needs.
///
/// Implemented by the stores that write where they read — `PgStore`, which needs a connection,
/// and `MemStore` — and by `htui-store`'s `Writer`, which holds one of the two. The read-only
/// mirror does not implement it, so an offline write is a compile error. (Between MOD-2 milestone
/// 4 and MOD-25 an offline sink implemented it too; MOD-25 removed it.)
#[allow(async_fn_in_trait)] // D2 / plan V3, as above.
pub trait WriteStore: ReadStore {
    /// Mints an item: counter upsert, key assembly and revision 1 in one transaction (§7.1, §4.1).
    async fn mint_item(&self, new: NewItem) -> Result<Item>;
    /// Compare-and-set edit on `item.version` (§7.2, §4.2).
    async fn update_item(
        &self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
    ) -> Result<UpdateOutcome>;
    /// Compare-and-set status move; never bumps `version`, never writes a revision (§4.2), never
    /// touches `closed_at` (MOD-144: only close-out sets it).
    ///
    /// `open ↔ blocked` only (MOD-144, ANA-35 §7.1). An illegal `(from, to)` is
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) without an update
    /// ([`legal_move`]); a missing row is
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) first (plan D14). A stale
    /// `from` on a legal pair is still `Ok(false)`. `to = closed` is refused from every status
    /// (MOD-38 PRD D1); use [`close_out`](WriteStore::close_out).
    async fn transition(&self, id: ItemId, from: Status, to: Status) -> Result<bool>;

    /// A refusal at `StartRun` written to an item no run holds (MOD-144 R1, MOD-7 D98): under the
    /// lock of `note.item_id` (`FOR UPDATE` on Pg, the write lock on Mem), the item's live graph
    /// runs are read **after** the lock is taken. A live graph run → `Ok(false)` and nothing
    /// written (D98: a refused item writes no note; the run holds it). Otherwise the note is
    /// written and an `open` item moves to `blocked`, `Ok(true)`; an item another writer already
    /// moved (`blocked`, `closed`) keeps its status and still gets the note (invariant 7).
    ///
    /// The engine's rung 4 and missing-tags refusals use it instead of
    /// [`transition`](Self::transition) and [`add_note`](Self::add_note): their `startable` read
    /// takes no lock, and `create_run` no longer writes the item, so a plain compare-and-set could
    /// block an item whose run another box created in between. A single `UPDATE ... WHERE NOT
    /// EXISTS (live run)` is not enough on Postgres (no re-check after the row-lock wait); the lock
    /// comes first.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown item;
    /// [`add_note`](Self::add_note)'s
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)s, with nothing written.
    async fn block_if_idle(&self, note: NewNote) -> Result<bool>;

    /// Appends session events under `fence`, skipping any `(run_step_id, seq)` already stored, and
    /// answers how many rows were actually inserted (`docs/ANA-4.md` §4.1, `docs/ANA-9.md` §4.3,
    /// MOD-40 plan D1).
    ///
    /// One statement: either every new row lands or none does, so a batch naming a step that does
    /// not exist, or a step whose run does not carry `fence`'s lease, writes nothing at all.
    /// Idempotence is the primary key's: a row already stored is skipped and not counted. That is
    /// what makes the recorder's re-offer of a batch whose answer it never got safe, and why such a
    /// replay may answer less than it offered; a **fresh** batch that answers less has met a second
    /// writer, which the recorder reports (MOD-40 plan D3).
    ///
    /// # Errors
    ///
    /// In this order: [`StoreError::Constraint`](crate::store::StoreError::Constraint) when an
    /// event names a `run_step` that does not exist;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when a named step's run has a
    /// `lease_owner` other than `fence`'s, even if every row is already stored;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `kind` / `role`
    /// outside the §4.3 `CHECK` lists.
    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> Result<usize>;

    /// Writes `run_step.usage`, and `run_step.prompt_digest` when `prompt_digest` is `Some`
    /// (`docs/ANA-4.md` §4.1; the digest parameter survives to milestone 9, plan D15(b)).
    ///
    /// `None` leaves the stored digest as it is rather than clearing it: the recorder computes the
    /// digest once, at the prompt, and every later usage write for the same step passes `None`.
    ///
    /// Written only while the step's run carries `fence`'s lease (MOD-40 plan D1).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) when the step does not exist;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when it does and its run's
    /// `lease_owner` is not `fence`'s.
    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> Result<()>;

    /// Creates or edits one `agent` row, keyed by `agent.id` (`docs/ANA-4.md` §4.1, §5.7), as a
    /// compare-and-set on `agent.updated_at` (MOD-40 plan D5, `docs/ANA-16.md` C6) — the
    /// [`set_setting`](WriteStore::set_setting) `App` rung's shape.
    ///
    /// `expected: None` is "I expect no row": every column is inserted as given, `created_at` and
    /// `updated_at` included (the migration's trigger is `BEFORE UPDATE` only). An id that is
    /// already stored is [`CasOutcome::Stale`] with the stored row, and nothing is written — so
    /// an agent seeded or created by another process is never overwritten by a create.
    ///
    /// `Some(t)` is the `updated_at` of the row the caller read and edited. Every column but the
    /// two stamps is written where the stored `updated_at` is still `t`; `created_at` is never
    /// rewritten and `updated_at` becomes the store's clock. A token that no longer matches is
    /// `Stale` with the row as it is now, and nothing is written.
    ///
    /// `Applied` carries the row as stored; its `updated_at` is the next token. Take tokens from
    /// a row the store answered (this outcome, or a registry read), never from a struct the caller
    /// built: Postgres keeps microseconds (MOD-40 blueprint F-17).
    ///
    /// Order, the same on every store: the id and the token first (`Stale`, `NotFound`), then the
    /// name, then the write. A stale edit is `Stale` even when it would also take another agent's
    /// name.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "agent"` for
    /// `Some(_)` on an id no row has; [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// when the write would give this id a name another id holds (`agent.name` is `UNIQUE`).
    async fn upsert_agent(
        &self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Agent>>;

    /// Inserts or updates one `agent_box` row, keyed by `(agent_id, box_id)` (`docs/ANA-4.md`
    /// §4.1, §5.7).
    ///
    /// `row.quota` and `row.quota_at` are **not part of what this writes** (MOD-2 plan D74). On
    /// the insert they land as `None`; on the update the stored pair is left exactly as it stood.
    /// [`set_agent_box_quota`](WriteStore::set_agent_box_quota) is their only writer, so a probe
    /// that read a row cannot hand a stale allowance back over a latch that landed after it - the
    /// lost update D74 removes.
    ///
    /// An [`AgentBox`] carrying either field is therefore neither an error nor a write. That is
    /// the one sharp edge the design keeps, and `store::conformance`'s
    /// `upsert_agent_box_cannot_write_quota` is what pins it.
    ///
    /// Since MOD-23 (D242) the update writes `enabled` as `row.enabled && !user_off`: a row the
    /// human switched off on this box stays off whatever the probe proposes. The insert is
    /// unchanged, since a fresh row has `user_off = false`.
    /// [`set_agent_box_enabled`](WriteStore::set_agent_box_enabled) is the switch.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the agent or the box
    /// does not exist.
    async fn upsert_agent_box(&self, row: &AgentBox) -> Result<()>;

    /// Writes `agent_box.quota` and `quota_at` of one **existing** row and nothing else — never
    /// `probe`, `enabled`, `version` or `path` (MOD-2 plan D67; `docs/ANA-4.md` §7's passive
    /// latch).
    ///
    /// Narrow on purpose: the latch runs inside a chat while a re-probe of the same row may be
    /// running beside it (plan D55/D60), and two writers of one row must not be one statement
    /// wide. No insert: a row that has never been probed has no columns to latch into.
    ///
    /// Since plan D74 this is also the **only** writer of the two columns —
    /// [`upsert_agent_box`](WriteStore::upsert_agent_box) cannot set or clear either — so a latch
    /// cannot be discarded by a re-probe that read the row before it landed.
    ///
    /// # Nothing can clear them yet (review L-6)
    ///
    /// The parameters are `Value` and `DateTime`, not `Option`s, so the single writer of the two
    /// columns can write them and **not** blank them: `Value::Null` would store a JSON null where
    /// `NULL` belongs, which no reader treats as "never latched". No caller needs clearing today —
    /// the latch always has a document, and a row nobody has latched into is `NULL` from its
    /// insert. **MOD-7 is the caller that will**: unregistering an agent from a box, or a
    /// re-registration that must not carry the last box's allowance forward, has to put the pair
    /// back to `NULL`, and that is when these two parameters become `Option`s across the five
    /// implementations and `store::conformance`. Widening them before there is a caller would be
    /// five signatures changed to express a case no code can reach.
    ///
    /// # Newest wins (MOD-40 plan D4)
    ///
    /// The write lands only when `quota_at` is at least the stored one: `quota_at IS NULL OR
    /// quota_at <= $quota_at`. Two chats on one box latch the same row from two processes, and a
    /// report that arrives late must not overwrite a newer allowance with an older one. `<=`, not
    /// `<`: a second latch of the same instant rewrites the document, which is how one session
    /// refreshes the spend under an unchanged `observed_at`. Callers pass microseconds, as the
    /// recorder does (`stamp`), so the comparison means the same on every store.
    ///
    /// Answers `true` when the pair was written and `false` when an equal-or-newer `quota_at`
    /// was already stored and nothing was written. `false` is not an error: the latch is
    /// best-effort, and "somebody newer got there first" is the ordering working.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "agent_box"` and
    /// id `"<agent_id>/<box_id>"` when no row has that key, whatever `quota_at` is.
    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> Result<bool>;

    /// Switches this agent on or off **on one box** (MOD-23 D242): writes `agent_box.user_off` and
    /// re-derives `agent_box.enabled`, and nothing else. It never writes `probe`, `version`,
    /// `path`, `probed_at`, `quota` or `quota_at`.
    ///
    /// The probe proposes `enabled` and the human vetoes it. `false` sets `user_off` and
    /// `enabled = false`, and while `user_off` holds,
    /// [`upsert_agent_box`](WriteStore::upsert_agent_box) cannot turn `enabled` back on. `true`
    /// clears `user_off` and sets `enabled` to the stored probe's verdict: `true` when the row
    /// holds no probe document, else whether its `status` is `ready` (a document without a
    /// `status` is not ready).
    ///
    /// An absent row is inserted bare: `enabled` as switched, every probe column `NULL`, so a
    /// reader treats it as never probed. No compare-and-set: the switch is an absolute set, and a
    /// token on `agent_box.updated_at` would be spent by every probe. The last of two concurrent
    /// switches wins, and both see it on their re-read.
    ///
    /// The only writer of `user_off` (MOD-2 D74's single-writer shape).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the agent or the box
    /// does not exist; nothing is written.
    async fn set_agent_box_enabled(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
    ) -> Result<()>;

    /// Writes one box probe (MOD-7 D10): the hardware columns, `probed_tags`, `htui_version`,
    /// `last_probed_at` and `probe_spec_digest`, and replaces this box's `box_tool` set, in one
    /// transaction. A narrow machine writer (MOD-2 D74): never `hostname`, `declared_tags`, `quirks`,
    /// `settings`, `machine_fingerprint`, `edit_version` or `last_seen_at`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "box"` when no
    /// row has `probe.box_id`; [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// when a tool name repeats or `spec_digest` is not 64 lowercase hex. `NotFound` for an
    /// unknown box wins over any `Constraint` the same probe would also hit. Either way nothing is
    /// written.
    async fn record_box_probe(&self, probe: &BoxProbe) -> Result<()>;

    /// Every box of this user with its tools and recorded spec digest (MOD-7 D10, D18): boxes by
    /// id, tools by name byte order (`COLLATE "C"`), so every store answers byte for byte.
    ///
    /// # Errors
    ///
    /// Whatever the backend's read fails with.
    async fn boxes(&self) -> Result<Vec<BoxRecord>>;

    /// The box editors' compare-and-set (MOD-7 milestone 2, D41; MOD-41 plan D10): writes the
    /// columns `edit` names, the `executor` key of `box.settings` when `edit.executor` is `Some`,
    /// and `edit_version + 1`, where the row is this user's and its `edit_version` is `expected`,
    /// in one statement. A narrow human writer (MOD-2 D74): never `hostname`, the probe columns,
    /// `htui_version`, any other `settings` key, `machine_fingerprint`, `probe_spec_digest`,
    /// `last_seen_at` or `box_tool`. Registration and the probe never write `edit_version`, so
    /// neither can stale an open editor.
    ///
    /// **Every human writer of `box` is this compare-and-set** (MOD-40 plan D6, `docs/ANA-16.md`
    /// C7). It and [`set_queue_setting`](WriteStore::set_queue_setting)'s `Box` target (MOD-12 M2
    /// D9) are `box.settings`' only writers, which admission reads under `claim_run`'s row lock:
    /// both key by key (`executor` here, `max_concurrent_items` there), under the same
    /// `edit_version` guard, and every other key (`command_limits`, unknown ones) survives. A second, unguarded
    /// `UPDATE box SET settings` would let two editors overwrite each other silently.
    ///
    /// Answers [`CasOutcome::Applied`] with the row as written, or [`CasOutcome::Stale`] with the
    /// row as it is now when `expected` is spent (nothing is written).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "box"` for an
    /// unknown id **or a box of another `app_user`** (the reach of [`boxes`](WriteStore::boxes));
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) carrying
    /// [`canonical_declared_tags`](crate::model::canonical_declared_tags)'s sentence for a tag it
    /// refuses, [`EXECUTOR_MUST_BE_KNOWN`] for an
    /// [`Executor::Other`](crate::model::Executor::Other), or [`BOX_SETTINGS_NOT_AN_OBJECT`] for an
    /// executor asked of a blob that is not a JSON object. Precedence: `NotFound`, then `Stale`,
    /// then `Constraint` (tags, executor, blob), and a refusal writes nothing.
    async fn edit_box(&self, id: BoxId, expected: i32, edit: BoxEdit)
    -> Result<CasOutcome<BoxRow>>;

    /// The stored `app_setting` row keyed
    /// [`BOX_PROBE_SPEC_KEY`](crate::model::BOX_PROBE_SPEC_KEY) and its compare-and-set token
    /// (MOD-51 D2, MOD-7 D52), **unvalidated**: whether the probe would accept the value is
    /// `htui-agent`'s question (`htui_agent::box_probe::spec::effective`), not the store's.
    ///
    /// `None` when there is no row; a row always answers `value: Some`.
    ///
    /// # Errors
    ///
    /// Whatever the backend's read fails with.
    async fn box_probe_spec(&self) -> Result<Option<StoredSetting>>;

    /// Sets, replaces or clears the `box_probe_spec` overlay, a compare-and-set on the row's
    /// `updated_at` (MOD-51 D2, `docs/ANA-16.md` C7). The narrow typed writer beside the `App` rung
    /// of [`set_setting`](WriteStore::set_setting), whose keys are the closed `SettingKey` enum.
    ///
    /// - `overlay: Some(v)`, `expected: None` ("I expect no row"): inserts. A row already there is
    ///   [`CasOutcome::Stale`] carrying it, never an overwrite.
    /// - `overlay: Some(v)`, `expected: Some(t)`: replaces the value where `updated_at = t`.
    /// - `overlay: None`, `expected: Some(t)`: deletes the row where `updated_at = t`, answering
    ///   `Applied(None)`.
    ///
    /// `Applied(Some(row))` carries the value as written and the store's new token. A miss is
    /// `Stale` with the row as it is now, and **`Stale(None)` when the row is gone**. That differs
    /// from `set_setting`'s `NotFound` on purpose: a row deleted under an open editor is a miss
    /// like a spent token (MOD-7 D48), and the editor retries with `expected: None`. Nothing is
    /// written on a miss.
    ///
    /// The store checks only what it can know without the probe. Whether the keys, tools and
    /// patterns mean anything is checked by the caller first (`htui::box_settings::serve`, through
    /// `htui_agent::box_probe::spec::check`).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) carrying
    /// [`BOX_PROBE_SPEC_NOT_AN_OBJECT`] for a `Some(v)` that is not a JSON object, or
    /// [`BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN`] for `None` with `expected: None`. Both are decided
    /// before any read, so they win over `Stale`, and a refusal writes nothing.
    async fn set_box_probe_spec(
        &self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredSetting>>>;

    /// Mints the `run` / `run_step` pair of a free-standing chat, both `ON CONFLICT (id) DO
    /// NOTHING` (MOD-2 plan D4).
    ///
    /// Both rows are written `status = 'running'` with `finished_at NULL`, which
    /// [`finish_chat_run`](WriteStore::finish_chat_run) closes. The ids are the spec's, minted
    /// client-side, so a start retried after an answer that never arrived converges on one pair of
    /// rows rather than two.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the project, box,
    /// user or agent the spec names does not exist.
    async fn start_chat_run(&self, chat: &ChatRunSpec) -> Result<()>;

    /// Closes both rows of a chat run: `run.status` / `run_step.status` to the same name, and
    /// `finished_at` on both (MOD-2 plan D4).
    ///
    /// Without this the chat would count towards `active_runs` forever. `status` must be one of
    /// the three terminal values [`RunStatus`] and
    /// [`StepStatus`] share - `done`, `failed`, `cancelled` - because a
    /// live status has no `run_step` counterpart to write.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) when the run or the step does
    /// not exist; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a
    /// non-terminal `status`.
    async fn finish_chat_run(
        &self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
    ) -> Result<()>;

    /// Starts a coordinator turn (`R-ORCH-14`, MOD-136 S4): in one transaction, the item-less
    /// `run` of `kind 'coordinator'` and its one `run_step` (position 0, attempt 1, fanout 0,
    /// [`COORDINATOR_PHASE`](crate::model::COORDINATOR_PHASE), the spec's agent and model), both
    /// `running` with `finished_at NULL` and the run's `target_box_id` = `executing_box_id` = the
    /// spec's box. The run carries the owner's `project_id` and `workspace_id`
    /// ([`CoordinatorOwner::project`](crate::model::CoordinatorOwner::project) and
    /// [`workspace`](crate::model::CoordinatorOwner::workspace)), `mode 'manual'` and no lease: the
    /// host that runs the turn leases it, as a chat's host does. A turn ends through
    /// [`finish_chat_run`](WriteStore::finish_chat_run) and its opening is
    /// [`record_opening`](WriteStore::record_opening).
    ///
    /// An owner has one live turn (`uq_run_coordinator_live`): while its run is in a non-terminal
    /// status a second spec writes nothing and answers [`CoordinatorStart::Live`] with the live run
    /// and its step. The ids are the spec's, minted client-side, so a start retried after an
    /// answer that never arrived finds its own run stored and answers [`CoordinatorStart::Started`]
    /// (writing the step if only the run was stored), whatever the run's status by then.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the project, box,
    /// user or agent the spec names does not exist; with
    /// [`coordinator_owner_is_a_scope_row`] for a `Project` owner that is a workspace's scope
    /// row, and with [`coordinator_owner_not_the_scope_row`] for a `Workspace` owner whose
    /// `scope_row` is not that workspace's.
    async fn start_coordinator_run(&self, spec: &CoordinatorRunSpec) -> Result<CoordinatorStart>;

    /// Starts a coordinator turn under its host's lease (MOD-136 M3 S2, S3): in one transaction,
    /// first the owner's live coordinator turn is reaped when its lease has expired (`failed`, with
    /// its running step, [`coordinator_turn_interrupted`]'s words, the lease released; the spec's own
    /// run is never the one reaped), then everything
    /// [`start_coordinator_run`](WriteStore::start_coordinator_run) checks and writes, with
    /// `lease_owner = lease.owner`, `lease_box_id = lease.box_id`, `lease_expires_at = <store now> +
    /// lease.ttl` and `checklist_of` on the run. A turn is leased from its first row, so the host
    /// refreshes the lease with [`refresh_lease`](WriteStore::refresh_lease) and fences its writes on
    /// it, and a host that died leaves a turn the next start or
    /// [`reap_coordinator_turns`](WriteStore::reap_coordinator_turns) closes.
    ///
    /// Answers, in this order: [`TurnStart::Started`] when the spec's rows are stored, written now or
    /// by an earlier attempt of the same spec; [`TurnStart::Checklisted`] with the turn that names
    /// `checklist_of` already (`uq_run_checklist_of`: one turn per graph run, whatever its status;
    /// nothing written); [`TurnStart::Live`] with the owner's live turn, its step and its
    /// `lease_box_id` (nothing written).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for everything
    /// [`start_coordinator_run`](WriteStore::start_coordinator_run) refuses, and with
    /// [`checklist_turn_needs_a_graph_run`] when `checklist_of` names no `graph` run of the owner's
    /// project; a `ttl` out of range, as [`take_lease`](WriteStore::take_lease) refuses it.
    ///
    /// A spec with `relayed_from` (MOD-136 M4 S2) is checked after the owner, box, user, agent and
    /// `checklist_of` checks and before the reaping: the origin is a live workspace coordinator
    /// turn ([`relay_needs_a_workspace_turn`]), not itself relayed ([`relay_is_one_hop`]); the
    /// owner is a project of that workspace ([`relay_target_not_below`]); and `checklist_of` is
    /// none ([`relayed_turn_is_not_a_checklist`]).
    async fn start_coordinator_turn(
        &self,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
        checklist_of: Option<RunId>,
    ) -> Result<TurnStart>;

    /// Ends a coordinator turn its host leased (MOD-136 M3 S2), fenced on `lease_owner = owner`: the
    /// run and its running step move to `status` (`done`, `failed` or `cancelled`), `failure` is
    /// written to `run.failure` and the lease is released, in one transaction. `Ok(false)` when
    /// another owner holds the lease, none does, or the run is already terminal: nothing is written.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `status` that is not
    /// `done`, `failed` or `cancelled` ([`not_a_terminal_status`]);
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }` for no such
    /// run.
    async fn finish_coordinator_turn(
        &self,
        run: RunId,
        owner: Uuid,
        status: RunStatus,
        failure: Option<&str>,
    ) -> Result<bool>;

    /// The sweep of a box's dead turns (MOD-136 M3 S2, S3): every `running` coordinator turn with
    /// `executing_box_id = box_id` and no lease or one that expired by `now` moves to `failed`
    /// with its running step, `failure` = [`coordinator_turn_interrupted`]'s words and the lease
    /// released. Answers the runs it moved, oldest first.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn reap_coordinator_turns(&self, box_id: BoxId, now: DateTime<Utc>)
    -> Result<Vec<RunId>>;

    /// The checklists waiting for a turn on `box_id` (MOD-136 M3 S2, S7, D2): the items whose
    /// close-out row shows ([`ItemState::Done`] by the `items` projection's own rule: `open`, the
    /// latest non-cancelled graph run `done`, every record of it landed), whose latest graph
    /// run's `executing_box_id` is `box_id`, whose project's `settings` hold a non-null
    /// `coordinator` key, and that run no turn names in `checklist_of`; by `(run.finished_at,
    /// item.id)`, at most [`CHECKLIST_TURNS_DUE_MAX`]. The host validates the key
    /// (`resolve_coordinator`).
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn checklist_turns_due(&self, box_id: BoxId) -> Result<Vec<ChecklistDue>>;

    /// The owner's newest terminal coordinator turn by `(started_at, id)` (MOD-136 M3 S2, S5), with
    /// its step's agent; `project` is [`CoordinatorOwner::project`](crate::model::CoordinatorOwner::project), the scope row for a workspace's.
    /// `None` for an owner with no finished turn. A live turn is never answered.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn last_coordinator_turn(&self, project: ProjectId) -> Result<Option<CoordinatorTurn>>;

    /// The turns whose `relayed_from` names a coordinator turn of `project`, the **origin** owner's
    /// project (the scope row of the relaying workspace), newest first by `(started_at, id)`, at
    /// most `limit` capped at [`RELAYED_TURNS_MAX`](crate::model::RELAYED_TURNS_MAX) (MOD-136 M4 S2). Ids, status, times and the
    /// failure sentence only: no proposal's text is read (S7).
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn relayed_turns(&self, project: ProjectId, limit: u8) -> Result<Vec<RelayedTurn>>;

    /// The coordinator conversations of `workspace` (MOD-136 M4 S9): the workspace's own first
    /// (`owner: Workspace`, the scope row's slug), then one per member project in
    /// `workspace_project.position` order, ties by project slug, **every** one of them even with no
    /// turns. `turns` counts every coordinator run of the owner and `latest` is its newest by
    /// `(started_at, id)` of any status.
    ///
    /// # Errors
    ///
    /// `NotFound` `workspace` for an unknown id.
    async fn coordinator_groups(&self, workspace: WorkspaceId) -> Result<Vec<CoordinatorGroup>>;

    /// Writes `run_step.prompt_digest` and `run_step.trim_record`, both, and nothing else
    /// (`docs/ANA-5.md` §4.4): the pre-flight audit of `R-PRM-3` / `R-ORCH-11`, written at stage 3
    /// before a session starts.
    ///
    /// The same digest `htui_agent`'s `Recorder::record_prompt_digesting` will later recompute
    /// over the digest text ANA-5 supplies (MOD-33 D271) and hand to
    /// [`set_step_usage`](WriteStore::set_step_usage), so the column's two writers agree by
    /// construction rather than by ordering. The digest text is the sent text with each undigested
    /// span's value replaced by its stand-in; where there is none, as for a chat, it is the same
    /// text.
    ///
    /// Not folded into `set_step_usage`: that one is the **chat** path's digest writer (plan D97),
    /// whose prompt has no template, no sections and no trim record to write.
    ///
    /// Written only while the step's run carries `fence`'s lease (MOD-41 plan D1, as
    /// [`set_step_usage`](WriteStore::set_step_usage) since MOD-40 plan D1).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) with `entity: "run_step"` when
    /// the step does not exist; [`StoreError::Fenced`](crate::store::StoreError::Fenced) when it
    /// does and its run's `lease_owner` is not `fence`'s.
    async fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> Result<()>;

    // ---- MOD-15 milestone 1: the hierarchy (plan D1-D12) -----------------------------------
    //
    // Every edit is a compare-and-set on `updated_at` (D3): the caller passes the token it edited
    // from, the trigger (`clock_timestamp()`) writes the next one, no statement here sets it.
    // `workspace_project` has no `updated_at` and the two path tables are per-box rows with one
    // writer each, so those three are plain upserts. Readers are here rather than on `ReadStore`
    // (D1) so the conformance suite can read back what it wrote on both stores.

    // workspace

    /// Inserts a workspace **and its scope row** (MOD-147: `@<slug>`, type `workspace`, the
    /// `WS` seed — one kind, one graph, two phases, two edges, ten templates) in one transaction;
    /// the returned row carries the store's clock, not the caller's.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when `slug` is taken (or
    /// its scope row's `@<slug>` is) or `created_by` names no user; nothing is written then.
    async fn create_workspace(&self, new: NewWorkspace) -> Result<Workspace>;

    /// Edits `slug` / `name` / `description` when the row's `updated_at` still equals `expected`;
    /// `Stale` carries the row as it is now so the editor can reload (D3). A `slug`/`name` edit
    /// renames the scope row (`@<slug>`, the workspace's name) in the same transaction (MOD-147
    /// D7).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the new `slug`
    /// collides.
    async fn update_workspace(
        &self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
    ) -> Result<CasOutcome<Workspace>>;

    /// One workspace by id, `None` when there is no such row.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace(&self, id: WorkspaceId) -> Result<Option<Workspace>>;

    // workspace links and box paths

    /// Inserts or repositions a workspace-to-project link (PK `(workspace_id, project_id)`, no
    /// `updated_at`, so no CAS).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`scope_row_joins_no_workspace`], MOD-147 D4) when the project is a scope row, judged
    /// first; [`StoreError::Constraint`](crate::store::StoreError::Constraint) when either id names
    /// no row.
    async fn upsert_workspace_project(&self, link: &WorkspaceProject) -> Result<()>;

    /// Removes one link; the project survives (D4).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) (`entity: "workspace_project"`)
    /// when no such link exists.
    async fn remove_workspace_project(
        &self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> Result<()>;

    /// A workspace's links ordered by `position`, then `project_id` bytes.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_projects(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceProject>>;

    /// Inserts or replaces this box's root path for a workspace (PK `(workspace_id, box_id)`); the
    /// trigger advances `updated_at` on replace.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when either id names no
    /// row.
    async fn upsert_workspace_box_path(&self, path: &WorkspaceBoxPath) -> Result<()>;

    /// Every box's root path for a workspace, ordered by `box_id` bytes.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_box_paths(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceBoxPath>>;

    // project

    /// Inserts a project with `settings = {}` and no secret provider (M1 D9) and seeds it, in
    /// the same transaction, with `htui_core::seed`'s catalogue: five default graphs, their
    /// fifteen phases (ANA-2 §4.1 as amended by PRD D3/D5), five kinds and the ten
    /// `DEFAULT_TEMPLATES` at version 1 (M2 D4). `item_key_counter` is not seeded.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`project_slug_refusal`], MOD-147 D3) when `slug` starts with `@`, judged first;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when `slug` is taken or
    /// `created_by` names no user; either way nothing is written.
    async fn create_project(&self, new: NewProject) -> Result<Project>;

    /// Edits `slug` / `name` / `description` under CAS; never touches `settings` (that is
    /// [`set_setting`](Self::set_setting)'s).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`project_slug_refusal`], MOD-147 D3) when a `slug` patch starts with `@`, judged first;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on a `slug` collision, or
    /// on any `slug` patch of a scope row (its slug follows its workspace's).
    async fn update_project(
        &self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
    ) -> Result<CasOutcome<Project>>;

    // repo and repo box paths

    /// Inserts a repo. `is_primary: true` clears the project's current primary in the same
    /// transaction so `uq_repo_primary` never trips (D10). MOD-106: the project's **first live
    /// repo is primary whatever `is_primary` says**, so a project with live repos always has
    /// exactly one live primary (`trg_repo_one_primary` is the backstop). Names are unique among
    /// live repos: an archived repo's name is free again. Postgres locks the project row first, so
    /// two first-repo creates serialise.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint), before any write, with
    /// [`folder_has_no_git_fields`] for a folder with a remote or a branch and
    /// [`git_needs_branch`] for a git repo without a branch; then when `(project_id, name)` is
    /// taken by a live repo or `project_id` names no row.
    async fn create_repo(&self, new: NewRepo) -> Result<Repo>;

    /// Edits under CAS; `is_primary: Some(true)` demotes the other primary (its `updated_at`
    /// advances too); `remote_url: Some(None)` clears the URL. `vcs` never changes (MOD-145 P3).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id; a spent
    /// token is [`CasOutcome::Stale`]; then, before any write,
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`repo_archived`]
    /// on an archived row, [`primary_required`] for `is_primary: Some(false)` on the primary
    /// (MOD-106: promote another repo instead), [`folder_has_no_git_fields`] for a branch or a
    /// remote on a folder, [`folder_integrates_locally`] for a folder's `integrate` other than
    /// `local`; and on a `name` collision among live repos.
    async fn update_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
    ) -> Result<CasOutcome<Repo>>;

    /// MOD-106: archives a repo under CAS on `updated_at`, in one transaction, in this order:
    /// the row becomes `is_primary = false, archived_at = now`; then, when it was the primary,
    /// `successor` (else the oldest live repo by `(created_at, id)`) becomes primary. Archiving
    /// the last live repo leaves the project repo-less. `repo_box_path` rows and every history
    /// row stay. Answers the archived row.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id; a spent
    /// token is [`CasOutcome::Stale`] and writes nothing; then
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`repo_archived`]
    /// for an archived row, [`successor_not_live`] when `successor` is not another live repo of
    /// the same project, and [`repo_in_use`] while a live run
    /// ([`RunStatus::is_active`](crate::model::RunStatus::is_active)) holds the repo in its
    /// `repo_scope`.
    async fn archive_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
    ) -> Result<CasOutcome<Repo>>;

    /// A project's **live** repos ordered by `name` bytes (`COLLATE "C"`, as
    /// `prompt_templates`). MOD-106: archived repos are out of scope, overlap and repo maps, so
    /// every reader of this list sees live repos only; [`repos_with_archived`] is the history
    /// read.
    ///
    /// [`repos_with_archived`]: WriteStore::repos_with_archived
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn repos(&self, project: ProjectId) -> Result<Vec<Repo>>;

    /// MOD-106: a project's repos, live and archived, ordered by `name` bytes, then
    /// `archived_at` (a live row after the archived ones of its name), then id. For the readers
    /// that name repos out of history: Settings, close-out, run history, collect questions.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn repos_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>>;

    /// Inserts or replaces this box's checkout path for a repo (PK `(repo_id, box_id)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when either id names no
    /// row.
    async fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> Result<()>;

    /// Inserts this box's checkout path for a repo **only where none exists** (MOD-7 milestone 4,
    /// D104): `Ok(true)` when the row was written, `Ok(false)` when a row for
    /// `(repo_id, box_id)` already existed, which is then left exactly as it was.
    ///
    /// The compare-and-set path inference needs, keyed on the row's **absence**, which no
    /// reconnect changes (the PRD's box-writer constraint). A manual
    /// [`upsert_repo_box_path`](Self::upsert_repo_box_path) racing it either lands first, so this
    /// answers `false`, or overwrites the inferred row, so the manual path wins. `updated_at` is the
    /// store's: the value passed in is ignored on both backends.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when either id names no
    /// row, and nothing is written.
    async fn infer_repo_box_path(&self, path: &RepoBoxPath) -> Result<bool>;

    /// Every box's checkout path for a repo, ordered by `box_id` bytes.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn repo_box_paths(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>>;

    // item_kind

    /// Inserts a kind. The prefix is checked by [`ItemKind::prefix_is_valid`] before the statement
    /// and `default_graph_id` must be a graph the kind's project may use (D11, widened by MOD-138
    /// D12): its own, a workspace's that holds it, or the library's.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a bad prefix, a taken
    /// `(project_id, prefix)` or `(project_id, name)`, or a graph the project may not use
    /// ([`graph_not_usable`]). MOD-147: a scope row may also use its own workspace's graphs (D7),
    /// and its kind may not take a prefix a current member project's kind uses
    /// ([`workspace_prefix_taken`], D5, checked before the graph).
    async fn create_item_kind(&self, new: NewItemKind) -> Result<ItemKind>;

    /// Edits under CAS with the same three rules as [`create_item_kind`](Self::create_item_kind),
    /// except that `default_graph_id` is checked against the usable-graphs rule only when the patch
    /// changes it (A7), as an item's graph is: a kind keeps a workspace graph its project has left.
    /// Renaming the prefix leaves existing keys (`ANA-2`) and counters alone; the next mint under
    /// the kind starts a counter for the new prefix (PRD D12).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as for create, the graph
    /// only when the patch changes it and [`workspace_prefix_taken`] only when it changes the
    /// prefix.
    async fn update_item_kind(
        &self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
    ) -> Result<CasOutcome<ItemKind>>;

    /// A project's kinds ordered by `position`, then `prefix` bytes (`position` is not unique).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn item_kinds(&self, project: ProjectId) -> Result<Vec<ItemKind>>;

    /// Deletes a kind nothing references (D6). `item_key_counter` is keyed by prefix and is never
    /// touched.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// `"item_kind FEAT is held by 4 items"` while items reference it;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id.
    async fn delete_item_kind(&self, id: ItemKindId) -> Result<()>;

    // step_graph and phase

    /// Inserts a graph (no phases; [`create_phase`](Self::create_phase) adds them) at
    /// `revision` 0. MOD-137 D3: `new.scope` names the owner (a project, a workspace or the
    /// library), and a name is unique per scope.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint), in this order: an owner
    /// that names no row (`step_graph.project_id` / `step_graph.workspace_id`, the latter
    /// [`references_no_row`]); an override outside a project ([`override_outside_project`]); a
    /// name taken in the scope ([`graph_name_is_taken`]). A taken `id` is refused too; where it
    /// falls in that order is the backend's.
    async fn create_step_graph(&self, new: NewStepGraph) -> Result<StepGraph>;

    /// Edits `name` / `description` under CAS; an applied edit bumps `revision` (MOD-137 D5).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on a `name` taken in the
    /// graph's scope ([`graph_name_is_taken`]).
    async fn update_step_graph(
        &self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
    ) -> Result<CasOutcome<StepGraph>>;

    /// A project's graphs ordered by `name` bytes.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn step_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>>;

    /// MOD-138 D12 (blueprint A4): every graph a kind or item of `project` may name
    /// ([`graph_usable_by`](crate::store::graph_rules::graph_usable_by)): the project's, then each
    /// workspace's that holds it, then the library's; by `name` bytes within each scope, then id.
    /// Overrides included (callers filter `is_override`, as for [`step_graphs`](Self::step_graphs)).
    /// An unknown project answers the library's graphs alone.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn usable_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>>;

    /// Inserts a whole phase row (D10); `phase.updated_at` is ignored and the store's clock is
    /// returned. `judge` and `handoff` are template roles, not phase names
    /// ([`TemplateRole::of_name`](crate::prompt::template::TemplateRole::of_name)).
    ///
    /// A successful insert bumps the graph's `revision` (MOD-137 D5). MOD-138 D7: on a
    /// default-edged graph the edges are re-derived in the same write; authored edges are left
    /// alone ([`default_edges_follow`](crate::store::default_edges_follow)). A `palette` phase is
    /// left unlinked, so creating one moves no edge (a palette node has no edges).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint), in MOD-137 blueprint
    /// §T2.2's order (both stores), nothing written on any of them: a reserved name
    /// ([`reserved_phase_name`]); a node CHECK
    /// [`phase_row_refusal`](crate::store::phase_row_refusal) decides (`split`/`fan_out`, divide
    /// columns off a divide node, `max_parts` below one, then `fan_out` below one, a negative
    /// `retry_limit`, a `token_budget` below 1 ([`phase_token_budget_refusal`]), a `judge_model`
    /// without a judge agent ([`judge_model_without_agent`]) and a `deadline_seconds` below 1
    /// ([`deadline_below_one`])); a `graph_id`
    /// that names no row; a taken `(graph_id, position)`, then `(graph_id, name)`, then an `id`
    /// any phase holds ([`already_exists`]); then `persona_id`,
    /// `planner_persona_id`, `integrate_persona_id`, `planner_agent_id`, `integrate_agent_id`,
    /// `judge_agent_id` naming no row, in that order and worded
    /// `references_no_row("step_graph_phase.<column>", id, "persona" | "agent")` (MOD-26 D5);
    /// then (MOD-143 R1 F3) a `subgraph_graph_id` refused as
    /// [`replace_graph`](Self::replace_graph) refuses it, in the same sentences: a graph that
    /// names no row (`references_no_row("step_graph_phase.subgraph_graph_id", id, "step_graph")`),
    /// an override graph ([`subgraph_graph_is_override`]), then a graph the phase's graph's scope
    /// cannot reach ([`subgraph_graph_out_of_scope`]).
    async fn create_phase(&self, phase: &StepGraphPhase) -> Result<StepGraphPhase>;

    /// Inserts `agents` as `phase`'s candidate rows, all or nothing; an empty slice writes nothing
    /// and checks nothing (MOD-37 R-6). Insert-only: `override_graph` writes to fresh phases. The
    /// rows may come in any order; the readers sort by `position`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a row whose `phase_id`
    /// is not `phase` ([`row_names_another_phase`]), a `phase` or an `agent_id` that names no
    /// row, or a `(phase_id, position)` already taken, by a stored row or by another row of the
    /// batch.
    async fn create_phase_agents(&self, phase: PhaseId, agents: &[PhaseAgent]) -> Result<()>;

    /// Edits the six columns of [`PhasePatch`] under CAS; `token_budget` is
    /// [`set_setting`](Self::set_setting)'s on the `Phase` rung and is not here (D8). MOD-138
    /// D7: on a default-edged graph the edges are re-derived in the same write; authored edges
    /// are left alone. Only a patch setting `name` or `position` can move them.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a reserved name, a
    /// `(graph_id, position)` / `(graph_id, name)` collision, or a `persona_id` that names no row
    /// (`references_no_row("step_graph_phase.persona_id", id, "persona")`), checked after the
    /// position and name clashes (MOD-26 D5).
    async fn update_phase(
        &self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
    ) -> Result<CasOutcome<StepGraphPhase>>;

    /// A graph's phases ordered by `position` (unique per graph).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn phases(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>>;

    // MOD-137: graph v2 writers and reads (plan D10, D11)

    /// Replaces a graph's editable content in one write (MOD-137 D10). From `body.graph` only
    /// `name` and `description` are written; its `id` must be `graph`, and `scope`,
    /// `is_override`, `revision` and the timestamps are ignored. `target_id` is never written;
    /// [`set_graph_target`](Self::set_graph_target) is its writer (MOD-130 M1, blueprint B9).
    /// Nodes are diffed **by phase
    /// id**: a kept id is updated in place and keeps its `toolbox_binding` rows; a new id is
    /// inserted; a stored id missing from `body` is deleted with its candidates, parts, edges and
    /// phase bindings. Every node's candidates and parts, and the graph's edges, are replaced
    /// wholesale. `revision` + 1.
    ///
    /// Answers `Applied` with the body as stored (nodes, candidates and parts by `position`,
    /// edges by from position, to position and kind bytes; every `updated_at` the store's clock).
    /// Every column [`StepGraphPhase`] carries is written, on a kept node and on a new one alike
    /// (MOD-141 M2 D1).
    ///
    /// # Errors
    /// In this order, and nothing is written on any of them:
    /// 1. [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"step_graph"` for an
    ///    unknown `graph`;
    /// 2. `Ok(CasOutcome::Stale(current body))` when `expected_revision` is not the stored one;
    /// 3. [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    ///    [`graph_body_shape_refusal`](crate::store::graph_body_shape_refusal)'s sentence (ids of
    ///    the body against `graph` and their own node, reserved names, duplicate ids, position and
    ///    name clashes, candidate and part position/key clashes, duplicate edge ids);
    /// 4. `Constraint` [`graph_name_is_taken`] when the new name is taken in the graph's scope;
    /// 5. `Constraint` [`already_exists`] for a phase or edge id held by another graph;
    /// 6. `Constraint` [`references_no_row`] for the first persona, then the first agent, that
    ///    names no row, in [`body_persona_refs`](crate::store::body_persona_refs) /
    ///    [`body_agent_refs`](crate::store::body_agent_refs) order;
    /// 7. `Constraint` with
    ///    [`graph_body_topology_refusal`](crate::store::graph_body_topology_refusal)'s sentence
    ///    (edge endpoints, edge CHECKs, duplicate edges, node CHECKs, palette edges, parts on a
    ///    non-divide node);
    /// 8. `Constraint` with
    ///    [`graph_body_walk_refusal`](crate::store::graph_body_walk_refusal)'s sentence (MOD-138
    ///    D9: forward cycles, a `changes_requested` or `fails` edge that does not loop back),
    ///    then (MOD-138 M2 D4, W4) an `if` edge's predicate outside the closed set
    ///    ([`if_predicate_outside_the_closed_set`]).
    async fn replace_graph(
        &self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
    ) -> Result<CasOutcome<GraphBody>>;

    /// Deletes a phase with its candidates, parts, edges and phase bindings (MOD-137 D11); the
    /// graph's last phase may go. `revision` + 1. MOD-138 D7: on a default-edged graph the edges
    /// are re-derived in the same write; authored edges are left alone.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"step_graph_phase"` for an
    /// unknown id.
    async fn delete_phase(&self, id: PhaseId) -> Result<()>;

    /// Deletes one edge (MOD-137 D11). `revision` + 1.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"step_graph_edge"` for an
    /// unknown id.
    async fn delete_edge(&self, id: EdgeId) -> Result<()>;

    /// Deletes every candidate of `phase` (MOD-137 D11); the editor re-adds through
    /// [`create_phase_agents`](Self::create_phase_agents). `revision` + 1, also when the phase had
    /// none.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"step_graph_phase"` for an
    /// unknown phase.
    async fn delete_phase_agents(&self, phase: PhaseId) -> Result<()>;

    /// A graph's edges by (from position, to position, kind bytes); empty for an unknown graph.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn graph_edges(&self, graph: StepGraphId) -> Result<Vec<StepGraphEdge>>;

    /// A phase's parts by `position`; empty for an unknown phase.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn phase_parts(&self, phase: PhaseId) -> Result<Vec<PhasePart>>;

    /// The whole body [`replace_graph`](Self::replace_graph) writes, as stored (blueprint F10);
    /// `None` for an unknown graph. Any scope: the one reader of a workspace or library graph.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn graph_body(&self, graph: StepGraphId) -> Result<Option<GraphBody>>;

    // prompt_template (MOD-9 milestone 1, plan D1-D4)

    /// Appends version `head + 1` of `(new.project_id, new.name)` iff the head version is
    /// `expected` (`None`: the name has no row yet), as one compare-and-set. Rows are never
    /// updated or deleted (PRD D5): `step_graph_phase.template_version`, a run snapshot and
    /// `trim_record.template` refer to versions by number. The reads stay inherent
    /// (`MemStore::prompt_templates`), because `prompt_template` is not mirrored.
    ///
    /// Order, the same on every store (plan D4, blueprint D18): the token first, so a spent token
    /// answers `Stale` even for bad input; then the name and the body (`parse` in the role
    /// `TemplateRole::of_name(name)`); then the project and `created_by`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "prompt_template" }`
    /// when `expected` is `Some` and the name has no row;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an invalid name, a body
    /// `parse` refuses, or a project or `created_by` that names no row. Nothing is written.
    async fn append_prompt_template(
        &self,
        new: NewPromptTemplate,
        expected: Option<i32>,
    ) -> Result<CasOutcome<PromptTemplate>>;

    // skill, skill_version, skill_binding (MOD-9 milestone 3, plan D75-D79)
    //
    // Readers sit beside the writers, as MOD-15's do, so the conformance suite can read back what
    // it wrote on both stores; the not-mirrored rule of this file's header is about `ReadStore`
    // and the mirror, which these do not touch. Every writer is a compare-and-set, and the
    // precedence is `append_prompt_template`'s: the token first, then `NotFound`, then
    // `Constraint` (D75). The refusal sentences are the pure helpers below (D88).

    /// Every skill, ordered by `name` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn skills(&self) -> Result<Vec<Skill>>;

    /// One skill's versions, ascending; empty for an unknown skill.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn skill_versions(&self, skill: SkillId) -> Result<Vec<SkillVersion>>;

    /// The attachments at one [`BindingHome`] (MOD-127 D6): the global rows, one workspace's, or
    /// one project's project, item-kind and phase rows. Ordered by `(ref_id, kind, item_kind_id,
    /// phase_id)` bytes, `NULL` first (D91, extended): the kind breaks the tie of a command or env
    /// preset holding another kind's id (MOD-127 M3 R1).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn skill_bindings(&self, home: BindingHome) -> Result<Vec<Binding>>;

    /// Inserts the skill and its version 1 together (D75, D77, OQ-16).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for
    /// [`new_skill_refusal`]'s sentences, a taken name (`already_exists("skill", name)`), a taken
    /// id, an id an MCP server holds (`already_exists("mcp_server", id)`), or a `created_by` that
    /// names no user. Nothing is written.
    async fn create_skill(&self, new: NewSkill) -> Result<(Skill, SkillVersion)>;

    /// Renames and/or re-describes under CAS on `skill.updated_at` (D76, OQ-17). Order: `NotFound`
    /// (unknown id), then `Stale` (spent token, even for bad input), then `Constraint`.
    ///
    /// # Errors
    /// `NotFound { entity: "skill" }`; `Constraint` for [`skill_patch_refusal`]'s sentences or a
    /// taken name (`already_exists("skill", name)`).
    async fn update_skill(
        &self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
    ) -> Result<CasOutcome<Skill>>;

    /// Appends version `expected + 1` iff the head is `expected` (`0`: "the skill has no version",
    /// a hand-written or imported row). Order (D89): a head other than `expected` is `Stale(head)`;
    /// then `NotFound { entity: "skill" }`; then, with no version at all and `expected != 0`,
    /// `NotFound { entity: "skill_version", id: skill_version_key(skill, expected) }`; then
    /// `Constraint`. `skill.updated_at` is not touched.
    ///
    /// # Errors
    /// As above; `Constraint` for [`skill_body_refusal`]'s sentences or an unknown `created_by`.
    async fn add_skill_version(
        &self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
    ) -> Result<CasOutcome<SkillVersion>>;

    /// Attaches, changes or detaches the one row at `key` (D78). `expected: None` is "I expect no
    /// row"; `Some(t)` is that row's `updated_at`. Order (D90): the row at `key` is read and a
    /// token that does not match it answers `Stale(row or None)`; then `NotFound` for the skill,
    /// the project, the phase (`entity`: `"skill"`, `"project"`, `"step_graph_phase"`); then
    /// `Detach` deletes (no row: `Applied(None)`); then [`check_attachment`]'s `Constraint`s; then
    /// the write. `Applied` carries the row as stored (`None` after a detach).
    ///
    /// # Errors
    /// As above.
    async fn set_skill_binding(
        &self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
    ) -> Result<CasOutcome<Option<Binding>>>;

    // mcp_server (MOD-127 M2 D2)
    //
    // A global registry like `skill`, without versions: one row, edited under CAS on `updated_at`.
    // Attached by `set_skill_binding` with a `BindingRef::McpServer` key (D1). The refusal
    // sentences are `model::mcp`'s pure helpers, so both stores word them once.

    /// Every MCP server, ordered by `name` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn mcp_servers(&self) -> Result<Vec<McpServer>>;

    /// Inserts one server; both stamps are the store's clock. Order:
    /// [`new_mcp_server_refusal`](crate::model::new_mcp_server_refusal)'s sentences, then a
    /// `created_by` that names no user, then a taken id (`already_exists("mcp_server", id)`), then
    /// an id a skill holds (`already_exists("skill", id)`: one id is never both kinds, since a
    /// binding row's `ref_id` holds either), then a taken name
    /// (`already_exists("mcp_server", name)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as above. Nothing is
    /// written.
    async fn create_mcp_server(&self, new: NewMcpServer) -> Result<McpServer>;

    /// Edits a server under CAS on `mcp_server.updated_at`, `update_skill`'s order:
    /// `NotFound { entity: "mcp_server" }` for an unknown id, then `Stale(current)` for a spent
    /// token (even with bad input), then `Constraint` for [`mcp_server_patch_refusal`](crate::model::mcp_server_patch_refusal)'s sentences
    /// or a taken name (`already_exists("mcp_server", name)`). A started run never sees the edit:
    /// it reads its snapshot.
    ///
    /// # Errors
    /// As above.
    async fn update_mcp_server(
        &self,
        id: McpServerId,
        expected: DateTime<Utc>,
        patch: McpServerPatch,
    ) -> Result<CasOutcome<McpServer>>;

    /// Deletes a server and every `toolbox_binding` row that names it (`ref_id` has no foreign
    /// key, M1 D3), returning how many bindings went with it.
    ///
    /// # Errors
    /// `NotFound { entity: "mcp_server" }` for an unknown id.
    async fn delete_mcp_server(&self, id: McpServerId) -> Result<u64>;

    // command (MOD-127 M3 D3)
    //
    // `mcp_server`'s shape: a global registry without versions, one row edited under CAS on
    // `updated_at`, attached by `set_skill_binding` with a `BindingRef::Command` key. The refusal
    // sentences are `model::command`'s pure helpers.

    /// Every command, ordered by `name` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn commands(&self) -> Result<Vec<Command>>;

    /// Inserts one command; both stamps are the store's clock. Order:
    /// [`new_command_refusal`](crate::model::new_command_refusal)'s sentences, then a `created_by`
    /// that names no user, then a taken id (`already_exists("command", id)`), then a taken name
    /// (`already_exists("command", name)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as above. Nothing is
    /// written.
    async fn create_command(&self, new: NewCommand) -> Result<Command>;

    /// Edits a command under CAS on `command.updated_at`, `update_mcp_server`'s order:
    /// `NotFound { entity: "command" }` for an unknown id, then `Stale(current)` for a spent token
    /// (even with bad input), then `Constraint` for
    /// [`command_patch_refusal`](crate::model::command_patch_refusal)'s sentences or a taken name
    /// (`already_exists("command", name)`). A started run never sees the edit: it reads its
    /// snapshot.
    ///
    /// # Errors
    /// As above.
    async fn update_command(
        &self,
        id: CommandId,
        expected: DateTime<Utc>,
        patch: CommandPatch,
    ) -> Result<CasOutcome<Command>>;

    /// Deletes a command and every `toolbox_binding` row that names it (`ref_id` has no foreign
    /// key, M1 D3), returning how many bindings went with it.
    ///
    /// # Errors
    /// `NotFound { entity: "command" }` for an unknown id.
    async fn delete_command(&self, id: CommandId) -> Result<u64>;

    // env_preset (MOD-127 M3 D4)
    //
    // `command`'s shape, attached with a `BindingRef::EnvPreset` key. The refusal sentences are
    // `model::env_preset`'s pure helpers.

    /// Every env preset, ordered by `name` bytes (`COLLATE "C"`), entries in their stored order.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn env_presets(&self) -> Result<Vec<EnvPreset>>;

    /// Inserts one env preset; both stamps are the store's clock. Order:
    /// [`new_env_preset_refusal`](crate::model::new_env_preset_refusal)'s sentences, then a
    /// `created_by` that names no user, then a taken id (`already_exists("env_preset", id)`), then
    /// a taken name (`already_exists("env_preset", name)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as above. Nothing is
    /// written.
    async fn create_env_preset(&self, new: NewEnvPreset) -> Result<EnvPreset>;

    /// Edits an env preset under CAS on `env_preset.updated_at`, `update_command`'s order with
    /// `entity: "env_preset"` and
    /// [`env_preset_patch_refusal`](crate::model::env_preset_patch_refusal)'s sentences.
    ///
    /// # Errors
    /// As above.
    async fn update_env_preset(
        &self,
        id: EnvPresetId,
        expected: DateTime<Utc>,
        patch: EnvPresetPatch,
    ) -> Result<CasOutcome<EnvPreset>>;

    /// Deletes an env preset and every `toolbox_binding` row that names it, returning how many
    /// bindings went with it.
    ///
    /// # Errors
    /// `NotFound { entity: "env_preset" }` for an unknown id.
    async fn delete_env_preset(&self, id: EnvPresetId) -> Result<u64>;

    // persona (MOD-26 milestone 1, plan D4; milestone 2, D14)
    //
    // A global registry like `skill`, read and written here for the skill block's reason
    // (above). `step_graph_phase.persona_id` is `ON DELETE RESTRICT`, and `delete_persona` refuses a
    // bound persona first with [`persona_is_bound`]'s sentence, so the constraint is never what the
    // caller reads. The refusal sentences are `model::persona`'s pure helpers, re-exported below
    // (plan D3), so both stores word them once.

    /// Every persona, ordered by `name` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn personas(&self) -> Result<Vec<Persona>>;

    /// Inserts one persona; both stamps are the store's clock (plan D4). Order:
    /// [`new_persona_refusal`]'s sentences, then a taken id (`already_exists("persona", id)`),
    /// then a taken name (`already_exists("persona", name)`).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) as above. Nothing is
    /// written.
    async fn create_persona(&self, new: NewPersona) -> Result<Persona>;

    /// Edits a persona under CAS on `persona.updated_at` (plan D4), `update_skill`'s order:
    /// `NotFound { entity: "persona" }` for an unknown id, then `Stale(current)` for a spent token
    /// (even with bad input), then `Constraint` for [`persona_patch_refusal`]'s sentences or a
    /// taken name (`already_exists("persona", name)`). An all-`None` patch still stamps
    /// `updated_at`. A started run never sees the edit: it reads its snapshot (I-3).
    ///
    /// # Errors
    /// As above.
    async fn update_persona(
        &self,
        id: PersonaId,
        expected: DateTime<Utc>,
        patch: PersonaPatch,
    ) -> Result<CasOutcome<Persona>>;

    /// Deletes a persona no phase binds (MOD-26 milestone 2 D14, I-9). No compare-and-set token,
    /// as [`delete_item_kind`](WriteStore::delete_item_kind). Order: `NotFound { entity:
    /// "persona" }` for an unknown id; then [`persona_is_bound`]'s sentence while any
    /// `step_graph_phase` names it, override graphs included; then the delete. A started run never
    /// needs the row: it reads its snapshot (M1 I-3).
    ///
    /// # Errors
    /// As above. A refusal writes nothing.
    async fn delete_persona(&self, id: PersonaId) -> Result<()>;

    // project_type (MOD-146, plan D5)
    //
    // A global registry like `persona`, read here for the same reason: it is not mirrored, so the
    // read is online-only and an offline caller is refused. No writer ships with it (ANA-33's
    // editor owns user-defined types); both stores answer `seed::PROJECT_TYPES`' six built-ins.

    /// Every project type, ordered by `slug` bytes (`COLLATE "C"`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn project_types(&self) -> Result<Vec<ProjectType>>;

    // settings (D7, D8)

    /// Writes one setting on one rung after [`validate`]:
    /// rung, kind, range, `not_above` against the same rung's current peer (or its default).
    /// `App` is an `app_setting` row (`expected: None` = "I expect no row", the insert after a
    /// clear; `Stale` if one exists); `Project` merges one key into `project.settings` under CAS
    /// on `project.updated_at`; `Phase` writes `step_graph_phase.token_budget` under CAS on the
    /// phase's `updated_at`. `Stale` carries the setting as stored now.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with the key, value and
    /// rule for every validation refusal, and for `expected: None` on `Project` / `Phase`;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown project or
    /// phase.
    async fn set_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<StoredSetting>>;

    /// Removes one setting from one rung under CAS: `DELETE` on `app_setting` (the returned
    /// `updated_at` is the deleted row's; the next `set_setting` passes `expected: None`),
    /// `settings - key` on the project, `NULL` on the phase. `Applied` always carries
    /// `value: None`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the key is not
    /// accepted on the rung; [`StoreError::NotFound`](crate::store::StoreError::NotFound) when
    /// the row (or, on `App`, the setting) does not exist.
    async fn clear_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<StoredSetting>>;

    /// One setting on one rung with its CAS token. `None` only when the rung's row is absent
    /// (`App`: no such `app_setting`; `Project` / `Phase`: no such id); a present project or
    /// phase without the key answers `Some` with `value: None`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the key is not
    /// accepted on the rung.
    async fn setting(&self, rung: SettingRung, key: SettingKey) -> Result<Option<StoredSetting>>;

    // queue settings (MOD-12 M2 D8, D9)

    /// One queue key on one target with its token (MOD-12 M2 D9). `None` only when the target's
    /// row is absent (`App`: no `app_setting` row; `Project`: no such id; `Box`: no such id, or a
    /// box of another `app_user`); a present project or box without the key answers `Some` with
    /// `value: None`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`queue_target_refusal`]'s sentence.
    async fn queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> Result<Option<QueueStored>>;

    /// Writes one queue key (MOD-12 M2 D9). Precedence: [`queue_target_refusal`],
    /// [`queue_token_refusal`], [`QueueSetting::validate`] (before the compare-and-set, as
    /// `set_setting` validates first), then the row: `NotFound`, `Stale`, and last a non-object
    /// blob (`Constraint`).
    ///
    /// - `App` upserts its row (`Stamp(None)` = "I expect no row"; `Stale` if one exists).
    /// - `Project` merges the key into `project.settings` under CAS on `updated_at`,
    ///   [`set_setting`](WriteStore::set_setting)'s project rung exactly.
    /// - `Box` merges it into `box.settings` under CAS on `edit_version`, bumping it as
    ///   [`edit_box`](WriteStore::edit_box) does, every other key (`executor`, `command_limits`,
    ///   unknown ones) kept.
    ///
    /// `Applied` carries the value as written and the next token; `Stale` the key as stored now
    /// with its token. A refusal writes nothing.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for the three refusals
    /// and for [`BOX_SETTINGS_NOT_AN_OBJECT`] or a project blob that is not an object;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an absent row (on `App`,
    /// a `Stamp(Some)` naming a row that is gone, as `set_setting` answers).
    async fn set_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        value: Value,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>>;

    /// Removes one queue key (MOD-12 M2 D9): `DELETE` on `app_setting`, `settings - key` on the
    /// project (CAS on `updated_at`) or the box (CAS on `edit_version`, bumped). `Applied`
    /// carries `value: None`; on `App` its token is `Stamp(None)`, because no row is left to carry
    /// one. Clearing an absent key of a present project or box applies.
    ///
    /// # Errors
    /// The refusals of [`set_queue_setting`](WriteStore::set_queue_setting) minus the validator;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an absent row.
    async fn clear_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>>;

    // deletes (D4)

    /// What a delete would remove, counted without removing; `None` when the target does not
    /// exist. The same counting code feeds [`delete_workspace`](Self::delete_workspace) and
    /// [`delete_project`](Self::delete_project), so the report equals the act (PRD D13).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn delete_reach(&self, target: DeleteTarget) -> Result<Option<DeleteReach>>;

    /// Removes a workspace, its links and its box paths; member projects survive
    /// (`0001_init.sql:162,174`). Its graphs go with it (MOD-137 D3), and so do its scope row and
    /// everything the scope row owns (MOD-147 A1), counted in the returned reach as
    /// [`delete_reach`](Self::delete_reach) counts them.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`workspace_graph_is_held`], MOD-138 A3) while a kind's `default_graph_id` or an item's
    /// `step_graph_id` names one of its graphs, naming the first holder in (graph name bytes,
    /// holder bytes, project slug bytes) order;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`workspace_has_live_run`], MOD-147 A1) while a run of its scope row is live
    /// ([`RunStatus::is_active`]: queued, running, awaiting_approval or stopped);
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`workspace_has_stopped_run`], MOD-125 M2 D9) while a run of a member project that
    /// recorded this workspace is `stopped` (or `running` under the workspace's stop, DV-2),
    /// checked after A1's. Nothing is deleted then.
    async fn delete_workspace(&self, id: WorkspaceId) -> Result<DeleteReach>;

    /// Removes a project and everything PRD D13 lists, in one transaction, and returns the counts
    /// it took. The mirror rebuild is the caller's (D5).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown id;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`scope_row_is_deleted_with_its_workspace`], MOD-147 A2) for a scope row, before any
    /// write.
    async fn delete_project(&self, id: ProjectId) -> Result<DeleteReach>;

    // ---- ANA-2 §8: graph runs (MOD-4 milestone 1) --------------------------------------------
    //
    // In §8's order. Seven are transactions on every backend, `MemStore` included (plan M1 D6,
    // M2 D7): `create_run`, `claim_run`, `select_fanout`, `write_document`, `promote_step`,
    // `finish_run` and `close_out`. Every writer
    // that stamps a clock takes the instant from the caller (blueprint F-S); `updated_at` stays
    // the trigger's and is never set by hand.

    /// Inserts a `kind = 'graph'` run at `queued` with its snapshot, in one transaction (plan
    /// D6). **Writes nothing to the item** (MOD-144: it reads `queued` from the run). Refused
    /// unless the item is `open` with no live graph run ([`startable`]), checked under the item
    /// lock; `uq_run_item_live` backs it in Postgres.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "item" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when [`startable`]
    /// refuses (the item is `blocked` or `closed`, or a graph run of it is `queued | running |
    /// awaiting_approval | stopped`), when the item is not in
    /// `new.project_id` ([`item_not_in_project`] — the run is filed under that id and
    /// [`delete_project`](WriteStore::delete_project) counts by it), when `id` already exists, or
    /// on any foreign key. For `new.batch_id` (MOD-12 D7): `NotFound { entity: "queue_batch" }`
    /// for an unknown batch, `Constraint` ([`batch_is_closed`]) for a closed one. MOD-147 D8: a run
    /// on a scope row carries its workspace ([`run_workspace_for`]: `None` is filled), another
    /// workspace is `Constraint` ([`scope_row_run_workspace`]), checked before any foreign key.
    /// MOD-125 M2 D10: an unknown (or deleted) `new.workspace_id` is `Constraint` in
    /// [`workspace_gone`]'s sentence on both stores. MOD-130 M2 P8: a `new.target` naming no row
    /// is `Constraint(`[`references_no_row`]`("run.target_id", ..))`, a retired one
    /// `Constraint(`[`target_retired`]`)`, checked after `repo_scope` and before the batch.
    async fn create_run(&self, new: NewRun) -> Result<Run>;

    /// ANA-2 §4.7's admission, one transaction, answered as a [`Claim`] (plan D83).
    ///
    /// The decision order: `NotFound` for the run, then the box; [`Claim::NotClaimable`] when the
    /// run is not `queued` or is not driven by `box_id`, its driver being
    /// `COALESCE(executing_box_id, target_box_id)` (MOD-130 M3, D8, P4); then
    /// [`Claim::WorkspaceStopped`] when the run's `workspace_id` names a workspace with a
    /// `workspace_stop` row (MOD-125 D5; nothing written, the run stays `queued`; a run with no
    /// workspace is never gated); [`Claim::MissingTags`] when the run's item requires a tag in
    /// neither the `probed_tags` nor the `declared_tags` of the run's target box, the box the work
    /// runs on (`R-ORCH-10`, MOD-7 milestone 3 D80, D81, MOD-130 M3 D9: exact bytes, the missing
    /// tags in byte order and deduplicated; a run with no item has none); [`Claim::SlotFull`] when
    /// the claiming box (the driver) already runs its limit of **`running`** runs
    /// ([`BoxSettings::max_concurrent_items`](crate::model::BoxSettings::max_concurrent_items),
    /// else `app_setting`, else
    /// [`DEFAULT_MAX_CONCURRENT_ITEMS`](crate::model::DEFAULT_MAX_CONCURRENT_ITEMS)); then
    /// [`Claim::Overlaps`] naming the first **non-terminal** run on the box, in
    /// `(queued_at, id)` order, that §4.7's predicate
    /// [`overlaps`](crate::model::overlap::overlaps) says it collides with: rule L (either run is
    /// `local` in a shared repo), rule I (either is not isolated there), rule P (both are
    /// isolated but their path prefixes intersect, an empty list meaning the whole repo). Only
    /// runs whose `repo_scope` shares a repo with this one are compared. Each side's scope is
    /// [`scope_of`](crate::model::overlap::scope_of) over its `graph_snapshot`, so a run written
    /// before milestone 5 (no `scope`) reads conservatively: any shared repo overlaps, as
    /// [`OverlapRule::NotIsolated`](crate::model::OverlapRule::NotIsolated).
    ///
    /// On [`Claim::Admitted`] the run moves `queued -> running` with `executing_box_id = box_id`,
    /// `started_at = at`, `lease_box_id = box_id`, `lease_owner = owner`, and `lease_expires_at`
    /// the **store's** clock plus `ttl` (MOD-40 plan D10: Postgres's `clock_timestamp()`); the
    /// item is not written (MOD-144). On [`Claim::MissingTags`] the run moves `queued -> failed`
    /// with `failure` = [`missing_tags_failure`](crate::model::missing_tags_failure) of the list
    /// and `finished_at = at`, and its item `open -> blocked` when it is `open`, in the same
    /// transaction;
    /// `executing_box_id`, `started_at` and the lease stay unset, so no slot is taken. Every other
    /// answer writes nothing, [`Claim::WorkspaceStopped`] included.
    ///
    /// `at` is the caller's clock, like every other stamp of the run's timeline; only the lease is
    /// the store's, because only the lease is compared by another process (MOD-40 blueprint B25).
    ///
    /// The two predicates range over two different sets, and `awaiting_approval` is where they
    /// part: a parked run consumes no compute and so holds no slot, but it still owns its trees
    /// and its unmerged branch and so still refuses an overlapping scope (§4.7, invariant 6).
    ///
    /// MOD-143 S9: the overlap comparison skips the run whose id is the candidate's
    /// `parent_run_id`, so a `waiting` parent never refuses its own child. Siblings, and every
    /// other run, still overlap.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` outside
    /// [`lease_ttl_micros`]'s range, before anything is read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown run (`"run"`)
    /// or box (`"box"`), the run looked up first.
    async fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> Result<Claim>;

    /// ANA-2 §4.9's heartbeat: `UPDATE run SET lease_expires_at = <store now> + ttl WHERE id = run
    /// AND lease_owner = owner`. `Ok(false)` = zero rows = abandon; the run exists but is not
    /// ours. The expiry is the store's clock (MOD-40 plan D10) and is not returned: the caller
    /// fences on its own clock, from the instant it sent the refresh (plan OQ-2).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`.
    async fn refresh_lease(&self, run: RunId, owner: Uuid, ttl: TimeDelta) -> Result<bool>;

    /// ANA-2 §4.9's sweep: every `running` run of `kind = 'graph'` whose `executing_box_id` is
    /// `box_id` and whose lease is `NULL` or expired **by the store's clock** becomes ours
    /// (`lease_owner = owner`, `lease_expires_at` = the store's clock plus `ttl`); never a chat
    /// run (MOD-24 D3b). Returns the adopted rows in `queued_at` order, ties broken by `id` so the
    /// order is total and the same on every backend; empty when nothing was abandoned. A box that
    /// does not exist adopts nothing (`Ok(vec![])`).
    ///
    /// **Never** a run whose `lease_owner` is `owner` (plan D88): a process whose heartbeat
    /// stalled past its TTL must not adopt its own live walk and run it twice under one owner.
    ///
    /// MOD-125 D6: a candidate whose `workspace_id` has a `workspace_stop` row is **settled, not
    /// adopted**. In the same transaction it moves `running -> stopped` with every `running` step,
    /// its lease is released as [`release_lease`](WriteStore::release_lease) releases it, and it
    /// is left out of the answer. On Postgres a candidate whose running step another transaction
    /// holds is deferred to a later sweep, neither settled nor adopted (step-then-run lock order).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range;
    /// the backend's own failures.
    async fn adopt_runs(&self, box_id: BoxId, owner: Uuid, ttl: TimeDelta) -> Result<Vec<Run>>;

    /// Plan D87: the lease of a run that is ours or free, taken before a command's first write on
    /// a parked or running run. `UPDATE run SET lease_owner = owner, lease_box_id = box_id,
    /// lease_expires_at = <store now> + ttl WHERE id = run AND status IN
    /// ('running','awaiting_approval') AND executing_box_id = box_id AND (lease_owner = owner OR
    /// lease_owner IS NULL OR lease_expires_at IS NULL OR lease_expires_at <= <store now>)`.
    ///
    /// `Ok(false)` = zero rows: another owner holds a lease live by the store's clock, or the run
    /// is not takeable here (not `running`/`awaiting_approval`, or executing on another box).
    /// Nothing is written then.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, told
    /// apart from "not takeable" by one follow-up read.
    async fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool>;

    /// Plan D139: gives a lease back. `UPDATE run SET lease_owner = NULL, lease_expires_at =
    /// <store now> WHERE id = run AND lease_owner = owner`. `Ok(false)` = zero rows = not ours,
    /// and nothing is written.
    ///
    /// The owner is cleared, not only the expiry. Plan D88 keeps [`adopt_runs`] off a run whose
    /// `lease_owner` is the sweeper, so a lease released with [`refresh_lease`] stayed out of its
    /// own process's sweep for ever. A released run is free to every sweep, this process's
    /// included. A heartbeat that hung and commits after the release matches no row, so it
    /// cannot bring the lease back.
    ///
    /// `lease_box_id` is left as it was. [`claim_run`], [`take_lease`] and [`adopt_runs`] all
    /// select on `executing_box_id`, never on `lease_box_id`, and each of them overwrites it.
    /// So it only names the box that last held the lease.
    ///
    /// [`adopt_runs`]: WriteStore::adopt_runs
    /// [`refresh_lease`]: WriteStore::refresh_lease
    /// [`claim_run`]: WriteStore::claim_run
    /// [`take_lease`]: WriteStore::take_lease
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, told
    /// apart from "not ours" by one follow-up read.
    async fn release_lease(&self, run: RunId, owner: Uuid) -> Result<bool>;

    // ---- MOD-125 M1 (plan D4, D7): workspace stops ---------------------------------------------

    /// MOD-125 D4: records that `workspace` is stopped and answers the record as stored. An upsert
    /// on `workspace_stop`'s key, decided in this order: an unknown workspace is `NotFound`, an
    /// unknown `by` is `Constraint`; no row inserts one (`mode`, `requested_by = by`,
    /// `requested_at = at`); a `graceful` row asked `forced` **escalates**, all three columns
    /// taking this request's values; every other repeat (`graceful` over `graceful`, anything over
    /// `forced`) writes nothing and answers the stored row, so a forced stop is never downgraded
    /// and the first request's instant is kept. Moves no run: the executors apply the stop (M2).
    /// `at` is the caller's clock, microsecond-truncated.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "workspace" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an unknown user.
    async fn stop_workspace(
        &self,
        workspace: WorkspaceId,
        mode: StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<WorkspaceStop>;

    /// MOD-125 D4: the workspace's stop record; `None` when it is not stopped, or does not exist.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_stop(&self, workspace: WorkspaceId) -> Result<Option<WorkspaceStop>>;

    /// MOD-125 D4: deletes the workspace's stop record; `Ok(true)` when one existed, `Ok(false)`
    /// when the workspace was not stopped. Moves no run: a queued run starts at its next claim,
    /// and a stopped run is resumed by M3.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "workspace" }`, told
    /// apart from "not stopped" by one follow-up read.
    async fn resume_workspace(&self, workspace: WorkspaceId) -> Result<bool>;

    /// MOD-125 M4 D4: every run whose `workspace_id` is `workspace` and whose status is not terminal
    /// (`queued`, `running`, `awaiting_approval`, `stopped`; `RunStatus::is_terminal`), in
    /// `(queued_at, id)` order, whole rows as [`ReadStore::run`]. Empty for an unknown workspace (a list
    /// read is total). Runs without a workspace never appear. Postgres serves it from
    /// `idx_run_workspace_status` (`0019_stop_runs.sql`).
    ///
    /// MOD-136 S5: a coordinator turn is not listed. A workspace stop never stops one, so
    /// `htui stop --wait` has nothing to wait on and the stop report no run to name. `delete_workspace` still refuses while one is live.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_live_runs(&self, workspace: WorkspaceId) -> Result<Vec<Run>>;

    /// MOD-116 M1 D3: one row per workspace, zeros included, in workspace-id byte order: its runs
    /// counted by non-terminal status (`queued`, `running`, `awaiting_approval`, `stopped`) and its
    /// `workspace_stop` row. Runs without a workspace never count. One query on Postgres, served
    /// by `idx_run_workspace_status` (`0019_stop_runs.sql`) or one scan of `run`. MOD-136 S5: a
    /// coordinator turn is not counted, for the reason [`workspace_live_runs`](WriteStore::workspace_live_runs)
    /// does not list it.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn workspace_run_counts(&self) -> Result<Vec<WorkspaceRunCounts>>;

    /// MOD-125 D7: a compare-and-set `running -> stopped` on a run whose `lease_owner` is `owner`.
    /// In one transaction every `running` step of the run moves to `stopped` and the lease is
    /// released as [`release_lease`](WriteStore::release_lease) releases it (`lease_owner = NULL`,
    /// `lease_expires_at = <store now>`, `lease_box_id` and `executing_box_id` kept). No
    /// `finished_at`, no item write. `Ok(false)` when the run is not `running` or not `owner`'s,
    /// or (MOD-125 M2 R1, review M-1) a cancel of it is `pending`, decided under the run's lock:
    /// a pending cancel wins (M2 D4). Nothing is written then. The caller has quiesced its walk
    /// (M2): a step it starts concurrently is not this verb's to stop.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, read first.
    async fn stop_run(&self, run: RunId, owner: Uuid) -> Result<bool>;

    // ---- MOD-125 M3 (plan D1, D2): resume and cancel of a stopped run --------------------------

    /// MOD-125 M3 D1: the runs `box_id` owes a resume: `status = 'stopped' AND executing_box_id =
    /// box_id` and no `workspace_stop` row for the run's `workspace_id`, in `(queued_at, id)`
    /// order. The request is the absence of the stop row ([`resume_workspace`] deletes it), so a
    /// box that was offline resumes its runs when it comes back. A run without a workspace has no
    /// stop row and is listed as soon as it stops; a box-less stopped run never is (it can only be
    /// cancelled). Served by `idx_run_stopped_box` (`0037_stopped_run_index.sql`, M4).
    ///
    /// [`resume_workspace`]: WriteStore::resume_workspace
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_resumes(&self, box_id: BoxId) -> Result<Vec<RunId>>;

    /// MOD-125 M3 D2: one compare-and-set `stopped -> running` that takes the lease, in
    /// [`take_lease`]'s shape: `lease_owner = owner`, `lease_box_id = box_id`, `lease_expires_at =
    /// <store now> + ttl`. No step moves (the engine resumes them). `Ok(false)`, nothing written,
    /// when the run is not `stopped`, executes on another box, its workspace has a
    /// `workspace_stop` row (stopped again), or a cancel of it is `pending` (the hold-off
    /// [`stop_run`] has: the cancel wins). A run without a workspace passes the gate. On Postgres,
    /// as [`claim_run`]: the run locked, then the stop row `FOR SHARE`, then the cancel read; a
    /// stop committed after the gate read finds a `running` run leased to `owner`, which
    /// [`pending_stops`] lists.
    ///
    /// [`take_lease`]: WriteStore::take_lease
    /// [`stop_run`]: WriteStore::stop_run
    /// [`claim_run`]: WriteStore::claim_run
    /// [`pending_stops`]: WriteStore::pending_stops
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range,
    /// before any read; [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run" }`, the first read.
    async fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool>;

    /// MOD-125 M3 D2, D6: one compare-and-set `stopped -> cancelled`, `finished_at =
    /// COALESCE(finished_at, at)` (the caller's clock, as [`finish_run`]), lease-less. In the same
    /// transaction every step of the run that is not terminal (`stopped`, `pending`,
    /// `awaiting_approval`, `failed`) moves to `cancelled` with the same `finished_at`, every
    /// `pending` follow-up of the run is refused with
    /// [`FOLLOW_UP_RUN_CANCELLED`](crate::model::FOLLOW_UP_RUN_CANCELLED) and its windows closed
    /// (`close_dropped_follow_ups` writes only for a lease owner, and the run has none), and a
    /// `pending` cancel of the run is resolved `applied`. `Some(b)` requires `executing_box_id =
    /// b`, `None` requires it `NULL`. `Ok(false)`, nothing written, when the run is not `stopped`
    /// or executes elsewhere. The item is not written (MOD-144). On Postgres the steps are locked
    /// before the run, as [`stop_run`] locks them.
    ///
    /// [`finish_run`]: WriteStore::finish_run
    /// [`stop_run`]: WriteStore::stop_run
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, read first.
    async fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    // ---- MOD-143 T3: the wait of a subgraph node -----------------------------------------------

    /// MOD-143 T3 (S11): the items whose live `parent` link points at `parent` (`kind = 'parent'
    /// AND deleted_at IS NULL`), each as [`ReadStore::items`] projects it (`latest_run_status` and
    /// `latest_run_landing` filled), in `item.id` order. An unknown `parent` answers `Ok(vec![])`.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn item_children(&self, parent: ItemId) -> Result<Vec<ItemSummary>>;

    /// MOD-143 T3 (S12): every run whose `parent_run_id` is `parent`, whole rows as
    /// [`ReadStore::run`] reads them, a terminal one included, in `(queued_at, id)` order. Empty
    /// for an unknown run.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn child_runs(&self, parent: RunId) -> Result<Vec<Run>>;

    /// MOD-143 T3 (S1, S12): a compare-and-set `running -> waiting` on a run whose `lease_owner`
    /// is `owner`. In the same statement the lease is released as
    /// [`release_lease`](WriteStore::release_lease) releases it (`lease_owner = NULL`,
    /// `lease_expires_at = <store now>`, `lease_box_id` and `executing_box_id` kept). No step
    /// moves: the subgraph step stays `running`. `Ok(false)`, nothing written, when the run is not
    /// `running`, is not `owner`'s, or has a `pending` cancel, decided under the run's lock as in
    /// [`stop_run`](WriteStore::stop_run).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, read first.
    async fn wait_run(&self, run: RunId, owner: Uuid) -> Result<bool>;

    /// MOD-143 T3 (S13): the runs `box_id` owes a wake: `status = 'waiting' AND executing_box_id =
    /// box_id`, with no child (`parent_run_id = run`) in a live status, and no `workspace_stop`
    /// row for the run's `workspace_id`, in `(queued_at, id)` order. Served by
    /// `idx_run_waiting_box` (`0052_subgraph_nodes.sql`).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_wakes(&self, box_id: BoxId) -> Result<Vec<RunId>>;

    /// MOD-143 T3 (S12): wakes a `waiting` run, one transaction in this order. A `ttl` out of range
    /// is `Constraint` before any read; then `NotFound` for the run, then for the box. Then
    /// [`Claim::NotClaimable`] unless the run is `waiting`, `executing_box_id = box_id`, no child is
    /// live and no cancel of it is `pending`; then [`Claim::WorkspaceStopped`] while its workspace
    /// has a stop row; then [`Claim::SlotFull`] by [`claim_run`](WriteStore::claim_run)'s count and
    /// limit rule. Every one of those writes nothing. Then [`Claim::Admitted`]: `waiting ->
    /// running`, with the lease as [`take_lease`](WriteStore::take_lease) writes it
    /// (`lease_owner = owner`, `lease_box_id = box_id`, `lease_expires_at = <store now> + ttl`). No
    /// overlap check: the run kept its trees. On Postgres the run is locked first, then the box,
    /// then the stop row `FOR SHARE`, as [`resume_run`](WriteStore::resume_run).
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` out of range;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) for an unknown run (`"run"`)
    /// or box (`"box"`), the run looked up first.
    async fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<Claim>;

    /// MOD-143 T3 (S12): [`cancel_stopped_run`](WriteStore::cancel_stopped_run)'s contract with
    /// `waiting` in place of `stopped`: one compare-and-set `waiting -> cancelled`, lease-less,
    /// with every step that is not terminal (the running subgraph step included), the run's
    /// pending follow-ups and windows, and its pending cancel. `Ok(false)`, nothing written, when
    /// the run is not `waiting` or executes elsewhere.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`, read first.
    async fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// Inserts a step at `pending`. `fanout_index = -1` is the judge and is accepted. `role`,
    /// `parent_step_id` and `node_key` (MOD-139 D3) are written once, here.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) first for a row
    /// [`run_step_refusal`] refuses (a part without its parent or key; a stage off -4..-1 or off
    /// [`STAGE_KEYS`]; a negative position on any other role; a NUL key),
    /// judged before any read and worded alike on every backend; then on an unknown run, agent or
    /// parent step (foreign key, like [`append_events`](WriteStore::append_events)), a duplicate
    /// id, or a repeat of `(run_id, position, attempt, fanout_index)`.
    async fn create_step(&self, new: NewRunStep) -> Result<RunStep>;

    /// §4.3 compare-and-set on `run.status`; `started_at = COALESCE(started_at, at)` when `to` is
    /// `running`, `finished_at = COALESCE(finished_at, at)` when `to` is terminal. Same contract
    /// as [`transition`](WriteStore::transition): `Ok(false)` on a stale `from`, `Constraint` on
    /// an illegal pair without an update, `NotFound` first (plan D14).
    ///
    /// A production stop goes through [`stop_run`](WriteStore::stop_run) (fenced on
    /// `lease_owner`, moves the running steps, releases the lease) or the
    /// [`adopt_runs`](WriteStore::adopt_runs) settlement (MOD-125 D6, D7); a bare
    /// `running -> stopped` here is a test or seeding move that leaves the lease and the steps
    /// alone.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a pair outside
    /// [`RunStatus::can_move_to`].
    async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// The `run_step` twin of [`transition_run`](WriteStore::transition_run).
    ///
    /// A production stop moves a step through [`stop_run`](WriteStore::stop_run) or the
    /// [`adopt_runs`](WriteStore::adopt_runs) settlement (MOD-125 D6, D7); a bare
    /// `running -> stopped` here is a test or seeding move that leaves its run and the run's lease
    /// alone.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a pair outside
    /// [`StepStatus::can_move_to`].
    async fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// Writes the settle columns of [`StepOutcome`]; never `status`. Only while the step's run
    /// carries `fence`'s lease (MOD-40 plan D1).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the step exists and its run's
    /// `lease_owner` is not `fence`'s.
    async fn finish_step(&self, fence: StepFence, step: StepId, outcome: StepOutcome)
    -> Result<()>;

    /// Plan D89, ANA-2 §4.9's interrupted step: a compare-and-set `running -> failed` with
    /// `gate_note = note` and `finished_at = COALESCE(finished_at, at)`, `gate_outcome` left
    /// untouched (`NULL`: a crash is not a gate answer). `Ok(false)` when the step is not
    /// `running`, with nothing written.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`.
    async fn interrupt_step(&self, step: StepId, note: &str, at: DateTime<Utc>) -> Result<bool>;

    /// The four `R-ORCH-2` answers, a compare-and-set on `awaiting_approval`:
    /// `Approved | Skipped -> done`, `Rejected -> failed`, `Retried -> superseded`, with
    /// `gate_outcome`, `gate_note` and `finished_at = COALESCE(finished_at, at)`. `Ok(false)` when
    /// the step is not awaiting.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`.
    async fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// ANA-2 §4.5's bookkeeping, one transaction (plan D6): among the steps of
    /// `(run, position, attempt)` with `fanout_index >= 0`, the winner becomes
    /// `selected = true, status = done`; every other candidate becomes `selected = false` and,
    /// when its status is `pending`, `awaiting_approval`, `done` or (MOD-125 M3, L-7) `stopped`,
    /// `superseded` (a `failed` or `cancelled` loser keeps its status); the judge row
    /// (`fanout_index = -1`), when there is one, becomes `done` with `gate_note = reason` — but
    /// only from `pending`, `running` or `awaiting_approval`; a `stopped` judge becomes
    /// `superseded` with `gate_note = reason` instead (`stopped -> done` is not a move §4.3
    /// sanctions). A judge that already reached an outcome is left alone entirely, status
    /// and `gate_note` both: §4.5's judge-failure path (`docs/ANA-2.md:858-862`) parks the run at
    /// `awaiting_approval` with the failure reason in the judge's `gate_note` and has *a human*
    /// pick through this method, so settling it here would be the `failed -> done` §4.3 rejects,
    /// written over the reason the pick was made from. "Nothing is lost" is that sentence.
    ///
    /// §4.5 selects among *settled* candidates, so a candidate still `running` is not a case the
    /// slot is expected to hold; one that is gets `selected = false` and keeps `running`, exactly
    /// as a `failed` loser keeps `failed`. Nothing here refuses it — a live loser is the
    /// orchestrator's to cancel (§4.4), not this write's.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }` for
    /// `winner`; [`StoreError::Constraint`](crate::store::StoreError::Constraint) when `winner` is
    /// not a candidate of that `(run, position, attempt)` or is not `awaiting_approval | done`.
    /// Either refusal leaves every row untouched.
    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> Result<()>;

    /// §4.4's loop half: `pending | awaiting_approval | done -> superseded`, and M3's
    /// fresh-rerun fallback `stopped -> superseded` (MOD-125 D1); no other status.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) from any other status (the
    /// law's table, not a stale compare-and-set).
    async fn supersede_step(&self, step: StepId) -> Result<()>;

    /// Upserts `run_step_tree` rows on the table's `(run_step_id, repo_id)` key; an empty slice
    /// checks the step and writes nothing.
    ///
    /// Also writes `run_step.isolation_path` (ANA-2 `:903`, plan D33): the `path` of the batch's
    /// row whose repo `is_primary`, else of its lowest `repo_id` — the order
    /// [`step_trees`](ReadStore::step_trees) answers in. An empty batch names no tree, so the
    /// column is left as it was rather than cleared. One step has many trees and one
    /// `isolation_path`, and this is where that choice is made, so the two can never disagree.
    ///
    /// Written only while the step's run carries `fence`'s lease (MOD-41 plan D1, as
    /// [`set_step_usage`](WriteStore::set_step_usage) since MOD-40 plan D1).
    ///
    /// A row's `files_changed` is never written here (MOD-145 F1 S-L3): a new row has none and a
    /// replaced row keeps its own, whatever the caller's row carries; only
    /// [`record_folder_sync`](WriteStore::record_folder_sync) writes it.
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the
    /// step's run has a `lease_owner` other than `fence`'s;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when a row's
    /// `run_step_id` is not `step` or names an unknown repo.
    async fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<()>;

    /// MOD-145 P15: `run_step.isolation_path = path`, the session folder of a step with no trees
    /// (a repo-less run), under `fence` as [`upsert_step_tree`](WriteStore::upsert_step_tree).
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the
    /// step's run has a `lease_owner` other than `fence`'s;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`step_has_trees`]
    /// when the step has a `run_step_tree` row (MOD-145 F1 S-L4): its path is then
    /// `upsert_step_tree`'s.
    async fn set_isolation_path(&self, fence: StepFence, step: StepId, path: &str) -> Result<()>;

    /// MOD-145 P8: `run_step_tree.files_changed = files_changed` on the step's `copy` row of
    /// `repo`, a folder (a folder's copy-back count), under `fence`. Touches `run_step.updated_at` as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree)'s `isolation_path` write does, so the
    /// mirror's cursor moves.
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced);
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`files_changed_negative`] for a negative count and [`no_folder_copy`] when the step has
    /// no `copy` row of `repo` or `repo` is not a folder (a git repo's copy, MOD-145 F1 S-L4).
    async fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> Result<()>;

    /// `R-ORCH-11`'s two hashes, upserted on `(run_step_id, repo_id)`; same fence and refusals as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree).
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the
    /// step's run has a `lease_owner` other than `fence`'s;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when a row's
    /// `run_step_id` is not `step` or names an unknown repo.
    async fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()>;

    /// MOD-138 M2 D5 (Q-A): `run_step.branch = branch`, the `if` decision of a done step; written
    /// once, under `fence`, as [`pass_step`](Self::pass_step) is. `updated_at` moves (Postgres'
    /// trigger; `MemStore`: its clock). The first decision wins, so every reader, offline ones
    /// included, reads the same answer and a replayed decision writes nothing.
    ///
    /// # Errors
    /// In this order: [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`branch_is_not_an_object_of_booleans`]) when `branch` is not an object whose every
    /// member is a boolean ([`branch_refusal`]), judged before any read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the step's run does not carry
    /// `fence`'s lease. `Ok(false)`: the step is not `done`, or its `branch` is already set;
    /// nothing is written.
    async fn record_branch(&self, fence: StepFence, step: StepId, branch: &Value) -> Result<bool>;

    /// MOD-139 D4: inserts one `run_plan` revision of `plan.run_id` at
    /// [`PlanStatus::Proposed`] with no `base_refs`, under
    /// `fence` (as [`write_step_document`](Self::write_step_document) writes under one), and answers
    /// the stored row, `created_at == updated_at`. Admission (the status move, `base_refs`, the part
    /// rows) is MOD-139 M2's one-transaction verb, not this one. MOD-140's `plan_submit` and M2's
    /// revision-1 test path write through it.
    ///
    /// # Errors
    /// In this order: [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`run_plan_refusal`]) for a negative `revision` or `base_position` or a NUL, judged before
    /// any read; [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) `{ step: plan.planner_step_id }`
    /// when the run does not carry `fence`'s lease, nothing written;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) ([`planner_not_in_run`])
    /// when `planner_step_id` is unknown or a step of another run; then `Constraint` for a
    /// duplicate id (`already_exists("run_plan", id)`) or a taken `(run_id, revision)`
    /// ([`plan_revision_taken`]). Every text is the same on every backend; the last two are not
    /// ordered between themselves.
    async fn insert_run_plan(&self, fence: StepFence, plan: NewRunPlan) -> Result<RunPlan>;

    /// MOD-139 M2 D9: admits one plan revision of `admission.run_id` in one transaction, under
    /// `fence` (fenced on the planner step): the plan moves to (or is inserted at)
    /// [`PlanStatus::Admitted`] with `admission.base_refs`,
    /// every part row is inserted `pending`, and the planner moves `running -> done` with
    /// `finished_at = COALESCE(finished_at, admission.at)`. Answers the admitted row: a
    /// [`PlanToAdmit::New`] answers `created_at == updated_at`; a [`PlanToAdmit::Proposed`] keeps
    /// its `created_at` and moves `updated_at`.
    ///
    /// # Errors
    /// Refusals before any write, in this order, nothing written:
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`plan_admission_refusal`]) for the shape, judged before any read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) `{ step: planner_step_id }` when
    /// the run does not carry `fence`'s lease; `Constraint` ([`planner_not_in_run`]) when the
    /// planner is unknown or a step of another run; `Constraint` ([`planner_not_running`]) when the
    /// planner is not `running`; for a `Proposed` plan, `Constraint` ([`plan_not_this_planners`])
    /// when the plan is unknown, of another run or of another planner, then `Constraint`
    /// ([`plan_not_proposed`]) when it may not move to `admitted`; `Constraint`
    /// ([`planner_already_admitted`]) when a plan of this planner is already admitted;
    /// `Constraint` ([`step_slot_is_taken`]) for the first part whose slot is taken; for a `New`
    /// plan, `Constraint` for a duplicate id (`already_exists("run_plan", id)`) or a taken
    /// `(run_id, revision)` ([`plan_revision_taken`]), not ordered between themselves. Every text
    /// listed so far is the same on every backend. Last, the part rows' own keys: a taken part id
    /// or a part `agent_id` naming no agent is a `Constraint` too, but its text differs by
    /// backend — `MemStore` answers `already_exists("run_step", id)` and
    /// `references_no_row("run_step.agent_id", ..)`, Postgres the raw text of its unique (`23505`)
    /// or foreign-key (`23503`) violation.
    ///
    /// [`PlanToAdmit::New`]: crate::model::PlanToAdmit::New
    /// [`PlanToAdmit::Proposed`]: crate::model::PlanToAdmit::Proposed
    async fn admit_plan(&self, fence: StepFence, admission: PlanAdmission) -> Result<RunPlan>;

    /// MOD-139 M2 D9, D11: moves every `proposed` and `admitted` plan of `planner_step` to
    /// [`PlanStatus::Abandoned`] (`updated_at` moves), under
    /// `fence`, and answers how many moved; a second call answers `Ok(0)`.
    ///
    /// # Errors
    /// In this order: [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }` for an unknown planner;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) `{ step: planner_step }` when the
    /// step's run does not carry `fence`'s lease, nothing written.
    async fn abandon_plans(&self, fence: StepFence, planner_step: StepId) -> Result<u32>;

    /// Records one `command_run` row (ANA-2 §4.2, `docs/ANA-2.md:501-506`; plan D31): this
    /// milestone's `verify_command` runs, later MOD-11's queue.
    ///
    /// Every column is the caller's, `queued_at` included, so the row is the durable input of a
    /// later `verify_failure` render (`docs/ANA-5.md:335`) rather than a second reading of a
    /// second clock. Nothing is allocated server-side, so the stored row is the argument and is
    /// handed straight back.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`,
    /// checked before the box;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`references_no_row`] for an unknown `box_id` and with [`already_exists`] for an `id` the
    /// store already holds. Both sentences are `MemStore`'s; Postgres answers the same variant in
    /// its own constraint's words.
    async fn record_command_run(&self, new: NewCommandRun) -> Result<CommandRun>;

    /// A step's `command_run` rows in `(queued_at, id)` order.
    ///
    /// A read on [`WriteStore`] rather than [`ReadStore`], by milestone 1's precedent for
    /// [`repos`](WriteStore::repos) and [`phases`](WriteStore::phases): `command_run` is not a
    /// mirrored table — htui-store's `MIRRORED_TABLES` does not list it — so a
    /// `ReadStore` placement would put it where the conformance suite, which is written against
    /// `WriteStore` alone, could never reach it.
    ///
    /// Total, like [`step_trees`](ReadStore::step_trees): a step with no rows and a step id
    /// nothing has both answer `Ok(vec![])`.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn command_runs(&self, step: StepId) -> Result<Vec<CommandRun>>;

    /// Inserts the document at `max(version) + 1` for `(item, kind)` under the item's row lock
    /// (plan D6), so two writers cannot allocate the same version.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "item" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on a duplicate id or an
    /// unknown `produced_by_step_id` / `created_by`.
    async fn write_document(&self, new: NewDocument) -> Result<Document>;

    /// Inserts an owner document at `max(version) + 1` for `(project, kind)` among the project's
    /// owner documents, under the project's row lock (MOD-147 D2), so two writers cannot allocate
    /// one version. An item document of the same kind does not move the count, nor this one the
    /// item's.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "project" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on a duplicate id (any
    /// document) or an unknown `created_by`.
    async fn write_owner_document(&self, new: NewOwnerDocument) -> Result<OwnerDocument>;

    /// §4.8's promotion, one transaction over the step and its run: the step
    /// `failed | awaiting_approval -> awaiting_approval` with `promoted_at = at`; its run
    /// `running -> awaiting_approval` (already `awaiting_approval` is fine). The item is not
    /// written (MOD-144: it reads `needs you` from the run).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the step's status is
    /// any other, or its run is terminal.
    async fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> Result<()>;

    /// MOD-37 M5 (R-48): `run_step.opening = opening`, replacing any earlier value: how the step's
    /// promoted chat opened. Unfenced, as [`promote_step`](Self::promote_step) is, because a promoted
    /// step's run is parked and holds no lease. `updated_at` moves (the store's), so the mirror
    /// picks the column up.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`.
    async fn record_opening(&self, step: StepId, opening: StepOpening) -> Result<()>;

    /// MOD-37 R-5, ANA-2 §4.2's "done + skipped" cell: the step `running -> done` with
    /// `gate_outcome = 'skipped'`, `gate_note = note` when `note` is `Some` (kept otherwise) and
    /// the first `finished_at` (`COALESCE(finished_at, at)`). One statement, under `fence`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`, then
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the step's run does not carry
    /// `fence`'s lease. `Ok(false)`: the step is not `running`, and nothing is written.
    async fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// MOD-37 R-5, ANA-2 §4.2's park, one transaction and [`promote_step`](Self::promote_step)'s
    /// shape: the step and its run `running -> awaiting_approval`. The item is not written
    /// (MOD-144: it reads `needs you` from the run, or stays `blocked`). No instant moves:
    /// `running -> awaiting_approval` stamps nothing, and `updated_at` is the store's.
    ///
    /// Decided before the first write, in this order: the step exists, its run carries `fence`'s
    /// lease, the step is `running` ([`ParkOutcome::StepMoved`]), the run is `running`
    /// ([`ParkOutcome::RunMoved`]). A refusal writes nothing.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run_step" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced).
    async fn park_step(&self, fence: StepFence, step: StepId) -> Result<ParkOutcome>;

    /// `status = failed, failure = failure, finished_at = COALESCE(finished_at, at)` from any
    /// non-terminal status (the law allows `queued | running | awaiting_approval -> failed`).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when the run is already
    /// terminal.
    async fn fail_run(&self, run: RunId, failure: &str, at: DateTime<Utc>) -> Result<()>;

    /// Ends a graph run (ANA-2 §4.3 verdict 3; milestone 2 plan D7). The item is not written
    /// (MOD-144: its state derives from the run, ANA-35 §7.1).
    ///
    /// MOD-133 D4: `to = done` also writes, in the same transaction, one `pending`
    /// [`Integration`] per entry of the run's `graph_snapshot.integrate` whose repo has at least
    /// one `run_step_commit` with an `after_hash` in this run, carrying the snapshot's mode, remote
    /// and target and the run's project (`ON CONFLICT DO NOTHING`). `failed` and `cancelled`
    /// write none, nor does a repo the run did not change.
    ///
    /// `to` must be terminal (`done`, `failed`, `cancelled`). The run moves `<current> -> to`
    /// under [`legal_move`], `finished_at = COALESCE(finished_at, at)`, and `failure` is written
    /// when `to = failed`.
    ///
    /// [`transition_run`](WriteStore::transition_run) and [`fail_run`](WriteStore::fail_run) are
    /// unchanged and remain the run-only writers the chat path uses.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`finish_run_needs_a_terminal_status`] when `to` is not terminal, with
    /// [`failure_disagrees_with_status`] when `failure.is_some() != (to == Failed)`, and with
    /// [`illegal_move`]'s sentence when the run is already terminal.
    async fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<()>;

    /// MOD-133 D6: the `integration` records of `run`, ordered by `repo_id` bytes; empty for a run
    /// that wrote none (every `local` run) and for an unknown run.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn integrations(&self, run: RunId) -> Result<Vec<Integration>>;

    /// MOD-133 D6: leases and returns every `pending` record whose run's `executing_box_id` is
    /// `box_id` (and whose `run_id` is `run`, when given) and whose lease is free, expired **by the
    /// store's clock**, or already `owner`'s: `lease_box_id = box_id`, `lease_owner = owner`,
    /// `lease_expires_at` = the store's clock plus `ttl` (the [`claim_run`](Self::claim_run)
    /// rule). Ordered by `(run_id, repo_id)` bytes; empty when nothing is takeable, an unknown box
    /// or run included. A record under another owner's live lease is left alone, so two sweeps of
    /// one box never land one record twice. MOD-133 M3 D5: a `pull_request` record with a
    /// `landed_hash` (its run branch pushed, [`LandOutcome::Pushed`]) is never taken, whatever its
    /// lease: it waits for MOD-134 to open the pull request.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a `ttl` outside
    /// [`lease_ttl_micros`]'s range, before anything is read.
    async fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> Result<Vec<Integration>>;

    /// MOD-133 D6: settles one record that is `pending` under `owner`'s lease:
    /// [`LandOutcome::Landed`] → `landed` with `landed_hash`, [`LandOutcome::Refused`] →
    /// `refused` with `refusal`, [`LandOutcome::Pushed`] (MOD-133 M3 D5) → still `pending`, with
    /// `landed_hash`; the lease is cleared and `updated_at` moves. `Ok(false)`, writing nothing,
    /// when the row is not this owner's `pending` row (a lost lease, an already-settled record, an
    /// unknown pair), or for [`LandOutcome::Pushed`] on a record whose mode is not
    /// `pull_request`: never an error, so a sweep that lost the race moves on.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> Result<bool>;

    /// MOD-133 M2 E5: Unblock's retry. Every `refused` record of `run` goes back to `pending`
    /// with `refusal` and the lease (`lease_box_id`, `lease_owner`, `lease_expires_at`) cleared
    /// and `updated_at` moved, so the executing box's next land pass (or sweep) takes it again.
    /// Answers how many moved: `0` when nothing of `run` is refused (a stale press, an unknown
    /// run) is never an error. Records in any other state are left alone, a pushed `pull_request`
    /// record (`pending` with a `landed_hash`, MOD-133 M3 D5) included.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn retry_landing(&self, run: RunId) -> Result<usize>;

    // ---- MOD-132 M2 (P5): a driven run's `run_collect` rows ------------------------------------

    /// MOD-132 M2 P5: the `prepare` stage's write. Inserts `row` as a `prepared` row of its run and
    /// repo, under `fence`; `Ok(false)`, writing nothing, when the pair already has a row (`ON
    /// CONFLICT DO NOTHING`), so a resumed prepare never seeds a repo twice.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`NewRunCollect::refusal`]'s sentence, before anything is read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run's `lease_owner` is
    /// not `fence`'s, naming the run's `prepare` stage row (the nil step when it has none);
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an unknown repo.
    async fn record_prepared(&self, fence: StepFence, row: &NewRunCollect) -> Result<bool>;

    /// MOD-132 M2 P5: the `run_collect` rows of `run`, ordered by `repo_id` bytes; empty for an
    /// unknown run and for a run that is not driven.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn run_collects(&self, run: RunId) -> Result<Vec<RunCollect>>;

    /// MOD-132 M2 P8: the run reached its `collect` stage. Every `prepared` row of `run` becomes
    /// `waiting`, under `fence`; answers how many moved. Rows in any other state are left alone,
    /// so a re-park after a stop moves nothing.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run's `lease_owner` is
    /// not `fence`'s, naming the run's `collect` stage row (the nil step when it has none).
    async fn await_collect(&self, fence: StepFence, run: RunId) -> Result<usize>;

    /// MOD-132 M2 P5, P10: a person's collect request, one compare-and-set, unfenced (a parked run
    /// holds no lease). Only while `run` is `awaiting_approval`: every row of it in `waiting`,
    /// `needs_consent` or `refused` becomes `requested`, with its repo's consent out of `consents`
    /// (the first one naming the repo) or `NULL`, `requested_by = user`, and `requested_at` and
    /// `updated_at` at `at`. The refusal is cleared (`chk_run_collect_refusal` holds it to
    /// `refused`); a `needs_consent` row's tip, local tip, rewrite and paths stay until the collect
    /// settles. A consent naming a repo with no moving row is ignored. Rows in any other state are
    /// left alone.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`; the
    /// backend's own failures, an unknown `user` among them.
    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<RequestCollect>;

    /// MOD-132 M2 P10: the runs `box_id` owes a collect: `executing_box_id = box_id`, status
    /// `awaiting_approval`, and at least one `requested` row, in `(queued_at, id)` order. The
    /// request is the row's state, so a box that was offline collects when it comes back. R1 F2:
    /// also a run with at least one row and every row home (`collected` or `nothing`), a collect
    /// that died before its unpark, whose collect then ends the run.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_collects(&self, box_id: BoxId) -> Result<Vec<RunId>>;

    /// MOD-132 M2 P9: one repo's collect answered. A `requested` row of `run` and `repo` moves to
    /// `outcome`'s state, under `fence`: every outcome fact (`tip`, `rewritten_from`, `local_tip`,
    /// `config_paths`, `refusal`) is overwritten with `outcome`'s, `consent` is cleared, and
    /// `updated_at` is `at`. `Ok(false)`, writing nothing, when the row is not `requested` or does
    /// not exist.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with
    /// [`CollectSettle::refusal`]'s sentence, before anything is read;
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }`;
    /// [`StoreError::Fenced`](crate::store::StoreError::Fenced) when the run's `lease_owner` is
    /// not `fence`'s, naming the run's `collect` stage row (the nil step when it has none).
    async fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool>;

    /// `R-TUI-9`'s three effects, one transaction (plan D6): the summary document at its next
    /// version, the commits upserted, and the item set to `closed` with `resolution` and
    /// `closed_at`. Close-out is the **only** way into `closed` and the only writer of
    /// `closed_at` (MOD-38 PRD D1, MOD-144); its law is [`Resolution::closes_from`]`(status,
    /// finished)`, not [`legal_move`]: `finished` is the item's latest non-cancelled graph run
    /// being `done` (ANA-35 §7.1, PD18). Refused while any run of the item is `queued | running |
    /// awaiting_approval | stopped`. Guard order: NotFound, live run, summary kind, summary item,
    /// `closes_from`, landed work (MOD-135 S4, [`close_out_landed_refusal`]), the MOD-150 link
    /// rule, commit steps.
    ///
    /// It is [`close_out_accepted`](WriteStore::close_out_accepted) with no re-confirmations
    /// ([`CloseOutAccept::new`](crate::model::CloseOutAccept::new)).
    ///
    /// # Errors
    /// Its own refusals, plus - because it performs their work - every refusal of
    /// [`record_commits`](WriteStore::record_commits) and
    /// [`write_document`](WriteStore::write_document). In full:
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "item" }`, or
    /// `{ entity: "run_step" }` for a commit row naming a step that does not exist;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) when a run of the item is
    /// `queued | running | awaiting_approval | stopped`, when `summary.kind != "summary"`, when
    /// `summary.item_id != item`, when `!resolution.closes_from(status, finished)`
    /// ([`resolution_not_closable`], naming the item's [`ItemState`]), when `done` or `concluded`
    /// would close over a record of the latest graph run that is not landed
    /// ([`close_out_needs_landed_work`]), when a commit row names an
    /// unknown repo, or when the summary
    /// duplicates a document id or names an unknown `created_by` / `produced_by_step_id`. Any
    /// refusal writes nothing: every one of these is decided before the first write.
    ///
    /// MOD-150 M2 (R-ENT-9): `names` is the item a `duplicate` close-out duplicates or the item
    /// a `superseded` one is superseded by, and the close-out records that link as a person's
    /// (`proposed_by_step_id` NULL): `item -duplicates-> named` or `named -supersedes-> item`.
    /// A live row keeps its proposer; a tombstone revives with none. Without a name, `duplicate`
    /// needs a live `duplicates` link from the item and `superseded` a live `supersedes` link to
    /// it. This link rule runs after `closes_from` and before the commit steps, in the order:
    /// a name on another resolution ([`close_out_names_no_link`]), the item itself
    /// ([`self_link`]), an unknown named item (`NotFound { entity: "item" }`), one outside the
    /// reach of the item's project ([`link_outside_reach`]), then a second live canonical
    /// ([`second_canonical`]) or a missing link ([`close_out_needs_a_link`]). `supersedes` is
    /// multi-valued: a live one from another item refuses nothing.
    async fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document>;

    /// MOD-135 M1 S8: the close-out a person accepted on the checklist
    /// ([`close_out_checklist`](ReadStore::close_out_checklist)): [`close_out`](Self::close_out)
    /// with `accept.resolution` and `accept.names`, plus every citation in `accept.reconfirm`
    /// re-stamped at the version the person saw, in the same transaction.
    ///
    /// Guard order, every guard before any write: `NotFound` item; live run; summary kind;
    /// summary item; `closes_from`; landed work (S4, [`close_out_needs_landed_work`]); the MOD-150
    /// link rule; then each accepted citation in the order given: no live citation
    /// (`NotFound { entity: "item_requirement" }`, [`citation_key`]), then an `addresses` or
    /// `reserves` citation of a withdrawn requirement ([`withdrawn_requirement_cited`]), then a
    /// requirement whose current version is not the one seen
    /// ([`reconfirm_saw_another_version`]); then the commit steps. Writes, in order: the
    /// document, the commits, the link, the re-stamps, and the item set `closed`; then it settles
    /// what is pending on the item (MOD-136 M2 S5, D6): the status requests (MOD-154 D4) and the
    /// citation proposals of a coordinator's turn
    /// ([`DraftStore::propose_citation`](crate::store::DraftStore::propose_citation)), each
    /// decided by the closer: a re-confirm `accepted` when it is one of `accept.reconfirm`, at the
    /// version it read, an amend when its requirement draft is `accepted`, the rest `rejected`; the
    /// still-pending requirement draft of a rejected amend is rejected with it.
    ///
    /// # Errors
    /// Every error of [`close_out`](Self::close_out), plus the three citation refusals above.
    /// Any refusal writes nothing.
    async fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document>;

    /// Inserts an `item_note`; the refusal notes of ANA-2 invariant 7.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) on an unknown item,
    /// author, box or step (foreign keys) or a duplicate id.
    async fn add_note(&self, note: NewNote) -> Result<Note>;

    // ---- ANA-11 §5.1: requirements and citations (MOD-38) ------------------------------------

    /// Compare-and-set write of the spec header (plan D9): `expected_version: None` inserts
    /// version 1 when the project has no header, `Some(v)` updates the header at `v` to `v + 1`.
    /// A token that does not match the stored row (including `None` when a row exists) is
    /// `Ok(Stale(row as it is))`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "requirement_spec" }` for `Some(_)` with no header;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an unknown project or
    /// owner.
    async fn set_requirement_spec(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> Result<CasOutcome<RequirementSpec>>;

    /// Inserts one `requirement_area`.
    ///
    /// # Errors
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a code outside
    /// `^[A-Z][A-Z0-9]{1,15}$` ([`invalid_area_code`]), a code the project already has, a
    /// duplicate id or an unknown project.
    async fn create_requirement_area(&self, new: NewRequirementArea) -> Result<RequirementArea>;

    /// Mints a requirement and its revision 1 (`reason = "created"`) atomically (MOD-149 D5).
    ///
    /// Without `refines_id` the row is top-level: it takes the area's next `number`, and its key
    /// is `W-{area}-{n}` in a workspace's scope row, `R-{area}-{n}` in any other project
    /// ([`Requirement::top_level_key`](crate::model::Requirement::top_level_key)). With
    /// `refines_id` naming a requirement of the same project, the row is nested: it takes its
    /// parent's next `child_number` and no `number`, and its key is
    /// `{parent_key}.{child_number}` ([`Requirement::child_key`](crate::model::Requirement::child_key)).
    /// Naming a workspace requirement the project's workspace holds, it refines it across owners
    /// and is top-level in its own project.
    ///
    /// Every refusal is decided before a number is taken, in MOD-149 D4's order (the area, then
    /// the parent: found, in reach, in its own area when nested, not withdrawn), and a refused
    /// mint consumes no number.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "requirement_area" }` for an unknown area and `{ entity: "requirement" }` for
    /// an unknown parent;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a parent out of reach
    /// ([`requirement_refines_outside_reach`]), a nested child in another area
    /// ([`requirement_child_area`]), a withdrawn parent ([`requirement_withdrawn`]), a duplicate
    /// id or a `created_by` / `box_id` that names no row.
    async fn mint_requirement(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> Result<Requirement>;

    /// MOD-118 M3 D1: mints `batch` in order in one transaction, each element exactly as
    /// [`mint_requirement`](WriteStore::mint_requirement) would (its key, its counter, revision
    /// 1), and answers the rows in batch order. An element may refine an earlier element of the
    /// batch by its client-minted id, or any existing requirement.
    ///
    /// Each element's refusals are `mint_requirement`'s, checked in batch order and in MOD-149
    /// D4's order inside an element. The first refusal aborts the batch: no row, no revision, no
    /// counter moved.
    ///
    /// # Errors
    /// `mint_requirement`'s, for the first element refused;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint)
    /// ([`requirement_batch_empty`]) for an empty batch.
    async fn mint_requirements(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> Result<Vec<Requirement>>;

    /// Compare-and-set amend, one transaction (PRD D3): the row at `version + 1`, its revision
    /// with `amended_by_item_id = amended_by`, and `amended_by`'s `amends` citation upserted at the
    /// new version (a tombstone revived). Checked in the order NotFound, divergence, Constraint.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "requirement" }`;
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a withdrawn
    /// requirement ([`requirement_withdrawn`]) or an `amended_by` / author / box that names no
    /// row.
    async fn amend_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> Result<RequirementUpdate>;

    /// [`amend_requirement`](WriteStore::amend_requirement) for `state = withdrawn`: revision
    /// `reason = "withdrawn"`, and `withdrawn_by`'s `withdraws` citation at the new version.
    ///
    /// # Errors
    /// As [`amend_requirement`](WriteStore::amend_requirement), an already-withdrawn requirement
    /// included.
    async fn withdraw_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<RequirementUpdate>;

    /// Upserts a live citation stamped at the requirement's current version, reviving a tombstone
    /// and overwriting `proposed_by_step_id` (plan D10).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `"item"` then
    /// `"requirement"`; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for
    /// `addresses`/`reserves` of a withdrawn requirement ([`withdrawn_requirement_cited`]) or an
    /// unknown step.
    async fn cite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> Result<ItemRequirement>;

    /// Tombstones a live citation (`deleted_at = now`).
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "item_requirement", id: citation_key(..) }` ([`citation_key`]) when no live row
    /// matches.
    async fn uncite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<()>;

    /// Re-stamps a live citation at the requirement's current version, clearing `suspect`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "item_requirement", id: citation_key(..) }` ([`citation_key`]) when no live row
    /// matches; then [`StoreError::Constraint`](crate::store::StoreError::Constraint) for
    /// `addresses`/`reserves` of a withdrawn requirement ([`withdrawn_requirement_cited`]), as
    /// [`cite`](Self::cite) refuses it (plan D10).
    async fn reconfirm(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<ItemRequirement>;

    // -- MOD-42: the permission and control relay (plan D1-D5, D12-D14)

    /// D1, D5, B-9: parks one stage-3 request. In one transaction: the step and its run's lease
    /// (`NotFound { entity: "run_step" }`; `Constraint` when the step is not `open.run_id`'s;
    /// `Fenced { step }` when `run.lease_owner` is not `open.owner`), then every `pending` or
    /// `answered` row of the same step from **another session** moves to `stale` (D5), then the
    /// insert. Answers `open.id`. `created_at` is the store's clock (I-4).
    ///
    /// # Errors
    /// The three above; `Constraint` for a repeated id or a repeated `(session, request_id)`.
    async fn open_permission(&self, open: OpenPermission) -> Result<PermissionId>;

    /// One row by id; `None` for an id no row has.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn permission(&self, id: PermissionId) -> Result<Option<StepPermission>>;

    /// D4: compare-and-set `answered → applied`, only while `run.lease_owner = owner` (B-9: owner
    /// only, as a step fence). `Some(choice)` = applied now; `None` = not `answered`, not
    /// `owner`'s row, or the run's lease is not `owner`'s. `resolved_at` is the store's clock.
    ///
    /// # Errors
    /// `NotFound { entity: "step_permission" }` for an unknown id, told apart by one re-read.
    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> Result<Option<PermissionChoice>>;

    /// D5, I-7: every `pending` or `answered` row of `session` moves to `to` (`Cancelled` or
    /// `Stale`), `resolved_at` the store's clock. Answers how many moved.
    ///
    /// # Errors
    /// `Constraint` for any other `to`, before anything is written.
    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> Result<u64>;

    /// D12: one `pending` cancel per run. Writes `(id, run, 'cancel', user, box_id)` unless a
    /// pending cancel exists. Otherwise never reads the run's status: the caller decides (B-20).
    /// And, in the same transaction, refuses every `pending` follow-up of the run with
    /// [`FOLLOW_UP_RUN_CANCELLED`](crate::model::FOLLOW_UP_RUN_CANCELLED) (MOD-70 D5, B-14; on
    /// `AlreadyPending` too).
    ///
    /// MOD-125 M2 R1 (review M-1): the run row is read under a share lock that
    /// [`stop_run`](WriteStore::stop_run)'s own lock waits on (and the reverse), so a cancel and a
    /// stop of one run serialise: either the row is written first and the stop answers `false`,
    /// or the stop commits first and the cancel is written on the `stopped` run. MOD-125 M3 D6:
    /// a `stopped` run takes the cancel, which [`pending_commands`](WriteStore::pending_commands)
    /// lists for the box it executes on, and which
    /// [`cancel_stopped_run`](WriteStore::cancel_stopped_run) applies.
    ///
    /// # Errors
    /// `NotFound { entity: "run" }`; `Constraint` for an unknown user or box (B-7), in that order.
    async fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> Result<CancelRequest>;

    /// D13, B-4: the `pending` commands this process applies, **cancels only** (MOD-70 D5, I-9),
    /// `(issued_at, id)` order: runs whose
    /// `lease_owner = owner`; runs executing on `box_id` whose lease is free or expired by the
    /// store's clock and whose status is `running` or `awaiting_approval`; runs executing on
    /// `box_id` that are `stopped` (MOD-125 M3 D6: no lease, so the box applies them) or
    /// `waiting` (MOD-143 T3, the same reason, applied by
    /// [`cancel_waiting_run`](WriteStore::cancel_waiting_run)); and runs executing on `box_id`
    /// that are already terminal (the caller refuses those with their status).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_commands(&self, owner: Uuid, box_id: BoxId) -> Result<Vec<RunCommand>>;

    /// MOD-125 M2 D1: the stops this process applies: every `running` run whose
    /// `lease_owner = owner` (live or lapsed, as [`pending_commands`](Self::pending_commands)'
    /// owner arm) and whose `workspace_id` has a `workspace_stop` row, with that row's mode, in
    /// `(queued_at, id)` order. A run without a workspace, a parked, queued or stopped run, and
    /// another owner's run are never listed: another owner's lapsed lease is the sweep's
    /// (`adopt_runs` settles it, M1 D6), and its live one is that process's poll. The owner's own
    /// lapsed lease is listed, as in `pending_commands`: `settle_stop`'s `take_lease` and the
    /// sweep converge on that run. No row is written: the request is the `workspace_stop` row
    /// itself.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn pending_stops(&self, owner: Uuid) -> Result<Vec<PendingStop>>;

    /// D12, D13: compare-and-set `pending → to` (`Applied` or `Refused`), with `resolution`,
    /// `resolved_at` the store's clock. `Ok(false)` = not pending any more (I-3). Always clears
    /// `text` (MOD-70 D5).
    ///
    /// # Errors
    /// `Constraint` for `to = Pending`, before anything is read; `NotFound { entity:
    /// "run_command" }` for an unknown id.
    async fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> Result<bool>;

    /// D14: the item's `pending` requests whose owner holds the run's lease live by the store's
    /// clock, its non-terminal runs with a `pending` cancel, and (MOD-70 D5, B-13) `follow_ups`,
    /// the newest follow-up of each step of its non-terminal runs, without text. A read on
    /// `WriteStore` by the `command_runs` precedent: none of the tables is mirrored (OQ-4).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn relay_view(&self, item: ItemId) -> Result<RelayView>;

    /// D3: compare-and-set `pending → answered`, only while `option_id` is one of the row's
    /// options and the row's `owner` holds the run's lease live by the store's clock. Never
    /// touches `run`, the lease or `session_event` (I-1). A loser is `Refused` with the actual
    /// state, decided by one re-read in this order: status (not `pending`), then `NotOffered`,
    /// then `ExecutorGone`.
    ///
    /// # Errors
    /// `NotFound { entity: "step_permission" }`; `Constraint` for an unknown user or box.
    async fn answer_permission(
        &self,
        id: PermissionId,
        option_id: &str,
        user: UserId,
        box_id: BoxId,
    ) -> Result<AnswerOutcome>;

    // -- MOD-70: follow-ups for engine steps (plan D1-D5, D9)

    /// D3: one pending follow-up per step, admitted only while the step's window is open, under a
    /// `FOR SHARE OF w` on that window row (`READ COMMITTED`; I-3). On a miss one re-read decides,
    /// in this order: `NotFound { entity: "run_step" }`; the actor (`Constraint`, MOD-42 A-1);
    /// `ChatRun`; `Judge` (`fanout_index < 0`); `NotRunning`; `Cancelling`; `AlreadyQueued`;
    /// `ExecutorGone` (the run's lease is not live under the window's owner, B-4); `NotStarted`
    /// (no window); `SessionEnded` (window closed). Never touches `run`, the lease or
    /// `session_event` (I-1). `issued_at` is the store's clock (I-4).
    ///
    /// # Errors
    /// The two above; `Constraint` for a repeated id; `Constraint` after three re-reads that each
    /// found every guard passing (the pending row it collided with resolved in between).
    async fn request_follow_up(&self, new: NewFollowUp) -> Result<FollowUpRequest>;

    /// D4, B-6: opens (or re-opens for a new session) the step's window under `owner`, then
    /// refuses with [`FOLLOW_UP_SESSION_ENDED`](crate::model::FOLLOW_UP_SESSION_ENDED) every
    /// follow-up still pending on the step (an older window's). `Ok(false)` = `run.lease_owner`
    /// is not `owner` (B-3, owner only); nothing written.
    ///
    /// # Errors
    /// `NotFound { entity: "run_step" }`; `Constraint` when the step is not `run`'s.
    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> Result<bool>;

    /// D4: the step's pending follow-up while its window is `session`'s and open; else `None`
    /// (also for an unknown step). A read: never fenced.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> Result<Option<QueuedFollowUp>>;

    /// D4, B-3, B-19: compare-and-set `pending → applied | refused` while `run.lease_owner =
    /// owner`; always `text = NULL`, `resolved_at` the store's clock. A miss is told apart by one
    /// re-read.
    ///
    /// # Errors
    /// `NotFound { entity: "run_command" }`; `Constraint` for a `cancel` row.
    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> Result<SettleOutcome>;

    /// D4, D6 step 8, B-5: closes the step's window if it is `session`'s, then — only while it
    /// is — refuses the step's pending follow-ups with `reason`. Two statements in one `READ
    /// COMMITTED` transaction on Postgres (never one CTE). Idempotent. Answers how many rows it
    /// refused.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> Result<u64>;

    /// D9, B-3, F-22: while `owner` is the run's lease owner, closes every open window of `run`
    /// and refuses every pending follow-up of `run` with `reason`; otherwise `Ok(0)`, nothing
    /// written. Idempotent (the sweep reaches it twice).
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn close_dropped_follow_ups(&self, run: RunId, owner: Uuid, reason: &str) -> Result<u64>;

    // -- MOD-11: agent writes (plan D13, B-4..B-6) ------------------------------------------

    /// D13: [`write_document`](Self::write_document) for a step's own item under its fence. One
    /// transaction; the step's and its run's rows `FOR SHARE` first, then the item `FOR UPDATE`
    /// (step → run → item, the `park_step` order). Several calls write several versions ("newest
    /// wins").
    ///
    /// # Errors
    /// `Constraint(document_needs_a_step())` when `produced_by_step_id` is `None`, then
    /// `Constraint(step_document_refusal(..))` for a NUL (both before any read);
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound)
    /// `{ entity: "run_step" }`; [`StoreError::Fenced`](crate::store::StoreError::Fenced)
    /// `{ step }`; `Constraint(step_writes_own_item(..))` when the run's `item_id` is not
    /// `new.item_id`; then `write_document`'s own errors.
    async fn write_step_document(&self, fence: StepFence, new: NewDocument) -> Result<Document>;

    /// D13: [`add_note`](Self::add_note) with `via_step_id` required, on the step's own item,
    /// under its fence. Same order of refusals as
    /// [`write_step_document`](Self::write_step_document) (`note_needs_a_step()` first).
    ///
    /// # Errors
    /// `Constraint(note_needs_a_step())`; `Constraint(step_note_refusal(..))` for a NUL in the
    /// body; `NotFound { entity: "run_step" }`; `Fenced { step }`;
    /// `Constraint(step_writes_own_item(..))`; then `add_note`'s own errors.
    async fn add_step_note(&self, fence: StepFence, note: NewNote) -> Result<Note>;

    /// D13, B-6: upserts a live `item_link` proposed by `link.step`; revives a tombstone with the
    /// new proposer, keeps a live row's proposer. `updated_at` is the trigger's (Pg) / the clock's
    /// (Mem). MOD-150 D3: on Postgres a `parent` proposal takes one database-wide advisory lock
    /// before its walks.
    ///
    /// # Errors
    /// `Constraint(self_link(..))` when `from == to` (before any read); `NotFound { run_step }`;
    /// `Fenced`; `Constraint(step_writes_own_item(..))` when `from` is not the run's item;
    /// `NotFound { entity: "item" }` for `to`; `Constraint(link_outside_reach(..))` when `to` is
    /// outside the run's reach (MOD-147 D3): not in the run's project, in no workspace holding it
    /// (its scope row) and in none of those workspaces' member projects. Then (MOD-150 D4), for
    /// `parent`: `Constraint(second_parent(..))` when `from` has a live parent other than `to`,
    /// `Constraint(parent_cycle(..))` when `from` is among `to`'s ancestors, and
    /// `Constraint(parent_too_deep(..))` when the chain would pass [`MAX_PARENT_DEPTH`]; for
    /// `duplicates`: `Constraint(second_canonical(..))` when `from` has a live canonical other
    /// than `to`. A live row with the same `to` is an upsert, never a second one; reviving a
    /// tombstone runs every check, as an insert does.
    async fn propose_link(&self, fence: StepFence, link: ProposeLink) -> Result<ItemLink>;

    /// D13, B-5: tombstones the live link `(from, to, kind)` when its `proposed_by_step_id` is a
    /// step of `link.step`'s run. Answers the tombstoned row.
    ///
    /// # Errors
    /// `NotFound { run_step }`; `Fenced`; `Constraint(step_writes_own_item(..))`; then
    /// `NotFound { entity: "item_link", id: link_key(..) }` when no live row matches, else
    /// `Constraint(link_not_proposed_by_run(..))`.
    async fn withdraw_link(&self, fence: StepFence, link: WithdrawLink) -> Result<ItemLink>;

    /// MOD-150 M3 D4: upserts a live `item_artifact_link` from `link.from` to the document
    /// `link.to` names, pinned at the named version or, without one, the latest at write (D3,
    /// resolved in the write's transaction). A live row keeps its proposer and only moves
    /// `updated_at`; a tombstone revives with this step as proposer, after every check below.
    /// On Postgres the write takes a per-item advisory lock before the pin check (D6).
    ///
    /// # Errors
    /// `NotFound { run_step }`; `Fenced`; `Constraint(step_writes_own_item(..))`;
    /// `Constraint(document_outside_reach(..))` when the owner (an item key first, then a project
    /// slug) names nothing or its project is outside the step's reach (MOD-147 D3): one answer
    /// for both, so a refusal never tells what exists outside the reach;
    /// `NotFound { entity: "document", id: document_ref_label(..) }` when the owner, in reach, has
    /// no document of the kind or no such version; `Constraint(document_already_pinned(..))` when
    /// a live link of the same kind pins another version of the same owner's kind.
    async fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> Result<DocumentLink>;

    /// MOD-150 M3 D4: tombstones the live link of `link.kind` from `link.from` to any version of
    /// the owner's kind (a named version must be the pinned one) when a step of `link.step`'s run
    /// proposed it. Answers the tombstoned row and its document.
    ///
    /// # Errors
    /// `NotFound { run_step }`; `Fenced`; `Constraint(step_writes_own_item(..))`;
    /// `Constraint(document_outside_reach(..))` when the owner names nothing (no reach check, as
    /// in [`withdraw_link`](Self::withdraw_link)); `NotFound { entity: "item_artifact_link", id:
    /// document_ref_label(..) }` when no live link of the kind reaches a version of the owner's
    /// kind, or the named version is not the pinned one (a version or kind that does not exist
    /// included: neither is resolved); `Constraint(link_not_proposed_by_run(..))` for another
    /// run's link.
    async fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> Result<DocumentLink>;

    /// B-4: the item of `project` whose `key` is `key`; `None` when there is none, a key holding
    /// a NUL included (answered before any read: no key holds one, and Postgres would fail the
    /// parameter, `22021`). MOD-147 D2: a qualified `slug:KEY` (split at the last `:`) is looked
    /// up by slug and `project` is ignored; an unknown slug is `None`. A read on `WriteStore` by
    /// the `command_runs` precedent: `WorkerStore`'s reads come from here.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn item_by_key(&self, project: ProjectId, key: &str) -> Result<Option<ItemId>>;

    /// MOD-78 D1: whether `run` carries `fence`'s lease now: `run.lease_owner IS NOT DISTINCT FROM`
    /// [`StepFence::owner`], the predicate every fenced write uses ([`StepFence`]), read with no row
    /// lock (no `FOR SHARE`), so the answer may be stale by the time the caller acts on it. Owner
    /// only, never the expiry (MOD-78 D2): an expired lease nobody has taken still holds, as it still
    /// writes. `command_run` reads it before it queues, while queued at most once per heartbeat, at
    /// admission, and on every heartbeat (MOD-78 D3), because the queue's own writes take no
    /// fence. A read on `WriteStore` by the `command_runs` precedent: `run.lease_owner` is not a
    /// [`Run`] field, so no `ReadStore` read answers it.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "run" }` for an
    /// unknown run; the backend's own failures.
    async fn lease_holds(&self, run: RunId, fence: StepFence) -> Result<bool>;

    // -- MOD-11 M4: the command queue (plan D14, OQ-3, B-16) ------------------------------------

    /// D14: inserts a `queued` row. The row's own fields are the caller's (F-S), `queued_at`
    /// included: admission order is `(queued_at, id)`. Its heartbeat is stamped now (R-3), so a
    /// waiter that dies before its first claim is reaped like one that dies later.
    ///
    /// # Errors
    /// `Constraint(command_not_queued())` when `new.status != Queued` or any of `started_at`,
    /// `finished_at`, `exit_code`, `output` is set (before any read); then
    /// [`record_command_run`](Self::record_command_run)'s errors.
    async fn enqueue_command(&self, new: NewCommandRun) -> Result<CommandRun>;

    /// D14: admits `id` when it is the oldest `queued` row of its `(box, class)` and fewer than
    /// `limit` rows of that pair are `running`, after reaping that pair's stale rows (heartbeat
    /// older than [`COMMAND_STALE_AFTER`]): `running` ones `failed` (OQ-3), `queued` ones whose
    /// waiter stopped asking `cancelled` (R-3: a dead waiter would otherwise stand first in line
    /// for ever); either way `finished_at` now, `output` += [`reaped_note`]. Asking beats the
    /// `queued` row first, so a waiter that asks at least once per [`COMMAND_STALE_AFTER`] is
    /// never reaped; a `queued` row with no heartbeat (none `enqueue_command` wrote) never is.
    /// `Ok(None)`: not admitted now (wait and ask again). `limit` 0 reads as 1.
    /// An admitted row is `running` under `claimant`, `started_at` now, heartbeat now.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "command_run" }`;
    /// `Constraint(command_not_claimable(status))` when the row is no longer `queued`
    /// (cancelled, reaped, or another claimant's).
    async fn claim_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>>;

    /// D14: `heartbeat_at = now` while `id` is `running` under `claimant`. `Ok(false)`: it is not
    /// (reaped, cancelled, finished, or never was) — the executor kills its child.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn beat_command(&self, id: CommandRunId, claimant: Uuid) -> Result<bool>;

    /// D14: `running → status` (`done | failed | cancelled`) with `exit_code`, `output` (already
    /// scrubbed and capped) and `finished_at` now, while `claimant` holds it. `Ok(false)`: it
    /// does not, and nothing moved.
    ///
    /// # Errors
    /// `Constraint(command_finish_status(status))` for `queued | running` (before any read).
    async fn finish_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool>;

    /// D14: `queued | running → cancelled`, `finished_at` now; a running row's claimant then
    /// beats `false` and kills its child. `Ok(false)`: already terminal.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "command_run" }`.
    async fn cancel_command(&self, id: CommandRunId) -> Result<bool>;

    /// MOD-152 D1, D5: the log of one `command_run` row, upserted by `command_run_id` (the second
    /// write replaces the first). Unfenced like the queue's own writes: the row is the fence. The
    /// text arrives scrubbed and capped by the caller (D2, D3); the store only refuses more than
    /// [`COMMAND_LOG_STORE_MAX`](crate::model::COMMAND_LOG_STORE_MAX) bytes.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "command_run" }` for
    /// an unknown row; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a text
    /// over the maximum (before any write).
    async fn put_command_log(&self, log: CommandLog) -> Result<()>;

    /// MOD-152 D5: a `command_run` row of `run` (a row of any of the run's steps) with its log, if
    /// one was written. `id: None` is the run's latest row by `(queued_at, id)`. `Ok(None)`: `id`
    /// names no row of that run (an unknown row, or another run's), or `id` is `None` and the run
    /// has no command row. A read on `WriteStore` by the `command_runs` precedent.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> Result<Option<StoredCommandLog>>;

    /// MOD-69 plan D4: every `pending` permission request of a scope project's **item** runs whose
    /// owner holds the run's lease live by the store's clock — [`relay_view`](Self::relay_view)'s
    /// predicate over a scope instead of one item — each with the item's key and project, the
    /// run's `queued_at` and the step's slot and phase (blueprint A-2). A chat run's request is
    /// never listed: it is answered in its Chat tab and has no item to reveal. In
    /// [`WaitingPermission::sort_canonical`](crate::model::WaitingPermission::sort_canonical)
    /// order. Empty for an empty scope.
    ///
    /// MOD-136 S7, S8: a **coordinator turn's** request is listed too, with no item: its subject is
    /// [`WaitingSubject::Coordinator`](crate::model::WaitingSubject::Coordinator) and its project
    /// the run's `project_id` (the scope row for a workspace's turn). It is listed while the turn's
    /// run is `running` and holds no lease (the TUI host) or a lease live under the request's
    /// owner (the executor host). The scope names the projects asked: a workspace coordinator's
    /// rows sit on its scope row, so the CLI widens its scope to the scope row only for a
    /// whole-workspace target (`state_cmd::answer_online`) and the TUI always (`serve_waiting`).
    ///
    /// A read on `WriteStore` by `relay_view`'s precedent: `step_permission` is not mirrored
    /// (MOD-42 OQ-4), so offline there is nothing to answer from.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn open_permissions(&self, scope: &Scope) -> Result<Vec<WaitingPermission>>;

    // ---- MOD-163 M1: project memory entries (plan D3-D6) ------------------------------------

    /// Inserts a live (`active`) entry at version 1 in `project` with `confirmed_at` = now, and
    /// its revision 1 (`reason = "created"`, `author_id = new.created_by`, `box_id = new.box_id`),
    /// in one statement. The text arrives as [`MemorySubject`](crate::model::MemorySubject) and
    /// [`MemoryBody`](crate::model::MemoryBody), already trimmed, scrubbed and capped (`R-ID-7`). Checked in the order NotFound, Constraint.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "project" }` for an
    /// unknown project; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a
    /// duplicate id, a subject that folds to a live entry's of the same project
    /// ([`memory_subject_taken`], naming that entry; plan D4), or a `created_by` / `box_id` that
    /// names no row.
    ///
    /// `Constraint` refusals are not ordered among themselves across backends: when two apply,
    /// either may answer. Only [`already_exists`] and [`memory_subject_taken`] have
    /// backend-independent text.
    async fn create_memory_entry(
        &self,
        project: ProjectId,
        new: NewMemoryEntry,
    ) -> Result<MemoryEntry>;

    /// Compare-and-set amend, one transaction (plan D3, D6): the patched columns, `version + 1`,
    /// `confirmed_at` = now and a revision with `reason = "amended"`. The state is kept: a
    /// suspect entry stays suspect with its suspicion, and the freshness re-confirm that clears
    /// it is [`reconfirm_memory_entry`](WriteStore::reconfirm_memory_entry). The text changed,
    /// so the usage baseline is set to the counters (MOD-166 D5); the requirement stamps stay.
    /// Only a person amends, so a `run` entry is marked `person_touched` (MOD-166 D3); a
    /// `person` entry is the person's whatever the mark says and keeps it as it was. A patch that
    /// sets nothing only moves `confirmed_at`, the baseline and the version. Checked in the order
    /// NotFound, divergence, Constraint.
    /// A token that does not match answers `Diverged` with the revision at `expected_version` and
    /// writes nothing.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "memory_entry" }`,
    /// or `{ entity: "memory_entry_revision", id: "<id>@<expected_version>" }` for a token newer
    /// than the head; [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a
    /// `retired` or `superseded` entry ([`memory_entry_closed`]), a new subject that folds to
    /// another live entry's ([`memory_subject_taken`]), or an author / box that names no row.
    ///
    /// `Constraint` refusals are not ordered among themselves across backends: when two apply,
    /// either may answer. Only [`already_exists`], [`memory_subject_taken`] and
    /// [`memory_entry_closed`] have backend-independent text.
    async fn amend_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        patch: MemoryPatch,
    ) -> Result<MemoryUpdate>;

    /// `active | suspect → retired`, compare-and-set like
    /// [`amend_memory_entry`](WriteStore::amend_memory_entry): `version + 1`, a revision with
    /// `reason = "retired"`, and `confirmed_at` left as it was (plan D3). A retired subject is free
    /// again (plan D4).
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry), an already-retired or superseded
    /// entry included ([`memory_entry_closed`]).
    ///
    /// `Constraint` refusals are not ordered among themselves across backends: when two apply,
    /// either may answer. Only [`already_exists`], [`memory_subject_taken`] and
    /// [`memory_entry_closed`] have backend-independent text.
    async fn retire_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate>;

    /// Plan D4's "replace" and MOD-164's automatic supersede, in one transaction (plan D6). `old`
    /// (`active | suspect`, compare-and-set on `expected_version`) moves to `superseded` with
    /// `superseded_by = new.id`, `version + 1` and a revision with `reason = "superseded"`, written by
    /// `new.created_by` / `new.box_id`; its `confirmed_at` is left. Then `new` is created in
    /// `old`'s project as [`create_memory_entry`](WriteStore::create_memory_entry) creates one.
    /// The new subject may equal or differ from the old one. Checked in the order NotFound (old),
    /// divergence, Constraint. A divergence or a refusal writes nothing, the new entry included.
    ///
    /// # Errors
    /// [`StoreError::NotFound`](crate::store::StoreError::NotFound) `{ entity: "memory_entry" }`
    /// for an unknown `old` (or `{ entity: "memory_entry_revision" }` as above);
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for an `old` that is
    /// already `retired` or `superseded` ([`memory_entry_closed`]), a duplicate `new.id`, a new
    /// subject that folds to a **third** live entry's ([`memory_subject_taken`]), or a
    /// `created_by` / `box_id` that names no row.
    ///
    /// `Constraint` refusals are not ordered among themselves across backends: when two apply,
    /// either may answer. Only [`already_exists`], [`memory_subject_taken`] and
    /// [`memory_entry_closed`] have backend-independent text.
    async fn supersede_memory_entry(
        &self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
    ) -> Result<MemorySupersede>;

    // ---- MOD-164: a run's capture (and MOD-166 M2 revalidate) step writes memory (plan D4) ---

    /// A capture or revalidate step's memory write, one transaction (MOD-164 D4, MOD-166 M2 D5).
    /// Decided in this order:
    ///
    /// 1. `step` exists and its run carries `fence`'s lease (`NotFound { entity: "run_step" }`,
    ///    then `Fenced { step }`: `write_step_document`'s order);
    /// 2. the step is a `stage` row keyed `capture` or `revalidate` (MOD-166 M2 D5), else
    ///    `Constraint(`[`MEMORY_NEEDS_A_CAPTURE_STEP`]`)`;
    /// 3. `new.evidence` cites at least one step, and every cited step is a step of `step`'s run,
    ///    else `Constraint(`[`MEMORY_EVIDENCE_OUTSIDE_THE_RUN`]`)`;
    ///
    ///    a. (MOD-166 D4) with `new.pin` set ([`memory_pin_is_well_formed`]): a non-blank commit,
    ///    stored trimmed, and 1 to [`MEMORY_PIN_PATHS_MAX`](crate::model::MEMORY_PIN_PATHS_MAX)
    ///    distinct paths, each one
    ///    [`normalise_pin_path`](crate::model::normalise_pin_path) leaves as it is, else
    ///    `Constraint(`[`MEMORY_PIN_REFUSED`]`)`; then a repo of the run's project, else
    ///    `Constraint(`[`MEMORY_PIN_OUTSIDE_THE_PROJECT`]`)`. The pin's box is the run's
    ///    `lease_box_id`, taken from the rows;
    ///
    ///    b. (MOD-166 D4) `new.requirements` keeps the keys the run's item cites live
    ///    (`item_requirement.deleted_at IS NULL`), each stamped at the requirement's current
    ///    version, in the order `new` names them, the first of a repeated key, at most
    ///    [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX). An uncited key, and a key two
    ///    cited requirements share, is dropped silently. Then (MOD-166 M2 A2) `new.carry_stamps`,
    ///    each requirement that still exists at its current key and version, cited or not, joins
    ///    them ([`run_memory_carried_stamps`]);
    /// 4. [`MEMORY_RUN_WRITE_CAP`](crate::model::MEMORY_RUN_WRITE_CAP) entries already name
    ///    `step` (every state): [`RunMemoryWrite::CapReached`], nothing written;
    /// 5. the live entry of the run's project whose subject folds to `new.subject`'s:
    ///    none - the entry is created ([`RunMemoryWrite::Created`]); a person's - nothing is
    ///    written ([`RunMemoryWrite::PersonHolds`]); a run's - it is superseded as
    ///    [`supersede_memory_entry`](WriteStore::supersede_memory_entry) supersedes one
    ///    ([`RunMemoryWrite::Superseded`]). A person's is a `person` entry, or a `run` entry a
    ///    person amended, re-confirmed or trusted (`person_touched`, MOD-166 D3;
    ///    [`run_memory_held_by_a_person`]). An amend (MOD-166 M2 D3, D5) is compare-and-set:
    ///    with [`new.supersedes`](NewRunMemory::supersedes) `Some((id, version))`, after the
    ///    person's rule, a holder that is not `id` at `version`, or no live holder at all (it was
    ///    retired or superseded in the window), is
    ///    `Constraint(`[`MEMORY_SUPERSEDE_MOVED`]`)` and nothing is written, never `Created`.
    ///    The holder is read under the write's lock (Postgres: `FOR UPDATE`).
    ///
    /// Two writes on one step are serialized: Postgres locks the step row `FOR NO KEY UPDATE`
    /// before step 1, so the cap's count in step 4 is never read by two writers at once; the
    /// in-memory store holds its one lock throughout.
    ///
    /// The new entry is `source = run`, stamped from the rows, never from `new`: `run_id`,
    /// `step_id`, `item_id`, `agent_id` and `model` from the step and its run, `created_by` (and
    /// the revisions' author) the run's `started_by`, the revisions' `box_id` its
    /// `lease_box_id`. `commit` and `evidence` are `new`'s. Revision 1 is `created`; the old
    /// entry's is `superseded`.
    ///
    /// # Errors
    /// The refusals of steps 1 to 3 above, step 5's [`MEMORY_SUPERSEDE_MOVED`], then
    /// `Constraint(`[`already_exists`]`)` for a duplicate `new.id`, and the backend's own
    /// failures.
    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite>;

    // ---- MOD-166 M1: memory freshness (blueprint D4) ----------------------------------------

    /// The current `version` of each of `ids` that names a requirement; an unknown id is absent
    /// (MOD-166 D4). The freshness sweep compares an entry's stamps with it.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> Result<BTreeMap<RequirementId, i32>>;

    /// The freshness sweep doubts an entry (MOD-166 D4): `active → suspect`, compare-and-set as
    /// [`amend_memory_entry`](WriteStore::amend_memory_entry), with `suspect_reason = reason`
    /// and `suspect_since = at`, `version + 1` and a revision `suspect_<reason>` with no author
    /// on `box_id`. `at` is kept to the microsecond, as Postgres keeps it, in both stores. The
    /// text and `confirmed_at` stay. Checked in the order NotFound, divergence, closed, not
    /// active, trusted (a `usage` flag only), box.
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry),
    /// `Constraint(`[`MEMORY_ENTRY_NOT_ACTIVE`]`)` for a live entry that is already `suspect`,
    /// and `Constraint(`[`MEMORY_ENTRY_TRUSTED`]`)` for a [`SuspectReason::Usage`] flag on a
    /// trusted entry (trust exempts an entry from demotion).
    async fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate>;

    /// The freshness sweep retires a run's entry left suspect for `period` (MOD-166 D4, D5):
    /// `suspect → retired`, compare-and-set, `version + 1` and a revision `auto_retired` with no
    /// author on `box_id`. `confirmed_at` and the suspicion stay, for audit. Only a `suspect`,
    /// `run`-written entry that is neither trusted nor person-touched, and whose
    /// `suspect_since + period <= at`, retires, `at` judged to the microsecond. Checked in the
    /// order NotFound, divergence, closed, not retirable, box.
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry), and
    /// `Constraint(`[`MEMORY_NOT_AUTO_RETIRABLE`]`)` for any entry the rule above keeps.
    async fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate>;

    /// A person re-confirms an entry (MOD-166 D4, amendment A1): compare-and-set,
    /// `active | suspect → active` with the suspicion cleared, every requirement stamp re-stamped
    /// at the requirement's current key and version (a stamp whose requirement is gone is
    /// dropped), the usage baseline set to the current counters, `confirmed_at` = now,
    /// `person_touched` set, `version + 1` and a revision `reconfirmed`. `reconfirm.pin_commit`
    /// `Some` moves the pin's commit, trimmed, and sets its box to `reconfirm.box_id`. Checked in
    /// the order blank commit (before anything is read), NotFound, divergence, closed, no pin,
    /// author, box.
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry),
    /// `Constraint(`[`MEMORY_PIN_REFUSED`]`)` for a blank `reconfirm.pin_commit`, and
    /// `Constraint(`[`MEMORY_ENTRY_HAS_NO_PIN`]`)` for a commit to move a pin the entry does not
    /// have.
    async fn reconfirm_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reconfirm: MemoryReconfirm,
    ) -> Result<MemoryUpdate>;

    /// A re-validation turn's answer for one entry (MOD-166 M2 D4), one transaction, written by
    /// the model: no author, the revision on the run's lease box. A blank `pin_commit` is
    /// refused ([`MEMORY_PIN_REFUSED`]) before anything is read. Then, in this order:
    ///
    /// 1. `step` exists and its run carries `fence`'s lease (`NotFound { entity: "run_step" }`,
    ///    then `Fenced { step }`);
    /// 2. the step is a `stage` row keyed `revalidate`, else
    ///    `Constraint(`[`MEMORY_NEEDS_A_REVALIDATE_STEP`]`)`;
    /// 3. the entry exists and is the run's project's (`NotFound { entity: "memory_entry" }`),
    ///    the compare-and-set on `expected_version` (`Diverged`), and a live head
    ///    ([`memory_entry_closed`]);
    /// 4. the answer's own rule:
    ///    [`Reconfirm`](MemoryRevalidation::Reconfirm) takes an `active` or `suspect` head, as
    ///    [`reconfirm_memory_entry`](WriteStore::reconfirm_memory_entry) does: `active`, the
    ///    suspicion and note cleared, the stamps re-stamped, the baseline set to the counters,
    ///    `confirmed_at` = now, the pin's commit (trimmed, a blank one is
    ///    [`MEMORY_PIN_REFUSED`], one for an unpinned entry [`MEMORY_ENTRY_HAS_NO_PIN`]) and box
    ///    moved when `pin_commit` is `Some`, a revision `revalidated`; `person_touched` and
    ///    `trusted` stay as they were.
    ///    [`Retire`](MemoryRevalidation::Retire) takes a `suspect` head
    ///    ([`MEMORY_ENTRY_NOT_SUSPECT`]) that [`memory_model_retirable`] ([`MEMORY_NOT_MODEL_RETIRABLE`]):
    ///    `retired`, the suspicion kept, a revision `revalidation_retired`.
    ///    [`Decline`](MemoryRevalidation::Decline) takes a `suspect` head
    ///    ([`MEMORY_ENTRY_NOT_SUSPECT`]) and keeps it `suspect`, sets the note, `version + 1`
    ///    and a revision `revalidation_declined`.
    ///
    /// Every other revise of an entry clears its `suspect_note`.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> Result<MemoryUpdate>;

    /// A person marks an entry trusted or not (MOD-166 D4): compare-and-set, `trusted` set,
    /// `person_touched` set, `version + 1` and a revision `trusted` or `untrusted`, always, even
    /// when the mark does not change. The state, the text and `confirmed_at` stay. Checked in the
    /// order NotFound, divergence, closed, author, box.
    ///
    /// # Errors
    /// As [`amend_memory_entry`](WriteStore::amend_memory_entry).
    async fn set_memory_trusted(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        trusted: bool,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate>;

    /// A person sets their entry's pin and requirement stamps (MOD-166 M3 D3): compare-and-set.
    /// The stamps are **replaced** (an empty `facts.requirement_keys` clears them); the pin moves
    /// as `facts.pin` says ([`MemoryPinChange`](crate::model::MemoryPinChange)): `Keep` leaves its
    /// repo, commit, paths and box exactly as stored and checks nothing about it, `Clear` clears
    /// it, `Set` replaces it, its commit stored trimmed and its box `box_id`. The keys are
    /// trimmed, blank ones and repeats dropped, in order; each is stamped at the current id, key and
    /// version of the requirement of the entry's project that has it (a withdrawn one included,
    /// as a run's stamp of one is). `version + 1` and a revision `facts_set` by `author_id` on
    /// `box_id`. The state, the suspicion, the text, `confirmed_at`, the usage baseline and the
    /// marks stay; `suspect_note` clears (M2's rule).
    ///
    /// Checked in this order: NotFound, divergence, closed ([`memory_entry_closed`]), an entry
    /// that is not a person's (`Constraint(`[`MEMORY_FACTS_PERSON_ONLY`]`)`), a set pin's shape
    /// ([`memory_pin_is_well_formed`], else `Constraint(`[`MEMORY_PIN_REFUSED`]`)`), a set pin's
    /// repo a repo of the entry's project (else
    /// `Constraint(`[`MEMORY_PIN_OUTSIDE_THE_PROJECT`]`)`), more than
    /// [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX) distinct keys
    /// (`Constraint(`[`memory_stamps_too_many`]`())`), the first key no requirement of the
    /// entry's project has (`Constraint(`[`memory_stamp_unknown`]`(key))`; a key is unique in a
    /// project, so one names at most one requirement, and another project's key, a workspace's
    /// `W-` key included, is unknown here), author, box. A refusal writes nothing.
    ///
    /// # Errors
    /// The refusals above, as [`amend_memory_entry`](WriteStore::amend_memory_entry) answers
    /// NotFound, author and box.
    async fn set_memory_facts(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: crate::model::MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate>;

    /// The newest runs whose prompts showed entry `id` (MOD-166 M3 D2), for the Settings detail
    /// view. Of the newest [`MEMORY_SHOWINGS_SCAN_RUNS`](crate::model::MEMORY_SHOWINGS_SCAN_RUNS)
    /// runs of the entry's project by `(queued_at DESC, id DESC)`, those with at least one step
    /// whose `trim_record.memory.shown` is an array holding an element whose `id` is `id`'s text:
    /// one row per run, newest first, at most
    /// [`MEMORY_SHOWINGS_MAX`](crate::model::MEMORY_SHOWINGS_MAX). A run older than the scanned
    /// ones is never looked at, so the answer is a recent window, not a history. An unknown entry
    /// answers `vec![]`.
    ///
    /// A read on `WriteStore` by [`open_permissions`](Self::open_permissions)' precedent: a run
    /// step's `trim_record` is read live, and memory is not mirrored.
    ///
    /// # Errors
    /// The backend's own failures only.
    async fn memory_showings(&self, id: MemoryEntryId) -> Result<Vec<crate::model::MemoryShowing>>;

    // ---- MOD-130 M1: execution targets (P4, P6, P9, blueprint B2, B10) -------------------------

    /// Creates a target, unbound (MOD-130 M1, P4), with both stamps equal. Decided in this order,
    /// before anything is written:
    ///
    /// 1. a `local` kind is [`target_built_in`] (D2);
    /// 2. [`target_name_refusal`](crate::model::target_name_refusal);
    /// 3. [`locator_refusal`](crate::model::locator_refusal);
    /// 4. a stored `id`, the local target's included, is [`already_exists`] (blueprint B2);
    /// 5. a stored name is [`target_name_taken`].
    ///
    /// # Errors
    /// The refusals above as [`StoreError::Constraint`](crate::store::StoreError::Constraint),
    /// and the backend's own failures.
    async fn create_target(&self, new: crate::model::NewTarget) -> Result<crate::model::Target>;

    /// Renames a target or replaces its locator under compare-and-set on `updated_at` (MOD-130
    /// M1, P6). A retired target can be edited. When `locator` changes from the stored one,
    /// `probed_at`, `probed_by` (MOD-131 M1), `probe_error` and `image_digest` are cleared so the
    /// target is probed again against the new locator (MOD-44 R1 C-M1); a rename or unchanged
    /// locator keeps them. Decided in this order:
    ///
    /// 1. an unknown id is `NotFound { entity: "target" }`;
    /// 2. the local target is [`target_built_in`] (D2);
    /// 3. the name and locator refusals of [`create_target`](Self::create_target);
    /// 4. `expected` other than the row's `updated_at` is `Stale(current)`;
    /// 5. a name another target holds is [`target_name_taken`].
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn edit_target(
        &self,
        id: crate::model::TargetId,
        expected: DateTime<Utc>,
        edit: crate::model::TargetEdit,
    ) -> Result<CasOutcome<crate::model::Target>>;

    /// Registers a container box under a machine and binds it to a `docker` or `ssh_docker`
    /// target (MOD-130 M1, P4, P5, blueprint B10). The child is inserted with the parent's user,
    /// `new.hostname`, no `os_family`, empty `os_version`, `arch` and `htui_version`, no tags and
    /// `edit_version` 0, unless it exists; the target's `box_id` is set unless it already is the
    /// child. A repeat answers the same pair and writes nothing. Decided in this order:
    ///
    /// 0. a blank hostname is [`box_hostname_is_blank`], a NUL in it [`has_nul`]`("box.hostname")`;
    /// 1. an unknown target is `NotFound { entity: "target" }`;
    /// 2. a retired target is [`target_retired`];
    /// 3. a kind other than `docker` is [`target_takes_no_container`]: an `ssh_docker` target's
    ///    container is bound with its remote machine, by
    ///    [`bind_remote_container`](Self::bind_remote_container), never under a machine here;
    /// 4. an unknown parent is [`references_no_row`]`("box.parent_box_id", parent, "box")`;
    /// 5. a container parent is [`child_box_needs_a_machine`];
    /// 6. a stored `id` that is not a container of `parent` is [`box_not_a_child_of`];
    /// 7. a child another target is bound to is [`box_bound_to_other_target`];
    /// 8. a target bound to another box is [`target_bound_elsewhere`].
    ///
    /// Postgres runs it in one transaction that locks the target row `FOR UPDATE` before step 2
    /// and the child row before step 7.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn attach_child_box(
        &self,
        new: crate::model::NewChildBox,
    ) -> Result<crate::model::AttachedBox>;

    /// Registers a remote machine as a box of its own and binds it to an `ssh` target (MOD-131
    /// M1, P9), in one transaction, `attach_child_box`'s twin. The box is inserted as a
    /// `machine` with no parent, the owner's user, `new.hostname` and `new.os_family`, empty
    /// `os_version`, `arch` and `htui_version`, no tags and `edit_version` 0, and the target's
    /// `box_id` is set. A repeat on the target's own box answers the same pair and writes
    /// nothing. Decided in this order:
    ///
    /// 1. a blank hostname is [`box_hostname_is_blank`], a NUL in it [`has_nul`]`("box.hostname")`;
    /// 2. an unknown target is `NotFound { entity: "target" }`; a retired one is
    ///    [`target_retired`];
    /// 3. a kind other than `ssh` is [`target_takes_no_machine`];
    /// 4. an unknown owner is [`references_no_row`]`("owner", owner, "box")`; a known one's
    ///    `user_id` is the remote box's;
    /// 5. a target already bound to `new.id` is answered as it is; one bound to another box is
    ///    [`target_bound_elsewhere`];
    /// 6. a stored `new.id` is [`box_not_a_remote`]: no box is reused, so neither a registered
    ///    machine (this box included) nor a container is ever bound.
    ///
    /// Postgres locks the target row `FOR UPDATE` before step 2.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn bind_remote_box(
        &self,
        new: crate::model::NewRemoteBox,
    ) -> Result<crate::model::AttachedBox>;

    /// Registers a remote machine and the container an `ssh_docker` target runs in there, and
    /// binds the target to the container (MOD-131 M3, P37), in one transaction,
    /// [`bind_remote_box`](Self::bind_remote_box)'s twin. The machine is inserted as
    /// `bind_remote_box` inserts one (no parent, the owner's user, `new.hostname`,
    /// `new.os_family`), with `new.arch` (F3: the target's probe writes the container's arch,
    /// never the machine's); the container as [`attach_child_box`](Self::attach_child_box) inserts
    /// one (parent `new.machine`, the same user, `new.container_hostname`, no `os_family`); the
    /// target's `box_id` is set to the container. The answer is the container and the target. A
    /// repeat on the target's own container answers the same pair and writes nothing. Decided in
    /// this order:
    ///
    /// 1. a blank `hostname` or `container_hostname` is [`box_hostname_is_blank`], a NUL in
    ///    either [`has_nul`]`("box.hostname")`, a NUL in `arch` [`has_nul`]`("box.arch")`;
    /// 2. an unknown target is `NotFound { entity: "target" }`; a retired one is
    ///    [`target_retired`];
    /// 3. a kind other than `ssh_docker` is [`target_takes_no_remote_container`];
    /// 4. an unknown owner is [`references_no_row`]`("owner", owner, "box")`; a known one's
    ///    `user_id` is both boxes';
    /// 5. a target already bound to `new.container` is answered as it is; one bound to another
    ///    box is [`target_bound_elsewhere`];
    /// 6. a stored `new.machine`, then a stored `new.container`, is [`box_not_a_remote`]: no
    ///    box is reused (M1 P9); one new id for both is [`box_not_a_remote`]`(new.container)`.
    ///
    /// The machine is remote while the target is bound to its container: out of
    /// [`box_choices`](Self::box_choices), refused by [`box_target`](Self::box_target). Postgres
    /// locks the target row `FOR UPDATE` before step 2.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn bind_remote_container(
        &self,
        new: crate::model::NewRemoteContainer,
    ) -> Result<crate::model::AttachedBox>;

    /// Writes one probe of a target's bound box (MOD-44 M1, P12), in one transaction, and
    /// answers the target as written. Decided in this order, writing nothing on a refusal:
    ///
    /// 1. an unknown target is `NotFound { entity: "target" }`;
    /// 2. the `local` kind is [`target_takes_no_probe`](crate::model::target_takes_no_probe);
    /// 3. a retired target is [`target_retired`];
    /// 4. no bound box is [`target_not_bound`](crate::model::target_not_bound);
    /// 5. a `Probed` whose `child.box_id` is not the bound box is
    ///    [`probe_of_another_box`](crate::model::probe_of_another_box);
    /// 6. a `Probed` of a `docker` or `ssh_docker` target with no digest is
    ///    [`image_digest_required`](crate::model::image_digest_required), and of an `ssh` one
    ///    with a digest [`target_takes_no_digest`](crate::model::target_takes_no_digest)
    ///    (MOD-131 M1, P9; `enrolled` takes either);
    /// 7. a digest that is not `sha256:` and 64 lowercase hex is
    ///    [`image_digest_refused`](crate::model::image_digest_refused);
    /// 8. a NUL in `arch` is [`has_nul`]`("box.arch")`;
    /// 9. a blank `Failed` error is
    ///    [`probe_error_is_blank`](crate::model::probe_error_is_blank), one with a NUL
    ///    [`has_nul`]`("target.probe_error")`;
    /// 10. [`record_box_probe`](Self::record_box_probe)'s own `Constraint`s;
    /// 11. a `by` naming no box is
    ///     [`references_no_row`]`("target.probed_by_box_id", by, "box")`.
    ///
    /// `Probed` writes the bound box as [`record_box_probe`](Self::record_box_probe) does (its
    /// `box_tool` set replaced, never merged) plus `os_family` and `arch`, and on the target
    /// `probed_at = at`, `probe_error = NULL` and `image_digest`. `Failed` writes
    /// `probed_at = at` and `probe_error`, and keeps the digest. Both write
    /// `probed_by_box_id = by` (MOD-131 M1, P9). Either way `updated_at` moves, which stales an
    /// open target editor. Postgres locks the target row `FOR UPDATE` first.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn record_target_probe(
        &self,
        probe: &crate::model::TargetProbe,
    ) -> Result<crate::model::Target>;

    // ---- MOD-130 M1 T4: the levels, the Settings default, retire and delete (D3, D5, D11, D14)

    /// Sets or clears a project's target under compare-and-set on `updated_at` (MOD-130 M1, P6).
    /// On a workspace's scope row this is the workspace level (D5). `revision` of no graph moves.
    /// Decided in this order, before anything is written:
    ///
    /// 1. an unknown project is `NotFound { entity: "project" }`;
    /// 2. a `Some(t)` naming no row is
    ///    [`references_no_row`]`("project.target_id", t, "target")` (blueprint B3);
    /// 3. a retired `t` is [`target_retired`];
    /// 4. `expected` other than the row's `updated_at` is `Stale(current)`.
    ///
    /// The built-in local target is a valid `Some`. Postgres reads the target `FOR SHARE` in the
    /// write's transaction before step 2 (blueprint B7).
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn set_project_target(
        &self,
        project: ProjectId,
        expected: DateTime<Utc>,
        target: Option<crate::model::TargetId>,
    ) -> Result<CasOutcome<Project>>;

    /// Sets or clears a workflow's target under compare-and-set on `updated_at` (MOD-130 M1, P6),
    /// bumping `revision` by one (D11). The order of
    /// [`set_project_target`](Self::set_project_target), with `NotFound { entity: "step_graph" }`
    /// and the column `step_graph.target_id`. A miss bumps nothing.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn set_graph_target(
        &self,
        graph: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<crate::model::TargetId>,
    ) -> Result<CasOutcome<StepGraph>>;

    /// The Settings default target (MOD-130 M1, D3, blueprint B11): the `app_setting` row
    /// [`DEFAULT_TARGET_KEY`](crate::model::DEFAULT_TARGET_KEY), parsed. `None` when there is no
    /// row, which means the local target.
    ///
    /// # Errors
    /// [`StoreError::Backend`](crate::store::StoreError::Backend) naming the key when the stored
    /// value is not a JSON string holding a target id, and the backend's own failures.
    async fn default_target(&self) -> Result<Option<crate::model::DefaultTarget>>;

    /// Sets, replaces or clears the Settings default target, a compare-and-set on the row's
    /// `updated_at` (MOD-130 M1, D3, P6), with
    /// [`set_box_probe_spec`](Self::set_box_probe_spec)'s token rules: `expected: None` means "I
    /// expect no row", a miss is `Stale` with the row as it is now (`Stale(None)` when it is
    /// gone), and `target: None` deletes the row (`Applied(None)`). Decided in this order:
    ///
    /// 0. `target: None` with `expected: None` is [`DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN`], before
    ///    any read;
    /// 1. a `Some(t)` naming no row is
    ///    [`references_no_row`]`("app_setting.default_target", t, "target")`;
    /// 2. a retired `t` is [`target_retired`];
    /// 3. the token compare.
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn set_default_target(
        &self,
        target: Option<crate::model::TargetId>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<crate::model::DefaultTarget>>>;

    /// Retires a target under compare-and-set on `updated_at` (MOD-130 M1, D14): `retired_at` is
    /// set, the row and its history stay, and pickers hide it. A retired target answers
    /// `Applied` unchanged. Decided in this order:
    ///
    /// 1. an unknown id is `NotFound { entity: "target" }`;
    /// 2. the local target is [`target_built_in`] (D2);
    /// 3. a target a level or the Settings default names is [`target_in_use`], listing them;
    /// 4. `expected` other than the row's `updated_at` is `Stale(current)`.
    ///
    /// Postgres locks the target row `FOR UPDATE` before step 3 (blueprint B7).
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn retire_target(
        &self,
        id: crate::model::TargetId,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<crate::model::Target>>;

    /// Deletes a target that nothing names (MOD-130 M1, D14). Decided in this order:
    ///
    /// 1. an unknown id is `NotFound { entity: "target" }`;
    /// 2. the local target is [`target_built_in`] (D2);
    /// 3. a target a level or the Settings default names is [`target_in_use`];
    /// 4. a target a run references is [`target_has_runs`];
    /// 5. an `ssh` target bound to its remote box, or an `ssh_docker` target bound to its
    ///    container, is [`target_has_remote_box`] (MOD-131 M1, M3 P37): the machine is remote
    ///    only while the target names it (or its container), so deleting the row would hand the
    ///    machine back to `box_choices` and `box_target`. An unbound `ssh` or `ssh_docker` target
    ///    deletes as before; a `docker` target's container box stays out of both by its kind,
    ///    and its machine is this box's own.
    ///
    /// Postgres locks the target row `FOR UPDATE` before step 3 (blueprint B7).
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn delete_target(&self, id: crate::model::TargetId) -> Result<()>;

    // ---- MOD-43 M1: send a run to another box (P2, P4) ------------------------------------------

    /// The `local` target bound to machine `box_id`, created on first ask (MOD-43 M1, P2): a
    /// worktree on that box, driven by that box's own executor (D1). Decided in this order:
    ///
    /// 1. a box that does not exist or is not this user's is `NotFound { entity: "box" }`;
    /// 2. a container is [`box_target_refused`]; a remote box, the machine an `ssh` target is
    ///    bound to or whose container an `ssh_docker` target is bound to, is
    ///    [`box_target_is_remote`] naming that target, the first by name bytes (MOD-131 M1, P9;
    ///    M3, P37);
    /// 3. a stored `local` row bound to the box is answered as it is: a later ask, even after the
    ///    hostname changed, never rewrites its name.
    ///
    /// Else the row is created with both stamps equal, named the box's hostname cut to 64
    /// characters, or, when another target holds that name, the hostname cut to 53 followed by
    /// ` (<the first 8 hex of the box id>)`. Postgres reads the box `FOR NO KEY UPDATE`, then
    /// inserts `ON CONFLICT (box_id) WHERE kind = 'local' DO NOTHING` and reads the row back, in
    /// one transaction, so two first asks race to one row. The row is `local`, so
    /// [`edit_target`](Self::edit_target), [`retire_target`](Self::retire_target) and
    /// [`delete_target`](Self::delete_target) refuse it as [`target_built_in`].
    ///
    /// # Errors
    /// The refusals above, and the backend's own failures.
    async fn box_target(&self, box_id: BoxId) -> Result<crate::model::Target>;

    /// The machines a run of `item` can be sent to (MOD-43 M1, P4): this user's machine boxes,
    /// containers and remote boxes (an `ssh` target's machine, or the machine an `ssh_docker`
    /// target's container runs on, where no htui claims work; MOD-131 M1, P9; M3, P37) left
    /// out, by hostname bytes then id, each with its
    /// [`Executor::of`](crate::model::Executor::of), `last_seen_at` and the item's
    /// `required_tags` it has neither probed nor declared (`missing_tags`' rule). `at` is the
    /// database clock (`MemStore`'s own), so an age never reads this box's clock.
    ///
    /// # Errors
    /// `NotFound { entity: "item" }` for an unknown item, and the backend's own failures.
    async fn box_choices(&self, item: ItemId) -> Result<crate::model::BoxChoices>;

    /// The liveness evidence of `item`'s `queued` and `running` runs (MOD-43 M3, P4), one read:
    /// each run in `(queued_at, id)` order with its lease (held, expiry) and the box it waits for
    /// or runs on (`COALESCE(executing_box_id, target_box_id)`: hostname,
    /// [`Executor::of`](crate::model::Executor::of) its settings, `executor_seen_at`); a
    /// `running` run's `running` steps in `(position, attempt, fanout_index)` order, each with
    /// `started_at`, the newest stored stamp among its 64 highest `seq`s, the snapshot's phase
    /// deadline ([`deadline_of`](crate::model::deadline_of): anything but a whole number in
    /// `u32` is `None`, never an error) and whether it was promoted; and the two
    /// [`LivenessWindows`](crate::model::LivenessWindows) from their `app_setting` rows. `at` is
    /// the database clock read after the rows (`MemStore`'s own), so no stamp the read shows is
    /// later and no age reads this box's clock.
    ///
    /// A display read: an unknown item answers `runs: []`, never `NotFound`.
    ///
    /// # Errors
    /// The backend's own failures.
    async fn liveness(&self, item: ItemId) -> Result<crate::model::LivenessRead>;
}

/// The `run_step.status` a terminal [`RunStatus`] closes a chat step with, or `None` when the
/// status is still live (plan D4).
///
/// Shared by every [`WriteStore`] implementation so the two backends cannot disagree about which
/// three values are terminal; the text is the same in both tables' `CHECK` lists.
#[must_use]
pub fn chat_step_status(status: RunStatus) -> Option<StepStatus> {
    match status {
        RunStatus::Done => Some(StepStatus::Done),
        RunStatus::Failed => Some(StepStatus::Failed),
        RunStatus::Cancelled => Some(StepStatus::Cancelled),
        RunStatus::Queued
        | RunStatus::Running
        | RunStatus::AwaitingApproval
        | RunStatus::Stopped
        | RunStatus::Waiting => None,
    }
}

/// The three ANA-2 §4.3 tables behind one name, so `MemStore` and `PgStore` call the same rule
/// (plan D15; the precedent is [`chat_step_status`]).
pub trait TransitionLaw: Copy + std::fmt::Display {
    /// `"item"`, `"run"` or `"run_step"`: the `entity` a refusal names.
    const ENTITY: &'static str;

    /// The table: whether `self -> to` is a sanctioned move.
    fn is_legal_move(self, to: Self) -> bool;
}

impl TransitionLaw for Status {
    const ENTITY: &'static str = "item";

    fn is_legal_move(self, to: Self) -> bool {
        self.can_move_to(to)
    }
}

impl TransitionLaw for RunStatus {
    const ENTITY: &'static str = "run";

    fn is_legal_move(self, to: Self) -> bool {
        self.can_move_to(to)
    }
}

impl TransitionLaw for StepStatus {
    const ENTITY: &'static str = "run_step";

    fn is_legal_move(self, to: Self) -> bool {
        self.can_move_to(to)
    }
}

/// `Ok(())` when `from -> to` is in the table, else the
/// [`StoreError::Constraint`](crate::store::StoreError::Constraint) every compare-and-set returns
/// **before** touching the row.
///
/// Precedence (plan D14): the caller looks the row up first, so a missing row is
/// [`StoreError::NotFound`](crate::store::StoreError::NotFound) even when the pair is also
/// illegal — telling a caller its pair is wrong when the real problem is that its id is would be
/// the wrong sentence, and `pg_criteria` already pins the other order.
///
/// The order every compare-and-set honours, on both stores: row lookup → `NotFound`; this call →
/// `Constraint` with no write; `from` mismatch → `Ok(false)` with no write; update → `Ok(true)`.
///
/// # Errors
/// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`illegal_move`]'s
/// sentence when the pair is outside the table.
pub fn legal_move<T: TransitionLaw>(from: T, to: T) -> Result<()> {
    if from.is_legal_move(to) {
        Ok(())
    } else {
        Err(crate::store::StoreError::Constraint(illegal_move(
            T::ENTITY,
            from,
            to,
        )))
    }
}

/// MOD-144 Δ2: a live graph run (`RunStatus::is_active`), the set `uq_run_item_live` indexes
/// (`waiting` since MOD-143 S1).
pub const LIVE_RUN_STATUSES: [RunStatus; 5] = [
    RunStatus::Queued,
    RunStatus::Running,
    RunStatus::AwaitingApproval,
    RunStatus::Stopped,
    RunStatus::Waiting,
];

/// MOD-144 Δ8: `create_run`'s check under the item lock, shared with `start_enabled` and
/// `enqueue_with`: an `open` item with no live graph run. `item` names the item in the refusal
/// (its key); `live` is the newest live graph run's status.
///
/// # Errors
/// [`StoreError::Constraint`](crate::store::StoreError::Constraint) with [`not_startable`]'s
/// sentence over `ItemState::of(status, live)`, e.g. `` item HTUI-1 is `running`: a live run
/// holds it ``.
pub fn startable(
    item: impl std::fmt::Display,
    status: Status,
    live: Option<RunStatus>,
) -> Result<()> {
    if matches!(status, Status::Open) && live.is_none() {
        return Ok(());
    }
    Err(crate::store::StoreError::Constraint(not_startable(
        item,
        ItemState::of(status, live),
    )))
}

/// MOD-144: [`startable`]'s refusal, naming the item's derived state by its word (the item's
/// stored status is only `open`, `blocked` or `closed`; the state is the run's).
#[must_use]
pub fn not_startable(item: impl std::fmt::Display, state: ItemState) -> String {
    match state {
        ItemState::Closed => format!("item {item} is `closed`"),
        ItemState::Blocked => format!("item {item} is `blocked`: unblock it first"),
        state => format!("item {item} is `{}`: a live run holds it", state.word()),
    }
}

/// The refusal text of an illegal move, one sentence for the three tables.
#[must_use]
pub fn illegal_move(
    entity: &'static str,
    from: impl std::fmt::Display,
    to: impl std::fmt::Display,
) -> String {
    format!("{entity}.status `{from}` cannot move to `{to}` (ANA-2 §4.3)")
}

/// The refusal text a non-terminal [`finish_chat_run`](WriteStore::finish_chat_run) status gets.
#[must_use]
pub fn not_a_terminal_status(status: RunStatus) -> String {
    format!("run.status `{status}` is not a terminal status a chat step can be closed with")
}

/// D11: the `item_kind.prefix` CHECK, in words.
///
/// The five helpers below exist for the reason [`chat_step_status`] does: a rule the schema cannot
/// express is checked in `htui-core` once, so `MemStore` and `PgStore` refuse the same input with
/// the same sentence rather than with a Postgres constraint name on one side and prose on the
/// other.
#[must_use]
pub fn invalid_prefix(prefix: &str) -> String {
    format!("item_kind.prefix `{prefix}` is not `^[A-Z][A-Z0-9]{{1,15}}$`")
}

/// D11, widened by MOD-138 D12: `default_graph_id` must be a graph the kind's project may use
/// ([`graph_usable_by`](crate::store::graph_rules::graph_usable_by)): its own, a workspace's that
/// holds it, or the library's. The FK is to `step_graph(id)` alone (`0001_init.sql:288`), so
/// nothing below the seam checks this. Replaces `graph_not_in_project`.
#[must_use]
pub fn graph_not_usable(graph: StepGraphId, project: ProjectId) -> String {
    format!(
        "step_graph {graph} is not usable in project {project}: a kind or item takes a graph of \
         its project, of a workspace holding its project, or of the library"
    )
}

/// §5.1: a run is filed under `run.project_id`, which `delete_project` counts by — so the item it
/// runs must live in that same project. The schema cannot say it: the two columns are independent
/// foreign keys.
#[must_use]
pub fn item_not_in_project(item: ItemId, project: ProjectId) -> String {
    format!("item {item} is not in project {project}")
}

/// MOD-143 S5: `create_run` refuses a child run that names only one of `run.parent_run_id` and
/// `run.parent_step_id` (`chk_run_parent_pair`), in the sentence both stores give it.
#[must_use]
pub fn child_run_half_linked() -> String {
    "a child run names both run.parent_run_id and run.parent_step_id, or neither".to_owned()
}

/// MOD-143 S5: `create_run` refuses a child run whose `parent_step_id` is not a step of its
/// `parent_run_id` (`fk_run_parent_step`), in the sentence both stores give it.
#[must_use]
pub fn child_run_step_elsewhere(step: StepId, run: RunId) -> String {
    format!("run_step `{step}` is not a step of run `{run}`: a child run names its parent's step")
}

/// MOD-143 S5: `create_run` refuses a child run whose parent step is not a `subgraph` step, in
/// the sentence both stores give it.
#[must_use]
pub fn child_run_not_subgraph(step: StepId) -> String {
    format!("run_step `{step}` is not a subgraph step: only a subgraph step runs child runs")
}

/// MOD-143 S5: `create_run` refuses a second child run for one `(parent_step_id, item_id)`
/// (`uq_run_parent_step_item`), in the sentence both stores give it. The engine reads this
/// refusal as a race it lost and skips the child (S12).
#[must_use]
pub fn child_run_exists(step: StepId, item: ItemId) -> String {
    format!("subgraph step `{step}` already runs a child run for item `{item}`")
}

/// D11: `judge` and `handoff` are template roles (ANA-5 §4.6), not phase names — a project cannot
/// hold both a `judge` phase template and a `judge` judge template, because `prompt_template` is
/// `UNIQUE (project_id, name, version)`.
#[must_use]
pub fn reserved_phase_name(name: &str) -> String {
    format!("`{name}` is a reserved template name, not a phase name")
}

// ---- MOD-106 / MOD-145: the repo law (plan P4) ----

/// MOD-106: `is_primary: Some(false)` on the project's primary repo; a project with live repos
/// keeps exactly one primary, so another repo is promoted instead.
#[must_use]
pub fn primary_required(repo: &str) -> String {
    format!("`{repo}` is the primary repo: make another repo primary instead")
}

/// MOD-106: an edit or an archive of an archived repo.
#[must_use]
pub fn repo_archived(repo: &str) -> String {
    format!("`{repo}` is archived: register it again to use it")
}

/// MOD-106: [`WriteStore::archive_repo`]'s successor is not another live repo of the project.
#[must_use]
pub fn successor_not_live(successor: RepoId) -> String {
    format!("successor `{successor}` is not another live repo of this project")
}

/// MOD-106: [`WriteStore::archive_repo`] of a repo `runs` live runs hold in their scope.
#[must_use]
pub fn repo_in_use(repo: &str, runs: u64) -> String {
    let noun = if runs == 1 { "run" } else { "runs" };
    format!("`{repo}` is in the scope of {runs} live {noun}: let them finish or cancel them first")
}

/// MOD-145 P4: a folder written with a remote or a branch.
#[must_use]
pub fn folder_has_no_git_fields(repo: &str) -> String {
    format!("`{repo}` is a plain folder: it has no remote and no branch")
}

/// MOD-145 P4: a git repo written without a default branch.
#[must_use]
pub fn git_needs_branch(repo: &str) -> String {
    format!("`{repo}` is a git repo: it needs a default branch")
}

/// MOD-145 P4: a folder's `integrate` set to anything but `local`.
#[must_use]
pub fn folder_integrates_locally(repo: &str) -> String {
    format!("`{repo}` is a plain folder: it integrates locally only")
}

/// MOD-145 P4: [`WriteStore::create_repo`]'s kind check, before any read: a folder carries no
/// remote and no branch ([`folder_has_no_git_fields`]), a git repo a branch
/// ([`git_needs_branch`]). Both stores call it, so their sentences cannot drift.
#[must_use]
pub fn new_repo_refusal(new: &NewRepo) -> Option<String> {
    match new.vcs {
        Vcs::Folder if new.remote_url.is_some() || new.default_branch.is_some() => {
            Some(folder_has_no_git_fields(&new.name))
        }
        Vcs::Git if new.default_branch.is_none() => Some(git_needs_branch(&new.name)),
        Vcs::Git | Vcs::Folder => None,
    }
}

/// MOD-106 / MOD-145 P4: [`WriteStore::update_repo`]'s refusals of `patch` over `current`,
/// after the token check and before any write, in the contract's order.
#[must_use]
pub fn repo_patch_refusal(current: &Repo, patch: &RepoPatch) -> Option<String> {
    if !current.is_live() {
        return Some(repo_archived(&current.name));
    }
    if patch.is_primary == Some(false) && current.is_primary {
        return Some(primary_required(&current.name));
    }
    if current.vcs == Vcs::Folder {
        if patch.default_branch.is_some() || matches!(patch.remote_url, Some(Some(_))) {
            return Some(folder_has_no_git_fields(&current.name));
        }
        if matches!(patch.integrate, Some(Some(mode)) if mode != IntegrateMode::Local) {
            return Some(folder_integrates_locally(&current.name));
        }
    }
    None
}

/// MOD-145 P8: [`WriteStore::record_folder_sync`] with a negative count
/// (`chk_run_step_tree_files_changed`).
#[must_use]
pub fn files_changed_negative(files_changed: i32) -> String {
    format!("run_step_tree.files_changed {files_changed} is negative")
}

/// MOD-145 P8: [`WriteStore::record_folder_sync`] for a step with no `copy` row of the repo, or
/// a repo that is not a folder.
#[must_use]
pub fn no_folder_copy(step: StepId, repo: RepoId) -> String {
    format!("step `{step}` has no `copy` tree of repo `{repo}` to record a copy-back on")
}

/// MOD-145 F1 S-L4: [`WriteStore::set_isolation_path`] for a step with trees, whose path is
/// [`upsert_step_tree`](WriteStore::upsert_step_tree)'s to choose.
#[must_use]
pub fn step_has_trees(step: StepId) -> String {
    format!("step `{step}` has trees: its isolation_path is its primary tree's")
}

// ---- MOD-139: divided fan-out's records (plan D1, D4, D6) ----

/// MOD-139 D6: a phase named `<x>:plan` would collide with the planner node a `divide` phase
/// expands into ([`PLAN_SUFFIX`], MOD-138 D11).
#[must_use]
pub fn plan_suffix_phase_name(name: &str) -> String {
    format!("`{name}` ends in `{PLAN_SUFFIX}`, which names a divided phase's planner, not a phase")
}

/// MOD-139 D6: why `name` may not name a phase, or `None` when it may: a reserved template name
/// first ([`reserved_phase_name`]), then the planner suffix ([`plan_suffix_phase_name`]). Rule c of
/// `graph_body_shape_refusal` and both stores' `create_phase` / `update_phase` ask it. Resolve keeps
/// its own collision refusal (`expand_divide`), since a graph saved before 0029 may hold one.
#[must_use]
pub fn phase_name_refusal(name: &str) -> Option<String> {
    if TemplateRole::of_name(name) != TemplateRole::Phase {
        return Some(reserved_phase_name(name));
    }
    name.ends_with(PLAN_SUFFIX)
        .then(|| plan_suffix_phase_name(name))
}

/// MOD-139 D1, D4 (blueprint P-7): `chk_run_step_part` of `0029_divided_fanout.sql` and
/// `chk_run_step_stage` as `0033_memory_capture.sql` restated it, plus a `node_key` NUL Postgres
/// `text` cannot hold, in the one sentence both stores give; `None` when the row may be written.
/// Judged before any read. In order: a part names its parent step and its node key; a step is not
/// its own parent (the self-parent CHECK, MOD-139 M1 R1); a stage sits at -5..-1 (MOD-164 D3 added
/// -4, MOD-166 M2 D1 -5); a negative position is a stage's only; a stage's key is one of [`STAGE_KEYS`]; then the
/// NUL. As in the CHECK, nothing binds a key to its position.
#[must_use]
pub fn run_step_refusal(new: &NewRunStep) -> Option<String> {
    let stage = new.role == StepRole::Stage;
    if new.role == StepRole::Part && (new.parent_step_id.is_none() || new.node_key.is_none()) {
        return Some("a part step names its parent step and its node key".to_owned());
    }
    if new.parent_step_id == Some(new.id) {
        return Some("a step is not its own parent".to_owned());
    }
    if stage && !(-5..=-1).contains(&new.position) {
        return Some(format!(
            "a stage step sits at position -5, -4, -3, -2 or -1, not {}",
            new.position
        ));
    }
    if !stage && new.position < 0 {
        return Some(format!(
            "position {} is reserved for stage steps, not a {} step",
            new.position, new.role
        ));
    }
    if stage
        && !new
            .node_key
            .as_deref()
            .is_some_and(|key| STAGE_KEYS.contains(&key))
    {
        return Some(format!(
            "a stage step's node key is revalidate, capture, pick, prepare or collect, not {}",
            new.node_key
                .as_deref()
                .map_or_else(|| "none".to_owned(), |key| format!("`{key}`"))
        ));
    }
    new.node_key
        .as_deref()
        .is_some_and(|key| key.contains('\0'))
        .then(|| has_nul("run_step.node_key"))
}

/// MOD-139 D1, D4 (blueprint P-7): [`WriteStore::insert_run_plan`]'s input rules, judged before
/// any read, in the sentence both stores give: `chk_run_plan_revision`, the base-position CHECK,
/// then a NUL in `digest` (Postgres `text`, `22021`) or in any string or key of `body` (Postgres
/// `jsonb` refuses `\u0000`, `22P05`; probed).
#[must_use]
pub fn run_plan_refusal(plan: &NewRunPlan) -> Option<String> {
    if plan.revision < 0 {
        return Some(format!(
            "run_plan.revision must be 0 or more, not {}",
            plan.revision
        ));
    }
    if plan.base_position < 0 {
        return Some(format!(
            "run_plan.base_position must be 0 or more, not {}",
            plan.base_position
        ));
    }
    if plan.digest.contains('\0') {
        return Some(has_nul("run_plan.digest"));
    }
    json_has_nul(&plan.body).then(|| has_nul("run_plan.body"))
}

/// Whether any string or object key inside `value` holds U+0000.
pub(crate) fn json_has_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(json_has_nul),
        Value::Object(map) => map
            .iter()
            .any(|(key, item)| key.contains('\0') || json_has_nul(item)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// MOD-139 D4: `insert_run_plan`'s `planner_step_id` names no step of the plan's run (an unknown
/// step included).
#[must_use]
pub fn planner_not_in_run(step: StepId, run: RunId) -> String {
    format!("planner step {step} is not a step of run {run}")
}

/// MOD-139 D1, D4: `uq_run_plan_revision`.
#[must_use]
pub fn plan_revision_taken(run: RunId, revision: i32) -> String {
    format!("run {run} already has plan revision {revision}")
}

/// MOD-139 M2 D9 (blueprint §1.3): [`WriteStore::admit_plan`]'s shape refusal, judged before any
/// read, the first that applies: a `New` plan's [`run_plan_refusal`]; a `New` plan naming another
/// run or planner ([`admission_plan_mismatch`]); no part; `base_refs` not an object of strings; a
/// NUL in `base_refs`; then per part in order its [`run_step_refusal`], a role other than `part`
/// ([`step_not_a_part`]), another run ([`part_of_another_run`]) and another parent
/// ([`part_of_another_planner`]). `None` when the admission may be decided.
#[must_use]
pub fn plan_admission_refusal(admission: &PlanAdmission) -> Option<String> {
    if let PlanToAdmit::New(plan) = &admission.plan {
        if let Some(refusal) = run_plan_refusal(plan) {
            return Some(refusal);
        }
        if plan.run_id != admission.run_id || plan.planner_step_id != admission.planner_step_id {
            return Some(admission_plan_mismatch(plan.id));
        }
    }
    if admission.parts.is_empty() {
        return Some("an admission inserts at least one part step".to_owned());
    }
    if !admission
        .base_refs
        .as_object()
        .is_some_and(|refs| refs.values().all(Value::is_string))
    {
        return Some(
            "an admitted plan's base_refs is an object of repo ids to commit strings".to_owned(),
        );
    }
    if json_has_nul(&admission.base_refs) {
        return Some(has_nul("run_plan.base_refs"));
    }
    admission.parts.iter().find_map(|part| {
        if let Some(refusal) = run_step_refusal(part) {
            return Some(refusal);
        }
        if part.role != StepRole::Part {
            return Some(step_not_a_part(part.id, part.role));
        }
        if part.run_id != admission.run_id {
            return Some(part_of_another_run(part.id, admission.run_id));
        }
        (part.parent_step_id != Some(admission.planner_step_id))
            .then(|| part_of_another_planner(part.id, admission.planner_step_id))
    })
}

/// MOD-139 M2 D9 (blueprint P-1): a `New` plan whose run or planner is not its admission's.
#[must_use]
pub fn admission_plan_mismatch(plan: RunPlanId) -> String {
    format!("plan {plan} names another run or planner step than its admission")
}

/// MOD-139 M2 D9: an admission row whose role is not `part`.
#[must_use]
pub fn step_not_a_part(step: StepId, role: StepRole) -> String {
    format!("step {step} is a {role} step; an admission inserts part steps only")
}

/// MOD-139 M2 D9: an admission part row of another run.
#[must_use]
pub fn part_of_another_run(step: StepId, run: RunId) -> String {
    format!("part step {step} is not a step of run {run}")
}

/// MOD-139 M2 D9: an admission part row whose parent is not the planner.
#[must_use]
pub fn part_of_another_planner(step: StepId, planner: StepId) -> String {
    format!("part step {step} is not under planner step {planner}")
}

/// MOD-139 M2 D9: the admission's planner step is not `running`.
#[must_use]
pub fn planner_not_running(step: StepId, status: StepStatus) -> String {
    format!("planner step {step} is {status}; an admission needs it running")
}

/// MOD-139 M2 D9: a `Proposed` plan that is unknown, of another run or of another planner.
#[must_use]
pub fn plan_not_this_planners(plan: RunPlanId, planner: StepId) -> String {
    format!("plan {plan} is not a plan of planner step {planner}")
}

/// MOD-139 M2 D9: a `Proposed` plan whose status may not move to `admitted`.
#[must_use]
pub fn plan_not_proposed(plan: RunPlanId, status: PlanStatus) -> String {
    format!("plan {plan} is {status}; only a proposed plan is admitted")
}

/// MOD-139 M2 D9 (blueprint P-4): the planner already holds an admitted plan (the lowest such
/// revision named). Unreachable through the API: admission moves the planner to `done`.
#[must_use]
pub fn planner_already_admitted(planner: StepId, revision: i32) -> String {
    format!("planner step {planner} already admitted plan revision {revision}")
}

/// MOD-9 D4: a template name [`PromptTemplate::name_is_valid`] refuses, in the sentence both
/// stores give it.
#[must_use]
pub fn invalid_template_name(name: &str) -> String {
    format!(
        "prompt_template.name `{}` must be non-empty, single-line, trimmed and free of NUL",
        name.escape_debug()
    )
}

/// MOD-9 D17: the `NotFound` id of a `(project, name)` pair, so both stores spell it alike.
#[must_use]
pub fn prompt_template_key(project: ProjectId, name: &str) -> String {
    format!("{project}/{name}")
}

/// MOD-9 D4, D17: why a template may not be saved, or `None` when it may. The name rule first,
/// then a body with U+0000 (which `parse` accepts and Postgres `text` cannot hold), then [`parse`]
/// in the name's role; that last sentence is [`TemplateError`](crate::prompt::TemplateError)'s
/// `Display`.
#[must_use]
pub fn prompt_template_refusal(name: &str, body: &str) -> Option<String> {
    if !PromptTemplate::name_is_valid(name) {
        return Some(invalid_template_name(name));
    }
    if body.contains('\0') {
        return Some("prompt_template.body must not contain a NUL character".to_owned());
    }
    parse(TemplateRole::of_name(name), body)
        .err()
        .map(|err| err.to_string())
}

// ---- MOD-26: the persona writers' refusals (plan D3) live in `model::persona`, where the
// persona-file reader needs them too; re-exported so the store's refusal vocabulary is one list.
pub use crate::model::persona::{
    BLANK_PERSONA_BODY, MODEL_REFUSED, PersonaNotInSnapshot, RULE_MATCHES_EVERYTHING,
    allow_names_an_mcp_tool, invalid_persona_name, kind_not_narrowable, new_persona_refusal,
    not_a_tool_name, persona_patch_refusal, persona_refusal, rule_kind_unknown,
};

// ---- MOD-9 milestone 3: the skill writers' refusals (plan D71-D79, blueprint D88) -------------
//
// Every rule and sentence of the four skill writers lives here, so `MemStore` and `PgStore` only
// look facts up and refuse the same input with the same sentence (R-32).

/// MOD-41 plan D10: [`WriteStore::edit_box`]'s refusal of an
/// [`Executor::Other`](crate::model::Executor::Other), so the editor writes only the two values
/// this build knows.
pub const EXECUTOR_MUST_BE_KNOWN: &str = "executor must be tui or worker";

/// MOD-41 plan D10: [`WriteStore::edit_box`]'s refusal to write `executor` into a `box.settings`
/// blob that is not a JSON object (Postgres' `jsonb_set` errors on a scalar or an array).
pub const BOX_SETTINGS_NOT_AN_OBJECT: &str = "box.settings is not a JSON object";

/// The refusal every writer of `project.settings` gives a blob that is not a JSON object (D7;
/// MOD-12 M2 review R1 L2): the merges of [`WriteStore::set_setting`]'s project rung and
/// [`WriteStore::set_queue_setting`], and `MemStore`'s removals.
///
/// One sentence rather than two: a key cannot be merged into a scalar or removed from one, and
/// what stops both is the same fact — the document is not a document. Shared with `PgStore`,
/// whose `settings || jsonb_build_object(..)` would otherwise turn a scalar or an array into an
/// array and answer `Applied` with a key nothing reads.
#[must_use]
pub fn project_settings_not_an_object(id: ProjectId, key: impl core::fmt::Display) -> String {
    format!("project.settings of `{id}` is not a JSON object, so `{key}` cannot be changed in it")
}

/// MOD-51 D2: [`WriteStore::set_box_probe_spec`]'s refusal of an overlay that is not a JSON
/// object. The probe would ignore one too; the store refuses it without the probe's help.
pub const BOX_PROBE_SPEC_NOT_AN_OBJECT: &str = "box_probe_spec is not a JSON object";

/// MOD-51 D2: [`WriteStore::set_box_probe_spec`]'s refusal of a clear with no token: a delete is
/// a compare-and-set on the row it deletes, and "expect no row" has nothing to delete.
pub const BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN: &str =
    "box_probe_spec clear needs the updated_at of the row it clears";

/// MOD-9 D71: a name [`validate_name`] refuses.
#[must_use]
pub fn invalid_skill_name(name: &str) -> String {
    format!(
        "skill.name `{}` must be 1-64 of a-z, 0-9 and single inner hyphens",
        name.escape_debug()
    )
}

/// MOD-9 D77 (OQ-20): a blank body renders an empty `<skill>` block that costs tokens and says
/// nothing.
pub const BLANK_SKILL_BODY: &str = "a skill needs text";

/// A `text` column Postgres cannot hold (`22021`), refused by rule on both stores.
#[must_use]
pub fn has_nul(column: &str) -> String {
    format!("{column} must not contain a NUL character")
}

/// D77: why a body may not be stored — blank first, then a NUL (`skill_version.body`).
#[must_use]
pub fn skill_body_refusal(body: &str) -> Option<String> {
    if body.trim().is_empty() {
        return Some(BLANK_SKILL_BODY.to_owned());
    }
    body.contains('\0').then(|| has_nul("skill_version.body"))
}

/// D71, D77: `create_skill`'s input, in order: name, description NUL (`skill.description`), body.
#[must_use]
pub fn new_skill_refusal(name: &str, description: &str, body: &str) -> Option<String> {
    if !validate_name(name) {
        return Some(invalid_skill_name(name));
    }
    if description.contains('\0') {
        return Some(has_nul("skill.description"));
    }
    skill_body_refusal(body)
}

/// D76: `update_skill`'s input: the name (if any), then the description's NUL (if any).
#[must_use]
pub fn skill_patch_refusal(patch: &SkillPatch) -> Option<String> {
    if let Some(name) = &patch.name
        && !validate_name(name)
    {
        return Some(invalid_skill_name(name));
    }
    patch
        .description
        .as_deref()
        .is_some_and(|description| description.contains('\0'))
        .then(|| has_nul("skill.description"))
}

/// The `NotFound` id of a missing version: `"{skill}/v{version}"`.
#[must_use]
pub fn skill_version_key(skill: SkillId, version: i32) -> String {
    format!("{skill}/v{version}")
}

/// Where [`WriteStore::skill_bindings`] lists from (MOD-127 D6): the rows one scope owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindingHome {
    /// The global rows: no workspace, project, item kind or phase.
    Global,
    /// One workspace's rows.
    Workspace(WorkspaceId),
    /// One project's rows at its project, item-kind and phase levels.
    Project(ProjectId),
}

impl BindingHome {
    /// Whether `row` is listed at this home.
    #[must_use]
    pub fn lists(self, row: &Binding) -> bool {
        match self {
            Self::Global => BindingKey::of(row).level() == BindingLevel::Global,
            Self::Workspace(id) => row.workspace_id == Some(id),
            Self::Project(id) => row.project_id == Some(id),
        }
    }
}

/// MOD-127 D2: a workspace key beside another scope key.
#[must_use]
pub fn workspace_attachment_is_alone(workspace: WorkspaceId) -> String {
    format!(
        "a workspace attachment takes no other scope: workspace {workspace} was given a project, \
         item kind or phase"
    )
}

/// MOD-127 D2: an item-kind key with no project (item kinds are per project).
#[must_use]
pub fn item_kind_attachment_needs_a_project(item_kind: ItemKindId) -> String {
    format!("an item-kind attachment needs its project: item_kind {item_kind} was given none")
}

/// MOD-127 D2: an item-kind key beside a phase key.
#[must_use]
pub fn item_kind_and_phase_exclude_each_other(item_kind: ItemKindId, phase: PhaseId) -> String {
    format!(
        "an attachment names an item kind or a phase, not both: item_kind {item_kind} and \
         step_graph_phase {phase} were given"
    )
}

/// MOD-127 D2: the item kind belongs to another project.
#[must_use]
pub fn item_kind_not_in_project(item_kind: ItemKindId, project: ProjectId) -> String {
    format!("item_kind {item_kind} is not in project {project}")
}

/// D78: a phase key with no project.
#[must_use]
pub fn phase_attachment_needs_a_project(phase: PhaseId) -> String {
    format!("a phase attachment needs its project: step_graph_phase {phase} was given none")
}

/// D78: the phase's graph belongs to another project (the shape `graph_not_in_project` had,
/// before MOD-138 D12 widened that rule into [`graph_not_usable`]).
#[must_use]
pub fn phase_not_in_project(phase: PhaseId, project: ProjectId) -> String {
    format!("step_graph_phase {phase} is not in project {project}")
}

/// D78: a pin to a version the skill does not have.
#[must_use]
pub fn pin_names_no_version(skill: &str, version: i32) -> String {
    format!("toolbox_binding.pinned_version `{version}` names no version of skill `{skill}`")
}

/// D78: `position < 0`.
#[must_use]
pub fn negative_position(position: i32) -> String {
    format!("toolbox_binding.position `{position}` must be 0 or more")
}

/// D78: a qualified glob on a global row.
#[must_use]
pub fn global_glob_names_a_repo(glob: &str, repo: &str) -> String {
    format!("glob `{glob}` names repo `{repo}`, but a global attachment belongs to no project")
}

/// MOD-127 D7: a qualified glob on a workspace row.
#[must_use]
pub fn workspace_glob_names_a_repo(glob: &str, repo: &str) -> String {
    format!("glob `{glob}` names repo `{repo}`, but a workspace attachment belongs to no project")
}

/// D79 (OQ-18), verbatim.
#[must_use]
pub fn glob_names_unknown_repo(glob: &str, repo: &str, project_slug: &str) -> String {
    format!("glob `{glob}` names repo `{repo}`, which project `{project_slug}` does not have")
}

/// D78: `activation = glob` with no effective glob (the DB's glob-needs-globs check backs it).
pub const GLOB_NEEDS_GLOBS: &str =
    "an attachment with activation `glob` needs at least one glob or language";

/// MOD-127 M2 D4: an `mcp_server` attachment has no versions, so nothing to pin.
pub const MCP_BINDING_HAS_NO_VERSIONS: &str =
    "an mcp_server attachment has no versions, so it cannot be pinned";

/// MOD-127 M2 D4: an `mcp_server` attachment is `always` or `off`.
pub const MCP_BINDING_NEVER_GLOBS: &str =
    "an mcp_server attachment is `always` or `off`: there is no path to match a glob against";

/// MOD-127 M2 D4: an `mcp_server` attachment carries no globs or languages.
pub const MCP_BINDING_HAS_NO_GLOBS: &str = "an mcp_server attachment takes no globs or languages";

/// `a` or `an` before a kind's column spelling, as English reads it aloud.
const fn kind_article(kind: BindingKind) -> &'static str {
    match kind {
        BindingKind::Skill | BindingKind::Command => "a",
        BindingKind::McpServer | BindingKind::EnvPreset => "an",
    }
}

/// MOD-127 M3 D5: an attachment of a kind without versions (every kind but `skill`) has nothing
/// to pin. For `mcp_server` it is [`MCP_BINDING_HAS_NO_VERSIONS`].
#[must_use]
pub fn binding_has_no_versions(kind: BindingKind) -> String {
    format!(
        "{} {} attachment has no versions, so it cannot be pinned",
        kind_article(kind),
        kind.as_str()
    )
}

/// MOD-127 M3 D5: an attachment of a kind without paths is `always` or `off`. For `mcp_server` it
/// is [`MCP_BINDING_NEVER_GLOBS`].
#[must_use]
pub fn binding_never_globs(kind: BindingKind) -> String {
    format!(
        "{} {} attachment is `always` or `off`: there is no path to match a glob against",
        kind_article(kind),
        kind.as_str()
    )
}

/// MOD-127 M3 D5: an attachment of a kind without paths carries no globs or languages. For
/// `mcp_server` it is [`MCP_BINDING_HAS_NO_GLOBS`].
#[must_use]
pub fn binding_has_no_globs(kind: BindingKind) -> String {
    format!(
        "{} {} attachment takes no globs or languages",
        kind_article(kind),
        kind.as_str()
    )
}

/// What a store looked up before [`check_attachment`] (D88): the facts the rule needs, so the
/// rule itself is pure and has one definition.
#[derive(Debug, Clone, Copy)]
pub struct BindingFacts<'a> {
    /// The key being written.
    pub key: BindingKey,
    /// The project owning `key.phase`'s graph (`None` when `key.phase` is `None`).
    pub phase_project: Option<ProjectId>,
    /// Whether `key.workspace` names a workspace (`true` when `key.workspace` is `None`). Defence
    /// in depth: both stores answer `NotFound` for an unknown workspace before they build the
    /// facts, so a store never passes `false`; the refusal here keeps the rule total on its own.
    pub workspace_exists: bool,
    /// The project owning `key.item_kind` (`None` when `key.item_kind` is `None` or names no kind).
    pub kind_project: Option<ProjectId>,
    /// `skill.name`, for the pin sentence.
    pub skill_name: &'a str,
    /// Every version number the skill has.
    pub versions: &'a [i32],
    /// `key.project`'s repo names (empty for a global key).
    pub repos: &'a [String],
    /// `key.project`'s slug (empty for a global key), for D79's sentence.
    pub project_slug: &'a str,
    /// Whether `key.target` names a stored row. Defence in depth, like `workspace_exists`: both
    /// stores answer `NotFound` for an unknown target of any kind before they build the facts, so a
    /// store never passes `false`; the refusal keeps the rule total on its own (`ref_id` has no
    /// foreign key, M1 D3).
    pub target_exists: bool,
}

/// The columns [`check_attachment`] derives: what is stored beside the attachment's own three.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAttachment {
    /// `canonical_globs(attachment.globs, attachment.languages)`.
    pub globs: Vec<String>,
    /// `skill_language::normalise(attachment.languages)`.
    pub languages: Vec<String>,
}

/// [`check_attachment`]'s first refusals, in its order: a workspace beside another key, then a
/// workspace that does not exist, then an item kind without a project, then an item kind with a
/// phase. Pure over `facts`, so it can stand ahead of the facts' project checks.
fn check_key_shape(facts: &BindingFacts<'_>) -> core::result::Result<(), String> {
    let key = facts.key;
    if let Some(workspace) = key.workspace {
        if key.project.is_some() || key.item_kind.is_some() || key.phase.is_some() {
            return Err(workspace_attachment_is_alone(workspace));
        }
        if !facts.workspace_exists {
            return Err(references_no_row(
                "toolbox_binding.workspace_id",
                workspace,
                "workspace",
            ));
        }
    }
    if let Some(item_kind) = key.item_kind {
        if key.project.is_none() {
            return Err(item_kind_attachment_needs_a_project(item_kind));
        }
        if let Some(phase) = key.phase {
            return Err(item_kind_and_phase_exclude_each_other(item_kind, phase));
        }
    }
    Ok(())
}

/// D78's `Constraint` chain, in order, first refusal wins (MOD-127 D2 and D7 added 0 to 2 and the
/// workspace sentence of 6):
/// 0. the key's shape: a workspace beside another key → [`workspace_attachment_is_alone`]; an item
///    kind without a project → [`item_kind_attachment_needs_a_project`]; an item kind with a phase
///    → [`item_kind_and_phase_exclude_each_other`];
/// 1. `key.phase` without `key.project` → [`phase_attachment_needs_a_project`];
///    then a workspace that does not exist → [`references_no_row`];
/// 2. `kind_project != key.project` → [`item_kind_not_in_project`], then
///    `phase_project != key.project` → [`phase_not_in_project`];
/// 3. `pinned_version: Some(n)` not in `versions` → [`pin_names_no_version`];
/// 4. `position < 0` → [`negative_position`];
/// 5. [`canonical_globs`] → the
///    [`GlobError`](crate::model::GlobError)'s `Display` (languages, then globs);
/// 6. per canonical glob with a qualifier: global key → [`global_glob_names_a_repo`]; workspace key
///    → [`workspace_glob_names_a_repo`]; repo not in `repos` → [`glob_names_unknown_repo`];
/// 7. `Glob` with no canonical glob → [`GLOB_NEEDS_GLOBS`].
///
/// Every target but a skill (`mcp_server`, MOD-127 M2 D4; `command` and `env_preset`, M3 D5) takes
/// rules 0 to 2, then its own chain in place of 3 to 7: a target that does not exist →
/// [`references_no_row`] naming the kind's table; a pin → [`binding_has_no_versions`]; `Glob`
/// activation → [`binding_never_globs`]; globs or languages → [`binding_has_no_globs`];
/// `position < 0` → [`negative_position`]. Nothing is stored beside the attachment.
///
/// # Errors
/// The sentence.
pub fn check_attachment(
    facts: &BindingFacts<'_>,
    attachment: &Attachment,
) -> core::result::Result<StoredAttachment, String> {
    let key = facts.key;
    check_key_shape(facts)?;
    // `check_key_shape` has refused an item kind without a project, so both are `Some` or neither.
    if let (Some(item_kind), Some(project)) = (key.item_kind, key.project)
        && facts.kind_project != Some(project)
    {
        return Err(item_kind_not_in_project(item_kind, project));
    }
    if let Some(phase) = key.phase {
        let Some(project) = key.project else {
            return Err(phase_attachment_needs_a_project(phase));
        };
        if facts.phase_project != Some(project) {
            return Err(phase_not_in_project(phase, project));
        }
    }
    if key.target.kind() != BindingKind::Skill {
        return check_entry_attachment(facts, key.target, attachment);
    }
    if let Some(pin) = attachment.pinned_version
        && !facts.versions.contains(&pin)
    {
        return Err(pin_names_no_version(facts.skill_name, pin));
    }
    if attachment.position < 0 {
        return Err(negative_position(attachment.position));
    }
    let globs =
        canonical_globs(&attachment.globs, &attachment.languages).map_err(|err| err.to_string())?;
    for glob in &globs {
        let parsed = SkillGlob::parse(glob).map_err(|err| err.to_string())?;
        let Some(repo) = parsed.repo else {
            continue;
        };
        if key.project.is_none() {
            return Err(if key.workspace.is_some() {
                workspace_glob_names_a_repo(glob, &repo)
            } else {
                global_glob_names_a_repo(glob, &repo)
            });
        }
        if !facts.repos.contains(&repo) {
            return Err(glob_names_unknown_repo(glob, &repo, facts.project_slug));
        }
    }
    if attachment.activation == Activation::Glob && globs.is_empty() {
        return Err(GLOB_NEEDS_GLOBS.to_owned());
    }
    Ok(StoredAttachment {
        globs,
        languages: skill_language::normalise(&attachment.languages),
    })
}

/// [`check_attachment`]'s rules for every target but a skill (MOD-127 M2 D4, M3 D5), after the
/// key shape.
fn check_entry_attachment(
    facts: &BindingFacts<'_>,
    target: BindingRef,
    attachment: &Attachment,
) -> core::result::Result<StoredAttachment, String> {
    let kind = target.kind();
    if !facts.target_exists {
        return Err(references_no_row(
            "toolbox_binding.ref_id",
            target.as_uuid(),
            kind.as_str(),
        ));
    }
    if attachment.pinned_version.is_some() {
        return Err(binding_has_no_versions(kind));
    }
    if attachment.activation == Activation::Glob {
        return Err(binding_never_globs(kind));
    }
    if !attachment.globs.is_empty() || !attachment.languages.is_empty() {
        return Err(binding_has_no_globs(kind));
    }
    if attachment.position < 0 {
        return Err(negative_position(attachment.position));
    }
    Ok(StoredAttachment {
        globs: Vec::new(),
        languages: Vec::new(),
    })
}

/// D6: the holder count, in the sentence the refusal carries.
///
/// The `item.kind_id` FK would refuse the delete on Postgres anyway (`0001_init.sql:313`, no
/// cascade), but with a constraint name where the PRD asks for "names what holds it".
#[must_use]
pub fn item_kind_is_held(prefix: &str, items: u64) -> String {
    format!("item_kind {prefix} is held by {items} items")
}

/// How many phases [`persona_is_bound`] names before it counts the rest.
const BOUND_PHASES_NAMED: usize = 5;

/// MOD-26 milestone 2 D14 (I-9): `delete_persona`'s refusal while phases bind the persona. Each
/// holder is `(owner, graph name, phase name)`, named `` `<owner>/<graph>/<phase>` ``: a persona
/// is global and a graph name is unique only per scope; the owner is the project slug,
/// `workspace:<slug>` or `library` (MOD-137 D3, blueprint F8). Sorted by
/// the triple's bytes and deduplicated **here**, so both stores word it the same whatever order
/// they read in; at most five, then "and n more".
#[must_use]
pub fn persona_is_bound(name: &str, holders: &[(String, String, String)]) -> String {
    let mut holders: Vec<&(String, String, String)> = holders.iter().collect();
    holders.sort_unstable();
    holders.dedup();
    let named: Vec<String> = holders
        .iter()
        .take(BOUND_PHASES_NAMED)
        .map(|(project, graph, phase)| {
            format!("`{}`", format!("{project}/{graph}/{phase}").escape_debug())
        })
        .collect();
    let more = holders.len().saturating_sub(BOUND_PHASES_NAMED);
    let more = if more == 0 {
        String::new()
    } else {
        format!(" and {more} more")
    };
    let (noun, them) = if holders.len() == 1 {
        ("phase", "it")
    } else {
        ("phases", "them")
    };
    format!(
        "persona `{}` is bound to {} {noun} ({}{more}); clear {them} in Settings \u{203a} Kinds \
         first",
        name.escape_debug(),
        holders.len(),
        named.join(", ")
    )
}

// ---- MOD-4: the refusals of ANA-2 §8's writers ------------------------------------------------
//
// Same reason as the five above: a rule the schema cannot express is spelled once here, so
// `MemStore` and `PgStore` refuse the same input with the same sentence. The FK refusals reuse
// `references_no_row`, which is the sentence `MemStore` already gave `run.project_id` and
// `session_event.run_step_id` before this milestone gave it a name.

/// The longest lease TTL a store accepts: 365 days, the bound `htui-orch`'s `LeaseTimes::from_app`
/// already clamps `lease_ttl_seconds` to, so `now + ttl` never overflows an instant and the µs
/// count Postgres multiplies stays below 2^53, where a `float8` product is exact (MOD-40 blueprint
/// P-13, B27).
pub const MAX_LEASE_TTL: TimeDelta = TimeDelta::seconds(365 * 24 * 60 * 60);

/// MOD-40 plan D10 (blueprint B27): a lease TTL as the whole microseconds both stores add to their
/// own clock, or the one refusal both give.
///
/// Sub-microsecond parts are dropped (`TIMESTAMPTZ` has none), so Postgres, which binds the
/// count, and `MemStore`, which adds `TimeDelta::microseconds(count)`, add the same span.
///
/// # Errors
/// [`StoreError::Constraint`](crate::store::StoreError::Constraint) naming the TTL when it is
/// negative or longer than [`MAX_LEASE_TTL`]. Checked before any row is read, so an out-of-range
/// TTL on an unknown run is this refusal, not `NotFound`.
pub fn lease_ttl_micros(ttl: TimeDelta) -> Result<i64> {
    match ttl.num_microseconds() {
        Some(micros) if ttl >= TimeDelta::zero() && ttl <= MAX_LEASE_TTL => Ok(micros),
        _ => Err(crate::store::StoreError::Constraint(format!(
            "lease ttl {ttl} is outside 0 ..= {MAX_LEASE_TTL}"
        ))),
    }
}

/// A foreign key that names no row, in the sentence both stores give it.
#[must_use]
pub fn references_no_row(column: &str, id: impl std::fmt::Display, table: &str) -> String {
    format!("{column} `{id}` references no {table}")
}

/// MOD-12 D2, D7 (H-6): `create_run` refuses to admit a run under a batch that has closed, in
/// the sentence both stores give it.
#[must_use]
pub fn batch_is_closed(batch: crate::model::BatchId) -> String {
    format!("queue_batch `{batch}` is closed: no run joins it")
}

/// A client-minted id that is already stored: Postgres's duplicate key, in words.
#[must_use]
pub fn already_exists(entity: &str, id: impl std::fmt::Display) -> String {
    format!("{entity} `{id}` already exists")
}

/// `UNIQUE (run_id, position, attempt, fanout_index)` (§5.8), in words.
#[must_use]
pub fn step_slot_is_taken(run: RunId, position: i32, attempt: i32, fanout_index: i32) -> String {
    format!("run {run} already has a step at ({position}, {attempt}, {fanout_index})")
}

/// `R-TUI-9`: close-out is refused while any run of the item is still active, and the refusal
/// names the run that is in the way rather than saying only that one is.
#[must_use]
pub fn item_has_a_live_run(item: ItemId, run: RunId, status: RunStatus) -> String {
    format!("item {item} has a live run {run} (`{status}`)")
}

/// `R-TUI-9`: the document close-out writes is the item's summary, not any other kind.
#[must_use]
pub fn close_out_needs_a_summary(kind: &str) -> String {
    format!("close_out writes a `summary` document, not a `{kind}`")
}

/// `R-TUI-9`: the summary must name the item being closed.
#[must_use]
pub fn summary_names_another_item(item: ItemId, named: ItemId) -> String {
    format!("the summary of {item} cannot name item {named}")
}

// ---- MOD-137: the step graph v2 refusals (plan D3, D6-D8, D10; blueprint §1.5) ---------------
//
// Same reason as MOD-4's: both stores decide these before any write, so `MemStore` and `PgStore`
// refuse the same input with the same sentence (blueprint F6).

/// `uq_step_graph_{project,workspace,library}_name` (MOD-137 D3), in words.
#[must_use]
pub fn graph_name_is_taken(name: &str, scope: GraphScope) -> String {
    format!("step_graph.name `{name}` is taken in {scope}")
}

/// `ck_step_graph_override_in_project` (MOD-137 D3), in words.
#[must_use]
pub fn override_outside_project(scope: GraphScope) -> String {
    format!("an override graph is a per-item clone and belongs to a project, not {scope}")
}

/// A row of a graph write that names another graph than the one written (MOD-137 D10).
#[must_use]
pub fn row_names_another_graph(
    column: &str,
    row: impl std::fmt::Display,
    graph: StepGraphId,
) -> String {
    format!("{column} `{row}` is not the graph being written (`{graph}`)")
}

/// `uq_step_graph_phase_position`, in words.
#[must_use]
pub fn phase_position_is_taken(position: i32, graph: StepGraphId) -> String {
    format!("step_graph_phase.position {position} is taken in graph `{graph}`")
}

/// `uq_step_graph_phase_name`, in words.
#[must_use]
pub fn phase_name_is_taken(name: &str, graph: StepGraphId) -> String {
    format!("step_graph_phase.name `{name}` is taken in graph `{graph}`")
}

/// `uq_phase_part_key` (MOD-137 D8), in words.
#[must_use]
pub fn phase_part_key_is_taken(key: &str, phase: PhaseId) -> String {
    format!("phase_part.key `{key}` is taken in phase `{phase}`")
}

/// `fk_step_graph_edge_{from,to}` (MOD-137 D6), in words.
#[must_use]
pub fn edge_endpoint_outside_graph(column: &str, phase: PhaseId, graph: StepGraphId) -> String {
    format!("step_graph_edge.{column} `{phase}` references no step_graph_phase in graph `{graph}`")
}

/// `ck_step_graph_edge_not_self` (MOD-137 D6), in words.
#[must_use]
pub fn edge_loops_to_itself(edge: EdgeId) -> String {
    format!("step_graph_edge `{edge}` runs from a phase to itself")
}

/// `ck_step_graph_edge_predicate` (MOD-137 D6), in words.
#[must_use]
pub fn edge_predicate_mismatch(edge: EdgeId, kind: EdgeKind) -> String {
    if kind.takes_predicate() {
        format!("step_graph_edge `{edge}` is `{kind}` and carries no predicate")
    } else {
        format!("step_graph_edge `{edge}` is `{kind}` and carries a predicate; only `if` does")
    }
}

/// `ck_step_graph_edge_loop_limit` (MOD-137 D6), in words.
#[must_use]
pub fn edge_loop_limit_negative(edge: EdgeId, limit: i32) -> String {
    format!("step_graph_edge `{edge}` has loop_limit {limit}; a loop limit is 0 or more")
}

/// `ck_step_graph_edge_loop_limit_required` (MOD-137 D6), in words.
#[must_use]
pub fn edge_needs_loop_limit(edge: EdgeId, kind: EdgeKind) -> String {
    format!("step_graph_edge `{edge}` is `{kind}` and carries no loop_limit")
}

/// `uq_step_graph_edge` (MOD-137 D6), in words.
#[must_use]
pub fn edge_is_taken(from: PhaseId, to: PhaseId, kind: EdgeKind, graph: StepGraphId) -> String {
    format!("step_graph_edge ({from}, {to}, `{kind}`) is taken in graph `{graph}`")
}

/// MOD-137 D6: a palette node has no edges (a store check, not a CHECK).
#[must_use]
pub fn palette_phase_has_edges(phase: &str, edge: EdgeId) -> String {
    format!("palette phase `{phase}` has step_graph_edge `{edge}`; a palette node has no edges")
}

/// `ck_phase_split_fan_out` (MOD-137 D7), in words.
#[must_use]
pub fn split_fan_out_mismatch(phase: &str, split: Split, fan_out: i32) -> String {
    format!(
        "phase `{phase}` is split `{split}` with fan_out {fan_out}; `compete` is exactly fan_out > 1"
    )
}

/// `ck_phase_divide_columns` (MOD-137 D7), in words.
#[must_use]
pub fn divide_columns_off_divide(phase: &str, split: Split) -> String {
    format!(
        "phase `{phase}` is split `{split}`; planner_*, integrate_* and max_parts belong to a \
         `divide` phase"
    )
}

/// `ck_phase_max_parts` (MOD-137 D7), in words.
#[must_use]
pub fn max_parts_below_one(phase: &str, max_parts: i32) -> String {
    format!("phase `{phase}` has max_parts {max_parts}; a divide phase takes at least 1")
}

/// 0001's `step_graph_phase.fan_out` CHECK (`fan_out >= 1`), in words.
#[must_use]
pub fn fan_out_below_one(phase: &str, fan_out: i32) -> String {
    format!("phase `{phase}` has fan_out {fan_out}; a phase runs at least 1 candidate")
}

/// 0001's `step_graph_phase.retry_limit` CHECK (`retry_limit >= 0`), in words.
#[must_use]
pub fn retry_limit_negative(phase: &str, retry_limit: i32) -> String {
    format!("phase `{phase}` has retry_limit {retry_limit}; a retry limit is 0 or more")
}

/// MOD-137 review R1 B-L2: a node's `token_budget` the `Phase` rung of
/// [`WriteStore::set_setting`] would refuse (below 1), in the very sentence that rung gives it
/// ([`validate`]'s range refusal), so `create_phase` and `replace_graph` cannot store a budget the
/// settings editor could never write. `None` when the budget is accepted.
#[must_use]
pub fn phase_token_budget_refusal(budget: i32) -> Option<String> {
    validate(
        SettingKey::TokenBudget,
        Rungs::PHASE,
        &Value::from(budget),
        None,
    )
    .err()
}

/// 0003's `ck_phase_judge_model` (MOD-141 M2 D2), in words.
#[must_use]
pub fn judge_model_without_agent(phase: &str) -> String {
    format!(
        "phase `{phase}` has a judge_model and no judge_agent_id; a judge model needs its judge \
         agent"
    )
}

/// 0003's `step_graph_phase.deadline_seconds` CHECK (`deadline_seconds > 0`, MOD-141 M2 D2), in
/// words.
#[must_use]
pub fn deadline_below_one(phase: &str, seconds: i32) -> String {
    format!("phase `{phase}` has deadline_seconds {seconds}; a step deadline is at least 1 second")
}

/// `ck_phase_subgraph_pair` (MOD-143 S6), in words: a subgraph node names its graph and its
/// source together.
#[must_use]
pub fn subgraph_half_set(node: &str) -> String {
    format!(
        "phase `{node}` sets only one of subgraph_graph_id and subgraph_source; a subgraph node \
         sets both"
    )
}

/// `ck_phase_subgraph_split` (MOD-143 S6), in words: a subgraph node is split `none` and never a
/// palette node.
#[must_use]
pub fn subgraph_with_split(node: &str, split: Split) -> String {
    format!(
        "subgraph node `{node}` (split `{split}`) splits or is a palette node; a subgraph node runs \
         with split `none` and is never a palette node"
    )
}

/// `ck_phase_subgraph_not_self` (MOD-143 S6), in words.
#[must_use]
pub fn subgraph_names_its_own_graph(node: &str) -> String {
    format!("subgraph node `{node}` names its own graph; a subgraph node runs another graph")
}

/// MOD-143 S6: a subgraph node names an override graph, a per-item clone that is no graph of a
/// scope (a store check, not a CHECK).
#[must_use]
pub fn subgraph_graph_is_override(node: &str, graph: StepGraphId) -> String {
    format!(
        "subgraph node `{node}` names override graph `{graph}`; an override graph is a per-item \
         clone and runs no subgraph"
    )
}

/// MOD-143 S6: a subgraph node names a graph its own graph's scope cannot reach: a project graph
/// reaches its project's, its workspaces' and the library's graphs, a workspace graph its own
/// workspace's and the library's, and a library graph the library's.
#[must_use]
pub fn subgraph_graph_out_of_scope(node: &str, graph: StepGraphId) -> String {
    format!(
        "subgraph node `{node}` names step_graph `{graph}`, which its graph's scope cannot reach"
    )
}

/// MOD-137 D8: only a `divide` node has `phase_part` rows (a store check, not a CHECK).
#[must_use]
pub fn parts_off_divide(phase: &str, split: Split) -> String {
    format!("phase `{phase}` is split `{split}`; only a `divide` phase has parts")
}

// ---- MOD-138: the snapshot v2 walk refusals (plan D9; blueprint §1.6) ----

/// MOD-138 D9 (W1/W2): the forward edges (`next`, `if` and every `asks_you` that is not a back
/// edge) hold a cycle; `path` is the cycle by phase name, its first name repeated at the end.
#[must_use]
pub fn forward_edges_form_a_cycle(path: &[&str], graph: StepGraphId) -> String {
    let path = path
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(" → ");
    format!(
        "phases {path} form a cycle of forward edges in graph `{graph}`; only a \
         `changes_requested`, `fails` or back `asks_you` edge may close a loop"
    )
}

/// MOD-138 D9 (W3): a `changes_requested` or `fails` edge whose target does not reach its
/// source over the forward edges.
#[must_use]
pub fn loop_edge_runs_forward(kind: EdgeKind, from: &str, to: &str, graph: StepGraphId) -> String {
    format!(
        "the `{kind}` edge from `{from}` to `{to}` in graph `{graph}` runs forward: `{to}` does \
         not reach `{from}` over forward edges, and a `{kind}` edge always loops back"
    )
}

/// MOD-138 M3 D8 (W5, Q-3): node `phase` has two or more outgoing `asks_you` edges and at least
/// one of them is a back edge (forward plus back, or back plus back). One answer cannot take every
/// edge: the back edge loops and retires the node, so the other is never taken. Refused for good,
/// at save and at resolve; the author splits the node.
#[must_use]
pub fn back_asks_you_beside_another_asks_you(phase: &str, graph: StepGraphId) -> String {
    format!(
        "phase `{phase}` in graph `{graph}` has a back `asks_you` edge beside another `asks_you` \
         edge; one answer cannot take both, so a back `asks_you` edge must be its node's only \
         `asks_you` edge: split the node"
    )
}

/// MOD-138 A3 (D12): `delete_workspace` would cascade a graph that a kind (`holder` =
/// `item_kind PREFIX`) or an item (`item KEY`) of project `project` (its slug) names; neither
/// reference cascades, so the delete is refused before it writes anything.
#[must_use]
pub fn workspace_graph_is_held(graph: &str, holder: &str, project: &str) -> String {
    format!(
        "step_graph `{graph}` of this workspace is held by {holder} of project `{project}`; point \
         it at another graph before deleting the workspace"
    )
}

/// MOD-143 S6: `delete_workspace` would delete a graph that a subgraph node of graph `holder`
/// names, where `owner` is the holder graph's own scope (`project <slug>`, `workspace <slug>` or
/// `library`); `fk_step_graph_phase_subgraph` does not cascade, so the delete is refused before it
/// writes anything.
#[must_use]
pub fn workspace_graph_is_held_by_graph(graph: &str, holder: &str, owner: &str) -> String {
    format!(
        "step_graph `{graph}` of this workspace is run by a subgraph node of step_graph `{holder}` \
         of {owner}; point the node at another graph before deleting the workspace"
    )
}

// ---- MOD-147 M1: the workspace scope row's refusals (plan D3, D4; amendments A1, A2) ----

/// MOD-147 D3: a user project's slug may not start with `@`.
#[must_use]
pub fn project_slug_is_reserved(slug: &str) -> String {
    format!("project.slug `{slug}` starts with `@`, which is reserved for a workspace's scope row")
}

/// MOD-147 D3: [`project_slug_is_reserved`] when `slug` starts with `@`, else `None`. Both stores
/// judge it before any read, on create and on a slug patch, so they refuse in the same words.
#[must_use]
pub fn project_slug_refusal(slug: &str) -> Option<String> {
    crate::seed::is_scope_row_slug(slug).then(|| project_slug_is_reserved(slug))
}

/// MOD-147 D3: a slug patch on a scope row, in both stores' words (R1 L7: Postgres reads the row
/// first; its `chk_project_scope_slug` is only the backstop).
#[must_use]
pub fn scope_row_slug_is_fixed(slug: &str) -> String {
    format!(
        "project `{slug}` is a workspace's scope row; its slug follows the workspace's, so rename \
         the workspace"
    )
}

/// MOD-147 D4: `upsert_workspace_project` on a scope row.
#[must_use]
pub fn scope_row_joins_no_workspace(slug: &str) -> String {
    format!("project `{slug}` is a workspace's own scope row and joins no workspace")
}

/// MOD-136 S3: a coordinator turn names a workspace's scope row (`slug`, `@platform`) as a
/// `Project` owner. A workspace's coordinator is the workspace's, owned through the `Workspace`
/// variant.
#[must_use]
pub fn coordinator_owner_is_a_scope_row(slug: &str) -> String {
    format!("`{slug}` is a workspace's scope row: its coordinator is the workspace's")
}

/// MOD-136 M3 S2: the `checklist_of` of a turn start names no `graph` run of the owner's project.
#[must_use]
pub fn checklist_turn_needs_a_graph_run() -> String {
    "a checklist turn is opened for a graph run of the coordinator's project".to_owned()
}

/// MOD-136 M4 S2: the origin of a relayed turn is no live workspace coordinator turn.
#[must_use]
pub fn relay_needs_a_workspace_turn() -> String {
    "a relay is opened by a workspace coordinator's live turn".to_owned()
}

/// MOD-136 M4 S2: the origin of a relayed turn is itself a relayed turn.
#[must_use]
pub fn relay_is_one_hop() -> String {
    "a relayed turn is not relayed again".to_owned()
}

/// MOD-136 M4 S2: a relay names `slug`, which is no member project of the `scope_slug` coordinator's
/// workspace.
#[must_use]
pub fn relay_target_not_below(slug: &str, scope_slug: &str) -> String {
    format!("`{slug}` is not a project of the `{scope_slug}` coordinator's workspace")
}

/// MOD-136 M4 S2: a relayed turn names a `checklist_of`.
#[must_use]
pub fn relayed_turn_is_not_a_checklist() -> String {
    "a relayed turn is not a checklist turn".to_owned()
}

/// MOD-136 M4 S2: `start_coordinator_run`, which holds no lease, is handed a relayed spec.
#[must_use]
pub fn relayed_turn_needs_a_lease() -> String {
    "a relayed turn is started under its host's lease".to_owned()
}

/// MOD-136 M3 S2, S3: what the next start or the box's sweep writes to `run.failure` of a turn whose
/// host stopped without ending it.
#[must_use]
pub fn coordinator_turn_interrupted() -> String {
    "interrupted: the process hosting this coordinator turn stopped".to_owned()
}

/// MOD-136 M3 S2: how many due checklists one [`checklist_turns_due`](WriteStore::checklist_turns_due)
/// answers.
pub const CHECKLIST_TURNS_DUE_MAX: usize = 20;

/// MOD-136 S3: a coordinator turn names `slug` as the scope row of `workspace`, and it is not.
#[must_use]
pub fn coordinator_owner_not_the_scope_row(slug: &str, workspace: WorkspaceId) -> String {
    format!("project `{slug}` is not the scope row of workspace {workspace}")
}

/// MOD-147 A1: `delete_workspace` while `runs` (≥ 1) of its scope row's runs are live
/// ([`RunStatus::is_active`]: `queued`, `running`, `awaiting_approval` or `stopped`, R1 M2).
/// Everything else the scope row owns cascades and is counted. The advice is "finish or cancel",
/// never "stop": a `stopped` run is live too, so stopping cannot clear the refusal (a stopped run
/// is cancelled directly, or resumed and then finishes, MOD-125 M3).
#[must_use]
pub fn workspace_has_live_run(workspace: &str, runs: u64) -> String {
    let (noun, pronoun) = if runs == 1 {
        ("run", "it")
    } else {
        ("runs", "them")
    };
    format!(
        "workspace `{workspace}` has {runs} live {noun}; finish or cancel {pronoun} before \
         deleting the workspace"
    )
}

/// MOD-125 M2 D9 (M1 review M-3): `delete_workspace` while `runs` (≥ 1) of its member projects'
/// runs that recorded this workspace are stopped (DV-2: or still running under its stop). A
/// scope-row run is counted by [`workspace_has_live_run`] alone. The advice names the direct
/// cancel first, then the resume: a stopped run is cancelled directly, or resumed and then
/// finishes (M3 F2).
#[must_use]
pub fn workspace_has_stopped_run(workspace: &str, runs: u64) -> String {
    let (noun, pronoun) = if runs == 1 {
        ("run", "it")
    } else {
        ("runs", "them")
    };
    format!(
        "workspace `{workspace}` has {runs} stopped {noun}; cancel {pronoun}, or resume the \
         workspace and let {pronoun} finish, before deleting the workspace"
    )
}

/// MOD-125 M2 D10 (M1 review L-3): a run or a queue entry names a workspace that is gone, in
/// both stores' words (Pg maps `fk_run_workspace` / `fk_queue_entry_workspace` to it).
#[must_use]
pub fn workspace_gone() -> String {
    "this workspace no longer exists: switch workspace".to_owned()
}

/// MOD-147 A2: `delete_project` on a scope row (`slug` is the scope row's, `@<workspace slug>`);
/// the scope row goes only with its workspace.
#[must_use]
pub fn scope_row_is_deleted_with_its_workspace(slug: &str) -> String {
    let workspace = slug.strip_prefix('@').unwrap_or(slug);
    format!(
        "project `{slug}` is workspace `{workspace}`'s own scope row; delete the workspace instead"
    )
}

// ---- MOD-138 M2: the readiness walker's refusals (plan D4; blueprint §1.2) ----

/// MOD-138 M2 D4 (W4): an `if` edge's predicate is outside the closed set
/// ([`IfPredicate::parse`](crate::model::IfPredicate::parse)); `reason` is the parse refusal.
#[must_use]
pub fn if_predicate_outside_the_closed_set(
    from: &str,
    to: &str,
    graph: StepGraphId,
    reason: &str,
) -> String {
    format!(
        "the `if` edge from `{from}` to `{to}` in graph `{graph}` has a predicate outside the \
         closed set: {reason}"
    )
}

/// MOD-138 M2 D5: [`WriteStore::record_branch`]'s value is not an object whose every member is
/// `true` or `false`.
#[must_use]
pub fn branch_is_not_an_object_of_booleans(step: StepId) -> String {
    format!("run_step {step}: branch must be a JSON object whose every member is true or false")
}

/// MOD-138 M2 D5: [`WriteStore::record_branch`]'s value check, [`branch_is_not_an_object_of_booleans`]
/// unless `branch` is an object whose every member is a JSON boolean. Both stores judge it here,
/// before any read, so they refuse in the same words; Postgres' `chk_run_step_branch` is the
/// backstop. A member holding an array (`{"a": [true]}`, `{"a": []}`) is refused, as that CHECK's
/// `strict` jsonpath refuses it.
#[must_use]
pub fn branch_refusal(step: StepId, branch: &Value) -> Option<String> {
    match branch {
        Value::Object(members) if members.values().all(Value::is_boolean) => None,
        _ => Some(branch_is_not_an_object_of_booleans(step)),
    }
}

// ---- MOD-38: ANA-11's refusals ----

/// ANA-11 §4.2 under ANA-35 §7.1's law: close-out refuses this resolution for an item in this
/// derived state (MOD-144 PD8: the state, not the stored status, says why).
#[must_use]
pub fn resolution_not_closable(item: ItemId, state: ItemState, resolution: Resolution) -> String {
    format!(
        "item {item} is `{}`; it cannot close as `{resolution}` (ANA-11 §4.2)",
        state.word()
    )
}

/// MOD-135 S4 (PRD D2): `done` or `concluded` would close the item while records of its latest
/// graph run `run` are not landed; `unlanded` lists each `(repo id, state)`, sorted by repo id.
#[must_use]
pub fn close_out_needs_landed_work(
    item: ItemId,
    resolution: Resolution,
    run: RunId,
    unlanded: &[(RepoId, IntegrationState)],
) -> String {
    let records = unlanded
        .iter()
        .map(|(repo, state)| format!("`{repo}` {state}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "item {item} closes as `{resolution}` only once its work has landed: run {run} has \
         {records} (R-TUI-9)"
    )
}

/// MOD-135 S4: the close-out law every store asks right after
/// [`Resolution::closes_from`] and before the MOD-150 link rule. `None` unless
/// [`Resolution::needs_landed_work`] and some record of `run` (the item's latest graph run) is
/// not [`IntegrationState::is_landed`]; then [`close_out_needs_landed_work`]'s sentence, its
/// records sorted by repo id. A run with no records (`local`) passes.
#[must_use]
pub fn close_out_landed_refusal(
    item: ItemId,
    resolution: Resolution,
    run: RunId,
    records: impl IntoIterator<Item = (RepoId, IntegrationState)>,
) -> Option<String> {
    if !resolution.needs_landed_work() {
        return None;
    }
    let mut unlanded: Vec<(RepoId, IntegrationState)> = records
        .into_iter()
        .filter(|(_, state)| !state.is_landed())
        .collect();
    if unlanded.is_empty() {
        return None;
    }
    unlanded.sort_by_key(|(repo, _)| *repo);
    Some(close_out_needs_landed_work(
        item, resolution, run, &unlanded,
    ))
}

/// MOD-135 S8 (R-ENT-15): a close-out re-confirmed a citation at the version the person saw, but
/// the requirement has moved on since.
#[must_use]
pub fn reconfirm_saw_another_version(key: &str, kind: CitationKind, seen: i32, now: i32) -> String {
    format!(
        "requirement {key} is at version {now}; the close-out accepted its `{kind}` citation at \
         version {seen}: read the checklist again (R-ENT-15)"
    )
}

/// MOD-150 M2 D5 (R-ENT-9): a `duplicate` or `superseded` close-out with no live link and no
/// item named.
#[must_use]
pub fn close_out_needs_a_link(item: ItemId, resolution: Resolution) -> String {
    match resolution {
        Resolution::Superseded => format!(
            "item {item} closes as `superseded` only with a live `supersedes` link to it or the \
             item that supersedes it named (R-ENT-9)"
        ),
        Resolution::Duplicate => format!(
            "item {item} closes as `duplicate` only with a live `duplicates` link from it or the \
             item it duplicates named (R-ENT-9)"
        ),
        // Unreachable by contract: no other resolution needs a link.
        _ => format!("item {item} closes as `{resolution}` with no link needed (R-ENT-9)"),
    }
}

/// MOD-150 M2 D5 (R-ENT-9): a close-out names an item, but its resolution records no link.
#[must_use]
pub fn close_out_names_no_link(resolution: Resolution) -> String {
    format!(
        "close-out as `{resolution}` records no link; only `duplicate` and `superseded` name an \
         item (R-ENT-9)"
    )
}

/// Plan D10: a withdrawn requirement is not amended or withdrawn again (T6).
#[must_use]
pub fn requirement_withdrawn(key: &str) -> String {
    format!("requirement {key} is withdrawn")
}

/// MOD-118 M3 D1: a batch mint ([`WriteStore::mint_requirements`]) names at least one requirement.
#[must_use]
pub fn requirement_batch_empty() -> String {
    "a batch mint names at least one requirement".to_owned()
}

/// MOD-149 D4: a nested child is minted in its parent's area, never another.
#[must_use]
pub fn requirement_child_area(parent_key: &str, parent_area: &str) -> String {
    format!("a requirement nested under {parent_key} is minted in its area {parent_area}")
}

/// MOD-149 D4: a refinement reaches its own project, or a project's workspace; nothing else.
#[must_use]
pub fn requirement_refines_outside_reach(parent_key: &str) -> String {
    format!(
        "{parent_key} cannot be refined here: a project requirement refines its own project's or \
         one of its workspaces', a workspace requirement only its own workspace's"
    )
}

/// MOD-149 D8: a requirement's coverage. Its active refinements decide when it has any, each by
/// this same rule ([`CoverageState::of_splits`]); otherwise its own citations
/// ([`CoverageState::of_citations`]). An unknown id has no citations and reads `Open`.
///
/// The walk is iterative: refinement is acyclic by construction, since `refines_id` is set only
/// at mint and only to a row that already exists.
///
/// On an offline (mirror) backend the walk sees only the refinements of the mirrored projects:
/// a workspace requirement refined by a member project that is not mirrored reads differently
/// than on Postgres, so a caller must not present an offline result as authoritative.
///
/// # Errors
/// The backend's own failures only.
pub async fn requirement_coverage_state<S: ReadStore + ?Sized>(
    store: &S,
    id: RequirementId,
) -> Result<CoverageState> {
    // Depth-first post-order without recursion: a node is decided once its active refinements
    // are, which the second visit (`expanded`) finds in `decided`.
    let mut decided: HashMap<RequirementId, CoverageState> = HashMap::new();
    let mut children: HashMap<RequirementId, Vec<RequirementId>> = HashMap::new();
    let mut stack = vec![(id, false)];
    while let Some((node, expanded)) = stack.pop() {
        if decided.contains_key(&node) {
            continue;
        }
        if expanded {
            let kids = children.remove(&node).unwrap_or_default();
            let state = match CoverageState::of_splits(kids.iter().map(|kid| decided[kid])) {
                Some(state) => state,
                None => CoverageState::of_citations(&store.requirement_coverage(node).await?),
            };
            decided.insert(node, state);
            continue;
        }
        let kids: Vec<RequirementId> = store
            .requirement_refinements(node)
            .await?
            .into_iter()
            .filter(|row| row.state == RequirementState::Active)
            .map(|row| row.id)
            .collect();
        stack.push((node, true));
        stack.extend(kids.iter().map(|kid| (*kid, false)));
        children.insert(node, kids);
    }
    Ok(decided[&id])
}

/// Plan D10: a withdrawn requirement takes no new `addresses` / `reserves` citation (T6).
#[must_use]
pub fn withdrawn_requirement_cited(key: &str, kind: CitationKind) -> String {
    format!("requirement {key} is withdrawn; it takes no new `{kind}` citation")
}

/// The `requirement_area.code` CHECK, in words; both stores check it before the insert (T6).
#[must_use]
pub fn invalid_area_code(code: &str) -> String {
    format!("requirement_area.code `{code}` is not `^[A-Z][A-Z0-9]{{1,15}}$`")
}

/// The `id` of an `item_requirement` `NotFound`: its primary key, `item/requirement/kind` (T6).
#[must_use]
pub fn citation_key(item: ItemId, requirement: RequirementId, kind: CitationKind) -> String {
    format!("{item}/{requirement}/{kind}")
}

// ---- MOD-163: the memory writers' refusals (plan D4, D6) ----

/// Plan D4: a live entry of the same project already holds this folded subject. `subject` is
/// **that entry's** stored subject, and `existing` its id, so both stores spell the refusal alike
/// and M3 can offer "edit it, or replace it".
#[must_use]
pub fn memory_subject_taken(subject: &str, existing: MemoryEntryId) -> String {
    format!("memory subject `{subject}` is taken by live entry {existing}")
}

/// Plan D6: only a live (`active | suspect`) entry is amended, retired or superseded.
#[must_use]
pub fn memory_entry_closed(id: MemoryEntryId, state: MemoryState) -> String {
    format!("memory entry {id} is `{state}`; only an active or suspect entry changes")
}

/// MOD-164 D4: [`WriteStore::write_run_memory`] writes for a run's capture stage only (`role =
/// stage`, `node_key = capture`); MOD-166 M2 D5 admits the revalidate stage (`node_key =
/// revalidate`) too, and the code word, a stable one so the engine can tell it apart, is kept
/// as it was.
pub const MEMORY_NEEDS_A_CAPTURE_STEP: &str = "memory_needs_a_capture_step";

/// MOD-166 M2 D4: [`WriteStore::revalidate_memory_entry`] answers for a run's revalidate stage
/// only (`role = stage`, `node_key = revalidate`). A stable code word.
pub const MEMORY_NEEDS_A_REVALIDATE_STEP: &str = "memory_needs_a_revalidate_step";

/// MOD-166 M2 D3, D5: [`WriteStore::write_run_memory`] with
/// [`NewRunMemory::supersedes`](crate::model::NewRunMemory::supersedes) `Some((id, version))`
/// found the subject's live holder is not `id` at `version` (it moved on, it was retired or
/// superseded, or there is none), so the amend writes nothing. A stable code word.
pub const MEMORY_SUPERSEDE_MOVED: &str = "memory_supersede_moved";

/// MOD-166 M2 D4: [`WriteStore::revalidate_memory_entry`] retires, or declines, a `suspect`
/// entry only. A stable code word.
pub const MEMORY_ENTRY_NOT_SUSPECT: &str = "memory_entry_not_suspect";

/// MOD-166 M2 D4 (D3's person rule, plan addition D4): [`WriteStore::revalidate_memory_entry`]
/// never retires a person's entry, a person-touched one or a trusted one, since that is a
/// person's call ([`memory_model_retirable`]). A stable code word.
pub const MEMORY_NOT_MODEL_RETIRABLE: &str = "memory_not_model_retirable";

/// MOD-164 D4 (review L4): a run's entry rests on quotes of its own run.
/// [`WriteStore::write_run_memory`] refuses an empty `evidence.citations` and a citation whose
/// `step_id` is not a step of the capture step's run. A stable code word, as
/// [`MEMORY_NEEDS_A_CAPTURE_STEP`].
pub const MEMORY_EVIDENCE_OUTSIDE_THE_RUN: &str = "memory_evidence_outside_the_run";

/// MOD-166 D4: [`WriteStore::flag_memory_suspect`] doubts an `active` entry only. A stable
/// code word.
pub const MEMORY_ENTRY_NOT_ACTIVE: &str = "memory_entry_not_active";

/// MOD-166 D4, D5 (review L7): [`WriteStore::flag_memory_suspect`] never doubts a trusted entry
/// for its usage, since trust exempts an entry from demotion. A stable code word.
pub const MEMORY_ENTRY_TRUSTED: &str = "memory_entry_trusted";

/// MOD-166 D4, D5: [`WriteStore::auto_retire_memory`] retires only a `suspect`, run-written
/// entry no person trusted or touched, suspect for at least the period. A stable code word.
pub const MEMORY_NOT_AUTO_RETIRABLE: &str = "memory_not_auto_retirable";

/// MOD-166 D4: [`WriteStore::reconfirm_memory_entry`] moves the commit of a pin the entry has;
/// an unpinned entry is refused. A stable code word.
pub const MEMORY_ENTRY_HAS_NO_PIN: &str = "memory_entry_has_no_pin";

/// MOD-166 D4 step 3a: [`WriteStore::write_run_memory`]'s pin has a blank commit, no path, more
/// than [`MEMORY_PIN_PATHS_MAX`](crate::model::MEMORY_PIN_PATHS_MAX) paths, a repeated path, or a
/// path [`normalise_pin_path`](crate::model::normalise_pin_path) refuses or changes; or
/// [`WriteStore::reconfirm_memory_entry`]'s commit is blank. A stable code word.
pub const MEMORY_PIN_REFUSED: &str = "memory_pin_refused";

/// MOD-166 D4 step 3a: [`WriteStore::write_run_memory`]'s pin names a repo that is not the run's
/// project's. A stable code word.
pub const MEMORY_PIN_OUTSIDE_THE_PROJECT: &str = "memory_pin_outside_the_project";

/// MOD-166 M3 D3, D4: [`WriteStore::set_memory_facts`] sets the pin and keys of a person's entry
/// only; a run's entry keeps the pin and keys its run wrote. A stable code word.
pub const MEMORY_FACTS_PERSON_ONLY: &str = "memory_facts_person_only";

/// MOD-166 M3 D3: [`WriteStore::set_memory_facts`] names more than
/// [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX) distinct requirement keys.
#[must_use]
pub fn memory_stamps_too_many() -> String {
    format!(
        "a memory entry rests on at most {} requirements",
        crate::model::MEMORY_STAMPS_MAX
    )
}

/// MOD-166 M3 D3: [`WriteStore::set_memory_facts`] names `key`, which no requirement of the
/// entry's project has.
#[must_use]
pub fn memory_stamp_unknown(key: &str) -> String {
    format!("no requirement of this project has the key `{key}`")
}

/// MOD-166 M3 D3: [`WriteStore::set_memory_facts`]'s keys, each trimmed, a blank one and a
/// repeat dropped, in the order named; more than
/// [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX) distinct is
/// [`memory_stamps_too_many`]'s refusal, answered as soon as the count passes the bound (R1a L3:
/// a huge list costs no more than the bound's worth of comparisons per key). Shared so the two
/// stores cannot disagree.
///
/// # Errors
/// [`memory_stamps_too_many`]'s text, for the caller to wrap as a `Constraint`.
pub fn memory_fact_keys(raw: &[String]) -> core::result::Result<Vec<String>, String> {
    let mut keys: Vec<String> = Vec::new();
    for key in raw.iter().map(|key| key.trim()) {
        if key.is_empty() || keys.iter().any(|kept| kept == key) {
            continue;
        }
        if keys.len() == crate::model::MEMORY_STAMPS_MAX {
            return Err(memory_stamps_too_many());
        }
        keys.push(key.to_owned());
    }
    Ok(keys)
}

/// MOD-166 D4 step 3a: whether `pin`'s commit and paths are well-formed for a run's write: a
/// non-blank commit ([`memory_pin_commit`]), 1 to
/// [`MEMORY_PIN_PATHS_MAX`](crate::model::MEMORY_PIN_PATHS_MAX) distinct paths, each a fixed
/// point of [`normalise_pin_path`](crate::model::normalise_pin_path). Shared so the two stores
/// cannot disagree.
#[must_use]
pub fn memory_pin_is_well_formed(pin: &crate::model::NewMemoryPin) -> bool {
    memory_pin_commit(&pin.commit).is_some()
        && (1..=crate::model::MEMORY_PIN_PATHS_MAX).contains(&pin.paths.len())
        && pin.paths.iter().enumerate().all(|(at, path)| {
            crate::model::normalise_pin_path(path).as_deref() == Some(path.as_str())
                && !pin.paths[..at].contains(path)
        })
}

/// MOD-166 D4 (review M3): `raw` as a pin's commit, trimmed, or `None` when it is blank. Every
/// write path stores a pin's commit through it ([`WriteStore::write_run_memory`],
/// [`WriteStore::reconfirm_memory_entry`]). Shared so the two stores cannot disagree.
#[must_use]
pub fn memory_pin_commit(raw: &str) -> Option<&str> {
    let commit = raw.trim();
    (!commit.is_empty()).then_some(commit)
}

/// MOD-166 D4, D5, Q4: whether the freshness sweep may retire `head` at `at` after `period`:
/// a `suspect`, run-written entry no person trusted or touched, suspect since at least
/// `period` before `at`. Shared so the two stores cannot disagree.
#[must_use]
pub fn memory_auto_retirable(head: &MemoryEntry, period: TimeDelta, at: DateTime<Utc>) -> bool {
    head.state == MemoryState::Suspect
        && head.source == MemorySource::Run
        && !head.freshness.trusted
        && !head.freshness.person_touched
        && head.freshness.suspect.is_some_and(|suspicion| {
            suspicion
                .since
                .checked_add_signed(period)
                .is_some_and(|due| due <= at)
        })
}

/// MOD-166 M2 D4: whether a re-validation turn may retire `head`: a `run`-written entry no person
/// touched or trusted. (A trust mark touches the entry, but the rule names both.) Shared so the
/// two stores cannot disagree.
#[must_use]
pub fn memory_model_retirable(head: &MemoryEntry) -> bool {
    head.source == MemorySource::Run && !head.freshness.person_touched && !head.freshness.trusted
}

/// MOD-166 M2 A2: `stamps` ([`run_memory_stamps`]'s) followed by `carried`, the requirements an
/// amended entry rested on, each at its current key and version, in the order the capture named
/// them. A carried stamp whose requirement or key `stamps` already holds, and a repeat, are
/// dropped, and at most [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX) are kept. Shared so
/// the two stores cannot disagree.
#[must_use]
pub fn run_memory_carried_stamps(
    mut stamps: Vec<crate::model::RequirementStamp>,
    carried: &[crate::model::RequirementStamp],
) -> Vec<crate::model::RequirementStamp> {
    for stamp in carried {
        if stamps.len() >= crate::model::MEMORY_STAMPS_MAX {
            break;
        }
        if stamps
            .iter()
            .any(|kept| kept.requirement_id == stamp.requirement_id || kept.key == stamp.key)
        {
            continue;
        }
        stamps.push(stamp.clone());
    }
    stamps
}

/// MOD-166 D4 step 3b: the stamps a run's entry carries. `requested` are the capture's keys,
/// `cited` the requirements the run's item cites live, at their current key and version (a
/// requirement cited twice, under two kinds, may appear twice). Kept in `requested`'s order: a
/// key no cited requirement has, a key two distinct cited requirements share, and a repeat of a
/// key already kept are dropped, and at most [`MEMORY_STAMPS_MAX`](crate::model::MEMORY_STAMPS_MAX)
/// are kept. Shared so the two stores cannot disagree.
#[must_use]
pub fn run_memory_stamps(
    requested: &[String],
    cited: &[crate::model::RequirementStamp],
) -> Vec<crate::model::RequirementStamp> {
    let mut stamps: Vec<crate::model::RequirementStamp> = Vec::new();
    for key in requested {
        if stamps.len() == crate::model::MEMORY_STAMPS_MAX {
            break;
        }
        if stamps.iter().any(|kept| &kept.key == key) {
            continue;
        }
        let mut matching = cited.iter().filter(|row| &row.key == key);
        let Some(first) = matching.next() else {
            continue;
        };
        if matching.any(|other| other.requirement_id != first.requirement_id) {
            continue;
        }
        stamps.push(first.clone());
    }
    stamps
}

/// MOD-164 D4 (review M1), MOD-166 D3: whether a live entry holding a capture write's subject is
/// a person's, so the run leaves it alone ([`RunMemoryWrite::PersonHolds`]). A `person` entry
/// is; so is a `run` entry a person amended, re-confirmed or trusted (`person_touched`), since
/// the text is theirs now. The version no longer tells: the freshness sweep writes revisions too,
/// so a run entry it flagged sits past version 1 untouched by any person. Shared so the two
/// stores cannot disagree.
#[must_use]
pub fn run_memory_held_by_a_person(source: MemorySource, person_touched: bool) -> bool {
    source == MemorySource::Person || person_touched
}

// ---- MOD-11: the agent writes' refusals (plan D13, B-4..B-6) ----

/// D13: [`WriteStore::write_step_document`] writes a document a step produced, so it names one.
#[must_use]
pub fn document_needs_a_step() -> String {
    "an agent document names the step that wrote it (produced_by_step_id)".to_owned()
}

/// D13: [`WriteStore::add_step_note`] writes a note a step wrote, so it names one.
#[must_use]
pub fn note_needs_a_step() -> String {
    "an agent note names the step that wrote it (via_step_id)".to_owned()
}

/// D13: the first of an agent document's `text` columns (`kind`, `title`, `body`) that holds a
/// NUL ([`has_nul`]); [`WriteStore::write_step_document`] refuses it on both stores before any
/// read, where Postgres alone would fail it as a backend error (`22021`).
#[must_use]
pub fn step_document_refusal(new: &NewDocument) -> Option<String> {
    [
        ("document.kind", &new.kind),
        ("document.title", &new.title),
        ("document.body", &new.body),
    ]
    .into_iter()
    .find(|(_, text)| text.contains('\0'))
    .map(|(column, _)| has_nul(column))
}

/// D13: [`step_document_refusal`] for [`WriteStore::add_step_note`]'s `item_note.body`.
#[must_use]
pub fn step_note_refusal(note: &NewNote) -> Option<String> {
    note.body.contains('\0').then(|| has_nul("item_note.body"))
}

/// D13: a step writes only on its own run's item (PRD OQ-4).
#[must_use]
pub fn step_writes_own_item(step: StepId, item: ItemId) -> String {
    format!("step {step} may write only on its run's own item, not {item}")
}

/// D13: `item_link`'s `CHECK (from_item_id <> to_item_id)`, in words, decided before any read.
#[must_use]
pub fn self_link(item: ItemId) -> String {
    format!("an item cannot link to itself ({item})")
}

/// MOD-147 D3: an agent links its item only to items of its run's project, of each workspace
/// holding that project (the workspace's scope row) and of those workspaces' member projects.
#[must_use]
pub fn link_outside_reach(to: ItemId) -> String {
    format!("item {to} is not in this project or its workspaces")
}

/// MOD-130 M1 P9 (blueprint B4): a target name both stores refuse, stored as given and never
/// trimmed. [`crate::model::target_name_refusal`] decides it.
#[must_use]
pub fn target_name_refused(name: &str) -> String {
    format!(
        "target.name is 1-64 characters with no control character and no leading or trailing \
         space; {name:?} is not"
    )
}

/// MOD-43 M1 P2: [`WriteStore::box_target`] asked for a container. Only a machine runs a
/// `local` target.
#[must_use]
pub fn box_target_refused(hostname: &str) -> String {
    format!("box {hostname} is a container; only a machine runs a local target")
}

/// MOD-131 M1 P9: [`WriteStore::box_target`] asked for a remote box, the machine an `ssh`
/// target reaches. No htui runs there to drive a `local` target; the `ssh` target is its way in.
#[must_use]
pub fn box_target_is_remote(hostname: &str, target: &str) -> String {
    format!("box {hostname} is reached through ssh target {target}; run there through that target")
}

/// MOD-130 M1 P9 (blueprint B6): a locator that is not an object or looks like it holds a
/// secret. `why` names the key path or the value. [`crate::model::locator_refusal`] decides it.
#[must_use]
pub fn target_locator_refused(why: &str) -> String {
    format!("a target locator holds names and addresses, never secrets: {why}")
}

/// MOD-130 M1 P9 (D2): the seeded `local` target, or a `local` kind, refused by every writer.
#[must_use]
pub fn target_built_in() -> String {
    "the local target is built in; it cannot be created, edited, retired or deleted".to_owned()
}

/// MOD-130 M1 P9 (blueprint B4): `uq_target_name`, in the house form of a unique name, decided
/// in code before the statement on both stores.
#[must_use]
pub fn target_name_taken(name: &str) -> String {
    format!("target.name `{name}` is taken")
}

/// MOD-130 M1 P9 (D14): a retired target takes no new binding or level.
#[must_use]
pub fn target_retired(name: &str) -> String {
    format!("target {name} is retired")
}

/// MOD-130 M1 P9 (blueprint B10): only a `docker` target runs in a container under a machine of
/// this user, so only one takes a child box there. An `ssh_docker` target's container is bound
/// with its remote machine instead (MOD-131 M3 F3), and its sentence says so.
#[must_use]
pub fn target_takes_no_container(name: &str, kind: crate::model::TargetKind) -> String {
    if kind == crate::model::TargetKind::SshDocker {
        return format!(
            "only a docker target takes a container box under a machine; {name} is ssh_docker, \
             whose container is bound with its remote machine when it is probed"
        );
    }
    format!("only a docker target takes a container box; {name} is {kind}")
}

/// MOD-131 M1 P9: only an `ssh` target reaches a machine of its own, so only one takes a remote
/// box.
#[must_use]
pub fn target_takes_no_machine(name: &str, kind: crate::model::TargetKind) -> String {
    format!("only an ssh target takes a remote machine box; {name} is {kind}")
}

/// MOD-131 M3 P37: only an `ssh_docker` target runs in a container on a remote machine, so only
/// one takes a remote machine and its container.
#[must_use]
pub fn target_takes_no_remote_container(name: &str, kind: crate::model::TargetKind) -> String {
    format!("only an ssh_docker target takes a remote machine and its container; {name} is {kind}")
}

/// MOD-131 M1 P9: a remote box is always a new one. A stored box (a registered machine, this
/// box included, or a container) is never bound to an `ssh` target.
#[must_use]
pub fn box_not_a_remote(id: BoxId) -> String {
    format!("box {id} exists; an ssh target is bound to a new remote box, never a stored one")
}

/// MOD-130 M1 P9: a target is bound to one box; a second box is refused, never swapped in.
#[must_use]
pub fn target_bound_elsewhere(name: &str, other: BoxId) -> String {
    format!("target {name} is bound to box {other}")
}

/// MOD-130 M1 (blueprint B10): one target per container box, so two targets never share and
/// overwrite one probe.
#[must_use]
pub fn box_bound_to_other_target(child: BoxId, other_name: &str) -> String {
    format!("box {child} is bound to target {other_name}")
}

/// MOD-130 M1 P9 (D12): a container is a child of a machine, never of another container.
#[must_use]
pub fn child_box_needs_a_machine(parent: BoxId) -> String {
    format!("box {parent} is a container; a child box needs a machine parent")
}

/// MOD-130 M1 P9 (D12): a child box id that is stored as something else than a container of
/// this parent.
#[must_use]
pub fn box_not_a_child_of(child: BoxId, parent: BoxId) -> String {
    format!("box {child} exists and is not a container of box {parent}")
}

/// MOD-130 M1 (blueprint B4): a child box needs a hostname, decided before any read.
#[must_use]
pub fn box_hostname_is_blank() -> String {
    "box.hostname must not be blank".to_owned()
}

/// MOD-130 M1 P9 (D14): a target a level or the Settings default names cannot be retired or
/// deleted. `users` are the labels of [`target_user_project`], [`target_user_graph`],
/// [`target_user_item`] and [`TARGET_USER_DEFAULT`]; they are deduplicated and sorted by bytes
/// here (blueprint B5), so both stores answer the same sentence.
#[must_use]
pub fn target_in_use(name: &str, users: &[String]) -> String {
    let mut users: Vec<&str> = users.iter().map(String::as_str).collect();
    users.sort_unstable();
    users.dedup();
    format!(
        "target {name} is used by {}; set them to inherit or another target first",
        users.join(", ")
    )
}

/// MOD-130 M1 P9 (D14): a target with run history is never deleted; it is retired.
#[must_use]
pub fn target_has_runs(name: &str, runs: u64) -> String {
    format!("target {name} has {runs} run(s); retire it instead")
}

/// MOD-131 M1: an `ssh` target bound to its remote box is never deleted; it is retired, so the
/// box stays remote and out of dispatch.
#[must_use]
pub fn target_has_remote_box(name: &str) -> String {
    format!("target {name} is bound to its remote box; retire it instead")
}

/// MOD-130 M1 (blueprint B11): [`WriteStore::set_default_target`]'s refusal of a clear with no
/// token, decided before any read.
pub const DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN: &str =
    "clearing the default target needs the row's updated_at";

/// MOD-130 M1 P9 (blueprint B5): the in-use label of the Settings default.
pub const TARGET_USER_DEFAULT: &str = "Settings default";

/// MOD-130 M1 P9 (blueprint B5): the in-use label of a project row, `project <slug>`, or of a
/// workspace's scope row, `workspace <slug without @>` (D5).
#[must_use]
pub fn target_user_project(slug: &str) -> String {
    match slug.strip_prefix('@') {
        Some(workspace) => format!("workspace {workspace}"),
        None => format!("project {slug}"),
    }
}

/// MOD-130 M1 P9 (blueprint B5): the in-use label of a workflow, `workflow <name> of project
/// <slug>`, `of workspace <slug>` or `in the library`. `project` is the owning project's slug
/// (a scope row's reads as its workspace); `workspace` the owning workspace's slug.
#[must_use]
pub fn target_user_graph(name: &str, project: Option<&str>, workspace: Option<&str>) -> String {
    match (workspace, project) {
        (Some(workspace), _) => format!("workflow {name} of workspace {workspace}"),
        (None, Some(slug)) => match slug.strip_prefix('@') {
            Some(workspace) => format!("workflow {name} of workspace {workspace}"),
            None => format!("workflow {name} of project {slug}"),
        },
        (None, None) => format!("workflow {name} in the library"),
    }
}

/// MOD-130 M1 P9 (blueprint B5): the in-use label of an item, `item <key> of project <slug>`;
/// a workspace-owned item's slug is its scope row's without the `@`.
#[must_use]
pub fn target_user_item(key: &str, project: &str) -> String {
    format!(
        "item {key} of project {}",
        project.strip_prefix('@').unwrap_or(project)
    )
}

/// MOD-150 M3 D3: how a [`DocumentRef`] is named in a refusal: `"{owner} {kind}"`, plus
/// `" v{n}"` when a version is named.
#[must_use]
pub fn document_ref_label(to: &DocumentRef) -> String {
    match to.version {
        Some(version) => format!("{} {} v{version}", to.owner, to.kind),
        None => format!("{} {}", to.owner, to.kind),
    }
}

/// MOD-150 M3 D5: an agent links its item only to documents of projects within the run's reach,
/// as for items (MOD-147 D3).
#[must_use]
pub fn document_outside_reach(label: &str) -> String {
    format!("document {label} is outside the step's project and its workspaces")
}

/// MOD-150 M3 D4: one live link of a kind pins one version of an owner's document kind. The
/// kind is named as a noun: `{kind}s` would read `implementss`.
#[must_use]
pub fn document_already_pinned(from: ItemId, kind: ArtifactLinkKind, version: i32) -> String {
    format!(
        "item {from} already has a {kind} link to v{version} of that document; withdraw it \
         before linking another version"
    )
}

/// MOD-150 D4 (ANA-35 §7.6): an item has at most one live `parent`; `current` is the live one.
#[must_use]
pub fn second_parent(from: ItemId, current: ItemId) -> String {
    format!("item {from} already has a parent ({current}); an item has at most one")
}

/// MOD-150 D4 (ANA-35 §7.6): an item duplicates at most one live canonical item, `current`.
#[must_use]
pub fn second_canonical(from: ItemId, current: ItemId) -> String {
    format!("item {from} already duplicates {current}; an item has at most one canonical item")
}

/// MOD-150 D4 (ANA-35 §7.6): `from parent to` would close a cycle, `from` being above `to`.
#[must_use]
pub fn parent_cycle(from: ItemId, to: ItemId) -> String {
    format!("item {to} is already part of {from}; a parent link would close a cycle")
}

/// MOD-150 D2: `from parent to` would make a parent chain `depth` items deep.
#[must_use]
pub fn parent_too_deep(depth: usize) -> String {
    format!("a parent chain would be {depth} items deep; at most {MAX_PARENT_DEPTH} are allowed")
}

/// MOD-147 D5: a scope-row kind may not take a prefix a current member project's kind uses.
#[must_use]
pub fn workspace_prefix_taken(prefix: &str, member: &str) -> String {
    format!(
        "item_kind.prefix `{prefix}` is used by member project `{member}`; a workspace kind may \
         not share a member's prefix"
    )
}

/// MOD-147 D8: a run (or queue entry) on a scope row names another workspace than its own.
#[must_use]
pub fn scope_row_run_workspace(scope_slug: &str, asked: WorkspaceId) -> String {
    format!(
        "project `{scope_slug}` is a workspace's scope row; its runs carry that workspace, not \
         workspace {asked}"
    )
}

/// MOD-147 D8: the `workspace_id` a run or queue entry stores. `owner` is the project's
/// `owner_workspace_id`: a scope row's runs carry it (`None` is filled), any other workspace is
/// `Err(asked)`; a user project (`owner` `None`) keeps `asked`.
///
/// # Errors
/// `Err(asked)` when `owner` is `Some` and `asked` names another workspace.
pub fn run_workspace_for(
    owner: Option<WorkspaceId>,
    asked: Option<WorkspaceId>,
) -> core::result::Result<Option<WorkspaceId>, WorkspaceId> {
    match (owner, asked) {
        (Some(owner), Some(asked)) if asked != owner => Err(asked),
        (Some(owner), _) => Ok(Some(owner)),
        (None, asked) => Ok(asked),
    }
}

/// The `id` of an `item_link` `NotFound`: its primary key, `from-kind->to` (D13).
#[must_use]
pub fn link_key(from: ItemId, to: ItemId, kind: LinkKind) -> String {
    format!("{from}-{kind}->{to}")
}

/// D13, B-6: an agent tombstones only a link its own run proposed (PRD OQ-4).
#[must_use]
pub fn link_not_proposed_by_run(key: &str) -> String {
    format!("link {key} was not proposed by this run")
}

// ---- MOD-11 M4: the command queue's refusals and clocks (plan D14, OQ-3, B-16) ----

/// B-16: [`WriteStore::enqueue_command`] writes a row that has not started yet.
#[must_use]
pub fn command_not_queued() -> String {
    "an enqueued command run is `queued`, with no start, finish, exit code or output".to_owned()
}

/// D14: [`WriteStore::claim_command`] admits only a `queued` row.
#[must_use]
pub fn command_not_claimable(status: CommandRunStatus) -> String {
    format!("command is {status}, not queued")
}

/// MOD-152 D2: [`WriteStore::put_command_log`] refuses a text over
/// [`COMMAND_LOG_STORE_MAX`](crate::model::COMMAND_LOG_STORE_MAX) bytes.
#[must_use]
pub fn command_log_too_large(len: usize) -> String {
    format!(
        "a command log holds at most {} bytes, not {len}",
        crate::model::COMMAND_LOG_STORE_MAX
    )
}

/// D14: [`WriteStore::finish_command`] ends a row; `queued` and `running` are not ends.
#[must_use]
pub fn command_finish_status(status: CommandRunStatus) -> String {
    format!("a command run finishes as done, failed or cancelled, not {status}")
}

/// OQ-3: the line a reaped row's `output` gains.
#[must_use]
pub fn reaped_note() -> String {
    "reaped: its host stopped heartbeating (MOD-11 OQ-3)".to_owned()
}

/// OQ-3: how often a claimant beats a `running` row it executes.
pub const COMMAND_HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(10);

/// OQ-3: a `running` row whose heartbeat is older than this (three beats) is reaped by the next
/// claim of its `(box, class)`.
pub const COMMAND_STALE_AFTER: TimeDelta = TimeDelta::seconds(30);

/// §4.5: `select_fanout` takes a winner from the candidates of one `(run, position, attempt)`.
#[must_use]
pub fn not_a_fanout_candidate(winner: StepId, run: RunId, position: i32, attempt: i32) -> String {
    format!("run_step {winner} is not a candidate of run {run} at ({position}, {attempt})")
}

/// §4.5: only a settled candidate can win — one the gate has answered or that finished on its own.
#[must_use]
pub fn winner_is_not_settled(winner: StepId, status: StepStatus) -> String {
    format!("run_step {winner} is `{status}`; a fan-out winner is `awaiting_approval` or `done`")
}

/// §4.6 / `R-ORCH-11`: a batch of tree or commit rows belongs to the step it is written for.
#[must_use]
pub fn row_names_another_step(table: &str, row: StepId, step: StepId) -> String {
    format!("{table}.run_step_id `{row}` is not the step being written (`{step}`)")
}

/// MOD-37 R-6: a batch of `phase_agent` rows belongs to the phase it is written for.
#[must_use]
pub fn row_names_another_phase(table: &str, row: PhaseId, phase: PhaseId) -> String {
    format!("{table}.phase_id `{row}` is not the phase being written (`{phase}`)")
}

/// §4.8: promotion takes a step the run stopped on, not one that is still moving or already done.
#[must_use]
pub fn step_is_not_promotable(step: StepId, status: StepStatus) -> String {
    format!("run_step {step} is `{status}`; only `failed` and `awaiting_approval` are promotable")
}

/// §4.8: a terminal run has nothing left to stop on, so nothing below it can be promoted.
#[must_use]
pub fn run_is_terminal(run: RunId, status: RunStatus) -> String {
    format!("run {run} is terminal (`{status}`)")
}

/// M2 D7: [`finish_run`](WriteStore::finish_run) was asked to leave a run non-terminal.
///
/// It is a separate sentence from [`illegal_move`] on purpose: `running -> awaiting_approval` is a
/// *sanctioned* pair, so the law has nothing to say about it — what refuses it here is that this
/// writer ends runs, and `transition_run` is the one that moves them.
#[must_use]
pub fn finish_run_needs_a_terminal_status(run: RunId, to: RunStatus) -> String {
    format!("run {run}: `finish_run` moves to a terminal status, not `{to}` (ANA-2 §4.3)")
}

/// M2 D7: `finish_run`'s `failure` and `to` disagree — text on a non-failure, or none on a failure.
///
/// D12's failure strings are `run.failure` text, so a terminal `failed` that carried none would
/// leave the column NULL and force the second write the composite exists to avoid; and a `done`
/// that carried one would file a reason under a run that has none.
#[must_use]
pub fn failure_disagrees_with_status(run: RunId, to: RunStatus, has_failure: bool) -> String {
    if has_failure {
        format!("run {run}: a failure text is refused on a move to `{to}`")
    } else {
        format!("run {run}: a move to `failed` needs a failure text")
    }
}

/// D8: the CAS token a rung whose row always exists must be given.
///
/// `expected: None` means "I expect no row", which only the [`SettingRung::App`] rung can mean: a
/// project and a phase exist before the setting does, so `None` there is misuse rather than an
/// insert — and refusing it is what keeps a caller from treating a missing token as a force-write.
/// `entity` is the table the row is in, so the sentence names the row rather than the rung.
///
/// It was private to `store::mem` until the MOD-15 milestone 1 review, which found `PgStore`
/// spelling the same sentence for itself in `pg/write.rs` — byte-identical, and one edit away from
/// not being. The stores wrap it in
/// [`StoreError::Constraint`](crate::store::StoreError::Constraint) themselves rather than sharing
/// a signature: `MemStore` has the token to hand back and `PgStore` has a `?` to return through.
#[must_use]
pub fn expected_on_row(key: SettingKey, entity: &str) -> String {
    format!(
        "`{key}` on the {entity} rung needs the row's `updated_at`; `expected: None` is the \
         app_setting insert alone"
    )
}

/// Result of [`WriteStore::update_item`]: either the edit landed, or someone else committed first
/// and the caller gets both sides plus the common ancestor to render (§4.2).
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateOutcome {
    /// The compare-and-set matched; this is the new head.
    Updated(Item),
    /// The compare-and-set found a different version.
    Diverged {
        /// The row as it is now.
        head: Item,
        /// The revision at the version the caller edited from.
        ancestor: ItemRevision,
    },
}

/// Result of a compare-and-set edit (D3). `Applied` carries the row the trigger stamped; `Stale`
/// carries the row as it is now, because the token the caller edited from no longer matches, so
/// the editor can reload and retry (PRD D8).
///
/// A type of its own rather than a reuse of [`UpdateOutcome`], which is typed to `Item` and
/// `ItemRevision` and carries a common ancestor these tables keep no history of.
#[derive(Debug, Clone, PartialEq)]
pub enum CasOutcome<T> {
    /// The token matched; this is the row as the store's clock left it.
    Applied(T),
    /// The token did not match; this is the row as it is now.
    Stale(T),
}

impl<T> CasOutcome<T> {
    /// The row either way, for a caller that wants to render what is stored and does not branch
    /// on which of the two happened.
    pub fn into_inner(self) -> T {
        match self {
            Self::Applied(row) | Self::Stale(row) => row,
        }
    }
}

/// Which lease a step write is made under (MOD-40 plan D1, PRD D1).
///
/// [`WriteStore::append_events`], [`WriteStore::set_step_usage`], [`WriteStore::finish_step`]
/// (MOD-40), [`WriteStore::set_step_prompt`], [`WriteStore::upsert_step_tree`] and
/// [`WriteStore::record_commits`] (MOD-41 plan D1), [`WriteStore::pass_step`] and
/// [`WriteStore::park_step`] (MOD-37 R-5), [`WriteStore::write_step_document`],
/// [`WriteStore::add_step_note`], [`WriteStore::propose_link`] and [`WriteStore::withdraw_link`]
/// (MOD-11 plan D13), [`WriteStore::record_branch`] (MOD-138 M2 D5), and
/// [`WriteStore::insert_run_plan`] (MOD-139 D4, fenced on the plan's run and reported as
/// `Fenced { step: planner_step_id }`), [`WriteStore::admit_plan`] and
/// [`WriteStore::abandon_plans`] (MOD-139 M2 D9, fenced on the planner step) take one and write only
/// while the step's run carries
/// exactly that lease: `run.lease_owner IS NOT DISTINCT FROM` [`StepFence::owner`]. A process
/// whose run another process adopted ([`WriteStore::adopt_runs`], [`WriteStore::take_lease`])
/// still holds its old `Lease`, and the store answers it with
/// [`StoreError::Fenced`](crate::store::StoreError::Fenced) and writes nothing.
///
/// No `Default`: every caller says which one it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepFence {
    /// The walk's own lease: the `owner` it passed to `claim_run`, `take_lease` or `adopt_runs`
    /// (the engine's `parts.owner`). Writes only while `run.lease_owner = owner`.
    Lease(Uuid),
    /// No lease: a chat run, whose `lease_owner` is `NULL`, or a promoted step continued by a chat
    /// after its park released the lease. Refused on a run whose lease names an owner.
    Unleased,
}

impl StepFence {
    /// The `run.lease_owner` this fence writes under: the owner, or `None` for `NULL`.
    #[must_use]
    pub const fn owner(self) -> Option<Uuid> {
        match self {
            Self::Lease(owner) => Some(owner),
            Self::Unleased => None,
        }
    }
}

/// What [`WriteStore::park_step`] found (MOD-37 R-5). A refusal writes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParkOutcome {
    /// The step and its run are `awaiting_approval` (MOD-144: the item is not written).
    Parked,
    /// The step was not `running`: another writer moved it first.
    StepMoved,
    /// The step was `running` and its run was not: another writer moved the run first.
    RunMoved,
}

/// What [`WriteStore::delete_reach`] counts for (D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteTarget {
    /// A workspace: its links and its box paths, plus its scope row's whole project reach
    /// (MOD-147 A1); no member project.
    Workspace(WorkspaceId),
    /// A project: the whole `ON DELETE CASCADE` chain of PRD D13.
    Project(ProjectId),
}

/// Rows a delete removes, per table, in `0001_init.sql`'s cascade order (PRD D13; the fact-check
/// added `phase_agents`, which cascades through `step_graph_phase`).
///
/// One struct rather than a method per table, so a table `0003` adds is a field here and the two
/// callers of the counting code cannot disagree about it. A workspace delete fills
/// `workspace_links` and `workspace_box_paths`, plus its scope row's project reach added field by
/// field ([`Add`](std::ops::Add), MOD-147 A1). `phase_agents` is counted on both stores
/// since MOD-37 R-6 gave `MemStore` the table, and is `0` on the demo fixture, which seeds none;
/// `run_step_commits`, `run_step_trees` and `command_runs` are counted on both since MOD-4.
/// MOD-38's six requirement fields, and MOD-149's `requirement_child_counters`, are counted on
/// both stores. MOD-163's two memory fields are
/// counted on both stores (plan D8). MOD-139's `run_plans` is counted on both stores (plan D5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeleteReach {
    /// `workspace_project` rows.
    pub workspace_links: u64,
    /// `workspace_box_path` rows.
    pub workspace_box_paths: u64,
    /// `item` rows.
    pub items: u64,
    /// `item_key_counter` rows.
    pub item_key_counters: u64,
    /// `item_kind` rows.
    pub item_kinds: u64,
    /// `step_graph` rows.
    pub step_graphs: u64,
    /// `step_graph_phase` rows.
    pub phases: u64,
    /// `phase_agent` rows.
    pub phase_agents: u64,
    /// `prompt_template` rows.
    pub prompt_templates: u64,
    /// `repo` rows.
    pub repos: u64,
    /// `repo_box_path` rows.
    pub repo_box_paths: u64,
    /// `toolbox_binding` rows.
    pub skill_bindings: u64,
    /// `run` rows.
    pub runs: u64,
    /// `run_step` rows.
    pub run_steps: u64,
    /// `session_event` rows.
    pub session_events: u64,
    /// `run_step_commit` rows.
    pub run_step_commits: u64,
    /// `run_step_tree` rows, the table `0003_orchestration.sql` adds (ANA-2 §4.6).
    pub run_step_trees: u64,
    /// `command_run` rows, which cascade from `run_step` (`0001_init.sql:539`).
    ///
    /// Held here since MOD-15 against a table nothing wrote, because the alternative was a field
    /// added later by whoever first noticed the delete took rows it never named (review L1).
    /// MOD-4 milestone 3's [`record_command_run`](WriteStore::record_command_run) is the first
    /// writer, so the count is a real one on both stores now.
    pub command_runs: u64,
    /// `item_note` rows.
    pub notes: u64,
    /// `item_revision` rows.
    pub revisions: u64,
    /// `item_link` rows, tombstones included.
    pub links: u64,
    /// `document` rows.
    pub documents: u64,
    /// `item_artifact_link` rows whose from-item **or** document is in the project, tombstones
    /// included, as `item_requirements` (MOD-150 M3 D8).
    pub document_links: u64,
    /// `requirement_spec` rows (0 or 1), MOD-38.
    pub requirement_specs: u64,
    /// `requirement_area` rows.
    pub requirement_areas: u64,
    /// `requirement_key_counter` rows, which cascade from `requirement_area`.
    pub requirement_key_counters: u64,
    /// `requirement_child_counter` rows of the project's requirements, which cascade from
    /// `requirement` (MOD-149).
    pub requirement_child_counters: u64,
    /// `requirement` rows.
    pub requirements: u64,
    /// `requirement_revision` rows of the project's requirements.
    pub requirement_revisions: u64,
    /// `item_requirement` rows whose item **or** requirement is in the project, tombstones
    /// included: a cross-project citation goes with either end, as `links` does.
    pub item_requirements: u64,
    /// `memory_entry` rows of the project, every state (MOD-163 plan D8).
    pub memory_entries: u64,
    /// `memory_entry_revision` rows of those entries.
    pub memory_revisions: u64,
    /// `run_plan` rows of the project's runs, every status (MOD-139 plan D5).
    pub run_plans: u64,
}

/// Field-wise sum (MOD-147 A1): a workspace's reach is its own part plus its scope row's project
/// reach. Destructured exhaustively, so a field added above cannot be left out of the sum.
impl std::ops::Add for DeleteReach {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        let Self {
            workspace_links,
            workspace_box_paths,
            items,
            item_key_counters,
            item_kinds,
            step_graphs,
            phases,
            phase_agents,
            prompt_templates,
            repos,
            repo_box_paths,
            skill_bindings,
            runs,
            run_steps,
            session_events,
            run_step_commits,
            run_step_trees,
            command_runs,
            notes,
            revisions,
            links,
            documents,
            document_links,
            requirement_specs,
            requirement_areas,
            requirement_key_counters,
            requirement_child_counters,
            requirements,
            requirement_revisions,
            item_requirements,
            memory_entries,
            memory_revisions,
            run_plans,
        } = self;
        Self {
            workspace_links: workspace_links + other.workspace_links,
            workspace_box_paths: workspace_box_paths + other.workspace_box_paths,
            items: items + other.items,
            item_key_counters: item_key_counters + other.item_key_counters,
            item_kinds: item_kinds + other.item_kinds,
            step_graphs: step_graphs + other.step_graphs,
            phases: phases + other.phases,
            phase_agents: phase_agents + other.phase_agents,
            prompt_templates: prompt_templates + other.prompt_templates,
            repos: repos + other.repos,
            repo_box_paths: repo_box_paths + other.repo_box_paths,
            skill_bindings: skill_bindings + other.skill_bindings,
            runs: runs + other.runs,
            run_steps: run_steps + other.run_steps,
            session_events: session_events + other.session_events,
            run_step_commits: run_step_commits + other.run_step_commits,
            run_step_trees: run_step_trees + other.run_step_trees,
            command_runs: command_runs + other.command_runs,
            notes: notes + other.notes,
            revisions: revisions + other.revisions,
            links: links + other.links,
            documents: documents + other.documents,
            document_links: document_links + other.document_links,
            requirement_specs: requirement_specs + other.requirement_specs,
            requirement_areas: requirement_areas + other.requirement_areas,
            requirement_key_counters: requirement_key_counters + other.requirement_key_counters,
            requirement_child_counters: requirement_child_counters
                + other.requirement_child_counters,
            requirements: requirements + other.requirements,
            requirement_revisions: requirement_revisions + other.requirement_revisions,
            item_requirements: item_requirements + other.item_requirements,
            memory_entries: memory_entries + other.memory_entries,
            memory_revisions: memory_revisions + other.memory_revisions,
            run_plans: run_plans + other.run_plans,
        }
    }
}

/// Where a setting lives (D8): an `app_setting` row, one key of `project.settings`, or
/// `step_graph_phase.token_budget`.
///
/// The PRD writes the phase id as `StepGraphPhaseId`; the newtype in this tree is [`PhaseId`] and
/// the seam uses the tree's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingRung {
    /// One `app_setting` row, keyed by [`SettingKey::key`].
    App,
    /// One key of a project's `settings` document, keyed by
    /// [`SettingSpec::project_key`](crate::prompt::settings::SettingSpec::project_key).
    Project(ProjectId),
    /// `step_graph_phase.token_budget` of one phase.
    Phase(PhaseId),
}

impl SettingRung {
    /// The flag [`validate`] checks against
    /// [`SettingSpec::rungs`](crate::prompt::settings::SettingSpec::rungs).
    #[must_use]
    pub const fn flag(self) -> Rungs {
        match self {
            Self::App => Rungs::APP,
            Self::Project(_) => Rungs::PROJECT,
            Self::Phase(_) => Rungs::PHASE,
        }
    }
}

/// One setting as stored, with the token a later [`WriteStore::set_setting`],
/// [`WriteStore::clear_setting`] or [`WriteStore::set_box_probe_spec`] must present.
///
/// `value: None` is "the rung's row exists but holds no value for this key", which is a different
/// fact from the row not existing at all — the first means the rung below answers, the second
/// means there is nothing on this rung to compare against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSetting {
    /// The stored JSON, or `None` when this rung holds no value for the key.
    pub value: Option<Value>,
    /// The rung row's `updated_at`: the CAS token, never written by hand.
    pub updated_at: DateTime<Utc>,
}

/// MOD-12 M2 D9: where a queue key is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueTarget {
    /// One `app_setting` row, keyed by [`QueueSetting::as_str`].
    App,
    /// One key of a project's `settings`.
    Project(ProjectId),
    /// One key of a box's `settings` (this user's boxes only, [`WriteStore::edit_box`]'s reach).
    Box(BoxId),
}

impl QueueTarget {
    /// The keys this target takes, in row order.
    #[must_use]
    pub const fn keys(self) -> &'static [QueueSetting] {
        match self {
            Self::App => &QueueSetting::APP_KEYS,
            Self::Project(_) => &QueueSetting::PROJECT_KEYS,
            Self::Box(_) => &QueueSetting::BOX_KEYS,
        }
    }

    /// The word the refusals name this target by: `app`, `project` or `box`.
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Project(_) => "project",
            Self::Box(_) => "box",
        }
    }
}

/// MOD-12 M2 D9: the compare-and-set token a queue write presents and a read answers. Two kinds
/// because the box target's guard is `box.edit_version` ([`WriteStore::edit_box`]'s) and the
/// others' is the row's `updated_at` ([`WriteStore::set_setting`]'s rungs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueToken {
    /// `app_setting.updated_at` or `project.updated_at`. `None` is "I expect no row": accepted on
    /// an `App` set only, as `set_setting`'s `expected: None`.
    Stamp(Option<DateTime<Utc>>),
    /// `box.edit_version`.
    EditVersion(i32),
}

/// MOD-12 M2 D9: one queue key as stored, with its token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueStored {
    /// The stored JSON; `None` when the target's row holds no value for the key.
    pub value: Option<Value>,
    /// The token the next write presents. After an `App` clear: `Stamp(None)`.
    pub token: QueueToken,
}

/// MOD-12 M2 D9: the sentence for `key` on a `target` that does not take it, or `None`.
#[must_use]
pub fn queue_target_refusal(key: QueueSetting, target: QueueTarget) -> Option<String> {
    (!target.keys().contains(&key)).then(|| {
        format!(
            "`{key}` is not a{} {} setting",
            article(target),
            target.kind()
        )
    })
}

/// `a` or `an` before [`QueueTarget::kind`].
const fn article(target: QueueTarget) -> &'static str {
    match target {
        QueueTarget::App => "n",
        QueueTarget::Project(_) | QueueTarget::Box(_) => "",
    }
}

/// MOD-12 M2 D9: the sentence for a token of the wrong kind for `target` (an `EditVersion` on
/// `App`/`Project`, a `Stamp` on `Box`, `Stamp(None)` on `Project`, or on any clear), or `None`.
#[must_use]
pub fn queue_token_refusal(
    key: QueueSetting,
    target: QueueTarget,
    token: QueueToken,
    clearing: bool,
) -> Option<String> {
    let kind = target.kind();
    let (needs, why) = match (target, token) {
        (QueueTarget::App, QueueToken::EditVersion(_)) => (
            "the app_setting row's `updated_at`",
            "`edit_version` guards a box",
        ),
        (QueueTarget::App, QueueToken::Stamp(None)) if clearing => (
            "the app_setting row's `updated_at`",
            "a clear removes a row, and `Stamp(None)` expects none",
        ),
        (QueueTarget::Project(_), QueueToken::EditVersion(_)) => {
            ("the project's `updated_at`", "`edit_version` guards a box")
        }
        (QueueTarget::Project(_), QueueToken::Stamp(None)) => (
            "the project's `updated_at`",
            "a project exists before its settings, so `Stamp(None)` is no insert",
        ),
        (QueueTarget::Box(_), QueueToken::Stamp(_)) => (
            "the box's `edit_version`",
            "`updated_at` guards an app_setting row or a project",
        ),
        _ => return None,
    };
    Some(format!("`{key}` on {kind} needs {needs}: {why}"))
}

#[cfg(test)]
mod tests {
    use super::{
        LIVE_RUN_STATUSES, checklist_turn_needs_a_graph_run, coordinator_turn_interrupted,
        not_startable, project_slug_is_reserved, project_slug_refusal, run_workspace_for,
        scope_row_is_deleted_with_its_workspace, startable, workspace_gone, workspace_has_live_run,
        workspace_has_stopped_run,
    };
    use crate::model::{ItemState, RunStatus, Status, WorkspaceId};
    use crate::store::StoreError;

    /// MOD-136 M3 S2: the two sentences a turn's store writes and refuses with, word for word.
    #[test]
    fn the_coordinator_turn_sentences_are_pinned() {
        assert_eq!(
            checklist_turn_needs_a_graph_run(),
            "a checklist turn is opened for a graph run of the coordinator's project"
        );
        assert_eq!(
            coordinator_turn_interrupted(),
            "interrupted: the process hosting this coordinator turn stopped"
        );
    }

    /// MOD-136 M4 S2: the five sentences a relay is refused with, word for word.
    #[test]
    fn the_relay_sentences_are_pinned() {
        use super::{
            relay_is_one_hop, relay_needs_a_workspace_turn, relay_target_not_below,
            relayed_turn_is_not_a_checklist, relayed_turn_needs_a_lease,
        };
        assert_eq!(
            relay_needs_a_workspace_turn(),
            "a relay is opened by a workspace coordinator's live turn"
        );
        assert_eq!(relay_is_one_hop(), "a relayed turn is not relayed again");
        assert_eq!(
            relay_target_not_below("vulkan-tutorials", "@platform"),
            "`vulkan-tutorials` is not a project of the `@platform` coordinator's workspace"
        );
        assert_eq!(
            relayed_turn_is_not_a_checklist(),
            "a relayed turn is not a checklist turn"
        );
        assert_eq!(
            relayed_turn_needs_a_lease(),
            "a relayed turn is started under its host's lease"
        );
    }

    /// MOD-147 D8: a scope row's runs carry its workspace (`None` filled, another refused); a
    /// user project keeps whatever was asked.
    #[test]
    fn run_workspace_for_fills_keeps_and_refuses() {
        let (a, w, x) = (WorkspaceId::new(), WorkspaceId::new(), WorkspaceId::new());
        assert_eq!(run_workspace_for(None, None), Ok(None));
        assert_eq!(run_workspace_for(None, Some(a)), Ok(Some(a)));
        assert_eq!(run_workspace_for(Some(w), None), Ok(Some(w)));
        assert_eq!(run_workspace_for(Some(w), Some(w)), Ok(Some(w)));
        assert_eq!(run_workspace_for(Some(w), Some(x)), Err(x));
    }

    /// MOD-144 Δ8: only an `open` item with no live graph run may start; every refusal names the
    /// item and its derived state by its word, never a stored `item.status`.
    #[test]
    fn startable_admits_only_an_open_item_with_no_live_run() {
        assert!(startable("HTUI-1", Status::Open, None).is_ok());
        assert_eq!(
            LIVE_RUN_STATUSES.to_vec(),
            RunStatus::ALL
                .iter()
                .copied()
                .filter(|status| status.is_active())
                .collect::<Vec<_>>(),
            "the live set is `is_active`"
        );
        let refusal =
            |status: Status, live: Option<RunStatus>| match startable("HTUI-1", status, live) {
                Err(StoreError::Constraint(sentence)) => sentence,
                other => {
                    panic!("({status}, {live:?}) must be refused as Constraint, got {other:?}")
                }
            };
        for live in LIVE_RUN_STATUSES {
            assert_eq!(
                refusal(Status::Open, Some(live)),
                not_startable("HTUI-1", ItemState::of(Status::Open, Some(live)))
            );
        }
        assert_eq!(
            refusal(Status::Open, Some(RunStatus::Running)),
            "item HTUI-1 is `running`: a live run holds it"
        );
        assert_eq!(
            refusal(Status::Open, Some(RunStatus::AwaitingApproval)),
            "item HTUI-1 is `needs you`: a live run holds it"
        );
        for live in core::iter::once(None).chain(LIVE_RUN_STATUSES.map(Some)) {
            assert_eq!(
                refusal(Status::Blocked, live),
                "item HTUI-1 is `blocked`: unblock it first"
            );
            assert_eq!(refusal(Status::Closed, live), "item HTUI-1 is `closed`");
        }
    }

    /// MOD-147 A1: the refusal counts the live runs, `1 live run` / `2 live runs`, and never
    /// says "stop": a `stopped` run is live too (R1 M2), so stopping it cannot clear the refusal.
    #[test]
    fn workspace_has_live_run_counts_runs() {
        assert_eq!(
            workspace_has_live_run("shop", 1),
            "workspace `shop` has 1 live run; finish or cancel it before deleting the workspace"
        );
        assert_eq!(
            workspace_has_live_run("shop", 3),
            "workspace `shop` has 3 live runs; finish or cancel them before deleting the \
             workspace"
        );
    }

    /// MOD-125 M2 D10: the gone-workspace refusal names what to do.
    #[test]
    fn workspace_gone_says_switch_workspace() {
        assert_eq!(
            workspace_gone(),
            "this workspace no longer exists: switch workspace"
        );
    }

    /// MOD-125 M2 D9: the stopped-run refusal counts its runs; M3 F2: it names the direct
    /// cancel first, then the resume.
    #[test]
    fn workspace_has_stopped_run_counts_runs() {
        assert_eq!(
            workspace_has_stopped_run("shop", 1),
            "workspace `shop` has 1 stopped run; cancel it, or resume the workspace and let it \
             finish, before deleting the workspace"
        );
        assert_eq!(
            workspace_has_stopped_run("shop", 2),
            "workspace `shop` has 2 stopped runs; cancel them, or resume the workspace and let \
             them finish, before deleting the workspace"
        );
    }

    /// MOD-147 D3 / A2: the reserved-slug judge refuses only the scope-row form, and the
    /// scope-row delete names both rows.
    #[test]
    fn scope_row_sentences_name_the_rows() {
        assert_eq!(project_slug_refusal("ops"), None);
        assert_eq!(
            project_slug_refusal("@ops"),
            Some(project_slug_is_reserved("@ops"))
        );
        assert_eq!(
            project_slug_is_reserved("@ops"),
            "project.slug `@ops` starts with `@`, which is reserved for a workspace's scope row"
        );
        assert_eq!(
            scope_row_is_deleted_with_its_workspace("@shop"),
            "project `@shop` is workspace `shop`'s own scope row; delete the workspace instead"
        );
    }

    // ---- MOD-139 M1: divided fan-out's records (plan D1, D4, D6) ----

    /// MOD-139 D6: a reserved template name is refused before the planner suffix, and a plain name
    /// (`plan` included) passes.
    #[test]
    fn phase_name_refusal_names_the_template_role_first() {
        assert_eq!(
            super::phase_name_refusal("judge"),
            Some(super::reserved_phase_name("judge"))
        );
        assert_eq!(
            super::phase_name_refusal("implement:plan"),
            Some(super::plan_suffix_phase_name("implement:plan"))
        );
        assert_eq!(
            super::plan_suffix_phase_name("implement:plan"),
            "`implement:plan` ends in `:plan`, which names a divided phase's planner, not a phase"
        );
        assert_eq!(super::phase_name_refusal("implement"), None);
        assert_eq!(super::phase_name_refusal("plan"), None);
    }

    /// MOD-139 D4 (blueprint P-7): `insert_run_plan`'s shape rules, judged before any read.
    #[test]
    fn run_plan_refusal_refuses_negatives_and_nul() {
        use crate::model::{NewRunPlan, PlanScope, RunId, RunPlanId, StepId};
        use serde_json::json;
        let clean = NewRunPlan {
            id: RunPlanId::new(),
            run_id: RunId::new(),
            revision: 0,
            planner_step_id: StepId::new(),
            scope: PlanScope::Parts,
            base_position: 3,
            body: json!({"parts": [{"key": "api"}]}),
            digest: "sha256:abc".to_owned(),
        };
        assert_eq!(super::run_plan_refusal(&clean), None);
        let refused = |plan: NewRunPlan| super::run_plan_refusal(&plan);
        assert_eq!(
            refused(NewRunPlan {
                revision: -1,
                ..clean.clone()
            }),
            Some("run_plan.revision must be 0 or more, not -1".to_owned())
        );
        assert_eq!(
            refused(NewRunPlan {
                base_position: -1,
                ..clean.clone()
            }),
            Some("run_plan.base_position must be 0 or more, not -1".to_owned())
        );
        assert_eq!(
            refused(NewRunPlan {
                digest: "sha\u{0}".to_owned(),
                ..clean.clone()
            }),
            Some(super::has_nul("run_plan.digest"))
        );
        assert_eq!(
            refused(NewRunPlan {
                body: json!({"a": ["x\u{0}"]}),
                ..clean.clone()
            }),
            Some(super::has_nul("run_plan.body"))
        );
        assert_eq!(
            refused(NewRunPlan {
                body: json!({"k\u{0}": 1}),
                ..clean.clone()
            }),
            Some(super::has_nul("run_plan.body"))
        );
        assert_eq!(
            super::planner_not_in_run(clean.planner_step_id, clean.run_id),
            format!(
                "planner step {} is not a step of run {}",
                clean.planner_step_id, clean.run_id
            )
        );
        assert_eq!(
            super::plan_revision_taken(clean.run_id, 2),
            format!("run {} already has plan revision 2", clean.run_id)
        );
    }

    /// MOD-139 D1, D4 (blueprint P-7): the part and stage CHECKs of `0029_divided_fanout.sql`,
    /// worded once for both stores.
    #[test]
    fn run_step_refusal_mirrors_the_0028_checks() {
        use crate::model::{NewRunStep, RunId, StepId, StepRole};
        let row =
            |role: StepRole, position: i32, parent: Option<StepId>, key: Option<&str>| NewRunStep {
                id: StepId::new(),
                run_id: RunId::new(),
                position,
                attempt: 1,
                fanout_index: 0,
                phase_name: "implement".to_owned(),
                agent_id: None,
                model: None,
                role,
                parent_step_id: parent,
                node_key: key.map(str::to_owned),
            };
        let refused = |new: NewRunStep| super::run_step_refusal(&new);
        let parent = Some(StepId::new());

        // Accepted: the shapes §T1.2 probe 3 wrote, and an ordinary step.
        assert_eq!(refused(row(StepRole::Step, 0, None, None)), None);
        assert_eq!(refused(row(StepRole::Planner, 1, None, None)), None);
        assert_eq!(
            refused(row(StepRole::Part, 5, parent, Some("implement/api"))),
            None
        );
        // MOD-164 D3: capture at -4; nothing binds a key to its position, so -4/pick passes too.
        // MOD-166 M2 D1: revalidate at -5, and (as the CHECK) at any other stage position.
        for (position, key) in [
            (-5, "revalidate"),
            (-1, "revalidate"),
            (-5, "capture"),
            (-4, "capture"),
            (-4, "pick"),
            (-3, "pick"),
            (-2, "prepare"),
            (-1, "collect"),
        ] {
            assert_eq!(
                refused(row(StepRole::Stage, position, None, Some(key))),
                None,
                "{key} at {position}"
            );
        }

        // chk_run_step_part.
        let part = "a part step names its parent step and its node key";
        assert_eq!(
            refused(row(StepRole::Part, 5, None, Some("implement/api"))).as_deref(),
            Some(part)
        );
        assert_eq!(
            refused(row(StepRole::Part, 5, parent, None)).as_deref(),
            Some(part)
        );

        // The self-parent CHECK (MOD-139 M1 R1): any other step may be the parent, never the row
        // itself, whatever its role.
        assert_eq!(refused(row(StepRole::Consult, 2, parent, None)), None);
        let own = "a step is not its own parent";
        for (role, key) in [
            (StepRole::Step, None),
            (StepRole::Consult, None),
            (StepRole::Part, Some("implement/api")),
        ] {
            let mut new = row(role, 2, None, key);
            new.parent_step_id = Some(new.id);
            assert_eq!(refused(new).as_deref(), Some(own), "{role}");
        }

        // chk_run_step_stage.
        assert_eq!(
            refused(row(StepRole::Stage, 0, None, Some("pick"))).as_deref(),
            Some("a stage step sits at position -5, -4, -3, -2 or -1, not 0")
        );
        assert_eq!(
            refused(row(StepRole::Stage, -6, None, Some("capture"))).as_deref(),
            Some("a stage step sits at position -5, -4, -3, -2 or -1, not -6")
        );
        assert_eq!(
            refused(row(StepRole::Step, -4, None, None)).as_deref(),
            Some("position -4 is reserved for stage steps, not a step step")
        );
        assert_eq!(
            refused(row(StepRole::Step, -1, None, None)).as_deref(),
            Some("position -1 is reserved for stage steps, not a step step")
        );
        assert_eq!(
            refused(row(StepRole::Planner, -2, None, None)).as_deref(),
            Some("position -2 is reserved for stage steps, not a planner step")
        );
        assert_eq!(
            refused(row(StepRole::Stage, -1, None, Some("nope"))).as_deref(),
            Some(
                "a stage step's node key is revalidate, capture, pick, prepare or collect, not `nope`"
            )
        );
        assert_eq!(
            refused(row(StepRole::Stage, -1, None, None)).as_deref(),
            Some(
                "a stage step's node key is revalidate, capture, pick, prepare or collect, not none"
            )
        );

        // The NUL Postgres `text` cannot hold.
        assert_eq!(
            refused(row(StepRole::Part, 5, parent, Some("a\u{0}b"))),
            Some(super::has_nul("run_step.node_key"))
        );
    }

    // ---- MOD-139 M2: admission (plan D9) ----

    /// An admission of one `New` revision 0 with one clean part at 5, for the shape tests.
    fn clean_admission() -> crate::model::PlanAdmission {
        use crate::model::{
            NewRunPlan, NewRunStep, PlanAdmission, PlanScope, PlanToAdmit, RunId, RunPlanId,
            StepId, StepRole,
        };
        use serde_json::json;
        let run_id = RunId::new();
        let planner = StepId::new();
        PlanAdmission {
            run_id,
            planner_step_id: planner,
            plan: PlanToAdmit::New(NewRunPlan {
                id: RunPlanId::new(),
                run_id,
                revision: 0,
                planner_step_id: planner,
                scope: PlanScope::Parts,
                base_position: 5,
                body: json!({"scope": "parts", "parts": []}),
                digest: "sha256:abc".to_owned(),
            }),
            base_refs: json!({"repo": "abc"}),
            parts: vec![NewRunStep {
                id: StepId::new(),
                run_id,
                position: 5,
                attempt: 1,
                fanout_index: 0,
                phase_name: "implement/api".to_owned(),
                agent_id: None,
                model: None,
                role: StepRole::Part,
                parent_step_id: Some(planner),
                node_key: Some("implement/api".to_owned()),
            }],
            at: chrono::DateTime::UNIX_EPOCH,
        }
    }

    /// MOD-139 M2 D9 (blueprint §1.3): one assertion per shape rule, in its order.
    #[test]
    fn plan_admission_refusal_judges_the_shape_in_order() {
        use crate::model::{PlanAdmission, PlanToAdmit, RunId, StepId, StepRole};
        use serde_json::json;
        let clean = clean_admission();
        assert_eq!(super::plan_admission_refusal(&clean), None);
        let refused = |admission: PlanAdmission| super::plan_admission_refusal(&admission);
        let with_plan = |edit: &dyn Fn(&mut crate::model::NewRunPlan)| {
            let mut admission = clean.clone();
            let PlanToAdmit::New(plan) = &mut admission.plan else {
                unreachable!("clean_admission admits a New plan")
            };
            edit(plan);
            admission
        };

        // (1) A New plan's own rules come first, even when its run also mismatches.
        assert_eq!(
            refused(with_plan(&|plan| {
                plan.revision = -1;
                plan.run_id = RunId::new();
            })),
            Some("run_plan.revision must be 0 or more, not -1".to_owned())
        );
        // (2) A New plan naming another run, or another planner.
        let PlanToAdmit::New(plan) = &clean.plan else {
            unreachable!("clean_admission admits a New plan")
        };
        assert_eq!(
            refused(with_plan(&|plan| plan.run_id = RunId::new())),
            Some(super::admission_plan_mismatch(plan.id))
        );
        assert_eq!(
            refused(with_plan(&|plan| plan.planner_step_id = StepId::new())),
            Some(super::admission_plan_mismatch(plan.id))
        );
        // (3) No part, even with a bad `base_refs`.
        assert_eq!(
            refused(PlanAdmission {
                parts: Vec::new(),
                base_refs: json!([]),
                ..clean.clone()
            })
            .as_deref(),
            Some("an admission inserts at least one part step")
        );
        // (4) `base_refs` an object of strings (empty allowed, P-2).
        let refs = "an admitted plan's base_refs is an object of repo ids to commit strings";
        for bad in [json!([]), json!({"r": 1}), json!(null), json!("abc")] {
            assert_eq!(
                refused(PlanAdmission {
                    base_refs: bad.clone(),
                    ..clean.clone()
                })
                .as_deref(),
                Some(refs),
                "{bad}"
            );
        }
        assert_eq!(
            refused(PlanAdmission {
                base_refs: json!({}),
                ..clean.clone()
            }),
            None
        );
        // (5) A NUL in a commit string or a repo key.
        for bad in [json!({"r": "a\u{0}"}), json!({"r\u{0}": "a"})] {
            assert_eq!(
                refused(PlanAdmission {
                    base_refs: bad,
                    ..clean.clone()
                }),
                Some(super::has_nul("run_plan.base_refs"))
            );
        }
        // (6) Per part: run_step_refusal first (a stage part at 5)…
        let with_part = |edit: &dyn Fn(&mut crate::model::NewRunStep)| {
            let mut admission = clean.clone();
            edit(&mut admission.parts[0]);
            admission
        };
        assert_eq!(
            refused(with_part(&|part| {
                part.role = StepRole::Stage;
                part.run_id = RunId::new();
            }))
            .as_deref(),
            Some("a stage step sits at position -5, -4, -3, -2 or -1, not 5")
        );
        // …then the role…
        let part = clean.parts[0].id;
        assert_eq!(
            refused(with_part(&|part| part.role = StepRole::Step)),
            Some(super::step_not_a_part(part, StepRole::Step))
        );
        // …then the run…
        assert_eq!(
            refused(with_part(&|part| {
                part.run_id = RunId::new();
                part.parent_step_id = Some(StepId::new());
            })),
            Some(super::part_of_another_run(part, clean.run_id))
        );
        // …then the parent.
        assert_eq!(
            refused(with_part(&|part| part.parent_step_id = Some(StepId::new()))),
            Some(super::part_of_another_planner(part, clean.planner_step_id))
        );
        // A later part is judged too, after the first passes.
        let mut second = clean.clone();
        let mut extra = second.parts[0].clone();
        extra.id = StepId::new();
        extra.position = 6;
        extra.role = StepRole::Integrate;
        extra.parent_step_id = None;
        let extra_id = extra.id;
        second.parts.push(extra);
        assert_eq!(
            refused(second),
            Some(super::step_not_a_part(extra_id, StepRole::Integrate))
        );
        // A `Proposed` plan has no plan shape to judge.
        assert_eq!(
            refused(PlanAdmission {
                plan: PlanToAdmit::Proposed(crate::model::RunPlanId::new()),
                ..clean.clone()
            }),
            None
        );
    }

    /// MOD-139 M2 D9 (blueprint §1.3): each admission sentence's exact bytes.
    #[test]
    fn the_admission_sentences_are_pinned() {
        use crate::model::{PlanStatus, RunId, RunPlanId, StepId, StepRole, StepStatus};
        let (plan, step, run, planner) =
            (RunPlanId::new(), StepId::new(), RunId::new(), StepId::new());
        assert_eq!(
            super::admission_plan_mismatch(plan),
            format!("plan {plan} names another run or planner step than its admission")
        );
        assert_eq!(
            super::step_not_a_part(step, StepRole::Planner),
            format!("step {step} is a planner step; an admission inserts part steps only")
        );
        assert_eq!(
            super::part_of_another_run(step, run),
            format!("part step {step} is not a step of run {run}")
        );
        assert_eq!(
            super::part_of_another_planner(step, planner),
            format!("part step {step} is not under planner step {planner}")
        );
        assert_eq!(
            super::planner_not_running(planner, StepStatus::Pending),
            format!("planner step {planner} is pending; an admission needs it running")
        );
        assert_eq!(
            super::plan_not_this_planners(plan, planner),
            format!("plan {plan} is not a plan of planner step {planner}")
        );
        assert_eq!(
            super::plan_not_proposed(plan, PlanStatus::Abandoned),
            format!("plan {plan} is abandoned; only a proposed plan is admitted")
        );
        assert_eq!(
            super::planner_already_admitted(planner, 0),
            format!("planner step {planner} already admitted plan revision 0")
        );
    }

    /// MOD-166 D4 step 3b: the stamps keep the requested order, drop an uncited key, a repeat
    /// and a key two distinct requirements share (a requirement cited twice is one), and stop
    /// at `MEMORY_STAMPS_MAX`.
    #[test]
    fn run_memory_stamps_keeps_unambiguous_cited_keys_in_order() {
        use crate::model::{MEMORY_STAMPS_MAX, RequirementId, RequirementStamp};

        let stamp = |key: &str, version: i32| RequirementStamp {
            requirement_id: RequirementId::new(),
            key: key.to_owned(),
            version,
        };
        let (a, b, shared_1, shared_2) = (
            stamp("R-A-1", 3),
            stamp("R-B-1", 1),
            stamp("R-S-1", 1),
            stamp("R-S-1", 2),
        );
        let cited = vec![a.clone(), b.clone(), a.clone(), shared_1, shared_2];
        let requested: Vec<String> = ["R-B-1", "R-X-9", "R-S-1", "R-A-1", "R-B-1"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            super::run_memory_stamps(&requested, &cited),
            vec![b, a],
            "cited keys once each in the order named; the shared key and the uncited one dropped"
        );

        let many: Vec<RequirementStamp> = (0..7).map(|n| stamp(&format!("R-M-{n}"), 1)).collect();
        let keys: Vec<String> = many.iter().map(|row| row.key.clone()).collect();
        assert_eq!(
            super::run_memory_stamps(&keys, &many),
            many[..MEMORY_STAMPS_MAX].to_vec(),
            "at most MEMORY_STAMPS_MAX, the first named"
        );
    }

    /// MOD-166 M3 R1a L3: the facts keys are trimmed, blank ones and repeats dropped, in order;
    /// more than `MEMORY_STAMPS_MAX` distinct is refused, and a huge list is refused as soon as
    /// the count passes the bound, never compared whole.
    #[test]
    fn memory_fact_keys_drops_blanks_and_repeats_and_stops_early() {
        use crate::model::MEMORY_STAMPS_MAX;

        let owned = |keys: &[&str]| keys.iter().map(|key| (*key).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            super::memory_fact_keys(&owned(&["", " R-A-1 ", "  ", "R-B-1", "R-A-1", "\t\n"])),
            Ok(owned(&["R-A-1", "R-B-1"])),
            "trimmed, blanks and repeats dropped, in order"
        );
        assert_eq!(
            super::memory_fact_keys(&owned(&["", " "])),
            Ok(Vec::new()),
            "only blanks is no key"
        );
        let five = owned(&["a", "", "b", "c", " ", "d", "e", "a", ""]);
        assert_eq!(
            super::memory_fact_keys(&five).map(|keys| keys.len()),
            Ok(MEMORY_STAMPS_MAX),
            "blanks do not count towards the bound"
        );
        assert_eq!(
            super::memory_fact_keys(&owned(&["a", "b", "c", "d", "e", "f"])),
            Err(super::memory_stamps_too_many()),
        );
        let huge: Vec<String> = (0..1_000_000).map(|n| format!("R-H-{n}")).collect();
        assert_eq!(
            super::memory_fact_keys(&huge),
            Err(super::memory_stamps_too_many()),
            "a huge list is refused at the sixth distinct key"
        );
    }

    /// MOD-166 D4 step 3a: a pin is a non-blank commit and 1 to 5 distinct normalised paths.
    #[test]
    fn memory_pin_is_well_formed_wants_a_commit_and_normalised_paths() {
        use crate::model::{NewMemoryPin, RepoId};

        let pin = |commit: &str, paths: &[&str]| NewMemoryPin {
            repo_id: RepoId::new(),
            commit: commit.to_owned(),
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        };
        assert!(super::memory_pin_is_well_formed(&pin(
            "abc",
            &["src/lib.rs"]
        )));
        assert!(super::memory_pin_is_well_formed(&pin(
            "abc",
            &["a", "b", "c", "d", "e"]
        )));
        for (commit, paths) in [
            (" ", &["src/lib.rs"][..]),
            ("abc", &[][..]),
            ("abc", &["a", "b", "c", "d", "e", "f"][..]),
            ("abc", &["./src/lib.rs"][..]),
            ("abc", &["src/../lib.rs"][..]),
            ("abc", &["src/./lib.rs"][..]),
            ("abc", &["."][..]),
            ("abc", &["src/lib.rs", "docs/a.md", "src/lib.rs"][..]),
        ] {
            assert!(
                !super::memory_pin_is_well_formed(&pin(commit, paths)),
                "{commit:?} {paths:?} is refused"
            );
        }
    }
}
