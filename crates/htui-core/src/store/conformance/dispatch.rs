//! The match behind run_case over CASES, and the boxed helper its arms call.

use super::*;

/// `case(store)`, boxed in a frame of its own (MOD-150 M2). Built inline in [`run_case_inline`]'s
/// arms, each case's unboxed future took its own slot in that one poll frame before the move to
/// the heap (a debug build overlaps no stack slots), so the frame held the sum of every case's
/// future, under every case's poll, and the Postgres suite reached the 2 MiB debug test stack.
/// Here the future is built in this function's frame, which is gone before the first poll.
pub(super) fn boxed<'a, S: WriteStore, Fut: Future<Output = ()> + 'a>(
    case: impl FnOnce(&'a S) -> Fut,
    store: &'a S,
) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
    Box::pin(case(store))
}

pub(super) async fn run_case_inline<S: WriteStore>(name: &str, store: &S) {
    match name {
        "mint_consecutive_keys" => boxed(mint_consecutive_keys, store).await,
        "mint_prefix_isolation" => boxed(mint_prefix_isolation, store).await,
        "mint_writes_revision_v1" => boxed(mint_writes_revision_v1, store).await,
        "mint_unknown_kind_rejected" => boxed(mint_unknown_kind_rejected, store).await,
        "update_cas_success" => boxed(update_cas_success, store).await,
        "update_kind_keeps_key_and_project" => {
            boxed(update_kind_keeps_key_and_project, store).await
        }
        "update_cas_diverged" => boxed(update_cas_diverged, store).await,
        "status_cas_keeps_version" => boxed(status_cas_keeps_version, store).await,
        "no_delete_path" => boxed(no_delete_path, store).await,
        "links_hops_1_vs_2" => boxed(links_hops_1_vs_2, store).await,
        "filter_status_project_tags_ready" => boxed(filter_status_project_tags_ready, store).await,
        "documents_ordered_by_version" => boxed(documents_ordered_by_version, store).await,
        "notes_ordered_by_created_at" => boxed(notes_ordered_by_created_at, store).await,
        "events_ordered_by_seq" => boxed(events_ordered_by_seq, store).await,
        "nil_author_rejected" => boxed(nil_author_rejected, store).await,
        "append_events_idempotent_and_ordered" => {
            boxed(append_events_idempotent_and_ordered, store).await
        }
        "set_step_usage_writes_usage_and_digest" => {
            boxed(set_step_usage_writes_usage_and_digest, store).await;
        }
        "start_chat_run_mints_chat_rows" => boxed(start_chat_run_mints_chat_rows, store).await,
        "upsert_agent_by_id_name_unique" => boxed(upsert_agent_by_id_name_unique, store).await,
        "upsert_agent_box_by_pk" => boxed(upsert_agent_box_by_pk, store).await,
        "set_agent_box_quota_updates_two_columns_or_not_found" => {
            boxed(set_agent_box_quota_updates_two_columns_or_not_found, store).await;
        }
        "upsert_agent_box_cannot_write_quota" => {
            boxed(upsert_agent_box_cannot_write_quota, store).await
        }
        "set_step_prompt_writes_digest_and_trim" => {
            boxed(set_step_prompt_writes_digest_and_trim, store).await;
        }
        "workspace_round_trip_and_cas" => boxed(workspace_round_trip_and_cas, store).await,
        "workspace_links_and_box_paths_upsert" => {
            boxed(workspace_links_and_box_paths_upsert, store).await;
        }
        "workspace_delete_reports_its_reach" => {
            boxed(workspace_delete_reports_its_reach, store).await
        }
        "project_create_update_cas" => boxed(project_create_update_cas, store).await,
        "project_secret_columns_set_clear_cas" => {
            boxed(project_secret_columns_set_clear_cas, store).await;
        }
        "project_delete_takes_everything_and_says_so" => {
            boxed(project_delete_takes_everything_and_says_so, store).await;
        }
        "repo_round_trip_and_primary_flag" => boxed(repo_round_trip_and_primary_flag, store).await,
        "item_kind_round_trip_and_prefix_rules" => {
            boxed(item_kind_round_trip_and_prefix_rules, store).await;
        }
        "item_kind_delete_refused_while_referenced" => {
            boxed(item_kind_delete_refused_while_referenced, store).await;
        }
        "step_graph_and_phase_round_trip" => boxed(step_graph_and_phase_round_trip, store).await,
        "settings_app_rung_validates_and_cas" => {
            boxed(settings_app_rung_validates_and_cas, store).await
        }
        "settings_project_rung_merges_keys" => {
            boxed(settings_project_rung_merges_keys, store).await
        }
        "settings_phase_rung_writes_token_budget_only" => {
            boxed(settings_phase_rung_writes_token_budget_only, store).await;
        }
        "project_create_seeds_the_catalogue" => {
            boxed(project_create_seeds_the_catalogue, store).await
        }
        "run_create_moves_the_item" => boxed(run_create_moves_the_item, store).await,
        "create_run_records_its_workspace" => boxed(create_run_records_its_workspace, store).await,
        "claim_run_admits_one_and_refuses_the_second" => {
            boxed(claim_run_admits_one_and_refuses_the_second, store).await;
        }
        "lease_refresh_is_a_cas_on_owner" => boxed(lease_refresh_is_a_cas_on_owner, store).await,
        "step_create_and_transition_law" => boxed(step_create_and_transition_law, store).await,
        "finish_step_records_the_settle" => boxed(finish_step_records_the_settle, store).await,
        "gate_answers_write_their_outcome" => boxed(gate_answers_write_their_outcome, store).await,
        "select_fanout_is_one_transaction" => boxed(select_fanout_is_one_transaction, store).await,
        "trees_and_commits_round_trip" => boxed(trees_and_commits_round_trip, store).await,
        "verify_run_is_recorded" => boxed(verify_run_is_recorded, store).await,
        "write_document_allocates_its_version" => {
            boxed(write_document_allocates_its_version, store).await
        }
        "close_out_refuses_a_live_run" => boxed(close_out_refuses_a_live_run, store).await,
        "illegal_transitions_are_constraint" => {
            boxed(illegal_transitions_are_constraint, store).await
        }
        "finish_run_moves_run_and_item_together" => {
            boxed(finish_run_moves_run_and_item_together, store).await;
        }
        "claim_run_applies_the_isolation_and_path_rules" => {
            boxed(claim_run_applies_the_isolation_and_path_rules, store).await;
        }
        "take_lease_moves_only_our_own_or_an_expired_lease" => {
            boxed(take_lease_moves_only_our_own_or_an_expired_lease, store).await;
        }
        "interrupt_step_is_a_cas_on_running" => {
            boxed(interrupt_step_is_a_cas_on_running, store).await
        }
        "release_lease_frees_the_run_for_its_own_sweep" => {
            boxed(release_lease_frees_the_run_for_its_own_sweep, store).await;
        }
        "record_box_probe_replaces_profile_and_tools" => {
            boxed(record_box_probe_replaces_profile_and_tools, store).await;
        }
        "record_box_probe_refuses_an_unknown_box" => {
            boxed(record_box_probe_refuses_an_unknown_box, store).await;
        }
        "boxes_lists_every_box_with_its_tools" => {
            boxed(boxes_lists_every_box_with_its_tools, store).await
        }
        "close_out_resolution_law" => boxed(close_out_resolution_law, store).await,
        "transition_never_reaches_closed" => boxed(transition_never_reaches_closed, store).await,
        "requirement_mint_is_per_area_and_never_reused" => {
            boxed(requirement_mint_is_per_area_and_never_reused, store).await;
        }
        "requirement_area_create_checks_the_code" => {
            boxed(requirement_area_create_checks_the_code, store).await;
        }
        "requirement_amend_is_cas_and_names_the_item" => {
            boxed(requirement_amend_is_cas_and_names_the_item, store).await;
        }
        "requirement_withdraw_refuses_new_addresses" => {
            boxed(requirement_withdraw_refuses_new_addresses, store).await;
        }
        "amend_records_the_deciding_citation" => {
            boxed(amend_records_the_deciding_citation, store).await
        }
        "a_newer_version_makes_a_citation_suspect_until_reconfirmed" => {
            boxed(
                a_newer_version_makes_a_citation_suspect_until_reconfirmed,
                store,
            )
            .await;
        }
        "uncite_tombstones_and_cite_revives" => {
            boxed(uncite_tombstones_and_cite_revives, store).await
        }
        "coverage_lists_citing_items_with_resolution" => {
            boxed(coverage_lists_citing_items_with_resolution, store).await;
        }
        "spec_is_cas" => boxed(spec_is_cas, store).await,
        "project_delete_counts_requirements" => {
            boxed(project_delete_counts_requirements, store).await
        }
        "edit_box_is_cas_on_edit_version" => boxed(edit_box_is_cas_on_edit_version, store).await,
        "edit_box_survives_a_probe_between_read_and_write" => {
            boxed(edit_box_survives_a_probe_between_read_and_write, store).await;
        }
        "edit_box_refuses_an_invalid_tag" => boxed(edit_box_refuses_an_invalid_tag, store).await,
        "prompt_template_append_is_a_cas_on_the_head" => {
            boxed(prompt_template_append_is_a_cas_on_the_head, store).await;
        }
        "prompt_template_new_name_starts_at_one" => {
            boxed(prompt_template_new_name_starts_at_one, store).await;
        }
        "prompt_template_refuses_what_parse_refuses" => {
            boxed(prompt_template_refuses_what_parse_refuses, store).await;
        }
        "claim_run_fails_a_run_whose_item_needs_a_tag_the_box_lacks" => {
            boxed(
                claim_run_fails_a_run_whose_item_needs_a_tag_the_box_lacks,
                store,
            )
            .await;
        }
        "claim_run_checks_tags_after_claimability_and_before_the_slot" => {
            boxed(
                claim_run_checks_tags_after_claimability_and_before_the_slot,
                store,
            )
            .await;
        }
        "infer_repo_box_path_inserts_only_where_absent" => {
            boxed(infer_repo_box_path_inserts_only_where_absent, store).await;
        }
        "skill_create_reads_back_with_version_one" => {
            boxed(skill_create_reads_back_with_version_one, store).await;
        }
        "skill_update_is_a_compare_and_set_and_refuses_a_taken_name" => {
            boxed(
                skill_update_is_a_compare_and_set_and_refuses_a_taken_name,
                store,
            )
            .await;
        }
        "skill_version_append_is_a_compare_and_set_on_the_head" => {
            boxed(skill_version_append_is_a_compare_and_set_on_the_head, store).await;
        }
        "skill_binding_attach_change_detach_are_compare_and_set" => {
            boxed(
                skill_binding_attach_change_detach_are_compare_and_set,
                store,
            )
            .await;
        }
        "skill_binding_refuses_by_rule" => boxed(skill_binding_refuses_by_rule, store).await,
        "mcp_server_create_edit_delete_with_cas" => {
            boxed(mcp_server_create_edit_delete_with_cas, store).await
        }
        "mcp_server_refuses_by_rule" => boxed(mcp_server_refuses_by_rule, store).await,
        "mcp_binding_attach_change_detach_at_each_level" => {
            boxed(mcp_binding_attach_change_detach_at_each_level, store).await
        }
        "an_mcp_binding_refuses_pin_and_glob" => {
            boxed(an_mcp_binding_refuses_pin_and_glob, store).await
        }
        "deleting_a_server_takes_its_bindings" => {
            boxed(deleting_a_server_takes_its_bindings, store).await
        }
        "a_skill_and_a_server_of_one_name_do_not_collide" => {
            boxed(a_skill_and_a_server_of_one_name_do_not_collide, store).await
        }
        "a_binding_reads_back_its_target_kind" => {
            boxed(a_binding_reads_back_its_target_kind, store).await
        }
        "command_create_edit_delete_with_cas" => {
            boxed(command_create_edit_delete_with_cas, store).await
        }
        "command_refuses_by_rule" => boxed(command_refuses_by_rule, store).await,
        "command_binding_attach_change_detach_at_each_level" => {
            boxed(command_binding_attach_change_detach_at_each_level, store).await
        }
        "a_command_binding_refuses_pin_and_glob" => {
            boxed(a_command_binding_refuses_pin_and_glob, store).await
        }
        "deleting_a_command_takes_its_bindings" => {
            boxed(deleting_a_command_takes_its_bindings, store).await
        }
        "env_preset_create_edit_delete_with_cas" => {
            boxed(env_preset_create_edit_delete_with_cas, store).await
        }
        "env_preset_refuses_by_rule" => boxed(env_preset_refuses_by_rule, store).await,
        "env_preset_entries_round_trip_in_order_with_secret_names" => {
            boxed(
                env_preset_entries_round_trip_in_order_with_secret_names,
                store,
            )
            .await
        }
        "env_preset_binding_attach_change_detach_at_each_level" => {
            boxed(env_preset_binding_attach_change_detach_at_each_level, store).await
        }
        "an_env_preset_binding_refuses_pin_and_glob" => {
            boxed(an_env_preset_binding_refuses_pin_and_glob, store).await
        }
        "deleting_an_env_preset_takes_its_bindings" => {
            boxed(deleting_an_env_preset_takes_its_bindings, store).await
        }
        "bindings_of_one_id_list_in_kind_order" => {
            boxed(bindings_of_one_id_list_in_kind_order, store).await
        }
        "skill_binding_workspace_and_item_kind_levels_attach_change_detach" => {
            boxed(
                skill_binding_workspace_and_item_kind_levels_attach_change_detach,
                store,
            )
            .await;
        }
        "workspace_delete_takes_its_bindings" => {
            boxed(workspace_delete_takes_its_bindings, store).await;
        }
        "item_kind_delete_takes_its_bindings" => {
            boxed(item_kind_delete_takes_its_bindings, store).await;
        }
        "project_delete_reach_counts_item_kind_bindings" => {
            boxed(project_delete_reach_counts_item_kind_bindings, store).await;
        }
        "skill_binding_stores_expanded_globs_and_languages_as_typed" => {
            boxed(
                skill_binding_stores_expanded_globs_and_languages_as_typed,
                store,
            )
            .await;
        }
        "a_stale_owner_writes_nothing_to_the_step" => {
            boxed(a_stale_owner_writes_nothing_to_the_step, store).await
        }
        "the_new_owner_writes_the_step" => boxed(the_new_owner_writes_the_step, store).await,
        "an_unleased_fence_writes_a_chat_step" => {
            boxed(an_unleased_fence_writes_a_chat_step, store).await
        }
        "an_unleased_fence_is_refused_on_a_leased_run" => {
            boxed(an_unleased_fence_is_refused_on_a_leased_run, store).await
        }
        "a_replayed_batch_under_the_right_fence_is_ok_zero" => {
            boxed(a_replayed_batch_under_the_right_fence_is_ok_zero, store).await
        }
        "a_missing_step_keeps_its_old_error_not_fenced" => {
            boxed(a_missing_step_keeps_its_old_error_not_fenced, store).await
        }
        "an_older_quota_is_a_no_op" => boxed(an_older_quota_is_a_no_op, store).await,
        "an_equal_quota_at_rewrites_idempotently" => {
            boxed(an_equal_quota_at_rewrites_idempotently, store).await
        }
        "a_missing_agent_box_is_not_found" => boxed(a_missing_agent_box_is_not_found, store).await,
        "upsert_agent_with_none_inserts_and_is_stale_when_present" => {
            boxed(
                upsert_agent_with_none_inserts_and_is_stale_when_present,
                store,
            )
            .await
        }
        "upsert_agent_with_a_spent_token_is_stale_and_writes_nothing" => {
            boxed(
                upsert_agent_with_a_spent_token_is_stale_and_writes_nothing,
                store,
            )
            .await
        }
        "upsert_agent_with_the_current_token_applies" => {
            boxed(upsert_agent_with_the_current_token_applies, store).await
        }
        "a_lease_ttl_out_of_range_is_refused" => {
            boxed(a_lease_ttl_out_of_range_is_refused, store).await
        }
        "set_agent_box_enabled_switches_one_row_or_refuses" => {
            boxed(set_agent_box_enabled_switches_one_row_or_refuses, store).await
        }
        "a_stale_owner_writes_no_prompt_tree_or_commits" => {
            boxed(a_stale_owner_writes_no_prompt_tree_or_commits, store).await;
        }
        "the_new_owner_writes_prompt_tree_and_commits" => {
            boxed(the_new_owner_writes_prompt_tree_and_commits, store).await;
        }
        "an_unleased_prompt_write_is_refused_on_a_leased_run" => {
            boxed(an_unleased_prompt_write_is_refused_on_a_leased_run, store).await;
        }
        "a_missing_step_is_not_found_before_the_fence" => {
            boxed(a_missing_step_is_not_found_before_the_fence, store).await;
        }
        "edit_box_writes_the_executor_and_keeps_every_other_setting" => {
            boxed(
                edit_box_writes_the_executor_and_keeps_every_other_setting,
                store,
            )
            .await;
        }
        "an_unknown_executor_is_refused_and_writes_nothing" => {
            boxed(an_unknown_executor_is_refused_and_writes_nothing, store).await;
        }
        "an_executor_edit_is_a_compare_and_set" => {
            boxed(an_executor_edit_is_a_compare_and_set, store).await;
        }
        "box_probe_spec_is_cas_on_updated_at" => {
            boxed(box_probe_spec_is_cas_on_updated_at, store).await;
        }
        "set_box_probe_spec_refuses_a_non_object_and_a_clear_without_a_token" => {
            boxed(
                set_box_probe_spec_refuses_a_non_object_and_a_clear_without_a_token,
                store,
            )
            .await;
        }
        "a_pending_permission_is_answered_once" => {
            boxed(a_pending_permission_is_answered_once, store).await
        }
        "an_answer_after_the_owner_changed_is_refused_executor_gone" => {
            boxed(
                an_answer_after_the_owner_changed_is_refused_executor_gone,
                store,
            )
            .await
        }
        "an_option_the_request_did_not_offer_is_refused" => {
            boxed(an_option_the_request_did_not_offer_is_refused, store).await
        }
        "apply_is_fenced_on_the_lease_owner" => {
            boxed(apply_is_fenced_on_the_lease_owner, store).await
        }
        "opening_a_permission_stales_older_sessions_of_the_step" => {
            boxed(
                opening_a_permission_stales_older_sessions_of_the_step,
                store,
            )
            .await
        }
        "opening_a_permission_is_fenced_on_the_lease" => {
            boxed(opening_a_permission_is_fenced_on_the_lease, store).await
        }
        "settle_moves_only_pending_and_answered_rows" => {
            boxed(settle_moves_only_pending_and_answered_rows, store).await
        }
        "a_run_has_at_most_one_pending_cancel" => {
            boxed(a_run_has_at_most_one_pending_cancel, store).await
        }
        "resolve_command_is_a_compare_and_set" => {
            boxed(resolve_command_is_a_compare_and_set, store).await
        }
        "pending_commands_are_the_owners_and_the_boxs_free_runs" => {
            boxed(
                pending_commands_are_the_owners_and_the_boxs_free_runs,
                store,
            )
            .await
        }
        "relay_view_lists_live_pending_requests_and_pending_cancels" => {
            boxed(
                relay_view_lists_live_pending_requests_and_pending_cancels,
                store,
            )
            .await
        }
        "deleting_a_project_takes_its_relay_rows" => {
            boxed(deleting_a_project_takes_its_relay_rows, store).await
        }
        "adopt_runs_never_leases_a_chat_run" => {
            boxed(adopt_runs_never_leases_a_chat_run, store).await
        }
        "update_spec_columns_roundtrip" => boxed(update_spec_columns_roundtrip, store).await,
        "item_edit_reason_lands_in_revision" => {
            boxed(item_edit_reason_lands_in_revision, store).await
        }
        "queued_at_ties_inside_a_microsecond_break_on_id" => {
            boxed(queued_at_ties_inside_a_microsecond_break_on_id, store).await;
        }
        "phase_agents_are_written_whole_and_counted" => {
            boxed(phase_agents_are_written_whole_and_counted, store).await;
        }
        "pass_step_writes_done_and_skipped_under_the_fence" => {
            boxed(pass_step_writes_done_and_skipped_under_the_fence, store).await;
        }
        "park_step_moves_step_run_and_item_or_nothing" => {
            boxed(park_step_moves_step_run_and_item_or_nothing, store).await;
        }
        "personas_are_listed_by_name_and_created_once" => {
            boxed(personas_are_listed_by_name_and_created_once, store).await;
        }
        "update_persona_is_a_compare_and_set" => {
            boxed(update_persona_is_a_compare_and_set, store).await
        }
        "persona_writers_refuse_every_widening_shape" => {
            boxed(persona_writers_refuse_every_widening_shape, store).await;
        }
        "a_phase_naming_no_persona_is_refused" => {
            boxed(a_phase_naming_no_persona_is_refused, store).await
        }
        "a_phase_persona_binding_sets_keeps_and_clears" => {
            boxed(a_phase_persona_binding_sets_keeps_and_clears, store).await;
        }
        "tool_call_counts_group_by_step_and_kind" => {
            boxed(tool_call_counts_group_by_step_and_kind, store).await;
        }
        "delete_persona_removes_an_unbound_row_once" => {
            boxed(delete_persona_removes_an_unbound_row_once, store).await;
        }
        "a_bound_persona_is_not_deleted_and_names_its_phases" => {
            boxed(a_bound_persona_is_not_deleted_and_names_its_phases, store).await;
        }
        "a_persona_bound_to_many_phases_names_five_and_counts_the_rest" => {
            boxed(
                a_persona_bound_to_many_phases_names_five_and_counts_the_rest,
                store,
            )
            .await;
        }
        "hand_written_rows_round_trip" => boxed(hand_written_rows_round_trip, store).await,
        "record_opening_lands_on_the_run_summary_and_bumps_updated_at" => {
            boxed(
                record_opening_lands_on_the_run_summary_and_bumps_updated_at,
                store,
            )
            .await;
        }
        "write_step_document_fenced_and_versioned" => {
            boxed(write_step_document_fenced_and_versioned, store).await;
        }
        "write_step_document_refuses_a_foreign_item" => {
            boxed(write_step_document_refuses_a_foreign_item, store).await;
        }
        "add_step_note_fenced_on_its_own_item" => {
            boxed(add_step_note_fenced_on_its_own_item, store).await
        }
        "propose_link_upserts_revives_and_keeps_a_live_proposer" => {
            boxed(
                propose_link_upserts_revives_and_keeps_a_live_proposer,
                store,
            )
            .await;
        }
        "withdraw_link_only_what_this_run_proposed" => {
            boxed(withdraw_link_only_what_this_run_proposed, store).await;
        }
        "item_by_key_answers_within_its_project" => {
            boxed(item_by_key_answers_within_its_project, store).await;
        }
        "enqueue_command_queues_on_an_existing_step" => {
            boxed(enqueue_command_queues_on_an_existing_step, store).await;
        }
        "claim_command_admits_up_to_the_limit_in_queue_order" => {
            boxed(claim_command_admits_up_to_the_limit_in_queue_order, store).await;
        }
        "beat_and_finish_need_the_claimant" => {
            boxed(beat_and_finish_need_the_claimant, store).await
        }
        "cancel_command_ends_a_queued_or_running_row" => {
            boxed(cancel_command_ends_a_queued_or_running_row, store).await;
        }
        "put_command_log_upserts_by_row" => {
            boxed(put_command_log_upserts_by_row, store).await;
        }
        "command_log_of_run_reads_the_callers_runs_rows" => {
            boxed(command_log_of_run_reads_the_callers_runs_rows, store).await;
        }
        "command_log_goes_with_its_step" => {
            boxed(command_log_goes_with_its_step, store).await;
        }
        "waiting_candidates_hold_every_park_and_nothing_else" => {
            boxed(waiting_candidates_hold_every_park_and_nothing_else, store).await;
        }
        "open_permissions_list_live_pending_item_requests" => {
            boxed(open_permissions_list_live_pending_item_requests, store).await;
        }
        "a_follow_up_is_refused_in_the_documented_order" => {
            boxed(a_follow_up_is_refused_in_the_documented_order, store).await;
        }
        "a_step_has_at_most_one_pending_follow_up" => {
            boxed(a_step_has_at_most_one_pending_follow_up, store).await;
        }
        "settling_a_follow_up_is_a_fenced_compare_and_set" => {
            boxed(settling_a_follow_up_is_a_fenced_compare_and_set, store).await;
        }
        "closing_the_window_refuses_what_is_still_queued" => {
            boxed(closing_the_window_refuses_what_is_still_queued, store).await;
        }
        "opening_a_window_refuses_an_older_windows_follow_up" => {
            boxed(opening_a_window_refuses_an_older_windows_follow_up, store).await;
        }
        "a_cancel_refuses_the_runs_pending_follow_ups" => {
            boxed(a_cancel_refuses_the_runs_pending_follow_ups, store).await;
        }
        "pending_commands_list_cancels_only" => {
            boxed(pending_commands_list_cancels_only, store).await;
        }
        "relay_view_lists_the_newest_follow_up_per_step_without_text" => {
            boxed(
                relay_view_lists_the_newest_follow_up_per_step_without_text,
                store,
            )
            .await;
        }
        "closing_a_dropped_walks_windows_needs_the_lease" => {
            boxed(closing_a_dropped_walks_windows_needs_the_lease, store).await;
        }
        "lease_holds_reads_the_owner" => boxed(lease_holds_reads_the_owner, store).await,
        "queue_setting_on_a_project_merges_under_cas_and_keeps_foreign_keys" => {
            boxed(
                queue_setting_on_a_project_merges_under_cas_and_keeps_foreign_keys,
                store,
            )
            .await
        }
        "queue_setting_on_app_upserts_and_refuses_a_stale_token" => {
            boxed(
                queue_setting_on_app_upserts_and_refuses_a_stale_token,
                store,
            )
            .await
        }
        "clear_queue_setting_removes_the_key_on_every_target" => {
            boxed(clear_queue_setting_removes_the_key_on_every_target, store).await
        }
        "queue_setting_on_a_box_merges_under_edit_version_and_keeps_executor" => {
            boxed(
                queue_setting_on_a_box_merges_under_edit_version_and_keeps_executor,
                store,
            )
            .await
        }
        "queue_setting_refuses_a_foreign_key_and_a_bad_value_before_the_row" => {
            boxed(
                queue_setting_refuses_a_foreign_key_and_a_bad_value_before_the_row,
                store,
            )
            .await
        }
        "stop_workspace_upserts_and_escalates_never_downgrades" => {
            boxed(stop_workspace_upserts_and_escalates_never_downgrades, store).await;
        }
        "resume_workspace_deletes_and_reports" => {
            boxed(resume_workspace_deletes_and_reports, store).await;
        }
        "stop_run_is_a_fenced_cas_on_running" => {
            boxed(stop_run_is_a_fenced_cas_on_running, store).await;
        }
        "a_stopped_run_holds_no_slot_but_still_overlaps" => {
            boxed(a_stopped_run_holds_no_slot_but_still_overlaps, store).await;
        }
        "claim_run_refuses_a_stopped_workspace_and_writes_nothing" => {
            boxed(
                claim_run_refuses_a_stopped_workspace_and_writes_nothing,
                store,
            )
            .await;
        }
        "claim_run_checks_the_stop_before_tags" => {
            boxed(claim_run_checks_the_stop_before_tags, store).await;
        }
        "claim_run_admits_after_resume" => {
            boxed(claim_run_admits_after_resume, store).await;
        }
        "a_run_without_a_workspace_is_never_gated" => {
            boxed(a_run_without_a_workspace_is_never_gated, store).await;
        }
        "adopt_runs_settles_a_stopped_workspaces_abandoned_run_as_stopped" => {
            boxed(
                adopt_runs_settles_a_stopped_workspaces_abandoned_run_as_stopped,
                store,
            )
            .await;
        }
        "a_deleted_workspace_unscopes_its_runs_and_drops_its_stop" => {
            boxed(
                a_deleted_workspace_unscopes_its_runs_and_drops_its_stop,
                store,
            )
            .await;
        }
        "pending_stops_lists_the_owners_running_runs_of_a_stopped_workspace" => {
            boxed(
                pending_stops_lists_the_owners_running_runs_of_a_stopped_workspace,
                store,
            )
            .await;
        }
        "pending_stops_shows_an_escalation" => {
            boxed(pending_stops_shows_an_escalation, store).await;
        }
        "pending_stops_is_empty_after_resume" => {
            boxed(pending_stops_is_empty_after_resume, store).await;
        }
        "delete_workspace_refuses_while_a_member_run_of_it_is_stopped" => {
            boxed(
                delete_workspace_refuses_while_a_member_run_of_it_is_stopped,
                store,
            )
            .await;
        }
        "create_run_naming_a_gone_workspace_reads_switch_workspace" => {
            boxed(
                create_run_naming_a_gone_workspace_reads_switch_workspace,
                store,
            )
            .await;
        }
        "a_stopped_run_takes_a_cancel_the_box_lists_and_a_pending_cancel_holds_off_its_stop" => {
            boxed(
                a_stopped_run_takes_a_cancel_the_box_lists_and_a_pending_cancel_holds_off_its_stop,
                store,
            )
            .await;
        }
        "pending_resumes_lists_the_boxs_stopped_runs_once_the_workspace_resumes" => {
            boxed(
                pending_resumes_lists_the_boxs_stopped_runs_once_the_workspace_resumes,
                store,
            )
            .await;
        }
        "resume_run_is_a_cas_that_takes_the_lease" => {
            boxed(resume_run_is_a_cas_that_takes_the_lease, store).await;
        }
        "a_stop_after_a_resume_leaves_a_leased_running_run_pending_stops_lists" => {
            boxed(
                a_stop_after_a_resume_leaves_a_leased_running_run_pending_stops_lists,
                store,
            )
            .await;
        }
        "cancel_stopped_run_settles_run_and_steps_cancelled" => {
            boxed(cancel_stopped_run_settles_run_and_steps_cancelled, store).await;
        }
        "cancel_and_resume_of_one_stopped_run_race_on_one_cas" => {
            boxed(cancel_and_resume_of_one_stopped_run_race_on_one_cas, store).await;
        }
        "workspace_live_runs_lists_the_workspaces_unfinished_runs" => {
            boxed(
                workspace_live_runs_lists_the_workspaces_unfinished_runs,
                store,
            )
            .await;
        }
        "workspace_run_counts_tally_every_workspace_and_its_stop" => {
            boxed(
                workspace_run_counts_tally_every_workspace_and_its_stop,
                store,
            )
            .await;
        }
        "replace_graph_applies_nodes_edges_and_bumps_revision" => {
            boxed(replace_graph_applies_nodes_edges_and_bumps_revision, store).await;
        }
        "replace_graph_refuses_a_stale_revision_and_writes_nothing" => {
            boxed(
                replace_graph_refuses_a_stale_revision_and_writes_nothing,
                store,
            )
            .await;
        }
        "replace_graph_keeps_bindings_of_kept_phases" => {
            boxed(replace_graph_keeps_bindings_of_kept_phases, store).await;
        }
        "replace_graph_swaps_positions_and_names" => {
            boxed(replace_graph_swaps_positions_and_names, store).await;
        }
        "replace_graph_refuses_an_edge_into_another_graph" => {
            boxed(replace_graph_refuses_an_edge_into_another_graph, store).await;
        }
        "replace_graph_refuses_edges_on_a_palette_node" => {
            boxed(replace_graph_refuses_edges_on_a_palette_node, store).await;
        }
        "replace_graph_refuses_parts_on_a_non_divide_node" => {
            boxed(replace_graph_refuses_parts_on_a_non_divide_node, store).await;
        }
        "replace_graph_refusal_order" => {
            boxed(replace_graph_refusal_order, store).await;
        }
        "delete_phase_cascades_edges_candidates_parts_and_bindings" => {
            boxed(
                delete_phase_cascades_edges_candidates_parts_and_bindings,
                store,
            )
            .await;
        }
        "delete_edge_and_delete_phase_agents_bump_revision" => {
            boxed(delete_edge_and_delete_phase_agents_bump_revision, store).await;
        }
        "every_graph_write_bumps_revision" => {
            boxed(every_graph_write_bumps_revision, store).await;
        }
        "graph_scopes_are_unique_per_scope" => {
            boxed(graph_scopes_are_unique_per_scope, store).await;
        }
        "an_override_is_project_scoped" => {
            boxed(an_override_is_project_scoped, store).await;
        }
        "delete_workspace_takes_its_graphs" => {
            boxed(delete_workspace_takes_its_graphs, store).await;
        }
        "project_create_seeds_default_edges" => {
            boxed(project_create_seeds_default_edges, store).await;
        }
        "a_persona_held_by_divide_columns_or_parts_is_not_deleted" => {
            boxed(
                a_persona_held_by_divide_columns_or_parts_is_not_deleted,
                store,
            )
            .await;
        }
        "replace_graph_round_trips_every_node_field" => {
            boxed(replace_graph_round_trips_every_node_field, store).await;
        }
        "create_phase_keeps_split_in_step_with_fan_out" => {
            boxed(create_phase_keeps_split_in_step_with_fan_out, store).await;
        }
        "replace_graph_replaces_candidates_and_parts_by_position" => {
            boxed(
                replace_graph_replaces_candidates_and_parts_by_position,
                store,
            )
            .await;
        }
        "replace_graph_refuses_a_forward_cycle" => {
            boxed(replace_graph_refuses_a_forward_cycle, store).await;
        }
        "replace_graph_refuses_a_forward_changes_requested" => {
            boxed(replace_graph_refuses_a_forward_changes_requested, store).await;
        }
        "replace_graph_refuses_a_forward_fails" => {
            boxed(replace_graph_refuses_a_forward_fails, store).await;
        }
        "replace_graph_accepts_an_asks_you_back_edge" => {
            boxed(replace_graph_accepts_an_asks_you_back_edge, store).await;
        }
        "create_phase_keeps_a_default_graph_default_edged" => {
            boxed(create_phase_keeps_a_default_graph_default_edged, store).await;
        }
        "update_phase_keeps_a_default_graph_default_edged" => {
            boxed(update_phase_keeps_a_default_graph_default_edged, store).await;
        }
        "delete_phase_keeps_a_default_graph_default_edged" => {
            boxed(delete_phase_keeps_a_default_graph_default_edged, store).await;
        }
        "per_row_writers_leave_authored_edges_alone" => {
            boxed(per_row_writers_leave_authored_edges_alone, store).await;
        }
        "create_phase_leaves_a_palette_phase_unlinked" => {
            boxed(create_phase_leaves_a_palette_phase_unlinked, store).await;
        }
        "item_kind_takes_usable_graphs_only" => {
            boxed(item_kind_takes_usable_graphs_only, store).await;
        }
        "usable_graphs_lists_project_workspace_library" => {
            boxed(usable_graphs_lists_project_workspace_library, store).await;
        }
        "delete_workspace_refuses_a_held_graph" => {
            boxed(delete_workspace_refuses_a_held_graph, store).await;
        }
        "item_kind_keeps_a_graph_its_project_left" => {
            boxed(item_kind_keeps_a_graph_its_project_left, store).await;
        }
        "project_types_are_the_six_builtins" => {
            boxed(project_types_are_the_six_builtins, store).await;
        }
        "a_new_project_is_software" => {
            boxed(a_new_project_is_software, store).await;
        }
        "memory_create_writes_the_row_and_revision_1" => {
            boxed(memory_create_writes_the_row_and_revision_1, store).await
        }
        "memory_list_orders_by_updated_at_and_filters_by_state" => {
            boxed(memory_list_orders_by_updated_at_and_filters_by_state, store).await
        }
        "memory_amend_is_cas_restamps_and_writes_a_revision" => {
            boxed(memory_amend_is_cas_restamps_and_writes_a_revision, store).await
        }
        "memory_retire_closes_the_entry_once" => {
            boxed(memory_retire_closes_the_entry_once, store).await
        }
        "memory_subject_clash_is_refused_case_and_space_folded" => {
            boxed(memory_subject_clash_is_refused_case_and_space_folded, store).await
        }
        "memory_retired_subject_can_be_reused" => {
            boxed(memory_retired_subject_can_be_reused, store).await
        }
        "memory_supersede_replaces_in_one_step" => {
            boxed(memory_supersede_replaces_in_one_step, store).await
        }
        "memory_supersede_refuses_stale_closed_and_clashing" => {
            boxed(memory_supersede_refuses_stale_closed_and_clashing, store).await
        }
        "memory_unknown_rows_and_authors_are_refused" => {
            boxed(memory_unknown_rows_and_authors_are_refused, store).await
        }
        "project_delete_counts_memory" => boxed(project_delete_counts_memory, store).await,
        "run_memory_creates_a_run_entry_with_stamped_provenance" => {
            boxed(
                run_memory_creates_a_run_entry_with_stamped_provenance,
                store,
            )
            .await
        }
        "run_memory_supersedes_a_live_run_entry_on_the_folded_subject" => {
            boxed(
                run_memory_supersedes_a_live_run_entry_on_the_folded_subject,
                store,
            )
            .await
        }
        "run_memory_never_replaces_a_person_entry" => {
            boxed(run_memory_never_replaces_a_person_entry, store).await
        }
        "run_memory_keeps_a_run_entry_a_person_amended" => {
            boxed(run_memory_keeps_a_run_entry_a_person_amended, store).await
        }
        "run_memory_stops_at_the_write_cap" => {
            boxed(run_memory_stops_at_the_write_cap, store).await
        }
        "run_memory_refuses_a_step_that_is_not_capture" => {
            boxed(run_memory_refuses_a_step_that_is_not_capture, store).await
        }
        "run_memory_refuses_a_lost_fence" => boxed(run_memory_refuses_a_lost_fence, store).await,
        "run_memory_refuses_evidence_outside_the_run" => {
            boxed(run_memory_refuses_evidence_outside_the_run, store).await
        }
        "finish_run_counts_memory_usage_once" => {
            boxed(finish_run_counts_memory_usage_once, store).await
        }
        "finish_run_skips_deleted_or_unlisted_entries" => {
            boxed(finish_run_skips_deleted_or_unlisted_entries, store).await
        }
        "memory_freshness_starts_empty" => boxed(memory_freshness_starts_empty, store).await,
        "run_memory_pins_paths_at_the_given_commit" => {
            boxed(run_memory_pins_paths_at_the_given_commit, store).await;
        }
        "run_memory_refuses_a_bad_pin" => {
            boxed(run_memory_refuses_a_bad_pin, store).await;
        }
        "run_memory_stamps_only_requirements_the_item_cites" => {
            boxed(run_memory_stamps_only_requirements_the_item_cites, store).await;
        }
        "requirement_versions_answers_known_ids_only" => {
            boxed(requirement_versions_answers_known_ids_only, store).await;
        }
        "memory_flag_suspect_is_cas_and_records_why_and_since" => {
            boxed(memory_flag_suspect_is_cas_and_records_why_and_since, store).await;
        }
        "memory_flag_refuses_an_entry_that_is_not_active" => {
            boxed(memory_flag_refuses_an_entry_that_is_not_active, store).await;
        }
        "memory_auto_retire_retires_an_overdue_run_entry" => {
            boxed(memory_auto_retire_retires_an_overdue_run_entry, store).await;
        }
        "memory_auto_retire_refuses_person_trusted_fresh_or_early" => {
            boxed(
                memory_auto_retire_refuses_person_trusted_fresh_or_early,
                store,
            )
            .await;
        }
        "memory_reconfirm_clears_suspect_restamps_and_rebaselines" => {
            boxed(
                memory_reconfirm_clears_suspect_restamps_and_rebaselines,
                store,
            )
            .await;
        }
        "memory_reconfirm_moves_the_pin_and_refuses_one_without_a_pin" => {
            boxed(
                memory_reconfirm_moves_the_pin_and_refuses_one_without_a_pin,
                store,
            )
            .await;
        }
        "memory_set_trusted_is_cas_with_a_revision" => {
            boxed(memory_set_trusted_is_cas_with_a_revision, store).await;
        }
        "memory_set_facts_replaces_the_pin_and_stamps" => {
            boxed(memory_set_facts_replaces_the_pin_and_stamps, store).await;
        }
        "memory_set_facts_refuses_in_order" => {
            boxed(memory_set_facts_refuses_in_order, store).await;
        }
        "memory_set_facts_keep_leaves_the_pin" => {
            boxed(memory_set_facts_keep_leaves_the_pin, store).await;
        }
        "memory_showings_list_the_runs_that_showed_an_entry" => {
            boxed(memory_showings_list_the_runs_that_showed_an_entry, store).await;
        }
        "memory_showings_stop_at_ten_rows_and_two_hundred_runs" => {
            boxed(memory_showings_stop_at_ten_rows_and_two_hundred_runs, store).await;
        }
        "run_memory_supersedes_a_run_entry_the_sweep_flagged" => {
            boxed(run_memory_supersedes_a_run_entry_the_sweep_flagged, store).await;
        }
        "run_memory_keeps_a_run_entry_a_person_reconfirmed_or_trusted" => {
            boxed(
                run_memory_keeps_a_run_entry_a_person_reconfirmed_or_trusted,
                store,
            )
            .await;
        }
        "memory_amend_keeps_a_suspect_entry_suspect" => {
            boxed(memory_amend_keeps_a_suspect_entry_suspect, store).await;
        }
        "revalidate_reconfirm_keeps_the_persons_marks_and_rebaselines" => {
            boxed(
                revalidate_reconfirm_keeps_the_persons_marks_and_rebaselines,
                store,
            )
            .await;
        }
        "revalidate_reconfirm_moves_the_pin_only_with_a_commit" => {
            boxed(revalidate_reconfirm_moves_the_pin_only_with_a_commit, store).await;
        }
        "revalidate_retires_a_run_entry_and_refuses_a_persons" => {
            boxed(revalidate_retires_a_run_entry_and_refuses_a_persons, store).await;
        }
        "revalidate_decline_keeps_suspect_and_a_person_clears_the_note" => {
            boxed(
                revalidate_decline_keeps_suspect_and_a_person_clears_the_note,
                store,
            )
            .await;
        }
        "revalidate_with_a_stale_version_diverges" => {
            boxed(revalidate_with_a_stale_version_diverges, store).await;
        }
        "revalidate_refuses_a_lost_fence_a_wrong_step_and_a_foreign_entry" => {
            boxed(
                revalidate_refuses_a_lost_fence_a_wrong_step_and_a_foreign_entry,
                store,
            )
            .await;
        }
        "run_memory_from_a_revalidate_step_supersedes_a_run_entry_only" => {
            boxed(
                run_memory_from_a_revalidate_step_supersedes_a_run_entry_only,
                store,
            )
            .await;
        }
        "run_memory_carries_the_stamps_it_is_told_to" => {
            boxed(run_memory_carries_the_stamps_it_is_told_to, store).await;
        }
        "run_memory_supersede_at_its_version_replaces_the_holder" => {
            boxed(
                run_memory_supersede_at_its_version_replaces_the_holder,
                store,
            )
            .await;
        }
        "run_memory_supersede_refuses_a_moved_holder" => {
            boxed(run_memory_supersede_refuses_a_moved_holder, store).await;
        }
        "memory_flag_keeps_microseconds_as_postgres_does" => {
            boxed(memory_flag_keeps_microseconds_as_postgres_does, store).await;
        }
        "memory_pin_commit_is_trimmed_and_never_blank" => {
            boxed(memory_pin_commit_is_trimmed_and_never_blank, store).await;
        }
        "memory_flag_usage_refuses_a_trusted_entry" => {
            boxed(memory_flag_usage_refuses_a_trusted_entry, store).await;
        }
        "memory_amend_rebaselines_and_touches_only_a_run_entry" => {
            boxed(memory_amend_rebaselines_and_touches_only_a_run_entry, store).await;
        }
        "create_run_refuses_a_second_live_graph_run" => {
            boxed(create_run_refuses_a_second_live_graph_run, store).await
        }
        "readiness_skips_cancelled_runs" => boxed(readiness_skips_cancelled_runs, store).await,
        "a_done_run_releases_its_dependents" => {
            boxed(a_done_run_releases_its_dependents, store).await
        }
        "a_rework_run_holds_dependents_until_cancelled" => {
            boxed(a_rework_run_holds_dependents_until_cancelled, store).await
        }
        "waiting_candidates_follow_blocked_items_and_parked_runs" => {
            boxed(
                waiting_candidates_follow_blocked_items_and_parked_runs,
                store,
            )
            .await
        }
        "close_out_law_reads_the_latest_graph_run" => {
            boxed(close_out_law_reads_the_latest_graph_run, store).await
        }
        "a_finished_snapshot_defaults_a_verdict_to_concluded" => {
            boxed(a_finished_snapshot_defaults_a_verdict_to_concluded, store).await
        }
        "item_state_is_derived_from_the_latest_graph_run" => {
            boxed(item_state_is_derived_from_the_latest_graph_run, store).await
        }
        "transition_never_touches_closed_at" => {
            boxed(transition_never_touches_closed_at, store).await
        }
        "block_if_idle_writes_nothing_over_a_live_run" => {
            boxed(block_if_idle_writes_nothing_over_a_live_run, store).await
        }
        "replace_graph_refuses_an_if_predicate_outside_the_closed_set" => {
            boxed(
                replace_graph_refuses_an_if_predicate_outside_the_closed_set,
                store,
            )
            .await
        }
        "record_branch_first_write_wins" => boxed(record_branch_first_write_wins, store).await,
        "record_branch_refuses_a_step_not_done" => {
            boxed(record_branch_refuses_a_step_not_done, store).await
        }
        "record_branch_refuses_a_stale_fence" => {
            boxed(record_branch_refuses_a_stale_fence, store).await
        }
        "replace_graph_refuses_a_back_asks_you_beside_another_asks_you" => {
            boxed(
                replace_graph_refuses_a_back_asks_you_beside_another_asks_you,
                store,
            )
            .await
        }
        "create_workspace_creates_its_scope_row" => {
            boxed(create_workspace_creates_its_scope_row, store).await
        }
        "scope_row_is_in_no_listing" => boxed(scope_row_is_in_no_listing, store).await,
        "scope_project_names_the_scope_row" => {
            boxed(scope_project_names_the_scope_row, store).await
        }
        "scope_row_cannot_join_a_workspace" => {
            boxed(scope_row_cannot_join_a_workspace, store).await
        }
        "user_slug_cannot_start_with_at" => boxed(user_slug_cannot_start_with_at, store).await,
        "scope_row_is_seeded_with_the_ws_kind" => {
            boxed(scope_row_is_seeded_with_the_ws_kind, store).await
        }
        "scope_row_mints_ws_keys" => boxed(scope_row_mints_ws_keys, store).await,
        "owner_document_versions_per_owner_and_kind" => {
            boxed(owner_document_versions_per_owner_and_kind, store).await
        }
        "owner_documents_exclude_item_documents" => {
            boxed(owner_documents_exclude_item_documents, store).await
        }
        "item_documents_exclude_owner_documents" => {
            boxed(item_documents_exclude_owner_documents, store).await
        }
        "workspace_rename_renames_its_scope_row" => {
            boxed(workspace_rename_renames_its_scope_row, store).await
        }
        "workspace_delete_refuses_while_a_scope_row_run_is_live" => {
            boxed(
                workspace_delete_refuses_while_a_scope_row_run_is_live,
                store,
            )
            .await
        }
        "workspace_delete_cascades_its_scope_row_with_counts" => {
            boxed(workspace_delete_cascades_its_scope_row_with_counts, store).await
        }
        "scope_row_cannot_be_deleted_alone" => {
            boxed(scope_row_cannot_be_deleted_alone, store).await
        }
        "item_by_key_resolves_a_qualified_key" => {
            boxed(item_by_key_resolves_a_qualified_key, store).await
        }
        "propose_link_reaches_the_workspace_and_its_members" => {
            boxed(propose_link_reaches_the_workspace_and_its_members, store).await
        }
        "workspace_kind_refuses_a_member_prefix" => {
            boxed(workspace_kind_refuses_a_member_prefix, store).await
        }
        "scope_row_uses_its_workspace_graphs" => {
            boxed(scope_row_uses_its_workspace_graphs, store).await
        }
        "workspace_delete_ignores_its_scope_rows_graph_holders" => {
            boxed(workspace_delete_ignores_its_scope_rows_graph_holders, store).await
        }
        "scope_row_run_carries_its_workspace" => {
            boxed(scope_row_run_carries_its_workspace, store).await
        }
        "upstream_counts_the_scope_row_in_scope" => {
            boxed(upstream_counts_the_scope_row_in_scope, store).await
        }
        "create_step_writes_role_parent_and_node_key" => {
            boxed(create_step_writes_role_parent_and_node_key, store).await;
        }
        "create_step_refuses_a_part_without_parent_or_key" => {
            boxed(create_step_refuses_a_part_without_parent_or_key, store).await;
        }
        "create_step_reserves_negative_positions_for_stages" => {
            boxed(create_step_reserves_negative_positions_for_stages, store).await;
        }
        "create_step_refuses_an_unknown_parent_step" => {
            boxed(create_step_refuses_an_unknown_parent_step, store).await;
        }
        "create_step_refuses_a_parent_in_another_run" => {
            boxed(create_step_refuses_a_parent_in_another_run, store).await;
        }
        "insert_run_plan_writes_a_proposed_revision" => {
            boxed(insert_run_plan_writes_a_proposed_revision, store).await;
        }
        "insert_run_plan_refuses_a_taken_revision_or_id" => {
            boxed(insert_run_plan_refuses_a_taken_revision_or_id, store).await;
        }
        "insert_run_plan_refusal_order" => boxed(insert_run_plan_refusal_order, store).await,
        "project_delete_takes_the_run_plans" => {
            boxed(project_delete_takes_the_run_plans, store).await;
        }
        "phase_name_with_the_plan_suffix_is_refused" => {
            boxed(phase_name_with_the_plan_suffix_is_refused, store).await;
        }
        "admit_plan_admits_a_new_revision" => {
            boxed(admit_plan_admits_a_new_revision, store).await;
        }
        "admit_plan_admits_a_proposed_revision" => {
            boxed(admit_plan_admits_a_proposed_revision, store).await;
        }
        "admit_plan_refusal_order" => {
            boxed(admit_plan_refusal_order, store).await;
        }
        "admit_plan_refuses_a_foreign_part" => {
            boxed(admit_plan_refuses_a_foreign_part, store).await;
        }
        "admit_plan_refuses_a_taken_slot" => {
            boxed(admit_plan_refuses_a_taken_slot, store).await;
        }
        "admit_plan_refuses_a_done_planner" => {
            boxed(admit_plan_refuses_a_done_planner, store).await;
        }
        "admit_plan_refuses_a_plan_not_proposed_or_not_its_own" => {
            boxed(admit_plan_refuses_a_plan_not_proposed_or_not_its_own, store).await;
        }
        "abandon_plans_abandons_admitted_and_proposed" => {
            boxed(abandon_plans_abandons_admitted_and_proposed, store).await;
        }
        "resolve_inputs_skips_part_documents" => {
            boxed(resolve_inputs_skips_part_documents, store).await;
        }
        "a_judge_model_needs_a_judge_agent" => {
            boxed(a_judge_model_needs_a_judge_agent, store).await;
        }
        "a_step_deadline_is_at_least_one_second" => {
            boxed(a_step_deadline_is_at_least_one_second, store).await;
        }
        "a_phase_naming_no_judge_agent_is_refused" => {
            boxed(a_phase_naming_no_judge_agent_is_refused, store).await;
        }
        "parent_is_single_valued" => boxed(parent_is_single_valued, store).await,
        "duplicates_is_single_valued" => boxed(duplicates_is_single_valued, store).await,
        "parent_refuses_a_cycle" => boxed(parent_refuses_a_cycle, store).await,
        "parent_depth_is_at_most_eight" => boxed(parent_depth_is_at_most_eight, store).await,
        "implements_links_like_relates" => boxed(implements_links_like_relates, store).await,
        "upstream_follows_parent" => boxed(upstream_follows_parent, store).await,
        "new_kinds_never_gate_readiness" => boxed(new_kinds_never_gate_readiness, store).await,
        "close_out_duplicate_needs_or_records_its_canonical" => {
            boxed(close_out_duplicate_needs_or_records_its_canonical, store).await;
        }
        "close_out_superseded_needs_or_records_its_supersessor" => {
            boxed(close_out_superseded_needs_or_records_its_supersessor, store).await;
        }
        "close_out_names_only_for_duplicate_and_superseded" => {
            boxed(close_out_names_only_for_duplicate_and_superseded, store).await;
        }
        "close_out_link_refusals_follow_the_law" => {
            boxed(close_out_link_refusals_follow_the_law, store).await;
        }
        "document_link_pins_the_latest_or_the_named_version" => {
            boxed(document_link_pins_the_latest_or_the_named_version, store).await;
        }
        "document_link_resolves_an_owner_document" => {
            boxed(document_link_resolves_an_owner_document, store).await;
        }
        "document_link_refusals" => boxed(document_link_refusals, store).await,
        "document_link_withdraw_tombstones_and_revives" => {
            boxed(document_link_withdraw_tombstones_and_revives, store).await;
        }
        "document_links_are_leaves_of_the_walk" => {
            boxed(document_links_are_leaves_of_the_walk, store).await;
        }
        "requirement_mint_in_a_scope_row_keys_w" => {
            boxed(requirement_mint_in_a_scope_row_keys_w, store).await;
        }
        "requirement_nested_child_keys_parent_dot_n" => {
            boxed(requirement_nested_child_keys_parent_dot_n, store).await;
        }
        "requirement_cross_owner_refinement_keeps_its_own_key" => {
            boxed(requirement_cross_owner_refinement_keeps_its_own_key, store).await;
        }
        "requirement_refinement_outside_reach_is_refused" => {
            boxed(requirement_refinement_outside_reach_is_refused, store).await;
        }
        "requirement_refinements_list_every_owner" => {
            boxed(requirement_refinements_list_every_owner, store).await;
        }
        "requirement_coverage_derives_from_splits" => {
            boxed(requirement_coverage_derives_from_splits, store).await;
        }
        "workspace_delete_detaches_refining_requirements" => {
            boxed(workspace_delete_detaches_refining_requirements, store).await;
        }
        "requirement_batch_mints_a_split_in_one_go" => {
            boxed(requirement_batch_mints_a_split_in_one_go, store).await;
        }
        "requirement_batch_is_all_or_nothing" => {
            boxed(requirement_batch_is_all_or_nothing, store).await;
        }
        "requirement_batch_splits_an_existing_workspace_requirement" => {
            boxed(
                requirement_batch_splits_an_existing_workspace_requirement,
                store,
            )
            .await;
        }
        "finish_done_writes_a_pending_integration_per_changed_non_local_repo" => {
            boxed(
                finish_done_writes_a_pending_integration_per_changed_non_local_repo,
                store,
            )
            .await;
        }
        "finish_failed_or_cancelled_writes_no_integration" => {
            boxed(finish_failed_or_cancelled_writes_no_integration, store).await;
        }
        "take_integrations_leases_only_this_boxs_pending_records" => {
            boxed(
                take_integrations_leases_only_this_boxs_pending_records,
                store,
            )
            .await;
        }
        "take_integrations_takes_an_expired_lease" => {
            boxed(take_integrations_takes_an_expired_lease, store).await;
        }
        "settle_integration_lands_or_refuses_once" => {
            boxed(settle_integration_lands_or_refuses_once, store).await;
        }
        "an_unlanded_integration_holds_its_dependents" => {
            boxed(an_unlanded_integration_holds_its_dependents, store).await;
        }
        "update_repo_sets_and_clears_integrate" => {
            boxed(update_repo_sets_and_clears_integrate, store).await;
        }
        "a_first_repo_is_primary_whatever_the_flag" => {
            boxed(a_first_repo_is_primary_whatever_the_flag, store).await;
        }
        "a_second_repo_keeps_the_flag" => {
            boxed(a_second_repo_keeps_the_flag, store).await;
        }
        "unflagging_the_primary_is_refused" => {
            boxed(unflagging_the_primary_is_refused, store).await;
        }
        "archive_promotes_the_named_successor" => {
            boxed(archive_promotes_the_named_successor, store).await;
        }
        "archive_promotes_the_oldest_live_without_one" => {
            boxed(archive_promotes_the_oldest_live_without_one, store).await;
        }
        "archiving_the_last_repo_leaves_the_project_repo_less" => {
            boxed(archiving_the_last_repo_leaves_the_project_repo_less, store).await;
        }
        "archive_refuses_a_successor_that_is_not_live" => {
            boxed(archive_refuses_a_successor_that_is_not_live, store).await;
        }
        "archive_refuses_a_repo_a_live_run_scopes" => {
            boxed(archive_refuses_a_repo_a_live_run_scopes, store).await;
        }
        "archive_is_a_cas" => {
            boxed(archive_is_a_cas, store).await;
        }
        "an_archived_repo_refuses_updates" => {
            boxed(an_archived_repo_refuses_updates, store).await;
        }
        "repos_lists_live_repos_only" => {
            boxed(repos_lists_live_repos_only, store).await;
        }
        "repos_with_archived_lists_both" => {
            boxed(repos_with_archived_lists_both, store).await;
        }
        "an_archived_name_registers_again" => {
            boxed(an_archived_name_registers_again, store).await;
        }
        "a_folder_refuses_git_fields" => {
            boxed(a_folder_refuses_git_fields, store).await;
        }
        "a_git_repo_needs_a_branch" => {
            boxed(a_git_repo_needs_a_branch, store).await;
        }
        "a_folder_integrates_locally" => {
            boxed(a_folder_integrates_locally, store).await;
        }
        "a_requested_scope_naming_an_archived_repo_is_refused" => {
            boxed(a_requested_scope_naming_an_archived_repo_is_refused, store).await;
        }
        "set_isolation_path_writes_the_session_folder" => {
            boxed(set_isolation_path_writes_the_session_folder, store).await;
        }
        "record_folder_sync_sets_files_changed" => {
            boxed(record_folder_sync_sets_files_changed, store).await;
        }
        "record_folder_sync_refuses_a_row_that_is_not_a_copy" => {
            boxed(record_folder_sync_refuses_a_row_that_is_not_a_copy, store).await;
        }
        "upsert_step_tree_leaves_files_changed_alone" => {
            boxed(upsert_step_tree_leaves_files_changed_alone, store).await;
        }
        "record_folder_sync_refuses_a_git_repos_copy" => {
            boxed(record_folder_sync_refuses_a_git_repos_copy, store).await;
        }
        "set_isolation_path_refuses_a_step_with_trees" => {
            boxed(set_isolation_path_refuses_a_step_with_trees, store).await;
        }
        "the_latest_done_runs_landing_derives_the_item_state" => {
            boxed(the_latest_done_runs_landing_derives_the_item_state, store).await;
        }
        "waiting_candidates_hold_an_open_item_over_a_refused_landing" => {
            boxed(
                waiting_candidates_hold_an_open_item_over_a_refused_landing,
                store,
            )
            .await;
        }
        "retry_landing_resets_only_refused_records" => {
            boxed(retry_landing_resets_only_refused_records, store).await;
        }
        "settle_pushed_keeps_a_pull_request_record_pending_with_its_hash" => {
            boxed(
                settle_pushed_keeps_a_pull_request_record_pending_with_its_hash,
                store,
            )
            .await;
        }
        "settle_pushed_answers_false_for_a_push_record" => {
            boxed(settle_pushed_answers_false_for_a_push_record, store).await;
        }
        "take_integrations_skips_a_pushed_pull_request_record" => {
            boxed(take_integrations_skips_a_pushed_pull_request_record, store).await;
        }
        "a_pushed_pull_request_record_holds_its_dependents" => {
            boxed(a_pushed_pull_request_record_holds_its_dependents, store).await;
        }
        "retry_landing_leaves_a_pushed_record_alone" => {
            boxed(retry_landing_leaves_a_pushed_record_alone, store).await;
        }
        "the_local_target_is_seeded" => boxed(the_local_target_is_seeded, store).await,
        "create_target_round_trips_every_kind_but_local" => {
            boxed(create_target_round_trips_every_kind_but_local, store).await;
        }
        "create_target_refusals" => boxed(create_target_refusals, store).await,
        "edit_target_is_cas_on_updated_at" => {
            boxed(edit_target_is_cas_on_updated_at, store).await;
        }
        "attach_child_box_creates_reuses_and_refuses" => {
            boxed(attach_child_box_creates_reuses_and_refuses, store).await;
        }
        "item_target_is_a_spec_field" => boxed(item_target_is_a_spec_field, store).await,
        "project_and_scope_row_targets_are_cas" => {
            boxed(project_and_scope_row_targets_are_cas, store).await;
        }
        "graph_target_bumps_revision" => boxed(graph_target_bumps_revision, store).await,
        "default_target_is_cas_on_updated_at" => {
            boxed(default_target_is_cas_on_updated_at, store).await;
        }
        "retire_and_delete_refuse_a_target_in_use" => {
            boxed(retire_and_delete_refuse_a_target_in_use, store).await;
        }
        "a_retired_target_is_refused_everywhere" => {
            boxed(a_retired_target_is_refused_everywhere, store).await;
        }
        "create_run_records_the_target_and_source" => {
            boxed(create_run_records_the_target_and_source, store).await;
        }
        "create_run_refuses_an_unknown_or_retired_target" => {
            boxed(create_run_refuses_an_unknown_or_retired_target, store).await;
        }
        "delete_target_refuses_a_target_with_runs" => {
            boxed(delete_target_refuses_a_target_with_runs, store).await;
        }
        "runs_name_their_target_and_source" => {
            boxed(runs_name_their_target_and_source, store).await;
        }
        "create_run_records_the_driving_box" => {
            boxed(create_run_records_the_driving_box, store).await;
        }
        "claim_run_keys_on_the_driving_box" => {
            boxed(claim_run_keys_on_the_driving_box, store).await;
        }
        "claim_run_checks_tags_on_the_box_the_work_runs_on" => {
            boxed(claim_run_checks_tags_on_the_box_the_work_runs_on, store).await;
        }
        "claim_run_counts_a_child_box_run_on_the_driver" => {
            boxed(claim_run_counts_a_child_box_run_on_the_driver, store).await;
        }
        "record_prepared_is_once_per_run_and_repo" => {
            boxed(record_prepared_is_once_per_run_and_repo, store).await;
        }
        "await_collect_moves_only_prepared" => {
            boxed(await_collect_moves_only_prepared, store).await;
        }
        "request_collect_refuses_a_run_that_is_not_waiting" => {
            boxed(request_collect_refuses_a_run_that_is_not_waiting, store).await;
        }
        "request_collect_moves_only_requestable_rows_with_their_consent" => {
            boxed(
                request_collect_moves_only_requestable_rows_with_their_consent,
                store,
            )
            .await;
        }
        "pending_collects_keys_on_the_executing_box_and_a_requested_row" => {
            boxed(
                pending_collects_keys_on_the_executing_box_and_a_requested_row,
                store,
            )
            .await;
        }
        "pending_collects_lists_a_parked_run_whose_every_row_is_home" => {
            boxed(
                pending_collects_lists_a_parked_run_whose_every_row_is_home,
                store,
            )
            .await;
        }
        "settle_collect_writes_each_outcome_and_clears_consent" => {
            boxed(settle_collect_writes_each_outcome_and_clears_consent, store).await;
        }
        "settle_collect_is_fenced" => {
            boxed(settle_collect_is_fenced, store).await;
        }
        "settle_collect_refuses_a_refusal_without_a_reason" => {
            boxed(settle_collect_refuses_a_refusal_without_a_reason, store).await;
        }
        "driven_stage_rows_sit_at_minus_two_and_minus_one" => {
            boxed(driven_stage_rows_sit_at_minus_two_and_minus_one, store).await;
        }
        "run_collect_rows_go_with_their_run" => {
            boxed(run_collect_rows_go_with_their_run, store).await;
        }
        "finish_done_of_a_driven_run_counts_only_its_collect_commits" => {
            boxed(
                finish_done_of_a_driven_run_counts_only_its_collect_commits,
                store,
            )
            .await;
        }
        "box_target_binds_one_local_target_per_machine" => {
            boxed(box_target_binds_one_local_target_per_machine, store).await;
        }
        "box_choices_list_machines_with_executor_age_and_missing_tags" => {
            boxed(
                box_choices_list_machines_with_executor_age_and_missing_tags,
                store,
            )
            .await;
        }
        "liveness_reads_leases_stored_events_deadlines_and_windows" => {
            boxed(
                liveness_reads_leases_stored_events_deadlines_and_windows,
                store,
            )
            .await;
        }
        "close_out_waits_for_a_finished_settled_item" => {
            boxed(close_out_waits_for_a_finished_settled_item, store).await;
        }
        "close_out_refuses_done_over_unlanded_work" => {
            boxed(close_out_refuses_done_over_unlanded_work, store).await;
        }
        "close_out_checklist_reads_records_citations_and_children" => {
            boxed(
                close_out_checklist_reads_records_citations_and_children,
                store,
            )
            .await;
        }
        "close_out_accepted_reconfirms_in_the_same_transaction" => {
            boxed(close_out_accepted_reconfirms_in_the_same_transaction, store).await;
        }
        "close_out_accepted_refusals_write_nothing" => {
            boxed(close_out_accepted_refusals_write_nothing, store).await;
        }
        "waiting_holds_no_slot_and_still_overlaps" => {
            boxed(waiting_holds_no_slot_and_still_overlaps, store).await;
        }
        "create_run_records_the_parent_link" => {
            boxed(create_run_records_the_parent_link, store).await;
        }
        "a_waiting_run_is_live_everywhere_a_live_run_is" => {
            boxed(a_waiting_run_is_live_everywhere_a_live_run_is, store).await;
        }
        "replace_graph_stores_a_subgraph_node" => {
            boxed(replace_graph_stores_a_subgraph_node, store).await;
        }
        "replace_graph_refuses_a_bad_subgraph_node" => {
            boxed(replace_graph_refuses_a_bad_subgraph_node, store).await;
        }
        "delete_workspace_refuses_a_graph_a_subgraph_node_holds" => {
            boxed(
                delete_workspace_refuses_a_graph_a_subgraph_node_holds,
                store,
            )
            .await;
        }
        "create_phase_refuses_a_bad_subgraph_reference" => {
            boxed(create_phase_refuses_a_bad_subgraph_reference, store).await;
        }
        "item_children_lists_the_live_parent_links" => {
            boxed(item_children_lists_the_live_parent_links, store).await;
        }
        "child_runs_lists_a_parent_runs_children" => {
            boxed(child_runs_lists_a_parent_runs_children, store).await;
        }
        "wait_run_releases_the_lease_and_keeps_the_box" => {
            boxed(wait_run_releases_the_lease_and_keeps_the_box, store).await;
        }
        "wait_run_refuses_another_owner_a_non_running_run_or_a_pending_cancel" => {
            boxed(
                wait_run_refuses_another_owner_a_non_running_run_or_a_pending_cancel,
                store,
            )
            .await;
        }
        "pending_wakes_lists_a_waiting_run_once_every_child_is_terminal" => {
            boxed(
                pending_wakes_lists_a_waiting_run_once_every_child_is_terminal,
                store,
            )
            .await;
        }
        "wake_run_admits_under_the_slot" => {
            boxed(wake_run_admits_under_the_slot, store).await;
        }
        "claim_run_lets_a_child_past_its_waiting_parent" => {
            boxed(claim_run_lets_a_child_past_its_waiting_parent, store).await;
        }
        "cancel_waiting_run_cancels_its_steps" => {
            boxed(cancel_waiting_run_cancels_its_steps, store).await;
        }
        "pending_commands_lists_a_waiting_runs_cancel" => {
            boxed(pending_commands_lists_a_waiting_runs_cancel, store).await;
        }
        "record_target_probe_fills_the_child_box_and_the_target" => {
            boxed(
                record_target_probe_fills_the_child_box_and_the_target,
                store,
            )
            .await;
        }
        "record_target_probe_failed_keeps_the_digest" => {
            boxed(record_target_probe_failed_keeps_the_digest, store).await;
        }
        "record_target_probe_refusals_write_nothing" => {
            boxed(record_target_probe_refusals_write_nothing, store).await;
        }
        "edit_target_locator_change_clears_probe" => {
            boxed(edit_target_locator_change_clears_probe, store).await;
        }
        "bind_remote_box_creates_binds_and_refuses" => {
            boxed(bind_remote_box_creates_binds_and_refuses, store).await;
        }
        "record_target_probe_on_ssh_takes_no_digest" => {
            boxed(record_target_probe_on_ssh_takes_no_digest, store).await;
        }
        "record_target_probe_needs_a_digest_and_a_known_prober" => {
            boxed(record_target_probe_needs_a_digest_and_a_known_prober, store).await;
        }
        "remote_boxes_stay_out_of_dispatch" => {
            boxed(remote_boxes_stay_out_of_dispatch, store).await;
        }
        "delete_target_refuses_an_ssh_target_bound_to_its_remote_box" => {
            boxed(
                delete_target_refuses_an_ssh_target_bound_to_its_remote_box,
                store,
            )
            .await;
        }
        "bind_remote_container_creates_binds_and_refuses" => {
            boxed(bind_remote_container_creates_binds_and_refuses, store).await;
        }
        "remote_container_machines_stay_out_of_dispatch" => {
            boxed(remote_container_machines_stay_out_of_dispatch, store).await;
        }
        "delete_target_refuses_an_ssh_docker_target_bound_to_its_container" => {
            boxed(
                delete_target_refuses_an_ssh_docker_target_bound_to_its_container,
                store,
            )
            .await;
        }
        "start_coordinator_run_mints_an_item_less_turn" => {
            boxed(start_coordinator_run_mints_an_item_less_turn, store).await;
        }
        "one_live_coordinator_turn_per_owner" => {
            boxed(one_live_coordinator_turn_per_owner, store).await;
        }
        "a_coordinator_turn_must_name_its_owner_rightly" => {
            boxed(a_coordinator_turn_must_name_its_owner_rightly, store).await;
        }
        "coordinator_turns_skip_every_graph_run_reader" => {
            boxed(coordinator_turns_skip_every_graph_run_reader, store).await;
        }
        "workspace_delete_refuses_while_a_coordinator_turn_is_live" => {
            boxed(
                workspace_delete_refuses_while_a_coordinator_turn_is_live,
                store,
            )
            .await;
        }
        "open_permissions_list_a_coordinator_turns_request" => {
            boxed(open_permissions_list_a_coordinator_turns_request, store).await;
        }
        "a_coordinator_turn_starts_under_its_hosts_lease" => {
            boxed(a_coordinator_turn_starts_under_its_hosts_lease, store).await;
        }
        "an_expired_turn_is_reaped_when_the_owner_opens_another" => {
            boxed(
                an_expired_turn_is_reaped_when_the_owner_opens_another,
                store,
            )
            .await;
        }
        "a_checklist_turn_is_opened_once_per_graph_run" => {
            boxed(a_checklist_turn_is_opened_once_per_graph_run, store).await;
        }
        "finish_coordinator_turn_is_fenced_on_the_lease" => {
            boxed(finish_coordinator_turn_is_fenced_on_the_lease, store).await;
        }
        "reap_coordinator_turns_fails_only_this_boxs_expired_turns" => {
            boxed(
                reap_coordinator_turns_fails_only_this_boxs_expired_turns,
                store,
            )
            .await;
        }
        "checklist_turns_due_lists_a_settled_item_of_a_coordinated_project_once" => {
            boxed(
                checklist_turns_due_lists_a_settled_item_of_a_coordinated_project_once,
                store,
            )
            .await;
        }
        "last_coordinator_turn_is_the_owners_newest_settled_turn" => {
            boxed(
                last_coordinator_turn_is_the_owners_newest_settled_turn,
                store,
            )
            .await;
        }
        "a_follow_up_reaches_a_leased_coordinator_turn" => {
            boxed(a_follow_up_reaches_a_leased_coordinator_turn, store).await;
        }
        "a_relayed_turn_names_the_workspace_turn_it_came_from" => {
            boxed(a_relayed_turn_names_the_workspace_turn_it_came_from, store).await;
        }
        "a_relay_is_refused_unless_a_workspace_turn_opens_it" => {
            boxed(a_relay_is_refused_unless_a_workspace_turn_opens_it, store).await;
        }
        "a_relayed_turn_is_one_hop" => boxed(a_relayed_turn_is_one_hop, store).await,
        "a_relay_names_a_member_project_of_the_workspace" => {
            boxed(a_relay_names_a_member_project_of_the_workspace, store).await;
        }
        "a_relayed_turn_is_never_a_checklist_turn" => {
            boxed(a_relayed_turn_is_never_a_checklist_turn, store).await;
        }
        "an_unleased_start_refuses_a_relayed_spec" => {
            boxed(an_unleased_start_refuses_a_relayed_spec, store).await;
        }
        "relayed_turns_list_the_owners_relays_newest_first_and_no_proposal_text" => {
            boxed(
                relayed_turns_list_the_owners_relays_newest_first_and_no_proposal_text,
                store,
            )
            .await;
        }
        "coordinator_groups_list_the_workspace_then_each_project" => {
            boxed(
                coordinator_groups_list_the_workspace_then_each_project,
                store,
            )
            .await;
        }
        other => panic!("unknown conformance case `{other}`; CASES and run_case disagree"),
    }
}
