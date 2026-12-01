//! Store conformance suite (feature `test-support`), blueprint B.9.
//!
//! Every rule of `docs/ANA-9.md` §4.1, §4.2 and §7 a store has to show, written against
//! [`WriteStore`] alone: no concrete store is named anywhere in this module, so MOD-6 runs the
//! same cases against `PgStore` and reports per case. The cases assert against the demo fixture
//! (`test-support` implies `demo`), which is why the two features are not independent: MOD-6
//! inherits a seed data set instead of inventing a second one.

use core::future::Future;
use core::pin::Pin;

use chrono::{DateTime, SubsecRound as _, TimeDelta, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::fixtures::ids;
use crate::model::link::{ArtifactLinkKind, ProposeLink, WithdrawLink};
use crate::model::{
    ACTIVITY_PAGE, ActivityClass, ActivityEvent, ActivityKind, ActivityPage, TEXT_MAX_CHARS,
    park_kind,
};
use crate::model::{AcceptedReconfirm, CloseOutAccept, CloseOutWaiting};
use crate::model::{
    Activation, Agent, AgentBox, AgentId, AnswerOutcome, AnswerRefusal, Attachment, Billing,
    BindingChange, BindingKey, BindingRef, BoxEdit, BoxId, BoxProbe, BoxRow, CancelRequest,
    ChatRunSpec, CitationKind, Claim, CommandQueue, CommandRun, CommandRunId, CommandRunStatus,
    CoverageRow, CoverageState, DEFAULT_MAX_CONCURRENT_ITEMS, Document, DocumentId, EditReason,
    EventKind, EventRole, Executor, FOLLOW_UP_RUN_CANCELLED, FOLLOW_UP_SESSION_ENDED,
    FollowUpRefusal, FollowUpRequest, FollowUpSettle, FollowUpText, FollowUpView, Gate,
    GateOutcome, GraphSnapshot, Isolation, Item, ItemCitation, ItemFilter, ItemId, ItemKindId,
    ItemKindPatch, ItemPatch, ItemSummary, LinkKind, MEMORY_RUN_WRITE_CAP, MemoryBaseline,
    MemoryBody, MemoryCitation, MemoryEntry, MemoryEntryId, MemoryEvidence, MemoryFreshness,
    MemoryKind, MemoryPatch, MemoryRevision, MemorySource, MemoryState, MemorySubject,
    MemorySupersede, MemoryUpdate, MemoryUsage, NewCommandRun, NewDocument, NewFollowUp, NewItem,
    NewItemKind, NewMemoryEntry, NewNote, NewPersona, NewProject, NewPromptTemplate, NewRepo,
    NewRequirement, NewRequirementArea, NewRun, NewRunMemory, NewRunStep, NewSkill,
    NewSkillVersion, NewStepGraph, NewWorkspace, Note, NoteId, OpenPermission, OverlapRule,
    PendingStop, PermissionChoice, PermissionId, PermissionStatus, Persona, PersonaAnswer,
    PersonaId, PersonaMatch, PersonaPatch, PersonaPermission, PersonaRule, PersonaTools,
    PhaseAgent, PhaseId, PhasePatch, Priority, ProbedTool, ProjectId, ProjectPatch, PromptScope,
    PromptTemplate, PromptTemplateId, QueueSetting, QueuedFollowUp, RelayOption, RelayOptionKind,
    RelaySessionId, RelayView, RepoBoxPath, RepoId, RepoPatch, RepoScope, Requirement,
    RequirementAreaId, RequirementFilter, RequirementId, RequirementPatch, RequirementRevision,
    RequirementState, RequirementUpdate, Resolution, Run, RunCommandId, RunCommandKind,
    RunCommandStatus, RunId, RunKind, RunMemoryWrite, RunMode, RunProvenance, RunScope, RunStatus,
    RunStep, RunStepCommit, RunStepTree, Scope, SessionEvent, SettleOutcome, Skill, SkillId,
    SkillPatch, SkillVersion, SnapshotGraph, SnapshotSettings, Status, StepGraphId, StepGraphPatch,
    StepGraphPhase, StepId, StepOpening, StepOutcome, StepPermission, StepStatus, StepTail,
    StopMode, TIMESTAMPTZ_DIGITS, ToolCallCount, Transport, UpstreamEntry, UserId, VerifyOutcome,
    WaitingCandidate, WaitingPermission, WaitingSubject, WorkspaceBoxPath, WorkspaceId,
    WorkspacePatch, WorkspaceProject, WorkspaceRunCounts, WorkspaceStop, canonical_declared_tags,
    executor_scrub_refusal, missing_tags_failure,
};
use crate::model::{
    Binding, EdgeId, EdgeKind, EdgePredicate, GraphBody, GraphScope, NodeBody, PhasePart,
    PlanScope, PredicateError, Split, StepGraphEdge,
};
use crate::model::{
    BindingKind, COMMAND_BODY_MAX, Command, CommandId, CommandPatch, NewCommand,
    command_patch_refusal, new_command_refusal,
};
use crate::model::{
    BoxKind, BoxRecord, NewChildBox, NewRemoteBox, NewRemoteContainer, NewTarget, OsFamily,
    ResolvedTarget, StepGraph, Target, TargetEdit, TargetId, TargetKind, TargetProbe,
    TargetProbeOutcome, TargetSource, TargetStatus,
};
use crate::model::{CAPTURE_KEY, CAPTURE_POSITION, NewOwnerDocument, Project, StepRole};
use crate::model::{
    COLLECT_KEY, COLLECT_POSITION, CollectConsent, CollectSettle, CollectState, NewRunCollect,
    PREPARE_KEY, PREPARE_POSITION, RequestCollect, RunCollect, collect_column_is_blank,
    collect_hash_refused,
};
use crate::model::{COMMAND_LOG_STORE_MAX, CommandLog, Vcs};
use crate::model::{
    ENV_PRESET_NAME_MAX, EnvPreset, EnvPresetId, EnvPresetPatch, NewEnvPreset,
    env_preset_patch_refusal, new_env_preset_refusal,
};
use crate::model::{
    EnvValue, McpServer, McpServerId, McpServerPatch, McpTransport, NewMcpServer,
    mcp_server_patch_refusal, new_mcp_server_refusal,
};
use crate::model::{IndexChanges, ProjectChanges, StepTranscript, TranscriptKey};
use crate::model::{IndexedCollection, IndexerLease, LeaseTake, LeaseTurn};
use crate::model::{
    IntegrateMode, IntegrateSnapshot, Integration, IntegrationState, LandOutcome, RefusedLanding,
    Repo, RunLanding,
};
use crate::model::{ItemState, latest_graph_run};
use crate::model::{
    LogShipLevel, NewWorkerLog, WORKER_LOG_TEXT_MAX, WorkerLogLevel, WorkerLogLine,
};
use crate::model::{
    MEMORY_SHOWINGS_MAX, MEMORY_SHOWINGS_SCAN_RUNS, MemoryFacts, MemoryPinChange, MemoryShowing,
};
use crate::model::{MemoryNeighbourCheck, MemoryNeighbourScore};
use crate::model::{
    MemoryPin, MemoryReconfirm, MemorySuspicion, NewMemoryPin, RequirementStamp, SuspectReason,
};
use crate::model::{MemoryRevalidation, REVALIDATE_KEY, REVALIDATE_POSITION, SuspectNote};
use crate::model::{NewRunPlan, PlanStatus, RunPlan, RunPlanId};
use crate::model::{PlanAdmission, PlanToAdmit};
use crate::prompt::TemplateRole;
use crate::prompt::settings::SettingKey;
use crate::scrub::MinimalScrubber;
use crate::secret::{INFISICAL, RESERVED_PREFIX, SecretScope, project_scope};
use crate::seed::{self, DEFAULT_PROJECT_TYPE, PROJECT_TYPES};
use crate::store::activity::ActivityStore;
use crate::store::error::StoreError;
use crate::store::index_changes::IndexChangesStore;
use crate::store::indexer_lease::{IndexerLeaseStore, take_or_request_pass};
use crate::store::memory_neighbours::MemoryNeighbourStore;
use crate::store::traits::BindingHome;
use crate::store::traits::{
    BLANK_PERSONA_BODY, BOX_PROBE_SPEC_CLEAR_NEEDS_A_TOKEN, BOX_PROBE_SPEC_NOT_AN_OBJECT,
    CasOutcome, DeleteReach, DeleteTarget, EXECUTOR_MUST_BE_KNOWN, MAX_LEASE_TTL,
    MEMORY_EVIDENCE_OUTSIDE_THE_RUN, MEMORY_NEEDS_A_CAPTURE_STEP, MEMORY_SUPERSEDE_MOVED,
    ParkOutcome, QueueStored, QueueTarget, QueueToken, RULE_MATCHES_EVERYTHING, ReadStore,
    SettingRung, StepFence, StoredSetting, UpdateOutcome, WriteStore, allow_names_an_mcp_tool,
    already_exists, citation_key, command_finish_status, command_not_claimable, command_not_queued,
    document_needs_a_step, has_nul, illegal_move, invalid_area_code, invalid_persona_name,
    kind_not_narrowable, link_key, link_not_proposed_by_run, link_outside_reach,
    memory_entry_closed, memory_subject_taken, not_a_tool_name, note_needs_a_step,
    queue_target_refusal, queue_token_refusal, references_no_row, requirement_batch_empty,
    requirement_child_area, requirement_coverage_state, requirement_refines_outside_reach,
    requirement_withdrawn, resolution_not_closable, rule_kind_unknown, self_link,
    step_writes_own_item, withdrawn_requirement_cited,
};
use crate::store::traits::{
    DEFAULT_TARGET_CLEAR_NEEDS_A_TOKEN, box_bound_to_other_target, box_hostname_is_blank,
    box_not_a_child_of, box_not_a_remote, box_target_is_remote, box_target_refused,
    child_box_needs_a_machine, target_bound_elsewhere, target_built_in, target_has_remote_box,
    target_has_runs, target_in_use, target_locator_refused, target_name_refused, target_name_taken,
    target_retired, target_takes_no_container, target_takes_no_machine,
    target_takes_no_remote_container,
};
use crate::store::traits::{
    MAX_PARENT_DEPTH, parent_cycle, parent_too_deep, second_canonical, second_parent,
};
use crate::store::traits::{
    MCP_BINDING_HAS_NO_GLOBS, MCP_BINDING_HAS_NO_VERSIONS, MCP_BINDING_NEVER_GLOBS,
};
use crate::store::traits::{
    MEMORY_ENTRY_HAS_NO_PIN, MEMORY_ENTRY_NOT_ACTIVE, MEMORY_ENTRY_NOT_SUSPECT,
    MEMORY_ENTRY_TRUSTED, MEMORY_NEEDS_A_REVALIDATE_STEP, MEMORY_NOT_AUTO_RETIRABLE,
    MEMORY_NOT_MODEL_RETIRABLE, MEMORY_PIN_OUTSIDE_THE_PROJECT, MEMORY_PIN_REFUSED,
};
use crate::store::traits::{
    MEMORY_FACTS_PERSON_ONLY, memory_stamp_unknown, memory_stamps_too_many,
};
use crate::store::traits::{
    back_asks_you_beside_another_asks_you, branch_is_not_an_object_of_booleans,
    forward_edges_form_a_cycle, graph_not_usable, if_predicate_outside_the_closed_set,
    loop_edge_runs_forward, subgraph_graph_is_override, subgraph_graph_out_of_scope,
    subgraph_half_set, subgraph_names_its_own_graph, subgraph_with_split, workspace_graph_is_held,
    workspace_graph_is_held_by_graph,
};
use crate::store::traits::{
    binding_has_no_globs, binding_has_no_versions, binding_never_globs, negative_position,
};
use crate::store::traits::{close_out_names_no_link, close_out_needs_a_link};
use crate::store::traits::{close_out_needs_landed_work, reconfirm_saw_another_version};
use crate::store::traits::{deadline_below_one, judge_model_without_agent};
use crate::store::traits::{
    divide_columns_off_divide, edge_endpoint_outside_graph, edge_predicate_mismatch,
    fan_out_below_one, graph_name_is_taken, override_outside_project, palette_phase_has_edges,
    parts_off_divide, persona_is_bound, phase_position_is_taken, phase_token_budget_refusal,
    reserved_phase_name, retry_limit_negative, split_fan_out_mismatch,
};
use crate::store::traits::{document_already_pinned, document_outside_reach};
use crate::store::traits::{
    files_changed_negative, folder_has_no_git_fields, folder_integrates_locally, git_needs_branch,
    no_folder_copy, primary_required, repo_archived, repo_in_use, step_has_trees,
    successor_not_live,
};
use crate::store::traits::{invalid_prefix, scope_row_run_workspace, workspace_prefix_taken};
use crate::store::traits::{
    part_of_another_planner, part_of_another_run, plan_admission_refusal, plan_not_proposed,
    plan_not_this_planners, planner_not_running, step_not_a_part, step_slot_is_taken,
};
use crate::store::traits::{
    plan_revision_taken, plan_suffix_phase_name, planner_not_in_run, run_plan_refusal,
    run_step_refusal,
};
use crate::store::traits::{
    project_slug_is_reserved, scope_row_is_deleted_with_its_workspace,
    scope_row_joins_no_workspace, scope_row_slug_is_fixed, workspace_gone, workspace_has_live_run,
    workspace_has_stopped_run,
};
use crate::store::worker_log::WorkerLogStore;

/// Case names in run order. A name never changes: MOD-6 reports per case.
pub const CASES: &[&str] = &[
    "mint_consecutive_keys",
    "mint_prefix_isolation",
    "mint_writes_revision_v1",
    "mint_unknown_kind_rejected",
    "update_cas_success",
    "update_kind_keeps_key_and_project",
    "update_cas_diverged",
    "status_cas_keeps_version",
    "no_delete_path",
    "links_hops_1_vs_2",
    "filter_status_project_tags_ready",
    "documents_ordered_by_version",
    "notes_ordered_by_created_at",
    "events_ordered_by_seq",
    "nil_author_rejected",
    "append_events_idempotent_and_ordered",
    "set_step_usage_writes_usage_and_digest",
    "start_chat_run_mints_chat_rows",
    "upsert_agent_by_id_name_unique",
    "upsert_agent_box_by_pk",
    "set_agent_box_quota_updates_two_columns_or_not_found",
    "upsert_agent_box_cannot_write_quota",
    "set_step_prompt_writes_digest_and_trim",
    "workspace_round_trip_and_cas",
    "workspace_links_and_box_paths_upsert",
    "workspace_delete_reports_its_reach",
    "project_create_update_cas",
    "project_secret_columns_set_clear_cas",
    "project_delete_takes_everything_and_says_so",
    "repo_round_trip_and_primary_flag",
    "item_kind_round_trip_and_prefix_rules",
    "item_kind_delete_refused_while_referenced",
    "step_graph_and_phase_round_trip",
    "settings_app_rung_validates_and_cas",
    "settings_project_rung_merges_keys",
    "settings_phase_rung_writes_token_budget_only",
    "project_create_seeds_the_catalogue",
    "run_create_moves_the_item",
    "create_run_records_its_workspace",
    "claim_run_admits_one_and_refuses_the_second",
    "lease_refresh_is_a_cas_on_owner",
    "step_create_and_transition_law",
    "finish_step_records_the_settle",
    "gate_answers_write_their_outcome",
    "select_fanout_is_one_transaction",
    "trees_and_commits_round_trip",
    "verify_run_is_recorded",
    "write_document_allocates_its_version",
    "close_out_refuses_a_live_run",
    "illegal_transitions_are_constraint",
    "finish_run_moves_run_and_item_together",
    "claim_run_applies_the_isolation_and_path_rules",
    "take_lease_moves_only_our_own_or_an_expired_lease",
    "interrupt_step_is_a_cas_on_running",
    "release_lease_frees_the_run_for_its_own_sweep",
    "record_box_probe_replaces_profile_and_tools",
    "record_box_probe_refuses_an_unknown_box",
    "boxes_lists_every_box_with_its_tools",
    "close_out_resolution_law",
    "transition_never_reaches_closed",
    "requirement_mint_is_per_area_and_never_reused",
    "requirement_area_create_checks_the_code",
    "requirement_amend_is_cas_and_names_the_item",
    "requirement_withdraw_refuses_new_addresses",
    "amend_records_the_deciding_citation",
    "a_newer_version_makes_a_citation_suspect_until_reconfirmed",
    "uncite_tombstones_and_cite_revives",
    "coverage_lists_citing_items_with_resolution",
    "spec_is_cas",
    "project_delete_counts_requirements",
    "edit_box_is_cas_on_edit_version",
    "edit_box_survives_a_probe_between_read_and_write",
    "edit_box_refuses_an_invalid_tag",
    "prompt_template_append_is_a_cas_on_the_head",
    "prompt_template_new_name_starts_at_one",
    "prompt_template_refuses_what_parse_refuses",
    "claim_run_fails_a_run_whose_item_needs_a_tag_the_box_lacks",
    "claim_run_checks_tags_after_claimability_and_before_the_slot",
    "infer_repo_box_path_inserts_only_where_absent",
    "skill_create_reads_back_with_version_one",
    "skill_update_is_a_compare_and_set_and_refuses_a_taken_name",
    "skill_version_append_is_a_compare_and_set_on_the_head",
    "skill_binding_attach_change_detach_are_compare_and_set",
    "skill_binding_refuses_by_rule",
    "skill_binding_workspace_and_item_kind_levels_attach_change_detach",
    "workspace_delete_takes_its_bindings",
    "item_kind_delete_takes_its_bindings",
    "project_delete_reach_counts_item_kind_bindings",
    "skill_binding_stores_expanded_globs_and_languages_as_typed",
    "mcp_server_create_edit_delete_with_cas",
    "mcp_server_refuses_by_rule",
    "mcp_binding_attach_change_detach_at_each_level",
    "an_mcp_binding_refuses_pin_and_glob",
    "deleting_a_server_takes_its_bindings",
    "a_skill_and_a_server_of_one_name_do_not_collide",
    "a_binding_reads_back_its_target_kind",
    "command_create_edit_delete_with_cas",
    "command_refuses_by_rule",
    "command_binding_attach_change_detach_at_each_level",
    "a_command_binding_refuses_pin_and_glob",
    "deleting_a_command_takes_its_bindings",
    "env_preset_create_edit_delete_with_cas",
    "env_preset_refuses_by_rule",
    "env_preset_entries_round_trip_in_order_with_secret_names",
    "env_preset_binding_attach_change_detach_at_each_level",
    "an_env_preset_binding_refuses_pin_and_glob",
    "deleting_an_env_preset_takes_its_bindings",
    "bindings_of_one_id_list_in_kind_order",
    "a_stale_owner_writes_nothing_to_the_step",
    "the_new_owner_writes_the_step",
    "an_unleased_fence_writes_a_chat_step",
    "an_unleased_fence_is_refused_on_a_leased_run",
    "a_replayed_batch_under_the_right_fence_is_ok_zero",
    "a_missing_step_keeps_its_old_error_not_fenced",
    "an_older_quota_is_a_no_op",
    "an_equal_quota_at_rewrites_idempotently",
    "a_missing_agent_box_is_not_found",
    "upsert_agent_with_none_inserts_and_is_stale_when_present",
    "upsert_agent_with_a_spent_token_is_stale_and_writes_nothing",
    "upsert_agent_with_the_current_token_applies",
    "a_lease_ttl_out_of_range_is_refused",
    "set_agent_box_enabled_switches_one_row_or_refuses",
    "a_stale_owner_writes_no_prompt_tree_or_commits",
    "the_new_owner_writes_prompt_tree_and_commits",
    "an_unleased_prompt_write_is_refused_on_a_leased_run",
    "a_missing_step_is_not_found_before_the_fence",
    "edit_box_writes_the_executor_and_keeps_every_other_setting",
    "an_unknown_executor_is_refused_and_writes_nothing",
    "an_executor_edit_is_a_compare_and_set",
    "box_probe_spec_is_cas_on_updated_at",
    "set_box_probe_spec_refuses_a_non_object_and_a_clear_without_a_token",
    "a_pending_permission_is_answered_once",
    "an_answer_after_the_owner_changed_is_refused_executor_gone",
    "an_option_the_request_did_not_offer_is_refused",
    "apply_is_fenced_on_the_lease_owner",
    "opening_a_permission_stales_older_sessions_of_the_step",
    "opening_a_permission_is_fenced_on_the_lease",
    "settle_moves_only_pending_and_answered_rows",
    "a_run_has_at_most_one_pending_cancel",
    "resolve_command_is_a_compare_and_set",
    "pending_commands_are_the_owners_and_the_boxs_free_runs",
    "relay_view_lists_live_pending_requests_and_pending_cancels",
    "deleting_a_project_takes_its_relay_rows",
    "adopt_runs_never_leases_a_chat_run",
    "update_spec_columns_roundtrip",
    "item_edit_reason_lands_in_revision",
    "queued_at_ties_inside_a_microsecond_break_on_id",
    "phase_agents_are_written_whole_and_counted",
    "pass_step_writes_done_and_skipped_under_the_fence",
    "park_step_moves_step_run_and_item_or_nothing",
    "personas_are_listed_by_name_and_created_once",
    "update_persona_is_a_compare_and_set",
    "persona_writers_refuse_every_widening_shape",
    "a_phase_naming_no_persona_is_refused",
    "a_phase_persona_binding_sets_keeps_and_clears",
    "tool_call_counts_group_by_step_and_kind",
    "delete_persona_removes_an_unbound_row_once",
    "a_bound_persona_is_not_deleted_and_names_its_phases",
    "a_persona_bound_to_many_phases_names_five_and_counts_the_rest",
    "hand_written_rows_round_trip",
    "record_opening_lands_on_the_run_summary_and_bumps_updated_at",
    "write_step_document_fenced_and_versioned",
    "write_step_document_refuses_a_foreign_item",
    "add_step_note_fenced_on_its_own_item",
    "propose_link_upserts_revives_and_keeps_a_live_proposer",
    "withdraw_link_only_what_this_run_proposed",
    "item_by_key_answers_within_its_project",
    "enqueue_command_queues_on_an_existing_step",
    "claim_command_admits_up_to_the_limit_in_queue_order",
    "beat_and_finish_need_the_claimant",
    "cancel_command_ends_a_queued_or_running_row",
    "put_command_log_upserts_by_row",
    "command_log_of_run_reads_the_callers_runs_rows",
    "command_log_goes_with_its_step",
    "waiting_candidates_hold_every_park_and_nothing_else",
    "open_permissions_list_live_pending_item_requests",
    "a_follow_up_is_refused_in_the_documented_order",
    "a_step_has_at_most_one_pending_follow_up",
    "settling_a_follow_up_is_a_fenced_compare_and_set",
    "closing_the_window_refuses_what_is_still_queued",
    "opening_a_window_refuses_an_older_windows_follow_up",
    "a_cancel_refuses_the_runs_pending_follow_ups",
    "pending_commands_list_cancels_only",
    "relay_view_lists_the_newest_follow_up_per_step_without_text",
    "closing_a_dropped_walks_windows_needs_the_lease",
    "lease_holds_reads_the_owner",
    "queue_setting_on_a_project_merges_under_cas_and_keeps_foreign_keys",
    "queue_setting_on_app_upserts_and_refuses_a_stale_token",
    "clear_queue_setting_removes_the_key_on_every_target",
    "queue_setting_on_a_box_merges_under_edit_version_and_keeps_executor",
    "queue_setting_refuses_a_foreign_key_and_a_bad_value_before_the_row",
    "stop_workspace_upserts_and_escalates_never_downgrades",
    "resume_workspace_deletes_and_reports",
    "stop_run_is_a_fenced_cas_on_running",
    "a_stopped_run_holds_no_slot_but_still_overlaps",
    "claim_run_refuses_a_stopped_workspace_and_writes_nothing",
    "claim_run_checks_the_stop_before_tags",
    "claim_run_admits_after_resume",
    "a_run_without_a_workspace_is_never_gated",
    "adopt_runs_settles_a_stopped_workspaces_abandoned_run_as_stopped",
    "a_deleted_workspace_unscopes_its_runs_and_drops_its_stop",
    // MOD-125 M2: the executor's read, M-3 and L-3
    "pending_stops_lists_the_owners_running_runs_of_a_stopped_workspace",
    "pending_stops_shows_an_escalation",
    "pending_stops_is_empty_after_resume",
    "delete_workspace_refuses_while_a_member_run_of_it_is_stopped",
    "create_run_naming_a_gone_workspace_reads_switch_workspace",
    // MOD-125 M2 R1 (review M-1): a cancel and a stop of one run serialise; M3 D6 lets a
    // stopped run take the cancel its box lists
    "a_stopped_run_takes_a_cancel_the_box_lists_and_a_pending_cancel_holds_off_its_stop",
    // MOD-125 M3 (plan D1, D2): resume and cancel of a stopped run
    "pending_resumes_lists_the_boxs_stopped_runs_once_the_workspace_resumes",
    "resume_run_is_a_cas_that_takes_the_lease",
    "a_stop_after_a_resume_leaves_a_leased_running_run_pending_stops_lists",
    "cancel_stopped_run_settles_run_and_steps_cancelled",
    "cancel_and_resume_of_one_stopped_run_race_on_one_cas",
    // MOD-125 M4 (plan D4): the CLI verbs' read of a workspace's unfinished runs
    "workspace_live_runs_lists_the_workspaces_unfinished_runs",
    // MOD-116 M1 (plan D3): every workspace's run counts and stop row in one read
    "workspace_run_counts_tally_every_workspace_and_its_stop",
    // MOD-137: graph v2 writers and reads (plan D3-D11, blueprint §T3.6)
    "replace_graph_applies_nodes_edges_and_bumps_revision",
    "replace_graph_refuses_a_stale_revision_and_writes_nothing",
    "replace_graph_keeps_bindings_of_kept_phases",
    "replace_graph_swaps_positions_and_names",
    "replace_graph_refuses_an_edge_into_another_graph",
    "replace_graph_refuses_edges_on_a_palette_node",
    "replace_graph_refuses_parts_on_a_non_divide_node",
    "replace_graph_refusal_order",
    "delete_phase_cascades_edges_candidates_parts_and_bindings",
    "delete_edge_and_delete_phase_agents_bump_revision",
    "every_graph_write_bumps_revision",
    "graph_scopes_are_unique_per_scope",
    "an_override_is_project_scoped",
    "delete_workspace_takes_its_graphs",
    "project_create_seeds_default_edges",
    "a_persona_held_by_divide_columns_or_parts_is_not_deleted",
    "replace_graph_round_trips_every_node_field",
    "create_phase_keeps_split_in_step_with_fan_out",
    // MOD-137 review round 1 (B-L4)
    "replace_graph_replaces_candidates_and_parts_by_position",
    // MOD-138 M1: the walk validator (plan D9, blueprint §T2)
    "replace_graph_refuses_a_forward_cycle",
    "replace_graph_refuses_a_forward_changes_requested",
    "replace_graph_refuses_a_forward_fails",
    "replace_graph_accepts_an_asks_you_back_edge",
    // MOD-138 M1: the per-row writers keep default edges (plan D7, blueprint §T3)
    "create_phase_keeps_a_default_graph_default_edged",
    "update_phase_keeps_a_default_graph_default_edged",
    "delete_phase_keeps_a_default_graph_default_edged",
    "per_row_writers_leave_authored_edges_alone",
    "create_phase_leaves_a_palette_phase_unlinked",
    // MOD-138 M1: workspace and library graphs for kinds and items (plan D12, blueprint §T6)
    "item_kind_takes_usable_graphs_only",
    "usable_graphs_lists_project_workspace_library",
    "delete_workspace_refuses_a_held_graph",
    // MOD-138 M1 review R1 (A7): a kind's graph is checked only when an update changes it
    "item_kind_keeps_a_graph_its_project_left",
    "project_types_are_the_six_builtins",
    "a_new_project_is_software",
    "memory_create_writes_the_row_and_revision_1",
    "memory_list_orders_by_updated_at_and_filters_by_state",
    "memory_amend_is_cas_restamps_and_writes_a_revision",
    "memory_retire_closes_the_entry_once",
    "memory_subject_clash_is_refused_case_and_space_folded",
    "memory_retired_subject_can_be_reused",
    "memory_supersede_replaces_in_one_step",
    "memory_supersede_refuses_stale_closed_and_clashing",
    "memory_unknown_rows_and_authors_are_refused",
    "project_delete_counts_memory",
    // MOD-164: the capture write and the usage tally (plan D4, D5)
    "run_memory_creates_a_run_entry_with_stamped_provenance",
    "run_memory_supersedes_a_live_run_entry_on_the_folded_subject",
    "run_memory_never_replaces_a_person_entry",
    "run_memory_keeps_a_run_entry_a_person_amended",
    "run_memory_stops_at_the_write_cap",
    "run_memory_refuses_a_step_that_is_not_capture",
    "run_memory_refuses_a_lost_fence",
    "run_memory_refuses_evidence_outside_the_run",
    "finish_run_counts_memory_usage_once",
    "finish_run_skips_deleted_or_unlisted_entries",
    // MOD-166: memory freshness (blueprint D1-D3)
    "memory_freshness_starts_empty",
    // MOD-166 M1 T2: the freshness verbs, pins and stamps (blueprint D3, D4)
    "run_memory_pins_paths_at_the_given_commit",
    "run_memory_refuses_a_bad_pin",
    "run_memory_stamps_only_requirements_the_item_cites",
    "requirement_versions_answers_known_ids_only",
    "memory_flag_suspect_is_cas_and_records_why_and_since",
    "memory_flag_refuses_an_entry_that_is_not_active",
    "memory_auto_retire_retires_an_overdue_run_entry",
    "memory_auto_retire_refuses_person_trusted_fresh_or_early",
    "memory_reconfirm_clears_suspect_restamps_and_rebaselines",
    "memory_reconfirm_moves_the_pin_and_refuses_one_without_a_pin",
    "memory_set_trusted_is_cas_with_a_revision",
    "run_memory_supersedes_a_run_entry_the_sweep_flagged",
    "run_memory_keeps_a_run_entry_a_person_reconfirmed_or_trusted",
    "memory_amend_keeps_a_suspect_entry_suspect",
    // MOD-166 M2 T2: the model's re-validation verbs (plan D3-D5, A2)
    "revalidate_reconfirm_keeps_the_persons_marks_and_rebaselines",
    "revalidate_reconfirm_moves_the_pin_only_with_a_commit",
    "revalidate_retires_a_run_entry_and_refuses_a_persons",
    "revalidate_decline_keeps_suspect_and_a_person_clears_the_note",
    "revalidate_with_a_stale_version_diverges",
    "revalidate_refuses_a_lost_fence_a_wrong_step_and_a_foreign_entry",
    "run_memory_from_a_revalidate_step_supersedes_a_run_entry_only",
    "run_memory_carries_the_stamps_it_is_told_to",
    // MOD-166 M2 R1a: an amend's compare-and-set (D3, D5)
    "run_memory_supersede_at_its_version_replaces_the_holder",
    "run_memory_supersede_refuses_a_moved_holder",
    // MOD-166 M1 F1: the store review's fixes (D3-D5)
    "memory_flag_keeps_microseconds_as_postgres_does",
    "memory_pin_commit_is_trimmed_and_never_blank",
    "memory_flag_usage_refuses_a_trusted_entry",
    "memory_amend_rebaselines_and_touches_only_a_run_entry",
    // MOD-166 M3 T1: a person's facts and an entry's showings (plan D2, D3)
    "memory_set_facts_replaces_the_pin_and_stamps",
    "memory_set_facts_refuses_in_order",
    // MOD-166 M3 R1a F1: a person's facts can keep the pin
    "memory_set_facts_keep_leaves_the_pin",
    "memory_showings_list_the_runs_that_showed_an_entry",
    "memory_showings_stop_at_ten_rows_and_two_hundred_runs",
    // MOD-144: the item status reduction (ANA-35 §7.1, plan "The rules")
    "create_run_refuses_a_second_live_graph_run",
    "readiness_skips_cancelled_runs",
    "a_done_run_releases_its_dependents",
    "a_rework_run_holds_dependents_until_cancelled",
    "waiting_candidates_follow_blocked_items_and_parked_runs",
    "close_out_law_reads_the_latest_graph_run",
    "a_finished_snapshot_defaults_a_verdict_to_concluded",
    "item_state_is_derived_from_the_latest_graph_run",
    "transition_never_touches_closed_at",
    // MOD-144 R1 (M1): the engine's StartRun refusals block only an item no live run holds
    "block_if_idle_writes_nothing_over_a_live_run",
    // MOD-138 M2: the closed `if` set (plan D4, W4)
    "replace_graph_refuses_an_if_predicate_outside_the_closed_set",
    // MOD-138 M2: `record_branch`, the walker's stored `if` decision (plan D5, Q-A)
    "record_branch_first_write_wins",
    "record_branch_refuses_a_step_not_done",
    "record_branch_refuses_a_stale_fence",
    // MOD-138 M3: W5, a back `asks_you` beside another `asks_you` (plan D8, Q-3)
    "replace_graph_refuses_a_back_asks_you_beside_another_asks_you",
    // MOD-147 M1: the workspace scope row and owner documents (plan D1-D9, amendments A1, A2)
    "create_workspace_creates_its_scope_row",
    "scope_row_is_in_no_listing",
    "scope_project_names_the_scope_row",
    "scope_row_cannot_join_a_workspace",
    "user_slug_cannot_start_with_at",
    "scope_row_is_seeded_with_the_ws_kind",
    "scope_row_mints_ws_keys",
    "owner_document_versions_per_owner_and_kind",
    "owner_documents_exclude_item_documents",
    "item_documents_exclude_owner_documents",
    "workspace_rename_renames_its_scope_row",
    "workspace_delete_refuses_while_a_scope_row_run_is_live",
    "workspace_delete_cascades_its_scope_row_with_counts",
    "scope_row_cannot_be_deleted_alone",
    // MOD-147 M2: keys and links across a workspace (plan D2-D9)
    "item_by_key_resolves_a_qualified_key",
    "propose_link_reaches_the_workspace_and_its_members",
    "workspace_kind_refuses_a_member_prefix",
    "scope_row_uses_its_workspace_graphs",
    "workspace_delete_ignores_its_scope_rows_graph_holders",
    "scope_row_run_carries_its_workspace",
    "upstream_counts_the_scope_row_in_scope",
    // MOD-139 M1: divided fan-out's records (plan D1, D4-D6)
    "create_step_writes_role_parent_and_node_key",
    "create_step_refuses_a_part_without_parent_or_key",
    "create_step_reserves_negative_positions_for_stages",
    "create_step_refuses_an_unknown_parent_step",
    "create_step_refuses_a_parent_in_another_run",
    "insert_run_plan_writes_a_proposed_revision",
    "insert_run_plan_refuses_a_taken_revision_or_id",
    "insert_run_plan_refusal_order",
    "project_delete_takes_the_run_plans",
    "phase_name_with_the_plan_suffix_is_refused",
    // MOD-139 M2: admission, abandonment and part documents (plan D9, D12)
    "admit_plan_admits_a_new_revision",
    "admit_plan_admits_a_proposed_revision",
    "admit_plan_refusal_order",
    "admit_plan_refuses_a_foreign_part",
    "admit_plan_refuses_a_taken_slot",
    "admit_plan_refuses_a_done_planner",
    "admit_plan_refuses_a_plan_not_proposed_or_not_its_own",
    "abandon_plans_abandons_admitted_and_proposed",
    "resolve_inputs_skips_part_documents",
    // MOD-141 M2: the phase's judge and deadline columns (plan D1, D2)
    "a_judge_model_needs_a_judge_agent",
    "a_step_deadline_is_at_least_one_second",
    "a_phase_naming_no_judge_agent_is_refused",
    // MOD-150 M1: link kinds (plan D2-D7)
    "parent_is_single_valued",
    "duplicates_is_single_valued",
    "parent_refuses_a_cycle",
    "parent_depth_is_at_most_eight",
    "implements_links_like_relates",
    "upstream_follows_parent",
    "new_kinds_never_gate_readiness",
    // MOD-150 M2: close-out records or requires the link (plan D2, D3)
    "close_out_duplicate_needs_or_records_its_canonical",
    "close_out_superseded_needs_or_records_its_supersessor",
    "close_out_names_only_for_duplicate_and_superseded",
    "close_out_link_refusals_follow_the_law",
    // MOD-150 M3: links to documents (plan D1-D8)
    "document_link_pins_the_latest_or_the_named_version",
    "document_link_resolves_an_owner_document",
    "document_link_refusals",
    "document_link_withdraw_tombstones_and_revives",
    "document_links_are_leaves_of_the_walk",
    // MOD-149: requirement keys, nesting and cross-owner refinement (plan D2-D9)
    "requirement_mint_in_a_scope_row_keys_w",
    "requirement_nested_child_keys_parent_dot_n",
    "requirement_cross_owner_refinement_keeps_its_own_key",
    "requirement_refinement_outside_reach_is_refused",
    "requirement_refinements_list_every_owner",
    "requirement_coverage_derives_from_splits",
    "workspace_delete_detaches_refining_requirements",
    // MOD-118 M3: the batch mint, all or nothing (plan D1)
    "requirement_batch_mints_a_split_in_one_go",
    "requirement_batch_is_all_or_nothing",
    "requirement_batch_splits_an_existing_workspace_requirement",
    // MOD-133 M1: integration records, their lease and readiness (plan D2, D4, D6, D7)
    "finish_done_writes_a_pending_integration_per_changed_non_local_repo",
    "finish_failed_or_cancelled_writes_no_integration",
    "take_integrations_leases_only_this_boxs_pending_records",
    "take_integrations_takes_an_expired_lease",
    "settle_integration_lands_or_refuses_once",
    "an_unlanded_integration_holds_its_dependents",
    "update_repo_sets_and_clears_integrate",
    "a_first_repo_is_primary_whatever_the_flag",
    "a_second_repo_keeps_the_flag",
    "unflagging_the_primary_is_refused",
    "archive_promotes_the_named_successor",
    "archive_promotes_the_oldest_live_without_one",
    "archiving_the_last_repo_leaves_the_project_repo_less",
    "archive_refuses_a_successor_that_is_not_live",
    "archive_refuses_a_repo_a_live_run_scopes",
    "archive_is_a_cas",
    "an_archived_repo_refuses_updates",
    "repos_lists_live_repos_only",
    "repos_with_archived_lists_both",
    "an_archived_name_registers_again",
    "a_folder_refuses_git_fields",
    "a_git_repo_needs_a_branch",
    "a_folder_integrates_locally",
    "a_requested_scope_naming_an_archived_repo_is_refused",
    "set_isolation_path_writes_the_session_folder",
    "record_folder_sync_sets_files_changed",
    "record_folder_sync_refuses_a_row_that_is_not_a_copy",
    // MOD-145 F1: the fix round's store and model findings (S-L3, S-L4)
    "upsert_step_tree_leaves_files_changed_alone",
    "record_folder_sync_refuses_a_git_repos_copy",
    "set_isolation_path_refuses_a_step_with_trees",
    // MOD-133 M2: the landing state, the refused waiting row and the retry (E1-E5)
    "the_latest_done_runs_landing_derives_the_item_state",
    "waiting_candidates_hold_an_open_item_over_a_refused_landing",
    "retry_landing_resets_only_refused_records",
    // MOD-133 M3: a pushed `pull_request` record (plan D5)
    "settle_pushed_keeps_a_pull_request_record_pending_with_its_hash",
    "settle_pushed_answers_false_for_a_push_record",
    "take_integrations_skips_a_pushed_pull_request_record",
    "a_pushed_pull_request_record_holds_its_dependents",
    "retry_landing_leaves_a_pushed_record_alone",
    // MOD-130 M1: execution targets (D1-D4, P2, P10)
    "the_local_target_is_seeded",
    // MOD-130 M1 T2: create, edit and bind targets (P4-P6, P9, blueprint B2-B4, B10)
    "create_target_round_trips_every_kind_but_local",
    "create_target_refusals",
    "edit_target_is_cas_on_updated_at",
    "attach_child_box_creates_reuses_and_refuses",
    // MOD-130 M1 T3: the item's target is a spec field (D11, blueprint B3)
    "item_target_is_a_spec_field",
    // MOD-130 M1 T4: the levels, the Settings default, retire and delete (D3, D5, D11, D14)
    "project_and_scope_row_targets_are_cas",
    "graph_target_bumps_revision",
    "default_target_is_cas_on_updated_at",
    "retire_and_delete_refuse_a_target_in_use",
    "a_retired_target_is_refused_everywhere",
    // MOD-130 M2 T2: runs record their target (D7, P7-P9)
    "create_run_records_the_target_and_source",
    "create_run_refuses_an_unknown_or_retired_target",
    "delete_target_refuses_a_target_with_runs",
    // MOD-130 M4 T1: the Runs read names each run's target (D7, P2)
    "runs_name_their_target_and_source",
    // MOD-130 M3 T1: runs name their driver (D8, P6)
    "create_run_records_the_driving_box",
    // MOD-130 M3 T2: the claim keys on the driver; tags check the box the work runs on (P4)
    "claim_run_keys_on_the_driving_box",
    "claim_run_checks_tags_on_the_box_the_work_runs_on",
    "claim_run_counts_a_child_box_run_on_the_driver",
    // MOD-132 M2 T1: a driven run's `run_collect` rows (P1, P5, P6, P8-P10)
    "record_prepared_is_once_per_run_and_repo",
    "await_collect_moves_only_prepared",
    "request_collect_refuses_a_run_that_is_not_waiting",
    "request_collect_moves_only_requestable_rows_with_their_consent",
    "pending_collects_keys_on_the_executing_box_and_a_requested_row",
    // MOD-132 M2 R1 F2: a parked run whose every row is home is owed its collect's end
    "pending_collects_lists_a_parked_run_whose_every_row_is_home",
    "settle_collect_writes_each_outcome_and_clears_consent",
    "settle_collect_is_fenced",
    "settle_collect_refuses_a_refusal_without_a_reason",
    "driven_stage_rows_sit_at_minus_two_and_minus_one",
    "run_collect_rows_go_with_their_run",
    // MOD-132 M2 T3 repair: a driven run's integration records come from its collect row (P9)
    "finish_done_of_a_driven_run_counts_only_its_collect_commits",
    // MOD-43 M1: send a run to another box (P1, P2, P4)
    "box_target_binds_one_local_target_per_machine",
    "box_choices_list_machines_with_executor_age_and_missing_tags",
    // MOD-43 M3: the liveness read (P4)
    "liveness_reads_leases_stored_events_deadlines_and_windows",
    // MOD-135 M1: the close-out law and the `close-out` waiting row (S1-S8)
    "close_out_waits_for_a_finished_settled_item",
    "close_out_refuses_done_over_unlanded_work",
    "close_out_checklist_reads_records_citations_and_children",
    "close_out_accepted_reconfirms_in_the_same_transaction",
    "close_out_accepted_refusals_write_nothing",
    "waiting_holds_no_slot_and_still_overlaps",
    "create_run_records_the_parent_link",
    "a_waiting_run_is_live_everywhere_a_live_run_is",
    // MOD-143 T2: the stored subgraph node (S6)
    "replace_graph_stores_a_subgraph_node",
    "replace_graph_refuses_a_bad_subgraph_node",
    "delete_workspace_refuses_a_graph_a_subgraph_node_holds",
    // MOD-143 R1 F3: `create_phase` checks a subgraph reference as `replace_graph` does
    "create_phase_refuses_a_bad_subgraph_reference",
    // MOD-143 T3: the store operations of the wait (S9, the T3 rows)
    "item_children_lists_the_live_parent_links",
    "child_runs_lists_a_parent_runs_children",
    "wait_run_releases_the_lease_and_keeps_the_box",
    "wait_run_refuses_another_owner_a_non_running_run_or_a_pending_cancel",
    "pending_wakes_lists_a_waiting_run_once_every_child_is_terminal",
    "wake_run_admits_under_the_slot",
    "claim_run_lets_a_child_past_its_waiting_parent",
    "cancel_waiting_run_cancels_its_steps",
    "pending_commands_lists_a_waiting_runs_cancel",
    // MOD-44 M1 T1: the target probe writer (P12)
    "record_target_probe_fills_the_child_box_and_the_target",
    "record_target_probe_failed_keeps_the_digest",
    "record_target_probe_refusals_write_nothing",
    // MOD-44 R1 C-M1: changing a target's locator clears its recorded probe and image digest.
    "edit_target_locator_change_clears_probe",
    // MOD-131 M1 T1: remote boxes, the prober and the optional digest (P9)
    "bind_remote_box_creates_binds_and_refuses",
    "record_target_probe_on_ssh_takes_no_digest",
    "record_target_probe_needs_a_digest_and_a_known_prober",
    "remote_boxes_stay_out_of_dispatch",
    // MOD-131 M1 F1: a bound ssh target is retired, never deleted
    "delete_target_refuses_an_ssh_target_bound_to_its_remote_box",
    // MOD-131 M3 T3: a remote machine and its container (P37)
    "bind_remote_container_creates_binds_and_refuses",
    "remote_container_machines_stay_out_of_dispatch",
    "delete_target_refuses_an_ssh_docker_target_bound_to_its_container",
    // MOD-136 M1 T2: coordinator turns, item-less runs of a project or a workspace's scope row (S4, S5)
    "start_coordinator_run_mints_an_item_less_turn",
    "one_live_coordinator_turn_per_owner",
    "a_coordinator_turn_must_name_its_owner_rightly",
    "coordinator_turns_skip_every_graph_run_reader",
    "workspace_delete_refuses_while_a_coordinator_turn_is_live",
    // MOD-136 M1 T3: a coordinator turn's permission request is listed with no item (S7, S8)
    "open_permissions_list_a_coordinator_turns_request",
    // MOD-136 M3 T1: coordinator turns under their host's lease (S2, S3, S8)
    "a_coordinator_turn_starts_under_its_hosts_lease",
    "an_expired_turn_is_reaped_when_the_owner_opens_another",
    "a_checklist_turn_is_opened_once_per_graph_run",
    "finish_coordinator_turn_is_fenced_on_the_lease",
    "reap_coordinator_turns_fails_only_this_boxs_expired_turns",
    "checklist_turns_due_lists_a_settled_item_of_a_coordinated_project_once",
    "last_coordinator_turn_is_the_owners_newest_settled_turn",
    "a_follow_up_reaches_a_leased_coordinator_turn",
    // MOD-136 M4 T1: a workspace coordinator's relay and the coordinator groups (S1, S2, S9)
    "a_relayed_turn_names_the_workspace_turn_it_came_from",
    "a_relay_is_refused_unless_a_workspace_turn_opens_it",
    "a_relayed_turn_is_one_hop",
    "a_relay_names_a_member_project_of_the_workspace",
    "a_relayed_turn_is_never_a_checklist_turn",
    "an_unleased_start_refuses_a_relayed_spec",
    "relayed_turns_list_the_owners_relays_newest_first_and_no_proposal_text",
    "coordinator_groups_list_the_workspace_then_each_project",
];

/// Runs one case by name against an already-loaded store.
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`. The return type is
/// `()` and not `Result<(), String>` deliberately: the cases are written as `assert_eq!` chains
/// that carry their own messages, and turning twenty bodies into error-returning functions would
/// rewrite the whole suite to gain a string the panic already prints. MOD-6's `pg_conformance.rs`
/// gets its per-case reporting from the loop, not from a `Result`.
///
/// Every arm is boxed, and so is the match (MOD-137): inline, the match's future is as large as its
/// largest case's and sits under every case's poll, and the Postgres run built with the whole
/// workspace's features overflowed the 2 MiB debug test stack. Since MOD-150 M2 each arm builds
/// its case's future in `boxed`'s frame rather than this match's, which otherwise held a stack
/// slot for every case's future; a new arm is `boxed(case, store).await` like the others.
pub async fn run_case<S: WriteStore>(name: &str, store: &S) {
    Box::pin(run_case_inline(name, store)).await;
}

/// Runs every case in [`CASES`], each against a store `make` produced fresh.
///
/// `make` must return a store freshly loaded with [`crate::fixtures::DemoData`] and nothing else;
/// each case gets its own store, so a case is free to mint, edit and transition without
/// disturbing the next one.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all<S, F, Fut>(make: F)
where
    S: WriteStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in CASES {
        run_case(name, &make().await).await;
    }
}

/// The read-only half of the suite, in run order (plan D96). A name never changes.
///
/// A second list beside [`CASES`] rather than a relaxed bound on [`run_case`]: eleven of the
/// twenty-three cases above call [`WriteStore`] methods, so `run_case` cannot be generalised to
/// [`ReadStore`] without splitting every one of them. These eighteen are written against `ReadStore`
/// alone, which is what lets the **mirror** be a target — `CacheStore` implements `ReadStore` and
/// not `WriteStore`, so before this list there was no way to assert that an offline read and an
/// online one agree beyond comparing them pairwise in `htui-store`'s own tests.
///
/// Every case here reads the fixture and writes nothing, so unlike [`CASES`] they may share one
/// store; [`run_all_reads`] still builds a fresh one per case, because a `make` that refreshes a
/// mirror is cheaper to write than one that promises not to have been disturbed.
pub const READ_CASES: &[&str] = &[
    "document_body_round_trip",
    "documents_of_kinds_latest_per_kind_in_order",
    "project_row_has_settings",
    "upstream_diamond_dedup",
    "upstream_in_scope_no_summary",
    "upstream_out_of_scope_stub",
    "run_and_steps_round_trip",
    "trees_and_commits_read_back",
    "resolve_inputs_prefers_this_run_and_skips_losers",
    "requirement_spec_and_areas_read_back",
    "requirements_filter_by_area_state_priority_and_text",
    "item_citations_derive_suspect",
    "coverage_carries_status_and_resolution",
    "requirement_revisions_or_not_cached",
    "tool_call_counts_read_back",
    "step_tail_reads_from_a_seq",
    "close_out_rows_and_checklists_of_the_fixture",
    "project_coverage_agrees_with_the_walk_over_the_fixture",
];

/// Runs one [`READ_CASES`] case by name against an already-loaded store.
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_read_case<S: ReadStore>(name: &str, store: &S) {
    match name {
        "document_body_round_trip" => document_body_round_trip(store).await,
        "documents_of_kinds_latest_per_kind_in_order" => {
            documents_of_kinds_latest_per_kind_in_order(store).await;
        }
        "project_row_has_settings" => project_row_has_settings(store).await,
        "upstream_diamond_dedup" => upstream_diamond_dedup(store).await,
        "upstream_in_scope_no_summary" => upstream_in_scope_no_summary(store).await,
        "upstream_out_of_scope_stub" => upstream_out_of_scope_stub(store).await,
        "run_and_steps_round_trip" => run_and_steps_round_trip(store).await,
        "trees_and_commits_read_back" => trees_and_commits_read_back(store).await,
        "resolve_inputs_prefers_this_run_and_skips_losers" => {
            resolve_inputs_prefers_this_run_and_skips_losers(store).await;
        }
        "requirement_spec_and_areas_read_back" => requirement_spec_and_areas_read_back(store).await,
        "requirements_filter_by_area_state_priority_and_text" => {
            requirements_filter_by_area_state_priority_and_text(store).await;
        }
        "item_citations_derive_suspect" => item_citations_derive_suspect(store).await,
        "coverage_carries_status_and_resolution" => {
            coverage_carries_status_and_resolution(store).await;
        }
        "requirement_revisions_or_not_cached" => requirement_revisions_or_not_cached(store).await,
        "tool_call_counts_read_back" => tool_call_counts_read_back(store).await,
        "step_tail_reads_from_a_seq" => step_tail_reads_from_a_seq(store).await,
        "close_out_rows_and_checklists_of_the_fixture" => {
            close_out_rows_and_checklists_of_the_fixture(store).await;
        }
        "project_coverage_agrees_with_the_walk_over_the_fixture" => {
            project_coverage_agrees_with_the_walk_over_the_fixture(store).await;
        }
        other => panic!("unknown read case `{other}`; READ_CASES and run_read_case disagree"),
    }
}

/// Runs every case in [`READ_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_reads<S, F, Fut>(make: F)
where
    S: ReadStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in READ_CASES {
        run_read_case(name, &make().await).await;
    }
}

