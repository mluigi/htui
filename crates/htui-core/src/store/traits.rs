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
use serde::{Deserialize, Serialize};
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

mod bindings;
mod law;
mod memory;
mod queue;
mod skills;
mod targets;
mod write_store;
pub use bindings::*;
pub use law::*;
pub use memory::*;
pub use queue::*;
pub use skills::*;
pub use targets::*;
pub use write_store::*;

#[cfg(test)]
mod tests;
