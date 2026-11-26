//! `impl WriteStore for PgStore` (blueprint C.9): the three write paths of ANA-9 §4.1 and §4.2,
//! plus MOD-2's six (plan D3, `docs/ANA-4.md` §4.1).
//!
//! Each one is a **single statement**, so atomicity comes from Postgres rather than from an
//! explicit transaction: a `WITH ... RETURNING` CTE either lands whole or not at all, and under
//! `READ COMMITTED` the loser of a compare-and-set race blocks on the row lock, re-evaluates
//! `version = $2` against the committed value and matches nothing (ANA-9 §11.3). The exceptions are
//! MOD-2's chat-run pair, which writes one `run` and one `run_step` and therefore takes an explicit
//! transaction, and MOD-15's two deletes, which count and delete in one transaction **at
//! `REPEATABLE READ`** so that the two statements share a snapshot as well (review M1; see
//! [`begin_repeatable_read`]). MOD-7's `record_box_probe` is one more: it updates the `box` row and
//! replaces its `box_tool` set, so it takes a transaction too (plan D10). MOD-38's amend, withdraw
//! and `cite` also take one, because each decides a refusal on a row it has locked before it writes
//! (see [`revise_requirement`]).
//!
//! There is **no `DELETE FROM item`** in this file and none may be added: §4.1's "keys are never
//! reused" is enforced by the absence of the path, and the conformance case `no_delete_path` is
//! what pins it. Nor does any statement write `updated_at` on an update path - the `BEFORE UPDATE`
//! trigger of the migration owns it, and `RETURNING` sees the trigger-modified row.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, SubsecRound as _, TimeDelta, Utc};
use htui_core::model::ItemState;
use htui_core::model::StepRole;
use htui_core::model::box_::{ScopeRepo, no_checkout_of};
use htui_core::model::link::{
    ArtifactLinkKind, DocumentLink, DocumentRef, ItemArtifactLink, ItemLink, LinkKind,
    LinkedDocument, ProposeDocumentLink, ProposeLink, WithdrawDocumentLink, WithdrawLink,
};
use htui_core::model::split_qualified;
use htui_core::model::{
    Activation, Agent, AgentBox, AgentId, AnswerOutcome, BOX_PROBE_SPEC_KEY, BatchClose, BatchId,
    Binding, BindingChange, BindingKey, BindingRef, BoxEdit, BoxId, BoxProbe, BoxRecord, BoxRow,
    BoxSettings, BoxTool, CancelRequest, ChatRunSpec, CitationKind, Claim, CommandRun,
    CommandRunId, CommandRunStatus, DEFAULT_MAX_CONCURRENT_ITEMS, Document, Executor,
    FollowUpRequest, FollowUpSettle, GateOutcome, Isolation, Item, ItemId, ItemKind, ItemKindId,
    ItemKindPatch, ItemPatch, ItemRequirement, ItemRevision, MemoryBody, MemoryEntry,
    MemoryEntryId, MemoryKind, MemoryPatch, MemoryRevision, MemoryState, MemorySubject,
    MemorySupersede, MemoryUpdate, NewCommandRun, NewDocument, NewFollowUp, NewItem, NewItemKind,
    NewMemoryEntry, NewNote, NewOwnerDocument, NewPersona, NewProject, NewPromptTemplate, NewRepo,
    NewRequirement, NewRequirementArea, NewRun, NewRunStep, NewSkill, NewSkillVersion,
    NewStepGraph, NewWorkspace, Note, OpenPermission, OwnerDocument, PendingStop, PermissionChoice,
    PermissionId, PermissionStatus, Persona, PersonaId, PersonaPatch, PersonaPermission,
    PersonaTools, PhaseAgent, PhaseId, PhasePatch, Priority, Project, ProjectId, ProjectPatch,
    ProjectType, PromptTemplate, PromptTemplateId, QueueBatch, QueueEntry, QueueMove, QueueSetting,
    QueuedFollowUp, RelaySessionId, RelayView, Repo, RepoBoxPath, RepoId, RepoPatch, Requirement,
    RequirementArea, RequirementAreaId, RequirementId, RequirementPatch, RequirementRevision,
    RequirementSpec, RequirementState, RequirementUpdate, Resolution, Run, RunCommand,
    RunCommandId, RunCommandStatus, RunId, RunKind, RunMode, RunStatus, RunStep, RunStepCommit,
    RunStepTree, Scope, SessionEvent, SettleOutcome, Skill, SkillBindingId, SkillId, SkillPatch,
    SkillVersion, Status, StepGraph, StepGraphId, StepGraphPatch, StepGraphPhase, StepId,
    StepOpening, StepOutcome, StepPermission, StepStatus, StopMode, UserId, VerifyOutcome,
    WaitingPermission, Workspace, WorkspaceBoxPath, WorkspaceId, WorkspacePatch, WorkspaceProject,
    WorkspaceRunCounts, WorkspaceStop, canonical_declared_tags, missing_tags_failure, moved_order,
    overlaps, scope_of,
};
use htui_core::model::{ArtifactLinkId, DocumentId};
use htui_core::model::{
    AttachedBox, BoxChoice, BoxChoices, BoxKind, DEFAULT_TARGET_KEY, DefaultTarget, LivenessRead,
    LivenessWindows, NewChildBox, NewRemoteBox, NewRemoteContainer, NewTarget, RunEvidence,
    StepEvidence, Target, TargetEdit, TargetId, TargetKind, TargetProbe, TargetProbeOutcome,
    TargetSource, WaitBox, box_target_names, locator_refusal, probe_digest_refusal,
    probe_error_is_blank, probe_of_another_box, target_name_refusal, target_not_bound,
    target_takes_no_probe,
};
use htui_core::model::{
    COLLECT_KEY, CollectConsent, CollectSettle, CollectState, NewRunCollect, PREPARE_KEY,
    RequestCollect, RunCollect,
};
use htui_core::model::{COMMAND_LOG_STORE_MAX, CommandLog, StoredCommandLog};
use htui_core::model::{CloseOutAccept, IntegrateMode, Integration, IntegrationState, LandOutcome};
use htui_core::model::{
    Command, CommandId, CommandPatch, EnvPreset, EnvPresetId, EnvPresetPatch, NewCommand,
    NewEnvPreset, command_patch_refusal, env_preset_patch_refusal, new_command_refusal,
    new_env_preset_refusal,
};
use htui_core::model::{
    EdgeId, GraphBody, GraphScope, NodeBody, PhasePart, PlanScope, Split, StepGraphEdge,
    SubgraphSource,
};
use htui_core::model::{
    EnvValue, McpServer, McpServerId, McpServerPatch, McpTransport, NewMcpServer,
    mcp_server_patch_refusal, new_mcp_server_refusal,
};
use htui_core::model::{
    MEMORY_SHOWINGS_MAX, MEMORY_SHOWINGS_SCAN_RUNS, MemoryFacts, MemoryPinChange, MemoryShowing,
};
use htui_core::model::{
    MemoryPin, MemoryReconfirm, RequirementStamp, SuspectReason, TIMESTAMPTZ_DIGITS,
};
use htui_core::model::{NewRunPlan, PlanAdmission, PlanStatus, PlanToAdmit, RunPlan, RunPlanId};
use htui_core::prompt::DEFAULT_TEMPLATES;
use htui_core::prompt::settings::{SettingKey, rung_refusal, validate};
use htui_core::qdrant::{QDRANT_URL_KEY, QdrantUrl, StoredQdrantUrl};
use htui_core::seed;
use htui_core::store::traits::{
    BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN, BOX_PROBE_SPEC_NOT_AN_OBJECT, BOX_SETTINGS_NOT_AN_OBJECT,
    COMMAND_STALE_AFTER, EXECUTOR_MUST_BE_KNOWN, MAX_PARENT_DEPTH, batch_is_closed,
    close_out_landed_refusal, close_out_names_no_link, close_out_needs_a_link,
    command_finish_status, command_log_too_large, command_not_claimable, command_not_queued,
    document_needs_a_step, link_key, link_not_proposed_by_run, link_outside_reach,
    memory_entry_closed, memory_subject_taken, note_needs_a_step, parent_cycle, parent_too_deep,
    project_settings_not_an_object, reaped_note, reconfirm_saw_another_version, run_workspace_for,
    scope_row_run_workspace, second_canonical, second_parent, self_link, step_document_refusal,
    step_note_refusal, step_writes_own_item, workspace_prefix_taken,
};
use htui_core::store::traits::{
    DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN, TARGET_USER_DEFAULT, box_bound_to_other_target,
    box_hostname_is_blank, box_not_a_child_of, box_not_a_remote, box_target_is_remote,
    box_target_refused, child_box_needs_a_machine, has_nul, target_bound_elsewhere,
    target_built_in, target_has_remote_box, target_has_runs, target_in_use, target_name_taken,
    target_retired, target_takes_no_container, target_takes_no_machine,
    target_takes_no_remote_container, target_user_graph, target_user_item, target_user_project,
};
use htui_core::store::traits::{
    child_run_exists, child_run_half_linked, child_run_not_subgraph, child_run_step_elsewhere,
};
use htui_core::store::traits::{
    document_already_pinned, document_outside_reach, document_ref_label,
};
use htui_core::store::{
    BindingFacts, BindingHome, CasOutcome, DeleteReach, DeleteTarget, ParkOutcome, QueueStored,
    QueueTarget, QueueToken, ReadStore as _, Result, SettingRung, StepFence, StoreError,
    StoredSetting, TransitionLaw, UpdateOutcome, WriteStore, already_exists, branch_refusal,
    chat_step_status, check_attachment, citation_key, close_out_needs_a_summary, expected_on_row,
    failure_disagrees_with_status, finish_run_needs_a_terminal_status, graph_not_usable,
    illegal_move, invalid_area_code, invalid_prefix, item_has_a_live_run, item_kind_is_held,
    item_not_in_project, lease_ttl_micros, legal_move, new_persona_refusal, new_skill_refusal,
    not_a_fanout_candidate, not_a_terminal_status, persona_is_bound, persona_patch_refusal,
    phase_name_refusal, prompt_template_key, prompt_template_refusal, queue_target_refusal,
    queue_token_refusal, references_no_row, requirement_batch_empty, requirement_child_area,
    requirement_refines_outside_reach, requirement_withdrawn, resolution_not_closable,
    row_names_another_phase, row_names_another_step, run_is_terminal, run_step_refusal,
    skill_body_refusal, skill_patch_refusal, skill_version_key, startable, step_is_not_promotable,
    summary_names_another_item, winner_is_not_settled, withdrawn_requirement_cited,
};
use htui_core::store::{
    body_agent_refs, body_persona_refs, default_edges_follow, edge_predicate,
    graph_body_graph_refs, graph_body_shape_refusal, graph_body_topology_refusal,
    graph_body_walk_refusal, graph_name_is_taken, override_outside_project, phase_name_is_taken,
    phase_position_is_taken, phase_row_refusal, subgraph_graph_is_override,
    subgraph_graph_out_of_scope, subgraph_scope_reaches, workspace_graph_is_held,
    workspace_graph_is_held_by_graph,
};
use htui_core::store::{
    bundle_part_never_attaches, bundle_part_never_deletes, bundle_part_never_edits,
};
use htui_core::store::{
    plan_admission_refusal, plan_not_proposed, plan_not_this_planners, planner_already_admitted,
    planner_not_running, step_slot_is_taken,
};
use htui_core::store::{
    plan_revision_taken, planner_not_in_run, project_slug_refusal, run_plan_refusal,
    scope_row_is_deleted_with_its_workspace, scope_row_joins_no_workspace, scope_row_slug_is_fixed,
    workspace_gone, workspace_has_live_run, workspace_has_stopped_run,
};
use serde_json::Value;
use sqlx::types::Json;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use crate::error::map_sqlx;
use crate::pg::PgStore;
use crate::pg::read::{
    StepGraphRow, graph_body_on, graph_edges_on, phase_parts_on, phase_rows_on, step_graph_row_on,
};
use crate::pg::rows::{EnvPresetRow, KeyedBindingRow, McpServerRow, MemoryEntryRow, PersonaRow};
use htui_core::model::{
    CAPTURE_KEY, MEMORY_RUN_WRITE_CAP, MemoryEvidence, MemoryRevalidation, MemorySource,
    NewRunMemory, REVALIDATE_KEY, RunMemoryWrite,
};
use htui_core::store::traits::{
    MEMORY_ENTRY_HAS_NO_PIN, MEMORY_ENTRY_NOT_ACTIVE, MEMORY_ENTRY_NOT_SUSPECT,
    MEMORY_ENTRY_TRUSTED, MEMORY_EVIDENCE_OUTSIDE_THE_RUN, MEMORY_FACTS_PERSON_ONLY,
    MEMORY_NEEDS_A_CAPTURE_STEP, MEMORY_NEEDS_A_REVALIDATE_STEP, MEMORY_NOT_AUTO_RETIRABLE,
    MEMORY_NOT_MODEL_RETIRABLE, MEMORY_PIN_OUTSIDE_THE_PROJECT, MEMORY_PIN_REFUSED,
    MEMORY_SUPERSEDE_MOVED, memory_auto_retirable, memory_fact_keys, memory_model_retirable,
    memory_pin_commit, memory_pin_is_well_formed, memory_stamp_unknown, run_memory_carried_stamps,
    run_memory_held_by_a_person, run_memory_stamps,
};
use htui_core::store::traits::{
    files_changed_negative, new_repo_refusal, no_folder_copy, repo_archived, repo_in_use,
    repo_patch_refusal, step_has_trees, successor_not_live,
};

/// The refusal text for a kind that is unknown or belongs to another project.
///
/// ANA-9 §5.5 has no composite `(project_id, id)` key on `item_kind`, so this rule is an explicit
/// guard rather than a foreign key, on both write paths (blueprint H.13).
fn kind_not_in_project(kind: impl core::fmt::Display, project: impl core::fmt::Display) -> String {
    format!("item_kind `{kind}` does not exist in project `{project}`")
}

// ------------------------------------------------------------------------------------------------
// MOD-15 milestone 1 helpers (plan D3, D4, D8).
// ------------------------------------------------------------------------------------------------

/// MOD-106 P4: the project row every repo write locks first (`FOR NO KEY UPDATE`), so two
/// first-repo creates, or a create racing an archive, serialise on the project instead of one
/// dying on `uq_repo_primary` or `trg_repo_one_primary` at `COMMIT`. A missing project locks
/// nothing; the insert's foreign key refuses it.
async fn lock_repo_project(conn: &mut PgConnection, project: ProjectId) -> Result<()> {
    sqlx::query_scalar!(
        r#"SELECT 1 AS "one!" FROM project WHERE id = $1 FOR NO KEY UPDATE"#,
        project.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-106 P4: `id`'s project, then the project lock, then the row `FOR UPDATE`: the head of
/// [`WriteStore::update_repo`] and [`WriteStore::archive_repo`]. `NotFound` for an unknown id.
async fn locked_repo(conn: &mut PgConnection, id: RepoId) -> Result<Repo> {
    let not_found = || StoreError::NotFound {
        entity: "repo",
        id: id.to_string(),
    };
    let project = sqlx::query_scalar!(
        r#"SELECT project_id AS "project_id: ProjectId" FROM repo WHERE id = $1"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(not_found)?;
    lock_repo_project(&mut *conn, project).await?;
    sqlx::query_as!(
        Repo,
        r#"
        SELECT id         AS "id: RepoId",
               project_id AS "project_id: ProjectId",
               name,
               remote_url,
               default_branch,
               is_primary,
               archived_at,
               vcs        AS "vcs: htui_core::model::Vcs",
               integrate  AS "integrate: IntegrateMode",
               created_at,
               updated_at
          FROM repo
         WHERE id = $1
           FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(not_found)
}

/// Whether the caller's CAS token is the row's, as the `WHERE updated_at = $n` it stands for
/// compares: sqlx sends a timestamp truncated to the microsecond.
fn token_holds(row: DateTime<Utc>, expected: DateTime<Utc>) -> bool {
    row == expected.trunc_subsecs(TIMESTAMPTZ_DIGITS)
}

/// The other half of a compare-and-set that touched no row (D3).
///
/// `rows_affected() == 0` means **either** the token the caller edited from is spent **or** there
/// is no such row, and those are different answers: the first hands the editor the row to reload
/// from, the second says there is nothing to reload. One follow-up read decides, which is the same
/// shape [`WriteStore::transition`]'s `SELECT 1 FROM item` has carried since MOD-1 — and the reason
/// `Stale` and `NotFound` are never confused on this backend.
fn cas_miss<T>(
    current: Option<T>,
    entity: &'static str,
    id: impl core::fmt::Display,
) -> Result<CasOutcome<T>> {
    current
        .map(CasOutcome::Stale)
        .ok_or_else(|| StoreError::NotFound {
            entity,
            id: id.to_string(),
        })
}

/// The refusal a pair outside ANA-2 §4.3 gets, in plan D14's order (MOD-4 T2).
///
/// The law is checked **before** the update, so an illegal pair never writes; but precedence says
/// the row is looked up first, and an id that names nothing is [`StoreError::NotFound`] even when
/// its `(from, to)` is also illegal. `exists` is that lookup's answer, which the caller runs
/// because `query_scalar!` needs a literal table name.
///
/// The cost is one extra round trip on a path that is already an error: every legal `(from, to)`
/// goes straight to its compare-and-set and never reaches here (blueprint §3.6).
///
/// `refusal` is [`legal_move`]'s own error, never a second copy of the rule: plan D15 gives the
/// §4.3 tables one home that both stores call, so a change there reaches `PgStore` without anyone
/// remembering to make it twice. All this function decides is D14's precedence — which of the two
/// answers the caller gets.
fn refuse_illegal_move<T: TransitionLaw, R>(
    exists: bool,
    id: impl core::fmt::Display,
    refusal: StoreError,
) -> Result<R> {
    if exists {
        Err(refusal)
    } else {
        Err(StoreError::NotFound {
            entity: T::ENTITY,
            id: id.to_string(),
        })
    }
}

/// Takes the project's `run_step_commit` and `run_step_tree` rows out of the way before its
/// `DELETE FROM project`, on the delete's own transaction (MOD-4 T2).
///
/// Both tables reference `repo(id)` **without** `ON DELETE CASCADE` (`0001_init.sql:503`,
/// `0003_orchestration.sql:94`) - deliberately: a tree outlives its repo's rename, never its step.
/// A project delete cascades to `repo` *and* to `run_step` in one statement, and Postgres checks
/// each foreign key as the row it guards is reached rather than at the end of the statement. So a
/// project holding a tree or a commit against one of its **own** repos raised a bare `23503` and
/// could not be deleted at all, where PRD D13 promises a report. `pg_criteria.rs`'s
/// `project_delete_takes_everything_and_says_so` named the hazard and routed around it while
/// nothing in the tree wrote either table; MOD-4's
/// [`upsert_step_tree`](WriteStore::upsert_step_tree) and
/// [`record_commits`](WriteStore::record_commits) are what made it reachable, and this is the fix.
///
/// The predicate is [`project_reach`]'s own, the rows of the project's steps and so the rows it
/// counted, which is why "the counts shown are the counts the act took" still holds: these rows
/// would have been cascaded away by `run_step` anyway, and are merely taken a statement earlier. A
/// row belonging to
/// *another* project's step but pointing at this project's repo is not touched and still refuses
/// the delete, which is the honest answer: nothing counted it.
async fn release_repo_references(conn: &mut PgConnection, id: ProjectId) -> Result<()> {
    sqlx::query!(
        r#"
        WITH s AS (SELECT id FROM run_step
                    WHERE run_id IN (SELECT id FROM run
                                      WHERE project_id = $1
                                         OR item_id IN (SELECT id FROM item WHERE project_id = $1))),
             c AS (DELETE FROM run_step_commit WHERE run_step_id IN (SELECT id FROM s))
        DELETE FROM run_step_tree WHERE run_step_id IN (SELECT id FROM s)
        "#,
        id.as_uuid(),
    )
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// The existence check the two batch upserts shared, on **their own transaction** (MOD-4 T2); since
/// MOD-41 plan D1 they run [`step_fence`] instead, and this serves `record_command_run`,
/// `interrupt_step`, `close_out` and [`fenced_or_missing`].
///
/// `run_step_tree` and `run_step_commit` both hang off `run_step` by a foreign key, so an unknown
/// step would already be a `23503` - but that is [`StoreError::Constraint`] where the contract says
/// [`StoreError::NotFound`], and an **empty** batch inserts nothing and so would raise nothing at
/// all. One `SELECT 1` inside the transaction answers both, and answers them the same way for a
/// batch of zero rows as for a batch of ten.
async fn step_exists(conn: &mut PgConnection, step: StepId) -> Result<()> {
    sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
        .fetch_optional(conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run_step",
            id: step.to_string(),
        })?;
    Ok(())
}

/// MOD-77 plan D1: the lock [`step_fence`] takes on the step's row. The run's is always
/// `FOR SHARE`, and is always taken **after** the step's.
///
/// `FOR KEY SHARE` (review L1) is the lock an insert's foreign key takes on the step anyway. It
/// still conflicts with a park's `FOR UPDATE OF s`, so the writer queues at the step before it
/// touches the run (the step → run order), and it does not conflict with `FOR NO KEY UPDATE`, so a
/// reader-inserter does not serialise behind the step's own usage, settle and transition writes.
/// [`step_scope`] keeps MOD-11's `FOR SHARE OF s, r`: it is out of MOD-77's scope, and the
/// stronger step lock changes no lock order, only how much it waits.
#[derive(Clone, Copy, Debug)]
enum StepLock {
    /// `FOR KEY SHARE OF s FOR SHARE OF r`: the caller reads the step and inserts rows whose
    /// foreign key names it, and never updates it (`record_commits`, [`fenced_miss`]).
    KeyShare,
    /// `FOR NO KEY UPDATE OF s FOR SHARE OF r`: the caller goes on to `UPDATE run_step`
    /// (`upsert_step_tree`'s `isolation_path`), so it takes the update lock up front. A share
    /// lock upgraded later would deadlock two such writers of one step against each other.
    Update,
}

/// MOD-41 plan D1: `step` exists and its run carries `fence`'s lease, read under row locks on the
/// step and then the run, inside the caller's transaction, so an adoption cannot commit between
/// this check and the batch's writes. [`StoreError::NotFound`] first, then
/// [`StoreError::Fenced`]: `append_events`' order. The fenced twin of [`step_exists`], for
/// `upsert_step_tree`, `record_commits` and [`fenced_miss`]; `close_out` keeps the unfenced
/// check (blueprint B-1).
///
/// MOD-77 plan D1: the step is locked **before** the run, `park_step`'s `FOR UPDATE OF s, r`
/// order. MOD-41 locked the run alone (`FOR SHARE OF r`) and left the step to the writes that
/// follow: an insert's foreign key takes `FOR KEY SHARE` on it, and `upsert_step_tree`'s
/// `UPDATE run_step` a row lock. Against a park that held the step and waited for the run, that
/// closed a cycle and Postgres aborted one side (`40P01`). Holding the step first makes
/// whichever of the two reaches it first run to its commit. The clause order is load-bearing:
/// Postgres locks a joined row in the order the locking clauses are written. `lock` chooses the
/// step's mode ([`StepLock`]); `pg_criteria.rs`'s `upsert_step_tree_takes_the_step_first` and
/// `record_commits_takes_the_step_first` pin the order.
async fn step_fence(
    conn: &mut PgConnection,
    step: StepId,
    fence: StepFence,
    lock: StepLock,
) -> Result<()> {
    // Two statements, not one with a spliced clause: `query_scalar!` needs literal SQL.
    let owner = match lock {
        StepLock::KeyShare => {
            sqlx::query_scalar!(
                r#"SELECT r.lease_owner AS "lease_owner?"
                     FROM run_step s JOIN run r ON r.id = s.run_id
                    WHERE s.id = $1
                      FOR KEY SHARE OF s FOR SHARE OF r"#,
                step.as_uuid(),
            )
            .fetch_optional(conn)
            .await
        }
        StepLock::Update => {
            sqlx::query_scalar!(
                r#"SELECT r.lease_owner AS "lease_owner?"
                     FROM run_step s JOIN run r ON r.id = s.run_id
                    WHERE s.id = $1
                      FOR NO KEY UPDATE OF s FOR SHARE OF r"#,
                step.as_uuid(),
            )
            .fetch_optional(conn)
            .await
        }
    }
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run_step",
        id: step.to_string(),
    })?;
    if owner == fence.owner() {
        Ok(())
    } else {
        Err(StoreError::Fenced { step })
    }
}

/// MOD-132 M2 P5: the fence of a `run_collect` write, in one transaction with the write. The run
/// is read `FOR SHARE` (`insert_run_plan`'s statement, so an adoption cannot commit between the
/// check and the write); [`StoreError::NotFound`] for an unknown run, and on another owner's lease
/// [`StoreError::Fenced`] naming the run's `key` stage row, or the nil step when it has none
/// (MemStore's `stage_step_or_nil`).
async fn collect_fence(
    conn: &mut PgConnection,
    fence: StepFence,
    run: RunId,
    key: &str,
) -> Result<()> {
    let owner = sqlx::query_scalar!(
        r#"SELECT lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR SHARE"#,
        run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run",
        id: run.to_string(),
    })?;
    if owner == fence.owner() {
        return Ok(());
    }
    let step = sqlx::query_scalar!(
        r#"SELECT id AS "id: StepId" FROM run_step
            WHERE run_id = $1 AND role = 'stage' AND node_key = $2
            ORDER BY attempt DESC, id
            LIMIT 1"#,
        run.as_uuid(),
        key,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .unwrap_or_else(|| StepId::from_uuid(Uuid::nil()));
    Err(StoreError::Fenced { step })
}

/// A `run_collect` row as Postgres answers it, `consent` still JSON.
struct RunCollectRow {
    run_id: RunId,
    repo_id: RepoId,
    target_dir: String,
    run_branch: String,
    base: String,
    local_branch: String,
    state: CollectState,
    tip: Option<String>,
    rewritten_from: Option<String>,
    local_tip: Option<String>,
    config_paths: Vec<String>,
    refusal: Option<String>,
    consent: Option<Value>,
    requested_by: Option<UserId>,
    requested_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
}

impl RunCollectRow {
    /// The model row, its consent decoded.
    fn into_model(self) -> Result<RunCollect> {
        let consent = self
            .consent
            .map(serde_json::from_value::<CollectConsent>)
            .transpose()
            .map_err(|error| {
                StoreError::Backend(format!(
                    "run_collect.consent of ({}, {}) does not decode: {error}",
                    self.run_id, self.repo_id
                ))
            })?;
        Ok(RunCollect {
            run_id: self.run_id,
            repo_id: self.repo_id,
            target_dir: self.target_dir,
            run_branch: self.run_branch,
            base: self.base,
            local_branch: self.local_branch,
            state: self.state,
            tip: self.tip,
            rewritten_from: self.rewritten_from,
            local_tip: self.local_tip,
            config_paths: self.config_paths,
            refusal: self.refusal,
            consent,
            requested_by: self.requested_by,
            requested_at: self.requested_at,
            updated_at: self.updated_at,
        })
    }
}

/// MOD-147 D3: whether `to` is reachable from an item of `project`: `to` is in `project`, or in
/// the scope row or a member of a workspace holding `project` (its memberships, plus its owner
/// workspace when `project` is itself a scope row). A snapshot read: membership racing the link
/// is not locked, a link not being structural. [`StoreError::NotFound`] when `to` does not exist.
/// `propose_link` measures from the step's project, `close_out` (MOD-150 M2 D2) from the closing
/// item's. The SQL is the text `propose_link` held inline, indentation included, so its `.sqlx`
/// entry is unchanged; so are [`live_other_link`]'s and [`upsert_link`]'s.
async fn link_reaches(conn: &mut PgConnection, to: ItemId, project: ProjectId) -> Result<bool> {
    sqlx::query_scalar!(
        r#"
            SELECT (i.project_id = $2
                    OR EXISTS (
                         SELECT 1 FROM workspace w
                          WHERE (w.id IN (SELECT wp.workspace_id FROM workspace_project wp
                                           WHERE wp.project_id = $2)
                                 OR w.id = (SELECT p.owner_workspace_id FROM project p
                                             WHERE p.id = $2))
                            AND (w.id = (SELECT t.owner_workspace_id FROM project t
                                          WHERE t.id = i.project_id)
                                 OR EXISTS (SELECT 1 FROM workspace_project m
                                             WHERE m.workspace_id = w.id
                                               AND m.project_id = i.project_id))))
                   AS "reachable!"
              FROM item i
             WHERE i.id = $1
            "#,
        to.as_uuid(),
        project.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "item",
        id: to.to_string(),
    })
}

/// MOD-150 M3 D5: [`link_reaches`] measured on projects: whether a document of `target` is within
/// the reach of a step of `project`. The SQL is `link_reaches`' text with the `item i` join
/// replaced by the `target` parameter; `link_reaches` itself is unchanged, so its `.sqlx` entry
/// keeps its hash.
async fn project_reaches(
    conn: &mut PgConnection,
    target: ProjectId,
    project: ProjectId,
) -> Result<bool> {
    sqlx::query_scalar!(
        r#"
            SELECT ($1::uuid = $2::uuid
                    OR EXISTS (
                         SELECT 1 FROM workspace w
                          WHERE (w.id IN (SELECT wp.workspace_id FROM workspace_project wp
                                           WHERE wp.project_id = $2)
                                 OR w.id = (SELECT p.owner_workspace_id FROM project p
                                             WHERE p.id = $2))
                            AND (w.id = (SELECT t.owner_workspace_id FROM project t
                                          WHERE t.id = $1)
                                 OR EXISTS (SELECT 1 FROM workspace_project m
                                             WHERE m.workspace_id = w.id
                                               AND m.project_id = $1))))
                   AS "reachable!"
            "#,
        target.as_uuid(),
        project.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-150 M3 D3: whose documents a [`DocumentRef`] names: an item's (`item` set), or a
/// project's own (`item` `None`). `project` is the document rows' `project_id` either way.
#[derive(Debug, Clone, Copy)]
struct DocOwner {
    /// `document.project_id`.
    project: ProjectId,
    /// `document.item_id`.
    item: Option<ItemId>,
}

/// MOD-150 M3 D3, in the caller's transaction: `owner` as an item key first (`item_by_key`'s
/// rules: bare in `project`, a qualified key by its slug), else as an exact project slug (scope
/// rows included). `None` when it names neither; the callers answer that as
/// [`document_outside_reach`], so it reads as an owner outside the reach (R1 M1). A NUL names
/// nothing before a query sees it (Postgres would fail the parameter, `22021`).
async fn resolve_owner(
    conn: &mut PgConnection,
    project: ProjectId,
    owner: &str,
) -> Result<Option<DocOwner>> {
    if owner.contains('\0') {
        return Ok(None);
    }
    let item = match split_qualified(owner) {
        (None, key) => sqlx::query_scalar!(
            r#"SELECT id AS "id: ItemId" FROM item WHERE project_id = $1 AND key = $2"#,
            project.as_uuid(),
            key,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .map(|id| (id, project)),
        (Some(slug), key) => sqlx::query!(
            r#"
                SELECT i.id         AS "id: ItemId",
                       i.project_id AS "project_id: ProjectId"
                  FROM item i JOIN project p ON p.id = i.project_id
                 WHERE p.slug = $1 AND i.key = $2
                "#,
            slug,
            key,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .map(|row| (row.id, row.project_id)),
    };
    if let Some((item, project)) = item {
        return Ok(Some(DocOwner {
            project,
            item: Some(item),
        }));
    }
    Ok(sqlx::query_scalar!(
        r#"SELECT id AS "id: ProjectId" FROM project WHERE slug = $1"#,
        owner,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .map(|project| DocOwner {
        project,
        item: None,
    }))
}

/// MOD-150 M3 D3, in the caller's transaction so "latest" is read at write time: `owner`'s
/// document of `to.kind`, the named version or the latest. `NotFound { entity: "document" }`
/// when it has none, a kind holding a NUL included; asked only once the owner is in reach.
async fn resolve_document(
    conn: &mut PgConnection,
    owner: DocOwner,
    to: &DocumentRef,
) -> Result<DocumentId> {
    let missing = || StoreError::NotFound {
        entity: "document",
        id: document_ref_label(to),
    };
    if to.kind.contains('\0') {
        return Err(missing());
    }
    let owner_project = owner.item.is_none().then_some(owner.project);
    let row = sqlx::query!(
        r#"
        SELECT id         AS "id: DocumentId",
               project_id AS "project_id: ProjectId",
               item_id    AS "item_id: ItemId"
          FROM document
         WHERE kind = $3
           AND (item_id = $2::uuid
                OR ($2::uuid IS NULL AND item_id IS NULL AND project_id = $1::uuid))
           AND ($4::int IS NULL OR version = $4::int)
         ORDER BY version DESC
         LIMIT 1
        "#,
        owner_project.map(ProjectId::as_uuid),
        owner.item.map(ItemId::as_uuid),
        to.kind,
        to.version,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(missing)?;
    Ok(row.id)
}

/// MOD-150 M3 D2: the read shape of the document `item_artifact_link` row `link` pins, the
/// latest version of its owner and kind read now.
async fn linked_document_of(
    conn: &mut PgConnection,
    link: ArtifactLinkId,
) -> Result<LinkedDocument> {
    sqlx::query_as!(
        LinkedDocument,
        r#"
        SELECT l.from_item_id AS "from_item_id: ItemId",
               l.kind         AS "kind: ArtifactLinkKind",
               d.id           AS "document_id: DocumentId",
               d.project_id   AS "project_id: ProjectId",
               p.slug         AS project_slug,
               d.item_id      AS "owner_item: ItemId",
               i.key          AS "owner_key?",
               d.kind         AS doc_kind,
               d.version,
               (SELECT MAX(x.version) FROM document x
                 WHERE x.project_id = d.project_id
                   AND x.item_id IS NOT DISTINCT FROM d.item_id
                   AND x.kind = d.kind) AS "latest_version!",
               d.title
          FROM item_artifact_link l
          JOIN document d    ON d.id = l.to_document_id
          JOIN project p     ON p.id = d.project_id
          LEFT JOIN item i   ON i.id = d.item_id
         WHERE l.id = $1
        "#,
        link.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-150 M3 D4: [`WriteStore::propose_document_link`]'s refusals and upsert, in `conn`'s
/// transaction after `step_scope`: the owner and its reach (one answer for an owner that names
/// nothing, R1 M1), then the kind and version. Boxed by its caller for `propose_link`'s stack
/// reason.
async fn propose_document_link_in(
    conn: &mut PgConnection,
    scope: &StepScope,
    link: &ProposeDocumentLink,
) -> Result<DocumentLink> {
    let label = document_ref_label(&link.to);
    let owner = match resolve_owner(conn, scope.project, &link.to.owner).await? {
        Some(owner) if project_reaches(conn, owner.project, scope.project).await? => owner,
        _ => return Err(StoreError::Constraint(document_outside_reach(&label))),
    };
    let document = resolve_document(conn, owner, &link.to).await?;
    // D6: proposals and withdrawals from one item are serialised, so two versions proposed at
    // once cannot both pass the pin check (they differ in `to_document_id`, so the unique would
    // not stop the second). `claim_command`'s statement text, as `propose_link`'s locks.
    advisory_xact_lock(conn, format!("item_artifact_link:{}", link.from)).await?;
    let pinned = sqlx::query_scalar!(
        r#"
        SELECT d.version
          FROM item_artifact_link l
          JOIN document d ON d.id = l.to_document_id
         WHERE l.from_item_id = $1 AND l.kind = $2 AND l.deleted_at IS NULL
           AND d.project_id = $3 AND d.item_id IS NOT DISTINCT FROM $4::uuid AND d.kind = $5
           AND d.id <> $6
         ORDER BY d.version
         LIMIT 1
        "#,
        link.from.as_uuid(),
        link.kind.as_str(),
        owner.project.as_uuid(),
        owner.item.map(ItemId::as_uuid),
        link.to.kind,
        document.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    if let Some(pinned) = pinned {
        return Err(StoreError::Constraint(document_already_pinned(
            link.from, link.kind, pinned,
        )));
    }
    let row = sqlx::query_as!(
        ItemArtifactLink,
        r#"
        INSERT INTO item_artifact_link (from_item_id, kind, to_document_id, proposed_by_step_id)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT ON CONSTRAINT uq_item_artifact_link DO UPDATE
           SET proposed_by_step_id = CASE WHEN item_artifact_link.deleted_at IS NULL
                                          THEN item_artifact_link.proposed_by_step_id
                                          ELSE EXCLUDED.proposed_by_step_id END,
               deleted_at          = NULL
        RETURNING id                  AS "id: ArtifactLinkId",
                  from_item_id        AS "from_item_id: ItemId",
                  kind                AS "kind: ArtifactLinkKind",
                  to_document_id      AS "to_document_id: DocumentId",
                  to_attachment_id,
                  proposed_by_step_id AS "proposed_by_step_id: StepId",
                  created_at,
                  updated_at,
                  deleted_at
        "#,
        link.from.as_uuid(),
        link.kind.as_str(),
        document.as_uuid(),
        link.step.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let document = linked_document_of(conn, row.id).await?;
    Ok(DocumentLink {
        link: row,
        document,
    })
}

/// MOD-150 M3 D4: [`WriteStore::withdraw_document_link`] after `step_scope`, in `conn`'s
/// transaction: the owner only (no reach check, as in `withdraw_link`; neither the kind nor the
/// version is resolved, so one that does not exist is no live link, R1 M1). Boxed by its caller,
/// as [`propose_document_link_in`] is.
async fn withdraw_document_link_in(
    conn: &mut PgConnection,
    scope: &StepScope,
    link: &WithdrawDocumentLink,
) -> Result<DocumentLink> {
    let label = document_ref_label(&link.to);
    let Some(owner) = resolve_owner(conn, scope.project, &link.to.owner).await? else {
        return Err(StoreError::Constraint(document_outside_reach(&label)));
    };
    let no_live_link = || StoreError::NotFound {
        entity: "item_artifact_link",
        id: label.clone(),
    };
    if link.to.kind.contains('\0') {
        // No kind holds one, and Postgres would fail the parameter (`22021`).
        return Err(no_live_link());
    }
    advisory_xact_lock(conn, format!("item_artifact_link:{}", link.from)).await?;
    // At most one live link of this kind to the owner's kind: the single pin (D4).
    let live = sqlx::query!(
        r#"
        SELECT l.id      AS "id: ArtifactLinkId",
               d.version,
               EXISTS (SELECT 1 FROM run_step s
                        WHERE s.id = l.proposed_by_step_id AND s.run_id = $6) AS "ours!"
          FROM item_artifact_link l
          JOIN document d ON d.id = l.to_document_id
         WHERE l.from_item_id = $1 AND l.kind = $2 AND l.deleted_at IS NULL
           AND d.project_id = $3 AND d.item_id IS NOT DISTINCT FROM $4::uuid AND d.kind = $5
         ORDER BY d.version
         LIMIT 1
        "#,
        link.from.as_uuid(),
        link.kind.as_str(),
        owner.project.as_uuid(),
        owner.item.map(ItemId::as_uuid),
        link.to.kind,
        scope.run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let Some(live) = live.filter(|live| link.to.version.is_none_or(|v| v == live.version)) else {
        return Err(no_live_link());
    };
    if !live.ours {
        return Err(StoreError::Constraint(link_not_proposed_by_run(&label)));
    }
    let row = sqlx::query_as!(
        ItemArtifactLink,
        r#"
        UPDATE item_artifact_link SET deleted_at = clock_timestamp()
         WHERE id = $1
        RETURNING id                  AS "id: ArtifactLinkId",
                  from_item_id        AS "from_item_id: ItemId",
                  kind                AS "kind: ArtifactLinkKind",
                  to_document_id      AS "to_document_id: DocumentId",
                  to_attachment_id,
                  proposed_by_step_id AS "proposed_by_step_id: StepId",
                  created_at,
                  updated_at,
                  deleted_at
        "#,
        live.id.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let document = linked_document_of(conn, row.id).await?;
    Ok(DocumentLink {
        link: row,
        document,
    })
}

/// MOD-150 M2 review L1: `FOR KEY SHARE` on the item `id` names, the lock its link insert's
/// foreign key takes anyway, taken early so `close_out` holds its two item rows in id order. A
/// missing row locks nothing and answers nothing here: `close_out_link` refuses it at its place
/// in D2's order.
pub(super) async fn key_share_item(conn: &mut PgConnection, id: ItemId) -> Result<()> {
    sqlx::query_scalar!(
        r#"SELECT 1 AS "one!" FROM item WHERE id = $1 FOR KEY SHARE"#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-128 M1 plan D7: the entry whose `bundle_part` owns `server`, and the server's name, if
/// one does. A link is only ever made with its row and the row goes only with its link, so a
/// read outside the caller's transaction cannot miss an owner.
async fn bundle_owner(
    pool: &sqlx::PgPool,
    server: McpServerId,
) -> Result<Option<(String, String)>> {
    let owner = sqlx::query!(
        "SELECT p.entry, s.name FROM bundle_part p \
           JOIN mcp_server s ON s.id = p.mcp_server_id \
          WHERE p.mcp_server_id = $1",
        server.as_uuid(),
    )
    .fetch_optional(pool)
    .await
    .map_err(map_sqlx)?;
    Ok(owner.map(|row| (row.entry, row.name)))
}

/// Whether `err` is `fk_bundle_part_server`'s `ON DELETE RESTRICT` (Postgres 18 answers `23001`).
fn is_owned_restrict(err: &sqlx::Error) -> bool {
    err.as_database_error().is_some_and(|db| {
        db.code().as_deref() == Some("23001") && db.constraint() == Some("fk_bundle_part_server")
    })
}

/// MOD-150 D3: the transaction-scoped advisory lock on `key`. This is `claim_command`'s statement
/// text verbatim, so it reuses that query's `.sqlx` entry.
pub(super) async fn advisory_xact_lock(conn: &mut PgConnection, key: String) -> Result<()> {
    sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", key)
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-150 D4: the `to` of `from`'s live `kind` link other than `to`, if any (the least, should
/// a backstop-skipping writer have left two).
async fn live_other_link(
    conn: &mut PgConnection,
    from: ItemId,
    kind: LinkKind,
    to: ItemId,
) -> Result<Option<ItemId>> {
    sqlx::query_scalar!(
        r#"
                SELECT to_item_id AS "to_item_id: ItemId"
                  FROM item_link
                 WHERE from_item_id = $1 AND kind = $2 AND to_item_id <> $3
                   AND deleted_at IS NULL
                 ORDER BY to_item_id
                 LIMIT 1
                "#,
        from.as_uuid(),
        kind.as_str(),
        to.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// D13, B-6's upsert on the primary key `(from, to, kind)`: a new row is `proposer`'s, a live
/// row keeps its proposer, a tombstone revives as `proposer`'s. `None` is a person (MOD-150 M2
/// D3). `updated_at` is the `BEFORE UPDATE` trigger's.
pub(super) async fn upsert_link(
    conn: &mut PgConnection,
    from: ItemId,
    to: ItemId,
    kind: LinkKind,
    proposer: Option<StepId>,
) -> Result<ItemLink> {
    sqlx::query_as!(
        ItemLink,
        r#"
            INSERT INTO item_link (from_item_id, to_item_id, kind, proposed_by_step_id)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (from_item_id, to_item_id, kind) DO UPDATE
               SET proposed_by_step_id = CASE WHEN item_link.deleted_at IS NULL
                                              THEN item_link.proposed_by_step_id
                                              ELSE EXCLUDED.proposed_by_step_id END,
                   deleted_at          = NULL
            RETURNING from_item_id        AS "from_item_id: ItemId",
                      to_item_id          AS "to_item_id: ItemId",
                      kind                AS "kind: LinkKind",
                      proposed_by_step_id AS "proposed_by_step_id: StepId",
                      created_at,
                      updated_at,
                      deleted_at
            "#,
        from.as_uuid(),
        to.as_uuid(),
        kind.as_str(),
        proposer.map(StepId::as_uuid),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-150 M2 D2: close-out's link rule, decided before any write, in the closing item's
/// transaction (its row locked, and for a named `duplicate` the item's `duplicates` advisory
/// lock already held). Answers the link a named item makes (`item -duplicates-> named`,
/// `named -supersedes-> item`), or `None` when no name was given and the live link the
/// resolution needs is there. That link's row is then held `FOR SHARE` to the commit (review
/// M1): a step of a finished run can still withdraw it (the unleased fence), and its `UPDATE`
/// now waits for the close-out to commit, so the item never closes on a link withdrawn under
/// it. One live row is enough to hold (`LIMIT 1`): the rule needs one. Under READ COMMITTED a
/// row whose withdrawal commits while the lock waits is skipped and the next one locked.
async fn close_out_link(
    conn: &mut PgConnection,
    item: ItemId,
    project: ProjectId,
    resolution: Resolution,
    names: Option<ItemId>,
) -> Result<Option<(ItemId, ItemId, LinkKind)>> {
    let kind = match resolution {
        Resolution::Duplicate => LinkKind::Duplicates,
        Resolution::Superseded => LinkKind::Supersedes,
        _ => {
            return match names {
                Some(_) => Err(StoreError::Constraint(close_out_names_no_link(resolution))),
                None => Ok(None),
            };
        }
    };
    let Some(named) = names else {
        let live = if kind == LinkKind::Duplicates {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM item_link
                    WHERE from_item_id = $1 AND kind = 'duplicates' AND deleted_at IS NULL
                    LIMIT 1
                      FOR SHARE"#,
                item.as_uuid(),
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(map_sqlx)?
        } else {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM item_link
                    WHERE to_item_id = $1 AND kind = 'supersedes' AND deleted_at IS NULL
                    LIMIT 1
                      FOR SHARE"#,
                item.as_uuid(),
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(map_sqlx)?
        };
        return if live.is_some() {
            Ok(None)
        } else {
            Err(StoreError::Constraint(close_out_needs_a_link(
                item, resolution,
            )))
        };
    };
    if named == item {
        return Err(StoreError::Constraint(self_link(item)));
    }
    if !link_reaches(&mut *conn, named, project).await? {
        return Err(StoreError::Constraint(link_outside_reach(named)));
    }
    if kind == LinkKind::Supersedes {
        // Multi-valued and backed by no partial unique: a live `supersedes` from another item
        // refuses nothing, and a concurrent identical insert meets the primary-key upsert.
        return Ok(Some((named, item, kind)));
    }
    if let Some(current) = live_other_link(&mut *conn, item, kind, named).await? {
        return Err(StoreError::Constraint(second_canonical(item, current)));
    }
    Ok(Some((item, named, kind)))
}

/// MOD-11 F-21: what [`step_scope`] answers — the step's run, its item (`None` for a chat run)
/// and its project.
pub(super) struct StepScope {
    /// `run.id`.
    pub(super) run: RunId,
    /// `run.item_id`.
    pub(super) item: Option<ItemId>,
    /// `run.project_id`.
    pub(super) project: ProjectId,
}

/// MOD-11 F-21: [`step_fence`] that also answers the run's id, item and project, read in the
/// caller's transaction. [`StoreError::NotFound`] first, then [`StoreError::Fenced`]:
/// `step_fence`'s order.
///
/// It locks the **step** as well as the run (`FOR SHARE OF s, r`, the order of `park_step`'s
/// `FOR UPDATE OF s, r`, which [`step_fence`] has taken too since MOD-77). The writes that follow
/// insert a row whose foreign key takes `FOR KEY SHARE` on the step; with the run alone held, a
/// park that had locked the step and was waiting for the run made that key lock wait on the park,
/// and the two deadlocked (`40P01`, round 0 of
/// `pg_criteria.rs::a_step_document_racing_a_park_never_deadlocks`). Holding the step first
/// makes whichever of the two reaches it first run to its commit.
pub(super) async fn step_scope(
    conn: &mut PgConnection,
    step: StepId,
    fence: StepFence,
) -> Result<StepScope> {
    let row = sqlx::query!(
        r#"SELECT r.id          AS "run_id: RunId",
                  r.item_id     AS "item_id: ItemId",
                  r.project_id  AS "project_id: ProjectId",
                  r.lease_owner AS "lease_owner?"
             FROM run_step s JOIN run r ON r.id = s.run_id
            WHERE s.id = $1
              FOR SHARE OF s, r"#,
        step.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run_step",
        id: step.to_string(),
    })?;
    if row.lease_owner != fence.owner() {
        return Err(StoreError::Fenced { step });
    }
    Ok(StepScope {
        run: row.run_id,
        item: row.item_id,
        project: row.project_id,
    })
}

/// MOD-40 plan D1: why a fenced `UPDATE` of `step` matched no row. [`StoreError::NotFound`] when
/// the step does not exist, else [`StoreError::Fenced`]: `step_exists`' follow-up read on a miss,
/// `interrupt_step`'s shape.
///
/// Its callers box it: it is the rare branch, and inline it would add an acquire and a query to
/// every settle's future, which the engine nests deep enough that a debug build's worker stack
/// overflows (`htui/tests/runs_pg.rs`).
async fn fenced_or_missing(pool: &sqlx::PgPool, step: StepId) -> StoreError {
    let exists = async {
        let mut conn = pool.acquire().await.map_err(map_sqlx)?;
        step_exists(&mut conn, step).await
    };
    match exists.await {
        Ok(()) => StoreError::Fenced { step },
        Err(err) => err,
    }
}

/// MOD-37 R-5: why a fenced compare-and-set of `step` matched no row. [`step_fence`] answers
/// [`StoreError::NotFound`] and then [`StoreError::Fenced`]; a step that passes both is simply not
/// at the status the write wanted, `Ok(false)`. Boxed by its callers for [`fenced_or_missing`]'s
/// stack reason.
///
/// [`StepLock::KeyShare`] (MOD-77 plan D1, review L1): it runs on a pooled connection outside any
/// transaction, so the lock lasts one statement and only makes this read wait for a park holding
/// the step or a lease writer holding its run; no `UPDATE` follows that would need the step's
/// update lock.
async fn fenced_miss(pool: &sqlx::PgPool, step: StepId, fence: StepFence) -> Result<bool> {
    let mut conn = pool.acquire().await.map_err(map_sqlx)?;
    step_fence(&mut conn, step, fence, StepLock::KeyShare).await?;
    Ok(false)
}

/// The `document` insert [`WriteStore::write_document`] and [`WriteStore::close_out`] share, on
/// **their own transaction** and under a lock the caller has already taken on the item (MOD-4 T2).
///
/// The version is allocated by the statement itself - `COALESCE(MAX(version), 0) + 1` over the
/// `(item, kind)` the row is about to join - so the read and the write are one snapshot. What makes
/// that safe against a second writer is the caller's `SELECT ... FOR UPDATE` on the **item**: the
/// row the second writer would have to wait for does not exist in `document` yet, so the parent is
/// the only row both are guaranteed to contend on.
///
/// `close_out` cannot call [`WriteStore::write_document`] for this, because that method opens a
/// transaction of its own and close-out's three effects are one (the same reason `seed_project`
/// does not reuse `create_step_graph`).
///
/// # Errors
///
/// [`StoreError::Constraint`] on a duplicate id (`23505`) or a `created_by` /
/// `produced_by_step_id` that names no row (`23503`); the item's own key cannot fail here, because
/// the caller has just read the row.
async fn insert_document(conn: &mut PgConnection, new: NewDocument) -> Result<Document> {
    sqlx::query_as!(
        Document,
        r#"
        INSERT INTO document (id, project_id, item_id, kind, version, title, body,
                              produced_by_step_id, created_by, created_at)
        SELECT $1, (SELECT project_id FROM item WHERE id = $2), $2, $3,
               COALESCE(MAX(version), 0) + 1, $4, $5, $6, $7, $8
          FROM document WHERE item_id = $2 AND kind = $3
        RETURNING id                  AS "id: htui_core::model::DocumentId",
                  item_id             AS "item_id!: ItemId",
                  kind,
                  version,
                  title,
                  body,
                  produced_by_step_id AS "produced_by_step_id: StepId",
                  created_by          AS "created_by: UserId",
                  created_at
        "#,
        new.id.as_uuid(),
        new.item_id.as_uuid(),
        new.kind,
        new.title,
        new.body,
        new.produced_by_step_id.map(StepId::as_uuid),
        new.created_by.as_uuid(),
        new.created_at,
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)
}

/// A `count(*)` as the `u64` [`DeleteReach`] holds. Postgres counts as `bigint` and never
/// negative, so the `unwrap_or` is unreachable rather than a policy.
fn rows(count: i64) -> u64 {
    u64::try_from(count).unwrap_or(0)
}

/// How many times the two delete paths re-run their whole transaction after a `40001` (or, since
/// MOD-122 M3 R1 L1, a `40P01`) before they give up and refuse (review M1).
///
/// Three rather than one because a retry is cheap — the transaction holds no lock it has not just
/// taken — and rather than unbounded because a project under a steady stream of writes would
/// otherwise never return.
const DELETE_ATTEMPTS: u32 = 3;

/// How many guard-then-holders passes `delete_persona` makes before it gives up (MOD-26 M2 R1
/// L-3, Deviation D-11): the holders only shrink under the persona's `FOR UPDATE`, so a real race
/// ends in a pass or two, and a third that still finds the guard fired over no nameable holder
/// is answered as a backend error rather than looped on.
const DELETE_PERSONA_PASSES: u32 = 3;

/// How many times `close_out_accepted` runs its whole transaction when its item lock is chosen as
/// a deadlock's victim (`40P01`, or a `40001`) before it answers the driver's error (MOD-135 R2a).
///
/// R1a share-locks the accepted requirements before the item, so a close-out can hold a
/// requirement while it waits on an item a `delete_project` holds (`lock_activity_sources`), and
/// the delete's cascade then waits on that requirement. Postgres aborts the close-out, the waiter
/// of longest standing; nothing is written before its commit, so the next attempt is safe, and it
/// waits for the delete and finds the item gone. Three for [`DELETE_ATTEMPTS`]'s reasons: a cycle
/// needs a writer that already holds the item, and a steady stream of them must not hang the
/// close-out.
pub(super) const CLOSE_OUT_ATTEMPTS: u32 = 3;

/// Opens a transaction at `REPEATABLE READ`, which is where the two delete paths count (review M1).
///
/// `READ COMMITTED` gives every statement its own snapshot, so a `count(*)` and a `DELETE` in one
/// transaction are still two views of the table: a child row committed between them is cascaded
/// away uncounted. At `REPEATABLE READ` the whole transaction reads one snapshot **and** the
/// cascade's own referential-integrity queries run with a crosscheck against it, so such a row
/// raises `40001` instead of vanishing silently — which is what makes PRD D13's "the counts shown
/// match what the cascade removes" a property of the code rather than of the timing.
///
/// `SET TRANSACTION` must be the transaction's first statement, which is why this is a helper
/// rather than a line in each caller.
async fn begin_repeatable_read(
    pool: &sqlx::PgPool,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>> {
    let mut tx = pool.begin().await.map_err(map_sqlx)?;
    sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
    Ok(tx)
}

/// Whether a driver error is `40001`, *serialization failure*, or `40P01`, *deadlock detected*:
/// the outcomes [`DELETE_ATTEMPTS`] retries. A deadlock aborts the whole transaction, and the
/// delete paths count and delete in one, so a repeat is as safe as after a `40001` (MOD-122 M3
/// review R1 L1: [`lock_activity_sources`] takes its rows in one order, but a transition that
/// locks two rows of one table in another order can still close a cycle with it).
///
/// Not folded into [`map_sqlx`], which would turn a retryable answer into the same
/// [`StoreError::Backend`] every other class-`40` failure gets: only the two delete paths open a
/// transaction that can raise it, and only they know the work is safe to repeat.
fn is_serialization_failure(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db) if db.code().is_some_and(|code| code == "40001" || code == "40P01")
    )
}

/// MOD-122 M3 review R1 L1: locks, `FOR NO KEY UPDATE`, every row whose status move writes an
/// activity event that names a project of `projects` or the workspace `workspace`, before the
/// delete path's `DELETE` takes the parent row.
///
/// The activity triggers are deferred: a transition holds its `run_step`, `run` or `item` row
/// until commit, and only then does the trigger's `INSERT INTO activity_event` take
/// `FOR KEY SHARE` on the event's `project` and `workspace`. A delete that took the parent first
/// would hold it while its cascade (or `run.workspace_id`'s `SET NULL`) waited on that child: a
/// cycle. Locked first, the delete waits for the transition instead; at `REPEATABLE READ` a row
/// the transition moved then raises `40001`, which [`DELETE_ATTEMPTS`] retries, and the next
/// attempt counts the event too.
///
/// `FOR NO KEY UPDATE`, not `FOR UPDATE`: it still waits for a transition's `UPDATE` or its
/// `SELECT ... FOR UPDATE`, and it lets the trigger's foreign-key checks take `FOR KEY SHARE` on
/// rows this delete already holds but the transition never locked: the live run an `unblock`
/// names, the older step a `run_failed` names. Under `FOR UPDATE` the transition's commit waited
/// on the delete that waited on it (review R1, second round). A `step_permission` insert
/// locks its step first (`lock_step_fence`), so the step's lock still waits for it.
///
/// The order is `park_step`'s, step, then run, then item (MOD-77 plan D1), so a transition that
/// takes them in that order cannot close a cycle with this one.
async fn lock_activity_sources(
    conn: &mut PgConnection,
    projects: &[Uuid],
    workspace: Option<Uuid>,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
          WHERE r.project_id = ANY($1) OR r.workspace_id = $2 \
          ORDER BY s.id FOR NO KEY UPDATE OF s",
        projects,
        workspace,
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query!(
        "SELECT id FROM run WHERE project_id = ANY($1) OR workspace_id = $2 \
          ORDER BY id FOR NO KEY UPDATE",
        projects,
        workspace,
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query!(
        "SELECT id FROM item WHERE project_id = ANY($1) ORDER BY id FOR NO KEY UPDATE",
        projects,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(())
}

/// What a workspace delete reaches: its links and its box paths, and no project
/// (`0001_init.sql:162,174`); since MOD-137 D3 also its graphs, their phases and their candidates
/// (`fk_step_graph_workspace ... ON DELETE CASCADE`), `MemStore`'s counts; since MOD-127 also its own
/// `toolbox_binding` rows. `None` when no row has that id.
///
/// Takes a connection rather than the pool so [`WriteStore::delete_reach`] can count on a borrowed
/// one and [`WriteStore::delete_workspace`] can count **inside its own transaction** — which,
/// together with [`begin_repeatable_read`], is what makes "the counts shown before the act are the
/// counts the act took" (PRD D13) true of one snapshot rather than of two.
async fn workspace_reach(conn: &mut PgConnection, id: WorkspaceId) -> Result<Option<DeleteReach>> {
    let counted = sqlx::query!(
        r#"
        WITH g  AS (SELECT id FROM step_graph       WHERE workspace_id = $1),
             ph AS (SELECT id FROM step_graph_phase WHERE graph_id IN (SELECT id FROM g))
        SELECT (SELECT count(*) FROM workspace_project  WHERE workspace_id = $1) AS "links!",
               (SELECT count(*) FROM workspace_box_path WHERE workspace_id = $1) AS "paths!",
               (SELECT count(*) FROM g)                                         AS "graphs!",
               (SELECT count(*) FROM ph)                                        AS "phases!",
               (SELECT count(*) FROM phase_agent
                 WHERE phase_id IN (SELECT id FROM ph))                         AS "agents!",
               (SELECT count(*) FROM toolbox_binding WHERE workspace_id = $1)   AS "bindings!"
          FROM workspace WHERE id = $1
        "#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let Some(row) = counted else {
        return Ok(None);
    };
    let own = DeleteReach {
        workspace_links: rows(row.links),
        workspace_box_paths: rows(row.paths),
        step_graphs: rows(row.graphs),
        phases: rows(row.phases),
        phase_agents: rows(row.agents),
        // MOD-127: the workspace's own attachments cascade with it; the scope row's are counted
        // by its project reach below.
        skill_bindings: rows(row.bindings),
        ..DeleteReach::default()
    };

    // MOD-147 A1: the scope row goes with the workspace (`fk_project_owner_workspace ... ON
    // DELETE CASCADE`), so its whole project reach is counted in, field by field.
    let scope = match scope_row_id(&mut *conn, id).await? {
        Some(scope) => project_reach(conn, scope).await?.unwrap_or_default(),
        None => DeleteReach::default(),
    };
    Ok(Some(own + scope))
}

/// MOD-147 D1: the workspace's scope row, the one `project` whose `owner_workspace_id` it is;
/// `None` for an unknown workspace (or one the bootstrap has not reached yet).
pub(crate) async fn scope_row_id<'e, E: PgExecutor<'e>>(
    executor: E,
    workspace: WorkspaceId,
) -> Result<Option<ProjectId>> {
    sqlx::query_scalar!(
        r#"SELECT id AS "id: ProjectId" FROM project WHERE owner_workspace_id = $1"#,
        workspace.as_uuid(),
    )
    .fetch_optional(executor)
    .await
    .map_err(map_sqlx)
}

/// MOD-147 D7: the workspace's scope row and its `WS` seed, on `conn`'s transaction — `@<slug>`,
/// type `workspace`, named after the workspace, owned by it. `Ok(None)` when the workspace already
/// has one (`ON CONFLICT (owner_workspace_id) DO NOTHING`), which is what keeps the bootstrap's
/// top-up idempotent; the seed is written only beside a row this call inserted.
///
/// # Errors
///
/// [`StoreError::Constraint`] when `@<slug>` is taken by another row (`23505` on
/// `project_slug_key`) or `created_by` names no user (`23503`); whatever else the driver reports.
pub(crate) async fn insert_scope_row(
    conn: &mut PgConnection,
    workspace: WorkspaceId,
    workspace_slug: &str,
    name: &str,
    created_by: UserId,
) -> Result<Option<ProjectId>> {
    let inserted = sqlx::query_scalar!(
        r#"
        INSERT INTO project (id, slug, name, description, created_by, type, owner_workspace_id)
        VALUES ($1, $2, $3, '', $4, $5, $6)
        ON CONFLICT (owner_workspace_id) DO NOTHING
        RETURNING id AS "id: ProjectId"
        "#,
        ProjectId::new().as_uuid(),
        seed::scope_row_slug(workspace_slug),
        name,
        created_by.as_uuid(),
        seed::SCOPE_ROW_TYPE,
        workspace.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    if let Some(id) = inserted {
        seed_project(
            conn,
            id,
            created_by,
            std::slice::from_ref(&seed::WORKSPACE_KIND),
        )
        .await?;
    }
    Ok(inserted)
}

/// What a project delete reaches, in one statement of scalar subqueries over `0001_init.sql`'s
/// `ON DELETE CASCADE` chain (PRD D13, plan V11). `None` when no row has that id.
///
/// The ten CTEs are the id sets the cascade walks, named as
/// [`MemStore`](htui_core::store::MemStore)'s `ProjectReach` names them, so the two backends count
/// the same rows: `run` is reached by `project_id` **or** by an `item_id` of the project
/// (`0001_init.sql:450` cascades from the item), and `item_link` by **either** end, tombstones
/// included — which is what takes the fixture's cross-project edge.
///
/// `command_run` hangs off `s` like `session_event` and `run_step_commit` do (`0001_init.sql:539`);
/// plan V11's list of the cascade left it out and this is where that is corrected (review L1).
///
/// MOD-38's `ra` and `rq` are the project's requirement areas and requirements
/// (`0006_requirements.sql`, blueprint §4.4). `item_requirement` is reached by **either** end, as
/// `item_link` is: a citation from another project's item goes with the requirement it cites.
///
/// `me` is the project's memory entries (MOD-163 D8); `memory_entry_revision` is reached through
/// it, as `requirement_revision` is through `rq`.
///
/// `run_plan` hangs off `r` (MOD-139 D5); its planner step is in `s` as well (`insert_run_plan`
/// refuses a step of another run), so its two cascade paths take the same rows.
///
/// `workspace_box_paths` is `0`: a project is not a workspace.
async fn project_reach(conn: &mut PgConnection, id: ProjectId) -> Result<Option<DeleteReach>> {
    let counted = sqlx::query!(
        r#"
        WITH i  AS (SELECT id FROM item             WHERE project_id = $1),
             r  AS (SELECT id FROM run              WHERE project_id = $1
                                                       OR item_id IN (SELECT id FROM i)),
             s  AS (SELECT id FROM run_step         WHERE run_id   IN (SELECT id FROM r)),
             g  AS (SELECT id FROM step_graph       WHERE project_id = $1),
             ph AS (SELECT id FROM step_graph_phase WHERE graph_id IN (SELECT id FROM g)),
             rp AS (SELECT id FROM repo             WHERE project_id = $1),
             t  AS (SELECT run_step_id FROM run_step_tree
                     WHERE run_step_id IN (SELECT id FROM s)),
             ra AS (SELECT id FROM requirement_area WHERE project_id = $1),
             rq AS (SELECT id FROM requirement      WHERE project_id = $1),
             me AS (SELECT id FROM memory_entry     WHERE project_id = $1)
        SELECT (SELECT count(*) FROM workspace_project WHERE project_id = $1) AS "workspace_links!",
               (SELECT count(*) FROM i)                                       AS "items!",
               (SELECT count(*) FROM item_key_counter WHERE project_id = $1)  AS "item_key_counters!",
               (SELECT count(*) FROM item_kind        WHERE project_id = $1)  AS "item_kinds!",
               (SELECT count(*) FROM g)                                       AS "step_graphs!",
               (SELECT count(*) FROM ph)                                      AS "phases!",
               (SELECT count(*) FROM phase_agent
                 WHERE phase_id IN (SELECT id FROM ph))                       AS "phase_agents!",
               (SELECT count(*) FROM prompt_template  WHERE project_id = $1)  AS "prompt_templates!",
               (SELECT count(*) FROM rp)                                      AS "repos!",
               (SELECT count(*) FROM repo_box_path
                 WHERE repo_id IN (SELECT id FROM rp))                        AS "repo_box_paths!",
               (SELECT count(*) FROM toolbox_binding  WHERE project_id = $1)  AS "skill_bindings!",
               (SELECT count(*) FROM r)                                       AS "runs!",
               (SELECT count(*) FROM s)                                       AS "run_steps!",
               (SELECT count(*) FROM session_event
                 WHERE run_step_id IN (SELECT id FROM s))                     AS "session_events!",
               (SELECT count(*) FROM run_step_commit
                 WHERE run_step_id IN (SELECT id FROM s))                     AS "run_step_commits!",
               (SELECT count(*) FROM t)                                       AS "run_step_trees!",
               (SELECT count(*) FROM command_run
                 WHERE run_step_id IN (SELECT id FROM s))                     AS "command_runs!",
               (SELECT count(*) FROM item_note
                 WHERE item_id IN (SELECT id FROM i))                         AS "notes!",
               (SELECT count(*) FROM item_revision
                 WHERE item_id IN (SELECT id FROM i))                         AS "revisions!",
               (SELECT count(*) FROM item_link
                 WHERE from_item_id IN (SELECT id FROM i)
                    OR to_item_id   IN (SELECT id FROM i))                    AS "links!",
               (SELECT count(*) FROM document WHERE project_id = $1)          AS "documents!",
               (SELECT count(*) FROM item_artifact_link
                 WHERE from_item_id IN (SELECT id FROM i)
                    OR to_document_id IN (SELECT id FROM document
                                           WHERE project_id = $1))            AS "document_links!",
               (SELECT count(*) FROM requirement_spec WHERE project_id = $1)  AS "requirement_specs!",
               (SELECT count(*) FROM ra)                                      AS "requirement_areas!",
               (SELECT count(*) FROM requirement_key_counter
                 WHERE area_id IN (SELECT id FROM ra))                        AS "requirement_key_counters!",
               (SELECT count(*) FROM requirement_child_counter
                 WHERE parent_id IN (SELECT id FROM rq))                      AS "requirement_child_counters!",
               (SELECT count(*) FROM rq)                                      AS "requirements!",
               (SELECT count(*) FROM requirement_revision
                 WHERE requirement_id IN (SELECT id FROM rq))                 AS "requirement_revisions!",
               (SELECT count(*) FROM item_requirement
                 WHERE item_id IN (SELECT id FROM i)
                    OR requirement_id IN (SELECT id FROM rq))                 AS "item_requirements!",
               (SELECT count(*) FROM me)                                      AS "memory_entries!",
               (SELECT count(*) FROM memory_entry_revision
                 WHERE entry_id IN (SELECT id FROM me))                       AS "memory_revisions!",
               (SELECT count(*) FROM run_plan
                 WHERE run_id IN (SELECT id FROM r))                          AS "run_plans!"
          FROM project WHERE id = $1
        "#,
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?;

    Ok(counted.map(|row| DeleteReach {
        workspace_links: rows(row.workspace_links),
        workspace_box_paths: 0,
        items: rows(row.items),
        item_key_counters: rows(row.item_key_counters),
        item_kinds: rows(row.item_kinds),
        step_graphs: rows(row.step_graphs),
        phases: rows(row.phases),
        phase_agents: rows(row.phase_agents),
        prompt_templates: rows(row.prompt_templates),
        repos: rows(row.repos),
        repo_box_paths: rows(row.repo_box_paths),
        skill_bindings: rows(row.skill_bindings),
        runs: rows(row.runs),
        run_steps: rows(row.run_steps),
        session_events: rows(row.session_events),
        run_step_commits: rows(row.run_step_commits),
        run_step_trees: rows(row.run_step_trees),
        command_runs: rows(row.command_runs),
        notes: rows(row.notes),
        revisions: rows(row.revisions),
        links: rows(row.links),
        documents: rows(row.documents),
        document_links: rows(row.document_links),
        requirement_specs: rows(row.requirement_specs),
        requirement_areas: rows(row.requirement_areas),
        requirement_key_counters: rows(row.requirement_key_counters),
        requirement_child_counters: rows(row.requirement_child_counters),
        requirements: rows(row.requirements),
        requirement_revisions: rows(row.requirement_revisions),
        item_requirements: rows(row.item_requirements),
        memory_entries: rows(row.memory_entries),
        memory_revisions: rows(row.memory_revisions),
        run_plans: rows(row.run_plans),
    }))
}

// ------------------------------------------------------------------------------------------------
// MOD-163 helpers (plan D4, D6; blueprint T3.4).
// ------------------------------------------------------------------------------------------------

/// What an amend, a retire, a supersede's first half or a MOD-166 freshness verb writes (plan
/// D6, MOD-166 D4); `None` leaves a column.
struct MemoryEdit {
    kind: Option<MemoryKind>,
    subject: Option<String>,
    body: Option<String>,
    state: Option<MemoryState>,
    superseded_by: Option<MemoryEntryId>,
    /// `confirmed_at = now()`: an amend and a re-confirm (plan D3, MOD-166 D4).
    restamp: bool,
    /// `person_touched = true`: a person's re-confirm or trust mark, or their amend of a run's
    /// entry (MOD-166 D3, review L5).
    touch: MemoryTouch,
    /// MOD-166 D4: the suspicion to set (`Some(None)` clears it), if any.
    suspect: Option<Option<(SuspectReason, DateTime<Utc>)>>,
    /// MOD-166 D4: `trusted` to set, if any.
    trusted: Option<bool>,
    /// MOD-166 M2 D4: the entry's `suspect_note` after the edit; every revise but a model's
    /// decline leaves `None`, which clears it.
    suspect_note: Option<String>,
    /// MOD-166 D4: the pin's new commit and box, if any; the entry must be pinned.
    pin_commit: Option<(String, Option<BoxId>)>,
    /// MOD-166 M3 D3: the pin that replaces the entry's (`Some(None)` clears it), if any.
    set_pin: Option<Option<MemoryPin>>,
    /// MOD-166 D4: re-stamp the requirement stamps from the rows (a re-confirm).
    restamp_requirements: bool,
    /// MOD-166 M3 D3: the stamps (a JSONB array) that replace the entry's, if any.
    set_stamps: Option<Value>,
    /// MOD-166 D4, D5: set the usage baseline to the counters (an amend and a re-confirm: the
    /// text changed, or a person vouched for it).
    rebaseline: bool,
    /// MOD-166 D4: what the verb requires of the locked head after the compare-and-set.
    gate: MemoryGate,
    /// The revision's author: `None` only on the freshness sweep's revisions (MOD-166 Q1).
    author_id: Option<UserId>,
    box_id: Option<BoxId>,
    reason: &'static str,
}

/// MOD-166 D3: which entries a writer marks `person_touched` (`MemStore`'s twin).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MemoryTouch {
    /// None (the sweep's writers, retire, supersede).
    Never,
    /// A run's entry only (an amend: a person's entry is the person's whatever the mark says,
    /// review L5).
    RunEntry,
    /// Any entry (a re-confirm, a trust mark).
    Always,
}

/// MOD-166 D4: what a memory writer requires of the live head, after the compare-and-set
/// (`MemStore`'s twin, so both stores refuse alike).
#[derive(Clone, Copy)]
enum MemoryGate {
    /// Any live entry.
    Live,
    /// An `active` entry (the sweep's pin and requirement flags).
    Active,
    /// An `active` entry no person trusted (the sweep's usage flag, review L7).
    ActiveUntrusted,
    /// A `suspect` entry (a model's decline).
    Suspect,
    /// A `suspect` entry [`memory_model_retirable`] (a model's retire).
    SuspectModelRetirable,
    /// [`memory_auto_retirable`] at `at` after `period` (the sweep's auto-retire).
    AutoRetirable {
        period: TimeDelta,
        at: DateTime<Utc>,
    },
}

impl MemoryEdit {
    /// Every column left alone under a live gate; each writer overrides what it moves.
    const fn untouched(reason: &'static str) -> Self {
        Self {
            kind: None,
            subject: None,
            body: None,
            state: None,
            superseded_by: None,
            restamp: false,
            touch: MemoryTouch::Never,
            suspect: None,
            trusted: None,
            suspect_note: None,
            pin_commit: None,
            set_pin: None,
            restamp_requirements: false,
            set_stamps: None,
            rebaseline: false,
            gate: MemoryGate::Live,
            author_id: None,
            box_id: None,
            reason,
        }
    }

    /// The old half of a supersede (plan D6), by `author_id` on `box_id`.
    fn superseded_by(new: MemoryEntryId, author_id: UserId, box_id: Option<BoxId>) -> Self {
        Self {
            state: Some(MemoryState::Superseded),
            superseded_by: Some(new),
            author_id: Some(author_id),
            box_id,
            ..Self::untouched("superseded")
        }
    }

    /// The refusal [`MemoryEdit::gate`] and a pin move add on `head` (MOD-166 D4), in
    /// `MemStore`'s order: the gate, then a pin to move on an unpinned entry.
    fn refusal(&self, head: &MemoryEntry) -> Option<&'static str> {
        match self.gate {
            MemoryGate::Active | MemoryGate::ActiveUntrusted
                if head.state != MemoryState::Active =>
            {
                return Some(MEMORY_ENTRY_NOT_ACTIVE);
            }
            MemoryGate::ActiveUntrusted if head.freshness.trusted => {
                return Some(MEMORY_ENTRY_TRUSTED);
            }
            MemoryGate::Suspect | MemoryGate::SuspectModelRetirable
                if head.state != MemoryState::Suspect =>
            {
                return Some(MEMORY_ENTRY_NOT_SUSPECT);
            }
            MemoryGate::SuspectModelRetirable if !memory_model_retirable(head) => {
                return Some(MEMORY_NOT_MODEL_RETIRABLE);
            }
            MemoryGate::AutoRetirable { period, at }
                if !memory_auto_retirable(head, period, at) =>
            {
                return Some(MEMORY_NOT_AUTO_RETIRABLE);
            }
            _ => {}
        }
        (self.pin_commit.is_some() && head.freshness.pin.is_none())
            .then_some(MEMORY_ENTRY_HAS_NO_PIN)
    }
}

/// The seam's first three decisions for an amend, a retire or a supersede, on the caller's
/// transaction: the row is locked `FOR UPDATE`, so nothing moves between them and the write.
///
/// NotFound (no such entry, or with `only_project` `Some`, an entry of another project, as if it
/// did not exist: MOD-166 M2 review R1a S1), then divergence (`Ok(Err((head, ancestor)))`: the
/// revision at `expected_version`; a token that names no revision is `NotFound { entity:
/// "memory_entry_revision" }`, as for `requirement_revision`), then a closed entry
/// ([`memory_entry_closed`]).
async fn memory_cas_head(
    conn: &mut PgConnection,
    id: MemoryEntryId,
    expected_version: i32,
    only_project: Option<ProjectId>,
) -> Result<core::result::Result<MemoryEntry, (MemoryEntry, MemoryRevision)>> {
    let Some(head) = sqlx::query_as!(
        MemoryEntryRow,
        r#"
        SELECT id            AS "id: MemoryEntryId",
               project_id    AS "project_id: ProjectId",
               kind          AS "kind: MemoryKind",
               subject,
               body,
               state         AS "state: MemoryState",
               version,
               confirmed_at,
               superseded_by AS "superseded_by: MemoryEntryId",
               created_by    AS "created_by: UserId",
               created_at,
               updated_at,
               source        AS "source: MemorySource",
               run_id        AS "run_id: RunId",
               step_id       AS "step_id: StepId",
               item_id       AS "item_id: ItemId",
               agent_id      AS "agent_id: AgentId",
               model,
               commit_hash,
               evidence      AS "evidence: Json<MemoryEvidence>",
               shown_steps,
               shown_done,
               shown_failed,
               trusted,
               person_touched,
               suspect_reason AS "suspect_reason: SuspectReason",
               suspect_since,
               suspect_note,
               pin_repo_id   AS "pin_repo_id: RepoId",
               pin_commit,
               pin_paths,
               pin_box_id    AS "pin_box_id: BoxId",
               requirement_stamps AS "requirement_stamps: Json<Vec<RequirementStamp>>",
               baseline_shown,
               baseline_failed
          FROM memory_entry WHERE id = $1 FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .map(MemoryEntry::from)
    .filter(|head| only_project.is_none_or(|project| head.project_id == project)) else {
        return Err(StoreError::NotFound {
            entity: "memory_entry",
            id: id.to_string(),
        });
    };

    if head.version != expected_version {
        let ancestor = sqlx::query_as!(
            MemoryRevision,
            r#"
            SELECT entry_id  AS "entry_id: MemoryEntryId",
                   version,
                   kind      AS "kind: MemoryKind",
                   subject,
                   body,
                   state     AS "state: MemoryState",
                   author_id AS "author_id: UserId",
                   box_id    AS "box_id: BoxId",
                   reason,
                   created_at
              FROM memory_entry_revision WHERE entry_id = $1 AND version = $2
            "#,
            id.as_uuid(),
            expected_version,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "memory_entry_revision",
            id: format!("{id}@{expected_version}"),
        })?;
        return Ok(Err((head, ancestor)));
    }
    if !head.state.is_live() {
        return Err(StoreError::Constraint(memory_entry_closed(id, head.state)));
    }
    Ok(Ok(head))
}

/// One statement under [`memory_cas_head`]'s lock: the row moves to `version + 1` and the
/// revision at that version is written (`revise_requirement`'s `u`/`v` shape). `None` only if the
/// locked row is gone, which the lock rules out; the caller answers that as a backend fault.
async fn apply_memory_edit(
    conn: &mut PgConnection,
    id: MemoryEntryId,
    edit: MemoryEdit,
) -> core::result::Result<Option<MemoryEntry>, sqlx::Error> {
    let set_pin = edit.set_pin.as_ref().and_then(Option::as_ref);
    sqlx::query_as!(
        MemoryEntryRow,
        r#"
        WITH u AS (
            UPDATE memory_entry SET
                kind          = COALESCE($2, kind),
                subject       = COALESCE($3, subject),
                body          = COALESCE($4, body),
                state         = COALESCE($5, state),
                superseded_by = COALESCE($6, superseded_by),
                confirmed_at  = CASE WHEN $7::boolean THEN now() ELSE confirmed_at END,
                person_touched = person_touched OR $11::boolean
                                 OR ($19::boolean AND source = 'run'),
                suspect_reason = CASE WHEN $12::boolean THEN $13::text ELSE suspect_reason END,
                suspect_since = CASE WHEN $12::boolean THEN $14::timestamptz
                                     ELSE suspect_since END,
                trusted       = COALESCE($15::boolean, trusted),
                pin_repo_id   = CASE WHEN $22::boolean THEN $23::uuid ELSE pin_repo_id END,
                pin_commit    = CASE WHEN $22::boolean THEN $24::text
                                     WHEN $16::text IS NOT NULL AND pin_commit IS NOT NULL
                                     THEN $16::text ELSE pin_commit END,
                pin_paths     = CASE WHEN $22::boolean THEN $25::text[] ELSE pin_paths END,
                pin_box_id    = CASE WHEN $22::boolean THEN $26::uuid
                                     WHEN $16::text IS NOT NULL AND pin_commit IS NOT NULL
                                     THEN $17::uuid ELSE pin_box_id END,
                requirement_stamps = CASE WHEN $18::boolean THEN COALESCE((
                    SELECT jsonb_agg(jsonb_build_object('requirement_id', r.id, 'key', r.key,
                                                        'version', r.version) ORDER BY s.ord)
                      FROM jsonb_array_elements(memory_entry.requirement_stamps)
                           WITH ORDINALITY AS s(stamp, ord)
                      JOIN requirement r ON r.id = (s.stamp->>'requirement_id')::uuid),
                    '[]'::jsonb)
                    WHEN $27::jsonb IS NOT NULL THEN $27::jsonb
                    ELSE requirement_stamps END,
                baseline_shown = CASE WHEN $20::boolean THEN shown_steps ELSE baseline_shown END,
                baseline_failed = CASE WHEN $20::boolean THEN shown_failed
                                       ELSE baseline_failed END,
                suspect_note  = $21::text,
                version       = version + 1
             WHERE id = $1
            RETURNING id, project_id, kind, subject, body, state, version, confirmed_at,
                      superseded_by, created_by, created_at, updated_at, source, run_id,
                      step_id, item_id, agent_id, model, commit_hash, evidence, shown_steps,
                      shown_done, shown_failed, trusted, person_touched, suspect_reason,
                      suspect_since, suspect_note, pin_repo_id, pin_commit, pin_paths,
                      pin_box_id,
                      requirement_stamps, baseline_shown, baseline_failed
        ), v AS (
            INSERT INTO memory_entry_revision (entry_id, version, kind, subject, body, state,
                                               author_id, box_id, reason)
            SELECT id, version, kind, subject, body, state, $8, $9, $10 FROM u
            RETURNING entry_id
        )
        SELECT u.id            AS "id!: MemoryEntryId",
               u.project_id    AS "project_id!: ProjectId",
               u.kind          AS "kind!: MemoryKind",
               u.subject       AS "subject!",
               u.body          AS "body!",
               u.state         AS "state!: MemoryState",
               u.version       AS "version!",
               u.confirmed_at  AS "confirmed_at!",
               u.superseded_by AS "superseded_by: MemoryEntryId",
               u.created_by    AS "created_by!: UserId",
               u.created_at    AS "created_at!",
               u.updated_at    AS "updated_at!",
               u.source        AS "source!: MemorySource",
               u.run_id        AS "run_id: RunId",
               u.step_id       AS "step_id: StepId",
               u.item_id       AS "item_id: ItemId",
               u.agent_id      AS "agent_id: AgentId",
               u.model         AS "model",
               u.commit_hash   AS "commit_hash",
               u.evidence      AS "evidence: Json<MemoryEvidence>",
               u.shown_steps   AS "shown_steps!",
               u.shown_done    AS "shown_done!",
               u.shown_failed  AS "shown_failed!",
               u.trusted       AS "trusted!",
               u.person_touched AS "person_touched!",
               u.suspect_reason AS "suspect_reason?: SuspectReason",
               u.suspect_since AS "suspect_since?",
               u.suspect_note  AS "suspect_note?",
               u.pin_repo_id   AS "pin_repo_id?: RepoId",
               u.pin_commit    AS "pin_commit?",
               u.pin_paths     AS "pin_paths?",
               u.pin_box_id    AS "pin_box_id?: BoxId",
               u.requirement_stamps AS "requirement_stamps!: Json<Vec<RequirementStamp>>",
               u.baseline_shown AS "baseline_shown!",
               u.baseline_failed AS "baseline_failed!"
          FROM u, v
        "#,
        id.as_uuid(),
        edit.kind.map(MemoryKind::as_str),
        edit.subject,
        edit.body,
        edit.state.map(MemoryState::as_str),
        edit.superseded_by.map(MemoryEntryId::as_uuid),
        edit.restamp,
        edit.author_id.map(UserId::as_uuid),
        edit.box_id.map(BoxId::as_uuid),
        edit.reason,
        edit.touch == MemoryTouch::Always,
        edit.suspect.is_some(),
        edit.suspect.flatten().map(|(reason, _)| reason.as_str()),
        edit.suspect.flatten().map(|(_, since)| since),
        edit.trusted,
        edit.pin_commit.as_ref().map(|(commit, _)| commit.as_str()),
        edit.pin_commit
            .as_ref()
            .and_then(|(_, box_id)| *box_id)
            .map(BoxId::as_uuid),
        edit.restamp_requirements,
        edit.touch == MemoryTouch::RunEntry,
        edit.rebaseline,
        edit.suspect_note,
        edit.set_pin.is_some(),
        set_pin.and_then(|pin| pin.repo_id).map(RepoId::as_uuid),
        set_pin.map(|pin| pin.commit.as_str()),
        set_pin.map(|pin| pin.paths.as_slice()),
        set_pin.and_then(|pin| pin.box_id).map(BoxId::as_uuid),
        edit.set_stamps,
    )
    .fetch_optional(&mut *conn)
    .await
    .map(|row| row.map(MemoryEntry::from))
}

/// One statement: the row and its revision 1, `reason = 'created'` (`mint_requirement`'s shape).
/// `None` when there is no such project. Shared by create and supersede, so both run one
/// statement text.
async fn insert_memory_entry(
    conn: &mut PgConnection,
    project: ProjectId,
    new: &NewMemoryEntry,
) -> core::result::Result<Option<MemoryEntry>, sqlx::Error> {
    sqlx::query_as!(
        MemoryEntryRow,
        r#"
        WITH p AS (SELECT id FROM project WHERE id = $1),
             e AS (
            INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by, source)
            SELECT $2, p.id, $3, $4, $5, $6, 'person' FROM p
            RETURNING id, project_id, kind, subject, body, state, version, confirmed_at,
                      superseded_by, created_by, created_at, updated_at, source, run_id,
                      step_id, item_id, agent_id, model, commit_hash, evidence, shown_steps,
                      shown_done, shown_failed, trusted, person_touched, suspect_reason,
                      suspect_since, suspect_note, pin_repo_id, pin_commit, pin_paths,
                      pin_box_id,
                      requirement_stamps, baseline_shown, baseline_failed
        ), v AS (
            INSERT INTO memory_entry_revision (entry_id, version, kind, subject, body, state,
                                               author_id, box_id, reason)
            SELECT id, version, kind, subject, body, state, $6, $7, 'created' FROM e
            RETURNING entry_id
        )
        SELECT e.id            AS "id!: MemoryEntryId",
               e.project_id    AS "project_id!: ProjectId",
               e.kind          AS "kind!: MemoryKind",
               e.subject       AS "subject!",
               e.body          AS "body!",
               e.state         AS "state!: MemoryState",
               e.version       AS "version!",
               e.confirmed_at  AS "confirmed_at!",
               e.superseded_by AS "superseded_by: MemoryEntryId",
               e.created_by    AS "created_by!: UserId",
               e.created_at    AS "created_at!",
               e.updated_at    AS "updated_at!",
               e.source        AS "source!: MemorySource",
               e.run_id        AS "run_id: RunId",
               e.step_id       AS "step_id: StepId",
               e.item_id       AS "item_id: ItemId",
               e.agent_id      AS "agent_id: AgentId",
               e.model         AS "model",
               e.commit_hash   AS "commit_hash",
               e.evidence      AS "evidence: Json<MemoryEvidence>",
               e.shown_steps   AS "shown_steps!",
               e.shown_done    AS "shown_done!",
               e.shown_failed  AS "shown_failed!",
               e.trusted       AS "trusted!",
               e.person_touched AS "person_touched!",
               e.suspect_reason AS "suspect_reason?: SuspectReason",
               e.suspect_since AS "suspect_since?",
               e.suspect_note  AS "suspect_note?",
               e.pin_repo_id   AS "pin_repo_id?: RepoId",
               e.pin_commit    AS "pin_commit?",
               e.pin_paths     AS "pin_paths?",
               e.pin_box_id    AS "pin_box_id?: BoxId",
               e.requirement_stamps AS "requirement_stamps!: Json<Vec<RequirementStamp>>",
               e.baseline_shown AS "baseline_shown!",
               e.baseline_failed AS "baseline_failed!"
          FROM e, v
        "#,
        project.as_uuid(),
        new.id.as_uuid(),
        new.kind.as_str(),
        new.subject.as_str(),
        new.body.as_str(),
        new.created_by.as_uuid(),
        new.box_id.map(BoxId::as_uuid),
    )
    .fetch_optional(&mut *conn)
    .await
    .map(|row| row.map(MemoryEntry::from))
}

/// A memory write's refusal in `MemStore`'s sentences (`persona_name_taken`'s rule, plus one
/// read, blueprint P-4). Run it **after** the caller rolled back: the lookup goes through `pool`.
///
/// - `memory_entry_pkey` is the new entry's duplicate id: [`already_exists`]. So is
///   `chk_memory_entry_superseded_by` when a supersede names the old entry's own id as the new one.
/// - `uq_memory_entry_live_subject`'s `23505` names only the folded key, so the live holder of
///   `subject`'s fold in `project`, other than `except`, is read back and named
///   ([`memory_subject_taken`] with the holder's stored subject). If none is left (it was closed
///   in between), the raw refusal stands.
/// - Anything else goes through [`map_sqlx`].
async fn memory_write_refused(
    pool: &sqlx::PgPool,
    err: sqlx::Error,
    project: ProjectId,
    subject: &str,
    except: MemoryEntryId,
    new_id: Option<MemoryEntryId>,
) -> StoreError {
    let constraint = match &err {
        sqlx::Error::Database(db) => db.constraint().map(str::to_owned),
        _ => None,
    };
    match (constraint.as_deref(), new_id) {
        (Some("memory_entry_pkey"), Some(new_id)) => {
            StoreError::Constraint(already_exists("memory_entry", new_id))
        }
        (Some("chk_memory_entry_superseded_by"), Some(new_id)) if new_id == except => {
            StoreError::Constraint(already_exists("memory_entry", new_id))
        }
        (Some("uq_memory_entry_live_subject"), _) => {
            let holder = sqlx::query!(
                r#"
                SELECT id AS "id: MemoryEntryId", subject
                  FROM memory_entry
                 WHERE project_id = $1 AND state IN ('active','suspect')
                   AND lower(btrim(subject)) = lower(btrim($2::text)) AND id <> $3
                 ORDER BY id LIMIT 1
                "#,
                project.as_uuid(),
                subject,
                except.as_uuid(),
            )
            .fetch_optional(pool)
            .await;
            match holder {
                Ok(Some(holder)) => {
                    StoreError::Constraint(memory_subject_taken(&holder.subject, holder.id))
                }
                Ok(None) => map_sqlx(err),
                Err(lookup) => map_sqlx(lookup),
            }
        }
        _ => map_sqlx(err),
    }
}

// ------------------------------------------------------------------------------------------------
// MOD-164 helpers (plan D4, D5).
// ------------------------------------------------------------------------------------------------

/// The rows a capture write stamps its entry from (MOD-164 D4): the step's role, key, agent and
/// model, the run's starter and lease box, and how many entries already name the step.
struct CaptureFacts {
    role: StepRole,
    node_key: Option<String>,
    agent_id: Option<AgentId>,
    model: Option<String>,
    started_by: UserId,
    lease_box_id: Option<BoxId>,
    written: i64,
}

/// [`CaptureFacts`] of `step`, on the caller's transaction after [`step_scope`] locked the step
/// and its run. `idx_memory_entry_step` serves the count.
async fn capture_facts(conn: &mut PgConnection, step: StepId) -> Result<CaptureFacts> {
    sqlx::query_as!(
        CaptureFacts,
        r#"
        SELECT s.role         AS "role: StepRole",
               s.node_key,
               s.agent_id     AS "agent_id: AgentId",
               s.model,
               r.started_by   AS "started_by: UserId",
               r.lease_box_id AS "lease_box_id: BoxId",
               (SELECT count(*) FROM memory_entry m WHERE m.step_id = s.id) AS "written!"
          FROM run_step s JOIN run r ON r.id = s.run_id
         WHERE s.id = $1
        "#,
        step.as_uuid(),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)
}

/// One statement: a run's entry (`source = 'run'`, its provenance stamped from `facts` and
/// `scope`) and its revision 1, `reason = 'created'`, by the run's starter on its lease box
/// (MOD-164 D4; [`insert_memory_entry`]'s shape). `new.pin`, if any, is stored with the lease
/// box as its box, and `stamps` (MOD-166 D4 step 3b) as the requirement stamps.
async fn insert_run_memory_entry(
    conn: &mut PgConnection,
    scope: &StepScope,
    step: StepId,
    facts: &CaptureFacts,
    new: &NewRunMemory,
    evidence: &Value,
    stamps: &Value,
) -> core::result::Result<MemoryEntry, sqlx::Error> {
    sqlx::query_as!(
        MemoryEntryRow,
        r#"
        WITH e AS (
            INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by, source,
                                      run_id, step_id, item_id, agent_id, model, commit_hash,
                                      evidence, pin_repo_id, pin_commit, pin_paths, pin_box_id,
                                      requirement_stamps)
            VALUES ($1, $2, $3, $4, $5, $6, 'run', $7, $8, $9, $10, $11, $12, $13, $15, $16,
                    $17, CASE WHEN $16::text IS NULL THEN NULL ELSE $14::uuid END, $18)
            RETURNING id, project_id, kind, subject, body, state, version, confirmed_at,
                      superseded_by, created_by, created_at, updated_at, source, run_id,
                      step_id, item_id, agent_id, model, commit_hash, evidence, shown_steps,
                      shown_done, shown_failed, trusted, person_touched, suspect_reason,
                      suspect_since, suspect_note, pin_repo_id, pin_commit, pin_paths,
                      pin_box_id,
                      requirement_stamps, baseline_shown, baseline_failed
        ), v AS (
            INSERT INTO memory_entry_revision (entry_id, version, kind, subject, body, state,
                                               author_id, box_id, reason)
            SELECT id, version, kind, subject, body, state, $6, $14, 'created' FROM e
            RETURNING entry_id
        )
        SELECT e.id            AS "id!: MemoryEntryId",
               e.project_id    AS "project_id!: ProjectId",
               e.kind          AS "kind!: MemoryKind",
               e.subject       AS "subject!",
               e.body          AS "body!",
               e.state         AS "state!: MemoryState",
               e.version       AS "version!",
               e.confirmed_at  AS "confirmed_at!",
               e.superseded_by AS "superseded_by: MemoryEntryId",
               e.created_by    AS "created_by!: UserId",
               e.created_at    AS "created_at!",
               e.updated_at    AS "updated_at!",
               e.source        AS "source!: MemorySource",
               e.run_id        AS "run_id: RunId",
               e.step_id       AS "step_id: StepId",
               e.item_id       AS "item_id: ItemId",
               e.agent_id      AS "agent_id: AgentId",
               e.model         AS "model",
               e.commit_hash   AS "commit_hash",
               e.evidence      AS "evidence: Json<MemoryEvidence>",
               e.shown_steps   AS "shown_steps!",
               e.shown_done    AS "shown_done!",
               e.shown_failed  AS "shown_failed!",
               e.trusted       AS "trusted!",
               e.person_touched AS "person_touched!",
               e.suspect_reason AS "suspect_reason?: SuspectReason",
               e.suspect_since AS "suspect_since?",
               e.suspect_note  AS "suspect_note?",
               e.pin_repo_id   AS "pin_repo_id?: RepoId",
               e.pin_commit    AS "pin_commit?",
               e.pin_paths     AS "pin_paths?",
               e.pin_box_id    AS "pin_box_id?: BoxId",
               e.requirement_stamps AS "requirement_stamps!: Json<Vec<RequirementStamp>>",
               e.baseline_shown AS "baseline_shown!",
               e.baseline_failed AS "baseline_failed!"
          FROM e, v
        "#,
        new.id.as_uuid(),
        scope.project.as_uuid(),
        new.kind.as_str(),
        new.subject.as_str(),
        new.body.as_str(),
        facts.started_by.as_uuid(),
        scope.run.as_uuid(),
        step.as_uuid(),
        scope.item.map(ItemId::as_uuid),
        facts.agent_id.map(AgentId::as_uuid),
        facts.model.as_deref(),
        new.commit.as_deref(),
        evidence,
        facts.lease_box_id.map(BoxId::as_uuid),
        new.pin.as_ref().map(|pin| pin.repo_id.as_uuid()),
        new.pin.as_ref().map(|pin| pin.commit.trim()),
        new.pin.as_ref().map(|pin| pin.paths.as_slice()),
        stamps,
    )
    .fetch_one(&mut *conn)
    .await
    .map(MemoryEntry::from)
}

/// MOD-164 D5: `finish_run`'s usage tally, on [`finish_run_on`]'s transaction right after the
/// run's terminal move. For every step of `run` whose `trim_record.memory.shown` is an array,
/// each distinct listed `id` that is a UUID's text and names an entry gains one showing, and one
/// done or one failed by the step's status. A non-array `shown` or a non-UUID `id` counts
/// nothing and refuses nothing. The entries are locked in id order, so two runs ending at once
/// over the same entries queue rather than deadlock.
async fn tally_memory_usage(conn: &mut PgConnection, run: RunId) -> Result<()> {
    sqlx::query!(
        r#"
        WITH listed AS (
            SELECT DISTINCT s.id AS step_id, s.status, e.value ->> 'id' AS entry
              FROM run_step s
             CROSS JOIN LATERAL jsonb_array_elements(
                   CASE WHEN jsonb_typeof(s.trim_record -> 'memory' -> 'shown') = 'array'
                        THEN s.trim_record -> 'memory' -> 'shown'
                        ELSE '[]'::jsonb END) AS e(value)
             WHERE s.run_id = $1
        ), tally AS (
            SELECT CASE WHEN entry ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                        THEN entry::uuid END                         AS entry_id,
                   count(*)::int                                     AS steps,
                   (count(*) FILTER (WHERE status = 'done'))::int    AS done,
                   (count(*) FILTER (WHERE status = 'failed'))::int  AS failed
              FROM listed
             GROUP BY 1
        ), locked AS (
            SELECT m.id FROM memory_entry m JOIN tally t ON t.entry_id = m.id
             ORDER BY m.id
               FOR UPDATE OF m
        )
        UPDATE memory_entry m
           SET shown_steps  = m.shown_steps + t.steps,
               shown_done   = m.shown_done + t.done,
               shown_failed = m.shown_failed + t.failed
          FROM tally t, locked l
         WHERE m.id = t.entry_id AND l.id = m.id
        "#,
        run.as_uuid(),
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// MOD-139 helpers (plan D4).
// ------------------------------------------------------------------------------------------------

/// MOD-139 D4: `insert_run_plan`'s two `23505`s in `MemStore`'s sentences: `run_plan_pkey` is the
/// id, `uq_run_plan_revision` the revision; anything else through [`map_sqlx`].
fn run_plan_insert_refused(err: sqlx::Error, plan: &NewRunPlan) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("run_plan_pkey") => {
            StoreError::Constraint(already_exists("run_plan", plan.id))
        }
        sqlx::Error::Database(db) if db.constraint() == Some("uq_run_plan_revision") => {
            StoreError::Constraint(plan_revision_taken(plan.run_id, plan.revision))
        }
        _ => map_sqlx(err),
    }
}

// ------------------------------------------------------------------------------------------------
// MOD-38 helpers (ANA-11 §5.1, plan D9, D10).
// ------------------------------------------------------------------------------------------------

/// What an amend or a withdraw writes: the columns it moves (`None` leaves one as it is), the
/// revision it records and the deciding item's citation (PRD D3).
///
/// [`WriteStore::amend_requirement`] and [`WriteStore::withdraw_requirement`] differ only in these
/// values, so both are [`revise_requirement`] with a different edit.
pub(super) struct RequirementEdit {
    pub(super) body: Option<String>,
    pub(super) rationale: Option<String>,
    pub(super) priority: Option<Priority>,
    pub(super) state: Option<RequirementState>,
    pub(super) author_id: UserId,
    pub(super) box_id: Option<BoxId>,
    pub(super) reason: String,
    pub(super) decided_by: ItemId,
    pub(super) kind: CitationKind,
}

/// Mints a requirement: the refusals, the counter upsert, the row and revision 1 in one
/// transaction (MOD-149 D5; MOD-38 plan D8's single statement before it).
///
/// Every refusal is decided before a counter moves, in MOD-149 D4's order: the area (joined
/// to its project, which says whether the key is `W-`), then with `refines_id` the parent
/// (found; in reach, nested in its own project or across owners from a workspace's scope row
/// the project is a member of; in its own area when nested; not withdrawn). The parent is
/// read `FOR SHARE`, so a withdraw cannot slip between that check and the insert. A nested
/// row takes its `child_number` from `requirement_child_counter` and no `number`; any other
/// takes its `number` from `requirement_key_counter`. The key is assembled here with
/// [`Requirement::top_level_key`] / [`Requirement::child_key`] and written explicitly.
///
/// A refusal from an insert (`23503` on `created_by` / `box_id`, `23505` on the id) drops the
/// transaction, counter upsert included, so no number is burned.
///
/// # Errors
///
/// [`StoreError::NotFound`] `{ entity: "requirement_area" }` for an unknown area and
/// `{ entity: "requirement" }` for an unknown parent; [`StoreError::Constraint`] for a parent
/// out of reach ([`requirement_refines_outside_reach`]), a nested child in another area
/// ([`requirement_child_area`]), a withdrawn parent ([`requirement_withdrawn`]), a duplicate
/// id or a `created_by` / `box_id` that names no row.
pub(super) async fn mint_in(
    conn: &mut PgConnection,
    area: RequirementAreaId,
    new: NewRequirement,
) -> Result<Requirement> {
    let Some(area_row) = sqlx::query!(
        r#"
            SELECT a.project_id AS "project_id: ProjectId",
                   a.code,
                   p.owner_workspace_id IS NOT NULL AS "scope_row!"
              FROM requirement_area a
              JOIN project p ON p.id = a.project_id
             WHERE a.id = $1
            "#,
        area.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    else {
        return Err(StoreError::NotFound {
            entity: "requirement_area",
            id: area.to_string(),
        });
    };

    // `Some((parent id, parent key))` nests the row; `None` keeps it top-level, with or
    // without a cross-owner `refines_id`.
    let mut nested_under = None;
    if let Some(parent_id) = new.refines_id {
        let Some(parent) = sqlx::query!(
            r#"
                SELECT project_id AS "project_id: ProjectId",
                       area_id    AS "area_id: RequirementAreaId",
                       area_code,
                       key        AS "key!",
                       state      AS "state: RequirementState"
                  FROM requirement WHERE id = $1 FOR SHARE
                "#,
            parent_id.as_uuid(),
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "requirement",
                id: parent_id.to_string(),
            });
        };
        let nested = parent.project_id == area_row.project_id;
        let reaches = nested
            || (!area_row.scope_row
                && sqlx::query_scalar!(
                    r#"
                        SELECT EXISTS (
                            SELECT 1 FROM project t
                              JOIN workspace_project wp ON wp.workspace_id = t.owner_workspace_id
                             WHERE t.id = $1 AND wp.project_id = $2
                        ) AS "reaches!"
                        "#,
                    parent.project_id.as_uuid(),
                    area_row.project_id.as_uuid(),
                )
                .fetch_one(&mut *conn)
                .await
                .map_err(map_sqlx)?);
        if !reaches {
            return Err(StoreError::Constraint(requirement_refines_outside_reach(
                &parent.key,
            )));
        }
        if nested && parent.area_id != area {
            return Err(StoreError::Constraint(requirement_child_area(
                &parent.key,
                &parent.area_code,
            )));
        }
        if parent.state == RequirementState::Withdrawn {
            return Err(StoreError::Constraint(requirement_withdrawn(&parent.key)));
        }
        if nested {
            nested_under = Some((parent_id, parent.key));
        }
    }

    let (number, child_number, key) = if let Some((parent_id, parent_key)) = nested_under {
        let child = sqlx::query_scalar!(
            "INSERT INTO requirement_child_counter (parent_id, last_value) VALUES ($1, 1)
                 ON CONFLICT (parent_id)
                 DO UPDATE SET last_value = requirement_child_counter.last_value + 1
                 RETURNING last_value",
            parent_id.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        (
            None,
            Some(child),
            Requirement::child_key(&parent_key, child),
        )
    } else {
        let number = sqlx::query_scalar!(
            "INSERT INTO requirement_key_counter (area_id, last_value) VALUES ($1, 1)
                 ON CONFLICT (area_id)
                 DO UPDATE SET last_value = requirement_key_counter.last_value + 1
                 RETURNING last_value",
            area.as_uuid(),
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
        (
            Some(number),
            None,
            Requirement::top_level_key(area_row.scope_row, &area_row.code, number),
        )
    };

    let minted = sqlx::query_as!(
        Requirement,
        r#"
            INSERT INTO requirement (id, project_id, area_id, area_code, number, key, refines_id,
                                     child_number, body, rationale, priority, created_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id         AS "id: RequirementId",
                      project_id AS "project_id: ProjectId",
                      area_id    AS "area_id: RequirementAreaId",
                      area_code,
                      number,
                      key        AS "key!",
                      refines_id AS "refines_id: RequirementId",
                      child_number,
                      body,
                      rationale,
                      priority   AS "priority: Priority",
                      state      AS "state: RequirementState",
                      version,
                      created_by AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
        new.id.as_uuid(),
        area_row.project_id.as_uuid(),
        area.as_uuid(),
        area_row.code,
        number,
        key,
        new.refines_id.map(RequirementId::as_uuid),
        child_number,
        new.body,
        new.rationale,
        new.priority.as_str(),
        new.created_by.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    sqlx::query!(
        "INSERT INTO requirement_revision (requirement_id, version, body, rationale, priority,
                                               state, author_id, box_id, reason)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'created')",
        minted.id.as_uuid(),
        minted.version,
        minted.body,
        minted.rationale,
        minted.priority.as_str(),
        minted.state.as_str(),
        new.created_by.as_uuid(),
        new.box_id.map(BoxId::as_uuid),
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    Ok(minted)
}

/// The compare-and-set of an amend or a withdraw, one transaction (plan D9, PRD D3).
///
/// The row is locked `FOR UPDATE` first, so the three refusals are decided against the version
/// the write will move, in the seam's order: NotFound, divergence, then a withdrawn requirement
/// ([`requirement_withdrawn`]). Under that lock one statement moves the row to `version + 1`,
/// inserts its revision and upserts the deciding item's citation at the new version, reviving a
/// tombstone. An `amended_by` / author / box that names no row fails that statement with `23503`,
/// and the transaction is dropped unwritten.
///
/// A divergence answers the revision at `expected_version` as its ancestor; a token newer than
/// the head has no such revision and is `NotFound { entity: "requirement_revision" }`, as
/// `update_item`'s is for `item_revision`.
async fn revise_requirement(
    pool: &sqlx::PgPool,
    id: RequirementId,
    expected_version: i32,
    edit: RequirementEdit,
) -> Result<RequirementUpdate> {
    let mut tx = pool.begin().await.map_err(map_sqlx)?;
    let update = revise_in(&mut tx, id, expected_version, edit).await?;
    if matches!(update, RequirementUpdate::Updated(_)) {
        tx.commit().await.map_err(map_sqlx)?;
    }
    Ok(update)
}

/// [`revise_requirement`]'s statements on the caller's transaction `conn`, without the commit
/// (MOD-118 M4 D7): a requirement-draft accept revises in the same transaction that marks the
/// draft. The caller commits on [`RequirementUpdate::Updated`] and drops `conn`'s transaction on
/// anything else: a divergence or a refusal has written nothing, but the row lock it took is held
/// until then.
///
/// # Errors
///
/// As [`revise_requirement`].
pub(super) async fn revise_in(
    conn: &mut PgConnection,
    id: RequirementId,
    expected_version: i32,
    edit: RequirementEdit,
) -> Result<RequirementUpdate> {
    let Some(head) = sqlx::query_as!(
        Requirement,
        r#"
        SELECT id         AS "id: RequirementId",
               project_id AS "project_id: ProjectId",
               area_id    AS "area_id: RequirementAreaId",
               area_code,
               number,
               key        AS "key!",
               refines_id AS "refines_id: RequirementId",
               child_number,
               body,
               rationale,
               priority   AS "priority: Priority",
               state      AS "state: RequirementState",
               version,
               created_by AS "created_by: UserId",
               created_at,
               updated_at
          FROM requirement WHERE id = $1 FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    else {
        return Err(StoreError::NotFound {
            entity: "requirement",
            id: id.to_string(),
        });
    };

    if head.version != expected_version {
        let ancestor = sqlx::query_as!(
            RequirementRevision,
            r#"
            SELECT requirement_id     AS "requirement_id: RequirementId",
                   version,
                   body,
                   rationale,
                   priority           AS "priority: Priority",
                   state              AS "state: RequirementState",
                   author_id          AS "author_id: UserId",
                   box_id             AS "box_id: BoxId",
                   reason,
                   amended_by_item_id AS "amended_by_item_id: ItemId",
                   created_at
              FROM requirement_revision WHERE requirement_id = $1 AND version = $2
            "#,
            id.as_uuid(),
            expected_version,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "requirement_revision",
            id: format!("{id}@{expected_version}"),
        })?;
        return Ok(RequirementUpdate::Diverged { head, ancestor });
    }
    if head.state == RequirementState::Withdrawn {
        return Err(StoreError::Constraint(requirement_withdrawn(&head.key)));
    }

    let updated = sqlx::query_as!(
        Requirement,
        r#"
        WITH u AS (
            UPDATE requirement SET
                body      = COALESCE($2, body),
                rationale = COALESCE($3, rationale),
                priority  = COALESCE($4, priority),
                state     = COALESCE($5, state),
                version   = version + 1
             WHERE id = $1
            RETURNING id, project_id, area_id, area_code, number, key, refines_id, child_number,
                      body, rationale, priority, state, version, created_by, created_at,
                      updated_at
        ), v AS (
            INSERT INTO requirement_revision (requirement_id, version, body, rationale, priority,
                                              state, author_id, box_id, reason,
                                              amended_by_item_id)
            SELECT id, version, body, rationale, priority, state, $6, $7, $8, $9 FROM u
            RETURNING requirement_id
        ), c AS (
            INSERT INTO item_requirement (item_id, requirement_id, kind, requirement_version)
            SELECT $9, id, $10, version FROM u
            ON CONFLICT (item_id, requirement_id, kind)
            DO UPDATE SET requirement_version = EXCLUDED.requirement_version, deleted_at = NULL
            RETURNING item_id
        )
        SELECT u.id         AS "id!: RequirementId",
               u.project_id AS "project_id!: ProjectId",
               u.area_id    AS "area_id!: RequirementAreaId",
               u.area_code  AS "area_code!",
               u.number       AS "number?",
               u.key          AS "key!",
               u.refines_id   AS "refines_id?: RequirementId",
               u.child_number AS "child_number?",
               u.body       AS "body!",
               u.rationale  AS "rationale!",
               u.priority   AS "priority!: Priority",
               u.state      AS "state!: RequirementState",
               u.version    AS "version!",
               u.created_by AS "created_by!: UserId",
               u.created_at AS "created_at!",
               u.updated_at AS "updated_at!"
          FROM u, v, c
        "#,
        id.as_uuid(),
        edit.body,
        edit.rationale,
        edit.priority.map(Priority::as_str),
        edit.state.map(RequirementState::as_str),
        edit.author_id.as_uuid(),
        edit.box_id.map(BoxId::as_uuid),
        edit.reason,
        edit.decided_by.as_uuid(),
        edit.kind.as_str(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    let Some(updated) = updated else {
        // Impossible for `close_out`'s reason: the row has been locked `FOR UPDATE` since this
        // transaction's first statement, and the `UPDATE` has no other conjunct.
        return Err(StoreError::Backend(format!(
            "requirement `{id}` did not move from version {expected_version} under the row lock \
             this transaction holds"
        )));
    };

    Ok(RequirementUpdate::Updated(updated))
}

// ------------------------------------------------------------------------------------------------
// MOD-9 milestone 3 helpers (plan D75-D79, blueprint D89, D92).
// ------------------------------------------------------------------------------------------------

/// MOD-130 M1 T2 (P9): a race the in-code checks lost, in `MemStore`'s sentence: `target_pkey` is
/// the id, `uq_target_name` the name; anything else through [`map_sqlx`].
fn target_write_refused(err: sqlx::Error, id: TargetId, name: Option<&str>) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("target_pkey") => {
            StoreError::Constraint(already_exists("target", id))
        }
        sqlx::Error::Database(db) if db.constraint() == Some("uq_target_name") => {
            StoreError::Constraint(target_name_taken(name.unwrap_or_default()))
        }
        _ => map_sqlx(err),
    }
}

/// The body of [`WriteStore::record_box_probe`] (MOD-7 D10) inside `conn`'s transaction, shared
/// with [`WriteStore::record_target_probe`] (MOD-44 M1, P12) so the two writers cannot drift: the
/// probe columns, then the whole `box_tool` set deleted and re-inserted. A refusal is an `Err`,
/// and the caller drops the transaction with it.
async fn write_box_probe(conn: &mut PgConnection, probe: &BoxProbe) -> Result<()> {
    let updated = sqlx::query!(
        r#"
        UPDATE box
           SET os_version = $2, cpu = $3, ram_mb = $4, gpu_present = $5, gpu_vendor = $6,
               probed_tags = $7, htui_version = $8, last_probed_at = $9, probe_spec_digest = $10
         WHERE id = $1
        RETURNING id AS "id!: BoxId"
        "#,
        probe.box_id.as_uuid(),
        probe.os_version,
        probe.cpu,
        probe.ram_mb,
        probe.gpu_present,
        probe.gpu_vendor.as_deref(),
        &probe.probed_tags,
        probe.htui_version,
        probe.probed_at,
        probe.spec_digest,
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    if updated.is_none() {
        return Err(StoreError::NotFound {
            entity: "box",
            id: probe.box_id.to_string(),
        });
    }

    sqlx::query!(
        "DELETE FROM box_tool WHERE box_id = $1",
        probe.box_id.as_uuid()
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    let names: Vec<String> = probe.tools.iter().map(|tool| tool.name.clone()).collect();
    let versions: Vec<String> = probe
        .tools
        .iter()
        .map(|tool| tool.version.clone())
        .collect();
    let paths: Vec<String> = probe.tools.iter().map(|tool| tool.path.clone()).collect();
    sqlx::query!(
        r#"
        INSERT INTO box_tool (box_id, name, version, path, probed_at)
        SELECT $1, t.name, t.version, t.path, $5
          FROM UNNEST($2::text[], $3::text[], $4::text[]) AS t(name, version, path)
        "#,
        probe.box_id.as_uuid(),
        &names,
        &versions,
        &paths,
        probe.probed_at,
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-130 M1 T2 (blueprint B7): the target row locked `FOR UPDATE` for the rest of `conn`'s
/// transaction, or `NotFound`.
async fn lock_target(conn: &mut PgConnection, id: TargetId) -> Result<Target> {
    sqlx::query_as!(
        Target,
        r#"
            SELECT id          AS "id: TargetId",
                   name,
                   kind        AS "kind: TargetKind",
                   locator,
                   box_id      AS "box_id: BoxId",
                   probed_at,
                   probed_by_box_id AS "probed_by: BoxId",
                   probe_error,
                   image_digest,
                   retired_at,
                   created_at,
                   updated_at
              FROM target
             WHERE id = $1
               FOR UPDATE
            "#,
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "target",
        id: id.to_string(),
    })
}

/// MOD-131 M1 (P9): the name of the target that makes `box_id` a remote box, when one does: an
/// `ssh` target bound to it, or an `ssh_docker` target bound to one of its containers (M3, P37);
/// of several, the first by name bytes.
async fn remote_target_of(conn: &mut PgConnection, box_id: BoxId) -> Result<Option<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT t.name FROM target t
          LEFT JOIN box c ON c.id = t.box_id
         WHERE (t.kind = 'ssh' AND t.box_id = $1)
            OR (t.kind = 'ssh_docker' AND c.parent_box_id = $1)
         ORDER BY t.name COLLATE "C"
         LIMIT 1
        "#,
        box_id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-131 M1 (P9): a target probe's `by` read `FOR KEY SHARE` for the rest of `conn`'s
/// transaction, or `references_no_row("target.probed_by_box_id")`.
async fn lock_prober(conn: &mut PgConnection, by: BoxId) -> Result<()> {
    let known = sqlx::query_scalar!(
        "SELECT id FROM box WHERE id = $1 FOR KEY SHARE",
        by.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?;
    match known {
        Some(_) => Ok(()),
        None => Err(StoreError::Constraint(references_no_row(
            "target.probed_by_box_id",
            by,
            "box",
        ))),
    }
}

/// MOD-43 M1 (P2): the `local` target bound to `box_id`, if there is one.
async fn bound_local_target(conn: &mut PgConnection, box_id: BoxId) -> Result<Option<Target>> {
    sqlx::query_as!(
        Target,
        r#"
            SELECT id          AS "id: TargetId",
                   name,
                   kind        AS "kind: TargetKind",
                   locator,
                   box_id      AS "box_id: BoxId",
                   probed_at,
                   probed_by_box_id AS "probed_by: BoxId",
                   probe_error,
                   image_digest,
                   retired_at,
                   created_at,
                   updated_at
              FROM target
             WHERE kind = 'local' AND box_id = $1
            "#,
        box_id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-130 M1 T2 (blueprint B7): a whole `box` row locked `FOR UPDATE` for the rest of `conn`'s
/// transaction, if there is one.
async fn lock_box_row(conn: &mut PgConnection, id: BoxId) -> Result<Option<BoxRow>> {
    sqlx::query_as!(
        BoxRow,
        r#"
        SELECT id             AS "id: BoxId",
               user_id        AS "user_id: UserId",
               hostname,
               os_family      AS "os_family: htui_core::model::OsFamily",
               os_version, arch, cpu, ram_mb, gpu_present, gpu_vendor, htui_version,
               probed_tags, declared_tags, quirks, settings,
               registered_at, last_seen_at, last_probed_at, updated_at, edit_version,
               kind           AS "kind: BoxKind",
               parent_box_id  AS "parent_box_id: BoxId"
          FROM box WHERE id = $1
           FOR UPDATE
        "#,
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-130 M1 T4 (blueprint B3, B7): a target named as a level's value, read `FOR SHARE` for the
/// rest of `conn`'s transaction, so a concurrent retire or delete waits for the level's write and
/// then sees it; a setter that waited behind a retire sees `retired_at`, and one behind a delete
/// sees no row. No row is `references_no_row(column)`, a retired one [`target_retired`].
async fn share_level_target(
    conn: &mut PgConnection,
    column: &str,
    target: Option<TargetId>,
) -> Result<()> {
    let Some(id) = target else {
        return Ok(());
    };
    let row = sqlx::query!(
        "SELECT name, retired_at FROM target WHERE id = $1 FOR SHARE",
        id.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)?;
    match row {
        None => Err(StoreError::Constraint(references_no_row(
            column, id, "target",
        ))),
        Some(row) if row.retired_at.is_some() => {
            Err(StoreError::Constraint(target_retired(&row.name)))
        }
        Some(_) => Ok(()),
    }
}

/// MOD-130 M1 T4 (blueprint B11): the Settings default row, parsed, on any executor. The
/// statement is `box_probe_spec`'s byte for byte, so it reuses that offline entry.
async fn default_target_on<'e, E: PgExecutor<'e>>(executor: E) -> Result<Option<DefaultTarget>> {
    let row = sqlx::query!(
        "SELECT value, updated_at FROM app_setting WHERE key = $1",
        DEFAULT_TARGET_KEY,
    )
    .fetch_optional(executor)
    .await
    .map_err(map_sqlx)?;
    row.map(|row| DefaultTarget::parse(&row.value, row.updated_at))
        .transpose()
}

/// MOD-130 M1 T4 (D14, blueprint B5): the P9 labels of every level and the Settings default
/// naming `id`, read in `conn`'s transaction after the target row's lock.
async fn target_users(conn: &mut PgConnection, id: TargetId) -> Result<Vec<String>> {
    let rows = sqlx::query!(
        r#"
        SELECT 'project' AS "kind!", p.slug AS "name!", NULL::text AS "project?",
               NULL::text AS "workspace?"
          FROM project p WHERE p.target_id = $1
        UNION ALL
        SELECT 'workflow', g.name, gp.slug, w.slug
          FROM step_graph g
          LEFT JOIN project gp ON gp.id = g.project_id
          LEFT JOIN workspace w ON w.id = g.workspace_id
         WHERE g.target_id = $1
        UNION ALL
        SELECT 'item', i.key, ip.slug, NULL
          FROM item i JOIN project ip ON ip.id = i.project_id
         WHERE i.target_id = $1
        "#,
        id.as_uuid(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let mut users: Vec<String> = rows
        .into_iter()
        .map(|row| match row.kind.as_str() {
            "project" => target_user_project(&row.name),
            "workflow" => {
                target_user_graph(&row.name, row.project.as_deref(), row.workspace.as_deref())
            }
            _ => target_user_item(&row.name, row.project.as_deref().unwrap_or_default()),
        })
        .collect();
    if default_target_on(&mut *conn)
        .await?
        .is_some_and(|default| default.target == id)
    {
        users.push(TARGET_USER_DEFAULT.to_owned());
    }
    Ok(users)
}

/// MOD-130 M1 T4: the refusals `retire_target` and `delete_target` share, with the target row
/// locked `FOR UPDATE` first (blueprint B7): unknown, local, in use.
async fn lock_free_target(conn: &mut PgConnection, id: TargetId) -> Result<Target> {
    let current = lock_target(&mut *conn, id).await?;
    if current.kind == TargetKind::Local {
        return Err(StoreError::Constraint(target_built_in()));
    }
    let users = target_users(&mut *conn, id).await?;
    if !users.is_empty() {
        return Err(StoreError::Constraint(target_in_use(&current.name, &users)));
    }
    Ok(current)
}

/// MOD-130 M1 T2: whether a target other than `except` holds `name`.
async fn target_name_held(
    conn: &mut PgConnection,
    name: &str,
    except: Option<TargetId>,
) -> Result<bool> {
    sqlx::query_scalar!(
        r#"
        SELECT EXISTS (SELECT 1 FROM target WHERE name = $1 AND id IS DISTINCT FROM $2) AS "held!"
        "#,
        name,
        except.map(TargetId::as_uuid),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-127 M2 D2: `mcp_server_name_key`'s `23505` in `MemStore`'s sentence; anything else through
/// [`map_sqlx`].
fn mcp_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("mcp_server_name_key") => {
            StoreError::Constraint(already_exists("mcp_server", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_mcp_server`'s refusals in `MemStore`'s order: `mcp_server_pkey` is the id, then the
/// name.
fn mcp_insert_refused(err: sqlx::Error, new: &NewMcpServer) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("mcp_server_pkey") => {
            StoreError::Constraint(already_exists("mcp_server", new.id))
        }
        _ => mcp_name_taken(err, &new.name),
    }
}

/// MOD-127 M3 D3: `command_name_key`'s `23505` in `MemStore`'s sentence; anything else through
/// [`map_sqlx`].
fn command_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("command_name_key") => {
            StoreError::Constraint(already_exists("command", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_command`'s refusals in `MemStore`'s order: `command_pkey` is the id, then the name.
fn command_insert_refused(err: sqlx::Error, new: &NewCommand) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("command_pkey") => {
            StoreError::Constraint(already_exists("command", new.id))
        }
        _ => command_name_taken(err, &new.name),
    }
}

/// MOD-127 M3 D4: `env_preset_name_key`'s `23505` in `MemStore`'s sentence; anything else
/// through [`map_sqlx`].
fn env_preset_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("env_preset_name_key") => {
            StoreError::Constraint(already_exists("env_preset", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_env_preset`'s refusals in `MemStore`'s order: `env_preset_pkey` is the id, then the
/// name.
fn env_preset_insert_refused(err: sqlx::Error, new: &NewEnvPreset) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("env_preset_pkey") => {
            StoreError::Constraint(already_exists("env_preset", new.id))
        }
        _ => env_preset_name_taken(err, &new.name),
    }
}

/// MOD-26 D4: `uq_persona_name`'s `23505` in `MemStore`'s sentence; anything else through
/// [`map_sqlx`].
fn persona_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("uq_persona_name") => {
            StoreError::Constraint(already_exists("persona", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_persona`'s refusals in `MemStore`'s order: `persona_pkey` is the id, then the name.
fn persona_insert_refused(err: sqlx::Error, new: &NewPersona) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("persona_pkey") => {
            StoreError::Constraint(already_exists("persona", new.id))
        }
        _ => persona_name_taken(err, &new.name),
    }
}

/// MOD-26 D5, MOD-137 D7, MOD-141 M2 D2, MOD-143 R1 F3: a phase row's seven foreign keys
/// (`fk_step_graph_phase_persona`, the four divide columns' and the judge's; 0003 left the
/// judge's unnamed: Postgres's own `<table>_<column>_fkey`; and the subgraph graph's) in
/// `MemStore`'s sentence (every other
/// `23xxx` stays raw, `error.rs`);
/// anything else through [`map_sqlx`]. Sound only because the writer decided the position and
/// name clashes before the statement (blueprint §T2.2): the deferrable uniques are checked after
/// every FK trigger, so an FK error no longer means "no clash". `create_phase` reaches it only
/// for a row deleted after [`phase_reference_refusal`]'s pre-read; `update_phase`'s one column
/// (`persona_id`) has no rival reference to order against.
fn phase_fk_refused(err: sqlx::Error, phase: &StepGraphPhase) -> StoreError {
    let refs: [(&str, &str, Option<Uuid>, &str); 7] = [
        (
            "fk_step_graph_phase_persona",
            "step_graph_phase.persona_id",
            phase.persona_id.map(PersonaId::as_uuid),
            "persona",
        ),
        (
            "fk_step_graph_phase_planner_persona",
            "step_graph_phase.planner_persona_id",
            phase.planner_persona_id.map(PersonaId::as_uuid),
            "persona",
        ),
        (
            "fk_step_graph_phase_integrate_persona",
            "step_graph_phase.integrate_persona_id",
            phase.integrate_persona_id.map(PersonaId::as_uuid),
            "persona",
        ),
        (
            "fk_step_graph_phase_planner_agent",
            "step_graph_phase.planner_agent_id",
            phase.planner_agent_id.map(AgentId::as_uuid),
            "agent",
        ),
        (
            "fk_step_graph_phase_integrate_agent",
            "step_graph_phase.integrate_agent_id",
            phase.integrate_agent_id.map(AgentId::as_uuid),
            "agent",
        ),
        (
            "step_graph_phase_judge_agent_id_fkey",
            "step_graph_phase.judge_agent_id",
            phase.judge_agent_id.map(AgentId::as_uuid),
            "agent",
        ),
        (
            "fk_step_graph_phase_subgraph",
            "step_graph_phase.subgraph_graph_id",
            phase.subgraph_graph_id.map(StepGraphId::as_uuid),
            "step_graph",
        ),
    ];
    if let sqlx::Error::Database(db) = &err
        && let Some((_, column, Some(id), table)) = refs
            .iter()
            .find(|(constraint, ..)| db.constraint() == Some(*constraint))
    {
        return StoreError::Constraint(references_no_row(column, id, table));
    }
    map_sqlx(err)
}

/// MOD-139 M1 F1: `fk_run_step_parent_step`'s `23503` in `MemStore`'s sentence. The key is
/// `(run_id, parent_step_id)`, so an unknown parent and a step of another run are one violation
/// and one sentence; anything else through [`map_sqlx`].
fn parent_fk_refused(err: sqlx::Error, parent: Option<StepId>, run: RunId) -> StoreError {
    if let sqlx::Error::Database(db) = &err
        && db.constraint() == Some("fk_run_step_parent_step")
        && let Some(parent) = parent
    {
        return StoreError::Constraint(references_no_row(
            "run_step.parent_step_id",
            parent,
            &format!("run_step of run {run}"),
        ));
    }
    map_sqlx(err)
}

/// MOD-143 S5: `create_run`'s `INSERT` refusals. `uq_run_parent_step_item`'s `23505` (a child
/// run raced in after the check) is [`child_run_exists`]'s sentence, `MemStore`'s; the rest
/// through [`workspace_fk_refused`].
fn create_run_refused(err: sqlx::Error, new: &NewRun) -> StoreError {
    if let sqlx::Error::Database(db) = &err
        && db.constraint() == Some("uq_run_parent_step_item")
        && let Some(step) = new.parent_step_id
    {
        return StoreError::Constraint(child_run_exists(step, new.item_id));
    }
    workspace_fk_refused(err, "fk_run_workspace")
}

/// MOD-125 M2 D10 (M1 review L-3): `constraint`'s `23503` (`fk_run_workspace`,
/// `fk_queue_entry_workspace`) in [`workspace_gone`]'s sentence, `MemStore`'s; anything else
/// through [`map_sqlx`].
fn workspace_fk_refused(err: sqlx::Error, constraint: &str) -> StoreError {
    if let sqlx::Error::Database(db) = &err
        && db.constraint() == Some(constraint)
    {
        return StoreError::Constraint(workspace_gone());
    }
    map_sqlx(err)
}

/// MOD-137 D3: the three `uq_step_graph_*_name` partial uniques' `23505` and the two owner FKs'
/// `23503` in `MemStore`'s sentences; anything else through [`map_sqlx`].
fn graph_name_refused(err: sqlx::Error, name: &str, scope: GraphScope) -> StoreError {
    let sqlx::Error::Database(db) = &err else {
        return map_sqlx(err);
    };
    match (db.constraint(), scope) {
        (
            Some(
                "uq_step_graph_project_name"
                | "uq_step_graph_workspace_name"
                | "uq_step_graph_library_name",
            ),
            _,
        ) => StoreError::Constraint(graph_name_is_taken(name, scope)),
        (Some("step_graph_project_id_fkey"), GraphScope::Project(project)) => {
            StoreError::Constraint(references_no_row(
                "step_graph.project_id",
                project,
                "project",
            ))
        }
        (Some("fk_step_graph_workspace"), GraphScope::Workspace(workspace)) => {
            StoreError::Constraint(references_no_row(
                "step_graph.workspace_id",
                workspace,
                "workspace",
            ))
        }
        _ => map_sqlx(err),
    }
}

/// MOD-137 D5, F7: `graph`'s revision + 1, as the first statement of the caller's transaction
/// (graph row first, then its phase rows). `false` when no such graph (the writer's own statement
/// then refuses as it always has).
async fn bump_graph(conn: &mut PgConnection, graph: StepGraphId) -> Result<bool> {
    let bumped = sqlx::query!(
        "UPDATE step_graph SET revision = revision + 1 WHERE id = $1",
        graph.as_uuid(),
    )
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(bumped.rows_affected() == 1)
}

/// [`bump_graph`] through a phase: `None` when the phase names no row.
///
/// `Some` does **not** prove the phase still exists (review R1 A-M1): after waiting on the graph
/// row lock, `UPDATE ... FROM` re-checks only the graph row and reuses the phase row it joined
/// before the wait, so a phase a concurrent transaction deleted still bumps. The caller's next
/// statement, which takes a new snapshot, must decide existence and roll back on a miss.
async fn bump_graph_of_phase(
    conn: &mut PgConnection,
    phase: PhaseId,
) -> Result<Option<StepGraphId>> {
    sqlx::query_scalar!(
        r#"
        UPDATE step_graph g SET revision = g.revision + 1
          FROM step_graph_phase p
         WHERE p.id = $1 AND g.id = p.graph_id
        RETURNING g.id AS "id: StepGraphId"
        "#,
        phase.as_uuid(),
    )
    .fetch_optional(conn)
    .await
    .map_err(map_sqlx)
}

/// MOD-137 blueprint §T2.2 step 4, decided by the writer: after 0020 the deferrable
/// `uq_step_graph_phase_{position,name}` are checked after every FK trigger, so the statement
/// would report an unknown persona or agent before a clash. Run inside the writer's transaction,
/// after its bump has locked the graph row, against the row as it will be written; `except` is
/// the row's own id on an update. `new` is the id an insert mints (`None` on an update): one held
/// by any graph's phase is refused here, so the persona and agent pre-read cannot answer first
/// (review R1 A-L4). Position first, then name, then the id, `MemStore`'s order and sentences.
async fn phase_clash(
    conn: &mut PgConnection,
    graph: StepGraphId,
    position: i32,
    name: &str,
    except: Option<PhaseId>,
    new: Option<PhaseId>,
) -> Result<Option<String>> {
    let clash = sqlx::query!(
        r#"
        SELECT EXISTS (SELECT 1 FROM step_graph_phase
                        WHERE graph_id = $1 AND position = $2
                          AND id IS DISTINCT FROM $4) AS "position!",
               EXISTS (SELECT 1 FROM step_graph_phase
                        WHERE graph_id = $1 AND name = $3
                          AND id IS DISTINCT FROM $4) AS "name!",
               EXISTS (SELECT 1 FROM step_graph_phase WHERE id = $5) AS "id!"
        "#,
        graph.as_uuid(),
        position,
        name,
        except.map(PhaseId::as_uuid),
        new.map(PhaseId::as_uuid),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(if clash.position {
        Some(phase_position_is_taken(position, graph))
    } else if clash.name {
        Some(phase_name_is_taken(name, graph))
    } else {
        new.filter(|_| clash.id)
            .map(|id| already_exists("step_graph_phase", id))
    })
}

/// MOD-137 blueprint §T2.2 steps 5-6, decided by the writer: the six foreign-key triggers fire in
/// constraint creation order (0003's judge key is the oldest, so its trigger is not in the order
/// `MemStore` checks; then persona, planner persona, planner agent, integrate persona, integrate
/// agent), so a row with two bad references would name a different column than `MemStore`, which
/// checks the personas first, then planner, integrate and judge agents (MOD-141 M2 D2). One
/// pre-read inside the writer's transaction, after [`phase_clash`]; `None` when every named row
/// exists. A row deleted between this read and the insert still reaches [`phase_fk_refused`].
async fn phase_reference_refusal(
    conn: &mut PgConnection,
    phase: &StepGraphPhase,
) -> Result<Option<String>> {
    let found = sqlx::query!(
        r#"
        SELECT ($1::uuid IS NULL OR EXISTS (SELECT 1 FROM persona WHERE id = $1)) AS "persona!",
               ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM persona WHERE id = $2))
                   AS "planner_persona!",
               ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM persona WHERE id = $3))
                   AS "integrate_persona!",
               ($4::uuid IS NULL OR EXISTS (SELECT 1 FROM agent WHERE id = $4))
                   AS "planner_agent!",
               ($5::uuid IS NULL OR EXISTS (SELECT 1 FROM agent WHERE id = $5))
                   AS "integrate_agent!",
               ($6::uuid IS NULL OR EXISTS (SELECT 1 FROM agent WHERE id = $6))
                   AS "judge_agent!"
        "#,
        phase.persona_id.map(PersonaId::as_uuid),
        phase.planner_persona_id.map(PersonaId::as_uuid),
        phase.integrate_persona_id.map(PersonaId::as_uuid),
        phase.planner_agent_id.map(AgentId::as_uuid),
        phase.integrate_agent_id.map(AgentId::as_uuid),
        phase.judge_agent_id.map(AgentId::as_uuid),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)?;
    let personas = [
        (
            "step_graph_phase.persona_id",
            found.persona,
            phase.persona_id,
        ),
        (
            "step_graph_phase.planner_persona_id",
            found.planner_persona,
            phase.planner_persona_id,
        ),
        (
            "step_graph_phase.integrate_persona_id",
            found.integrate_persona,
            phase.integrate_persona_id,
        ),
    ];
    if let Some((column, _, Some(id))) = personas.into_iter().find(|(_, found, _)| !found) {
        return Ok(Some(references_no_row(column, id, "persona")));
    }
    let agents = [
        (
            "step_graph_phase.planner_agent_id",
            found.planner_agent,
            phase.planner_agent_id,
        ),
        (
            "step_graph_phase.integrate_agent_id",
            found.integrate_agent,
            phase.integrate_agent_id,
        ),
        (
            "step_graph_phase.judge_agent_id",
            found.judge_agent,
            phase.judge_agent_id,
        ),
    ];
    if let Some((column, _, Some(id))) = agents.into_iter().find(|(_, found, _)| !found) {
        return Ok(Some(references_no_row(column, id, "agent")));
    }
    Ok(None)
}

/// MOD-143 S6: `replace_graph`'s subgraph references (a graph scoped `scope`), in
/// [`graph_body_graph_refs`] order: the first that names no graph, an override graph, or a graph
/// `scope` cannot reach ([`subgraph_scope_reaches`]). The referenced graphs are read `FOR SHARE`.
async fn subgraph_ref_refusal_on(
    conn: &mut PgConnection,
    scope: GraphScope,
    body: &GraphBody,
) -> Result<Option<String>> {
    let refs = graph_body_graph_refs(body);
    if refs.is_empty() {
        return Ok(None);
    }
    let ids: Vec<Uuid> = refs.iter().map(|(_, id)| id.as_uuid()).collect();
    let rows = sqlx::query!(
        r#"
        SELECT id           AS "id: StepGraphId",
               project_id   AS "project_id: ProjectId",
               workspace_id AS "workspace_id: WorkspaceId",
               is_override
          FROM step_graph WHERE id = ANY($1)
           FOR SHARE
        "#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    let workspaces = match scope {
        GraphScope::Project(project) => sqlx::query_scalar!(
            r#"
            SELECT workspace_id AS "workspace_id: WorkspaceId"
              FROM workspace_project WHERE project_id = $1
            "#,
            project.as_uuid(),
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(map_sqlx)?,
        GraphScope::Workspace(_) | GraphScope::Library => Vec::new(),
    };
    for (column, child) in refs {
        let node = body
            .nodes
            .iter()
            .find(|node| node.phase.subgraph_graph_id == Some(child))
            .map_or("", |node| node.phase.name.as_str());
        let Some(row) = rows.iter().find(|row| row.id == child) else {
            return Ok(Some(references_no_row(column, child, "step_graph")));
        };
        if row.is_override {
            return Ok(Some(subgraph_graph_is_override(node, child)));
        }
        let Some(child_scope) = GraphScope::from_columns(row.project_id, row.workspace_id) else {
            return Err(StoreError::Backend(format!(
                "step_graph `{child}` has both project_id and workspace_id (ck_step_graph_owner)"
            )));
        };
        if !subgraph_scope_reaches(scope, child_scope, &workspaces) {
            return Ok(Some(subgraph_graph_out_of_scope(node, child)));
        }
    }
    Ok(None)
}

/// The one `INSERT INTO step_graph_phase ... RETURNING` (MOD-137 blueprint §T2.2), so
/// `create_phase` and `replace_graph` share the statement and its `.sqlx` entry. `updated_at` is
/// left to the server. The driver's error comes back raw for the caller's [`phase_fk_refused`].
async fn insert_phase<'e, E: PgExecutor<'e>>(
    executor: E,
    phase: &StepGraphPhase,
) -> std::result::Result<StepGraphPhase, sqlx::Error> {
    sqlx::query_as!(
        StepGraphPhase,
        r#"
        INSERT INTO step_graph_phase (id, graph_id, position, name, fan_out, gate, gate_hard,
                                      retry_limit, input_kinds, output_kind, isolation,
                                      command_queue, verify_command, template_name,
                                      template_version, token_budget, persona_id, split,
                                      palette, plan_scope, planner_persona_id,
                                      planner_agent_id, planner_model, integrate_persona_id,
                                      integrate_agent_id, integrate_model, max_parts,
                                      deadline_seconds, judge_agent_id, judge_model,
                                      subgraph_graph_id, subgraph_source, needs_repo)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31, $32, $33)
        RETURNING id                   AS "id: PhaseId",
                  graph_id             AS "graph_id: StepGraphId",
                  position,
                  name,
                  fan_out,
                  gate                 AS "gate: htui_core::model::Gate",
                  gate_hard,
                  retry_limit,
                  input_kinds,
                  output_kind,
                  isolation            AS "isolation: Isolation",
                  command_queue        AS "command_queue: htui_core::model::CommandQueue",
                  verify_command,
                  template_name,
                  template_version,
                  token_budget,
                  persona_id           AS "persona_id: PersonaId",
                  split                AS "split: Split",
                  palette,
                  plan_scope           AS "plan_scope: PlanScope",
                  planner_persona_id   AS "planner_persona_id: PersonaId",
                  planner_agent_id     AS "planner_agent_id: AgentId",
                  planner_model,
                  integrate_persona_id AS "integrate_persona_id: PersonaId",
                  integrate_agent_id   AS "integrate_agent_id: AgentId",
                  integrate_model,
                  max_parts,
                  deadline_seconds,
                  judge_agent_id       AS "judge_agent_id: AgentId",
                  judge_model,
                  subgraph_graph_id    AS "subgraph_graph_id: StepGraphId",
                  subgraph_source      AS "subgraph_source: SubgraphSource",
                  needs_repo,
                  updated_at
        "#,
        phase.id.as_uuid(),
        phase.graph_id.as_uuid(),
        phase.position,
        phase.name,
        phase.fan_out,
        phase.gate.as_str(),
        phase.gate_hard,
        phase.retry_limit,
        &phase.input_kinds[..],
        phase.output_kind,
        phase.isolation.map(Isolation::as_str),
        phase.command_queue.as_str(),
        phase.verify_command.as_deref(),
        phase.template_name,
        phase.template_version,
        phase.token_budget,
        phase.persona_id.map(PersonaId::as_uuid),
        phase.split.as_str(),
        phase.palette,
        phase.plan_scope.map(PlanScope::as_str),
        phase.planner_persona_id.map(PersonaId::as_uuid),
        phase.planner_agent_id.map(AgentId::as_uuid),
        phase.planner_model.as_deref(),
        phase.integrate_persona_id.map(PersonaId::as_uuid),
        phase.integrate_agent_id.map(AgentId::as_uuid),
        phase.integrate_model.as_deref(),
        phase.max_parts,
        phase.deadline_seconds,
        phase.judge_agent_id.map(AgentId::as_uuid),
        phase.judge_model.as_deref(),
        phase.subgraph_graph_id.map(StepGraphId::as_uuid),
        phase.subgraph_source.map(SubgraphSource::as_str),
        phase.needs_repo,
    )
    .fetch_one(executor)
    .await
}

/// The one `INSERT INTO step_graph_edge` (MOD-137 blueprint §T3.4), shared by `replace_graph`,
/// `seed_project` and `load_demo` so the three bind one statement and one `.sqlx` entry.
pub(super) async fn insert_edge<'e, E: PgExecutor<'e>>(
    executor: E,
    edge: &StepGraphEdge,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO step_graph_edge (id, graph_id, from_phase_id, to_phase_id, kind, predicate, \
         loop_limit) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        edge.id.as_uuid(),
        edge.graph_id.as_uuid(),
        edge.from.as_uuid(),
        edge.to.as_uuid(),
        edge.kind.as_str(),
        // Review R1 B-L1: a JSON `null` predicate is SQL `NULL`, never `jsonb 'null'`.
        edge_predicate(edge).map(|predicate| &predicate.0),
        edge.loop_limit,
    )
    .execute(executor)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-138 D7: `graph`'s phases and edges, read inside a per-row writer's transaction after its
/// bump, so the graph row lock is held and every graph-content writer that committed before it
/// is seen (READ COMMITTED: each statement takes a fresh snapshot). The readers' own literals,
/// so no new `.sqlx` entry.
async fn graph_shape_on(
    conn: &mut PgConnection,
    graph: StepGraphId,
) -> Result<(Vec<StepGraphPhase>, Vec<StepGraphEdge>)> {
    let phases = phase_rows_on(&mut *conn, graph).await?;
    let edges = graph_edges_on(&mut *conn, graph).await?;
    Ok((phases, edges))
}

/// Replaces `graph`'s edges whole: `replace_graph`'s step 11 and MOD-138 D7's re-derivation.
/// The `DELETE` is the literal `replace_graph` always prepared (the offline hash is the literal),
/// then the one shared [`insert_edge`] per edge.
async fn replace_edges(
    conn: &mut PgConnection,
    graph: StepGraphId,
    edges: &[StepGraphEdge],
) -> Result<()> {
    sqlx::query!(
        "DELETE FROM step_graph_edge WHERE graph_id = $1",
        graph.as_uuid()
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    for edge in edges {
        Box::pin(insert_edge(&mut *conn, edge)).await?;
    }
    Ok(())
}

/// `replace_graph`'s in-place write of a kept node: every column [`StepGraphPhase`] carries
/// (MOD-141 M2 D1). The driver's error comes back raw for the caller's [`phase_fk_refused`].
async fn update_kept_phase(
    conn: &mut PgConnection,
    phase: &StepGraphPhase,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        UPDATE step_graph_phase SET position = $3, name = $4, fan_out = $5, gate = $6,
            gate_hard = $7, retry_limit = $8, input_kinds = $9, output_kind = $10, isolation = $11,
            command_queue = $12, verify_command = $13, template_name = $14,
            template_version = $15, token_budget = $16, persona_id = $17, split = $18,
            palette = $19, plan_scope = $20, planner_persona_id = $21, planner_agent_id = $22,
            planner_model = $23, integrate_persona_id = $24, integrate_agent_id = $25,
            integrate_model = $26, max_parts = $27, deadline_seconds = $28, judge_agent_id = $29,
            judge_model = $30, subgraph_graph_id = $31, subgraph_source = $32, needs_repo = $33
         WHERE id = $1 AND graph_id = $2
        "#,
        phase.id.as_uuid(),
        phase.graph_id.as_uuid(),
        phase.position,
        phase.name,
        phase.fan_out,
        phase.gate.as_str(),
        phase.gate_hard,
        phase.retry_limit,
        &phase.input_kinds[..],
        phase.output_kind,
        phase.isolation.map(Isolation::as_str),
        phase.command_queue.as_str(),
        phase.verify_command.as_deref(),
        phase.template_name,
        phase.template_version,
        phase.token_budget,
        phase.persona_id.map(PersonaId::as_uuid),
        phase.split.as_str(),
        phase.palette,
        phase.plan_scope.map(PlanScope::as_str),
        phase.planner_persona_id.map(PersonaId::as_uuid),
        phase.planner_agent_id.map(AgentId::as_uuid),
        phase.planner_model.as_deref(),
        phase.integrate_persona_id.map(PersonaId::as_uuid),
        phase.integrate_agent_id.map(AgentId::as_uuid),
        phase.integrate_model.as_deref(),
        phase.max_parts,
        phase.deadline_seconds,
        phase.judge_agent_id.map(AgentId::as_uuid),
        phase.judge_model.as_deref(),
        phase.subgraph_graph_id.map(StepGraphId::as_uuid),
        phase.subgraph_source.map(SubgraphSource::as_str),
        phase.needs_repo,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// One `phase_part` row (MOD-137 D8), written by `replace_graph` only.
async fn insert_part(conn: &mut PgConnection, part: &PhasePart) -> Result<()> {
    sqlx::query!(
        "INSERT INTO phase_part (phase_id, position, key, title, brief, owned_paths, acceptance, \
         agent_id, model, persona_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        part.phase_id.as_uuid(),
        part.position,
        part.key,
        part.title,
        part.brief,
        &part.owned_paths[..],
        part.acceptance.as_deref(),
        part.agent_id.map(AgentId::as_uuid),
        part.model.as_deref(),
        part.persona_id.map(PersonaId::as_uuid),
    )
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// A persona blob as `JSONB`, `create_run`'s shape.
fn persona_json<T: serde::Serialize>(column: &str, value: &T) -> Result<Value> {
    serde_json::to_value(value)
        .map_err(|error| StoreError::Constraint(format!("{column} does not serialise: {error}")))
}

/// D92 (F-P): `skill_name_key`'s `23505` in the sentence `MemStore` gives a taken name; anything
/// else through [`map_sqlx`].
fn skill_name_taken(err: sqlx::Error, name: &str) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("skill_name_key") => {
            StoreError::Constraint(already_exists("skill", name))
        }
        _ => map_sqlx(err),
    }
}

/// `create_skill`'s `INSERT INTO skill` refusals in `MemStore`'s sentences: `skill_pkey`'s `23505`
/// is [`already_exists`] on the id, then [`skill_name_taken`].
fn skill_insert_refused(err: sqlx::Error, new: &NewSkill) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.constraint() == Some("skill_pkey") => {
            StoreError::Constraint(already_exists("skill", new.id))
        }
        _ => skill_name_taken(err, &new.name),
    }
}

/// MOD-127 M2 R1: a skill and an `mcp_server` never share an id: `create_skill` and
/// `create_mcp_server` refuse an id the other kind holds. The rule dates from M2, when a binding
/// read told the two kinds apart by lookup; since M3 D1 every `toolbox_binding` row carries its
/// `kind`, so reads no longer need it, but the refusal stands (commands and env presets take no
/// part in it). No constraint spans the two tables, so each create takes this transaction-scoped
/// lock on the id (the same key on both sides) and then reads the other table: two creates of one
/// id in two kinds serialise, and the second sees the first.
async fn lock_shared_id(conn: &mut PgConnection, id: Uuid) -> Result<()> {
    sqlx::query_scalar!(
        r#"SELECT 1 AS "locked!" FROM (SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))) AS l"#,
        id.to_string(),
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// `MemStore`'s refusal of a `created_by` that names no `app_user`, the nil UUID worded apart.
pub(super) fn unknown_author(column: &str, id: UserId) -> String {
    if id.as_uuid().is_nil() {
        format!("{column} must reference an app_user; the nil UUID does not")
    } else {
        format!("{column} `{id}` references no app_user")
    }
}

/// D89's classification of an append that wrote nothing, or of bad input before any write
/// (`refusal`), from two reads: a head other than `expected` is `Stale(head)`; then an unknown
/// skill is `NotFound`; then no version at all under a token other than `0` is `NotFound` on the
/// version; then the refusal, if any, is `Constraint`.
///
/// With none of those, the append lost to nothing: a concurrent append leaves a head above
/// `expected`, and `skill_version` rows are only ever removed with their skill, so this arm is
/// answered as a [`StoreError::Backend`] naming what was seen rather than guessed at.
async fn skill_version_miss(
    store: &PgStore,
    skill: SkillId,
    expected: i32,
    refusal: Option<String>,
) -> Result<CasOutcome<SkillVersion>> {
    let head = store.skill_version_rows(skill).await?.pop();
    if let Some(head) = head.as_ref()
        && head.version != expected
    {
        return Ok(CasOutcome::Stale(head.clone()));
    }
    if store.skill_row(skill).await?.is_none() {
        return Err(StoreError::NotFound {
            entity: "skill",
            id: skill.to_string(),
        });
    }
    if head.is_none() && expected != 0 {
        return Err(StoreError::NotFound {
            entity: "skill_version",
            id: skill_version_key(skill, expected),
        });
    }
    match refusal {
        Some(refusal) => Err(StoreError::Constraint(refusal)),
        None => Err(StoreError::Backend(format!(
            "skill {skill}: the append at head {expected} wrote nothing, and the head is still \
             {expected}"
        ))),
    }
}

/// [`WriteStore::finish_run`]'s whole body on `conn`, inside the caller's transaction: the run's
/// terminal move, the run taken `FOR UPDATE`. The item is not written (MOD-144): its progress is
/// the latest graph run's. `finish_run` wraps it in a transaction of its own; MOD-12's
/// [`close_batch`](PgStore::close_batch) runs it for each still-`queued` run of the batch, in the
/// close's transaction (review H2).
async fn finish_run_on(
    conn: &mut PgConnection,
    run: RunId,
    to: RunStatus,
    failure: Option<&str>,
    at: DateTime<Utc>,
) -> Result<()> {
    let Some(status) = sqlx::query_scalar!(
        r#"SELECT status AS "status: RunStatus" FROM run WHERE id = $1 FOR UPDATE"#,
        run.as_uuid(),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?
    else {
        return Err(StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        });
    };

    if !to.is_terminal() {
        return Err(StoreError::Constraint(finish_run_needs_a_terminal_status(
            run, to,
        )));
    }
    if failure.is_some() != (to == RunStatus::Failed) {
        return Err(StoreError::Constraint(failure_disagrees_with_status(
            run,
            to,
            failure.is_some(),
        )));
    }
    // A terminal row reaches nothing, so `legal_move` is the whole refusal: `run_is_terminal`
    // would only say the same thing in a second sentence.
    legal_move(status, to)?;
    // MOD-164 D5: the terminal move happens once (the run is held `FOR UPDATE`), so the usage
    // tally does too.
    tally_memory_usage(conn, run).await?;

    sqlx::query!(
        "UPDATE run \
            SET status      = $2, \
                failure     = COALESCE($3, failure), \
                finished_at = COALESCE(finished_at, $4) \
          WHERE id = $1",
        run.as_uuid(),
        to as RunStatus,
        failure,
        at,
    )
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    // MOD-133 D4: a `done` run's integration records, in the same transaction.
    if to == RunStatus::Done {
        write_integrations(conn, run).await?;
    }

    Ok(())
}

/// MOD-133 D4: `finish_run(Done)`'s records, on the caller's transaction with the run held
/// `FOR UPDATE`: one `pending` row per `graph_snapshot.integrate` entry whose mode is not `local`
/// and whose repo has a `run_step_commit` with an `after_hash` in this run, carrying the entry's
/// mode, remote and target and the run's project; an existing row is left (`ON CONFLICT DO
/// NOTHING`). A malformed snapshot is not a path production reaches (the snapshot is serialised
/// from a typed map), and the two stores differ on one: here an `integrate` that is not an object
/// writes nothing, the entries are filtered one by one (one whose `mode` is not `push` or
/// `pull_request`, or whose `remote` or `target_branch` is not a string, is skipped while the
/// others are written), and an otherwise well-formed entry whose key is not a UUID fails the cast
/// `e.key::uuid` and with it `finish_run(Done)`. `MemStore` decodes the whole map at once, so one
/// bad entry, key or field, leaves the run with no records at all.
///
/// MOD-132 M2 P9: a driven run (`Run::is_driven`: a target, and an executing box that is not the
/// target's box) lands what its collect brought home, so only the commits of its `collect` stage
/// row count; its walk's commits do not.
async fn write_integrations(conn: &mut PgConnection, run: RunId) -> Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO integration (run_id, repo_id, project_id, mode, remote, target_branch)
        SELECT r.id, e.key::uuid, r.project_id,
               e.value->>'mode', e.value->>'remote', e.value->>'target_branch'
          FROM run r
         CROSS JOIN LATERAL jsonb_each(
                   CASE WHEN jsonb_typeof(r.graph_snapshot->'integrate') = 'object'
                        THEN r.graph_snapshot->'integrate'
                        ELSE '{}'::jsonb END) e
         WHERE r.id = $1
           AND e.value->>'mode' IN ('push', 'pull_request')
           AND jsonb_typeof(e.value->'remote') = 'string'
           AND jsonb_typeof(e.value->'target_branch') = 'string'
           AND EXISTS (SELECT 1 FROM run_step_commit c
                         JOIN run_step s ON s.id = c.run_step_id
                        WHERE s.run_id = r.id
                          AND c.repo_id = e.key::uuid
                          AND c.after_hash IS NOT NULL
                          AND (NOT (r.target_id IS NOT NULL
                                    AND r.executing_box_id IS NOT NULL
                                    AND r.executing_box_id <> r.target_box_id)
                               OR (s.role = 'stage' AND s.node_key = $2)))
         ORDER BY 2
        ON CONFLICT DO NOTHING
        "#,
        run.as_uuid(),
        COLLECT_KEY,
    )
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// MOD-112 M5 D6: `mint_item`'s statement on `conn`, so an acceptance mints in its own
/// transaction with the same SQL (byte-identical, so its `.sqlx` entry is shared). `None` is the
/// zero-row answer, the guard of the `INSERT … SELECT` firing: [`PgStore::mint_refusal`] says
/// which.
pub(super) async fn mint_on(conn: &mut PgConnection, new: &NewItem) -> Result<Option<Item>> {
    sqlx::query_as!(
        Item,
        r#"
            WITH c AS (
                INSERT INTO item_key_counter (project_id, prefix, last_value)
                SELECT $2, k.prefix, 1 FROM item_kind k WHERE k.id = $3 AND k.project_id = $2
                   AND ($12::uuid IS NULL OR EXISTS (
                           SELECT 1 FROM target t WHERE t.id = $12 AND t.retired_at IS NULL
                            FOR SHARE))
                ON CONFLICT (project_id, prefix)
                DO UPDATE SET last_value = item_key_counter.last_value + 1
                RETURNING prefix, last_value
            ), i AS (
                INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, body,
                                  priority, required_tags, touched_paths, step_graph_id, created_by,
                                  target_id)
                SELECT $1, $2, $3, c.prefix, c.last_value, $4, $5, $6, $7, $8, $9, $10, $12 FROM c
                RETURNING id, project_id, kind_id, key_prefix, key_number, key, title, body, status,
                          priority, required_tags, touched_paths, step_graph_id, target_id,
                          version, created_by, created_at, updated_at, closed_at, resolution
            ), r AS (
                INSERT INTO item_revision (item_id, version, title, body, required_tags,
                                           author_id, box_id, reason)
                SELECT id, version, title, body, required_tags, $10, $11, 'created' FROM i
                RETURNING item_id
            )
            SELECT i.id            AS "id!: ItemId",
                   i.project_id    AS "project_id!: htui_core::model::ProjectId",
                   i.kind_id       AS "kind_id!: htui_core::model::ItemKindId",
                   i.key_prefix    AS "key_prefix!",
                   i.key_number    AS "key_number!",
                   i.key           AS "key!",
                   i.title         AS "title!",
                   i.body          AS "body!",
                   i.status        AS "status!: Status",
                   i.priority      AS "priority!",
                   i.required_tags AS "required_tags!",
                   i.touched_paths AS "touched_paths!",
                   i.step_graph_id AS "step_graph_id?: htui_core::model::StepGraphId",
                   i.target_id     AS "target_id?: htui_core::model::TargetId",
                   i.version       AS "version!",
                   i.created_by    AS "created_by!: htui_core::model::UserId",
                   i.created_at    AS "created_at!",
                   i.updated_at    AS "updated_at!",
                   i.closed_at     AS "closed_at?",
                   i.resolution    AS "resolution?: htui_core::model::Resolution"
              FROM i, r
            "#,
        new.id.as_uuid(),
        new.project_id.as_uuid(),
        new.kind_id.as_uuid(),
        &new.title,
        &new.body,
        new.priority,
        &new.required_tags[..],
        &new.touched_paths[..],
        new.step_graph_id.map(|id| id.as_uuid()),
        new.created_by.as_uuid(),
        new.box_id.map(|id| id.as_uuid()),
        new.target_id.map(|id| id.as_uuid()),
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)
}

impl PgStore {
    /// MOD-112 M5 D6: why [`mint_on`] minted nothing, read after the fact in `MemStore`'s order:
    /// the kind, then the target; a backend fault when both read clean.
    pub(super) async fn mint_refusal(&self, new: &NewItem) -> StoreError {
        let kind_held = match self.item_kind(new.kind_id).await {
            Ok(kind) => kind.is_some_and(|kind| kind.project_id == new.project_id),
            Err(err) => return err,
        };
        if !kind_held {
            return StoreError::Constraint(kind_not_in_project(new.kind_id, new.project_id));
        }
        if let Some(target) = new.target_id {
            match self.item_target_refusal(target).await {
                Ok(Some(refusal)) => return StoreError::Constraint(refusal),
                Ok(None) => {}
                Err(err) => return err,
            }
        }
        // The kind and the target both read clean, so no guard of the `INSERT … SELECT` explains
        // the zero rows: a backend fault, not a rule.
        StoreError::Backend(format!(
            "item `{}` refused a mint whose kind and target read clean: no rule of §4.2 can \
             produce this",
            new.id
        ))
    }
}

/// `claim_run`'s slot rule (§4.7), which `wake_run` shares (MOD-143 T3): the box's
/// `max_concurrent_items` (its own setting, else the app row, else the default) against its
/// `running` runs alone. `Some(SlotFull)` when no slot is free. Read inside the caller's
/// transaction, after it locked the box row.
async fn slot_full(
    conn: &mut PgConnection,
    box_id: BoxId,
    settings: Value,
) -> Result<Option<Claim>> {
    let limit = match serde_json::from_value::<BoxSettings>(settings)
        .ok()
        .and_then(|settings| settings.max_concurrent_items)
    {
        Some(limit) => limit,
        None => {
            sqlx::query_scalar!("SELECT value FROM app_setting WHERE key = 'max_concurrent_items'")
                .fetch_optional(&mut *conn)
                .await
                .map_err(map_sqlx)?
                .and_then(|value| value.as_u64())
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(DEFAULT_MAX_CONCURRENT_ITEMS)
        }
    };
    let running = sqlx::query_scalar!(
        "SELECT COUNT(*) FROM run WHERE executing_box_id = $1 AND status = 'running'",
        box_id.as_uuid(),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx)?
    .unwrap_or(0);
    let running = rows(running);
    Ok((running >= u64::from(limit)).then_some(Claim::SlotFull { running, limit }))
}

/// MOD-125 M3 D2, D6 and MOD-143 T3: the compare-and-set `from -> cancelled` of a parked,
/// lease-less run (`stopped` or `waiting`) that [`WriteStore::cancel_stopped_run`] and
/// [`WriteStore::cancel_waiting_run`] share, in one `READ COMMITTED` transaction in `stop_run`'s
/// order: an unlocked read decides `NotFound` and the early exit; the run's unsettled steps are
/// locked `FOR NO KEY UPDATE` before the run; the run is re-checked under its own lock (a racing
/// `resume_run` or `wake_run` that committed first is seen as `running`, and answers `false`);
/// then the steps and the run move, the run's pending cancel is applied, its open windows close
/// and its pending follow-ups are refused with
/// [`FOLLOW_UP_RUN_CANCELLED`](htui_core::model::FOLLOW_UP_RUN_CANCELLED).
///
/// # Errors
///
/// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
async fn cancel_parked_run(
    pool: &sqlx::PgPool,
    run: RunId,
    from: RunStatus,
    box_id: Option<BoxId>,
    at: DateTime<Utc>,
) -> Result<bool> {
    let mut tx = super::relay::begin_read_committed(pool).await?;
    let seen = sqlx::query!(
        r#"SELECT status AS "status: RunStatus", executing_box_id AS "executing_box_id: BoxId" FROM run WHERE id = $1"#,
        run.as_uuid(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx)?
    .ok_or_else(|| StoreError::NotFound {
        entity: "run",
        id: run.to_string(),
    })?;
    if seen.status != from || seen.executing_box_id != box_id {
        return Ok(false);
    }

    let steps = sqlx::query_scalar!(
        r#"SELECT id AS "id: StepId" FROM run_step
            WHERE run_id = $1 AND status NOT IN ('done', 'cancelled', 'superseded')
            ORDER BY id FOR NO KEY UPDATE"#,
        run.as_uuid(),
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(map_sqlx)?;

    let locked = sqlx::query!(
        r#"SELECT status AS "status: RunStatus", executing_box_id AS "executing_box_id: BoxId" FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
        run.as_uuid(),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    if locked.status != from || locked.executing_box_id != box_id {
        return Ok(false);
    }

    let steps: Vec<Uuid> = steps.into_iter().map(|id| id.as_uuid()).collect();
    sqlx::query!(
        "UPDATE run_step SET status = 'cancelled', finished_at = COALESCE(finished_at, $2) \
          WHERE id = ANY($1::uuid[]) AND status NOT IN ('done', 'cancelled', 'superseded')",
        &steps,
        at,
    )
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    sqlx::query!(
        "UPDATE run SET status = 'cancelled', finished_at = COALESCE(finished_at, $2) \
          WHERE id = $1",
        run.as_uuid(),
        at,
    )
    .execute(&mut *tx)
    .await
    .map_err(map_sqlx)?;
    super::relay::close_cancelled_run_relay(&mut tx, run).await?;
    tx.commit().await.map_err(map_sqlx)?;
    Ok(true)
}

impl WriteStore for PgStore {
    /// Mints an item: counter upsert, key assembly and revision 1 in one statement (ANA-9 §7.1).
    ///
    /// The kind-belongs-to-project guard is folded into the counter CTE's `SELECT`, so an invalid
    /// kind makes `c` empty and nothing is inserted anywhere - no key number is burned by a mint
    /// that never lands (`mint_unknown_kind_rejected`, `nil_author_rejected`). Zero rows out of the
    /// outer `SELECT` is therefore exactly "the guard fired".
    ///
    /// `key_prefix` comes from the kind, never from the caller ([`NewItem`] has no such field), and
    /// `r` is joined into the final `SELECT` so the dependency on the revision insert is written
    /// down rather than implied.
    ///
    /// # Errors
    ///
    /// MOD-130 M1 D11 (blueprint B3): a target that names no row, or a retired one, is a second
    /// conjunct of the same guard, so a refused target burns no key number either; the zero-row
    /// answer reads the kind first, then the target, `MemStore`'s order.
    ///
    /// [`StoreError::Constraint`] for an unknown or cross-project kind, for a target that names no
    /// row or is retired, for a duplicate `item.id` (`23505`) and for a `created_by` that names no
    /// `app_user` row (`23503`, which is what the nil UUID does).
    async fn mint_item(&self, new: NewItem) -> Result<Item> {
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        if let Some(item) = mint_on(&mut conn, &new).await? {
            return Ok(item);
        }
        drop(conn);
        Err(self.mint_refusal(&new).await)
    }

    /// Compare-and-set edit over the eight spec columns of ANA-9 §4.2 (the eighth, `target_id`, is
    /// MOD-130 M1 D11), with `COALESCE` patch semantics (ANA-9 §7.2).
    ///
    /// `step_graph_id` needs **two** parameters rather than a `COALESCE`: the field is a
    /// double-[`Option`], and `None` ("leave it") and `Some(None)` ("clear the override back to the
    /// kind default") would both arrive as SQL `NULL`. `CASE WHEN $9 THEN $10 END` splits them.
    /// `target_id` is split the same way, by `$14` and `$15`, and a target that names no row or is
    /// retired is a second guard beside the kind's (blueprint B3).
    ///
    /// `key_prefix`, `key_number` and `key` are never in the `SET` list, even across a kind change
    /// (§4.1), and `updated_at` is left to the trigger.
    ///
    /// Zero rows means one of four things, disambiguated by follow-up reads rather than by
    /// statements up front: no such item, a lost race, the kind guard or the target guard. The
    /// version still matching after a zero-row compare-and-set can only be a guard, read in
    /// `MemStore`'s order of judgements (compare-and-set first, kind check second, target third).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the item does not exist, or when the ancestor revision a
    /// divergence needs is missing; [`StoreError::Constraint`] when the patched kind belongs to
    /// another project, when the patched target names no row or is retired, or when `author_id`
    /// names no `app_user` row.
    async fn update_item(
        &self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
    ) -> Result<UpdateOutcome> {
        let updated = sqlx::query_as!(
            Item,
            r#"
            WITH u AS (
                UPDATE item SET
                    title         = COALESCE($3, title),
                    body          = COALESCE($4, body),
                    kind_id       = COALESCE($5, kind_id),
                    required_tags = COALESCE($6, required_tags),
                    priority      = COALESCE($7, priority),
                    touched_paths = COALESCE($8, touched_paths),
                    step_graph_id = CASE WHEN $9 THEN $10 ELSE step_graph_id END,
                    target_id     = CASE WHEN $14 THEN $15 ELSE target_id END,
                    version       = version + 1
                 WHERE id = $1
                   AND version = $2
                   AND ($5::uuid IS NULL OR EXISTS (
                           SELECT 1 FROM item_kind k
                            WHERE k.id = $5 AND k.project_id = item.project_id))
                   AND ($15::uuid IS NULL OR EXISTS (
                           SELECT 1 FROM target t WHERE t.id = $15 AND t.retired_at IS NULL
                            FOR SHARE))
                RETURNING id, project_id, kind_id, key_prefix, key_number, key, title, body, status,
                          priority, required_tags, touched_paths, step_graph_id, target_id,
                          version, created_by, created_at, updated_at, closed_at, resolution
            ), r AS (
                INSERT INTO item_revision (item_id, version, title, body, required_tags,
                                           author_id, box_id, reason)
                SELECT id, version, title, body, required_tags, $11, $12, $13 FROM u
                RETURNING item_id
            )
            SELECT u.id            AS "id!: ItemId",
                   u.project_id    AS "project_id!: htui_core::model::ProjectId",
                   u.kind_id       AS "kind_id!: htui_core::model::ItemKindId",
                   u.key_prefix    AS "key_prefix!",
                   u.key_number    AS "key_number!",
                   u.key           AS "key!",
                   u.title         AS "title!",
                   u.body          AS "body!",
                   u.status        AS "status!: Status",
                   u.priority      AS "priority!",
                   u.required_tags AS "required_tags!",
                   u.touched_paths AS "touched_paths!",
                   u.step_graph_id AS "step_graph_id?: htui_core::model::StepGraphId",
                   u.target_id     AS "target_id?: htui_core::model::TargetId",
                   u.version       AS "version!",
                   u.created_by    AS "created_by!: htui_core::model::UserId",
                   u.created_at    AS "created_at!",
                   u.updated_at    AS "updated_at!",
                   u.closed_at     AS "closed_at?",
                   u.resolution    AS "resolution?: htui_core::model::Resolution"
              FROM u, r
            "#,
            id.as_uuid(),
            expected_version,
            patch.title,
            patch.body,
            patch.kind_id.map(|id| id.as_uuid()),
            patch.required_tags.as_deref(),
            patch.priority,
            patch.touched_paths.as_deref(),
            patch.step_graph_id.is_some(),
            patch.step_graph_id.flatten().map(|id| id.as_uuid()),
            patch.author_id.as_uuid(),
            patch.box_id.map(|id| id.as_uuid()),
            patch.reason,
            patch.target_id.is_some(),
            patch.target_id.flatten().map(|id| id.as_uuid()),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if let Some(head) = updated {
            return Ok(UpdateOutcome::Updated(head));
        }

        let Some(head) = self.item(id).await? else {
            return Err(StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            });
        };
        if head.version == expected_version {
            // The compare-and-set matched, so a guard of the `WHERE` refused the row: the kind's,
            // read first, then the target's (MOD-130 M1 D11). Neither fires without its patched
            // field, and `version` never decreases, so a guard that reads clean is reported as a
            // backend fault instead of being dressed up as a rule.
            if let Some(kind) = patch.kind_id
                && self
                    .item_kind(kind)
                    .await?
                    .is_none_or(|row| row.project_id != head.project_id)
            {
                return Err(StoreError::Constraint(kind_not_in_project(
                    kind,
                    head.project_id,
                )));
            }
            if let Some(Some(target)) = patch.target_id
                && let Some(refusal) = self.item_target_refusal(target).await?
            {
                return Err(StoreError::Constraint(refusal));
            }
            return Err(StoreError::Backend(format!(
                "item `{id}` refused a compare-and-set at version {expected_version} that \
                 matched: no rule of §4.2 can produce this"
            )));
        }

        let ancestor = self.revision(id, expected_version).await?;
        Ok(UpdateOutcome::Diverged { head, ancestor })
    }

    /// The status compare-and-set of ANA-9 §4.2: never bumps `version`, never writes a revision,
    /// never touches `closed_at` (MOD-144: only `close_out` stamps it). [`legal_move`] admits
    /// `open ↔ blocked` only; `closed` is close-out's (MOD-38 PRD D1).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the item does not exist. A `from` that does not match the
    /// current status is `Ok(false)`, not an error, exactly as `MemStore` answers.
    ///
    /// [`StoreError::Constraint`] when `(from, to)` is outside the §4.3 table, decided in
    /// `htui-core` by [`legal_move`] and **before** the `UPDATE`, so a refused pair leaves the row
    /// byte-identical (plan D15). The `NotFound` above still wins on an unknown id (plan D14),
    /// which is what the existence probe in that branch is for.
    async fn transition(&self, id: ItemId, from: Status, to: Status) -> Result<bool> {
        if let Err(refusal) = legal_move(from, to) {
            let exists = sqlx::query_scalar!("SELECT 1 FROM item WHERE id = $1", id.as_uuid())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?
                .is_some();
            return refuse_illegal_move::<Status, _>(exists, id, refusal);
        }

        let moved = sqlx::query!(
            "UPDATE item SET status = $3 WHERE id = $1 AND status = $2",
            id.as_uuid(),
            from.as_str(),
            to.as_str(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM item WHERE id = $1", id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "item",
                id: id.to_string(),
            })
        }
    }

    /// MOD-144 R1: the engine's rung-4 and missing-tags refusal, one transaction that locks the
    /// item first (`FOR UPDATE`, `close_out`'s statement) and only then reads its live graph
    /// runs, as `create_run` does. A `create_run` holding the lock makes this wait, and the read
    /// after the wait sees its run: `Ok(false)`, nothing written (D98). A single
    /// `UPDATE ... WHERE NOT EXISTS (live run)` would not do: Postgres re-checks only the updated
    /// row after a row-lock wait, never the subquery (the R1 probe). Otherwise the note lands and
    /// `open -> blocked`; a `blocked` or `closed` item keeps its status and still gets the note
    /// (invariant 7).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown item; `add_note`'s [`StoreError::Constraint`]s
    /// (a dangling author, box or step, a repeated id), the transaction then rolled back.
    async fn block_if_idle(&self, note: NewNote) -> Result<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let status = sqlx::query_scalar!(
            r#"SELECT status AS "status: Status" FROM item WHERE id = $1 FOR UPDATE"#,
            note.item_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: note.item_id.to_string(),
        })?;
        // `create_run`'s live-run read, byte for byte, as its own statement after the lock.
        let live = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus"
                 FROM run
                WHERE item_id = $1 AND kind = 'graph'
                  AND status IN ('queued','running','awaiting_approval','stopped','waiting')
                ORDER BY queued_at DESC, id DESC
                LIMIT 1"#,
            note.item_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if live.is_some() {
            return Ok(false);
        }
        sqlx::query!(
            "INSERT INTO item_note \
                    (id, item_id, body, created_by, box_id, via_step_id, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            note.id.as_uuid(),
            note.item_id.as_uuid(),
            note.body,
            note.created_by.as_uuid(),
            note.box_id.map(BoxId::as_uuid),
            note.via_step_id.map(StepId::as_uuid),
            note.created_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if status == Status::Open {
            sqlx::query!(
                "UPDATE item SET status = 'blocked' WHERE id = $1 AND status = 'open'",
                note.item_id.as_uuid(),
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// Appends session events in one statement under `fence`, skipping the `(run_step_id, seq)`
    /// pairs already stored (ANA-9 §4.3, plan D3; MOD-40 plan D1).
    ///
    /// The batch is carried as **one** `jsonb` parameter and expanded by `jsonb_to_recordset`,
    /// rather than as nine parallel arrays: `SessionEvent`'s serde form already *is* the row -
    /// field names are the column names verbatim - and nullable `text[]` / `jsonb[]` parameters
    /// are avoided entirely.
    ///
    /// The fence is decided **inside** the statement (MOD-40 blueprint B1, B2). `lease`
    /// key-share-locks each named step and then share-locks its run (`FOR KEY SHARE OF s FOR SHARE
    /// OF r`, MOD-77 plan D3, review L1: `park_step`'s order, so a park holding the step cannot
    /// deadlock against the insert's foreign-key lock on it; `KEY SHARE` is that lock, so the
    /// append does not wait behind the step's own usage, settle or transition writes), so a
    /// `take_lease` or `adopt_runs` either waits for this write or is seen by it; `fenced` is the
    /// lowest step whose run's `lease_owner` is not `$2`. The insert runs only when nothing is
    /// fenced, **or** when a named step does not exist at all, so that such a row still reaches the
    /// foreign key and refuses the batch (`23503`) ahead of the fence. The statement answers both
    /// facts, so no second read is needed and none can race.
    ///
    /// A batch naming two steps of one run may still lock them in either order against a park of
    /// the second (MOD-77 plan D7); the only production caller, `Recorder::flush`, writes one
    /// step per batch.
    ///
    /// `inserted` counts inserts only, because `ON CONFLICT ... DO NOTHING` skips a stored row: that
    /// is the "how many landed" answer §4.1 asks for, and what tells a recorder's replay (short is
    /// fine) from a fresh batch (short is a second writer).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when an event names a `run_step` that does not exist (`23503`)
    /// or a `kind` / `role` outside the §4.3 `CHECK` lists (`23514`); [`StoreError::Fenced`] when a
    /// named step's run does not carry `fence`'s lease. One statement, so a refused batch writes
    /// none of its rows.
    async fn append_events(&self, fence: StepFence, events: &[SessionEvent]) -> Result<usize> {
        if events.is_empty() {
            return Ok(0);
        }
        let rows = serde_json::to_value(events).map_err(|err| {
            StoreError::Backend(format!("session_event does not serialise: {err}"))
        })?;

        let answer = sqlx::query!(
            r#"
            WITH e AS (
                SELECT *
                  FROM jsonb_to_recordset($1::jsonb)
                       AS e(run_step_id uuid, seq int, turn int, kind text, role text,
                            tool_call_id text, payload jsonb, raw jsonb, at timestamptz)
            ),
            lease AS (
                SELECT s.id AS run_step_id, r.lease_owner
                  FROM run_step s
                  JOIN run r ON r.id = s.run_id
                 WHERE s.id IN (SELECT run_step_id FROM e)
                   FOR KEY SHARE OF s FOR SHARE OF r
            ),
            fenced AS (
                SELECT run_step_id
                  FROM lease
                 WHERE lease_owner IS DISTINCT FROM $2
                 ORDER BY run_step_id
                 LIMIT 1
            ),
            ins AS (
                INSERT INTO session_event (run_step_id, seq, turn, kind, role, tool_call_id,
                                           payload, raw, at)
                SELECT e.run_step_id, e.seq, e.turn, e.kind, e.role, e.tool_call_id, e.payload,
                       e.raw, e.at
                  FROM e
                 WHERE NOT EXISTS (SELECT 1 FROM fenced)
                    OR EXISTS (SELECT 1 FROM e AS m
                                WHERE NOT EXISTS (SELECT 1 FROM lease l
                                                   WHERE l.run_step_id = m.run_step_id))
                ON CONFLICT (run_step_id, seq) DO NOTHING
                RETURNING 1
            )
            SELECT (SELECT count(*) FROM ins) AS "inserted!",
                   (SELECT run_step_id FROM fenced) AS "fenced_step?"
            "#,
            rows,
            fence.owner(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if let Some(step) = answer.fenced_step {
            return Err(StoreError::Fenced {
                step: StepId::from_uuid(step),
            });
        }
        Ok(usize::try_from(answer.inserted).unwrap_or(0))
    }

    /// `run_step.usage` on every call, `run_step.prompt_digest` only when one is supplied
    /// (`docs/ANA-4.md` §4.1, plan D15(b)).
    ///
    /// `COALESCE($3, prompt_digest)` is what makes `None` mean "leave it": the recorder computes
    /// the digest once, at the prompt, and every later usage write for the same step passes `None`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the step does not exist and [`StoreError::Fenced`] when it
    /// does and its run does not carry `fence`'s lease, told apart by `step_exists`' follow-up read
    /// on a miss (`interrupt_step`'s shape). The fence is a locking CTE (MOD-77 plan D2): the step
    /// `FOR NO KEY UPDATE`, then its run `FOR SHARE`. The run lock is `append_events`' reason
    /// (MOD-40 blueprint B2). Holding the step first is `park_step`'s order, so a park on the same
    /// step cannot deadlock against this write (`40P01`,
    /// `pg_criteria.rs::set_step_usage_takes_the_step_first`), and the step's update lock is taken
    /// up front rather than upgraded. The clause order is load-bearing.
    async fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> Result<()> {
        let updated = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 \
                    AND r.lease_owner IS NOT DISTINCT FROM $4 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step \
                SET usage = $2, prompt_digest = COALESCE($3, prompt_digest) \
               FROM locked \
              WHERE run_step.id = locked.id",
            step.as_uuid(),
            usage,
            prompt_digest.as_deref(),
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if updated == 1 {
            return Ok(());
        }
        Err(Box::pin(fenced_or_missing(&self.pool, step)).await)
    }

    /// Creates or edits one `agent` row as a compare-and-set on `updated_at` (`docs/ANA-4.md`
    /// §4.1, ANA-9 §5.7; MOD-40 plan D5).
    ///
    /// Two statements, one per branch, `set_setting`'s `App` rung's shape: `expected: None` is
    /// `INSERT … ON CONFLICT (id) DO NOTHING`, so a stored id is a miss and never an overwrite —
    /// and the `id` arbiter is checked before the name's unique index, so a stored id is `Stale`
    /// even under a held name; `Some(t)` is `UPDATE … WHERE id = $1 AND updated_at = $t`, whose
    /// `SET` list names neither stamp: `created_at` stays the insert's and the `BEFORE UPDATE`
    /// trigger writes `updated_at`, which `RETURNING` sees. A spent token matches no row, so no
    /// unique check runs and a stale rename is `Stale`, not `Constraint` (blueprint P-7). A miss
    /// reads the row once (`cas_miss`): present is `Stale`, absent is `NotFound`.
    ///
    /// The insert keeps the caller's stamps at the column's resolution, microseconds; `Applied`
    /// carries them as stored, which is the token the next edit passes.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for `Some(_)` on an id no row has; [`StoreError::Constraint`]
    /// when another id holds the name (`23505` on `agent_name_key`).
    async fn upsert_agent(
        &self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Agent>> {
        let landed = match expected {
            None => sqlx::query_as!(
                Agent,
                r#"
                INSERT INTO agent (id, name, transport, launch, models, default_model, billing,
                                   enabled, settings, created_at, updated_at)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
                ON CONFLICT (id) DO NOTHING
                RETURNING id            AS "id: AgentId",
                          name,
                          transport     AS "transport: htui_core::model::Transport",
                          launch,
                          models,
                          default_model,
                          billing       AS "billing: htui_core::model::Billing",
                          enabled,
                          settings,
                          created_at,
                          updated_at
                "#,
                agent.id.as_uuid(),
                agent.name,
                agent.transport.as_str(),
                &agent.launch,
                &agent.models[..],
                agent.default_model.as_deref(),
                agent.billing.as_str(),
                agent.enabled,
                &agent.settings,
                agent.created_at,
                agent.updated_at,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            Some(token) => sqlx::query_as!(
                Agent,
                r#"
                UPDATE agent
                   SET name          = $2,
                       transport     = $3,
                       launch        = $4,
                       models        = $5,
                       default_model = $6,
                       billing       = $7,
                       enabled       = $8,
                       settings      = $9
                 WHERE id = $1 AND updated_at = $10
                RETURNING id            AS "id: AgentId",
                          name,
                          transport     AS "transport: htui_core::model::Transport",
                          launch,
                          models,
                          default_model,
                          billing       AS "billing: htui_core::model::Billing",
                          enabled,
                          settings,
                          created_at,
                          updated_at
                "#,
                agent.id.as_uuid(),
                agent.name,
                agent.transport.as_str(),
                &agent.launch,
                &agent.models[..],
                agent.default_model.as_deref(),
                agent.billing.as_str(),
                agent.enabled,
                &agent.settings,
                token,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };
        match landed {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.stored_agent(agent.id).await?, "agent", agent.id),
        }
    }

    /// Inserts or updates one `agent_box` row on its composite primary key (`docs/ANA-4.md` §4.1,
    /// ANA-9 §5.7).
    ///
    /// `quota` and `quota_at` are in **neither** list (MOD-2 plan D74): not in the `INSERT`
    /// column list, so a fresh row gets the column default `NULL` - the honest value, since a row
    /// nobody has latched has no observed allowance and a probe handshake reports none (§7) - and
    /// not in the `DO UPDATE SET` list, so an upsert of an existing row cannot touch them.
    /// [`WriteStore::set_agent_box_quota`] is their only writer.
    ///
    /// A `row` carrying either field is therefore accepted and ignored, which is the one sharp
    /// edge this design keeps: it is not an error and it is not a write. That is deliberate.
    /// Before D74 the probe read the row at chat start and handed both columns back to this
    /// statement seconds later, discarding every latch that had landed in between - a lost update
    /// by construction. `COALESCE(EXCLUDED.quota, agent_box.quota)` was considered and rejected:
    /// it would still let an upsert *set* the column, and would make clearing it impossible.
    ///
    /// Since MOD-23 (plan D242) the conflict arm writes `enabled = EXCLUDED.enabled AND NOT
    /// agent_box.user_off`: a row the human switched off on this box stays off whatever the probe
    /// proposes, while every other column the probe owns is still written. The insert is
    /// unchanged, since a fresh row takes `user_off`'s default `false`.
    /// [`WriteStore::set_agent_box_enabled`] is the only writer of `user_off`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the agent or the box does not exist (`23503`).
    async fn upsert_agent_box(&self, row: &AgentBox) -> Result<()> {
        sqlx::query!(
            "INSERT INTO agent_box (agent_id, box_id, enabled, version, path, probed_at, \
                                    updated_at, probe) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (agent_id, box_id) DO UPDATE SET \
                 enabled   = EXCLUDED.enabled AND NOT agent_box.user_off, \
                 version   = EXCLUDED.version, \
                 path      = EXCLUDED.path, \
                 probed_at = EXCLUDED.probed_at, \
                 probe     = EXCLUDED.probe",
            row.agent_id.as_uuid(),
            row.box_id.as_uuid(),
            row.enabled,
            row.version.as_deref(),
            row.path.as_deref(),
            row.probed_at,
            row.updated_at,
            row.probe.as_ref(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    /// The two-column quota latch of `docs/ANA-4.md` §7 (MOD-2 plan D67), keyed on the composite
    /// primary key, newest `quota_at` winning (MOD-40 plan D4).
    ///
    /// Two columns and no more: `probe` and the four discovery columns belong to the probe, which
    /// may be re-running beside this write. `updated_at` is the migration's `BEFORE UPDATE`
    /// trigger's - `agent_box` is in the `0001_init.sql:577` loop, and "no write path may set
    /// `updated_at` by hand" is that loop's own rule.
    ///
    /// One statement answers both facts the trait tells apart (MOD-40 blueprint B11): `written`
    /// from the guarded `UPDATE`, and `present` from the same statement's snapshot, so "absent"
    /// and "a newer quota is stored" can never be confused by a row that appears between two
    /// reads. Under `READ COMMITTED` the `UPDATE` re-checks its `WHERE` on the newest version of
    /// a row a concurrent latch just committed, so of two racing latches the older one loses.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when no `agent_box` row has that key.
    async fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> Result<bool> {
        let verdict = sqlx::query!(
            r#"
            WITH latched AS (
                UPDATE agent_box
                   SET quota = $3, quota_at = $4
                 WHERE agent_id = $1 AND box_id = $2
                   AND (quota_at IS NULL OR quota_at <= $4)
                RETURNING 1
            )
            SELECT EXISTS (SELECT 1 FROM latched) AS "written!",
                   EXISTS (SELECT 1 FROM agent_box
                            WHERE agent_id = $1 AND box_id = $2) AS "present!"
            "#,
            agent_id.as_uuid(),
            box_id.as_uuid(),
            &quota,
            quota_at,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if !verdict.present {
            return Err(StoreError::NotFound {
                entity: "agent_box",
                id: format!("{agent_id}/{box_id}"),
            });
        }
        Ok(verdict.written)
    }

    /// The per-box switch (MOD-23 D242, blueprint D249): one statement, keyed on the composite
    /// primary key. `user_off` and `enabled` and nothing else; `updated_at` is the `BEFORE UPDATE`
    /// trigger's on the conflict arm and the column default on the insert.
    ///
    /// Switching on re-derives `enabled` from the stored probe. The `COALESCE` is load-bearing: a
    /// probe document without `status` makes `->>'status'` `NULL`, and `true AND NULL` would
    /// violate `enabled NOT NULL` (blueprint F-1).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the agent or the box does not exist (`23503`).
    async fn set_agent_box_enabled(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
    ) -> Result<()> {
        sqlx::query!(
            "INSERT INTO agent_box (agent_id, box_id, enabled, user_off) \
             VALUES ($1, $2, $3, NOT $3) \
             ON CONFLICT (agent_id, box_id) DO UPDATE SET \
                 user_off = NOT $3, \
                 enabled  = $3 AND (agent_box.probe IS NULL \
                                    OR COALESCE(agent_box.probe->>'status' = 'ready', false))",
            agent_id.as_uuid(),
            box_id.as_uuid(),
            enabled,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    /// One box probe in one transaction (MOD-7 D10): the nine probe columns of the row, then the
    /// whole `box_tool` set deleted and re-inserted.
    ///
    /// The `UPDATE` names no column a person or registration owns, and not `updated_at`: the
    /// `BEFORE UPDATE` trigger moves it. A tool name listed twice is the `box_tool` primary key's
    /// `23505` and a malformed digest is `0005`'s `CHECK` (`23514`); [`map_sqlx`] makes both a
    /// [`StoreError::Constraint`], and the dropped transaction rolls the row back with them.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] with `entity: "box"` when no row has `probe.box_id`;
    /// [`StoreError::Constraint`] as above.
    async fn record_box_probe(&self, probe: &BoxProbe) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        write_box_probe(&mut tx, probe).await?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// Every box of this user, by id, each with its `box_tool` rows in name byte order
    /// (`COLLATE "C"`, the order `MemStore` sorts by) and `probe_spec_digest` (MOD-7 D10, D18).
    ///
    /// Two reads rather than a `query_as!(BoxRow, ..)`: the digest is not a [`BoxRow`] field, so
    /// the rows are mapped by hand.
    ///
    /// Both reads share one snapshot: they run in one `begin_repeatable_read` transaction, so a
    /// box inserted or a probe committed between them cannot hand back a box whose tools are
    /// missing or a tool list from after the box row was read. Read-only, so no `40001` can arise
    /// and nothing is retried.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn boxes(&self) -> Result<Vec<BoxRecord>> {
        let mut tx = begin_repeatable_read(&self.pool).await?;
        let rows = sqlx::query!(
            r#"
            SELECT id AS "id: BoxId", user_id AS "user_id: htui_core::model::UserId", hostname,
                   os_family AS "os_family: htui_core::model::OsFamily", os_version, arch, cpu,
                   ram_mb, gpu_present, gpu_vendor, htui_version, probed_tags, declared_tags,
                   quirks, settings, registered_at, last_seen_at, last_probed_at, updated_at,
                   edit_version, probe_spec_digest, kind AS "kind: htui_core::model::BoxKind",
                   parent_box_id AS "parent_box_id: BoxId"
              FROM box WHERE user_id = $1 ORDER BY id
            "#,
            self.this_user().as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let ids: Vec<Uuid> = rows.iter().map(|row| row.id.as_uuid()).collect();
        let tools = sqlx::query!(
            r#"
            SELECT box_id AS "box_id: BoxId", name, version, path, probed_at
              FROM box_tool WHERE box_id = ANY($1) ORDER BY box_id, name COLLATE "C"
            "#,
            &ids,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        let mut tools = tools
            .into_iter()
            .map(|tool| BoxTool {
                box_id: tool.box_id,
                name: tool.name,
                version: tool.version,
                path: tool.path,
                probed_at: tool.probed_at,
            })
            .peekable();

        Ok(rows
            .into_iter()
            .map(|row| {
                let mut own = Vec::new();
                while let Some(tool) = tools.next_if(|tool| tool.box_id == row.id) {
                    own.push(tool);
                }
                BoxRecord {
                    row: BoxRow {
                        id: row.id,
                        user_id: row.user_id,
                        hostname: row.hostname,
                        os_family: row.os_family,
                        os_version: row.os_version,
                        arch: row.arch,
                        cpu: row.cpu,
                        ram_mb: row.ram_mb,
                        gpu_present: row.gpu_present,
                        gpu_vendor: row.gpu_vendor,
                        htui_version: row.htui_version,
                        probed_tags: row.probed_tags,
                        declared_tags: row.declared_tags,
                        quirks: row.quirks,
                        settings: row.settings,
                        registered_at: row.registered_at,
                        last_seen_at: row.last_seen_at,
                        last_probed_at: row.last_probed_at,
                        updated_at: row.updated_at,
                        edit_version: row.edit_version,
                        kind: row.kind,
                        parent_box_id: row.parent_box_id,
                    },
                    tools: own,
                    probe_spec_digest: row.probe_spec_digest,
                }
            })
            .collect())
    }

    /// The editors' compare-and-set (MOD-7 D41, D58): one `UPDATE` with the user filter and the
    /// token in its `WHERE`, `COALESCE` so a `None` field keeps its column. A miss re-reads the row
    /// through [`PgStore::box_row`], kept only when it is this user's, and `cas_miss` decides
    /// `Stale` or `NotFound`. An invalid tag list takes the same read first, so `NotFound` and
    /// `Stale` win over `Constraint` (the order `update_item_kind` keeps).
    ///
    /// No `updated_at` is written here: the `set_updated_at` trigger stamps it.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown box or another user's, `Constraint` for a refused tag, and
    /// whatever the driver reports, through [`map_sqlx`].
    async fn edit_box(
        &self,
        id: BoxId,
        expected: i32,
        edit: BoxEdit,
    ) -> Result<CasOutcome<BoxRow>> {
        let me = self.this_user();
        let executor = edit.executor.as_ref();
        let tags = edit
            .declared_tags
            .as_deref()
            .map(canonical_declared_tags)
            .transpose();
        // MOD-41 blueprint B-5: a refusal known before the statement reads the row first, so
        // `NotFound` and `Stale` keep their precedence over it (MOD-7 D41, plan D10).
        let refused = match (&tags, executor) {
            (Err(sentence), _) => Some(sentence.clone()),
            (Ok(_), Some(Executor::Other(_))) => Some(EXECUTOR_MUST_BE_KNOWN.to_owned()),
            _ => None,
        };
        if let Some(sentence) = refused {
            let current = self.box_row(id).await?.filter(|row| row.user_id == me);
            return match current {
                None => Err(StoreError::NotFound {
                    entity: "box",
                    id: id.to_string(),
                }),
                Some(row) if row.edit_version != expected => Ok(CasOutcome::Stale(row)),
                Some(_) => Err(StoreError::Constraint(sentence)),
            };
        }
        let tags = tags.expect("a refused tag list returned above");
        // `jsonb_set` errors (`22023`) on a blob that is not an object, so the `WHERE` refuses one
        // instead and the miss below names it: race-safe, one statement (blueprint B-5).
        let written = sqlx::query_as!(
            BoxRow,
            r#"
            UPDATE box
               SET declared_tags = COALESCE($3, declared_tags),
                   quirks        = COALESCE($4, quirks),
                   settings      = CASE WHEN $6::text IS NULL THEN settings
                                        ELSE jsonb_set(settings, '{executor}', to_jsonb($6::text))
                                   END,
                   edit_version  = edit_version + 1
             WHERE id = $1 AND user_id = $5 AND edit_version = $2
               AND ($6::text IS NULL OR jsonb_typeof(settings) = 'object')
            RETURNING id             AS "id: BoxId",
                      user_id        AS "user_id: htui_core::model::UserId",
                      hostname,
                      os_family      AS "os_family: htui_core::model::OsFamily",
                      os_version, arch, cpu, ram_mb, gpu_present, gpu_vendor, htui_version,
                      probed_tags, declared_tags, quirks, settings,
                      registered_at, last_seen_at, last_probed_at, updated_at, edit_version,
                      kind           AS "kind: htui_core::model::BoxKind",
                      parent_box_id  AS "parent_box_id: BoxId"
            "#,
            id.as_uuid(),
            expected,
            tags.as_deref(),
            edit.quirks,
            me.as_uuid(),
            executor.map(Executor::as_str),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        match written {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => {
                let current = self.box_row(id).await?.filter(|row| row.user_id == me);
                match current {
                    Some(row)
                        if row.edit_version == expected
                            && executor.is_some()
                            && !row.settings.is_object() =>
                    {
                        Err(StoreError::Constraint(
                            BOX_SETTINGS_NOT_AN_OBJECT.to_owned(),
                        ))
                    }
                    other => cas_miss(other, "box", id),
                }
            }
        }
    }

    /// The overlay row (MOD-51 D2): `PgStore::stored_setting`'s `App` statement, byte for byte,
    /// bound to [`BOX_PROBE_SPEC_KEY`], so it reuses that statement's offline entry.
    async fn box_probe_spec(&self) -> Result<Option<StoredSetting>> {
        let row = sqlx::query!(
            "SELECT value, updated_at FROM app_setting WHERE key = $1",
            BOX_PROBE_SPEC_KEY,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| StoredSetting {
            value: Some(row.value),
            updated_at: row.updated_at,
        }))
    }

    /// The overlay's compare-and-set (MOD-51 D2): the `App` rung's three statements of
    /// `set_setting` and `clear_setting`, byte for byte, so no offline entry is added. A miss
    /// re-reads through [`box_probe_spec`](WriteStore::box_probe_spec) and answers `Stale` with
    /// whatever is there now, `None` included; unlike `cas_miss`, never `NotFound`.
    ///
    /// The re-read is a second statement outside the write, the window every `cas_miss` caller
    /// has: a row inserted or deleted between the two is reported as it is at the re-read.
    async fn set_box_probe_spec(
        &self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredSetting>>> {
        if overlay.as_ref().is_some_and(|value| !value.is_object()) {
            return Err(StoreError::Constraint(
                BOX_PROBE_SPEC_NOT_AN_OBJECT.to_owned(),
            ));
        }
        let name = BOX_PROBE_SPEC_KEY;
        // The three literals are `set_setting`'s and `clear_setting`'s `App` statements byte for
        // byte, indentation included: the offline cache keys a statement by the SHA-256 of its
        // text (MOD-51 F-9), so they look mis-indented here on purpose.
        let landed: Option<DateTime<Utc>> = match (&overlay, expected) {
            // Before any SQL, so both refusals win over `Stale` (D2's precedence).
            (None, None) => {
                return Err(StoreError::Constraint(
                    BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN.to_owned(),
                ));
            }
            // "I expect no row": a conflict means somebody is there, and that is `Stale`.
            (Some(value), None) => sqlx::query_scalar!(
                r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                name,
                value,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            (Some(value), Some(token)) => sqlx::query_scalar!(
                r#"
                        UPDATE app_setting SET value = $2
                         WHERE key = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                name,
                value,
                token,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            (None, Some(token)) => sqlx::query_scalar!(
                r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
                name,
                token,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };
        match landed {
            Some(updated_at) => Ok(CasOutcome::Applied(overlay.map(|value| StoredSetting {
                value: Some(value),
                updated_at,
            }))),
            None => Ok(CasOutcome::Stale(self.box_probe_spec().await?)),
        }
    }

    /// MOD-130 M1 T2: the input refusals in code, then the id and the name read before the
    /// `INSERT`, so no `23505` reaches the caller; a race lost after the read is mapped to the
    /// same sentences by `target_write_refused`.
    async fn create_target(&self, new: NewTarget) -> Result<Target> {
        if new.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_built_in()));
        }
        if let Some(refusal) =
            target_name_refusal(&new.name).or_else(|| locator_refusal(&new.locator))
        {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let id_taken = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM target WHERE id = $1) AS "taken!""#,
            new.id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if id_taken {
            return Err(StoreError::Constraint(already_exists("target", new.id)));
        }
        if target_name_held(&mut tx, &new.name, None).await? {
            return Err(StoreError::Constraint(target_name_taken(&new.name)));
        }
        let created = sqlx::query_as!(
            Target,
            r#"
            INSERT INTO target (id, name, kind, locator)
            VALUES ($1, $2, $3, $4)
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.kind.as_str(),
            new.locator,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| target_write_refused(err, new.id, Some(&new.name)))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(created)
    }

    /// MOD-130 M1 T2 (P6): the row is locked `FOR UPDATE`, then decided in `MemStore`'s order;
    /// the `set_updated_at` trigger moves the token.
    async fn edit_target(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
        edit: TargetEdit,
    ) -> Result<CasOutcome<Target>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = lock_target(&mut tx, id).await?;
        if current.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_built_in()));
        }
        if let Some(refusal) = edit
            .name
            .as_deref()
            .and_then(target_name_refusal)
            .or_else(|| edit.locator.as_ref().and_then(locator_refusal))
        {
            return Err(StoreError::Constraint(refusal));
        }
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(name) = &edit.name
            && target_name_held(&mut tx, name, Some(id)).await?
        {
            return Err(StoreError::Constraint(target_name_taken(name)));
        }
        let clear_probe = edit
            .locator
            .as_ref()
            .is_some_and(|locator| *locator != current.locator);
        let updated = sqlx::query_as!(
            Target,
            r#"
            UPDATE target
               SET name         = COALESCE($2, name),
                   locator      = COALESCE($3, locator),
                   probed_at    = CASE WHEN $4 THEN NULL ELSE probed_at END,
                   probed_by_box_id = CASE WHEN $4 THEN NULL ELSE probed_by_box_id END,
                   probe_error  = CASE WHEN $4 THEN NULL ELSE probe_error END,
                   image_digest = CASE WHEN $4 THEN NULL ELSE image_digest END
             WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            edit.name.as_deref(),
            edit.locator.as_ref(),
            clear_probe,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| target_write_refused(err, id, edit.name.as_deref()))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(CasOutcome::Applied(updated))
    }

    /// MOD-130 M1 T4 (D5, P6, blueprint B7): the project read first (`NotFound`), then in one
    /// transaction the target `FOR SHARE` and the compare-and-set; a miss re-reads, as
    /// `update_project` does.
    async fn set_project_target(
        &self,
        project: ProjectId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> Result<CasOutcome<Project>> {
        if self.project(project).await?.is_none() {
            return Err(StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            });
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        share_level_target(&mut tx, "project.target_id", target).await?;
        let updated = sqlx::query_as!(
            Project,
            r#"
            UPDATE project SET target_id = $3
             WHERE id = $1 AND updated_at = $2
            RETURNING id              AS "id: ProjectId",
                      slug,
                      name,
                      description,
                      type            AS project_type,
                      owner_workspace_id AS "owner_workspace_id: WorkspaceId",
                      secret_provider,
                      secret_scope,
                      settings,
                      target_id       AS "target_id: TargetId",
                      created_by      AS "created_by: htui_core::model::UserId",
                      created_at,
                      updated_at
            "#,
            project.as_uuid(),
            expected,
            target.map(TargetId::as_uuid),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.project(project).await?, "project", project),
        }
    }

    /// MOD-130 M1 T4 (D11, P6, blueprint B7): `set_project_target`'s shape on `step_graph`; the
    /// bump rides in the compare-and-set statement, as in `update_step_graph`, so a miss bumps
    /// nothing.
    async fn set_graph_target(
        &self,
        graph: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> Result<CasOutcome<StepGraph>> {
        if self.step_graph_row(graph).await?.is_none() {
            return Err(StoreError::NotFound {
                entity: "step_graph",
                id: graph.to_string(),
            });
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        share_level_target(&mut tx, "step_graph.target_id", target).await?;
        let updated = sqlx::query_as!(
            StepGraphRow,
            r#"
            UPDATE step_graph SET
                target_id = $3,
                revision  = revision + 1
             WHERE id = $1 AND updated_at = $2
            RETURNING id           AS "id: StepGraphId",
                      project_id   AS "project_id: ProjectId",
                      workspace_id AS "workspace_id: WorkspaceId",
                      name,
                      description,
                      -- Inserted, not appended: see `step_graph_row` in `pg/read.rs`.
                      is_override,
                      revision,
                      target_id    AS "target_id: TargetId",
                      created_at,
                      updated_at
            "#,
            graph.as_uuid(),
            expected,
            target.map(TargetId::as_uuid),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(StepGraph::try_from(row)?)),
            None => cas_miss(self.step_graph_row(graph).await?, "step_graph", graph),
        }
    }

    async fn default_target(&self) -> Result<Option<DefaultTarget>> {
        default_target_on(&self.pool).await
    }

    /// MOD-130 M1 T4 (D3, P6, blueprint B7, B11): the clear refusal before any SQL, then in one
    /// transaction the target `FOR SHARE` and `set_box_probe_spec`'s three statements byte for
    /// byte (their offline entries); a miss re-reads and answers `Stale`, `None` included.
    async fn set_default_target(
        &self,
        target: Option<TargetId>,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<DefaultTarget>>> {
        if target.is_none() && expected.is_none() {
            return Err(StoreError::Constraint(
                DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN.to_owned(),
            ));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        share_level_target(&mut tx, "app_setting.default_target", target).await?;
        let name = DEFAULT_TARGET_KEY;
        let value = target.map(DefaultTarget::value);
        let landed: Option<DateTime<Utc>> = match (&value, expected) {
            (Some(value), None) => sqlx::query_scalar!(
                r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                name,
                value,
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            (Some(value), Some(token)) => sqlx::query_scalar!(
                r#"
                        UPDATE app_setting SET value = $2
                         WHERE key = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                name,
                value,
                token,
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            (None, expected) => {
                // Refused before the transaction too; answered here as well, so no store path
                // can panic on it.
                let Some(token) = expected else {
                    return Err(StoreError::Constraint(
                        DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN.to_owned(),
                    ));
                };
                sqlx::query_scalar!(
                    r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    name,
                    token,
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?
            }
        };
        tx.commit().await.map_err(map_sqlx)?;
        match landed {
            Some(updated_at) => Ok(CasOutcome::Applied(
                target.map(|target| DefaultTarget { target, updated_at }),
            )),
            None => Ok(CasOutcome::Stale(self.default_target().await?)),
        }
    }

    /// MOD-130 M1 T4 (D14, blueprint B7): one transaction, the target locked `FOR UPDATE` before
    /// the in-use read, so a level setter waiting on its `FOR SHARE` sees the retire.
    async fn retire_target(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<Target>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = lock_free_target(&mut tx, id).await?;
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if current.retired_at.is_some() {
            return Ok(CasOutcome::Applied(current));
        }
        let retired = sqlx::query_as!(
            Target,
            r#"
            UPDATE target SET retired_at = now()
             WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(CasOutcome::Applied(retired))
    }

    /// MOD-130 M1 T4 (D14, P8, blueprint B7): `retire_target`'s lock and refusals, then run
    /// history ([`target_has_runs`]), then a bound `ssh` target's remote box or a bound
    /// `ssh_docker` target's container (MOD-131 M1, M3 P37: [`target_has_remote_box`], read from
    /// the locked row), then the delete, all in one
    /// transaction; no `23503` or `23001` ever reaches the caller.
    async fn delete_target(&self, id: TargetId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = lock_free_target(&mut tx, id).await?;
        let runs = sqlx::query_scalar!(
            r#"SELECT count(*) AS "runs!" FROM run WHERE target_id = $1"#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if runs > 0 {
            return Err(StoreError::Constraint(target_has_runs(
                &current.name,
                u64::try_from(runs).unwrap_or_default(),
            )));
        }
        if matches!(current.kind, TargetKind::Ssh | TargetKind::SshDocker)
            && current.box_id.is_some()
        {
            return Err(StoreError::Constraint(target_has_remote_box(&current.name)));
        }
        sqlx::query!("DELETE FROM target WHERE id = $1", id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    /// MOD-43 M1 (P2): one transaction. The box is read `FOR NO KEY UPDATE` (`FOR SHARE` would
    /// let two first asks both pass the name read, and one fail on `uq_target_name`), so two first
    /// asks of one box are serialised; the row is inserted `ON CONFLICT (box_id) WHERE kind =
    /// 'local' DO NOTHING` and read back. Two machines of one hostname are not serialised: the
    /// insert runs in a savepoint, and a plain name another first ask committed meanwhile
    /// (`uq_target_name`) is retried once under the suffixed one.
    async fn box_target(&self, box_id: BoxId) -> Result<Target> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let machine = sqlx::query!(
            r#"
            SELECT hostname, kind AS "kind: BoxKind"
              FROM box WHERE id = $1 AND user_id = $2
               FOR NO KEY UPDATE
            "#,
            box_id.as_uuid(),
            self.this_user().as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(machine) = machine else {
            return Err(StoreError::NotFound {
                entity: "box",
                id: box_id.to_string(),
            });
        };
        if machine.kind == BoxKind::Container {
            return Err(StoreError::Constraint(box_target_refused(
                &machine.hostname,
            )));
        }
        if let Some(ssh) = remote_target_of(&mut tx, box_id).await? {
            return Err(StoreError::Constraint(box_target_is_remote(
                &machine.hostname,
                &ssh,
            )));
        }
        if let Some(bound) = bound_local_target(&mut tx, box_id).await? {
            return Ok(bound);
        }
        let [plain, suffixed] = box_target_names(&machine.hostname, box_id);
        let mut name = if target_name_held(&mut tx, &plain, None).await? {
            suffixed.clone()
        } else {
            plain
        };
        let id = TargetId::new();
        // Each insert in a savepoint: a first ask of another box under the same hostname can
        // commit the plain name after the read above, and its `uq_target_name` failure is
        // retried once under the suffixed name, as `MemStore` picks it.
        loop {
            let mut attempt = sqlx::Connection::begin(&mut *tx).await.map_err(map_sqlx)?;
            let inserted = sqlx::query!(
                r#"
                INSERT INTO target (id, name, kind, box_id)
                VALUES ($1, $2, 'local', $3)
                ON CONFLICT (box_id) WHERE kind = 'local' DO NOTHING
                "#,
                id.as_uuid(),
                name,
                box_id.as_uuid(),
            )
            .execute(&mut *attempt)
            .await;
            match inserted {
                Ok(_) => {
                    attempt.commit().await.map_err(map_sqlx)?;
                    break;
                }
                Err(sqlx::Error::Database(db))
                    if db.constraint() == Some("uq_target_name") && name != suffixed =>
                {
                    attempt.rollback().await.map_err(map_sqlx)?;
                    name.clone_from(&suffixed);
                }
                Err(err) => return Err(target_write_refused(err, id, Some(&name))),
            }
        }
        let bound = bound_local_target(&mut tx, box_id)
            .await?
            .ok_or_else(|| StoreError::Backend(format!("box {box_id}'s local target is gone")))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(bound)
    }

    /// MOD-43 M1 (P4): one repeatable-read snapshot. The machines with their missing tags
    /// (`missing_tags`' predicate and `COLLATE "C"` order, per box in an `ARRAY` subquery), the
    /// item's project repos with the boxes that have a checkout of each (for [`no_checkout_of`];
    /// none asked of this box, P7), then `clock_timestamp()` and the item's existence: read after
    /// the rows, `at` is not before any `last_seen_at` the snapshot shows.
    async fn box_choices(&self, item: ItemId) -> Result<BoxChoices> {
        let mut tx = begin_repeatable_read(&self.pool).await?;
        let rows = sqlx::query!(
            r#"
            SELECT b.id AS "box_id: BoxId", b.hostname, b.settings, b.last_seen_at,
                   ARRAY(SELECT DISTINCT t COLLATE "C"
                           FROM UNNEST(i.required_tags) t
                          WHERE t <> ALL (b.probed_tags || b.declared_tags)
                          ORDER BY 1) AS "missing!"
              FROM box b CROSS JOIN item i
             WHERE i.id = $1 AND b.user_id = $2 AND b.kind = 'machine'
               AND NOT EXISTS (SELECT 1 FROM target t WHERE t.box_id = b.id AND t.kind = 'ssh')
               AND NOT EXISTS (SELECT 1 FROM target t JOIN box c ON c.id = t.box_id
                                WHERE c.parent_box_id = b.id AND t.kind = 'ssh_docker')
             ORDER BY b.hostname COLLATE "C", b.id
            "#,
            item.as_uuid(),
            self.this_user().as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let repos = sqlx::query!(
            r#"
            SELECT r.id AS "id: RepoId", r.name, r.is_primary, i.touched_paths,
                   ARRAY(SELECT p.box_id FROM repo_box_path p WHERE p.repo_id = r.id)
                       AS "checked_out!"
              FROM item i JOIN repo r ON r.project_id = i.project_id
             WHERE i.id = $1 AND r.archived_at IS NULL
            "#,
            item.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let head = sqlx::query!(
            r#"
            SELECT clock_timestamp() AS "at!",
                   EXISTS (SELECT 1 FROM item WHERE id = $1) AS "known!"
            "#,
            item.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        if !head.known {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        }
        let touched = repos
            .first()
            .map_or(&[][..], |repo| repo.touched_paths.as_slice());
        let scope: Vec<ScopeRepo<'_>> = repos
            .iter()
            .map(|repo| (repo.id, repo.name.as_str(), repo.is_primary))
            .collect();
        let no_checkout = |box_id: BoxId| {
            if box_id == self.this_box {
                return Vec::new();
            }
            no_checkout_of(touched, &scope, |id| {
                repos
                    .iter()
                    .find(|repo| repo.id == id)
                    .is_some_and(|repo| repo.checked_out.contains(&box_id.as_uuid()))
            })
        };
        Ok(BoxChoices {
            at: head.at,
            boxes: rows
                .into_iter()
                .map(|row| BoxChoice {
                    no_checkout: no_checkout(row.box_id),
                    box_id: row.box_id,
                    hostname: row.hostname,
                    executor: Executor::of(&row.settings),
                    last_seen_at: row.last_seen_at,
                    missing: row.missing,
                })
                .collect(),
        })
    }

    /// MOD-43 M3 (P4): one repeatable-read snapshot, `box_choices`' shape. The item's `queued`
    /// and `running` runs joined to the box each waits for or runs on; the `running` steps of its
    /// `running` runs, each with the newest `stored_at` among its 64 highest `seq`s (the primary
    /// key's index; 64 rows cover a held `edit_proposal` written after higher `seq`s) and the
    /// first snapshot phase at its position's `deadline_seconds`, kept only when a whole number in
    /// `u32` (a `CASE`, so a string, a fraction or `1e20` is `NULL`, never a cast error, and the
    /// same reading as [`deadline_of`](htui_core::model::deadline_of)); then `clock_timestamp()`
    /// and the two windows' rows, read last so `at` is not before any stamp the snapshot shows.
    async fn liveness(&self, item: ItemId) -> Result<LivenessRead> {
        let mut tx = begin_repeatable_read(&self.pool).await?;
        let runs = sqlx::query!(
            r#"
            SELECT r.id AS "id: RunId", r.kind AS "kind: RunKind",
                   r.status AS "status: RunStatus",
                   r.lease_owner IS NOT NULL AS "lease_held!", r.lease_expires_at,
                   w.id AS "box_id: BoxId", w.hostname, w.settings, w.executor_seen_at
              FROM run r JOIN box w ON w.id = COALESCE(r.executing_box_id, r.target_box_id)
             WHERE r.item_id = $1 AND r.status IN ('queued', 'running')
             ORDER BY r.queued_at, r.id
            "#,
            item.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let steps = sqlx::query!(
            r#"
            SELECT s.run_id AS "run_id: RunId", s.id AS "id: StepId", s.started_at,
                   s.promoted_at IS NOT NULL AS "promoted!",
                   (SELECT max(t.stored_at)
                      FROM (SELECT e.stored_at FROM session_event e
                             WHERE e.run_step_id = s.id
                             ORDER BY e.seq DESC LIMIT 64) t) AS last_stored_at,
                   (SELECT CASE WHEN jsonb_typeof(x.d) IS DISTINCT FROM 'number' THEN NULL
                                WHEN x.d::numeric BETWEEN 0 AND 4294967295
                                     AND x.d::numeric = trunc(x.d::numeric)
                                THEN x.d::numeric::bigint
                           END
                      FROM (SELECT CASE WHEN jsonb_typeof(r.graph_snapshot -> 'phases') = 'array'
                                        THEN jsonb_path_query_first(
                                                 r.graph_snapshot,
                                                 'strict $.phases[*] ? (@.position == $p)',
                                                 jsonb_build_object('p', s.position),
                                                 true) -> 'deadline_seconds'
                                   END AS d) x) AS deadline_seconds
              FROM run_step s JOIN run r ON r.id = s.run_id
             WHERE r.item_id = $1 AND r.status = 'running' AND s.status = 'running'
             ORDER BY s.run_id, s.position, s.attempt, s.fanout_index
            "#,
            item.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let head = sqlx::query!(
            r#"
            SELECT clock_timestamp() AS "at!",
                   (SELECT value FROM app_setting WHERE key = $1) AS quiet,
                   (SELECT value FROM app_setting WHERE key = $2) AS no_worker
            "#,
            QueueSetting::LivenessQuietSeconds.as_str(),
            QueueSetting::LivenessNoWorkerSeconds.as_str(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        let runs = runs
            .into_iter()
            .map(|row| RunEvidence {
                run: row.id,
                kind: row.kind,
                status: row.status,
                lease_held: row.lease_held,
                lease_expires_at: row.lease_expires_at,
                waits_on: WaitBox {
                    box_id: row.box_id,
                    hostname: row.hostname,
                    executor: Executor::of(&row.settings),
                    executor_seen_at: row.executor_seen_at,
                },
                steps: steps
                    .iter()
                    .filter(|step| step.run_id == row.id)
                    .map(|step| StepEvidence {
                        step: step.id,
                        started_at: step.started_at,
                        last_stored_at: step.last_stored_at,
                        deadline_seconds: step
                            .deadline_seconds
                            .and_then(|seconds| u32::try_from(seconds).ok()),
                        promoted: step.promoted,
                    })
                    .collect(),
            })
            .collect();
        Ok(LivenessRead {
            at: head.at,
            windows: LivenessWindows::from_app(head.quiet.as_ref(), head.no_worker.as_ref()),
            runs,
        })
    }

    /// MOD-130 M1 T2 (P4, P5, blueprint B7, B10): one transaction. The target row is locked
    /// `FOR UPDATE` and the parent `FOR KEY SHARE` before their refusals; the child is inserted
    /// `ON CONFLICT DO NOTHING` and then locked `FOR UPDATE`, so two attaches of one child are
    /// serialised before the binding checks. A refusal drops the transaction, insert included.
    async fn attach_child_box(&self, new: NewChildBox) -> Result<AttachedBox> {
        if new.hostname.trim().is_empty() {
            return Err(StoreError::Constraint(box_hostname_is_blank()));
        }
        if new.hostname.contains('\0') {
            return Err(StoreError::Constraint(has_nul("box.hostname")));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let target = lock_target(&mut tx, new.target).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        if target.kind != TargetKind::Docker {
            return Err(StoreError::Constraint(target_takes_no_container(
                &target.name,
                target.kind,
            )));
        }
        let parent = sqlx::query!(
            r#"
            SELECT user_id AS "user_id: UserId", kind AS "kind: BoxKind"
              FROM box WHERE id = $1
               FOR KEY SHARE
            "#,
            new.parent.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(parent) = parent else {
            return Err(StoreError::Constraint(references_no_row(
                "box.parent_box_id",
                new.parent,
                "box",
            )));
        };
        if parent.kind == BoxKind::Container {
            return Err(StoreError::Constraint(child_box_needs_a_machine(
                new.parent,
            )));
        }
        // A CHECK is judged on the proposed row before `ON CONFLICT`, so a stored id is read
        // first and inserted only when absent; the second read sees a racing insert's row.
        let child = match lock_box_row(&mut tx, new.id).await? {
            Some(row) => row,
            None => {
                sqlx::query!(
                    r#"
                    INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version,
                                     kind, parent_box_id)
                    VALUES ($1, $2, $3, NULL, '', '', '', 'container', $4)
                    ON CONFLICT (id) DO NOTHING
                    "#,
                    new.id.as_uuid(),
                    parent.user_id.as_uuid(),
                    new.hostname,
                    new.parent.as_uuid(),
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
                lock_box_row(&mut tx, new.id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "box",
                        id: new.id.to_string(),
                    })?
            }
        };
        if child.kind != BoxKind::Container || child.parent_box_id != Some(new.parent) {
            return Err(StoreError::Constraint(box_not_a_child_of(
                new.id, new.parent,
            )));
        }
        let other = sqlx::query_scalar!(
            r#"
            SELECT name FROM target
             WHERE box_id = $1 AND id <> $2
             ORDER BY name COLLATE "C"
             LIMIT 1
            "#,
            new.id.as_uuid(),
            target.id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(other) = other {
            return Err(StoreError::Constraint(box_bound_to_other_target(
                new.id, &other,
            )));
        }
        if let Some(bound) = target.box_id.filter(|bound| *bound != new.id) {
            return Err(StoreError::Constraint(target_bound_elsewhere(
                &target.name,
                bound,
            )));
        }
        let target = if target.box_id == Some(new.id) {
            target
        } else {
            sqlx::query_as!(
                Target,
                r#"
                UPDATE target SET box_id = $2 WHERE id = $1
                RETURNING id          AS "id: TargetId",
                          name,
                          kind        AS "kind: TargetKind",
                          locator,
                          box_id      AS "box_id: BoxId",
                          probed_at,
                          probed_by_box_id AS "probed_by: BoxId",
                          probe_error,
                          image_digest,
                          retired_at,
                          created_at,
                          updated_at
                "#,
                target.id.as_uuid(),
                new.id.as_uuid(),
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?
        };
        tx.commit().await.map_err(map_sqlx)?;
        Ok(AttachedBox { child, target })
    }

    /// MOD-131 M1 T1 (P9): `attach_child_box`'s twin, one transaction. The target row is locked
    /// `FOR UPDATE` and the owner `FOR KEY SHARE` before their refusals; a stored id is refused
    /// before the insert, and the insert is `ON CONFLICT DO NOTHING`, so an id a racing writer
    /// inserted meanwhile is refused the same way. A refusal drops the transaction.
    async fn bind_remote_box(&self, new: NewRemoteBox) -> Result<AttachedBox> {
        if new.hostname.trim().is_empty() {
            return Err(StoreError::Constraint(box_hostname_is_blank()));
        }
        if new.hostname.contains('\0') {
            return Err(StoreError::Constraint(has_nul("box.hostname")));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let target = lock_target(&mut tx, new.target).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        if target.kind != TargetKind::Ssh {
            return Err(StoreError::Constraint(target_takes_no_machine(
                &target.name,
                target.kind,
            )));
        }
        let user_id = sqlx::query_scalar!(
            r#"SELECT user_id AS "user_id: UserId" FROM box WHERE id = $1 FOR KEY SHARE"#,
            new.owner.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(user_id) = user_id else {
            return Err(StoreError::Constraint(references_no_row(
                "owner", new.owner, "box",
            )));
        };
        match target.box_id {
            Some(bound) if bound == new.id => {
                let child =
                    lock_box_row(&mut tx, bound)
                        .await?
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "box",
                            id: bound.to_string(),
                        })?;
                tx.commit().await.map_err(map_sqlx)?;
                return Ok(AttachedBox { child, target });
            }
            Some(other) => {
                return Err(StoreError::Constraint(target_bound_elsewhere(
                    &target.name,
                    other,
                )));
            }
            None => {}
        }
        if lock_box_row(&mut tx, new.id).await?.is_some() {
            return Err(StoreError::Constraint(box_not_a_remote(new.id)));
        }
        let inserted = sqlx::query!(
            r#"
            INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version,
                             kind, parent_box_id)
            VALUES ($1, $2, $3, $4, '', '', '', 'machine', NULL)
            ON CONFLICT (id) DO NOTHING
            "#,
            new.id.as_uuid(),
            user_id.as_uuid(),
            new.hostname,
            new.os_family.as_str(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if inserted.rows_affected() == 0 {
            return Err(StoreError::Constraint(box_not_a_remote(new.id)));
        }
        let child = lock_box_row(&mut tx, new.id)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: new.id.to_string(),
            })?;
        let target = sqlx::query_as!(
            Target,
            r#"
            UPDATE target SET box_id = $2 WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            target.id.as_uuid(),
            new.id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(AttachedBox { child, target })
    }

    /// MOD-131 M3 T3 (P37): `bind_remote_box`'s twin, one transaction. The target row is locked
    /// `FOR UPDATE` and the owner `FOR KEY SHARE` before their refusals; stored ids are refused
    /// before the inserts, and both inserts are `ON CONFLICT DO NOTHING`, so an id a racing
    /// writer inserted meanwhile is refused the same way. A refusal drops the transaction.
    async fn bind_remote_container(&self, new: NewRemoteContainer) -> Result<AttachedBox> {
        for hostname in [&new.hostname, &new.container_hostname] {
            if hostname.trim().is_empty() {
                return Err(StoreError::Constraint(box_hostname_is_blank()));
            }
            if hostname.contains('\0') {
                return Err(StoreError::Constraint(has_nul("box.hostname")));
            }
        }
        if new.arch.contains('\0') {
            return Err(StoreError::Constraint(has_nul("box.arch")));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let target = lock_target(&mut tx, new.target).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        if target.kind != TargetKind::SshDocker {
            return Err(StoreError::Constraint(target_takes_no_remote_container(
                &target.name,
                target.kind,
            )));
        }
        let user_id = sqlx::query_scalar!(
            r#"SELECT user_id AS "user_id: UserId" FROM box WHERE id = $1 FOR KEY SHARE"#,
            new.owner.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(user_id) = user_id else {
            return Err(StoreError::Constraint(references_no_row(
                "owner", new.owner, "box",
            )));
        };
        match target.box_id {
            Some(bound) if bound == new.container => {
                let child =
                    lock_box_row(&mut tx, bound)
                        .await?
                        .ok_or_else(|| StoreError::NotFound {
                            entity: "box",
                            id: bound.to_string(),
                        })?;
                tx.commit().await.map_err(map_sqlx)?;
                return Ok(AttachedBox { child, target });
            }
            Some(other) => {
                return Err(StoreError::Constraint(target_bound_elsewhere(
                    &target.name,
                    other,
                )));
            }
            None => {}
        }
        for id in [new.machine, new.container] {
            if lock_box_row(&mut tx, id).await?.is_some() {
                return Err(StoreError::Constraint(box_not_a_remote(id)));
            }
        }
        if new.machine == new.container {
            // Before the inserts, as `MemStore`: the second would meet `chk_box_parent_not_self`.
            return Err(StoreError::Constraint(box_not_a_remote(new.container)));
        }
        let inserted = sqlx::query!(
            r#"
            INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version,
                             kind, parent_box_id)
            VALUES ($1, $2, $3, $4, '', $5, '', 'machine', NULL)
            ON CONFLICT (id) DO NOTHING
            "#,
            new.machine.as_uuid(),
            user_id.as_uuid(),
            new.hostname,
            new.os_family.as_str(),
            new.arch,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if inserted.rows_affected() == 0 {
            return Err(StoreError::Constraint(box_not_a_remote(new.machine)));
        }
        let inserted = sqlx::query!(
            r#"
            INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version,
                             kind, parent_box_id)
            VALUES ($1, $2, $3, NULL, '', '', '', 'container', $4)
            ON CONFLICT (id) DO NOTHING
            "#,
            new.container.as_uuid(),
            user_id.as_uuid(),
            new.container_hostname,
            new.machine.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if inserted.rows_affected() == 0 {
            return Err(StoreError::Constraint(box_not_a_remote(new.container)));
        }
        let child =
            lock_box_row(&mut tx, new.container)
                .await?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "box",
                    id: new.container.to_string(),
                })?;
        let target = sqlx::query_as!(
            Target,
            r#"
            UPDATE target SET box_id = $2 WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            target.id.as_uuid(),
            new.container.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(AttachedBox { child, target })
    }

    /// MOD-44 M1 T1 (P12): one transaction. The target row is locked `FOR UPDATE` before its
    /// refusals, which are decided in code before any write; a `Probed` then runs
    /// `write_box_probe`, the body `record_box_probe` shares, and writes `os_family` and `arch`
    /// on the bound box. A refusal, `write_box_probe`'s included, drops the transaction. The
    /// prober is read `FOR KEY SHARE` after `write_box_probe`, so its refusals come first
    /// (MOD-131 M1, P9). The target's `updated_at` moves through its `BEFORE UPDATE` trigger.
    async fn record_target_probe(&self, probe: &TargetProbe) -> Result<Target> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let target = lock_target(&mut tx, probe.target).await?;
        if target.kind == TargetKind::Local {
            return Err(StoreError::Constraint(target_takes_no_probe(&target.name)));
        }
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(target_retired(&target.name)));
        }
        let Some(bound) = target.box_id else {
            return Err(StoreError::Constraint(target_not_bound(&target.name)));
        };
        let (error, digest) = match &probe.outcome {
            TargetProbeOutcome::Probed {
                child,
                os_family,
                arch,
                image_digest,
            } => {
                if child.box_id != bound {
                    return Err(StoreError::Constraint(probe_of_another_box(
                        &target.name,
                        child.box_id,
                        bound,
                    )));
                }
                if let Some(refusal) = probe_digest_refusal(&target, image_digest.as_deref()) {
                    return Err(StoreError::Constraint(refusal));
                }
                if arch.contains('\0') {
                    return Err(StoreError::Constraint(has_nul("box.arch")));
                }
                write_box_probe(&mut tx, child).await?;
                lock_prober(&mut tx, probe.by).await?;
                sqlx::query!(
                    "UPDATE box SET os_family = $2, arch = $3 WHERE id = $1",
                    bound.as_uuid(),
                    os_family.as_str(),
                    arch,
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
                (None, image_digest.as_deref())
            }
            TargetProbeOutcome::Failed { error } => {
                if error.trim().is_empty() {
                    return Err(StoreError::Constraint(probe_error_is_blank(&target.name)));
                }
                if error.contains('\0') {
                    return Err(StoreError::Constraint(has_nul("target.probe_error")));
                }
                lock_prober(&mut tx, probe.by).await?;
                (Some(error.as_str()), target.image_digest.as_deref())
            }
        };
        let target = sqlx::query_as!(
            Target,
            r#"
            UPDATE target
               SET probed_at = $2, probe_error = $3, image_digest = $4, probed_by_box_id = $5
             WHERE id = $1
            RETURNING id          AS "id: TargetId",
                      name,
                      kind        AS "kind: TargetKind",
                      locator,
                      box_id      AS "box_id: BoxId",
                      probed_at,
                      probed_by_box_id AS "probed_by: BoxId",
                      probe_error,
                      image_digest,
                      retired_at,
                      created_at,
                      updated_at
            "#,
            target.id.as_uuid(),
            probe.at,
            error,
            digest,
            probe.by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(target)
    }

    /// The `run` / `run_step` pair of a free-standing chat, in one transaction, both
    /// `ON CONFLICT (id) DO NOTHING` (plan D4).
    ///
    /// The pair is `kind 'chat'`, `mode 'manual'`, `item_id NULL`, the spec's `phase_name`
    /// (`'chat'`, or `'edit_help'` for a help turn, MOD-55 plan P5), `position 0`, `attempt 1`,
    /// `fanout_index 0`, `executing_box_id` = the target box, both rows
    /// `running` with `finished_at` NULL (which [`WriteStore::finish_chat_run`] closes), `agent_id`
    /// and `model` from the spec, and every stamp `chat.started_at`. The ids are minted
    /// client-side, so a start retried after an answer that never arrived lands on the pair the
    /// first attempt wrote rather than colliding (ANA-9 §4.3). Nothing else inserts the pair: the
    /// offline buffer that once uploaded the same chat is gone (MOD-25, MOD-40), and a step write
    /// the store refuses is re-offered by the recorder itself.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the project, box, user or agent does not exist (`23503`).
    async fn start_chat_run(&self, chat: &ChatRunSpec) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query!(
            "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                              executing_box_id, started_by, queued_at, started_at, finished_at) \
             VALUES ($1, $2, NULL, 'chat', 'manual', 'running', $3, $3, $4, $5, $5, NULL) \
             ON CONFLICT (id) DO NOTHING",
            chat.run_id.as_uuid(),
            chat.project_id.as_uuid(),
            chat.target_box_id.as_uuid(),
            chat.started_by.as_uuid(),
            chat.started_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name, \
                                   agent_id, model, status, started_at, finished_at) \
             VALUES ($1, $2, 0, 1, 0, $3, $4, $5, 'running', $6, NULL) \
             ON CONFLICT (id) DO NOTHING",
            chat.step_id.as_uuid(),
            chat.run_id.as_uuid(),
            chat.phase_name.as_str(),
            chat.agent_id.map(AgentId::as_uuid),
            chat.model.as_deref(),
            chat.started_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)
    }

    /// Closes both rows of a chat run in one transaction (plan D4, assumption A1).
    ///
    /// Without it `active_runs` would count a finished chat forever. The step takes the status of
    /// the same name; the three values `RunStatus` and `StepStatus` share are the only ones
    /// accepted, so a live status is refused before either row is touched rather than leaving the
    /// pair half-closed.
    ///
    /// MOD-77 plan D5: the step is locked `FOR NO KEY UPDATE` before the run is updated. A chat's
    /// `set_step_usage` locks the step and then the run; closing the run first and the step second
    /// would close a cycle against it (`40P01`,
    /// `pg_criteria.rs::finish_chat_run_takes_the_step_first`). Errors keep their order: the run's
    /// `NotFound` before the step's.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a non-terminal `status`; [`StoreError::NotFound`] when the
    /// run or the step does not exist.
    async fn finish_chat_run(
        &self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
    ) -> Result<()> {
        let step_status = chat_step_status(status)
            .ok_or_else(|| StoreError::Constraint(not_a_terminal_status(status)))?;

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        // MOD-77 plan D5: the step first, so this close and a usage write on the same chat lock in
        // one order. Absence is remembered, not answered yet: an unknown run is `NotFound { run }`
        // before an unknown step (conformance `start_chat_run_mints_chat_rows`).
        let step_found = sqlx::query_scalar!(
            "SELECT 1 FROM run_step WHERE id = $1 FOR NO KEY UPDATE",
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .is_some();

        let closed_run = sqlx::query!(
            "UPDATE run SET status = $2, finished_at = $3 WHERE id = $1",
            run.as_uuid(),
            status.as_str(),
            finished_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if closed_run == 0 {
            return Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            });
        }
        if !step_found {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        }

        let closed_step = sqlx::query!(
            "UPDATE run_step SET status = $2, finished_at = $3 WHERE id = $1",
            step.as_uuid(),
            step_status.as_str(),
            finished_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        // Unreachable under the up-front step lock (a held row cannot be deleted); kept as a
        // defensive check.
        if closed_step == 0 {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        }

        tx.commit().await.map_err(map_sqlx)
    }

    /// `run_step.prompt_digest` and `run_step.trim_record`, both, unconditionally
    /// (`docs/ANA-5.md` §4.4): the pre-flight audit of `R-PRM-3`, written at stage 3 before a
    /// session starts.
    ///
    /// No `COALESCE` here, unlike [`set_step_usage`](PgStore::set_step_usage) above: that one's
    /// digest is optional because the chat path writes usage many times and a digest once, while a
    /// caller of this one has just assembled a prompt and always has both values. A re-run of the
    /// same step assembles a new prompt, so overwriting is the behaviour, not a side effect.
    ///
    /// `updated_at` is not in the `SET` list: the migration's `BEFORE UPDATE` trigger owns it.
    ///
    /// Written only while the step's run carries `fence`'s lease: `set_step_usage`'s locking CTE,
    /// verbatim (MOD-41 plan D1, MOD-77 plan D2), the step and then its run.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when the step does not exist and [`StoreError::Fenced`] when it
    /// does and its run does not carry `fence`'s lease, told apart by `step_exists`' follow-up
    /// read on a miss.
    async fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> Result<()> {
        let updated = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 \
                    AND r.lease_owner IS NOT DISTINCT FROM $4 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step SET prompt_digest = $2, trim_record = $3 \
               FROM locked \
              WHERE run_step.id = locked.id",
            step.as_uuid(),
            digest,
            trim,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if updated == 1 {
            return Ok(());
        }
        // Boxed as `set_step_usage`'s miss is: a debug build's worker stack.
        Err(Box::pin(fenced_or_missing(&self.pool, step)).await)
    }

    // ---- MOD-15 milestone 1: the hierarchy (plan D1-D12) ---------------------------------------
    //
    // Twenty-one writers, `delete_reach`, and the nine readers of D1 - whose statements live in
    // `pg/read.rs` beside the other reads, because one trait has one `impl` block but a reader
    // belongs with readers. Every edit is `WHERE id = $1 AND updated_at = $2`; **no statement below
    // sets `updated_at`**, because `0001_init.sql`'s `BEFORE UPDATE` trigger owns it and the cache
    // cursor of §4.4 rides on what that trigger writes. `RETURNING` therefore sees the token the
    // caller must present next, without a second read.

    // workspace

    /// One transaction: the workspace's `INSERT ... RETURNING` (the row comes back with the
    /// server's `now()`, not the caller's), then its scope row (`@<slug>`, the `WS` seed) (MOD-147
    /// D7), so a refused create writes neither.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when `slug` is taken (`23505`) or `created_by` names no
    /// `app_user` row (`23503`, which is what the nil UUID does).
    async fn create_workspace(&self, new: NewWorkspace) -> Result<Workspace> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query_as!(
            Workspace,
            r#"
            INSERT INTO workspace (id, slug, name, description, created_by)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id         AS "id: WorkspaceId",
                      slug,
                      name,
                      description,
                      created_by AS "created_by: htui_core::model::UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.slug,
            new.name,
            new.description,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // MOD-147 D7: the scope row and its seed in the workspace's own transaction.
        insert_scope_row(&mut tx, row.id, &row.slug, &row.name, row.created_by).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// The compare-and-set of D3 with `COALESCE` patch semantics, exactly as
    /// [`update_item`](PgStore::update_item) has them.
    ///
    /// A slug collision is the database's (`23505`) and arrives as [`StoreError::Constraint`]; a
    /// spent token matches no row and never reaches the unique index, so a stale edit into a taken
    /// slug answers `Stale` rather than `Constraint` — the same order of judgements `MemStore`
    /// makes.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] on a `slug`
    /// collision.
    async fn update_workspace(
        &self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
    ) -> Result<CasOutcome<Workspace>> {
        let renames = patch.slug.is_some() || patch.name.is_some();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let updated = sqlx::query_as!(
            Workspace,
            r#"
            UPDATE workspace SET
                slug        = COALESCE($3, slug),
                name        = COALESCE($4, name),
                description = COALESCE($5, description)
             WHERE id = $1 AND updated_at = $2
            RETURNING id         AS "id: WorkspaceId",
                      slug,
                      name,
                      description,
                      created_by AS "created_by: htui_core::model::UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.slug,
            patch.name,
            patch.description,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        match updated {
            Some(row) => {
                // MOD-147 D7: a slug or name edit renames the scope row in the same transaction.
                // R1 L3: a workspace with no scope row (one the bootstrap has not reached yet, or
                // a row removed by hand) gets it here instead, under the new slug and name, so a
                // rename never leaves the workspace without one.
                if renames {
                    let renamed = sqlx::query!(
                        "UPDATE project SET slug = $2, name = $3 WHERE owner_workspace_id = $1",
                        id.as_uuid(),
                        seed::scope_row_slug(&row.slug),
                        row.name,
                    )
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx)?;
                    if renamed.rows_affected() == 0 {
                        insert_scope_row(&mut tx, row.id, &row.slug, &row.name, row.created_by)
                            .await?;
                    }
                }
                tx.commit().await.map_err(map_sqlx)?;
                Ok(CasOutcome::Applied(row))
            }
            None => {
                drop(tx);
                cas_miss(self.workspace_row(id).await?, "workspace", id)
            }
        }
    }

    /// One workspace by id, `None` when there is no such row.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn workspace(&self, id: WorkspaceId) -> Result<Option<Workspace>> {
        self.workspace_row(id).await
    }

    // workspace links and box paths

    /// `ON CONFLICT (workspace_id, project_id) DO UPDATE SET position`: the table's primary key is
    /// the identity, so a second call repositions rather than inserting a second row. No CAS —
    /// `workspace_project` is not in the trigger loop and has no `updated_at` to compare (D3).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when either id names no row (`23503`).
    async fn upsert_workspace_project(&self, link: &WorkspaceProject) -> Result<()> {
        // MOD-147 D4: a scope row joins no workspace. Race-free as a pre-read: a row's
        // `owner_workspace_id` is never updated.
        let scope = sqlx::query_scalar!(
            "SELECT slug FROM project WHERE id = $1 AND owner_workspace_id IS NOT NULL",
            link.project_id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if let Some(slug) = scope {
            return Err(StoreError::Constraint(scope_row_joins_no_workspace(&slug)));
        }
        sqlx::query!(
            "INSERT INTO workspace_project (workspace_id, project_id, position) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (workspace_id, project_id) DO UPDATE SET position = EXCLUDED.position",
            link.workspace_id.as_uuid(),
            link.project_id.as_uuid(),
            link.position,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    /// Removes one link. The project survives it: the cascade runs from `project` to
    /// `workspace_project`, never the other way (`0001_init.sql:162`).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] when no such link exists.
    async fn remove_workspace_project(
        &self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> Result<()> {
        let removed = sqlx::query!(
            "DELETE FROM workspace_project WHERE workspace_id = $1 AND project_id = $2",
            workspace.as_uuid(),
            project.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if removed == 0 {
            return Err(StoreError::NotFound {
                entity: "workspace_project",
                id: format!("{workspace}/{project}"),
            });
        }
        Ok(())
    }

    /// A workspace's links ordered by `position`, then `project_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn workspace_projects(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceProject>> {
        self.workspace_project_rows(workspace).await
    }

    /// One row per `(workspace_id, box_id)`, replaced in place (`R-BOX-4`). `updated_at` is in
    /// neither list: the insert takes the column default and the `DO UPDATE` leaves it to the
    /// trigger.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when either id names no row (`23503`).
    async fn upsert_workspace_box_path(&self, path: &WorkspaceBoxPath) -> Result<()> {
        sqlx::query!(
            "INSERT INTO workspace_box_path (workspace_id, box_id, folder_path) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (workspace_id, box_id) DO UPDATE SET folder_path = EXCLUDED.folder_path",
            path.workspace_id.as_uuid(),
            path.box_id.as_uuid(),
            path.folder_path,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    /// Every box's root path for a workspace, ordered by `box_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn workspace_box_paths(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceBoxPath>> {
        self.workspace_box_path_rows(workspace).await
    }

    // project

    /// The project row and, in the same transaction, the forty-nine rows `seed_project` gives
    /// every project: five default graphs, their fifteen phases and fourteen default edges
    /// (MOD-137 D9), five kinds and the ten
    /// `DEFAULT_TEMPLATES` at version 1 (M1 D9, M2 D4). `settings` takes the column default `{}`
    /// and the two secret columns are MOD-10's.
    ///
    /// The explicit transaction is what makes "a project that fails to seed never existed" true
    /// rather than aspirational; `item_key_counter` is not among the rows, because
    /// [`mint_item`](WriteStore::mint_item) creates that one on first use (M2 D5).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when `slug` is taken (`23505`) or `created_by` names no
    /// `app_user` row (`23503`) — both on the first statement, before any seed row.
    async fn create_project(&self, new: NewProject) -> Result<Project> {
        // MOD-147 D3: `@` is a scope row's, judged before anything is written.
        if let Some(refusal) = project_slug_refusal(&new.slug) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let created = sqlx::query_as!(
            Project,
            r#"
            INSERT INTO project (id, slug, name, description, created_by)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id              AS "id: ProjectId",
                      slug,
                      name,
                      description,
                      type            AS project_type,
                      owner_workspace_id AS "owner_workspace_id: WorkspaceId",
                      secret_provider,
                      secret_scope,
                      settings,
                      target_id       AS "target_id: TargetId",
                      created_by      AS "created_by: htui_core::model::UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.slug,
            new.name,
            new.description,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        seed_project(&mut tx, created.id, created.created_by, &seed::KINDS).await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(created)
    }

    /// The compare-and-set of D3 over the three text columns. `settings` is **not** in the `SET`
    /// list: the key-level merge of [`set_setting`](WriteStore::set_setting) is that column's one
    /// writer, so an edit of the name cannot silently drop MOD-4's or MOD-12's keys (D8).
    /// `secret` writes both secret columns in this statement (MOD-10 M4 D7).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] on a `slug`
    /// collision.
    async fn update_project(
        &self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
    ) -> Result<CasOutcome<Project>> {
        // MOD-147 D3: a `@` slug is refused before anything is read, as on create.
        if let Some(refusal) = patch.slug.as_deref().and_then(project_slug_refusal) {
            return Err(StoreError::Constraint(refusal));
        }
        // MOD-147 D3 (R1 L7): a slug patch on a scope row answers `MemStore`'s sentence, so the
        // row is read first. It is matched on the caller's token, so a stale edit still answers
        // `Stale` (MemStore's order); `chk_project_scope_slug` (`23514`) stays the backstop.
        if patch.slug.is_some() {
            let scope = sqlx::query_scalar!(
                "SELECT slug FROM project \
                  WHERE id = $1 AND updated_at = $2 AND owner_workspace_id IS NOT NULL",
                id.as_uuid(),
                expected,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?;
            if let Some(slug) = scope {
                return Err(StoreError::Constraint(scope_row_slug_is_fixed(&slug)));
            }
        }
        let (secret_set, secret_provider, secret_scope) = match &patch.secret {
            None => (false, None, None),
            Some(None) => (true, None, None),
            Some(Some(scope)) => (
                true,
                Some(htui_core::secret::INFISICAL),
                Some(scope.to_column()),
            ),
        };
        let updated = sqlx::query_as!(
            Project,
            r#"
            UPDATE project SET
                slug            = COALESCE($3, slug),
                name            = COALESCE($4, name),
                description     = COALESCE($5, description),
                secret_provider = CASE WHEN $6 THEN $7 ELSE secret_provider END,
                secret_scope    = CASE WHEN $6 THEN $8 ELSE secret_scope END
             WHERE id = $1 AND updated_at = $2
            RETURNING id              AS "id: ProjectId",
                      slug,
                      name,
                      description,
                      type            AS project_type,
                      owner_workspace_id AS "owner_workspace_id: WorkspaceId",
                      secret_provider,
                      secret_scope,
                      settings,
                      target_id       AS "target_id: TargetId",
                      created_by      AS "created_by: htui_core::model::UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.slug,
            patch.name,
            patch.description,
            secret_set,
            secret_provider,
            secret_scope,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match updated {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.project(id).await?, "project", id),
        }
    }

    // repo and repo box paths

    /// `is_primary: true` is honoured rather than refused: the project's current primary is cleared
    /// in the **same transaction**, so `uq_repo_primary` (`0001_init.sql:196`) is never violated,
    /// not even momentarily — the partial unique index is checked per statement and would refuse a
    /// second primary outright (D10).
    ///
    /// A failed insert drops `tx` unsent, so the demotion is rolled back with it: a create that
    /// collides on `(project_id, name)` leaves the old primary primary.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when `(project_id, name)` is taken (`23505`) or `project_id`
    /// names no row (`23503`).
    async fn create_repo(&self, new: NewRepo) -> Result<Repo> {
        if let Some(refusal) = new_repo_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        lock_repo_project(&mut tx, new.project_id).await?;

        // MOD-106 P4: the project's first live repo is primary whatever the flag says.
        let live = sqlx::query_scalar!(
            r#"SELECT count(*) AS "live!" FROM repo WHERE project_id = $1 AND archived_at IS NULL"#,
            new.project_id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let is_primary = new.is_primary || live == 0;

        if is_primary {
            sqlx::query!(
                "UPDATE repo SET is_primary = false WHERE project_id = $1 AND is_primary",
                new.project_id.as_uuid(),
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        let created = sqlx::query_as!(
            Repo,
            r#"
            INSERT INTO repo (id, project_id, name, remote_url, default_branch, is_primary, vcs)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING id         AS "id: RepoId",
                      project_id AS "project_id: ProjectId",
                      name,
                      remote_url,
                      default_branch,
                      is_primary,
                      archived_at,
                      vcs        AS "vcs: htui_core::model::Vcs",
                      integrate  AS "integrate: IntegrateMode",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.name,
            new.remote_url,
            new.default_branch,
            is_primary,
            new.vcs.as_str(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(created)
    }

    /// The compare-and-set of D3, with [`create_repo`](WriteStore::create_repo)'s demotion in front
    /// of it when the patch promotes this row.
    ///
    /// The demotion runs **before** the row update because the unique index would refuse two
    /// primaries within one statement; it is rolled back with the transaction when the token turns
    /// out to be spent, so a stale promotion demotes nobody. `remote_url` needs two parameters for
    /// the reason [`update_item`](PgStore::update_item)'s `step_graph_id` does: it is a
    /// double-[`Option`] and `None` ("leave it") and `Some(None)` ("clear it") would both arrive as
    /// SQL `NULL`. `integrate` (MOD-133 D2) is the same double-[`Option`] and takes two more.
    ///
    /// The demoted row's own `updated_at` advances, because its column changed and the trigger
    /// fires per row.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] on a `name`
    /// collision.
    async fn update_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
    ) -> Result<CasOutcome<Repo>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = locked_repo(&mut tx, id).await?;
        if !token_holds(current.updated_at, expected) {
            tx.rollback().await.map_err(map_sqlx)?;
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = repo_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }

        if patch.is_primary == Some(true) {
            sqlx::query!(
                "UPDATE repo SET is_primary = false \
                  WHERE project_id = (SELECT project_id FROM repo WHERE id = $1) \
                    AND id <> $1 \
                    AND is_primary",
                id.as_uuid(),
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        let updated = sqlx::query_as!(
            Repo,
            r#"
            UPDATE repo SET
                name           = COALESCE($3, name),
                remote_url     = CASE WHEN $4 THEN $5 ELSE remote_url END,
                default_branch = COALESCE($6, default_branch),
                is_primary     = COALESCE($7, is_primary),
                integrate      = CASE WHEN $8 THEN $9 ELSE integrate END
             WHERE id = $1 AND updated_at = $2
            RETURNING id         AS "id: RepoId",
                      project_id AS "project_id: ProjectId",
                      name,
                      remote_url,
                      default_branch,
                      is_primary,
                      archived_at,
                      vcs        AS "vcs: htui_core::model::Vcs",
                      integrate  AS "integrate: IntegrateMode",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.name,
            patch.remote_url.is_some(),
            patch.remote_url.flatten(),
            patch.default_branch,
            patch.is_primary,
            patch.integrate.is_some(),
            patch.integrate.flatten() as Option<IntegrateMode>,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        match updated {
            Some(row) => {
                tx.commit().await.map_err(map_sqlx)?;
                Ok(CasOutcome::Applied(row))
            }
            None => {
                // The demotion, if there was one, goes back with the transaction: a spent token
                // must leave the project's primary exactly as it found it.
                tx.rollback().await.map_err(map_sqlx)?;
                cas_miss(self.repo_row(id).await?, "repo", id)
            }
        }
    }

    /// A project's repos ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn repos(&self, project: ProjectId) -> Result<Vec<Repo>> {
        self.repo_rows(project).await
    }

    /// MOD-106 P4: one transaction, the project locked first and the row `FOR UPDATE`
    /// (`locked_repo`); the token, the archived row, the successor and the live-run count are
    /// read under those locks, then the row is archived and, when it was the primary, the
    /// successor promoted, in that order (`uq_repo_primary` is immediate). `trg_repo_one_primary`
    /// checks the result at `COMMIT`.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::archive_repo`].
    async fn archive_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
    ) -> Result<CasOutcome<Repo>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let current = locked_repo(&mut tx, id).await?;
        if !token_holds(current.updated_at, expected) {
            tx.rollback().await.map_err(map_sqlx)?;
            return Ok(CasOutcome::Stale(current));
        }
        if !current.is_live() {
            return Err(StoreError::Constraint(repo_archived(&current.name)));
        }
        if let Some(next) = successor {
            let live = next != id
                && sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM repo
                                       WHERE id = $1 AND project_id = $2
                                         AND archived_at IS NULL) AS "live!""#,
                    next.as_uuid(),
                    current.project_id.as_uuid(),
                )
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            if !live {
                return Err(StoreError::Constraint(successor_not_live(next)));
            }
        }
        // C14, C15: the `RunStatus::is_active` set.
        let holders = sqlx::query_scalar!(
            r#"SELECT count(*) AS "holders!" FROM run
                WHERE project_id = $1 AND $2 = ANY(repo_scope)
                  AND status IN ('queued','running','awaiting_approval','stopped','waiting')"#,
            current.project_id.as_uuid(),
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if holders > 0 {
            return Err(StoreError::Constraint(repo_in_use(
                &current.name,
                holders.unsigned_abs(),
            )));
        }

        let archived = sqlx::query_as!(
            Repo,
            r#"
            UPDATE repo SET is_primary = false, archived_at = now()
             WHERE id = $1
            RETURNING id         AS "id: RepoId",
                      project_id AS "project_id: ProjectId",
                      name,
                      remote_url,
                      default_branch,
                      is_primary,
                      archived_at,
                      vcs        AS "vcs: htui_core::model::Vcs",
                      integrate  AS "integrate: IntegrateMode",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        if current.is_primary {
            let heir = match successor {
                Some(next) => Some(next.as_uuid()),
                None => sqlx::query_scalar!(
                    "SELECT id FROM repo \
                      WHERE project_id = $1 AND archived_at IS NULL AND id <> $2 \
                      ORDER BY created_at, id LIMIT 1",
                    current.project_id.as_uuid(),
                    id.as_uuid(),
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?,
            };
            if let Some(heir) = heir {
                sqlx::query!("UPDATE repo SET is_primary = true WHERE id = $1", heir)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx)?;
            }
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(CasOutcome::Applied(archived))
    }

    /// MOD-106: every repo of the project, archived ones included.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn repos_with_archived(&self, project: ProjectId) -> Result<Vec<Repo>> {
        self.repo_rows_with_archived(project).await
    }

    /// One row per `(repo_id, box_id)`, replaced in place (`R-BOX-4`), as
    /// [`upsert_workspace_box_path`](WriteStore::upsert_workspace_box_path).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when either id names no row (`23503`).
    async fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> Result<()> {
        sqlx::query!(
            "INSERT INTO repo_box_path (repo_id, box_id, local_path) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (repo_id, box_id) DO UPDATE SET local_path = EXCLUDED.local_path",
            path.repo_id.as_uuid(),
            path.box_id.as_uuid(),
            path.local_path,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(())
    }

    /// One row per `(repo_id, box_id)`, inserted only where none exists (MOD-7 milestone 4, D104).
    /// The conflict clause decides it atomically, so a concurrent manual upsert either lands first
    /// (this answers `false`) or replaces what this wrote.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when either id names no row (`23503`). A row that already holds
    /// the pair implies both ids exist, so a conflict never hides a foreign-key refusal.
    async fn infer_repo_box_path(&self, path: &RepoBoxPath) -> Result<bool> {
        let done = sqlx::query!(
            "INSERT INTO repo_box_path (repo_id, box_id, local_path) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (repo_id, box_id) DO NOTHING",
            path.repo_id.as_uuid(),
            path.box_id.as_uuid(),
            path.local_path,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(done.rows_affected() == 1)
    }

    /// Every box's checkout path for a repo, ordered by `box_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn repo_box_paths(&self, repo: RepoId) -> Result<Vec<RepoBoxPath>> {
        self.repo_box_path_rows(repo).await
    }

    // item_kind

    /// The prefix rule in Rust, the graph rule folded into the statement, and the two uniqueness
    /// rules left to the database (D11).
    ///
    /// [`ItemKind::prefix_is_valid`] runs first so the refusal is the sentence `MemStore` uses
    /// rather than `23514` and a constraint name; the `WHERE EXISTS` is the shape
    /// [`mint_item`](PgStore::mint_item)'s kind guard has, because `item_kind.default_graph_id`
    /// references `step_graph(id)` alone (`0001_init.sql:288`) and nothing below the seam checks
    /// that the graph is one the kind's project may use (MOD-138 D12: its own, a workspace's that
    /// holds it, or the library's; MOD-147 D7: for a scope row, its own workspace's). MOD-147 D5
    /// adds a second conjunct: a scope row's kind may not take a prefix a kind of a current member
    /// project uses. Zero rows out is therefore exactly "a guard fired", and follow-up reads name
    /// which one, in `MemStore`'s order.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a bad prefix, an unknown project, a member's prefix on a
    /// scope row ([`workspace_prefix_taken`]), a graph the project may not use, or a taken
    /// `(project_id, prefix)` / `(project_id, name)` (`23505`).
    async fn create_item_kind(&self, new: NewItemKind) -> Result<ItemKind> {
        if !ItemKind::prefix_is_valid(&new.prefix) {
            return Err(StoreError::Constraint(invalid_prefix(&new.prefix)));
        }

        let created = sqlx::query_as!(
            ItemKind,
            r#"
            INSERT INTO item_kind (id, project_id, prefix, name, description, default_graph_id,
                                   position)
            SELECT $1, $2, $3, $4, $5, $6, $7
             WHERE EXISTS (SELECT 1 FROM step_graph g
                            WHERE g.id = $6
                              AND (g.project_id = $2
                                   OR (g.project_id IS NULL AND g.workspace_id IS NULL)
                                   OR g.workspace_id IN (SELECT wp.workspace_id
                                                           FROM workspace_project wp
                                                          WHERE wp.project_id = $2)
                                   OR g.workspace_id = (SELECT p.owner_workspace_id
                                                          FROM project p WHERE p.id = $2)))
               AND NOT EXISTS (SELECT 1
                                 FROM project sr
                                 JOIN workspace_project wp
                                   ON wp.workspace_id = sr.owner_workspace_id
                                 JOIN item_kind mk ON mk.project_id = wp.project_id
                                WHERE sr.id = $2 AND mk.prefix = $3)
            RETURNING id               AS "id: ItemKindId",
                      project_id       AS "project_id: ProjectId",
                      prefix,
                      name,
                      description,
                      default_graph_id AS "default_graph_id: StepGraphId",
                      position,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.prefix,
            new.name,
            new.description,
            new.default_graph_id.as_uuid(),
            new.position,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match created {
            Some(row) => Ok(row),
            None => Err(self
                .kind_guard_refusal(new.project_id, new.default_graph_id, &new.prefix)
                .await),
        }
    }

    /// The compare-and-set of D3 with [`create_item_kind`](WriteStore::create_item_kind)'s three
    /// rules re-applied to the patched values, and MOD-147 D5's member-prefix rule when the patch
    /// moves a scope row's kind to another prefix.
    ///
    /// Renaming the prefix touches no `item` and no `item_key_counter`: `item.key` is generated
    /// from the columns copied at mint time (`0001_init.sql:317`) and the counter is keyed by
    /// `(project, prefix)`, so old keys keep their text and the next mint under the kind starts the
    /// new prefix at 1 (PRD D12).
    ///
    /// The graph guard checks `default_graph_id` against the usable-graphs rule only when the patch
    /// changes it (A7), as an item's graph is: a kind keeps a workspace graph its project has left.
    ///
    /// Zero rows means one of four things, split by follow-up reads the way
    /// [`update_item`](PgStore::update_item) splits its own: no such row, a spent token, the
    /// member-prefix guard or the graph guard — which can only have fired if the token still
    /// matches.
    ///
    /// The prefix rule is checked **behind** the compare-and-set, which is `MemStore`'s order and
    /// the order a `(project, prefix)` collision already has here: a spent token answers `Stale`
    /// whether or not the input was also bad, so the two stores cannot disagree about which refusal
    /// a caller sees (review M2). The bad-input path is the only one that pays for the extra read,
    /// because the statement below cannot be sent with a prefix the column's `CHECK` would refuse
    /// with its own wording.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] as for create.
    async fn update_item_kind(
        &self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
    ) -> Result<CasOutcome<ItemKind>> {
        if let Some(prefix) = &patch.prefix
            && !ItemKind::prefix_is_valid(prefix)
        {
            let Some(current) = self.item_kind(id).await? else {
                return Err(StoreError::NotFound {
                    entity: "item_kind",
                    id: id.to_string(),
                });
            };
            if current.updated_at != expected {
                return Ok(CasOutcome::Stale(current));
            }
            return Err(StoreError::Constraint(invalid_prefix(prefix)));
        }

        let updated = sqlx::query_as!(
            ItemKind,
            r#"
            UPDATE item_kind SET
                prefix           = COALESCE($3, prefix),
                name             = COALESCE($4, name),
                description      = COALESCE($5, description),
                default_graph_id = COALESCE($6, default_graph_id),
                position         = COALESCE($7, position)
             WHERE id = $1
               AND updated_at = $2
               AND ($6::uuid IS NULL
                    OR $6 = item_kind.default_graph_id
                    OR EXISTS (SELECT 1 FROM step_graph g
                                WHERE g.id = $6
                                  AND (g.project_id = item_kind.project_id
                                       OR (g.project_id IS NULL AND g.workspace_id IS NULL)
                                       OR g.workspace_id IN (SELECT wp.workspace_id
                                                               FROM workspace_project wp
                                                              WHERE wp.project_id
                                                                    = item_kind.project_id)
                                       OR g.workspace_id
                                          = (SELECT p.owner_workspace_id FROM project p
                                              WHERE p.id = item_kind.project_id))))
               AND ($3::text IS NULL
                    OR $3 = item_kind.prefix
                    OR NOT EXISTS (SELECT 1
                                     FROM project sr
                                     JOIN workspace_project wp
                                       ON wp.workspace_id = sr.owner_workspace_id
                                     JOIN item_kind mk ON mk.project_id = wp.project_id
                                    WHERE sr.id = item_kind.project_id AND mk.prefix = $3))
            RETURNING id               AS "id: ItemKindId",
                      project_id       AS "project_id: ProjectId",
                      prefix,
                      name,
                      description,
                      default_graph_id AS "default_graph_id: StepGraphId",
                      position,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.prefix,
            patch.name,
            patch.description,
            patch.default_graph_id.map(StepGraphId::as_uuid),
            patch.position,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        if let Some(row) = updated {
            return Ok(CasOutcome::Applied(row));
        }

        let Some(current) = self.item_kind(id).await? else {
            return Err(StoreError::NotFound {
                entity: "item_kind",
                id: id.to_string(),
            });
        };
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        // The compare-and-set matched, so one of the two other conjuncts of the `WHERE` refused the
        // row: MOD-147 D5's member-prefix guard (a scope row's kind moving to a prefix a member's
        // kind uses; checked first, `MemStore`'s order) or the graph guard. The project exists
        // because the row does. The graph guard only refuses a graph the patch changes (A7), so
        // the patch names it. No lock is held against a concurrent member kind (D5).
        if let Some(prefix) = patch.prefix.as_deref().filter(|p| *p != current.prefix)
            && let Some(member) = self
                .workspace_prefix_holder(current.project_id, prefix)
                .await?
        {
            return Err(StoreError::Constraint(workspace_prefix_taken(
                prefix, &member,
            )));
        }
        let graph = patch.default_graph_id.unwrap_or(current.default_graph_id);
        Err(StoreError::Constraint(graph_not_usable(
            graph,
            current.project_id,
        )))
    }

    /// A project's kinds ordered by `position`, then `prefix` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn item_kinds(&self, project: ProjectId) -> Result<Vec<ItemKind>> {
        self.item_kind_rows(project).await
    }

    /// Locks the kind, then deletes it under a guard the lock makes authoritative (D6).
    ///
    /// The `item.kind_id` foreign key has no cascade (`0001_init.sql:313`) and would refuse the
    /// delete on its own — with a constraint name where PRD D6 asks for "names what holds it", so
    /// the guard has to be the seam's and [`item_kind_is_held`] is the sentence both stores use.
    ///
    /// It used to be a `count(*)` and then a `DELETE`, two autocommit round trips: an item minted
    /// between them was invisible to the count and present by the time the foreign key was checked,
    /// so the caller got a raw `23503` where the sentence was promised (review L2). Folding the
    /// guard into the `DELETE`'s own `WHERE` is most of the answer but not all of it — at
    /// `READ COMMITTED` a statement has **one** snapshot, taken before it blocks, and waiting on a
    /// row lock does not re-evaluate a `NOT EXISTS` the way it re-evaluates a compare-and-set's
    /// `updated_at = $2`, because the racing mint only *locks* the kind row and never updates it.
    /// So the `SELECT ... FOR UPDATE` comes first: `INSERT INTO item` takes `FOR KEY SHARE` on the
    /// kind it names, which that lock conflicts with, so from there no mint under this kind can
    /// commit and one already in flight is waited for and then **seen** by the next statement's
    /// snapshot. Only then is the guarded delete authoritative.
    ///
    /// `item_key_counter` is keyed by prefix, not by kind, and is never touched: a kind that comes
    /// back under the same prefix must not re-mint keys the project has already issued (§4.1).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] while items reference it; [`StoreError::NotFound`] for an
    /// unknown id.
    async fn delete_item_kind(&self, id: ItemKindId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(prefix) = sqlx::query_scalar!(
            "SELECT prefix FROM item_kind WHERE id = $1 FOR UPDATE",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "item_kind",
                id: id.to_string(),
            });
        };

        let removed = sqlx::query_scalar!(
            r#"
            DELETE FROM item_kind
             WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM item WHERE kind_id = $1)
            RETURNING prefix
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        if removed.is_none() {
            // The row is there — it was just locked — so zero rows means the guard fired, and the
            // count is read only to put the number in the sentence.
            let items = sqlx::query_scalar!(
                r#"SELECT count(*) AS "items!" FROM item WHERE kind_id = $1"#,
                id.as_uuid(),
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            return Err(StoreError::Constraint(item_kind_is_held(
                &prefix,
                rows(items),
            )));
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    // step_graph and phase

    /// One `INSERT ... RETURNING`; the phases are [`create_phase`](WriteStore::create_phase)'s.
    /// MOD-137 D3: the scope binds both owner columns; an override outside a project is refused
    /// before the statement in `MemStore`'s sentence, and so is a name taken in the scope (the
    /// three partial unique indexes would word it as a constraint).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for an override outside a project, a name taken in the scope, or
    /// an owner that names no row (`23503`).
    async fn create_step_graph(&self, new: NewStepGraph) -> Result<StepGraph> {
        if new.is_override && !matches!(new.scope, GraphScope::Project(_)) {
            // `MemStore`'s order: the owner first, then the override rule.
            if let GraphScope::Workspace(workspace) = new.scope {
                let known = sqlx::query_scalar!(
                    r#"SELECT 1 AS "one!" FROM workspace WHERE id = $1"#,
                    workspace.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?
                .is_some();
                if !known {
                    return Err(StoreError::Constraint(references_no_row(
                        "step_graph.workspace_id",
                        workspace,
                        "workspace",
                    )));
                }
            }
            return Err(StoreError::Constraint(override_outside_project(new.scope)));
        }
        let row = sqlx::query_as!(
            StepGraphRow,
            r#"
            INSERT INTO step_graph (id, project_id, workspace_id, name, description, is_override)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id           AS "id: StepGraphId",
                      project_id   AS "project_id: ProjectId",
                      workspace_id AS "workspace_id: WorkspaceId",
                      name,
                      description,
                      -- Inserted, not appended: see `step_graph_row` in `pg/read.rs`.
                      is_override,
                      revision,
                      target_id    AS "target_id: TargetId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.scope.project_id().map(ProjectId::as_uuid),
            new.scope.workspace_id().map(WorkspaceId::as_uuid),
            new.name,
            new.description,
            new.is_override,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|err| graph_name_refused(err, &new.name, new.scope))?;
        StepGraph::try_from(row)
    }

    /// The compare-and-set of D3 over `name` and `description`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] on a `name`
    /// collision.
    async fn update_step_graph(
        &self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
    ) -> Result<CasOutcome<StepGraph>> {
        // MOD-137 D5: the bump rides in the CAS statement itself; the row is the graph, so the
        // lock order (graph first) holds.
        let name = patch.name.clone();
        let updated = sqlx::query_as!(
            StepGraphRow,
            r#"
            UPDATE step_graph SET
                name        = COALESCE($3, name),
                description = COALESCE($4, description),
                revision    = revision + 1
             WHERE id = $1 AND updated_at = $2
            RETURNING id           AS "id: StepGraphId",
                      project_id   AS "project_id: ProjectId",
                      workspace_id AS "workspace_id: WorkspaceId",
                      name,
                      description,
                      -- Inserted, not appended: see `step_graph_row` in `pg/read.rs`.
                      is_override,
                      revision,
                      target_id    AS "target_id: TargetId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.name,
            patch.description,
        )
        .fetch_optional(&self.pool)
        .await;
        let updated = match (updated, name) {
            (Err(err), Some(name)) => {
                // Review R1 A-L6: a row deleted since the clash has no scope to word it in.
                let Some(row) = self.step_graph_row(id).await? else {
                    return Err(StoreError::NotFound {
                        entity: "step_graph",
                        id: id.to_string(),
                    });
                };
                return Err(graph_name_refused(err, &name, row.scope));
            }
            (updated, _) => updated.map_err(map_sqlx)?,
        };

        match updated {
            Some(row) => Ok(CasOutcome::Applied(StepGraph::try_from(row)?)),
            None => cas_miss(self.step_graph_row(id).await?, "step_graph", id),
        }
    }

    /// A project's graphs ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn step_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        self.step_graph_rows(project).await
    }

    async fn usable_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        self.usable_graph_rows(project).await
    }

    /// The whole row (D10), minus `updated_at`: the column is left out of the insert so it takes
    /// the server's `now()` and the caller's stamp is discarded.
    ///
    /// `judge` and `handoff` are refused before the statement because they are **template** roles
    /// (ANA-5 §4.6) and nothing in the schema says so: a project cannot hold both a `judge` phase
    /// template and a `judge` judge template, since `prompt_template` is
    /// `UNIQUE (project_id, name, version)`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`], in MOD-137 blueprint §T2.2's order (both stores): a reserved
    /// name; a node CHECK [`phase_row_refusal`] decides (`split`/`fan_out`, divide columns off a
    /// divide node, `max_parts` below one, then `fan_out` below one, a negative `retry_limit`, a
    /// `token_budget` below 1
    /// ([`phase_token_budget_refusal`](htui_core::store::phase_token_budget_refusal)), a
    /// `judge_model` without a judge agent and a `deadline_seconds` below 1 (MOD-141 M2 D2)); a
    /// `graph_id` that names no row (the bump touches no
    /// row); a taken `(graph_id, position)`, then `(graph_id, name)`, then an `id` any phase holds
    /// ([`already_exists`]), decided by `phase_clash`'s pre-read since 0020's deferrable uniques
    /// report after the foreign keys;
    /// then `persona_id`, `planner_persona_id`, `integrate_persona_id`, `planner_agent_id`,
    /// `integrate_agent_id`, `judge_agent_id` naming no row, decided by
    /// `phase_reference_refusal`'s pre-read and worded
    /// `references_no_row("step_graph_phase.<column>", id, "persona" | "agent")` (MOD-26 D5); a
    /// row deleted after that read is the six FKs' `23503`, mapped to the same words by
    /// `phase_fk_refused`; then (MOD-143 R1 F3) the subgraph reference, read by
    /// `subgraph_ref_refusal_on` as `replace_graph` reads it, `FOR SHARE`; the seventh FK's
    /// entry in `phase_fk_refused` is a backstop in the same words.
    async fn create_phase(&self, phase: &StepGraphPhase) -> Result<StepGraphPhase> {
        if let Some(refusal) = phase_name_refusal(&phase.name) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = phase_row_refusal(phase) {
            return Err(StoreError::Constraint(refusal));
        }
        // MOD-137 D5, F7: the bump is the transaction's first statement (graph row first).
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        if !bump_graph(&mut tx, phase.graph_id).await? {
            return Err(StoreError::Constraint(references_no_row(
                "step_graph_phase.graph_id",
                phase.graph_id,
                "step_graph",
            )));
        }
        if let Some(clash) = phase_clash(
            &mut tx,
            phase.graph_id,
            phase.position,
            &phase.name,
            None,
            Some(phase.id),
        )
        .await?
        {
            return Err(StoreError::Constraint(clash));
        }
        if let Some(refusal) = phase_reference_refusal(&mut tx, phase).await? {
            return Err(StoreError::Constraint(refusal));
        }
        // MOD-143 R1 F3: `replace_graph`'s subgraph-reference rule on the one new node, after the
        // agents as there; the bump holds the graph row, so its scope is the one written under.
        if phase.subgraph_graph_id.is_some()
            && let Some(graph) = step_graph_row_on(&mut *tx, phase.graph_id).await?
        {
            let scope = graph.scope;
            let body = GraphBody {
                graph,
                nodes: vec![NodeBody {
                    phase: phase.clone(),
                    agents: Vec::new(),
                    parts: Vec::new(),
                }],
                edges: Vec::new(),
            };
            if let Some(refusal) = Box::pin(subgraph_ref_refusal_on(&mut tx, scope, &body)).await? {
                return Err(StoreError::Constraint(refusal));
            }
        }
        // MOD-138 D7: the graph's shape under the bump's lock, then the edges follow the insert.
        let (before, before_edges) = Box::pin(graph_shape_on(&mut tx, phase.graph_id)).await?;
        let row = insert_phase(&mut *tx, phase)
            .await
            .map_err(|err| phase_fk_refused(err, phase))?;
        let mut after = before.clone();
        after.push(row.clone());
        after.sort_by_key(|phase| phase.position);
        if let Some(edges) = default_edges_follow(&before, &before_edges, &after, EdgeId::new) {
            Box::pin(replace_edges(&mut tx, phase.graph_id, &edges)).await?;
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// One `UNNEST` insert (MOD-37 R-6), so the batch lands whole or not at all. A row naming
    /// another phase is refused before the statement; everything else is the schema's.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a row whose `phase_id` is not `phase`, a `phase` or an
    /// `agent_id` that names no row (`23503`), or a taken `(phase_id, position)`, stored or
    /// within the batch (`23505`).
    async fn create_phase_agents(&self, phase: PhaseId, agents: &[PhaseAgent]) -> Result<()> {
        if agents.is_empty() {
            return Ok(());
        }
        if let Some(row) = agents.iter().find(|row| row.phase_id != phase) {
            return Err(StoreError::Constraint(row_names_another_phase(
                "phase_agent",
                row.phase_id,
                phase,
            )));
        }
        let positions: Vec<i32> = agents.iter().map(|row| row.position).collect();
        let agent_ids: Vec<Uuid> = agents.iter().map(|row| row.agent_id.as_uuid()).collect();
        let models: Vec<String> = agents.iter().map(|row| row.model.clone()).collect();
        // MOD-137 D5, F7: bump first; an unknown phase bumps nothing and still fails on the
        // insert's `23503`, as before.
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        bump_graph_of_phase(&mut tx, phase).await?;
        sqlx::query!(
            r#"
            INSERT INTO phase_agent (phase_id, position, agent_id, model)
            SELECT $1, t.position, t.agent_id, t.model
              FROM UNNEST($2::int4[], $3::uuid[], $4::text[]) AS t(position, agent_id, model)
            "#,
            phase.as_uuid(),
            &positions,
            &agent_ids,
            &models,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    /// The compare-and-set of D3 over [`PhasePatch`]'s six columns.
    ///
    /// `token_budget` is not among them and cannot be: the `Phase` rung of
    /// [`set_setting`](WriteStore::set_setting) is that column's one writer, so the value the
    /// resolver reads has one editor rather than two (D8).
    ///
    /// The reserved-name rule is checked **behind** the compare-and-set, for the reason and in the
    /// shape [`update_item_kind`](WriteStore::update_item_kind) gives (review M2).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] for a reserved name,
    /// a `(graph_id, position)` / `(graph_id, name)` collision against the patched row, decided by
    /// `phase_clash`'s pre-read once the row is locked and its token matches (MOD-137 blueprint
    /// §T2.2: 0020's deferrable uniques report after the foreign keys), or a `persona_id` that
    /// names no row (`fk_step_graph_phase_persona`'s `23503`, worded
    /// `references_no_row("step_graph_phase.persona_id", id, "persona")`), checked after the
    /// clashes (MOD-26 D5).
    async fn update_phase(
        &self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
    ) -> Result<CasOutcome<StepGraphPhase>> {
        if let Some(refusal) = patch.name.as_deref().and_then(phase_name_refusal) {
            let Some(current) = self.phase_row(id).await? else {
                return Err(StoreError::NotFound {
                    entity: "step_graph_phase",
                    id: id.to_string(),
                });
            };
            if current.updated_at != expected {
                return Ok(CasOutcome::Stale(current));
            }
            return Err(StoreError::Constraint(refusal));
        }

        // MOD-137 D5, F7: bump first (graph row), then the phase row `FOR UPDATE`; a miss on
        // either rolls the bump back.
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        if bump_graph_of_phase(&mut tx, id).await?.is_none() {
            tx.rollback().await.map_err(map_sqlx)?;
            return cas_miss(None, "step_graph_phase", id);
        }
        let current = sqlx::query_as!(
            StepGraphPhase,
            r#"
            SELECT id                   AS "id: PhaseId",
                   graph_id             AS "graph_id: StepGraphId",
                   position,
                   name,
                   fan_out,
                   gate                 AS "gate: htui_core::model::Gate",
                   gate_hard,
                   retry_limit,
                   input_kinds,
                   output_kind,
                   isolation            AS "isolation: Isolation",
                   command_queue        AS "command_queue: htui_core::model::CommandQueue",
                   verify_command,
                   template_name,
                   template_version,
                   token_budget,
                   persona_id           AS "persona_id: PersonaId",
                   split                AS "split: Split",
                   palette,
                   plan_scope           AS "plan_scope: PlanScope",
                   planner_persona_id   AS "planner_persona_id: PersonaId",
                   planner_agent_id     AS "planner_agent_id: AgentId",
                   planner_model,
                   integrate_persona_id AS "integrate_persona_id: PersonaId",
                   integrate_agent_id   AS "integrate_agent_id: AgentId",
                   integrate_model,
                   max_parts,
                   deadline_seconds,
                   judge_agent_id       AS "judge_agent_id: AgentId",
                   judge_model,
                   subgraph_graph_id    AS "subgraph_graph_id: StepGraphId",
                   subgraph_source      AS "subgraph_source: SubgraphSource",
                   needs_repo,
                   updated_at
              FROM step_graph_phase WHERE id = $1
               FOR UPDATE
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // Review R1 A-M1: the bump's join reuses the phase row it read before waiting on the
        // graph row lock, so it lands for a phase deleted meanwhile; this read is a new statement
        // and decides existence.
        let Some(current) = current else {
            tx.rollback().await.map_err(map_sqlx)?;
            return cas_miss(None, "step_graph_phase", id);
        };
        // `MemStore`'s order: not found, then `Stale`, then the clash, then the persona.
        if current.updated_at != expected {
            tx.rollback().await.map_err(map_sqlx)?;
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(clash) = phase_clash(
            &mut tx,
            current.graph_id,
            patch.position.unwrap_or(current.position),
            patch.name.as_deref().unwrap_or(&current.name),
            Some(id),
            None,
        )
        .await?
        {
            return Err(StoreError::Constraint(clash));
        }
        // MOD-138 D7: only `name` and `position` are columns of `default_edges` a patch can set
        // (`retry_limit` is `replace_graph`'s alone, blueprint F12). `current.graph_id`, read
        // `FOR UPDATE` above, is the authoritative graph (review R1 A-M1).
        let graph = current.graph_id;
        let shape = if patch.name.is_some() || patch.position.is_some() {
            Some(Box::pin(graph_shape_on(&mut tx, graph)).await?)
        } else {
            None
        };

        // MOD-26 D5: `COALESCE` cannot clear, so the binding is a flag and a value; read before
        // the macro, which moves the patch's other fields.
        let persona = patch.persona;
        let written = StepGraphPhase {
            persona_id: persona.unwrap_or(current.persona_id),
            ..current
        };
        let updated = sqlx::query_as!(
            StepGraphPhase,
            r#"
            UPDATE step_graph_phase SET
                name          = COALESCE($3, name),
                position      = COALESCE($4, position),
                template_name = COALESCE($5, template_name),
                gate_hard     = COALESCE($6, gate_hard),
                input_kinds   = COALESCE($7, input_kinds),
                persona_id    = CASE WHEN $8::bool THEN $9::uuid ELSE persona_id END
             WHERE id = $1 AND updated_at = $2
            RETURNING id                   AS "id: PhaseId",
                      graph_id             AS "graph_id: StepGraphId",
                      position,
                      name,
                      fan_out,
                      gate                 AS "gate: htui_core::model::Gate",
                      gate_hard,
                      retry_limit,
                      input_kinds,
                      output_kind,
                      isolation            AS "isolation: Isolation",
                      command_queue        AS "command_queue: htui_core::model::CommandQueue",
                      verify_command,
                      template_name,
                      template_version,
                      token_budget,
                      persona_id           AS "persona_id: PersonaId",
                      split                AS "split: Split",
                      palette,
                      plan_scope           AS "plan_scope: PlanScope",
                      planner_persona_id   AS "planner_persona_id: PersonaId",
                      planner_agent_id     AS "planner_agent_id: AgentId",
                      planner_model,
                      integrate_persona_id AS "integrate_persona_id: PersonaId",
                      integrate_agent_id   AS "integrate_agent_id: AgentId",
                      integrate_model,
                      max_parts,
                      deadline_seconds,
                      judge_agent_id       AS "judge_agent_id: AgentId",
                      judge_model,
                      subgraph_graph_id    AS "subgraph_graph_id: StepGraphId",
                      subgraph_source      AS "subgraph_source: SubgraphSource",
                      needs_repo,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.name,
            patch.position,
            patch.template_name,
            patch.gate_hard,
            patch.input_kinds.as_deref(),
            persona.is_some(),
            persona.flatten().map(PersonaId::as_uuid),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| phase_fk_refused(err, &written))?;

        match updated {
            Some(row) => {
                if let Some((before, before_edges)) = shape {
                    let mut after: Vec<StepGraphPhase> = before
                        .iter()
                        .map(|phase| {
                            if phase.id == id {
                                row.clone()
                            } else {
                                phase.clone()
                            }
                        })
                        .collect();
                    after.sort_by_key(|phase| phase.position);
                    if let Some(edges) =
                        default_edges_follow(&before, &before_edges, &after, EdgeId::new)
                    {
                        Box::pin(replace_edges(&mut tx, graph, &edges)).await?;
                    }
                }
                tx.commit().await.map_err(map_sqlx)?;
                Ok(CasOutcome::Applied(row))
            }
            None => {
                tx.rollback().await.map_err(map_sqlx)?;
                cas_miss(self.phase_row(id).await?, "step_graph_phase", id)
            }
        }
    }

    /// A graph's phases ordered by `position`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn phases(&self, graph: StepGraphId) -> Result<Vec<StepGraphPhase>> {
        self.phase_rows(graph).await
    }

    /// MOD-137 D10 in one transaction (blueprint §T3.4). The CAS on `revision` is the bump and
    /// the graph row lock (F7); every refusal the conformance suite pins is decided by a pre-read
    /// or a shared pure rule before the first write (F6), in `MemStore`'s order, so the sentences
    /// are its own. The position and name uniques are deferred for the swap a reorder needs and
    /// forced immediate before the read-back, so a clash the pre-reads missed surfaces at a
    /// statement, never at `COMMIT`.
    ///
    /// The nested writers and reads are boxed: inline, their futures made this one's poll frame
    /// overflow the 2 MiB debug test stack under the conformance suite.
    ///
    /// # Errors
    ///
    /// The trait's, in its order; anything else through [`map_sqlx`].
    async fn replace_graph(
        &self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
    ) -> Result<CasOutcome<GraphBody>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query!(
            "SET CONSTRAINTS uq_step_graph_phase_position, uq_step_graph_phase_name DEFERRED"
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // 1. CAS + bump + lock.
        let owner = sqlx::query!(
            r#"
            UPDATE step_graph SET revision = revision + 1
             WHERE id = $1 AND revision = $2
            RETURNING project_id   AS "project_id: ProjectId",
                      workspace_id AS "workspace_id: WorkspaceId"
            "#,
            graph.as_uuid(),
            expected_revision,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(owner) = owner else {
            tx.rollback().await.map_err(map_sqlx)?;
            return match Box::pin(self.graph_body(graph)).await? {
                None => Err(StoreError::NotFound {
                    entity: "step_graph",
                    id: graph.to_string(),
                }),
                Some(current) => Ok(CasOutcome::Stale(current)),
            };
        };
        let scope =
            GraphScope::from_columns(owner.project_id, owner.workspace_id).ok_or_else(|| {
                StoreError::Backend(format!(
                    "step_graph `{graph}` has both project_id and workspace_id (ck_step_graph_owner)"
                ))
            })?;

        // 2. The body's own shape.
        if let Some(refusal) = graph_body_shape_refusal(graph, &body) {
            return Err(StoreError::Constraint(refusal));
        }

        // 3. The name in the graph's scope.
        let taken = sqlx::query_scalar!(
            r#"
            SELECT EXISTS (SELECT 1 FROM step_graph
                            WHERE id <> $1 AND name = $2
                              AND project_id IS NOT DISTINCT FROM $3
                              AND workspace_id IS NOT DISTINCT FROM $4) AS "taken!"
            "#,
            graph.as_uuid(),
            body.graph.name,
            scope.project_id().map(ProjectId::as_uuid),
            scope.workspace_id().map(WorkspaceId::as_uuid),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if taken {
            return Err(StoreError::Constraint(graph_name_is_taken(
                &body.graph.name,
                scope,
            )));
        }

        // 4. Phase and edge ids another graph holds, the first in body order.
        let node_ids: Vec<Uuid> = body
            .nodes
            .iter()
            .map(|node| node.phase.id.as_uuid())
            .collect();
        let foreign_phases = sqlx::query_scalar!(
            r#"
            SELECT id AS "id: PhaseId" FROM step_graph_phase
             WHERE id = ANY($1) AND graph_id <> $2
            "#,
            &node_ids,
            graph.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(node) = body
            .nodes
            .iter()
            .find(|node| foreign_phases.contains(&node.phase.id))
        {
            return Err(StoreError::Constraint(already_exists(
                "step_graph_phase",
                node.phase.id,
            )));
        }
        let edge_ids: Vec<Uuid> = body.edges.iter().map(|edge| edge.id.as_uuid()).collect();
        let foreign_edges = sqlx::query_scalar!(
            r#"
            SELECT id AS "id: EdgeId" FROM step_graph_edge
             WHERE id = ANY($1) AND graph_id <> $2
            "#,
            &edge_ids,
            graph.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(edge) = body
            .edges
            .iter()
            .find(|edge| foreign_edges.contains(&edge.id))
        {
            return Err(StoreError::Constraint(already_exists(
                "step_graph_edge",
                edge.id,
            )));
        }

        // 5. Personas, then agents, that name no row; `FOR KEY SHARE` holds what was found, so a
        //    concurrent `delete_persona` waits for this transaction.
        let persona_refs = body_persona_refs(&body);
        let persona_ids: Vec<Uuid> = persona_refs.iter().map(|(_, id)| id.as_uuid()).collect();
        let personas = sqlx::query_scalar!(
            r#"SELECT id AS "id: PersonaId" FROM persona WHERE id = ANY($1) FOR KEY SHARE"#,
            &persona_ids,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some((column, id)) = persona_refs
            .into_iter()
            .find(|(_, id)| !personas.contains(id))
        {
            return Err(StoreError::Constraint(references_no_row(
                column, id, "persona",
            )));
        }
        let agent_refs = body_agent_refs(&body);
        let agent_ids: Vec<Uuid> = agent_refs.iter().map(|(_, id)| id.as_uuid()).collect();
        let agents = sqlx::query_scalar!(
            r#"SELECT id AS "id: AgentId" FROM agent WHERE id = ANY($1) FOR KEY SHARE"#,
            &agent_ids,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some((column, id)) = agent_refs.into_iter().find(|(_, id)| !agents.contains(id)) {
            return Err(StoreError::Constraint(references_no_row(
                column, id, "agent",
            )));
        }
        // MOD-143 S6: each subgraph node's graph, read `FOR SHARE` so it stays while this
        // transaction lives, then `MemStore`'s three refusals in body order.
        if let Some(refusal) = Box::pin(subgraph_ref_refusal_on(&mut tx, scope, &body)).await? {
            return Err(StoreError::Constraint(refusal));
        }

        // 6. Topology and the node CHECKs, then MOD-138 D9's shared walk validator.
        if let Some(refusal) = graph_body_topology_refusal(graph, &body) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = graph_body_walk_refusal(graph, &body) {
            return Err(StoreError::Constraint(refusal));
        }

        // 7. The graph row's two editable columns; a name taken by a graph committed after step
        //    3's read is the scope's unique, worded as step 3 words it (review R1 A-L3).
        sqlx::query!(
            "UPDATE step_graph SET name = $2, description = $3 WHERE id = $1",
            graph.as_uuid(),
            body.graph.name,
            body.graph.description,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| graph_name_refused(err, &body.graph.name, scope))?;

        // 8. The dropped nodes, cascading their candidates, parts, edges and phase bindings;
        //    what is left of the graph's phases is the kept set.
        sqlx::query!(
            "DELETE FROM step_graph_phase WHERE graph_id = $1 AND NOT (id = ANY($2))",
            graph.as_uuid(),
            &node_ids,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let kept = sqlx::query_scalar!(
            r#"SELECT id AS "id: PhaseId" FROM step_graph_phase WHERE graph_id = $1"#,
            graph.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let kept_ids: Vec<Uuid> = kept.iter().map(|id| id.as_uuid()).collect();

        // 9. Candidates and parts are replaced wholesale (the edges in step 11, also whole).
        sqlx::query!(
            "DELETE FROM phase_agent WHERE phase_id = ANY($1)",
            &kept_ids
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        sqlx::query!("DELETE FROM phase_part WHERE phase_id = ANY($1)", &kept_ids)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        // 10. Kept nodes in place, new ones through the shared insert; both write every column
        //     (MOD-141 M2 D1).
        for node in &body.nodes {
            let phase = &node.phase;
            if kept.contains(&phase.id) {
                Box::pin(update_kept_phase(&mut tx, phase))
                    .await
                    .map_err(|err| phase_fk_refused(err, phase))?;
            } else {
                Box::pin(insert_phase(&mut *tx, phase))
                    .await
                    .map_err(|err| phase_fk_refused(err, phase))?;
            }
        }

        // 11. Candidates in one statement, then parts row by row, then the edges whole through
        //     the shared `replace_edges` (MOD-138 D7's writers use it too).
        let agents: Vec<&PhaseAgent> = body.nodes.iter().flat_map(|node| &node.agents).collect();
        if !agents.is_empty() {
            let phases: Vec<Uuid> = agents.iter().map(|row| row.phase_id.as_uuid()).collect();
            let positions: Vec<i32> = agents.iter().map(|row| row.position).collect();
            let agent_ids: Vec<Uuid> = agents.iter().map(|row| row.agent_id.as_uuid()).collect();
            let models: Vec<String> = agents.iter().map(|row| row.model.clone()).collect();
            sqlx::query!(
                r#"
                INSERT INTO phase_agent (phase_id, position, agent_id, model)
                SELECT t.phase_id, t.position, t.agent_id, t.model
                  FROM UNNEST($1::uuid[], $2::int4[], $3::uuid[], $4::text[])
                       AS t(phase_id, position, agent_id, model)
                "#,
                &phases,
                &positions,
                &agent_ids,
                &models,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        for part in body.nodes.iter().flat_map(|node| &node.parts) {
            Box::pin(insert_part(&mut tx, part)).await?;
        }
        Box::pin(replace_edges(&mut tx, graph, &body.edges)).await?;

        // 12. F6's backstop: a clash the pre-reads missed is a statement error here.
        sqlx::query!("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;

        // 13-14. What this transaction wrote, then commit.
        let written = Box::pin(graph_body_on(&mut tx, graph))
            .await?
            .ok_or_else(|| {
                StoreError::Backend(format!(
                    "step_graph `{graph}` vanished inside its own replace"
                ))
            })?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(CasOutcome::Applied(written))
    }

    /// MOD-137 D11 (blueprint §1.4 row 8): bump first, then the delete, whose cascade takes the
    /// candidates, parts, edges and phase bindings.
    ///
    /// The bump's join reuses the phase row it read before waiting on the graph row lock (review
    /// R1 A-M1), so it can land for a phase a concurrent transaction deleted; the `DELETE`, a new
    /// statement with a new snapshot, is what decides existence, and a miss rolls the bump back.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `"step_graph_phase"` for an unknown id.
    async fn delete_phase(&self, id: PhaseId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        // MOD-138 D7: the graph's shape under the bump's lock, before the delete.
        let mut shape = None;
        let deleted = if let Some(graph) = bump_graph_of_phase(&mut tx, id).await? {
            shape = Some((graph, Box::pin(graph_shape_on(&mut tx, graph)).await?));
            sqlx::query!("DELETE FROM step_graph_phase WHERE id = $1", id.as_uuid())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?
                .rows_affected()
        } else {
            0
        };
        if deleted == 0 {
            tx.rollback().await.map_err(map_sqlx)?;
            return Err(StoreError::NotFound {
                entity: "step_graph_phase",
                id: id.to_string(),
            });
        }
        if let Some((graph, (before, before_edges))) = shape {
            let after: Vec<StepGraphPhase> = before
                .iter()
                .filter(|phase| phase.id != id)
                .cloned()
                .collect();
            if let Some(edges) = default_edges_follow(&before, &before_edges, &after, EdgeId::new) {
                Box::pin(replace_edges(&mut tx, graph, &edges)).await?;
            }
        }
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-137 D11 (blueprint §1.4 row 9): bump through the edge, then the delete.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `"step_graph_edge"` for an unknown id.
    async fn delete_edge(&self, id: EdgeId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let bumped = sqlx::query_scalar!(
            r#"
            UPDATE step_graph g SET revision = g.revision + 1
              FROM step_graph_edge e
             WHERE e.id = $1 AND g.id = e.graph_id
            RETURNING g.id AS "id: StepGraphId"
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // Review R1 A-M1: the bump may have joined an edge deleted while it waited; the `DELETE`
        // decides, and a miss rolls the bump back.
        let deleted = if bumped.is_some() {
            sqlx::query!("DELETE FROM step_graph_edge WHERE id = $1", id.as_uuid())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?
                .rows_affected()
        } else {
            0
        };
        if deleted == 0 {
            tx.rollback().await.map_err(map_sqlx)?;
            return Err(StoreError::NotFound {
                entity: "step_graph_edge",
                id: id.to_string(),
            });
        }
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-137 D11 (blueprint §1.4 row 10): bump first, then every candidate of the phase; the
    /// bump stands when there were none.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `"step_graph_phase"` for an unknown phase.
    async fn delete_phase_agents(&self, phase: PhaseId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        // Review R1 A-M1: the bump may have joined a phase deleted while it waited, and the
        // candidates' `DELETE` touches no row for a phase with none, so a new statement decides
        // existence (and holds the row against a delete until commit); a miss rolls back.
        let exists = bump_graph_of_phase(&mut tx, phase).await?.is_some()
            && sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM step_graph_phase WHERE id = $1 FOR KEY SHARE"#,
                phase.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .is_some();
        if !exists {
            tx.rollback().await.map_err(map_sqlx)?;
            return Err(StoreError::NotFound {
                entity: "step_graph_phase",
                id: phase.to_string(),
            });
        }
        sqlx::query!(
            "DELETE FROM phase_agent WHERE phase_id = $1",
            phase.as_uuid()
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// A graph's edges in blueprint §1.3's order.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn graph_edges(&self, graph: StepGraphId) -> Result<Vec<StepGraphEdge>> {
        graph_edges_on(&self.pool, graph).await
    }

    /// A phase's parts by `position`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn phase_parts(&self, phase: PhaseId) -> Result<Vec<PhasePart>> {
        phase_parts_on(&self.pool, phase).await
    }

    /// The whole body, read in one `REPEATABLE READ READ ONLY` transaction (review R1 A-L2):
    /// `graph_body_on`'s five statements share one snapshot, so a write committed between
    /// two of them cannot tear the body (a graph row of one revision with phases of another).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn graph_body(&self, graph: StepGraphId) -> Result<Option<GraphBody>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let body = graph_body_on(&mut tx, graph).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(body)
    }

    // prompt_template (MOD-9 milestone 1)

    /// D3 amended by blueprint D16: one `INSERT … SELECT … WHERE head IS NOT DISTINCT FROM $6 ON
    /// CONFLICT DO NOTHING`. Two saves at one head: the second blocks on the unique index and then
    /// inserts nothing (probed on 16.13). Zero rows is split by one head read, `cas_miss`'s
    /// shape. Bad input pays the head read first so a spent token still answers `Stale` (D18,
    /// review M2). A project or `created_by` that names no row is the FK's `23503`, which
    /// [`map_sqlx`] turns into [`StoreError::Constraint`].
    async fn append_prompt_template(
        &self,
        new: NewPromptTemplate,
        expected: Option<i32>,
    ) -> Result<CasOutcome<PromptTemplate>> {
        let key = prompt_template_key(new.project_id, &new.name);
        if let Some(refusal) = prompt_template_refusal(&new.name, &new.body) {
            // No row can be named with a NUL, and binding one is `22021`, not an empty read.
            let head = if new.name.contains('\0') {
                None
            } else {
                self.prompt_template(new.project_id, &new.name, None)
                    .await?
            };
            return match (head, expected) {
                (Some(head), _) if Some(head.version) != expected => Ok(CasOutcome::Stale(head)),
                (None, Some(_)) => Err(StoreError::NotFound {
                    entity: "prompt_template",
                    id: key,
                }),
                _ => Err(StoreError::Constraint(refusal)),
            };
        }

        let inserted = sqlx::query_as!(
            PromptTemplate,
            r#"
            INSERT INTO prompt_template (id, project_id, name, version, body, created_by)
            SELECT $1, $2, $3, COALESCE($6::int, 0) + 1, $4, $5
             WHERE (SELECT max(version) FROM prompt_template
                     WHERE project_id = $2 AND name = $3) IS NOT DISTINCT FROM $6::int
            ON CONFLICT (project_id, name, version) DO NOTHING
            RETURNING id         AS "id: PromptTemplateId",
                      project_id AS "project_id: ProjectId",
                      name,
                      version,
                      body,
                      created_by AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.name,
            new.body,
            new.created_by.as_uuid(),
            expected,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if let Some(row) = inserted {
            return Ok(CasOutcome::Applied(row));
        }
        cas_miss(
            self.prompt_template(new.project_id, &new.name, None)
                .await?,
            "prompt_template",
            key,
        )
    }

    // skill, skill_version, skill_binding (MOD-9 milestone 3, plan D75-D79, blueprint D92)

    /// Every skill, ordered by `name` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn skills(&self) -> Result<Vec<Skill>> {
        self.skill_rows().await
    }

    /// One skill's versions, ascending.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn skill_versions(&self, skill: SkillId) -> Result<Vec<SkillVersion>> {
        self.skill_version_rows(skill).await
    }

    /// The global rows, one workspace's, or one project's project, item-kind and phase rows.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn skill_bindings(&self, home: BindingHome) -> Result<Vec<Binding>> {
        self.skill_binding_rows(home).await
    }

    /// D92: one explicit transaction of two `INSERT`s, so no skill exists without its version 1.
    /// `MemStore`'s order: the input rules first ([`new_skill_refusal`]); then an unknown
    /// `created_by`, read before the insert because the foreign key is checked only after the
    /// unique indexes (it would lose to a taken name); then a taken id (`skill_pkey`) and a taken
    /// name (`skill_name_key`), both `23505`s worded as `MemStore` words them. The foreign key
    /// stays the backstop. A failed statement drops the transaction, which rolls back.
    async fn create_skill(&self, new: NewSkill) -> Result<(Skill, SkillVersion)> {
        if let Some(refusal) = new_skill_refusal(&new.name, &new.description, &new.body) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(unknown_author(
                "skill.created_by",
                new.created_by,
            )));
        }
        lock_shared_id(&mut tx, new.id.as_uuid()).await?;
        let server_holds_id = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM mcp_server WHERE id = $1) AS "held!""#,
            new.id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if server_holds_id {
            return Err(StoreError::Constraint(already_exists("mcp_server", new.id)));
        }
        let skill = sqlx::query_as!(
            Skill,
            r#"
            INSERT INTO skill (id, name, description, created_by)
            VALUES ($1, $2, $3, $4)
            RETURNING id         AS "id: SkillId",
                      name,
                      description,
                      created_by AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| skill_insert_refused(err, &new))?;
        let version = sqlx::query_as!(
            SkillVersion,
            r#"
            INSERT INTO skill_version (skill_id, version, body, source, created_by)
            VALUES ($1, 1, $2, $3, $4)
            RETURNING skill_id   AS "skill_id: SkillId",
                      version,
                      body,
                      source,
                      created_by AS "created_by: UserId",
                      created_at
            "#,
            new.id.as_uuid(),
            new.body,
            new.source,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok((skill, version))
    }

    /// D76: the compare-and-set of `update_workspace` with `COALESCE` patch semantics. Bad input
    /// pays one read so the order is `MemStore`'s (`NotFound`, then `Stale`, then `Constraint`); a
    /// spent token matches no row and never reaches the unique index, so a stale rename into a
    /// taken name is `Stale`.
    async fn update_skill(
        &self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
    ) -> Result<CasOutcome<Skill>> {
        if let Some(refusal) = skill_patch_refusal(&patch) {
            return match self.skill_row(id).await? {
                None => Err(StoreError::NotFound {
                    entity: "skill",
                    id: id.to_string(),
                }),
                Some(row) if row.updated_at != expected => Ok(CasOutcome::Stale(row)),
                Some(_) => Err(StoreError::Constraint(refusal)),
            };
        }
        let updated = sqlx::query_as!(
            Skill,
            r#"
            UPDATE skill SET
                name        = COALESCE($3, name),
                description = COALESCE($4, description)
             WHERE id = $1 AND updated_at = $2
            RETURNING id         AS "id: SkillId",
                      name,
                      description,
                      created_by AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.name.as_deref(),
            patch.description.as_deref(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| match &patch.name {
            Some(name) => skill_name_taken(err, name),
            None => map_sqlx(err),
        })?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.skill_row(id).await?, "skill", id),
        }
    }

    /// D77, D89: one `INSERT … SELECT … WHERE the head is $expected ON CONFLICT DO NOTHING`, the
    /// `append_prompt_template` shape. Two appends at one head: the second blocks on the primary
    /// key, then inserts nothing (probed, blueprint §0.3). Zero rows, and bad input before any
    /// write, are classified by `skill_version_miss`'s reads in D89's order. An unknown
    /// `created_by` is the FK's `23503`, which [`map_sqlx`] turns into `Constraint`.
    async fn add_skill_version(
        &self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
    ) -> Result<CasOutcome<SkillVersion>> {
        if let Some(refusal) = skill_body_refusal(&new.body) {
            return skill_version_miss(self, skill, expected, Some(refusal)).await;
        }
        let inserted = sqlx::query_as!(
            SkillVersion,
            r#"
            INSERT INTO skill_version (skill_id, version, body, source, created_by)
            SELECT $1, $2::int + 1, $3, $4, $5
             WHERE EXISTS (SELECT 1 FROM skill WHERE id = $1)
               AND (SELECT COALESCE(max(version), 0) FROM skill_version WHERE skill_id = $1)
                   = $2::int
            ON CONFLICT (skill_id, version) DO NOTHING
            RETURNING skill_id   AS "skill_id: SkillId",
                      version,
                      body,
                      source,
                      created_by AS "created_by: UserId",
                      created_at
            "#,
            skill.as_uuid(),
            expected,
            new.body,
            new.source,
            new.created_by.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        match inserted {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => skill_version_miss(self, skill, expected, None).await,
        }
    }

    /// D90, D92: the row at `key` and the facts [`check_attachment`] needs are read first, then
    /// one statement writes: an attach under `None` is `INSERT … ON CONFLICT (kind, ref_id,
    /// workspace_id, project_id, item_kind_id, phase_id) DO NOTHING` (it infers the `NULLS NOT
    /// DISTINCT` key, probed), a change is `UPDATE … WHERE id AND updated_at`, a detach
    /// `DELETE … WHERE id AND updated_at`. The reads are advisory: the write's own `WHERE` or
    /// `ON CONFLICT` decides, and zero rows re-read the key for `Stale`, as `update_workspace`. A
    /// workspace, project, item kind or phase deleted between the reads and the write is the FK's
    /// `23503`, a `Constraint`.
    async fn set_skill_binding(
        &self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
    ) -> Result<CasOutcome<Option<Binding>>> {
        let current = self.skill_binding_row(key).await?;
        if current.as_ref().map(|row| row.updated_at) != expected {
            return Ok(CasOutcome::Stale(current));
        }
        // The target's own facts; an `mcp_server` attachment has no name to quote and no versions
        // (MOD-127 M2 D4).
        let skill_name = match key.target {
            BindingRef::Skill(skill_id) => {
                self.skill_row(skill_id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "skill",
                        id: skill_id.to_string(),
                    })?
                    .name
            }
            BindingRef::McpServer(server) => {
                if self.mcp_server_row(server).await?.is_none() {
                    return Err(StoreError::NotFound {
                        entity: "mcp_server",
                        id: server.to_string(),
                    });
                }
                String::new()
            }
            BindingRef::Command(command) => {
                if self.command_row(command).await?.is_none() {
                    return Err(StoreError::NotFound {
                        entity: "command",
                        id: command.to_string(),
                    });
                }
                String::new()
            }
            BindingRef::EnvPreset(preset) => {
                if self.env_preset_row(preset).await?.is_none() {
                    return Err(StoreError::NotFound {
                        entity: "env_preset",
                        id: preset.to_string(),
                    });
                }
                String::new()
            }
        };
        let project_slug = match key.project {
            Some(id) => {
                self.project(id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "project",
                        id: id.to_string(),
                    })?
                    .slug
            }
            None => String::new(),
        };
        let phase_project = match key.phase {
            Some(id) => {
                let phase = self
                    .phase_row(id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "step_graph_phase",
                        id: id.to_string(),
                    })?;
                // MOD-137 F9: a phase of a workspace or library graph has no project, so rule 2
                // refuses its binding (plan D4: no use of a non-project graph yet).
                self.step_graph_row(phase.graph_id)
                    .await?
                    .and_then(|graph| graph.scope.project_id())
            }
            None => None,
        };
        // MOD-127 D2: an unknown workspace or item kind is `NotFound`, as an unknown project or
        // phase is; `check_attachment` then judges the shape and the kind's project.
        let workspace_exists = match key.workspace {
            Some(id) => {
                self.workspace_row(id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "workspace",
                        id: id.to_string(),
                    })?;
                true
            }
            None => true,
        };
        let kind_project = match key.item_kind {
            Some(id) => Some(
                self.item_kind(id)
                    .await?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "item_kind",
                        id: id.to_string(),
                    })?
                    .project_id,
            ),
            None => None,
        };

        let attachment = match change {
            BindingChange::Detach => {
                let Some(row) = current else {
                    return Ok(CasOutcome::Applied(None));
                };
                let deleted = sqlx::query!(
                    "DELETE FROM toolbox_binding WHERE id = $1 AND updated_at = $2",
                    row.id.as_uuid(),
                    row.updated_at,
                )
                .execute(&self.pool)
                .await
                .map_err(map_sqlx)?
                .rows_affected();
                return if deleted == 0 {
                    Ok(CasOutcome::Stale(self.skill_binding_row(key).await?))
                } else {
                    Ok(CasOutcome::Applied(None))
                };
            }
            BindingChange::Attach(attachment) => attachment,
        };
        // MOD-128 M1 plan D7: an owned row reaches a run through its switch, never a generic
        // attachment; refused before the facts are built.
        if let BindingRef::McpServer(server) = key.target
            && let Some((_, name)) = bundle_owner(&self.pool, server).await?
        {
            return Err(StoreError::Constraint(bundle_part_never_attaches(&name)));
        }
        let versions: Vec<i32> = match key.target {
            BindingRef::Skill(skill_id) => self
                .skill_version_rows(skill_id)
                .await?
                .iter()
                .map(|row| row.version)
                .collect(),
            BindingRef::McpServer(_) | BindingRef::Command(_) | BindingRef::EnvPreset(_) => {
                Vec::new()
            }
        };
        let repos: Vec<String> = match key.project {
            Some(id) => self
                .repo_rows(id)
                .await?
                .into_iter()
                .map(|repo| repo.name)
                .collect(),
            None => Vec::new(),
        };
        let stored = check_attachment(
            &BindingFacts {
                key,
                phase_project,
                workspace_exists,
                kind_project,
                skill_name: &skill_name,
                versions: &versions,
                repos: &repos,
                project_slug: &project_slug,
                target_exists: true,
            },
            &attachment,
        )
        .map_err(StoreError::Constraint)?;

        let written = match &current {
            None => {
                // MOD-127 M2 R1: an `mcp_server` binding row has no foreign key, so the check
                // that its server exists and the INSERT are one transaction under a key-share
                // lock on the server row. `delete_mcp_server` deletes the server first and the
                // bindings second, so a delete in flight makes this wait, then refuse; one that
                // commits after this commit removes the row this wrote. A `command` row is held
                // the same way against `delete_command`, an `env_preset` row against
                // `delete_env_preset` (M3 D5).
                let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
                match key.target {
                    BindingRef::McpServer(server) => {
                        let held = sqlx::query_scalar!(
                            "SELECT id FROM mcp_server WHERE id = $1 FOR KEY SHARE",
                            server.as_uuid(),
                        )
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(map_sqlx)?;
                        if held.is_none() {
                            return Err(StoreError::NotFound {
                                entity: "mcp_server",
                                id: server.to_string(),
                            });
                        }
                    }
                    BindingRef::Command(command) => {
                        let held = sqlx::query_scalar!(
                            "SELECT id FROM command WHERE id = $1 FOR KEY SHARE",
                            command.as_uuid(),
                        )
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(map_sqlx)?;
                        if held.is_none() {
                            return Err(StoreError::NotFound {
                                entity: "command",
                                id: command.to_string(),
                            });
                        }
                    }
                    BindingRef::EnvPreset(preset) => {
                        let held = sqlx::query_scalar!(
                            "SELECT id FROM env_preset WHERE id = $1 FOR KEY SHARE",
                            preset.as_uuid(),
                        )
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(map_sqlx)?;
                        if held.is_none() {
                            return Err(StoreError::NotFound {
                                entity: "env_preset",
                                id: preset.to_string(),
                            });
                        }
                    }
                    BindingRef::Skill(_) => {}
                }
                let inserted = sqlx::query_as!(
                    KeyedBindingRow,
                    r#"
                INSERT INTO toolbox_binding
                       (id, kind, ref_id, workspace_id, project_id, item_kind_id, phase_id,
                        pinned_version, position, activation, globs, languages)
                VALUES ($1, $12, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
                ON CONFLICT (kind, ref_id, workspace_id, project_id, item_kind_id, phase_id)
                DO NOTHING
                RETURNING id             AS "id: SkillBindingId",
                          ref_id         AS "skill_id: SkillId",
                          workspace_id   AS "workspace_id?: WorkspaceId",
                          project_id     AS "project_id?: ProjectId",
                          item_kind_id   AS "item_kind_id?: ItemKindId",
                          phase_id       AS "phase_id?: PhaseId",
                          pinned_version,
                          position,
                          activation     AS "activation: Activation",
                          globs,
                          languages,
                          updated_at
                "#,
                    SkillBindingId::new().as_uuid(),
                    key.target.as_uuid(),
                    key.workspace.map(WorkspaceId::as_uuid),
                    key.project.map(ProjectId::as_uuid),
                    key.item_kind.map(ItemKindId::as_uuid),
                    key.phase.map(PhaseId::as_uuid),
                    attachment.pinned_version,
                    attachment.position,
                    attachment.activation.as_str(),
                    &stored.globs[..],
                    &stored.languages[..],
                    key.target.kind().as_str(),
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?;
                tx.commit().await.map_err(map_sqlx)?;
                inserted
            }
            Some(row) => sqlx::query_as!(
                KeyedBindingRow,
                r#"
                UPDATE toolbox_binding SET
                    pinned_version = $3,
                    position       = $4,
                    activation     = $5,
                    globs          = $6,
                    languages      = $7
                 WHERE id = $1 AND updated_at = $2
                RETURNING id             AS "id: SkillBindingId",
                          ref_id         AS "skill_id: SkillId",
                          workspace_id   AS "workspace_id?: WorkspaceId",
                          project_id     AS "project_id?: ProjectId",
                          item_kind_id   AS "item_kind_id?: ItemKindId",
                          phase_id       AS "phase_id?: PhaseId",
                          pinned_version,
                          position,
                          activation     AS "activation: Activation",
                          globs,
                          languages,
                          updated_at
                "#,
                row.id.as_uuid(),
                row.updated_at,
                attachment.pinned_version,
                attachment.position,
                attachment.activation.as_str(),
                &stored.globs[..],
                &stored.languages[..],
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };
        match written {
            Some(row) => Ok(CasOutcome::Applied(Some(row.with_kind(key.target.kind())))),
            None => Ok(CasOutcome::Stale(self.skill_binding_row(key).await?)),
        }
    }

    // persona (MOD-26 milestone 1, plan D4)

    /// Every persona in `name` byte order (`COLLATE "C"`).
    async fn personas(&self) -> Result<Vec<Persona>> {
        self.persona_rows().await
    }

    /// D3 before the statement, then one `INSERT … RETURNING`: `persona_pkey` is the id,
    /// `uq_persona_name` the name (`persona_insert_refused`, `MemStore`'s order). Both stamps
    /// are the columns' `now()` defaults.
    async fn create_persona(&self, new: NewPersona) -> Result<Persona> {
        if let Some(refusal) = new_persona_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let tools = persona_json("persona.tools", &new.tools)?;
        let permission = persona_json("persona.permission", &new.permission)?;
        sqlx::query_as!(
            PersonaRow,
            r#"
            INSERT INTO persona (id, name, description, body, tools, permission)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id          AS "id: PersonaId",
                      name,
                      description,
                      body,
                      tools       AS "tools: Json<PersonaTools>",
                      permission  AS "permission: Json<PersonaPermission>",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            new.body,
            tools,
            permission,
        )
        .fetch_one(&self.pool)
        .await
        .map(Persona::from)
        .map_err(|err| persona_insert_refused(err, &new))
    }

    // mcp_server (MOD-127 M2 D2)

    /// Every server in `name` byte order.
    async fn mcp_servers(&self) -> Result<Vec<McpServer>> {
        self.mcp_server_rows().await
    }

    /// `create_skill`'s order: `new_mcp_server_refusal`, then `created_by` read before the insert
    /// (the foreign key is checked only after the unique indexes and would lose to a taken name),
    /// then `mcp_server_pkey` and `mcp_server_name_key`, both `23505`s worded as `MemStore`
    /// words them. Both stamps are the columns' `now()` defaults.
    async fn create_mcp_server(&self, new: NewMcpServer) -> Result<McpServer> {
        if let Some(refusal) = new_mcp_server_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(unknown_author(
                "mcp_server.created_by",
                new.created_by,
            )));
        }
        let headers = persona_json("mcp_server.headers", &new.headers)?;
        let env = persona_json("mcp_server.env", &new.env)?;
        lock_shared_id(&mut tx, new.id.as_uuid()).await?;
        let skill_holds_id = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM skill WHERE id = $1) AS "held!""#,
            new.id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if skill_holds_id {
            return Err(StoreError::Constraint(already_exists("skill", new.id)));
        }
        let server = sqlx::query_as!(
            McpServerRow,
            r#"
            INSERT INTO mcp_server
                   (id, name, description, transport, command, args, url, headers, env,
                    allow, deny, created_by)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id          AS "id: McpServerId",
                      name,
                      description,
                      transport   AS "transport: McpTransport",
                      command,
                      args,
                      url,
                      headers     AS "headers: Json<Vec<(String, EnvValue)>>",
                      env         AS "env: Json<Vec<(String, EnvValue)>>",
                      allow,
                      deny,
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            new.transport.as_str(),
            new.command,
            &new.args[..],
            new.url,
            headers,
            env,
            &new.allow[..],
            &new.deny[..],
            new.created_by.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map(McpServer::from)
        .map_err(|err| mcp_insert_refused(err, &new))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(server)
    }

    /// `update_skill`'s order, which `MemStore` keeps: the row is read first (`NotFound`, then an
    /// owned row's refusal, then `Stale` for a spent token, then the patch's refusal over the row
    /// with the patch applied),
    /// then one `UPDATE ... WHERE id AND updated_at` writes the whole result. A write that loses
    /// to a concurrent edit matches no row and is re-read as `Stale`; a rename into a taken name
    /// is `mcp_server_name_key`'s `23505`. `trg_mcp_server_updated_at` stamps `updated_at`, an
    /// all-`None` patch included.
    async fn update_mcp_server(
        &self,
        id: McpServerId,
        expected: DateTime<Utc>,
        patch: McpServerPatch,
    ) -> Result<CasOutcome<McpServer>> {
        let Some(current) = self.mcp_server_row(id).await? else {
            return Err(StoreError::NotFound {
                entity: "mcp_server",
                id: id.to_string(),
            });
        };
        // MOD-128 M1 plan D7: an owned row's definition is the catalogue's, never editable, so
        // judged before the stamp.
        if bundle_owner(&self.pool, id).await?.is_some() {
            return Err(StoreError::Constraint(bundle_part_never_edits(
                &current.name,
            )));
        }
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = mcp_server_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut next = current.clone();
        patch.apply(&mut next);
        let headers = persona_json("mcp_server.headers", &next.headers)?;
        let env = persona_json("mcp_server.env", &next.env)?;
        let updated = sqlx::query_as!(
            McpServerRow,
            r#"
            UPDATE mcp_server SET
                name        = $3,
                description = $4,
                transport   = $5,
                command     = $6,
                args        = $7,
                url         = $8,
                headers     = $9,
                env         = $10,
                allow       = $11,
                deny        = $12
             WHERE id = $1 AND updated_at = $2
            RETURNING id          AS "id: McpServerId",
                      name,
                      description,
                      transport   AS "transport: McpTransport",
                      command,
                      args,
                      url,
                      headers     AS "headers: Json<Vec<(String, EnvValue)>>",
                      env         AS "env: Json<Vec<(String, EnvValue)>>",
                      allow,
                      deny,
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            next.name,
            next.description,
            next.transport.as_str(),
            next.command,
            &next.args[..],
            next.url,
            headers,
            env,
            &next.allow[..],
            &next.deny[..],
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| mcp_name_taken(err, &next.name))?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row.into())),
            None => cas_miss(self.mcp_server_row(id).await?, "mcp_server", id),
        }
    }

    /// One transaction: the server row, then every `toolbox_binding` row that names it
    /// (`ref_id` has no foreign key, M1 D3). The count is the second statement's. A row a tools
    /// entry owns is refused first (MOD-128 M1 plan D7), its link read `FOR SHARE`;
    /// `fk_bundle_part_server`'s `23001` is the backstop, worded the same.
    async fn delete_mcp_server(&self, id: McpServerId) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let owner = sqlx::query!(
            "SELECT p.entry, s.name FROM bundle_part p \
               JOIN mcp_server s ON s.id = p.mcp_server_id \
              WHERE p.mcp_server_id = $1 FOR SHARE",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(owner) = owner {
            return Err(StoreError::Constraint(bundle_part_never_deletes(
                &owner.entry,
                &owner.name,
            )));
        }
        let removed = sqlx::query_scalar!(
            "DELETE FROM mcp_server WHERE id = $1 RETURNING id",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await;
        let removed = match removed {
            Ok(removed) => removed,
            Err(err) if is_owned_restrict(&err) => {
                drop(tx);
                let (entry, name) = bundle_owner(&self.pool, id)
                    .await?
                    .ok_or_else(|| map_sqlx(err))?;
                return Err(StoreError::Constraint(bundle_part_never_deletes(
                    &entry, &name,
                )));
            }
            Err(err) => return Err(map_sqlx(err)),
        };
        if removed.is_none() {
            return Err(StoreError::NotFound {
                entity: "mcp_server",
                id: id.to_string(),
            });
        }
        let attachments = sqlx::query!(
            "DELETE FROM toolbox_binding WHERE kind = 'mcp_server' AND ref_id = $1",
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(attachments)
    }

    // command (MOD-127 M3 D3)

    /// Every command in `name` byte order.
    async fn commands(&self) -> Result<Vec<Command>> {
        self.command_rows().await
    }

    /// `create_mcp_server`'s order: `new_command_refusal`, then `created_by` read before the
    /// insert (the foreign key is checked only after the unique indexes and would lose to a taken
    /// name), then `command_pkey` and `command_name_key`, both `23505`s worded as `MemStore` words
    /// them. Both stamps are the columns' `now()` defaults. An id another kind holds is no
    /// refusal: the binding key carries the kind (MOD-127 M3 D1).
    async fn create_command(&self, new: NewCommand) -> Result<Command> {
        if let Some(refusal) = new_command_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            new.created_by.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(unknown_author(
                "command.created_by",
                new.created_by,
            )));
        }
        sqlx::query_as!(
            Command,
            r#"
            INSERT INTO command (id, name, description, body, created_by)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id          AS "id: CommandId",
                      name,
                      description,
                      body,
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            new.body,
            new.created_by.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|err| command_insert_refused(err, &new))
    }

    /// `update_mcp_server`'s order, which `MemStore` keeps: the row is read first (`NotFound`,
    /// then `Stale` for a spent token, then the patch's refusal over the row with the patch
    /// applied), then one `UPDATE ... WHERE id AND updated_at` writes the whole result. A write
    /// that loses to a concurrent edit matches no row and is re-read as `Stale`; a rename into a
    /// taken name is `command_name_key`'s `23505`. `trg_command_updated_at` stamps `updated_at`,
    /// an all-`None` patch included.
    async fn update_command(
        &self,
        id: CommandId,
        expected: DateTime<Utc>,
        patch: CommandPatch,
    ) -> Result<CasOutcome<Command>> {
        let Some(current) = self.command_row(id).await? else {
            return Err(StoreError::NotFound {
                entity: "command",
                id: id.to_string(),
            });
        };
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = command_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut next = current.clone();
        patch.apply(&mut next);
        let updated = sqlx::query_as!(
            Command,
            r#"
            UPDATE command SET
                name        = $3,
                description = $4,
                body        = $5
             WHERE id = $1 AND updated_at = $2
            RETURNING id          AS "id: CommandId",
                      name,
                      description,
                      body,
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            next.name,
            next.description,
            next.body,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| command_name_taken(err, &next.name))?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(self.command_row(id).await?, "command", id),
        }
    }

    /// One transaction: the command row, then every `kind = 'command'` `toolbox_binding` row
    /// that names it (`ref_id` has no foreign key, M1 D3). The count is the second statement's.
    async fn delete_command(&self, id: CommandId) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let removed = sqlx::query_scalar!(
            "DELETE FROM command WHERE id = $1 RETURNING id",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if removed.is_none() {
            return Err(StoreError::NotFound {
                entity: "command",
                id: id.to_string(),
            });
        }
        let attachments = sqlx::query!(
            "DELETE FROM toolbox_binding WHERE kind = 'command' AND ref_id = $1",
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(attachments)
    }

    // env_preset (MOD-127 M3 D4)

    /// Every env preset in `name` byte order.
    async fn env_presets(&self) -> Result<Vec<EnvPreset>> {
        self.env_preset_rows().await
    }

    /// `create_command`'s order: `new_env_preset_refusal`, then `created_by` read before the
    /// insert (the foreign key is checked only after the unique indexes and would lose to a taken
    /// name), then `env_preset_pkey` and `env_preset_name_key`, both `23505`s worded as
    /// `MemStore` words them. `entries` is written as ordered pairs, `mcp_server.env`'s encoding.
    /// Both stamps are the columns' `now()` defaults.
    async fn create_env_preset(&self, new: NewEnvPreset) -> Result<EnvPreset> {
        if let Some(refusal) = new_env_preset_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            new.created_by.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(unknown_author(
                "env_preset.created_by",
                new.created_by,
            )));
        }
        let entries = persona_json("env_preset.entries", &new.entries)?;
        sqlx::query_as!(
            EnvPresetRow,
            r#"
            INSERT INTO env_preset (id, name, description, entries, created_by)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id          AS "id: EnvPresetId",
                      name,
                      description,
                      entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.name,
            new.description,
            entries,
            new.created_by.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map(EnvPreset::from)
        .map_err(|err| env_preset_insert_refused(err, &new))
    }

    /// `update_command`'s order, which `MemStore` keeps: the row is read first (`NotFound`, then
    /// `Stale` for a spent token, then the patch's refusal over the row with the patch applied),
    /// then one `UPDATE ... WHERE id AND updated_at` writes the whole result. A write that loses
    /// to a concurrent edit matches no row and is re-read as `Stale`; a rename into a taken name
    /// is `env_preset_name_key`'s `23505`. `trg_env_preset_updated_at` stamps `updated_at`, an
    /// all-`None` patch included.
    async fn update_env_preset(
        &self,
        id: EnvPresetId,
        expected: DateTime<Utc>,
        patch: EnvPresetPatch,
    ) -> Result<CasOutcome<EnvPreset>> {
        let Some(current) = self.env_preset_row(id).await? else {
            return Err(StoreError::NotFound {
                entity: "env_preset",
                id: id.to_string(),
            });
        };
        if current.updated_at != expected {
            return Ok(CasOutcome::Stale(current));
        }
        if let Some(refusal) = env_preset_patch_refusal(&current, &patch) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut next = current.clone();
        patch.apply(&mut next);
        let entries = persona_json("env_preset.entries", &next.entries)?;
        let updated = sqlx::query_as!(
            EnvPresetRow,
            r#"
            UPDATE env_preset SET
                name        = $3,
                description = $4,
                entries     = $5
             WHERE id = $1 AND updated_at = $2
            RETURNING id          AS "id: EnvPresetId",
                      name,
                      description,
                      entries     AS "entries: Json<Vec<(String, EnvValue)>>",
                      created_by  AS "created_by: UserId",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            next.name,
            next.description,
            entries,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| env_preset_name_taken(err, &next.name))?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(EnvPreset::from(row))),
            None => cas_miss(self.env_preset_row(id).await?, "env_preset", id),
        }
    }

    /// One transaction: the env preset row, then every `kind = 'env_preset'` `toolbox_binding`
    /// row that names it (`ref_id` has no foreign key, M1 D3). The count is the second
    /// statement's.
    async fn delete_env_preset(&self, id: EnvPresetId) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let removed = sqlx::query_scalar!(
            "DELETE FROM env_preset WHERE id = $1 RETURNING id",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if removed.is_none() {
            return Err(StoreError::NotFound {
                entity: "env_preset",
                id: id.to_string(),
            });
        }
        let attachments = sqlx::query!(
            "DELETE FROM toolbox_binding WHERE kind = 'env_preset' AND ref_id = $1",
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(attachments)
    }

    /// `update_skill`'s shape: bad input pays one read for `NotFound` → `Stale` → `Constraint`;
    /// a spent token matches no row and never reaches the unique index. `trg_persona_updated_at`
    /// stamps `updated_at`, an all-`None` patch included.
    async fn update_persona(
        &self,
        id: PersonaId,
        expected: DateTime<Utc>,
        patch: PersonaPatch,
    ) -> Result<CasOutcome<Persona>> {
        if let Some(refusal) = persona_patch_refusal(&patch) {
            return match self.persona_row(id).await? {
                None => Err(StoreError::NotFound {
                    entity: "persona",
                    id: id.to_string(),
                }),
                Some(row) if row.updated_at != expected => Ok(CasOutcome::Stale(row)),
                Some(_) => Err(StoreError::Constraint(refusal)),
            };
        }
        let tools = patch
            .tools
            .as_ref()
            .map(|tools| persona_json("persona.tools", tools))
            .transpose()?;
        let permission = patch
            .permission
            .as_ref()
            .map(|permission| persona_json("persona.permission", permission))
            .transpose()?;
        let updated = sqlx::query_as!(
            PersonaRow,
            r#"
            UPDATE persona SET
                name        = COALESCE($3, name),
                description = COALESCE($4, description),
                body        = COALESCE($5, body),
                tools       = COALESCE($6, tools),
                permission  = COALESCE($7, permission)
             WHERE id = $1 AND updated_at = $2
            RETURNING id          AS "id: PersonaId",
                      name,
                      description,
                      body,
                      tools       AS "tools: Json<PersonaTools>",
                      permission  AS "permission: Json<PersonaPermission>",
                      created_at,
                      updated_at
            "#,
            id.as_uuid(),
            expected,
            patch.name.as_deref(),
            patch.description.as_deref(),
            patch.body.as_deref(),
            tools,
            permission,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| match &patch.name {
            Some(name) => persona_name_taken(err, name),
            None => map_sqlx(err),
        })?;
        match updated {
            Some(row) => Ok(CasOutcome::Applied(row.into())),
            None => cas_miss(self.persona_row(id).await?, "persona", id),
        }
    }

    /// Locks the persona, then deletes it under a guard the lock makes authoritative (MOD-26 M2
    /// D14), `delete_item_kind`'s shape (review L2's reasoning, above).
    ///
    /// A bind (`create_phase`/`update_phase` naming the persona) takes `FOR KEY SHARE` on the
    /// persona row through `fk_step_graph_phase_persona`, which `FOR UPDATE` conflicts with: a bind
    /// in flight is waited for and then **seen** by the guarded `DELETE`'s snapshot (zero rows, the
    /// sentence); a bind that arrives after the lock waits behind it and gets `23503`, which
    /// `phase_fk_refused` words as `references_no_row`. Without the lock the deleter itself
    /// would see a raw `23503` (probed, plan "Verified claims"). A guard that fired over holders an
    /// unbind removed before they were read runs again, so the sentence never names zero phases.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] with
    /// [`persona_is_bound`]'s sentence while a phase binds it; [`StoreError::Backend`] when
    /// `DELETE_PERSONA_PASSES` passes find the guard fired over no holder they can name.
    async fn delete_persona(&self, id: PersonaId) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(name) = sqlx::query_scalar!(
            "SELECT name FROM persona WHERE id = $1 FOR UPDATE",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "persona",
                id: id.to_string(),
            });
        };

        // Each pass is two READ COMMITTED statements, two snapshots: an unbind, phase delete or
        // graph delete that commits between the guard and the holders read leaves the guard
        // fired over holders that are gone. Nothing can become a holder while the row is locked
        // (a bind's `FOR KEY SHARE` waits on it), so the holders only shrink and an empty read
        // means the guarded `DELETE` is simply run again.
        //
        // That rests on `fk_step_graph_phase_persona` being NOT DEFERRABLE: a bind checks it at
        // its own statement and so waits on the `FOR UPDATE` lock above, rather than at a commit
        // that could land between two passes; MOD-137's four new persona FKs (the two divide
        // columns, `phase_part.persona_id`) are NOT DEFERRABLE too. The holders read left-joins
        // the graph's owner (MOD-137 D3, F8: a project, a workspace or the library), so the
        // join names every holder whose parent rows exist; should a holder ever be one the guard
        // sees and the join cannot name (a missing parent only), the passes are capped (R1 L-3)
        // so the loop ends in an error rather than spinning, and the transaction rolls back with
        // nothing deleted.
        for _ in 0..DELETE_PERSONA_PASSES {
            let removed = sqlx::query_scalar!(
                r#"
            DELETE FROM persona
             WHERE id = $1
               AND NOT EXISTS (SELECT 1 FROM step_graph_phase
                                WHERE persona_id = $1 OR planner_persona_id = $1
                                   OR integrate_persona_id = $1)
               AND NOT EXISTS (SELECT 1 FROM phase_part WHERE persona_id = $1)
            RETURNING id
            "#,
                id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if removed.is_some() {
                tx.commit().await.map_err(map_sqlx)?;
                return Ok(());
            }

            // The row is there - it was just locked - so zero rows means the guard fired; the
            // holders are read only to name them in the sentence.
            let holders = sqlx::query!(
                r#"
                SELECT CASE WHEN g.project_id   IS NOT NULL THEN pr.slug
                            WHEN g.workspace_id IS NOT NULL THEN 'workspace:' || w.slug
                            ELSE 'library'
                       END AS "owner!",
                       g.name AS "graph!",
                       p.name AS "phase!"
                  FROM step_graph_phase p
                  JOIN step_graph g ON g.id = p.graph_id
                  LEFT JOIN project pr ON pr.id = g.project_id
                  LEFT JOIN workspace w ON w.id = g.workspace_id
                 WHERE (p.persona_id = $1 OR p.planner_persona_id = $1
                        OR p.integrate_persona_id = $1
                        OR EXISTS (SELECT 1 FROM phase_part pp
                                    WHERE pp.phase_id = p.id AND pp.persona_id = $1))
                   -- A holder whose owner row is gone cannot be named (R1 L-3's capped loop).
                   AND (g.project_id   IS NULL OR pr.id IS NOT NULL)
                   AND (g.workspace_id IS NULL OR w.id  IS NOT NULL)
                "#,
                id.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .into_iter()
            .map(|row| (row.owner, row.graph, row.phase))
            .collect::<Vec<_>>();
            if !holders.is_empty() {
                return Err(StoreError::Constraint(persona_is_bound(&name, &holders)));
            }
        }

        Err(StoreError::Backend(
            "delete_persona: holders kept changing".to_owned(),
        ))
    }

    // project_type (MOD-146, plan D5)

    /// Every project type in `slug` byte order (`COLLATE "C"`).
    async fn project_types(&self) -> Result<Vec<ProjectType>> {
        sqlx::query_as!(
            ProjectType,
            r#"
            SELECT slug,
                   name,
                   description,
                   coding,
                   builtin,
                   selectable,
                   seed,
                   seed_version,
                   created_by      AS "created_by: htui_core::model::UserId",
                   created_at,
                   updated_at
              FROM project_type
             ORDER BY slug COLLATE "C"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // settings (D7, D8)

    /// [`validate`] first, then the rung's own statement (D7, D8).
    ///
    /// Validation runs **before** the compare-and-set on purpose, which is also `MemStore`'s order:
    /// a value the reader would clamp is refused whether or not the caller's token was current, so
    /// "your edit was stale" never stands in for "that number does not mean what you think". The
    /// peer for a `not_above` rule is read from the same rung, so the number the rule compares
    /// against is the one the resolver would itself have resolved.
    ///
    /// Three rungs, three statements: `app_setting` takes an `INSERT ... ON CONFLICT DO NOTHING`
    /// when `expected` is `None` — a conflict is `Stale`, never an overwrite — and a plain
    /// compare-and-set `UPDATE` otherwise; `project.settings` takes
    /// `settings || jsonb_build_object(key, value)`, which is the key-level merge that leaves every
    /// other key alone, guarded by `jsonb_typeof(settings) = 'object'` because `||` would turn a
    /// scalar or an array into an array (review R1 L2); `step_graph_phase.token_budget` takes the
    /// `INTEGER` [`validate`] has already narrowed to `i32::MAX` for this rung (flag C).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for every validation refusal, for `expected: None` on
    /// `Project` / `Phase`, and for a current token over a `project.settings` that is not an
    /// object ([`project_settings_not_an_object`], `MemStore`'s sentence); [`StoreError::NotFound`] for an unknown project, phase or — under a
    /// token — `app_setting` row.
    async fn set_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<StoredSetting>> {
        if let Some(refusal) = rung_refusal(key, rung.flag()) {
            return Err(StoreError::Constraint(refusal));
        }
        let peer = match key.spec().not_above {
            Some(other) => self
                .stored_setting(rung, other)
                .await?
                .and_then(|row| row.value),
            None => None,
        };
        validate(key, rung.flag(), &value, peer.as_ref()).map_err(StoreError::Constraint)?;

        match rung {
            SettingRung::App => {
                let name = key.key();
                let landed = match expected {
                    // "I expect no row": the insert after a clear. A conflict means somebody is
                    // there, and that is `Stale` rather than a silent overwrite.
                    None => sqlx::query_scalar!(
                        r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        name,
                        &value,
                    )
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(map_sqlx)?,
                    Some(token) => sqlx::query_scalar!(
                        r#"
                        UPDATE app_setting SET value = $2
                         WHERE key = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        name,
                        &value,
                        token,
                    )
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(map_sqlx)?,
                };

                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(StoredSetting {
                        value: Some(value),
                        updated_at,
                    })),
                    None => cas_miss(self.stored_setting(rung, key).await?, "app_setting", name),
                }
            }
            SettingRung::Project(id) => {
                let token = expected
                    .ok_or_else(|| StoreError::Constraint(expected_on_row(key, "project")))?;
                let name = key
                    .spec()
                    .project_key
                    .expect("the rung check passed, so the spec names a project key");
                let landed = sqlx::query_scalar!(
                    r#"
                    UPDATE project SET settings = settings || jsonb_build_object($2::text, $3::jsonb)
                     WHERE id = $1 AND updated_at = $4
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    id.as_uuid(),
                    name,
                    &value,
                    token,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;

                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(StoredSetting {
                        value: Some(value),
                        updated_at,
                    })),
                    // The token was current, so what missed is the blob guard (review R1 L2).
                    None => match self.stored_setting(rung, key).await? {
                        Some(stored) if stored.updated_at == token => Err(StoreError::Constraint(
                            project_settings_not_an_object(id, key),
                        )),
                        current => cas_miss(current, "project", id),
                    },
                }
            }
            SettingRung::Phase(id) => {
                let token = expected.ok_or_else(|| {
                    StoreError::Constraint(expected_on_row(key, "step_graph_phase"))
                })?;
                // `validate` has already narrowed this rung to `i32::MAX` (flag C), so the `None`
                // arm is unreachable — and it is still an error rather than an `expect`, because
                // "unreachable" here depends on a guard two modules away and a panic is a poor way
                // to find out it moved (review L6).
                let budget = value
                    .as_i64()
                    .and_then(|number| i32::try_from(number).ok())
                    .ok_or_else(|| {
                        StoreError::Constraint(format!(
                            "`{key}` = {value} does not fit `step_graph_phase.token_budget`, \
                             which is INTEGER"
                        ))
                    })?;
                // MOD-137 D5, F7: `token_budget` is a node field, so the graph's revision moves;
                // the bump goes first and a miss rolls it back.
                let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
                let landed = if bump_graph_of_phase(&mut tx, id).await?.is_some() {
                    sqlx::query_scalar!(
                        r#"
                        UPDATE step_graph_phase SET token_budget = $2
                         WHERE id = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        id.as_uuid(),
                        budget,
                        token,
                    )
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(map_sqlx)?
                } else {
                    None
                };
                if landed.is_some() {
                    tx.commit().await.map_err(map_sqlx)?;
                } else {
                    tx.rollback().await.map_err(map_sqlx)?;
                }

                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(StoredSetting {
                        value: Some(value),
                        updated_at,
                    })),
                    None => cas_miss(
                        self.stored_setting(rung, key).await?,
                        "step_graph_phase",
                        id,
                    ),
                }
            }
        }
    }

    /// The `DELETE` / `settings - key` / `NULL` half of D8, under the same compare-and-set.
    ///
    /// On the `App` rung there is no row left afterwards to carry a token, so the **deleted** row's
    /// comes back and the next [`set_setting`](WriteStore::set_setting) passes `expected: None`
    /// (flag D). `DELETE ... RETURNING` reads the stored stamp rather than a trigger's: the
    /// `BEFORE UPDATE` trigger does not fire on a delete.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the key is not accepted on the rung;
    /// [`StoreError::NotFound`] when the row — or, on `App`, the setting — does not exist.
    async fn clear_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<StoredSetting>> {
        if let Some(refusal) = rung_refusal(key, rung.flag()) {
            return Err(StoreError::Constraint(refusal));
        }

        let (landed, entity, id) = match rung {
            SettingRung::App => {
                let name = key.key();
                let landed = sqlx::query_scalar!(
                    r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    name,
                    expected,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                (landed, "app_setting", name.to_owned())
            }
            SettingRung::Project(id) => {
                let name = key
                    .spec()
                    .project_key
                    .expect("the rung check passed, so the spec names a project key");
                let landed = sqlx::query_scalar!(
                    r#"
                    UPDATE project SET settings = settings - $2::text
                     WHERE id = $1 AND updated_at = $3
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    id.as_uuid(),
                    name,
                    expected,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                if landed.is_none() {
                    // Stale first, then refuse, as `MemStore` orders it: a current token on a
                    // miss means the blob guard fired.
                    return match self.stored_setting(rung, key).await? {
                        Some(stored) if stored.updated_at == expected => Err(
                            StoreError::Constraint(project_settings_not_an_object(id, key)),
                        ),
                        current => cas_miss(current, "project", id),
                    };
                }
                (landed, "project", id.to_string())
            }
            SettingRung::Phase(id) => {
                // MOD-137 F1: the clear writes a node field too, so it bumps as `set_setting`.
                let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
                let landed = if bump_graph_of_phase(&mut tx, id).await?.is_some() {
                    sqlx::query_scalar!(
                        r#"
                        UPDATE step_graph_phase SET token_budget = NULL
                         WHERE id = $1 AND updated_at = $2
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        id.as_uuid(),
                        expected,
                    )
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(map_sqlx)?
                } else {
                    None
                };
                if landed.is_some() {
                    tx.commit().await.map_err(map_sqlx)?;
                } else {
                    tx.rollback().await.map_err(map_sqlx)?;
                }
                (landed, "step_graph_phase", id.to_string())
            }
        };

        match landed {
            Some(updated_at) => Ok(CasOutcome::Applied(StoredSetting {
                value: None,
                updated_at,
            })),
            None => cas_miss(self.stored_setting(rung, key).await?, entity, id),
        }
    }

    /// One setting on one rung with its CAS token; the statement is `PgStore::stored_setting` in
    /// `pg/read.rs`, named rather than linked because it is `pub(crate)` and this doc comment is
    /// public (`rustdoc::private_intra_doc_links`).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] when the key is not accepted on the rung.
    async fn setting(&self, rung: SettingRung, key: SettingKey) -> Result<Option<StoredSetting>> {
        if let Some(refusal) = rung_refusal(key, rung.flag()) {
            return Err(StoreError::Constraint(refusal));
        }
        self.stored_setting(rung, key).await
    }

    // queue settings (MOD-12 M2 D8, D9)

    /// One queue key with its token: `App` with `stored_setting`'s `App` literal, `Project` with
    /// its project literal, `Box` through [`PgStore::box_row`] filtered by this user. No new
    /// offline entry.
    async fn queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> Result<Option<QueueStored>> {
        if let Some(refusal) = queue_target_refusal(key, target) {
            return Err(StoreError::Constraint(refusal));
        }
        self.stored_queue_setting(target, key).await
    }

    /// One queue key's compare-and-set (MOD-12 M2 D9). The `App` and `Project` statements are
    /// `set_setting`'s byte for byte, indentation included, so they reuse its offline entries
    /// (MOD-51 F-9: the cache keys a statement by the SHA-256 of its text): they look mis-indented
    /// here on purpose. The `Box` statement is `edit_box`'s guard over one merged key.
    async fn set_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        value: Value,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>> {
        if let Some(refusal) = queue_target_refusal(key, target) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = queue_token_refusal(key, target, expected, false) {
            return Err(StoreError::Constraint(refusal));
        }
        key.validate(&value).map_err(StoreError::Constraint)?;
        let name = key.as_str();
        match (target, expected) {
            (QueueTarget::App, QueueToken::Stamp(want)) => {
                let landed = match want {
                    // "I expect no row": a conflict means somebody is there, and that is `Stale`.
                    None => sqlx::query_scalar!(
                        r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        name,
                        &value,
                    )
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(map_sqlx)?,
                    Some(token) => sqlx::query_scalar!(
                        r#"
                        UPDATE app_setting SET value = $2
                         WHERE key = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                        name,
                        &value,
                        token,
                    )
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(map_sqlx)?,
                };
                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(QueueStored {
                        value: Some(value),
                        token: QueueToken::Stamp(Some(updated_at)),
                    })),
                    None => cas_miss(
                        self.stored_queue_setting(target, key).await?,
                        "app_setting",
                        name,
                    ),
                }
            }
            (QueueTarget::Project(id), QueueToken::Stamp(Some(token))) => {
                let landed = sqlx::query_scalar!(
                    r#"
                    UPDATE project SET settings = settings || jsonb_build_object($2::text, $3::jsonb)
                     WHERE id = $1 AND updated_at = $4
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    id.as_uuid(),
                    name,
                    &value,
                    token,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(QueueStored {
                        value: Some(value),
                        token: QueueToken::Stamp(Some(updated_at)),
                    })),
                    // The token was current, so what missed is the blob guard (review R1 L2).
                    None => match self.stored_queue_setting(target, key).await? {
                        Some(stored) if stored.token == expected => Err(StoreError::Constraint(
                            project_settings_not_an_object(id, key),
                        )),
                        current => cas_miss(current, "project", id),
                    },
                }
            }
            (QueueTarget::Box(id), QueueToken::EditVersion(want)) => {
                let me = self.this_user();
                let written = sqlx::query!(
                    r#"
                    UPDATE box
                       SET settings     = settings || jsonb_build_object($3::text, $4::jsonb),
                           edit_version = edit_version + 1
                     WHERE id = $1 AND user_id = $5 AND edit_version = $2
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING settings, edit_version
                    "#,
                    id.as_uuid(),
                    want,
                    name,
                    &value,
                    me.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match written {
                    Some(row) => Ok(CasOutcome::Applied(QueueStored {
                        value: row.settings.get(name).cloned(),
                        token: QueueToken::EditVersion(row.edit_version),
                    })),
                    None => self.box_queue_miss(id, want, key).await,
                }
            }
            // `queue_token_refusal` has refused every other pair; one it let through by mistake is a
            // refusal here too, not a panic in the store (review R1).
            _ => Err(StoreError::Constraint(format!(
                "`{key}` on {target:?} does not take {expected:?}"
            ))),
        }
    }

    /// One queue key's removal (MOD-12 M2 D9): `clear_setting`'s `App` and `Project` statements
    /// byte for byte (mis-indented on purpose, as above), and the `Box` guard of
    /// [`set_queue_setting`](WriteStore::set_queue_setting) over `settings - key`.
    async fn clear_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        expected: QueueToken,
    ) -> Result<CasOutcome<QueueStored>> {
        if let Some(refusal) = queue_target_refusal(key, target) {
            return Err(StoreError::Constraint(refusal));
        }
        if let Some(refusal) = queue_token_refusal(key, target, expected, true) {
            return Err(StoreError::Constraint(refusal));
        }
        let name = key.as_str();
        match (target, expected) {
            (QueueTarget::App, QueueToken::Stamp(Some(token))) => {
                let landed = sqlx::query_scalar!(
                    r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    name,
                    token,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match landed {
                    // No row is left to carry a token: the next set presents `Stamp(None)`.
                    Some(_) => Ok(CasOutcome::Applied(QueueStored {
                        value: None,
                        token: QueueToken::Stamp(None),
                    })),
                    None => cas_miss(
                        self.stored_queue_setting(target, key).await?,
                        "app_setting",
                        name,
                    ),
                }
            }
            (QueueTarget::Project(id), QueueToken::Stamp(Some(token))) => {
                let landed = sqlx::query_scalar!(
                    r#"
                    UPDATE project SET settings = settings - $2::text
                     WHERE id = $1 AND updated_at = $3
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING updated_at AS "updated_at!"
                    "#,
                    id.as_uuid(),
                    name,
                    token,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match landed {
                    Some(updated_at) => Ok(CasOutcome::Applied(QueueStored {
                        value: None,
                        token: QueueToken::Stamp(Some(updated_at)),
                    })),
                    // The token was current, so what missed is the blob guard.
                    None => match self.stored_queue_setting(target, key).await? {
                        Some(stored) if stored.token == expected => Err(StoreError::Constraint(
                            project_settings_not_an_object(id, key),
                        )),
                        current => cas_miss(current, "project", id),
                    },
                }
            }
            (QueueTarget::Box(id), QueueToken::EditVersion(want)) => {
                let me = self.this_user();
                let written = sqlx::query!(
                    r#"
                    UPDATE box
                       SET settings     = settings - $3::text,
                           edit_version = edit_version + 1
                     WHERE id = $1 AND user_id = $4 AND edit_version = $2
                       AND jsonb_typeof(settings) = 'object'
                    RETURNING settings, edit_version
                    "#,
                    id.as_uuid(),
                    want,
                    name,
                    me.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                match written {
                    Some(row) => Ok(CasOutcome::Applied(QueueStored {
                        value: row.settings.get(name).cloned(),
                        token: QueueToken::EditVersion(row.edit_version),
                    })),
                    None => self.box_queue_miss(id, want, key).await,
                }
            }
            // `queue_token_refusal` has refused every other pair; one it let through by mistake is a
            // refusal here too, not a panic in the store (review R1).
            _ => Err(StoreError::Constraint(format!(
                "`{key}` on {target:?} does not take {expected:?}"
            ))),
        }
    }

    // deletes (D4)

    /// What a delete would remove, counted without removing (PRD D13).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn delete_reach(&self, target: DeleteTarget) -> Result<Option<DeleteReach>> {
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        match target {
            DeleteTarget::Workspace(id) => workspace_reach(&mut conn, id).await,
            DeleteTarget::Project(id) => project_reach(&mut conn, id).await,
        }
    }

    /// Counts inside the transaction, then lets the cascade do the deleting
    /// (`0001_init.sql:162,174`). Member projects survive it; the workspace's scope row and all it
    /// owns go with it, counted (MOD-147 A1), and a live run of the scope row refuses the delete.
    ///
    /// Up to `DELETE_ATTEMPTS` tries, because the transaction runs at `REPEATABLE READ` and a row
    /// the cascade would take (a link, a box path, or anything of the scope row's) committed under
    /// it raises `40001` rather than slipping past the count (review M1). Both are named rather
    /// than linked because they are private and this doc comment is public
    /// (`rustdoc::private_intra_doc_links`).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] when every attempt
    /// lost the race, in which case nothing was deleted, or (MOD-138 A3) while a kind or an item
    /// names one of the workspace's graphs, or with [`workspace_has_live_run`] (MOD-147 A1) while
    /// a run of its scope row is live (queued, running, awaiting_approval or stopped), or with
    /// [`workspace_has_stopped_run`] (MOD-125 M2 D9) while a run of a member project that
    /// recorded the workspace is `stopped` (or `running` under its stop, DV-2); all are checked
    /// in the same transaction before the delete.
    async fn delete_workspace(&self, id: WorkspaceId) -> Result<DeleteReach> {
        for _ in 0..DELETE_ATTEMPTS {
            if let Some(reach) = self.delete_workspace_once(id).await? {
                return Ok(reach);
            }
        }
        Err(StoreError::Constraint(concurrent_write(
            "workspace",
            id,
            "rows the cascade would take",
        )))
    }

    /// One `DELETE FROM project` and twenty tables of `ON DELETE CASCADE` behind it (PRD D13),
    /// with the counts taken in the same transaction **and the same snapshot** so the report is the
    /// act.
    ///
    /// Up to `DELETE_ATTEMPTS` tries, for the reason
    /// [`delete_workspace`](WriteStore::delete_workspace) has them.
    ///
    /// The mirror rebuild afterwards is the caller's, not the seam's (D5): `PgStore` holds no
    /// `CacheStore`, and milestone 3's store worker is the one handle that holds both.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] for an unknown id; [`StoreError::Constraint`] when every attempt
    /// lost the race, in which case nothing was deleted, or with
    /// [`scope_row_is_deleted_with_its_workspace`] (MOD-147 A2) for a workspace's scope row, before
    /// any write.
    async fn delete_project(&self, id: ProjectId) -> Result<DeleteReach> {
        for _ in 0..DELETE_ATTEMPTS {
            if let Some(reach) = self.delete_project_once(id).await? {
                return Ok(reach);
            }
        }
        Err(StoreError::Constraint(concurrent_write(
            "project",
            id,
            "rows the cascade would take",
        )))
    }

    // -------------------------------------------------------------------------------------------
    // ANA-2 §8's eighteen run writers (MOD-4 milestone 1, plan D1).
    //
    // Declared here from the commit that makes the crate compile again (blueprint H-8): the trait
    // has no default bodies, so `PgStore` cannot satisfy `WriteStore` without them, and the SQL of
    // each lands in the blueprint §3.11 commit that owns it — creation, admission, lease and CAS
    // in 4; settle, gates, fan-out, trees and commits in 5; documents, close-out and failure in 6.
    // The conformance cases that call the still-unwritten ones are red until then, which is what
    // `EXPECTED_CASES` still saying 36 records.
    // -------------------------------------------------------------------------------------------

    /// The `run` row, refused while the item is not `open` or has a live graph run
    /// ([`startable`], MOD-144; plan D6, ANA-2 §5.1). The item is not written: its `queued` is
    /// the run's.
    ///
    /// The item is locked `FOR UPDATE` before the live-run read and the law, so no other
    /// `create_run` (nor `close_out`) can slip a run in between: "one live graph run per item" is
    /// this check, backed by `uq_run_item_live` (0024). A racing insert that slipped the lock
    /// would be that index's `23505`, a [`StoreError::Constraint`] through [`map_sqlx`]
    /// (unreachable under the lock).
    ///
    /// Every other rule is the schema's: `project_id`, `target_box_id`, `executing_box_id`,
    /// `started_by` and each `repo_scope` entry are foreign keys, a repeated `id` is the primary
    /// key, and a `graph` run without a snapshot is `ck_run_graph_snapshot` — all `23xxx`, all
    /// [`StoreError::Constraint`] through [`map_sqlx`], which is the same answer `MemStore` spells
    /// out by hand.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }` for an unknown item;
    /// [`StoreError::Constraint`] with [`startable`]'s sentence when the item is not `open` or
    /// already has a live graph run (`` item HTUI-1 is `running`: a live run holds it ``), when
    /// the item is not in `new.project_id`, when a scope row's run names another workspace than
    /// its own ([`scope_row_run_workspace`], MOD-147 D8; `None` is filled with it), when the id
    /// is taken, or on any of the keys above.
    /// Nothing is written on any of them. `NotFound { entity: "queue_batch" }` / `Constraint` for
    /// an unknown or closed `new.batch_id` (MOD-12 D7). An unknown workspace is
    /// [`workspace_gone`]'s sentence (`fk_run_workspace`, MOD-125 M2 D10). MOD-130 M2 P8: a
    /// `new.target` naming no row is `Constraint(`[`references_no_row`]`("run.target_id", ..))`,
    /// a retired one `Constraint(`[`target_retired`]`)`, checked after `repo_scope` and before
    /// the batch; the row is read `FOR SHARE`, so a racing retire or delete serialises with it.
    async fn create_run(&self, new: NewRun) -> Result<Run> {
        let snapshot = serde_json::to_value(&new.graph_snapshot).map_err(|error| {
            StoreError::Constraint(format!("run.graph_snapshot does not serialise: {error}"))
        })?;
        let scope: Vec<Uuid> = new
            .repo_scope
            .iter()
            .copied()
            .map(RepoId::as_uuid)
            .collect();

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let item = sqlx::query!(
            r#"SELECT status     AS "status: Status",
                      project_id AS "project_id: ProjectId",
                      key        AS "key!"
                 FROM item WHERE id = $1 FOR UPDATE"#,
            new.item_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: new.item_id.to_string(),
        })?;
        // MOD-144: "one live graph run per item" is this check under the item's FOR UPDATE, backed
        // by `uq_run_item_live` (0024). The newest live run is named, so the refusal says what
        // holds it.
        let live = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus"
                 FROM run
                WHERE item_id = $1 AND kind = 'graph'
                  AND status IN ('queued','running','awaiting_approval','stopped','waiting')
                ORDER BY queued_at DESC, id DESC
                LIMIT 1"#,
            new.item_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        startable(&item.key, item.status, live)?;
        // `run.project_id` and `item.project_id` are independent foreign keys, so the schema
        // cannot refuse a run filed under project A for project B's item - and `delete_project`,
        // which counts by `run.project_id`, would then take it with the wrong project. The row is
        // already locked and read, so the comparison costs nothing.
        if item.project_id != new.project_id {
            return Err(StoreError::Constraint(item_not_in_project(
                new.item_id,
                new.project_id,
            )));
        }
        // MOD-147 D8: a scope row's run carries its own workspace (`None` is filled), so
        // `claim_run`'s workspace-stop gate sees it; any other workspace is refused here, before
        // the workspace FK. The project exists: the locked item references it.
        let project = sqlx::query!(
            r#"SELECT slug,
                      owner_workspace_id AS "owner_workspace_id: WorkspaceId"
                 FROM project WHERE id = $1"#,
            new.project_id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let workspace_id = run_workspace_for(project.owner_workspace_id, new.workspace_id)
            .map_err(|asked| {
                StoreError::Constraint(scope_row_run_workspace(&project.slug, asked))
            })?;

        // `run.repo_scope` is a `UUID[]`, and an array element cannot carry a `REFERENCES` clause,
        // so the schema cannot refuse a scope naming a repo that does not exist - this writer has
        // to, because `MemStore` does (`references_no_row("run.repo_scope", ...)`) and because
        // `claim_run`'s overlap test `repo_scope && $2::uuid[]` would otherwise compare against a
        // phantom id for the rest of the run's life. Inside the transaction and before the first
        // write, so a refusal leaves nothing behind.
        //
        // MOD-106 P4: an archived repo is refused like an unknown one. The scope's rows are read
        // `FOR SHARE` first, so an `archive_repo` (which holds the row `FOR UPDATE` and counts
        // the live runs scoping it) and this enqueue serialise: either the archive sees this run,
        // or this check sees the archived row.
        //
        // MOD-145 F1 S-M1: the project row is share-locked before them, so this path locks
        // project then repo as every repo write does (`lock_repo_project`'s `FOR NO KEY UPDATE`
        // conflicts with it). Without it a two-repo scope could share-lock the heir an
        // `archive_repo` promotes (or the sibling an `update_repo` demotes) while waiting on the
        // row that writer holds: a deadlock (`40P01`).
        if !scope.is_empty() {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM project WHERE id = $1 FOR SHARE"#,
                new.project_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        sqlx::query_scalar!(
            "SELECT id FROM repo WHERE id = ANY($1) ORDER BY id FOR SHARE",
            &scope,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let phantom = sqlx::query_scalar!(
            r#"SELECT scoped.id AS "id!: RepoId"
                 FROM unnest($1::uuid[]) AS scoped(id)
                WHERE NOT EXISTS (SELECT 1 FROM repo
                                   WHERE repo.id = scoped.id AND repo.archived_at IS NULL)
                LIMIT 1"#,
            &scope,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(missing) = phantom {
            return Err(StoreError::Constraint(references_no_row(
                "run.repo_scope",
                missing,
                "repo",
            )));
        }

        // MOD-130 M2 P8: the target is read `FOR SHARE`, so a `retire_target` or `delete_target`
        // racing the enqueue serialises with it; no row and a retired row are the readable
        // refusals, never a raw SQLSTATE.
        share_level_target(&mut tx, "run.target_id", new.target.map(|t| t.target)).await?;

        // MOD-143 S5: a child run names a subgraph step of its parent run, at most once per item.
        // The step is read `FOR SHARE`, so it cannot go while the child is written.
        match (new.parent_run_id, new.parent_step_id) {
            (None, None) => {}
            (Some(parent), Some(step)) => {
                let row = sqlx::query!(
                    r#"SELECT run_id AS "run_id: RunId",
                              role   AS "role: StepRole"
                         FROM run_step WHERE id = $1 FOR SHARE"#,
                    step.as_uuid(),
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx)?
                .ok_or_else(|| {
                    StoreError::Constraint(references_no_row(
                        "run.parent_step_id",
                        step,
                        "run_step",
                    ))
                })?;
                if row.run_id != parent {
                    return Err(StoreError::Constraint(child_run_step_elsewhere(
                        step, parent,
                    )));
                }
                if row.role != StepRole::Subgraph {
                    return Err(StoreError::Constraint(child_run_not_subgraph(step)));
                }
                let exists = sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM run WHERE parent_step_id = $1 AND item_id = $2)
                           AS "exists!""#,
                    step.as_uuid(),
                    new.item_id.as_uuid(),
                )
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx)?;
                if exists {
                    return Err(StoreError::Constraint(child_run_exists(step, new.item_id)));
                }
            }
            _ => return Err(StoreError::Constraint(child_run_half_linked())),
        }

        // MOD-12 D7, H-6: a run joins only an open batch. `FOR SHARE` conflicts with
        // `close_batch`'s UPDATE, so a pause and an admission serialise on the batch row and a run
        // never joins a batch that has already closed. The lock order here is item, then batch;
        // `close_batch` locks batch, then the batch's `queued` runs, and no item since MOD-144, so
        // the two never wait on each other in opposite orders.
        if let Some(batch) = new.batch_id {
            let open = sqlx::query_scalar!(
                r#"SELECT closed_at IS NULL AS "open!" FROM queue_batch WHERE id = $1 FOR SHARE"#,
                batch.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "queue_batch",
                id: batch.to_string(),
            })?;
            if !open {
                return Err(StoreError::Constraint(batch_is_closed(batch)));
            }
        }

        let run = sqlx::query_as!(
            Run,
            r#"
            INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id,
                             executing_box_id, graph_snapshot, started_by, queued_at, repo_scope,
                             batch_id, workspace_id, target_id, target_source, parent_run_id,
                             parent_step_id)
            VALUES ($1, $2, $3, 'graph', $4, 'queued', $5, $14, $6, $7, $8, $9::uuid[], $10, $11,
                    $12, $13, $15, $16)
            RETURNING id               AS "id: RunId",
                      project_id       AS "project_id: ProjectId",
                      item_id          AS "item_id: ItemId",
                      workspace_id     AS "workspace_id: WorkspaceId",
                      kind             AS "kind: RunKind",
                      mode             AS "mode: RunMode",
                      status           AS "status: RunStatus",
                      target_box_id    AS "target_box_id: BoxId",
                      target_id        AS "target_id: TargetId",
                      target_source    AS "target_source: TargetSource",
                      executing_box_id AS "executing_box_id: BoxId",
                      graph_snapshot,
                      started_by       AS "started_by: UserId",
                      queued_at,
                      started_at,
                      finished_at,
                      failure,
                      repo_scope       AS "repo_scope: Vec<RepoId>",
                      lease_box_id     AS "lease_box_id: BoxId",
                      lease_expires_at,
                      updated_at,
                      parent_run_id    AS "parent_run_id: RunId",
                      parent_step_id   AS "parent_step_id: StepId"
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.item_id.as_uuid(),
            new.mode.as_str(),
            new.target_box_id.as_uuid(),
            snapshot,
            new.started_by.as_uuid(),
            new.queued_at,
            &scope,
            new.batch_id.map(BatchId::as_uuid),
            workspace_id.map(WorkspaceId::as_uuid),
            new.target.map(|t| t.target.as_uuid()),
            new.target.map(|t| t.source.as_str()),
            // MOD-130 M3 P6: the driving box; a phantom one is the column's foreign key.
            new.executing_box_id.map(BoxId::as_uuid),
            new.parent_run_id.map(RunId::as_uuid),
            new.parent_step_id.map(StepId::as_uuid),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| create_run_refused(err, &new))?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(run)
    }

    /// ANA-2 §4.7's admission, one transaction with the box row locked for its whole length.
    ///
    /// The lease's expiry is `clock_timestamp()` plus the TTL, in the statement that admits the
    /// run, so no process's clock enters a lease (MOD-40 plan D10); `started_at` and a
    /// `MissingTags` `finished_at` are the caller's `at` (blueprint B25). The product
    /// `$5 * interval '1 microsecond'` keeps the span in the interval's time field, so the sum is
    /// absolute in any session `TimeZone` (P-13).
    ///
    /// `SELECT ... FOR UPDATE` on `box` is the critical section (§4.7, `docs/ANA-2.md:1094`): the
    /// slot count and the overlap check are read-then-write decisions, and without the lock two
    /// claimers can both read "one slot free" and both take it. The Postgres-only pin is
    /// `pg_criteria.rs::admission_is_serialised_by_the_box_row_lock`.
    ///
    /// **Two predicates over two sets**, which §4.7 draws apart on purpose. The slot count is
    /// `status = 'running'` alone — "an `awaiting_approval` run consumes no compute and must not
    /// hold a slot" (`docs/ANA-2.md:1110`) — while the overlap predicate ranges over the
    /// non-terminal set, `awaiting_approval` included, because a parked run still owns its trees
    /// and its unmerged branch (invariant 6). A `queued` run is in neither, excluded by its
    /// status: it may already name its driver in `executing_box_id` (MOD-130 M3 D8).
    ///
    /// The overlap check reads the live rows that share a repo (`repo_scope && $2`) in
    /// `(queued_at, id)` order and decides §4.7's rules L, I, P in Rust with the predicate
    /// `MemStore` shares, each side's scope decoded from its `graph_snapshot` by `scope_of`
    /// (plan D80, D111). An empty `repo_scope` intersects nothing — `'{}' && anything` is false
    /// — so a run that declared no scope is never refused for overlap (hazard H-10).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL outside [`lease_ttl_micros`]'s range, before the
    /// transaction opens. [`StoreError::NotFound`] `{ entity: "run" }` or `{ entity: "box" }`, the
    /// run looked up first. Every refusal that is not an error is an `Ok` [`Claim`] other than
    /// [`Claim::Admitted`], with nothing written ([`Claim::WorkspaceStopped`], MOD-125 D5, decided
    /// right after `NotClaimable` under a `FOR SHARE` on the `workspace_stop` row, included),
    /// except [`Claim::MissingTags`]: the run is failed
    /// and its item blocked in this same transaction, which is then committed (MOD-7 milestone 3,
    /// D80). The run row and the claiming box's row are both locked `FOR UPDATE`, and the run's
    /// target box row, the box whose tags are read, `FOR SHARE` when it is another box (MOD-130
    /// M3, P4, fact-check C24: the driver first, then its child), all before the tag read, so a
    /// concurrent `record_box_probe` or `edit_box` of either box waits for the decision and the
    /// check cannot race a re-probe.
    ///
    /// The item row is **not** locked. A concurrent `update_item` of `required_tags` is ordered
    /// after the claim: the claim decides on the tags it read, the same end state `MemStore`
    /// reaches when the edit lands just after it. No lock, because `create_run` locks the item
    /// and then the boxes (through the foreign keys of `run.target_box_id` and
    /// `run.executing_box_id`); an item lock taken here after the box locks would take them in
    /// the opposite order and could deadlock.
    async fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        let ttl = lease_ttl_micros(ttl)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let claimed = sqlx::query!(
            r#"
            SELECT status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   executing_box_id AS "executing_box_id: BoxId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   repo_scope     AS "repo_scope: Vec<RepoId>",
                   graph_snapshot,
                   parent_run_id  AS "parent_run_id: RunId"
              FROM run WHERE id = $1 FOR UPDATE
            "#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;

        let settings = sqlx::query_scalar!(
            "SELECT settings FROM box WHERE id = $1 FOR UPDATE",
            box_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "box",
            id: box_id.to_string(),
        })?;

        // MOD-130 M3 (D8, P4): the driver claims, `COALESCE(executing_box_id, target_box_id)`.
        if claimed.status != RunStatus::Queued
            || claimed.executing_box_id.unwrap_or(claimed.target_box_id) != box_id
        {
            return Ok(Claim::NotClaimable);
        }

        // MOD-130 M3 (P4, fact-check C24): the box the work runs on is read `FOR SHARE` when it is
        // not the claiming box, after the claiming box (parent before child for a container run)
        // and before the tag read, so its re-probe or tag edit waits for this decision. A local
        // run takes no extra lock. No box writer locks a child row before its parent's.
        if claimed.target_box_id != box_id {
            sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM box WHERE id = $1 FOR SHARE"#,
                claimed.target_box_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: claimed.target_box_id.to_string(),
            })?;
        }

        // MOD-125 D5: run, then box (and the target box, above), then the stop row.
        // resume_workspace locks only workspace_stop; stop_workspace also takes FOR KEY SHARE on
        // workspace and app_user through its foreign keys, neither of which a claim locks;
        // delete_workspace locks run rows before the stop row, the claim's own order. So no cycle.
        // FOR SHARE makes a racing resume (DELETE) or escalation wait for this decision; a stop
        // inserted after this read is ordered after the claim, and M2's executor stops the run it
        // admitted. The early return drops `tx`, which rolls back.
        if let Some(workspace) = claimed.workspace_id {
            let stopped = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM workspace_stop WHERE workspace_id = $1 FOR SHARE"#,
                workspace.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .is_some();
            if stopped {
                return Ok(Claim::WorkspaceStopped { workspace });
            }
        }

        // R-ORCH-10 at claim (MOD-7 milestone 3, D80, D81): inside the admission transaction,
        // after claimability and before the slot and the overlap. The shipped read's form
        // (`pg/read.rs`'s `missing_tags`), joined through the run; a chat run joins no item and is
        // never refused. The tags are the run's target box's, the box the work runs on, not the
        // driver's (MOD-130 M3, D9, P4).
        let missing = sqlx::query_scalar!(
            r#"
            SELECT DISTINCT t COLLATE "C" AS "tag!"
              FROM run r
              JOIN item i ON i.id = r.item_id
              JOIN box b ON b.id = r.target_box_id
             CROSS JOIN UNNEST(i.required_tags) t
             WHERE r.id = $1
               AND t <> ALL (b.probed_tags || b.declared_tags)
             ORDER BY 1
            "#,
            run.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !missing.is_empty() {
            sqlx::query!(
                "UPDATE run \
                    SET status      = 'failed', \
                        failure     = $2, \
                        finished_at = COALESCE(finished_at, $3) \
                  WHERE id = $1 AND status = 'queued'",
                run.as_uuid(),
                missing_tags_failure(&missing),
                at,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            // A stale item status is not a refusal: an item no longer `open` (blocked by hand) is
            // left as it is (MOD-144: `open → blocked`, the run's `failed` is its own).
            sqlx::query!(
                "UPDATE item SET status = 'blocked' \
                  WHERE id = (SELECT item_id FROM run WHERE id = $1) AND status = 'open'",
                run.as_uuid(),
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(Claim::MissingTags { missing });
        }

        if let Some(full) = slot_full(&mut tx, box_id, settings).await? {
            return Ok(full);
        }

        let scope: Vec<Uuid> = claimed
            .repo_scope
            .iter()
            .copied()
            .map(RepoId::as_uuid)
            .collect();
        // The live rows sharing a repo with the claim, in `(queued_at, id)` order, read while the
        // box row is still locked; §4.7's rules are decided here in Rust by the one predicate both
        // stores share (plan D80, D111). A scope-less snapshot reads conservatively.
        let live = sqlx::query!(
            r#"
            SELECT id AS "id: RunId", graph_snapshot, repo_scope AS "repo_scope: Vec<RepoId>"
              FROM run
             WHERE executing_box_id = $1 AND status IN ('running','awaiting_approval','stopped','waiting')
               AND repo_scope && $2::uuid[]
             ORDER BY queued_at, id
            "#,
            box_id.as_uuid(),
            &scope,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let mine = scope_of(
            claimed.graph_snapshot.as_ref().unwrap_or(&Value::Null),
            &claimed.repo_scope,
        );
        // MOD-143 S9: a waiting parent never refuses its own child.
        if let Some(verdict) = live
            .iter()
            .filter(|row| Some(row.id) != claimed.parent_run_id)
            .find_map(|row| {
                let theirs = scope_of(
                    row.graph_snapshot.as_ref().unwrap_or(&Value::Null),
                    &row.repo_scope,
                );
                overlaps(&mine, &theirs).map(|rule| Claim::Overlaps { with: row.id, rule })
            })
        {
            return Ok(verdict);
        }

        sqlx::query!(
            "UPDATE run \
                SET status           = 'running', \
                    executing_box_id = $2, \
                    started_at       = COALESCE(started_at, $4), \
                    lease_box_id     = $2, \
                    lease_owner      = $3, \
                    lease_expires_at = clock_timestamp() + $5::bigint * interval '1 microsecond' \
              WHERE id = $1 AND status = 'queued'",
            run.as_uuid(),
            box_id.as_uuid(),
            owner,
            at,
            ttl,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // MOD-144: the item is not written; its `running` is the run's.
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Claim::Admitted)
    }

    /// ANA-2 §4.9's heartbeat: a compare-and-set on `lease_owner`, not on the expiry.
    ///
    /// Zero rows is the abandon signal, and it is `Ok(false)` rather than an error — the caller is
    /// meant to stop working, not to crash. `lease_owner` is not a [`Run`] field (blueprint F-S),
    /// so this answer is the only way ownership is observable. The new expiry is
    /// `clock_timestamp()` plus the TTL (MOD-40 plan D10).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read.
    /// [`StoreError::NotFound`] `{ entity: "run" }` when there is no such run at all, told apart
    /// from "not ours" by the one follow-up read [`WriteStore::transition`] has always used.
    async fn refresh_lease(&self, run: RunId, owner: Uuid, ttl: TimeDelta) -> Result<bool> {
        let ttl = lease_ttl_micros(ttl)?;
        let moved = sqlx::query!(
            "UPDATE run \
                SET lease_expires_at = clock_timestamp() + $3::bigint * interval '1 microsecond' \
              WHERE id = $1 AND lease_owner = $2",
            run.as_uuid(),
            owner,
            ttl,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run WHERE id = $1", run.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            })
        }
    }

    /// ANA-2 §4.9's sweep: every `running` **graph** run on the box whose lease is `NULL` or
    /// expired by `clock_timestamp()`, and is not already `owner`'s (plan D88), becomes `owner`'s,
    /// in one transaction, its lease `clock_timestamp()` plus the TTL (MOD-40 plan D10).
    ///
    /// A chat run (`kind = 'chat'`, `running` with no lease, `start_chat_run`) is never the
    /// sweep's: the engine cannot recover it, and leasing it fenced the chat's own unleased writes
    /// until `unrecovered` gave it back (MOD-24 D3b).
    ///
    /// MOD-125 D6: a candidate whose workspace has a `workspace_stop` row is **settled, not
    /// adopted**: `running -> stopped` with its running steps, the lease released as
    /// [`WriteStore::release_lease`] releases it, and left out of the answer (blueprint F5, as
    /// amended by review round R1):
    ///
    /// 1. the candidates are locked in `(queued_at, id)` order, `FOR UPDATE SKIP LOCKED`;
    /// 2. the stop rows of their workspaces are read `FOR SHARE` (the decision `claim_run` makes);
    /// 3. only when a candidate's workspace is stopped, its running steps are read twice: once
    ///    plainly, then locked `FOR NO KEY UPDATE SKIP LOCKED`. A stopped candidate whose every
    ///    running step the second read locked is settled; one with a running step the first read
    ///    saw and the second skipped (another transaction holds it) is **deferred** to a later
    ///    sweep, neither settled nor adopted
    ///    (`pg_criteria.rs::adopt_runs_defers_a_stopped_run_whose_step_is_held`); every other
    ///    candidate is adopted. One `SKIP LOCKED` read alone cannot tell a held step from no step,
    ///    and would settle a run whose step another transaction is writing;
    /// 4. the settlement writes the steps, then the runs;
    /// 5. the adoption is today's update, over the adopted ids.
    ///
    /// Every lock this sweep takes on `run` and `run_step` is `SKIP LOCKED` (blueprint A-5), and
    /// every `UPDATE` touches only rows it already holds, so the sweep never waits on a run or step
    /// lock: two concurrent sweeps cannot deadlock, a row one sweep holds is simply not the
    /// other's, no sweep waits on a stalled former owner, and MOD-77's step → run order is
    /// irrelevant here. The only waiting lock is `FOR SHARE` on `workspace_stop`, taken while the
    /// sweep holds run locks but no step lock. Its writers hold the row lock briefly and wait on
    /// nothing else while holding it: `resume_workspace` is one autocommit `DELETE`;
    /// `stop_workspace` holds it from its upsert through at most one read-back `SELECT` and the
    /// `COMMIT`; `delete_workspace`'s cascade reaches it last, right before its `COMMIT`.
    ///
    /// `RETURNING` cannot carry an `ORDER BY`, so the adoption is a CTE and the ordering is the
    /// `SELECT` over it — `queued_at`, as the contract says. A box that does not exist matches
    /// nothing and adopts nothing, which is an empty vector rather than a refusal.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read; otherwise the
    /// backend's own failures only.
    async fn adopt_runs(&self, box_id: BoxId, owner: Uuid, ttl: TimeDelta) -> Result<Vec<Run>> {
        let ttl = lease_ttl_micros(ttl)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        // 1. The candidates: today's predicate and order.
        let candidates = sqlx::query!(
            r#"
            SELECT id           AS "id: RunId",
                   workspace_id AS "workspace_id: WorkspaceId"
              FROM run
             WHERE executing_box_id = $1
               AND status = 'running'
               AND kind = 'graph'
               AND (lease_expires_at IS NULL OR lease_expires_at <= clock_timestamp())
               AND lease_owner IS DISTINCT FROM $2
             ORDER BY queued_at, id
               FOR UPDATE SKIP LOCKED
            "#,
            box_id.as_uuid(),
            owner,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // 2. The stops held, for the candidates' workspaces.
        let workspaces: Vec<Uuid> = candidates
            .iter()
            .filter_map(|row| row.workspace_id.map(|id| id.as_uuid()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let stopped: BTreeSet<Uuid> = if workspaces.is_empty() {
            BTreeSet::new()
        } else {
            sqlx::query_scalar!(
                r#"
                SELECT workspace_id AS "workspace_id: WorkspaceId"
                  FROM workspace_stop WHERE workspace_id = ANY($1::uuid[]) FOR SHARE
                "#,
                &workspaces,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .into_iter()
            .map(|id| id.as_uuid())
            .collect()
        };

        let mut stopping: Vec<Uuid> = Vec::new();
        let mut adopt: Vec<Uuid> = Vec::new();
        for row in &candidates {
            if row
                .workspace_id
                .is_some_and(|id| stopped.contains(&id.as_uuid()))
            {
                stopping.push(row.id.as_uuid());
            } else {
                adopt.push(row.id.as_uuid());
            }
        }

        if !stopping.is_empty() {
            // 3. The stopped candidates' running steps, read under the run locks: (a) every one
            // plainly, then (b) the ones no other transaction holds, locked. A step (a) saw and
            // (b) skipped is held elsewhere, and defers its run.
            let running = sqlx::query!(
                r#"
                SELECT id     AS "id: StepId",
                       run_id AS "run_id: RunId"
                  FROM run_step WHERE run_id = ANY($1::uuid[]) AND status = 'running'
                "#,
                &stopping,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            let held: BTreeSet<Uuid> = sqlx::query_scalar!(
                r#"
                SELECT id AS "id: StepId"
                  FROM run_step WHERE run_id = ANY($1::uuid[]) AND status = 'running'
                 ORDER BY run_id, id
                   FOR NO KEY UPDATE SKIP LOCKED
                "#,
                &stopping,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .into_iter()
            .map(|step| step.as_uuid())
            .collect();
            let deferred: BTreeSet<Uuid> = running
                .iter()
                .filter(|step| !held.contains(&step.id.as_uuid()))
                .map(|step| step.run_id.as_uuid())
                .collect();
            for run in &deferred {
                tracing::debug!(
                    run = %run,
                    "a stopped workspace's run is deferred: a step is locked"
                );
            }
            let settle: Vec<Uuid> = stopping
                .into_iter()
                .filter(|run| !deferred.contains(run))
                .collect();
            let steps: Vec<Uuid> = running
                .iter()
                .filter(|step| settle.contains(&step.run_id.as_uuid()))
                .map(|step| step.id.as_uuid())
                .collect();

            // 4. Settle: the steps, then the runs.
            if !steps.is_empty() {
                sqlx::query!(
                    "UPDATE run_step SET status = 'stopped' WHERE id = ANY($1::uuid[]) AND status = 'running'",
                    &steps,
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            }
            if !settle.is_empty() {
                sqlx::query!(
                    "UPDATE run SET status = 'stopped', lease_owner = NULL, lease_expires_at = clock_timestamp() \
                      WHERE id = ANY($1::uuid[]) AND status = 'running'",
                    &settle,
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            }
        }

        // 5. Adopt.
        let adopted = if adopt.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as!(
                Run,
                r#"
                WITH swept AS (
                    UPDATE run r
                       SET lease_owner      = $2,
                           lease_box_id     = $1,
                           lease_expires_at = clock_timestamp() + $3::bigint * interval '1 microsecond'
                     WHERE r.id = ANY($4::uuid[])
                 RETURNING r.*
                )
                SELECT id               AS "id: RunId",
                       project_id       AS "project_id: ProjectId",
                       item_id          AS "item_id: ItemId",
                       workspace_id     AS "workspace_id: WorkspaceId",
                       kind             AS "kind: RunKind",
                       mode             AS "mode: RunMode",
                       status           AS "status: RunStatus",
                       target_box_id    AS "target_box_id: BoxId",
                       target_id        AS "target_id: TargetId",
                       target_source    AS "target_source: TargetSource",
                       executing_box_id AS "executing_box_id: BoxId",
                       graph_snapshot,
                       started_by       AS "started_by: UserId",
                       queued_at,
                       started_at,
                       finished_at,
                       failure,
                       repo_scope       AS "repo_scope: Vec<RepoId>",
                       lease_box_id     AS "lease_box_id: BoxId",
                       lease_expires_at,
                       updated_at,
                       parent_run_id    AS "parent_run_id: RunId",
                       parent_step_id   AS "parent_step_id: StepId"
                  FROM swept
                 ORDER BY queued_at, id
                "#,
                box_id.as_uuid(),
                owner,
                ttl,
                &adopt,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?
        };

        // 6. Commit.
        tx.commit().await.map_err(map_sqlx)?;
        Ok(adopted)
    }

    /// Plan D87: the lease of a run that is ours or free, in one compare-and-set `UPDATE`.
    ///
    /// Expiry is judged, and the new one stamped, by `clock_timestamp()` (MOD-40 plan D10). Under
    /// READ COMMITTED a take that waits on another's row lock re-evaluates its `WHERE` against the
    /// committed row, and `clock_timestamp()` is volatile, so the re-check reads the clock after
    /// the wait (`pg_criteria.rs::two_takes_of_one_released_lease_admit_one`).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read.
    /// [`StoreError::NotFound`] `{ entity: "run" }` when there is no such run at all, told apart
    /// from "not takeable" by the follow-up read [`WriteStore::refresh_lease`] uses.
    async fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        let ttl = lease_ttl_micros(ttl)?;
        let moved = sqlx::query!(
            "UPDATE run \
                SET lease_owner      = $3, \
                    lease_box_id     = $2, \
                    lease_expires_at = clock_timestamp() + $4::bigint * interval '1 microsecond' \
              WHERE id = $1 \
                AND status IN ('running','awaiting_approval') \
                AND executing_box_id = $2 \
                AND (lease_owner = $3 OR lease_owner IS NULL \
                     OR lease_expires_at IS NULL OR lease_expires_at <= clock_timestamp())",
            run.as_uuid(),
            box_id.as_uuid(),
            owner,
            ttl,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run WHERE id = $1", run.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            })
        }
    }

    /// Plan D139: gives a lease back, in one compare-and-set `UPDATE` that clears the owner.
    ///
    /// Clearing `lease_owner` is what lets this process's own sweep adopt the run (plan D88 skips
    /// only a row whose owner is the sweeper). A heartbeat `UPDATE` that commits after this one
    /// filters on `lease_owner = $2` and so matches no row. The expiry is `clock_timestamp()`, so
    /// the lease reads as lapsed at once by every process's comparison (MOD-40 plan D10).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }` when there is no such run at all, told apart
    /// from "not ours" by the follow-up read [`WriteStore::refresh_lease`] uses.
    async fn release_lease(&self, run: RunId, owner: Uuid) -> Result<bool> {
        let moved = sqlx::query!(
            "UPDATE run SET lease_owner = NULL, lease_expires_at = clock_timestamp() \
              WHERE id = $1 AND lease_owner = $2",
            run.as_uuid(),
            owner,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run WHERE id = $1", run.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            })
        }
    }

    /// MOD-125 D4: the upsert on `workspace_stop`'s key that only escalates `graceful -> forced`,
    /// in one transaction.
    ///
    /// The workspace and the user are read first, explicitly: the no-op conflict path writes no
    /// row and so takes no foreign-key check, and without the user read an unknown `by` over a
    /// stored row would be answered `Ok` here and `Constraint` by `MemStore`. `ON CONFLICT DO
    /// UPDATE ... WHERE` returns no row when its `WHERE` is false, so the stored row is then read
    /// back; the conflict locked it, so the read sees what the upsert decided on.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "workspace" }`; [`StoreError::Constraint`] for an
    /// unknown user.
    async fn stop_workspace(
        &self,
        workspace: WorkspaceId,
        mode: StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<WorkspaceStop> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let known = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM workspace WHERE id = $1"#,
            workspace.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .is_some();
        if !known {
            return Err(StoreError::NotFound {
                entity: "workspace",
                id: workspace.to_string(),
            });
        }
        let user = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM app_user WHERE id = $1"#,
            by.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .is_some();
        if !user {
            return Err(StoreError::Constraint(references_no_row(
                "workspace_stop.requested_by",
                by,
                "app_user",
            )));
        }

        let written = sqlx::query_as!(
            WorkspaceStop,
            r#"
            INSERT INTO workspace_stop AS ws (workspace_id, mode, requested_by, requested_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (workspace_id) DO UPDATE
               SET mode         = 'forced',
                   requested_by = EXCLUDED.requested_by,
                   requested_at = EXCLUDED.requested_at
             WHERE ws.mode = 'graceful' AND EXCLUDED.mode = 'forced'
            RETURNING workspace_id AS "workspace_id: WorkspaceId",
                      mode         AS "mode: StopMode",
                      requested_by AS "requested_by: UserId",
                      requested_at
            "#,
            workspace.as_uuid(),
            mode.as_str(),
            by.as_uuid(),
            at,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let stored = match written {
            Some(row) => row,
            None => sqlx::query_as!(
                WorkspaceStop,
                r#"
                    SELECT workspace_id AS "workspace_id: WorkspaceId",
                           mode         AS "mode: StopMode",
                           requested_by AS "requested_by: UserId",
                           requested_at
                      FROM workspace_stop WHERE workspace_id = $1
                    "#,
                workspace.as_uuid(),
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?,
        };
        tx.commit().await.map_err(map_sqlx)?;
        Ok(stored)
    }

    /// MOD-125 D4: the workspace's stop record, read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn workspace_stop(&self, workspace: WorkspaceId) -> Result<Option<WorkspaceStop>> {
        sqlx::query_as!(
            WorkspaceStop,
            r#"
            SELECT workspace_id AS "workspace_id: WorkspaceId",
                   mode         AS "mode: StopMode",
                   requested_by AS "requested_by: UserId",
                   requested_at
              FROM workspace_stop WHERE workspace_id = $1
            "#,
            workspace.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-125 M4 D4: the workspace's runs that are not terminal, whole rows as
    /// [`ReadStore::run`](htui_core::store::ReadStore::run) reads them, in `(queued_at, id)` order,
    /// served by `idx_run_workspace_status` (`0019_stop_runs.sql`). Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn workspace_live_runs(&self, workspace: WorkspaceId) -> Result<Vec<Run>> {
        sqlx::query_as!(
            Run,
            r#"
            SELECT id               AS "id: RunId",
                   project_id       AS "project_id: ProjectId",
                   item_id          AS "item_id: ItemId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   kind             AS "kind: RunKind",
                   mode             AS "mode: RunMode",
                   status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   target_id        AS "target_id: TargetId",
                   target_source    AS "target_source: TargetSource",
                   executing_box_id AS "executing_box_id: BoxId",
                   graph_snapshot,
                   started_by       AS "started_by: UserId",
                   queued_at,
                   started_at,
                   finished_at,
                   failure,
                   repo_scope       AS "repo_scope: Vec<RepoId>",
                   lease_box_id     AS "lease_box_id: BoxId",
                   lease_expires_at,
                   updated_at,
                   parent_run_id    AS "parent_run_id: RunId",
                   parent_step_id   AS "parent_step_id: StepId"
              FROM run
             WHERE workspace_id = $1
               AND status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting')
             ORDER BY queued_at, id
            "#,
            workspace.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-116 M1 D3: one query on the pool, every `workspace` row `LEFT JOIN`ed to its unfinished
    /// runs (served by `idx_run_workspace_status`, `0019_stop_runs.sql`, or one scan of `run`) and
    /// its `workspace_stop` row (its primary key, so `s.*` depends on the `GROUP BY`). A stop is read
    /// only when its three columns are all present.
    ///
    /// # Errors
    ///
    /// The backend's own failures; [`StoreError::Backend`] for a count past `u32::MAX`.
    async fn workspace_run_counts(&self) -> Result<Vec<WorkspaceRunCounts>> {
        let rows = sqlx::query!(
            r#"
            SELECT w.id AS "workspace_id!: WorkspaceId",
                   COUNT(r.id) FILTER (WHERE r.status = 'queued')            AS "queued!",
                   COUNT(r.id) FILTER (WHERE r.status = 'running')           AS "running!",
                   COUNT(r.id) FILTER (WHERE r.status = 'awaiting_approval') AS "awaiting_approval!",
                   COUNT(r.id) FILTER (WHERE r.status = 'stopped')           AS "stopped!",
                   COUNT(r.id) FILTER (WHERE r.status = 'waiting')           AS "waiting!",
                   s.mode         AS "mode?: StopMode",
                   s.requested_by AS "requested_by?: UserId",
                   s.requested_at AS "requested_at?"
              FROM workspace w
              LEFT JOIN run r ON r.workspace_id = w.id
                             AND r.status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting')
              LEFT JOIN workspace_stop s ON s.workspace_id = w.id
             GROUP BY w.id, s.workspace_id
             ORDER BY w.id
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        let count = |value: i64, status: &str| {
            u32::try_from(value).map_err(|_| {
                StoreError::Backend(format!(
                    "workspace_run_counts: {value} {status} runs do not fit a u32"
                ))
            })
        };
        rows.into_iter()
            .map(|row| {
                let stop = match (row.mode, row.requested_by, row.requested_at) {
                    (Some(mode), Some(requested_by), Some(requested_at)) => Some(WorkspaceStop {
                        workspace_id: row.workspace_id,
                        mode,
                        requested_by,
                        requested_at,
                    }),
                    _ => None,
                };
                Ok(WorkspaceRunCounts {
                    workspace_id: row.workspace_id,
                    queued: count(row.queued, "queued")?,
                    running: count(row.running, "running")?,
                    awaiting_approval: count(row.awaiting_approval, "awaiting_approval")?,
                    stopped: count(row.stopped, "stopped")?,
                    waiting: count(row.waiting, "waiting")?,
                    stop,
                })
            })
            .collect()
    }

    /// MOD-125 D4: one `DELETE`; zero rows are told apart from an unknown workspace by one
    /// follow-up read, as [`WriteStore::refresh_lease`] tells its zero rows apart.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "workspace" }`.
    async fn resume_workspace(&self, workspace: WorkspaceId) -> Result<bool> {
        let deleted = sqlx::query!(
            "DELETE FROM workspace_stop WHERE workspace_id = $1",
            workspace.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if deleted == 1 {
            return Ok(true);
        }
        let exists = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM workspace WHERE id = $1"#,
            workspace.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .is_some();
        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "workspace",
                id: workspace.to_string(),
            })
        }
    }

    /// MOD-125 D7: the compare-and-set `running -> stopped`, in one transaction that locks the
    /// run's `running` steps **before** the run (MOD-77 D1's step → run order, which `park_step`
    /// and `upsert_step_tree` take; the reverse could deadlock against them,
    /// `pg_criteria.rs::stop_run_takes_the_steps_first`).
    ///
    /// The first read is unlocked and only decides the early exit (unknown run, not running, not
    /// ours), which takes no lock. The steps are then locked `FOR NO KEY UPDATE`, which waits,
    /// since the run is ours; the run is re-checked under its own lock, and a run that is no
    /// longer running or ours rolls back as `false`, and so does one with a pending cancel
    /// (MOD-125 M2 R1). The lease is released as [`WriteStore::release_lease`] releases it.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
    async fn stop_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        // MOD-125 M2 R1 (review M-1): pinned at `READ COMMITTED`, so the pending-cancel read
        // after the run's lock sees a `request_cancel` that committed while this waited on it.
        let mut tx = super::relay::begin_read_committed(&self.pool).await?;
        let seen = sqlx::query!(
            r#"SELECT status AS "status: RunStatus", lease_owner AS "lease_owner?" FROM run WHERE id = $1"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        if seen.status != RunStatus::Running || seen.lease_owner != Some(owner) {
            return Ok(false);
        }

        let steps = sqlx::query_scalar!(
            r#"SELECT id AS "id: StepId" FROM run_step WHERE run_id = $1 AND status = 'running' ORDER BY id FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let locked = sqlx::query!(
            r#"SELECT status AS "status: RunStatus", lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if locked.status != RunStatus::Running || locked.lease_owner != Some(owner) {
            return Ok(false);
        }
        // MOD-125 M2 R1 (review M-1): a pending cancel wins (D4). `request_cancel` share-locks
        // the run, so its row is either committed before the lock above was granted (and read
        // here) or written once this commits, on the stopped run (MOD-125 M3 D6).
        let cancel_pending = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM run_command
                               WHERE run_id = $1 AND kind = 'cancel' AND status = 'pending')
                      AS "pending!""#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if cancel_pending {
            return Ok(false);
        }

        let steps: Vec<Uuid> = steps.into_iter().map(|id| id.as_uuid()).collect();
        sqlx::query!(
            "UPDATE run_step SET status = 'stopped' WHERE id = ANY($1::uuid[]) AND status = 'running'",
            &steps,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        sqlx::query!(
            "UPDATE run SET status = 'stopped', lease_owner = NULL, lease_expires_at = clock_timestamp() WHERE id = $1",
            run.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// MOD-125 M3 D1: the box's stopped runs with no `workspace_stop` row for their workspace;
    /// `NOT EXISTS` over a `NULL` workspace matches nothing, so a run without one is listed.
    /// Served by `idx_run_stopped_box` (`0037_stopped_run_index.sql`, M4), partial on this read's
    /// `status = 'stopped'` and keyed on `executing_box_id`. Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn pending_resumes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        sqlx::query_scalar!(
            r#"
            SELECT r.id AS "id: RunId"
              FROM run r
             WHERE r.status = 'stopped' AND r.executing_box_id = $1
               AND NOT EXISTS (SELECT 1 FROM workspace_stop ws
                                WHERE ws.workspace_id = r.workspace_id)
             ORDER BY r.queued_at, r.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-125 M3 D2: the compare-and-set `stopped -> running` that takes the lease, in one
    /// `READ COMMITTED` transaction in `claim_run`'s order: the run `FOR NO KEY UPDATE` (status and
    /// box), then the stop row `FOR SHARE`, so a racing `resume_workspace` (`DELETE`) or
    /// escalation waits for this decision and a stop inserted after the read is ordered after the
    /// resume (the run is then `running` under `owner`'s lease, and `pending_stops` lists it);
    /// then the pending-cancel read, which sees a `request_cancel` that committed while this
    /// waited on the run (its `FOR SHARE` of the run conflicts with this lock). No step moves.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read;
    /// [`StoreError::NotFound`] `{ entity: "run" }`, the first read.
    async fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<bool> {
        let ttl = lease_ttl_micros(ttl)?;
        let mut tx = super::relay::begin_read_committed(&self.pool).await?;
        let locked = sqlx::query!(
            r#"SELECT status           AS "status: RunStatus",
                      executing_box_id AS "executing_box_id: BoxId",
                      workspace_id     AS "workspace_id: WorkspaceId"
                 FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        // An early return drops `tx`, which rolls back: nothing was written.
        if locked.status != RunStatus::Stopped || locked.executing_box_id != Some(box_id) {
            return Ok(false);
        }
        if let Some(workspace) = locked.workspace_id {
            let stopped = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM workspace_stop WHERE workspace_id = $1 FOR SHARE"#,
                workspace.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .is_some();
            if stopped {
                return Ok(false);
            }
        }
        let cancel_pending = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM run_command
                               WHERE run_id = $1 AND kind = 'cancel' AND status = 'pending')
                      AS "pending!""#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if cancel_pending {
            return Ok(false);
        }
        sqlx::query!(
            "UPDATE run \
                SET status           = 'running', \
                    lease_owner      = $2, \
                    lease_box_id     = $3, \
                    lease_expires_at = clock_timestamp() + $4::bigint * interval '1 microsecond' \
              WHERE id = $1",
            run.as_uuid(),
            owner,
            box_id.as_uuid(),
            ttl,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// MOD-125 M3 D2, D6: the compare-and-set `stopped -> cancelled` in one `READ COMMITTED`
    /// transaction, in `stop_run`'s order: an unlocked read decides `NotFound` and the early exit;
    /// the run's unsettled steps are locked `FOR NO KEY UPDATE` before the run; the run is
    /// re-checked under its own lock (a racing `resume_run` that committed first is seen as
    /// `running`, and answers `false`); then the steps and the run move, the run's pending cancel
    /// is applied, its open windows close and its pending follow-ups are refused with
    /// [`FOLLOW_UP_RUN_CANCELLED`](htui_core::model::FOLLOW_UP_RUN_CANCELLED).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
    async fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        cancel_parked_run(&self.pool, run, RunStatus::Stopped, box_id, at).await
    }

    /// MOD-143 T3: the live `parent` links into `parent` (`close_out_checklist`'s join), each
    /// child projected as [`ReadStore::items`](htui_core::store::ReadStore::items) projects it
    /// (`lr` its latest non-cancelled graph run, `ll` that run's landing), by `item.id`. Read on
    /// the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn item_children(&self, parent: ItemId) -> Result<Vec<htui_core::model::ItemSummary>> {
        sqlx::query_as!(
            htui_core::model::ItemSummary,
            r#"
            SELECT i.id            AS "id: ItemId",
                   i.project_id    AS "project_id: ProjectId",
                   i.kind_id       AS "kind_id: htui_core::model::ItemKindId",
                   i.key           AS "key!",
                   i.key_prefix,
                   i.key_number,
                   i.title,
                   i.status        AS "status: htui_core::model::Status",
                   i.priority,
                   i.required_tags,
                   i.updated_at,
                   i.touched_paths,
                   lr.status       AS "latest_run_status?: htui_core::model::RunStatus",
                   ll.landing      AS "latest_run_landing?: htui_core::model::RunLanding"
              FROM item_link l
              JOIN item i ON i.id = l.from_item_id
              LEFT JOIN LATERAL (
                    SELECT r.id, r.status FROM run r
                     WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                     ORDER BY r.queued_at DESC, r.id DESC
                     LIMIT 1
                   ) lr ON true
              LEFT JOIN LATERAL (
                    SELECT CASE WHEN EXISTS (SELECT 1 FROM integration g
                                              WHERE g.run_id = lr.id AND g.state = 'refused')
                                THEN 'refused'
                                WHEN EXISTS (SELECT 1 FROM integration g
                                              WHERE g.run_id = lr.id
                                                AND g.state NOT IN ('landed', 'pr_merged'))
                                THEN 'pending' END AS landing
                   ) ll ON true
             WHERE l.to_item_id = $1 AND l.kind = 'parent' AND l.deleted_at IS NULL
             ORDER BY i.id
            "#,
            parent.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-143 T3: every run whose `parent_run_id` is `parent`, whole rows as
    /// [`ReadStore::run`](htui_core::store::ReadStore::run) reads them, in `(queued_at, id)`
    /// order, served by `idx_run_parent_run` (`0052_subgraph_nodes.sql`). Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn child_runs(&self, parent: RunId) -> Result<Vec<Run>> {
        sqlx::query_as!(
            Run,
            r#"
            SELECT id               AS "id: RunId",
                   project_id       AS "project_id: ProjectId",
                   item_id          AS "item_id: ItemId",
                   workspace_id     AS "workspace_id: WorkspaceId",
                   kind             AS "kind: RunKind",
                   mode             AS "mode: RunMode",
                   status           AS "status: RunStatus",
                   target_box_id    AS "target_box_id: BoxId",
                   target_id        AS "target_id: TargetId",
                   target_source    AS "target_source: TargetSource",
                   executing_box_id AS "executing_box_id: BoxId",
                   graph_snapshot,
                   started_by       AS "started_by: UserId",
                   queued_at,
                   started_at,
                   finished_at,
                   failure,
                   repo_scope       AS "repo_scope: Vec<RepoId>",
                   lease_box_id     AS "lease_box_id: BoxId",
                   lease_expires_at,
                   updated_at,
                   parent_run_id    AS "parent_run_id: RunId",
                   parent_step_id   AS "parent_step_id: StepId"
              FROM run
             WHERE parent_run_id = $1
             ORDER BY queued_at, id
            "#,
            parent.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-143 T3: the compare-and-set `running -> waiting` in one `READ COMMITTED` transaction.
    /// The run is locked `FOR NO KEY UPDATE` first (no step moves, so no step lock comes before
    /// it); `request_cancel` share-locks the run, so the pending-cancel read after the lock sees a
    /// cancel that committed while this waited (the cancel wins, as in `stop_run`). The lease is
    /// released as [`WriteStore::release_lease`] releases it.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
    async fn wait_run(&self, run: RunId, owner: Uuid) -> Result<bool> {
        let mut tx = super::relay::begin_read_committed(&self.pool).await?;
        let locked = sqlx::query!(
            r#"SELECT status AS "status: RunStatus", lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        // An early return drops `tx`, which rolls back: nothing was written.
        if locked.status != RunStatus::Running || locked.lease_owner != Some(owner) {
            return Ok(false);
        }
        let cancel_pending = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM run_command
                               WHERE run_id = $1 AND kind = 'cancel' AND status = 'pending')
                      AS "pending!""#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if cancel_pending {
            return Ok(false);
        }
        sqlx::query!(
            "UPDATE run SET status = 'waiting', lease_owner = NULL, lease_expires_at = clock_timestamp() WHERE id = $1",
            run.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// MOD-143 T3: the box's waiting runs with no live child and no `workspace_stop` row for
    /// their workspace (`NOT EXISTS` over a `NULL` workspace matches nothing, so a run without
    /// one passes), in `(queued_at, id)` order. Served by `idx_run_waiting_box`
    /// (`0052_subgraph_nodes.sql`), partial on `status = 'waiting'` and keyed on
    /// `executing_box_id`; the child probe by `idx_run_parent_run`. Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn pending_wakes(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        sqlx::query_scalar!(
            r#"
            SELECT r.id AS "id: RunId"
              FROM run r
             WHERE r.status = 'waiting' AND r.executing_box_id = $1
               AND NOT EXISTS (SELECT 1 FROM run c
                                WHERE c.parent_run_id = r.id
                                  AND c.status NOT IN ('done', 'failed', 'cancelled'))
               AND NOT EXISTS (SELECT 1 FROM workspace_stop ws
                                WHERE ws.workspace_id = r.workspace_id)
             ORDER BY r.queued_at, r.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-143 T3: the wake's admission in one `READ COMMITTED` transaction: the run `FOR NO KEY
    /// UPDATE`, then the box `FOR UPDATE` (as `claim_run` locks it, so two wakes, or a wake and a
    /// claim, of one box count its slots one after the other), then the claimability reads (the
    /// live-child probe and the pending cancel), then the stop row `FOR SHARE` (as `resume_run`),
    /// then `claim_run`'s slot rule. Only `Admitted` writes: `waiting -> running` with the lease
    /// as `take_lease` writes it.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read;
    /// [`StoreError::NotFound`] for an unknown run (`"run"`), then box (`"box"`).
    async fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> Result<Claim> {
        let ttl = lease_ttl_micros(ttl)?;
        let mut tx = super::relay::begin_read_committed(&self.pool).await?;
        let locked = sqlx::query!(
            r#"SELECT status           AS "status: RunStatus",
                      executing_box_id AS "executing_box_id: BoxId",
                      workspace_id     AS "workspace_id: WorkspaceId"
                 FROM run WHERE id = $1 FOR NO KEY UPDATE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        let settings = sqlx::query_scalar!(
            "SELECT settings FROM box WHERE id = $1 FOR UPDATE",
            box_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "box",
            id: box_id.to_string(),
        })?;
        // An early return drops `tx`, which rolls back: nothing was written.
        if locked.status != RunStatus::Waiting || locked.executing_box_id != Some(box_id) {
            return Ok(Claim::NotClaimable);
        }
        let blocked = sqlx::query!(
            r#"SELECT EXISTS (SELECT 1 FROM run
                               WHERE parent_run_id = $1
                                 AND status NOT IN ('done', 'failed', 'cancelled'))
                      AS "child_live!",
                      EXISTS (SELECT 1 FROM run_command
                               WHERE run_id = $1 AND kind = 'cancel' AND status = 'pending')
                      AS "cancel_pending!""#,
            run.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if blocked.child_live || blocked.cancel_pending {
            return Ok(Claim::NotClaimable);
        }
        if let Some(workspace) = locked.workspace_id {
            let stopped = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM workspace_stop WHERE workspace_id = $1 FOR SHARE"#,
                workspace.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .is_some();
            if stopped {
                return Ok(Claim::WorkspaceStopped { workspace });
            }
        }
        if let Some(full) = slot_full(&mut tx, box_id, settings).await? {
            return Ok(full);
        }
        sqlx::query!(
            "UPDATE run \
                SET status           = 'running', \
                    lease_owner      = $2, \
                    lease_box_id     = $3, \
                    lease_expires_at = clock_timestamp() + $4::bigint * interval '1 microsecond' \
              WHERE id = $1",
            run.as_uuid(),
            owner,
            box_id.as_uuid(),
            ttl,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Claim::Admitted)
    }

    /// MOD-143 T3: [`WriteStore::cancel_stopped_run`]'s body over `waiting` (`cancel_parked_run`).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`, read first.
    async fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        cancel_parked_run(&self.pool, run, RunStatus::Waiting, box_id, at).await
    }

    /// MOD-125 M2 D1: starts from `workspace_stop` (one row per stopped workspace) and joins
    /// `run` on `idx_run_workspace_status` (`0019_stop_runs.sql:37`); no index covers
    /// `lease_owner`, so the stop rows are the narrow side. Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn pending_stops(&self, owner: Uuid) -> Result<Vec<PendingStop>> {
        sqlx::query_as!(
            PendingStop,
            r#"
            SELECT r.id    AS "run: RunId",
                   ws.mode AS "mode: StopMode"
              FROM workspace_stop ws
              JOIN run r ON r.workspace_id = ws.workspace_id
             WHERE r.status = 'running' AND r.lease_owner = $1
             ORDER BY r.queued_at, r.id
            "#,
            owner,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// A `run_step` at `pending` with every settle column `NULL`; `fanout_index = -1` is the judge
    /// and is accepted, because no `CHECK` on that column exists or may be added (ANA-2 risk 12).
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] on an unknown run or agent (foreign key), a repeated `id`
    /// (primary key) or a repeated `(run_id, position, attempt, fanout_index)` — the table's own
    /// `UNIQUE`, which is why this writer has no guard of its own. A parent that is no step of the
    /// run (`(run_id, parent_step_id)`'s key, MOD-139 M1 F1) is refused in `MemStore`'s sentence
    /// through `parent_fk_refused`. [`run_step_refusal`] first,
    /// before any statement (MOD-139 blueprint P-7), so both stores refuse a part without its
    /// parent or key, a step that names itself as its parent (MOD-139 M1 R1; 0029's self-parent
    /// CHECK is the database's backstop), or a stage off its reserved positions, in one sentence.
    async fn create_step(&self, new: NewRunStep) -> Result<RunStep> {
        if let Some(refusal) = run_step_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let (parent, run) = (new.parent_step_id, new.run_id);
        sqlx::query_as!(
            RunStep,
            r#"
            INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name,
                                  agent_id, model, status, role, parent_step_id, node_key)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', $9, $10, $11)
            RETURNING id                  AS "id: StepId",
                      run_id              AS "run_id: RunId",
                      position,
                      attempt,
                      fanout_index,
                      phase_name,
                      agent_id            AS "agent_id: AgentId",
                      model,
                      status              AS "status: StepStatus",
                      gate_outcome        AS "gate_outcome: GateOutcome",
                      gate_note,
                      selected,
                      exit_code,
                      prompt_digest,
                      trim_record,
                      usage,
                      isolation_path,
                      started_at,
                      finished_at,
                      verify_outcome      AS "verify_outcome: VerifyOutcome",
                      verify_exit_code,
                      promoted_at,
                      branch,
                      role                AS "role: StepRole",
                      parent_step_id      AS "parent_step_id: StepId",
                      node_key,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.run_id.as_uuid(),
            new.position,
            new.attempt,
            new.fanout_index,
            new.phase_name,
            new.agent_id.map(AgentId::as_uuid),
            new.model,
            new.role.as_str(),
            new.parent_step_id.map(StepId::as_uuid),
            new.node_key,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|err| parent_fk_refused(err, parent, run))
    }

    /// §4.3's compare-and-set on `run.status`, in [`WriteStore::transition`]'s shape with §4.3's
    /// two stamps: `started_at` on the move to `running`, `finished_at` on a move to a terminal
    /// status, both `COALESCE`d so a second arrival never re-stamps.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`; [`StoreError::Constraint`] for a pair outside
    /// [`RunStatus::can_move_to`], refused before the `UPDATE` (plan D14/D15).
    async fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Err(refusal) = legal_move(from, to) {
            let exists = sqlx::query_scalar!("SELECT 1 FROM run WHERE id = $1", run.as_uuid())
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?
                .is_some();
            return refuse_illegal_move::<RunStatus, _>(exists, run, refusal);
        }

        let moved = sqlx::query!(
            "UPDATE run \
                SET status      = $3, \
                    started_at  = CASE WHEN $3 = 'running' \
                                       THEN COALESCE(started_at, $4) ELSE started_at END, \
                    finished_at = CASE WHEN $3 IN ('done','failed','cancelled') \
                                       THEN COALESCE(finished_at, $4) ELSE finished_at END \
              WHERE id = $1 AND status = $2",
            run.as_uuid(),
            from.as_str(),
            to.as_str(),
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run WHERE id = $1", run.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            })
        }
    }

    /// The `run_step` twin of [`transition_run`](WriteStore::transition_run). Its terminal set is
    /// the narrower one of [`StepStatus::is_terminal`]: `failed` is **not** in it, because a
    /// failed step can still be promoted to a gate (§4.8).
    ///
    /// `awaiting_approval -> awaiting_approval` is the one self-move §4.3 sanctions, and it goes
    /// through this compare-and-set unremarkably: the `WHERE` matches the row it is already on.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] for a pair
    /// outside [`StepStatus::can_move_to`], refused before the `UPDATE`.
    async fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Err(refusal) = legal_move(from, to) {
            let exists =
                sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(map_sqlx)?
                    .is_some();
            return refuse_illegal_move::<StepStatus, _>(exists, step, refusal);
        }

        let moved = sqlx::query!(
            "UPDATE run_step \
                SET status      = $3, \
                    started_at  = CASE WHEN $3 = 'running' \
                                       THEN COALESCE(started_at, $4) ELSE started_at END, \
                    finished_at = CASE WHEN $3 IN ('done','cancelled','superseded') \
                                       THEN COALESCE(finished_at, $4) ELSE finished_at END \
              WHERE id = $1 AND status = $2",
            step.as_uuid(),
            from.as_str(),
            to.as_str(),
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })
        }
    }

    /// The settle columns of [`StepOutcome`], and **never** `status`: a step's status is moved by
    /// [`transition_step`](WriteStore::transition_step), by the gate or by the fan-out, and a
    /// process that merely finished has not decided which of those it was.
    ///
    /// `usage` and `trim_record` are the two columns this writer does not own. The usage summer
    /// ([`set_step_usage`](PgStore::set_step_usage)) and the prompt assembler
    /// ([`set_step_prompt`](PgStore::set_step_prompt)) write them earlier in the step's life, so a
    /// `None` here means "leave what they wrote" - `COALESCE($3, usage)`, the same idiom
    /// `set_step_usage` uses for its digest. Every other field overwrites, `None` included:
    /// `verify_outcome` of a re-run that did not verify is genuinely absent.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when the step does not exist and
    /// [`StoreError::Fenced`] when it does and its run does not carry `fence`'s lease, told apart
    /// by `step_exists`' follow-up read on a miss (`interrupt_step`'s shape). `set_step_usage`'s
    /// locking CTE (MOD-40 blueprint B2, MOD-77 plan D2): the step, then its run.
    async fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> Result<()> {
        let updated = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 \
                    AND r.lease_owner IS NOT DISTINCT FROM $8 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step \
                SET exit_code        = $2, \
                    usage            = COALESCE($3, usage), \
                    trim_record      = COALESCE($4, trim_record), \
                    verify_outcome   = $5, \
                    verify_exit_code = $6, \
                    finished_at      = $7 \
               FROM locked \
              WHERE run_step.id = locked.id",
            step.as_uuid(),
            outcome.exit_code,
            outcome.usage,
            outcome.trim_record,
            outcome.verify_outcome.map(VerifyOutcome::as_str),
            outcome.verify_exit_code,
            outcome.finished_at,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if updated == 1 {
            return Ok(());
        }
        Err(Box::pin(fenced_or_missing(&self.pool, step)).await)
    }

    /// Plan D89: one compare-and-set `UPDATE`, `running -> failed` with the note.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when there is no such step, told apart
    /// from "not running" by `step_exists`' follow-up read.
    async fn interrupt_step(&self, step: StepId, note: &str, at: DateTime<Utc>) -> Result<bool> {
        let moved = sqlx::query!(
            "UPDATE run_step \
                SET status = 'failed', gate_note = $2, finished_at = COALESCE(finished_at, $3) \
              WHERE id = $1 AND status = 'running'",
            step.as_uuid(),
            note,
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }
        let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
        step_exists(&mut conn, step).await?;
        Ok(false)
    }

    /// `R-ORCH-2`'s four answers, a compare-and-set on `awaiting_approval` rather than on the
    /// caller's idea of the status: the gate is answered from a pane that may have been open a
    /// while, and a step that moved on in the meantime must say `Ok(false)`, not overwrite.
    ///
    /// The status each answer settles the step at is decided in Rust, so §4.3's table and this
    /// mapping stay one sentence each: `Approved | Skipped -> done`, `Rejected -> failed`,
    /// `Retried -> superseded`. `gate_note` is assigned rather than `COALESCE`d - a second answer
    /// carrying no note clears the first one's - while `finished_at` is `COALESCE`d, because a step
    /// that already finished keeps the instant it finished at.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when no row has that id; the "not
    /// awaiting" answer is `Ok(false)`, which is why the miss needs the follow-up read.
    async fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let settled = match outcome {
            GateOutcome::Approved | GateOutcome::Skipped => StepStatus::Done,
            GateOutcome::Rejected => StepStatus::Failed,
            GateOutcome::Retried => StepStatus::Superseded,
        };

        let answered = sqlx::query!(
            "UPDATE run_step \
                SET status       = $2, \
                    gate_outcome = $3, \
                    gate_note    = $4, \
                    finished_at  = COALESCE(finished_at, $5) \
              WHERE id = $1 AND status = 'awaiting_approval'",
            step.as_uuid(),
            settled.as_str(),
            outcome.as_str(),
            note.as_deref(),
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if answered == 1 {
            return Ok(true);
        }

        let exists = sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", step.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .is_some();

        if exists {
            Ok(false)
        } else {
            Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })
        }
    }

    /// ANA-2 §4.5's bookkeeping, one transaction (plan D6): the whole slot is locked and validated
    /// before the first candidate is touched, so a refused selection writes nothing at all.
    ///
    /// The lock is taken over the **slot** in `id` order rather than over the winner first: two
    /// selections racing on one `(run, position, attempt)` with different winners would otherwise
    /// each hold the other's row and deadlock. A winner that is not in the slot at all is therefore
    /// looked up by a second, unlocked probe, which is the only way to tell plan D14's two answers
    /// apart - an id that names nothing is [`StoreError::NotFound`], an id that names a step of
    /// another position is [`StoreError::Constraint`].
    ///
    /// The losers' `CASE` is blueprint hazard H-13: `selected = false` is recorded for every
    /// candidate, but only `pending`, `awaiting_approval` and `done` move to `superseded` - a
    /// `failed` or `cancelled` loser keeps the status that says *why* it lost. The judge row
    /// (`fanout_index = -1`) gets the same treatment for the same reason: it is settled directly
    /// rather than through [`legal_move`], because §4.5 makes its `done` part of the winner's
    /// outcome and a judge still at `pending` - a human who answered the fan-out themselves - must
    /// not turn the selection into a refusal; but only `pending`, `running` and
    /// `awaiting_approval` are settled. §4.5's judge-failure path (`docs/ANA-2.md:858-862`) is why:
    /// a failed judge parks the run at `awaiting_approval` with the reason in `gate_note`, and
    /// *this method is the human's pick*, so settling it would be the `failed -> done` §4.3 rejects
    /// over the top of the reason that pick was made from. "Nothing is lost" is that sentence.
    ///
    /// The status set is in the `WHERE` rather than a `CASE` over both columns so an unsettleable
    /// judge is not written at all: `run_step` carries the `set_updated_at` trigger
    /// (`0001_init.sql:564-580`), a no-op `UPDATE` would still bump the column the §4.4 cache
    /// cursor rides on, and `MemStore`'s guard leaves the row whole.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` for an unknown `winner`;
    /// [`StoreError::Constraint`] when `winner` is not a candidate of that `(run, position,
    /// attempt)` - the judge row included, `fanout_index >= 0` being what a candidate is - or is
    /// not yet `awaiting_approval | done`.
    async fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let slot = sqlx::query!(
            r#"
            SELECT id     AS "id: StepId",
                   status AS "status: StepStatus",
                   fanout_index
              FROM run_step
             WHERE run_id = $1 AND position = $2 AND attempt = $3
             ORDER BY id
               FOR UPDATE
            "#,
            run.as_uuid(),
            position,
            attempt,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let Some(row) = slot.iter().find(|row| row.id == winner) else {
            let exists =
                sqlx::query_scalar!("SELECT 1 FROM run_step WHERE id = $1", winner.as_uuid())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(map_sqlx)?
                    .is_some();
            return if exists {
                Err(StoreError::Constraint(not_a_fanout_candidate(
                    winner, run, position, attempt,
                )))
            } else {
                Err(StoreError::NotFound {
                    entity: "run_step",
                    id: winner.to_string(),
                })
            };
        };
        if row.fanout_index < 0 {
            return Err(StoreError::Constraint(not_a_fanout_candidate(
                winner, run, position, attempt,
            )));
        }
        if !matches!(row.status, StepStatus::AwaitingApproval | StepStatus::Done) {
            return Err(StoreError::Constraint(winner_is_not_settled(
                winner, row.status,
            )));
        }

        sqlx::query!(
            "UPDATE run_step SET selected = true, status = 'done' WHERE id = $1",
            winner.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run_step \
                SET selected = false, \
                    status   = CASE WHEN status IN ('pending','awaiting_approval','done','stopped') \
                                    THEN 'superseded' ELSE status END \
              WHERE run_id = $1 AND position = $2 AND attempt = $3 \
                AND fanout_index >= 0 AND id <> $4",
            run.as_uuid(),
            position,
            attempt,
            winner.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run_step \
                SET status    = CASE WHEN status = 'stopped' THEN 'superseded' ELSE 'done' END, \
                    gate_note = $4 \
              WHERE run_id = $1 AND position = $2 AND attempt = $3 AND fanout_index < 0 \
                AND status IN ('pending','running','awaiting_approval','stopped')",
            run.as_uuid(),
            position,
            attempt,
            reason.as_deref(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)
    }

    /// §4.4's loop half: `pending | awaiting_approval | done -> superseded`, plus M3's
    /// fresh-rerun fallback `stopped -> superseded` (MOD-125 D1), and nothing else: the list is
    /// the law's `-> superseded` column.
    ///
    /// The refusal is the law's table and not a stale compare-and-set, so the follow-up read has
    /// to fetch the *status* rather than a bare `SELECT 1`: it is what
    /// [`illegal_move`] names in the sentence.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] from any
    /// other status.
    async fn supersede_step(&self, step: StepId) -> Result<()> {
        let moved = sqlx::query!(
            "UPDATE run_step SET status = 'superseded' \
              WHERE id = $1 AND status IN ('pending','awaiting_approval','stopped','done')",
            step.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(());
        }

        let current = sqlx::query_scalar!(
            r#"SELECT status AS "status: StepStatus" FROM run_step WHERE id = $1"#,
            step.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match current {
            Some(status) => Err(StoreError::Constraint(illegal_move(
                "run_step",
                status,
                StepStatus::Superseded,
            ))),
            None => Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            }),
        }
    }

    /// `run_step_tree` upserted on the table's own `(run_step_id, repo_id)` key (ANA-2 §4.6): a
    /// step re-preparing a tree it already has replaces the row rather than raising `23505`.
    ///
    /// The step is looked up **before** the batch is judged (plan D14: `NotFound` beats
    /// `Constraint`, the row first and legality second), which is the order
    /// [`MemStore`](htui_core::store::MemStore)'s `check_step_batch` uses: an unknown step carrying
    /// a stray row is `NotFound`, not the `Constraint` the row alone would earn.
    ///
    /// The batch is then checked whole before the first insert, [`WriteStore::append_events`]-style:
    /// a row naming another step is refused in Rust, because `run_step_tree.run_step_id` is bound
    /// from `step` and a stray row would otherwise be written *under the argument's key*, silently
    /// re-homing it. An unknown `repo_id` is the foreign key's `23503`, which [`map_sqlx`] turns
    /// into the same [`StoreError::Constraint`]; the transaction is what makes it write nothing.
    ///
    /// One statement per row rather than one `UNNEST`: a batch naming the same repo twice would be
    /// `ON CONFLICT DO UPDATE`'s "cannot affect row a second time", where
    /// [`MemStore`](htui_core::store::MemStore)'s map simply keeps the last. Batches are one row
    /// per repo in scope.
    ///
    /// An empty slice still runs the existence and fence check (`step_fence`) and writes nothing.
    /// The fence takes the step's update lock (`StepLock::Update`, MOD-77 plan D1), because this
    /// transaction may go on to update `run_step.isolation_path`. It is taken before the run's
    /// share lock, `park_step`'s order.
    ///
    /// The transaction also writes `run_step.isolation_path` (ANA-2 `:903`, plan D33), because a
    /// step has many trees and one isolation path and this is the only call that sees both. The
    /// batch's primary repo wins, else its lowest `repo_id`; the `is_primary` flag is read inside
    /// the same transaction, so a repo promoted concurrently cannot change the answer halfway
    /// through. An empty batch names no tree and the `UPDATE` is skipped, which is what keeps
    /// `upsert_step_tree(step, &[])` a check rather than a write.
    ///
    /// `updated_at` is the `trg_run_step_updated_at` trigger's (`0001_init.sql:574-580`); no write
    /// path sets it by hand, because the §4.4 cache cursor rides on it.
    ///
    /// # Errors
    ///
    /// In this order: [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Fenced`]
    /// when the step's run has a `lease_owner` other than `fence`'s (MOD-41 plan D1);
    /// [`StoreError::Constraint`] when a row's `run_step_id` is not `step` or names an unknown
    /// repo.
    async fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::Update).await?;

        for row in trees {
            if row.run_step_id != step {
                return Err(StoreError::Constraint(row_names_another_step(
                    "run_step_tree",
                    row.run_step_id,
                    step,
                )));
            }
        }

        for row in trees {
            sqlx::query!(
                "INSERT INTO run_step_tree (run_step_id, repo_id, mode, path, base_ref, dirty) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (run_step_id, repo_id) DO UPDATE \
                    SET mode     = EXCLUDED.mode, \
                        path     = EXCLUDED.path, \
                        base_ref = EXCLUDED.base_ref, \
                        dirty    = EXCLUDED.dirty",
                step.as_uuid(),
                row.repo_id.as_uuid(),
                row.mode.as_str(),
                row.path,
                row.base_ref,
                row.dirty,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        // `run_step.isolation_path` (plan D33). The batch's primary repo wins, else its lowest
        // `repo_id`; both halves of that rule are one sort key, `(not primary, repo_id)`, so a
        // project carrying two primaries - which the schema permits - resolves the same way here
        // as it does on `MemStore` rather than to whichever row the caller listed first.
        if !trees.is_empty() {
            let repo_ids: Vec<Uuid> = trees.iter().map(|row| row.repo_id.as_uuid()).collect();
            let primaries = sqlx::query_scalar!(
                "SELECT id FROM repo WHERE id = ANY($1) AND is_primary",
                &repo_ids,
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;

            if let Some(row) = trees
                .iter()
                .min_by_key(|row| (!primaries.contains(&row.repo_id.as_uuid()), row.repo_id))
            {
                sqlx::query!(
                    "UPDATE run_step SET isolation_path = $2 WHERE id = $1",
                    step.as_uuid(),
                    row.path,
                )
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            }
        }

        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-145 P15: the fence of [`upsert_step_tree`](WriteStore::upsert_step_tree) (the step's
    /// update lock, then the run's share lock), then the column, unless the step has a tree
    /// (MOD-145 F1 S-L4: the step's update lock holds off `upsert_step_tree`, so no tree slips
    /// in between); `updated_at` is the trigger's.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::set_isolation_path`].
    async fn set_isolation_path(&self, fence: StepFence, step: StepId, path: &str) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::Update).await?;
        let written = sqlx::query!(
            "UPDATE run_step SET isolation_path = $2 \
              WHERE id = $1 \
                AND NOT EXISTS (SELECT 1 FROM run_step_tree WHERE run_step_id = $1)",
            step.as_uuid(),
            path,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        // The fence proved the step is here, so no row written is a step with trees.
        if written == 0 {
            return Err(StoreError::Constraint(step_has_trees(step)));
        }
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-145 P8: under the fence (the step's update lock), the count's sign is judged in Rust
    /// (`chk_run_step_tree_files_changed` is the backstop), the `copy` row of a folder repo is
    /// updated (MOD-145 F1 S-L4: a git repo's `copy` row is [`no_folder_copy`]), and the
    /// step row is touched so `trg_run_step_updated_at` moves the mirror's cursor, as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree)'s `isolation_path` write does.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::record_folder_sync`].
    async fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::Update).await?;
        if files_changed < 0 {
            return Err(StoreError::Constraint(files_changed_negative(
                files_changed,
            )));
        }
        let written = sqlx::query!(
            "UPDATE run_step_tree SET files_changed = $3 \
              WHERE run_step_id = $1 AND repo_id = $2 AND mode = 'copy' \
                AND repo_id IN (SELECT id FROM repo WHERE vcs = 'folder')",
            step.as_uuid(),
            repo.as_uuid(),
            files_changed,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if written == 0 {
            return Err(StoreError::Constraint(no_folder_copy(step, repo)));
        }
        sqlx::query!(
            "UPDATE run_step SET updated_at = updated_at WHERE id = $1",
            step.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// `R-ORCH-11`'s two hashes, on the same key and with the same refusals as
    /// [`upsert_step_tree`](WriteStore::upsert_step_tree) - see its doc for why the batch is
    /// checked whole and written row by row.
    ///
    /// `after_hash` is nullable and is assigned rather than `COALESCE`d: the git driver records the
    /// `before` hash when it takes the tree and the `after` hash when it commits, and a second call
    /// carrying `None` means the step produced no commit after all.
    ///
    /// The fence key-share-locks the step and then share-locks its run (`StepLock::KeyShare`,
    /// MOD-77 plan D1, review L1): the lock the inserts' foreign keys take on the step anyway.
    ///
    /// # Errors
    ///
    /// In this order: [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Fenced`]
    /// when the step's run has a `lease_owner` other than `fence`'s (MOD-41 plan D1);
    /// [`StoreError::Constraint`] when a row's `run_step_id` is not `step` or names an unknown
    /// repo.
    async fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, step, fence, StepLock::KeyShare).await?;

        for row in commits {
            if row.run_step_id != step {
                return Err(StoreError::Constraint(row_names_another_step(
                    "run_step_commit",
                    row.run_step_id,
                    step,
                )));
            }
        }

        for row in commits {
            sqlx::query!(
                "INSERT INTO run_step_commit (run_step_id, repo_id, before_hash, after_hash) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (run_step_id, repo_id) DO UPDATE \
                    SET before_hash = EXCLUDED.before_hash, \
                        after_hash  = EXCLUDED.after_hash",
                step.as_uuid(),
                row.repo_id.as_uuid(),
                row.before_hash,
                row.after_hash,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-138 M2 D5: `pass_step`'s one-statement shape. The value is judged in Rust first
    /// (`branch_refusal`, `MemStore`'s words), so `chk_run_step_branch` is only the backstop. The
    /// locking CTE takes the step for update and shares its run (MOD-77's step-then-run order),
    /// matching only a `done` step with no decision under `fence`'s lease; the `UPDATE` repeats
    /// `branch IS NULL`, so of two racing decisions the second matches no row. `updated_at` is the
    /// trigger's.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`], then [`StoreError::NotFound`] `{ entity: "run_step" }`, then
    /// [`StoreError::Fenced`], told apart from "not done or already decided" by `fenced_miss` on a
    /// miss.
    async fn record_branch(&self, fence: StepFence, step: StepId, branch: &Value) -> Result<bool> {
        if let Some(refusal) = branch_refusal(step, branch) {
            return Err(StoreError::Constraint(refusal));
        }
        let written = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 AND s.status = 'done' AND s.branch IS NULL \
                    AND r.lease_owner IS NOT DISTINCT FROM $3 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step SET branch = $2 \
               FROM locked \
              WHERE run_step.id = locked.id AND run_step.branch IS NULL",
            step.as_uuid(),
            branch,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if written == 1 {
            return Ok(true);
        }
        Box::pin(fenced_miss(&self.pool, step, fence)).await
    }

    /// MOD-139 D4 (blueprint §1, P-8): one transaction. The planner step is read `FOR KEY SHARE`
    /// and then the run `FOR SHARE`, the step → run order of MOD-77 (`step_fence`), so an adoption
    /// cannot commit between the fence check and the insert, and a park holding the step cannot
    /// deadlock it. The decisions are made in MemStore's order on what was read; the two `23505`s
    /// map through `run_plan_insert_refused`.
    async fn insert_run_plan(&self, fence: StepFence, plan: NewRunPlan) -> Result<RunPlan> {
        if let Some(refusal) = run_plan_refusal(&plan) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let planner_run = sqlx::query_scalar!(
            r#"SELECT run_id AS "run_id: RunId" FROM run_step WHERE id = $1 FOR KEY SHARE"#,
            plan.planner_step_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let owner = sqlx::query_scalar!(
            r#"SELECT lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR SHARE"#,
            plan.run_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: plan.run_id.to_string(),
        })?;
        if owner != fence.owner() {
            return Err(StoreError::Fenced {
                step: plan.planner_step_id,
            });
        }
        if planner_run != Some(plan.run_id) {
            return Err(StoreError::Constraint(planner_not_in_run(
                plan.planner_step_id,
                plan.run_id,
            )));
        }
        let row = sqlx::query_as!(
            RunPlan,
            r#"
            INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position,
                                  body, digest)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            RETURNING id              AS "id: RunPlanId",
                      run_id          AS "run_id: RunId",
                      revision,
                      planner_step_id AS "planner_step_id: StepId",
                      scope           AS "scope: PlanScope",
                      status          AS "status: PlanStatus",
                      base_position,
                      base_refs,
                      body,
                      digest,
                      created_at,
                      updated_at
            "#,
            plan.id.as_uuid(),
            plan.run_id.as_uuid(),
            plan.revision,
            plan.planner_step_id.as_uuid(),
            plan.scope.as_str(),
            plan.base_position,
            &plan.body,
            &plan.digest,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| run_plan_insert_refused(err, &plan))?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// MOD-139 M2 D9 (blueprint §1.5): one transaction, every refusal before the first write. The
    /// planner is read first and alone under the update lock, then the run under a share lock
    /// (byte-identical to `insert_run_plan`'s run read), so the step → run order holds and the
    /// update lock is taken up front: `pg_criteria.rs::admit_plan_takes_the_step_first` and
    /// `pg_criteria.rs::admit_plan_locks_the_step_for_update_up_front` pin both. The part rows'
    /// foreign key then takes a key-share lock on the planner, which conflicts with nothing this
    /// transaction holds.
    async fn admit_plan(&self, fence: StepFence, admission: PlanAdmission) -> Result<RunPlan> {
        if let Some(refusal) = plan_admission_refusal(&admission) {
            return Err(StoreError::Constraint(refusal));
        }
        let (run, planner) = (admission.run_id, admission.planner_step_id);
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let planner_row = sqlx::query!(
            r#"SELECT run_id AS "run_id: RunId", status AS "status: StepStatus"
                 FROM run_step WHERE id = $1 FOR NO KEY UPDATE"#,
            planner.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let owner = sqlx::query_scalar!(
            r#"SELECT lease_owner AS "lease_owner?" FROM run WHERE id = $1 FOR SHARE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        if owner != fence.owner() {
            return Err(StoreError::Fenced { step: planner });
        }
        let status = match planner_row {
            Some(row) if row.run_id == run => row.status,
            _ => {
                return Err(StoreError::Constraint(planner_not_in_run(planner, run)));
            }
        };
        if status != StepStatus::Running {
            return Err(StoreError::Constraint(planner_not_running(planner, status)));
        }
        if let PlanToAdmit::Proposed(id) = &admission.plan {
            let proposed = sqlx::query!(
                r#"SELECT run_id AS "run_id: RunId", planner_step_id AS "planner_step_id: StepId",
                          status AS "status: PlanStatus"
                     FROM run_plan WHERE id = $1 FOR UPDATE"#,
                id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            match proposed {
                Some(row) if row.run_id == run && row.planner_step_id == planner => {
                    if !row.status.can_move_to(PlanStatus::Admitted) {
                        return Err(StoreError::Constraint(plan_not_proposed(*id, row.status)));
                    }
                }
                _ => {
                    return Err(StoreError::Constraint(plan_not_this_planners(*id, planner)));
                }
            }
        }
        let admitted = sqlx::query_scalar!(
            r#"SELECT MIN(revision) AS "revision" FROM run_plan
                WHERE planner_step_id = $1 AND status = 'admitted'"#,
            planner.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(revision) = admitted {
            return Err(StoreError::Constraint(planner_already_admitted(
                planner, revision,
            )));
        }
        for (i, part) in admission.parts.iter().enumerate() {
            // An earlier part of this admission holds its slot as surely as a stored row does
            // (MemStore's rule); the unique index would refuse it at the insert, worded raw.
            let earlier = admission.parts[..i].iter().any(|row| {
                (row.run_id, row.position, row.attempt, row.fanout_index)
                    == (part.run_id, part.position, part.attempt, part.fanout_index)
            });
            let taken = earlier
                || sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM run_step WHERE run_id = $1 AND position = $2
                                         AND attempt = $3 AND fanout_index = $4) AS "taken!""#,
                    part.run_id.as_uuid(),
                    part.position,
                    part.attempt,
                    part.fanout_index,
                )
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx)?;
            if taken {
                return Err(StoreError::Constraint(step_slot_is_taken(
                    part.run_id,
                    part.position,
                    part.attempt,
                    part.fanout_index,
                )));
            }
        }

        let row = match admission.plan {
            PlanToAdmit::New(plan) => sqlx::query_as!(
                RunPlan,
                r#"
                INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, status,
                                      base_position, base_refs, body, digest)
                VALUES ($1, $2, $3, $4, $5, 'admitted', $6, $7, $8, $9)
                RETURNING id              AS "id: RunPlanId",
                          run_id          AS "run_id: RunId",
                          revision,
                          planner_step_id AS "planner_step_id: StepId",
                          scope           AS "scope: PlanScope",
                          status          AS "status: PlanStatus",
                          base_position,
                          base_refs,
                          body,
                          digest,
                          created_at,
                          updated_at
                "#,
                plan.id.as_uuid(),
                plan.run_id.as_uuid(),
                plan.revision,
                plan.planner_step_id.as_uuid(),
                plan.scope.as_str(),
                plan.base_position,
                &admission.base_refs,
                &plan.body,
                &plan.digest,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(|err| run_plan_insert_refused(err, &plan))?,
            PlanToAdmit::Proposed(id) => sqlx::query_as!(
                RunPlan,
                r#"
                UPDATE run_plan SET status = 'admitted', base_refs = $2 WHERE id = $1
                RETURNING id              AS "id: RunPlanId",
                          run_id          AS "run_id: RunId",
                          revision,
                          planner_step_id AS "planner_step_id: StepId",
                          scope           AS "scope: PlanScope",
                          status          AS "status: PlanStatus",
                          base_position,
                          base_refs,
                          body,
                          digest,
                          created_at,
                          updated_at
                "#,
                id.as_uuid(),
                &admission.base_refs,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?,
        };
        for new in admission.parts {
            // `create_step`'s statement verbatim, so its offline entry serves both.
            sqlx::query_as!(
                RunStep,
                r#"
            INSERT INTO run_step (id, run_id, position, attempt, fanout_index, phase_name,
                                  agent_id, model, status, role, parent_step_id, node_key)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', $9, $10, $11)
            RETURNING id                  AS "id: StepId",
                      run_id              AS "run_id: RunId",
                      position,
                      attempt,
                      fanout_index,
                      phase_name,
                      agent_id            AS "agent_id: AgentId",
                      model,
                      status              AS "status: StepStatus",
                      gate_outcome        AS "gate_outcome: GateOutcome",
                      gate_note,
                      selected,
                      exit_code,
                      prompt_digest,
                      trim_record,
                      usage,
                      isolation_path,
                      started_at,
                      finished_at,
                      verify_outcome      AS "verify_outcome: VerifyOutcome",
                      verify_exit_code,
                      promoted_at,
                      branch,
                      role                AS "role: StepRole",
                      parent_step_id      AS "parent_step_id: StepId",
                      node_key,
                      updated_at
            "#,
                new.id.as_uuid(),
                new.run_id.as_uuid(),
                new.position,
                new.attempt,
                new.fanout_index,
                new.phase_name,
                new.agent_id.map(AgentId::as_uuid),
                new.model,
                new.role.as_str(),
                new.parent_step_id.map(StepId::as_uuid),
                new.node_key,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }
        let moved = sqlx::query!(
            "UPDATE run_step SET status = 'done', finished_at = COALESCE(finished_at, $2) \
              WHERE id = $1 AND status = 'running'",
            planner.as_uuid(),
            admission.at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if moved != 1 {
            return Err(StoreError::Backend(format!(
                "planner step {planner} moved under its admission lock"
            )));
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// MOD-139 M2 D9, D11: the planner under `step_fence`'s update lock (not found, then fenced),
    /// then one `UPDATE` of its proposed and admitted plans; `trg_run_plan_updated_at` moves each
    /// `updated_at`.
    async fn abandon_plans(&self, fence: StepFence, planner_step: StepId) -> Result<u32> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_fence(&mut tx, planner_step, fence, StepLock::Update).await?;
        let moved = sqlx::query!(
            "UPDATE run_plan SET status = 'abandoned' \
              WHERE planner_step_id = $1 AND status IN ('proposed', 'admitted')",
            planner_step.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(u32::try_from(moved).unwrap_or(u32::MAX))
    }

    /// One `command_run` row, every column the caller's (plan D31).
    ///
    /// A transaction for one insert, and not the bare `execute` a single statement would allow,
    /// because the step check is a second statement and the contract orders the two: an unknown
    /// step must be [`StoreError::NotFound`] and not the `23503` the insert alone would raise.
    /// `step_exists` is the same check the two batch upserts run, in the same place and for the
    /// same reason.
    ///
    /// No `RETURNING`: the row has no column the server fills in - `queued_at`'s `DEFAULT now()`
    /// is never reached, because the seam takes that instant from the caller like every other one
    /// (blueprint F-S) - so the stored row *is* the argument. Building it in Rust is both cheaper
    /// than a round trip and the only way to promise that `MemStore` answers identically.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] for an
    /// unknown `box_id` (`23503`) and for an `id` the table already holds (`23505`).
    async fn record_command_run(&self, new: NewCommandRun) -> Result<CommandRun> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_exists(&mut tx, new.run_step_id).await?;

        sqlx::query!(
            "INSERT INTO command_run (id, run_step_id, box_id, class, command, cwd, status, \
             exit_code, output, queued_at, started_at, finished_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            new.id.as_uuid(),
            new.run_step_id.as_uuid(),
            new.box_id.as_uuid(),
            new.class,
            new.command,
            new.cwd,
            new.status.as_str(),
            new.exit_code,
            new.output,
            new.queued_at,
            new.started_at,
            new.finished_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(CommandRun::from(new))
    }

    /// A step's `command_run` rows in `(queued_at, id)` order; an unknown step reads empty.
    ///
    /// A `SELECT` in `pg::write` rather than beside its twin `step_trees` in `pg::read`, because
    /// the trait puts it on [`WriteStore`]: `command_run` is not a mirrored table, so there was
    /// nowhere else to carry a read the conformance suite - written against `WriteStore` alone -
    /// can reach.
    ///
    /// The `id` tiebreak is load-bearing. Two verify runs of one step can share a `queued_at`
    /// truncated to microseconds, and ids are UUIDv7, so ordering by `(queued_at, id)` breaks that
    /// tie by mint time rather than by whatever order the heap hands back.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn command_runs(&self, step: StepId) -> Result<Vec<CommandRun>> {
        sqlx::query_as!(
            CommandRun,
            r#"
            SELECT id          AS "id: CommandRunId",
                   run_step_id AS "run_step_id: StepId",
                   box_id      AS "box_id: BoxId",
                   class,
                   command,
                   cwd,
                   status      AS "status: CommandRunStatus",
                   exit_code,
                   output,
                   queued_at,
                   started_at,
                   finished_at
              FROM command_run WHERE run_step_id = $1 ORDER BY queued_at, id
            "#,
            step.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// The document at `max(version) + 1` for its `(item, kind)`, allocated **under the item's row
    /// lock** (plan D6): two writers arriving together serialise on that lock, so the second one's
    /// `MAX(version)` already sees the first one's row and no version is ever handed out twice.
    ///
    /// The lock is on `item` rather than on `document`, because the row the second writer must wait
    /// for does not exist yet - there is nothing in `document` to lock. `SELECT ... FOR UPDATE` on
    /// the parent is the only row both writers are guaranteed to contend on.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }`; [`StoreError::Constraint`] on a duplicate id
    /// or a `created_by` / `produced_by_step_id` that names no row (`23503`).
    async fn write_document(&self, new: NewDocument) -> Result<Document> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query_scalar!(
            "SELECT 1 FROM item WHERE id = $1 FOR UPDATE",
            new.item_id.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: new.item_id.to_string(),
        })?;

        let written = insert_document(&mut tx, new).await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// MOD-147 D2: the owner document at `max(version) + 1` for its `(project, kind)` among the
    /// project's owner documents, allocated under the project's row lock as
    /// [`write_document`](WriteStore::write_document) allocates under the item's. `FOR NO KEY
    /// UPDATE` serialises two owner-document writers without blocking a concurrent `mint_item`'s
    /// `FOR KEY SHARE` on the same row.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "project" }`; [`StoreError::Constraint`] on a duplicate
    /// id (`23505`, any document) or a `created_by` that names no row (`23503`).
    async fn write_owner_document(&self, new: NewOwnerDocument) -> Result<OwnerDocument> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query_scalar!(
            "SELECT 1 FROM project WHERE id = $1 FOR NO KEY UPDATE",
            new.project_id.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "project",
            id: new.project_id.to_string(),
        })?;

        let written = sqlx::query_as!(
            OwnerDocument,
            r#"
            INSERT INTO document (id, project_id, item_id, kind, version, title, body,
                                  produced_by_step_id, created_by, created_at)
            SELECT $1, $2, NULL, $3, COALESCE(MAX(version), 0) + 1, $4, $5, NULL, $6, $7
              FROM document WHERE project_id = $2 AND item_id IS NULL AND kind = $3
            RETURNING id                  AS "id: htui_core::model::DocumentId",
                      project_id          AS "project_id: ProjectId",
                      kind,
                      version,
                      title,
                      body,
                      produced_by_step_id AS "produced_by_step_id: StepId",
                      created_by          AS "created_by: UserId",
                      created_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.kind,
            new.title,
            new.body,
            new.created_by.as_uuid(),
            new.created_at,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// §4.8's promotion, one transaction (plan D6): the step and its run are lifted to
    /// `awaiting_approval` together, so no reader sees a gated step under a running run; the
    /// item's `needs you` is derived from the run (MOD-144).
    ///
    /// The refusal is **this writer's own rule, not §4.3's table**: `running -> awaiting_approval`
    /// is a legal step move, but a step still running has produced nothing to promote. Only `failed`
    /// and `awaiting_approval` promote - the first is `R-ORCH-5`'s "take this one over by hand", the
    /// second is idempotence for a second click. [`step_is_not_promotable`] is the sentence, which
    /// is why [`legal_move`] is not called here.
    ///
    /// The run is moved by compare-and-set rather than unconditionally: a run already at
    /// `awaiting_approval` (a second promotion in the same gate) matches nothing and is left
    /// alone, the same zero-rows-tolerated shape as the `open -> blocked` of
    /// [`claim_run`](WriteStore::claim_run)'s missing-tags branch, the one item write `claim_run`
    /// has left since MOD-144.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Constraint`] when the step
    /// is at any other status, or its run is terminal. Both are decided under the two row locks and
    /// before the first write.
    async fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(row) = sqlx::query!(
            r#"
            SELECT s.status  AS "step_status: StepStatus",
                   r.id      AS "run_id: RunId",
                   r.status  AS "run_status: RunStatus"
              FROM run_step s JOIN run r ON r.id = s.run_id
             WHERE s.id = $1
               FOR UPDATE OF s, r
            "#,
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        };

        if !matches!(
            row.step_status,
            StepStatus::Failed | StepStatus::AwaitingApproval
        ) {
            return Err(StoreError::Constraint(step_is_not_promotable(
                step,
                row.step_status,
            )));
        }
        if row.run_status.is_terminal() {
            return Err(StoreError::Constraint(run_is_terminal(
                row.run_id,
                row.run_status,
            )));
        }

        sqlx::query!(
            "UPDATE run_step SET status = 'awaiting_approval', promoted_at = $2 WHERE id = $1",
            step.as_uuid(),
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run SET status = 'awaiting_approval' WHERE id = $1 AND status = 'running'",
            row.run_id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-37 M5: one `UPDATE`; `trg_run_step_updated_at` moves `updated_at`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] `{ entity: "run_step" }` when no row has that id.
    async fn record_opening(&self, step: StepId, opening: StepOpening) -> Result<()> {
        let written = sqlx::query!(
            "UPDATE run_step SET opening = $2 WHERE id = $1",
            step.as_uuid(),
            opening.as_str(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        if written == 1 {
            Ok(())
        } else {
            Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            })
        }
    }

    /// MOD-37 R-5: one fenced compare-and-set, `running -> done` with `gate_outcome = 'skipped'`.
    /// `finish_step`'s locking CTE (MOD-77 plan D2), with `status = 'running'` in the CTE, so a
    /// park committed first matches no row.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`, then [`StoreError::Fenced`], told apart
    /// from "not running" by `fenced_miss` on a miss.
    async fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        let moved = sqlx::query!(
            "WITH locked AS ( \
                 SELECT s.id FROM run_step s JOIN run r ON r.id = s.run_id \
                  WHERE s.id = $1 AND s.status = 'running' \
                    AND r.lease_owner IS NOT DISTINCT FROM $4 \
                    FOR NO KEY UPDATE OF s FOR SHARE OF r) \
             UPDATE run_step \
                SET status = 'done', gate_outcome = 'skipped', \
                    gate_note = COALESCE($2, gate_note), \
                    finished_at = COALESCE(finished_at, $3) \
               FROM locked \
              WHERE run_step.id = locked.id AND run_step.status = 'running'",
            step.as_uuid(),
            note,
            at,
            fence.owner(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(true);
        }
        Box::pin(fenced_miss(&self.pool, step, fence)).await
    }

    /// MOD-37 R-5: the gate's park, one transaction in `promote_step`'s shape. The step and its
    /// run are read under `FOR UPDATE`, and every refusal is decided before the first `UPDATE`,
    /// so a refused park rolls back having written nothing. The run statement is
    /// `promote_step`'s; the item is not written (MOD-144: its `needs you` is the run's).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run_step" }`; [`StoreError::Fenced`].
    async fn park_step(&self, fence: StepFence, step: StepId) -> Result<ParkOutcome> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let Some(row) = sqlx::query!(
            r#"
            SELECT s.status      AS "step_status: StepStatus",
                   r.id          AS "run_id: RunId",
                   r.status      AS "run_status: RunStatus",
                   r.lease_owner AS "lease_owner?"
              FROM run_step s JOIN run r ON r.id = s.run_id
             WHERE s.id = $1
               FOR UPDATE OF s, r
            "#,
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "run_step",
                id: step.to_string(),
            });
        };

        if row.lease_owner != fence.owner() {
            return Err(StoreError::Fenced { step });
        }
        if row.step_status != StepStatus::Running {
            return Ok(ParkOutcome::StepMoved);
        }
        if row.run_status != RunStatus::Running {
            return Ok(ParkOutcome::RunMoved);
        }

        sqlx::query!(
            "UPDATE run_step SET status = 'awaiting_approval' WHERE id = $1",
            step.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "UPDATE run SET status = 'awaiting_approval' WHERE id = $1 AND status = 'running'",
            row.run_id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(ParkOutcome::Parked)
    }

    /// §4.3's failure row: `queued | running | awaiting_approval | stopped | waiting -> failed`,
    /// with the reason and the caller's instant.
    ///
    /// `finished_at` is `COALESCE`d rather than assigned, so a run that already stamped a finish
    /// (a `cancelled` racing a `failed` is not possible under the law, but a re-`finish` is) keeps
    /// the first instant. `failure` is assigned: the newest reason is the one the pane shows.
    ///
    /// The five statuses in the `WHERE` are exactly [`RunStatus::can_move_to`]'s `-> Failed`
    /// column, so the compare-and-set *is* the law, and like
    /// [`supersede_step`](WriteStore::supersede_step) the follow-up read fetches the **status**
    /// rather than a bare `SELECT 1`: it is what [`illegal_move`] names in the sentence.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`; [`StoreError::Constraint`] when the run is
    /// already terminal.
    async fn fail_run(&self, run: RunId, failure: &str, at: DateTime<Utc>) -> Result<()> {
        let moved = sqlx::query!(
            "UPDATE run SET status = 'failed', failure = $2, \
                            finished_at = COALESCE(finished_at, $3) \
              WHERE id = $1 AND status IN ('queued','running','awaiting_approval','stopped','waiting')",
            run.as_uuid(),
            failure,
            at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if moved == 1 {
            return Ok(());
        }

        let current = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus" FROM run WHERE id = $1"#,
            run.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;

        match current {
            Some(status) => Err(StoreError::Constraint(illegal_move(
                "run",
                status,
                RunStatus::Failed,
            ))),
            None => Err(StoreError::NotFound {
                entity: "run",
                id: run.to_string(),
            }),
        }
    }

    /// Plan M2 D7: the run's terminal move, one transaction (`finish_run_on`).
    ///
    /// [`promote_step`](WriteStore::promote_step) is the template: the run is taken `FOR UPDATE`
    /// and every refusal is decided under the lock and before the `UPDATE`. The item is not
    /// written (MOD-144): its progress is derived from its latest graph run.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "run" }`; [`StoreError::Constraint`] with
    /// [`finish_run_needs_a_terminal_status`] for a non-terminal `to`, with
    /// [`failure_disagrees_with_status`] when `failure` and `to` disagree, and with
    /// [`illegal_move`]'s sentence when the run is already terminal.
    async fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        finish_run_on(&mut tx, run, to, failure, at).await?;
        tx.commit().await.map_err(map_sqlx)
    }

    /// MOD-133 D6: `run`'s records ordered by `repo_id` (Postgres orders `uuid` by its bytes, as
    /// `MemStore`'s `RepoId` key does).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn integrations(&self, run: RunId) -> Result<Vec<Integration>> {
        sqlx::query_as!(
            Integration,
            r#"
            SELECT run_id        AS "run_id: RunId",
                   repo_id       AS "repo_id: RepoId",
                   project_id    AS "project_id: ProjectId",
                   mode          AS "mode: IntegrateMode",
                   remote,
                   target_branch,
                   state         AS "state: IntegrationState",
                   refusal,
                   landed_hash,
                   pr_ref,
                   pr_url,
                   created_at,
                   updated_at
              FROM integration
             WHERE run_id = $1
             ORDER BY repo_id
            "#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-133 D6: one statement. Its first CTE locks every takeable record, the run joined for its
    /// `executing_box_id`, in `(run_id, repo_id)` order `FOR UPDATE OF g SKIP LOCKED`; the `UPDATE`
    /// then stamps the lease on exactly the rows it holds. Expiry is judged, and the new one
    /// stamped, by `clock_timestamp()`, as [`take_lease`](WriteStore::take_lease) does.
    ///
    /// A take never waits on a row lock (the sweep rule of blueprint A-5): a record another take
    /// holds is not this take's, so the walk's take of one run and the sweep's take of the whole box
    /// cannot deadlock (`40P01`) over records of one run. A lock taken on a row a concurrent take
    /// has just committed re-checks the `WHERE` against that committed row, so a record freshly
    /// leased to another owner is not leased again: no record goes to two owners.
    ///
    /// MOD-133 M3 D5: a `pull_request` record with a `landed_hash` (its run branch pushed) is never
    /// taken, whatever its lease: it waits for MOD-134 to open the pull request.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a TTL out of range, before anything is read.
    async fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> Result<Vec<Integration>> {
        let ttl = lease_ttl_micros(ttl)?;
        sqlx::query_as!(
            Integration,
            r#"
            WITH c AS (
                SELECT g.run_id, g.repo_id
                  FROM integration g
                  JOIN run r ON r.id = g.run_id
                 WHERE r.executing_box_id = $1
                   AND g.state = 'pending'
                   AND NOT (g.mode = 'pull_request' AND g.landed_hash IS NOT NULL)
                   AND ($4::uuid IS NULL OR g.run_id = $4)
                   AND (g.lease_owner = $2 OR g.lease_owner IS NULL
                        OR g.lease_expires_at IS NULL OR g.lease_expires_at <= clock_timestamp())
                 ORDER BY g.run_id, g.repo_id
                   FOR UPDATE OF g SKIP LOCKED
            ),
            taken AS (
                UPDATE integration g
                   SET lease_box_id     = $1,
                       lease_owner      = $2,
                       lease_expires_at = clock_timestamp() + $3::bigint * interval '1 microsecond'
                  FROM c
                 WHERE g.run_id = c.run_id
                   AND g.repo_id = c.repo_id
             RETURNING g.*
            )
            SELECT run_id        AS "run_id: RunId",
                   repo_id       AS "repo_id: RepoId",
                   project_id    AS "project_id: ProjectId",
                   mode          AS "mode: IntegrateMode",
                   remote,
                   target_branch,
                   state         AS "state: IntegrationState",
                   refusal,
                   landed_hash,
                   pr_ref,
                   pr_url,
                   created_at,
                   updated_at
              FROM taken
             ORDER BY run_id, repo_id
            "#,
            box_id.as_uuid(),
            owner,
            ttl,
            run.map(RunId::as_uuid),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-133 D6: one `UPDATE` guarded by `state = 'pending' AND lease_owner = $3`; a row it
    /// does not match (lost lease, settled, unknown) is `Ok(false)` with nothing written.
    ///
    /// MOD-133 M3 D5: [`LandOutcome::Pushed`] keeps the record `pending` with `landed_hash` set,
    /// and its `UPDATE` also requires `mode = 'pull_request'` (`$7`), so a pushed outcome on any
    /// other mode's record is `Ok(false)` too.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> Result<bool> {
        let pushed = matches!(outcome, LandOutcome::Pushed { .. });
        let (state, landed_hash, refusal) = match outcome {
            LandOutcome::Landed { hash } => (IntegrationState::Landed, Some(hash.as_str()), None),
            LandOutcome::Pushed { hash } => (IntegrationState::Pending, Some(hash.as_str()), None),
            LandOutcome::Refused { reason } => {
                (IntegrationState::Refused, None, Some(reason.as_str()))
            }
        };
        let settled = sqlx::query!(
            "UPDATE integration \
                SET state            = $4, \
                    landed_hash      = $5, \
                    refusal          = $6, \
                    lease_box_id     = NULL, \
                    lease_owner      = NULL, \
                    lease_expires_at = NULL \
              WHERE run_id = $1 AND repo_id = $2 \
                AND state = 'pending' AND lease_owner = $3 \
                AND (NOT $7::boolean OR mode = 'pull_request')",
            run.as_uuid(),
            repo.as_uuid(),
            owner,
            state as IntegrationState,
            landed_hash,
            refusal,
            pushed,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        Ok(settled == 1)
    }

    /// MOD-133 M2 E5: one `UPDATE` of `run`'s `refused` records back to `pending`, `refusal` and
    /// the lease cleared (`chk_integration_refusal` holds: no `refused` row is left with a null
    /// refusal, no `pending` one with a reason); `trg_integration_updated_at` moves `updated_at`.
    /// A run with nothing refused moves nothing and answers `0`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn retry_landing(&self, run: RunId) -> Result<usize> {
        let moved = sqlx::query!(
            "UPDATE integration \
                SET state            = 'pending', \
                    refusal          = NULL, \
                    lease_box_id     = NULL, \
                    lease_owner      = NULL, \
                    lease_expires_at = NULL \
              WHERE run_id = $1 AND state = 'refused'",
            run.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        Ok(usize::try_from(moved).unwrap_or(usize::MAX))
    }

    /// MOD-132 M2 P5: one transaction: the run's fence (`collect_fence`, naming the prepare row),
    /// the repo read `FOR KEY SHARE` (an unknown one is the shared sentence, not the driver's
    /// `23503`), then the insert, `ON CONFLICT DO NOTHING`.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::record_prepared`] lists, and whatever the driver reports,
    /// through [`map_sqlx`].
    async fn record_prepared(&self, fence: StepFence, row: &NewRunCollect) -> Result<bool> {
        if let Some(refusal) = row.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        collect_fence(&mut tx, fence, row.run_id, PREPARE_KEY).await?;
        let repo = sqlx::query_scalar!(
            r#"SELECT id AS "id: RepoId" FROM repo WHERE id = $1 FOR KEY SHARE"#,
            row.repo_id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if repo.is_none() {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect.repo_id",
                row.repo_id,
                "repo",
            )));
        }
        let inserted = sqlx::query!(
            "INSERT INTO run_collect (run_id, repo_id, target_dir, run_branch, base, local_branch) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (run_id, repo_id) DO NOTHING",
            row.run_id.as_uuid(),
            row.repo_id.as_uuid(),
            row.target_dir,
            row.run_branch,
            row.base,
            row.local_branch,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(inserted == 1)
    }

    /// MOD-132 M2 P5: `run`'s rows ordered by `repo_id` (Postgres orders `uuid` by its bytes, as
    /// `MemStore`'s `RepoId` key does). Read on the pool.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`]; [`StoreError::Backend`] for a stored
    /// consent that does not decode.
    async fn run_collects(&self, run: RunId) -> Result<Vec<RunCollect>> {
        sqlx::query_as!(
            RunCollectRow,
            r#"
            SELECT run_id         AS "run_id: RunId",
                   repo_id        AS "repo_id: RepoId",
                   target_dir,
                   run_branch,
                   base,
                   local_branch,
                   state          AS "state: CollectState",
                   tip,
                   rewritten_from,
                   local_tip,
                   config_paths,
                   refusal,
                   consent,
                   requested_by   AS "requested_by: UserId",
                   requested_at,
                   updated_at
              FROM run_collect
             WHERE run_id = $1
             ORDER BY repo_id
            "#,
            run.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .map(RunCollectRow::into_model)
        .collect()
    }

    /// MOD-132 M2 P8: one transaction: the fence (naming the collect row), then `prepared ->
    /// waiting`, stamped at the store's clock.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::await_collect`] lists, and whatever the driver reports, through
    /// [`map_sqlx`].
    async fn await_collect(&self, fence: StepFence, run: RunId) -> Result<usize> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        collect_fence(&mut tx, fence, run, COLLECT_KEY).await?;
        let moved = sqlx::query!(
            "UPDATE run_collect SET state = 'waiting', updated_at = clock_timestamp() \
              WHERE run_id = $1 AND state = 'prepared'",
            run.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(usize::try_from(moved).unwrap_or(usize::MAX))
    }

    /// MOD-132 M2 P10: one transaction in MemStore's order: the run read `FOR SHARE` (a park or
    /// an unpark racing the request waits for it), its status, the user, then the one `UPDATE`.
    /// The consents travel as one JSON object keyed by repo id, the first consent naming a repo
    /// winning; `->` answers `NULL` for a repo with none.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::request_collect`] lists, and whatever the driver reports,
    /// through [`map_sqlx`].
    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> Result<RequestCollect> {
        let mut by_repo = serde_json::Map::new();
        for (repo, consent) in consents {
            let key = repo.as_uuid().to_string();
            if !by_repo.contains_key(&key) {
                let value = serde_json::to_value(consent).map_err(|error| {
                    StoreError::Backend(format!("a collect consent does not encode: {error}"))
                })?;
                by_repo.insert(key, value);
            }
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let status = sqlx::query_scalar!(
            r#"SELECT status AS "status: RunStatus" FROM run WHERE id = $1 FOR SHARE"#,
            run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })?;
        if status != RunStatus::AwaitingApproval {
            return Ok(RequestCollect::RunNotWaiting);
        }
        let known = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM app_user WHERE id = $1) AS "known!""#,
            user.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !known {
            return Err(StoreError::Constraint(references_no_row(
                "run_collect.requested_by",
                user,
                "app_user",
            )));
        }
        let moved = sqlx::query!(
            "UPDATE run_collect \
                SET state        = 'requested', \
                    refusal      = NULL, \
                    consent      = $2::jsonb -> repo_id::text, \
                    requested_by = $3, \
                    requested_at = $4, \
                    updated_at   = $4 \
              WHERE run_id = $1 AND state IN ('waiting', 'needs_consent', 'refused')",
            run.as_uuid(),
            Value::Object(by_repo),
            user.as_uuid(),
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(if moved == 0 {
            RequestCollect::NothingToCollect
        } else {
            RequestCollect::Requested(usize::try_from(moved).unwrap_or(usize::MAX))
        })
    }

    /// MOD-132 M2 P10: the box's parked runs with a `requested` row, by `(queued_at, id)`; the
    /// first `EXISTS` is served by `idx_run_collect_requested`. R1 F2: also a parked run with at
    /// least one row and every row home (`collected` or `nothing`), read through the primary
    /// key's `run_id` prefix. Read on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn pending_collects(&self, box_id: BoxId) -> Result<Vec<RunId>> {
        sqlx::query_scalar!(
            r#"
            SELECT r.id AS "id: RunId"
              FROM run r
             WHERE r.status = 'awaiting_approval' AND r.executing_box_id = $1
               AND (EXISTS (SELECT 1 FROM run_collect c
                             WHERE c.run_id = r.id AND c.state = 'requested')
                    OR (EXISTS (SELECT 1 FROM run_collect c WHERE c.run_id = r.id)
                        AND NOT EXISTS (SELECT 1 FROM run_collect c
                                         WHERE c.run_id = r.id
                                           AND c.state NOT IN ('collected', 'nothing'))))
             ORDER BY r.queued_at, r.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// MOD-132 M2 P9: one transaction: the fence (naming the collect row), then the `requested`
    /// row's move with every outcome fact overwritten and the consent cleared.
    ///
    /// # Errors
    ///
    /// The refusals [`WriteStore::settle_collect`] lists, and whatever the driver reports,
    /// through [`map_sqlx`].
    async fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        if let Some(refusal) = outcome.refusal() {
            return Err(StoreError::Constraint(refusal));
        }
        let (tip, rewritten_from, config_paths, refusal): (
            Option<&str>,
            Option<&str>,
            &[String],
            Option<&str>,
        ) = match outcome {
            CollectSettle::Collected { tip } => (Some(tip), None, &[], None),
            CollectSettle::Nothing => (None, None, &[], None),
            CollectSettle::NeedsConsent {
                tip,
                rewritten_from,
                config_paths,
                ..
            } => (Some(tip), rewritten_from.as_deref(), config_paths, None),
            CollectSettle::Refused { reason } => (None, None, &[], Some(reason)),
        };
        // MOD-132 M3 P1: only `needs_consent` holds a local tip; every other settle clears it.
        let local_tip = match outcome {
            CollectSettle::NeedsConsent { local_tip, .. } => local_tip.as_deref(),
            CollectSettle::Collected { .. }
            | CollectSettle::Nothing
            | CollectSettle::Refused { .. } => None,
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        collect_fence(&mut tx, fence, run, COLLECT_KEY).await?;
        let moved = sqlx::query!(
            "UPDATE run_collect \
                SET state          = $3, \
                    tip            = $4, \
                    rewritten_from = $5, \
                    local_tip      = $6, \
                    config_paths   = $7, \
                    refusal        = $8, \
                    consent        = NULL, \
                    updated_at     = $9 \
              WHERE run_id = $1 AND repo_id = $2 AND state = 'requested'",
            run.as_uuid(),
            repo.as_uuid(),
            outcome.state().as_str(),
            tip,
            rewritten_from,
            local_tip,
            config_paths,
            refusal,
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
        tx.commit().await.map_err(map_sqlx)?;
        Ok(moved == 1)
    }

    /// `R-TUI-9`'s close-out: [`close_out_accepted`](WriteStore::close_out_accepted) with no
    /// re-confirmations (MOD-135 S8), whose body this is.
    ///
    /// # Errors
    ///
    /// Every error of [`close_out_accepted`](WriteStore::close_out_accepted) but its citation
    /// refusals.
    async fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        Box::pin(self.close_out_accepted(
            item,
            &CloseOutAccept::new(resolution, names),
            summary,
            commits,
        ))
        .await
    }

    /// `R-TUI-9`'s close-out as a person accepted it on the checklist (MOD-135 S8): the summary,
    /// the commits, the link, the re-confirmed citations and the item's move to `closed`, one
    /// transaction (plan D6), refused while any run of the item is still active.
    ///
    /// The item's row is taken `FOR UPDATE` before any read the close-out decides on (after the
    /// named `duplicate`'s advisory lock and, in id order, the named item's `FOR KEY SHARE`:
    /// MOD-150 M2 D4, review L1) and held to the commit, which is what makes the
    /// three effects one act rather than three: it is the lock
    /// [`write_document`](WriteStore::write_document) needs to allocate the summary's version, and
    /// it is also what stops a [`create_run`](WriteStore::create_run) from starting a run of this
    /// item between the live-run probe and the `UPDATE` (MOD-144: `create_run` takes the same
    /// lock), so the latest graph run the law reads cannot move under it either.
    ///
    /// The live-run probe orders by `(queued_at, id)` rather than taking any row, so the run the
    /// sentence names is the same one [`MemStore`](htui_core::store::MemStore) names: with two
    /// live runs the backends would otherwise disagree about which is "in the way".
    ///
    /// Every commit row's step is probed by `step_exists`, because the foreign key would make an
    /// unknown step [`StoreError::Constraint`] where the contract says [`StoreError::NotFound`].
    /// An unknown **repo** is left to the key (`23503`), which [`map_sqlx`] turns into
    /// `Constraint`; it is raised at the insert rather than before it, and the transaction is what
    /// makes the difference unobservable - nothing has been committed when it fires.
    ///
    /// The insert is `insert_document` and not the trait method, which would open a transaction
    /// of its own; the closing `UPDATE` is [`transition`](WriteStore::transition)'s statement with
    /// `closed_at` fixed, since `closed` is terminal by construction here. Its `AND status = $2`
    /// cannot miss under the row lock, and is kept as the assertion that it cannot.
    ///
    /// Guard order, every guard before any write (S8): `NotFound` item, live run, summary kind,
    /// summary item, `closes_from`, landed work (S4: the latest graph run's records, read under
    /// the item lock; nothing moves a record out of `landed`, so they need no lock of their own),
    /// the MOD-150 link rule, each accepted citation in the order given, then the commit steps.
    /// Each citation is read as [`reconfirm`](WriteStore::reconfirm) reads it, the requirement
    /// `FOR SHARE`, so a concurrent amend's `FOR UPDATE` either waits for this commit or commits
    /// first and this answers [`reconfirm_saw_another_version`]. Those share locks are taken in id
    /// order **before** the item row (MOD-135 R1a): an amend decided by this very item holds the
    /// requirement `FOR UPDATE` and then takes `FOR KEY SHARE` on the item for its inserts' foreign
    /// keys, so the item-first order deadlocked against it (`40P01`). Writes, in order: the
    /// document, the commits, the link, the re-stamps (each to the version the person saw) and the
    /// item.
    ///
    /// That order opens a cycle with [`delete_project`](WriteStore::delete_project) (MOD-135 R2a):
    /// it holds the project's items, then its cascade needs the requirements `FOR UPDATE`, and
    /// Postgres aborts the close-out waiting on its item. Up to `CLOSE_OUT_ATTEMPTS` runs of the
    /// whole transaction, which writes nothing before its commit; the next one waits for the
    /// delete and answers `NotFound` for the item. The constant is named rather than linked: it is
    /// private and this doc comment is public.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }`, `{ entity: "item_requirement" }` for an
    /// accepted citation that is not live ([`citation_key`]), or `{ entity: "run_step" }` for a
    /// commit row naming a step that does not exist; [`StoreError::Constraint`] when a run of the
    /// item is live (`queued | running | awaiting_approval | stopped`), when `summary.kind` is not
    /// `summary`, when `summary.item_id` is not `item`, when `resolution` does not close the item
    /// under ANA-35 §7.1's law ([`Resolution::closes_from`]: `done`/`concluded` need an `open`
    /// item whose latest graph run is `done`; [`resolution_not_closable`] names its
    /// [`ItemState`]), when `done`/`concluded` would close over an unlanded record of that run
    /// ([`close_out_landed_refusal`]), on the MOD-150 link rule, for an accepted `addresses` /
    /// `reserves` citation of a withdrawn requirement ([`withdrawn_requirement_cited`]) or of a
    /// requirement now at another version than the one seen
    /// ([`reconfirm_saw_another_version`]), when a commit row names an unknown repo, or when the
    /// summary duplicates a document id or names an unknown `created_by` /
    /// `produced_by_step_id`. No refusal writes anything. [`StoreError::Backend`] with the
    /// driver's `40P01` when every attempt lost a deadlock.
    async fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<Document> {
        let mut attempt = 1;
        loop {
            match Box::pin(self.close_out_accepted_once(item, accept, summary.clone(), commits))
                .await?
            {
                Ok(written) => return Ok(written),
                Err(_) if attempt < CLOSE_OUT_ATTEMPTS => attempt += 1,
                Err(err) => return Err(map_sqlx(err)),
            }
        }
    }

    /// One `item_note`: ANA-2 invariant 7's refusal note, and the one thing a refusing gate always
    /// leaves behind.
    ///
    /// No guard of its own. Every refusal [`MemStore`](htui_core::store::MemStore) spells out is a
    /// key of the table - `item_note_pkey` on a repeated id, and the three foreign keys on
    /// `item_id`, `created_by` and `via_step_id` (the last added at `0001_init.sql:591`, which is
    /// what makes a dangling step a `23503` here rather than a silently stored orphan). [`map_sqlx`]
    /// turns all four into [`StoreError::Constraint`].
    ///
    /// `created_at` is the caller's (F-S), so the note a chat writes and the note the pane shows
    /// carry the instant the author wrote at rather than the instant the row landed.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] on an unknown item, author, box or step, or a duplicate id.
    async fn add_note(&self, note: NewNote) -> Result<Note> {
        sqlx::query_as!(
            Note,
            r#"
            INSERT INTO item_note (id, item_id, body, created_by, box_id, via_step_id, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING id          AS "id: htui_core::model::NoteId",
                      item_id     AS "item_id: ItemId",
                      body,
                      created_by  AS "created_by: UserId",
                      box_id      AS "box_id: BoxId",
                      via_step_id AS "via_step_id: StepId",
                      created_at
            "#,
            note.id.as_uuid(),
            note.item_id.as_uuid(),
            note.body,
            note.created_by.as_uuid(),
            note.box_id.map(BoxId::as_uuid),
            note.via_step_id.map(StepId::as_uuid),
            note.created_at,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    // ---- ANA-11 §5.1 (MOD-38) ----

    /// The spec header's compare-and-set (plan D9), one statement per branch plus
    /// `cas_miss`'s follow-up read on a miss.
    ///
    /// `None` is an `INSERT ... ON CONFLICT DO NOTHING`, so a header that already exists is
    /// untouched and answered `Stale`; `Some(v)` is an `UPDATE ... WHERE version = v`, and a miss
    /// with no row at all is `NotFound`. `updated_at` is the column default on the insert and the
    /// trigger's on the update.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "requirement_spec" }` for `Some(_)` with no header;
    /// [`StoreError::Constraint`] for a project or owner that names no row (`23503`).
    async fn set_requirement_spec(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> Result<CasOutcome<RequirementSpec>> {
        let written = match expected_version {
            None => sqlx::query_as!(
                RequirementSpec,
                r#"
                INSERT INTO requirement_spec (project_id, owner_id, preamble)
                VALUES ($1, $2, $3)
                ON CONFLICT (project_id) DO NOTHING
                RETURNING project_id AS "project_id: ProjectId",
                          owner_id   AS "owner_id: UserId",
                          preamble,
                          version,
                          updated_at
                "#,
                project.as_uuid(),
                owner_id.as_uuid(),
                preamble,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            Some(version) => sqlx::query_as!(
                RequirementSpec,
                r#"
                UPDATE requirement_spec
                   SET owner_id = $3, preamble = $4, version = version + 1
                 WHERE project_id = $1 AND version = $2
                RETURNING project_id AS "project_id: ProjectId",
                          owner_id   AS "owner_id: UserId",
                          preamble,
                          version,
                          updated_at
                "#,
                project.as_uuid(),
                version,
                owner_id.as_uuid(),
                preamble,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };

        match written {
            Some(row) => Ok(CasOutcome::Applied(row)),
            None => cas_miss(
                self.requirement_spec(project).await?,
                "requirement_spec",
                project,
            ),
        }
    }

    /// One `requirement_area` row. The code is checked here, before the insert, so the refusal
    /// is [`invalid_area_code`]'s sentence on both stores rather than the `CHECK`'s own text.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for a code outside `^[A-Z][A-Z0-9]{1,15}$`, a code the project
    /// already has or a duplicate id (`23505`), or an unknown project (`23503`).
    async fn create_requirement_area(&self, new: NewRequirementArea) -> Result<RequirementArea> {
        if !RequirementArea::code_is_valid(&new.code) {
            return Err(StoreError::Constraint(invalid_area_code(&new.code)));
        }
        sqlx::query_as!(
            RequirementArea,
            r#"
            INSERT INTO requirement_area (id, project_id, code, title, description, position)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id         AS "id: RequirementAreaId",
                      project_id AS "project_id: ProjectId",
                      code,
                      title,
                      description,
                      position,
                      updated_at
            "#,
            new.id.as_uuid(),
            new.project_id.as_uuid(),
            new.code,
            new.title,
            new.description,
            new.position,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// Mints a requirement in one transaction: `mint_in` between a begin and a commit.
    ///
    /// # Errors
    ///
    /// `mint_in`'s: [`StoreError::NotFound`] for an unknown area or parent,
    /// [`StoreError::Constraint`] for a parent out of reach, a nested child in another area, a
    /// withdrawn parent, a duplicate id or a `created_by` / `box_id` that names no row.
    async fn mint_requirement(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> Result<Requirement> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let minted = mint_in(&mut tx, area, new).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(minted)
    }

    /// MOD-118 M3 D1: `mint_in` per element, in batch order, in one transaction. The first
    /// refusal returns before the commit, so the dropped transaction takes every row, revision
    /// and counter of the batch with it. A later element's `FOR SHARE` read of a parent minted
    /// earlier in the batch sees it, the same transaction having written it; counter rows are
    /// locked in batch order (D3).
    ///
    /// # Errors
    ///
    /// `mint_in`'s, for the first element refused; [`StoreError::Constraint`]
    /// ([`requirement_batch_empty`]) for an empty batch.
    async fn mint_requirements(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> Result<Vec<Requirement>> {
        if batch.is_empty() {
            return Err(StoreError::Constraint(requirement_batch_empty()));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let mut minted = Vec::with_capacity(batch.len());
        for (area, new) in batch {
            minted.push(mint_in(&mut tx, area, new).await?);
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(minted)
    }

    /// `revise_requirement` with the patch's columns and reason, and an `amends` citation.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "requirement" }`; [`StoreError::Constraint`] for a
    /// withdrawn requirement ([`requirement_withdrawn`]) or an `amended_by` / author / box that
    /// names no row.
    async fn amend_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> Result<RequirementUpdate> {
        revise_requirement(
            &self.pool,
            id,
            expected_version,
            RequirementEdit {
                body: patch.body,
                rationale: patch.rationale,
                priority: patch.priority,
                state: None,
                author_id: patch.author_id,
                box_id: patch.box_id,
                reason: patch.reason,
                decided_by: amended_by,
                kind: CitationKind::Amends,
            },
        )
        .await
    }

    /// `revise_requirement` to `state = withdrawn`, reason `withdrawn`, and a `withdraws`
    /// citation.
    ///
    /// # Errors
    ///
    /// As [`amend_requirement`](WriteStore::amend_requirement), an already-withdrawn requirement
    /// included.
    async fn withdraw_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<RequirementUpdate> {
        revise_requirement(
            &self.pool,
            id,
            expected_version,
            RequirementEdit {
                body: None,
                rationale: None,
                priority: None,
                state: Some(RequirementState::Withdrawn),
                author_id,
                box_id,
                reason: "withdrawn".to_owned(),
                decided_by: withdrawn_by,
                kind: CitationKind::Withdraws,
            },
        )
        .await
    }

    /// Upserts a live citation at the requirement's current version (plan D10), one transaction.
    ///
    /// The requirement is read `FOR SHARE`, which a concurrent amend or withdraw's `FOR UPDATE`
    /// waits on: the state the withdrawn rule is decided against and the version the row is
    /// stamped with are the ones the citation commits beside. The upsert revives a tombstone and
    /// overwrites `proposed_by_step_id`.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }` then `{ entity: "requirement" }`;
    /// [`StoreError::Constraint`] for an `addresses` / `reserves` citation of a withdrawn
    /// requirement ([`withdrawn_requirement_cited`]) or a step that names no row (`23503`).
    async fn cite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> Result<ItemRequirement> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        sqlx::query_scalar!("SELECT 1 FROM item WHERE id = $1", item.as_uuid())
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            })?;
        let Some(cited) = sqlx::query!(
            r#"
            SELECT key     AS "key!",
                   state   AS "state: RequirementState",
                   version
              FROM requirement WHERE id = $1 FOR SHARE
            "#,
            requirement.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        else {
            return Err(StoreError::NotFound {
                entity: "requirement",
                id: requirement.to_string(),
            });
        };
        if cited.state == RequirementState::Withdrawn
            && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
        {
            return Err(StoreError::Constraint(withdrawn_requirement_cited(
                &cited.key, kind,
            )));
        }

        let row = sqlx::query_as!(
            ItemRequirement,
            r#"
            INSERT INTO item_requirement (item_id, requirement_id, kind, requirement_version,
                                          proposed_by_step_id)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (item_id, requirement_id, kind) DO UPDATE
               SET requirement_version = EXCLUDED.requirement_version,
                   proposed_by_step_id = EXCLUDED.proposed_by_step_id,
                   deleted_at          = NULL
            RETURNING item_id             AS "item_id: ItemId",
                      requirement_id      AS "requirement_id: RequirementId",
                      kind                AS "kind: CitationKind",
                      requirement_version,
                      proposed_by_step_id AS "proposed_by_step_id: StepId",
                      created_at,
                      updated_at,
                      deleted_at
            "#,
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
            cited.version,
            proposed_by.map(StepId::as_uuid),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// Tombstones a live citation: `deleted_at` is set, the row stays (plan D10).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item_requirement", id: citation_key(..) }` when no
    /// live row matches, a tombstone included.
    async fn uncite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<()> {
        let tombstoned = sqlx::query!(
            "UPDATE item_requirement SET deleted_at = clock_timestamp() \
              WHERE item_id = $1 AND requirement_id = $2 AND kind = $3 AND deleted_at IS NULL",
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if tombstoned == 0 {
            return Err(StoreError::NotFound {
                entity: "item_requirement",
                id: citation_key(item, requirement, kind),
            });
        }
        Ok(())
    }

    /// Re-stamps a live citation at the requirement's current version, which clears `suspect`
    /// (plan D11), one transaction.
    ///
    /// The requirement is read `FOR SHARE`, as in [`cite`](WriteStore::cite), so the withdrawn
    /// rule is decided against the state the re-stamp commits beside.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item_requirement", id: citation_key(..) }` when no
    /// live row matches, a tombstone included; then [`StoreError::Constraint`] for an
    /// `addresses` / `reserves` citation of a withdrawn requirement
    /// ([`withdrawn_requirement_cited`]), which `cite` would not stamp either (plan D10).
    async fn reconfirm(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> Result<ItemRequirement> {
        let not_found = || StoreError::NotFound {
            entity: "item_requirement",
            id: citation_key(item, requirement, kind),
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;

        let cited = sqlx::query!(
            r#"
            SELECT r.key   AS "key!",
                   r.state AS "state: RequirementState"
              FROM item_requirement ir
              JOIN requirement r ON r.id = ir.requirement_id
             WHERE ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
               AND ir.deleted_at IS NULL
               FOR SHARE OF r
            "#,
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(not_found)?;
        if cited.state == RequirementState::Withdrawn
            && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
        {
            return Err(StoreError::Constraint(withdrawn_requirement_cited(
                &cited.key, kind,
            )));
        }

        let row = sqlx::query_as!(
            ItemRequirement,
            r#"
            UPDATE item_requirement ir
               SET requirement_version = r.version
              FROM requirement r
             WHERE r.id = ir.requirement_id
               AND ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
               AND ir.deleted_at IS NULL
            RETURNING ir.item_id             AS "item_id!: ItemId",
                      ir.requirement_id      AS "requirement_id!: RequirementId",
                      ir.kind                AS "kind!: CitationKind",
                      ir.requirement_version AS "requirement_version!",
                      ir.proposed_by_step_id AS "proposed_by_step_id?: StepId",
                      ir.created_at          AS "created_at!",
                      ir.updated_at          AS "updated_at!",
                      ir.deleted_at          AS "deleted_at?"
            "#,
            item.as_uuid(),
            requirement.as_uuid(),
            kind.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(not_found)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    // -- MOD-42: the permission and control relay (plan D1-D5, D12-D14); the bodies are
    // `pg/relay.rs`'s (blueprint §2.10).

    async fn open_permission(&self, open: OpenPermission) -> Result<PermissionId> {
        super::relay::open_permission(self, open).await
    }

    async fn permission(&self, id: PermissionId) -> Result<Option<StepPermission>> {
        super::relay::permission(self, id).await
    }

    async fn apply_permission(
        &self,
        id: PermissionId,
        owner: Uuid,
    ) -> Result<Option<PermissionChoice>> {
        super::relay::apply_permission(self, id, owner).await
    }

    async fn settle_permissions(
        &self,
        session: RelaySessionId,
        to: PermissionStatus,
    ) -> Result<u64> {
        super::relay::settle_permissions(self, session, to).await
    }

    async fn request_cancel(
        &self,
        run: RunId,
        user: UserId,
        box_id: BoxId,
    ) -> Result<CancelRequest> {
        super::relay::request_cancel(self, run, user, box_id).await
    }

    async fn pending_commands(&self, owner: Uuid, box_id: BoxId) -> Result<Vec<RunCommand>> {
        super::relay::pending_commands(self, owner, box_id).await
    }

    async fn resolve_command(
        &self,
        id: RunCommandId,
        to: RunCommandStatus,
        resolution: Option<String>,
    ) -> Result<bool> {
        super::relay::resolve_command(self, id, to, resolution).await
    }

    async fn relay_view(&self, item: ItemId) -> Result<RelayView> {
        super::relay::relay_view(self, item).await
    }

    async fn answer_permission(
        &self,
        id: PermissionId,
        option_id: &str,
        user: UserId,
        box_id: BoxId,
    ) -> Result<AnswerOutcome> {
        super::relay::answer_permission(self, id, option_id, user, box_id).await
    }

    // ---- MOD-70 (plan D1-D5, D9): follow-ups, in `relay.rs` ----

    async fn request_follow_up(&self, new: NewFollowUp) -> Result<FollowUpRequest> {
        super::relay::request_follow_up(self, new).await
    }

    async fn open_follow_ups(
        &self,
        run: RunId,
        step: StepId,
        session: RelaySessionId,
        owner: Uuid,
    ) -> Result<bool> {
        super::relay::open_follow_ups(self, run, step, session, owner).await
    }

    async fn next_follow_up(
        &self,
        step: StepId,
        session: RelaySessionId,
    ) -> Result<Option<QueuedFollowUp>> {
        super::relay::next_follow_up(self, step, session).await
    }

    async fn settle_follow_up(
        &self,
        id: RunCommandId,
        owner: Uuid,
        to: FollowUpSettle,
    ) -> Result<SettleOutcome> {
        super::relay::settle_follow_up(self, id, owner, to).await
    }

    async fn close_follow_ups(
        &self,
        step: StepId,
        session: RelaySessionId,
        reason: &str,
    ) -> Result<u64> {
        super::relay::close_follow_ups(self, step, session, reason).await
    }

    async fn close_dropped_follow_ups(&self, run: RunId, owner: Uuid, reason: &str) -> Result<u64> {
        super::relay::close_dropped_follow_ups(self, run, owner, reason).await
    }

    // ---- MOD-11 (D13) ----

    /// D13: [`write_document`](WriteStore::write_document) for the step's own item, one
    /// transaction: `step_scope` (the step and its run, `FOR SHARE OF s, r`), the own-item
    /// check, then the item `FOR UPDATE` and `insert_document` — `park_step`'s step → run → item
    /// order, so the two never deadlock
    /// (`pg_criteria.rs::a_step_document_racing_a_park_never_deadlocks`).
    ///
    /// # Errors
    ///
    /// As [`WriteStore::write_step_document`].
    async fn write_step_document(&self, fence: StepFence, new: NewDocument) -> Result<Document> {
        let Some(step) = new.produced_by_step_id else {
            return Err(StoreError::Constraint(document_needs_a_step()));
        };
        if let Some(refusal) = step_document_refusal(&new) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        if scope.item != Some(new.item_id) {
            return Err(StoreError::Constraint(step_writes_own_item(
                step,
                new.item_id,
            )));
        }

        sqlx::query_scalar!(
            "SELECT 1 FROM item WHERE id = $1 FOR UPDATE",
            new.item_id.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: new.item_id.to_string(),
        })?;

        let written = insert_document(&mut tx, new).await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// D13: [`add_note`](WriteStore::add_note)'s insert after `step_scope` and the own-item
    /// check, one transaction. No explicit item lock: the foreign key's `FOR KEY SHARE` on `item`
    /// comes after the run, which keeps the order.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::add_step_note`].
    async fn add_step_note(&self, fence: StepFence, note: NewNote) -> Result<Note> {
        let Some(step) = note.via_step_id else {
            return Err(StoreError::Constraint(note_needs_a_step()));
        };
        if let Some(refusal) = step_note_refusal(&note) {
            return Err(StoreError::Constraint(refusal));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        if scope.item != Some(note.item_id) {
            return Err(StoreError::Constraint(step_writes_own_item(
                step,
                note.item_id,
            )));
        }

        let row = sqlx::query_as!(
            Note,
            r#"
            INSERT INTO item_note (id, item_id, body, created_by, box_id, via_step_id, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING id          AS "id: htui_core::model::NoteId",
                      item_id     AS "item_id: ItemId",
                      body,
                      created_by  AS "created_by: UserId",
                      box_id      AS "box_id: BoxId",
                      via_step_id AS "via_step_id: StepId",
                      created_at
            "#,
            note.id.as_uuid(),
            note.item_id.as_uuid(),
            note.body,
            note.created_by.as_uuid(),
            note.box_id.map(BoxId::as_uuid),
            note.via_step_id.map(StepId::as_uuid),
            note.created_at,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// D13, B-6: the upsert, one transaction after `step_scope`, the own-item check and `to`'s
    /// reach (MOD-147 D3: the step's project, its workspaces' scope rows and members), then the
    /// MOD-150 link rules (D4, under D3's advisory locks: one database-wide key for `parent`, one
    /// key per proposing item for `duplicates`, review R1). A live row keeps its
    /// proposer; a tombstone revives with the step as proposer.
    /// `updated_at` is the `BEFORE UPDATE` trigger's.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::propose_link`].
    async fn propose_link(&self, fence: StepFence, link: ProposeLink) -> Result<ItemLink> {
        if link.from == link.to {
            return Err(StoreError::Constraint(self_link(link.from)));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        // MOD-147 D3: `to` is reachable from the step's project. The shared link queries are
        // boxed here and in `close_out`: inline they grow both futures, and with them every
        // conformance case's poll on the 2 MiB debug test stack (MOD-137).
        if !Box::pin(link_reaches(&mut tx, link.to, scope.project)).await? {
            return Err(StoreError::Constraint(link_outside_reach(link.to)));
        }
        // MOD-150 D3: parent writes are serialised database-wide (one key: parent writes are rare
        // and cycles cross projects), so the walks below see every committed parent link.
        // `duplicates` writes are serialised per proposing item (review R1): the upsert's
        // `ON CONFLICT` absorbs only a primary-key conflict, so without the lock a concurrent
        // identical first-time proposal trips uq_item_link_one_canonical (23505) instead of
        // upserting. Under READ COMMITTED each statement after the lock reads a fresh snapshot.
        // This is `claim_command`'s statement text verbatim, so it reuses that query's `.sqlx`
        // entry; the key is built here.
        let lock_key = match link.kind {
            LinkKind::Parent => Some("item_link:parent".to_owned()),
            LinkKind::Duplicates => Some(format!("item_link:duplicates:{}", link.from)),
            _ => None,
        };
        if let Some(lock_key) = lock_key {
            Box::pin(advisory_xact_lock(&mut tx, lock_key)).await?;
        }
        // MOD-150 D4: one live parent, one live canonical. A live row with the same `to` is the
        // upsert below; a tombstone's revival is checked like an insert. uq_item_link_one_parent
        // and uq_item_link_one_canonical back both checks (D5).
        if matches!(link.kind, LinkKind::Parent | LinkKind::Duplicates) {
            let current = Box::pin(live_other_link(&mut tx, link.from, link.kind, link.to)).await?;
            if let Some(current) = current {
                return Err(StoreError::Constraint(if link.kind == LinkKind::Parent {
                    second_parent(link.from, current)
                } else {
                    second_canonical(link.from, current)
                }));
            }
        }
        if link.kind == LinkKind::Parent {
            // Each walk stops at MAX_PARENT_DEPTH + 1 levels, as MemStore's does: the guard ends a
            // cycle another writer left behind, and both stores report the same depth.
            let levels = i32::from(MAX_PARENT_DEPTH) + 1;
            // `to` and its ancestors (level 1 is `to`); `cycle` when `from` is among them.
            let above = sqlx::query!(
                r#"
                WITH RECURSIVE up(item_id, n) AS (
                        SELECT $1::uuid, 1
                    UNION ALL
                        SELECT l.to_item_id, up.n + 1
                          FROM up
                          JOIN item_link l ON l.from_item_id = up.item_id
                         WHERE l.kind = 'parent' AND l.deleted_at IS NULL AND up.n < $3
                )
                SELECT COALESCE(bool_or(item_id = $2), FALSE) AS "cycle!",
                       MAX(n)                                AS "levels!"
                  FROM up
                "#,
                link.to.as_uuid(),
                link.from.as_uuid(),
                levels,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if above.cycle {
                return Err(StoreError::Constraint(parent_cycle(link.from, link.to)));
            }
            // The height of `from`'s subtree (level 1 is `from`): live parent links pointing at it.
            let below = sqlx::query_scalar!(
                r#"
                WITH RECURSIVE down(item_id, n) AS (
                        SELECT $1::uuid, 1
                    UNION ALL
                        SELECT l.from_item_id, down.n + 1
                          FROM down
                          JOIN item_link l ON l.to_item_id = down.item_id
                         WHERE l.kind = 'parent' AND l.deleted_at IS NULL AND down.n < $2
                )
                SELECT MAX(n) AS "levels!" FROM down
                "#,
                link.from.as_uuid(),
                levels,
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            let depth = usize::try_from(above.levels + below).unwrap_or(usize::MAX);
            if depth > usize::from(MAX_PARENT_DEPTH) {
                return Err(StoreError::Constraint(parent_too_deep(depth)));
            }
        }

        let row = Box::pin(upsert_link(
            &mut tx,
            link.from,
            link.to,
            link.kind,
            Some(link.step),
        ))
        .await?;

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// D13, B-5: tombstones the live link when a step of `link.step`'s run proposed it, one
    /// transaction after `step_scope` and the own-item check; a miss is told apart by one
    /// re-read of the live row.
    ///
    /// # Errors
    ///
    /// As [`WriteStore::withdraw_link`].
    async fn withdraw_link(&self, fence: StepFence, link: WithdrawLink) -> Result<ItemLink> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }

        let row = sqlx::query_as!(
            ItemLink,
            r#"
            UPDATE item_link SET deleted_at = clock_timestamp()
             WHERE from_item_id = $1 AND to_item_id = $2 AND kind = $3 AND deleted_at IS NULL
               AND proposed_by_step_id IN (SELECT id FROM run_step WHERE run_id = $4)
            RETURNING from_item_id        AS "from_item_id: ItemId",
                      to_item_id          AS "to_item_id: ItemId",
                      kind                AS "kind: LinkKind",
                      proposed_by_step_id AS "proposed_by_step_id: StepId",
                      created_at,
                      updated_at,
                      deleted_at
            "#,
            link.from.as_uuid(),
            link.to.as_uuid(),
            link.kind.as_str(),
            scope.run.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let Some(row) = row else {
            let live = sqlx::query_scalar!(
                "SELECT 1 FROM item_link \
                  WHERE from_item_id = $1 AND to_item_id = $2 AND kind = $3 AND deleted_at IS NULL",
                link.from.as_uuid(),
                link.to.as_uuid(),
                link.kind.as_str(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            let key = link_key(link.from, link.to, link.kind);
            return Err(if live.is_some() {
                StoreError::Constraint(link_not_proposed_by_run(&key))
            } else {
                StoreError::NotFound {
                    entity: "item_link",
                    id: key,
                }
            });
        };

        tx.commit().await.map_err(map_sqlx)?;
        Ok(row)
    }

    /// MOD-150 M3 D4: one transaction: `step_scope`, the own item, then
    /// `propose_document_link_in` (the owner and its reach, the kind and version, the item's
    /// advisory lock, the pin check, the upsert on `uq_item_artifact_link`).
    ///
    /// # Errors
    ///
    /// As [`WriteStore::propose_document_link`].
    async fn propose_document_link(
        &self,
        fence: StepFence,
        link: ProposeDocumentLink,
    ) -> Result<DocumentLink> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let written = Box::pin(propose_document_link_in(&mut tx, &scope, &link)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(written)
    }

    /// MOD-150 M3 D4: one transaction: `step_scope`, the own item, then
    /// `withdraw_document_link_in` (the owner, the item's advisory lock, the live link, its
    /// proposer, the tombstone).
    ///
    /// # Errors
    ///
    /// As [`WriteStore::withdraw_document_link`].
    async fn withdraw_document_link(
        &self,
        fence: StepFence,
        link: WithdrawDocumentLink,
    ) -> Result<DocumentLink> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, link.step, fence).await?;
        if scope.item != Some(link.from) {
            return Err(StoreError::Constraint(step_writes_own_item(
                link.step, link.from,
            )));
        }
        let withdrawn = Box::pin(withdraw_document_link_in(&mut tx, &scope, &link)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(withdrawn)
    }

    /// B-4: the item of `project` keyed `key`, on the pool. A key holding a NUL is `None` before
    /// the query, which Postgres would fail on the parameter (`22021`). MOD-147 D2: a qualified
    /// `slug:KEY` (split at the last `:`) is looked up by slug instead, `@workspace` naming the
    /// workspace's scope row; an unknown slug or an empty half is `None`.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn item_by_key(&self, project: ProjectId, key: &str) -> Result<Option<ItemId>> {
        if key.contains('\0') {
            return Ok(None);
        }
        // MOD-147 D2: a qualified `slug:KEY` names its project by slug, and `project` is ignored.
        match split_qualified(key) {
            (None, key) => sqlx::query_scalar!(
                r#"SELECT id AS "id: ItemId" FROM item WHERE project_id = $1 AND key = $2"#,
                project.as_uuid(),
                key,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx),
            (Some(slug), key) => sqlx::query_scalar!(
                r#"
                SELECT i.id AS "id: ItemId"
                  FROM item i JOIN project p ON p.id = i.project_id
                 WHERE p.slug = $1 AND i.key = $2
                "#,
                slug,
                key,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx),
        }
    }

    /// MOD-78 D1: one plain read on the pool. There is no `FOR SHARE`: the answer is a snapshot
    /// either way, and a lock would queue behind `claim_run`'s and the fenced writes' row locks.
    /// The predicate is the fenced writes' `IS NOT DISTINCT FROM`.
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "run" }` when no row matches; the backend's own failures.
    async fn lease_holds(&self, run: RunId, fence: StepFence) -> Result<bool> {
        sqlx::query_scalar!(
            r#"SELECT lease_owner IS NOT DISTINCT FROM $2 AS "holds!" FROM run WHERE id = $1"#,
            run.as_uuid(),
            fence.owner(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run.to_string(),
        })
    }

    /// D14, B-16: the shape refusal, then [`WriteStore::record_command_run`]'s check and insert
    /// with the heartbeat stamped `clock_timestamp()` in the same statement (R-3: a waiter that
    /// dies before its first claim is reaped like one that dies later). Like
    /// `record_command_run`, it takes no lock on `run` or `run_step` beyond the foreign key's
    /// `FOR KEY SHARE`, so no `park_step` cycle (T1's 40P01).
    ///
    /// # Errors
    ///
    /// `Constraint(command_not_queued())`, then `record_command_run`'s.
    async fn enqueue_command(&self, new: NewCommandRun) -> Result<CommandRun> {
        if new.status != CommandRunStatus::Queued
            || new.started_at.is_some()
            || new.finished_at.is_some()
            || new.exit_code.is_some()
            || new.output.is_some()
        {
            return Err(StoreError::Constraint(command_not_queued()));
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        step_exists(&mut tx, new.run_step_id).await?;
        sqlx::query!(
            "INSERT INTO command_run (id, run_step_id, box_id, class, command, cwd, status, \
             queued_at, heartbeat_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, clock_timestamp())",
            new.id.as_uuid(),
            new.run_step_id.as_uuid(),
            new.box_id.as_uuid(),
            new.class,
            new.command,
            new.cwd,
            new.status.as_str(),
            new.queued_at,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(CommandRun::from(new))
    }

    /// D14 (blueprint §2.4): one transaction. The row `FOR UPDATE` decides `NotFound` and the
    /// not-`queued` refusal, and is beaten (R-3: its waiter is alive); then
    /// `pg_advisory_xact_lock` on the `(box, class)` pair, so two claimants of one pair count and
    /// admit one at a time across processes; then the pair's stale `running` rows are failed
    /// (OQ-3) and its stale `queued` rows cancelled (R-3), and the row is admitted when fewer
    /// than `limit` run and it is the oldest `queued`. A claim locks no `run` or `item` row; two
    /// claimants of different rows of one pair each hold only their own row when they meet on
    /// the advisory lock, so there is no cycle — and the `queued` reap skips a row another
    /// claimant holds (`SKIP LOCKED`: that waiter is alive), so it never waits on one. The reap
    /// commits whether or not the row is admitted.
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "command_run" }`; `Constraint(command_not_claimable(status))`.
    async fn claim_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        limit: u32,
    ) -> Result<Option<CommandRun>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let row = sqlx::query!(
            r#"SELECT box_id AS "box_id: BoxId", class, status AS "status: CommandRunStatus"
                 FROM command_run WHERE id = $1 FOR UPDATE"#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "command_run",
            id: id.to_string(),
        })?;
        if row.status != CommandRunStatus::Queued {
            return Err(StoreError::Constraint(command_not_claimable(row.status)));
        }
        // R-3: asking is the queued row's beat.
        sqlx::query!(
            "UPDATE command_run SET heartbeat_at = clock_timestamp() WHERE id = $1",
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
            format!("{}/{}", row.box_id, row.class),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let stale_after = COMMAND_STALE_AFTER.num_microseconds().unwrap_or(i64::MAX);
        sqlx::query!(
            "UPDATE command_run \
                SET status = 'failed', finished_at = clock_timestamp(), \
                    output = COALESCE(output || E'\\n', '') || $3 \
              WHERE box_id = $1 AND class = $2 AND status = 'running' \
                AND COALESCE(heartbeat_at, started_at, queued_at) \
                    < clock_timestamp() - $4::bigint * interval '1 microsecond'",
            row.box_id.as_uuid(),
            row.class,
            reaped_note(),
            stale_after,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        // R-3: the pair's `queued` rows whose waiter stopped asking. A `NULL` heartbeat (a row
        // `record_command_run` wrote `queued`) is never stale.
        sqlx::query!(
            "UPDATE command_run \
                SET status = 'cancelled', finished_at = clock_timestamp(), \
                    output = COALESCE(output || E'\\n', '') || $3 \
              WHERE id IN (SELECT id FROM command_run \
                            WHERE box_id = $1 AND class = $2 AND status = 'queued' \
                              AND heartbeat_at \
                                  < clock_timestamp() - $4::bigint * interval '1 microsecond' \
                              FOR UPDATE SKIP LOCKED)",
            row.box_id.as_uuid(),
            row.class,
            reaped_note(),
            stale_after,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let running = sqlx::query_scalar!(
            r#"SELECT count(*) AS "running!" FROM command_run
                WHERE box_id = $1 AND class = $2 AND status = 'running'"#,
            row.box_id.as_uuid(),
            row.class,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let oldest = sqlx::query_scalar!(
            r#"SELECT id AS "id: CommandRunId" FROM command_run
                WHERE box_id = $1 AND class = $2 AND status = 'queued'
                ORDER BY queued_at, id LIMIT 1"#,
            row.box_id.as_uuid(),
            row.class,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if running >= i64::from(limit.max(1)) || oldest != Some(id) {
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(None);
        }

        let admitted = sqlx::query_as!(
            CommandRun,
            r#"
            UPDATE command_run
               SET status = 'running', claimed_by = $2, started_at = clock_timestamp(),
                   heartbeat_at = clock_timestamp()
             WHERE id = $1
            RETURNING id          AS "id: CommandRunId",
                      run_step_id AS "run_step_id: StepId",
                      box_id      AS "box_id: BoxId",
                      class,
                      command,
                      cwd,
                      status      AS "status: CommandRunStatus",
                      exit_code,
                      output,
                      queued_at,
                      started_at,
                      finished_at
            "#,
            id.as_uuid(),
            claimant,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(admitted))
    }

    /// D14: the claimant's beat, one statement on the pool.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn beat_command(&self, id: CommandRunId, claimant: Uuid) -> Result<bool> {
        let done = sqlx::query!(
            "UPDATE command_run SET heartbeat_at = clock_timestamp() \
              WHERE id = $1 AND claimed_by = $2 AND status = 'running'",
            id.as_uuid(),
            claimant,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(done.rows_affected() == 1)
    }

    /// D14: the claimant's end of a row, one statement on the pool; the status is refused first.
    ///
    /// # Errors
    ///
    /// `Constraint(command_finish_status(status))` for `queued | running`.
    async fn finish_command(
        &self,
        id: CommandRunId,
        claimant: Uuid,
        status: CommandRunStatus,
        exit_code: Option<i32>,
        output: Option<String>,
    ) -> Result<bool> {
        if matches!(status, CommandRunStatus::Queued | CommandRunStatus::Running) {
            return Err(StoreError::Constraint(command_finish_status(status)));
        }
        let done = sqlx::query!(
            "UPDATE command_run \
                SET status = $3, exit_code = $4, output = $5, finished_at = clock_timestamp() \
              WHERE id = $1 AND claimed_by = $2 AND status = 'running'",
            id.as_uuid(),
            claimant,
            status.as_str(),
            exit_code,
            output,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(done.rows_affected() == 1)
    }

    /// D14: `queued | running → cancelled`; zero rows re-read the id to tell `NotFound` from a
    /// terminal row.
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "command_run" }`.
    async fn cancel_command(&self, id: CommandRunId) -> Result<bool> {
        let done = sqlx::query!(
            "UPDATE command_run SET status = 'cancelled', finished_at = clock_timestamp() \
              WHERE id = $1 AND status IN ('queued', 'running')",
            id.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if done.rows_affected() == 1 {
            return Ok(true);
        }
        sqlx::query_scalar!("SELECT 1 FROM command_run WHERE id = $1", id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "command_run",
                id: id.to_string(),
            })?;
        Ok(false)
    }

    /// MOD-152 D5: the log upserted by its row id; the text is refused over
    /// [`COMMAND_LOG_STORE_MAX`] before any write, and an unknown row is `NotFound` (the
    /// `INSERT ... SELECT` from `command_run` writes no row for it).
    ///
    /// # Errors
    ///
    /// `NotFound { entity: "command_run" }`; `Constraint(command_log_too_large)`.
    async fn put_command_log(&self, log: CommandLog) -> Result<()> {
        if log.text.len() > COMMAND_LOG_STORE_MAX {
            return Err(StoreError::Constraint(command_log_too_large(
                log.text.len(),
            )));
        }
        let total_bytes = i64::try_from(log.total_bytes).unwrap_or(i64::MAX);
        let done = sqlx::query!(
            "INSERT INTO command_log (command_run_id, text, truncated, total_bytes, written_at) \
             SELECT id, $2, $3, $4, $5 FROM command_run WHERE id = $1 \
             ON CONFLICT (command_run_id) DO UPDATE \
                SET text = EXCLUDED.text, truncated = EXCLUDED.truncated, \
                    total_bytes = EXCLUDED.total_bytes, written_at = EXCLUDED.written_at",
            log.command_run_id.as_uuid(),
            log.text,
            log.truncated,
            total_bytes,
            log.written_at,
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?;
        if done.rows_affected() == 1 {
            return Ok(());
        }
        Err(StoreError::NotFound {
            entity: "command_run",
            id: log.command_run_id.to_string(),
        })
    }

    /// MOD-152 D5: a row of `run` (through `run_step.run_id`) and its log. `id: None` is the latest
    /// by `(queued_at, id)`, the order `command_runs` reads in.
    ///
    /// # Errors
    ///
    /// The backend's own failures only.
    async fn command_log_of_run(
        &self,
        run: RunId,
        id: Option<CommandRunId>,
    ) -> Result<Option<StoredCommandLog>> {
        let row = sqlx::query!(
            r#"
            SELECT c.id          AS "id: CommandRunId",
                   c.run_step_id AS "run_step_id: StepId",
                   c.box_id      AS "box_id: BoxId",
                   c.class,
                   c.command,
                   c.cwd,
                   c.status      AS "status: CommandRunStatus",
                   c.exit_code,
                   c.output,
                   c.queued_at,
                   c.started_at,
                   c.finished_at,
                   l.text        AS "log_text?",
                   l.truncated   AS "log_truncated?",
                   l.total_bytes AS "log_total_bytes?",
                   l.written_at  AS "log_written_at?"
              FROM command_run c
              JOIN run_step s ON s.id = c.run_step_id
              LEFT JOIN command_log l ON l.command_run_id = c.id
             WHERE s.run_id = $1 AND ($2::uuid IS NULL OR c.id = $2)
             ORDER BY c.queued_at DESC, c.id DESC
             LIMIT 1
            "#,
            run.as_uuid(),
            id.map(CommandRunId::as_uuid),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(row.map(|row| StoredCommandLog {
            log: match (
                row.log_text,
                row.log_truncated,
                row.log_total_bytes,
                row.log_written_at,
            ) {
                (Some(text), Some(truncated), Some(total_bytes), Some(written_at)) => {
                    Some(CommandLog {
                        command_run_id: row.id,
                        text,
                        truncated,
                        total_bytes: u64::try_from(total_bytes).unwrap_or(0),
                        written_at,
                    })
                }
                _ => None,
            },
            row: CommandRun {
                id: row.id,
                run_step_id: row.run_step_id,
                box_id: row.box_id,
                class: row.class,
                command: row.command,
                cwd: row.cwd,
                status: row.status,
                exit_code: row.exit_code,
                output: row.output,
                queued_at: row.queued_at,
                started_at: row.started_at,
                finished_at: row.finished_at,
            },
        }))
    }

    async fn open_permissions(&self, scope: &Scope) -> Result<Vec<WaitingPermission>> {
        super::relay::open_permissions(self, scope).await
    }

    // -- MOD-163 M1: project memory entries (plan D3-D6; blueprint T3.4)

    /// One statement (row and revision 1) on its own connection, so a refusal needs no
    /// rollback before `memory_write_refused` reads the subject's holder.
    async fn create_memory_entry(
        &self,
        project: ProjectId,
        new: NewMemoryEntry,
    ) -> Result<MemoryEntry> {
        let inserted = {
            let mut conn = self.pool.acquire().await.map_err(map_sqlx)?;
            insert_memory_entry(&mut conn, project, &new).await
        };
        match inserted {
            Ok(Some(entry)) => Ok(entry),
            Ok(None) => Err(StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            }),
            Err(err) => Err(memory_write_refused(
                &self.pool,
                err,
                project,
                new.subject.as_str(),
                new.id,
                Some(new.id),
            )
            .await),
        }
    }

    /// `memory_cas_head`'s three decisions, then one statement that keeps the state, re-stamps
    /// `confirmed_at`, sets the usage baseline to the counters, marks a run's entry
    /// `person_touched` (MOD-166 D3, D5) and writes the `amended` revision (plan D3, D6).
    async fn amend_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        patch: MemoryPatch,
    ) -> Result<MemoryUpdate> {
        let subject = patch.subject.map(MemorySubject::into_string);
        let edit = MemoryEdit {
            kind: patch.kind,
            subject: subject.clone(),
            body: patch.body.map(MemoryBody::into_string),
            restamp: true,
            touch: MemoryTouch::RunEntry,
            rebaseline: true,
            author_id: Some(patch.author_id),
            box_id: patch.box_id,
            ..MemoryEdit::untouched("amended")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, subject).await
    }

    /// `memory_cas_head`'s three decisions, then `active | suspect → retired` with its revision;
    /// `confirmed_at` stays (plan D3, D6).
    async fn retire_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            state: Some(MemoryState::Retired),
            author_id: Some(author_id),
            box_id,
            ..MemoryEdit::untouched("retired")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// One transaction (plan D6, blueprint P-2): `memory_cas_head` on the old entry, then the
    /// old entry moves to `superseded` naming `new.id` (freeing its subject), then the new entry
    /// is inserted in the old one's project. `superseded_by`'s FK is deferred to `COMMIT`, where
    /// it holds. Any refusal rolls both halves back.
    async fn supersede_memory_entry(
        &self,
        old: MemoryEntryId,
        expected_version: i32,
        new: NewMemoryEntry,
    ) -> Result<MemorySupersede> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let head = match memory_cas_head(&mut tx, old, expected_version, None).await? {
            Ok(head) => head,
            Err((head, ancestor)) => return Ok(MemorySupersede::Diverged { head, ancestor }),
        };

        let edit = MemoryEdit::superseded_by(new.id, new.created_by, new.box_id);
        let written = match apply_memory_edit(&mut tx, old, edit).await {
            Ok(Some(moved)) => insert_memory_entry(&mut tx, head.project_id, &new)
                .await
                .map(|inserted| inserted.map(|created| (moved, created))),
            Ok(None) => Ok(None),
            Err(err) => Err(err),
        };
        let (moved, created) = match written {
            Ok(Some(pair)) => pair,
            // Impossible: the old row is locked `FOR UPDATE`, and its project is held by the
            // row's own foreign key.
            Ok(None) => {
                return Err(StoreError::Backend(format!(
                    "memory entry `{old}` or its project `{}` vanished under the row lock this \
                     transaction holds",
                    head.project_id
                )));
            }
            Err(err) => {
                tx.rollback().await.map_err(map_sqlx)?;
                return Err(memory_write_refused(
                    &self.pool,
                    err,
                    head.project_id,
                    new.subject.as_str(),
                    old,
                    Some(new.id),
                )
                .await);
            }
        };

        tx.commit().await.map_err(map_sqlx)?;
        Ok(MemorySupersede::Superseded {
            old: moved,
            new: created,
        })
    }

    /// One transaction (MOD-164 D4): the step `FOR NO KEY UPDATE`, then `step_scope` (`FOR
    /// SHARE` on the step and its run), the capture-stage check, the evidence check, the cap, then
    /// the folded subject's live holder `FOR UPDATE`. The first lock serializes two writes on one
    /// step, so the cap's count cannot be read twice before either inserts (review L2); it is taken
    /// before `step_scope`, never as an upgrade after it: two transactions both holding `FOR
    /// SHARE` would deadlock upgrading. `FOR NO KEY UPDATE` leaves the step's `FOR KEY SHARE`
    /// (the foreign keys' lock) free. A holder [`run_memory_held_by_a_person`] answers
    /// `PersonHolds`; with `new.supersedes` set, a holder (locked) that is not that entry at that
    /// version, or none, is [`MEMORY_SUPERSEDE_MOVED`]; any other is superseded by
    /// `apply_memory_edit` before the new entry is inserted (`superseded_by`'s FK is deferred to
    /// `COMMIT`). Any refusal rolls back, then `memory_write_refused` names it.
    async fn write_run_memory(
        &self,
        fence: StepFence,
        step: StepId,
        new: NewRunMemory,
    ) -> Result<RunMemoryWrite> {
        let evidence = serde_json::to_value(&new.evidence).map_err(|err| {
            StoreError::Backend(format!("memory evidence did not serialise: {err}"))
        })?;
        let cited: Vec<Uuid> = new
            .evidence
            .citations
            .iter()
            .map(|citation| citation.step_id.as_uuid())
            .collect();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        sqlx::query!(
            "SELECT 1 AS one FROM run_step WHERE id = $1 FOR NO KEY UPDATE",
            step.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        let facts = capture_facts(&mut tx, step).await?;
        if facts.role != StepRole::Stage
            || !matches!(
                facts.node_key.as_deref(),
                Some(CAPTURE_KEY | REVALIDATE_KEY)
            )
        {
            return Err(StoreError::Constraint(
                MEMORY_NEEDS_A_CAPTURE_STEP.to_owned(),
            ));
        }
        let inside = sqlx::query_scalar!(
            r#"
            SELECT cardinality($2::uuid[]) > 0
               AND NOT EXISTS (
                   SELECT 1 FROM unnest($2::uuid[]) AS c(id)
                    WHERE NOT EXISTS (
                          SELECT 1 FROM run_step s WHERE s.id = c.id AND s.run_id = $1))
                AS "inside!"
            "#,
            scope.run.as_uuid(),
            &cited,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if !inside {
            return Err(StoreError::Constraint(
                MEMORY_EVIDENCE_OUTSIDE_THE_RUN.to_owned(),
            ));
        }
        if let Some(pin) = &new.pin {
            if !memory_pin_is_well_formed(pin) {
                return Err(StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()));
            }
            let project = sqlx::query_scalar!(
                r#"SELECT project_id AS "project_id: ProjectId" FROM repo WHERE id = $1 FOR KEY SHARE"#,
                pin.repo_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if project != Some(scope.project) {
                return Err(StoreError::Constraint(
                    MEMORY_PIN_OUTSIDE_THE_PROJECT.to_owned(),
                ));
            }
        }
        let cited = match scope.item {
            Some(item) => sqlx::query_as!(
                RequirementStamp,
                r#"
                SELECT r.id AS "requirement_id: RequirementId", r.key, r.version
                  FROM item_requirement c JOIN requirement r ON r.id = c.requirement_id
                 WHERE c.item_id = $1 AND c.deleted_at IS NULL
                "#,
                item.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            None => Vec::new(),
        };
        let carry: Vec<Uuid> = new.carry_stamps.iter().map(|id| id.as_uuid()).collect();
        let carried = sqlx::query_as!(
            RequirementStamp,
            r#"
            SELECT r.id AS "requirement_id: RequirementId", r.key, r.version
              FROM unnest($1::uuid[]) WITH ORDINALITY AS c(id, ord)
              JOIN requirement r ON r.id = c.id
             ORDER BY c.ord
            "#,
            &carry,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let stamps = serde_json::to_value(run_memory_carried_stamps(
            run_memory_stamps(&new.requirements, &cited),
            &carried,
        ))
        .map_err(|err| StoreError::Backend(format!("memory stamps did not serialise: {err}")))?;
        if facts.written >= i64::from(MEMORY_RUN_WRITE_CAP) {
            return Ok(RunMemoryWrite::CapReached {
                cap: MEMORY_RUN_WRITE_CAP,
            });
        }
        let holder = sqlx::query!(
            r#"
            SELECT id             AS "id: MemoryEntryId",
                   source         AS "source: MemorySource",
                   person_touched,
                   version
              FROM memory_entry
             WHERE project_id = $1 AND state IN ('active','suspect')
               AND lower(btrim(subject)) = lower(btrim($2::text))
             ORDER BY id LIMIT 1
               FOR UPDATE
            "#,
            scope.project.as_uuid(),
            new.subject.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        // MOD-166 M2 D3: an amend supersedes exactly the entry, at exactly the version, it read;
        // a person's holder still answers `PersonHolds` below, first.
        if let Some(expected) = new.supersedes {
            let held = holder.as_ref().is_some_and(|holder| {
                run_memory_held_by_a_person(holder.source, holder.person_touched)
            });
            if !held && holder.as_ref().map(|holder| (holder.id, holder.version)) != Some(expected)
            {
                return Err(StoreError::Constraint(MEMORY_SUPERSEDE_MOVED.to_owned()));
            }
        }
        let old = match holder {
            Some(holder) if run_memory_held_by_a_person(holder.source, holder.person_touched) => {
                return Ok(RunMemoryWrite::PersonHolds {
                    existing: holder.id,
                });
            }
            Some(holder) => {
                let edit = MemoryEdit::superseded_by(new.id, facts.started_by, facts.lease_box_id);
                match apply_memory_edit(&mut tx, holder.id, edit).await {
                    Ok(Some(moved)) => Ok(Some(moved)),
                    Ok(None) => {
                        return Err(StoreError::Backend(format!(
                            "memory entry `{}` vanished under the row lock this transaction holds",
                            holder.id
                        )));
                    }
                    Err(err) => Err(err),
                }
            }
            None => Ok(None),
        };
        let written = match old {
            Ok(old) => {
                insert_run_memory_entry(&mut tx, &scope, step, &facts, &new, &evidence, &stamps)
                    .await
                    .map(|created| (old, created))
            }
            Err(err) => Err(err),
        };
        let (old, created) = match written {
            Ok(pair) => pair,
            Err(err) => {
                tx.rollback().await.map_err(map_sqlx)?;
                return Err(memory_write_refused(
                    &self.pool,
                    err,
                    scope.project,
                    new.subject.as_str(),
                    new.id,
                    Some(new.id),
                )
                .await);
            }
        };
        tx.commit().await.map_err(map_sqlx)?;
        Ok(match old {
            Some(old) => RunMemoryWrite::Superseded { old, new: created },
            None => RunMemoryWrite::Created(created),
        })
    }

    // ---- MOD-166 M1: memory freshness (blueprint D4) ------------------------------------------

    /// One read; an id with no row is absent.
    async fn requirement_versions(
        &self,
        ids: &[RequirementId],
    ) -> Result<BTreeMap<RequirementId, i32>> {
        let ids: Vec<Uuid> = ids.iter().map(|id| id.as_uuid()).collect();
        let rows = sqlx::query!(
            r#"SELECT id AS "id: RequirementId", version FROM requirement WHERE id = ANY($1)"#,
            &ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows.into_iter().map(|row| (row.id, row.version)).collect())
    }

    /// `memory_cas_head`'s three decisions, then an `active` head (and an untrusted one for
    /// `usage`), then one statement: `suspect` with why and since, and the sweep's authorless
    /// `suspect_<reason>` revision.
    async fn flag_memory_suspect(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reason: SuspectReason,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            state: Some(MemoryState::Suspect),
            suspect: Some(Some((reason, at.trunc_subsecs(TIMESTAMPTZ_DIGITS)))),
            gate: if reason == SuspectReason::Usage {
                MemoryGate::ActiveUntrusted
            } else {
                MemoryGate::Active
            },
            box_id,
            ..MemoryEdit::untouched(match reason {
                SuspectReason::Pin => "suspect_pin",
                SuspectReason::Requirement => "suspect_requirement",
                SuspectReason::Usage => "suspect_usage",
            })
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// `memory_cas_head`'s three decisions, then [`memory_auto_retirable`] on the locked head,
    /// then one statement: `retired`, the suspicion and `confirmed_at` kept, and the sweep's
    /// authorless `auto_retired` revision.
    async fn auto_retire_memory(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        period: TimeDelta,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            state: Some(MemoryState::Retired),
            gate: MemoryGate::AutoRetirable {
                period,
                at: at.trunc_subsecs(TIMESTAMPTZ_DIGITS),
            },
            box_id,
            ..MemoryEdit::untouched("auto_retired")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// A blank commit refused before anything is read, then `memory_cas_head`'s three
    /// decisions, then a pin to move on an unpinned entry, then one statement: `active`, the
    /// suspicion cleared, the stamps re-stamped from `requirement` (a gone one dropped), the
    /// baseline set to the counters, `confirmed_at = now()`, person-touched, the pin's commit
    /// (trimmed) and box moved if asked, and the `reconfirmed` revision.
    async fn reconfirm_memory_entry(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        reconfirm: MemoryReconfirm,
    ) -> Result<MemoryUpdate> {
        let pin_commit = match reconfirm.pin_commit.as_deref() {
            Some(raw) => Some(
                memory_pin_commit(raw)
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned(),
            ),
            None => None,
        };
        let edit = MemoryEdit {
            state: Some(MemoryState::Active),
            restamp: true,
            touch: MemoryTouch::Always,
            suspect: Some(None),
            pin_commit: pin_commit.map(|commit| (commit, reconfirm.box_id)),
            restamp_requirements: true,
            rebaseline: true,
            author_id: Some(reconfirm.author_id),
            box_id: reconfirm.box_id,
            ..MemoryEdit::untouched("reconfirmed")
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// One transaction (MOD-166 M2 D4): a blank commit refused before anything is read, then
    /// `step_scope`'s fence (`FOR SHARE` on the step and its run), the revalidate-stage check,
    /// then `memory_cas_head`'s decisions with the run's project: another project's entry is
    /// `NotFound` straight after the row is locked, before its version, history or state is
    /// looked at; then the divergence and the closed entry, the answer's gate and one
    /// statement: the run's lease box on the revision, no author, and `person_touched` and
    /// `trusted` untouched.
    async fn revalidate_memory_entry(
        &self,
        fence: StepFence,
        step: StepId,
        id: MemoryEntryId,
        expected_version: i32,
        answer: MemoryRevalidation,
    ) -> Result<MemoryUpdate> {
        let pin_commit = match &answer {
            MemoryRevalidation::Reconfirm {
                pin_commit: Some(raw),
            } => Some(
                memory_pin_commit(raw)
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned(),
            ),
            _ => None,
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let scope = step_scope(&mut tx, step, fence).await?;
        let facts = capture_facts(&mut tx, step).await?;
        if facts.role != StepRole::Stage || facts.node_key.as_deref() != Some(REVALIDATE_KEY) {
            return Err(StoreError::Constraint(
                MEMORY_NEEDS_A_REVALIDATE_STEP.to_owned(),
            ));
        }
        let box_id = facts.lease_box_id;
        let edit = match answer {
            MemoryRevalidation::Reconfirm { .. } => MemoryEdit {
                state: Some(MemoryState::Active),
                restamp: true,
                suspect: Some(None),
                pin_commit: pin_commit.map(|commit| (commit, box_id)),
                restamp_requirements: true,
                rebaseline: true,
                box_id,
                ..MemoryEdit::untouched("revalidated")
            },
            MemoryRevalidation::Retire => MemoryEdit {
                state: Some(MemoryState::Retired),
                gate: MemoryGate::SuspectModelRetirable,
                box_id,
                ..MemoryEdit::untouched("revalidation_retired")
            },
            MemoryRevalidation::Decline { note } => MemoryEdit {
                suspect_note: Some(note.into_string()),
                gate: MemoryGate::Suspect,
                box_id,
                ..MemoryEdit::untouched("revalidation_declined")
            },
        };
        revise_memory_entry_on(
            &self.pool,
            tx,
            id,
            expected_version,
            edit,
            None,
            Some(scope.project),
        )
        .await
    }

    /// `memory_cas_head`'s three decisions, then one statement: `trusted` as asked,
    /// person-touched, and a `trusted` or `untrusted` revision, whether or not the mark moved.
    async fn set_memory_trusted(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        trusted: bool,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let edit = MemoryEdit {
            touch: MemoryTouch::Always,
            trusted: Some(trusted),
            author_id: Some(author_id),
            box_id,
            ..MemoryEdit::untouched(if trusted { "trusted" } else { "untrusted" })
        };
        revise_memory_entry(&self.pool, id, expected_version, edit, None).await
    }

    /// One transaction (MOD-166 M3 D3): `memory_cas_head`'s three decisions, then a person's
    /// entry, a set pin's shape and repo (`FOR KEY SHARE`, as a capture's; a kept or cleared pin
    /// checks nothing), the keys' count and one read of the project's requirements that have them
    /// (`FOR SHARE`, in id order), then one statement that replaces the stamps, sets or clears the
    /// pin unless it is kept, and writes the `facts_set` revision; the author and the box fail its
    /// foreign keys.
    ///
    /// Lock order (R1a L1): the pin's repo before the entry, as a project delete's cascade takes
    /// them (repo, then the entry's `pin_repo_id SET NULL`); read first, judged after the head.
    async fn set_memory_facts(
        &self,
        id: MemoryEntryId,
        expected_version: i32,
        facts: MemoryFacts,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> Result<MemoryUpdate> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let pin_project = match &facts.pin {
            MemoryPinChange::Set(pin) => sqlx::query_scalar!(
                r#"SELECT project_id AS "project_id: ProjectId" FROM repo WHERE id = $1 FOR KEY SHARE"#,
                pin.repo_id.as_uuid(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            MemoryPinChange::Keep | MemoryPinChange::Clear => None,
        };
        let head = match memory_cas_head(&mut tx, id, expected_version, None).await? {
            Ok(head) => head,
            Err((head, ancestor)) => return Ok(MemoryUpdate::Diverged { head, ancestor }),
        };
        if head.source != MemorySource::Person {
            return Err(StoreError::Constraint(MEMORY_FACTS_PERSON_ONLY.to_owned()));
        }
        let pin = match facts.pin {
            MemoryPinChange::Keep => None,
            MemoryPinChange::Clear => Some(None),
            MemoryPinChange::Set(pin) => {
                let commit = memory_pin_commit(&pin.commit)
                    .filter(|_| memory_pin_is_well_formed(&pin))
                    .ok_or_else(|| StoreError::Constraint(MEMORY_PIN_REFUSED.to_owned()))?
                    .to_owned();
                if pin_project != Some(head.project_id) {
                    return Err(StoreError::Constraint(
                        MEMORY_PIN_OUTSIDE_THE_PROJECT.to_owned(),
                    ));
                }
                Some(Some(MemoryPin {
                    repo_id: Some(pin.repo_id),
                    commit,
                    paths: pin.paths,
                    box_id,
                }))
            }
        };
        let keys = memory_fact_keys(&facts.requirement_keys).map_err(StoreError::Constraint)?;
        let found = sqlx::query_as!(
            RequirementStamp,
            r#"
            SELECT r.id AS "requirement_id: RequirementId", r.key, r.version
              FROM requirement r
             WHERE r.project_id = $1 AND r.key = ANY($2::text[])
             ORDER BY r.id
               FOR SHARE
            "#,
            head.project_id.as_uuid(),
            &keys[..],
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let stamps = keys
            .iter()
            .map(|key| {
                found
                    .iter()
                    .find(|row| &row.key == key)
                    .cloned()
                    .ok_or_else(|| StoreError::Constraint(memory_stamp_unknown(key)))
            })
            .collect::<Result<Vec<_>>>()?;
        let stamps = serde_json::to_value(stamps).map_err(|err| {
            StoreError::Backend(format!("memory stamps did not serialise: {err}"))
        })?;
        let edit = MemoryEdit {
            set_pin: pin,
            set_stamps: Some(stamps),
            author_id: Some(author_id),
            box_id,
            ..MemoryEdit::untouched("facts_set")
        };
        revise_memory_entry_on(&self.pool, tx, id, expected_version, edit, None, None).await
    }

    /// One statement (MOD-166 M3 D2): the entry's project's newest `MEMORY_SHOWINGS_SCAN_RUNS`
    /// runs, each step of theirs whose `trim_record.memory.shown` is an array with an element
    /// whose `id` is the entry's text (`tally_memory_usage`'s guard), grouped per run, newest
    /// first, at most `MEMORY_SHOWINGS_MAX`. No index serves `run(project_id, queued_at)`; the
    /// bound keeps the sort small (plan A12, display only).
    async fn memory_showings(&self, id: MemoryEntryId) -> Result<Vec<MemoryShowing>> {
        let scan = i64::try_from(MEMORY_SHOWINGS_SCAN_RUNS)
            .map_err(|err| StoreError::Backend(format!("scan bound: {err}")))?;
        let max = i64::try_from(MEMORY_SHOWINGS_MAX)
            .map_err(|err| StoreError::Backend(format!("row bound: {err}")))?;
        let rows = sqlx::query!(
            r#"
            WITH recent AS (
                SELECT r.id, r.item_id, r.status, r.queued_at
                  FROM run r
                 WHERE r.project_id = (SELECT m.project_id FROM memory_entry m WHERE m.id = $1)
                 ORDER BY r.queued_at DESC, r.id DESC
                 LIMIT $2
            ), shown AS (
                SELECT s.run_id,
                       count(*)::int                                     AS steps,
                       (count(*) FILTER (WHERE s.status = 'failed'))::int AS failed
                  FROM recent c
                  JOIN run_step s ON s.run_id = c.id
                 WHERE EXISTS (
                       SELECT 1
                         FROM jsonb_array_elements(
                              CASE WHEN jsonb_typeof(s.trim_record -> 'memory' -> 'shown') = 'array'
                                   THEN s.trim_record -> 'memory' -> 'shown'
                                   ELSE '[]'::jsonb END) AS e(value)
                        WHERE e.value ->> 'id' = $1::uuid::text)
                 GROUP BY s.run_id
            )
            SELECT c.id        AS "run_id!: RunId",
                   c.item_id   AS "item_id?: ItemId",
                   i.key       AS "item_key?",
                   c.status    AS "status!: RunStatus",
                   c.queued_at AS "queued_at!",
                   w.steps     AS "steps!",
                   w.failed    AS "failed!"
              FROM shown w
              JOIN recent c ON c.id = w.run_id
              LEFT JOIN item i ON i.id = c.item_id
             ORDER BY c.queued_at DESC, c.id DESC
             LIMIT $3
            "#,
            id.as_uuid(),
            scan,
            max,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx)?;
        Ok(rows
            .into_iter()
            .map(|row| MemoryShowing {
                run_id: row.run_id,
                item_id: row.item_id,
                item_key: row.item_key,
                status: row.status,
                queued_at: row.queued_at,
                steps: row.steps,
                failed: row.failed,
            })
            .collect())
    }
}

/// Amend, retire and MOD-166's four freshness verbs' shared body (plan D6, MOD-166 D4): one
/// transaction, [`memory_cas_head`] under `FOR UPDATE`, then [`MemoryEdit::refusal`] on the
/// locked head, then [`apply_memory_edit`]. A refusal from the statement rolls back first,
/// then [`memory_write_refused`] names it; `subject` is the amend's new subject, if any, so a
/// clash names the entry that holds it.
async fn revise_memory_entry(
    pool: &sqlx::PgPool,
    id: MemoryEntryId,
    expected_version: i32,
    edit: MemoryEdit,
    subject: Option<String>,
) -> Result<MemoryUpdate> {
    let tx = pool.begin().await.map_err(map_sqlx)?;
    revise_memory_entry_on(pool, tx, id, expected_version, edit, subject, None).await
}

/// [`revise_memory_entry`]'s body on a transaction the caller began (MOD-166 M2: a re-validation
/// answer takes its fence's locks first). `only_project` `Some` makes an entry of another project
/// `NotFound`, as if it did not exist, straight after the `FOR UPDATE` read and before the
/// compare-and-set compares its version, reads its history or looks at its state
/// ([`memory_cas_head`]).
async fn revise_memory_entry_on(
    pool: &sqlx::PgPool,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    id: MemoryEntryId,
    expected_version: i32,
    edit: MemoryEdit,
    subject: Option<String>,
    only_project: Option<ProjectId>,
) -> Result<MemoryUpdate> {
    let head = match memory_cas_head(&mut tx, id, expected_version, only_project).await? {
        Ok(head) => head,
        Err((head, ancestor)) => return Ok(MemoryUpdate::Diverged { head, ancestor }),
    };
    if let Some(code) = edit.refusal(&head) {
        return Err(StoreError::Constraint(code.to_owned()));
    }

    let updated = match apply_memory_edit(&mut tx, id, edit).await {
        Ok(Some(updated)) => updated,
        // Impossible: the row has been locked `FOR UPDATE` since this transaction's first
        // statement, and the `UPDATE` has no other conjunct.
        Ok(None) => {
            return Err(StoreError::Backend(format!(
                "memory entry `{id}` did not move from version {expected_version} under the row \
                 lock this transaction holds"
            )));
        }
        Err(err) => {
            tx.rollback().await.map_err(map_sqlx)?;
            let subject = subject.as_deref().unwrap_or(&head.subject);
            return Err(memory_write_refused(pool, err, head.project_id, subject, id, None).await);
        }
    };

    tx.commit().await.map_err(map_sqlx)?;
    Ok(MemoryUpdate::Updated(updated))
}

/// The forty-nine rows a project is born with (MOD-15 D9/D10, MOD-137 D9), on the caller's
/// transaction.
///
/// Graphs first, then each graph's phases and its [`seed::default_edges`], then the kind (`item_kind.default_graph_id` is
/// `NOT NULL REFERENCES step_graph`, `0001_init.sql:288`), then the templates, which reference
/// only the project and its creator. Every non-timestamp column is bound — `gate_hard` and
/// `input_kinds` included, where they happen to equal the column default — so [`seed::KINDS`] is
/// the whole truth and a later migration's default cannot re-seed by omission.
///
/// The timestamp columns are the database's: `created_at` and `updated_at` on `step_graph` and
/// `prompt_template`, `updated_at` alone on `step_graph_phase` and `item_kind`, all `DEFAULT now()`
/// (`0001_init.sql:214-295`); the `now` the row constructors take is discarded here. No
/// `RETURNING`: nothing reads a seed row before the commit.
///
/// None of [`create_step_graph`](WriteStore::create_step_graph),
/// [`create_phase`](WriteStore::create_phase) or
/// [`create_item_kind`](WriteStore::create_item_kind) is reused: each runs on the pool rather than
/// on this transaction, so `create_item_kind`'s `EXISTS` guard would read through the pool, where
/// the graph inserted two statements ago is still invisible.
async fn seed_project(
    tx: &mut PgConnection,
    project_id: ProjectId,
    created_by: UserId,
    kinds: &[seed::KindSeed],
) -> Result<()> {
    // For the row constructors only; every timestamp column takes the server's clock.
    let now = Utc::now();

    for (position, kind) in kinds.iter().enumerate() {
        let graph = seed::graph_row(StepGraphId::new(), project_id, kind, now);
        sqlx::query!(
            "INSERT INTO step_graph (id, project_id, name, description) VALUES ($1, $2, $3, $4)",
            graph.id.as_uuid(),
            graph.scope.project_id().map(ProjectId::as_uuid),
            graph.name,
            graph.description,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        let mut rows = Vec::with_capacity(kind.phases.len());
        for (phase_position, phase) in kind.phases.iter().enumerate() {
            let row = seed::phase_row(PhaseId::new(), graph.id, phase_position as i32, phase, now);
            sqlx::query!(
                "INSERT INTO step_graph_phase (id, graph_id, position, name, fan_out, gate, \
                 gate_hard, retry_limit, input_kinds, output_kind, isolation, command_queue, \
                 verify_command, template_name, template_version, token_budget) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
                row.id.as_uuid(),
                row.graph_id.as_uuid(),
                row.position,
                row.name,
                row.fan_out,
                row.gate.as_str(),
                row.gate_hard,
                row.retry_limit,
                &row.input_kinds[..],
                row.output_kind,
                row.isolation.map(Isolation::as_str),
                row.command_queue.as_str(),
                row.verify_command.as_deref(),
                row.template_name,
                row.template_version,
                row.token_budget,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            rows.push(row);
        }
        // MOD-137 D9: the implied topology as edges, the rule 0020's backfill applies.
        for edge in seed::default_edges(&rows, EdgeId::new) {
            insert_edge(&mut *tx, &edge).await?;
        }

        let kind_row = seed::kind_row(
            ItemKindId::new(),
            project_id,
            graph.id,
            position as i32,
            kind,
            now,
        );
        sqlx::query!(
            "INSERT INTO item_kind (id, project_id, prefix, name, description, default_graph_id, \
             position) VALUES ($1, $2, $3, $4, $5, $6, $7)",
            kind_row.id.as_uuid(),
            kind_row.project_id.as_uuid(),
            kind_row.prefix,
            kind_row.name,
            kind_row.description,
            kind_row.default_graph_id.as_uuid(),
            kind_row.position,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
    }

    for (name, _, body) in &DEFAULT_TEMPLATES {
        let row = seed::template_row(
            PromptTemplateId::new(),
            project_id,
            name,
            body,
            created_by,
            now,
        );
        sqlx::query!(
            "INSERT INTO prompt_template (id, project_id, name, version, body, created_by) \
             VALUES ($1, $2, $3, $4, $5, $6)",
            row.id.as_uuid(),
            row.project_id.as_uuid(),
            row.name,
            row.version,
            row.body,
            row.created_by.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
    }

    Ok(())
}

/// The refusal a delete gets after [`DELETE_ATTEMPTS`] serialization failures (review M1).
///
/// It says what happened and that nothing happened, because the alternative a caller might assume —
/// a partial delete — is the one thing a transaction cannot leave behind.
fn concurrent_write(entity: &str, id: impl core::fmt::Display, what: &str) -> String {
    format!(
        "{entity} {id} is being written to: {DELETE_ATTEMPTS} attempts each found {what} committed \
         after the count, and the delete took nothing"
    )
}

/// MOD-130 M1 D11 (blueprint B3): the item writers' target refusal, read after their guard fired.
impl PgStore {
    /// Why `item.target_id = target` is refused: [`references_no_row`] when no row has that id,
    /// [`target_retired`] when the row is retired, and `None` when the row is live.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn item_target_refusal(&self, target: TargetId) -> Result<Option<String>> {
        match self.target(target).await {
            Ok(row) => Ok(row.retired_at.map(|_| target_retired(&row.name))),
            Err(StoreError::NotFound { .. }) => {
                Ok(Some(references_no_row("item.target_id", target, "target")))
            }
            Err(other) => Err(other),
        }
    }
}

/// MOD-158 D1: the database-wide Qdrant URL's writes, inherent like [`PgStore::app_settings`] and
/// not trait verbs. The three statements are `set_queue_setting`'s and `clear_queue_setting`'s `App`
/// arm byte for byte, indentation included, so they reuse those offline entries (MOD-51 F-9: the
/// cache keys a statement by the SHA-256 of its text): they look mis-indented here on purpose.
impl PgStore {
    /// The URL's compare-and-set. `expected: None` means "I expect no row". Answers
    /// `Applied(Some(row))`, or, on a miss, `Stale(current)` re-read, where `current` is `None`
    /// when the row is gone (blueprint P-4); never `NotFound`.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn set_qdrant_url(
        &self,
        url: &QdrantUrl,
        expected: Option<DateTime<Utc>>,
    ) -> Result<CasOutcome<Option<StoredQdrantUrl>>> {
        let value = url.to_value();
        let landed = match expected {
            // "I expect no row": a conflict means somebody is there, and that is `Stale`.
            None => sqlx::query_scalar!(
                r#"
                        INSERT INTO app_setting (key, value) VALUES ($1, $2)
                        ON CONFLICT (key) DO NOTHING
                        RETURNING updated_at AS "updated_at!"
                        "#,
                QDRANT_URL_KEY,
                &value,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
            Some(token) => sqlx::query_scalar!(
                r#"
                        UPDATE app_setting SET value = $2
                         WHERE key = $1 AND updated_at = $3
                        RETURNING updated_at AS "updated_at!"
                        "#,
                QDRANT_URL_KEY,
                &value,
                token,
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx)?,
        };
        match landed {
            Some(token) => Ok(CasOutcome::Applied(Some(StoredQdrantUrl {
                url: Ok(url.clone()),
                token,
            }))),
            None => Ok(CasOutcome::Stale(self.qdrant_url().await?)),
        }
    }

    /// Removes the URL row whose token is `expected`: `Applied(None)`, or, on a miss,
    /// `Stale(current)` re-read (blueprint P-4).
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn clear_qdrant_url(
        &self,
        expected: DateTime<Utc>,
    ) -> Result<CasOutcome<Option<StoredQdrantUrl>>> {
        let landed = sqlx::query_scalar!(
            r#"
                    DELETE FROM app_setting WHERE key = $1 AND updated_at = $2
                    RETURNING updated_at AS "updated_at!"
                    "#,
            QDRANT_URL_KEY,
            expected,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?;
        match landed {
            Some(_) => Ok(CasOutcome::Applied(None)),
            None => Ok(CasOutcome::Stale(self.qdrant_url().await?)),
        }
    }
}

/// MOD-12 M2 D9: the reads behind [`WriteStore::queue_setting`] and the queue writes' misses.
impl PgStore {
    /// One queue key with its token, the target check already made. `App` and `Project` are
    /// `stored_setting`'s statements byte for byte, so they reuse its offline entries.
    async fn stored_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> Result<Option<QueueStored>> {
        let name = key.as_str();
        match target {
            QueueTarget::App => {
                let row = sqlx::query!(
                    "SELECT value, updated_at FROM app_setting WHERE key = $1",
                    name,
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| QueueStored {
                    value: Some(row.value),
                    token: QueueToken::Stamp(Some(row.updated_at)),
                }))
            }
            QueueTarget::Project(id) => {
                let row = sqlx::query!(
                    "SELECT settings, updated_at FROM project WHERE id = $1",
                    id.as_uuid(),
                )
                .fetch_optional(&self.pool)
                .await
                .map_err(map_sqlx)?;
                Ok(row.map(|row| QueueStored {
                    value: row.settings.get(name).cloned(),
                    token: QueueToken::Stamp(Some(row.updated_at)),
                }))
            }
            QueueTarget::Box(id) => {
                let me = self.this_user();
                Ok(self
                    .box_row(id)
                    .await?
                    .filter(|row| row.user_id == me)
                    .map(|row| QueueStored {
                        value: row.settings.get(name).cloned(),
                        token: QueueToken::EditVersion(row.edit_version),
                    }))
            }
        }
    }

    /// A box queue write that touched no row, decided as `edit_box`'s miss is: no box of this
    /// user is `NotFound`; the current token over a non-object blob is
    /// [`BOX_SETTINGS_NOT_AN_OBJECT`]; anything else is `Stale` with the key as stored now.
    async fn box_queue_miss(
        &self,
        id: BoxId,
        expected: i32,
        key: QueueSetting,
    ) -> Result<CasOutcome<QueueStored>> {
        let me = self.this_user();
        match self.box_row(id).await?.filter(|row| row.user_id == me) {
            None => Err(StoreError::NotFound {
                entity: "box",
                id: id.to_string(),
            }),
            Some(row) if row.edit_version == expected && !row.settings.is_object() => Err(
                StoreError::Constraint(BOX_SETTINGS_NOT_AN_OBJECT.to_owned()),
            ),
            Some(row) => Ok(CasOutcome::Stale(QueueStored {
                value: row.settings.get(key.as_str()).cloned(),
                token: QueueToken::EditVersion(row.edit_version),
            })),
        }
    }
}

impl PgStore {
    /// One `agent` row by id, for [`WriteStore::upsert_agent`]'s miss (MOD-40 blueprint B12).
    ///
    /// `agents()` is the registry joined to this box and answers every row; the compare-and-set
    /// needs exactly the one it missed, as stored now.
    async fn stored_agent(&self, id: AgentId) -> Result<Option<Agent>> {
        sqlx::query_as!(
            Agent,
            r#"
            SELECT id            AS "id: AgentId",
                   name,
                   transport     AS "transport: htui_core::model::Transport",
                   launch,
                   models,
                   default_model,
                   billing       AS "billing: htui_core::model::Billing",
                   enabled,
                   settings,
                   created_at,
                   updated_at
              FROM agent
             WHERE id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One attempt of [`WriteStore::delete_workspace`]'s count-and-delete; `Ok(None)` is the
    /// `40001` the caller retries (review M1).
    async fn delete_workspace_once(&self, id: WorkspaceId) -> Result<Option<DeleteReach>> {
        let mut tx = begin_repeatable_read(&self.pool).await?;

        let Some(reach) = workspace_reach(&mut tx, id).await? else {
            return Err(StoreError::NotFound {
                entity: "workspace",
                id: id.to_string(),
            });
        };
        // MOD-138 A3: the workspace's graphs cascade with it, but `item_kind.default_graph_id` and
        // `item.step_graph_id` do not, so a held graph refuses the delete here, in `MemStore`'s
        // sentence and order, rather than as a `23503` mid-cascade. The FK stays the backstop
        // for a holder that commits after this read. A `UNION` sorts only by its own columns, so
        // the `COLLATE "C"` order goes on a derived table; the project slug breaks a tie between
        // two projects of the workspace holding the graph under the same prefix or key. MOD-147
        // D7: the workspace's own scope row cascades with it, so its holders do not hold.
        let held = sqlx::query!(
            r#"
            SELECT h.graph AS "graph!", h.project AS "project!", h.holder AS "holder!"
              FROM (SELECT g.name AS graph, pr.slug AS project, 'item_kind ' || k.prefix AS holder
                      FROM item_kind k
                      JOIN step_graph g ON g.id = k.default_graph_id
                      JOIN project pr ON pr.id = k.project_id
                     WHERE g.workspace_id = $1
                       AND pr.owner_workspace_id IS DISTINCT FROM $1
                    UNION ALL
                    SELECT g.name, pr.slug, 'item ' || i.key
                      FROM item i
                      JOIN step_graph g ON g.id = i.step_graph_id
                      JOIN project pr ON pr.id = i.project_id
                     WHERE g.workspace_id = $1
                       AND pr.owner_workspace_id IS DISTINCT FROM $1) h
             ORDER BY h.graph COLLATE "C", h.holder COLLATE "C", h.project COLLATE "C"
             LIMIT 1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(held) = held {
            return Err(StoreError::Constraint(workspace_graph_is_held(
                &held.graph,
                &held.holder,
                &held.project,
            )));
        }
        // MOD-143 S6: nor does `step_graph_phase.subgraph_graph_id` (NO ACTION). A holder graph
        // that goes with the workspace (its own, or its scope row's) does not hold; `MemStore`'s
        // sentence and order.
        let held = sqlx::query!(
            r#"
            SELECT h.graph AS "graph!", h.holder AS "holder!", h.owner AS "owner!"
              FROM (SELECT g.name AS graph, hg.name AS holder,
                           CASE WHEN hp.id IS NOT NULL THEN 'project `' || hp.slug || '`'
                                WHEN hw.id IS NOT NULL THEN 'workspace `' || hw.slug || '`'
                                ELSE 'library' END AS owner
                      FROM step_graph_phase p
                      JOIN step_graph g ON g.id = p.subgraph_graph_id
                      JOIN step_graph hg ON hg.id = p.graph_id
                      LEFT JOIN project hp ON hp.id = hg.project_id
                      LEFT JOIN workspace hw ON hw.id = hg.workspace_id
                     WHERE g.workspace_id = $1
                       AND hg.workspace_id IS DISTINCT FROM $1
                       AND hp.owner_workspace_id IS DISTINCT FROM $1) h
             ORDER BY h.graph COLLATE "C", h.holder COLLATE "C", h.owner COLLATE "C"
             LIMIT 1
            "#,
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(held) = held {
            return Err(StoreError::Constraint(workspace_graph_is_held_by_graph(
                &held.graph,
                &held.holder,
                &held.owner,
            )));
        }
        // MOD-147 A1: a live run of the scope row refuses; everything else the scope row owns
        // cascades with the workspace (`fk_project_owner_workspace`), counted in `reach`. The
        // `status IN (...)` is the live set (`RunStatus::is_active`, read.rs `LIVE_RUN_STATUSES`,
        // R1 M2); `workspace_delete_refuses_while_a_scope_row_run_is_live` walks every status.
        let live = sqlx::query_scalar!(
            r#"
            SELECT count(*) AS "live!"
              FROM run r JOIN project p ON p.id = r.project_id
             WHERE p.owner_workspace_id = $1
               AND r.status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting')
            "#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if live > 0 {
            let slug =
                sqlx::query_scalar!("SELECT slug FROM workspace WHERE id = $1", id.as_uuid())
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(map_sqlx)?;
            return Err(StoreError::Constraint(workspace_has_live_run(
                &slug,
                rows(live),
            )));
        }
        // MOD-125 M2 D9 (M-3): a member project's run that recorded this workspace and is
        // stopped (DV-2: or running under the workspace's stop) refuses. Scope-row runs are A1's
        // (no double count). No row is locked here (DV-1): `workspace_stop` before `run` would
        // invert `claim_run`'s and `adopt_runs`' order against the `SET NULL` cascade below. A run
        // stopped after this snapshot conflicts with that cascade, the `40001` retries the
        // attempt, and the recount sees it
        // (`pg_criteria.rs::delete_workspace_recounts_a_run_stopped_under_it`).
        let held = sqlx::query_scalar!(
            r#"
            SELECT count(*) AS "held!"
              FROM run r JOIN project p ON p.id = r.project_id
             WHERE r.workspace_id = $1
               AND p.owner_workspace_id IS DISTINCT FROM $1
               AND (r.status = 'stopped'
                    OR (r.status = 'running'
                        AND EXISTS (SELECT 1 FROM workspace_stop ws WHERE ws.workspace_id = $1)))
            "#,
            id.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if held > 0 {
            let slug =
                sqlx::query_scalar!("SELECT slug FROM workspace WHERE id = $1", id.as_uuid())
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(map_sqlx)?;
            return Err(StoreError::Constraint(workspace_has_stopped_run(
                &slug,
                rows(held),
            )));
        }
        // MOD-122 M3 review R1 L1: the event sources of every project whose events can name
        // this workspace (its members, its scope row) and of every run that recorded it, locked
        // before either `DELETE` takes a parent row.
        let members = sqlx::query_scalar!(
            r#"
            SELECT project_id AS "project_id!" FROM workspace_project WHERE workspace_id = $1
            UNION
            SELECT id FROM project WHERE owner_workspace_id = $1
            "#,
            id.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        match lock_activity_sources(&mut tx, &members, Some(id.as_uuid())).await {
            Ok(()) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }
        // MOD-143 S6: a subgraph node of a graph that goes with the workspace (its own, or its
        // scope row's) lets go of its graph first: in one cascade, `fk_step_graph_phase_subgraph`'s
        // NO ACTION check can fire on a graph before the cascade has reached the node naming it.
        match sqlx::query!(
            r#"
            UPDATE step_graph_phase SET subgraph_graph_id = NULL, subgraph_source = NULL
             WHERE subgraph_graph_id IS NOT NULL
               AND graph_id IN (SELECT g.id FROM step_graph g
                                 WHERE g.workspace_id = $1
                                    OR g.project_id IN (SELECT p.id FROM project p
                                                         WHERE p.owner_workspace_id = $1))
            "#,
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        {
            Ok(_) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }
        if let Some(scope) = scope_row_id(&mut *tx, id).await? {
            release_repo_references(&mut tx, scope).await?;
            // MOD-147 D7: the scope row goes first. Its kinds and items may hold the workspace's
            // own graphs, and in one cascade the `step_graph` delete's foreign-key check can fire
            // before the project's cascade has reached them; deleted here, they hold nothing by
            // the time the graphs go. `reach` was counted above, so the order changes no count.
            match sqlx::query!("DELETE FROM project WHERE id = $1", scope.as_uuid())
                .execute(&mut *tx)
                .await
            {
                Ok(_) => {}
                Err(err) if is_serialization_failure(&err) => return Ok(None),
                Err(err) => return Err(map_sqlx(err)),
            }
        }
        match sqlx::query!("DELETE FROM workspace WHERE id = $1", id.as_uuid())
            .execute(&mut *tx)
            .await
        {
            Ok(_) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(reach))
    }

    /// One attempt of [`WriteStore::delete_project`]'s count-and-delete; `Ok(None)` is the `40001`
    /// the caller retries (review M1).
    ///
    /// The scope-row check (MOD-147 A2) is the transaction's first statement after the isolation
    /// level is set, so it takes the snapshot; the count follows in that same snapshot, and the
    /// cascade is then crosschecked against it: only the `DELETE` can raise the serialization
    /// failure, which is why only it is matched on.
    async fn delete_project_once(&self, id: ProjectId) -> Result<Option<DeleteReach>> {
        let mut tx = begin_repeatable_read(&self.pool).await?;

        // MOD-147 A2: a scope row goes with its workspace, never alone; refused before any write.
        // `owner_workspace_id` is never updated, so the read cannot go stale under the delete.
        let scope = sqlx::query_scalar!(
            "SELECT slug FROM project WHERE id = $1 AND owner_workspace_id IS NOT NULL",
            id.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(slug) = scope {
            return Err(StoreError::Constraint(
                scope_row_is_deleted_with_its_workspace(&slug),
            ));
        }

        let Some(reach) = project_reach(&mut tx, id).await? else {
            return Err(StoreError::NotFound {
                entity: "project",
                id: id.to_string(),
            });
        };
        release_repo_references(&mut tx, id).await?;
        // MOD-143 S6: a subgraph node of the project's graphs lets go of its graph first, so the
        // cascade that takes both graphs never meets `fk_step_graph_phase_subgraph`'s NO ACTION
        // check before it reaches the node.
        match sqlx::query!(
            r#"
            UPDATE step_graph_phase SET subgraph_graph_id = NULL, subgraph_source = NULL
             WHERE subgraph_graph_id IS NOT NULL
               AND graph_id IN (SELECT g.id FROM step_graph g WHERE g.project_id = $1)
            "#,
            id.as_uuid(),
        )
        .execute(&mut *tx)
        .await
        {
            Ok(_) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }
        // MOD-122 M3 review R1 L1: the event sources first, so the delete waits for a transition
        // rather than holding the project its deferred trigger needs at commit.
        match lock_activity_sources(&mut tx, &[id.as_uuid()], None).await {
            Ok(()) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }
        match sqlx::query!("DELETE FROM project WHERE id = $1", id.as_uuid())
            .execute(&mut *tx)
            .await
        {
            Ok(_) => {}
            Err(err) if is_serialization_failure(&err) => return Ok(None),
            Err(err) => return Err(map_sqlx(err)),
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(Some(reach))
    }

    /// One attempt of [`close_out_accepted`](WriteStore::close_out_accepted), whose doc is the
    /// contract (MOD-135 R2a). `Ok(Err(_))` is the driver's `40P01`/`40001` at the item lock: the
    /// transaction was rolled back with nothing written, and the caller may run it again.
    ///
    /// # Errors
    ///
    /// Every refusal and failure of `close_out_accepted` but that one.
    async fn close_out_accepted_once(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<std::result::Result<Document, sqlx::Error>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        match Box::pin(Self::close_out_on(&mut tx, item, accept, summary, commits)).await? {
            Ok(written) => {
                tx.commit().await.map_err(map_sqlx)?;
                Ok(Ok(written))
            }
            Err(err) => Ok(Err(err)),
        }
    }

    /// The close-out's statements on the caller's transaction `tx`, from its first lock to the
    /// item's close, without the commit (MOD-135 M3): `close_out_accepted_once` commits it, and
    /// `pg/draft.rs`'s `close_out_with_follow_ups` mints and links the accepted drafts after it in
    /// the same transaction. `Ok(Err(_))` is the driver's `40P01`/`40001` at the item lock, which
    /// the caller rolls back and may run again. A refusal answers before any write, so a caller
    /// that drops `tx` on it writes nothing.
    ///
    /// # Errors
    ///
    /// Every refusal and failure of `close_out_accepted` but the retryable one.
    pub(super) async fn close_out_on(
        tx: &mut PgConnection,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<std::result::Result<Document, sqlx::Error>> {
        let (resolution, names) = (accept.resolution, accept.names);

        // MOD-150 M2 D4: a named `duplicate` takes `propose_link`'s per-item advisory lock, so a
        // concurrent agent proposal of another canonical meets the second-canonical check rather
        // than `uq_item_link_one_canonical` (23505). It is taken first, before the item row lock:
        // the proposal takes the advisory lock and then, inserting, a `FOR KEY SHARE` lock on this
        // item row; the other order would deadlock against it.
        if resolution == Resolution::Duplicate && names.is_some() {
            Box::pin(advisory_xact_lock(
                tx,
                format!("item_link:duplicates:{item}"),
            ))
            .await?;
        }

        // MOD-135 R1a (review F1): the accepted requirements are share-locked, in id order,
        // before the item row. `revise_requirement` (amend, withdraw) locks its requirement
        // `FOR UPDATE` and then, inserting its revision and citation, takes `FOR KEY SHARE` on the
        // deciding item; when that item is this one, holding it `FOR UPDATE` while waiting here
        // closed a cycle (`40P01`). Nothing is refused here: an unknown id locks no row, and the
        // guards below still decide each citation in the order given, under these same locks.
        // R2a: this order opens a cycle with `delete_project` instead (it holds the item, then
        // its cascade needs these rows `FOR UPDATE`); that one aborts the close-out at the item
        // lock below, and `close_out_accepted` retries ([`CLOSE_OUT_ATTEMPTS`]).
        let reconfirmed: Vec<Uuid> = accept
            .reconfirm
            .iter()
            .map(|accepted| accepted.requirement.as_uuid())
            .collect();
        if !reconfirmed.is_empty() {
            sqlx::query!(
                "SELECT id FROM requirement WHERE id = ANY($1) ORDER BY id FOR SHARE",
                &reconfirmed[..],
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        // Review L1: with a name, the two item rows are locked in id order, the closing one
        // `FOR UPDATE` and the named one `FOR KEY SHARE` (its link insert's foreign-key lock,
        // taken early). Two close-outs naming each other would otherwise each hold their own row
        // and wait on the other's (`40P01`).
        let named = names.filter(|named| *named != item);
        if let Some(named) = named.filter(|named| named.as_uuid() < item.as_uuid()) {
            Box::pin(key_share_item(tx, named)).await?;
        }
        // MOD-135 R2a: the likeliest wait of this transaction a cycle closes on. A
        // `delete_project` holds the item `FOR NO KEY UPDATE` and its cascade then waits on a
        // requirement locked above; Postgres aborts this side, and `close_out_accepted` runs it
        // again. Narrower windows against the same delete are not retried and surface `40P01`:
        // the requirements' `FOR SHARE` with several re-confirms (the cascade takes them in scan
        // order), the named item's `key_share_item` mid-cascade, and the commit upsert against
        // `release_repo_references`. Each needs a project delete during this close-out. With
        // follow-ups (`pg/draft.rs`, MOD-135 M3 D4), two more: a `delete_project` cascading over
        // a draft this write holds, met at `lock_pending`; a `delete_item_kind` setting an
        // accepted draft's kind `NULL` while the mint waits on that kind.
        let locked = match sqlx::query!(
            r#"SELECT status     AS "status: Status",
                      project_id AS "project_id: ProjectId"
                 FROM item WHERE id = $1 FOR UPDATE"#,
            item.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(locked) => locked,
            Err(err) if is_serialization_failure(&err) => return Ok(Err(err)),
            Err(err) => return Err(map_sqlx(err)),
        };
        let Some(locked) = locked else {
            return Err(StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            });
        };
        let status = locked.status;
        if let Some(named) = named.filter(|named| named.as_uuid() > item.as_uuid()) {
            Box::pin(key_share_item(tx, named)).await?;
        }

        if let Some(live) = sqlx::query!(
            r#"
            SELECT id     AS "id: RunId",
                   status AS "status: RunStatus"
              FROM run
             WHERE item_id = $1 AND status IN ('queued','running','awaiting_approval','stopped','waiting')
             ORDER BY queued_at, id
             LIMIT 1
            "#,
            item.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        {
            return Err(StoreError::Constraint(item_has_a_live_run(
                item,
                live.id,
                live.status,
            )));
        }

        if summary.kind != "summary" {
            return Err(StoreError::Constraint(close_out_needs_a_summary(
                &summary.kind,
            )));
        }
        if summary.item_id != item {
            return Err(StoreError::Constraint(summary_names_another_item(
                item,
                summary.item_id,
            )));
        }
        // MOD-144: `done`/`concluded` need a finished item: its latest graph run, `cancelled`
        // skipped, is `done`. Read under the item lock; no run can go live meanwhile (`create_run`
        // takes the same lock).
        let latest_run = sqlx::query!(
            r#"SELECT id     AS "id: RunId",
                      status AS "status: RunStatus"
                 FROM run
                WHERE item_id = $1 AND kind = 'graph' AND status <> 'cancelled'
                ORDER BY queued_at DESC, id DESC
                LIMIT 1"#,
            item.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let latest = latest_run.as_ref().map(|run| run.status);
        // ANA-35 §7.1's law, not §4.3's table: close-out is the only way into `closed` (MOD-38
        // PRD D1). `chk_item_resolution_iff_closed` would refuse a missing resolution; this refuses
        // a wrong one, before the first write.
        if !resolution.closes_from(status, latest == Some(RunStatus::Done)) {
            return Err(StoreError::Constraint(resolution_not_closable(
                item,
                ItemState::of(status, latest),
                resolution,
            )));
        }
        // MOD-135 S4: `closes_from` passed, so `done` and `concluded` stand over a `done` run;
        // every record of it must have landed. Only those two ask, so only they read.
        if let Some(run) = latest_run.as_ref().map(|run| run.id)
            && resolution.needs_landed_work()
        {
            let records = sqlx::query!(
                r#"SELECT repo_id AS "repo_id: RepoId",
                          state   AS "state: IntegrationState"
                     FROM integration WHERE run_id = $1"#,
                run.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            if let Some(why) = close_out_landed_refusal(
                item,
                resolution,
                run,
                records.into_iter().map(|row| (row.repo_id, row.state)),
            ) {
                return Err(StoreError::Constraint(why));
            }
        }
        // MOD-150 M2 D2: the link a `duplicate` or `superseded` close-out names or needs. Boxed,
        // as are the lock and the upsert, for `propose_link`'s stack reason.
        let link = Box::pin(close_out_link(
            tx,
            item,
            locked.project_id,
            resolution,
            names,
        ))
        .await?;

        // MOD-135 S8: each accepted citation, in the order given, as `reconfirm` decides it (live,
        // then withdrawn), then the stale check against the version the person saw. The
        // requirement is already share-locked (R1a, above); `FOR SHARE OF r` re-takes that lock.
        for accepted in &accept.reconfirm {
            let kind = accepted.kind;
            let cited = sqlx::query!(
                r#"
                SELECT r.key     AS "key!",
                       r.state   AS "state: RequirementState",
                       r.version AS "version!"
                  FROM item_requirement ir
                  JOIN requirement r ON r.id = ir.requirement_id
                 WHERE ir.item_id = $1 AND ir.requirement_id = $2 AND ir.kind = $3
                   AND ir.deleted_at IS NULL
                   FOR SHARE OF r
                "#,
                item.as_uuid(),
                accepted.requirement.as_uuid(),
                kind.as_str(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx)?
            .ok_or_else(|| StoreError::NotFound {
                entity: "item_requirement",
                id: citation_key(item, accepted.requirement, kind),
            })?;
            if cited.state == RequirementState::Withdrawn
                && matches!(kind, CitationKind::Addresses | CitationKind::Reserves)
            {
                return Err(StoreError::Constraint(withdrawn_requirement_cited(
                    &cited.key, kind,
                )));
            }
            if cited.version != accepted.version {
                return Err(StoreError::Constraint(reconfirm_saw_another_version(
                    &cited.key,
                    kind,
                    accepted.version,
                    cited.version,
                )));
            }
        }

        let mut probed: Vec<StepId> = Vec::new();
        for row in commits {
            if !probed.contains(&row.run_step_id) {
                step_exists(tx, row.run_step_id).await?;
                probed.push(row.run_step_id);
            }
        }

        let written = insert_document(tx, summary).await?;

        for row in commits {
            sqlx::query!(
                "INSERT INTO run_step_commit (run_step_id, repo_id, before_hash, after_hash) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (run_step_id, repo_id) DO UPDATE \
                    SET before_hash = EXCLUDED.before_hash, \
                        after_hash  = EXCLUDED.after_hash",
                row.run_step_id.as_uuid(),
                row.repo_id.as_uuid(),
                row.before_hash,
                row.after_hash,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        if let Some((from, to, kind)) = link {
            Box::pin(upsert_link(tx, from, to, kind, None)).await?;
        }

        // MOD-135 S8: the re-stamps, each to the version the person saw (checked current above,
        // and held so by the `FOR SHARE` lock).
        for accepted in &accept.reconfirm {
            sqlx::query!(
                "UPDATE item_requirement SET requirement_version = $4 \
                  WHERE item_id = $1 AND requirement_id = $2 AND kind = $3 \
                    AND deleted_at IS NULL",
                item.as_uuid(),
                accepted.requirement.as_uuid(),
                accepted.kind.as_str(),
                accepted.version,
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        }

        let closed = sqlx::query!(
            "UPDATE item SET status = 'closed', resolution = $3, closed_at = clock_timestamp() \
              WHERE id = $1 AND status = $2",
            item.as_uuid(),
            status.as_str(),
            resolution.as_str(),
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .rows_affected();

        if closed != 1 {
            // Impossible: the item was locked `FOR UPDATE` before any read the close-out was
            // decided on, so the status it was decided against is still the row's.
            return Err(StoreError::Backend(format!(
                "item `{item}` did not move `{status}` -> `closed` under the row lock this \
                 transaction holds: no rule of ANA-2 §4.3 can produce this"
            )));
        }

        // MOD-154 D4: settle every pending status request of `item` atomically with close-out.
        let rejected_reason = format!("item closed as {resolution}");
        sqlx::query!(
            "UPDATE status_request
                SET status = CASE
                        WHEN requested_status = 'closed'
                         AND (resolution IS NULL OR resolution = $3)
                        THEN 'accepted'
                        ELSE 'rejected'
                    END,
                    decided_by = $2,
                    decided_at = clock_timestamp(),
                    decision_reason = CASE
                        WHEN requested_status = 'closed'
                         AND (resolution IS NULL OR resolution = $3)
                        THEN NULL
                        ELSE $4
                    END
              WHERE item_id = $1 AND status = 'pending'",
            item.as_uuid(),
            written.created_by.as_uuid(),
            resolution.as_str(),
            rejected_reason,
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;

        Ok(Ok(written))
    }

    /// Which rule of `create_item_kind`'s folded guards refused, in the sentence `MemStore` uses
    /// for it (D11).
    ///
    /// The guards cover three rules — an unknown project, a member's prefix on a scope row
    /// (MOD-147 D5) and a graph the project may not use (MOD-138 D12) — so the split is made here,
    /// on the failure path only, rather than by three statements on every create; in `MemStore`'s
    /// order.
    async fn kind_guard_refusal(
        &self,
        project: ProjectId,
        graph: StepGraphId,
        prefix: &str,
    ) -> StoreError {
        match self.project(project).await {
            Ok(Some(_)) => match self.workspace_prefix_holder(project, prefix).await {
                Ok(Some(member)) => StoreError::Constraint(workspace_prefix_taken(prefix, &member)),
                Ok(None) => StoreError::Constraint(graph_not_usable(graph, project)),
                Err(err) => err,
            },
            Ok(None) => StoreError::Constraint(format!(
                "item_kind.project_id `{project}` references no project"
            )),
            Err(err) => err,
        }
    }

    /// MOD-147 D5: the member of `project`'s owner workspace (by `position`, then slug bytes)
    /// whose kinds use `prefix`; `None` when `project` is not a scope row or no member does.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn workspace_prefix_holder(
        &self,
        project: ProjectId,
        prefix: &str,
    ) -> Result<Option<String>> {
        sqlx::query_scalar!(
            r#"
            SELECT m.slug
              FROM project sr
              JOIN workspace_project wp ON wp.workspace_id = sr.owner_workspace_id
              JOIN project m ON m.id = wp.project_id
             WHERE sr.id = $1
               AND EXISTS (SELECT 1 FROM item_kind mk
                            WHERE mk.project_id = m.id AND mk.prefix = $2)
             ORDER BY wp.position, m.slug COLLATE "C"
             LIMIT 1
            "#,
            project.as_uuid(),
            prefix,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)
    }

    /// One `item_revision` row: the ancestor a [`UpdateOutcome::Diverged`] answer is rendered
    /// against (ANA-9 §4.2).
    ///
    /// Private because §6.1 exposes revisions only through the divergence answer; MOD-11's history
    /// view will promote it.
    async fn revision(&self, id: ItemId, version: i32) -> Result<ItemRevision> {
        sqlx::query_as!(
            ItemRevision,
            r#"
            SELECT item_id   AS "item_id: ItemId",
                   version,
                   title,
                   body,
                   required_tags,
                   author_id AS "author_id: htui_core::model::UserId",
                   box_id    AS "box_id: htui_core::model::BoxId",
                   reason,
                   created_at
              FROM item_revision WHERE item_id = $1 AND version = $2
            "#,
            id.as_uuid(),
            version,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item_revision",
            id: format!("{id}@{version}"),
        })
    }
}

/// MOD-12 M1: the queue's writes (plan D1-D3, D9). Neither `queue_entry` nor `queue_batch` is
/// mirrored, so these are inherent and `Backend` dispatches them; `MemStore` carries the same.
impl PgStore {
    /// MOD-12 D1: queue `item` on `box_id`. Idempotent: an item already queued (on any box)
    /// answers its stored entry unchanged (`ON CONFLICT (item_id) DO NOTHING`, then the read).
    /// `at` is microsecond-truncated by the driver. `workspace` (MOD-125 D3) is recorded on a new
    /// entry. An entry already stored comes back unchanged, its workspace included. MOD-147 D8: a
    /// scope row's item carries its own workspace (`None` is filled), and another workspace is
    /// refused, checked before the stored entry is answered.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] `{ entity: "item" }` for an unknown item;
    /// [`StoreError::Constraint`] with [`scope_row_run_workspace`] for a scope row's item named
    /// with another workspace, or for an unknown box, workspace or user (23503, through
    /// [`map_sqlx`]); an unknown workspace is [`workspace_gone`]'s sentence (MOD-125 M2 D10).
    pub async fn queue_item(
        &self,
        item: ItemId,
        box_id: BoxId,
        workspace: Option<WorkspaceId>,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<QueueEntry> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let project = sqlx::query!(
            r#"
            SELECT p.slug, p.owner_workspace_id AS "owner_workspace_id: WorkspaceId"
              FROM item i JOIN project p ON p.id = i.project_id
             WHERE i.id = $1
            "#,
            item.as_uuid()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .ok_or_else(|| StoreError::NotFound {
            entity: "item",
            id: item.to_string(),
        })?;
        // MOD-147 D8: checked before `ON CONFLICT DO NOTHING`, so a re-queue naming another
        // workspace is refused too.
        let workspace =
            run_workspace_for(project.owner_workspace_id, workspace).map_err(|asked| {
                StoreError::Constraint(scope_row_run_workspace(&project.slug, asked))
            })?;
        sqlx::query!(
            r#"
            INSERT INTO queue_entry (item_id, box_id, position, queued_at, queued_by, workspace_id)
            VALUES ($1, $2, NULL, $3, $4, $5)
            ON CONFLICT (item_id) DO NOTHING
            "#,
            item.as_uuid(),
            box_id.as_uuid(),
            at,
            by.as_uuid(),
            workspace.map(WorkspaceId::as_uuid),
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| workspace_fk_refused(err, "fk_queue_entry_workspace"))?;
        let entry = sqlx::query_as!(
            QueueEntry,
            r#"
            SELECT e.item_id    AS "item_id: ItemId",
                   i.project_id AS "project_id: ProjectId",
                   e.box_id     AS "box_id: BoxId",
                   e.workspace_id AS "workspace_id: WorkspaceId",
                   e.position,
                   e.queued_at,
                   e.queued_by  AS "queued_by: UserId"
              FROM queue_entry e JOIN item i ON i.id = e.item_id
             WHERE e.item_id = $1
            "#,
            item.as_uuid(),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(entry)
    }

    /// MOD-12 D9: `item` leaves whatever queue holds it; `false` when none did. Never touches a
    /// run.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn dequeue_item(&self, item: ItemId) -> Result<bool> {
        let gone = sqlx::query!("DELETE FROM queue_entry WHERE item_id = $1", item.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?
            .rows_affected();
        Ok(gone == 1)
    }

    /// MOD-12 M3 D3: moves `item` one place `to` in `box_id`'s queue, atomically. The first move
    /// of a queue writes `position = 1..n` over every entry in the current D2 order, so an entry
    /// queued later (`NULL`) goes after them. `false`, writing nothing, when `item` is not in
    /// `box_id`'s queue or is already at that end. Never touches `item.priority`.
    ///
    /// One transaction, three statements (blueprint §B.3.3, §F-12):
    /// 1. lock the box's entries in `item_id` order (review R1 L1), the order
    ///    [`prune_finished_entries`](PgStore::prune_finished_entries) locks in too, so a move and
    ///    a prune never wait on each other in a cycle. The rows it answers are only the locked
    ///    set: under `READ COMMITTED` a locking select that waited on a concurrent move may
    ///    answer pre-wait values, so the order is not read here;
    /// 2. re-read them in D2 order with [`queue_entries`](PgStore::queue_entries)' literal, byte
    ///    for byte; a later statement, its snapshot sees every commit the lock waited for. An
    ///    entry the lock did not take (queued since) is left out, so the write below never waits
    ///    on a row lock out of order;
    /// 3. write the moved order as `position = 1..n` in one `UNNEST` update.
    ///
    /// A concurrent `queue_item` inserts `NULL`, which sorts after the written positions; a
    /// concurrent `dequeue_item` waits on the row lock.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn move_queue_entry(
        &self,
        box_id: BoxId,
        item: ItemId,
        to: QueueMove,
    ) -> Result<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let locked: BTreeSet<Uuid> = sqlx::query_scalar!(
            "SELECT item_id FROM queue_entry WHERE box_id = $1 ORDER BY item_id FOR UPDATE",
            box_id.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?
        .into_iter()
        .collect();
        let entries = sqlx::query_as!(
            QueueEntry,
            r#"
            SELECT e.item_id    AS "item_id: ItemId",
                   i.project_id AS "project_id: ProjectId",
                   e.box_id     AS "box_id: BoxId",
                   e.workspace_id AS "workspace_id: WorkspaceId",
                   e.position,
                   e.queued_at,
                   e.queued_by  AS "queued_by: UserId"
              FROM queue_entry e JOIN item i ON i.id = e.item_id
             WHERE e.box_id = $1
             ORDER BY e.position NULLS LAST, i.priority DESC, i.created_at, i.id
            "#,
            box_id.as_uuid(),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let order: Vec<ItemId> = entries
            .iter()
            .map(|entry| entry.item_id)
            .filter(|id| locked.contains(&id.as_uuid()))
            .collect();
        let Some(moved) = moved_order(&order, item, to) else {
            return Ok(false); // the dropped `tx` rolls back: nothing was written
        };
        let items: Vec<Uuid> = moved.iter().map(|id| id.as_uuid()).collect();
        let positions: Vec<i32> = (1..).take(items.len()).collect();
        sqlx::query!(
            r#"
            UPDATE queue_entry e
               SET position = v.position
              FROM UNNEST($2::uuid[], $3::int4[]) AS v(item_id, position)
             WHERE e.box_id = $1 AND e.item_id = v.item_id
            "#,
            box_id.as_uuid(),
            &items[..],
            &positions[..],
        )
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(true)
    }

    /// MOD-12 D2: resume — the open batch of `box_id`, opened now under a fresh [`BatchId`]
    /// unless one is already open. Idempotent: `uq_queue_batch_open` turns the second of two
    /// racing inserts into a no-op, and both answer the row that won. A close that slips between
    /// the insert and the read is retried once.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`] for an unknown box or user (23503, through [`map_sqlx`]);
    /// [`StoreError::Backend`] when no batch is open after the retry.
    pub async fn open_batch(
        &self,
        box_id: BoxId,
        by: UserId,
        at: DateTime<Utc>,
    ) -> Result<QueueBatch> {
        for _ in 0..2 {
            sqlx::query!(
                r#"
                INSERT INTO queue_batch (id, box_id, opened_at, opened_by)
                VALUES ($1, $2, $3, $4)
                ON CONFLICT (box_id) WHERE closed_at IS NULL DO NOTHING
                "#,
                BatchId::new().as_uuid(),
                box_id.as_uuid(),
                at,
                by.as_uuid(),
            )
            .execute(&self.pool)
            .await
            .map_err(map_sqlx)?;
            if let Some(open) = self.open_batch_of(box_id).await? {
                return Ok(open);
            }
        }
        Err(StoreError::Backend(
            "queue_batch: no open batch after open".to_owned(),
        ))
    }

    /// MOD-12 D2, D3: close `box_id`'s open batch with `reason`; `None` when none was open. The
    /// UPDATE conflicts with `create_run`'s `FOR SHARE` on the row, so a pause and an admission
    /// serialise (H-6).
    ///
    /// In the same transaction, every run of the batch still `queued` is cancelled through
    /// `finish_run_on`; its item is not written (a cancelled run is skipped by the latest-run
    /// rule, MOD-144, so the item reads as it did before the run) and its queue entry stays
    /// (review H2): a pause stops the runs no process has claimed yet, not only the admissions.
    /// The lock order is batch row, then run rows, so a racing `claim_run`
    /// (which locks the run row first) either claims the run before this reads it - the run is
    /// `running` and left alone - or finds it `cancelled` and answers `NotClaimable`. A `drained`
    /// close finds no such run: the drain closes only a batch whose runs are all terminal.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn close_batch(
        &self,
        box_id: BoxId,
        reason: BatchClose,
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let closed = sqlx::query_as!(
            QueueBatch,
            r#"
            UPDATE queue_batch
               SET closed_at = $3, closed_reason = $2
             WHERE box_id = $1 AND closed_at IS NULL
            RETURNING id AS "id: BatchId", box_id AS "box_id: BoxId", opened_at,
                      opened_by AS "opened_by: UserId", closed_at,
                      closed_reason AS "closed_reason: BatchClose"
            "#,
            box_id.as_uuid(),
            reason.as_str(),
            at,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(batch) = &closed {
            let waiting = sqlx::query_scalar!(
                r#"
                SELECT id AS "id: RunId"
                  FROM run
                 WHERE batch_id = $1 AND status = 'queued'
                 ORDER BY queued_at, id
                   FOR UPDATE
                "#,
                batch.id.as_uuid(),
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            for run in waiting {
                finish_run_on(&mut tx, run, RunStatus::Cancelled, None, at).await?;
            }
        }
        tx.commit().await.map_err(map_sqlx)?;
        Ok(closed)
    }

    /// MOD-12 D3 (review M1), M3 D4 (L4): the runner's close of exactly `batch`, only while it is
    /// open and no run of its own is live (`queued`, `running`, `awaiting_approval` or, MOD-125
    /// D2, `stopped`). The entries the runner read do not keep it open: it calls this when
    /// nothing is admissible (an empty queue, or a stalled one). An entry it did not read does
    /// (review R1 L2): `seen` is the items of the entries it read (empty when it read none),
    /// and an entry of the box for any other item
    /// means an item may be ready that the runner never judged. The check is by item, not by
    /// `queued_at`: that is the queuing client's clock, not commit order, so a skewed clock or a
    /// queuer that stamped first and committed last could date an unread entry before every
    /// entry read. The re-check is the UPDATE's own `WHERE`, so a resume that opened a new batch
    /// after the runner's reads is never closed by it, and a run or an entry that committed before
    /// the statement keeps the batch open. `None` when the batch did not close.
    ///
    /// An admission in flight (`create_run` past its `FOR SHARE` on the batch, not yet committed)
    /// is waited for first, by a `FOR UPDATE` on the batch row in a statement of its own. Without
    /// it the UPDATE would wait on the share lock and then, the row being only locked and not
    /// updated, go ahead on its statement-start snapshot, which never sees the admitted run; with
    /// no entry clause left to cover that window (L4) the batch would close over a `queued` run.
    /// Under `READ COMMITTED` the UPDATE, a later statement, sees every admission that held the
    /// share lock, and none can take it again until this transaction ends.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn close_drained_batch(
        &self,
        batch: BatchId,
        seen: &[ItemId],
        at: DateTime<Utc>,
    ) -> Result<Option<QueueBatch>> {
        let seen: Vec<Uuid> = seen.iter().map(|item| item.as_uuid()).collect();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        let open = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM queue_batch WHERE id = $1 AND closed_at IS NULL FOR UPDATE"#,
            batch.as_uuid(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if open.is_none() {
            return Ok(None);
        }
        let closed = sqlx::query_as!(
            QueueBatch,
            r#"
            UPDATE queue_batch b
               SET closed_at = $2, closed_reason = 'drained'
             WHERE b.id = $1 AND b.closed_at IS NULL
               AND NOT EXISTS (
                       SELECT 1 FROM run r
                        WHERE r.batch_id = b.id
                          AND r.status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting'))
               AND NOT EXISTS (
                       SELECT 1 FROM queue_entry e
                        WHERE e.box_id = b.box_id
                          AND e.item_id <> ALL($3::uuid[]))
            RETURNING b.id AS "id: BatchId", b.box_id AS "box_id: BoxId", b.opened_at,
                      b.opened_by AS "opened_by: UserId", b.closed_at,
                      b.closed_reason AS "closed_reason: BatchClose"
            "#,
            batch.as_uuid(),
            at,
            &seen,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(closed)
    }

    /// MOD-12 D3: drop `box_id`'s entries whose item is `closed` or finished (MOD-144: its latest
    /// graph run, `cancelled` skipped, is `done`); how many went.
    ///
    /// The rows are locked in `item_id` order first (review R1 L1), the order
    /// [`move_queue_entry`](PgStore::move_queue_entry) locks in, so the runner's prune and a
    /// user's move never deadlock. A bare `DELETE … USING item` would lock in whatever order its
    /// plan visits the rows.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    pub async fn prune_finished_entries(&self, box_id: BoxId) -> Result<u64> {
        Ok(sqlx::query!(
            r#"
            WITH doomed AS (
                SELECT e.item_id
                  FROM queue_entry e JOIN item i ON i.id = e.item_id
                 WHERE e.box_id = $1
                   AND (i.status = 'closed'
                        OR (SELECT r.status FROM run r
                             WHERE r.item_id = i.id AND r.kind = 'graph' AND r.status <> 'cancelled'
                             ORDER BY r.queued_at DESC, r.id DESC
                             LIMIT 1) = 'done')
                 ORDER BY e.item_id
                   FOR UPDATE OF e)
            DELETE FROM queue_entry e
             USING doomed d
             WHERE e.item_id = d.item_id
            "#,
            box_id.as_uuid(),
        )
        .execute(&self.pool)
        .await
        .map_err(map_sqlx)?
        .rows_affected())
    }
}