/// The worker log half of the suite (MOD-122 M2 plan D1, blueprint F1), in run order. A name
/// never changes.
///
/// A third list beside [`CASES`] and [`READ_CASES`] rather than more entries in `CASES`: these
/// cases need [`WorkerLogStore`], a narrow trait only `MemStore` and `PgStore` implement, and
/// widening [`run_case`]'s bound would ask it of every `WriteStore`. Each case writes, so
/// [`run_all_worker_logs`] builds a fresh store per case.
///
/// What a generic case cannot plant (another user's box, a second box of this user, a settings
/// blob that is not an object) is shown per backend: `mem.rs` and `worker_log_pg.rs`.
pub const WORKER_LOG_CASES: &[&str] = &[
    "worker_log_append_then_read_in_id_order",
    "worker_log_unknown_box_is_not_found",
    "worker_log_text_is_capped_and_nul_free",
    "worker_log_prune_cuts_by_age_then_caps_per_box",
    "worker_log_set_box_log_level_keeps_the_rest_of_the_blob",
];

/// Runs one [`WORKER_LOG_CASES`] case by name against an already-loaded store. Every arm is
/// boxed, as [`run_case`]'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_worker_log_case<S: WriteStore + WorkerLogStore>(name: &str, store: &S) {
    Box::pin(run_worker_log_case_inline(name, store)).await;
}

