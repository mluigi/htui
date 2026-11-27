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

impl WriteStore for PgStore {
    fn mint_item(&self, new: NewItem) -> impl Future<Output = Result<Item>> {
        self.mint_item_impl(new)
    }

    fn update_item(
        &self,
        id: ItemId,
        expected_version: i32,
        patch: ItemPatch,
    ) -> impl Future<Output = Result<UpdateOutcome>> {
        self.update_item_impl(id, expected_version, patch)
    }

    fn transition(
        &self,
        id: ItemId,
        from: Status,
        to: Status,
    ) -> impl Future<Output = Result<bool>> {
        self.transition_impl(id, from, to)
    }

    fn block_if_idle(&self, note: NewNote) -> impl Future<Output = Result<bool>> {
        self.block_if_idle_impl(note)
    }

    fn append_events(
        &self,
        fence: StepFence,
        events: &[SessionEvent],
    ) -> impl Future<Output = Result<usize>> {
        self.append_events_impl(fence, events)
    }

    fn set_step_usage(
        &self,
        fence: StepFence,
        step: StepId,
        usage: Value,
        prompt_digest: Option<String>,
    ) -> impl Future<Output = Result<()>> {
        self.set_step_usage_impl(fence, step, usage, prompt_digest)
    }

    fn upsert_agent(
        &self,
        agent: &Agent,
        expected: Option<DateTime<Utc>>,
    ) -> impl Future<Output = Result<CasOutcome<Agent>>> {
        self.upsert_agent_impl(agent, expected)
    }

    fn upsert_agent_box(&self, row: &AgentBox) -> impl Future<Output = Result<()>> {
        self.upsert_agent_box_impl(row)
    }

    fn set_agent_box_quota(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        quota: Value,
        quota_at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.set_agent_box_quota_impl(agent_id, box_id, quota, quota_at)
    }

    fn set_agent_box_enabled(
        &self,
        agent_id: AgentId,
        box_id: BoxId,
        enabled: bool,
    ) -> impl Future<Output = Result<()>> {
        self.set_agent_box_enabled_impl(agent_id, box_id, enabled)
    }

    fn record_box_probe(&self, probe: &BoxProbe) -> impl Future<Output = Result<()>> {
        self.record_box_probe_impl(probe)
    }

    fn boxes(&self) -> impl Future<Output = Result<Vec<BoxRecord>>> {
        self.boxes_impl()
    }

    fn edit_box(
        &self,
        id: BoxId,
        expected: i32,
        edit: BoxEdit,
    ) -> impl Future<Output = Result<CasOutcome<BoxRow>>> {
        self.edit_box_impl(id, expected, edit)
    }

    fn box_probe_spec(&self) -> impl Future<Output = Result<Option<StoredSetting>>> {
        self.box_probe_spec_impl()
    }

    fn set_box_probe_spec(
        &self,
        overlay: Option<Value>,
        expected: Option<DateTime<Utc>>,
    ) -> impl Future<Output = Result<CasOutcome<Option<StoredSetting>>>> {
        self.set_box_probe_spec_impl(overlay, expected)
    }

    fn create_target(&self, new: NewTarget) -> impl Future<Output = Result<Target>> {
        self.create_target_impl(new)
    }

    fn edit_target(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
        edit: TargetEdit,
    ) -> impl Future<Output = Result<CasOutcome<Target>>> {
        self.edit_target_impl(id, expected, edit)
    }

