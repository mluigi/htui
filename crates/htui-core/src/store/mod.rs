//! The store seam: the `ReadStore` / `WriteStore` split of `docs/ANA-9.md` §6.1.
//!
//! The concrete `Backend` enum the TUI holds lives in `htui-store`, not here: it names `PgStore`
//! and `CacheStore`, and this crate must stay free of `sqlx` (MOD-6 plan D1).

mod activity;
pub mod bundle;
pub mod component;
pub mod component_kind;
pub mod draft;
pub mod enrolled;
pub mod error;
pub mod graph_rules;
mod index_changes;
mod indexer_lease;
pub mod live_ticket;
pub mod mem;
mod memory_neighbours;
pub mod server;
pub mod traits;
mod worker;
mod worker_log;

#[cfg(feature = "test-support")]
pub mod conformance;

pub use activity::{ActivityStore, PER_USER_CAP};
pub use bundle::{
    BundleStore, bundle_part_never_attaches, bundle_part_never_deletes, bundle_part_never_edits,
    bundle_part_not_switchable,
};
pub use component::{
    ComponentStore, component_is_project_only, component_name_taken, component_port_taken,
    component_service_clash, project_not_in_workspace,
};
pub use component_kind::{
    ComponentKindStore, component_catalogue_not_seeded, component_kind_from_newer_htui,
    component_kind_in_use, component_kind_is_bundled, component_kind_slug_taken,
};
pub use draft::{
    DraftStore, accept_requirement_draft_text_refusal, accept_requirement_draft_texts_refusal,
    draft_body_refusal, draft_cap_reached, draft_decided, draft_needs_an_item_run,
    draft_title_refusal, follow_up_has_no_kind, follow_up_of_another_item,
    new_requirement_draft_shape_refusal, new_requirement_draft_text_refusal,
    requirement_draft_area_refusal, requirement_draft_cap_reached,
    requirement_draft_rationale_refusal, requirement_draft_shape, requirement_draft_stale,
    requirement_draft_text_refusal, requirement_draft_texts, requirement_draft_title,
    requirement_draft_why_refusal,
};
pub use enrolled::{CollectBundleAccess, CollectBundleFuture, EnrolledProbeSink};
pub use error::{Result, StoreError};
pub use graph_rules::{
    WalkEdge, WalkNode, body_agent_refs, body_persona_refs, default_edges_follow, edge_predicate,
    forward_mask, graph_body_graph_refs, graph_body_shape_refusal, graph_body_topology_refusal,
    graph_body_walk_refusal, graph_usable_by, phase_row_refusal, subgraph_scope_reaches,
    walk_refusal,
};
pub use index_changes::IndexChangesStore;
pub use indexer_lease::{IndexerLeaseStore, PASS_REQUEST_ATTEMPTS, take_or_request_pass};
pub use live_ticket::LiveTicketStore;
pub use mem::MemStore;
pub use memory_neighbours::MemoryNeighbourStore;
pub use server::{ServerStore, worker_revoked_probe_error};
pub use traits::{
    BLANK_PERSONA_BODY, BLANK_SKILL_BODY, BindingFacts, BindingHome, CasOutcome, DeleteReach,
    DeleteTarget, GLOB_NEEDS_GLOBS, MAX_LEASE_TTL, MAX_PARENT_DEPTH, MAX_UPSTREAM_HOPS,
    MCP_BINDING_HAS_NO_GLOBS, MCP_BINDING_HAS_NO_VERSIONS, MCP_BINDING_NEVER_GLOBS,
    MEMORY_ENTRY_HAS_NO_PIN, MEMORY_ENTRY_NOT_ACTIVE, MEMORY_ENTRY_NOT_SUSPECT,
    MEMORY_ENTRY_TRUSTED, MEMORY_EVIDENCE_OUTSIDE_THE_RUN, MEMORY_FACTS_PERSON_ONLY,
    MEMORY_NEEDS_A_CAPTURE_STEP, MEMORY_NEEDS_A_REVALIDATE_STEP, MEMORY_NOT_AUTO_RETIRABLE,
    MEMORY_NOT_MODEL_RETIRABLE, MEMORY_PIN_OUTSIDE_THE_PROJECT, MEMORY_PIN_REFUSED,
    MEMORY_SUPERSEDE_MOVED, MODEL_REFUSED, ParkOutcome, PersonaNotInSnapshot, QueueStored,
    QueueTarget, QueueToken, RULE_MATCHES_EVERYTHING, ReadStore, SettingRung, StepFence,
    StoredAttachment, StoredSetting, TransitionLaw, UpdateOutcome, WriteStore,
    admission_plan_mismatch, allow_names_an_mcp_tool, already_exists,
    branch_is_not_an_object_of_booleans, branch_refusal, chat_step_status, check_attachment,
    citation_key, close_out_needs_a_summary, deadline_below_one, divide_columns_off_divide,
    edge_endpoint_outside_graph, edge_is_taken, edge_loop_limit_negative, edge_loops_to_itself,
    edge_needs_loop_limit, edge_predicate_mismatch, expected_on_row, failure_disagrees_with_status,
    fan_out_below_one, files_changed_negative, finish_run_needs_a_terminal_status,
    folder_has_no_git_fields, folder_integrates_locally, forward_edges_form_a_cycle,
    git_needs_branch, glob_names_unknown_repo, global_glob_names_a_repo, graph_name_is_taken,
    graph_not_usable, has_nul, if_predicate_outside_the_closed_set, illegal_move,
    invalid_area_code, invalid_persona_name, invalid_prefix, invalid_skill_name,
    invalid_template_name, item_has_a_live_run, item_kind_and_phase_exclude_each_other,
    item_kind_attachment_needs_a_project, item_kind_is_held, item_kind_not_in_project,
    item_not_in_project, judge_model_without_agent, kind_not_narrowable, lease_ttl_micros,
    legal_move, link_outside_reach, loop_edge_runs_forward, max_parts_below_one,
    memory_auto_retirable, memory_entry_closed, memory_fact_keys, memory_model_retirable,
    memory_pin_commit, memory_pin_is_well_formed, memory_stamp_unknown, memory_stamps_too_many,
    memory_subject_taken, negative_position, new_persona_refusal, new_repo_refusal,
    new_skill_refusal, no_folder_copy, not_a_fanout_candidate, not_a_terminal_status,
    not_a_tool_name, not_startable, override_outside_project, palette_phase_has_edges,
    parent_cycle, parent_too_deep, part_of_another_planner, part_of_another_run, parts_off_divide,
    persona_is_bound, persona_patch_refusal, persona_refusal, phase_attachment_needs_a_project,
    phase_name_is_taken, phase_name_refusal, phase_not_in_project, phase_part_key_is_taken,
    phase_position_is_taken, phase_token_budget_refusal, pin_names_no_version,
    plan_admission_refusal, plan_not_proposed, plan_not_this_planners, plan_revision_taken,
    plan_suffix_phase_name, planner_already_admitted, planner_not_in_run, planner_not_running,
    primary_required, project_slug_is_reserved, project_slug_refusal, prompt_template_key,
    prompt_template_refusal, queue_target_refusal, queue_token_refusal, references_no_row,
    repo_archived, repo_in_use, repo_patch_refusal, requirement_batch_empty,
    requirement_child_area, requirement_coverage_state, requirement_refines_outside_reach,
    requirement_withdrawn, reserved_phase_name, resolution_not_closable, retry_limit_negative,
    row_names_another_graph, row_names_another_phase, row_names_another_step, rule_kind_unknown,
    run_is_terminal, run_memory_carried_stamps, run_memory_stamps, run_plan_refusal,
    run_step_refusal, run_workspace_for, scope_row_is_deleted_with_its_workspace,
    scope_row_joins_no_workspace, scope_row_run_workspace, scope_row_slug_is_fixed,
    second_canonical, second_parent, skill_body_refusal, skill_patch_refusal, skill_version_key,
    split_fan_out_mismatch, startable, step_is_not_promotable, step_not_a_part, step_slot_is_taken,
    subgraph_graph_is_override, subgraph_graph_out_of_scope, subgraph_half_set,
    subgraph_names_its_own_graph, subgraph_with_split, successor_not_live,
    summary_names_another_item, winner_is_not_settled, withdrawn_requirement_cited,
    workspace_attachment_is_alone, workspace_glob_names_a_repo, workspace_gone,
    workspace_graph_is_held, workspace_graph_is_held_by_graph, workspace_has_live_run,
    workspace_has_stopped_run, workspace_prefix_taken,
};
pub use worker::{BoxHeartbeat, RecorderStore, RelayStore, WorkerHost, WorkerStore};
pub use worker_log::WorkerLogStore;

/// Derives the 16-hex-char server identifier for a Postgres database from its
/// `pg_control_system()` `system_identifier` and `current_database()` name.
#[must_use]
pub fn pg_server_id(system_identifier: &str, database: &str) -> String {
    use sha2::{Digest as _, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"htui-server-v1\0");
    hasher.update(system_identifier.as_bytes());
    hasher.update(b"\0");
    hasher.update(database.as_bytes());
    short_hex_8(&hasher.finalize())
}

/// Derives a fresh random 16-hex-char server identifier for an in-memory or lazy store.
#[must_use]
pub fn random_server_id() -> String {
    use sha2::{Digest as _, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"htui-server-v1\0mem\0");
    hasher.update(uuid::Uuid::now_v7().as_bytes());
    short_hex_8(&hasher.finalize())
}

fn short_hex_8(digest: &[u8]) -> String {
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}