async fn run_worker_log_case_inline<S: WriteStore + WorkerLogStore>(name: &str, store: &S) {
    match name {
        "worker_log_append_then_read_in_id_order" => {
            Box::pin(worker_log_append_then_read_in_id_order(store)).await;
        }
        "worker_log_unknown_box_is_not_found" => {
            Box::pin(worker_log_unknown_box_is_not_found(store)).await;
        }
        "worker_log_text_is_capped_and_nul_free" => {
            Box::pin(worker_log_text_is_capped_and_nul_free(store)).await;
        }
        "worker_log_prune_cuts_by_age_then_caps_per_box" => {
            Box::pin(worker_log_prune_cuts_by_age_then_caps_per_box(store)).await;
        }
        "worker_log_set_box_log_level_keeps_the_rest_of_the_blob" => {
            Box::pin(worker_log_set_box_log_level_keeps_the_rest_of_the_blob(
                store,
            ))
            .await;
        }
        other => panic!(
            "unknown worker log case `{other}`; WORKER_LOG_CASES and run_worker_log_case disagree"
        ),
    }
}

/// Runs every case in [`WORKER_LOG_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_worker_logs<S, F, Fut>(make: F)
where
    S: WriteStore + WorkerLogStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in WORKER_LOG_CASES {
        run_worker_log_case(name, &make().await).await;
    }
}