    fn set_project_target(
        &self,
        project: ProjectId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> impl Future<Output = Result<CasOutcome<Project>>> {
        self.set_project_target_impl(project, expected, target)
    }

    fn set_graph_target(
        &self,
        graph: StepGraphId,
        expected: DateTime<Utc>,
        target: Option<TargetId>,
    ) -> impl Future<Output = Result<CasOutcome<StepGraph>>> {
        self.set_graph_target_impl(graph, expected, target)
    }

    async fn default_target(&self) -> Result<Option<DefaultTarget>> {
        default_target_on(&self.pool).await
    }

    fn set_default_target(
        &self,
        target: Option<TargetId>,
        expected: Option<DateTime<Utc>>,
    ) -> impl Future<Output = Result<CasOutcome<Option<DefaultTarget>>>> {
        self.set_default_target_impl(target, expected)
    }

    fn retire_target(
        &self,
        id: TargetId,
        expected: DateTime<Utc>,
    ) -> impl Future<Output = Result<CasOutcome<Target>>> {
        self.retire_target_impl(id, expected)
    }

    fn delete_target(&self, id: TargetId) -> impl Future<Output = Result<()>> {
        self.delete_target_impl(id)
    }

    fn box_target(&self, box_id: BoxId) -> impl Future<Output = Result<Target>> {
        self.box_target_impl(box_id)
    }

    fn box_choices(&self, item: ItemId) -> impl Future<Output = Result<BoxChoices>> {
        self.box_choices_impl(item)
    }

    fn liveness(&self, item: ItemId) -> impl Future<Output = Result<LivenessRead>> {
        self.liveness_impl(item)
    }

    fn attach_child_box(&self, new: NewChildBox) -> impl Future<Output = Result<AttachedBox>> {
        self.attach_child_box_impl(new)
    }

    fn bind_remote_box(&self, new: NewRemoteBox) -> impl Future<Output = Result<AttachedBox>> {
        self.bind_remote_box_impl(new)
    }

    fn bind_remote_container(
        &self,
        new: NewRemoteContainer,
    ) -> impl Future<Output = Result<AttachedBox>> {
        self.bind_remote_container_impl(new)
    }

    fn record_target_probe(&self, probe: &TargetProbe) -> impl Future<Output = Result<Target>> {
        self.record_target_probe_impl(probe)
    }

    fn start_chat_run(&self, chat: &ChatRunSpec) -> impl Future<Output = Result<()>> {
        self.start_chat_run_impl(chat)
    }

    fn finish_chat_run(
        &self,
        run: RunId,
        step: StepId,
        status: RunStatus,
        finished_at: DateTime<Utc>,
    ) -> impl Future<Output = Result<()>> {
        self.finish_chat_run_impl(run, step, status, finished_at)
    }

    fn set_step_prompt(
        &self,
        fence: StepFence,
        step: StepId,
        digest: &str,
        trim: &Value,
    ) -> impl Future<Output = Result<()>> {
        self.set_step_prompt_impl(fence, step, digest, trim)
    }

    fn create_workspace(&self, new: NewWorkspace) -> impl Future<Output = Result<Workspace>> {
        self.create_workspace_impl(new)
    }

    fn update_workspace(
        &self,
        id: WorkspaceId,
        expected: DateTime<Utc>,
        patch: WorkspacePatch,
    ) -> impl Future<Output = Result<CasOutcome<Workspace>>> {
        self.update_workspace_impl(id, expected, patch)
    }

    fn workspace(&self, id: WorkspaceId) -> impl Future<Output = Result<Option<Workspace>>> {
        self.workspace_impl(id)
    }

    fn upsert_workspace_project(
        &self,
        link: &WorkspaceProject,
    ) -> impl Future<Output = Result<()>> {
        self.upsert_workspace_project_impl(link)
    }

    fn remove_workspace_project(
        &self,
        workspace: WorkspaceId,
        project: ProjectId,
    ) -> impl Future<Output = Result<()>> {
        self.remove_workspace_project_impl(workspace, project)
    }

    /// A workspace's links ordered by `position`, then `project_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn workspace_projects(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceProject>> {
        self.workspace_project_rows(workspace).await
    }

    fn upsert_workspace_box_path(
        &self,
        path: &WorkspaceBoxPath,
    ) -> impl Future<Output = Result<()>> {
        self.upsert_workspace_box_path_impl(path)
    }

    /// Every box's root path for a workspace, ordered by `box_id` bytes.
    ///
    /// # Errors
    ///
    /// Whatever the driver reports, through [`map_sqlx`].
    async fn workspace_box_paths(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceBoxPath>> {
        self.workspace_box_path_rows(workspace).await
    }

    fn create_project(&self, new: NewProject) -> impl Future<Output = Result<Project>> {
        self.create_project_impl(new)
    }

    fn update_project(
        &self,
        id: ProjectId,
        expected: DateTime<Utc>,
        patch: ProjectPatch,
    ) -> impl Future<Output = Result<CasOutcome<Project>>> {
        self.update_project_impl(id, expected, patch)
    }

    fn create_repo(&self, new: NewRepo) -> impl Future<Output = Result<Repo>> {
        self.create_repo_impl(new)
    }

    fn update_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        patch: RepoPatch,
    ) -> impl Future<Output = Result<CasOutcome<Repo>>> {
        self.update_repo_impl(id, expected, patch)
    }

    fn repos(&self, project: ProjectId) -> impl Future<Output = Result<Vec<Repo>>> {
        self.repos_impl(project)
    }

    fn archive_repo(
        &self,
        id: RepoId,
        expected: DateTime<Utc>,
        successor: Option<RepoId>,
    ) -> impl Future<Output = Result<CasOutcome<Repo>>> {
        self.archive_repo_impl(id, expected, successor)
    }

    fn repos_with_archived(&self, project: ProjectId) -> impl Future<Output = Result<Vec<Repo>>> {
        self.repos_with_archived_impl(project)
    }

    fn upsert_repo_box_path(&self, path: &RepoBoxPath) -> impl Future<Output = Result<()>> {
        self.upsert_repo_box_path_impl(path)
    }

    fn infer_repo_box_path(&self, path: &RepoBoxPath) -> impl Future<Output = Result<bool>> {
        self.infer_repo_box_path_impl(path)
    }

    fn repo_box_paths(&self, repo: RepoId) -> impl Future<Output = Result<Vec<RepoBoxPath>>> {
        self.repo_box_paths_impl(repo)
    }

    fn create_item_kind(&self, new: NewItemKind) -> impl Future<Output = Result<ItemKind>> {
        self.create_item_kind_impl(new)
    }

    fn update_item_kind(
        &self,
        id: ItemKindId,
        expected: DateTime<Utc>,
        patch: ItemKindPatch,
    ) -> impl Future<Output = Result<CasOutcome<ItemKind>>> {
        self.update_item_kind_impl(id, expected, patch)
    }

    fn item_kinds(&self, project: ProjectId) -> impl Future<Output = Result<Vec<ItemKind>>> {
        self.item_kinds_impl(project)
    }

    fn delete_item_kind(&self, id: ItemKindId) -> impl Future<Output = Result<()>> {
        self.delete_item_kind_impl(id)
    }

    fn create_step_graph(&self, new: NewStepGraph) -> impl Future<Output = Result<StepGraph>> {
        self.create_step_graph_impl(new)
    }

    fn update_step_graph(
        &self,
        id: StepGraphId,
        expected: DateTime<Utc>,
        patch: StepGraphPatch,
    ) -> impl Future<Output = Result<CasOutcome<StepGraph>>> {
        self.update_step_graph_impl(id, expected, patch)
    }

    fn step_graphs(&self, project: ProjectId) -> impl Future<Output = Result<Vec<StepGraph>>> {
        self.step_graphs_impl(project)
    }

    async fn usable_graphs(&self, project: ProjectId) -> Result<Vec<StepGraph>> {
        self.usable_graph_rows(project).await
    }

    fn create_phase(&self, phase: &StepGraphPhase) -> impl Future<Output = Result<StepGraphPhase>> {
        self.create_phase_impl(phase)
    }

    fn create_phase_agents(
        &self,
        phase: PhaseId,
        agents: &[PhaseAgent],
    ) -> impl Future<Output = Result<()>> {
        self.create_phase_agents_impl(phase, agents)
    }

    fn update_phase(
        &self,
        id: PhaseId,
        expected: DateTime<Utc>,
        patch: PhasePatch,
    ) -> impl Future<Output = Result<CasOutcome<StepGraphPhase>>> {
        self.update_phase_impl(id, expected, patch)
    }

    fn phases(&self, graph: StepGraphId) -> impl Future<Output = Result<Vec<StepGraphPhase>>> {
        self.phases_impl(graph)
    }