/// The activity half of the suite (MOD-122 M3 plan D1-D4, D7; blueprint F1), in run order. A name
/// never changes.
///
/// A fourth list, for the reason [`WORKER_LOG_CASES`] is a third: these cases need
/// [`ActivityStore`], which only `MemStore` and `PgStore` implement. Each case writes, so
/// [`run_all_activity`] builds a fresh store per case, and each asserts first that the fixture
/// ships no event (plan D13: loading the demo writes none).
///
/// What a generic case cannot reach is shown per backend, in `mem.rs` and the Postgres tests:
/// another user's events, a graph run that finishes over a `closed` item (close-out refuses an
/// item with a live run), and a workspace delete's cleared workspace.
pub const ACTIVITY_CASES: &[&str] = &[
    "gate_is_pinned_until_answered",
    "run_park_kinds",
    "blocked_item_is_unblock",
    "permission_pending_is_pinned",
    "failures",
    "plain",
    "same_status_writes_nothing",
    "newest_pin_per_subject",
    "paging",
    "prune",
    "delete_project_keeps_failures",
    "text_is_cut_at_a_char_boundary",
    "a_coordinator_turns_events_read_as_a_conversation",
];

/// Runs one [`ACTIVITY_CASES`] case by name against an already-loaded store. Every arm is boxed,
/// as [`run_case`]'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_activity_case<S: WriteStore + ActivityStore>(name: &str, store: &S) {
    Box::pin(run_activity_case_inline(name, store)).await;
}