    fn replace_graph(
        &self,
        graph: StepGraphId,
        expected_revision: i64,
        body: GraphBody,
    ) -> impl Future<Output = Result<CasOutcome<GraphBody>>> {
        self.replace_graph_impl(graph, expected_revision, body)
    }

    fn delete_phase(&self, id: PhaseId) -> impl Future<Output = Result<()>> {
        self.delete_phase_impl(id)
    }

    fn delete_edge(&self, id: EdgeId) -> impl Future<Output = Result<()>> {
        self.delete_edge_impl(id)
    }

    fn delete_phase_agents(&self, phase: PhaseId) -> impl Future<Output = Result<()>> {
        self.delete_phase_agents_impl(phase)
    }

    fn graph_edges(&self, graph: StepGraphId) -> impl Future<Output = Result<Vec<StepGraphEdge>>> {
        self.graph_edges_impl(graph)
    }

    fn phase_parts(&self, phase: PhaseId) -> impl Future<Output = Result<Vec<PhasePart>>> {
        self.phase_parts_impl(phase)
    }

    fn graph_body(&self, graph: StepGraphId) -> impl Future<Output = Result<Option<GraphBody>>> {
        self.graph_body_impl(graph)
    }

    fn append_prompt_template(
        &self,
        new: NewPromptTemplate,
        expected: Option<i32>,
    ) -> impl Future<Output = Result<CasOutcome<PromptTemplate>>> {
        self.append_prompt_template_impl(new, expected)
    }

    fn skills(&self) -> impl Future<Output = Result<Vec<Skill>>> {
        self.skills_impl()
    }

    fn skill_versions(&self, skill: SkillId) -> impl Future<Output = Result<Vec<SkillVersion>>> {
        self.skill_versions_impl(skill)
    }

    fn skill_bindings(&self, home: BindingHome) -> impl Future<Output = Result<Vec<Binding>>> {
        self.skill_bindings_impl(home)
    }

    fn create_skill(&self, new: NewSkill) -> impl Future<Output = Result<(Skill, SkillVersion)>> {
        self.create_skill_impl(new)
    }

    fn update_skill(
        &self,
        id: SkillId,
        expected: DateTime<Utc>,
        patch: SkillPatch,
    ) -> impl Future<Output = Result<CasOutcome<Skill>>> {
        self.update_skill_impl(id, expected, patch)
    }

    fn add_skill_version(
        &self,
        skill: SkillId,
        expected: i32,
        new: NewSkillVersion,
    ) -> impl Future<Output = Result<CasOutcome<SkillVersion>>> {
        self.add_skill_version_impl(skill, expected, new)
    }

    fn set_skill_binding(
        &self,
        key: BindingKey,
        expected: Option<DateTime<Utc>>,
        change: BindingChange,
    ) -> impl Future<Output = Result<CasOutcome<Option<Binding>>>> {
        self.set_skill_binding_impl(key, expected, change)
    }

    fn personas(&self) -> impl Future<Output = Result<Vec<Persona>>> {
        self.personas_impl()
    }

    fn create_persona(&self, new: NewPersona) -> impl Future<Output = Result<Persona>> {
        self.create_persona_impl(new)
    }

    fn mcp_servers(&self) -> impl Future<Output = Result<Vec<McpServer>>> {
        self.mcp_servers_impl()
    }

    fn create_mcp_server(&self, new: NewMcpServer) -> impl Future<Output = Result<McpServer>> {
        self.create_mcp_server_impl(new)
    }

    fn update_mcp_server(
        &self,
        id: McpServerId,
        expected: DateTime<Utc>,
        patch: McpServerPatch,
    ) -> impl Future<Output = Result<CasOutcome<McpServer>>> {
        self.update_mcp_server_impl(id, expected, patch)
    }

    fn delete_mcp_server(&self, id: McpServerId) -> impl Future<Output = Result<u64>> {
        self.delete_mcp_server_impl(id)
    }

    fn commands(&self) -> impl Future<Output = Result<Vec<Command>>> {
        self.commands_impl()
    }

    fn create_command(&self, new: NewCommand) -> impl Future<Output = Result<Command>> {
        self.create_command_impl(new)
    }

    fn update_command(
        &self,
        id: CommandId,
        expected: DateTime<Utc>,
        patch: CommandPatch,
    ) -> impl Future<Output = Result<CasOutcome<Command>>> {
        self.update_command_impl(id, expected, patch)
    }

    fn delete_command(&self, id: CommandId) -> impl Future<Output = Result<u64>> {
        self.delete_command_impl(id)
    }

    fn env_presets(&self) -> impl Future<Output = Result<Vec<EnvPreset>>> {
        self.env_presets_impl()
    }

    fn create_env_preset(&self, new: NewEnvPreset) -> impl Future<Output = Result<EnvPreset>> {
        self.create_env_preset_impl(new)
    }

    fn update_env_preset(
        &self,
        id: EnvPresetId,
        expected: DateTime<Utc>,
        patch: EnvPresetPatch,
    ) -> impl Future<Output = Result<CasOutcome<EnvPreset>>> {
        self.update_env_preset_impl(id, expected, patch)
    }

    fn delete_env_preset(&self, id: EnvPresetId) -> impl Future<Output = Result<u64>> {
        self.delete_env_preset_impl(id)
    }

    fn update_persona(
        &self,
        id: PersonaId,
        expected: DateTime<Utc>,
        patch: PersonaPatch,
    ) -> impl Future<Output = Result<CasOutcome<Persona>>> {
        self.update_persona_impl(id, expected, patch)
    }

    fn delete_persona(&self, id: PersonaId) -> impl Future<Output = Result<()>> {
        self.delete_persona_impl(id)
    }

    fn project_types(&self) -> impl Future<Output = Result<Vec<ProjectType>>> {
        self.project_types_impl()
    }