async fn run_activity_case_inline<S: WriteStore + ActivityStore>(name: &str, store: &S) {
    match name {
        "gate_is_pinned_until_answered" => Box::pin(gate_is_pinned_until_answered(store)).await,
        "run_park_kinds" => Box::pin(run_park_kinds(store)).await,
        "blocked_item_is_unblock" => Box::pin(blocked_item_is_unblock(store)).await,
        "permission_pending_is_pinned" => Box::pin(permission_pending_is_pinned(store)).await,
        "failures" => Box::pin(failures(store)).await,
        "plain" => Box::pin(plain(store)).await,
        "same_status_writes_nothing" => Box::pin(same_status_writes_nothing(store)).await,
        "newest_pin_per_subject" => Box::pin(newest_pin_per_subject(store)).await,
        "paging" => Box::pin(paging(store)).await,
        "prune" => Box::pin(prune(store)).await,
        "delete_project_keeps_failures" => Box::pin(delete_project_keeps_failures(store)).await,
        "text_is_cut_at_a_char_boundary" => Box::pin(text_is_cut_at_a_char_boundary(store)).await,
        "a_coordinator_turns_events_read_as_a_conversation" => {
            Box::pin(a_coordinator_turns_events_read_as_a_conversation(store)).await
        }
        other => {
            panic!("unknown activity case `{other}`; ACTIVITY_CASES and run_activity_case disagree")
        }
    }
}