    fn set_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        value: Value,
        expected: Option<DateTime<Utc>>,
    ) -> impl Future<Output = Result<CasOutcome<StoredSetting>>> {
        self.set_setting_impl(rung, key, value, expected)
    }

    fn clear_setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
        expected: DateTime<Utc>,
    ) -> impl Future<Output = Result<CasOutcome<StoredSetting>>> {
        self.clear_setting_impl(rung, key, expected)
    }

    fn setting(
        &self,
        rung: SettingRung,
        key: SettingKey,
    ) -> impl Future<Output = Result<Option<StoredSetting>>> {
        self.setting_impl(rung, key)
    }

    fn queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
    ) -> impl Future<Output = Result<Option<QueueStored>>> {
        self.queue_setting_impl(target, key)
    }

    fn set_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        value: Value,
        expected: QueueToken,
    ) -> impl Future<Output = Result<CasOutcome<QueueStored>>> {
        self.set_queue_setting_impl(target, key, value, expected)
    }

    fn clear_queue_setting(
        &self,
        target: QueueTarget,
        key: QueueSetting,
        expected: QueueToken,
    ) -> impl Future<Output = Result<CasOutcome<QueueStored>>> {
        self.clear_queue_setting_impl(target, key, expected)
    }

    fn delete_reach(
        &self,
        target: DeleteTarget,
    ) -> impl Future<Output = Result<Option<DeleteReach>>> {
        self.delete_reach_impl(target)
    }

    fn delete_workspace(&self, id: WorkspaceId) -> impl Future<Output = Result<DeleteReach>> {
        self.delete_workspace_impl(id)
    }

    fn delete_project(&self, id: ProjectId) -> impl Future<Output = Result<DeleteReach>> {
        self.delete_project_impl(id)
    }

    fn create_run(&self, new: NewRun) -> impl Future<Output = Result<Run>> {
        self.create_run_impl(new)
    }

    fn claim_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        at: DateTime<Utc>,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<Claim>> {
        self.claim_run_impl(run, box_id, owner, at, ttl)
    }

    fn refresh_lease(
        &self,
        run: RunId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<bool>> {
        self.refresh_lease_impl(run, owner, ttl)
    }

    fn adopt_runs(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<Vec<Run>>> {
        self.adopt_runs_impl(box_id, owner, ttl)
    }

    fn take_lease(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<bool>> {
        self.take_lease_impl(run, box_id, owner, ttl)
    }

    fn release_lease(&self, run: RunId, owner: Uuid) -> impl Future<Output = Result<bool>> {
        self.release_lease_impl(run, owner)
    }

    fn stop_workspace(
        &self,
        workspace: WorkspaceId,
        mode: StopMode,
        by: UserId,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<WorkspaceStop>> {
        self.stop_workspace_impl(workspace, mode, by, at)
    }

    fn workspace_stop(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<Option<WorkspaceStop>>> {
        self.workspace_stop_impl(workspace)
    }

    fn workspace_live_runs(
        &self,
        workspace: WorkspaceId,
    ) -> impl Future<Output = Result<Vec<Run>>> {
        self.workspace_live_runs_impl(workspace)
    }

    fn workspace_run_counts(&self) -> impl Future<Output = Result<Vec<WorkspaceRunCounts>>> {
        self.workspace_run_counts_impl()
    }

    fn resume_workspace(&self, workspace: WorkspaceId) -> impl Future<Output = Result<bool>> {
        self.resume_workspace_impl(workspace)
    }

    fn stop_run(&self, run: RunId, owner: Uuid) -> impl Future<Output = Result<bool>> {
        self.stop_run_impl(run, owner)
    }

    fn pending_resumes(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RunId>>> {
        self.pending_resumes_impl(box_id)
    }

    fn resume_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<bool>> {
        self.resume_run_impl(run, box_id, owner, ttl)
    }

    fn cancel_stopped_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.cancel_stopped_run_impl(run, box_id, at)
    }

    fn item_children(
        &self,
        parent: ItemId,
    ) -> impl Future<Output = Result<Vec<htui_core::model::ItemSummary>>> {
        self.item_children_impl(parent)
    }

    fn child_runs(&self, parent: RunId) -> impl Future<Output = Result<Vec<Run>>> {
        self.child_runs_impl(parent)
    }

    fn wait_run(&self, run: RunId, owner: Uuid) -> impl Future<Output = Result<bool>> {
        self.wait_run_impl(run, owner)
    }

    fn pending_wakes(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RunId>>> {
        self.pending_wakes_impl(box_id)
    }

    fn wake_run(
        &self,
        run: RunId,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
    ) -> impl Future<Output = Result<Claim>> {
        self.wake_run_impl(run, box_id, owner, ttl)
    }

    fn cancel_waiting_run(
        &self,
        run: RunId,
        box_id: Option<BoxId>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.cancel_waiting_run_impl(run, box_id, at)
    }

    fn pending_stops(&self, owner: Uuid) -> impl Future<Output = Result<Vec<PendingStop>>> {
        self.pending_stops_impl(owner)
    }

    fn create_step(&self, new: NewRunStep) -> impl Future<Output = Result<RunStep>> {
        self.create_step_impl(new)
    }

    fn transition_run(
        &self,
        run: RunId,
        from: RunStatus,
        to: RunStatus,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.transition_run_impl(run, from, to, at)
    }

    fn transition_step(
        &self,
        step: StepId,
        from: StepStatus,
        to: StepStatus,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.transition_step_impl(step, from, to, at)
    }

    fn finish_step(
        &self,
        fence: StepFence,
        step: StepId,
        outcome: StepOutcome,
    ) -> impl Future<Output = Result<()>> {
        self.finish_step_impl(fence, step, outcome)
    }

    fn interrupt_step(
        &self,
        step: StepId,
        note: &str,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.interrupt_step_impl(step, note, at)
    }

    fn answer_gate(
        &self,
        step: StepId,
        outcome: GateOutcome,
        note: Option<String>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.answer_gate_impl(step, outcome, note, at)
    }

    fn select_fanout(
        &self,
        run: RunId,
        position: i32,
        attempt: i32,
        winner: StepId,
        reason: Option<String>,
    ) -> impl Future<Output = Result<()>> {
        self.select_fanout_impl(run, position, attempt, winner, reason)
    }

    fn supersede_step(&self, step: StepId) -> impl Future<Output = Result<()>> {
        self.supersede_step_impl(step)
    }

    fn upsert_step_tree(
        &self,
        fence: StepFence,
        step: StepId,
        trees: &[RunStepTree],
    ) -> impl Future<Output = Result<()>> {
        self.upsert_step_tree_impl(fence, step, trees)
    }

    fn set_isolation_path(
        &self,
        fence: StepFence,
        step: StepId,
        path: &str,
    ) -> impl Future<Output = Result<()>> {
        self.set_isolation_path_impl(fence, step, path)
    }

    fn record_folder_sync(
        &self,
        fence: StepFence,
        step: StepId,
        repo: RepoId,
        files_changed: i32,
    ) -> impl Future<Output = Result<()>> {
        self.record_folder_sync_impl(fence, step, repo, files_changed)
    }

    fn record_commits(
        &self,
        fence: StepFence,
        step: StepId,
        commits: &[RunStepCommit],
    ) -> impl Future<Output = Result<()>> {
        self.record_commits_impl(fence, step, commits)
    }

    fn record_branch(
        &self,
        fence: StepFence,
        step: StepId,
        branch: &Value,
    ) -> impl Future<Output = Result<bool>> {
        self.record_branch_impl(fence, step, branch)
    }

    fn insert_run_plan(
        &self,
        fence: StepFence,
        plan: NewRunPlan,
    ) -> impl Future<Output = Result<RunPlan>> {
        self.insert_run_plan_impl(fence, plan)
    }

    fn admit_plan(
        &self,
        fence: StepFence,
        admission: PlanAdmission,
    ) -> impl Future<Output = Result<RunPlan>> {
        self.admit_plan_impl(fence, admission)
    }

    fn abandon_plans(
        &self,
        fence: StepFence,
        planner_step: StepId,
    ) -> impl Future<Output = Result<u32>> {
        self.abandon_plans_impl(fence, planner_step)
    }

    fn record_command_run(&self, new: NewCommandRun) -> impl Future<Output = Result<CommandRun>> {
        self.record_command_run_impl(new)
    }

    fn command_runs(&self, step: StepId) -> impl Future<Output = Result<Vec<CommandRun>>> {
        self.command_runs_impl(step)
    }

    fn write_document(&self, new: NewDocument) -> impl Future<Output = Result<Document>> {
        self.write_document_impl(new)
    }

    fn write_owner_document(
        &self,
        new: NewOwnerDocument,
    ) -> impl Future<Output = Result<OwnerDocument>> {
        self.write_owner_document_impl(new)
    }

    fn promote_step(&self, step: StepId, at: DateTime<Utc>) -> impl Future<Output = Result<()>> {
        self.promote_step_impl(step, at)
    }

    fn record_opening(
        &self,
        step: StepId,
        opening: StepOpening,
    ) -> impl Future<Output = Result<()>> {
        self.record_opening_impl(step, opening)
    }

    fn pass_step(
        &self,
        fence: StepFence,
        step: StepId,
        note: Option<&str>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.pass_step_impl(fence, step, note, at)
    }

    fn park_step(
        &self,
        fence: StepFence,
        step: StepId,
    ) -> impl Future<Output = Result<ParkOutcome>> {
        self.park_step_impl(fence, step)
    }

    fn fail_run(
        &self,
        run: RunId,
        failure: &str,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<()>> {
        self.fail_run_impl(run, failure, at)
    }

    fn finish_run(
        &self,
        run: RunId,
        to: RunStatus,
        failure: Option<&str>,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<()>> {
        self.finish_run_impl(run, to, failure, at)
    }

    fn integrations(&self, run: RunId) -> impl Future<Output = Result<Vec<Integration>>> {
        self.integrations_impl(run)
    }

    fn take_integrations(
        &self,
        box_id: BoxId,
        owner: Uuid,
        ttl: TimeDelta,
        run: Option<RunId>,
    ) -> impl Future<Output = Result<Vec<Integration>>> {
        self.take_integrations_impl(box_id, owner, ttl, run)
    }

    fn settle_integration(
        &self,
        run: RunId,
        repo: RepoId,
        owner: Uuid,
        outcome: &LandOutcome,
    ) -> impl Future<Output = Result<bool>> {
        self.settle_integration_impl(run, repo, owner, outcome)
    }

    fn retry_landing(&self, run: RunId) -> impl Future<Output = Result<usize>> {
        self.retry_landing_impl(run)
    }

    fn record_prepared(
        &self,
        fence: StepFence,
        row: &NewRunCollect,
    ) -> impl Future<Output = Result<bool>> {
        self.record_prepared_impl(fence, row)
    }

    fn run_collects(&self, run: RunId) -> impl Future<Output = Result<Vec<RunCollect>>> {
        self.run_collects_impl(run)
    }

    fn await_collect(&self, fence: StepFence, run: RunId) -> impl Future<Output = Result<usize>> {
        self.await_collect_impl(fence, run)
    }

    fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
        user: UserId,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<RequestCollect>> {
        self.request_collect_impl(run, consents, user, at)
    }

    fn pending_collects(&self, box_id: BoxId) -> impl Future<Output = Result<Vec<RunId>>> {
        self.pending_collects_impl(box_id)
    }

    fn settle_collect(
        &self,
        fence: StepFence,
        run: RunId,
        repo: RepoId,
        outcome: &CollectSettle,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool>> {
        self.settle_collect_impl(fence, run, repo, outcome, at)
    }

    fn close_out(
        &self,
        item: ItemId,
        resolution: Resolution,
        names: Option<ItemId>,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> impl Future<Output = Result<Document>> {
        self.close_out_impl(item, resolution, names, summary, commits)
    }

    fn close_out_accepted(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> impl Future<Output = Result<Document>> {
        self.close_out_accepted_impl(item, accept, summary, commits)
    }

    fn add_note(&self, note: NewNote) -> impl Future<Output = Result<Note>> {
        self.add_note_impl(note)
    }

    fn set_requirement_spec(
        &self,
        project: ProjectId,
        expected_version: Option<i32>,
        owner_id: UserId,
        preamble: String,
    ) -> impl Future<Output = Result<CasOutcome<RequirementSpec>>> {
        self.set_requirement_spec_impl(project, expected_version, owner_id, preamble)
    }

    fn create_requirement_area(
        &self,
        new: NewRequirementArea,
    ) -> impl Future<Output = Result<RequirementArea>> {
        self.create_requirement_area_impl(new)
    }

    fn mint_requirement(
        &self,
        area: RequirementAreaId,
        new: NewRequirement,
    ) -> impl Future<Output = Result<Requirement>> {
        self.mint_requirement_impl(area, new)
    }

    fn mint_requirements(
        &self,
        batch: Vec<(RequirementAreaId, NewRequirement)>,
    ) -> impl Future<Output = Result<Vec<Requirement>>> {
        self.mint_requirements_impl(batch)
    }

    fn amend_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        patch: RequirementPatch,
        amended_by: ItemId,
    ) -> impl Future<Output = Result<RequirementUpdate>> {
        self.amend_requirement_impl(id, expected_version, patch, amended_by)
    }

    fn withdraw_requirement(
        &self,
        id: RequirementId,
        expected_version: i32,
        withdrawn_by: ItemId,
        author_id: UserId,
        box_id: Option<BoxId>,
    ) -> impl Future<Output = Result<RequirementUpdate>> {
        self.withdraw_requirement_impl(id, expected_version, withdrawn_by, author_id, box_id)
    }

    fn cite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
        proposed_by: Option<StepId>,
    ) -> impl Future<Output = Result<ItemRequirement>> {
        self.cite_impl(item, requirement, kind, proposed_by)
    }

    fn uncite(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> impl Future<Output = Result<()>> {
        self.uncite_impl(item, requirement, kind)
    }

    fn reconfirm(
        &self,
        item: ItemId,
        requirement: RequirementId,
        kind: CitationKind,
    ) -> impl Future<Output = Result<ItemRequirement>> {
        self.reconfirm_impl(item, requirement, kind)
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

impl PgStore {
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
}

mod catalogue;
mod graphs;
mod hierarchy;
mod items_agents;
mod landing;
mod requirements;
mod runs;
mod settings;
mod steps;
mod targets;
pub(super) use catalogue::*;
pub(super) use graphs::*;
pub(crate) use hierarchy::*;
pub(super) use items_agents::*;
use landing::*;
pub(super) use requirements::*;
use steps::*;
use targets::*;