/// Runs every case in [`ACTIVITY_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_activity<S, F, Fut>(make: F)
where
    S: WriteStore + ActivityStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in ACTIVITY_CASES {
        run_activity_case(name, &make().await).await;
    }
}

/// The indexer lease half of the suite (MOD-159 M1 plan D3), in run order. A name never changes.
///
/// A fourth list beside [`CASES`], [`READ_CASES`] and [`WORKER_LOG_CASES`], for the reason the
/// worker log list is one: these cases need [`IndexerLeaseStore`], a narrow trait only `MemStore`
/// and `PgStore` implement. Each case writes, so [`run_all_indexer_leases`] builds a fresh store per
/// case. Expiry is the store's clock, so a lapsed lease is a zero TTL, as the run-lease cases make
/// one (MOD-40 plan D10), and expiries are compared with each other, never with the test's clock.
pub const INDEXER_LEASE_CASES: &[&str] = &[
    "indexer_lease_is_taken_when_no_row_exists",
    "indexer_lease_held_by_another_owner_is_refused_with_its_holder",
    "indexer_lease_taken_again_by_its_owner_is_ours_and_renewed",
    "an_expired_indexer_lease_is_taken_by_another_owner",
    "renewing_an_indexer_lease_another_owner_took_answers_false",
    "releasing_frees_every_lease_of_the_owner_and_only_those",
    "indexer_leases_of_two_collections_are_independent",
    "an_out_of_range_indexer_lease_ttl_is_refused",
    "an_indexer_lease_its_owner_let_lapse_is_ours_again",
    "releasing_one_indexer_lease_leaves_the_owners_others",
    "a_pass_request_on_a_live_lease_names_its_holder_and_only_the_holder_claims_it",
    "a_pass_request_on_a_free_released_or_lapsed_lease_records_nothing",
    "a_pass_request_made_after_a_claim_waits_for_the_next_claim",
    "a_pass_request_survives_takes_and_releases_until_claimed",
    "take_or_request_pass_takes_a_free_lease_and_asks_a_live_holder",
];

/// Runs one [`INDEXER_LEASE_CASES`] case by name against an already-loaded store. Every arm is
/// boxed, as [`run_case`]'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_indexer_lease_case<S: WriteStore + IndexerLeaseStore>(name: &str, store: &S) {
    Box::pin(run_indexer_lease_case_inline(name, store)).await;
}

async fn run_indexer_lease_case_inline<S: WriteStore + IndexerLeaseStore>(name: &str, store: &S) {
    match name {
        "indexer_lease_is_taken_when_no_row_exists" => {
            Box::pin(indexer_lease_is_taken_when_no_row_exists(store)).await;
        }
        "indexer_lease_held_by_another_owner_is_refused_with_its_holder" => {
            Box::pin(indexer_lease_held_by_another_owner_is_refused_with_its_holder(store)).await;
        }
        "indexer_lease_taken_again_by_its_owner_is_ours_and_renewed" => {
            Box::pin(indexer_lease_taken_again_by_its_owner_is_ours_and_renewed(
                store,
            ))
            .await;
        }
        "an_expired_indexer_lease_is_taken_by_another_owner" => {
            Box::pin(an_expired_indexer_lease_is_taken_by_another_owner(store)).await;
        }
        "renewing_an_indexer_lease_another_owner_took_answers_false" => {
            Box::pin(renewing_an_indexer_lease_another_owner_took_answers_false(
                store,
            ))
            .await;
        }
        "releasing_frees_every_lease_of_the_owner_and_only_those" => {
            Box::pin(releasing_frees_every_lease_of_the_owner_and_only_those(
                store,
            ))
            .await;
        }
        "indexer_leases_of_two_collections_are_independent" => {
            Box::pin(indexer_leases_of_two_collections_are_independent(store)).await;
        }
        "an_out_of_range_indexer_lease_ttl_is_refused" => {
            Box::pin(an_out_of_range_indexer_lease_ttl_is_refused(store)).await;
        }
        "an_indexer_lease_its_owner_let_lapse_is_ours_again" => {
            Box::pin(an_indexer_lease_its_owner_let_lapse_is_ours_again(store)).await;
        }
        "releasing_one_indexer_lease_leaves_the_owners_others" => {
            Box::pin(releasing_one_indexer_lease_leaves_the_owners_others(store)).await;
        }
        "a_pass_request_on_a_live_lease_names_its_holder_and_only_the_holder_claims_it" => {
            Box::pin(
                a_pass_request_on_a_live_lease_names_its_holder_and_only_the_holder_claims_it(
                    store,
                ),
            )
            .await;
        }
        "a_pass_request_on_a_free_released_or_lapsed_lease_records_nothing" => {
            Box::pin(a_pass_request_on_a_free_released_or_lapsed_lease_records_nothing(store))
                .await;
        }
        "a_pass_request_made_after_a_claim_waits_for_the_next_claim" => {
            Box::pin(a_pass_request_made_after_a_claim_waits_for_the_next_claim(
                store,
            ))
            .await;
        }
        "a_pass_request_survives_takes_and_releases_until_claimed" => {
            Box::pin(a_pass_request_survives_takes_and_releases_until_claimed(
                store,
            ))
            .await;
        }
        "take_or_request_pass_takes_a_free_lease_and_asks_a_live_holder" => {
            Box::pin(take_or_request_pass_takes_a_free_lease_and_asks_a_live_holder(store)).await;
        }
        other => panic!(
            "unknown indexer lease case `{other}`; INDEXER_LEASE_CASES and run_indexer_lease_case \
             disagree"
        ),
    }
}

/// Runs every case in [`INDEXER_LEASE_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_indexer_leases<S, F, Fut>(make: F)
where
    S: WriteStore + IndexerLeaseStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in INDEXER_LEASE_CASES {
        run_indexer_lease_case(name, &make().await).await;
    }
}

/// The enrolled target half of the suite (MOD-47 M3 plan T1a), in run order. A name never changes.
///
/// A ninth list beside [`CASES`], [`READ_CASES`], [`WORKER_LOG_CASES`], [`ACTIVITY_CASES`],
/// [`INDEXER_LEASE_CASES`] and the rest, for the reason the indexer lease list is one: these cases
/// need a bound `enrolled` target, which no [`WriteStore`] verb creates (only
/// [`ServerStore::redeem_enrolment_token`] does), and `local_target` is a [`WorkerStore`] read.
/// Each case writes, so [`run_all_enrolled_targets`] builds a fresh store per case.
pub const ENROLLED_TARGET_CASES: &[&str] = &[
    "box_target_of_an_enrolled_box_is_its_enrolled_target",
    "box_choices_does_not_ask_an_enrolled_box_for_checkouts",
    "record_target_probe_on_an_enrolled_target_makes_it_ready",
    "local_target_answers_an_enrolled_boxs_enrolled_target",
];

/// Runs one [`ENROLLED_TARGET_CASES`] case by name against an already-loaded store. Every arm is
/// boxed, as [`run_case`]'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_enrolled_target_case<
    S: WriteStore + crate::store::WorkerStore + crate::store::ServerStore,
>(
    name: &str,
    store: &S,
) {
    match name {
        "box_target_of_an_enrolled_box_is_its_enrolled_target" => {
            Box::pin(box_target_of_an_enrolled_box_is_its_enrolled_target(store)).await;
        }
        "box_choices_does_not_ask_an_enrolled_box_for_checkouts" => {
            Box::pin(box_choices_does_not_ask_an_enrolled_box_for_checkouts(
                store,
            ))
            .await;
        }
        "record_target_probe_on_an_enrolled_target_makes_it_ready" => {
            Box::pin(record_target_probe_on_an_enrolled_target_makes_it_ready(
                store,
            ))
            .await;
        }
        "local_target_answers_an_enrolled_boxs_enrolled_target" => {
            Box::pin(local_target_answers_an_enrolled_boxs_enrolled_target(store)).await;
        }
        other => panic!(
            "unknown enrolled target case `{other}`; ENROLLED_TARGET_CASES and \
             run_enrolled_target_case disagree"
        ),
    }
}

/// Runs every case in [`ENROLLED_TARGET_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_enrolled_targets<S, F, Fut>(make: F)
where
    S: WriteStore + crate::store::WorkerStore + crate::store::ServerStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in ENROLLED_TARGET_CASES {
        run_enrolled_target_case(name, &make().await).await;
    }
}

/// The index change read half of the suite (MOD-159 M2 plan D3), in run order. A name never
/// changes.
///
/// A sixth list beside [`CASES`], [`READ_CASES`], [`WORKER_LOG_CASES`], [`ACTIVITY_CASES`] and
/// [`INDEXER_LEASE_CASES`], for the reason the indexer lease list is one: these cases need
/// [`IndexChangesStore`], a narrow trait only `MemStore` and `PgStore` implement. Each case writes,
/// so [`run_all_index_changes`] builds a fresh store per case. Every `since` is the store's own
/// [`IndexChangesStore::index_clock`], never the test's clock; a document's `created_at` is its
/// writer's on both stores, so a document to be listed is stamped a second after `since` and one
/// to be left out a second before it; a note's is too (MOD-112 M3). MOD-112 M3's transcript cases
/// append to the demo's `STEP_PLAN` under [`StepFence::Unleased`]: demo runs carry no lease owner.
pub const INDEX_CHANGES_CASES: &[&str] = &[
    "index_changes_list_an_item_minted_or_edited_after_since",
    "index_changes_list_an_item_whose_status_moved",
    "index_changes_list_an_item_that_gained_a_document_version",
    "index_changes_list_a_requirement_minted_or_amended_after_since",
    "index_changes_list_an_owner_document_of_a_project_or_a_scope_row",
    "index_changes_leave_out_rows_before_since_and_projects_not_asked",
    "the_index_clock_brackets_a_write",
    "index_changes_list_an_item_that_gained_a_note",
    "index_notes_list_every_note_of_the_projects_items",
    "index_transcripts_list_item_run_steps_past_the_cursor",
    "index_transcripts_leave_out_a_chat_without_an_item",
    "index_transcript_heads_are_each_item_run_steps_last_seq",
    "index_events_read_the_named_events_in_order",
    "index_changes_list_a_memory_entry_written_after_since",
];

/// Runs one [`INDEX_CHANGES_CASES`] case by name against an already-loaded store. Every arm is
/// boxed, as [`run_case`]'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_index_changes_case<S: WriteStore + IndexChangesStore>(name: &str, store: &S) {
    Box::pin(run_index_changes_case_inline(name, store)).await;
}

async fn run_index_changes_case_inline<S: WriteStore + IndexChangesStore>(name: &str, store: &S) {
    match name {
        "index_changes_list_an_item_minted_or_edited_after_since" => {
            Box::pin(index_changes_list_an_item_minted_or_edited_after_since(
                store,
            ))
            .await;
        }
        "index_changes_list_an_item_whose_status_moved" => {
            Box::pin(index_changes_list_an_item_whose_status_moved(store)).await;
        }
        "index_changes_list_an_item_that_gained_a_document_version" => {
            Box::pin(index_changes_list_an_item_that_gained_a_document_version(
                store,
            ))
            .await;
        }
        "index_changes_list_a_requirement_minted_or_amended_after_since" => {
            Box::pin(index_changes_list_a_requirement_minted_or_amended_after_since(store)).await;
        }
        "index_changes_list_an_owner_document_of_a_project_or_a_scope_row" => {
            Box::pin(index_changes_list_an_owner_document_of_a_project_or_a_scope_row(store)).await;
        }
        "index_changes_leave_out_rows_before_since_and_projects_not_asked" => {
            Box::pin(index_changes_leave_out_rows_before_since_and_projects_not_asked(store)).await;
        }
        "the_index_clock_brackets_a_write" => {
            Box::pin(the_index_clock_brackets_a_write(store)).await;
        }
        "index_changes_list_an_item_that_gained_a_note" => {
            Box::pin(index_changes_list_an_item_that_gained_a_note(store)).await;
        }
        "index_notes_list_every_note_of_the_projects_items" => {
            Box::pin(index_notes_list_every_note_of_the_projects_items(store)).await;
        }
        "index_transcripts_list_item_run_steps_past_the_cursor" => {
            Box::pin(index_transcripts_list_item_run_steps_past_the_cursor(store)).await;
        }
        "index_transcripts_leave_out_a_chat_without_an_item" => {
            Box::pin(index_transcripts_leave_out_a_chat_without_an_item(store)).await;
        }
        "index_transcript_heads_are_each_item_run_steps_last_seq" => {
            Box::pin(index_transcript_heads_are_each_item_run_steps_last_seq(
                store,
            ))
            .await;
        }
        "index_events_read_the_named_events_in_order" => {
            Box::pin(index_events_read_the_named_events_in_order(store)).await;
        }
        "index_changes_list_a_memory_entry_written_after_since" => {
            Box::pin(index_changes_list_a_memory_entry_written_after_since(store)).await;
        }
        other => panic!(
            "unknown index changes case `{other}`; INDEX_CHANGES_CASES and run_index_changes_case \
             disagree"
        ),
    }
}

/// Runs every case in [`INDEX_CHANGES_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_index_changes<S, F, Fut>(make: F)
where
    S: WriteStore + IndexChangesStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in INDEX_CHANGES_CASES {
        run_index_changes_case(name, &make().await).await;
    }
}

/// The near-duplicate check half of the suite (MOD-167 M2 plan S1-S9), in run order. A name never
/// changes.
///
/// An eighth list beside [`CASES`], [`READ_CASES`], [`WORKER_LOG_CASES`], [`ACTIVITY_CASES`],
/// [`INDEXER_LEASE_CASES`], [`INDEX_CHANGES_CASES`] and [`WORKSPACE_READ_CASES`], for the reason the
/// index change list is one: these cases need [`MemoryNeighbourStore`], a narrow trait only
/// `MemStore` and `PgStore` implement. Each case writes, so [`run_all_memory_neighbours`] builds a
/// fresh store per case. Entries are made with `create_memory_entry` in the fixture's two
/// projects, and a check is recorded in the `Platform` workspace's collection or the global one.
pub const MEMORY_NEIGHBOUR_CASES: &[&str] = &[
    "memory_neighbours_of_an_unchecked_or_unknown_entry_answer_none",
    "a_recorded_check_counts_for_its_collection_and_embedder_only",
    "recording_a_check_again_replaces_it",
    "memory_neighbours_union_the_current_versions_checks_across_collections",
    "a_check_finding_nothing_answers_an_empty_list",
    "a_check_of_an_unknown_entry_records_nothing",
    "a_non_finite_cosine_is_refused",
    "checks_and_neighbours_go_with_their_entrys_project",
];

/// Runs one [`MEMORY_NEIGHBOUR_CASES`] case by name against an already-loaded store. Every arm is
/// boxed, as [`run_case`]'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_memory_neighbour_case<S: WriteStore + MemoryNeighbourStore>(
    name: &str,
    store: &S,
) {
    Box::pin(run_memory_neighbour_case_inline(name, store)).await;
}

async fn run_memory_neighbour_case_inline<S: WriteStore + MemoryNeighbourStore>(
    name: &str,
    store: &S,
) {
    match name {
        "memory_neighbours_of_an_unchecked_or_unknown_entry_answer_none" => {
            Box::pin(memory_neighbours_of_an_unchecked_or_unknown_entry_answer_none(store)).await;
        }
        "a_recorded_check_counts_for_its_collection_and_embedder_only" => {
            Box::pin(a_recorded_check_counts_for_its_collection_and_embedder_only(store)).await;
        }
        "recording_a_check_again_replaces_it" => {
            Box::pin(recording_a_check_again_replaces_it(store)).await;
        }
        "memory_neighbours_union_the_current_versions_checks_across_collections" => {
            Box::pin(memory_neighbours_union_the_current_versions_checks_across_collections(store))
                .await;
        }
        "a_check_finding_nothing_answers_an_empty_list" => {
            Box::pin(a_check_finding_nothing_answers_an_empty_list(store)).await;
        }
        "a_check_of_an_unknown_entry_records_nothing" => {
            Box::pin(a_check_of_an_unknown_entry_records_nothing(store)).await;
        }
        "a_non_finite_cosine_is_refused" => {
            Box::pin(a_non_finite_cosine_is_refused(store)).await;
        }
        "checks_and_neighbours_go_with_their_entrys_project" => {
            Box::pin(checks_and_neighbours_go_with_their_entrys_project(store)).await;
        }
        other => panic!(
            "unknown memory neighbour case `{other}`; MEMORY_NEIGHBOUR_CASES and \
             run_memory_neighbour_case disagree"
        ),
    }
}

/// Runs every case in [`MEMORY_NEIGHBOUR_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_memory_neighbours<S, F, Fut>(make: F)
where
    S: WriteStore + MemoryNeighbourStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in MEMORY_NEIGHBOUR_CASES {
        run_memory_neighbour_case(name, &make().await).await;
    }
}

/// The workspace read half of the suite (MOD-112 M1 plan D2-D5, M2 plan D2), in run order. A
/// name never changes.
///
/// A seventh list beside [`CASES`], [`READ_CASES`], [`WORKER_LOG_CASES`], [`ACTIVITY_CASES`],
/// [`INDEXER_LEASE_CASES`] and [`INDEX_CHANGES_CASES`], bound to `WriteStore + WorkerStore`:
/// `read_reach` and `item_text_matches` are [`WorkerStore`](crate::store::WorkerStore) reads only
/// `MemStore`, `PgStore` and `Writer` implement. Cases write, so [`run_all_workspace_reads`]
/// builds a fresh store per case.
pub const WORKSPACE_READ_CASES: &[&str] = &[
    "read_reach_of_a_recorded_workspace_is_its_scope_row_and_members",
    "read_reach_without_a_workspace_spans_every_workspace_of_the_project",
    "read_reach_narrows_to_home_for_no_or_an_unknown_workspace",
    "item_text_matches_finds_key_title_and_body_case_insensitively",
    "item_text_matches_takes_percent_and_underscore_literally",
    "worker_items_answers_what_read_store_items_answers",
    "worker_requirement_and_owner_document_reads_answer_what_read_store_answers",
    "latest_graph_runs_answer_each_items_newest_run_with_its_records",
    "latest_graph_runs_refuses_more_than_a_hundred_items",
];

/// Runs one [`WORKSPACE_READ_CASES`] case by name against an already-loaded store. Every arm is
/// boxed, as [`run_case`]'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_workspace_read_case<S>(name: &str, store: &S)
where
    S: WriteStore + crate::store::WorkerStore,
{
    Box::pin(run_workspace_read_case_inline(name, store)).await;
}

async fn run_workspace_read_case_inline<S>(name: &str, store: &S)
where
    S: WriteStore + crate::store::WorkerStore,
{
    match name {
        "read_reach_of_a_recorded_workspace_is_its_scope_row_and_members" => {
            Box::pin(read_reach_of_a_recorded_workspace_is_its_scope_row_and_members(store)).await;
        }
        "read_reach_without_a_workspace_spans_every_workspace_of_the_project" => {
            Box::pin(read_reach_without_a_workspace_spans_every_workspace_of_the_project(store))
                .await;
        }
        "read_reach_narrows_to_home_for_no_or_an_unknown_workspace" => {
            Box::pin(read_reach_narrows_to_home_for_no_or_an_unknown_workspace(
                store,
            ))
            .await;
        }
        "item_text_matches_finds_key_title_and_body_case_insensitively" => {
            Box::pin(item_text_matches_finds_key_title_and_body_case_insensitively(store)).await;
        }
        "item_text_matches_takes_percent_and_underscore_literally" => {
            Box::pin(item_text_matches_takes_percent_and_underscore_literally(
                store,
            ))
            .await;
        }
        "worker_items_answers_what_read_store_items_answers" => {
            Box::pin(worker_items_answers_what_read_store_items_answers(store)).await;
        }
        "worker_requirement_and_owner_document_reads_answer_what_read_store_answers" => {
            Box::pin(
                worker_requirement_and_owner_document_reads_answer_what_read_store_answers(store),
            )
            .await;
        }
        "latest_graph_runs_answer_each_items_newest_run_with_its_records" => {
            Box::pin(latest_graph_runs_answer_each_items_newest_run_with_its_records(store)).await;
        }
        "latest_graph_runs_refuses_more_than_a_hundred_items" => {
            Box::pin(latest_graph_runs_refuses_more_than_a_hundred_items(store)).await;
        }
        other => panic!(
            "unknown workspace read case `{other}`; WORKSPACE_READ_CASES and \
             run_workspace_read_case disagree"
        ),
    }
}

/// Runs every case in [`WORKSPACE_READ_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_workspace_reads<S, F, Fut>(make: F)
where
    S: WriteStore + crate::store::WorkerStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in WORKSPACE_READ_CASES {
        run_workspace_read_case(name, &make().await).await;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ACTIVITY_CASES, CASES, ENROLLED_TARGET_CASES, INDEX_CHANGES_CASES, INDEXER_LEASE_CASES,
        MEMORY_NEIGHBOUR_CASES, READ_CASES, WORKER_LOG_CASES, WORKSPACE_READ_CASES,
        run_activity_case, run_case, run_enrolled_target_case, run_index_changes_case,
        run_indexer_lease_case, run_memory_neighbour_case, run_read_case, run_worker_log_case,
        run_workspace_read_case,
    };
    use crate::store::MemStore;

    #[test]
    fn case_names_are_unique() {
        let mut sorted = CASES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), CASES.len(), "case names are the suite's API");

        // The nine lists are reported separately by MOD-6's binding, so a name may not be in two
        // either: a duplicate across them would be run twice and reported once.
        let mut all: Vec<&str> = CASES
            .iter()
            .chain(READ_CASES)
            .chain(WORKER_LOG_CASES)
            .chain(ACTIVITY_CASES)
            .chain(INDEXER_LEASE_CASES)
            .chain(INDEX_CHANGES_CASES)
            .chain(MEMORY_NEIGHBOUR_CASES)
            .chain(WORKSPACE_READ_CASES)
            .chain(ENROLLED_TARGET_CASES)
            .copied()
            .collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(
            all.len(),
            CASES.len()
                + READ_CASES.len()
                + WORKER_LOG_CASES.len()
                + ACTIVITY_CASES.len()
                + INDEXER_LEASE_CASES.len()
                + INDEX_CHANGES_CASES.len()
                + MEMORY_NEIGHBOUR_CASES.len()
                + WORKSPACE_READ_CASES.len()
                + ENROLLED_TARGET_CASES.len(),
            "a case name is unique across the nine lists"
        );
    }

    /// Every test this module's doc comments cross-refer to exists under the name they give it.
    ///
    /// The suite delegates what §6.1 cannot read back - `run_step.usage`, `run_step.prompt_digest`,
    /// the `agent` row - to *named* per-backend tests, so a name that never existed (or has since
    /// been renamed) turns the delegation into a dead end that reads like coverage:
    /// `set_step_usage_writes_usage_and_digest` shipped naming a `store::mem` test that was never
    /// written. Two shapes of reference are checked, both taken from inline-code spans: a bare
    /// snake_case name of four or more underscores (a test in this crate) and `<file>.rs::<name>`
    /// (a test in the named file). A file the table below does not know is a failure, not a skip:
    /// an unchecked reference is exactly the hole this test exists to close. This module's own text
    /// is `conformance.rs` together with every `.rs` file under `src/store/conformance/` (the
    /// cases, one file per area); the table reads `mem.rs` the same way, with every `.rs` file
    /// under `src/store/mem/` (where the `MemStore` unit tests live, one file per topic), and two
    /// `htui-store` integration tests, all at run time: `pg_criteria.rs` (with every file under
    /// `pg_criteria/`) and, for MOD-7
    /// milestone 2's box editor, `box_identity.rs`.
    /// Spans that are not plain snake_case are skipped, which is what keeps this test's own message
    /// templates - compiled into the source it scans - from being read as references.
    ///
    /// A third shape is a failure rather than either: `<file>::<name>`, two snake_case halves
    /// joined by `::` where the right one reads like a test name. It is the near-miss of the
    /// second shape - MOD-4 shipped four of them - and it reaches neither arm, so it was skipped
    /// in silence while reading exactly like a checked delegation. Module and lint paths
    /// (`store::mem`, `clippy::type_complexity`) are not test names and stay skipped. `PENDING`
    /// below is the one sanctioned exemption, for a delegation whose target another task writes.
    #[test]
    fn every_cross_referenced_test_name_exists() {
        /// Names the doc comments above delegate to that the tree does not carry **yet**: each is
        /// a `pg_criteria.rs` test T2 of MOD-4 writes, against a column or a concurrency the
        /// `MemStore` half cannot show.
        ///
        /// An entry is an exemption from the assertion below and nothing else: the reference is
        /// still spelled `pg_criteria.rs::<name>`, so the moment T2 defines the fn the exemption
        /// goes stale and this test says so by name. Deleting the entry is then the whole of the
        /// work, and the delegation becomes checked for real. Writing the reference *without* the
        /// `.rs` instead - which is how these four shipped - is no longer possible: a span that
        /// joins two snake_case halves with `::` and whose right half reads like a test name is a
        /// failure below, because that shape reaches neither arm and was silently skipped.
        const PENDING: &[&str] = &[];

        // The same, for MOD-7 milestone 2's Postgres-only box editor tests (D54).
        let box_identity = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../htui-store/tests/it/box_identity.rs"),
        )
        .expect("read crates/htui-store/tests/it/box_identity.rs");
        // A module's text, read at run time as one body: `<root>/<stem>.rs` and every `.rs` file
        // under `<root>/<stem>/` (recursive), in path order, joined with a newline. A directory
        // that does not exist contributes nothing.
        let module_text_in = |root: &std::path::Path, stem: &str| {
            let store = root.to_path_buf();
            let mut files = vec![store.join(format!("{stem}.rs"))];
            let mut dirs = vec![store.join(stem)];
            while let Some(dir) = dirs.pop() {
                if !dir.is_dir() {
                    continue;
                }
                for entry in std::fs::read_dir(&dir)
                    .unwrap_or_else(|err| panic!("read directory {}: {err}", dir.display()))
                {
                    let path = entry.expect("a directory entry").path();
                    if path.is_dir() {
                        dirs.push(path);
                    } else if path.extension().is_some_and(|ext| ext == "rs") {
                        files.push(path);
                    }
                }
            }
            files.sort();
            files
                .iter()
                .map(|path| {
                    std::fs::read_to_string(path)
                        .unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let module_text = |stem: &str| {
            module_text_in(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/store"),
                stem,
            )
        };
        // This module's own text, doc comments included, and the sibling `MemStore` unit tests.
        let own = module_text("conformance");
        let mem = module_text("mem");
        // Another crate's integration test binary, so it is read at run time rather than through
        // `include_str!`: `htui-core` must not take a compile-time dependency on `htui-store`.
        // `pg_criteria.rs` plus every file under `pg_criteria/`, the same way.
        let pg_criteria = module_text_in(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../htui-store/tests/it"),
            "pg_criteria",
        );

        // `(` for a plain fn, `<` for a generic one: every case in this module is `fn name<S: ..>`.
        let defines = |source: &str, name: &str| {
            source.contains(&format!("fn {name}(")) || source.contains(&format!("fn {name}<"))
        };
        let snake_case = |token: &str| {
            token.starts_with(|c: char| c.is_ascii_lowercase())
                && token
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        };

        let mut checked = 0_usize;
        // Inline-code spans, line by line: a span never wraps a line in these files, and taking the
        // odd fields of a line-local split keeps an unbalanced backtick from shifting every later
        // token by one.
        for token in own
            .lines()
            .flat_map(|line| line.split('`').skip(1).step_by(2))
        {
            if let Some((file, name)) = token.split_once(".rs::") {
                if !snake_case(file) || !snake_case(name) {
                    continue;
                }
                let source = match file {
                    "conformance" => own.as_str(),
                    "mem" => mem.as_str(),
                    "pg_criteria" => pg_criteria.as_str(),
                    "box_identity" => box_identity.as_str(),
                    other => panic!(
                        "`{other}.rs::{name}` points at a file this test cannot read: add it to \
                         the table in `every_cross_referenced_test_name_exists`"
                    ),
                };
                if PENDING.contains(&name) {
                    assert!(
                        !defines(source, name),
                        "`{file}.rs` now defines `{name}`: delete its PENDING entry, which is \
                         what turns the reference into a checked one"
                    );
                    continue;
                }
                assert!(
                    defines(source, name),
                    "a doc comment names `{file}.rs::{name}`, but `{file}.rs` defines no such fn"
                );
                checked += 1;
            } else if let Some((left, right)) = token.split_once("::")
                && snake_case(left)
                && snake_case(right)
                && right.matches('_').count() >= 4
            {
                // `store::mem` and `clippy::type_complexity` are module and lint paths and stay
                // skipped; a right half shaped like a test name is a delegation that meant to be
                // checked and reached neither arm above.
                panic!(
                    "a doc comment names the test `{token}`, which this scanner cannot check: \
                     spell a test in another file with its file name and extension, as the doc \
                     comment on this fn describes"
                );
            } else if snake_case(token) && token.matches('_').count() >= 4 {
                assert!(
                    defines(&own, token) || defines(&mem, token),
                    "a doc comment names the test `{token}`, but neither `conformance.rs`, a file \
                     under `conformance/`, `mem.rs` nor a file under `mem/` defines a fn by that \
                     name"
                );
                checked += 1;
            }
        }
        assert!(
            checked >= 4,
            "the scanner found only {checked} cross-references: the doc comments it reads have \
             been reshaped and it is no longer checking them"
        );
    }

    #[tokio::test]
    async fn run_case_accepts_every_name_in_cases() {
        // `run_case` panics on a name it does not know, which is the whole point of its `match`:
        // running the list through it is what keeps `CASES` and the dispatcher in step.
        for name in CASES {
            run_case(name, &MemStore::demo()).await;
        }
    }

    /// The same guard for the read half (plan D96): `run_read_case`'s `match` is the only thing
    /// that can disagree with [`READ_CASES`], and a name in the list with no arm is a case that
    /// silently never ran on the mirror.
    #[tokio::test]
    async fn run_read_case_accepts_every_name_in_read_cases() {
        // One store for all six: every read case writes nothing, which is what makes the list
        // runnable against a `CacheStore` at all.
        let store = MemStore::demo();
        for name in READ_CASES {
            run_read_case(name, &store).await;
        }
    }

    /// The same guard for the worker log half (MOD-122 M2, blueprint F1): each case writes, so
    /// each gets a fresh store.
    #[tokio::test]
    async fn run_worker_log_case_accepts_every_name() {
        for name in WORKER_LOG_CASES {
            run_worker_log_case(name, &MemStore::demo()).await;
        }
    }

    /// The same guard for the activity half (MOD-122 M3): each case writes, so each gets a fresh
    /// store.
    #[tokio::test]
    async fn run_activity_case_accepts_every_name() {
        for name in ACTIVITY_CASES {
            run_activity_case(name, &MemStore::demo()).await;
        }
    }

    /// The same guard for the indexer lease half (MOD-159 M1 plan D3): each case writes, so each
    /// gets a fresh store.
    #[tokio::test]
    async fn run_indexer_lease_case_accepts_every_name() {
        for name in INDEXER_LEASE_CASES {
            run_indexer_lease_case(name, &MemStore::demo()).await;
        }
    }

    /// The same guard for the enrolled target half (MOD-47 M3 plan T1a): each case writes, so each
    /// gets a fresh store.
    #[tokio::test]
    async fn run_enrolled_target_case_accepts_every_name() {
        for name in ENROLLED_TARGET_CASES {
            run_enrolled_target_case(name, &MemStore::demo()).await;
        }
    }

    /// The same guard for the index change read (MOD-159 M2 plan D3): each case writes, so each
    /// gets a fresh store.
    #[tokio::test]
    async fn run_index_changes_case_accepts_every_name() {
        for name in INDEX_CHANGES_CASES {
            run_index_changes_case(name, &MemStore::demo()).await;
        }
    }

    /// The same guard for the near-duplicate check (MOD-167 M2): each case writes, so each gets a
    /// fresh store.
    #[tokio::test]
    async fn run_memory_neighbour_case_accepts_every_name() {
        for name in MEMORY_NEIGHBOUR_CASES {
            run_memory_neighbour_case(name, &MemStore::demo()).await;
        }
    }

    /// The same guard for the workspace reads (MOD-112 M1 plan D2-D5): each case writes, so each
    /// gets a fresh store.
    #[tokio::test]
    async fn run_workspace_read_case_accepts_every_name() {
        for name in WORKSPACE_READ_CASES {
            run_workspace_read_case(name, &MemStore::demo()).await;
        }
    }
}

mod agent_writes;
mod child_waits;
mod close_out;
mod collects;
mod coordinator;
mod coordinator_relay;
mod coordinator_turns;
mod dispatch;
mod divided_fanout;
mod graph_writers;
mod hierarchy;
mod index_feed;
mod integrations;
mod items;
mod latest_runs;
mod link_kinds;
mod logs_activity;
mod memory_entries;
mod memory_freshness;
mod memory_neighbours;
mod memory_revalidate;
mod personas;
mod phase_columns;
mod presets_boxes;
mod read_cases;
mod registries;
mod relay_follow_ups;
mod repo_law;
mod requirement_refinement;
mod run_seam;
mod skills;
mod status_requirements;
mod step_fence;
mod step_law;
mod target_runs;
mod targets;
mod workspace_scope;
mod workspace_stops;
use agent_writes::*;
use child_waits::*;
use close_out::*;
use collects::*;
use coordinator::*;
use coordinator_relay::*;
use coordinator_turns::*;
use dispatch::*;
use divided_fanout::*;
use graph_writers::*;
use hierarchy::*;
use index_feed::*;
use integrations::*;
use items::*;
use latest_runs::*;
use link_kinds::*;
use logs_activity::*;
use memory_entries::*;
use memory_freshness::*;
use memory_neighbours::*;
use memory_revalidate::*;
use personas::*;
use phase_columns::*;
use presets_boxes::*;
use read_cases::*;
use registries::*;
use relay_follow_ups::*;
use repo_law::*;
use requirement_refinement::*;
pub use run_seam::*;
use skills::*;
use status_requirements::*;
use step_fence::*;
use step_law::*;
use target_runs::*;
use targets::*;
use workspace_scope::*;
use workspace_stops::*;
