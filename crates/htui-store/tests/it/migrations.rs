//! ANA-9 §11 criterion 1: the schema applies on a clean Postgres, a second run is a no-op, and a
//! database whose schema this binary does not know is refused rather than repaired (`R-STO-5`).
//!
//! Every case creates and drops its own database; with `HTUI_TEST_DATABASE_URL` unset each one
//! prints `common::SKIP` and passes, so the suite is green on a box without a server (plan D13).
//! `box_toml_mint_is_stable_across_two_reads` needs no server and therefore never skips.

use htui_store::testkit as common;

use std::collections::BTreeSet;

use htui_core::model::{BoxId, OsFamily};
use htui_core::store::StoreError;
use htui_store::pg::PoolSize;
use htui_store::{
    HTUI_VERSION, HeadlessError, MIGRATOR, MigrationState, PgStore, Registration,
    TARGET_VERSION_KEY, identity,
};
use serde_json::json;
use sqlx::Row as _;

/// The `connect_timeout` every headless connect here passes.
const HEADLESS_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The 76 tables, in creation order: blueprint B.1's 32, then the one `0003_orchestration.sql`
/// adds (`run_step_tree`, ANA-2 §9), then the six of `0006_requirements.sql` (ANA-11 §5), then
/// the two of `0011_permission_relay.sql` (MOD-42 plan D1), then the one of `0012_persona.sql`
/// (MOD-26 plan D1), then the two of `0016_auto_queue.sql` (MOD-12 plan D1, D2), then the one of
/// `0017_follow_up.sql` (MOD-70 plan D1), then the one of `0019_stop_runs.sql` (MOD-125 plan D4),
/// then the two of `0020_step_graph_v2.sql` (MOD-137 plan D6, D8), then the one of
/// `0021_project_type.sql` (MOD-146 plan D1), then the two of `0022_memory.sql` (MOD-163 plan D1),
/// then the one of `0029_divided_fanout.sql` (MOD-139 plan D1), then the one of
/// `0031_command_log.sql` (MOD-152 plan D1), then the one of
/// `0032_worker_log.sql` (MOD-122 M2 plan D1), then the one of `0034_item_artifact_link.sql`
/// (MOD-150 M3 plan D1), then the one of `0035_requirement_keys.sql` (MOD-149 plan D1), then the
/// one of `0036_activity_event.sql` (MOD-122 M3 plan D2), then the
/// one of `0038_indexer_lease.sql` (MOD-159 M1 plan D2), then the one of
/// `0039_integration.sql` (MOD-133 M1 plan D5), then the one of
/// `0040_execution_targets.sql` (MOD-130 M1). `0041_toolbox_binding.sql` (MOD-127 M1) renames
/// `skill_binding` to `toolbox_binding` and adds none; `0042_mcp_server.sql` (MOD-127 M2) adds
/// `mcp_server`, `0043_run_collect.sql` (MOD-132 M2) adds `run_collect`, and
/// `0044_command_env_preset.sql` (MOD-127 M3) adds `command` and `env_preset`, and
/// `0050_item_drafts.sql` (MOD-112 M5) adds `item_draft`, and `0054_component_catalogue.sql`
/// (MOD-117 M1) adds `component_kind` and `component_catalogue`, and
/// `0055_workspace_components.sql` (MOD-117 M2) adds `component` and `component_use`, and
/// `0056_bundle.sql` (MOD-128 M1) adds `bundle_entry`, `bundle_part` and `bundle_switch`, and
/// then the two of `0058_requirement_drafts.sql` (MOD-118 M4), and then the one of
/// `0059_status_requests.sql` (MOD-154), and then the one of `0061_memory_neighbours.sql`
/// (MOD-167 M2), and then the one of `0063_coordinator_proposals.sql` (MOD-136 M2); `0064_coordinator_checklist_turns.sql`
/// (MOD-136 M3) and `0065_coordinator_relays.sql` (MOD-136 M4) add a column and no table.
const TABLES: &[&str] = &[
    "app_user",
    "capability_tag",
    "box",
    "box_tool",
    "agent",
    "agent_box",
    "workspace",
    "project",
    "workspace_project",
    "workspace_box_path",
    "repo",
    "repo_box_path",
    "step_graph",
    "step_graph_phase",
    "phase_agent",
    "prompt_template",
    "item_kind",
    "item_key_counter",
    "item",
    "item_revision",
    "item_link",
    "item_note",
    "document",
    "skill",
    "skill_version",
    "toolbox_binding",
    "run",
    "run_step",
    "run_step_commit",
    "session_event",
    "command_run",
    "app_setting",
    // 0003_orchestration.sql (ANA-2 §9), and therefore last.
    "run_step_tree",
    // 0006_requirements.sql (ANA-11 §5, MOD-38), in its creation order.
    "requirement_spec",
    "requirement_area",
    "requirement_key_counter",
    "requirement",
    "requirement_revision",
    "item_requirement",
    // 0011_permission_relay.sql (MOD-42)
    "step_permission",
    "run_command",
    // 0012_persona.sql (MOD-26)
    "persona",
    // 0016_auto_queue.sql (MOD-12)
    "queue_batch",
    "queue_entry",
    // 0017_follow_up.sql (MOD-70)
    "follow_up_window",
    // 0019_stop_runs.sql (MOD-125)
    "workspace_stop",
    // 0020_step_graph_v2.sql (MOD-137)
    "step_graph_edge",
    "phase_part",
    // 0021_project_type.sql (MOD-146)
    "project_type",
    // 0022_memory.sql (MOD-163)
    "memory_entry",
    "memory_entry_revision",
    // 0029_divided_fanout.sql (MOD-139)
    "run_plan",
    // 0031_command_log.sql (MOD-152)
    "command_log",
    // 0032_worker_log.sql (MOD-122)
    "worker_log",
    // 0034_item_artifact_link.sql (MOD-150 M3)
    "item_artifact_link",
    // 0035_requirement_keys.sql (MOD-149)
    "requirement_child_counter",
    // 0036_activity_event.sql (MOD-122 M3)
    "activity_event",
    // 0038_indexer_lease.sql (MOD-159 M1)
    "indexer_lease",
    // 0039_integration.sql (MOD-133 M1)
    "integration",
    // 0040_execution_targets.sql (MOD-130 M1)
    "target",
    // 0042_mcp_server.sql (MOD-127 M2)
    "mcp_server",
    // 0043_run_collect.sql (MOD-132 M2)
    "run_collect",
    // 0044_command_env_preset.sql (MOD-127 M3)
    "command",
    "env_preset",
    // 0050_item_drafts.sql (MOD-112 M5)
    "item_draft",
    // 0054_component_catalogue.sql (MOD-117 M1)
    "component_kind",
    "component_catalogue",
    // 0055_workspace_components.sql (MOD-117 M2)
    "component",
    "component_use",
    // 0056_bundle.sql (MOD-128 M1)
    "bundle_entry",
    "bundle_part",
    "bundle_switch",
    // 0058_requirement_drafts.sql (MOD-118 M4)
    "requirement_draft",
    "requirement_draft_part",
    // 0059_status_requests.sql (MOD-154)
    "status_request",
    // 0061_memory_neighbours.sql (MOD-167 M2)
    "memory_neighbour_check",
    // 0063_coordinator_proposals.sql (MOD-136 M2)
    "citation_proposal",
];

#[tokio::test]
async fn migrations_apply_on_a_clean_database() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY 1")
        .fetch_all(&db.pool)
        .await
        .expect("read _sqlx_migrations");
    let embedded: Vec<i64> = MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .map(|m| m.version)
        .collect();
    assert_eq!(applied, embedded, "every embedded migration is applied");
    assert_eq!(
        applied,
        vec![
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
            25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46,
            47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65
        ],
        "0001_init.sql, MOD-2 milestone 5's 0002_agent_probe.sql, MOD-4 milestone 1's \
         0003_orchestration.sql, MOD-4 milestone 4's 0004_max_agents_per_run_default.sql, \
         MOD-7 milestone 1's 0005_box_identity.sql, MOD-38's 0006_requirements.sql, MOD-9 \
         milestone 2's 0007_skill_attachments.sql, MOD-9 milestone 5's 0008_trim_record_v3.sql, \
         MOD-23's 0009_agent_box_user_off.sql, MOD-33's 0010_prompt_digest_undigested.sql, \
         MOD-42's 0011_permission_relay.sql, MOD-26's 0012_persona.sql, MOD-26 milestone 2's \
         0013_persona_phase_index.sql, MOD-37 milestone 5's 0014_run_step_opening.sql, \
         MOD-11's 0015_command_queue.sql, MOD-12's 0016_auto_queue.sql, MOD-70's 0017_follow_up.sql, \
         MOD-96's 0018_seed_permission_mode.sql, MOD-125's 0019_stop_runs.sql, MOD-137's \
         0020_step_graph_v2.sql, MOD-146's 0021_project_type.sql, MOD-163's 0022_memory.sql, MOD-138's 0023_default_edges_repair.sql, \
         MOD-144's 0024_item_status.sql, MOD-138 M2's 0025_run_step_branch.sql, MOD-147's \
         0026_workspace_scope.sql, MOD-163 M2's 0027_trim_record_v5.sql, MOD-97's \
         0028_seed_api_billing_env.sql, MOD-139's 0029_divided_fanout.sql, MOD-150's \
         0030_link_kinds.sql, MOD-152's 0031_command_log.sql, MOD-122's 0032_worker_log.sql, \
         MOD-164's 0033_memory_capture.sql, MOD-150 M3's 0034_item_artifact_link.sql, \
         MOD-149's 0035_requirement_keys.sql, MOD-122 M3's 0036_activity_event.sql, MOD-125 M4's \
         0037_stopped_run_index.sql, MOD-159 M1's 0038_indexer_lease.sql, MOD-133 M1's \
         0039_integration.sql, MOD-130 M1's 0040_execution_targets.sql, MOD-127 M1's \
         0041_toolbox_binding.sql, MOD-127 M2's 0042_mcp_server.sql, MOD-132 M2's \
         0043_run_collect.sql, MOD-127 M3's 0044_command_env_preset.sql, MOD-132 M3's \
         0045_run_collect_local_tip.sql, MOD-166 M1's 0046_memory_freshness.sql, MOD-43 M1's \
         0047_box_local_target.sql, MOD-43 M2's 0048_run_hints.sql, MOD-43 M3's \
         0049_liveness_evidence.sql, MOD-112 M5's 0050_item_drafts.sql, MOD-166 M2's \
         0051_memory_revalidation.sql, MOD-143 T1's 0052_subgraph_nodes.sql, MOD-44 M1's \
         0053_target_image_digest.sql, MOD-117 M1's 0054_component_catalogue.sql, MOD-117 M2's \
         0055_workspace_components.sql, MOD-128 M1's 0056_bundle.sql, MOD-131 M1's \
         0057_target_probed_by.sql, MOD-118 M4's 0058_requirement_drafts.sql, MOD-154's 0059_status_requests.sql, \
         MOD-145's 0060_repo_kinds.sql, MOD-167 M2's 0061_memory_neighbours.sql, MOD-136 M1's \
         0062_coordinator_runs.sql, MOD-136 M2's 0063_coordinator_proposals.sql, MOD-136 M3's \
         0064_coordinator_checklist_turns.sql and MOD-136 M4's 0065_coordinator_relays.sql, in ordinal order"
    );

    let present: BTreeSet<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read information_schema.tables")
    .into_iter()
    .collect();

    for table in TABLES {
        assert!(present.contains(*table), "table `{table}` was created");
    }
    assert_eq!(
        TABLES.len(),
        77,
        "blueprint B.1 lists 32 tables (ANA-9 §3's prose count of 30 is wrong, H.1), \
         0003_orchestration.sql adds run_step_tree, 0006_requirements.sql adds ANA-11 §5's six, \
         MOD-42's 0011_permission_relay.sql adds step_permission and run_command, MOD-26's \
         0012_persona.sql adds persona and MOD-12's 0016_auto_queue.sql adds queue_batch and queue_entry and MOD-70's 0017_follow_up.sql adds follow_up_window and \
         MOD-125's 0019_stop_runs.sql adds workspace_stop, MOD-137's 0020_step_graph_v2.sql \
         adds step_graph_edge and phase_part, MOD-146's 0021_project_type.sql adds \
         project_type and MOD-163's 0022_memory.sql adds memory_entry and \
         memory_entry_revision and MOD-139's 0029_divided_fanout.sql adds run_plan and MOD-152's \
         0031_command_log.sql adds command_log and MOD-122's \
         0032_worker_log.sql adds worker_log and MOD-150 M3's 0034_item_artifact_link.sql \
         adds item_artifact_link and MOD-149's 0035_requirement_keys.sql adds \
         requirement_child_counter and MOD-122 M3's 0036_activity_event.sql adds activity_event \
         and MOD-159 M1's 0038_indexer_lease.sql adds indexer_lease and MOD-133 M1's \
         0039_integration.sql adds integration and MOD-130 M1's \
         0040_execution_targets.sql adds target and MOD-127 M2's 0042_mcp_server.sql adds mcp_server \
         and MOD-132 M2's 0043_run_collect.sql adds run_collect \
         and MOD-127 M3's 0044_command_env_preset.sql adds command and env_preset \
         and MOD-112 M5's 0050_item_drafts.sql adds item_draft \
         and MOD-117 M1's 0054_component_catalogue.sql adds component_kind and component_catalogue \
         and MOD-117 M2's 0055_workspace_components.sql adds component and component_use \
         and MOD-128 M1's 0056_bundle.sql adds bundle_entry, bundle_part and bundle_switch \
         and MOD-118 M4's 0058_requirement_drafts.sql adds requirement_draft and \
         requirement_draft_part and MOD-154's 0059_status_requests.sql adds status_request \
         and MOD-167 M2's 0061_memory_neighbours.sql adds memory_neighbour_check \
         and MOD-136 M2's 0063_coordinator_proposals.sql adds citation_proposal \
         (MOD-136 M1's 0062_coordinator_runs.sql, MOD-136 M3's 0064_coordinator_checklist_turns.sql and MOD-136 M4's 0065_coordinator_relays.sql add no table)"
    );
    // `_sqlx_migrations` is the only extra table sqlx adds.
    assert_eq!(
        present.len(),
        TABLES.len() + 1,
        "the migrations create the 77 tables of B.1 as amended by ANA-2 §9, ANA-11 §5, \
         MOD-42's 0011_permission_relay.sql, MOD-26's 0012_persona.sql and MOD-12's 0016_auto_queue.sql (queue_batch, queue_entry) and MOD-70's \
         0017_follow_up.sql and MOD-125's 0019_stop_runs.sql and MOD-137's 0020_step_graph_v2.sql \
         and MOD-146's 0021_project_type.sql (project_type) and MOD-163's 0022_memory.sql \
         (memory_entry, memory_entry_revision) and MOD-139's 0029_divided_fanout.sql \
         (run_plan) and MOD-152's 0031_command_log.sql (command_log) and MOD-122's \
         0032_worker_log.sql (worker_log) and MOD-150 M3's 0034_item_artifact_link.sql \
         (item_artifact_link) and MOD-149's 0035_requirement_keys.sql \
         (requirement_child_counter) and MOD-122 M3's 0036_activity_event.sql \
         (activity_event) and MOD-159 M1's 0038_indexer_lease.sql \
         (indexer_lease) and MOD-133 M1's 0039_integration.sql (integration) and MOD-130 M1's \
         0040_execution_targets.sql (target) and MOD-127 M2's 0042_mcp_server.sql (mcp_server) \
         and MOD-132 M2's 0043_run_collect.sql (run_collect) and MOD-127 M3's \
         0044_command_env_preset.sql (command, env_preset) and MOD-112 M5's \
         0050_item_drafts.sql (item_draft) and MOD-117 M1's 0054_component_catalogue.sql \
         (component_kind, component_catalogue) and MOD-117 M2's \
         0055_workspace_components.sql (component, component_use) and MOD-128 M1's \
         0056_bundle.sql (bundle_entry, bundle_part, bundle_switch), MOD-118 M4's \
         0058_requirement_drafts.sql (requirement_draft, requirement_draft_part) and MOD-154's \
         0059_status_requests.sql (status_request) and MOD-167 M2's 0061_memory_neighbours.sql \
         (memory_neighbour_check) and MOD-136 M2's 0063_coordinator_proposals.sql \
         (citation_proposal) and nothing else (MOD-136 M1's 0062_coordinator_runs.sql, MOD-136 M3's \
         0064_coordinator_checklist_turns.sql and MOD-136 M4's 0065_coordinator_relays.sql add no table), got {present:?}"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn a_second_run_is_a_no_op() {
    let Some(mut db) = common::fresh_db().await else {
        return;
    };

    let before: i64 = common::count(&db.pool, "_sqlx_migrations").await;
    let settings_before: i64 = common::count(&db.pool, "app_setting").await;
    db.store
        .apply_migrations()
        .await
        .expect("a second apply_migrations succeeds");
    let after: i64 = common::count(&db.pool, "_sqlx_migrations").await;
    let settings_after: i64 = common::count(&db.pool, "app_setting").await;

    assert_eq!(before, after, "re-running the migrator applies nothing new");
    assert_eq!(
        settings_before, settings_after,
        "0002's `ON CONFLICT (key) DO NOTHING` keeps a re-run row-neutral"
    );
    db.drop_db().await;
}

/// MOD-2 milestone 5 (plan D43), section 1 of `0002_agent_probe.sql`: the ANA-4 §4.6 snapshot
/// column. Nullable, because a box that has never probed a row has nothing to say about it.
#[tokio::test]
async fn agent_box_gains_a_jsonb_probe_column() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let column = sqlx::query(
        "SELECT data_type::text, is_nullable::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'agent_box' AND column_name = 'probe'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("agent_box.probe exists after 0002");

    let data_type: String = column.get("data_type");
    let is_nullable: String = column.get("is_nullable");
    assert_eq!(data_type, "jsonb", "the snapshot is a JSONB document (D44)");
    assert_eq!(
        is_nullable, "YES",
        "a row that has never been probed carries NULL, not an empty document"
    );

    db.drop_db().await;
}

/// The twenty-three `COMMENT ON COLUMN` texts of `0002_agent_probe.sql` and
/// `0003_orchestration.sql`, verbatim.
///
/// `agent.name` is ANA-4 §9 as amended by plan D43 (its `COMMENT ... IS NULL` would have cleared a
/// comment `0001_init.sql` never wrote); the next three are ANA-5 §9 copied from
/// `docs/ANA-5.md:2153-2181`; the last nineteen are ANA-2 §9 (`docs/ANA-2.md:1862-1999`).
/// `run_step.prompt_digest` is restated by `0010_prompt_digest_undigested.sql` (MOD-33 D273) and
/// pinned in [`MOD33_COLUMN_COMMENTS`]; `run_step.trim_record`, restated by 0010 and again by
/// `0027_trim_record_v5.sql` (MOD-163 M2 plan D17), by `0042_mcp_server.sql` (MOD-127 M2 D10)
/// and by `0044_command_env_preset.sql` (MOD-127 M3 D10), is pinned in
/// [`MOD127_M3_COLUMN_COMMENTS`].
/// They live here as literals on purpose: this test is the guard against a
/// paraphrase drifting into a forward-only migration that cannot be edited afterwards.
const ANA_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "agent",
        "name",
        "unique registry name, e.g. claude or agy. Rows are seeded by htui, not by 0001_init.sql: \
         htui_core::model::agent::seed_rows (crates/htui-core/seeds/*.json) inserted by \
         PgStore::seed_if_empty_as when the table is empty. The inline comment in 0001_init.sql \
         predates that and is stale (ANA-4 9 as amended by MOD-2 plan D43).",
    ),
    (
        "prompt_template",
        "body",
        "ANA-5 4.1: {{name}} placeholders over a closed per-role set; {{{{ escapes a literal {{; \
         no conditionals and no loops, because a section whose data is absent renders empty. Role \
         is derived from name: judge and handoff are reserved, everything else is a phase \
         template.",
    ),
    (
        "prompt_template",
        "name",
        "phase name, or one of the reserved names judge and handoff (ANA-5 4.6); defaults are \
         copied into each new project by the ANA-9 5.10 seed as amended by ANA-5",
    ),
    (
        "step_graph_phase",
        "token_budget",
        "ANA-5 4.4: phase, then project.settings.token_budget, then app_setting.token_budget; the \
         assembler targets budget * (1 - app_setting.prompt_reserve_fraction)",
    ),
    // ---------------------------------------------------------------------------------------
    // 0003_orchestration.sql (ANA-2 §9), section by section.
    // ---------------------------------------------------------------------------------------
    (
        "step_graph",
        "is_override",
        "true = an <item.key>-override clone (R-ORCH-1, ANA-2 §4.1); hidden from the R-TUI-8 \
         graph list",
    ),
    (
        "step_graph_phase",
        "judge_agent_id",
        "R-ORCH-7 judge; NULL = human selection is required whenever fan_out > 1 (ANA-2 §4.5)",
    ),
    (
        "step_graph_phase",
        "judge_model",
        "model for the judge; overrides agent.default_model (ANA-2 §7)",
    ),
    (
        "step_graph_phase",
        "deadline_seconds",
        "wall clock for one step attempt; NULL = project.settings.step_deadline_seconds \
         (ANA-2 §4.1)",
    ),
    (
        "step_graph_phase",
        "verify_command",
        "ANA-2 §4.2: runs after the session and before the gate, in the primary repo tree, \
         through command_run when the phase advertises it; outcome lands in \
         run_step.verify_outcome",
    ),
    (
        "step_graph_phase",
        "input_kinds",
        "ANA-2 §4.2: each kind resolves to the latest document version on this item whose \
         producing step is not a fan-out loser, preferring this run's own output; a missing kind \
         fails the step",
    ),
    (
        "run",
        "repo_scope",
        "repos this run may touch, resolved at queue time from item.touched_paths (ANA-2 §4.7)",
    ),
    (
        "run",
        "lease_owner",
        "per-process id of the orchestrator holding this run; a zero-row lease refresh means \
         abandon (ANA-2 §4.9)",
    ),
    (
        "run",
        "graph_snapshot",
        "ANA-2 §5.1: {v, graph, topology, mode, phases[], settings}; carries both gate and \
         gate_effective so the R-ORCH-6 downgrade is auditable",
    ),
    (
        "run_step",
        "verify_outcome",
        "ANA-2 §4.2: pass | fail | unavailable; unavailable never fails a step",
    ),
    (
        "run_step",
        "exit_code",
        "the agent process exit code (R-ORCH-11); verification has its own verify_exit_code",
    ),
    (
        "run_step",
        "fanout_index",
        "0..fan_out-1; -1 = the R-ORCH-7 judge step for this position and attempt (ANA-2 §4.5)",
    ),
    (
        "run_step",
        "selected",
        "fan-out winner; NULL when fan_out = 1; false on a loser, which is also superseded \
         (ANA-2 §4.5)",
    ),
    (
        "run_step",
        "attempt",
        "1-based; retry_limit is the number of additional attempts, so attempt <= retry_limit + 1 \
         (ANA-2 §4.2)",
    ),
    (
        "run_step",
        "isolation_path",
        "the primary repo tree; every repo in scope has a run_step_tree row (ANA-2 §4.6)",
    ),
    (
        "run_step",
        "promoted_at",
        "set when the step was promoted to an interactive chat (R-ORCH-5, ANA-2 §4.8)",
    ),
    (
        "item",
        "touched_paths",
        "R-ORCH-9 declared overlap set: \"<repo_name>:<glob>\" entries, or a bare glob meaning \
         the primary repo. Empty means unknown, which overlaps the whole primary repo \
         (ANA-2 §4.7).",
    ),
    (
        "box",
        "settings",
        "ANA-2 §4.7 BoxSettings: max_concurrent_items (R-ORCH-9), command_limits {class: n} \
         (R-MCP-3). Every field optional; defaults come from app_setting.",
    ),
    (
        "project",
        "settings",
        "ANA-2 §4.7 ProjectSettings: token_budget, retention_days, cached_transcript_steps, \
         keep_raw_events, default_isolation, per_token_cap_run, per_token_cap_batch, \
         step_deadline_seconds, default_agent_id, judge_agent_id, copy_exclude. Every field \
         optional.",
    ),
];

/// The four `COMMENT ON COLUMN` texts of `0005_box_identity.sql` (MOD-7 blueprint §3.1, D30),
/// verbatim, for the same reason as [`ANA_COLUMN_COMMENTS`]: a forward-only migration cannot be
/// corrected afterwards, so a paraphrase must fail here first.
const MOD7_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "box",
        "machine_fingerprint",
        "MOD-7 D1: HMAC-SHA256 keyed by the OS machine identity (/etc/machine-id, \
         IOPlatformUUID, MachineGuid) over the constant htui/box-fingerprint/v1, lowercase hex. \
         NULL means no identity was readable. It checks a box.toml id and never keys the row: a \
         mismatch means a copied box.toml, and a new box is minted.",
    ),
    (
        "box",
        "edit_version",
        "MOD-7 D14: compare-and-set token of the declared_tags, quirks and settings editors, \
         bumped by them only. Registration and the probe never write it, so a reconnect cannot \
         stale an open editor.",
    ),
    (
        "box",
        "probe_spec_digest",
        "MOD-7 D18: sha256 hex of the effective box probe spec (the compiled seed overlaid by \
         app_setting.box_probe_spec) at the last successful probe. Another digest re-probes at \
         the next connect. NULL means never probed since 0005.",
    ),
    (
        "box",
        "htui_version",
        "MOD-7 D5: the htui version at the last successful probe, and the re-probe trigger \
         (R-BOX-2). Inserted at first registration; rewritten only by the probe writer, never by \
         a reconnect.",
    ),
];

/// The five `COMMENT ON COLUMN` texts of `0007_skill_attachments.sql` (ANA-22 §7.1, MOD-9 plan
/// D38), verbatim, for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD9_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "skill_version",
        "source",
        "import provenance and raw frontmatter; prefills an attachment, never read by the prompt \
         builder",
    ),
    (
        "toolbox_binding",
        "languages",
        "languages as authored; display only",
    ),
];

/// The `COMMENT ON COLUMN` texts of `0041_toolbox_binding.sql` (MOD-127 M1 D3), verbatim, for
/// [`ANA_COLUMN_COMMENTS`]'s reason. `toolbox_binding.languages` keeps its `0007` text, in
/// [`MOD9_COLUMN_COMMENTS`], and the rename carried it over; `toolbox_binding.kind` is restated by
/// `0042_mcp_server.sql` and again by `0044_command_env_preset.sql`, pinned in
/// [`MOD127_M3_COLUMN_COMMENTS`].
const MOD127_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "toolbox_binding",
        "ref_id",
        "the entry of that kind; no foreign key (the referent table depends on kind), checked on \
         write",
    ),
    (
        "toolbox_binding",
        "workspace_id",
        "set alone = workspace attachment (every project of it)",
    ),
    (
        "toolbox_binding",
        "project_id",
        "NULL with every other key NULL = global attachment (every project); alone = project level",
    ),
    (
        "toolbox_binding",
        "item_kind_id",
        "with project_id = one item kind of that project",
    ),
    (
        "toolbox_binding",
        "phase_id",
        "with project_id = one phase of that project",
    ),
    (
        "toolbox_binding",
        "activation",
        "always | glob | off; the most specific attachment of an entry wins (ANA-22)",
    ),
    (
        "toolbox_binding",
        "globs",
        "effective globs: typed plus languages expanded at save; <repo>:<glob> only on project, \
         item kind or phase rows",
    ),
];

/// The one `COMMENT ON TABLE` of `0041_toolbox_binding.sql` (MOD-127 M1 D3), verbatim.
const MOD127_TABLE_COMMENT: (&str, &str) = (
    "toolbox_binding",
    "attaches a toolbox entry (kind, ref_id) to a scope; the level is derived from the four scope \
     keys",
);

/// The one `COMMENT ON COLUMN` text of `0009_agent_box_user_off.sql` (MOD-23 plan D242), verbatim,
/// for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD23_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[(
    "agent_box",
    "user_off",
    "MOD-23 D242: the per-box switch, written only by set_agent_box_enabled. true keeps enabled \
     false through every probe: upsert_agent_box writes enabled = EXCLUDED.enabled AND NOT \
     user_off on conflict. Switching on re-derives enabled from the stored probe status.",
)];

/// The `prompt_digest` text of `0010_prompt_digest_undigested.sql` (MOD-33 D273), verbatim, for
/// [`ANA_COLUMN_COMMENTS`]'s reason. Its `trim_record` text was restated by
/// `0027_trim_record_v5.sql` and is pinned, as `0044` last restated it, in
/// [`MOD127_M3_COLUMN_COMMENTS`].
const MOD33_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[(
    "run_step",
    "prompt_digest",
    "ANA-5 4.7 as amended by MOD-33: sha256, lowercase hex, over the canonical assembled \
     prompt TEXT as sent with each undigested span replaced by its fixed stand-in - today \
     only the box section's hostname value, as [hostname] - LF normalised, BOM stripped, one \
     trailing LF, scrubbed before hashing. trim_record.undigested lists the spans. Not over \
     the payload and not over sections[]. An audit field, never a replay key (ANA-2 4.9).",
)];

/// The nine `COMMENT ON COLUMN` texts of `0012_persona.sql` (MOD-26 plan D1, D5), verbatim and in
/// the migration's order, for [`ANA_COLUMN_COMMENTS`]'s reason. `step_graph_phase` is already a
/// checked table, so its new `persona_id` is listed with the eight `persona` columns.
const MOD26_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "persona",
        "id",
        "MOD-26 D1: client-minted UUIDv7; what step_graph_phase.persona_id references.",
    ),
    (
        "persona",
        "name",
        "MOD-26 D1, D3: the registry name, unique; 1-64 of a-z, 0-9 and single inner hyphens, \
         checked by the writers. A run snapshot freezes a persona under this name.",
    ),
    (
        "persona",
        "description",
        "MOD-26 D1: the one-line summary a picker shows; never rendered into a prompt.",
    ),
    (
        "persona",
        "body",
        "MOD-26 D1, D13: the role text stage 3 renders as the protected persona section ahead of \
         the phase template. Never blank.",
    ),
    (
        "persona",
        "tools",
        "MOD-26 D2, D10: {allow, deny, deny_kinds, command_run}, narrow-only against the agent \
         row. allow keeps built-in tool names (empty keeps all), deny removes tool names, \
         deny_kinds denies ACP tool kinds (read, edit, delete, move, search, execute, fetch), \
         command_run false withdraws the command queue. Unknown keys are refused.",
    ),
    (
        "persona",
        "permission",
        "MOD-26 D2, D10: {default, rules[]}, deny-only. default is null, ask or deny; every rule \
         answers reject_once or reject_always and is evaluated before the agent row rules and \
         remembered choices. Unknown keys are refused.",
    ),
    (
        "persona",
        "created_at",
        "MOD-26 D1: when the row was inserted.",
    ),
    (
        "persona",
        "updated_at",
        "MOD-26 D1: the update_persona compare-and-set token, stamped by trg_persona_updated_at.",
    ),
    (
        "step_graph_phase",
        "persona_id",
        "MOD-26 D5: the persona this phase runs under; NULL for none. StartRun freezes it by name \
         and content into run.graph_snapshot (phases[].persona, personas[]); ON DELETE RESTRICT.",
    ),
];

/// The two `COMMENT ON COLUMN` texts of `0015_command_queue.sql` (MOD-11 plan D14, OQ-3),
/// verbatim, for [`ANA_COLUMN_COMMENTS`]'s reason. `command_run` had no comment before.
const MOD11_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "command_run",
        "claimed_by",
        "the claiming host's owner id (MOD-11 OQ-3)",
    ),
    (
        "command_run",
        "heartbeat_at",
        "last beat of the claiming host; stale after 3 beats",
    ),
];

/// The twelve `COMMENT ON COLUMN` texts of `0016_auto_queue.sql` (MOD-12 plan D1, D2, D3, D4, D7),
/// verbatim and in migration order, for [`ANA_COLUMN_COMMENTS`]'s reason. `run` is among that
/// set's tables, so `run.batch_id`'s comment would otherwise read as an unlisted extra.
const MOD12_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "queue_batch",
        "id",
        "MOD-12 D1: client-minted UUIDv7; what run.batch_id references.",
    ),
    (
        "queue_batch",
        "box_id",
        "MOD-12 D2: the box whose queue this activation is; at most one open batch per box.",
    ),
    (
        "queue_batch",
        "opened_at",
        "MOD-12 D2: when the queue was resumed.",
    ),
    ("queue_batch", "opened_by", "MOD-12 D2: who resumed it."),
    (
        "queue_batch",
        "closed_at",
        "MOD-12 D2, D3: when the batch closed; NULL while the queue runs.",
    ),
    (
        "queue_batch",
        "closed_reason",
        "MOD-12 D2, D3: paused, or drained (no entry left and no live auto run); NULL while open.",
    ),
    (
        "queue_entry",
        "item_id",
        "MOD-12 D1: the queued item; queued on at most one box, and gone with the item.",
    ),
    (
        "queue_entry",
        "box_id",
        "MOD-12 D1: the box whose queue holds the item; the local box at queue time (R-ORCH-12).",
    ),
    (
        "queue_entry",
        "position",
        "MOD-12 D4: an explicit queue position (milestone 3 reorder); NULL sorts last.",
    ),
    (
        "queue_entry",
        "queued_at",
        "MOD-12 D1: when the item was queued.",
    ),
    ("queue_entry", "queued_by", "MOD-12 D1: who queued it."),
    (
        "run",
        "batch_id",
        "MOD-12 D7: the queue_batch an auto run was admitted under; NULL for manual and chat runs.",
    ),
];

/// The seven `COMMENT ON COLUMN` texts of `0019_stop_runs.sql` (MOD-125 plan D1, D3, D4),
/// verbatim and in migration order, for [`ANA_COLUMN_COMMENTS`]'s reason. `run.status` and
/// `run_step.status` had no comment before.
const MOD125_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "run",
        "status",
        "MOD-125 D1: stopped = halted by a workspace stop and resumable; live (not terminal), holds \
         no slot, still overlaps, no finished_at.",
    ),
    (
        "run_step",
        "status",
        "MOD-125 D1: stopped = interrupted by a workspace stop; resumes to running, or is \
         superseded by a fresh rerun.",
    ),
    (
        "run",
        "workspace_id",
        "MOD-125 D3: the workspace a graph run was started from; a workspace stop stops only \
         these. NULL for chat runs and for runs whose project was in no or several workspaces at \
         0019.",
    ),
    (
        "queue_entry",
        "workspace_id",
        "MOD-125 D3: the workspace the item was queued from; copied onto the run admit creates.",
    ),
    (
        "workspace_stop",
        "mode",
        "MOD-125 D4: graceful (cancel the turn, keep the session) or forced (kill now); a forced \
         stop is never downgraded by a later graceful one.",
    ),
    (
        "workspace_stop",
        "requested_by",
        "MOD-125 D4: who asked for the stop (the escalating user, after an escalation).",
    ),
    (
        "workspace_stop",
        "requested_at",
        "MOD-125 D4: the caller's clock at the request (the escalation's, after an escalation).",
    ),
];

/// The one `COMMENT ON TABLE` of `0019_stop_runs.sql` (MOD-125 plan D4), verbatim.
const MOD125_TABLE_COMMENT: (&str, &str) = (
    "workspace_stop",
    "MOD-125 D4: one row per stopped workspace; while it exists claim_run refuses and adopt_runs \
     settles abandoned runs of the workspace as stopped. Resume deletes it. Not mirrored.",
);

/// The ten `COMMENT ON COLUMN` texts of `0020_step_graph_v2.sql` (MOD-137 plan D2, D3, D5, D6,
/// D7), verbatim and in migration order, for [`ANA_COLUMN_COMMENTS`]'s reason.
/// `step_graph.project_id` had no comment before.
const MOD137_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "step_graph",
        "project_id",
        "MOD-137 D3: the owning project; NULL for a workspace graph or a library graph. At most \
         one of project_id and workspace_id is set (ck_step_graph_owner).",
    ),
    (
        "step_graph",
        "workspace_id",
        "MOD-137 D3: the owning workspace; NULL for a project graph or a library graph (neither \
         set). ON DELETE CASCADE.",
    ),
    (
        "step_graph",
        "revision",
        "MOD-137 D5: whole-graph compare-and-set token; every write to the graph, its phases, \
         candidates, parts or edges bumps it by one; replace_graph compares it.",
    ),
    (
        "step_graph_phase",
        "split",
        "MOD-137 D7: none, compete (fan_out > 1, rival candidates) or divide (planner, parts, \
         integrate; ANA-33 7.4); compete iff fan_out > 1.",
    ),
    (
        "step_graph_phase",
        "palette",
        "MOD-137 D7: a node a planner may instantiate but the walk never reaches on its own; has \
         no edges.",
    ),
    (
        "step_graph_phase",
        "plan_scope",
        "MOD-137 D7: what a planner node may plan: parts, successors or graph (ANA-33 7.5); NULL \
         off a planner.",
    ),
    (
        "step_graph_phase",
        "max_parts",
        "MOD-137 D7: the most parts a divide planner may propose; divide nodes only, like the six \
         planner_* and integrate_* columns.",
    ),
    (
        "step_graph_edge",
        "kind",
        "MOD-137 D6: next, if (carries predicate), asks_you, changes_requested or fails (both \
         carry loop_limit).",
    ),
    (
        "step_graph_edge",
        "predicate",
        "MOD-137 D6: the if edge's condition, NULL on every other kind; MOD-138 closes its shape \
         (ANA-33 7.3).",
    ),
    (
        "step_graph_edge",
        "loop_limit",
        "MOD-137 D2, D6: how often a loop edge may be taken (ANA-33 limit; LIMIT is reserved); \
         required on changes_requested and fails.",
    ),
];

/// The two `COMMENT ON TABLE` texts of `0020_step_graph_v2.sql` (MOD-137 plan D6, D8), verbatim.
const MOD137_TABLE_COMMENTS: &[(&str, &str)] = &[
    (
        "step_graph_edge",
        "MOD-137 D6: one link between two phases of one graph; replaced, never edited. Acyclicity \
         and reachability are the shared validator's (MOD-138), not CHECKs.",
    ),
    (
        "phase_part",
        "MOD-137 D8: a divide node's default parts (ANA-33 7.4, 7.6); written only by \
         replace_graph.",
    ),
];

/// The five `COMMENT ON COLUMN` texts of `0021_project_type.sql` (MOD-146 plan D1), verbatim and
/// in migration order, for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD146_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "project_type",
        "slug",
        "MOD-146 D1: the key project.type references; a letter, then up to 31 of a-z, 0-9 and \
         hyphens (chk_project_type_slug).",
    ),
    (
        "project_type",
        "coding",
        "MOD-146 D1: a software-like type (software alone among the built-ins); ANA-39 and MOD-128 \
         read it.",
    ),
    (
        "project_type",
        "selectable",
        "MOD-146 D1: false for workspace, which only scope rows take (MOD-147); a new-project picker \
         offers the rest.",
    ),
    (
        "project_type",
        "seed",
        "MOD-146 D1: the JSONB recipe of a user-defined type; NULL for a built-in, whose recipe code \
         holds (chk_project_type_seed).",
    ),
    (
        "project",
        "type",
        "MOD-146 D1: the project type slug, set at creation; every project before MOD-148 is \
         software.",
    ),
];

/// The one `COMMENT ON TABLE` of `0021_project_type.sql` (MOD-146 plan D1), verbatim.
const MOD146_TABLE_COMMENT: (&str, &str) = (
    "project_type",
    "MOD-146 D1 (ANA-35 7.4): the project type registry. A type seeds a project once, at \
     creation; editing or adding a type never re-seeds one. Six built-in rows; not mirrored.",
);

/// The five `COMMENT ON COLUMN` texts of `0022_memory.sql` (MOD-163 plan D1, D3, D4, D6),
/// verbatim and in migration order, for [`ANA_COLUMN_COMMENTS`]'s reason.
/// `0046_memory_freshness.sql` restates `memory_entry.state`, `memory_entry.confirmed_at` and
/// `memory_entry_revision.reason` (MOD-166 D1), so those three carry 0046's texts.
const MOD163_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "memory_entry",
        "state",
        "MOD-163 D4, MOD-166 D1: active and suspect are live, one per folded subject per \
         project; superseded and retired are closed. The freshness sweep sets suspect.",
    ),
    (
        "memory_entry",
        "version",
        "MOD-163 D3: the compare-and-set token; every write moves it by one and writes a revision.",
    ),
    (
        "memory_entry",
        "confirmed_at",
        "MOD-163 D3, MOD-166 D4: when the text was last written or confirmed; create, amend and \
         reconfirm set it, retire and supersede leave it.",
    ),
    (
        "memory_entry",
        "superseded_by",
        "MOD-163 D4, D6: the entry that replaced this one, set only on a superseded entry; NULL \
         again if that entry is deleted.",
    ),
    (
        "memory_entry_revision",
        "reason",
        "MOD-163 D1, MOD-166 D1: created, amended, retired, superseded, or a freshness reason, \
         the sweep's suspect_pin, suspect_requirement, suspect_usage and auto_retired among them \
         (no CHECK, as requirement_revision.reason).",
    ),
];

/// The `COMMENT ON COLUMN` texts of `0042_mcp_server.sql` (MOD-127 M2 D2, D4, D10), verbatim, for
/// [`ANA_COLUMN_COMMENTS`]'s reason. Its restatements of `toolbox_binding.kind` and
/// `run_step.trim_record` (record v 6) were restated again by `0044_command_env_preset.sql` and
/// left the list for [`MOD127_M3_COLUMN_COMMENTS`] (blueprint P-12).
const MOD127_M2_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "mcp_server",
        "name",
        "a-z start, then a-z, 0-9, _ or -, at most 32 bytes, never htui; the agent sees \
         mcp__<name>__<tool>; checked on write",
    ),
    (
        "mcp_server",
        "description",
        "the picker's one-liner; may be empty",
    ),
    (
        "mcp_server",
        "transport",
        "stdio (command, args, env) or http (url, headers)",
    ),
    (
        "mcp_server",
        "command",
        "the program to start; empty for http",
    ),
    (
        "mcp_server",
        "args",
        "the program's arguments; empty for http",
    ),
    (
        "mcp_server",
        "url",
        "the endpoint of an http server; NULL for stdio",
    ),
    (
        "mcp_server",
        "headers",
        "ordered [[name, {\"literal\": text} | {\"secret\": project-secret name}], ..]; a \
         literal under a name that looks secret is refused on write",
    ),
    (
        "mcp_server",
        "env",
        "ordered [[name, {\"literal\": text} | {\"secret\": project-secret name}], ..]; the \
         value of a secret is substituted only when a launch spec is built, never stored",
    ),
    (
        "mcp_server",
        "allow",
        "tool names, without the mcp__<name>__ prefix, pre-approved for the server; empty \
         leaves the existing policy to decide",
    ),
    ("mcp_server", "deny", "tool names removed from the agent"),
    (
        "mcp_server",
        "updated_at",
        "the compare-and-set token of an edit",
    ),
];

/// The one `COMMENT ON TABLE` of `0042_mcp_server.sql` (MOD-127 M2 D2), verbatim.
const MOD127_M2_TABLE_COMMENT: (&str, &str) = (
    "mcp_server",
    "MOD-127 M2 D2: an MCP server a step may be given beyond htui's own, attached by \
     toolbox_binding rows of kind mcp_server. One row, no versions. Not mirrored.",
);

/// The `COMMENT ON COLUMN` texts of `0044_command_env_preset.sql` (MOD-127 M3 D3, D4, D5, D10),
/// verbatim, for [`ANA_COLUMN_COMMENTS`]'s reason. It restates `toolbox_binding.kind` and
/// `run_step.trim_record` (record v 7); the `0042_mcp_server.sql` texts of both left
/// [`MOD127_M2_COLUMN_COMMENTS`] with it.
const MOD127_M3_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "command",
        "name",
        "1-64 of a-z, 0-9 and single inner hyphens (the skill rule); the prompt names it \
         /<name>; checked on write",
    ),
    (
        "command",
        "description",
        "the picker's one-liner; may be empty",
    ),
    (
        "command",
        "body",
        "the instruction, inlined whole into the prompt and never trimmed; not blank, at most 32 \
         KiB, checked on write",
    ),
    (
        "command",
        "updated_at",
        "the compare-and-set token of an edit",
    ),
    (
        "env_preset",
        "name",
        "a-z start, then a-z, 0-9, _ or -, at most 32 bytes; checked on write",
    ),
    (
        "env_preset",
        "description",
        "the picker's one-liner; may be empty",
    ),
    (
        "env_preset",
        "entries",
        "ordered [[name, {\"literal\": text} | {\"secret\": project-secret name}], ..], at least \
         one; a literal under a name that looks secret is refused on write, and the value of a \
         secret is substituted only when a launch spec is built, never stored",
    ),
    (
        "env_preset",
        "updated_at",
        "the compare-and-set token of an edit",
    ),
    (
        "toolbox_binding",
        "kind",
        "the entry kind: skill, mcp_server, command or env_preset; a row of any kind but skill \
         has no pin, no globs and is always or off",
    ),
    (
        "run_step",
        "trim_record",
        "ANA-5 5.1 as amended by MOD-9 D42 and D118, MOD-33, MOD-163 and MOD-127: {v, template, \
         budget, budget_source, reserve, target, estimator, estimated_before, estimated_after, \
         sections[], skill_choices[], undigested[], excerpts, notes}, plus memory when a phase \
         step's run froze project memory (v 5), mcp_choices[] when the step's frozen toolbox \
         bound an MCP server (v 6), and command_choices[] and env_choices[] when it bound a \
         command or an env preset, v 7. memory is {shown[], total}: shown[] is each memory entry \
         that reached the prompt after trimming, as {id, version} in render order, empty when \
         the cap or the trim left none, and total is how many active entries the project had \
         when the run started. mcp_choices[] is every server the frozen toolbox bound, ordered \
         by server name bytes, each {server, name, level, activation, active, outcome} with \
         outcome rendered, or {skipped: off | agent_unsupported | transport_unsupported | \
         reserved_name | {secret_missing: <name of the project secret>}}; names only, never a \
         value. command_choices[] is every command the frozen toolbox bound, ordered by command \
         name bytes, each {command, name, level, activation, active, outcome} with outcome \
         rendered, or {skipped: off | not_placed}. env_choices[] is every env preset the frozen \
         toolbox bound, in the order applied (level ascending, then name bytes), each {preset, \
         name, level, activation, active, outcome, keys[]} with outcome applied, or {skipped: \
         off | {secret_missing: <name of the project secret>}}, and keys[] each {key, from, \
         replaced_by}: from is literal or {secret: <name>}, replaced_by the name of the later \
         preset that set the key, or null; names only, never a value. undigested[] names every \
         span rendered into the prompt but excluded from prompt_digest: box.hostname, or empty. \
         skill_choices[] is every candidate skill, ordered by position then name, each {skill, \
         name, version, level, activation, active, reason} with reason always, matched, \
         no_match, off, no_path, missing_version or not_placed (ANA-22 6 item 8); a matched \
         choice adds path, <repo>:<path>, the first matching file in repo then path byte order. \
         A v 6 record, written before 0043, has no command_choices or env_choices; a v 5 record, \
         written before 0042, has no mcp_choices; a v 4 record, written before 0026, has no \
         memory and its prompt carried none; a v 3 record, written before 0010, has no \
         undigested and digested the hostname; a v 2 record, written before 0008, has no matched \
         or no_match; a v 1 record, written before 0007, has no skill_choices. Canonical; the \
         prompt payload sections[] array is its abridged projection. Written at stage 3 by \
         set_step_prompt, before the session starts.",
    ),
];

/// The two `COMMENT ON TABLE` texts of `0044_command_env_preset.sql` (MOD-127 M3 D3, D4), verbatim.
const MOD127_M3_TABLE_COMMENTS: &[(&str, &str)] = &[
    (
        "command",
        "MOD-127 M3 D3: a named instruction a step's prompt inlines, attached by toolbox_binding \
         rows of kind command. One row, no versions. Not mirrored.",
    ),
    (
        "env_preset",
        "MOD-127 M3 D4: a named set of environment entries a step's agent is started with, \
         attached by toolbox_binding rows of kind env_preset. One row, no versions. Not \
         mirrored.",
    ),
];

/// The two `COMMENT ON TABLE` texts of `0022_memory.sql` (MOD-163 plan D1), verbatim.
/// `0033_memory_capture.sql` restates `memory_entry`'s (MOD-164 D1), so that entry carries 0033's.
const MOD163_TABLE_COMMENTS: [(&str, &str); 2] = [
    (
        "memory_entry",
        "MOD-163 D1, MOD-164 D1: project memory entries (R-ENT-13), written by a person or by a \
         run's capture step (source). Not mirrored (MOD-163 D7).",
    ),
    (
        "memory_entry_revision",
        "MOD-163 D1: append-only history of memory_entry, one row per version.",
    ),
];

/// The `COMMENT ON TABLE` text of `0061_memory_neighbours.sql` (MOD-167 M2 S1), verbatim.
const MOD167_TABLE_COMMENTS: [(&str, &str); 1] = [(
    "memory_neighbour_check",
    "MOD-167 M2 S1: the near-duplicate check of a memory entry, one row per (entry, version, \
     collection), written by the indexer of the collection's lease holder. Candidates for a \
     person to judge, by raw cosine; nothing acts on them (R-STO-8). Not mirrored (D5).",
)];

/// The one `COMMENT ON COLUMN` text of `0064_coordinator_checklist_turns.sql` (MOD-136 M3 S1), verbatim,
/// for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD136_M3_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[(
    "run",
    "checklist_of",
    "MOD-136 M3 D2: the graph run a coordinator turn is the close-out checklist of; NULL for every \
     other run, a turn a message opened included.",
)];

/// The one `COMMENT ON COLUMN` text of `0065_coordinator_relays.sql` (MOD-136 M4 S1), verbatim,
/// for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD136_M4_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[(
    "run",
    "relayed_from",
    "MOD-136 M4 D8: the workspace coordinator's turn that relayed this turn's message; NULL for \
     every other run, and for a relayed turn whose origin was deleted.",
)];

/// The two `COMMENT ON COLUMN` texts of `0061_memory_neighbours.sql` (MOD-167 M2 S1, S2),
/// verbatim, for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD167_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "memory_neighbour_check",
        "embedder",
        "MOD-167 M2 S2: the EmbedderIdentity of the model the collection held when the check was \
         made, as serde_json writes it; a check counts as done only for that exact value.",
    ),
    (
        "memory_neighbour_check",
        "neighbours",
        "MOD-167 M2 S1: a JSON array of {\"entry\": uuid, \"cosine\": number}, highest cosine \
         first, never floored; candidates for a person to judge, nothing acts on them (R-STO-8).",
    ),
];

/// The eleven `COMMENT ON COLUMN` texts `0033_memory_capture.sql` adds to `memory_entry`
/// (MOD-164 plan D1), verbatim and in migration order, for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD164_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "memory_entry",
        "source",
        "MOD-164 D1: who wrote the entry, person or run (a run's capture step). A person's entry \
         carries no run provenance and no evidence (chk_memory_entry_person_has_no_run).",
    ),
    (
        "memory_entry",
        "run_id",
        "MOD-164 D1: the run whose capture step wrote the entry; NULL on a person's entry, and \
         NULL again if that run is deleted.",
    ),
    (
        "memory_entry",
        "step_id",
        "MOD-164 D1: the capture step that wrote the entry; NULL on a person's entry, and NULL \
         again if that step is deleted. The write cap counts entries per step.",
    ),
    (
        "memory_entry",
        "item_id",
        "MOD-164 D1: the item the writing run worked on; NULL on a person's entry, and NULL again \
         if that item is deleted.",
    ),
    (
        "memory_entry",
        "agent_id",
        "MOD-164 D1: the agent that ran the capture step; NULL on a person's entry, and NULL \
         again if that agent is deleted.",
    ),
    (
        "memory_entry",
        "model",
        "MOD-164 D1: the model the capture step ran on, as the step row records it; NULL on a \
         person's entry.",
    ),
    (
        "memory_entry",
        "commit_hash",
        "MOD-164 D1: the newest commit the writing run landed, stamped by htui, never by the \
         model; NULL on a person's entry or when the run landed none.",
    ),
    (
        "memory_entry",
        "evidence",
        "MOD-164 D1: {citations: [{step_id, quote}]}, the verbatim quotes from the run's steps the \
         entry rests on; NULL on a person's entry.",
    ),
    (
        "memory_entry",
        "shown_steps",
        "MOD-164 D5: how many finished steps' prompts showed the entry, counted once when the run \
         finishes.",
    ),
    (
        "memory_entry",
        "shown_done",
        "MOD-164 D5: how many of the steps counted in shown_steps ended done.",
    ),
    (
        "memory_entry",
        "shown_failed",
        "MOD-164 D5: how many of the steps counted in shown_steps ended failed.",
    ),
];

/// The twelve `COMMENT ON COLUMN` texts `0046_memory_freshness.sql` adds (MOD-166 plan D1, D3,
/// D7, Q1): `memory_entry_revision.author_id` and the eleven new `memory_entry` columns, verbatim
/// and in migration order, for [`ANA_COLUMN_COMMENTS`]'s reason. Its three restatements are in
/// [`MOD163_COLUMN_COMMENTS`].
const MOD166_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "memory_entry_revision",
        "author_id",
        "MOD-166 Q1, M2 D4: the person who wrote the revision; NULL only on a revision the \
         freshness sweep or a re-validation turn wrote (suspect_pin, suspect_requirement, \
         suspect_usage, auto_retired, revalidated, revalidation_retired, revalidation_declined).",
    ),
    (
        "memory_entry",
        "trusted",
        "MOD-166 D1: a person marked the entry trusted; usage never makes it suspect.",
    ),
    (
        "memory_entry",
        "person_touched",
        "MOD-166 D3: a person amended a run's entry, or re-confirmed or trusted any entry, so a \
         capture never supersedes it and the sweep never auto-retires it.",
    ),
    (
        "memory_entry",
        "suspect_reason",
        "MOD-166 D1: why the entry was last doubted, pin, requirement or usage; set with \
         suspect_since, and kept on a closed entry for audit.",
    ),
    (
        "memory_entry",
        "suspect_since",
        "MOD-166 D1: when the entry was last doubted; set on a suspect entry, NULL on an active \
         one.",
    ),
    (
        "memory_entry",
        "pin_repo_id",
        "MOD-166 D1: the repo the pin's commit and paths are in; NULL again if that repo is \
         deleted, which reads as a stale pin.",
    ),
    (
        "memory_entry",
        "pin_commit",
        "MOD-166 D1: the commit the entry was true at; set with pin_paths, NULL when unpinned.",
    ),
    (
        "memory_entry",
        "pin_paths",
        "MOD-166 D1: 1 to 5 repo-relative paths the entry rests on; set with pin_commit.",
    ),
    (
        "memory_entry",
        "pin_box_id",
        "MOD-166 D7: the box that pinned the entry, the only box on which a pinned commit missing \
         from the clone reads as stale; NULL again if that box is deleted.",
    ),
    (
        "memory_entry",
        "requirement_stamps",
        "MOD-166 D1: at most 5 [{requirement_id, key, version}], the requirements the entry rests \
         on as they stood when it was written or confirmed.",
    ),
    (
        "memory_entry",
        "baseline_shown",
        "MOD-166 D1: shown_steps at the last amend or re-confirm, or at 0046's deploy; the usage \
         trigger counts from it.",
    ),
    (
        "memory_entry",
        "baseline_failed",
        "MOD-166 D1: shown_failed at the last amend or re-confirm, or at 0046's deploy; the \
         usage trigger counts from it.",
    ),
];

/// The ten `COMMENT ON COLUMN` texts of `0029_divided_fanout.sql` (MOD-139 plan D1), verbatim and
/// in migration order, for [`ANA_COLUMN_COMMENTS`]'s reason. `0033_memory_capture.sql` restates
/// `run_step.node_key` to name `capture` (MOD-164 D1), so that entry carries 0033's text.
const MOD139_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "run_step",
        "role",
        "MOD-139 D1 (ANA-33 7.4, 7.11): what the step is. step on every row written before 0029 \
         and on every compete candidate; planner, part and integrate rows belong to a divided \
         node; stage rows are htui's own pick, prepare and collect. Written once.",
    ),
    (
        "run_step",
        "parent_step_id",
        "MOD-139 D1 (ANA-33 7.4): the step this one was spawned under, a part's planner step, \
         always a step of the same run (the foreign key is (run_id, parent_step_id)); NULL on \
         every other row today. Written once.",
    ),
    (
        "run_step",
        "node_key",
        "MOD-139 D1 (ANA-33 7.4, 7.11), MOD-164 D3: a part's <divided>/<part_key>, or a stage's \
         capture, pick, prepare or collect; NULL on a node of the frozen snapshot, which position \
         names. Written once.",
    ),
    (
        "run_plan",
        "revision",
        "MOD-139 D1: 0 for default parts the engine admits itself, then one per planner \
         submission; unique per run.",
    ),
    (
        "run_plan",
        "planner_step_id",
        "MOD-139 D1: the step of the same run whose planner produced this revision; the foreign \
         key is (run_id, planner_step_id), and insert_run_plan refuses a step of another run \
         first.",
    ),
    (
        "run_plan",
        "status",
        "MOD-139 D1: proposed when inserted; admitted, refused or abandoned once decided. Only \
         an admitted revision's parts run.",
    ),
    (
        "run_plan",
        "base_position",
        "MOD-139 D1 (ANA-33 7.2): the run_step.position of this revision's first planned node; \
         the i-th takes base_position + i, after every frozen node and every earlier revision.",
    ),
    (
        "run_plan",
        "base_refs",
        "MOD-139 D1 (ANA-33 7.4): the primary HEAD per repo at admission, which every part and \
         the integrate step branch from. NULL until admitted; an admitted revision has it.",
    ),
    (
        "run_plan",
        "digest",
        "MOD-139 D1 (ANA-33 7.2): sha256 over the canonical body; resume recomputes it to check \
         an admitted plan.",
    ),
    (
        "run_plan",
        "updated_at",
        "MOD-139 D1: an addition to ANA-33 7.2's columns. Moves with status (set_updated_at) \
         and is the mirror's cursor.",
    ),
];

/// The one `COMMENT ON TABLE` of `0029_divided_fanout.sql` (MOD-139 plan D1), verbatim.
const MOD139_TABLE_COMMENT: (&str, &str) = (
    "run_plan",
    "MOD-139 D1 (ANA-33 7.2): one revision of a run's plan, append-only in revisions. Inserted \
     as proposed; admission sets status and base_refs and writes the part rows in one \
     transaction (MOD-139 M2). Mirrored.",
);

/// The `COMMENT ON COLUMN` text `0053_target_image_digest.sql` adds (MOD-44 M1 P12), verbatim,
/// for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD44_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[(
    "target",
    "image_digest",
    "MOD-44 M1 (P12): the id (sha256: and 64 lowercase hex) of the image the last good probe \
     through this target ran in. A failed probe keeps it; NULL until the first good probe, and \
     always on the local target.",
)];

/// The `COMMENT ON COLUMN` text `0057_target_probed_by.sql` adds (MOD-131 M1 P9), verbatim, for
/// [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD131_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[(
    "target",
    "probed_by_box_id",
    "MOD-131 M1 (P9): the box that ran the last probe through this target, good or failed. NULL \
     until the first probe; never set without probed_at.",
)];

/// The `COMMENT ON COLUMN` texts `0060_repo_kinds.sql` adds (MOD-145 P1, P8, P9; MOD-106), verbatim,
/// for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD145_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "repo",
        "vcs",
        "MOD-145 (P1): git or folder. A folder has no remote and no branch and integrates locally \
         only (chk_repo_git_fields). Never changes: a kind change is archive and register again.",
    ),
    (
        "repo",
        "archived_at",
        "MOD-106 (P1): when the repo was archived; NULL is live. An archived repo is never primary \
         (chk_repo_archived_not_primary), frees its name (uq_repo_live_name) and keeps its history.",
    ),
    (
        "step_graph_phase",
        "needs_repo",
        "MOD-145 (P9): the phase refuses to resolve in a project with no live repo. 0060 set it on \
         reproduce, implement, fix and review of software projects' own graphs.",
    ),
    (
        "run_step_tree",
        "files_changed",
        "MOD-145 (P8): the paths a folder copy wrote back to its source; NULL until the copy-back, \
         and on every other row.",
    ),
];

/// The `COMMENT ON COLUMN` texts `0052_subgraph_nodes.sql` adds (MOD-143 S4, S6), verbatim, for
/// [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD143_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "run",
        "parent_run_id",
        "MOD-143 S4: the run whose subgraph step this child run runs under; set with \
         parent_step_id.",
    ),
    (
        "run",
        "parent_step_id",
        "MOD-143 S4: the subgraph step of parent_run_id this child run runs under; SET NULL with \
         its step.",
    ),
    (
        "step_graph_phase",
        "subgraph_graph_id",
        "MOD-143 S6: the graph a subgraph node runs for each child item; null on every other node.",
    ),
    (
        "step_graph_phase",
        "subgraph_source",
        "MOD-143 S6: where a subgraph node finds its child items: children (the item's children) \
         or planner (stored, not yet runnable, MOD-140).",
    ),
];

/// The `COMMENT ON COLUMN` text `0051_memory_revalidation.sql` adds (MOD-166 M2 D3), verbatim, for
/// [`ANA_COLUMN_COMMENTS`]'s reason. Its restatement of `memory_entry_revision.author_id` is in
/// [`MOD166_COLUMN_COMMENTS`].
const MOD166_M2_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[(
    "memory_entry",
    "suspect_note",
    "MOD-166 M2 D3: why a re-validation turn declined to act on this suspect entry, 1 to 300 \
     characters; NULL on every other entry. A noted entry is not offered to the next turn; any \
     other revise clears the note.",
)];

/// The `COMMENT ON COLUMN` texts of `0049_liveness_evidence.sql` (MOD-43 M3 P2, P3), verbatim
/// and in migration order, for [`ANA_COLUMN_COMMENTS`]'s reason.
const MOD43_M3_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "session_event",
        "stored_at",
        "MOD-43 M3 (P2): when the row reached the server, on its clock (clock_timestamp() at the \
         insert). NULL on every row stored before 0049: no stored event. The Runs pane reads a \
         step's newest stamp as its last sign of work.",
    ),
    (
        "box",
        "executor_seen_at",
        "MOD-43 M3 (P3): last beat by the process that is this box's executor \
         (settings.executor, missing = tui), on the server's clock. NULL = never seen. The Runs \
         pane reads it to tell a queued run waiting for a live executor from one with no worker.",
    ),
];

/// The `COMMENT ON COLUMN` texts of `0040_execution_targets.sql` (MOD-130 M1), verbatim and in
/// migration order, for [`ANA_COLUMN_COMMENTS`]'s reason. `box.os_family` carries none.
const MOD130_COLUMN_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "target",
        "kind",
        "MOD-130 M1 (D1): local, docker, ssh, ssh_docker or enrolled. All five are stored; a \
         kind this build cannot run derives the status planned.",
    ),
    (
        "target",
        "locator",
        "MOD-130 M1 (ANA-42 7.1): a JSON object of names and addresses only, never values: \
         an ssh Host and user, a docker context, an image, a run root. The store refuses a \
         key or a URL that looks like a secret.",
    ),
    (
        "target",
        "box_id",
        "MOD-130 M1 (D2, P4), MOD-43 M1 (D1, P1): the box the target runs on once bound; \
         NULL on a target not yet bound and on the seeded local target, which means the box \
         that starts the run. A local row bound to a machine is that machine's worktree, driven \
         by its own executor; one per machine (uq_target_local_box).",
    ),
    (
        "target",
        "probe_error",
        "MOD-130 M1 (D4): why the last probe through this target failed; NULL after a good \
         one. Set, the status is unreachable.",
    ),
    (
        "target",
        "retired_at",
        "MOD-130 M1 (D14): when the target was retired. A retired target is hidden from \
         pickers and keeps its history; never set on the local target.",
    ),
    (
        "box",
        "kind",
        "MOD-130 M1 (D12): machine, or container, a child of a machine (parent_box_id). Only \
         a container may hold a NULL os_family, until its first probe (D13).",
    ),
    (
        "box",
        "parent_box_id",
        "MOD-130 M1 (D12): the machine a container box runs on; NULL exactly on a machine.",
    ),
    (
        "project",
        "target_id",
        "MOD-130 M1 (D3): the project's target; NULL = inherit; on a scope row, the \
         workspace level (D5).",
    ),
    (
        "step_graph",
        "target_id",
        "MOD-130 M1 (D3, D11): the workflow's target; NULL = inherit. Setting it bumps \
         revision.",
    ),
    (
        "item",
        "target_id",
        "MOD-130 M1 (D3, D11): the item's target, a spec field under version; NULL = \
         inherit.",
    ),
    (
        "run",
        "target_id",
        "MOD-130 M1 (D7): the target the run resolved at its start; NULL on a run started \
         before targets. Set with target_source.",
    ),
    (
        "run",
        "target_source",
        "MOD-130 M1 (D7), MOD-43 M1 (P3): the level that named run.target_id: item, \
         workflow, project, workspace, settings or default (no level and no Settings default: \
         the local target), or picked (the person chose the box for this run).",
    ),
];

/// The one `COMMENT ON TABLE` of `0040_execution_targets.sql` (MOD-130 M1), verbatim.
const MOD130_TABLE_COMMENT: (&str, &str) = (
    "target",
    "MOD-130 M1 (ANA-42 7.1): where a run executes, a record that points at a box. Kind, \
     locator and, once bound, box; the status is derived at read time and never stored (D4). \
     One local row is seeded and built in (D2). Retired, never deleted while anything names \
     it (D14). Mirrored.",
);

/// MOD-11 plan D14 (OQ-3): `0015_command_queue.sql` gives `command_run` its two liveness columns,
/// both nullable (every row written before the migration, and every verify row, has neither) and
/// both commented.
#[tokio::test]
async fn the_command_run_liveness_columns_exist() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, is_nullable::text \
         FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'command_run' \
           AND column_name IN ('claimed_by', 'heartbeat_at') \
         ORDER BY column_name",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read command_run's columns");
    assert_eq!(
        columns,
        vec![
            ("claimed_by".to_owned(), "uuid".to_owned(), "YES".to_owned()),
            (
                "heartbeat_at".to_owned(),
                "timestamp with time zone".to_owned(),
                "YES".to_owned()
            ),
        ],
        "0014 adds claimed_by UUID and heartbeat_at TIMESTAMPTZ, both nullable"
    );
    for (table, column, expected) in MOD11_COLUMN_COMMENTS {
        let actual: Option<String> = sqlx::query_scalar(
            "SELECT pg_catalog.col_description(c.oid, a.attnum) \
             FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid \
             WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' \
               AND c.relname = $1 AND a.attname = $2",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&db.pool)
        .await
        .unwrap_or_else(|err| panic!("read col_description for {table}.{column}: {err}"));
        assert_eq!(
            actual.as_deref(),
            Some(*expected),
            "{table}.{column}'s comment is 0014's text byte for byte"
        );
    }

    db.drop_db().await;
}

/// MOD-70 plan D1 (blueprint §2.6, §4.3): `0017_follow_up.sql` splits `run_command`'s pending
/// index in two (one pending cancel per run, one pending follow-up per step), gives the table its
/// `run_step_id` and `text` columns, and adds `follow_up_window`. Review M-1: an index stands
/// behind each foreign key it adds (`run_command.run_step_id`, partial on `run_step_id IS NOT
/// NULL`, which the cascade's strict `=` lookup implies; `follow_up_window.run_id`) and behind
/// `run_command.run_id`, which `relay_view` reads per run. The step's status CHECK is untouched (PRD metric "No new step state"): its definition is the one
/// `0015_command_queue.sql` left, byte for byte, plus the one state MOD-125's `0019_stop_runs.sql`
/// adds (`stopped`, after `awaiting_approval`).
#[tokio::test]
async fn migration_0016_reshapes_run_command_and_adds_the_follow_up_window() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let indexes: BTreeSet<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = 'public' \
         AND tablename IN ('run_command', 'follow_up_window')",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read pg_indexes")
    .into_iter()
    .collect();
    for name in [
        "uq_run_command_pending_cancel",
        "uq_run_command_pending_follow_up",
        "idx_run_command_step",
        "idx_run_command_run",
        "idx_follow_up_window_run",
    ] {
        assert!(
            indexes.contains(name),
            "0016 creates `{name}`, got {indexes:?}"
        );
    }
    for gone in ["uq_run_command_pending", "idx_follow_up_window_open"] {
        assert!(
            !indexes.contains(gone),
            "0016 leaves no `{gone}` (0011's pending index is dropped; the window's run index is \
             plain), got {indexes:?}"
        );
    }
    // MOD-70 review M-1: every foreign key 0016 adds has an index behind its cascade, and
    // `relay_view`'s per-run read of follow-ups has one on `run_command.run_id`. The step's is
    // partial (`run_step_id IS NOT NULL`): the cascade's `run_step_id = $1` implies it, so the
    // planner can use it; the other two are plain.
    for (name, definition) in [
        (
            "idx_run_command_step",
            "CREATE INDEX idx_run_command_step ON public.run_command USING btree (run_step_id) \
             WHERE (run_step_id IS NOT NULL)",
        ),
        (
            "idx_run_command_run",
            "CREATE INDEX idx_run_command_run ON public.run_command USING btree (run_id)",
        ),
        (
            "idx_follow_up_window_run",
            "CREATE INDEX idx_follow_up_window_run ON public.follow_up_window USING btree (run_id)",
        ),
    ] {
        let actual: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(name)
        .fetch_one(&db.pool)
        .await
        .unwrap_or_else(|err| panic!("read `{name}`'s definition: {err}"));
        assert_eq!(actual, definition, "0016's `{name}`");
    }

    let columns = |table: &'static str| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_as::<_, (String, String, String)>(
                "SELECT column_name::text, data_type::text, is_nullable::text \
                 FROM information_schema.columns \
                 WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position",
            )
            .bind(table)
            .fetch_all(&pool)
            .await
            .unwrap_or_else(|err| panic!("read {table}'s columns: {err}"))
        }
    };
    let owned = |rows: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
        rows.iter()
            .map(|(a, b, c)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned()))
            .collect()
    };
    let command = columns("run_command").await;
    assert_eq!(
        command[command.len() - 2..],
        owned(&[("run_step_id", "uuid", "YES"), ("text", "text", "YES")])[..],
        "0016 appends run_step_id UUID and text TEXT to run_command, both nullable"
    );
    assert_eq!(
        columns("follow_up_window").await,
        owned(&[
            ("run_step_id", "uuid", "NO"),
            ("run_id", "uuid", "NO"),
            ("session", "uuid", "NO"),
            ("owner", "uuid", "NO"),
            ("opened_at", "timestamp with time zone", "NO"),
            ("closed_at", "timestamp with time zone", "YES"),
        ]),
        "follow_up_window has its six columns (MOD-70 D1, blueprint B-4's owner)"
    );

    let status: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
          WHERE conrelid = 'run_step'::regclass AND conname = 'run_step_status_check'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("read run_step's status CHECK");
    assert_eq!(
        status,
        "CHECK ((status = ANY (ARRAY['pending'::text, 'running'::text, \
         'awaiting_approval'::text, 'stopped'::text, 'done'::text, 'failed'::text, \
         'cancelled'::text, 'superseded'::text])))",
        "no new step state from MOD-70: run_step's status CHECK is 0015's, byte for byte, plus \
         MOD-125's `stopped` (0019)"
    );

    db.drop_db().await;
}

/// MOD-26 milestone 2 D15 (M1 review N5): `0013_persona_phase_index.sql` indexes
/// `step_graph_phase.persona_id`, the lookup `delete_persona`'s guard and the `ON DELETE RESTRICT`
/// check both make. `pg_indexes` prints the definition Postgres normalised.
#[tokio::test]
async fn the_persona_phase_index_exists() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let definition: Option<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' \
         AND indexname = 'idx_step_graph_phase_persona'",
    )
    .fetch_optional(&db.pool)
    .await
    .expect("read pg_indexes");
    assert_eq!(
        definition.as_deref(),
        Some(
            "CREATE INDEX idx_step_graph_phase_persona ON public.step_graph_phase USING btree \
             (persona_id)"
        ),
        "0013 indexes step_graph_phase.persona_id"
    );

    db.drop_db().await;
}

/// MOD-125 M4 plan D9: `0037_stopped_run_index.sql` indexes the stopped runs by the box that ran
/// them, the column and predicate of `pending_resumes`, which every box reads at each command
/// poll. `pg_indexes` prints the definition Postgres normalised.
#[tokio::test]
async fn the_stopped_run_index_exists() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let definition: Option<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' \
         AND indexname = 'idx_run_stopped_box'",
    )
    .fetch_optional(&db.pool)
    .await
    .expect("read pg_indexes");
    assert_eq!(
        definition.as_deref(),
        Some(
            "CREATE INDEX idx_run_stopped_box ON public.run USING btree (executing_box_id) \
             WHERE (status = 'stopped'::text)"
        ),
        "0037 indexes run.executing_box_id over the stopped runs only"
    );

    db.drop_db().await;
}

/// The one `COMMENT ON TABLE` of `0003_orchestration.sql` (ANA-2 §9), verbatim. Kept beside
/// [`ANA_COLUMN_COMMENTS`] rather than in it: `col_description` cannot read it, because a table
/// comment is `objsubid = 0`.
const ANA_TABLE_COMMENT: (&str, &str) = (
    "run_step_tree",
    "R-ORCH-8 isolation, per repo; ANA-2 §4.6. A dirty local or shared_serialized tree is never \
     reset by the recovery sweep (ANA-2 §4.9).",
);

#[tokio::test]
async fn the_ana_column_comments_are_present_and_verbatim() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    for (table, column, expected) in ANA_COLUMN_COMMENTS
        .iter()
        .chain(MOD7_COLUMN_COMMENTS)
        .chain(MOD9_COLUMN_COMMENTS)
        .chain(MOD23_COLUMN_COMMENTS)
        .chain(MOD33_COLUMN_COMMENTS)
        .chain(MOD26_COLUMN_COMMENTS)
        .chain(MOD11_COLUMN_COMMENTS)
        .chain(MOD12_COLUMN_COMMENTS)
        .chain(MOD125_COLUMN_COMMENTS)
        .chain(MOD137_COLUMN_COMMENTS)
        .chain(MOD146_COLUMN_COMMENTS)
        .chain(MOD163_COLUMN_COMMENTS)
        .chain(MOD127_M2_COLUMN_COMMENTS)
        .chain(MOD127_M3_COLUMN_COMMENTS)
        .chain(MOD139_COLUMN_COMMENTS)
        .chain(MOD164_COLUMN_COMMENTS)
        .chain(MOD166_COLUMN_COMMENTS)
        .chain(MOD166_M2_COLUMN_COMMENTS)
        .chain(MOD130_COLUMN_COMMENTS)
        .chain(MOD127_COLUMN_COMMENTS)
        .chain(MOD43_M3_COLUMN_COMMENTS)
        .chain(MOD143_COLUMN_COMMENTS)
        .chain(MOD44_COLUMN_COMMENTS)
        .chain(MOD131_COLUMN_COMMENTS)
        .chain(MOD145_COLUMN_COMMENTS)
        .chain(MOD167_COLUMN_COMMENTS)
        .chain(MOD136_M3_COLUMN_COMMENTS)
        .chain(MOD136_M4_COLUMN_COMMENTS)
    {
        let actual: Option<String> = sqlx::query_scalar(
            "SELECT pg_catalog.col_description(c.oid, a.attnum) \
             FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid \
             WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' \
               AND c.relname = $1 AND a.attname = $2",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&db.pool)
        .await
        .unwrap_or_else(|err| panic!("read col_description for {table}.{column}: {err}"));

        assert_eq!(
            actual.as_deref(),
            Some(*expected),
            "{table}.{column}'s comment is the ANA (or MOD-7, MOD-9, MOD-23, MOD-33, MOD-26, \
             MOD-11, MOD-12, MOD-125, MOD-137, MOD-146, MOD-163, MOD-163 M2, MOD-139, MOD-164, \
             MOD-166, MOD-130, MOD-127, MOD-127 M2, MOD-127 M3, MOD-43 M3, MOD-143 or MOD-167 M2) \
             text byte for byte"
        );
    }

    // The table comments, which `col_description` above cannot see: a table's own comment is
    // `objsubid = 0` on the class, not on any attribute.
    for (table, expected) in [
        ANA_TABLE_COMMENT,
        MOD125_TABLE_COMMENT,
        MOD146_TABLE_COMMENT,
        MOD139_TABLE_COMMENT,
        MOD130_TABLE_COMMENT,
        MOD127_TABLE_COMMENT,
        MOD127_M2_TABLE_COMMENT,
    ]
    .into_iter()
    .chain(MOD137_TABLE_COMMENTS.iter().copied())
    .chain(MOD163_TABLE_COMMENTS)
    .chain(MOD167_TABLE_COMMENTS)
    .chain(MOD127_M3_TABLE_COMMENTS.iter().copied())
    {
        let actual: Option<String> = sqlx::query_scalar(
            "SELECT pg_catalog.obj_description(c.oid, 'pg_class') FROM pg_class c \
             WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' AND c.relname = $1",
        )
        .bind(table)
        .fetch_one(&db.pool)
        .await
        .unwrap_or_else(|err| panic!("read obj_description for {table}: {err}"));
        assert_eq!(
            actual.as_deref(),
            Some(expected),
            "{table}'s table comment is the ANA-2 §9 (or MOD-125, MOD-137, MOD-146, MOD-163, MOD-139, \
             MOD-164 or MOD-167 M2) text byte for byte"
        );
    }

    // And nothing else in those tables carries one, so a reader of `\d+` sees exactly the
    // contracts the three ANAs, MOD-7, ANA-22, MOD-23, MOD-33, MOD-26, MOD-11, MOD-12, MOD-125 and
    // MOD-137, MOD-146, MOD-163, MOD-163 M2, MOD-139 and MOD-164 wrote and no half-finished extra
    // one.
    let commented: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname::text, a.attname::text FROM pg_class c \
         JOIN pg_attribute a ON a.attrelid = c.oid \
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' \
           AND c.relname = ANY($1) AND a.attnum > 0 \
           AND pg_catalog.col_description(c.oid, a.attnum) IS NOT NULL \
         ORDER BY 1, 2",
    )
    .bind(
        ANA_COLUMN_COMMENTS
            .iter()
            .chain(MOD7_COLUMN_COMMENTS)
            .chain(MOD9_COLUMN_COMMENTS)
            .chain(MOD23_COLUMN_COMMENTS)
            .chain(MOD33_COLUMN_COMMENTS)
            .chain(MOD26_COLUMN_COMMENTS)
            .chain(MOD11_COLUMN_COMMENTS)
            .chain(MOD12_COLUMN_COMMENTS)
            .chain(MOD125_COLUMN_COMMENTS)
            .chain(MOD137_COLUMN_COMMENTS)
            .chain(MOD146_COLUMN_COMMENTS)
            .chain(MOD163_COLUMN_COMMENTS)
            .chain(MOD127_M2_COLUMN_COMMENTS)
            .chain(MOD127_M3_COLUMN_COMMENTS)
            .chain(MOD139_COLUMN_COMMENTS)
            .chain(MOD164_COLUMN_COMMENTS)
            .chain(MOD166_COLUMN_COMMENTS)
            .chain(MOD166_M2_COLUMN_COMMENTS)
            .chain(MOD130_COLUMN_COMMENTS)
            .chain(MOD127_COLUMN_COMMENTS)
            .chain(MOD43_M3_COLUMN_COMMENTS)
            .chain(MOD143_COLUMN_COMMENTS)
            .chain(MOD44_COLUMN_COMMENTS)
            .chain(MOD131_COLUMN_COMMENTS)
            .chain(MOD145_COLUMN_COMMENTS)
            .chain(MOD167_COLUMN_COMMENTS)
            .chain(MOD136_M3_COLUMN_COMMENTS)
            .chain(MOD136_M4_COLUMN_COMMENTS)
            .map(|(table, _, _)| (*table).to_owned())
            .collect::<BTreeSet<String>>()
            .into_iter()
            .collect::<Vec<String>>(),
    )
    .fetch_all(&db.pool)
    .await
    .expect("list the commented columns of the named tables");

    let mut expected: Vec<(String, String)> = ANA_COLUMN_COMMENTS
        .iter()
        .chain(MOD7_COLUMN_COMMENTS)
        .chain(MOD9_COLUMN_COMMENTS)
        .chain(MOD23_COLUMN_COMMENTS)
        .chain(MOD33_COLUMN_COMMENTS)
        .chain(MOD26_COLUMN_COMMENTS)
        .chain(MOD11_COLUMN_COMMENTS)
        .chain(MOD12_COLUMN_COMMENTS)
        .chain(MOD125_COLUMN_COMMENTS)
        .chain(MOD137_COLUMN_COMMENTS)
        .chain(MOD146_COLUMN_COMMENTS)
        .chain(MOD163_COLUMN_COMMENTS)
        .chain(MOD127_M2_COLUMN_COMMENTS)
        .chain(MOD127_M3_COLUMN_COMMENTS)
        .chain(MOD139_COLUMN_COMMENTS)
        .chain(MOD164_COLUMN_COMMENTS)
        .chain(MOD166_COLUMN_COMMENTS)
        .chain(MOD166_M2_COLUMN_COMMENTS)
        .chain(MOD130_COLUMN_COMMENTS)
        .chain(MOD127_COLUMN_COMMENTS)
        .chain(MOD43_M3_COLUMN_COMMENTS)
        .chain(MOD143_COLUMN_COMMENTS)
        .chain(MOD44_COLUMN_COMMENTS)
        .chain(MOD131_COLUMN_COMMENTS)
        .chain(MOD145_COLUMN_COMMENTS)
        .chain(MOD167_COLUMN_COMMENTS)
        .chain(MOD136_M3_COLUMN_COMMENTS)
        .chain(MOD136_M4_COLUMN_COMMENTS)
        .map(|(table, column, _)| ((*table).to_owned(), (*column).to_owned()))
        .collect();
    expected.sort();
    assert_eq!(
        commented, expected,
        "exactly the listed commented columns, and no others"
    );

    db.drop_db().await;
}

/// ANA-5 §5.3's ten defaults, folded into `0002` as section 3 (`docs/ANA-5.md:2183-2189`).
/// `prompt_reserve_fraction` is the one non-integer and is checked beside this table.
const ANA5_INTEGER_DEFAULTS: &[(&str, i64)] = &[
    ("excerpt_file_line_cap", 400),
    ("excerpt_head_lines", 200),
    ("excerpt_max_file_bytes", 524_288),
    ("excerpt_max_files", 12),
    ("excerpt_max_scan_files", 20_000),
    ("excerpt_provider_deadline_ms", 1_500),
    ("max_skill_tokens", 20_000),
    ("prompt_upstream_hops", 2),
    ("token_budget", 120_000),
];

#[tokio::test]
async fn the_ten_ana5_defaults_land_with_their_values() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let mut keys: Vec<String> = ANA5_INTEGER_DEFAULTS
        .iter()
        .map(|(key, _)| (*key).to_owned())
        .collect();
    keys.push("prompt_reserve_fraction".to_owned());
    keys.sort();

    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT key, value FROM app_setting WHERE key = ANY($1) ORDER BY key")
            .bind(&keys)
            .fetch_all(&db.pool)
            .await
            .expect("read the ANA-5 defaults");

    assert_eq!(
        rows.len(),
        10,
        "all ten ANA-5 §5.3 keys landed, got {rows:?}"
    );

    for (key, expected) in ANA5_INTEGER_DEFAULTS {
        let value = &rows
            .iter()
            .find(|(k, _)| k == key)
            .unwrap_or_else(|| panic!("app_setting.{key} exists"))
            .1;
        assert_eq!(
            value.as_i64(),
            Some(*expected),
            "app_setting.{key} carries ANA-5's value"
        );
    }

    let fraction = &rows
        .iter()
        .find(|(k, _)| k == "prompt_reserve_fraction")
        .expect("app_setting.prompt_reserve_fraction exists")
        .1;
    assert_eq!(
        fraction.as_f64(),
        Some(0.10),
        "the one fractional default decodes as a JSON number"
    );

    db.drop_db().await;
}

/// ANA-2 §5.4's twelve defaults, seeded by `0003_orchestration.sql` section 8, as they stand once
/// every migration has run.
///
/// One of them is not 0003's literal: 0003 seeds `max_agents_per_run` = 6 and
/// `0004_max_agents_per_run_default.sql` moves an untouched 6 to 8, so the seeded `feature` graph
/// with a judged 3-way `implement` (seven planned agents) runs by default. The 6 itself is pinned
/// by [`the_0004_bump_moves_only_an_untouched_six`].
///
/// Written as JSON **text** rather than as `i64`, because three of the twelve are `null` and one is
/// an object: `as_i64()` would answer `None` for all four and a value pin that cannot fail on those
/// keys is not one. Each right-hand side is the literal of the migration, parsed here and compared
/// as `serde_json::Value` so key order inside `command_limits` is not part of the assertion.
const ANA2_DEFAULTS: &[(&str, &str)] = &[
    ("command_limits", r#"{"build":1,"test":4,"verify":1}"#),
    ("copy_max_total_bytes", "21474836480"),
    ("default_isolation", r#""worktree""#),
    ("lease_refresh_seconds", "60"),
    ("lease_ttl_seconds", "120"),
    ("max_agents_per_run", "8"),
    ("max_concurrent_items", "2"),
    ("max_fan_out", "4"),
    ("per_token_cap_batch", "null"),
    ("per_token_cap_run", "null"),
    ("scheduler_window", "null"),
    ("step_deadline_seconds", "7200"),
];

/// The twelve are pinned by value, not only by the row count `0003_orchestration.sql` moved to 24
/// (and `0004_max_agents_per_run_default.sql`, an `UPDATE`, leaves at 24).
///
/// A migration is forward-only and can never be edited, so a transcription slip is permanent:
/// `step_deadline_seconds` 7200 -> 720, `copy_max_total_bytes` losing a digit, or
/// `lease_ttl_seconds` and `lease_refresh_seconds` transposed would each keep the count at 24 and
/// pass every other test in the workspace. ANA-5's ten are pinned this way twice over
/// ([`ANA5_INTEGER_DEFAULTS`] and `pg_criteria.rs`); ANA-2's twelve were not (T2 audit).
#[tokio::test]
async fn the_twelve_ana2_defaults_land_with_their_values() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let keys: Vec<String> = ANA2_DEFAULTS
        .iter()
        .map(|(key, _)| (*key).to_owned())
        .collect();
    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT key, value FROM app_setting WHERE key = ANY($1) ORDER BY key")
            .bind(&keys)
            .fetch_all(&db.pool)
            .await
            .expect("read ANA-2 defaults");

    assert_eq!(
        rows.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(),
        keys.iter().map(String::as_str).collect::<Vec<_>>(),
        "all twelve ANA-2 §5.4 keys landed, and the const is in the key order the query returns"
    );

    for ((key, expected), (_, actual)) in ANA2_DEFAULTS.iter().zip(&rows) {
        let expected: serde_json::Value =
            serde_json::from_str(expected).expect("the const carries JSON the migration wrote");
        assert_eq!(
            *actual, expected,
            "app_setting.{key} carries ANA-2 §5.4's value, as 0004 amends it"
        );
    }

    db.drop_db().await;
}

/// `0004_max_agents_per_run_default.sql` moves the 6 `0003_orchestration.sql` seeded to 8, and
/// only that 6: a value somebody chose is theirs, and a forward-only migration cannot tell a
/// deliberate 5 from a default, so it touches nothing but the exact seed.
///
/// Staged through [`MIGRATOR`] itself: `run_to(3)` stops after 0003, so the seed is observable
/// before 0004 runs, and `run_to(4)` afterwards applies 0004 alone (a plain `run` would carry on
/// into 0005 and later, which this case is not about).
#[tokio::test]
async fn the_0004_bump_moves_only_an_untouched_six() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    let read = || async {
        sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT value FROM app_setting WHERE key = 'max_agents_per_run'",
        )
        .fetch_one(&db.pool)
        .await
        .expect("app_setting.max_agents_per_run exists")
    };

    MIGRATOR
        .run_to(3, &db.pool)
        .await
        .expect("apply 0001 through 0003");
    assert_eq!(
        read().await,
        serde_json::json!(6),
        "0003_orchestration.sql seeds ANA-2 §5.4's 6, unedited"
    );

    sqlx::query("UPDATE app_setting SET value = '5'::jsonb WHERE key = 'max_agents_per_run'")
        .execute(&db.pool)
        .await
        .expect("a user lowers the cap to 5");
    MIGRATOR
        .run_to(4, &db.pool)
        .await
        .expect("apply 0004 alone");
    let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY 1")
        .fetch_all(&db.pool)
        .await
        .expect("read _sqlx_migrations");
    assert_eq!(applied, vec![1, 2, 3, 4], "0004 ran");
    assert_eq!(
        read().await,
        serde_json::json!(5),
        "0004 leaves a value that is not the seeded 6 alone"
    );

    db.drop_db().await;
}

/// The `agent_claude_cli.json` `settings`, verbatim: what a box seeded before 0018 holds, and
/// still the seed after it (MOD-96 review R1 kept `acceptEdits`).
fn old_cli_settings() -> serde_json::Value {
    json!({
        "cli": { "stream": "claude_stream_json", "permission_mode": "acceptEdits",
                 "extra_args": [] },
        "permission": { "default": "ask", "rules": [], "remembered": [] },
        "quota": { "source": "cli_rate_limit_event" },
        "usage": { "scope": "model_usage" }
    })
}

/// The pre-MOD-96 `agent_claude.json` `settings`, verbatim.
fn old_acp_settings() -> serde_json::Value {
    json!({
        "acp": { "protocol_version": 1,
                 "client_capabilities": { "fs_read": true, "fs_write": true, "terminal": false,
                                          "elicitation": false },
                 "model_config_id": null,
                 "session": { "load": true, "resume": true } },
        "permission": { "default": "ask", "rules": [], "remembered": [] },
        "quota": { "source": "acp_meta_rate_limit" },
        "usage": { "scope": "model_usage" }
    })
}

/// The fixed instant every 0018 case inserts its rows at, so the trigger's bump is visible.
fn at_2026() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .expect("a literal RFC-3339 timestamp")
        .with_timezone(&chrono::Utc)
}

/// Inserts one `agent` row by hand (unchecked `sqlx::query`: no `.sqlx` entry), at `at`.
async fn insert_agent(
    pool: &sqlx::PgPool,
    name: &str,
    transport: &str,
    settings: serde_json::Value,
    at: chrono::DateTime<chrono::Utc>,
) {
    sqlx::query(
        "INSERT INTO agent (name, transport, launch, billing, settings, created_at, updated_at) \
         VALUES ($1, $2, '{}'::jsonb, 'subscription', $3, $4, $4)",
    )
    .bind(name)
    .bind(transport)
    .bind(settings)
    .bind(at)
    .execute(pool)
    .await
    .unwrap_or_else(|err| panic!("insert agent `{name}`: {err}"));
}

/// Every `agent` row's `name`, `settings` and `updated_at`, by name.
async fn agent_rows(
    pool: &sqlx::PgPool,
) -> Vec<(String, serde_json::Value, chrono::DateTime<chrono::Utc>)> {
    sqlx::query_as("SELECT name, settings, updated_at FROM agent ORDER BY name")
        .fetch_all(pool)
        .await
        .expect("read agent rows")
}

/// Runs migration `version`'s SQL a second time, outside the migrator (which would refuse to
/// re-apply it).
async fn rerun(pool: &sqlx::PgPool, version: i64) {
    let sql = MIGRATOR
        .iter()
        .find(|m| m.version == version)
        .unwrap_or_else(|| panic!("{version:04} is embedded"))
        .sql
        .as_str()
        .to_owned();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("{version:04} runs again: {err}"));
}

/// MOD-96 D6 (Q3 = b): `0018_seed_permission_mode.sql` pins a `claude` row seeded before MOD-96
/// to `acp.permission_mode: "default"` and touches nothing else in it. The `claude-cli` row keeps
/// `acceptEdits` (review R1), so 0018 leaves it byte-identical, `updated_at` included. The
/// trigger bumps `claude`'s `updated_at` (the migration never sets it), and a second run matches
/// nothing.
///
/// Staged at v17 through [`MIGRATOR`] so the rows exist before 0018 runs, as on a real box; the
/// `run_to(18)` afterwards applies 0018 alone (a plain `run` would carry on into 0028, which
/// patches the same rows) and no seed pass runs.
#[tokio::test]
async fn migration_0018_pins_the_old_claude_row_once() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(17, &db.pool)
        .await
        .expect("apply 0001 through 0017");
    let at = at_2026();
    insert_agent(&db.pool, "claude-cli", "cli", old_cli_settings(), at).await;
    insert_agent(&db.pool, "claude", "acp", old_acp_settings(), at).await;
    let before = agent_rows(&db.pool).await;

    MIGRATOR.run_to(18, &db.pool).await.expect("apply 0018");

    let mut expected_acp = old_acp_settings();
    expected_acp["acp"]["permission_mode"] = json!("default");

    let after = agent_rows(&db.pool).await;
    assert_eq!(after.len(), 2, "{after:?}");
    let (claude, claude_cli) = (&after[0], &after[1]);
    assert_eq!(claude.0, "claude");
    assert_eq!(claude_cli.0, "claude-cli");
    assert_eq!(
        claude_cli, &before[1],
        "claude-cli keeps `acceptEdits` and no rule: settings and updated_at are untouched"
    );
    assert_eq!(
        claude.1, expected_acp,
        "claude pins `default`; every other key is as seeded"
    );
    assert!(claude.2 > at, "the trigger bumps claude's updated_at");

    rerun(&db.pool, 18).await;
    assert_eq!(
        agent_rows(&db.pool).await,
        after,
        "a second run matches nothing: settings and updated_at are unchanged"
    );

    db.drop_db().await;
}

/// MOD-96 B6: 0018 is name-, transport- and value-keyed, and strict. A `claude` row whose
/// `acp.permission_mode` is already set, a `claude` row with no `acp` object, a `claude` row whose
/// mode is an explicit JSON `null` (review R1 NIT 10: `#>` yields JSON `null`, not SQL `NULL`, so
/// `IS NULL` does not match it) and the old values under another name are all left alone,
/// `updated_at` included.
#[tokio::test]
async fn migration_0018_leaves_edited_and_other_rows_alone() {
    let at = at_2026();

    // One `claude` row per world: the name is unique.
    let mut plan_mode = old_acp_settings();
    plan_mode["acp"]["permission_mode"] = json!("plan");
    let mut null_mode = old_acp_settings();
    null_mode["acp"]["permission_mode"] = serde_json::Value::Null;
    let worlds = [
        (plan_mode, "a `claude` row with a mode already set"),
        (json!({}), "a `claude` row with no `acp` object"),
        (
            null_mode,
            "a `claude` row whose mode is an explicit JSON null",
        ),
    ];

    for (claude, what) in worlds {
        let Some(db) = common::bare_db().await else {
            return;
        };
        MIGRATOR
            .run_to(17, &db.pool)
            .await
            .expect("apply 0001 through 0017");
        insert_agent(&db.pool, "claude", "acp", claude, at).await;
        insert_agent(&db.pool, "agy", "acp", old_acp_settings(), at).await;
        insert_agent(&db.pool, "my-claude", "acp", old_acp_settings(), at).await;

        let before = agent_rows(&db.pool).await;
        MIGRATOR.run_to(18, &db.pool).await.expect("apply 0018");
        assert_eq!(
            agent_rows(&db.pool).await,
            before,
            "{what}, and the old values under other names, are left alone"
        );
        db.drop_db().await;
    }
}

/// The list `0028_seed_api_billing_env.sql` writes, and the seeds carry (MOD-97 D3).
fn billing_env() -> serde_json::Value {
    json!(["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"])
}

/// MOD-97 D4: `0028_seed_api_billing_env.sql` adds `api_billing_env` to a `claude` (ACP) and a
/// `claude-cli` (CLI) row seeded before MOD-97, and touches nothing else in them. `agy` and a
/// user's own row are left byte-identical, `updated_at` included. The trigger bumps the patched
/// rows' `updated_at` (the migration never sets it), and a second run matches nothing.
///
/// Staged at v27 so the rows exist before 0028 runs, as on a real box; `run_to(28)` applies 0028
/// alone, so a later migration cannot move what this case sees.
#[tokio::test]
async fn migration_0028_seeds_the_billing_env_once() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(27, &db.pool)
        .await
        .expect("apply 0001 through 0027");
    let at = at_2026();
    let mut acp = old_acp_settings();
    acp["acp"]["permission_mode"] = json!("default");
    insert_agent(&db.pool, "claude", "acp", acp.clone(), at).await;
    insert_agent(&db.pool, "claude-cli", "cli", old_cli_settings(), at).await;
    insert_agent(&db.pool, "agy", "acp", old_acp_settings(), at).await;
    insert_agent(&db.pool, "my-claude", "cli", old_cli_settings(), at).await;
    let before = agent_rows(&db.pool).await;

    MIGRATOR.run_to(28, &db.pool).await.expect("apply 0028");

    let after = agent_rows(&db.pool).await;
    let names: Vec<&str> = after.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(names, ["agy", "claude", "claude-cli", "my-claude"]);

    let mut expected_acp = acp;
    expected_acp["api_billing_env"] = billing_env();
    let mut expected_cli = old_cli_settings();
    expected_cli["api_billing_env"] = billing_env();
    assert_eq!(
        after[1].1, expected_acp,
        "claude gains the list; every other key is as seeded"
    );
    assert_eq!(
        after[2].1, expected_cli,
        "claude-cli gains the list; every other key is as seeded"
    );
    assert!(after[1].2 > at, "the trigger bumps claude's updated_at");
    assert!(after[2].2 > at, "the trigger bumps claude-cli's updated_at");
    assert_eq!(after[0], before[0], "agy is untouched, updated_at included");
    assert_eq!(
        after[3], before[3],
        "a user's own row is untouched, updated_at included"
    );

    rerun(&db.pool, 28).await;
    assert_eq!(
        agent_rows(&db.pool).await,
        after,
        "a second run matches nothing: settings and updated_at are unchanged"
    );

    db.drop_db().await;
}

/// MOD-97 D4: 0028 is name-, transport- and key-keyed. A `claude` row whose `api_billing_env` is
/// already set is an explicit value and is left alone (`null` and `[]` mean none; `?` asks whether
/// the key exists, not what it holds), as are a settings value that is not an object and the
/// seeded names on the other transport, `updated_at` included.
#[tokio::test]
async fn migration_0028_leaves_explicit_and_other_rows_alone() {
    let at = at_2026();
    let with = |value: serde_json::Value| {
        let mut settings = old_acp_settings();
        settings["api_billing_env"] = value;
        settings
    };

    // One database per world: the name is unique.
    let worlds = [
        (
            "claude",
            "acp",
            with(json!([])),
            "a `claude` row with an explicit empty list",
        ),
        (
            "claude",
            "acp",
            with(json!(["MY_VAR"])),
            "a `claude` row with its own list",
        ),
        (
            "claude",
            "acp",
            with(serde_json::Value::Null),
            "a `claude` row whose list is an explicit null (none)",
        ),
        (
            "claude",
            "acp",
            json!(["not", "an", "object"]),
            "a `claude` row whose settings are not an object",
        ),
        (
            "claude",
            "cli",
            old_cli_settings(),
            "a `claude` row on the CLI transport",
        ),
        (
            "claude-cli",
            "acp",
            old_acp_settings(),
            "a `claude-cli` row on the ACP transport",
        ),
    ];

    for (name, transport, settings, what) in worlds {
        let Some(db) = common::bare_db().await else {
            return;
        };
        MIGRATOR
            .run_to(27, &db.pool)
            .await
            .expect("apply 0001 through 0027");
        insert_agent(&db.pool, name, transport, settings, at).await;

        let before = agent_rows(&db.pool).await;
        MIGRATOR.run_to(28, &db.pool).await.expect("apply 0028");
        assert_eq!(agent_rows(&db.pool).await, before, "{what} is left alone");
        db.drop_db().await;
    }
}

/// MOD-97 D3/D4: a fresh database gets the list from the seeds, not from 0028 (which runs before
/// the seed pass and so matches nothing there). `agy` carries none.
#[tokio::test]
async fn a_fresh_database_seeds_the_billing_env() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let rows: Vec<(String, Option<serde_json::Value>)> =
        sqlx::query_as("SELECT name, settings->'api_billing_env' FROM agent ORDER BY name")
            .fetch_all(&db.pool)
            .await
            .expect("read the seeded agent rows");
    assert_eq!(
        rows,
        [
            ("agy".to_owned(), None),
            ("claude".to_owned(), Some(billing_env())),
            ("claude-cli".to_owned(), Some(billing_env())),
        ]
    );
    db.drop_db().await;
}

/// Inserts a `workspace` under `slug`, created by `user`, and answers its id.
async fn insert_workspace(pool: &sqlx::PgPool, user: uuid::Uuid, slug: &str) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO workspace (id, slug, name, created_by) VALUES ($1, $2, $2, $3)")
        .bind(id)
        .bind(slug)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert workspace");
    id
}

/// Puts `project` in `workspace` (`workspace_project`).
async fn link_project(pool: &sqlx::PgPool, workspace: uuid::Uuid, project: uuid::Uuid) {
    sqlx::query("INSERT INTO workspace_project (workspace_id, project_id) VALUES ($1, $2)")
        .bind(workspace)
        .bind(project)
        .execute(pool)
        .await
        .expect("insert workspace_project");
}

/// Registers a box for `user` and answers its id.
async fn insert_box(pool: &sqlx::PgPool, user: uuid::Uuid) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, $2, $3, 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(id)
    .bind(user)
    .bind(format!("HTUI-TEST-{}", id.simple()))
    .execute(pool)
    .await
    .expect("register a box");
    id
}

/// Inserts a manual `run` of `kind` (`graph` carries an empty snapshot, `ck_run_graph_snapshot`)
/// in `status`, targeting `box_id`, and answers its id.
async fn insert_run(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    kind: &str,
    status: &str,
    box_id: uuid::Uuid,
    user: uuid::Uuid,
) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO run (id, project_id, kind, mode, status, target_box_id, graph_snapshot, \
                          started_by) \
         VALUES ($1, $2, $3, 'manual', $4, $5, \
                 CASE WHEN $3 = 'graph' THEN '{}'::jsonb END, $6)",
    )
    .bind(id)
    .bind(project)
    .bind(kind)
    .bind(status)
    .bind(box_id)
    .bind(user)
    .execute(pool)
    .await
    .unwrap_or_else(|err| panic!("insert a {status} {kind} run: {err}"));
    id
}

/// Inserts an `open` item of `kind` in `project` and queues it on `box_id`; answers the item id.
async fn queue_new_item(
    pool: &sqlx::PgPool,
    (project, kind): (uuid::Uuid, uuid::Uuid),
    box_id: uuid::Uuid,
    user: uuid::Uuid,
) -> uuid::Uuid {
    let item = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, status, \
         created_by) VALUES ($1, $2, $3, 'RES', 1, 'queued', 'open', $4)",
    )
    .bind(item)
    .bind(project)
    .bind(kind)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert item");
    sqlx::query(
        "INSERT INTO queue_entry (item_id, box_id, queued_at, queued_by) \
         VALUES ($1, $2, now(), $3)",
    )
    .bind(item)
    .bind(box_id)
    .bind(user)
    .execute(pool)
    .await
    .expect("queue the item");
    item
}

/// `run.workspace_id` of `run`.
async fn run_workspace(pool: &sqlx::PgPool, run: uuid::Uuid) -> Option<uuid::Uuid> {
    sqlx::query_scalar("SELECT workspace_id FROM run WHERE id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
        .expect("read run.workspace_id")
}

/// `queue_entry.workspace_id` of the entry queuing `item`.
async fn entry_workspace(pool: &sqlx::PgPool, item: uuid::Uuid) -> Option<uuid::Uuid> {
    sqlx::query_scalar("SELECT workspace_id FROM queue_entry WHERE item_id = $1")
        .bind(item)
        .fetch_one(pool)
        .await
        .expect("read queue_entry.workspace_id")
}

/// MOD-125 plan D3 (PRD Q1) and DV-6: `0019_stop_runs.sql` backfills `run.workspace_id` only
/// for a graph run whose project sits in exactly one workspace. A chat run, a run whose project
/// is in two workspaces and a run whose project is in none stay `NULL`, so no workspace stop ever
/// touches them. `queue_entry.workspace_id` follows the same one-workspace rule through its item.
///
/// Staged at v18 through [`MIGRATOR`] so the rows exist before 0019 runs, as on a real box (the
/// `migration_0018_pins_the_old_claude_row_once` staging); the plain `run` then applies 0019.
#[tokio::test]
async fn migration_0019_scopes_only_one_workspace_graph_runs() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(18, &db.pool)
        .await
        .expect("apply 0001 through 0018");
    let pool = &db.pool;
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'stop')")
        .bind(user)
        .execute(pool)
        .await
        .expect("insert app_user");
    let box_id = insert_box(pool, user).await;

    let only = insert_workspace(pool, user, "only").await;
    let other = insert_workspace(pool, user, "other").await;
    let one = plant_project_kind(pool, user, "in-one").await;
    let two = plant_project_kind(pool, user, "in-two").await;
    let none = plant_project_kind(pool, user, "in-none").await;
    link_project(pool, only, one.0).await;
    link_project(pool, only, two.0).await;
    link_project(pool, other, two.0).await;

    let one_graph = insert_run(pool, one.0, "graph", "running", box_id, user).await;
    let one_chat = insert_run(pool, one.0, "chat", "running", box_id, user).await;
    let two_graph = insert_run(pool, two.0, "graph", "queued", box_id, user).await;
    let none_graph = insert_run(pool, none.0, "graph", "done", box_id, user).await;
    let one_item = queue_new_item(pool, one, box_id, user).await;
    let two_item = queue_new_item(pool, two, box_id, user).await;

    MIGRATOR.run(pool).await.expect("apply 0019");

    assert_eq!(
        run_workspace(pool, one_graph).await,
        Some(only),
        "a graph run whose project is in exactly one workspace is scoped to it"
    );
    assert_eq!(
        run_workspace(pool, one_chat).await,
        None,
        "a chat run stays unscoped: a chat is driven by the person typing in it"
    );
    assert_eq!(
        run_workspace(pool, two_graph).await,
        None,
        "a graph run whose project is in two workspaces stays unscoped"
    );
    assert_eq!(
        run_workspace(pool, none_graph).await,
        None,
        "a graph run whose project is in no workspace stays unscoped"
    );
    assert_eq!(
        entry_workspace(pool, one_item).await,
        Some(only),
        "DV-6: an entry whose item's project is in exactly one workspace is scoped to it"
    );
    assert_eq!(
        entry_workspace(pool, two_item).await,
        None,
        "DV-6: an entry whose item's project is in two workspaces stays unscoped"
    );

    db.drop_db().await;
}

/// MOD-125 plan D1, D4: after 0019 a run and a step can be `stopped` (the two status CHECKs keep
/// their Postgres-given names), an unknown status is still refused, and `workspace_stop.mode`
/// admits only `graceful` and `forced` (`23514`, `chk_workspace_stop_mode`).
#[tokio::test]
async fn migration_0019_admits_stopped_and_refuses_an_unknown_stop_mode() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let box_id = db.store.this_box().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "stop").await;
    let workspace = insert_workspace(pool, user, "stop").await;
    let run = insert_run(pool, project, "graph", "running", box_id, user).await;
    sqlx::query(
        "INSERT INTO run_step (run_id, position, phase_name, status) \
         VALUES ($1, 0, 'build', 'running')",
    )
    .bind(run)
    .execute(pool)
    .await
    .expect("insert a running step");

    let stopped = sqlx::query("UPDATE run SET status = 'stopped' WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("a run can be stopped");
    assert_eq!(stopped.rows_affected(), 1);
    let stopped = sqlx::query("UPDATE run_step SET status = 'stopped' WHERE run_id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("a step can be stopped");
    assert_eq!(stopped.rows_affected(), 1);

    let err = sqlx::query("UPDATE run SET status = 'paused' WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect_err("a run status outside the list is refused");
    assert_refused_by(err, "run_status_check", "run.status = 'paused'");
    let err = sqlx::query("UPDATE run_step SET status = 'paused' WHERE run_id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect_err("a step status outside the list is refused");
    assert_refused_by(err, "run_step_status_check", "run_step.status = 'paused'");
    let status: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'run_status_check'",
    )
    .fetch_one(pool)
    .await
    .expect("read run's status CHECK");
    assert_eq!(
        status,
        "CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, \
         'awaiting_approval'::text, 'stopped'::text, 'waiting'::text, 'done'::text, \
         'failed'::text, 'cancelled'::text])))",
        "run's status CHECK lists RunStatus::ALL in order, `stopped` after `awaiting_approval` \
         (`waiting` since MOD-143's 0052)"
    );

    let stop = |mode: &'static str| {
        sqlx::query(
            "INSERT INTO workspace_stop (workspace_id, mode, requested_by, requested_at) \
             VALUES ($1, $2, $3, now()) \
             ON CONFLICT (workspace_id) DO UPDATE SET mode = EXCLUDED.mode",
        )
        .bind(workspace)
        .bind(mode)
        .bind(user)
        .execute(pool)
    };
    let err = stop("paused")
        .await
        .expect_err("a stop mode outside graceful and forced is refused");
    assert_eq!(
        err.as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("23514"),
        "refused by a CHECK: {err}"
    );
    assert_refused_by(
        err,
        "chk_workspace_stop_mode",
        "workspace_stop.mode = 'paused'",
    );
    for mode in ["graceful", "forced"] {
        stop(mode)
            .await
            .unwrap_or_else(|err| panic!("a `{mode}` stop is admitted: {err}"));
    }
    assert_eq!(common::count(pool, "workspace_stop").await, 1);

    db.drop_db().await;
}

/// MOD-125 plan D3, D4: deleting a workspace leaves its runs and queue entries unscoped
/// (`ON DELETE SET NULL`) and takes its stop row with it (`ON DELETE CASCADE`); the run and the
/// entry themselves survive.
#[tokio::test]
async fn migration_0019_a_deleted_workspace_unscopes_its_runs_and_drops_its_stop() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let box_id = db.store.this_box().as_uuid();
    let project = plant_project_kind(pool, user, "gone").await;
    let workspace = insert_workspace(pool, user, "gone").await;
    let run = insert_run(pool, project.0, "graph", "stopped", box_id, user).await;
    let item = queue_new_item(pool, project, box_id, user).await;
    sqlx::query("UPDATE run SET workspace_id = $2 WHERE id = $1")
        .bind(run)
        .bind(workspace)
        .execute(pool)
        .await
        .expect("scope the run");
    sqlx::query("UPDATE queue_entry SET workspace_id = $2 WHERE item_id = $1")
        .bind(item)
        .bind(workspace)
        .execute(pool)
        .await
        .expect("scope the entry");
    sqlx::query(
        "INSERT INTO workspace_stop (workspace_id, mode, requested_by, requested_at) \
         VALUES ($1, 'forced', $2, now())",
    )
    .bind(workspace)
    .bind(user)
    .execute(pool)
    .await
    .expect("stop the workspace");

    let err = sqlx::query("UPDATE run SET workspace_id = $2 WHERE id = $1")
        .bind(run)
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect_err("an unknown workspace is refused");
    assert_refused_by(err, "fk_run_workspace", "an unknown run.workspace_id");
    let err = sqlx::query("UPDATE queue_entry SET workspace_id = $2 WHERE item_id = $1")
        .bind(item)
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect_err("an unknown workspace is refused");
    assert_refused_by(
        err,
        "fk_queue_entry_workspace",
        "an unknown queue_entry.workspace_id",
    );

    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(workspace)
        .execute(pool)
        .await
        .expect("a stopped workspace with scoped runs deletes");
    assert_eq!(run_workspace(pool, run).await, None, "the run is unscoped");
    assert_eq!(
        entry_workspace(pool, item).await,
        None,
        "the entry is unscoped"
    );
    assert_eq!(
        common::count(pool, "workspace_stop").await,
        0,
        "the stop row went with its workspace"
    );

    db.drop_db().await;
}

/// Inserts a `project` under `slug`, created by `user`, and answers its id.
async fn insert_project(pool: &sqlx::PgPool, user: uuid::Uuid, slug: &str) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO project (id, slug, name, created_by) VALUES ($1, $2, $2, $3)")
        .bind(id)
        .bind(slug)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert project");
    id
}

/// Inserts an `app_user` named `name` and answers its id.
async fn insert_user(pool: &sqlx::PgPool, name: &str) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, $2)")
        .bind(id)
        .bind(name)
        .execute(pool)
        .await
        .expect("insert app_user");
    id
}

/// Inserts a project-owned `step_graph` named `name` through the columns every schema version
/// has (so it works staged before 0020 and after it), and answers its id.
async fn insert_graph(pool: &sqlx::PgPool, project: uuid::Uuid, name: &str) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO step_graph (id, project_id, name) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(project)
        .bind(name)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("insert step_graph `{name}`: {err}"));
    id
}

/// Inserts a `step_graph` under the 0020 owner columns, `is_override` as given; the result is the
/// statement's, so a refusal can be asserted.
async fn try_scoped_graph(
    pool: &sqlx::PgPool,
    project: Option<uuid::Uuid>,
    workspace: Option<uuid::Uuid>,
    name: &str,
    is_override: bool,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO step_graph (id, project_id, workspace_id, name, is_override) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(project)
    .bind(workspace)
    .bind(name)
    .bind(is_override)
    .execute(pool)
    .await
    .map(|_| id)
}

/// Inserts a `step_graph_phase` row raw through the columns a v19 table already has: the seed's
/// own row ([`htui_core::seed::phase_row`]) with `retry_limit` and `fan_out` as the caller sets
/// them.
async fn insert_phase_row(pool: &sqlx::PgPool, row: &htui_core::model::StepGraphPhase) {
    sqlx::query(
        "INSERT INTO step_graph_phase (id, graph_id, position, name, fan_out, gate, gate_hard, \
         retry_limit, input_kinds, output_kind, command_queue, template_name) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(row.id.as_uuid())
    .bind(row.graph_id.as_uuid())
    .bind(row.position)
    .bind(&row.name)
    .bind(row.fan_out)
    .bind(row.gate.as_str())
    .bind(row.gate_hard)
    .bind(row.retry_limit)
    .bind(&row.input_kinds)
    .bind(&row.output_kind)
    .bind(row.command_queue.as_str())
    .bind(&row.template_name)
    .execute(pool)
    .await
    .unwrap_or_else(|err| panic!("insert step_graph_phase `{}`: {err}", row.name));
}

/// A phase of `graph` at `position` named `name`, with `fan_out` and `retry_limit` as given and
/// every other column [`htui_core::seed::phase_row`]'s; answers its id.
async fn insert_phase(
    pool: &sqlx::PgPool,
    graph: uuid::Uuid,
    position: i32,
    name: &str,
    fan_out: i32,
    retry_limit: i32,
) -> uuid::Uuid {
    let seed = htui_core::seed::PhaseSeed {
        name: "unused",
        input_kinds: &[],
        gate_hard: false,
    };
    let mut row = htui_core::seed::phase_row(
        htui_core::model::PhaseId::new(),
        htui_core::model::StepGraphId::from_uuid(graph),
        position,
        &seed,
        at_2026(),
    );
    name.clone_into(&mut row.name);
    name.clone_into(&mut row.output_kind);
    name.clone_into(&mut row.template_name);
    row.fan_out = fan_out;
    row.retry_limit = retry_limit;
    insert_phase_row(pool, &row).await;
    row.id.as_uuid()
}

/// Inserts a `step_graph_edge` raw; the result is the statement's, so a refusal can be asserted.
async fn try_edge(
    pool: &sqlx::PgPool,
    graph: uuid::Uuid,
    from: uuid::Uuid,
    to: uuid::Uuid,
    kind: &str,
    predicate: Option<serde_json::Value>,
    loop_limit: Option<i32>,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO step_graph_edge (graph_id, from_phase_id, to_phase_id, kind, predicate, \
         loop_limit) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(graph)
    .bind(from)
    .bind(to)
    .bind(kind)
    .bind(predicate.map(sqlx::types::Json))
    .bind(loop_limit)
    .execute(pool)
    .await
}

/// Asserts `result` is a refusal with SQLSTATE `code` naming exactly `constraint` (or index),
/// straight off the driver: a statement may trip only the one rule under test.
fn assert_refused<T: std::fmt::Debug>(
    result: Result<T, sqlx::Error>,
    code: &str,
    constraint: &str,
    what: &str,
) {
    let err = match result {
        Ok(ok) => panic!("{what} was admitted: {ok:?}"),
        Err(err) => err,
    };
    let Some(db) = err.as_database_error() else {
        panic!("{what}: expected a database error, got {err:?}");
    };
    assert_eq!(
        (db.code().as_deref(), db.constraint()),
        (Some(code), Some(constraint)),
        "{what} is refused by {constraint} ({code}), got {db:?}"
    );
}

/// Every `step_graph_edge` as `(graph, from, to, kind, loop_limit)` names, by graph name, then
/// from position, to position and kind (bytewise).
async fn edge_names(pool: &sqlx::PgPool) -> Vec<(String, String, String, String, Option<i32>)> {
    sqlx::query_as(
        "SELECT g.name, f.name, t.name, e.kind, e.loop_limit FROM step_graph_edge e \
         JOIN step_graph g ON g.id = e.graph_id \
         JOIN step_graph_phase f ON f.id = e.from_phase_id \
         JOIN step_graph_phase t ON t.id = e.to_phase_id \
         ORDER BY g.name COLLATE \"C\", f.position, t.position, e.kind COLLATE \"C\"",
    )
    .fetch_all(pool)
    .await
    .expect("read step_graph_edge")
}

/// MOD-137 plan D9 (blueprint F4, T1.3): `0020_step_graph_v2.sql` writes today's implied topology
/// as data. Per graph, a `next` edge between each pair of phases adjacent in position order (gaps
/// included); for each `review`, a `changes_requested` edge to the greatest earlier `implement`,
/// else to the phase just before it in position order, bounded by the target's `retry_limit`.
///
/// Staged at v19 through [`MIGRATOR`] (the `migration_0019_*` staging): the five seeded kinds'
/// graphs are raw-inserted from [`htui_core::seed::KINDS`] through `seed::phase_row`, with
/// `implement` and `fix` at `retry_limit 3` so a bound is told apart from the default 1, beside
/// `gappy` (the implement rule beats "previous"), `gap-no-implement` (previous in order, not
/// `position - 1`) and `solo` (a lone review has no target). The plain `run` then applies 0020.
#[tokio::test]
async fn migration_0020_backfills_next_and_review_edges() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(19, &db.pool)
        .await
        .expect("apply 0001 through 0019");
    let pool = &db.pool;
    let user = insert_user(pool, "graph").await;
    let project = insert_project(pool, user, "graphs").await;

    for kind in &htui_core::seed::KINDS {
        let graph = insert_graph(pool, project, kind.name).await;
        for (position, phase) in kind.phases.iter().enumerate() {
            let mut row = htui_core::seed::phase_row(
                htui_core::model::PhaseId::new(),
                htui_core::model::StepGraphId::from_uuid(graph),
                i32::try_from(position).expect("a seeded position fits i32"),
                phase,
                at_2026(),
            );
            if matches!(phase.name, "implement" | "fix") {
                row.retry_limit = 3;
            }
            insert_phase_row(pool, &row).await;
        }
    }
    let gappy = insert_graph(pool, project, "gappy").await;
    insert_phase(pool, gappy, 0, "implement", 1, 4).await;
    insert_phase(pool, gappy, 5, "docs", 1, 1).await;
    insert_phase(pool, gappy, 9, "review", 1, 1).await;
    let gap = insert_graph(pool, project, "gap-no-implement").await;
    insert_phase(pool, gap, 0, "draft", 1, 2).await;
    insert_phase(pool, gap, 4, "review", 1, 1).await;
    let solo = insert_graph(pool, project, "solo").await;
    insert_phase(pool, solo, 0, "review", 1, 1).await;

    MIGRATOR.run(pool).await.expect("apply 0020");

    let edge = |graph: &str, from: &str, to: &str, kind: &str, limit: Option<i32>| {
        (
            graph.to_owned(),
            from.to_owned(),
            to.to_owned(),
            kind.to_owned(),
            limit,
        )
    };
    let next = "next";
    let loops = "changes_requested";
    assert_eq!(
        edge_names(pool).await,
        vec![
            edge("analysis", "research", "verdict", next, None),
            edge("bug", "reproduce", "fix", next, None),
            edge("bug", "fix", "review", next, None),
            edge("bug", "review", "fix", loops, Some(3)),
            edge("feature", "prd", "plan", next, None),
            edge("feature", "plan", "implement", next, None),
            edge("feature", "implement", "review", next, None),
            edge("feature", "review", "implement", loops, Some(3)),
            edge("gap-no-implement", "draft", "review", next, None),
            edge("gap-no-implement", "review", "draft", loops, Some(2)),
            edge("gappy", "implement", "docs", next, None),
            edge("gappy", "docs", "review", next, None),
            edge("gappy", "review", "implement", loops, Some(4)),
            edge("refactor", "plan", "implement", next, None),
            edge("refactor", "implement", "review", next, None),
            edge("refactor", "review", "implement", loops, Some(3)),
            edge("tooling", "plan", "implement", next, None),
            edge("tooling", "implement", "review", next, None),
            edge("tooling", "review", "implement", loops, Some(3)),
        ],
        "n - 1 next edges per graph in position order; review loops to the greatest earlier \
         implement, else the previous phase in order, bounded by the target's retry_limit; \
         analysis and solo have no loop edge"
    );
    let predicates: i64 =
        sqlx::query_scalar("SELECT count(*) FROM step_graph_edge WHERE predicate IS NOT NULL")
            .fetch_one(pool)
            .await
            .expect("count predicates");
    assert_eq!(predicates, 0, "no backfilled edge carries a predicate");
    let stray: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM step_graph_edge e JOIN step_graph_phase f ON f.id = e.from_phase_id \
         JOIN step_graph_phase t ON t.id = e.to_phase_id \
         WHERE f.graph_id <> e.graph_id OR t.graph_id <> e.graph_id",
    )
    .fetch_one(pool)
    .await
    .expect("count cross-graph edges");
    assert_eq!(stray, 0, "every backfilled edge stays inside its graph");
    let revisions: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT revision FROM step_graph")
        .fetch_all(pool)
        .await
        .expect("read revisions");
    assert_eq!(
        revisions,
        vec![0],
        "every existing graph starts at revision 0"
    );

    db.drop_db().await;
}

/// MOD-146 plan D1, D4 (ANA-35 §7.4): a project that existed before 0021 takes `project.type`'s
/// default, `software`, and the column is `TEXT NOT NULL DEFAULT 'software'`.
///
/// Staged at v20 through [`MIGRATOR`] so the project exists before 0021 runs, as on a real box
/// (the 0019 staging above); the plain `run` then applies 0021.
#[tokio::test]
async fn migration_0021_types_an_existing_project_software() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(20, &db.pool)
        .await
        .expect("apply 0001 through 0020");
    let pool = &db.pool;
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'typed')")
        .bind(user)
        .execute(pool)
        .await
        .expect("insert app_user");
    let (project, _) = plant_project_kind(pool, user, "before").await;

    MIGRATOR.run(pool).await.expect("apply 0021");

    let project_type: String = sqlx::query_scalar("SELECT type FROM project WHERE id = $1")
        .bind(project)
        .fetch_one(pool)
        .await
        .expect("read project.type");
    assert_eq!(
        project_type, "software",
        "a project from before 0021 is software"
    );
    let column: (String, String, Option<String>) = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text, column_default::text \
         FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'project' AND column_name = 'type'",
    )
    .fetch_one(pool)
    .await
    .expect("read project.type's column");
    assert_eq!(
        column,
        (
            "text".to_owned(),
            "NO".to_owned(),
            Some("'software'::text".to_owned())
        ),
        "project.type is TEXT NOT NULL DEFAULT 'software'"
    );

    db.drop_db().await;
}

/// MOD-137 plan D9 (blueprint §T3.6): the SQL backfill and [`htui_core::seed::default_edges`]
/// are one rule in two places, pinned equal. Staged at v19: the five seeded kinds' graphs (with
/// `implement` and `fix` at `retry_limit 3`), `gappy` and `gap-no-implement`, raw-inserted; then
/// 0020 runs. Per graph, the backfilled `(from, to, kind, loop_limit)` set equals what
/// `default_edges` derives from the same phase rows (ids aside: the backfill mints v4 ids).
#[tokio::test]
async fn migration_0020_backfill_equals_default_edges() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(19, &db.pool)
        .await
        .expect("apply 0001 through 0019");
    let pool = &db.pool;
    let user = insert_user(pool, "graph").await;
    let project = insert_project(pool, user, "graphs").await;

    let mut graphs = Vec::new();
    for kind in &htui_core::seed::KINDS {
        let graph = insert_graph(pool, project, kind.name).await;
        graphs.push(graph);
        for (position, phase) in kind.phases.iter().enumerate() {
            let mut row = htui_core::seed::phase_row(
                htui_core::model::PhaseId::new(),
                htui_core::model::StepGraphId::from_uuid(graph),
                i32::try_from(position).expect("a seeded position fits i32"),
                phase,
                at_2026(),
            );
            if matches!(phase.name, "implement" | "fix") {
                row.retry_limit = 3;
            }
            insert_phase_row(pool, &row).await;
        }
    }
    let gappy = insert_graph(pool, project, "gappy").await;
    insert_phase(pool, gappy, 0, "implement", 1, 4).await;
    insert_phase(pool, gappy, 5, "docs", 1, 1).await;
    insert_phase(pool, gappy, 9, "review", 1, 1).await;
    let gap = insert_graph(pool, project, "gap-no-implement").await;
    insert_phase(pool, gap, 0, "draft", 1, 2).await;
    insert_phase(pool, gap, 4, "review", 1, 1).await;
    graphs.extend([gappy, gap]);

    MIGRATOR.run(pool).await.expect("apply 0020");

    let mut total = 0;
    for graph in graphs {
        let rows: Vec<(uuid::Uuid, i32, String, i32)> = sqlx::query_as(
            "SELECT id, position, name, retry_limit FROM step_graph_phase WHERE graph_id = $1",
        )
        .bind(graph)
        .fetch_all(pool)
        .await
        .expect("read the graph's phases");
        let phases: Vec<htui_core::model::StepGraphPhase> = rows
            .into_iter()
            .map(|(id, position, name, retry_limit)| {
                let seed = htui_core::seed::PhaseSeed {
                    name: "unused",
                    input_kinds: &[],
                    gate_hard: false,
                };
                let mut row = htui_core::seed::phase_row(
                    htui_core::model::PhaseId::from_uuid(id),
                    htui_core::model::StepGraphId::from_uuid(graph),
                    position,
                    &seed,
                    at_2026(),
                );
                row.name = name;
                row.retry_limit = retry_limit;
                row
            })
            .collect();
        let mut derived: Vec<(uuid::Uuid, uuid::Uuid, String, Option<i32>)> =
            htui_core::seed::default_edges(&phases, htui_core::model::EdgeId::new)
                .into_iter()
                .map(|edge| {
                    (
                        edge.from.as_uuid(),
                        edge.to.as_uuid(),
                        edge.kind.as_str().to_owned(),
                        edge.loop_limit,
                    )
                })
                .collect();
        derived.sort();
        let mut backfilled: Vec<(uuid::Uuid, uuid::Uuid, String, Option<i32>)> = sqlx::query_as(
            "SELECT from_phase_id, to_phase_id, kind, loop_limit FROM step_graph_edge \
             WHERE graph_id = $1",
        )
        .bind(graph)
        .fetch_all(pool)
        .await
        .expect("read the graph's edges");
        backfilled.sort();
        assert_eq!(
            backfilled, derived,
            "graph {graph}: the 0020 backfill is seed::default_edges"
        );
        total += derived.len();
    }
    assert_eq!(total, 19, "14 seeded + 3 gappy + 2 gap-no-implement");

    db.drop_db().await;
}

/// MOD-138's ten probe graphs (blueprint §T3.2), raw-seeded at v22 under `project`; answers
/// the graph ids by name. `feature` is already default-edged; `appended` gained `docs` with no
/// edge; `renamed` loops `review → plan` where the rule says `review → implement`; `gappy` has
/// positions 0/5/9 and no edges; `authored` carries an odd `next`, an `if` and a `fails`; `asks`
/// an `asks_you`; `solo` is one `review`; `empty` has no phases; `palette` has a palette phase
/// between `plan` and `review`, and `palette-review`'s `review` is a palette phase. Both palette
/// graphs carry the drifted edges a pre-A5 writer left on them (into, out of and looping onto the
/// palette phase), which 0023 must delete and link past.
async fn seed_0023_probe_graphs(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
) -> std::collections::BTreeMap<&'static str, uuid::Uuid> {
    let edge = |graph: uuid::Uuid,
                from: uuid::Uuid,
                to: uuid::Uuid,
                kind: &'static str,
                predicate: Option<serde_json::Value>,
                limit: Option<i32>| async move {
        try_edge(pool, graph, from, to, kind, predicate, limit)
            .await
            .unwrap_or_else(|err| panic!("insert a `{kind}` edge: {err}"));
    };
    let mut graphs = std::collections::BTreeMap::new();

    let feature = insert_graph(pool, project, "feature").await;
    let prd = insert_phase(pool, feature, 0, "prd", 1, 1).await;
    let plan = insert_phase(pool, feature, 1, "plan", 1, 1).await;
    let implement = insert_phase(pool, feature, 2, "implement", 1, 3).await;
    let review = insert_phase(pool, feature, 3, "review", 1, 1).await;
    edge(feature, prd, plan, "next", None, None).await;
    edge(feature, plan, implement, "next", None, None).await;
    edge(feature, implement, review, "next", None, None).await;
    edge(
        feature,
        review,
        implement,
        "changes_requested",
        None,
        Some(3),
    )
    .await;
    graphs.insert("feature", feature);

    let appended = insert_graph(pool, project, "appended").await;
    let implement = insert_phase(pool, appended, 0, "implement", 1, 2).await;
    let review = insert_phase(pool, appended, 1, "review", 1, 1).await;
    insert_phase(pool, appended, 2, "docs", 1, 1).await;
    edge(appended, implement, review, "next", None, None).await;
    edge(
        appended,
        review,
        implement,
        "changes_requested",
        None,
        Some(2),
    )
    .await;
    graphs.insert("appended", appended);

    let renamed = insert_graph(pool, project, "renamed").await;
    let plan = insert_phase(pool, renamed, 0, "plan", 1, 1).await;
    let implement = insert_phase(pool, renamed, 1, "implement", 1, 2).await;
    let review = insert_phase(pool, renamed, 2, "review", 1, 1).await;
    edge(renamed, plan, implement, "next", None, None).await;
    edge(renamed, implement, review, "next", None, None).await;
    edge(renamed, review, plan, "changes_requested", None, Some(1)).await;
    graphs.insert("renamed", renamed);

    let gappy = insert_graph(pool, project, "gappy").await;
    insert_phase(pool, gappy, 0, "implement", 1, 4).await;
    insert_phase(pool, gappy, 5, "docs", 1, 1).await;
    insert_phase(pool, gappy, 9, "review", 1, 1).await;
    graphs.insert("gappy", gappy);

    let authored = insert_graph(pool, project, "authored").await;
    let x = insert_phase(pool, authored, 0, "x", 1, 1).await;
    let y = insert_phase(pool, authored, 1, "y", 1, 1).await;
    let z = insert_phase(pool, authored, 2, "z", 1, 1).await;
    edge(authored, x, z, "next", None, None).await;
    edge(
        authored,
        y,
        z,
        "if",
        Some(serde_json::json!({"verify": "passed"})),
        None,
    )
    .await;
    edge(authored, z, x, "fails", None, Some(1)).await;
    graphs.insert("authored", authored);

    let asks = insert_graph(pool, project, "asks").await;
    let p = insert_phase(pool, asks, 0, "p", 1, 1).await;
    let q = insert_phase(pool, asks, 1, "q", 1, 1).await;
    edge(asks, p, q, "next", None, None).await;
    edge(asks, q, p, "asks_you", None, None).await;
    graphs.insert("asks", asks);

    let solo = insert_graph(pool, project, "solo").await;
    insert_phase(pool, solo, 0, "review", 1, 1).await;
    graphs.insert("solo", solo);

    // A palette node has no edges (MOD-137 rule e): the chain runs past `spare`, and `review`'s
    // fallback loop skips it for `plan`. In `palette-review` the palette node is the review.
    // Before A5 a phase flipped to palette kept its edges, so both graphs start drifted: edges
    // into, out of and looping onto the palette phase, all of which 0023 deletes.
    let palette = insert_graph(pool, project, "palette").await;
    let plan = insert_phase(pool, palette, 0, "plan", 1, 2).await;
    let spare = insert_phase(pool, palette, 1, "spare", 1, 1).await;
    let review = insert_phase(pool, palette, 2, "review", 1, 1).await;
    edge(palette, plan, spare, "next", None, None).await;
    edge(palette, spare, review, "next", None, None).await;
    edge(palette, review, spare, "changes_requested", None, Some(1)).await;
    graphs.insert("palette", palette);
    let palette_review = insert_graph(pool, project, "palette-review").await;
    let implement = insert_phase(pool, palette_review, 0, "implement", 1, 1).await;
    let parked = insert_phase(pool, palette_review, 1, "review", 1, 1).await;
    edge(palette_review, implement, parked, "next", None, None).await;
    graphs.insert("palette-review", palette_review);
    sqlx::query("UPDATE step_graph_phase SET palette = true WHERE id = ANY($1)")
        .bind(vec![spare, parked])
        .execute(pool)
        .await
        .expect("mark the palette phases");

    graphs.insert("empty", insert_graph(pool, project, "empty").await);
    graphs
}

/// A graph's edges by id, as `(id, from, to, kind, loop_limit)`.
async fn edge_rows(
    pool: &sqlx::PgPool,
    graph: uuid::Uuid,
) -> Vec<(uuid::Uuid, uuid::Uuid, uuid::Uuid, String, Option<i32>)> {
    sqlx::query_as(
        "SELECT id, from_phase_id, to_phase_id, kind, loop_limit FROM step_graph_edge \
         WHERE graph_id = $1 ORDER BY id",
    )
    .bind(graph)
    .fetch_all(pool)
    .await
    .expect("read the graph's edges")
}

/// MOD-138 plan D8 (blueprint §T3.2): `0023_default_edges_repair.sql` re-derives every graph
/// without an `if`, `asks_you` or `fails` edge and leaves an authored graph exactly as it is,
/// edge ids included; no revision moves. Staged at v22 with the ten probe graphs; the plain
/// `run` then applies 0023. The expected rows are the blueprint's probe, verbatim, plus the two
/// palette graphs (a palette node has no edges, MOD-137 rule e).
#[tokio::test]
async fn migration_0023_repairs_drifted_graphs_and_leaves_authored_ones() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(22, &db.pool)
        .await
        .expect("apply 0001 through 0022");
    let pool = &db.pool;
    let user = insert_user(pool, "repair").await;
    let project = insert_project(pool, user, "repairs").await;
    let graphs = seed_0023_probe_graphs(pool, project).await;
    let authored_before = edge_rows(pool, graphs["authored"]).await;
    let asks_before = edge_rows(pool, graphs["asks"]).await;

    MIGRATOR.run(pool).await.expect("apply 0023");

    let edge = |graph: &str, from: &str, to: &str, kind: &str, limit: Option<i32>| {
        (
            graph.to_owned(),
            from.to_owned(),
            to.to_owned(),
            kind.to_owned(),
            limit,
        )
    };
    let (next, loops) = ("next", "changes_requested");
    assert_eq!(
        edge_names(pool).await,
        vec![
            edge("appended", "implement", "review", next, None),
            edge("appended", "review", "implement", loops, Some(2)),
            edge("appended", "review", "docs", next, None),
            edge("asks", "p", "q", next, None),
            edge("asks", "q", "p", "asks_you", None),
            edge("authored", "x", "z", next, None),
            edge("authored", "y", "z", "if", None),
            edge("authored", "z", "x", "fails", Some(1)),
            edge("feature", "prd", "plan", next, None),
            edge("feature", "plan", "implement", next, None),
            edge("feature", "implement", "review", next, None),
            edge("feature", "review", "implement", loops, Some(3)),
            edge("gappy", "implement", "docs", next, None),
            edge("gappy", "docs", "review", next, None),
            edge("gappy", "review", "implement", loops, Some(4)),
            edge("palette", "plan", "review", next, None),
            edge("palette", "review", "plan", loops, Some(2)),
            edge("renamed", "plan", "implement", next, None),
            edge("renamed", "implement", "review", next, None),
            edge("renamed", "review", "implement", loops, Some(2)),
        ],
        "the probe's 20 rows: drifted graphs re-derived, authored ones untouched, no edge on a \
         palette node, solo, palette-review and empty without edges"
    );
    assert_eq!(
        edge_rows(pool, graphs["authored"]).await,
        authored_before,
        "`authored` keeps its edges, ids included"
    );
    assert_eq!(
        edge_rows(pool, graphs["asks"]).await,
        asks_before,
        "`asks` keeps its edges, ids included"
    );
    let predicate: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT predicate FROM step_graph_edge WHERE graph_id = $1 AND kind = 'if'",
    )
    .bind(graphs["authored"])
    .fetch_one(pool)
    .await
    .expect("read the `if` predicate");
    assert_eq!(
        predicate,
        Some(serde_json::json!({"verify": "passed"})),
        "the authored predicate is kept"
    );
    let revisions: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT revision FROM step_graph")
        .fetch_all(pool)
        .await
        .expect("read revisions");
    assert_eq!(revisions, vec![0], "0023 bumps no revision");

    db.drop_db().await;
}

/// MOD-138 plan D8 (blueprint §T3.2): the 0023 repair and [`htui_core::seed::default_edges`] are
/// one rule in two places, pinned equal, the `migration_0020_backfill_equals_default_edges`
/// shape. Per repaired probe graph, the stored `(from, to, kind, loop_limit)` set equals what
/// `default_edges` derives from the same phase rows, palette phases left out (as
/// `default_edges_follow` leaves them out). Then the file runs a second time, raw in
/// one transaction as sqlx runs it: the same rows (idempotent).
#[tokio::test]
async fn migration_0023_equals_default_edges() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(22, &db.pool)
        .await
        .expect("apply 0001 through 0022");
    let pool = &db.pool;
    let user = insert_user(pool, "repair").await;
    let project = insert_project(pool, user, "repairs").await;
    let graphs = seed_0023_probe_graphs(pool, project).await;

    MIGRATOR.run(pool).await.expect("apply 0023");

    let mut total = 0;
    for name in [
        "feature",
        "appended",
        "renamed",
        "gappy",
        "solo",
        "empty",
        "palette",
        "palette-review",
    ] {
        let graph = graphs[name];
        let rows: Vec<(uuid::Uuid, i32, String, i32)> = sqlx::query_as(
            "SELECT id, position, name, retry_limit FROM step_graph_phase \
             WHERE graph_id = $1 AND NOT palette",
        )
        .bind(graph)
        .fetch_all(pool)
        .await
        .expect("read the graph's phases");
        let phases: Vec<htui_core::model::StepGraphPhase> = rows
            .into_iter()
            .map(|(id, position, name, retry_limit)| {
                let seed = htui_core::seed::PhaseSeed {
                    name: "unused",
                    input_kinds: &[],
                    gate_hard: false,
                };
                let mut row = htui_core::seed::phase_row(
                    htui_core::model::PhaseId::from_uuid(id),
                    htui_core::model::StepGraphId::from_uuid(graph),
                    position,
                    &seed,
                    at_2026(),
                );
                row.name = name;
                row.retry_limit = retry_limit;
                row
            })
            .collect();
        let mut derived: Vec<(uuid::Uuid, uuid::Uuid, String, Option<i32>)> =
            htui_core::seed::default_edges(&phases, htui_core::model::EdgeId::new)
                .into_iter()
                .map(|edge| {
                    (
                        edge.from.as_uuid(),
                        edge.to.as_uuid(),
                        edge.kind.as_str().to_owned(),
                        edge.loop_limit,
                    )
                })
                .collect();
        derived.sort();
        let mut repaired: Vec<(uuid::Uuid, uuid::Uuid, String, Option<i32>)> =
            edge_rows(pool, graph)
                .await
                .into_iter()
                .map(|(_, from, to, kind, limit)| (from, to, kind, limit))
                .collect();
        repaired.sort();
        assert_eq!(
            repaired, derived,
            "graph `{name}`: the 0023 repair is seed::default_edges"
        );
        total += derived.len();
    }
    assert_eq!(
        total, 15,
        "4 feature + 3 appended + 3 renamed + 3 gappy + 2 palette"
    );

    let once = edge_names(pool).await;
    let mut tx = pool.begin().await.expect("begin the second application");
    sqlx::raw_sql(include_str!(
        "../../migrations/0023_default_edges_repair.sql"
    ))
    .execute(&mut *tx)
    .await
    .expect("apply 0023 again");
    tx.commit().await.expect("commit the second application");
    assert_eq!(
        edge_names(pool).await,
        once,
        "a second application writes the same rows"
    );

    db.drop_db().await;
}

/// MOD-137 plan D7: `0020_step_graph_v2.sql` marks a v19 phase with `fan_out > 1` `compete` and
/// every other `none`; `palette` is false and `plan_scope` plus the seven divide columns are
/// `NULL` on every existing row.
#[tokio::test]
async fn migration_0020_marks_fanned_out_phases_compete() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(19, &db.pool)
        .await
        .expect("apply 0001 through 0019");
    let pool = &db.pool;
    let user = insert_user(pool, "split").await;
    let project = insert_project(pool, user, "split").await;
    let graph = insert_graph(pool, project, "fanned").await;
    insert_phase(pool, graph, 0, "plan", 1, 1).await;
    insert_phase(pool, graph, 1, "implement", 2, 1).await;
    insert_phase(pool, graph, 2, "polish", 3, 1).await;

    MIGRATOR.run(pool).await.expect("apply 0020");

    let rows: Vec<(String, String, bool, bool)> = sqlx::query_as(
        "SELECT name, split, palette, \
                plan_scope IS NULL AND planner_persona_id IS NULL AND planner_agent_id IS NULL \
            AND planner_model IS NULL AND integrate_persona_id IS NULL \
            AND integrate_agent_id IS NULL AND integrate_model IS NULL AND max_parts IS NULL \
           FROM step_graph_phase ORDER BY position",
    )
    .fetch_all(pool)
    .await
    .expect("read the phases");
    let row = |name: &str, split: &str| (name.to_owned(), split.to_owned(), false, true);
    assert_eq!(
        rows,
        vec![
            row("plan", "none"),
            row("implement", "compete"),
            row("polish", "compete")
        ],
        "fan_out > 1 is compete, the rest none; no palette, no plan_scope, no divide columns"
    );

    db.drop_db().await;
}

/// MOD-137 plan D7 (blueprint T1.3): the new phase CHECKs refuse what they should, each by name,
/// and a `divide` node may carry its planner columns.
#[tokio::test]
async fn migration_0020_phase_checks_refuse_what_they_should() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = insert_user(pool, "checks").await;
    let project = insert_project(pool, user, "checks").await;
    let graph = insert_graph(pool, project, "checked").await;
    let phase = insert_phase(pool, graph, 0, "plan", 1, 1).await;
    let wide = insert_phase(pool, graph, 1, "implement", 1, 1).await;

    let set = |sql: &'static str, id: uuid::Uuid| {
        let pool = pool.clone();
        async move { sqlx::query(sql).bind(id).execute(&pool).await }
    };
    assert_refused(
        set(
            "UPDATE step_graph_phase SET split = 'compete' WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_split_fan_out",
        "compete with fan_out 1",
    );
    assert_refused(
        set(
            "UPDATE step_graph_phase SET fan_out = 2 WHERE id = $1",
            wide,
        )
        .await,
        "23514",
        "ck_phase_split_fan_out",
        "fan_out 2 left at split none",
    );
    set(
        "UPDATE step_graph_phase SET fan_out = 2, split = 'compete' WHERE id = $1",
        wide,
    )
    .await
    .expect("fan_out 2 with split compete is admitted");
    assert_refused(
        set(
            "UPDATE step_graph_phase SET split = 'spread' WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_split",
        "an unknown split",
    );
    assert_refused(
        set(
            "UPDATE step_graph_phase SET plan_scope = 'world' WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_plan_scope",
        "an unknown plan_scope",
    );
    set(
        "UPDATE step_graph_phase SET plan_scope = 'parts' WHERE id = $1",
        phase,
    )
    .await
    .expect("a known plan_scope is admitted on any node");
    assert_refused(
        set(
            "UPDATE step_graph_phase SET max_parts = 2 WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_divide_columns",
        "max_parts on a none node",
    );
    assert_refused(
        set(
            "UPDATE step_graph_phase SET planner_model = 'm' WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_divide_columns",
        "a planner column on a none node",
    );
    set(
        "UPDATE step_graph_phase SET split = 'divide', max_parts = 2, planner_model = 'm', \
         integrate_model = 'n' WHERE id = $1",
        phase,
    )
    .await
    .expect("a divide node carries its planner and integrate columns");
    assert_refused(
        set(
            "UPDATE step_graph_phase SET max_parts = 0 WHERE id = $1",
            phase,
        )
        .await,
        "23514",
        "ck_phase_max_parts",
        "max_parts 0 on a divide node",
    );
    let unknown = uuid::Uuid::now_v7();
    assert_refused(
        sqlx::query("UPDATE step_graph_phase SET planner_persona_id = $2 WHERE id = $1")
            .bind(phase)
            .bind(unknown)
            .execute(pool)
            .await,
        "23503",
        "fk_step_graph_phase_planner_persona",
        "a planner persona that names no persona",
    );
    assert_refused(
        sqlx::query("UPDATE step_graph_phase SET integrate_agent_id = $2 WHERE id = $1")
            .bind(phase)
            .bind(unknown)
            .execute(pool)
            .await,
        "23503",
        "fk_step_graph_phase_integrate_agent",
        "an integrate agent that names no agent",
    );

    db.drop_db().await;
}

/// MOD-137 plan D3, D5: at most one owner (`ck_step_graph_owner`), names unique per scope through
/// one partial index each, the same name free across the three scopes, an override only in a
/// project, `revision` 0 by default, and a workspace delete takes its graphs.
#[tokio::test]
async fn migration_0020_owner_scope_refuses_what_it_should() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = insert_user(pool, "scope").await;
    let project = insert_project(pool, user, "scoped").await;
    let workspace = insert_workspace(pool, user, "scoped").await;

    assert_refused(
        try_scoped_graph(pool, Some(project), Some(workspace), "both", false).await,
        "23514",
        "ck_step_graph_owner",
        "a graph with both owners",
    );
    let in_project = try_scoped_graph(pool, Some(project), None, "flow", false)
        .await
        .expect("a project graph");
    let in_workspace = try_scoped_graph(pool, None, Some(workspace), "flow", false)
        .await
        .expect("the same name in a workspace");
    let in_library = try_scoped_graph(pool, None, None, "flow", false)
        .await
        .expect("the same name in the library");
    assert_refused(
        try_scoped_graph(pool, Some(project), None, "flow", false).await,
        "23505",
        "uq_step_graph_project_name",
        "a duplicate name in one project",
    );
    assert_refused(
        try_scoped_graph(pool, None, Some(workspace), "flow", false).await,
        "23505",
        "uq_step_graph_workspace_name",
        "a duplicate name in one workspace",
    );
    assert_refused(
        try_scoped_graph(pool, None, None, "flow", false).await,
        "23505",
        "uq_step_graph_library_name",
        "a duplicate name in the library",
    );
    let other = insert_project(pool, user, "other").await;
    try_scoped_graph(pool, Some(other), None, "flow", false)
        .await
        .expect("the same name in another project");
    assert_refused(
        try_scoped_graph(pool, None, None, "FEAT-1-override", true).await,
        "23514",
        "ck_step_graph_override_in_project",
        "an override in the library",
    );
    assert_refused(
        try_scoped_graph(pool, None, Some(workspace), "FEAT-1-override", true).await,
        "23514",
        "ck_step_graph_override_in_project",
        "an override in a workspace",
    );
    try_scoped_graph(pool, Some(project), None, "FEAT-1-override", true)
        .await
        .expect("an override in a project");

    let revisions: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT revision FROM step_graph")
        .fetch_all(pool)
        .await
        .expect("read revisions");
    assert_eq!(revisions, vec![0], "revision defaults to 0");

    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(workspace)
        .execute(pool)
        .await
        .expect("delete the workspace");
    let left: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM step_graph WHERE id = ANY($1) ORDER BY id")
            .bind(vec![in_project, in_workspace, in_library])
            .fetch_all(pool)
            .await
            .expect("read the graphs left");
    let mut kept = vec![in_project, in_library];
    kept.sort();
    assert_eq!(
        left, kept,
        "the workspace's graph went with it; the others stay"
    );

    db.drop_db().await;
}

/// MOD-137 plan D6, D8: an edge never points into another graph (the composite foreign keys over
/// `uq_step_graph_phase_graph_id`), every edge CHECK refuses by name, a phase delete takes its
/// edges and parts, and a graph delete takes the rest.
#[tokio::test]
async fn migration_0020_edges_stay_inside_their_graph() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = insert_user(pool, "edges").await;
    let project = insert_project(pool, user, "edges").await;
    let graph = insert_graph(pool, project, "inside").await;
    let a0 = insert_phase(pool, graph, 0, "a0", 1, 1).await;
    let a1 = insert_phase(pool, graph, 1, "a1", 1, 1).await;
    let a2 = insert_phase(pool, graph, 2, "a2", 1, 1).await;
    let elsewhere = insert_graph(pool, project, "elsewhere").await;
    let b0 = insert_phase(pool, elsewhere, 0, "b0", 1, 1).await;

    assert_refused(
        try_edge(pool, graph, a0, b0, "next", None, None).await,
        "23503",
        "fk_step_graph_edge_to",
        "an edge into another graph",
    );
    assert_refused(
        try_edge(pool, graph, b0, a0, "next", None, None).await,
        "23503",
        "fk_step_graph_edge_from",
        "an edge out of another graph",
    );
    assert_refused(
        try_edge(pool, graph, a0, a1, "jump", None, None).await,
        "23514",
        "ck_step_graph_edge_kind",
        "an unknown edge kind",
    );
    assert_refused(
        try_edge(pool, graph, a0, a1, "if", None, None).await,
        "23514",
        "ck_step_graph_edge_predicate",
        "an if edge without a predicate",
    );
    assert_refused(
        try_edge(
            pool,
            graph,
            a0,
            a1,
            "next",
            Some(json!({"field": "x"})),
            None,
        )
        .await,
        "23514",
        "ck_step_graph_edge_predicate",
        "a next edge with a predicate",
    );
    assert_refused(
        try_edge(pool, graph, a0, a1, "next", None, Some(-1)).await,
        "23514",
        "ck_step_graph_edge_loop_limit",
        "a negative loop_limit",
    );
    for kind in ["changes_requested", "fails"] {
        assert_refused(
            try_edge(pool, graph, a1, a0, kind, None, None).await,
            "23514",
            "ck_step_graph_edge_loop_limit_required",
            &format!("a {kind} edge without a loop_limit"),
        );
    }
    assert_refused(
        try_edge(pool, graph, a0, a0, "next", None, None).await,
        "23514",
        "ck_step_graph_edge_not_self",
        "an edge from a phase to itself",
    );

    try_edge(pool, graph, a0, a1, "next", None, None)
        .await
        .expect("a next edge");
    try_edge(pool, graph, a1, a2, "if", Some(json!({"field": "x"})), None)
        .await
        .expect("an if edge with a predicate");
    try_edge(pool, graph, a2, a0, "asks_you", None, None)
        .await
        .expect("an asks_you edge needs no loop_limit");
    try_edge(pool, graph, a2, a1, "fails", None, Some(0))
        .await
        .expect("a fails edge with loop_limit 0");
    assert_refused(
        try_edge(pool, graph, a0, a1, "next", None, None).await,
        "23505",
        "uq_step_graph_edge",
        "a duplicate edge",
    );
    try_edge(pool, graph, a0, a1, "asks_you", None, None)
        .await
        .expect("the same pair under another kind");

    let part = |phase: uuid::Uuid, position: i32, key: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO phase_part (phase_id, position, key, title) VALUES ($1, $2, $3, $3)",
            )
            .bind(phase)
            .bind(position)
            .bind(key)
            .execute(&pool)
            .await
        }
    };
    part(a1, 0, "ui").await.expect("a part");
    part(a2, 0, "ui")
        .await
        .expect("the same key on another phase");
    assert_refused(
        part(a1, 1, "ui").await,
        "23505",
        "uq_phase_part_key",
        "a duplicate part key in one phase",
    );
    assert_refused(
        part(a1, 0, "api").await,
        "23505",
        "pk_phase_part",
        "a duplicate part position in one phase",
    );
    let defaults: (String, Vec<String>, Option<String>) =
        sqlx::query_as("SELECT brief, owned_paths, acceptance FROM phase_part WHERE phase_id = $1")
            .bind(a1)
            .fetch_one(pool)
            .await
            .expect("read the part");
    assert_eq!(
        defaults,
        (String::new(), Vec::new(), None),
        "a part defaults to an empty brief, no owned paths and no acceptance"
    );

    let count_in = |sql: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .bind(graph)
                .fetch_one(&pool)
                .await
                .expect("count")
        }
    };
    let edges_sql = "SELECT count(*) FROM step_graph_edge WHERE graph_id = $1";
    assert_eq!(count_in(edges_sql).await, 5, "five edges stand");

    sqlx::query("DELETE FROM step_graph_phase WHERE id = $1")
        .bind(a1)
        .execute(pool)
        .await
        .expect("delete a1");
    assert_eq!(
        edge_names(pool).await,
        vec![(
            "inside".to_owned(),
            "a2".to_owned(),
            "a0".to_owned(),
            "asks_you".to_owned(),
            None
        )],
        "deleting a1 takes every edge from or to it"
    );
    let parts: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT phase_id FROM phase_part")
        .fetch_all(pool)
        .await
        .expect("read the parts");
    assert_eq!(parts, vec![a2], "deleting a1 takes its part");

    sqlx::query("DELETE FROM step_graph WHERE id = $1")
        .bind(graph)
        .execute(pool)
        .await
        .expect("delete the graph");
    assert_eq!(
        common::count(pool, "step_graph_edge").await,
        0,
        "the graph took its edges"
    );
    assert_eq!(
        common::count(pool, "phase_part").await,
        0,
        "the graph took its parts"
    );

    db.drop_db().await;
}

/// MOD-146 plan D3: the six rows 0021 inserts are `htui_core::seed::PROJECT_TYPES` verbatim, in
/// slug byte order, each a built-in with no recipe, version 1 and no author.
#[tokio::test]
async fn migration_0021_seeds_the_six_builtin_types_verbatim() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    type Row = (String, String, String, bool, bool, bool, bool, i32, bool);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT slug, name, description, coding, builtin, selectable, seed IS NULL, \
                seed_version, created_by IS NULL \
           FROM project_type ORDER BY slug COLLATE \"C\"",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read project_type");
    let expected: Vec<Row> = htui_core::seed::PROJECT_TYPES
        .iter()
        .map(|builtin| {
            (
                builtin.slug.to_owned(),
                builtin.name.to_owned(),
                builtin.description.to_owned(),
                builtin.coding,
                true,
                builtin.selectable,
                true,
                1,
                true,
            )
        })
        .collect();
    assert_eq!(
        rows, expected,
        "0021's rows are seed::PROJECT_TYPES byte for byte"
    );

    db.drop_db().await;
}

/// MOD-146 plan D1, D7 (blueprint F-7): `fk_project_type` refuses an unknown `project.type`,
/// `chk_project_type_slug` a slug outside `^[a-z][a-z0-9-]{0,31}$`, and `chk_project_type_seed`
/// a user type without a recipe. A user type with one is admitted, and a project can take it.
#[tokio::test]
async fn migration_0021_refuses_an_unknown_type_a_bad_slug_and_a_recipeless_user_type() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "typed").await;

    let err = sqlx::query("UPDATE project SET type = 'nope' WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect_err("an unknown type is refused");
    assert_eq!(
        err.as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("23503"),
        "refused by a foreign key: {err}"
    );
    assert_refused_by(err, "fk_project_type", "project.type = 'nope'");

    for slug in ["Bad", "9lives"] {
        let err =
            sqlx::query("INSERT INTO project_type (slug, name, builtin) VALUES ($1, 'Bad', true)")
                .bind(slug)
                .execute(pool)
                .await
                .expect_err("a slug outside the CHECK is refused");
        assert_refused_by(
            err,
            "chk_project_type_slug",
            &format!("project_type.slug = '{slug}'"),
        );
    }

    let err = sqlx::query("INSERT INTO project_type (slug, name) VALUES ('recipeless', 'R')")
        .execute(pool)
        .await
        .expect_err("a user type without a recipe is refused");
    assert_refused_by(err, "chk_project_type_seed", "a user type with no seed");

    sqlx::query("INSERT INTO project_type (slug, name, seed) VALUES ('custom', 'Custom', '{}')")
        .execute(pool)
        .await
        .expect("a user type with a recipe is admitted");
    sqlx::query("UPDATE project SET type = 'custom' WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project can take a known type");

    db.drop_db().await;
}

/// MOD-137 plan D10: the position and name uniques of `step_graph_phase` are re-created
/// `DEFERRABLE INITIALLY IMMEDIATE` under `uq_` names (the 0001 ones are gone, and so is
/// `step_graph_project_id_name_key`), so one transaction can swap two phases' positions and names
/// under `SET CONSTRAINTS ... DEFERRED`; outside that, and at `SET CONSTRAINTS ALL IMMEDIATE`, a
/// clash is still refused. `uq_step_graph_phase_graph_id`, the edges' key, is not deferrable.
#[tokio::test]
async fn migration_0020_phase_uniques_are_deferrable() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let constraints: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT conname::text, condeferrable, condeferred FROM pg_constraint \
          WHERE conrelid IN ('step_graph'::regclass, 'step_graph_phase'::regclass) \
            AND contype = 'u' ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .expect("read pg_constraint");
    assert_eq!(
        constraints,
        vec![
            ("uq_step_graph_phase_graph_id".to_owned(), false, false),
            ("uq_step_graph_phase_name".to_owned(), true, false),
            ("uq_step_graph_phase_position".to_owned(), true, false),
        ],
        "the two uniques are deferrable but immediate by default, the edges' key is not \
         deferrable, and 0001's three unnamed uniques are gone"
    );
    let indexes: BTreeSet<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = 'public' \
         AND tablename IN ('step_graph', 'step_graph_phase', 'step_graph_edge', 'phase_part')",
    )
    .fetch_all(pool)
    .await
    .expect("read pg_indexes")
    .into_iter()
    .collect();
    for name in [
        "uq_step_graph_project_name",
        "uq_step_graph_workspace_name",
        "uq_step_graph_library_name",
        "idx_step_graph_phase_planner_persona",
        "idx_step_graph_phase_integrate_persona",
        "idx_step_graph_edge_graph",
        "idx_step_graph_edge_to",
        "idx_phase_part_persona",
    ] {
        assert!(
            indexes.contains(name),
            "0020 creates `{name}`, got {indexes:?}"
        );
    }

    let user = insert_user(pool, "swap").await;
    let project = insert_project(pool, user, "swap").await;
    let graph = insert_graph(pool, project, "swapped").await;
    let first = insert_phase(pool, graph, 0, "plan", 1, 1).await;
    let second = insert_phase(pool, graph, 1, "implement", 1, 1).await;
    let move_to = "UPDATE step_graph_phase SET position = $2, name = $3 WHERE id = $1";

    assert_refused(
        sqlx::query("UPDATE step_graph_phase SET position = 1 WHERE id = $1")
            .bind(first)
            .execute(pool)
            .await,
        "23505",
        "uq_step_graph_phase_position",
        "a position clash outside a deferred transaction",
    );

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SET CONSTRAINTS uq_step_graph_phase_position, uq_step_graph_phase_name DEFERRED")
        .execute(&mut *tx)
        .await
        .expect("defer the two uniques");
    for (id, position, name) in [(first, 1, "implement"), (second, 0, "plan")] {
        sqlx::query(move_to)
            .bind(id)
            .bind(position)
            .bind(name)
            .execute(&mut *tx)
            .await
            .expect("move a phase while deferred");
    }
    tx.commit().await.expect("the swap commits");
    let order: Vec<(uuid::Uuid, String)> = sqlx::query_as(
        "SELECT id, name FROM step_graph_phase WHERE graph_id = $1 ORDER BY position",
    )
    .bind(graph)
    .fetch_all(pool)
    .await
    .expect("read the order");
    assert_eq!(
        order,
        vec![(second, "plan".to_owned()), (first, "implement".to_owned())],
        "positions and names swapped in one transaction"
    );

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SET CONSTRAINTS uq_step_graph_phase_position, uq_step_graph_phase_name DEFERRED")
        .execute(&mut *tx)
        .await
        .expect("defer the two uniques");
    sqlx::query("UPDATE step_graph_phase SET position = 0 WHERE id = $1")
        .bind(first)
        .execute(&mut *tx)
        .await
        .expect("a clash waits while deferred");
    assert_refused(
        sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *tx)
            .await,
        "23505",
        "uq_step_graph_phase_position",
        "a real clash, forced at SET CONSTRAINTS ALL IMMEDIATE",
    );
    tx.rollback().await.expect("roll back");

    db.drop_db().await;
}

/// MOD-137 plan D10, repair: a deferrable unique (even `INITIALLY IMMEDIATE`) is checked by an
/// `AFTER ROW` `Unique_ConstraintTrigger_*`, and triggers fire in name order, so every
/// `RI_ConstraintTrigger_c_*` foreign-key check runs first. Before 0020 a phase write that both
/// clashed on position or name and named an unknown persona was refused by the unique; from 0020
/// on the database refuses it by `fk_step_graph_phase_persona`. The schema therefore no longer
/// carries MOD-26 D5's order (the clash before the persona): `PgStore`'s phase writers must decide
/// the clash themselves before the write (MOD-137 blueprint §T2.2). This test pins the database
/// order those writers cannot lean on.
#[tokio::test]
async fn migration_0020_deferrable_uniques_report_after_foreign_keys() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = insert_user(pool, "order").await;
    let project = insert_project(pool, user, "order").await;
    let graph = insert_graph(pool, project, "ordered").await;
    insert_phase(pool, graph, 0, "plan", 1, 1).await;
    let other = insert_phase(pool, graph, 1, "implement", 1, 1).await;
    let unknown = uuid::Uuid::now_v7();
    let insert = "INSERT INTO step_graph_phase (graph_id, position, name, output_kind, \
                  template_name, persona_id) VALUES ($1, $2, $3, 'doc', 'tpl', $4)";

    for (position, name, what) in [(0, "cut", "a taken position"), (9, "plan", "a taken name")] {
        assert_refused(
            sqlx::query(insert)
                .bind(graph)
                .bind(position)
                .bind(name)
                .bind(None::<uuid::Uuid>)
                .execute(pool)
                .await,
            "23505",
            if position == 0 {
                "uq_step_graph_phase_position"
            } else {
                "uq_step_graph_phase_name"
            },
            &format!("an insert with {what}"),
        );
        assert_refused(
            sqlx::query(insert)
                .bind(graph)
                .bind(position)
                .bind(name)
                .bind(unknown)
                .execute(pool)
                .await,
            "23503",
            "fk_step_graph_phase_persona",
            &format!("an insert with {what} naming no persona (the foreign key first)"),
        );
    }
    for (update, what) in [
        (
            "UPDATE step_graph_phase SET position = 0, persona_id = $2 WHERE id = $1",
            "a taken position",
        ),
        (
            "UPDATE step_graph_phase SET name = 'plan', persona_id = $2 WHERE id = $1",
            "a taken name",
        ),
    ] {
        assert_refused(
            sqlx::query(update)
                .bind(other)
                .bind(unknown)
                .execute(pool)
                .await,
            "23503",
            "fk_step_graph_phase_persona",
            &format!("an update to {what} naming no persona (the foreign key first)"),
        );
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM step_graph_phase WHERE graph_id = $1")
        .bind(graph)
        .fetch_one(pool)
        .await
        .expect("count the phases");
    assert_eq!(rows, 2, "nothing was written");

    db.drop_db().await;
}

/// MOD-146 plan D1: `trg_project_type_updated_at` is 0001's `set_updated_at`, BEFORE UPDATE only
/// (0012's persona shape): an explicit INSERT stamp stands, and an UPDATE of a user-defined type
/// moves `updated_at` and leaves `created_at` alone. The item trigger's case,
/// `the_trigger_bumps_updated_at_on_update_only`, one table across.
#[tokio::test]
async fn migration_0021_bumps_a_project_types_updated_at_on_update_only() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let stamp = chrono::DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
        .expect("a literal RFC-3339 timestamp")
        .with_timezone(&chrono::Utc);
    sqlx::query(
        "INSERT INTO project_type (slug, name, seed, created_at, updated_at) \
         VALUES ('custom', 'Custom', '{\"graph\": []}'::jsonb, $1, $1)",
    )
    .bind(stamp)
    .execute(pool)
    .await
    .expect("insert a user-defined type");
    let stamps = || async {
        sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)>(
            "SELECT created_at, updated_at FROM project_type WHERE slug = 'custom'",
        )
        .fetch_one(pool)
        .await
        .expect("read project_type's stamps")
    };
    assert_eq!(
        stamps().await,
        (stamp, stamp),
        "the BEFORE UPDATE trigger leaves an explicit INSERT timestamp alone"
    );

    sqlx::query("UPDATE project_type SET name = 'Renamed' WHERE slug = 'custom'")
        .execute(pool)
        .await
        .expect("update the type");
    let (created, updated) = stamps().await;
    assert_eq!(created, stamp, "an UPDATE leaves created_at alone");
    assert!(
        updated > stamp,
        "trg_project_type_updated_at moves updated_at on UPDATE: {updated}"
    );

    db.drop_db().await;
}

/// Inserts one `memory_entry` (`kind = 'fact'`, `state = 'active'`) and answers its id, or the
/// statement's error for the 0022 refusal tests (MOD-163 plan D1).
async fn insert_memory_entry(
    conn: &mut sqlx::PgConnection,
    project: uuid::Uuid,
    user: uuid::Uuid,
    subject: &str,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by) \
         VALUES ($1, $2, 'fact', $3, 'body', $4)",
    )
    .bind(id)
    .bind(project)
    .bind(subject)
    .bind(user)
    .execute(conn)
    .await?;
    Ok(id)
}

/// MOD-163 plan D4: `uq_memory_entry_live_subject` folds a subject with `lower(btrim())` among a
/// project's live entries. `' foo '` clashes with `'Foo'`; once `'Foo'` is retired the subject is
/// free again; another project's `'FOO'` never clashes.
#[tokio::test]
async fn migration_0022_folds_live_subjects_per_project() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "memory").await;
    let (other, _) = plant_project_kind(pool, user, "memory-other").await;
    let mut conn = pool.acquire().await.expect("acquire");

    let first = insert_memory_entry(&mut conn, project, user, "Foo")
        .await
        .expect("the first live 'Foo' lands");
    let err = insert_memory_entry(&mut conn, project, user, " foo ")
        .await
        .expect_err("a second live entry with the same folded subject is refused");
    assert_refused_by(
        err,
        "uq_memory_entry_live_subject",
        "a live ' foo ' beside 'Foo'",
    );

    sqlx::query("UPDATE memory_entry SET state = 'retired' WHERE id = $1")
        .bind(first)
        .execute(&mut *conn)
        .await
        .expect("retire 'Foo'");
    insert_memory_entry(&mut conn, project, user, " foo ")
        .await
        .expect("a retired entry frees its subject");
    insert_memory_entry(&mut conn, other, user, "FOO")
        .await
        .expect("another project's 'FOO' never clashes");

    drop(conn);
    db.drop_db().await;
}

/// MOD-163 plan D1, D6 (blueprint P-2, P-3): `superseded_by` is set only on a superseded entry
/// (`chk_memory_entry_superseded_by`), and its FK is deferred, so one transaction can move the
/// old entry first and insert its same-subject successor second. A successor that never appears
/// fails `fk_memory_entry_superseded_by` at `COMMIT`.
#[tokio::test]
async fn migration_0022_ties_superseded_by_to_the_superseded_state() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "memory").await;
    let mut conn = pool.acquire().await.expect("acquire");
    let old = insert_memory_entry(&mut conn, project, user, "Foo")
        .await
        .expect("insert 'Foo'");
    let spare = insert_memory_entry(&mut conn, project, user, "Bar")
        .await
        .expect("insert 'Bar'");
    drop(conn);

    let err = sqlx::query("UPDATE memory_entry SET superseded_by = $2 WHERE id = $1")
        .bind(old)
        .bind(spare)
        .execute(pool)
        .await
        .expect_err("superseded_by on an active entry is refused");
    assert_refused_by(
        err,
        "chk_memory_entry_superseded_by",
        "superseded_by on an active row",
    );

    let new = uuid::Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("UPDATE memory_entry SET state = 'superseded', superseded_by = $2 WHERE id = $1")
        .bind(old)
        .bind(new)
        .execute(&mut *tx)
        .await
        .expect("the old entry moves first, naming a successor that does not exist yet");
    sqlx::query(
        "INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by) \
         VALUES ($1, $2, 'fact', ' foo ', 'body', $3)",
    )
    .bind(new)
    .bind(project)
    .bind(user)
    .execute(&mut *tx)
    .await
    .expect("the successor reuses the freed subject");
    tx.commit().await.expect("the deferred FK holds at COMMIT");

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("UPDATE memory_entry SET state = 'superseded', superseded_by = $2 WHERE id = $1")
        .bind(spare)
        .bind(uuid::Uuid::now_v7())
        .execute(&mut *tx)
        .await
        .expect("a deferred FK is not checked at the statement");
    let err = tx
        .commit()
        .await
        .expect_err("a successor that never appears is refused at COMMIT");
    assert_refused_by(
        err,
        "fk_memory_entry_superseded_by",
        "a dangling superseded_by",
    );

    db.drop_db().await;
}

/// MOD-163 plan D1, D5: the text CHECKs count characters, not bytes (`char_length`), and `kind`
/// admits only the four kinds (`memory_entry_kind_check`).
#[tokio::test]
async fn migration_0022_caps_text_in_characters() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "memory").await;
    let mut conn = pool.acquire().await.expect("acquire");

    insert_memory_entry(&mut conn, project, user, &"é".repeat(120))
        .await
        .expect("120 two-byte characters fit the subject");
    let err = insert_memory_entry(&mut conn, project, user, &"é".repeat(121))
        .await
        .expect_err("121 characters do not");
    assert_refused_by(err, "memory_entry_subject_check", "a 121-character subject");

    let err = sqlx::query(
        "INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by) \
         VALUES ($1, $2, 'note', 'kind', 'body', $3)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(project)
    .bind(user)
    .execute(&mut *conn)
    .await
    .expect_err("an unknown kind is refused");
    assert_refused_by(err, "memory_entry_kind_check", "kind = 'note'");

    drop(conn);
    db.drop_db().await;
}

/// The smallest FK chain an `item` row needs (project -> step_graph -> item_kind), under the
/// `created_by` the caller names. Returns `(project, kind)`; the kind's prefix is `RES`.
async fn plant_item_kind(pool: &sqlx::PgPool, user: uuid::Uuid) -> (uuid::Uuid, uuid::Uuid) {
    plant_project_kind(pool, user, "res").await
}

/// [`plant_item_kind`] under a project slug the caller names, so one database can hold several.
async fn plant_project_kind(
    pool: &sqlx::PgPool,
    user: uuid::Uuid,
    slug: &str,
) -> (uuid::Uuid, uuid::Uuid) {
    let project = uuid::Uuid::now_v7();
    let graph = uuid::Uuid::now_v7();
    let kind = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO project (id, slug, name, created_by) VALUES ($1, $2, $2, $3)")
        .bind(project)
        .bind(slug)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert project");
    sqlx::query("INSERT INTO step_graph (id, project_id, name) VALUES ($1, $2, 'default')")
        .bind(graph)
        .bind(project)
        .execute(pool)
        .await
        .expect("insert step_graph");
    sqlx::query(
        "INSERT INTO item_kind (id, project_id, prefix, name, default_graph_id) \
         VALUES ($1, $2, 'RES', 'resolution', $3)",
    )
    .bind(kind)
    .bind(project)
    .bind(graph)
    .execute(pool)
    .await
    .expect("insert item_kind");
    (project, kind)
}

/// MOD-38 (ANA-11 §4.2, blueprint F10): `chk_item_resolution_iff_closed` holds both halves. A
/// `closed` row must say how it closed, and a row that is not closed must not claim a resolution.
#[tokio::test]
async fn item_resolution_iff_closed_rejects_both_halves() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let user = db.store.this_user().as_uuid();
    let (project, kind) = plant_item_kind(&db.pool, user).await;

    let insert = |number: i32, status: &'static str, resolution: Option<&'static str>| {
        sqlx::query(
            "INSERT INTO item (project_id, kind_id, key_prefix, key_number, title, status, \
             resolution, created_by) VALUES ($1, $2, 'RES', $3, 'r', $4, $5, $6)",
        )
        .bind(project)
        .bind(kind)
        .bind(number)
        .bind(status)
        .bind(resolution)
        .bind(user)
        .execute(&db.pool)
    };

    for (number, status, resolution, why) in [
        (1, "closed", None, "a closed row with no resolution"),
        (2, "open", Some("done"), "an open row with a resolution"),
    ] {
        let err = insert(number, status, resolution)
            .await
            .expect_err("the CHECK refuses the row");
        let constraint = err
            .as_database_error()
            .and_then(|e| e.constraint())
            .map(str::to_owned);
        assert_eq!(
            constraint.as_deref(),
            Some("chk_item_resolution_iff_closed"),
            "{why} is refused by the iff constraint, got {err}"
        );
    }

    insert(3, "closed", Some("withdrawn"))
        .await
        .expect("a closed row with a resolution is accepted");
    insert(4, "open", None)
        .await
        .expect("an open row without one is accepted");

    db.drop_db().await;
}

/// MOD-38 (plan D8): every item closed before 0006 closed through the old `-> closed` edges, which
/// only a finished item took, so 0006 backfills `done` before it adds the iff constraint, with
/// `trg_item_updated_at` off so no row's `updated_at` moves. Staged like the 0004 case:
/// `run_to(5)`, plant a closed row, then `run_to(6)` applies 0006 (MOD-9 D69: the plain `run`
/// would apply 0007 too).
#[tokio::test]
async fn closed_rows_backfill_to_done() {
    const PLANTED_AT: &str = "2020-01-02T03:04:05Z";
    let Some(db) = common::bare_db().await else {
        return;
    };

    MIGRATOR
        .run_to(5, &db.pool)
        .await
        .expect("apply 0001 through 0005");
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'backfill')")
        .bind(user)
        .execute(&db.pool)
        .await
        .expect("insert app_user");
    let (project, kind) = plant_item_kind(&db.pool, user).await;
    let mut planted = Vec::new();
    for (number, status) in [(1, "closed"), (2, "open"), (3, "done")] {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, status, \
             created_by, updated_at) VALUES ($1, $2, $3, 'RES', $4, 'r', $5, $6, $7::timestamptz)",
        )
        .bind(id)
        .bind(project)
        .bind(kind)
        .bind(number)
        .bind(status)
        .bind(user)
        .bind(PLANTED_AT)
        .execute(&db.pool)
        .await
        .expect("insert a pre-0006 item");
        planted.push((id, status));
    }

    MIGRATOR.run_to(6, &db.pool).await.expect("apply 0006");

    for (id, status) in planted {
        let (resolution, kept): (Option<String>, bool) = sqlx::query_as(
            "SELECT resolution, updated_at = $2::timestamptz FROM item WHERE id = $1",
        )
        .bind(id)
        .bind(PLANTED_AT)
        .fetch_one(&db.pool)
        .await
        .expect("read item.resolution and updated_at");
        let expected = (status == "closed").then(|| "done".to_owned());
        assert_eq!(
            resolution, expected,
            "a pre-0006 `{status}` row backfills to {expected:?}"
        );
        assert!(
            kept,
            "the backfill leaves a pre-0006 `{status}` row's updated_at at {PLANTED_AT}"
        );
    }
    let enabled: String = sqlx::query_scalar(
        "SELECT tgenabled::text FROM pg_trigger \
          WHERE tgrelid = 'item'::regclass AND tgname = 'trg_item_updated_at'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("read trg_item_updated_at");
    assert_eq!(
        enabled, "O",
        "0006 re-enables trg_item_updated_at after the backfill"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn connect_reports_up_to_date_after_apply() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("connect to the migrated database");
    assert_eq!(connected.migrations, MigrationState::UpToDate);

    db.drop_db().await;
}

#[tokio::test]
async fn connect_reports_pending_on_a_bare_database() {
    let Some(db) = common::bare_db().await else {
        return;
    };

    assert_eq!(
        db.migrations_at_connect,
        MigrationState::Pending(65),
        "sixty-five embedded migrations, none applied (through MOD-136 M4's 0065_coordinator_relays.sql)"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn a_newer_applied_version_is_refused() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (9999, 'from a newer htui', true, '\\x00'::bytea, 0)",
    )
    .execute(&db.pool)
    .await
    .expect("plant a newer applied migration");

    let err = PgStore::connect(&db.url, &db.identity)
        .await
        .expect_err("a newer schema is refused, not adopted");
    match &err {
        StoreError::Backend(text) => assert!(
            text.contains("schema is newer"),
            "the refusal names the reason, got {text}"
        ),
        other => panic!("expected StoreError::Backend, got {other:?}"),
    }

    db.drop_db().await;
}

#[tokio::test]
async fn a_checksum_mismatch_is_refused() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\xdeadbeef'::bytea WHERE version = 1")
        .execute(&db.pool)
        .await
        .expect("corrupt the recorded checksum");

    let err = PgStore::connect(&db.url, &db.identity)
        .await
        .expect_err("a modified migration is refused");
    match &err {
        StoreError::Backend(text) => assert!(
            text.contains("checksum"),
            "the refusal names the reason, got {text}"
        ),
        other => panic!("expected StoreError::Backend, got {other:?}"),
    }

    db.drop_db().await;
}

/// The stored `htui_target_version` document, if any (MOD-40 plan D9).
async fn target(pool: &sqlx::PgPool) -> Option<serde_json::Value> {
    sqlx::query_scalar("SELECT value FROM app_setting WHERE key = $1")
        .bind(TARGET_VERSION_KEY)
        .fetch_optional(pool)
        .await
        .expect("read the target version")
}

/// Plants `value` as the target, over whatever is stored: another box's newer build, or a hand
/// edit.
async fn plant_target(pool: &sqlx::PgPool, value: serde_json::Value) {
    sqlx::query(
        "INSERT INTO app_setting (key, value) VALUES ($1, $2) \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(TARGET_VERSION_KEY)
    .bind(value)
    .execute(pool)
    .await
    .expect("plant a target version");
}

/// How many tables the `public` schema holds.
async fn public_tables(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")
        .fetch_one(pool)
        .await
        .expect("count the public tables")
}

/// MOD-40 plan D8, `R-STO-5` as amended: a headless connect over a pending schema refuses with
/// the count and applies nothing, and over a database with no migrations table it does not even
/// create one (blueprint F-22: a role without `CREATE` could not).
#[tokio::test]
async fn a_headless_connect_never_migrates() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    assert_eq!(
        db.migrations_at_connect,
        MigrationState::Pending(65),
        "sixty-five embedded migrations, through MOD-136 M4's 0065_coordinator_relays.sql"
    );

    let refused = PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect_err("a pending schema is refused");
    assert_eq!(
        refused,
        HeadlessError::MigrationsPending(65),
        "every one of the sixty-five, through MOD-136 M4's 0065_coordinator_relays.sql, is pending"
    );
    assert_eq!(
        common::count(&db.pool, "_sqlx_migrations").await,
        0,
        "a headless connect applies nothing"
    );
    assert_eq!(
        public_tables(&db.pool).await,
        1,
        "a headless connect applies nothing: the bookkeeping table the TUI's connect made is all"
    );

    sqlx::query("DROP TABLE _sqlx_migrations")
        .execute(&db.pool)
        .await
        .expect("drop the bookkeeping table");
    let refused = PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect_err("no migrations table is every migration pending");
    assert_eq!(
        refused,
        HeadlessError::MigrationsPending(65),
        "every one of the sixty-five, through MOD-136 M4's 0065_coordinator_relays.sql, is pending"
    );
    let absent: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NULL")
        .fetch_one(&db.pool)
        .await
        .expect("ask for the bookkeeping table");
    assert!(
        absent,
        "it does not even create the bookkeeping table (blueprint F-22)"
    );
    assert_eq!(
        public_tables(&db.pool).await,
        0,
        "the schema is still empty"
    );

    db.drop_db().await;
}

/// MOD-40 plan D8: a headless connect refuses what `PgStore::connect` refuses, a newer, dirty or
/// drifted schema, and refuses it before the bootstrap writes anything (blueprint B19).
#[tokio::test]
async fn a_headless_connect_refuses_a_newer_schema() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let boxes = common::count(&db.pool, "box").await;
    let stranger = identity::Identity {
        box_id: BoxId::new(),
        hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
    };
    let refusal = |why: &'static str| {
        let (url, stranger) = (db.url.clone(), stranger.clone());
        async move {
            match PgStore::connect_headless(&url, &stranger, HEADLESS_WAIT, PoolSize::TUI).await {
                Err(HeadlessError::Store(StoreError::Backend(text))) => text,
                other => panic!("expected a store refusal ({why}), got {other:?}"),
            }
        }
    };

    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (9999, 'from a newer htui', true, '\\x00'::bytea, 0)",
    )
    .execute(&db.pool)
    .await
    .expect("plant a newer applied migration");
    let text = refusal("newer").await;
    assert!(text.contains("schema is newer"), "got {text}");
    assert_eq!(
        common::count(&db.pool, "box").await,
        boxes,
        "refused before the bootstrap"
    );
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 9999")
        .execute(&db.pool)
        .await
        .expect("remove the newer migration");

    sqlx::query("UPDATE _sqlx_migrations SET success = false WHERE version = 7")
        .execute(&db.pool)
        .await
        .expect("mark the last migration dirty");
    let text = refusal("dirty").await;
    assert!(text.contains("partially applied"), "got {text}");
    assert_eq!(
        common::count(&db.pool, "box").await,
        boxes,
        "refused before the bootstrap"
    );
    sqlx::query("UPDATE _sqlx_migrations SET success = true WHERE version = 7")
        .execute(&db.pool)
        .await
        .expect("mark it clean again");

    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\xdeadbeef'::bytea WHERE version = 1")
        .execute(&db.pool)
        .await
        .expect("corrupt the recorded checksum");
    let text = refusal("drifted").await;
    assert!(text.contains("checksum"), "got {text}");
    assert_eq!(
        common::count(&db.pool, "box").await,
        boxes,
        "refused before the bootstrap"
    );

    db.drop_db().await;
}

/// MOD-40 plan D9, blueprint B17, B18: every `apply_migrations` raises the target to this build
/// and never lowers it; a malformed or deleted target is written afresh.
#[tokio::test]
async fn applying_migrations_raises_the_target_and_never_lowers_it() {
    let Some(mut db) = common::bare_db().await else {
        return;
    };

    db.store
        .apply_migrations()
        .await
        .expect("apply the embedded migrations");
    assert_eq!(
        target(&db.pool).await,
        Some(json!(HTUI_VERSION)),
        "the first migrator writes its version"
    );
    assert_eq!(db.store.below_target(), None);

    plant_target(&db.pool, json!("0.0.1")).await;
    db.store.apply_migrations().await.expect("apply again");
    assert_eq!(target(&db.pool).await, Some(json!(HTUI_VERSION)), "raised");
    assert_eq!(db.store.below_target(), None);

    plant_target(&db.pool, json!("99.0.0")).await;
    db.store.apply_migrations().await.expect("apply again");
    assert_eq!(
        target(&db.pool).await,
        Some(json!("99.0.0")),
        "never lowered"
    );
    assert_eq!(
        db.store.below_target(),
        Some("99.0.0"),
        "a migrator below the target knows it"
    );

    plant_target(&db.pool, json!(42)).await;
    db.store.apply_migrations().await.expect("apply again");
    assert_eq!(
        target(&db.pool).await,
        Some(json!(HTUI_VERSION)),
        "a malformed target is replaced (blueprint B18)"
    );
    assert_eq!(db.store.below_target(), None);

    sqlx::query("DELETE FROM app_setting WHERE key = $1")
        .bind(TARGET_VERSION_KEY)
        .execute(&db.pool)
        .await
        .expect("delete the target by hand");
    db.store.apply_migrations().await.expect("apply again");
    assert_eq!(
        target(&db.pool).await,
        Some(json!(HTUI_VERSION)),
        "re-inserted"
    );

    assert_eq!(
        common::count(&db.pool, "_sqlx_migrations").await,
        65,
        "the later applies migrate nothing: the sixty-five embedded migrations (through MOD-136 M4's 0065_coordinator_relays.sql) are applied once"
    );

    db.drop_db().await;
}

/// MOD-125 M4 plan D9 (M2 review H1): applying `0037` raises a `0.1.0` target to this build, so a
/// `0.1.0` worker meets `BelowTarget` from then on.
///
/// The target rises only in `apply_migrations`, which the TUI runs only over a pending schema, so
/// a database is raised to `0.2.0` only by applying a migration with a `0.2.0` build: `0033` to
/// `0036` did on `main`, `0037` does on any database still below. The version bump alone refused
/// no `0.1.0` worker.
#[tokio::test]
async fn migration_0037_raises_a_0_1_0_target_so_an_old_worker_is_refused() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    // A database a `0.1.0` build migrated through `0036`: its target, and `0037` not applied.
    plant_target(&db.pool, json!("0.1.0")).await;
    sqlx::query("DROP INDEX idx_run_stopped_box")
        .execute(&db.pool)
        .await
        .expect("roll 0037's index back by hand");
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 37")
        .execute(&db.pool)
        .await
        .expect("roll 0037's bookkeeping row back by hand");

    let mut connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a TUI connect over the rolled-back schema");
    assert_eq!(
        connected.migrations,
        MigrationState::Pending(1),
        "0037_stopped_run_index.sql alone is pending"
    );
    assert_eq!(
        connected.store.below_target(),
        None,
        "this build is above a 0.1.0 target"
    );
    assert_eq!(
        target(&db.pool).await,
        Some(json!("0.1.0")),
        "a connect raises nothing"
    );

    connected
        .store
        .apply_migrations()
        .await
        .expect("apply 0037");
    assert_eq!(
        target(&db.pool).await,
        Some(json!(HTUI_VERSION)),
        "applying 0037 raises the target to this build"
    );
    let version = |text: &str| -> Vec<u64> {
        text.split('.')
            .map(|part| part.parse().expect("a numeric version part"))
            .collect()
    };
    assert!(
        version(HTUI_VERSION) > version("0.1.0"),
        "this build ({HTUI_VERSION}) is above 0.1.0, so a 0.1.0 headless process now meets \
         BelowTarget (headless_checks refuses below the target)"
    );

    let headless = PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect("a headless connect at this build still connects");
    assert_eq!(headless.below_target(), None);

    headless.pool().close().await;
    connected.store.pool().close().await;
    db.drop_db().await;
}

/// MOD-40 plan D9, PRD D3: a headless process below the target refuses before it registers, and
/// refuses a target that is not a version; at or above it, it connects as `connect` does.
#[tokio::test]
async fn a_headless_connect_below_the_target_refuses() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let stranger = identity::Identity {
        box_id: BoxId::new(),
        hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
    };
    let registered = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM box WHERE id = $1")
            .bind(stranger.box_id.as_uuid())
            .fetch_one(&db.pool)
            .await
            .expect("count the stranger's box rows")
    };

    plant_target(&db.pool, json!("99.0.0")).await;
    let refused = PgStore::connect_headless(&db.url, &stranger, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect_err("a build below the target is refused");
    assert_eq!(
        refused,
        HeadlessError::BelowTarget {
            ours: HTUI_VERSION.into(),
            target: "99.0.0".into(),
        }
    );
    assert_eq!(
        registered().await,
        0,
        "refused before the bootstrap: nothing registered"
    );

    plant_target(&db.pool, json!("banana")).await;
    match PgStore::connect_headless(&db.url, &stranger, HEADLESS_WAIT, PoolSize::TUI).await {
        Err(HeadlessError::Store(StoreError::Backend(text))) => assert!(
            text.contains("htui_target_version") && text.contains("not a version"),
            "the refusal names the key and the reason, got {text}"
        ),
        other => panic!("a headless process never guesses a malformed target, got {other:?}"),
    }
    assert_eq!(registered().await, 0, "refused before the bootstrap");

    plant_target(&db.pool, json!(HTUI_VERSION)).await;
    let store = PgStore::connect_headless(&db.url, &stranger, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect("at the target a headless process connects");
    assert_eq!(
        store.this_box(),
        stranger.box_id,
        "at the target it connects and registers as `connect` does"
    );
    assert_eq!(store.below_target(), None);

    plant_target(&db.pool, json!("0.0.1")).await;
    PgStore::connect_headless(&db.url, &stranger, HEADLESS_WAIT, PoolSize::TUI)
        .await
        .expect("above the target a headless process connects");

    db.drop_db().await;
}

/// MOD-41 PRD D7: a headless pool holds exactly the connections its caller asked for, not the
/// TUI's eight (blueprint §13.4).
#[tokio::test]
async fn a_headless_pool_honours_its_size() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let store =
        PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, PoolSize::clamped(3))
            .await
            .expect("a headless connect over an up-to-date schema");
    assert_eq!(
        store.pool().options().get_max_connections(),
        3,
        "the pool is the size `--pool-size` asked for"
    );
    store.pool().close().await;

    db.drop_db().await;
}

/// MOD-41 PRD D7: `--pool-size` is clamped to `2..=8` before the pool is built, so a real connect
/// never holds fewer than two connections or more than the TUI's eight (blueprint §13.4).
#[tokio::test]
async fn a_headless_pool_is_clamped() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    for (requested, used) in [(1, PoolSize::MIN), (64, PoolSize::MAX)] {
        let size = PoolSize::clamped(requested);
        assert_eq!(size.get(), used, "{requested} is clamped to {used}");
        let store = PgStore::connect_headless(&db.url, &db.identity, HEADLESS_WAIT, size)
            .await
            .expect("a headless connect over an up-to-date schema");
        assert_eq!(
            store.pool().options().get_max_connections(),
            used,
            "a pool of {requested} is built with {used} connections"
        );
        store.pool().close().await;
    }

    db.drop_db().await;
}

/// MOD-40 plan D9, PRD D3: a TUI below the target connects, runs and records the target; at it,
/// or over a malformed one, there is nothing to say (blueprint B18).
#[tokio::test]
async fn a_tui_connect_below_the_target_reports_it() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    plant_target(&db.pool, json!("99.0.0")).await;
    let connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a TUI below the target connects");
    assert_eq!(connected.migrations, MigrationState::UpToDate);
    assert_eq!(
        connected.store.below_target(),
        Some("99.0.0"),
        "a TUI runs below the target and knows it (PRD D3)"
    );

    plant_target(&db.pool, json!(HTUI_VERSION)).await;
    let connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a TUI at the target connects");
    assert_eq!(connected.store.below_target(), None);

    plant_target(&db.pool, json!(42)).await;
    let connected = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a TUI over a malformed target connects");
    assert_eq!(
        connected.store.below_target(),
        None,
        "a TUI ignores a malformed target (blueprint B18)"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn the_trigger_bumps_updated_at_on_update_only() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    // The smallest FK chain that reaches `item`: project -> step_graph -> item_kind -> item.
    let user = db.store.this_user().as_uuid();
    let project = uuid::Uuid::now_v7();
    let graph = uuid::Uuid::now_v7();
    let kind = uuid::Uuid::now_v7();
    let item = uuid::Uuid::now_v7();
    let stamp = chrono::DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
        .expect("a literal RFC-3339 timestamp")
        .with_timezone(&chrono::Utc);

    sqlx::query("INSERT INTO project (id, slug, name, created_by) VALUES ($1, 'trg', 'Trg', $2)")
        .bind(project)
        .bind(user)
        .execute(&db.pool)
        .await
        .expect("insert project");
    sqlx::query("INSERT INTO step_graph (id, project_id, name) VALUES ($1, $2, 'default')")
        .bind(graph)
        .bind(project)
        .execute(&db.pool)
        .await
        .expect("insert step_graph");
    sqlx::query(
        "INSERT INTO item_kind (id, project_id, prefix, name, default_graph_id) \
         VALUES ($1, $2, 'TRG', 'trigger', $3)",
    )
    .bind(kind)
    .bind(project)
    .bind(graph)
    .execute(&db.pool)
    .await
    .expect("insert item_kind");
    sqlx::query(
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, created_by, \
         created_at, updated_at) VALUES ($1, $2, $3, 'TRG', 1, 'before', $4, $5, $5)",
    )
    .bind(item)
    .bind(project)
    .bind(kind)
    .bind(user)
    .bind(stamp)
    .execute(&db.pool)
    .await
    .expect("insert item");

    let inserted: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM item WHERE id = $1")
            .bind(item)
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");
    assert_eq!(
        inserted, stamp,
        "the BEFORE UPDATE trigger leaves an explicit INSERT timestamp alone"
    );

    sqlx::query("UPDATE item SET title = 'after' WHERE id = $1")
        .bind(item)
        .execute(&db.pool)
        .await
        .expect("update item");
    let updated: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM item WHERE id = $1")
            .bind(item)
            .fetch_one(&db.pool)
            .await
            .expect("read updated_at");
    assert!(
        updated > inserted,
        "every UPDATE gets clock_timestamp(), which is what the cache cursor rides on"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn seed_is_idempotent() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    // `apply_migrations` already seeded once; this is the second and third pass.
    let first = db.store.seed_if_empty().await.expect("seed once more");
    let second = db.store.seed_if_empty().await.expect("and again");
    assert_eq!(first, second, "seeding twice yields the same app_user");
    assert_eq!(
        first,
        db.store.this_user(),
        "the store points at the seeded user"
    );

    assert_eq!(common::count(&db.pool, "app_user").await, 1, "one app_user");
    assert_eq!(
        common::count(&db.pool, "capability_tag").await,
        10,
        "the ten seeded capability tags of §5.10"
    );
    assert_eq!(
        common::count(&db.pool, "app_setting").await,
        25,
        "cache_refresh_seconds, cache_overlap_seconds and ANA-5's ten, plus the twelve ANA-2 §5.4 \
         defaults `0003_orchestration.sql` seeds — none of which collides with the twelve before \
         it, and all of which survive the second and third seed pass unchanged — plus the \
         `htui_target_version` row `apply_migrations` writes (MOD-40 plan D9; moved from 24), \
         which no seed pass touches"
    );
    // MOD-6 left this at zero because `agent.launch`'s shape was still ANA-4's to settle. It is
    // settled (§5.1, §5.3), so MOD-2 seeds the rows and this asserts they arrive exactly once.
    assert_eq!(
        common::count(&db.pool, "agent").await,
        3,
        "the ANA-4 §5.3 agent rows as MOD-2 amended them, and no duplicate from the second and \
         third seed passes"
    );

    let agents = db.store.agents().await.expect("the registry reads");
    let names: Vec<&str> = agents
        .iter()
        .map(|summary| summary.agent.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["agy", "claude", "claude-cli"],
        "every seed, ordered by name"
    );
    for summary in &agents {
        assert!(
            summary.on_box.is_none(),
            "{}: nothing is probed until milestone 5",
            summary.agent.name
        );
        assert!(summary.agent.enabled, "{}", summary.agent.name);
        assert_eq!(
            summary.agent.launch["command"].as_str().map(str::is_empty),
            Some(false),
            "{}: the launch row survives the JSONB round trip",
            summary.agent.name
        );
    }

    let seeded: bool = sqlx::query_scalar("SELECT bool_and(seeded) FROM capability_tag")
        .fetch_one(&db.pool)
        .await
        .expect("read capability_tag.seeded");
    assert!(seeded, "every seeded tag is marked as such");

    db.drop_db().await;
}

/// MOD-2 D88: a database that was seeded before a row existed gains it on the next pass, and an
/// operator's edit to a row that is already there survives.
///
/// The guard `seed_if_empty_as` used to carry was "insert nothing unless the `agent` table is
/// empty", which meant every box that had ever launched — which is every real box — would never
/// see a row added by a later milestone, and the feature would be verifiable only on a fresh
/// database. The guard is now `ON CONFLICT (name) DO NOTHING` alone, which is a *name*-keyed
/// top-up: it adds the names the table lacks and touches nothing it already holds. That is what
/// the second half asserts, because it is the reason the empty-table guard existed — a maintainer
/// who disabled a row has decided something, and a later seed pass must not undo it.
///
/// The price, accepted at CONFIRM: a row the maintainer *deleted* comes back. MOD-23's model is
/// `enabled = false`, not deletion, so the exposure is one row on a screen that can disable it.
#[tokio::test]
async fn a_seeded_database_gains_a_later_row_and_keeps_an_operator_edit() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    // The state every real box is in: seeded once, under an older `seed_rows` that knew two names,
    // and then edited. `enabled = false` is MOD-23's disable, written here in SQL because the
    // editor is not built yet.
    sqlx::query("DELETE FROM agent WHERE name = 'claude-cli'")
        .execute(&db.pool)
        .await
        .expect("wind the registry back to the two rows an older build seeded");
    sqlx::query("UPDATE agent SET enabled = false WHERE name = 'agy'")
        .execute(&db.pool)
        .await
        .expect("an operator disables a row");
    assert_eq!(
        common::count(&db.pool, "agent").await,
        2,
        "two rows, one off"
    );

    db.store.seed_if_empty().await.expect("the next seed pass");

    let agents = db.store.agents().await.expect("the registry reads");
    let names: Vec<&str> = agents
        .iter()
        .map(|summary| summary.agent.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["agy", "claude", "claude-cli"],
        "a non-empty table still gains the name it lacks"
    );

    let disabled = agents
        .iter()
        .find(|summary| summary.agent.name == "agy")
        .expect("the disabled row is still there");
    assert!(
        !disabled.agent.enabled,
        "`ON CONFLICT (name) DO NOTHING`: a row the operator edited is not re-seeded over"
    );

    // And it is still idempotent: a third pass adds nothing.
    db.store.seed_if_empty().await.expect("and once more");
    assert_eq!(common::count(&db.pool, "agent").await, 3);

    db.drop_db().await;
}

/// MOD-26 plan D7: the persona seeds are the agent loop's name-keyed top-up. A fresh database
/// holds `architect` and `reviewer`; a later pass brings back a deleted seed and leaves an
/// operator's edit to the other alone (`ON CONFLICT (name) DO NOTHING`).
#[tokio::test]
async fn seeding_adds_both_personas_once_and_keeps_an_operator_edit() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let rows = |pool: sqlx::PgPool| async move {
        sqlx::query_as::<_, (String, String)>(
            "SELECT name, body FROM persona ORDER BY name COLLATE \"C\"",
        )
        .fetch_all(&pool)
        .await
        .expect("read the persona registry")
    };

    let seeded = rows(db.pool.clone()).await;
    assert_eq!(
        seeded
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["architect", "reviewer"],
        "a fresh database holds both seed personas"
    );

    sqlx::query("UPDATE persona SET body = 'You review, briefly.' WHERE name = 'reviewer'")
        .execute(&db.pool)
        .await
        .expect("an operator edits a seed");
    sqlx::query("DELETE FROM persona WHERE name = 'architect'")
        .execute(&db.pool)
        .await
        .expect("an operator deletes the other");

    db.store.seed_if_empty().await.expect("the next seed pass");
    let again = rows(db.pool.clone()).await;
    assert_eq!(
        again
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["architect", "reviewer"],
        "the deleted seed is back, and nothing is doubled"
    );
    assert_eq!(
        again[0].1, seeded[0].1,
        "the returning seed carries its file's body"
    );
    assert_eq!(
        again[1].1, "You review, briefly.",
        "`ON CONFLICT (name) DO NOTHING`: the operator's edit survives"
    );

    db.drop_db().await;
}

/// `R-USR-2`: one `app_user`, however many boxes and whatever their OS user is called.
///
/// The seed name is injected rather than pushed through `USERNAME` / `USER` so the case does not
/// mutate the process environment other tests read.
#[tokio::test]
async fn a_second_box_under_another_os_user_name_seeds_no_second_app_user() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let seeded = db.store.this_user();

    // Another box: another `box.toml` identity, another hostname, another OS user name.
    let elsewhere = identity::Identity {
        box_id: BoxId::new(),
        hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
    };
    let second = PgStore::connect(&db.url, &elsewhere)
        .await
        .expect("a second box connects to the same database")
        .store;
    let adopted = second
        .seed_if_empty_as("another-os-user")
        .await
        .expect("seed from the second box");

    assert_eq!(
        common::count(&db.pool, "app_user").await,
        1,
        "a differently named OS user must not seed a second app_user (R-USR-2)"
    );
    assert_eq!(
        adopted, seeded,
        "the second box adopts the row the first one seeded"
    );
    assert_eq!(
        second.this_user(),
        seeded,
        "and both stores answer the same app_user"
    );

    db.drop_db().await;
}

/// `R-USR-2` again, with the two first-ever connects *overlapping* rather than ordered.
///
/// `INSERT ... WHERE NOT EXISTS` does not serialise under READ COMMITTED: both statements read a
/// snapshot taken when they started, both find `app_user` empty and both insert, and two differing
/// names slip past `ON CONFLICT (name)`. `seed_if_empty_as` therefore locks `app_user` in SHARE
/// ROW EXCLUSIVE as its transaction's first statement. Each round empties `app_user` - and the
/// `box` rows that reference it - so both seeds race for a genuinely first-ever database; ten of
/// them, because one round losing the race is luck and ten is not.
#[tokio::test]
async fn two_overlapping_first_connects_seed_one_app_user() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let timeout = std::time::Duration::from_secs(10);
    let one = PgStore::connect_with(
        &db.url,
        &identity::Identity {
            box_id: BoxId::new(),
            hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
        },
        timeout,
    )
    .await
    .expect("the first box connects")
    .store;
    let two = PgStore::connect_with(
        &db.url,
        &identity::Identity {
            box_id: BoxId::new(),
            hostname: format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple()),
        },
        timeout,
    )
    .await
    .expect("the second box connects")
    .store;

    for round in 0..10 {
        // `box.user_id` references `app_user`, so the boxes the two connects registered go first,
        // and so do the `mcp_server` rows the connects' tools seed authored (MOD-128 M1), their
        // links before them.
        sqlx::query("DELETE FROM box")
            .execute(&db.pool)
            .await
            .expect("clear box");
        sqlx::query("DELETE FROM bundle_entry")
            .execute(&db.pool)
            .await
            .expect("clear bundle_entry and its links");
        sqlx::query("DELETE FROM mcp_server")
            .execute(&db.pool)
            .await
            .expect("clear mcp_server");
        sqlx::query("DELETE FROM app_user")
            .execute(&db.pool)
            .await
            .expect("clear app_user");

        let (first, second) = tokio::join!(
            one.seed_if_empty_as("os-user-one"),
            two.seed_if_empty_as("os-user-two"),
        );
        let first = first.expect("the first seed succeeds");
        let second = second.expect("the second seed succeeds");

        assert_eq!(
            common::count(&db.pool, "app_user").await,
            1,
            "round {round}: two overlapping first connects must seed one app_user (R-USR-2)"
        );
        assert_eq!(
            first, second,
            "round {round}: whichever seed lost the race adopts the row the other one wrote"
        );
    }

    one.pool().close().await;
    two.pool().close().await;
    db.drop_db().await;
}

/// MOD-7 D2: the row is keyed on the `box.toml` id. The hostname is a display field, so a second
/// id on the same hostname is a second box rather than the first one's row (ANA-16 C4).
#[tokio::test]
async fn register_box_keys_on_the_id() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let hostname = format!("HTUI-TEST-{}", uuid::Uuid::now_v7().simple());
    let first = identity::Identity {
        box_id: BoxId::new(),
        hostname: hostname.clone(),
    };
    let registered = db
        .store
        .register_box(&first, None)
        .await
        .expect("register a new box");
    assert_eq!(
        registered,
        Registration::New,
        "a first registration inserts"
    );
    assert_eq!(
        registered.box_id(first.box_id),
        first.box_id,
        "and keeps its id"
    );

    let second = identity::Identity {
        box_id: BoxId::new(),
        hostname: hostname.clone(),
    };
    let again = db
        .store
        .register_box(&second, None)
        .await
        .expect("register the same hostname under another id");
    assert_eq!(
        again,
        Registration::New,
        "another id is another box, whatever its hostname (MOD-7 D2)"
    );

    assert_eq!(
        db.store.identity().box_id,
        db.store.this_box(),
        "the store carries the id registration answered"
    );

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM box WHERE hostname = $1")
        .bind(&hostname)
        .fetch_one(&db.pool)
        .await
        .expect("count box rows");
    assert_eq!(rows, 2, "two ids on one hostname are two rows");

    let family: String = sqlx::query("SELECT os_family, htui_version FROM box WHERE id = $1")
        .bind(second.box_id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the box row")
        .get("os_family");
    assert!(
        OsFamily::ALL.iter().any(|f| f.as_str() == family),
        "os_family is one of the three CHECK values, got {family}"
    );

    // The caller-side half: `box.toml` is rewritten to the id registration answered.
    let root = tempfile::tempdir().expect("a temp config root");
    let answered = again.box_id(second.box_id);
    identity::store(
        root.path(),
        &identity::Identity {
            box_id: answered,
            hostname,
        },
    )
    .expect("write box.toml");
    assert_eq!(
        identity::load_or_mint(root.path())
            .expect("read box.toml")
            .box_id,
        answered,
        "the answered id is what the next launch reads"
    );

    db.drop_db().await;
}

/// MOD-7 blueprint §3.1: `0005_box_identity.sql` drops the hostname key and adds three columns,
/// the two hashes guarded by a lowercase-hex `CHECK`.
#[tokio::test]
async fn the_0005_migration_drops_the_hostname_key_and_adds_three_columns() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let key: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_constraint WHERE conname = 'box_user_id_hostname_key'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("read pg_constraint");
    assert_eq!(key, 0, "the (user_id, hostname) key is gone");

    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'box' \
           AND column_name IN ('machine_fingerprint', 'edit_version', 'probe_spec_digest') \
         ORDER BY 1",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read information_schema.columns");
    assert_eq!(
        columns,
        vec!["edit_version", "machine_fingerprint", "probe_spec_digest"],
        "the three MOD-7 columns exist"
    );

    for column in ["machine_fingerprint", "probe_spec_digest"] {
        let err = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE box SET {column} = 'RAW' WHERE id = $1"
        )))
        .bind(db.store.this_box().as_uuid())
        .execute(&db.pool)
        .await
        .expect_err("a value that is not 64 lowercase hex is refused");
        let code = err
            .as_database_error()
            .and_then(|e| e.code())
            .map(|c| c.into_owned());
        assert_eq!(
            code.as_deref(),
            Some("23514"),
            "{column}'s CHECK refuses it: {err}"
        );
    }

    let edit_version: i32 = sqlx::query_scalar("SELECT edit_version FROM box WHERE id = $1")
        .bind(db.store.this_box().as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read edit_version");
    assert_eq!(edit_version, 0, "edit_version defaults to 0");

    db.drop_db().await;
}

#[cfg(feature = "demo")]
#[tokio::test]
async fn load_demo_round_trips_a_count_per_table() {
    let Some(mut db) = common::fresh_db().await else {
        return;
    };

    // `fresh_db` already seeded one `app_user` and registered this box, so the assertion is on the
    // delta the fixture adds, table by table - which is what "a count per table" has to mean once
    // seeding runs first (§5.10 before §G).
    let tables = [
        "app_user",
        "box",
        "workspace",
        "project",
        "workspace_project",
        "agent",
        "persona",
        "step_graph",
        "step_graph_phase",
        "step_graph_edge",
        "prompt_template",
        "item_kind",
        "item_key_counter",
        "item",
        "item_revision",
        "item_link",
        "item_note",
        "document",
        "run",
        "run_step",
        "session_event",
        "requirement_spec",
        "requirement_area",
        "requirement_key_counter",
        "requirement",
        "requirement_child_counter",
        "requirement_revision",
        "item_requirement",
    ];
    let mut before = Vec::new();
    for table in tables {
        before.push(common::count(&db.pool, table).await);
    }

    let data = htui_core::fixtures::demo_data();
    db.store.load_demo(&data).await.expect("load the fixture");

    assert_eq!(
        data.edges.len(),
        46,
        "fourteen default edges per project (MOD-137 D9), two per scope row (MOD-147 D5)"
    );
    let expected: [(&str, usize); 28] = [
        ("app_user", data.users.len()),
        ("box", data.boxes.len()),
        ("workspace", data.workspaces.len()),
        ("project", data.projects.len()),
        ("workspace_project", data.workspace_projects.len()),
        ("agent", data.agents.len()),
        ("persona", data.personas.len()),
        ("step_graph", data.graphs.len()),
        ("step_graph_phase", data.phases.len()),
        ("step_graph_edge", data.edges.len()),
        ("prompt_template", data.templates.len()),
        ("item_kind", data.kinds.len()),
        ("item_key_counter", data.item_key_counter.len()),
        ("item", data.items.len()),
        ("item_revision", data.revisions.len()),
        ("item_link", data.links.len()),
        ("item_note", data.notes.len()),
        ("document", data.documents.len()),
        ("run", data.runs.len()),
        ("run_step", data.steps.len()),
        ("session_event", data.events.len()),
        ("requirement_spec", data.requirement_specs.len()),
        ("requirement_area", data.requirement_areas.len()),
        (
            "requirement_key_counter",
            data.requirement_key_counter.len(),
        ),
        ("requirement", data.requirements.len()),
        (
            "requirement_child_counter",
            data.requirement_child_counter.len(),
        ),
        ("requirement_revision", data.requirement_revisions.len()),
        ("item_requirement", data.item_requirements.len()),
    ];
    // MOD-38 blueprint §8: the requirement set's own sizes, pinned so a fixture edit that drops a
    // row is loud here and not only a smaller delta. The citation tombstone is a row too.
    assert_eq!(
        [
            data.requirement_specs.len(),
            data.requirement_areas.len(),
            data.requirement_key_counter.len(),
            data.requirements.len(),
            data.requirement_child_counter.len(),
            data.requirement_revisions.len(),
            data.item_requirements.len(),
        ],
        [1, 4, 4, 8, 2, 9, 6],
        "spec, areas, counters, requirements, child counters (MOD-118 M1 D15), revisions, \
         citations"
    );

    for (i, (table, len)) in expected.iter().enumerate() {
        let after = common::count(&db.pool, table).await;
        let expected_rows = i64::try_from(*len).expect("a fixture vector fits in i64");

        if *table == "agent" || *table == "persona" {
            // `agent` and `persona` are the two tables the fixture *replaces* rather than adds
            // to: `seed_if_empty_as` has already put the seed rows there (MOD-2's agents, MOD-26
            // D7's `reviewer` and `architect`), and the fixture carries the same names under its
            // own ids, so `load_demo` deletes them by name first. The delta is therefore zero and
            // the absolute count is what carries meaning.
            assert_eq!(before[i], expected_rows, "the seed put `{table}`'s rows in");
            assert_eq!(
                after, expected_rows,
                "`{table}` holds the fixture's rows, not the seed's plus the fixture's"
            );
            continue;
        }

        assert_eq!(
            after - before[i],
            expected_rows,
            "`{table}` holds one row per DemoData entry"
        );
    }

    assert_eq!(
        db.store.this_box(),
        data.this_box.expect("the fixture names a box"),
        "load_demo points the store at the fixture's box, as MemStore::from_demo does"
    );
    assert_eq!(
        db.store.this_user(),
        data.users.first().expect("the fixture has a user").id,
        "and at the fixture's author"
    );

    // The generated column is computed, never inserted (blueprint C.5).
    let mismatched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM item WHERE key <> key_prefix || '-' || key_number::text",
    )
    .fetch_one(&db.pool)
    .await
    .expect("check the generated key column");
    assert_eq!(mismatched, 0, "item.key is GENERATED ALWAYS");

    db.drop_db().await;
}

#[test]
fn box_toml_mint_is_stable_across_two_reads() {
    let root = tempfile::tempdir().expect("a temp config root");

    let first = identity::load_or_mint(root.path()).expect("mint box.toml");
    let second = identity::load_or_mint(root.path()).expect("read it back");

    assert_eq!(
        first, second,
        "the box identity is minted once and never re-minted (D6)"
    );
    assert!(
        root.path().join("box.toml").is_file(),
        "minting writes the file"
    );
    assert!(
        !first.hostname.is_empty(),
        "the hostname is recorded alongside the id"
    );
}

#[test]
fn db_fingerprint_is_stable_and_credential_free() {
    let a = identity::db_fingerprint("postgres://alice:secret@db.example:5433/htui");
    let b = identity::db_fingerprint("postgres://bob:other@db.example:5433/htui");
    let c = identity::db_fingerprint("postgres://alice:secret@db.example:5433/other");

    assert_eq!(a, b, "only host, port and dbname are hashed (ANA-9 §4.4)");
    assert_ne!(
        a, c,
        "a different database gets a different cache directory"
    );
    assert_eq!(a.len(), 64, "lowercase hex sha256");
    assert!(
        a.chars()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_uppercase())
    );
    assert!(
        !identity::db_fingerprint("not a dsn").is_empty(),
        "a DSN that does not parse still gets a stable directory instead of a panic"
    );
}

/// Blueprint H.8 and A.6: the derives `htui-core`'s `sqlx` feature adds are a run-time contract,
/// not a compile-time one - a missing `#[sqlx(type_name = "text")]` compiles and then fails to
/// decode. T2 leans on both, so T1 proves them.
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_core_sqlx_derives_decode_against_text_and_uuid_columns() {
    use htui_core::model::{ItemId, Status};

    let Some(db) = common::demo_db().await else {
        return;
    };

    let statuses: Vec<Status> =
        sqlx::query_scalar("SELECT status FROM item ORDER BY key_prefix, key_number")
            .fetch_all(&db.pool)
            .await
            .expect("a str_enum! enum decodes from a TEXT column (H.8)");
    assert!(!statuses.is_empty(), "the fixture has items");

    let ids: Vec<ItemId> = sqlx::query_scalar("SELECT id FROM item")
        .fetch_all(&db.pool)
        .await
        .expect("a transparent ID newtype decodes from a UUID column (A.6)");
    assert_eq!(ids.len(), statuses.len());

    db.drop_db().await;
}

/// MOD-37 milestone 5 (R-48): `0014_run_step_opening.sql`'s `run_step.opening` admits exactly
/// `resumed`, `handoff` and `resume_failed`, and `NULL`; anything else trips its CHECK.
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_opening_column_admits_three_values_and_null() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let set = |opening: Option<&'static str>| {
        sqlx::query("UPDATE run_step SET opening = $2 WHERE id = $1")
            .bind(ids::STEP_IMPL.as_uuid())
            .bind(opening)
            .execute(&db.pool)
    };

    for opening in ["resumed", "handoff", "resume_failed"] {
        let done = set(Some(opening))
            .await
            .unwrap_or_else(|err| panic!("`{opening}` is admitted: {err}"));
        assert_eq!(done.rows_affected(), 1, "`{opening}` lands on the step");
    }
    let err = set(Some("bogus"))
        .await
        .expect_err("a value outside the three is refused");
    let code = err
        .as_database_error()
        .and_then(|e| e.code())
        .map(|c| c.into_owned());
    assert_eq!(
        code.as_deref(),
        Some("23514"),
        "the opening CHECK refuses it: {err}"
    );
    set(None).await.expect("NULL is admitted");

    db.drop_db().await;
}

/// MOD-138 M2 D5 (`0025_run_step_branch.sql`): `run_step.branch` admits `NULL` and a JSON object
/// whose every member is a boolean (the empty object included); `chk_run_step_branch` refuses
/// any other shape.
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_branch_column_admits_an_object_of_booleans_and_null() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let set = |branch: Option<serde_json::Value>| {
        sqlx::query("UPDATE run_step SET branch = $2 WHERE id = $1")
            .bind(ids::STEP_IMPL.as_uuid())
            .bind(branch)
            .execute(&db.pool)
    };

    for branch in [
        json!({"deploy": true, "docs": false}),
        json!({"deploy": false}),
        json!({}),
    ] {
        let done = set(Some(branch.clone()))
            .await
            .unwrap_or_else(|err| panic!("`{branch}` is admitted: {err}"));
        assert_eq!(done.rows_affected(), 1, "`{branch}` lands on the step");
        let stored: Option<serde_json::Value> =
            sqlx::query_scalar("SELECT branch FROM run_step WHERE id = $1")
                .bind(ids::STEP_IMPL.as_uuid())
                .fetch_one(&db.pool)
                .await
                .expect("read the branch back");
        assert_eq!(stored, Some(branch.clone()), "`{branch}` reads back");
    }
    for branch in [
        json!({"deploy": 1}),
        json!({"deploy": null}),
        json!({"deploy": "true"}),
        json!({"deploy": {"nested": true}}),
        // A lax jsonpath unwraps an array member before its filter runs, so these two would pass
        // a CHECK written without `strict`.
        json!({"deploy": [true]}),
        json!({"deploy": []}),
        json!([true]),
        json!(true),
        json!("deploy"),
        json!(null),
    ] {
        let err = set(Some(branch.clone()))
            .await
            .expect_err("a value that is not an object of booleans is refused");
        let database = err.as_database_error();
        assert_eq!(
            database.and_then(|e| e.code()).as_deref(),
            Some("23514"),
            "`{branch}`: the branch CHECK refuses it: {err}"
        );
        assert_eq!(
            database.and_then(|e| e.constraint()),
            Some("chk_run_step_branch"),
            "`{branch}`: named by its constraint"
        );
    }
    set(None).await.expect("NULL is admitted");

    db.drop_db().await;
}

/// `PgStore::connect` takes its identity from the caller and does no file I/O of its own, so a test
/// never writes to the user's real config directory.
#[tokio::test]
async fn connect_writes_no_files_of_its_own() {
    let Some(db) = common::fresh_db().await else {
        return;
    };

    let mut entries: Vec<String> = std::fs::read_dir(&db.config_root)
        .expect("the throwaway config root exists")
        .map(|e| {
            e.expect("a readable entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec![identity::BOX_FILE.to_owned()],
        "only the box.toml the harness minted; connect wrote nothing"
    );
    assert_eq!(
        db.store.this_box(),
        db.identity.box_id,
        "a first registration keeps the caller's id"
    );

    let root = db.config_root.clone();
    db.drop_db().await;
    assert!(!root.exists(), "drop_db removes the throwaway config root");
}

/// The constraint a refused statement tripped, read through `htui_store::map_sqlx` the way every
/// store write reports it: a [`StoreError::Constraint`] whose text starts `"<name>: "`.
fn refused_by(err: sqlx::Error) -> String {
    match htui_store::map_sqlx(err) {
        StoreError::Constraint(text) => text,
        other => panic!("expected StoreError::Constraint, got {other:?}"),
    }
}

/// Asserts `err` is a [`StoreError::Constraint`] naming exactly `constraint`.
fn assert_refused_by(err: sqlx::Error, constraint: &str, what: &str) {
    let text = refused_by(err);
    assert!(
        text.starts_with(&format!("{constraint}: ")),
        "{what} is refused by {constraint}, got {text:?}"
    );
}

/// Inserts an open `queue_batch` for `box_id`, opened by `user`, and answers its id.
async fn open_batch_row(
    pool: &sqlx::PgPool,
    box_id: uuid::Uuid,
    user: uuid::Uuid,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO queue_batch (id, box_id, opened_at, opened_by) VALUES ($1, $2, now(), $3)",
    )
    .bind(id)
    .bind(box_id)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(id)
}

/// MOD-12 plan D1, D2, D7: `0016_auto_queue.sql` creates `queue_batch` and `queue_entry` with
/// exactly blueprint B.0's columns, adds the nullable `run.batch_id`, and builds its three
/// indexes. `pg_indexes` prints the definitions Postgres normalised.
#[tokio::test]
async fn the_auto_queue_tables_and_column_exist() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let columns: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text, is_nullable::text \
         FROM information_schema.columns \
         WHERE table_schema = 'public' \
           AND (table_name IN ('queue_batch', 'queue_entry') \
                OR (table_name = 'run' AND column_name = 'batch_id')) \
         ORDER BY table_name, ordinal_position",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read the auto-queue columns");
    let expected: Vec<(String, String, String, String)> = [
        ("queue_batch", "id", "uuid", "NO"),
        ("queue_batch", "box_id", "uuid", "NO"),
        ("queue_batch", "opened_at", "timestamp with time zone", "NO"),
        ("queue_batch", "opened_by", "uuid", "NO"),
        (
            "queue_batch",
            "closed_at",
            "timestamp with time zone",
            "YES",
        ),
        ("queue_batch", "closed_reason", "text", "YES"),
        ("queue_entry", "item_id", "uuid", "NO"),
        ("queue_entry", "box_id", "uuid", "NO"),
        ("queue_entry", "position", "integer", "YES"),
        ("queue_entry", "queued_at", "timestamp with time zone", "NO"),
        ("queue_entry", "queued_by", "uuid", "NO"),
        // 0019_stop_runs.sql (MOD-125 plan D3) appends it, nullable.
        ("queue_entry", "workspace_id", "uuid", "YES"),
        ("run", "batch_id", "uuid", "YES"),
    ]
    .into_iter()
    .map(|(t, c, ty, null)| (t.to_owned(), c.to_owned(), ty.to_owned(), null.to_owned()))
    .collect();
    assert_eq!(
        columns, expected,
        "0016 creates queue_batch and queue_entry as blueprint B.0 lists them and adds the \
         nullable run.batch_id; 0019 appends the nullable queue_entry.workspace_id"
    );

    let indexes: Vec<(String, String)> = sqlx::query_as(
        "SELECT indexname::text, indexdef FROM pg_indexes WHERE schemaname = 'public' \
         AND indexname IN ('uq_queue_batch_open', 'idx_queue_entry_box', 'idx_run_batch') \
         ORDER BY indexname",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read pg_indexes");
    let expected: Vec<(String, String)> = [
        (
            "idx_queue_entry_box",
            "CREATE INDEX idx_queue_entry_box ON public.queue_entry USING btree (box_id)",
        ),
        (
            "idx_run_batch",
            "CREATE INDEX idx_run_batch ON public.run USING btree (batch_id) \
             WHERE (batch_id IS NOT NULL)",
        ),
        (
            "uq_queue_batch_open",
            "CREATE UNIQUE INDEX uq_queue_batch_open ON public.queue_batch USING btree (box_id) \
             WHERE (closed_at IS NULL)",
        ),
    ]
    .into_iter()
    .map(|(name, def)| (name.to_owned(), def.to_owned()))
    .collect();
    assert_eq!(
        indexes, expected,
        "0016's partial unique open-batch index, the entry box index and the partial run batch index"
    );

    db.drop_db().await;
}

/// MOD-12 plan D2: at most one open batch per box. `uq_queue_batch_open` refuses a second, and
/// once the first is closed the second lands; closed batches coexist without limit.
#[tokio::test]
async fn a_second_open_batch_on_one_box_is_refused() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let box_id = db.store.this_box().as_uuid();
    let user = db.store.this_user().as_uuid();

    let first = open_batch_row(&db.pool, box_id, user)
        .await
        .expect("the first open batch on the box lands");
    let err = open_batch_row(&db.pool, box_id, user)
        .await
        .expect_err("a second open batch on the same box is refused");
    assert_refused_by(err, "uq_queue_batch_open", "a second open batch");

    sqlx::query("UPDATE queue_batch SET closed_at = now(), closed_reason = 'paused' WHERE id = $1")
        .bind(first)
        .execute(&db.pool)
        .await
        .expect("pause closes the first batch");
    let second = open_batch_row(&db.pool, box_id, user)
        .await
        .expect("with the first closed, a new open batch lands");
    sqlx::query(
        "UPDATE queue_batch SET closed_at = now(), closed_reason = 'drained' WHERE id = $1",
    )
    .bind(second)
    .execute(&db.pool)
    .await
    .expect("drain closes the second batch");
    let closed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM queue_batch WHERE box_id = $1 AND closed_at IS NOT NULL",
    )
    .bind(box_id)
    .fetch_one(&db.pool)
    .await
    .expect("count the closed batches");
    assert_eq!(closed, 2, "two closed batches coexist on one box");

    db.drop_db().await;
}

/// MOD-12 plan D2, D3: a batch is open (neither `closed_at` nor `closed_reason`) or closed (both),
/// never half-closed, and it closes only as `paused` or `drained`.
#[tokio::test]
async fn a_batch_closes_with_its_reason_and_only_with_it() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let batch = open_batch_row(
        &db.pool,
        db.store.this_box().as_uuid(),
        db.store.this_user().as_uuid(),
    )
    .await
    .expect("an open batch lands");
    let close = |closed_at: bool, reason: Option<&'static str>| {
        sqlx::query(
            "UPDATE queue_batch \
             SET closed_at = CASE WHEN $2 THEN now() END, closed_reason = $3 WHERE id = $1",
        )
        .bind(batch)
        .bind(closed_at)
        .bind(reason)
        .execute(&db.pool)
    };

    let err = close(true, None)
        .await
        .expect_err("closed_at without a reason is refused");
    assert_refused_by(err, "chk_queue_batch_closed", "closed_at without a reason");
    let err = close(false, Some("paused"))
        .await
        .expect_err("a reason without closed_at is refused");
    assert_refused_by(err, "chk_queue_batch_closed", "a reason without closed_at");
    let err = close(true, Some("cancelled"))
        .await
        .expect_err("a reason outside paused and drained is refused");
    assert_refused_by(
        err,
        "chk_queue_batch_closed_reason",
        "closed_reason = 'cancelled'",
    );

    for reason in ["paused", "drained"] {
        let done = close(true, Some(reason))
            .await
            .unwrap_or_else(|err| panic!("closing as `{reason}` is admitted: {err}"));
        assert_eq!(done.rows_affected(), 1, "the batch closes as `{reason}`");
    }
    close(false, None)
        .await
        .expect("an open batch carries neither column");

    db.drop_db().await;
}

/// MOD-12 plan D1: a `queue_entry` goes with its item (`ON DELETE CASCADE`), which is what lets
/// `delete_project` remove a project whose items are queued.
#[cfg(feature = "demo")]
#[tokio::test]
async fn a_queue_entry_goes_with_its_item() {
    use htui_core::fixtures::ids;
    use htui_core::store::WriteStore;

    let Some(db) = common::demo_db().await else {
        return;
    };
    sqlx::query(
        "INSERT INTO queue_entry (item_id, box_id, queued_at, queued_by) \
         VALUES ($1, $2, now(), $3)",
    )
    .bind(ids::HTUI_ANA_2.as_uuid())
    .bind(ids::BOX.as_uuid())
    .bind(ids::USER.as_uuid())
    .execute(&db.pool)
    .await
    .expect("queue HTUI ANA-2 on the fixture box");
    assert_eq!(common::count(&db.pool, "queue_entry").await, 1);

    WriteStore::delete_project(&db.store, ids::PROJECT_HTUI)
        .await
        .expect("a project whose item is queued deletes");
    assert_eq!(
        common::count(&db.pool, "queue_entry").await,
        0,
        "the entry went with its item"
    );

    db.drop_db().await;
}

/// MOD-12 plan D1: an item is queued on at most one box. `queue_entry.item_id` is the whole primary
/// key, so a second entry for the same item is refused on another box as well as on the same one.
#[cfg(feature = "demo")]
#[tokio::test]
async fn an_item_is_queued_on_at_most_one_box() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let other_box = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version) \
         VALUES ($1, $2, 'elsewhere', 'linux', '', 'x86_64', '0.0.0')",
    )
    .bind(other_box)
    .bind(ids::USER.as_uuid())
    .execute(&db.pool)
    .await
    .expect("register a second box");
    let queue_on = |box_id: uuid::Uuid| {
        sqlx::query(
            "INSERT INTO queue_entry (item_id, box_id, queued_at, queued_by) \
             VALUES ($1, $2, now(), $3)",
        )
        .bind(ids::HTUI_ANA_2.as_uuid())
        .bind(box_id)
        .bind(ids::USER.as_uuid())
        .execute(&db.pool)
    };

    queue_on(ids::BOX.as_uuid())
        .await
        .expect("queue HTUI ANA-2 on the fixture box");
    let err = queue_on(other_box)
        .await
        .expect_err("the same item on a second box is refused");
    assert_refused_by(err, "queue_entry_pkey", "the same item on a second box");
    let err = queue_on(ids::BOX.as_uuid())
        .await
        .expect_err("the same item twice on one box is refused");
    assert_refused_by(err, "queue_entry_pkey", "the same item twice on one box");
    assert_eq!(common::count(&db.pool, "queue_entry").await, 1);

    db.drop_db().await;
}

/// MOD-12 plan D7: `run.batch_id` names an existing `queue_batch` or nothing (`fk_run_batch`).
#[cfg(feature = "demo")]
#[tokio::test]
async fn a_run_names_only_an_existing_batch() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let set = |batch: uuid::Uuid| {
        sqlx::query("UPDATE run SET batch_id = $2 WHERE id = $1")
            .bind(ids::RUN_2.as_uuid())
            .bind(batch)
            .execute(&db.pool)
    };

    let err = set(uuid::Uuid::now_v7())
        .await
        .expect_err("a batch id no queue_batch carries is refused");
    assert_refused_by(err, "fk_run_batch", "an unknown batch id");

    let batch = open_batch_row(&db.pool, ids::BOX.as_uuid(), ids::USER.as_uuid())
        .await
        .expect("open a batch on the fixture box");
    let done = set(batch).await.expect("an existing batch id is admitted");
    assert_eq!(done.rows_affected(), 1, "RUN_2 records the batch");

    db.drop_db().await;
}

/// MOD-144: the `updated_at` every row planted for 0024 carries. 0024 runs with
/// `trg_item_updated_at` off, so not one of them may move.
const PLANTED_0024_AT: &str = "2020-01-02T03:04:05Z";

/// Inserts an item `RES-<number>` at `status` straight into `item` (a pre-0024 status is still
/// admitted at v23), `updated_at` = [`PLANTED_0024_AT`]; a `closed` one closes `withdrawn`.
/// Answers its id.
async fn plant_item(
    pool: &sqlx::PgPool,
    (project, kind): (uuid::Uuid, uuid::Uuid),
    number: i32,
    status: &str,
    closed_at: Option<&str>,
    user: uuid::Uuid,
) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, status, \
                           resolution, closed_at, created_by, updated_at) \
         VALUES ($1, $2, $3, 'RES', $4, 'r', $5, \
                 CASE WHEN $5 = 'closed' THEN 'withdrawn' END, $6::timestamptz, $7, \
                 $8::timestamptz)",
    )
    .bind(id)
    .bind(project)
    .bind(kind)
    .bind(number)
    .bind(status)
    .bind(closed_at)
    .bind(user)
    .bind(PLANTED_0024_AT)
    .execute(pool)
    .await
    .unwrap_or_else(|err| panic!("plant RES-{number} at {status}: {err}"));
    id
}

/// Inserts a manual `run` of `item`, `kind` and `status`, queued at `queued_at` (a terminal one
/// finished then too), and answers its id. Graph runs carry an empty snapshot
/// (`ck_run_graph_snapshot`).
#[expect(
    clippy::too_many_arguments,
    reason = "a test helper planting one row; a struct would only rename the columns"
)]
async fn insert_item_run(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    item: uuid::Uuid,
    kind: &str,
    status: &str,
    queued_at: &str,
    box_id: uuid::Uuid,
    user: uuid::Uuid,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                          graph_snapshot, started_by, queued_at, finished_at) \
         VALUES ($1, $2, $3, $4, 'manual', $5, $6, \
                 CASE WHEN $4 = 'graph' THEN '{}'::jsonb END, $7, $8::timestamptz, \
                 CASE WHEN $5 IN ('done','failed','cancelled') THEN $8::timestamptz END)",
    )
    .bind(id)
    .bind(project)
    .bind(item)
    .bind(kind)
    .bind(status)
    .bind(box_id)
    .bind(user)
    .bind(queued_at)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The note 0024 writes on a `done` item no finished run explains (no run, or a latest run that
/// did not finish `done`).
const NOTE_0024_DONE: &str =
    "closed by the status migration: marked done, but its latest run did not finish";
/// The note 0024 writes on a `failed` item no failed run explains.
const NOTE_0024_FAILED: &str =
    "failed outside a run before the status migration; clear to run it again";

/// MOD-144 (ANA-35 §7.1, §7.10 row 1): `0024_item_status.sql` maps the five removed statuses. A
/// value the item's latest graph run (`cancelled` skipped, chat runs ignored) explains becomes
/// `open`; an unexplained `done` closes as `done` and an unexplained `failed` is `blocked`, each
/// with a note written as the item's author. A `done` or `failed` item whose latest graph run is
/// live (R1) is `open`: the run holds it, and its state reads from that run. `open`, `blocked` and
/// `closed` stay. `closed_at` is cleared on every row that is not closed, no `updated_at` moves
/// (the trigger is off and on again), and the CHECK admits the three values only.
///
/// Staged at v23 through [`MIGRATOR`] so the rows exist before 0024 runs, as on a real box.
#[tokio::test]
async fn migration_0024_maps_every_removed_status() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(23, &db.pool)
        .await
        .expect("apply 0001 through 0022");
    let pool = &db.pool;
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'mod144')")
        .bind(user)
        .execute(pool)
        .await
        .expect("insert app_user");
    let box_id = insert_box(pool, user).await;
    let pk = plant_project_kind(pool, user, "mod144").await;
    let at = |second: u32| format!("2020-01-01T00:00:{second:02}Z");

    // (number, planted status, planted closed_at, runs as (kind, status) in queue order)
    type Planted<'a> = (i32, &'a str, Option<&'a str>, &'a [(&'a str, &'a str)]);
    let rows: &[Planted<'_>] = &[
        (1, "queued", None, &[("graph", "queued")]),
        (2, "in_progress", None, &[("graph", "running")]),
        (
            3,
            "awaiting_approval",
            None,
            &[("graph", "awaiting_approval")],
        ),
        (4, "in_progress", None, &[("graph", "stopped")]),
        (5, "queued", None, &[]),
        (6, "failed", None, &[("graph", "failed")]),
        (7, "failed", None, &[]),
        (8, "failed", None, &[("graph", "cancelled")]),
        (9, "done", Some(PLANTED_0024_AT), &[("graph", "done")]),
        (10, "done", None, &[]),
        (
            11,
            "done",
            Some(PLANTED_0024_AT),
            &[("graph", "done"), ("graph", "failed")],
        ),
        (
            12,
            "done",
            None,
            &[("graph", "done"), ("graph", "cancelled")],
        ),
        (13, "done", None, &[("chat", "done")]),
        (14, "open", None, &[]),
        (15, "blocked", Some(PLANTED_0024_AT), &[]),
        (16, "closed", Some(PLANTED_0024_AT), &[]),
        (17, "done", None, &[("graph", "done"), ("graph", "running")]),
        (18, "failed", None, &[("graph", "stopped")]),
    ];
    let mut second = 0;
    let mut planted = Vec::new();
    for (number, status, closed_at, runs) in rows {
        let item = plant_item(pool, pk, *number, status, *closed_at, user).await;
        for (kind, run_status) in *runs {
            second += 1;
            insert_item_run(
                pool,
                pk.0,
                item,
                kind,
                run_status,
                &at(second),
                box_id,
                user,
            )
            .await
            .unwrap_or_else(|err| panic!("plant a {run_status} {kind} run: {err}"));
        }
        planted.push((*number, item));
    }

    MIGRATOR.run_to(24, pool).await.expect("apply 0024");

    // (number, status, resolution, closed_at kept as planted / NULL / set, note)
    #[derive(Debug, PartialEq)]
    enum Closed {
        Null,
        Planted,
        Stamped,
    }
    type Mapped<'a> = (i32, &'a str, Option<&'a str>, Closed, Option<&'a str>);
    let expected: &[Mapped<'_>] = &[
        (1, "open", None, Closed::Null, None),
        (2, "open", None, Closed::Null, None),
        (3, "open", None, Closed::Null, None),
        (4, "open", None, Closed::Null, None),
        (5, "open", None, Closed::Null, None),
        (6, "open", None, Closed::Null, None),
        (7, "blocked", None, Closed::Null, Some(NOTE_0024_FAILED)),
        (8, "blocked", None, Closed::Null, Some(NOTE_0024_FAILED)),
        (9, "open", None, Closed::Null, None),
        (
            10,
            "closed",
            Some("done"),
            Closed::Stamped,
            Some(NOTE_0024_DONE),
        ),
        (
            11,
            "closed",
            Some("done"),
            Closed::Planted,
            Some(NOTE_0024_DONE),
        ),
        (12, "open", None, Closed::Null, None),
        (
            13,
            "closed",
            Some("done"),
            Closed::Stamped,
            Some(NOTE_0024_DONE),
        ),
        (14, "open", None, Closed::Null, None),
        (15, "blocked", None, Closed::Null, None),
        (16, "closed", Some("withdrawn"), Closed::Planted, None),
        (17, "open", None, Closed::Null, None),
        (18, "open", None, Closed::Null, None),
    ];
    for ((number, status, resolution, closed, note), (planted_number, item)) in
        expected.iter().zip(&planted)
    {
        assert_eq!(number, planted_number, "the tables line up");
        let (got_status, got_resolution, closed_at_null, closed_at_kept, kept): (
            String,
            Option<String>,
            bool,
            bool,
            bool,
        ) = sqlx::query_as(
            "SELECT status, resolution, closed_at IS NULL, \
                    closed_at IS NOT DISTINCT FROM $2::timestamptz, \
                    updated_at = $2::timestamptz \
               FROM item WHERE id = $1",
        )
        .bind(item)
        .bind(PLANTED_0024_AT)
        .fetch_one(pool)
        .await
        .expect("read the migrated item");
        assert_eq!(got_status, *status, "RES-{number}'s status");
        assert_eq!(
            got_resolution.as_deref(),
            *resolution,
            "RES-{number}'s resolution"
        );
        let got_closed = match (closed_at_null, closed_at_kept) {
            (true, _) => Closed::Null,
            (false, true) => Closed::Planted,
            (false, false) => Closed::Stamped,
        };
        assert_eq!(got_closed, *closed, "RES-{number}'s closed_at");
        assert!(
            kept,
            "RES-{number}'s updated_at stays {PLANTED_0024_AT}: 0024 runs with the trigger off"
        );
        let notes: Vec<(String, bool)> = sqlx::query_as(
            "SELECT n.body, n.created_by = i.created_by \
               FROM item_note n JOIN item i ON i.id = n.item_id \
              WHERE n.item_id = $1",
        )
        .bind(item)
        .fetch_all(pool)
        .await
        .expect("read the item's notes");
        match note {
            None => assert!(notes.is_empty(), "RES-{number} gets no note, got {notes:?}"),
            Some(body) => assert_eq!(
                notes,
                vec![((*body).to_owned(), true)],
                "RES-{number} gets one note, verbatim, written as the item's author"
            ),
        }
    }
    assert_eq!(
        common::count(pool, "item_note").await,
        5,
        "two unexplained `failed` items and three unexplained `done` ones get a note each"
    );

    let enabled: String = sqlx::query_scalar(
        "SELECT tgenabled::text FROM pg_trigger \
          WHERE tgrelid = 'item'::regclass AND tgname = 'trg_item_updated_at'",
    )
    .fetch_one(pool)
    .await
    .expect("read trg_item_updated_at");
    assert_eq!(enabled, "O", "0024 re-enables trg_item_updated_at");
    let constraints: Vec<(String, bool)> = sqlx::query_as(
        "SELECT conname::text, convalidated FROM pg_constraint \
          WHERE conrelid = 'item'::regclass \
            AND conname IN ('item_status_check', 'chk_item_status')",
    )
    .fetch_all(pool)
    .await
    .expect("read item's status constraints");
    assert_eq!(
        constraints,
        vec![("chk_item_status".to_owned(), true)],
        "0001's item_status_check is gone and chk_item_status is validated"
    );

    db.drop_db().await;
}

/// MOD-144: an item that already has two live graph runs (`stopped` is live, MOD-125) would make
/// `uq_run_item_live` fail with a bare 23505, so 0024 refuses first, naming the items, and the
/// transaction leaves the database at v23. A live chat run beside a live graph run is not two.
#[tokio::test]
async fn migration_0024_refuses_two_live_graph_runs_naming_the_items() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(23, &db.pool)
        .await
        .expect("apply 0001 through 0022");
    let pool = &db.pool;
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'mod144')")
        .bind(user)
        .execute(pool)
        .await
        .expect("insert app_user");
    let box_id = insert_box(pool, user).await;
    let pk = plant_project_kind(pool, user, "mod144").await;

    // (number, planted status, two runs as (kind, status) in queue order)
    type Planted<'a> = (i32, &'a str, [(&'a str, &'a str); 2]);
    let rows: &[Planted<'_>] = &[
        (
            1,
            "in_progress",
            [("graph", "running"), ("graph", "stopped")],
        ),
        (
            2,
            "queued",
            [("graph", "queued"), ("graph", "awaiting_approval")],
        ),
        (
            3,
            "in_progress",
            [("graph", "running"), ("chat", "running")],
        ),
    ];
    let mut second = 0;
    let mut first = None;
    for (number, status, runs) in rows {
        let item = plant_item(pool, pk, *number, status, None, user).await;
        first.get_or_insert(item);
        for (kind, run_status) in runs {
            second += 1;
            insert_item_run(
                pool,
                pk.0,
                item,
                kind,
                run_status,
                &format!("2020-01-01T00:00:{second:02}Z"),
                box_id,
                user,
            )
            .await
            .expect("plant a live run");
        }
    }

    let err = MIGRATOR
        .run_to(24, pool)
        .await
        .expect_err("two live graph runs on one item refuse 0024");
    let text = err.to_string();
    assert!(
        text.contains("mod144:RES-1") && text.contains("mod144:RES-2"),
        "the refusal names both items, got {text}"
    );
    assert!(
        !text.contains("RES-3"),
        "a live chat run beside a live graph run is not two live graph runs, got {text}"
    );
    assert_eq!(
        common::count(pool, "_sqlx_migrations").await,
        23,
        "the refused migration is not recorded"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM item WHERE id = $1")
        .bind(first.expect("RES-1 planted"))
        .fetch_one(pool)
        .await
        .expect("read RES-1");
    assert_eq!(status, "in_progress", "nothing of 0024 applied");
    let indexes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_indexes WHERE indexname = 'uq_run_item_live'")
            .fetch_one(pool)
            .await
            .expect("read pg_indexes");
    assert_eq!(indexes, 0, "uq_run_item_live was rolled back with the rest");

    db.drop_db().await;
}

/// MOD-144: after 0024 the database itself holds "one live graph run per item"
/// (`uq_run_item_live`, every pair of live statuses including `stopped`), while a live chat run
/// and any number of finished or cancelled graph runs sit beside the live one; and an item can
/// no longer be stored at a removed status (`chk_item_status`).
#[tokio::test]
async fn migration_0024_backs_one_live_graph_run_per_item() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let box_id = db.store.this_box().as_uuid();
    let pk = plant_project_kind(pool, user, "mod144").await;
    let live = ["queued", "running", "awaiting_approval", "stopped"];

    let mut number = 0;
    for first in live {
        for second in live {
            number += 1;
            let item = plant_item(pool, pk, number, "open", None, user).await;
            insert_item_run(
                pool,
                pk.0,
                item,
                "graph",
                first,
                "2020-01-01T00:00:01Z",
                box_id,
                user,
            )
            .await
            .expect("the first live graph run is admitted");
            let err = insert_item_run(
                pool,
                pk.0,
                item,
                "graph",
                second,
                "2020-01-01T00:00:02Z",
                box_id,
                user,
            )
            .await
            .expect_err("a second live graph run is refused");
            assert_eq!(
                err.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("23505"),
                "a {second} graph run beside a {first} one is a unique violation"
            );
            assert_refused_by(
                err,
                "uq_run_item_live",
                &format!("a {second} graph run beside a {first} one"),
            );
        }
    }

    number += 1;
    let item = plant_item(pool, pk, number, "open", None, user).await;
    for (second, (kind, status)) in [
        ("graph", "done"),
        ("graph", "failed"),
        ("graph", "cancelled"),
        ("graph", "running"),
        ("chat", "running"),
    ]
    .into_iter()
    .enumerate()
    {
        insert_item_run(
            pool,
            pk.0,
            item,
            kind,
            status,
            &format!("2020-01-01T00:00:{:02}Z", second + 1),
            box_id,
            user,
        )
        .await
        .unwrap_or_else(|err| panic!("a {status} {kind} run beside the others: {err}"));
    }

    number += 1;
    let err = sqlx::query(
        "INSERT INTO item (project_id, kind_id, key_prefix, key_number, title, status, \
         created_by) VALUES ($1, $2, 'RES', $3, 'r', 'queued', $4)",
    )
    .bind(pk.0)
    .bind(pk.1)
    .bind(number)
    .bind(user)
    .execute(pool)
    .await
    .expect_err("a removed status is refused");
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23514"),
        "a removed status is a check violation"
    );
    assert_refused_by(err, "chk_item_status", "item.status = 'queued'");

    db.drop_db().await;
}

/// MOD-144 Δ2: `uq_run_item_live` indexes exactly the live run statuses, `RunStatus::is_active`
/// (`stopped` included), so the index, `create_run`'s check and the Rust law cannot drift apart.
#[tokio::test]
async fn uq_run_item_live_matches_run_status_is_active() {
    use htui_core::model::RunStatus;

    let Some(db) = common::fresh_db().await else {
        return;
    };
    let def: String = sqlx::query_scalar("SELECT pg_get_indexdef('uq_run_item_live'::regclass)")
        .fetch_one(&db.pool)
        .await
        .expect("read uq_run_item_live");
    assert!(
        def.starts_with("CREATE UNIQUE INDEX uq_run_item_live ON public.run USING btree (item_id)"),
        "one row per item, got {def}"
    );
    let quoted: BTreeSet<&str> = def.split('\'').skip(1).step_by(2).collect();
    let expected: BTreeSet<&str> = RunStatus::ALL
        .iter()
        .filter(|s| s.is_active())
        .map(|s| s.as_str())
        .chain(["graph"])
        .collect();
    assert_eq!(
        quoted, expected,
        "the index covers graph runs at exactly the live statuses, got {def}"
    );

    db.drop_db().await;
}

/// MOD-147 milestone 1: a workspace's scope row (`owner_workspace_id`, type `workspace`, slug
/// `@<workspace slug>`), raw-inserted the way `create_workspace` and the bootstrap write it.
/// The result is the statement's, so a refusal can be asserted.
async fn try_scope_row(
    pool: &sqlx::PgPool,
    user: uuid::Uuid,
    workspace: uuid::Uuid,
    slug: &str,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project (id, slug, name, type, owner_workspace_id, created_by) \
         VALUES ($1, $2, $2, 'workspace', $3, $4)",
    )
    .bind(id)
    .bind(slug)
    .bind(workspace)
    .bind(user)
    .execute(pool)
    .await
    .map(|_| id)
}

/// Inserts a `document` in the 0026 shape: `project_id` on every row, `item_id` only on an item
/// document. The result is the statement's, so a refusal can be asserted.
async fn try_document(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    item: Option<uuid::Uuid>,
    kind: &str,
    version: i32,
    user: uuid::Uuid,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO document (id, project_id, item_id, kind, version, title, body, created_by) \
         VALUES ($1, $2, $3, $4, $5, 't', 'b', $6)",
    )
    .bind(id)
    .bind(project)
    .bind(item)
    .bind(kind)
    .bind(version)
    .bind(user)
    .execute(pool)
    .await
    .map(|_| id)
}

/// `(is_nullable)` of `table.column`, or `None` when the column does not exist.
async fn column_nullable(pool: &sqlx::PgPool, table: &str, column: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT is_nullable::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2",
    )
    .bind(table)
    .bind(column)
    .fetch_optional(pool)
    .await
    .unwrap_or_else(|err| panic!("read {table}.{column}'s column: {err}"))
}

/// MOD-147 (plan D2, D8): 0026 backfills `document.project_id` from the item, keeps `item_id`,
/// makes `project_id` NOT NULL and `item_id` nullable, adds `project.owner_workspace_id` and
/// renames `workspace_box_path.root_path` to `folder_path`. It writes no scope row: those are the
/// bootstrap's (code, `htui_core::seed`), not the migration's. Staged at v25, as on a real box.
#[tokio::test]
async fn migration_0026_backfills_document_project_and_keeps_item() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(25, &db.pool)
        .await
        .expect("apply 0001 through 0025");
    let pool = &db.pool;
    let user = insert_user(pool, "mod147").await;
    insert_workspace(pool, user, "shop").await;
    let pk = plant_project_kind(pool, user, "shop-app").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let mut documents = Vec::new();
    for version in [1, 2] {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO document (id, item_id, kind, version, title, body, created_by) \
             VALUES ($1, $2, 'plan', $3, 'p', 'b', $4)",
        )
        .bind(id)
        .bind(item)
        .bind(version)
        .bind(user)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("insert a v25 document v{version}: {err}"));
        documents.push(id);
    }

    MIGRATOR.run(pool).await.expect("apply 0026");

    for id in documents {
        let (project, owner_item): (uuid::Uuid, Option<uuid::Uuid>) =
            sqlx::query_as("SELECT project_id, item_id FROM document WHERE id = $1")
                .bind(id)
                .fetch_one(pool)
                .await
                .expect("read the backfilled document");
        assert_eq!(
            (project, owner_item),
            (pk.0, Some(item)),
            "a document from before 0026 names its item's project and keeps its item"
        );
    }
    for (table, column, nullable) in [
        ("document", "project_id", "NO"),
        ("document", "item_id", "YES"),
        ("project", "owner_workspace_id", "YES"),
        ("workspace_box_path", "folder_path", "NO"),
    ] {
        assert_eq!(
            column_nullable(pool, table, column).await.as_deref(),
            Some(nullable),
            "{table}.{column} exists with is_nullable {nullable}"
        );
    }
    assert_eq!(
        column_nullable(pool, "workspace_box_path", "root_path").await,
        None,
        "workspace_box_path.root_path is renamed, not kept"
    );
    let scope_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM project WHERE owner_workspace_id IS NOT NULL")
            .fetch_one(pool)
            .await
            .expect("count scope rows");
    assert_eq!(
        scope_rows, 0,
        "0026 writes no scope row: the bootstrap does (MOD-147 T3)"
    );

    db.drop_db().await;
}

/// MOD-147 (plan D3): two CHECKs tie `owner_workspace_id` set, type `workspace` and an `@` slug
/// together; one scope row per workspace; an item document's `project_id` must be its item's.
#[tokio::test]
async fn migration_0026_checks_refuse_a_half_scope_row() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let workspace = insert_workspace(pool, user, "shop").await;

    assert_refused(
        sqlx::query("INSERT INTO project (slug, name, created_by) VALUES ('@x', 'x', $1)")
            .bind(user)
            .execute(pool)
            .await,
        "23514",
        "chk_project_scope_slug",
        "a user project with an @ slug",
    );
    assert_refused(
        sqlx::query(
            "INSERT INTO project (slug, name, type, created_by) VALUES ('x', 'x', 'workspace', $1)",
        )
        .bind(user)
        .execute(pool)
        .await,
        "23514",
        "chk_project_scope_row",
        "a workspace-typed project without an owner",
    );
    try_scope_row(pool, user, workspace, "@shop")
        .await
        .expect("a whole scope row lands");
    assert_refused(
        try_scope_row(pool, user, workspace, "@shop-again").await,
        "23505",
        "uq_project_owner_workspace",
        "a second scope row for one workspace",
    );

    let (here, kind) = plant_project_kind(pool, user, "here").await;
    let (there, _) = plant_project_kind(pool, user, "there").await;
    let item = plant_item(pool, (here, kind), 1, "open", None, user).await;
    assert_refused(
        try_document(pool, there, Some(item), "plan", 1, user).await,
        "23503",
        "fk_document_item_project",
        "an item document naming another project",
    );
    try_document(pool, here, Some(item), "plan", 1, user)
        .await
        .expect("an item document naming its item's project lands");

    db.drop_db().await;
}

/// MOD-147 (ANA-35 D2): owner documents (`item_id` NULL) version per (owner, kind) under
/// `uq_document_owner_kind_version`, which is NULLS NOT DISTINCT, so two owner v1s collide; an
/// item document of the same kind and version beside them does not.
#[tokio::test]
async fn migration_0026_versions_owner_documents_per_owner_and_kind() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let pk = plant_project_kind(pool, user, "owner").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;

    try_document(pool, pk.0, None, "goals", 1, user)
        .await
        .expect("an owner document v1 lands");
    assert_refused(
        try_document(pool, pk.0, None, "goals", 1, user).await,
        "23505",
        "uq_document_owner_kind_version",
        "a second owner `goals` v1",
    );
    try_document(pool, pk.0, None, "goals", 2, user)
        .await
        .expect("an owner document v2 lands");
    try_document(pool, pk.0, Some(item), "goals", 1, user)
        .await
        .expect("an item document `goals` v1 of the same project lands");

    db.drop_db().await;
}

/// MOD-147 (plan D3): `@` slugs and the type `workspace` are reserved for scope rows, so 0026
/// refuses a database whose projects already use either, naming them (and nothing else), and the
/// transaction leaves the database at v25.
#[tokio::test]
async fn migration_0026_refuses_a_reserved_slug_naming_the_projects() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(25, &db.pool)
        .await
        .expect("apply 0001 through 0025");
    let pool = &db.pool;
    let user = insert_user(pool, "mod147").await;
    insert_project(pool, user, "@legacy").await;
    let typed = insert_project(pool, user, "typed-as-workspace").await;
    sqlx::query("UPDATE project SET type = 'workspace' WHERE id = $1")
        .bind(typed)
        .execute(pool)
        .await
        .expect("type a v25 project workspace");
    insert_project(pool, user, "ordinary-shop").await;

    let err = MIGRATOR
        .run_to(26, pool)
        .await
        .expect_err("a reserved slug refuses 0026");
    let text = err.to_string();
    assert!(
        text.contains("MOD-147") && text.contains("@legacy") && text.contains("typed-as-workspace"),
        "the refusal names the migration and both projects, got {text}"
    );
    assert!(
        !text.contains("ordinary-shop"),
        "a project using neither is not named, got {text}"
    );
    assert_eq!(
        common::count(pool, "_sqlx_migrations").await,
        25,
        "the refused migration is not recorded"
    );
    assert_eq!(
        column_nullable(pool, "document", "project_id").await,
        None,
        "nothing of 0026 applied"
    );

    db.drop_db().await;
}

/// MOD-147 (plan D6 as amended, A1): deleting a workspace cascades its scope row and everything
/// the row owns (graph, phase, kind, template, owner document). `item_kind.default_graph_id` is
/// NO ACTION, and the one statement removes both ends, so it does not trip.
#[tokio::test]
async fn migration_0026_deleting_a_workspace_cascades_its_scope_row() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let workspace = insert_workspace(pool, user, "shop").await;
    let scope = try_scope_row(pool, user, workspace, "@shop")
        .await
        .expect("a scope row lands");
    let graph = insert_graph(pool, scope, "ws").await;
    insert_phase(pool, graph, 0, "plan", 1, 0).await;
    sqlx::query(
        "INSERT INTO item_kind (project_id, prefix, name, default_graph_id) \
         VALUES ($1, 'WS', 'workspace', $2)",
    )
    .bind(scope)
    .bind(graph)
    .execute(pool)
    .await
    .expect("insert the scope row's kind");
    sqlx::query(
        "INSERT INTO prompt_template (project_id, name, version, body, created_by) \
         VALUES ($1, 'plan', 1, 'b', $2)",
    )
    .bind(scope)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert the scope row's template");
    try_document(pool, scope, None, "goals", 1, user)
        .await
        .expect("an owner document on the scope row lands");

    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(workspace)
        .execute(pool)
        .await
        .expect("deleting the workspace cascades");

    for (table, sql) in [
        ("project", "SELECT count(*) FROM project WHERE id = $1"),
        (
            "step_graph",
            "SELECT count(*) FROM step_graph WHERE project_id = $1",
        ),
        (
            "item_kind",
            "SELECT count(*) FROM item_kind WHERE project_id = $1",
        ),
        (
            "prompt_template",
            "SELECT count(*) FROM prompt_template WHERE project_id = $1",
        ),
        (
            "document",
            "SELECT count(*) FROM document WHERE project_id = $1",
        ),
    ] {
        let left: i64 = sqlx::query_scalar(sql)
            .bind(scope)
            .fetch_one(pool)
            .await
            .unwrap_or_else(|err| panic!("count {table}: {err}"));
        assert_eq!(
            left, 0,
            "the scope row's {table} rows went with the workspace"
        );
    }
    let phases: i64 =
        sqlx::query_scalar("SELECT count(*) FROM step_graph_phase WHERE graph_id = $1")
            .bind(graph)
            .fetch_one(pool)
            .await
            .expect("count the graph's phases");
    assert_eq!(phases, 0, "the scope row's phases went with its graph");

    db.drop_db().await;
}

/// Inserts a `run_step` on `run` at `position` (phase `implement`) with MOD-139's three columns
/// (`0029_divided_fanout.sql`), straight through SQL so only the migration's rules decide.
async fn insert_role_step(
    pool: &sqlx::PgPool,
    run: uuid::Uuid,
    position: i32,
    role: &str,
    parent: Option<uuid::Uuid>,
    key: Option<&str>,
) -> Result<uuid::Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO run_step (id, run_id, position, phase_name, role, parent_step_id, node_key) \
         VALUES (gen_random_uuid(), $1, $2, 'implement', $3, $4, $5) RETURNING id",
    )
    .bind(run)
    .bind(position)
    .bind(role)
    .bind(parent)
    .bind(key)
    .fetch_one(pool)
    .await
}

/// MOD-139 plan D1 (blueprint §T1.2 rows 3, 5-8, P-2): `0029_divided_fanout.sql`'s four
/// `run_step` CHECKs and the parent foreign key. A planner, a part under it with a key, and the
/// stage rows at -1 and -3 are admitted. A stage outside -4..-1 (0033 widened 0029's -3..-1 to
/// take MOD-164's capture stage at -4), a stage with an unknown or a NULL key, a `step` at a
/// negative position, a part missing its parent or its key, an unknown role,
/// an unknown parent, a parent of another run (MOD-139 M1 F1: the foreign key is
/// `(run_id, parent_step_id)`) and a step that is its own parent (MOD-139 M1 R1: the foreign key
/// alone would pass it, since it is checked once the row is in) are each refused by the one rule
/// that names them.
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_0029_step_role_checks_refuse_what_they_name() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pool = &db.pool;
    let run = ids::RUN_1.as_uuid();

    let planner = insert_role_step(pool, run, 70, "planner", None, None)
        .await
        .expect("a planner is admitted");
    insert_role_step(pool, run, 71, "part", Some(planner), Some("implement/api"))
        .await
        .expect("a part with its parent and key is admitted");
    insert_role_step(pool, run, -1, "stage", None, Some("collect"))
        .await
        .expect("the collect stage at -1 is admitted");
    insert_role_step(pool, run, -3, "stage", None, Some("pick"))
        .await
        .expect("the pick stage at -3 is admitted");
    insert_role_step(pool, run, -5, "stage", None, Some("revalidate"))
        .await
        .expect("the revalidate stage at -5 is admitted (0051)");
    let stored: (String, Option<uuid::Uuid>, Option<String>) = sqlx::query_as(
        "SELECT role, parent_step_id, node_key FROM run_step WHERE run_id = $1 AND position = 71",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .expect("read the part back");
    assert_eq!(
        stored,
        (
            "part".to_owned(),
            Some(planner),
            Some("implement/api".to_owned())
        ),
        "the part reads back as written"
    );

    for (position, role, parent, key, constraint, what) in [
        (
            -6,
            "stage",
            None,
            Some("pick"),
            "chk_run_step_stage",
            "a stage at -6",
        ),
        (
            0,
            "stage",
            None,
            Some("pick"),
            "chk_run_step_stage",
            "a stage at 0",
        ),
        (
            -2,
            "stage",
            None,
            Some("nope"),
            "chk_run_step_stage",
            "a stage keyed nope",
        ),
        (
            -1,
            "stage",
            None,
            None,
            "chk_run_step_stage",
            "a stage at -1 with no key",
        ),
        (-1, "step", None, None, "chk_run_step_stage", "a step at -1"),
        (
            72,
            "part",
            None,
            Some("implement/x"),
            "chk_run_step_part",
            "a part with no parent",
        ),
        (
            73,
            "part",
            Some(planner),
            None,
            "chk_run_step_part",
            "a part with no key",
        ),
        (
            74,
            "swarm",
            None,
            None,
            "chk_run_step_role",
            "the role swarm",
        ),
    ] {
        assert_refused(
            insert_role_step(pool, run, position, role, parent, key).await,
            "23514",
            constraint,
            what,
        );
    }
    assert_refused(
        insert_role_step(
            pool,
            run,
            75,
            "part",
            Some(uuid::Uuid::now_v7()),
            Some("implement/y"),
        )
        .await,
        "23503",
        "fk_run_step_parent_step",
        "a part under an unknown parent",
    );
    let other_planner = insert_role_step(pool, ids::RUN_2.as_uuid(), 70, "planner", None, None)
        .await
        .expect("a planner of another run");
    assert_refused(
        insert_role_step(
            pool,
            run,
            76,
            "part",
            Some(other_planner),
            Some("implement/z"),
        )
        .await,
        "23503",
        "fk_run_step_parent_step",
        "a part under a planner of another run",
    );
    assert_refused(
        sqlx::query_scalar::<_, uuid::Uuid>(
            "INSERT INTO run_step (id, run_id, position, phase_name, role, parent_step_id, node_key) \
             SELECT x, $1, 77, 'implement', 'part', x, 'implement/self' \
             FROM (SELECT gen_random_uuid() AS x) AS fresh RETURNING id",
        )
        .bind(run)
        .fetch_one(pool)
        .await,
        "23514",
        "chk_run_step_parent_not_self",
        "a step that is its own parent",
    );
    let listed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_step WHERE run_id = $1 AND parent_step_id = id",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .expect("count self-parented steps");
    assert_eq!(listed, 0, "no step names itself as its parent");

    db.drop_db().await;
}

/// Inserts one `memory_entry` (`kind = 'fact'`) with `source` and `run_id`, and answers its id, or
/// the statement's error for the 0033 refusal tests (MOD-164 plan D1).
async fn insert_sourced_memory_entry(
    pool: &sqlx::PgPool,
    subject: &str,
    source: &str,
    run: Option<uuid::Uuid>,
) -> Result<uuid::Uuid, sqlx::Error> {
    use htui_core::fixtures::ids;
    sqlx::query_scalar(
        "INSERT INTO memory_entry (id, project_id, kind, subject, body, created_by, source, run_id) \
         VALUES (gen_random_uuid(), $1, 'fact', $2, 'body', $3, $4, $5) RETURNING id",
    )
    .bind(ids::PROJECT_HTUI.as_uuid())
    .bind(subject)
    .bind(ids::USER.as_uuid())
    .bind(source)
    .bind(run)
    .fetch_one(pool)
    .await
}

/// MOD-164 plan D1: `0033_memory_capture.sql`'s rules. A person's entry naming a run is refused by
/// `chk_memory_entry_person_has_no_run`, a source outside person and run by the source CHECK; a
/// run's entry with its run, and a person's with none, are admitted, and a person's reads back with
/// zeroed counters. The recreated `trg_memory_entry_updated_at` moves `updated_at` on an UPDATE that
/// moves the counters and `body` together, and on a no-op `SET body = body` (review L6: only a
/// counters-only UPDATE leaves it). `chk_run_step_stage` now takes -4: `capture` there is admitted,
/// and so is `pick` (nothing binds a key to its position), while -5 is refused. `run_id` and
/// `item_id` each have a partial index behind their `ON DELETE SET NULL` (review L5).
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_0031_checks_refuse_what_they_name() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pool = &db.pool;
    let run = ids::RUN_1.as_uuid();

    let person = insert_sourced_memory_entry(pool, "mod164 person", "person", None)
        .await
        .expect("a person's entry with no run is admitted");
    let counters: (String, i32, i32, i32) = sqlx::query_as(
        "SELECT source, shown_steps, shown_done, shown_failed FROM memory_entry WHERE id = $1",
    )
    .bind(person)
    .fetch_one(pool)
    .await
    .expect("read the person's entry back");
    assert_eq!(
        counters,
        ("person".to_owned(), 0, 0, 0),
        "a person's entry defaults its counters to zero"
    );
    insert_sourced_memory_entry(pool, "mod164 run", "run", Some(run))
        .await
        .expect("a run's entry naming its run is admitted");
    assert_refused(
        insert_sourced_memory_entry(pool, "mod164 person with run", "person", Some(run)).await,
        "23514",
        "chk_memory_entry_person_has_no_run",
        "a person's entry naming a run",
    );
    assert_refused(
        insert_sourced_memory_entry(pool, "mod164 robot", "robot", None).await,
        "23514",
        "chk_memory_entry_source",
        "the source robot",
    );
    assert_refused(
        sqlx::query("UPDATE memory_entry SET shown_done = -1 WHERE id = $1")
            .bind(person)
            .execute(pool)
            .await,
        "23514",
        "chk_memory_entry_shown_done",
        "a negative shown_done",
    );

    let updated_at = |id: uuid::Uuid| async move {
        sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
            "SELECT updated_at FROM memory_entry WHERE id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("read updated_at")
    };
    for (statement, what) in [
        (
            "UPDATE memory_entry SET shown_steps = shown_steps + 1, body = 'body, amended' \
             WHERE id = $1",
            "an UPDATE moving the counters and the body",
        ),
        (
            "UPDATE memory_entry SET body = body WHERE id = $1",
            "a no-op UPDATE of the body",
        ),
    ] {
        let before = updated_at(person).await;
        sqlx::query(statement)
            .bind(person)
            .execute(pool)
            .await
            .unwrap_or_else(|err| panic!("{what}: {err}"));
        assert!(updated_at(person).await > before, "{what} moves updated_at");
    }

    for (name, definition) in [
        (
            "idx_memory_entry_run",
            "CREATE INDEX idx_memory_entry_run ON public.memory_entry USING btree (run_id) \
             WHERE (run_id IS NOT NULL)",
        ),
        (
            "idx_memory_entry_item",
            "CREATE INDEX idx_memory_entry_item ON public.memory_entry USING btree (item_id) \
             WHERE (item_id IS NOT NULL)",
        ),
    ] {
        let actual: Option<String> = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap_or_else(|err| panic!("read `{name}`'s definition: {err}"));
        assert_eq!(actual.as_deref(), Some(definition), "0033's `{name}`");
    }

    insert_role_step(pool, run, -4, "stage", None, Some("capture"))
        .await
        .expect("the capture stage at -4 is admitted");
    insert_role_step(pool, ids::RUN_2.as_uuid(), -4, "stage", None, Some("pick"))
        .await
        .expect("pick at -4 is admitted: nothing binds a key to its position");
    assert_refused(
        insert_role_step(pool, run, -6, "stage", None, Some("capture")).await,
        "23514",
        "chk_run_step_stage",
        "a capture stage at -6",
    );

    db.drop_db().await;
}

/// MOD-139 plan D1 (blueprint §T1.2 rows 9-11, 13-14): `run_plan`'s rules. A plan inserted with
/// no status reads `proposed` with NULL `base_refs`; a repeated revision, a negative revision or
/// base position, an unknown scope or status and an admission without refs are each refused by
/// their own name, and so is a planner step of another run (MOD-139 M1 F1: the planner foreign
/// key is `(run_id, planner_step_id)`). Admitting moves `updated_at` (`trg_run_plan_updated_at`),
/// deleting the planner step takes its plans and its part rows, and the four new indexes exist
/// (MOD-139 M1 F1's unique (run_id, id) is one).
#[cfg(feature = "demo")]
#[tokio::test]
async fn the_0029_run_plan_checks_refuse_what_they_name() {
    use htui_core::fixtures::ids;

    let Some(db) = common::demo_db().await else {
        return;
    };
    let pool = &db.pool;
    let run = ids::RUN_1.as_uuid();
    let planner = insert_role_step(pool, run, 80, "planner", None, None)
        .await
        .expect("a planner step");
    let part = insert_role_step(pool, run, 82, "part", Some(planner), Some("implement/api"))
        .await
        .expect("a part under the planner");
    let plan = |revision: i32, scope: &'static str, base_position: i32| {
        sqlx::query_scalar::<_, uuid::Uuid>(
            "INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position, \
                                   body, digest) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, '{}'::jsonb, 'sha256:x') RETURNING id",
        )
        .bind(run)
        .bind(revision)
        .bind(planner)
        .bind(scope)
        .bind(base_position)
        .fetch_one(pool)
    };

    let id = plan(0, "parts", 81).await.expect("a plan is admitted");
    let (status, refs, created, updated): (
        String,
        Option<serde_json::Value>,
        chrono::DateTime<chrono::Utc>,
        chrono::DateTime<chrono::Utc>,
    ) = sqlx::query_as(
        "SELECT status, base_refs, created_at, updated_at FROM run_plan WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("read the plan back");
    assert_eq!(
        (status.as_str(), refs),
        ("proposed", None),
        "an inserted plan is proposed with no refs"
    );

    assert_refused(
        plan(0, "graph", 81).await,
        "23505",
        "uq_run_plan_revision",
        "a repeated revision",
    );
    let other_planner = insert_role_step(pool, ids::RUN_2.as_uuid(), 80, "planner", None, None)
        .await
        .expect("a planner step of another run");
    assert_refused(
        sqlx::query_scalar::<_, uuid::Uuid>(
            "INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, base_position, \
                                   body, digest) \
             VALUES (gen_random_uuid(), $1, 1, $2, 'parts', 81, '{}'::jsonb, 'sha256:x') \
             RETURNING id",
        )
        .bind(run)
        .bind(other_planner)
        .fetch_one(pool)
        .await,
        "23503",
        "fk_run_plan_planner_step",
        "a planner step of another run",
    );
    assert_refused(
        plan(-1, "parts", 81).await,
        "23514",
        "chk_run_plan_revision",
        "revision -1",
    );
    assert_refused(
        plan(1, "parts", -1).await,
        "23514",
        "chk_run_plan_base_position",
        "base position -1",
    );
    assert_refused(
        plan(1, "nodes", 81).await,
        "23514",
        "chk_run_plan_scope",
        "the scope nodes",
    );
    assert_refused(
        sqlx::query("UPDATE run_plan SET status = 'done' WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await,
        "23514",
        "chk_run_plan_status",
        "the status done",
    );
    assert_refused(
        sqlx::query("UPDATE run_plan SET status = 'admitted' WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await,
        "23514",
        "chk_run_plan_admitted_base_refs",
        "an admission without refs",
    );

    sqlx::query("UPDATE run_plan SET status = 'admitted', base_refs = $2 WHERE id = $1")
        .bind(id)
        .bind(json!({"r": "abc"}))
        .execute(pool)
        .await
        .expect("an admission with refs lands");
    let moved: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM run_plan WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("read updated_at");
    assert_eq!(created, updated, "inserted with created_at == updated_at");
    assert!(
        moved > updated,
        "the status move moves updated_at through the trigger"
    );

    sqlx::query("DELETE FROM run_step WHERE id = $1")
        .bind(planner)
        .execute(pool)
        .await
        .expect("delete the planner step");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM run_plan WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
        .expect("count the run's plans");
    assert_eq!(left, 0, "deleting the planner step takes its plans");
    let parts: i64 = sqlx::query_scalar("SELECT count(*) FROM run_step WHERE id = $1")
        .bind(part)
        .fetch_one(pool)
        .await
        .expect("count the part");
    assert_eq!(parts, 0, "deleting the planner step takes its part rows");

    let indexes: BTreeSet<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = 'public' \
         AND indexname IN ('idx_run_step_parent_step', 'idx_run_plan_updated_at', \
                           'idx_run_plan_planner_step', 'uq_run_step_run_id')",
    )
    .fetch_all(pool)
    .await
    .expect("read pg_indexes")
    .into_iter()
    .collect();
    assert_eq!(
        indexes,
        BTreeSet::from(
            [
                "idx_run_plan_planner_step",
                "idx_run_plan_updated_at",
                "idx_run_step_parent_step",
                "uq_run_step_run_id"
            ]
            .map(str::to_owned)
        ),
        "0029 creates its four indexes, the composite keys' unique (run_id, id) among them"
    );

    db.drop_db().await;
}

/// MOD-139 plan D1: 0029 backfills nothing. A `run_step` written before it reads `role = 'step'`
/// with no parent and no key, and `role` is `NOT NULL DEFAULT 'step'`. Staged at v28, as on a real
/// box.
#[tokio::test]
async fn migration_0029_defaults_existing_steps_to_step() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(28, &db.pool)
        .await
        .expect("apply 0001 through 0028");
    let pool = &db.pool;
    let user = insert_user(pool, "mod139").await;
    let project = insert_project(pool, user, "divided").await;
    let box_id = insert_box(pool, user).await;
    let run = insert_run(pool, project, "chat", "done", box_id, user).await;
    let mut steps = Vec::new();
    for position in [0, 1] {
        let id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO run_step (run_id, position, phase_name, status) \
             VALUES ($1, $2, 'chat', 'done') RETURNING id",
        )
        .bind(run)
        .bind(position)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("insert a v28 step at {position}: {err}"));
        steps.push(id);
    }

    MIGRATOR.run(pool).await.expect("apply 0029");

    for id in steps {
        let row: (String, Option<uuid::Uuid>, Option<String>) =
            sqlx::query_as("SELECT role, parent_step_id, node_key FROM run_step WHERE id = $1")
                .bind(id)
                .fetch_one(pool)
                .await
                .expect("read the migrated step");
        assert_eq!(
            row,
            ("step".to_owned(), None, None),
            "a step from before 0029 is an ordinary step with no parent and no key"
        );
    }
    let (nullable, default): (String, Option<String>) = sqlx::query_as(
        "SELECT is_nullable::text, column_default::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'run_step' AND column_name = 'role'",
    )
    .fetch_one(pool)
    .await
    .expect("read run_step.role's column");
    assert_eq!(
        (nullable.as_str(), default.as_deref()),
        ("NO", Some("'step'::text")),
        "run_step.role is NOT NULL DEFAULT 'step'"
    );
    for column in ["parent_step_id", "node_key"] {
        assert_eq!(
            column_nullable(pool, "run_step", column).await.as_deref(),
            Some("YES"),
            "run_step.{column} is nullable"
        );
    }

    db.drop_db().await;
}

/// MOD-147 (blueprint T1.3): `CACHE_MIGRATOR` runs before the `schema_version` check
/// (`cache/mod.rs`), so cache 0009 must apply on a populated 0008 mirror. `document` is dropped
/// and recreated in the new shape (the forced rebuild refills it); `project` keeps its rows and
/// gains `owner_workspace_id`. Needs no server and therefore never skips.
#[tokio::test]
async fn cache_0009_applies_over_a_populated_0008_mirror() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let dir = tempfile::tempdir().expect("a temp cache dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("cache.sqlite"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open the cache file");
    htui_store::CACHE_MIGRATOR
        .run_to(8, &pool)
        .await
        .expect("apply cache 0001 through 0008");
    sqlx::query(
        "INSERT INTO project (id, slug, name, created_by, created_at, updated_at) \
         VALUES ('p1', 'shop-app', 'Shop', 'u1', 1, 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a 0008 project");
    sqlx::query(
        "INSERT INTO document (id, item_id, kind, version, title, body, created_by, created_at) \
         VALUES ('d1', 'i1', 'plan', 1, 't', 'b', 'u1', 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a 0008 document");

    htui_store::CACHE_MIGRATOR
        .run(&pool)
        .await
        .expect("cache 0009 applies over a populated 0008 file");

    let notnull = |table: &'static str, column: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT \"notnull\" FROM pragma_table_info(?1) WHERE name = ?2",
            )
            .bind(table)
            .bind(column)
            .fetch_optional(&pool)
            .await
            .unwrap_or_else(|err| panic!("read {table}.{column}: {err}"))
        }
    };
    assert_eq!(
        notnull("document", "project_id").await,
        Some(1),
        "document.project_id is NOT NULL"
    );
    assert_eq!(
        notnull("document", "item_id").await,
        Some(0),
        "document.item_id is nullable"
    );
    assert_eq!(
        notnull("project", "owner_workspace_id").await,
        Some(0),
        "project.owner_workspace_id exists, nullable"
    );
    let documents: i64 = sqlx::query_scalar("SELECT count(*) FROM document")
        .fetch_one(&pool)
        .await
        .expect("count documents");
    assert_eq!(
        documents, 0,
        "document is recreated empty; the rebuild refills it"
    );
    let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM project")
        .fetch_one(&pool)
        .await
        .expect("count projects");
    assert_eq!(projects, 1, "project keeps its rows");
    for index in [
        "idx_cache_document_item",
        "idx_cache_document_project",
        "idx_cache_project_owner",
    ] {
        let found: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
        )
        .bind(index)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|err| panic!("look up {index}: {err}"));
        assert_eq!(found, 1, "index {index} exists");
    }

    pool.close().await;
}

/// MOD-139 M1 (plan D2): cache 0010 applies over a populated 0009 mirror, since `CACHE_MIGRATOR`
/// runs before the `schema_version` check. An existing `run_step` row reads `role = 'step'` with
/// no parent and no node key (`role`'s DEFAULT), and `run_plan` exists. Needs no server and
/// therefore never skips.
#[tokio::test]
async fn cache_0010_applies_over_a_populated_0009_mirror() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let dir = tempfile::tempdir().expect("a temp cache dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("cache.sqlite"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open the cache file");
    htui_store::CACHE_MIGRATOR
        .run_to(9, &pool)
        .await
        .expect("apply cache 0001 through 0009");
    sqlx::query(
        "INSERT INTO run_step (id, run_id, position, phase_name, status, updated_at) \
         VALUES ('s1', 'r1', 0, 'implement', 'done', 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a 0009 run_step");
    htui_store::CACHE_MIGRATOR
        .run(&pool)
        .await
        .expect("cache 0010 applies over a populated 0009 file");

    let (role, parent, key): (String, Option<String>, Option<String>) =
        sqlx::query_as("SELECT role, parent_step_id, node_key FROM run_step WHERE id = 's1'")
            .fetch_one(&pool)
            .await
            .expect("read the kept row");
    assert_eq!(
        (role.as_str(), parent, key),
        ("step", None, None),
        "an existing row is an ordinary step with no parent and no node key"
    );

    sqlx::query(
        "INSERT INTO run_plan (id, run_id, revision, planner_step_id, scope, status, \
         base_position, base_refs, body, digest, created_at, updated_at) \
         VALUES ('p1', 'r1', 0, 's1', 'parts', 'proposed', 1, NULL, '{}', 'sha256:x', 1, 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a run_plan row");
    let (revision, status): (i64, String) =
        sqlx::query_as("SELECT revision, status FROM run_plan WHERE run_id = 'r1'")
            .fetch_one(&pool)
            .await
            .expect("read the plan back");
    assert_eq!((revision, status.as_str()), (0, "proposed"));
    let index: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_cache_run_plan_run'",
    )
    .fetch_one(&pool)
    .await
    .expect("look up the run_plan index");
    assert_eq!(index, 1, "idx_cache_run_plan_run exists");

    pool.close().await;
}

/// MOD-150 M3 T2 (plan D9): cache 0011 applies over a populated 0010 mirror, since
/// `CACHE_MIGRATOR` runs before the `schema_version` check. An existing `item_link` row survives,
/// and `item_artifact_link` exists with its columns, keyed on `id`, without `deleted_at` (a
/// tombstone is a delete in the mirror). Needs no server and therefore never skips.
#[tokio::test]
async fn cache_0011_applies_over_a_populated_0010_mirror() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let dir = tempfile::tempdir().expect("a temp cache dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("cache.sqlite"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open the cache file");
    htui_store::CACHE_MIGRATOR
        .run_to(10, &pool)
        .await
        .expect("apply cache 0001 through 0010");
    sqlx::query(
        "INSERT INTO item_link (from_item_id, to_item_id, kind, created_at, updated_at) \
         VALUES ('i1', 'i2', 'relates', 1, 1)",
    )
    .execute(&pool)
    .await
    .expect("insert a 0010 item_link");
    htui_store::CACHE_MIGRATOR
        .run(&pool)
        .await
        .expect("cache 0011 applies over a populated 0010 file");

    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM item_link WHERE from_item_id = 'i1'")
        .fetch_one(&pool)
        .await
        .expect("count the kept link");
    assert_eq!(kept, 1, "the 0010 row is kept");

    sqlx::query(
        "INSERT INTO item_artifact_link (id, from_item_id, kind, to_document_id, \
         to_attachment_id, proposed_by_step_id, created_at, updated_at) \
         VALUES ('l1', 'i1', 'implements', 'd1', NULL, 's1', 1, 2)",
    )
    .execute(&pool)
    .await
    .expect("insert an item_artifact_link row");
    let row: (String, String, Option<String>, Option<String>, i64) = sqlx::query_as(
        "SELECT kind, to_document_id, to_attachment_id, proposed_by_step_id, updated_at \
           FROM item_artifact_link WHERE id = 'l1'",
    )
    .fetch_one(&pool)
    .await
    .expect("read the link back");
    assert_eq!(
        row,
        (
            "implements".to_owned(),
            "d1".to_owned(),
            None,
            Some("s1".to_owned()),
            2
        )
    );
    let duplicate = sqlx::query(
        "INSERT INTO item_artifact_link (id, from_item_id, kind, to_document_id, created_at, \
         updated_at) VALUES ('l1', 'i2', 'relates', 'd2', 1, 1)",
    )
    .execute(&pool)
    .await;
    assert!(duplicate.is_err(), "id is the primary key");
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('item_artifact_link') ORDER BY cid")
            .fetch_all(&pool)
            .await
            .expect("list the columns");
    assert_eq!(
        columns,
        [
            "id",
            "from_item_id",
            "kind",
            "to_document_id",
            "to_attachment_id",
            "proposed_by_step_id",
            "created_at",
            "updated_at",
        ],
        "the Postgres columns less deleted_at"
    );

    pool.close().await;
}

/// MOD-130 M1 T5 (D15, plan P7): cache 0014 applies over a populated 0013 mirror, since
/// `CACHE_MIGRATOR` runs before the `schema_version` check. The planted project, item and run
/// survive with the new level columns `NULL` (inherit); `target` exists with the Postgres columns,
/// timestamps as INTEGER microseconds, keyed on `id`. Needs no server and therefore never skips.
#[tokio::test]
async fn cache_0014_applies_over_a_populated_0013_mirror() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let dir = tempfile::tempdir().expect("a temp cache dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.path().join("cache.sqlite"))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("open the cache file");
    htui_store::CACHE_MIGRATOR
        .run_to(13, &pool)
        .await
        .expect("apply cache 0001 through 0013");
    for plant in [
        "INSERT INTO project (id, slug, name, created_by, created_at, updated_at) \
         VALUES ('p1', 'htui', 'htui', 'u1', 1, 1)",
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, key, title, \
         created_by, created_at, updated_at) \
         VALUES ('i1', 'p1', 'k1', 'FEAT', 1, 'FEAT-1', 'planted', 'u1', 1, 1)",
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
         started_by, queued_at, updated_at) \
         VALUES ('r1', 'p1', 'i1', 'graph', 'auto', 'done', 'b1', 'u1', 1, 1)",
    ] {
        sqlx::query(plant)
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("plant a 0013 row ({plant}): {e}"));
    }
    htui_store::CACHE_MIGRATOR
        .run(&pool)
        .await
        .expect("cache 0014 applies over a populated 0013 file");

    let columns = |table: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
                "SELECT name FROM pragma_table_info('{table}') ORDER BY cid"
            )))
            .fetch_all(&pool)
            .await
            .unwrap_or_else(|e| panic!("list {table}'s columns: {e}"))
        }
    };
    assert_eq!(
        columns("project").await.last().map(String::as_str),
        Some("target_id"),
        "project gains target_id last"
    );
    assert_eq!(
        columns("item").await.last().map(String::as_str),
        Some("target_id"),
        "item gains target_id last"
    );
    assert!(
        columns("run").await.ends_with(&[
            "target_id".to_owned(),
            "target_source".to_owned(),
            "parent_run_id".to_owned(),
            "parent_step_id".to_owned(),
        ]),
        "run gains target_id and target_source, and only cache 0015's parent pair (MOD-143 S4) \
         after them"
    );

    for (table, id) in [("project", "p1"), ("item", "i1")] {
        let target: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT target_id FROM {table} WHERE id = ?"
        )))
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("read the planted {table}: {e}"));
        assert_eq!(target, None, "the planted {table} survives and inherits");
    }
    let run: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT target_id, target_source FROM run WHERE id = 'r1'")
            .fetch_one(&pool)
            .await
            .expect("read the planted run");
    assert_eq!(
        run,
        (None, None),
        "the planted run survives without a target"
    );

    let target: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT name, type, \"notnull\" FROM pragma_table_info('target') ORDER BY cid",
    )
    .fetch_all(&pool)
    .await
    .expect("list target's columns");
    let target: Vec<(&str, &str, i64)> = target
        .iter()
        .map(|(name, kind, notnull)| (name.as_str(), kind.as_str(), *notnull))
        .collect();
    assert_eq!(
        target,
        [
            ("id", "TEXT", 0),
            ("name", "TEXT", 1),
            ("kind", "TEXT", 1),
            ("locator", "TEXT", 1),
            ("box_id", "TEXT", 0),
            ("probed_at", "INTEGER", 0),
            ("probe_error", "TEXT", 0),
            ("retired_at", "INTEGER", 0),
            ("created_at", "INTEGER", 1),
            ("updated_at", "INTEGER", 1),
            ("image_digest", "TEXT", 0),
            ("probed_by_box_id", "TEXT", 0),
        ],
        "the Postgres columns, UUID and JSONB as TEXT, TIMESTAMPTZ as INTEGER microseconds, \
         cache 0016's image_digest (MOD-44 M1 P12), and cache 0017's probed_by_box_id (MOD-131 \
         M1 P9) last"
    );
    sqlx::query(
        "INSERT INTO target (id, name, kind, created_at, updated_at) \
         VALUES ('t1', 'this box', 'local', 1, 2)",
    )
    .execute(&pool)
    .await
    .expect("insert a target row");
    let locator: String = sqlx::query_scalar("SELECT locator FROM target WHERE id = 't1'")
        .fetch_one(&pool)
        .await
        .expect("read the locator");
    assert_eq!(locator, "{}", "the locator defaults to the empty object");
    let duplicate = sqlx::query(
        "INSERT INTO target (id, name, kind, created_at, updated_at) \
         VALUES ('t1', 'other', 'docker', 1, 1)",
    )
    .execute(&pool)
    .await;
    assert!(duplicate.is_err(), "id is the primary key");

    pool.close().await;
}

/// Inserts `from --kind--> to` straight into `item_link`, live.
async fn insert_link(
    pool: &sqlx::PgPool,
    from: uuid::Uuid,
    to: uuid::Uuid,
    kind: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO item_link (from_item_id, to_item_id, kind) VALUES ($1, $2, $3)")
        .bind(from)
        .bind(to)
        .bind(kind)
        .execute(pool)
        .await
        .map(|_| ())
}

/// MOD-150 (plan D5, D8): 0030 swaps the unnamed kind CHECK for `chk_item_link_kind` with seven
/// kinds, keeps every existing link, and adds two partial unique indexes: one live `parent` and
/// one live `duplicates` per item, a tombstone outside both. Staged at v29, as on a real box.
#[tokio::test]
async fn migration_0030_widens_link_kinds_and_backs_one_parent() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(29, &db.pool)
        .await
        .expect("apply 0001 through 0029");
    let pool = &db.pool;
    let user = insert_user(pool, "mod150").await;
    let pk = plant_project_kind(pool, user, "links").await;
    let mut items = Vec::new();
    for number in 1..=4 {
        items.push(plant_item(pool, pk, number, "open", None, user).await);
    }
    let [a, b, c, d] = items[..] else {
        unreachable!("four items")
    };
    for kind in ["blocked_by", "origin", "relates", "supersedes"] {
        insert_link(pool, a, b, kind)
            .await
            .unwrap_or_else(|err| panic!("plant a v29 {kind} link: {err}"));
    }

    MIGRATOR.run(pool).await.expect("apply 0030");

    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM item_link WHERE from_item_id = $1 ORDER BY kind")
            .bind(a)
            .fetch_all(pool)
            .await
            .expect("read the kept links");
    assert_eq!(
        kinds,
        ["blocked_by", "origin", "relates", "supersedes"],
        "every link from before 0030 survives it"
    );
    let old: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint \
          WHERE conrelid = 'item_link'::regclass AND conname = 'item_link_kind_check'",
    )
    .fetch_one(pool)
    .await
    .expect("look up the old CHECK");
    assert_eq!(old, 0, "0001's unnamed kind CHECK is dropped");
    let check: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
          WHERE conrelid = 'item_link'::regclass AND conname = 'chk_item_link_kind'",
    )
    .fetch_one(pool)
    .await
    .expect("read chk_item_link_kind");
    assert_eq!(
        check,
        "CHECK ((kind = ANY (ARRAY['blocked_by'::text, 'origin'::text, 'relates'::text, \
         'supersedes'::text, 'parent'::text, 'duplicates'::text, 'implements'::text])))",
        "chk_item_link_kind lists LinkKind::ALL in order"
    );
    for (index, kind) in [
        ("uq_item_link_one_parent", "parent"),
        ("uq_item_link_one_canonical", "duplicates"),
    ] {
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(index)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {index}: {err}"));
        assert_eq!(
            definition,
            format!(
                "CREATE UNIQUE INDEX {index} ON public.item_link USING btree (from_item_id) \
                 WHERE ((kind = '{kind}'::text) AND (deleted_at IS NULL))"
            ),
            "{index} is unique on from_item_id over live {kind} links"
        );
    }

    for (kind, index, first, second) in [
        ("parent", "uq_item_link_one_parent", b, c),
        ("duplicates", "uq_item_link_one_canonical", b, d),
    ] {
        insert_link(pool, a, first, kind)
            .await
            .unwrap_or_else(|err| panic!("the first live {kind} link: {err}"));
        let err = insert_link(pool, a, second, kind)
            .await
            .expect_err("a second live link of a single-valued kind is refused");
        assert_refused_by(err, index, &format!("a second live {kind} link"));
        sqlx::query(
            "UPDATE item_link SET deleted_at = now() WHERE from_item_id = $1 AND kind = $2",
        )
        .bind(a)
        .bind(kind)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("tombstone the {kind} link: {err}"));
        insert_link(pool, a, second, kind)
            .await
            .unwrap_or_else(|err| panic!("a tombstone is outside {index}: {err}"));
    }
    let err = insert_link(pool, c, d, "blocks")
        .await
        .expect_err("a kind outside the list is refused");
    assert_refused_by(err, "chk_item_link_kind", "item_link.kind = 'blocks'");

    db.drop_db().await;
}

/// Inserts an `item_artifact_link` row from `from` with the two targets as given.
async fn insert_artifact_link(
    pool: &sqlx::PgPool,
    from: uuid::Uuid,
    kind: &str,
    document: Option<uuid::Uuid>,
    attachment: Option<uuid::Uuid>,
) -> Result<uuid::Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO item_artifact_link (from_item_id, kind, to_document_id, to_attachment_id) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(from)
    .bind(kind)
    .bind(document)
    .bind(attachment)
    .fetch_one(pool)
    .await
}

/// MOD-150 M3 (plan D1): 0034 creates `item_artifact_link` as ANA-35 §7.9 writes it, with its
/// constraints named: the kind CHECK lists `ArtifactLinkKind::ALL`, exactly one target is set,
/// a link is unique over a NULL attachment, the trigger moves `updated_at`, the two indexes
/// exist, and a document's delete takes its links. Staged at v33, as on a real box, over an item
/// and a document written before the migration.
#[tokio::test]
async fn migration_0034_creates_item_artifact_link() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(33, &db.pool)
        .await
        .expect("apply 0001 through 0033");
    let pool = &db.pool;
    let user = insert_user(pool, "mod150m3").await;
    let pk = plant_project_kind(pool, user, "docs").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let owner = plant_item(pool, pk, 2, "open", None, user).await;
    let document: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO document (project_id, item_id, kind, version, title, body, created_by) \
         VALUES ($1, $2, 'verdict', 1, 'Verdict', '', $3) RETURNING id",
    )
    .bind(pk.0)
    .bind(owner)
    .bind(user)
    .fetch_one(pool)
    .await
    .expect("plant a v33 document");

    MIGRATOR.run_to(34, pool).await.expect("apply 0034");

    let check: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
          WHERE conrelid = 'item_artifact_link'::regclass \
            AND conname = 'chk_item_artifact_link_kind'",
    )
    .fetch_one(pool)
    .await
    .expect("read chk_item_artifact_link_kind");
    assert_eq!(
        check, "CHECK ((kind = ANY (ARRAY['origin'::text, 'relates'::text, 'implements'::text])))",
        "chk_item_artifact_link_kind lists ArtifactLinkKind::ALL in order"
    );
    for (index, definition) in [
        (
            "idx_item_artifact_link_updated_at",
            "CREATE INDEX idx_item_artifact_link_updated_at ON public.item_artifact_link \
             USING btree (updated_at)",
        ),
        (
            "idx_item_artifact_link_document",
            "CREATE INDEX idx_item_artifact_link_document ON public.item_artifact_link \
             USING btree (to_document_id)",
        ),
        (
            "idx_item_artifact_link_step",
            "CREATE INDEX idx_item_artifact_link_step ON public.item_artifact_link \
             USING btree (proposed_by_step_id)",
        ),
    ] {
        let actual: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(index)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {index}: {err}"));
        assert_eq!(actual, definition, "{index} is as D1 writes it");
    }

    let err = insert_artifact_link(pool, item, "implements", None, None)
        .await
        .expect_err("a link with no target is refused");
    assert_refused_by(
        err,
        "chk_item_artifact_link_target",
        "a link with no target",
    );
    let err = insert_artifact_link(
        pool,
        item,
        "implements",
        Some(document),
        Some(uuid::Uuid::now_v7()),
    )
    .await
    .expect_err("a link with two targets is refused");
    assert_refused_by(
        err,
        "chk_item_artifact_link_target",
        "a link with two targets",
    );
    let err = insert_artifact_link(pool, item, "parent", Some(document), None)
        .await
        .expect_err("an item-only kind is refused");
    assert_refused_by(
        err,
        "chk_item_artifact_link_kind",
        "item_artifact_link.kind = 'parent'",
    );

    let link = insert_artifact_link(pool, item, "implements", Some(document), None)
        .await
        .expect("a link to the v33 document");
    let err = insert_artifact_link(pool, item, "implements", Some(document), None)
        .await
        .expect_err("the same link twice is refused");
    assert_refused_by(
        err,
        "uq_item_artifact_link",
        "the same link twice, the NULL attachments not distinct",
    );
    insert_artifact_link(pool, item, "relates", Some(document), None)
        .await
        .expect("another kind to the same document is another link");

    sqlx::query("UPDATE item_artifact_link SET updated_at = '2000-01-01T00:00:00Z' WHERE id = $1")
        .bind(link)
        .execute(pool)
        .await
        .expect("backdate the link");
    let backdated: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM item_artifact_link WHERE id = $1")
            .bind(link)
            .fetch_one(pool)
            .await
            .expect("read the backdated stamp");
    sqlx::query("UPDATE item_artifact_link SET deleted_at = now() WHERE id = $1")
        .bind(link)
        .execute(pool)
        .await
        .expect("tombstone the link");
    let moved: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM item_artifact_link WHERE id = $1")
            .bind(link)
            .fetch_one(pool)
            .await
            .expect("read the moved stamp");
    assert!(
        moved > backdated,
        "trg_item_artifact_link_updated_at moves updated_at on an update ({backdated} -> {moved})"
    );

    sqlx::query("DELETE FROM document WHERE id = $1")
        .bind(document)
        .execute(pool)
        .await
        .expect("delete the document");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM item_artifact_link")
        .fetch_one(pool)
        .await
        .expect("count the links");
    assert_eq!(left, 0, "a document's delete takes its links");

    db.drop_db().await;
}

/// MOD-147 (blueprint T3.10): 0026 writes no scope row, so the bootstrap gives every workspace
/// that predates it one — `@<slug>`, type `workspace`, owned by the workspace, seeded with the one
/// `WS` kind and the ten templates — and a second pass adds nothing. Staged at v25, as on a real
/// box, with two workspaces written before the migration.
#[tokio::test]
async fn bootstrap_gives_every_existing_workspace_one_scope_row() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(25, &db.pool)
        .await
        .expect("apply 0001 through 0025");
    let pool = &db.pool;
    let user = insert_user(pool, "mod147").await;
    // `shop` gets a name that differs from its slug, so the name check tells them apart.
    let shop = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO workspace (id, slug, name, created_by) VALUES ($1, 'shop', 'Shop Floor', $2)",
    )
    .bind(shop)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert workspace `shop`");
    let lab = insert_workspace(pool, user, "lab").await;
    MIGRATOR.run(pool).await.expect("apply 0026");

    for pass in ["first", "second"] {
        db.store
            .seed_if_empty_as("mod147")
            .await
            .unwrap_or_else(|err| panic!("the {pass} bootstrap pass: {err}"));
        for (workspace, slug, workspace_name) in [(shop, "shop", "Shop Floor"), (lab, "lab", "lab")]
        {
            let rows: Vec<(uuid::Uuid, String, String, String)> = sqlx::query_as(
                "SELECT id, slug, name, type FROM project WHERE owner_workspace_id = $1",
            )
            .bind(workspace)
            .fetch_all(pool)
            .await
            .expect("read the scope rows");
            assert_eq!(
                rows.len(),
                1,
                "{pass} pass: workspace `{slug}` has exactly one scope row"
            );
            let (scope, scope_slug, name, project_type) = rows[0].clone();
            assert_eq!(
                (scope_slug.as_str(), name.as_str(), project_type.as_str()),
                (format!("@{slug}").as_str(), workspace_name, "workspace"),
                "{pass} pass: `@<slug>`, the workspace's name, type `workspace`"
            );
            let kinds: Vec<String> =
                sqlx::query_scalar("SELECT prefix FROM item_kind WHERE project_id = $1")
                    .bind(scope)
                    .fetch_all(pool)
                    .await
                    .expect("read the scope row's kinds");
            assert_eq!(kinds, ["WS"], "{pass} pass: one `WS` kind");
            let templates: i64 =
                sqlx::query_scalar("SELECT count(*) FROM prompt_template WHERE project_id = $1")
                    .bind(scope)
                    .fetch_one(pool)
                    .await
                    .expect("count the scope row's templates");
            assert_eq!(templates, 10, "{pass} pass: the ten default templates");
            let members: i64 =
                sqlx::query_scalar("SELECT count(*) FROM workspace_project WHERE project_id = $1")
                    .bind(scope)
                    .fetch_one(pool)
                    .await
                    .expect("count the scope row's memberships");
            assert_eq!(members, 0, "{pass} pass: a scope row joins no workspace");
        }
    }

    db.drop_db().await;
}

/// MOD-149: a `requirement_area` row, raw-inserted.
async fn insert_requirement_area(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    code: &str,
) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO requirement_area (id, project_id, code, title) VALUES ($1, $2, $3, $3)",
    )
    .bind(id)
    .bind(project)
    .bind(code)
    .execute(pool)
    .await
    .unwrap_or_else(|err| panic!("insert requirement_area {code}: {err}"));
    id
}

/// MOD-149: a `requirement` row in the 0035 shape (`key` written, `number` or `child_number`),
/// raw-inserted. The result is the statement's, so a refusal can be asserted.
#[allow(clippy::too_many_arguments)]
async fn try_requirement(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    area: uuid::Uuid,
    code: &str,
    number: Option<i32>,
    key: &str,
    refines: Option<uuid::Uuid>,
    child_number: Option<i32>,
    user: uuid::Uuid,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO requirement (id, project_id, area_id, area_code, number, key, refines_id, \
                                  child_number, body, priority, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'b', 'must', $9)",
    )
    .bind(id)
    .bind(project)
    .bind(area)
    .bind(code)
    .bind(number)
    .bind(key)
    .bind(refines)
    .bind(child_number)
    .bind(user)
    .execute(pool)
    .await
    .map(|_| id)
}

/// MOD-149 plan D1: 0035 turns `requirement.key` into a stored column, keeping every value, and
/// re-letters a workspace scope row's keys `W-`; `number` becomes nullable beside the new
/// `refines_id` and `child_number`, and `requirement_child_counter` is created. Staged at v34, as
/// on a real box.
#[tokio::test]
async fn migration_0035_stores_keys_and_letters_scope_rows() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(34, &db.pool)
        .await
        .expect("apply 0001 through 0034");
    let pool = &db.pool;
    let user = insert_user(pool, "mod149").await;
    let (project, _) = plant_project_kind(pool, user, "shop-app").await;
    let workspace = insert_workspace(pool, user, "shop").await;
    let scope = try_scope_row(pool, user, workspace, "@shop")
        .await
        .expect("plant the scope row");
    let mut planted = Vec::new();
    for (owner, code) in [(project, "ENT"), (scope, "ORCH")] {
        let area = insert_requirement_area(pool, owner, code).await;
        // v34's `key` is generated: the insert names no key.
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO requirement (id, project_id, area_id, area_code, number, body, priority, \
                                      created_by) VALUES ($1, $2, $3, $4, 1, 'b', 'must', $5)",
        )
        .bind(id)
        .bind(owner)
        .bind(area)
        .bind(code)
        .bind(user)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("insert a v34 requirement in {code}: {err}"));
        planted.push(id);
    }

    MIGRATOR.run(pool).await.expect("apply 0035");

    for (id, expected, what) in [
        (
            planted[0],
            "R-ENT-1",
            "a project's requirement keeps its key",
        ),
        (
            planted[1],
            "W-ORCH-1",
            "a scope row's requirement is re-lettered W-",
        ),
    ] {
        let key: String = sqlx::query_scalar("SELECT key FROM requirement WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("read the key");
        assert_eq!(key, expected, "{what}");
    }
    let generated: String = sqlx::query_scalar(
        "SELECT is_generated::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'requirement' AND column_name = 'key'",
    )
    .fetch_one(pool)
    .await
    .expect("read requirement.key's column");
    assert_eq!(
        generated, "NEVER",
        "requirement.key is stored, not generated"
    );
    for (column, nullable) in [
        ("key", "NO"),
        ("number", "YES"),
        ("refines_id", "YES"),
        ("child_number", "YES"),
    ] {
        assert_eq!(
            column_nullable(pool, "requirement", column)
                .await
                .as_deref(),
            Some(nullable),
            "requirement.{column} exists with is_nullable {nullable}"
        );
    }
    assert_eq!(
        column_nullable(pool, "requirement_child_counter", "last_value")
            .await
            .as_deref(),
        Some("NO"),
        "requirement_child_counter exists"
    );

    db.drop_db().await;
}

/// MOD-149 plan D1: 0035's CHECKs and uniques tie a key's shape to the row: a nested child names
/// its parent and has no number, a key is `R-`/`W-` shaped and unique per project, a child number
/// is unique per parent, and every row writes its key. Deleting a project that holds a nested
/// child succeeds: the parent's `ON DELETE SET NULL` meets no surviving child.
#[tokio::test]
async fn migration_0035_checks_tie_the_key_shape() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "keys").await;
    let area = insert_requirement_area(pool, project, "ENT").await;
    let parent = try_requirement(
        pool,
        project,
        area,
        "ENT",
        Some(1),
        "R-ENT-1",
        None,
        None,
        user,
    )
    .await
    .expect("a top-level requirement lands");
    try_requirement(
        pool,
        project,
        area,
        "ENT",
        None,
        "R-ENT-1.1",
        Some(parent),
        Some(1),
        user,
    )
    .await
    .expect("a nested child lands");

    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            None,
            "R-ENT-1.2",
            None,
            Some(2),
            user,
        )
        .await,
        "23514",
        "chk_requirement_child_refines",
        "a child number without a parent",
    );
    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            Some(2),
            "R-ENT-1.2",
            Some(parent),
            Some(2),
            user,
        )
        .await,
        "23514",
        "chk_requirement_number_or_child",
        "both a number and a child number",
    );
    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            Some(2),
            "X-ENT-2",
            None,
            None,
            user,
        )
        .await,
        "23514",
        "chk_requirement_key_shape",
        "a key with neither R- nor W-",
    );
    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            Some(3),
            "R-ENT-1",
            None,
            None,
            user,
        )
        .await,
        "23505",
        "uq_requirement_key",
        "a second row with the project's key",
    );
    assert_refused(
        try_requirement(
            pool,
            project,
            area,
            "ENT",
            None,
            "R-ENT-1.9",
            Some(parent),
            Some(1),
            user,
        )
        .await,
        "23505",
        "uq_requirement_child",
        "a second child number 1 under one parent",
    );
    let err = sqlx::query(
        "INSERT INTO requirement (project_id, area_id, area_code, number, body, priority, \
                                  created_by) VALUES ($1, $2, 'ENT', 4, 'b', 'must', $3)",
    )
    .bind(project)
    .bind(area)
    .bind(user)
    .execute(pool)
    .await
    .expect_err("an insert without a key is refused");
    assert_eq!(
        err.as_database_error()
            .and_then(|e| e.code())
            .map(|c| c.into_owned())
            .as_deref(),
        Some("23502"),
        "key is NOT NULL: {err}"
    );

    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project holding a nested child is deleted whole");

    db.drop_db().await;
}

/// MOD-159 M1 (plan D2): 0036 creates `indexer_lease`, one row per Qdrant collection, keyed by an
/// `IndexedCollection::name`. The `CHECK` takes `htui_global` and `htui_ws_` followed by a simple
/// (32 lowercase hex) workspace UUID, and refuses the legacy `htui_concepts_v2` and every other
/// spelling of a workspace UUID. No foreign key: a lease names a box that need not exist.
#[tokio::test]
async fn migration_0036_creates_indexer_lease() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;

    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'indexer_lease' \
          ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await
    .expect("read indexer_lease's columns");
    let expected: Vec<(String, String, String)> = [
        ("collection", "text", "NO"),
        ("lease_owner", "uuid", "YES"),
        ("lease_box_id", "uuid", "YES"),
        ("lease_expires_at", "timestamp with time zone", "YES"),
        ("pass_requested_at", "timestamp with time zone", "YES"),
    ]
    .into_iter()
    .map(|(name, kind, nullable)| (name.to_owned(), kind.to_owned(), nullable.to_owned()))
    .collect();
    assert_eq!(columns, expected, "indexer_lease is as plan D2 writes it");
    let foreign_keys: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint \
          WHERE conrelid = 'indexer_lease'::regclass AND contype = 'f'",
    )
    .fetch_one(pool)
    .await
    .expect("count indexer_lease's foreign keys");
    assert_eq!(
        foreign_keys, 0,
        "no FK to workspace or box: a deleted one leaves the row inert"
    );

    let workspace = format!("htui_ws_{}", uuid::Uuid::now_v7().simple());
    for accepted in ["htui_global", workspace.as_str()] {
        sqlx::query(
            "INSERT INTO indexer_lease (collection, lease_owner, lease_box_id, lease_expires_at) \
             VALUES ($1, $2, $3, clock_timestamp())",
        )
        .bind(accepted)
        .bind(uuid::Uuid::now_v7())
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("`{accepted}` names a collection: {err}"));
    }
    let hyphenated = format!("htui_ws_{}", uuid::Uuid::now_v7().hyphenated());
    let upper = format!(
        "htui_ws_{}",
        uuid::Uuid::now_v7().simple().to_string().to_uppercase()
    );
    for refused in [
        "htui_concepts_v2",
        "htui_ws_",
        "htui_global_",
        "xhtui_global",
        hyphenated.as_str(),
        upper.as_str(),
    ] {
        let err = sqlx::query("INSERT INTO indexer_lease (collection) VALUES ($1)")
            .bind(refused)
            .execute(pool)
            .await
            .expect_err("only an IndexedCollection name is a key");
        assert_eq!(
            err.as_database_error()
                .and_then(|e| e.code())
                .map(|c| c.into_owned())
                .as_deref(),
            Some("23514"),
            "`{refused}` is refused by the CHECK: {err}"
        );
    }

    let comment: Option<String> =
        sqlx::query_scalar("SELECT obj_description('indexer_lease'::regclass, 'pg_class')")
            .fetch_one(pool)
            .await
            .expect("read indexer_lease's comment");
    assert!(
        comment.is_some_and(|text| text.contains("MOD-159") && text.contains("Not mirrored")),
        "the table says what it is and that the cache has no copy"
    );

    db.drop_db().await;
}

/// Inserts an `integration` record of `run` in `repo` at `state` with `refusal`, `mode` given.
async fn insert_integration(
    pool: &sqlx::PgPool,
    (run, repo, project): (uuid::Uuid, uuid::Uuid, uuid::Uuid),
    mode: &str,
    state: &str,
    refusal: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO integration (run_id, repo_id, project_id, mode, remote, target_branch, \
                                  state, refusal) \
         VALUES ($1, $2, $3, $4, 'git@example.invalid:core.git', 'main', $5, $6)",
    )
    .bind(run)
    .bind(repo)
    .bind(project)
    .bind(mode)
    .bind(state)
    .bind(refusal)
    .execute(pool)
    .await
    .map(|_| ())
}

/// MOD-133 M1 (plan D2, D5): 0039 adds `repo.integrate` (NULL on every existing repo, one of the
/// three modes or nothing) and creates `integration` keyed `(run_id, repo_id)`: `mode` never
/// `local`, `state` one of the six, `refusal` set exactly when `refused`, the trigger moves
/// `updated_at`, the two indexes exist, and a record goes with its run and with its project (a
/// project delete is not refused by `repo_id`'s key). Staged at v38, as on a real box, over a repo
/// and a run written before the migration.
#[tokio::test]
async fn migration_0039_creates_integration() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(38, &db.pool)
        .await
        .expect("apply 0001 through 0038");
    let pool = &db.pool;
    let user = insert_user(pool, "mod133").await;
    let (project, _) = plant_project_kind(pool, user, "landed").await;
    let box_id = insert_box(pool, user).await;
    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, remote_url) \
         VALUES ($1, 'core', 'git@example.invalid:core.git') RETURNING id",
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .expect("plant a v38 repo");
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;

    MIGRATOR.run_to(39, pool).await.expect("apply 0039");

    let integrate: Option<String> = sqlx::query_scalar("SELECT integrate FROM repo WHERE id = $1")
        .bind(repo)
        .fetch_one(pool)
        .await
        .expect("read repo.integrate");
    assert_eq!(
        integrate, None,
        "an existing repo is on its project's default"
    );
    for mode in ["local", "push", "pull_request"] {
        sqlx::query("UPDATE repo SET integrate = $2 WHERE id = $1")
            .bind(repo)
            .bind(mode)
            .execute(pool)
            .await
            .unwrap_or_else(|err| panic!("`{mode}` is a mode: {err}"));
    }
    let err = sqlx::query("UPDATE repo SET integrate = 'merge' WHERE id = $1")
        .bind(repo)
        .execute(pool)
        .await
        .expect_err("an unknown mode is refused");
    assert_refused_by(err, "chk_repo_integrate", "repo.integrate = 'merge'");

    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'integration' \
          ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await
    .expect("read integration's columns");
    let expected: Vec<(String, String, String)> = [
        ("run_id", "uuid", "NO"),
        ("repo_id", "uuid", "NO"),
        ("project_id", "uuid", "NO"),
        ("mode", "text", "NO"),
        ("remote", "text", "NO"),
        ("target_branch", "text", "NO"),
        ("state", "text", "NO"),
        ("refusal", "text", "YES"),
        ("landed_hash", "text", "YES"),
        ("pr_ref", "text", "YES"),
        ("pr_url", "text", "YES"),
        ("lease_box_id", "uuid", "YES"),
        ("lease_owner", "uuid", "YES"),
        ("lease_expires_at", "timestamp with time zone", "YES"),
        ("created_at", "timestamp with time zone", "NO"),
        ("updated_at", "timestamp with time zone", "NO"),
    ]
    .into_iter()
    .map(|(name, kind, nullable)| (name.to_owned(), kind.to_owned(), nullable.to_owned()))
    .collect();
    assert_eq!(columns, expected, "integration is as plan D5 writes it");
    for (index, definition) in [
        (
            "idx_integration_updated_at",
            "CREATE INDEX idx_integration_updated_at ON public.integration USING btree (updated_at)",
        ),
        (
            "idx_integration_pending",
            "CREATE INDEX idx_integration_pending ON public.integration USING btree (run_id) \
             WHERE (state = 'pending'::text)",
        ),
    ] {
        let actual: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(index)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {index}: {err}"));
        assert_eq!(actual, definition, "{index} is as D5 writes it");
    }

    let key = (run, repo, project);
    let err = insert_integration(pool, key, "local", "pending", None)
        .await
        .expect_err("a `local` record is refused");
    assert_refused_by(err, "chk_integration_mode", "integration.mode = 'local'");
    let err = insert_integration(pool, key, "push", "merged", None)
        .await
        .expect_err("an unknown state is refused");
    assert_refused_by(err, "chk_integration_state", "integration.state = 'merged'");
    let err = insert_integration(pool, key, "push", "refused", None)
        .await
        .expect_err("a refusal without its reason is refused");
    assert_refused_by(err, "chk_integration_refusal", "refused with no refusal");
    let err = insert_integration(pool, key, "push", "pending", Some("no_target_branch: main"))
        .await
        .expect_err("a reason on a pending record is refused");
    assert_refused_by(err, "chk_integration_refusal", "pending with a refusal");
    for state in ["landed", "pr_open", "pr_merged", "pr_closed"] {
        let err = insert_integration(pool, key, "push", state, Some("why"))
            .await
            .expect_err("a reason off `refused` is refused");
        assert_refused_by(err, "chk_integration_refusal", "a reason off `refused`");
    }
    insert_integration(pool, key, "push", "pending", None)
        .await
        .expect("a pending push record");
    let err = insert_integration(pool, key, "pull_request", "pending", None)
        .await
        .expect_err("a second record of the run and repo is refused");
    assert_refused_by(err, "integration_pkey", "the same (run, repo) twice");

    sqlx::query("UPDATE integration SET updated_at = '2000-01-01T00:00:00Z' WHERE run_id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("backdate the record");
    sqlx::query(
        "UPDATE integration SET state = 'refused', refusal = 'not_on_target: 1111111 is not on \
         main', lease_box_id = $2 WHERE run_id = $1",
    )
    .bind(run)
    .bind(box_id)
    .execute(pool)
    .await
    .expect("refuse the record");
    let moved: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM integration WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await
            .expect("read the moved stamp");
    assert!(
        moved
            > "2000-01-01T00:00:00Z"
                .parse::<chrono::DateTime<chrono::Utc>>()
                .expect("a timestamp"),
        "trg_integration_updated_at moves updated_at on an update"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    assert_eq!(
        common::count(pool, "integration").await,
        0,
        "a run's delete takes its records"
    );
    let other = insert_run(pool, project, "graph", "done", box_id, user).await;
    insert_integration(pool, (other, repo, project), "push", "pending", None)
        .await
        .expect("a record of another run");
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project delete is not refused by the record's repo key");
    assert_eq!(
        common::count(pool, "integration").await,
        0,
        "a project's delete takes its records"
    );

    db.drop_db().await;
}

/// The SQLSTATE and the constraint name of a refused statement, read off the driver's error.
fn refusal_of(err: &sqlx::Error) -> (String, String) {
    let db = err
        .as_database_error()
        .unwrap_or_else(|| panic!("a database refusal, got {err:?}"));
    (
        db.code().map(|code| code.into_owned()).unwrap_or_default(),
        db.constraint().unwrap_or_default().to_owned(),
    )
}

/// MOD-130 M1 (D1, D2, D7, D12, D13; plan P1-P3): `0040_execution_targets.sql` over a populated
/// v39 schema. The old rows read as machines with every `target_id` NULL; the local row exists;
/// the CHECKs refuse a second local, a machine without an OS family, a container without a
/// parent, a machine with one, a non-object locator and a half or unknown `run` target pair; a
/// container without an OS family under a machine is accepted; the constraint texts are pinned;
/// and an update moves `target.updated_at`.
#[tokio::test]
async fn migration_0040_adds_targets_and_box_kinds() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(39, &db.pool)
        .await
        .expect("apply 0001 through 0039");
    let pool = &db.pool;
    let user = insert_user(pool, "mod130").await;
    let machine = insert_box(pool, user).await;
    let pk = plant_project_kind(pool, user, "targets").await;
    let graph = insert_graph(pool, pk.0, "feature").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let run = insert_run(pool, pk.0, "chat", "queued", machine, user).await;

    MIGRATOR.run_to(40, pool).await.expect("apply 0040");

    let (kind, parent, os): (String, Option<uuid::Uuid>, Option<String>) =
        sqlx::query_as("SELECT kind, parent_box_id, os_family FROM box WHERE id = $1")
            .bind(machine)
            .fetch_one(pool)
            .await
            .expect("read the v39 box");
    assert_eq!(
        (kind.as_str(), parent, os.as_deref()),
        ("machine", None, Some("linux")),
        "a box registered before 0040 is a machine with no parent"
    );
    for (table, id) in [
        ("project", pk.0),
        ("step_graph", graph),
        ("item", item),
        ("run", run),
    ] {
        let target: Option<uuid::Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT target_id FROM {table} WHERE id = $1"
        )))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {table}.target_id: {err}"));
        assert_eq!(
            target, None,
            "{table}.target_id is NULL (inherit) on an old row"
        );
    }
    let source: Option<String> = sqlx::query_scalar("SELECT target_source FROM run WHERE id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
        .expect("read run.target_source");
    assert_eq!(source, None, "an old run has no target source");

    let local: (
        uuid::Uuid,
        String,
        String,
        serde_json::Value,
        Option<uuid::Uuid>,
        bool,
    ) = sqlx::query_as(
        "SELECT id, name, kind, locator, box_id, retired_at IS NULL FROM target \
              WHERE kind = 'local'",
    )
    .fetch_one(pool)
    .await
    .expect("the local target exists");
    assert_eq!(
        local,
        (
            htui_core::seed::LOCAL_TARGET_ID.0,
            "this box".to_owned(),
            "local".to_owned(),
            json!({}),
            None,
            true,
        ),
        "0040 seeds the one local target"
    );

    // Each refusal is checked by SQLSTATE and constraint name.
    let refused = |result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>,
                   state: &str,
                   constraint: &str,
                   what: &str| {
        let err = result.expect_err(what);
        assert_eq!(
            refusal_of(&err),
            (state.to_owned(), constraint.to_owned()),
            "{what} is refused by {constraint} ({state})"
        );
    };
    refused(
        sqlx::query("INSERT INTO target (name, kind) VALUES ('another', 'local')")
            .execute(pool)
            .await,
        "23505",
        "uq_target_one_local",
        "a second local target",
    );
    let insert_box_row =
        |kind: &'static str, os: Option<&'static str>, parent: Option<uuid::Uuid>| {
            let id = uuid::Uuid::now_v7();
            sqlx::query(
            "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version, \
                              kind, parent_box_id) \
             VALUES ($1, $2, $3, $4, '', '', '', $5, $6)",
        )
        .bind(id)
        .bind(user)
        .bind(format!("HTUI-TEST-{}", id.simple()))
        .bind(os)
        .bind(kind)
        .bind(parent)
        .execute(pool)
        };
    refused(
        insert_box_row("machine", None, None).await,
        "23514",
        "chk_box_os_family",
        "a machine without an os_family",
    );
    refused(
        insert_box_row("container", Some("linux"), None).await,
        "23514",
        "chk_box_kind_parent",
        "a container without a parent",
    );
    refused(
        insert_box_row("machine", Some("linux"), Some(machine)).await,
        "23514",
        "chk_box_kind_parent",
        "a machine with a parent",
    );
    refused(
        insert_box_row("container", Some("solaris"), Some(machine)).await,
        "23514",
        "chk_box_os_family",
        "an os_family outside the three",
    );
    refused(
        sqlx::query("INSERT INTO target (name, kind, locator) VALUES ('list', 'ssh', '[]')")
            .execute(pool)
            .await,
        "23514",
        "chk_target_locator_object",
        "a locator that is not an object",
    );
    refused(
        sqlx::query("INSERT INTO target (name, kind) VALUES ('vm', 'vm')")
            .execute(pool)
            .await,
        "23514",
        "chk_target_kind",
        "an unknown target kind",
    );
    refused(
        sqlx::query("UPDATE target SET locator = '{\"host\": \"dev\"}' WHERE kind = 'local'")
            .execute(pool)
            .await,
        "23514",
        "chk_target_local_shape",
        "a local target with a locator",
    );
    refused(
        sqlx::query("UPDATE run SET target_source = 'item' WHERE id = $1")
            .bind(run)
            .execute(pool)
            .await,
        "23514",
        "chk_run_target_pair",
        "a target_source without a target_id",
    );
    refused(
        sqlx::query("UPDATE run SET target_id = $2, target_source = 'elsewhere' WHERE id = $1")
            .bind(run)
            .bind(htui_core::seed::LOCAL_TARGET_ID.0)
            .execute(pool)
            .await,
        "23514",
        "chk_run_target_source",
        "target_source = 'elsewhere'",
    );
    sqlx::query("UPDATE run SET target_id = $2, target_source = 'default' WHERE id = $1")
        .bind(run)
        .bind(htui_core::seed::LOCAL_TARGET_ID.0)
        .execute(pool)
        .await
        .expect("a run names the local target with its source");

    insert_box_row("container", None, Some(machine))
        .await
        .expect("a container under a machine may wait for its first probe without an os_family");

    for (table, constraint, definition) in [
        (
            "target",
            "chk_target_kind",
            "CHECK ((kind = ANY (ARRAY['local'::text, 'docker'::text, 'ssh'::text, \
             'ssh_docker'::text, 'enrolled'::text])))",
        ),
        (
            "target",
            "chk_target_locator_object",
            "CHECK ((jsonb_typeof(locator) = 'object'::text))",
        ),
        (
            "target",
            "chk_target_local_shape",
            "CHECK (((kind <> 'local'::text) OR ((box_id IS NULL) AND (locator = '{}'::jsonb) \
             AND (retired_at IS NULL))))",
        ),
        (
            "target",
            "fk_target_box",
            "FOREIGN KEY (box_id) REFERENCES box(id) ON DELETE RESTRICT",
        ),
        ("target", "uq_target_name", "UNIQUE (name)"),
        (
            "box",
            "chk_box_kind",
            "CHECK ((kind = ANY (ARRAY['machine'::text, 'container'::text])))",
        ),
        (
            "box",
            "chk_box_kind_parent",
            "CHECK (((kind = 'container'::text) = (parent_box_id IS NOT NULL)))",
        ),
        (
            "box",
            "chk_box_parent_not_self",
            "CHECK ((parent_box_id <> id))",
        ),
        (
            "box",
            "chk_box_os_family",
            "CHECK (\nCASE\n    WHEN (os_family IS NULL) THEN (kind = 'container'::text)\n    \
             ELSE (os_family = ANY (ARRAY['windows'::text, 'linux'::text, 'macos'::text]))\nEND)",
        ),
        (
            "box",
            "fk_box_parent",
            "FOREIGN KEY (parent_box_id) REFERENCES box(id) ON DELETE RESTRICT",
        ),
        (
            "run",
            "chk_run_target_source",
            "CHECK ((target_source = ANY (ARRAY['item'::text, 'workflow'::text, \
             'project'::text, 'workspace'::text, 'settings'::text, 'default'::text])))",
        ),
        (
            "run",
            "chk_run_target_pair",
            "CHECK (((target_id IS NULL) = (target_source IS NULL)))",
        ),
        (
            "project",
            "fk_project_target",
            "FOREIGN KEY (target_id) REFERENCES target(id) ON DELETE RESTRICT",
        ),
        (
            "step_graph",
            "fk_step_graph_target",
            "FOREIGN KEY (target_id) REFERENCES target(id) ON DELETE RESTRICT",
        ),
        (
            "item",
            "fk_item_target",
            "FOREIGN KEY (target_id) REFERENCES target(id) ON DELETE RESTRICT",
        ),
        (
            "run",
            "fk_run_target",
            "FOREIGN KEY (target_id) REFERENCES target(id) ON DELETE RESTRICT",
        ),
    ] {
        let actual: String = sqlx::query_scalar(
            "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
              WHERE conrelid = $1::regclass AND conname = $2",
        )
        .bind(table)
        .bind(constraint)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {constraint}: {err}"));
        assert_eq!(actual, definition, "{constraint} is as 0040 writes it");
    }
    let old_check: Option<String> = sqlx::query_scalar(
        "SELECT conname::text FROM pg_constraint \
          WHERE conrelid = 'box'::regclass AND conname = 'box_os_family_check'",
    )
    .fetch_optional(pool)
    .await
    .expect("look for the 0001 os_family check");
    assert_eq!(
        old_check, None,
        "chk_box_os_family replaces box_os_family_check"
    );
    for (index, definition) in [
        (
            "uq_target_one_local",
            "CREATE UNIQUE INDEX uq_target_one_local ON public.target USING btree (kind) \
             WHERE (kind = 'local'::text)",
        ),
        (
            "idx_box_parent",
            "CREATE INDEX idx_box_parent ON public.box USING btree (parent_box_id) \
             WHERE (parent_box_id IS NOT NULL)",
        ),
        (
            "idx_project_target",
            "CREATE INDEX idx_project_target ON public.project USING btree (target_id) \
             WHERE (target_id IS NOT NULL)",
        ),
        (
            "idx_step_graph_target",
            "CREATE INDEX idx_step_graph_target ON public.step_graph USING btree (target_id) \
             WHERE (target_id IS NOT NULL)",
        ),
        (
            "idx_item_target",
            "CREATE INDEX idx_item_target ON public.item USING btree (target_id) \
             WHERE (target_id IS NOT NULL)",
        ),
        (
            "idx_run_target",
            "CREATE INDEX idx_run_target ON public.run USING btree (target_id) \
             WHERE (target_id IS NOT NULL)",
        ),
    ] {
        let actual: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(index)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read {index}: {err}"));
        assert_eq!(actual, definition, "{index} is as 0040 writes it");
    }

    let docker: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO target (name, kind, updated_at) \
         VALUES ('docker here', 'docker', '2000-01-01T00:00:00Z') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("a docker target");
    sqlx::query("UPDATE target SET probe_error = 'no daemon' WHERE id = $1")
        .bind(docker)
        .execute(pool)
        .await
        .expect("update the docker target");
    let moved: bool = sqlx::query_scalar(
        "SELECT updated_at > '2000-01-01T00:00:00Z'::timestamptz FROM target WHERE id = $1",
    )
    .bind(docker)
    .fetch_one(pool)
    .await
    .expect("read target.updated_at");
    assert!(moved, "trg_target_updated_at moves updated_at on UPDATE");

    db.drop_db().await;
}

/// MOD-130 M1 P2: the row 0040 inserts is `htui_core::seed`'s local target, so `MemStore`'s
/// synthesised row and Postgres's agree.
#[tokio::test]
async fn migration_0040_seeds_the_code_seed() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let rows: Vec<(uuid::Uuid, String, String)> =
        sqlx::query_as("SELECT id, name, kind FROM target ORDER BY id")
            .fetch_all(&db.pool)
            .await
            .expect("read target");
    assert_eq!(
        rows,
        vec![(
            htui_core::seed::LOCAL_TARGET_ID.0,
            htui_core::seed::LOCAL_TARGET_NAME.to_owned(),
            htui_core::model::TargetKind::Local.as_str().to_owned(),
        )],
        "0040's one row is seed::LOCAL_TARGET_ID and LOCAL_TARGET_NAME"
    );

    db.drop_db().await;
}

/// Inserts one `toolbox_binding` row of `kind` through the 0041 columns; the result is the
/// statement's, so a refusal can be asserted.
async fn try_toolbox_row(
    pool: &sqlx::PgPool,
    kind: &str,
    ref_id: uuid::Uuid,
    keys: [Option<uuid::Uuid>; 4],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO toolbox_binding \
         (kind, ref_id, workspace_id, project_id, item_kind_id, phase_id) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(kind)
    .bind(ref_id)
    .bind(keys[0])
    .bind(keys[1])
    .bind(keys[2])
    .bind(keys[3])
    .execute(pool)
    .await
    .map(|_| ())
}

/// One `toolbox_binding` row as the 0041 test reads it: id, kind, ref_id, the four scope keys,
/// position, activation, globs.
type ToolboxRow = (
    uuid::Uuid,
    String,
    uuid::Uuid,
    Option<uuid::Uuid>,
    Option<uuid::Uuid>,
    Option<uuid::Uuid>,
    Option<uuid::Uuid>,
    i32,
    String,
    Vec<String>,
);

/// MOD-127 M1 (D2, D3): `0041_toolbox_binding.sql` over a populated v40 schema. The old rows keep
/// their ids, pins, positions, activations and globs under kind `skill`; the old table and its
/// column are gone; the scope-shape CHECK admits the five valid shapes and refuses the others
/// under its own name; the unique key counts every key and treats NULLs as equal; the kind CHECK
/// admits only `skill`; `ref_id` has no foreign key; the workspace and item kind cascade to their
/// rows; and an update moves `updated_at`.
#[tokio::test]
async fn migration_0041_renames_skill_binding_into_toolbox_binding() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(40, &db.pool)
        .await
        .expect("apply 0001 through 0040");
    let pool = &db.pool;
    let user = insert_user(pool, "mod127").await;
    let pk = plant_project_kind(pool, user, "toolbox").await;
    let (project, kind) = pk;
    let graph = insert_graph(pool, project, "feature").await;
    let phase = insert_phase(pool, graph, 0, "implement", 1, 0).await;
    let skill = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO skill (id, name, created_by) VALUES ($1, 'house', $2)")
        .bind(skill)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert a skill");
    let (global_row, project_row, phase_row) = (
        uuid::Uuid::now_v7(),
        uuid::Uuid::now_v7(),
        uuid::Uuid::now_v7(),
    );
    for (id, project_id, phase_id, position, activation, globs) in [
        (global_row, None, None, 5, "always", Vec::<String>::new()),
        (
            project_row,
            Some(project),
            None,
            2,
            "glob",
            vec!["**/*.rs".to_owned()],
        ),
        (phase_row, Some(project), Some(phase), 0, "off", Vec::new()),
    ] {
        sqlx::query(
            "INSERT INTO skill_binding \
             (id, skill_id, project_id, phase_id, position, activation, globs) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(skill)
        .bind(project_id)
        .bind(phase_id)
        .bind(position)
        .bind(activation)
        .bind(globs)
        .execute(pool)
        .await
        .expect("insert an old-shape row");
    }

    MIGRATOR.run_to(41, pool).await.expect("apply 0041");

    let old: Option<String> = sqlx::query_scalar("SELECT to_regclass('skill_binding')::text")
        .fetch_one(pool)
        .await
        .expect("ask for the old table");
    assert_eq!(old, None, "the old table is renamed away");
    let kept: Vec<ToolboxRow> = sqlx::query_as(
        "SELECT id, kind, ref_id, workspace_id, project_id, item_kind_id, phase_id, position, \
                activation, globs \
           FROM toolbox_binding ORDER BY position DESC",
    )
    .fetch_all(pool)
    .await
    .expect("read the renamed rows");
    assert_eq!(
        kept,
        vec![
            (
                global_row,
                "skill".to_owned(),
                skill,
                None,
                None,
                None,
                None,
                5,
                "always".to_owned(),
                Vec::new()
            ),
            (
                project_row,
                "skill".to_owned(),
                skill,
                None,
                Some(project),
                None,
                None,
                2,
                "glob".to_owned(),
                vec!["**/*.rs".to_owned()]
            ),
            (
                phase_row,
                "skill".to_owned(),
                skill,
                None,
                Some(project),
                None,
                Some(phase),
                0,
                "off".to_owned(),
                Vec::new()
            ),
        ],
        "the old rows keep their ids and columns, gain kind skill and no workspace or item kind"
    );

    // The five valid shapes beside one skill, each once.
    let other = uuid::Uuid::now_v7();
    let workspace = insert_workspace(pool, user, "toolbox-ws").await;
    for (what, keys) in [
        ("a workspace row", [Some(workspace), None, None, None]),
        ("an item-kind row", [None, Some(project), Some(kind), None]),
    ] {
        try_toolbox_row(pool, "skill", other, keys)
            .await
            .unwrap_or_else(|err| panic!("{what} is admitted: {err}"));
    }
    // `ref_id` names no skill: the foreign key went with the rename (D3).
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        5,
        "the two new shapes landed, one of them against a ref_id no skill has"
    );

    for (what, keys) in [
        (
            "a workspace with a project",
            [Some(workspace), Some(project), None, None],
        ),
        (
            "a workspace with an item kind",
            [Some(workspace), Some(project), Some(kind), None],
        ),
        (
            "an item kind without a project",
            [None, None, Some(kind), None],
        ),
        (
            "an item kind with a phase",
            [None, Some(project), Some(kind), Some(phase)],
        ),
        (
            "a workspace with a phase",
            [Some(workspace), None, None, Some(phase)],
        ),
    ] {
        let refused = try_toolbox_row(pool, "skill", uuid::Uuid::now_v7(), keys)
            .await
            .expect_err("a shape the levels do not name is refused");
        // A phase without a project is the older CHECK's to refuse; the rest are the new one's.
        let text = refused_by(refused);
        assert!(
            text.starts_with("toolbox_binding_scope_shape: ")
                || text.starts_with("toolbox_binding_phase_needs_project: "),
            "{what}: refused by a scope check, got {text}"
        );
    }
    assert_refused_by(
        try_toolbox_row(
            pool,
            "skill",
            uuid::Uuid::now_v7(),
            [Some(workspace), Some(project), None, None],
        )
        .await
        .expect_err("refused"),
        "toolbox_binding_scope_shape",
        "a workspace with a project",
    );
    assert_refused_by(
        try_toolbox_row(
            pool,
            "skill",
            uuid::Uuid::now_v7(),
            [None, Some(project), Some(kind), Some(phase)],
        )
        .await
        .expect_err("refused"),
        "toolbox_binding_scope_shape",
        "an item kind with a phase",
    );
    assert_refused_by(
        try_toolbox_row(
            pool,
            "skill",
            uuid::Uuid::now_v7(),
            [None, None, Some(kind), None],
        )
        .await
        .expect_err("refused"),
        "toolbox_binding_scope_shape",
        "an item kind without a project",
    );
    assert_refused_by(
        try_toolbox_row(pool, "mcp", uuid::Uuid::now_v7(), [None, None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_kind_check",
        "a kind M1 does not know",
    );
    assert_refused_by(
        try_toolbox_row(pool, "skill", other, [Some(workspace), None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_key",
        "a second workspace row of one entry",
    );
    assert_refused_by(
        try_toolbox_row(pool, "skill", skill, [None, None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_key",
        "a second global row of one entry (NULLs are equal in the key)",
    );
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        5,
        "the refusals wrote nothing"
    );

    let before: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM toolbox_binding WHERE id = $1")
            .bind(project_row)
            .fetch_one(pool)
            .await
            .expect("read updated_at");
    sqlx::query("UPDATE toolbox_binding SET position = 3 WHERE id = $1")
        .bind(project_row)
        .execute(pool)
        .await
        .expect("update a row");
    let after: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT updated_at FROM toolbox_binding WHERE id = $1")
            .bind(project_row)
            .fetch_one(pool)
            .await
            .expect("read updated_at");
    assert!(after > before, "the renamed trigger still moves updated_at");

    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(workspace)
        .execute(pool)
        .await
        .expect("delete the workspace");
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        4,
        "a workspace's row goes with it"
    );
    sqlx::query("DELETE FROM item_kind WHERE id = $1")
        .bind(kind)
        .execute(pool)
        .await
        .expect("delete the item kind");
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        3,
        "an item kind's row goes with it"
    );
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("delete the project");
    assert_eq!(
        common::count(pool, "toolbox_binding").await,
        1,
        "a project's rows go with it and the global row stays"
    );

    db.drop_db().await;
}

/// One `toolbox_binding` row as the 0042 test reads it: kind, ref_id, pin, activation, globs.
type SkillRowShape = (String, uuid::Uuid, Option<i32>, String, Vec<String>);

/// MOD-127 M2 (D2, D4, D10): `0042_mcp_server.sql` over a populated v41 schema. A skill's
/// attachment keeps its pin and globs; `mcp_server` exists and moves `updated_at` on update; the
/// `kind` CHECK now admits `mcp_server` (and still refuses a third kind) and the shape CHECK
/// refuses a pinned, glob or globbed `mcp_server` attachment under its own name; and
/// `run_step.trim_record` is restated for record v 6.
#[tokio::test]
async fn migration_0042_adds_mcp_server_and_the_second_kind() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(41, &db.pool)
        .await
        .expect("apply 0001 through 0041");
    let pool = &db.pool;
    let user = insert_user(pool, "mod127m2").await;
    let skill = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO skill (id, name, created_by) VALUES ($1, 'house', $2)")
        .bind(skill)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert a skill");
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
         VALUES ('skill', $1, 3, 'glob', ARRAY['**/*.rs'])",
    )
    .bind(skill)
    .execute(pool)
    .await
    .expect("insert a pinned glob skill row");

    MIGRATOR.run_to(42, pool).await.expect("apply 0042");

    let kept: Vec<SkillRowShape> = sqlx::query_as(
        "SELECT kind, ref_id, pinned_version, activation, globs FROM toolbox_binding",
    )
    .fetch_all(pool)
    .await
    .expect("read the rows");
    assert_eq!(
        kept,
        vec![(
            "skill".to_owned(),
            skill,
            Some(3),
            "glob".to_owned(),
            vec!["**/*.rs".to_owned()]
        )],
        "the skill row keeps its pin, activation and globs"
    );
    assert_eq!(
        common::count(pool, "mcp_server").await,
        0,
        "a new, empty table"
    );

    let server = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO mcp_server (id, name, transport, command, created_by, updated_at) \
         VALUES ($1, 'docs', 'stdio', 'mcp-docs', $2, '2000-01-01T00:00:00Z')",
    )
    .bind(server)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert a stdio server");
    sqlx::query("UPDATE mcp_server SET description = 'x' WHERE id = $1")
        .bind(server)
        .execute(pool)
        .await
        .expect("update the server");
    let moved: bool = sqlx::query_scalar(
        "SELECT updated_at > '2000-01-01T00:00:00Z'::timestamptz FROM mcp_server WHERE id = $1",
    )
    .bind(server)
    .fetch_one(pool)
    .await
    .expect("read mcp_server.updated_at");
    assert!(
        moved,
        "trg_mcp_server_updated_at moves updated_at on UPDATE"
    );
    assert_refused_by(
        sqlx::query(
            "INSERT INTO mcp_server (id, name, transport, command, created_by) \
             VALUES ($1, 'docs', 'stdio', 'other', $2)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(user)
        .execute(pool)
        .await
        .expect_err("refused"),
        "mcp_server_name_key",
        "a second server of one name",
    );

    try_toolbox_row(pool, "mcp_server", server, [None, None, None, None])
        .await
        .expect("the kind CHECK admits mcp_server");
    assert_refused_by(
        try_toolbox_row(pool, "persona", server, [None, None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_kind_check",
        "a third kind",
    );
    for (what, pin, activation, globs) in [
        ("a pinned server", Some(1), "always", Vec::<String>::new()),
        ("a glob server", None, "glob", vec!["**/*.rs".to_owned()]),
        (
            "globs under always",
            None,
            "always",
            vec!["**/*.rs".to_owned()],
        ),
    ] {
        let err = sqlx::query(
            "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
             VALUES ('mcp_server', $1, $2, $3, $4)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(pin)
        .bind(activation)
        .bind(globs)
        .execute(pool)
        .await
        .expect_err("refused");
        assert_refused_by(err, "toolbox_binding_mcp_shape", what);
    }
    assert_refused_by(
        sqlx::query(
            "INSERT INTO toolbox_binding (kind, ref_id, activation, languages) \
             VALUES ('mcp_server', $1, 'always', ARRAY['rust'])",
        )
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect_err("refused"),
        "toolbox_binding_mcp_shape",
        "languages under always",
    );

    let comment: Option<String> = sqlx::query_scalar(
        "SELECT col_description('run_step'::regclass, \
                (SELECT attnum FROM pg_attribute \
                  WHERE attrelid = 'run_step'::regclass AND attname = 'trim_record'))",
    )
    .fetch_one(pool)
    .await
    .expect("read the trim_record comment");
    let comment = comment.expect("trim_record carries a comment");
    assert!(
        comment.contains("v 6") && comment.contains("mcp_choices[]"),
        "0042 restates run_step.trim_record for record v 6"
    );

    db.drop_db().await;
}

/// Inserts one `run_collect` row of `(run, repo)` in `state`, with `tip` and `refusal` as given and
/// `base` as given (MOD-132 M2 P5); the CHECKs' cases read its error.
async fn insert_run_collect(
    pool: &sqlx::PgPool,
    (run, repo): (uuid::Uuid, uuid::Uuid),
    (state, base): (&str, &str),
    tip: Option<&str>,
    refusal: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO run_collect (run_id, repo_id, target_dir, run_branch, base, local_branch, \
                                  state, tip, refusal) \
         VALUES ($1, $2, 'htui-runs/r/x', 'htui/run/r', $3, 'htui/item/MOD-1', $4, $5, $6)",
    )
    .bind(run)
    .bind(repo)
    .bind(base)
    .bind(state)
    .bind(tip)
    .bind(refusal)
    .execute(pool)
    .await
    .map(|_| ())
}

/// MOD-132 M2 (P5): `0043_run_collect.sql` over a populated v42 schema. The columns are as P5
/// writes them; the CHECKs refuse an unknown state, a base that is no hash, a `refused` row
/// without its reason, a reason off `refused`, and a `collected` or `needs_consent` row without a
/// tip; a second row of one (run, repo) is refused; and a row goes with its run, and with its
/// project's delete, whose deferred repo key does not refuse it, while a bare repo delete is.
#[tokio::test]
async fn migration_0043_creates_run_collect() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(42, &db.pool)
        .await
        .expect("apply 0001 through 0042");
    let pool = &db.pool;
    let user = insert_user(pool, "mod132").await;
    let (project, _) = plant_project_kind(pool, user, "collected").await;
    let box_id = insert_box(pool, user).await;
    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, remote_url) \
         VALUES ($1, 'core', 'git@example.invalid:core.git') RETURNING id",
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .expect("plant a v42 repo");
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;

    MIGRATOR.run_to(43, pool).await.expect("apply 0043");

    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'run_collect' \
          ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await
    .expect("read run_collect's columns");
    let expected: Vec<(String, String, String)> = [
        ("run_id", "uuid", "NO"),
        ("repo_id", "uuid", "NO"),
        ("target_dir", "text", "NO"),
        ("run_branch", "text", "NO"),
        ("base", "text", "NO"),
        ("local_branch", "text", "NO"),
        ("state", "text", "NO"),
        ("tip", "text", "YES"),
        ("rewritten_from", "text", "YES"),
        ("config_paths", "ARRAY", "NO"),
        ("refusal", "text", "YES"),
        ("consent", "jsonb", "YES"),
        ("requested_by", "uuid", "YES"),
        ("requested_at", "timestamp with time zone", "YES"),
        ("updated_at", "timestamp with time zone", "NO"),
    ]
    .into_iter()
    .map(|(name, kind, nullable)| (name.to_owned(), kind.to_owned(), nullable.to_owned()))
    .collect();
    assert_eq!(columns, expected, "run_collect is as P5 writes it");
    let index: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes \
          WHERE schemaname = 'public' AND indexname = 'idx_run_collect_requested'",
    )
    .fetch_one(pool)
    .await
    .expect("read idx_run_collect_requested");
    assert_eq!(
        index,
        "CREATE INDEX idx_run_collect_requested ON public.run_collect USING btree (run_id) \
         WHERE (state = 'requested'::text)",
        "pending_collects' index"
    );

    const BASE: &str = "1111111111111111111111111111111111111111";
    const TIP: &str = "2222222222222222222222222222222222222222";
    let key = (run, repo);
    let err = insert_run_collect(pool, key, ("done", BASE), None, None)
        .await
        .expect_err("an unknown state is refused");
    assert_refused_by(err, "chk_run_collect_state", "run_collect.state = 'done'");
    for base in ["main", "1111", "ABCDEF0123456789ABCDEF0123456789ABCDEF01"] {
        let err = insert_run_collect(pool, key, ("prepared", base), None, None)
            .await
            .expect_err("a base that is no hash is refused");
        assert_refused_by(err, "chk_run_collect_base", "a base that is no hash");
    }
    let err = insert_run_collect(pool, key, ("refused", BASE), None, None)
        .await
        .expect_err("a refusal without its reason is refused");
    assert_refused_by(err, "chk_run_collect_refusal", "refused with no refusal");
    for state in ["prepared", "waiting", "requested", "nothing"] {
        let err = insert_run_collect(pool, key, (state, BASE), None, Some("why"))
            .await
            .expect_err("a reason off `refused` is refused");
        assert_refused_by(err, "chk_run_collect_refusal", "a reason off `refused`");
    }
    for state in ["collected", "needs_consent"] {
        let err = insert_run_collect(pool, key, (state, BASE), None, None)
            .await
            .expect_err("a tip is needed");
        assert_refused_by(err, "chk_run_collect_tip", "no tip on a collected row");
    }
    insert_run_collect(pool, key, ("refused", BASE), None, Some("unreachable"))
        .await
        .expect("a refused row with its reason");
    let err = insert_run_collect(pool, key, ("collected", BASE), Some(TIP), None)
        .await
        .expect_err("a second row of the run and repo is refused");
    assert_refused_by(err, "run_collect_pkey", "the same (run, repo) twice");
    let (state, paths): (String, Vec<String>) =
        sqlx::query_as("SELECT state, config_paths FROM run_collect WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await
            .expect("read the row");
    assert_eq!(
        (state.as_str(), paths),
        ("refused", Vec::new()),
        "config_paths defaults to empty"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    assert_eq!(
        common::count(pool, "run_collect").await,
        0,
        "a run's delete takes its rows"
    );
    let other = insert_run(pool, project, "graph", "done", box_id, user).await;
    insert_run_collect(pool, (other, repo), ("collected", BASE), Some(TIP), None)
        .await
        .expect("a row of another run");
    let err = sqlx::query("DELETE FROM repo WHERE id = $1")
        .bind(repo)
        .execute(pool)
        .await
        .expect_err("a repo delete that leaves a row is refused");
    assert_eq!(
        refusal_of(&err),
        ("23503".to_owned(), "run_collect_repo_id_fkey".to_owned()),
        "the deferred repo key refuses it at commit"
    );
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project delete is not refused by the row's repo key");
    assert_eq!(
        common::count(pool, "run_collect").await,
        0,
        "a project's delete takes its rows"
    );

    db.drop_db().await;
}

/// MOD-127 M3 (D3, D4, D5, D10): `0044_command_env_preset.sql` over a populated v43 schema. A
/// skill's and a server's attachments stand as they were; `command` and `env_preset` exist and move
/// `updated_at` on update; a blank body and an empty entry list are refused under their CHECKs'
/// names; the `kind` CHECK admits the two new kinds (and still refuses a fifth); the entry shape
/// CHECK refuses a pinned, glob or globbed attachment of either; and `run_step.trim_record` is
/// restated for record v 7.
#[tokio::test]
async fn migration_0044_adds_command_and_env_preset_and_two_kinds() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(43, &db.pool)
        .await
        .expect("apply 0001 through 0043");
    let pool = &db.pool;
    let user = insert_user(pool, "mod127m3").await;
    let skill = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO skill (id, name, created_by) VALUES ($1, 'house', $2)")
        .bind(skill)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert a skill");
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
         VALUES ('skill', $1, 3, 'glob', ARRAY['**/*.rs'])",
    )
    .bind(skill)
    .execute(pool)
    .await
    .expect("insert a pinned glob skill row");
    let server = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO toolbox_binding (kind, ref_id, activation) VALUES ('mcp_server', $1, 'off')",
    )
    .bind(server)
    .execute(pool)
    .await
    .expect("insert a server row");
    let before: Vec<SkillRowShape> = sqlx::query_as(
        "SELECT kind, ref_id, pinned_version, activation, globs FROM toolbox_binding ORDER BY kind",
    )
    .fetch_all(pool)
    .await
    .expect("read the rows");

    MIGRATOR.run_to(44, pool).await.expect("apply 0044");

    let after: Vec<SkillRowShape> = sqlx::query_as(
        "SELECT kind, ref_id, pinned_version, activation, globs FROM toolbox_binding ORDER BY kind",
    )
    .fetch_all(pool)
    .await
    .expect("read the rows");
    assert_eq!(
        after, before,
        "0044 leaves the existing attachments as they were"
    );

    let command = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO command (id, name, body, created_by, updated_at) \
         VALUES ($1, 'review', 'Review the diff.', $2, '2000-01-01T00:00:00Z')",
    )
    .bind(command)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert a command");
    let preset = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO env_preset (id, name, entries, created_by, updated_at) \
         VALUES ($1, 'fast', '[[\"MODE\", {\"literal\": \"fast\"}]]', $2, \
                 '2000-01-01T00:00:00Z')",
    )
    .bind(preset)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert an env preset");
    for (table, id, update, read) in [
        (
            "command",
            command,
            "UPDATE command SET description = 'x' WHERE id = $1",
            "SELECT updated_at > '2000-01-01T00:00:00Z'::timestamptz FROM command WHERE id = $1",
        ),
        (
            "env_preset",
            preset,
            "UPDATE env_preset SET description = 'x' WHERE id = $1",
            "SELECT updated_at > '2000-01-01T00:00:00Z'::timestamptz FROM env_preset WHERE id = $1",
        ),
    ] {
        sqlx::query(update)
            .bind(id)
            .execute(pool)
            .await
            .unwrap_or_else(|err| panic!("update the {table} row: {err}"));
        let moved: bool = sqlx::query_scalar(read)
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap_or_else(|err| panic!("read {table}.updated_at: {err}"));
        assert!(moved, "trg_{table}_updated_at moves updated_at on UPDATE");
    }
    for (what, statement, constraint) in [
        (
            "a blank body",
            "INSERT INTO command (id, name, body, created_by) VALUES ($1, 'blank', ' \n ', $2)",
            "command_body_check",
        ),
        (
            "a second command of one name",
            "INSERT INTO command (id, name, body, created_by) VALUES ($1, 'review', 'x', $2)",
            "command_name_key",
        ),
        (
            "an empty entry list",
            "INSERT INTO env_preset (id, name, entries, created_by) VALUES ($1, 'none', '[]', $2)",
            "env_preset_entries_check",
        ),
        (
            "a second preset of one name",
            "INSERT INTO env_preset (id, name, entries, created_by) \
             VALUES ($1, 'fast', '[[\"A\", {\"literal\": \"1\"}]]', $2)",
            "env_preset_name_key",
        ),
    ] {
        let err = sqlx::query(statement)
            .bind(uuid::Uuid::now_v7())
            .bind(user)
            .execute(pool)
            .await
            .expect_err("refused");
        assert_refused_by(err, constraint, what);
    }

    for (kind, id) in [("command", command), ("env_preset", preset)] {
        try_toolbox_row(pool, kind, id, [None, None, None, None])
            .await
            .unwrap_or_else(|err| panic!("the kind CHECK admits {kind}: {err}"));
        for (what, pin, activation, globs) in [
            ("a pin", Some(1), "always", Vec::<String>::new()),
            ("glob activation", None, "glob", vec!["**/*.rs".to_owned()]),
            (
                "globs under always",
                None,
                "always",
                vec!["**/*.rs".to_owned()],
            ),
        ] {
            let err = sqlx::query(
                "INSERT INTO toolbox_binding (kind, ref_id, pinned_version, activation, globs) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(kind)
            .bind(uuid::Uuid::now_v7())
            .bind(pin)
            .bind(activation)
            .bind(globs)
            .execute(pool)
            .await
            .expect_err("refused");
            assert_refused_by(
                err,
                "toolbox_binding_entry_shape",
                &format!("{kind}: {what}"),
            );
        }
        let err = sqlx::query(
            "INSERT INTO toolbox_binding (kind, ref_id, activation, languages) \
             VALUES ($1, $2, 'off', ARRAY['rust'])",
        )
        .bind(kind)
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect_err("refused");
        assert_refused_by(
            err,
            "toolbox_binding_entry_shape",
            &format!("{kind}: languages under off"),
        );
    }
    assert_refused_by(
        try_toolbox_row(pool, "persona", command, [None, None, None, None])
            .await
            .expect_err("refused"),
        "toolbox_binding_kind_check",
        "a fifth kind",
    );

    let comment: Option<String> = sqlx::query_scalar(
        "SELECT col_description('run_step'::regclass, \
                (SELECT attnum FROM pg_attribute \
                  WHERE attrelid = 'run_step'::regclass AND attname = 'trim_record'))",
    )
    .fetch_one(pool)
    .await
    .expect("read the trim_record comment");
    let comment = comment.expect("trim_record carries a comment");
    assert!(
        comment.contains("v 7")
            && comment.contains("command_choices[]")
            && comment.contains("env_choices[]"),
        "0044 restates run_step.trim_record for record v 7"
    );

    db.drop_db().await;
}

/// MOD-132 M3 (P1): `0045_run_collect_local_tip.sql` over a v44 schema holding a `needs_consent`
/// row. `local_tip` is a nullable text column, the old row's is NULL, and
/// `chk_run_collect_local_tip` refuses a value that is no hash while a hash passes.
#[tokio::test]
async fn migration_0045_adds_run_collect_local_tip() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(44, &db.pool)
        .await
        .expect("apply 0001 through 0044");
    let pool = &db.pool;
    let user = insert_user(pool, "mod132m3").await;
    let (project, _) = plant_project_kind(pool, user, "consented").await;
    let box_id = insert_box(pool, user).await;
    let repo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, remote_url) \
         VALUES ($1, 'core', 'git@example.invalid:core.git') RETURNING id",
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .expect("plant a v44 repo");
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;
    const BASE: &str = "1111111111111111111111111111111111111111";
    const TIP: &str = "2222222222222222222222222222222222222222";
    const LOCAL: &str = "3333333333333333333333333333333333333333";
    insert_run_collect(pool, (run, repo), ("needs_consent", BASE), Some(TIP), None)
        .await
        .expect("a v44 needs_consent row");

    MIGRATOR.run_to(45, pool).await.expect("apply 0045");

    let column: (String, String) = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'run_collect' \
            AND column_name = 'local_tip'",
    )
    .fetch_one(pool)
    .await
    .expect("read run_collect.local_tip");
    assert_eq!(
        column,
        ("text".to_owned(), "YES".to_owned()),
        "local_tip is nullable text"
    );
    let local_tip = async || -> Option<String> {
        sqlx::query_scalar("SELECT local_tip FROM run_collect WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await
            .expect("read the row's local tip")
    };
    assert_eq!(local_tip().await, None, "the v44 row's local tip is NULL");
    let set = async |tip: &str| {
        sqlx::query("UPDATE run_collect SET local_tip = $2 WHERE run_id = $1")
            .bind(run)
            .bind(tip)
            .execute(pool)
            .await
            .map(|_| ())
    };
    for tip in ["main", "3333", "ABCDEF0123456789ABCDEF0123456789ABCDEF01"] {
        let err = set(tip).await.expect_err("a local tip that is no hash");
        assert_refused_by(
            err,
            "chk_run_collect_local_tip",
            "a local tip that is no hash",
        );
    }
    set(LOCAL).await.expect("a hash passes");
    assert_eq!(local_tip().await.as_deref(), Some(LOCAL));

    db.drop_db().await;
}

/// Inserts one `memory_entry_revision` of `entry` at `version` (`kind = 'fact'`), written by
/// `author` (NULL when `None`) for `reason`; the result is the statement's, so a refusal can be
/// asserted (MOD-166 plan D1, Q1).
async fn insert_memory_revision(
    pool: &sqlx::PgPool,
    entry: uuid::Uuid,
    version: i32,
    author: Option<uuid::Uuid>,
    reason: &str,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO memory_entry_revision \
             (entry_id, version, kind, subject, body, state, author_id, reason) \
         VALUES ($1, $2, 'fact', 'subject', 'body', 'active', $3, $4)",
    )
    .bind(entry)
    .bind(version)
    .bind(author)
    .bind(reason)
    .execute(pool)
    .await
}

/// MOD-166 plan D1, Q1: `0046_memory_freshness.sql`'s rules. A new entry reads back unflagged,
/// unpinned, with no stamps and zero baselines. `chk_memory_entry_suspect_reason` takes the three
/// reasons only; `chk_memory_entry_suspect` sets the reason and its time together, requires them
/// on a suspect entry, refuses them on an active one and keeps them on a closed one;
/// `chk_memory_entry_pin` sets the commit and 1 to 5 non-NULL paths together and a repo or a box
/// only beside them, and a deleted repo or box leaves the commit; `chk_memory_entry_stamps` takes
/// an array of at most 5 objects, each with a string `requirement_id` and `key` and a number
/// `version` (review L4); `chk_memory_entry_baseline` holds each baseline within its counter; and
/// `chk_memory_entry_revision_author` takes a NULL author only for the sweep's four reasons (and,
/// from 0051, the three a re-validation turn writes). The
/// two pin columns have partial indexes behind their `ON DELETE SET NULL`.
#[tokio::test]
async fn the_0046_memory_freshness_checks_refuse_what_they_name() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "mod166").await;
    let box_id = insert_box(pool, user).await;
    let repo = async || -> uuid::Uuid {
        sqlx::query_scalar(
            "INSERT INTO repo (project_id, name, remote_url, is_primary) \
             VALUES ($1, $2, 'git@example.invalid:core.git', \
                     NOT EXISTS (SELECT 1 FROM repo WHERE project_id = $1 AND is_primary)) \
             RETURNING id",
        )
        .bind(project)
        .bind(format!("core-{}", uuid::Uuid::now_v7().simple()))
        .fetch_one(pool)
        .await
        .expect("plant a repo")
    };
    let mut conn = pool.acquire().await.expect("acquire");
    let entry = insert_memory_entry(&mut conn, project, user, "Freshness")
        .await
        .expect("an entry lands");
    drop(conn);

    let defaults: (
        bool,
        bool,
        Option<String>,
        Option<String>,
        serde_json::Value,
        i32,
        i32,
    ) = sqlx::query_as(
        "SELECT trusted, person_touched, suspect_reason, pin_commit, requirement_stamps, \
                    baseline_shown, baseline_failed \
               FROM memory_entry WHERE id = $1",
    )
    .bind(entry)
    .fetch_one(pool)
    .await
    .expect("read the new entry");
    assert_eq!(
        defaults,
        (false, false, None, None, json!([]), 0, 0),
        "a new entry is untrusted, untouched, unflagged, unpinned and unstamped"
    );

    let update = async |set: &str| {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE memory_entry SET {set} WHERE id = $1"
        )))
        .bind(entry)
        .execute(pool)
        .await
    };
    for (set, constraint) in [
        (
            "state = 'suspect', suspect_reason = 'stale', suspect_since = now()",
            "chk_memory_entry_suspect_reason",
        ),
        ("suspect_reason = 'pin'", "chk_memory_entry_suspect"),
        ("suspect_since = now()", "chk_memory_entry_suspect"),
        ("state = 'suspect'", "chk_memory_entry_suspect"),
        (
            "suspect_reason = 'usage', suspect_since = now()",
            "chk_memory_entry_suspect",
        ),
        ("pin_commit = 'abc'", "chk_memory_entry_pin"),
        ("pin_paths = ARRAY['src/lib.rs']", "chk_memory_entry_pin"),
        (
            "pin_commit = 'abc', pin_paths = ARRAY[]::text[]",
            "chk_memory_entry_pin",
        ),
        (
            "pin_commit = 'abc', pin_paths = ARRAY['a','b','c','d','e','f']",
            "chk_memory_entry_pin",
        ),
        (
            "requirement_stamps = '{}'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = '[1,2,3,4,5]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = '[null]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = '[{\"key\": \"R-A-1\", \"version\": 1}]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = \
             '[{\"requirement_id\": 7, \"key\": \"R-A-1\", \"version\": 1}]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = \
             '[{\"requirement_id\": \"x\", \"key\": [\"R-A-1\"], \"version\": 1}]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = \
             '[{\"requirement_id\": \"x\", \"key\": \"R-A-1\", \"version\": \"1\"}]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "requirement_stamps = \
             '[[{\"requirement_id\": \"x\", \"key\": \"R-A-1\", \"version\": 1}]]'::jsonb",
            "chk_memory_entry_stamps",
        ),
        (
            "pin_commit = 'abc', pin_paths = ARRAY['src/lib.rs', NULL]",
            "chk_memory_entry_pin",
        ),
        (
            "pin_commit = 'abc', pin_paths = ARRAY[NULL]::text[]",
            "chk_memory_entry_pin",
        ),
        ("baseline_shown = 1", "chk_memory_entry_baseline"),
        ("baseline_failed = -1", "chk_memory_entry_baseline"),
    ] {
        assert_refused(update(set).await, "23514", constraint, set);
    }
    let pin_repo = repo().await;
    for (column, value) in [("pin_repo_id", pin_repo), ("pin_box_id", box_id)] {
        let set = format!("{column} = '{value}'");
        assert_refused(
            update(&set).await,
            "23514",
            "chk_memory_entry_pin",
            "a repo or a box with no pinned commit",
        );
    }

    let stamps = |count: usize| {
        let stamp = r#"{"requirement_id": "0190a000-0000-7000-8000-000000000001", "key": "R-A-1", "version": 2}"#;
        format!(
            "requirement_stamps = '[{}]'::jsonb",
            vec![stamp; count].join(",")
        )
    };
    assert_refused(
        update(&stamps(6)).await,
        "23514",
        "chk_memory_entry_stamps",
        "six well-formed stamps",
    );
    let five_stamps = stamps(5);
    for set in [
        "state = 'suspect', suspect_reason = 'pin', suspect_since = now()",
        "state = 'retired'",
        "pin_commit = 'abc', pin_paths = ARRAY['a','b','c','d','e']",
        five_stamps.as_str(),
        "shown_steps = 2, shown_failed = 1, baseline_shown = 2, baseline_failed = 1",
    ] {
        update(set)
            .await
            .unwrap_or_else(|err| panic!("`{set}` is admitted: {err}"));
    }
    let suspicion: (String, Option<String>) =
        sqlx::query_as("SELECT state, suspect_reason FROM memory_entry WHERE id = $1")
            .bind(entry)
            .fetch_one(pool)
            .await
            .expect("read the retired entry");
    assert_eq!(
        suspicion,
        ("retired".to_owned(), Some("pin".to_owned())),
        "a closed entry keeps why it was doubted, for audit"
    );

    update(&format!(
        "pin_repo_id = '{pin_repo}', pin_box_id = '{box_id}', pin_paths = ARRAY['src/lib.rs']"
    ))
    .await
    .expect("a pin naming its repo and box");
    sqlx::query("DELETE FROM repo WHERE id = $1")
        .bind(pin_repo)
        .execute(pool)
        .await
        .expect("delete the pin's repo");
    sqlx::query("DELETE FROM box WHERE id = $1")
        .bind(box_id)
        .execute(pool)
        .await
        .expect("delete the pin's box");
    let pin: (
        Option<uuid::Uuid>,
        Option<uuid::Uuid>,
        Option<String>,
        Option<Vec<String>>,
    ) = sqlx::query_as(
        "SELECT pin_repo_id, pin_box_id, pin_commit, pin_paths FROM memory_entry WHERE id = $1",
    )
    .bind(entry)
    .fetch_one(pool)
    .await
    .expect("read the pin");
    assert_eq!(
        pin,
        (
            None,
            None,
            Some("abc".to_owned()),
            Some(vec!["src/lib.rs".to_owned()])
        ),
        "a deleted repo or box clears its id and keeps the pinned commit and paths"
    );

    for (version, reason) in [(2, "created"), (3, "amended"), (4, "reconfirmed")] {
        assert_refused(
            insert_memory_revision(pool, entry, version, None, reason).await,
            "23514",
            "chk_memory_entry_revision_author",
            reason,
        );
    }
    for (version, reason) in [
        (2, "suspect_pin"),
        (3, "suspect_requirement"),
        (4, "suspect_usage"),
        (5, "auto_retired"),
        (6, "revalidated"),
        (7, "revalidation_retired"),
        (8, "revalidation_declined"),
    ] {
        insert_memory_revision(pool, entry, version, None, reason)
            .await
            .unwrap_or_else(|err| {
                panic!("a sweep's or a re-validation's `{reason}` revision has no author: {err}")
            });
    }
    assert_refused(
        insert_memory_revision(pool, entry, 9, None, "revalidation_other").await,
        "23514",
        "chk_memory_entry_revision_author",
        "an authorless revision of a reason 0051 does not name",
    );
    insert_memory_revision(pool, entry, 9, Some(user), "reconfirmed")
        .await
        .expect("a person's revision names its author");

    for (name, definition) in [
        (
            "idx_memory_entry_pin_repo",
            "CREATE INDEX idx_memory_entry_pin_repo ON public.memory_entry USING btree \
             (pin_repo_id) WHERE (pin_repo_id IS NOT NULL)",
        ),
        (
            "idx_memory_entry_pin_box",
            "CREATE INDEX idx_memory_entry_pin_box ON public.memory_entry USING btree \
             (pin_box_id) WHERE (pin_box_id IS NOT NULL)",
        ),
    ] {
        let actual: Option<String> = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1",
        )
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap_or_else(|err| panic!("read `{name}`'s definition: {err}"));
        assert_eq!(actual.as_deref(), Some(definition), "0046's `{name}`");
    }

    db.drop_db().await;
}

/// MOD-166 plan D3: `0046_memory_freshness.sql` over a v45 schema. Before 0046 only a person's
/// amend moved a live run entry past version 1, so the backfill marks `person_touched` on exactly
/// the run entries with an `amended` revision: not a run entry with only its `created` revision or
/// a `superseded` one, and not a person's entry, amended or not. Every entry's usage baseline is
/// set to its counters, so demotion judges usage from the deploy on (engine review M2).
/// `author_id` turns nullable.
#[tokio::test]
async fn the_0046_backfill_marks_run_entries_a_person_amended() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(45, &db.pool)
        .await
        .expect("apply 0001 through 0045");
    let pool = &db.pool;
    let user = insert_user(pool, "mod166").await;
    let (project, _) = plant_project_kind(pool, user, "backfill").await;
    let box_id = insert_box(pool, user).await;
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;

    let plant = async |subject: &str, source: &str, revisions: &[(&str, &str)]| -> uuid::Uuid {
        let version = i32::try_from(revisions.len()).expect("a handful of revisions");
        let (state, _) = revisions.last().copied().expect("at least revision 1");
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO memory_entry \
                 (id, project_id, kind, subject, body, created_by, source, run_id, version, \
                  state, shown_steps, shown_done, shown_failed) \
             VALUES ($1, $2, 'fact', $3, 'body', $4, $5, \
                     CASE WHEN $5 = 'run' THEN $6 END, $7, $8, $7 + 6, 2, $7 + 1)",
        )
        .bind(id)
        .bind(project)
        .bind(subject)
        .bind(user)
        .bind(source)
        .bind(run)
        .bind(version)
        .bind(state)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("plant a v45 {source} entry `{subject}`: {err}"));
        for (n, (state, reason)) in (1..).zip(revisions) {
            sqlx::query(
                "INSERT INTO memory_entry_revision \
                     (entry_id, version, kind, subject, body, state, author_id, reason) \
                 VALUES ($1, $2, 'fact', $3, 'body', $4, $5, $6)",
            )
            .bind(id)
            .bind(n)
            .bind(subject)
            .bind(*state)
            .bind(user)
            .bind(*reason)
            .execute(pool)
            .await
            .unwrap_or_else(|err| panic!("plant `{subject}`'s revision {n}: {err}"));
        }
        id
    };
    let amended_run = plant(
        "amended run",
        "run",
        &[("active", "created"), ("active", "amended")],
    )
    .await;
    let amended_then_retired = plant(
        "amended then retired run",
        "run",
        &[
            ("active", "created"),
            ("active", "amended"),
            ("retired", "retired"),
        ],
    )
    .await;
    let created_run = plant("created run", "run", &[("active", "created")]).await;
    let superseded_run = plant(
        "superseded run",
        "run",
        &[("active", "created"), ("superseded", "superseded")],
    )
    .await;
    let amended_person = plant(
        "amended person",
        "person",
        &[("active", "created"), ("active", "amended")],
    )
    .await;
    let created_person = plant("created person", "person", &[("active", "created")]).await;
    let stamped = async || -> Vec<(uuid::Uuid, chrono::DateTime<chrono::Utc>)> {
        sqlx::query_as("SELECT id, updated_at FROM memory_entry ORDER BY id")
            .fetch_all(pool)
            .await
            .expect("read updated_at")
    };
    let before = stamped().await;

    MIGRATOR.run_to(46, pool).await.expect("apply 0046");
    assert_eq!(
        stamped().await,
        before,
        "the backfills leave updated_at alone, so a deploy does not reorder the lists"
    );

    let touched: BTreeSet<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM memory_entry WHERE person_touched")
            .fetch_all(pool)
            .await
            .expect("read the person-touched entries")
            .into_iter()
            .collect();
    assert_eq!(
        touched,
        BTreeSet::from([amended_run, amended_then_retired]),
        "only the run entries a person amended are person-touched; not {:?}",
        [created_run, superseded_run, amended_person, created_person]
    );

    let off_baseline: Vec<String> = sqlx::query_scalar(
        "SELECT subject FROM memory_entry \
          WHERE (baseline_shown, baseline_failed) IS DISTINCT FROM (shown_steps, shown_failed) \
             OR shown_steps < 7",
    )
    .fetch_all(pool)
    .await
    .expect("read the baselines");
    assert!(
        off_baseline.is_empty(),
        "the backfill sets every entry's baseline to its counters, so usage counts from the \
         deploy (engine review M2): {off_baseline:?}"
    );

    let author: String = sqlx::query_scalar(
        "SELECT is_nullable::text FROM information_schema.columns \
          WHERE table_schema = 'public' AND table_name = 'memory_entry_revision' \
            AND column_name = 'author_id'",
    )
    .fetch_one(pool)
    .await
    .expect("read memory_entry_revision.author_id");
    assert_eq!(author, "YES", "0046 drops author_id's NOT NULL");

    db.drop_db().await;
}

/// MOD-43 M1 (P1, P3): `0047_box_local_target.sql` over a v46 schema holding the seeded `local`
/// row. A `local` row may be bound to a machine, one per box and one unbound
/// (`uq_target_local_box`); a bound one still carries no locator (`chk_target_local_shape`); and
/// `run.target_source` takes `picked`.
#[tokio::test]
async fn migration_0047_lets_each_box_hold_one_local_target() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(46, &db.pool)
        .await
        .expect("apply 0001 through 0046");
    let pool = &db.pool;
    let user = insert_user(pool, "mod43m1").await;
    let (project, _) = plant_project_kind(pool, user, "picked").await;
    let box_id = insert_box(pool, user).await;
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;

    MIGRATOR.run_to(47, pool).await.expect("apply 0047");

    let seeded: (uuid::Uuid, Option<uuid::Uuid>) =
        sqlx::query_as("SELECT id, box_id FROM target WHERE kind = 'local'")
            .fetch_one(pool)
            .await
            .expect("the seeded local target survives");
    assert_eq!(
        seeded,
        (htui_core::seed::LOCAL_TARGET_ID.0, None),
        "the seeded row stays the one unbound local target"
    );
    let insert_local = async |name: &str, bound: Option<uuid::Uuid>, locator: serde_json::Value| {
        sqlx::query("INSERT INTO target (name, kind, box_id, locator) VALUES ($1, 'local', $2, $3)")
            .bind(name)
            .bind(bound)
            .bind(locator)
            .execute(pool)
            .await
    };
    let refused = |result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>,
                   state: &str,
                   constraint: &str,
                   what: &str| {
        let err = result.expect_err(what);
        assert_eq!(
            refusal_of(&err),
            (state.to_owned(), constraint.to_owned()),
            "{what} is refused by {constraint} ({state})"
        );
    };

    insert_local("bound", Some(box_id), json!({}))
        .await
        .expect("a local row bound to a machine inserts");
    refused(
        insert_local("bound again", Some(box_id), json!({})).await,
        "23505",
        "uq_target_local_box",
        "a second local row for the same box",
    );
    refused(
        insert_local("unbound again", None, json!({})).await,
        "23505",
        "uq_target_local_box",
        "a second unbound local row",
    );
    let other_box = insert_box(pool, user).await;
    refused(
        insert_local("with a locator", Some(other_box), json!({"context": "c"})).await,
        "23514",
        "chk_target_local_shape",
        "a bound local row with a locator",
    );

    let set_source = async |source: &str| {
        sqlx::query("UPDATE run SET target_id = $2, target_source = $3 WHERE id = $1")
            .bind(run)
            .bind(htui_core::seed::LOCAL_TARGET_ID.0)
            .bind(source)
            .execute(pool)
            .await
    };
    set_source("picked")
        .await
        .expect("run.target_source = 'picked' inserts");
    refused(
        set_source("bogus").await,
        "23514",
        "chk_run_target_source",
        "an unknown target source",
    );

    let index: String =
        sqlx::query_scalar("SELECT pg_get_indexdef('uq_target_local_box'::regclass)")
            .fetch_one(pool)
            .await
            .expect("read uq_target_local_box");
    assert_eq!(
        index,
        "CREATE UNIQUE INDEX uq_target_local_box ON public.target USING btree (box_id) \
         NULLS NOT DISTINCT WHERE (kind = 'local'::text)"
    );
    let old: Option<String> = sqlx::query_scalar("SELECT to_regclass('uq_target_one_local')::text")
        .fetch_one(pool)
        .await
        .expect("look for uq_target_one_local");
    assert_eq!(
        old, None,
        "uq_target_local_box replaces uq_target_one_local"
    );

    db.drop_db().await;
}

/// MOD-43 M2 (P1, R1a): `0048_run_hints.sql` over a v47 schema. Nine triggers notify `htui_hint`:
/// `trg_session_event_hint` once per statement over its `NEW TABLE` transition, and the eight on
/// the run's other rows once per inserted or updated row, after the write.
#[tokio::test]
async fn migration_0048_adds_the_hint_triggers() {
    /// `pg_trigger.tgtype` bits (`catalog/pg_trigger.h`).
    const ROW: i16 = 1;
    const INSERT: i16 = 4;
    const UPDATE: i16 = 16;

    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(47, &db.pool)
        .await
        .expect("apply 0001 through 0047");
    let pool = &db.pool;
    let triggers = async || -> Vec<(String, String, i16, Option<String>, String)> {
        sqlx::query_as(
            "SELECT c.relname::text, t.tgname::text, t.tgtype, t.tgnewtable::text, \
                    p.proname::text \
               FROM pg_trigger t \
               JOIN pg_class c ON c.oid = t.tgrelid \
               JOIN pg_proc p ON p.oid = t.tgfoid \
              WHERE NOT t.tgisinternal AND t.tgname LIKE '%\\_hint' \
              ORDER BY t.tgname",
        )
        .fetch_all(pool)
        .await
        .expect("read pg_trigger")
    };
    assert_eq!(triggers().await, vec![], "no hint trigger before 0048");

    MIGRATOR.run_to(48, pool).await.expect("apply 0048");

    let row = |table: &str| {
        (
            table.to_owned(),
            format!("trg_{table}_hint"),
            ROW | INSERT | UPDATE,
            None,
            "htui_hint_row".to_owned(),
        )
    };
    assert_eq!(
        triggers().await,
        vec![
            row("follow_up_window"),
            row("integration"),
            row("run_collect"),
            row("run_command"),
            row("run"),
            row("run_plan"),
            row("run_step"),
            (
                "session_event".to_owned(),
                "trg_session_event_hint".to_owned(),
                INSERT,
                Some("new_rows".to_owned()),
                "htui_hint_events".to_owned(),
            ),
            row("step_permission"),
        ],
        "session_event's is statement-level AFTER INSERT over a NEW TABLE; the other eight are \
         row-level AFTER INSERT OR UPDATE"
    );

    db.drop_db().await;
}

/// MOD-166 M2 D3: `0051_memory_revalidation.sql`'s `chk_memory_entry_suspect_note`. A note is set
/// on a suspect entry only, 1 to 300 characters (counted in characters, not bytes), and leaves
/// with the suspicion's state: closing the entry while the note stays is refused, closing it
/// with the note cleared is admitted. A new entry has none.
#[tokio::test]
async fn the_0051_suspect_note_check_refuses_what_it_names() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let (project, _) = plant_project_kind(pool, user, "mod166m2").await;
    let mut conn = pool.acquire().await.expect("acquire");
    let entry = insert_memory_entry(&mut conn, project, user, "Noted")
        .await
        .expect("an entry lands");
    drop(conn);

    let note: Option<String> =
        sqlx::query_scalar("SELECT suspect_note FROM memory_entry WHERE id = $1")
            .bind(entry)
            .fetch_one(pool)
            .await
            .expect("read the new entry");
    assert_eq!(note, None, "a new entry has no note");

    let update = async |set: &str, note: Option<String>| {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE memory_entry SET {set} WHERE id = $1"
        )))
        .bind(entry)
        .bind(note)
        .execute(pool)
        .await
    };
    assert_refused(
        update("suspect_note = $2", Some("why".to_owned())).await,
        "23514",
        "chk_memory_entry_suspect_note",
        "a note on an active entry",
    );
    let suspect = "state = 'suspect', suspect_reason = 'pin', suspect_since = now(), \
                   suspect_note = $2";
    for (note, what) in [
        (String::new(), "an empty note"),
        ("é".repeat(301), "a note of 301 characters"),
    ] {
        assert_refused(
            update(suspect, Some(note)).await,
            "23514",
            "chk_memory_entry_suspect_note",
            what,
        );
    }
    update(suspect, Some("é".repeat(300)))
        .await
        .expect("a note of 300 characters on a suspect entry");
    assert_refused(
        update(
            "state = 'retired', suspect_note = $2",
            Some("kept".to_owned()),
        )
        .await,
        "23514",
        "chk_memory_entry_suspect_note",
        "a note kept on a retired entry",
    );
    update("state = 'retired', suspect_note = $2", None)
        .await
        .expect("a retired entry with its note cleared");

    db.drop_db().await;
}

/// MOD-43 M3 (P2): `0049_liveness_evidence.sql` over a v48 schema. `session_event.stored_at` and
/// `box.executor_seen_at` are nullable `TIMESTAMPTZ` columns, both commented. `stored_at`'s
/// default (`clock_timestamp()`) is set after the `ADD COLUMN`, so the table is not rewritten
/// (`relfilenode` unchanged), every row written before 48 stays `NULL` ("no stored event"), and a
/// row `append_events` writes after it is stamped by the server.
#[tokio::test]
async fn migration_0049_adds_the_liveness_columns() {
    use htui_core::store::{StepFence, WriteStore as _};

    let Some(mut db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(48, &db.pool)
        .await
        .expect("apply 0001 through 0048");
    let data = htui_core::fixtures::demo_data();
    db.store
        .load_demo(&data)
        .await
        .expect("load the demo fixture over a v48 schema");
    let pool = db.pool.clone();
    let planted = common::count(&pool, "session_event").await;
    assert!(planted > 0, "the fixture stores session events before 48");
    let relfilenode = async || -> i64 {
        sqlx::query_scalar(
            "SELECT relfilenode::bigint FROM pg_class \
              WHERE relnamespace = 'public'::regnamespace AND relname = 'session_event'",
        )
        .fetch_one(&pool)
        .await
        .expect("read session_event's relfilenode")
    };
    let before = relfilenode().await;

    MIGRATOR.run_to(49, &pool).await.expect("apply 0049");

    assert_eq!(
        relfilenode().await,
        before,
        "the default is set after the ADD COLUMN, so session_event is not rewritten"
    );
    let columns: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text, is_nullable::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' \
            AND ((table_name = 'session_event' AND column_name = 'stored_at') \
              OR (table_name = 'box' AND column_name = 'executor_seen_at')) \
          ORDER BY table_name",
    )
    .fetch_all(&pool)
    .await
    .expect("read the two columns");
    let column = |table: &str, name: &str| {
        (
            table.to_owned(),
            name.to_owned(),
            "timestamp with time zone".to_owned(),
            "YES".to_owned(),
        )
    };
    assert_eq!(
        columns,
        vec![
            column("box", "executor_seen_at"),
            column("session_event", "stored_at"),
        ],
        "0049 adds two nullable TIMESTAMPTZ columns"
    );
    for (table, name) in [("session_event", "stored_at"), ("box", "executor_seen_at")] {
        let (comment, default): (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT pg_catalog.col_description(c.oid, a.attnum), \
                    pg_catalog.pg_get_expr(d.adbin, d.adrelid) \
               FROM pg_class c \
               JOIN pg_attribute a ON a.attrelid = c.oid \
               LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum \
              WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' \
                AND c.relname = $1 AND a.attname = $2",
        )
        .bind(table)
        .bind(name)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|err| panic!("read {table}.{name}'s comment and default: {err}"));
        assert!(
            comment
                .as_deref()
                .is_some_and(|text| text.contains("MOD-43 M3")),
            "{table}.{name} is commented with its milestone, got {comment:?}"
        );
        let expected = (table == "session_event").then(|| "clock_timestamp()".to_owned());
        assert_eq!(
            default, expected,
            "stored_at defaults to the server's clock; executor_seen_at has no default"
        );
    }

    let stamped = async || -> (i64, i64) {
        sqlx::query_as(
            "SELECT count(*) FILTER (WHERE stored_at IS NULL), \
                    count(*) FILTER (WHERE stored_at IS NOT NULL) \
               FROM session_event",
        )
        .fetch_one(&pool)
        .await
        .expect("count stamped rows")
    };
    assert_eq!(
        stamped().await,
        (planted, 0),
        "every row stored before 48 reads as \"no stored event\""
    );

    let step = data
        .events
        .first()
        .expect("the fixture has an event")
        .run_step_id;
    let owner: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT r.lease_owner FROM run r JOIN run_step s ON s.run_id = r.id WHERE s.id = $1",
    )
    .bind(step.as_uuid())
    .fetch_one(&pool)
    .await
    .expect("read the step's lease");
    let fence = owner.map_or(StepFence::Unleased, StepFence::Lease);
    let mut event = data
        .events
        .last()
        .expect("the fixture has an event")
        .clone();
    event.seq = data.events.iter().map(|e| e.seq).max().unwrap_or(0) + 1;
    let server: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&pool)
        .await
        .expect("read the server's clock");
    assert_eq!(
        db.store
            .append_events(fence, &[event])
            .await
            .expect("append one event after 48"),
        1
    );
    assert_eq!(
        stamped().await,
        (planted, 1),
        "append_events names its columns, and the default still stamps the new row"
    );
    let stored: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT max(stored_at) FROM session_event")
            .fetch_one(&pool)
            .await
            .expect("read the stamp");
    assert!(
        stored.is_some_and(|at| at >= server),
        "the stamp is the server's, taken at the insert: {stored:?} vs {server}"
    );

    db.drop_db().await;
}

/// Inserts a pending `item_draft` of `run`'s `step` targeting `(project, kind)`, and answers its
/// id and number.
async fn insert_draft(
    pool: &sqlx::PgPool,
    (project, kind): (uuid::Uuid, uuid::Uuid),
    (run, step): (uuid::Uuid, uuid::Uuid),
    title: &str,
    body: &str,
) -> Result<(uuid::Uuid, i64), sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO item_draft (id, project_id, kind_id, title, body, run_id, step_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id, number",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(project)
    .bind(kind)
    .bind(title)
    .bind(body)
    .bind(run)
    .bind(step)
    .fetch_one(pool)
    .await
}

/// MOD-112 M5 plan D1: `0050_item_drafts.sql` over a v49 schema holding a project, a kind, an
/// item, its run and a step. A pending draft is admitted and numbered in order; each CHECK refuses
/// the one bad row it names (`23514`), and one item is minted by at most one draft; deleting the
/// accepted item clears `item_id`, and deleting the run deletes its drafts. The table's comment
/// says it is not mirrored, and every column carries a `MOD-112 M5 D1:` comment.
#[tokio::test]
async fn migration_0050_creates_item_draft() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(49, &db.pool)
        .await
        .expect("apply 0001 through 0049");
    let pool = &db.pool;
    let user = insert_user(pool, "mod112m5").await;
    let pk = plant_project_kind(pool, user, "drafts").await;
    let box_id = insert_box(pool, user).await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let minted = plant_item(pool, pk, 2, "open", None, user).await;
    let run = insert_item_run(
        pool,
        pk.0,
        item,
        "graph",
        "running",
        "2026-11-18T00:00:00Z",
        box_id,
        user,
    )
    .await
    .expect("plant a v49 item run");
    let step = insert_role_step(pool, run, 0, "step", None, None)
        .await
        .expect("plant a v49 step");

    MIGRATOR.run_to(50, pool).await.expect("apply 0050");

    let (first, first_number) = insert_draft(pool, pk, (run, step), "a draft", "why")
        .await
        .expect("a pending draft is admitted");
    let (second, second_number) = insert_draft(pool, pk, (run, step), "another", "")
        .await
        .expect("a second pending draft is admitted");
    assert!(
        second_number > first_number,
        "number increases: {first_number}, then {second_number}"
    );
    let (status, created): (String, bool) =
        sqlx::query_as("SELECT status, created_at IS NOT NULL FROM item_draft WHERE id = $1")
            .bind(first)
            .fetch_one(pool)
            .await
            .expect("read the draft");
    assert_eq!(
        (status.as_str(), created),
        ("pending", true),
        "a new row is pending and stamped"
    );

    let update = async |sql: &'static str, extra: Option<uuid::Uuid>| {
        sqlx::query(sql)
            .bind(first)
            .bind(extra)
            .execute(pool)
            .await
            .map(|_| ())
    };
    for (sql, extra, constraint, what) in [
        (
            "UPDATE item_draft SET status = 'maybe', decided_by = $2, \
             decided_at = clock_timestamp() WHERE id = $1",
            Some(user),
            "chk_item_draft_status",
            "an unknown status",
        ),
        (
            "UPDATE item_draft SET status = 'rejected' WHERE id = $1 AND $2::uuid IS NULL",
            None,
            "chk_item_draft_decided",
            "a decided draft with no decider or time",
        ),
        (
            "UPDATE item_draft SET decided_by = $2 WHERE id = $1",
            Some(user),
            "chk_item_draft_decided",
            "a pending draft with a decider",
        ),
        (
            "UPDATE item_draft SET item_id = $2 WHERE id = $1",
            Some(minted),
            "chk_item_draft_item",
            "a pending draft with an item",
        ),
        (
            "UPDATE item_draft SET reason = 'no' WHERE id = $1 AND $2::uuid IS NULL",
            None,
            "chk_item_draft_reason",
            "a pending draft with a reason",
        ),
    ] {
        let err = update(sql, extra).await.expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    for (title, body, constraint, what) in [
        (
            "   ".to_owned(),
            String::new(),
            "chk_item_draft_title",
            "a blank title (btrim trims spaces only; the store trims the rest)",
        ),
        (
            "x".repeat(257),
            String::new(),
            "chk_item_draft_title",
            "a 257-byte title",
        ),
        (
            "fine".to_owned(),
            "x".repeat(16 * 1024 + 1),
            "chk_item_draft_body",
            "a body over 16 KiB",
        ),
    ] {
        let err = insert_draft(pool, pk, (run, step), &title, &body)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    insert_draft(
        pool,
        pk,
        (run, step),
        &"x".repeat(256),
        &"x".repeat(16 * 1024),
    )
    .await
    .expect("a title and body at their caps are admitted");

    let accept = async |draft: uuid::Uuid, item: uuid::Uuid| {
        sqlx::query(
            "UPDATE item_draft SET status = 'accepted', item_id = $2, decided_by = $3, \
             decided_at = clock_timestamp() WHERE id = $1",
        )
        .bind(draft)
        .bind(item)
        .bind(user)
        .execute(pool)
        .await
        .map(|_| ())
    };
    accept(first, minted)
        .await
        .expect("an acceptance is admitted");
    let err = accept(second, minted)
        .await
        .expect_err("a second draft naming the same item");
    assert_refused_by(err, "uq_item_draft_item", "two drafts minting one item");

    let item_of = async |draft: uuid::Uuid| -> Option<uuid::Uuid> {
        sqlx::query_scalar("SELECT item_id FROM item_draft WHERE id = $1")
            .bind(draft)
            .fetch_one(pool)
            .await
            .expect("read the draft's item")
    };
    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(minted)
        .execute(pool)
        .await
        .expect("delete the minted item");
    assert_eq!(item_of(first).await, None, "a deleted item clears item_id");

    let table: Option<String> =
        sqlx::query_scalar("SELECT obj_description('item_draft'::regclass, 'pg_class')")
            .fetch_one(pool)
            .await
            .expect("read the table comment");
    assert!(
        table
            .as_deref()
            .is_some_and(|text| text.ends_with("Not mirrored.")),
        "the table comment says it is not mirrored, got {table:?}"
    );
    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_attribute a \
          WHERE a.attrelid = 'item_draft'::regclass AND a.attnum > 0 AND NOT a.attisdropped \
            AND coalesce(col_description(a.attrelid, a.attnum), '') NOT LIKE 'MOD-112 M5 D1: %' \
          ORDER BY a.attnum",
    )
    .fetch_all(pool)
    .await
    .expect("read the column comments");
    assert!(
        uncommented.is_empty(),
        "every column's comment starts `MOD-112 M5 D1: `, these do not: {uncommented:?}"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM item_draft")
        .fetch_one(pool)
        .await
        .expect("count drafts");
    assert_eq!(left, 0, "the run's drafts went with it");

    db.drop_db().await;
}

/// A raw `requirement_draft` row for `0058_requirement_drafts.sql`'s test: the columns a case
/// varies; `project`, the run and the step are the insert's arguments.
#[derive(Clone)]
struct RawRequirementDraft {
    op: String,
    target: Option<uuid::Uuid>,
    base: Option<i32>,
    body: Option<String>,
    rationale: Option<String>,
    priority: Option<String>,
    why: String,
}

impl RawRequirementDraft {
    /// A row of `op` with a why and nothing else.
    fn of(op: &str) -> Self {
        Self {
            op: op.to_owned(),
            target: None,
            base: None,
            body: None,
            rationale: None,
            priority: None,
            why: "because".to_owned(),
        }
    }

    /// An `amend` of `target` at version 1 that sets the body.
    fn amend(target: uuid::Uuid) -> Self {
        Self {
            target: Some(target),
            base: Some(1),
            body: Some("a better body".to_owned()),
            ..Self::of("amend")
        }
    }

    /// A `withdraw` of `target` at version 1.
    fn withdraw(target: uuid::Uuid) -> Self {
        Self {
            target: Some(target),
            base: Some(1),
            ..Self::of("withdraw")
        }
    }

    /// A `split` of `target`.
    fn split(target: uuid::Uuid) -> Self {
        Self {
            target: Some(target),
            ..Self::of("split")
        }
    }
}

/// Inserts `draft` as a pending `requirement_draft` of `project`, proposed by `run`'s `step`, and
/// answers its id and number.
async fn insert_requirement_draft(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    (run, step): (uuid::Uuid, uuid::Uuid),
    draft: &RawRequirementDraft,
) -> Result<(uuid::Uuid, i64), sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO requirement_draft (id, op, project_id, target_id, base_version, body, \
                                        rationale, priority, why, run_id, step_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id, number",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(&draft.op)
    .bind(project)
    .bind(draft.target)
    .bind(draft.base)
    .bind(&draft.body)
    .bind(&draft.rationale)
    .bind(&draft.priority)
    .bind(&draft.why)
    .bind(run)
    .bind(step)
    .fetch_one(pool)
    .await
}

/// Inserts a part of `draft` at `position` in `area` with `body`, `rationale` and `priority`
/// (the columns' defaults when `None`).
async fn insert_requirement_draft_part(
    pool: &sqlx::PgPool,
    draft: uuid::Uuid,
    position: i16,
    area: uuid::Uuid,
    (body, rationale, priority): (&str, Option<&str>, Option<&str>),
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO requirement_draft_part (draft_id, position, area_id, body, rationale, \
                                             priority) \
         VALUES ($1, $2, $3, $4, COALESCE($5, ''), COALESCE($6, 'must'))",
    )
    .bind(draft)
    .bind(position)
    .bind(area)
    .bind(body)
    .bind(rationale)
    .bind(priority)
    .execute(pool)
    .await
    .map(|_| ())
}

/// MOD-118 M4 D1: `0058_requirement_drafts.sql` over a v57 schema holding a project, an item
/// run and its step, requirements and areas in two projects. Each operation's shape is admitted;
/// every CHECK refuses the one bad row it names (`23514`); the draft numbers come from
/// `item_draft`'s sequence, so an item draft and a requirement draft never share a number;
/// a part's position, texts, priority and minted requirement are checked and its minted
/// requirement is unique; the cascades (the target, the area, the minted requirement, the run
/// and the project) hold; and the comments say it is not mirrored and every column carries a
/// `MOD-118 M4 D1:` comment.
#[tokio::test]
async fn migration_0058_creates_requirement_draft() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(57, &db.pool)
        .await
        .expect("apply 0001 through 0057");
    let pool = &db.pool;
    let user = insert_user(pool, "mod118m4").await;
    let pk = plant_project_kind(pool, user, "drafts").await;
    let other = plant_project_kind(pool, user, "others").await;
    let box_id = insert_box(pool, user).await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let run = insert_item_run(
        pool,
        pk.0,
        item,
        "graph",
        "running",
        "2026-11-25T00:00:00Z",
        box_id,
        user,
    )
    .await
    .expect("plant a v57 item run");
    let step = insert_role_step(pool, run, 0, "step", None, None)
        .await
        .expect("plant a v57 step");
    let area = insert_requirement_area(pool, pk.0, "ENT").await;
    let other_area = insert_requirement_area(pool, other.0, "DRV").await;
    let head = try_requirement(
        pool,
        pk.0,
        area,
        "ENT",
        Some(1),
        "R-ENT-1",
        None,
        None,
        user,
    )
    .await
    .expect("plant a requirement");
    let minted = try_requirement(
        pool,
        pk.0,
        area,
        "ENT",
        Some(2),
        "R-ENT-2",
        None,
        None,
        user,
    )
    .await
    .expect("plant a second requirement");

    MIGRATOR.run_to(58, pool).await.expect("apply 0058");
    let proposer = (run, step);

    // The shared number space: an item draft, a requirement draft, an item draft.
    let (_, item_one) = insert_draft(pool, pk, proposer, "an item draft", "why")
        .await
        .expect("an item draft is admitted");
    let (new_draft, number) =
        insert_requirement_draft(pool, pk.0, proposer, &RawRequirementDraft::of("new"))
            .await
            .expect("a new draft with no target is admitted");
    let (_, item_two) = insert_draft(pool, pk, proposer, "another item draft", "why")
        .await
        .expect("a second item draft is admitted");
    assert_eq!(
        (number, item_two),
        (item_one + 1, item_one + 2),
        "one sequence numbers both kinds of draft: draft:<n> names one draft"
    );
    let (status, created): (String, bool) = sqlx::query_as(
        "SELECT status, created_at IS NOT NULL FROM requirement_draft WHERE id = $1",
    )
    .bind(new_draft)
    .fetch_one(pool)
    .await
    .expect("read the draft");
    assert_eq!(
        (status.as_str(), created),
        ("pending", true),
        "a new row is pending and stamped"
    );

    // Each operation's shape is admitted.
    let refining = RawRequirementDraft {
        target: Some(head),
        ..RawRequirementDraft::of("new")
    };
    insert_requirement_draft(pool, pk.0, proposer, &refining)
        .await
        .expect("a new draft that refines a requirement");
    let (amend, _) =
        insert_requirement_draft(pool, pk.0, proposer, &RawRequirementDraft::amend(head))
            .await
            .expect("an amend of the body");
    for (what, draft) in [
        (
            "an amend of the rationale alone",
            RawRequirementDraft {
                body: None,
                rationale: Some(String::new()),
                ..RawRequirementDraft::amend(head)
            },
        ),
        (
            "an amend of the priority alone",
            RawRequirementDraft {
                body: None,
                priority: Some("later".to_owned()),
                ..RawRequirementDraft::amend(head)
            },
        ),
        ("a withdraw", RawRequirementDraft::withdraw(head)),
    ] {
        insert_requirement_draft(pool, pk.0, proposer, &draft)
            .await
            .unwrap_or_else(|err| panic!("{what} is admitted: {err}"));
    }
    let (split, _) =
        insert_requirement_draft(pool, pk.0, proposer, &RawRequirementDraft::split(head))
            .await
            .expect("a split of a requirement");

    // Each CHECK refuses the one bad row it names; Postgres tests them in name order.
    for (draft, constraint, what) in [
        (
            RawRequirementDraft::of("merge"),
            "chk_requirement_draft_op",
            "an unknown op",
        ),
        (
            RawRequirementDraft {
                body: None,
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_shape",
            "an amend with nothing to change",
        ),
        (
            RawRequirementDraft {
                base: None,
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_shape",
            "an amend with no base version",
        ),
        (
            RawRequirementDraft {
                target: None,
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_shape",
            "an amend with no target",
        ),
        (
            RawRequirementDraft {
                body: Some("x".to_owned()),
                ..RawRequirementDraft::withdraw(head)
            },
            "chk_requirement_draft_shape",
            "a withdraw with a body",
        ),
        (
            RawRequirementDraft {
                base: None,
                ..RawRequirementDraft::withdraw(head)
            },
            "chk_requirement_draft_shape",
            "a withdraw with no base version",
        ),
        (
            RawRequirementDraft {
                base: Some(1),
                ..RawRequirementDraft::split(head)
            },
            "chk_requirement_draft_shape",
            "a split with a base version",
        ),
        (
            RawRequirementDraft {
                target: None,
                ..RawRequirementDraft::split(head)
            },
            "chk_requirement_draft_shape",
            "a split with no target",
        ),
        (
            RawRequirementDraft {
                base: Some(1),
                ..RawRequirementDraft::of("new")
            },
            "chk_requirement_draft_shape",
            "a new draft with a base version",
        ),
        (
            RawRequirementDraft {
                body: Some("x".to_owned()),
                ..RawRequirementDraft::of("new")
            },
            "chk_requirement_draft_shape",
            "a new draft with a body beside its part",
        ),
        (
            RawRequirementDraft {
                priority: Some("urgent".to_owned()),
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_priority",
            "an unknown priority",
        ),
        (
            RawRequirementDraft {
                body: Some("   ".to_owned()),
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_body",
            "a blank body",
        ),
        (
            RawRequirementDraft {
                body: Some("x".repeat(16 * 1024 + 1)),
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_body",
            "a body over 16 KiB",
        ),
        (
            RawRequirementDraft {
                rationale: Some("x".repeat(16 * 1024 + 1)),
                ..RawRequirementDraft::amend(head)
            },
            "chk_requirement_draft_rationale",
            "a rationale over 16 KiB",
        ),
        (
            RawRequirementDraft {
                why: "   ".to_owned(),
                ..RawRequirementDraft::of("new")
            },
            "chk_requirement_draft_why",
            "a blank why",
        ),
        (
            RawRequirementDraft {
                why: "x".repeat(2049),
                ..RawRequirementDraft::of("new")
            },
            "chk_requirement_draft_why",
            "a why over 2 KiB",
        ),
    ] {
        let err = insert_requirement_draft(pool, pk.0, proposer, &draft)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    insert_requirement_draft(
        pool,
        pk.0,
        proposer,
        &RawRequirementDraft {
            body: Some("x".repeat(16 * 1024)),
            rationale: Some("x".repeat(16 * 1024)),
            why: "x".repeat(2048),
            ..RawRequirementDraft::amend(head)
        },
    )
    .await
    .expect("texts at their caps are admitted");

    // The decision columns: a status moves with its decider and time, `applied_version` follows
    // an accepted amend or withdraw, `reason` a rejection.
    let update = async |sql: &'static str, id: uuid::Uuid, extra: Option<uuid::Uuid>| {
        sqlx::query(sql)
            .bind(id)
            .bind(extra)
            .execute(pool)
            .await
            .map(|_| ())
    };
    for (sql, id, extra, constraint, what) in [
        (
            "UPDATE requirement_draft SET status = 'maybe', decided_by = $2, \
             decided_at = clock_timestamp() WHERE id = $1",
            amend,
            Some(user),
            "chk_requirement_draft_status",
            "an unknown status",
        ),
        (
            "UPDATE requirement_draft SET status = 'rejected' WHERE id = $1 AND $2::uuid IS NULL",
            amend,
            None,
            "chk_requirement_draft_decided",
            "a decided draft with no decider or time",
        ),
        (
            "UPDATE requirement_draft SET decided_by = $2 WHERE id = $1",
            amend,
            Some(user),
            "chk_requirement_draft_decided",
            "a pending draft with a decider",
        ),
        (
            "UPDATE requirement_draft SET applied_version = 2 WHERE id = $1 AND $2::uuid IS NULL",
            amend,
            None,
            "chk_requirement_draft_applied",
            "a pending draft with an applied version",
        ),
        (
            "UPDATE requirement_draft SET reason = 'no' WHERE id = $1 AND $2::uuid IS NULL",
            amend,
            None,
            "chk_requirement_draft_reason",
            "a pending draft with a reason",
        ),
        (
            "UPDATE requirement_draft SET status = 'accepted', applied_version = 2, \
             decided_by = $2, decided_at = clock_timestamp() WHERE id = $1",
            new_draft,
            Some(user),
            "chk_requirement_draft_applied",
            "an accepted new draft with an applied version",
        ),
        (
            "UPDATE requirement_draft SET status = 'rejected', decided_by = $2, \
             decided_at = clock_timestamp(), reason = repeat('x', 1025) WHERE id = $1",
            amend,
            Some(user),
            "chk_requirement_draft_reason",
            "a reason over 1 KiB",
        ),
        (
            "UPDATE requirement_draft SET status = 'accepted', reason = 'no', decided_by = $2, \
             decided_at = clock_timestamp() WHERE id = $1",
            amend,
            Some(user),
            "chk_requirement_draft_reason",
            "an accepted draft with a reason",
        ),
    ] {
        let err = update(sql, id, extra).await.expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    update(
        "UPDATE requirement_draft SET status = 'accepted', applied_version = 2, decided_by = $2, \
         decided_at = clock_timestamp() WHERE id = $1",
        amend,
        Some(user),
    )
    .await
    .expect("an accepted amend with an applied version is admitted");
    update(
        "UPDATE requirement_draft SET status = 'rejected', decided_by = $2, \
         decided_at = clock_timestamp(), reason = repeat('x', 1024) WHERE id = $1",
        split,
        Some(user),
    )
    .await
    .expect("a rejection with a 1 KiB reason is admitted");

    // Parts: the defaults, the position, the texts, the priority, one row per position, and a
    // minted requirement named by at most one part.
    insert_requirement_draft_part(pool, new_draft, 0, area, ("a requirement", None, None))
        .await
        .expect("a part with the defaults is admitted");
    let (rationale, priority, minted_id): (String, String, Option<uuid::Uuid>) = sqlx::query_as(
        "SELECT rationale, priority, minted_id FROM requirement_draft_part WHERE draft_id = $1",
    )
    .bind(new_draft)
    .fetch_one(pool)
    .await
    .expect("read the part");
    assert_eq!(
        (rationale.as_str(), priority.as_str(), minted_id),
        ("", "must", None),
        "a part defaults to no rationale, `must` and nothing minted"
    );
    for (position, area_id, texts, constraint, what) in [
        (
            8,
            area,
            ("x".to_owned(), "", "must"),
            "chk_requirement_draft_part_position",
            "a ninth position",
        ),
        (
            -1,
            area,
            ("x".to_owned(), "", "must"),
            "chk_requirement_draft_part_position",
            "a negative position",
        ),
        (
            1,
            area,
            ("  ".to_owned(), "", "must"),
            "chk_requirement_draft_part_body",
            "a blank body",
        ),
        (
            1,
            area,
            ("x".repeat(16 * 1024 + 1), "", "must"),
            "chk_requirement_draft_part_body",
            "a body over 16 KiB",
        ),
        (
            1,
            area,
            ("x".to_owned(), "", "urgent"),
            "chk_requirement_draft_part_priority",
            "an unknown priority",
        ),
        (
            0,
            area,
            ("x".to_owned(), "", "must"),
            "requirement_draft_part_pkey",
            "a second part at one position",
        ),
        (
            1,
            uuid::Uuid::now_v7(),
            ("x".to_owned(), "", "must"),
            "requirement_draft_part_area_id_fkey",
            "a part naming no area",
        ),
    ] {
        let err = insert_requirement_draft_part(
            pool,
            new_draft,
            position,
            area_id,
            (&texts.0, Some(texts.1), Some(texts.2)),
        )
        .await
        .expect_err(what);
        assert_refused_by(err, constraint, what);
    }
    let long_rationale = "x".repeat(16 * 1024 + 1);
    let err =
        insert_requirement_draft_part(pool, new_draft, 1, area, ("x", Some(&long_rationale), None))
            .await
            .expect_err("a rationale over 16 KiB");
    assert_refused_by(
        err,
        "chk_requirement_draft_part_rationale",
        "a rationale over 16 KiB",
    );
    insert_requirement_draft_part(pool, split, 0, area, ("first", Some("why"), Some("later")))
        .await
        .expect("a split's first part");
    insert_requirement_draft_part(pool, split, 1, other_area, ("second", None, None))
        .await
        .expect("a split's part in another project's area");
    insert_requirement_draft_part(pool, split, 7, area, ("eighth", None, None))
        .await
        .expect("a part at the last position");

    let mint = async |draft: uuid::Uuid, position: i16, requirement: uuid::Uuid| {
        sqlx::query(
            "UPDATE requirement_draft_part SET minted_id = $3 \
              WHERE draft_id = $1 AND position = $2",
        )
        .bind(draft)
        .bind(position)
        .bind(requirement)
        .execute(pool)
        .await
        .map(|_| ())
    };
    mint(split, 0, minted)
        .await
        .expect("a part naming its minted requirement");
    let err = mint(split, 1, minted)
        .await
        .expect_err("two parts minting one requirement");
    assert_refused_by(
        err,
        "uq_requirement_draft_part_minted",
        "two parts minting one requirement",
    );

    let comments = async |table: &str| -> (Option<String>, Vec<String>) {
        let on_table = sqlx::query_scalar("SELECT obj_description($1::regclass, 'pg_class')")
            .bind(table)
            .fetch_one(pool)
            .await
            .expect("read the table comment");
        let uncommented = sqlx::query_scalar(
            "SELECT a.attname::text FROM pg_attribute a \
              WHERE a.attrelid = $1::regclass AND a.attnum > 0 AND NOT a.attisdropped \
                AND coalesce(col_description(a.attrelid, a.attnum), '') \
                    NOT LIKE 'MOD-118 M4 D1: %' \
              ORDER BY a.attnum",
        )
        .bind(table)
        .fetch_all(pool)
        .await
        .expect("read the column comments");
        (on_table, uncommented)
    };
    for table in ["requirement_draft", "requirement_draft_part"] {
        let (on_table, uncommented) = comments(table).await;
        assert!(
            on_table
                .as_deref()
                .is_some_and(|text| text.ends_with("Not mirrored.")),
            "{table}'s comment says it is not mirrored, got {on_table:?}"
        );
        assert!(
            uncommented.is_empty(),
            "every column of {table} has a comment starting `MOD-118 M4 D1: `, these do not: \
             {uncommented:?}"
        );
    }

    // The cascades. A part follows its area; a minted requirement's deletion clears `minted_id`.
    let parts_of = async |draft: uuid::Uuid| -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM requirement_draft_part WHERE draft_id = $1")
            .bind(draft)
            .fetch_one(pool)
            .await
            .expect("count parts")
    };
    assert_eq!(parts_of(split).await, 3, "the split has three parts");
    sqlx::query("DELETE FROM requirement_area WHERE id = $1")
        .bind(other_area)
        .execute(pool)
        .await
        .expect("delete the other project's area");
    assert_eq!(
        parts_of(split).await,
        2,
        "deleting a part's area deletes the part"
    );
    sqlx::query("DELETE FROM requirement WHERE id = $1")
        .bind(minted)
        .execute(pool)
        .await
        .expect("delete the minted requirement");
    let minted_after: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT minted_id FROM requirement_draft_part WHERE draft_id = $1 AND position = 0",
    )
    .bind(split)
    .fetch_one(pool)
    .await
    .expect("read the part");
    assert_eq!(
        minted_after, None,
        "deleting the minted requirement clears minted_id and keeps the part"
    );

    let drafts = async |sql: &'static str, id: uuid::Uuid| -> i64 {
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("count drafts")
    };
    let of_target = "SELECT count(*) FROM requirement_draft WHERE target_id = $1";
    assert!(
        drafts(of_target, head).await > 0,
        "drafts name the head as their target"
    );
    sqlx::query("DELETE FROM requirement WHERE id = $1")
        .bind(head)
        .execute(pool)
        .await
        .expect("delete the target requirement");
    assert_eq!(
        drafts(of_target, head).await,
        0,
        "deleting a target deletes the drafts that name it"
    );
    assert_eq!(
        parts_of(split).await,
        0,
        "and the parts of a draft that went"
    );

    // The owner project: a draft goes with it.
    let (owned, _) =
        insert_requirement_draft(pool, other.0, proposer, &RawRequirementDraft::of("new"))
            .await
            .expect("a draft of the other project");
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(other.0)
        .execute(pool)
        .await
        .expect("delete the other project");
    assert_eq!(
        drafts(
            "SELECT count(*) FROM requirement_draft WHERE id = $1",
            owned
        )
        .await,
        0,
        "deleting the project deletes its drafts"
    );

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM requirement_draft")
        .fetch_one(pool)
        .await
        .expect("count drafts");
    assert_eq!(left, 0, "the run's drafts went with it");

    db.drop_db().await;
}

/// Inserts a `queued` (or `status`) graph run of `item` with the MOD-143 S4 parent pair as
/// given, straight through SQL so only `0052_subgraph_nodes.sql`'s rules decide.
#[expect(
    clippy::too_many_arguments,
    reason = "a test helper planting one row; a struct would only rename the columns"
)]
async fn insert_child_run(
    pool: &sqlx::PgPool,
    project: uuid::Uuid,
    item: uuid::Uuid,
    status: &str,
    box_id: uuid::Uuid,
    user: uuid::Uuid,
    parent_run: Option<uuid::Uuid>,
    parent_step: Option<uuid::Uuid>,
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                          graph_snapshot, started_by, queued_at, finished_at, parent_run_id, \
                          parent_step_id) \
         VALUES ($1, $2, $3, 'graph', 'manual', $4, $5, '{}'::jsonb, $6, clock_timestamp(), \
                 CASE WHEN $4 IN ('done','failed','cancelled') THEN clock_timestamp() END, $7, $8)",
    )
    .bind(id)
    .bind(project)
    .bind(item)
    .bind(status)
    .bind(box_id)
    .bind(user)
    .bind(parent_run)
    .bind(parent_step)
    .execute(pool)
    .await?;
    Ok(id)
}

/// MOD-143 T1 (plan S1, S4): `0052_subgraph_nodes.sql` over a v51 schema holding a running
/// parent run with a `subgraph` step. `run_status_check` lists `waiting` after `stopped`; a half
/// pair is refused by `chk_run_parent_pair`, a step of another run by `fk_run_parent_step`, and a
/// second child of one `(step, item)` by `uq_run_parent_step_item`; deleting the step clears both
/// columns; `uq_run_item_live` refuses a second live run over a `waiting` one, and the unblock
/// trigger's live list names `waiting`.
#[tokio::test]
async fn migration_0052_adds_waiting_and_the_run_parent_link() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(51, &db.pool)
        .await
        .expect("apply 0001 through 0051");
    let pool = &db.pool;
    let user = insert_user(pool, "mod143t1").await;
    let pk = plant_project_kind(pool, user, "subgraphs").await;
    let box_id = insert_box(pool, user).await;
    let parent_item = plant_item(pool, pk, 1, "open", None, user).await;
    let child_item = plant_item(pool, pk, 2, "open", None, user).await;
    let other_item = plant_item(pool, pk, 3, "open", None, user).await;
    let at = "2026-11-18T00:00:00Z";
    let parent = insert_item_run(
        pool,
        pk.0,
        parent_item,
        "graph",
        "running",
        at,
        box_id,
        user,
    )
    .await
    .expect("plant a v51 parent run");
    let step = insert_role_step(pool, parent, 0, "subgraph", None, None)
        .await
        .expect("plant a v51 subgraph step");
    let other = insert_item_run(pool, pk.0, other_item, "graph", "running", at, box_id, user)
        .await
        .expect("plant a second v51 run");
    let elsewhere = insert_role_step(pool, other, 0, "subgraph", None, None)
        .await
        .expect("plant a step of the second run");

    MIGRATOR.run_to(52, pool).await.expect("apply 0052");

    let status: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'run_status_check'",
    )
    .fetch_one(pool)
    .await
    .expect("read run's status CHECK");
    assert_eq!(
        status,
        "CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, \
         'awaiting_approval'::text, 'stopped'::text, 'waiting'::text, 'done'::text, \
         'failed'::text, 'cancelled'::text])))",
        "run's status CHECK lists RunStatus::ALL in order, `waiting` after `stopped`"
    );

    let child = async |status: &str, run: Option<uuid::Uuid>, step: Option<uuid::Uuid>| {
        insert_child_run(pool, pk.0, child_item, status, box_id, user, run, step).await
    };
    for (run, step, what) in [
        (Some(parent), None, "a parent run without its step"),
        (None, Some(step), "a parent step without its run"),
    ] {
        let err = child("queued", run, step).await.expect_err(what);
        assert_refused_by(err, "chk_run_parent_pair", what);
    }
    let err = child("queued", Some(parent), Some(elsewhere))
        .await
        .expect_err("a step of another run");
    assert_refused_by(err, "fk_run_parent_step", "a step of another run");
    let err = child("queued", Some(parent), Some(uuid::Uuid::now_v7()))
        .await
        .expect_err("an unknown step");
    assert_refused_by(err, "fk_run_parent_step", "an unknown step");

    let first = child("failed", Some(parent), Some(step))
        .await
        .expect("a child run under the parent's step is admitted");
    let err = child("queued", Some(parent), Some(step))
        .await
        .expect_err("a second child of one (step, item)");
    assert_refused_by(
        err,
        "uq_run_parent_step_item",
        "a second child of one (step, item)",
    );
    child("queued", None, None)
        .await
        .expect("an unlinked run of the same item is admitted");

    sqlx::query("UPDATE run SET status = 'waiting' WHERE id = $1")
        .bind(parent)
        .execute(pool)
        .await
        .expect("a running run moves to waiting");
    let err = insert_item_run(pool, pk.0, parent_item, "graph", "queued", at, box_id, user)
        .await
        .expect_err("a second live run over a waiting one");
    assert_refused_by(
        err,
        "uq_run_item_live",
        "a second live run over a waiting one",
    );
    let trigger: String =
        sqlx::query_scalar("SELECT pg_get_functiondef('activity_item_update'::regproc)")
            .fetch_one(pool)
            .await
            .expect("read the unblock trigger's function");
    assert!(
        trigger.contains("'queued', 'running', 'awaiting_approval', 'stopped', 'waiting'"),
        "the unblock trigger's live list names waiting: {trigger}"
    );

    sqlx::query("DELETE FROM run_step WHERE id = $1")
        .bind(step)
        .execute(pool)
        .await
        .expect("delete the subgraph step");
    let link: (Option<uuid::Uuid>, Option<uuid::Uuid>) =
        sqlx::query_as("SELECT parent_run_id, parent_step_id FROM run WHERE id = $1")
            .bind(first)
            .fetch_one(pool)
            .await
            .expect("read the child's link");
    assert_eq!(link, (None, None), "a deleted step clears both columns");

    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_attribute a \
          WHERE a.attrelid = 'run'::regclass \
            AND a.attname IN ('parent_run_id', 'parent_step_id') \
            AND coalesce(col_description(a.attrelid, a.attnum), '') NOT LIKE 'MOD-143 S4: %' \
          ORDER BY a.attnum",
    )
    .fetch_all(pool)
    .await
    .expect("read the column comments");
    assert!(
        uncommented.is_empty(),
        "both columns' comments start `MOD-143 S4: `, these do not: {uncommented:?}"
    );

    db.drop_db().await;
}

/// MOD-143 T1 (plan S6): `0052_subgraph_nodes.sql`'s `step_graph_phase` columns. A subgraph node
/// naming another graph is admitted with either source; an unknown source, a half pair, a split
/// or palette node, a node naming its own graph and an unknown graph are each refused by the one
/// rule that names them.
#[tokio::test]
async fn migration_0052_checks_the_subgraph_columns() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(51, &db.pool)
        .await
        .expect("apply 0001 through 0051");
    let pool = &db.pool;
    let user = insert_user(pool, "mod143t1").await;
    let (project, _) = plant_project_kind(pool, user, "nodes").await;
    let parent = insert_graph(pool, project, "parent").await;
    let child = insert_graph(pool, project, "child").await;

    MIGRATOR.run_to(52, pool).await.expect("apply 0052");

    let position = std::sync::atomic::AtomicI32::new(0);
    let insert = async |split: &str,
                        fan_out: i32,
                        palette: bool,
                        graph: Option<uuid::Uuid>,
                        source: Option<&str>| {
        let at = position.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        sqlx::query(
            "INSERT INTO step_graph_phase (graph_id, position, name, output_kind, template_name, \
             split, fan_out, palette, subgraph_graph_id, subgraph_source) \
             VALUES ($1, $2, $3, 'doc', 'tpl', $4, $5, $6, $7, $8)",
        )
        .bind(parent)
        .bind(at)
        .bind(format!("node{at}"))
        .bind(split)
        .bind(fan_out)
        .bind(palette)
        .bind(graph)
        .bind(source)
        .execute(pool)
        .await
        .map(|_| ())
    };
    insert("none", 1, false, Some(child), Some("children"))
        .await
        .expect("a children subgraph node is admitted");
    insert("none", 1, false, Some(child), Some("planner"))
        .await
        .expect("a planner subgraph node is admitted");
    insert("none", 1, false, None, None)
        .await
        .expect("a plain node is admitted");

    for (split, fan_out, palette, graph, source, constraint, what) in [
        (
            "none",
            1,
            false,
            Some(child),
            Some("siblings"),
            "ck_phase_subgraph_source",
            "an unknown source",
        ),
        (
            "none",
            1,
            false,
            Some(child),
            None,
            "ck_phase_subgraph_pair",
            "a graph without a source",
        ),
        (
            "none",
            1,
            false,
            None,
            Some("children"),
            "ck_phase_subgraph_pair",
            "a source without a graph",
        ),
        (
            "compete",
            2,
            false,
            Some(child),
            Some("children"),
            "ck_phase_subgraph_split",
            "a compete subgraph node",
        ),
        (
            "divide",
            1,
            false,
            Some(child),
            Some("children"),
            "ck_phase_subgraph_split",
            "a divide subgraph node",
        ),
        (
            "none",
            1,
            true,
            Some(child),
            Some("children"),
            "ck_phase_subgraph_split",
            "a palette subgraph node",
        ),
        (
            "none",
            1,
            false,
            Some(parent),
            Some("children"),
            "ck_phase_subgraph_not_self",
            "a node naming its own graph",
        ),
        (
            "none",
            1,
            false,
            Some(uuid::Uuid::now_v7()),
            Some("children"),
            "fk_step_graph_phase_subgraph",
            "an unknown graph",
        ),
    ] {
        let err = insert(split, fan_out, palette, graph, source)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }

    db.drop_db().await;
}

/// MOD-44 M1 T1 (plan P12): `0053_target_image_digest.sql` over a v52 schema keeps the stored
/// targets with no digest, admits `sha256:` and 64 lowercase hex on a docker row, and refuses a
/// malformed digest (`chk_target_image_digest`) and any digest on the local row
/// (`chk_target_local_no_digest`).
#[tokio::test]
async fn migration_0053_checks_the_image_digest() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(52, &db.pool)
        .await
        .expect("apply 0001 through 0052");
    let pool = &db.pool;
    let docker = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO target (id, name, kind) VALUES ($1, 'dev docker', 'docker')")
        .bind(docker)
        .execute(pool)
        .await
        .expect("plant a docker target");

    MIGRATOR.run_to(53, pool).await.expect("apply 0053");

    let digests: Vec<Option<String>> =
        sqlx::query_scalar("SELECT image_digest FROM target ORDER BY name")
            .fetch_all(pool)
            .await
            .expect("read the digests");
    assert_eq!(
        digests,
        [None, None],
        "the planted docker row and the seeded local row keep no digest"
    );

    let set = async |id: uuid::Uuid, digest: &str| {
        sqlx::query("UPDATE target SET image_digest = $2 WHERE id = $1")
            .bind(id)
            .bind(digest)
            .execute(pool)
            .await
            .map(|_| ())
    };
    let good = format!("sha256:{}", "0123456789abcdef".repeat(4));
    set(docker, &good)
        .await
        .expect("sha256: and 64 lowercase hex is admitted");

    let local = uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001").expect("a uuid");
    for (id, digest, constraint, what) in [
        (
            docker,
            format!("sha256:{}", "0123456789ABCDEF".repeat(4)),
            "chk_target_image_digest",
            "upper-case hex",
        ),
        (
            docker,
            format!("sha256:{}", "0".repeat(63)),
            "chk_target_image_digest",
            "63 hex digits",
        ),
        (
            docker,
            "0".repeat(64),
            "chk_target_image_digest",
            "hex without the sha256: prefix",
        ),
        (
            docker,
            format!("sha256:{}\n", "0".repeat(64)),
            "chk_target_image_digest",
            "a trailing newline",
        ),
        (
            local,
            good.clone(),
            "chk_target_local_no_digest",
            "a digest on the local row",
        ),
    ] {
        let err = set(id, &digest).await.expect_err(what);
        assert_refused_by(err, constraint, what);
    }

    db.drop_db().await;
}

/// MOD-131 M1 T1 (plan P9): `0057_target_probed_by.sql` over a v56 schema keeps the stored
/// targets with no prober, admits a prober beside `probed_at`, and refuses one without it
/// (`chk_target_probed_by`), one naming no box (`fk_target_probed_by`), a digest on an `ssh`
/// row (`chk_target_ssh_no_digest`) and the delete of a box a target names as its prober.
#[tokio::test]
async fn migration_0057_checks_the_prober_and_the_ssh_digest() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(56, &db.pool)
        .await
        .expect("apply 0001 through 0056");
    let pool = &db.pool;
    let ssh = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO target (id, name, kind) VALUES ($1, 'far ssh', 'ssh')")
        .bind(ssh)
        .execute(pool)
        .await
        .expect("plant an ssh target");
    let docker = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO target (id, name, kind) VALUES ($1, 'dev docker', 'docker')")
        .bind(docker)
        .execute(pool)
        .await
        .expect("plant a docker target");
    let user = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO app_user (id, name) VALUES ($1, 'prober')")
        .bind(user)
        .execute(pool)
        .await
        .expect("plant a user");
    let prober = insert_box(pool, user).await;

    MIGRATOR.run_to(57, pool).await.expect("apply 0057");

    let probers: Vec<Option<uuid::Uuid>> =
        sqlx::query_scalar("SELECT probed_by_box_id FROM target ORDER BY name")
            .fetch_all(pool)
            .await
            .expect("read the probers");
    assert_eq!(
        probers,
        [None, None, None],
        "the planted rows and the seeded local row have no prober"
    );

    let probe = async |id: uuid::Uuid, by: uuid::Uuid, at: bool| {
        sqlx::query(
            "UPDATE target SET probed_by_box_id = $2, \
                    probed_at = CASE WHEN $3 THEN now() ELSE NULL END \
              WHERE id = $1",
        )
        .bind(id)
        .bind(by)
        .bind(at)
        .execute(pool)
        .await
        .map(|_| ())
    };
    probe(ssh, prober, true)
        .await
        .expect("a prober beside probed_at is admitted");
    let digest = format!("sha256:{}", "0123456789abcdef".repeat(4));
    sqlx::query("UPDATE target SET image_digest = $2 WHERE id = $1")
        .bind(docker)
        .bind(&digest)
        .execute(pool)
        .await
        .expect("a docker row still takes a digest");

    let err = probe(docker, prober, false)
        .await
        .expect_err("a prober without probed_at");
    assert_refused_by(err, "chk_target_probed_by", "a prober without probed_at");
    let err = probe(docker, uuid::Uuid::now_v7(), true)
        .await
        .expect_err("a prober naming no box");
    assert_refused_by(err, "fk_target_probed_by", "a prober naming no box");
    let err = sqlx::query("UPDATE target SET image_digest = $2 WHERE id = $1")
        .bind(ssh)
        .bind(&digest)
        .execute(pool)
        .await
        .expect_err("a digest on an ssh row");
    assert_refused_by(err, "chk_target_ssh_no_digest", "a digest on an ssh row");
    let err = sqlx::query("DELETE FROM box WHERE id = $1")
        .bind(prober)
        .execute(pool)
        .await
        .expect_err("the delete of a target's prober");
    assert_refused_by(
        err,
        "fk_target_probed_by",
        "the delete of a target's prober",
    );

    db.drop_db().await;
}

/// MOD-117 M1 (plan D4): `0054_component_catalogue.sql` over a v53 schema. A bundled kind with
/// its `base` and a person's kind without one are admitted, and `edited` reads `spec <> base`;
/// a bad `component_type`, a `user` row with a `base`, a `bundled` row without one, a spec that
/// is not an object and a `spec_format` of 0 are each refused by the rule that names them, as is
/// a second catalogue row.
#[tokio::test]
async fn migration_0054_creates_the_component_catalogue() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(53, &db.pool)
        .await
        .expect("apply 0001 through 0053");
    let pool = &db.pool;
    MIGRATOR.run_to(54, pool).await.expect("apply 0054");

    let insert = async |slug: &str,
                        component_type: &str,
                        origin: &str,
                        spec: serde_json::Value,
                        spec_format: i16,
                        base: Option<serde_json::Value>| {
        sqlx::query(
            "INSERT INTO component_kind (id, slug, component_type, origin, spec, spec_format, base) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(slug)
        .bind(component_type)
        .bind(origin)
        .bind(spec)
        .bind(spec_format)
        .bind(base)
        .execute(pool)
        .await
    };
    let spec = json!({ "name": "PostgreSQL" });
    let edited_spec = json!({ "name": "Postgres, edited" });

    insert(
        "postgres",
        "database",
        "bundled",
        spec.clone(),
        1,
        Some(spec.clone()),
    )
    .await
    .expect("a bundled kind with its base is admitted");
    insert(
        "redis",
        "cache",
        "bundled",
        edited_spec.clone(),
        1,
        Some(spec.clone()),
    )
    .await
    .expect("an edited bundled kind is admitted");
    insert("mine", "custom_image", "user", spec.clone(), 1, None)
        .await
        .expect("a person's kind without a base is admitted");
    let edited: Vec<(String, bool)> =
        sqlx::query_as("SELECT slug, edited FROM component_kind ORDER BY slug")
            .fetch_all(pool)
            .await
            .expect("read edited");
    assert_eq!(
        edited,
        [
            ("mine".to_owned(), false),
            ("postgres".to_owned(), false),
            ("redis".to_owned(), true),
        ],
        "edited reads spec <> base, and false without a base"
    );

    for (slug, component_type, origin, spec, spec_format, base, constraint, what) in [
        (
            "a",
            "spreadsheet",
            "user",
            spec.clone(),
            1,
            None,
            "chk_component_kind_type",
            "an unknown component_type",
        ),
        (
            "b",
            "database",
            "user",
            spec.clone(),
            1,
            Some(spec.clone()),
            "chk_component_kind_base",
            "a user row with a base",
        ),
        (
            "c",
            "database",
            "bundled",
            spec.clone(),
            1,
            None,
            "chk_component_kind_base",
            "a bundled row without a base",
        ),
        (
            "d",
            "database",
            "user",
            json!(["not", "an", "object"]),
            1,
            None,
            "chk_component_kind_spec",
            "a spec that is not an object",
        ),
        (
            "e",
            "database",
            "user",
            spec.clone(),
            0,
            None,
            "chk_component_kind_format",
            "spec_format 0",
        ),
        (
            "Not-A-Slug",
            "database",
            "user",
            spec.clone(),
            1,
            None,
            "chk_component_kind_slug",
            "a slug outside the pattern",
        ),
        (
            "bad-origin",
            "database",
            "imported",
            spec.clone(),
            1,
            None,
            "chk_component_kind_origin",
            "an unknown origin",
        ),
    ] {
        let err = insert(slug, component_type, origin, spec, spec_format, base)
            .await
            .expect_err(what);
        let code = err
            .as_database_error()
            .and_then(|e| e.code())
            .map(|code| code.into_owned());
        assert_eq!(
            code.as_deref(),
            Some("23514"),
            "{what} is a CHECK violation"
        );
        assert_refused_by(err, constraint, what);
    }
    let err = insert("postgres", "database", "user", spec.clone(), 1, None)
        .await
        .expect_err("a taken slug");
    let code = err
        .as_database_error()
        .and_then(|e| e.code())
        .map(|code| code.into_owned());
    assert_eq!(
        code.as_deref(),
        Some("23505"),
        "a taken slug is a unique violation"
    );

    let state = async |singleton: bool, revision: i32, source: &str| {
        sqlx::query(
            "INSERT INTO component_catalogue (singleton, revision, source, updated_at) \
             VALUES ($1, $2, $3, now())",
        )
        .bind(singleton)
        .bind(revision)
        .bind(source)
        .execute(pool)
        .await
    };
    state(true, 1, "bundled")
        .await
        .expect("the one catalogue row is admitted");
    let url: Option<String> = sqlx::query_scalar("SELECT url FROM component_catalogue")
        .fetch_one(pool)
        .await
        .expect("read the url");
    assert_eq!(url, None, "the URL starts unset");
    for (singleton, revision, source, code, what) in [
        (true, 2, "published", "23505", "a second catalogue row"),
        (
            false,
            2,
            "published",
            "23514",
            "a row that is not the singleton",
        ),
        (true, -1, "bundled", "23514", "a negative revision"),
        (true, 1, "mirror", "23514", "an unknown source"),
    ] {
        let err = state(singleton, revision, source).await.expect_err(what);
        let got = err
            .as_database_error()
            .and_then(|e| e.code())
            .map(|code| code.into_owned());
        assert_eq!(got.as_deref(), Some(code), "{what} is refused with {code}");
    }

    db.drop_db().await;
}

/// MOD-117 M2 (plan D4): `0055_workspace_components.sql` over a v54 schema. A workspace's
/// component, a project-only one and an own and a none use are admitted; each rule refuses the
/// row that breaks it (`23514` for a CHECK, `23503` for a foreign key); a kind in use cannot be
/// deleted (`23001`, `ON DELETE RESTRICT` on Postgres 18); an unlink, a project delete and a
/// workspace delete drop the rows they strand.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one row per rule")]
async fn migration_0055_creates_workspace_components() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(54, &db.pool)
        .await
        .expect("apply 0001 through 0054");
    let pool = &db.pool;
    MIGRATOR.run_to(55, pool).await.expect("apply 0055");

    let user = insert_user(pool, "mod117").await;
    let platform = insert_workspace(pool, user, "platform").await;
    let graphics = insert_workspace(pool, user, "graphics").await;
    let htui = insert_project(pool, user, "htui").await;
    let agy = insert_project(pool, user, "agy").await;
    let vulkan = insert_project(pool, user, "vulkan").await;
    link_project(pool, platform, htui).await;
    link_project(pool, platform, agy).await;
    link_project(pool, graphics, vulkan).await;
    let kind = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO component_kind (id, slug, component_type, origin, spec, spec_format) \
         VALUES ($1, 'mine', 'database', 'user', '{\"name\": \"Mine\"}', 1)",
    )
    .bind(kind)
    .execute(pool)
    .await
    .expect("insert a kind");

    let code_of = |err: &sqlx::Error| {
        err.as_database_error()
            .and_then(|e| e.code())
            .map(|code| code.into_owned())
    };
    let component = async |workspace: uuid::Uuid,
                           project: Option<uuid::Uuid>,
                           name: &str,
                           containers: Vec<&str>,
                           ports: serde_json::Value| {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO component \
                 (id, workspace_id, project_id, name, kind_id, spec, spec_format, version, \
                  containers, ports) \
             VALUES ($1, $2, $3, $4, $5, '{\"name\": \"Mine\"}', 1, '18', $6, $7)",
        )
        .bind(id)
        .bind(workspace)
        .bind(project)
        .bind(name)
        .bind(kind)
        .bind(containers)
        .bind(ports)
        .execute(pool)
        .await
        .map(|_| id)
    };
    let ports = json!([{ "container": "main", "port": "db", "host": 5432 }]);
    let db_row = component(platform, None, "db", vec!["main"], ports.clone())
        .await
        .expect("a workspace's component is admitted");
    component(platform, Some(agy), "only", vec!["main"], ports.clone())
        .await
        .expect("a member project's own component is admitted");
    let bus = component(graphics, None, "bus", vec!["main"], ports.clone())
        .await
        .expect("another workspace's component is admitted");

    let use_row = async |component: uuid::Uuid,
                         workspace: uuid::Uuid,
                         project: uuid::Uuid,
                         mode: &str,
                         ports: Option<serde_json::Value>,
                         instance: Option<&str>| {
        sqlx::query(
            "INSERT INTO component_use \
                 (component_id, workspace_id, project_id, mode, ports, instance) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(component)
        .bind(workspace)
        .bind(project)
        .bind(mode)
        .bind(ports)
        .bind(instance)
        .execute(pool)
        .await
    };
    use_row(
        db_row,
        platform,
        agy,
        "own",
        Some(ports.clone()),
        Some("agy"),
    )
    .await
    .expect("an own use is admitted");
    use_row(db_row, platform, htui, "none", None, None)
        .await
        .expect("a none use is admitted");

    for (name, containers, ports, constraint, what) in [
        (
            "Db",
            vec!["main"],
            ports.clone(),
            "chk_component_name",
            "a name outside the pattern",
        ),
        (
            "empty",
            Vec::new(),
            ports.clone(),
            "chk_component_containers",
            "no container",
        ),
        (
            "object",
            vec!["main"],
            json!({ "host": 5432 }),
            "chk_component_ports",
            "ports that are not an array",
        ),
    ] {
        let err = component(platform, None, name, containers, ports)
            .await
            .expect_err(what);
        assert_eq!(code_of(&err).as_deref(), Some("23514"), "{what}");
        assert_refused_by(err, constraint, what);
    }
    let err = component(platform, Some(vulkan), "stray", vec!["main"], ports.clone())
        .await
        .expect_err("a project outside the workspace");
    assert_eq!(code_of(&err).as_deref(), Some("23503"));
    assert_refused_by(err, "fk_component_member", "a non-member project");
    let err = component(platform, None, "db", vec!["main"], ports.clone())
        .await
        .expect_err("a taken name");
    assert_eq!(code_of(&err).as_deref(), Some("23505"), "a taken name");
    for (bad_version, what) in [
        ("-18", "a version starting with a dash"),
        ("", "no version"),
    ] {
        let err = sqlx::query(
            "INSERT INTO component \
                 (id, workspace_id, name, kind_id, spec, spec_format, version, containers, ports) \
             VALUES ($1, $2, 'v', $3, '{}', 1, $4, '{main}', '[]')",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(platform)
        .bind(kind)
        .bind(bad_version)
        .execute(pool)
        .await
        .expect_err(what);
        assert_eq!(code_of(&err).as_deref(), Some("23514"), "{what}");
        assert_refused_by(err, "chk_component_version", what);
    }
    for (spec, format, constraint, what) in [
        (
            json!(["no"]),
            1_i16,
            "chk_component_spec",
            "a spec that is not an object",
        ),
        (json!({}), 0, "chk_component_format", "spec_format 0"),
    ] {
        let err = sqlx::query(
            "INSERT INTO component \
                 (id, workspace_id, name, kind_id, spec, spec_format, version, containers, ports) \
             VALUES ($1, $2, 's', $3, $4, $5, '18', '{main}', '[]')",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(platform)
        .bind(kind)
        .bind(spec)
        .bind(format)
        .execute(pool)
        .await
        .expect_err(what);
        assert_eq!(code_of(&err).as_deref(), Some("23514"), "{what}");
        assert_refused_by(err, constraint, what);
    }

    for (mode, ports, instance, constraint, what) in [
        (
            "own",
            None,
            Some("htui"),
            "chk_component_use_ports",
            "own without ports",
        ),
        (
            "none",
            Some(ports.clone()),
            None,
            "chk_component_use_ports",
            "none with ports",
        ),
        (
            "own",
            Some(ports.clone()),
            None,
            "chk_component_use_instance",
            "own without an instance",
        ),
        (
            "none",
            None,
            Some("htui"),
            "chk_component_use_instance",
            "none with an instance",
        ),
        (
            "own",
            Some(ports.clone()),
            Some("Htui"),
            "chk_component_use_instance_word",
            "an instance outside the pattern",
        ),
        (
            "own",
            Some(ports.clone()),
            Some("abcdefghijklmnopq"),
            "chk_component_use_instance_word",
            "an instance of 17 characters",
        ),
        (
            "shared",
            None,
            None,
            "chk_component_use_mode",
            "an unknown mode",
        ),
    ] {
        sqlx::query("DELETE FROM component_use WHERE component_id = $1 AND project_id = $2")
            .bind(db_row)
            .bind(htui)
            .execute(pool)
            .await
            .expect("clear htui's use");
        let err = use_row(db_row, platform, htui, mode, ports, instance)
            .await
            .expect_err(what);
        assert_eq!(code_of(&err).as_deref(), Some("23514"), "{what}");
        assert_refused_by(err, constraint, what);
    }
    let err = use_row(bus, platform, htui, "none", None, None)
        .await
        .expect_err("a use whose workspace differs from its component's");
    assert_eq!(code_of(&err).as_deref(), Some("23503"));
    assert_refused_by(
        err,
        "fk_component_use_component",
        "a use whose workspace differs from its component's",
    );
    let err = use_row(db_row, platform, vulkan, "none", None, None)
        .await
        .expect_err("a use by a non-member project");
    assert_eq!(code_of(&err).as_deref(), Some("23503"));
    assert_refused_by(err, "fk_component_use_member", "a non-member project's use");
    use_row(db_row, platform, htui, "none", None, None)
        .await
        .expect("htui's use again");

    let err = sqlx::query("DELETE FROM component_kind WHERE id = $1")
        .bind(kind)
        .execute(pool)
        .await
        .expect_err("a kind in use");
    assert_eq!(
        code_of(&err).as_deref(),
        Some("23001"),
        "ON DELETE RESTRICT on Postgres 18"
    );

    sqlx::query("DELETE FROM workspace_project WHERE workspace_id = $1 AND project_id = $2")
        .bind(platform)
        .bind(agy)
        .execute(pool)
        .await
        .expect("unlink agy");
    let left: Vec<String> = sqlx::query_scalar("SELECT name FROM component ORDER BY name")
        .fetch_all(pool)
        .await
        .expect("read the names");
    assert_eq!(
        left,
        ["bus", "db"],
        "the unlink dropped agy's own component"
    );
    let users: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT project_id FROM component_use")
        .fetch_all(pool)
        .await
        .expect("read the uses");
    assert_eq!(users, [htui], "the unlink dropped agy's use, htui's stays");

    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(htui)
        .execute(pool)
        .await
        .expect("delete htui");
    assert_eq!(
        common::count(pool, "component_use").await,
        0,
        "a project delete drops its uses"
    );
    sqlx::query("DELETE FROM workspace WHERE id = $1")
        .bind(platform)
        .execute(pool)
        .await
        .expect("delete platform");
    let left: Vec<String> = sqlx::query_scalar("SELECT name FROM component ORDER BY name")
        .fetch_all(pool)
        .await
        .expect("read the names");
    assert_eq!(left, ["bus"], "a workspace delete drops its components");
    sqlx::query("DELETE FROM component WHERE id = $1")
        .bind(bus)
        .execute(pool)
        .await
        .expect("remove the last component");
    sqlx::query("DELETE FROM component_kind WHERE id = $1")
        .bind(kind)
        .execute(pool)
        .await
        .expect("a kind no component holds is deleted");

    db.drop_db().await;
}

/// MOD-128 M1 (plan D13): `0056_bundle.sql` over a v55 schema. The three tables and their
/// columns; an entry, a linked part and entry and part switches are admitted; each named
/// constraint refuses the row that breaks it; `NULLS NOT DISTINCT` refuses a second entry switch
/// of a project; an owned row cannot be deleted (`23001`, `ON DELETE RESTRICT` on Postgres 18);
/// a project delete drops its switches.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one row per rule")]
async fn migration_0056_creates_the_bundle_tables() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(55, &db.pool)
        .await
        .expect("apply 0001 through 0055");
    let pool = &db.pool;
    MIGRATOR.run_to(56, pool).await.expect("apply 0056");

    for (table, expected) in [
        (
            "bundle_entry",
            vec!["key", "revision", "created_at", "updated_at"],
        ),
        ("bundle_part", vec!["entry", "part", "mcp_server_id"]),
        (
            "bundle_switch",
            vec!["project_id", "entry", "part", "enabled", "updated_at"],
        ),
    ] {
        let columns: Vec<String> = sqlx::query_scalar(
            "SELECT column_name::text FROM information_schema.columns \
             WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position",
        )
        .bind(table)
        .fetch_all(pool)
        .await
        .expect("read the columns");
        assert_eq!(columns, expected, "{table}'s columns");
    }

    let user = insert_user(pool, "mod128").await;
    let htui = insert_project(pool, user, "htui").await;
    let agy = insert_project(pool, user, "agy").await;
    let server = async |name: &str| {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO mcp_server (id, name, transport, command, created_by) \
             VALUES ($1, $2, 'stdio', 'reader', $3)",
        )
        .bind(id)
        .bind(name)
        .bind(user)
        .execute(pool)
        .await
        .expect("insert an mcp_server");
        id
    };
    let owned = server("reader-mcp").await;
    let spare = server("spare-mcp").await;

    let entry = async |key: &str, revision: i32| {
        sqlx::query("INSERT INTO bundle_entry (key, revision) VALUES ($1, $2)")
            .bind(key)
            .bind(revision)
            .execute(pool)
            .await
    };
    let part = async |entry: &str, part: &str, server: uuid::Uuid| {
        sqlx::query("INSERT INTO bundle_part (entry, part, mcp_server_id) VALUES ($1, $2, $3)")
            .bind(entry)
            .bind(part)
            .bind(server)
            .execute(pool)
            .await
    };
    let switch = async |project: uuid::Uuid, entry: &str, part: Option<&str>, enabled: bool| {
        sqlx::query(
            "INSERT INTO bundle_switch (project_id, entry, part, enabled) VALUES ($1, $2, $3, $4)",
        )
        .bind(project)
        .bind(entry)
        .bind(part)
        .bind(enabled)
        .execute(pool)
        .await
    };

    entry("reader", 1).await.expect("an entry is admitted");
    entry("other", 0).await.expect("revision 0 is admitted");
    for (key, revision, constraint, what) in [
        ("Reader", 1, "chk_bundle_entry_key", "an upper-case key"),
        (
            "1reader",
            1,
            "chk_bundle_entry_key",
            "a key starting with a digit",
        ),
        (
            "a-key-of-thirty-three-bytes-long1",
            1,
            "chk_bundle_entry_key",
            "a key of 33 bytes",
        ),
        (
            "negative",
            -1,
            "chk_bundle_entry_revision",
            "a negative revision",
        ),
    ] {
        let err = entry(key, revision)
            .await
            .expect_err("the row breaks a rule");
        assert_refused_by(err, constraint, what);
    }

    part("reader", "mcp", owned)
        .await
        .expect("a linked part is admitted");
    let err = part("reader", "Mcp", spare)
        .await
        .expect_err("an upper-case part key");
    assert_refused_by(err, "chk_bundle_part_key", "an upper-case part key");
    let err = part("other", "mcp", owned)
        .await
        .expect_err("a row with two owners");
    assert_refused_by(err, "uq_bundle_part_server", "a second owner of one row");
    let err = part("other", "mcp", uuid::Uuid::now_v7())
        .await
        .expect_err("an unknown row");
    assert_refused_by(err, "fk_bundle_part_server", "a link to no row");

    switch(htui, "reader", None, false)
        .await
        .expect("an entry switch is admitted");
    switch(htui, "reader", Some("mcp"), false)
        .await
        .expect("a switch of a linked part is admitted");
    switch(agy, "reader", None, true)
        .await
        .expect("another project's entry switch is admitted");
    let err = switch(htui, "reader", None, true)
        .await
        .expect_err("a second entry switch");
    assert_refused_by(
        err,
        "uq_bundle_switch",
        "a second entry switch of one project (NULLS NOT DISTINCT)",
    );
    let err = switch(htui, "reader", Some("daemon"), true)
        .await
        .expect_err("an unlinked part");
    assert_refused_by(err, "fk_bundle_switch_part", "a switch of an unlinked part");

    let code_of = |err: &sqlx::Error| {
        err.as_database_error()
            .and_then(|e| e.code())
            .map(|code| code.into_owned())
    };
    let err = sqlx::query("DELETE FROM mcp_server WHERE id = $1")
        .bind(owned)
        .execute(pool)
        .await
        .expect_err("an owned row is held");
    assert_eq!(
        code_of(&err).as_deref(),
        Some("23001"),
        "ON DELETE RESTRICT on Postgres 18"
    );
    assert_refused_by(err, "fk_bundle_part_server", "deleting an owned row");

    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(htui)
        .execute(pool)
        .await
        .expect("delete htui");
    let left: Vec<(uuid::Uuid, Option<String>)> =
        sqlx::query_as("SELECT project_id, part FROM bundle_switch")
            .fetch_all(pool)
            .await
            .expect("read the switches");
    assert_eq!(left, [(agy, None)], "a project delete drops its switches");

    sqlx::query("DELETE FROM bundle_entry WHERE key = 'reader'")
        .execute(pool)
        .await
        .expect("an entry delete cascades its parts and switches");
    assert_eq!(common::count(pool, "bundle_part").await, 0, "its parts go");
    assert_eq!(
        common::count(pool, "bundle_switch").await,
        0,
        "its switches go"
    );
    sqlx::query("DELETE FROM mcp_server WHERE id = $1")
        .bind(owned)
        .execute(pool)
        .await
        .expect("an unlinked row deletes");

    db.drop_db().await;
}

/// MOD-154 D1: `0059_status_requests.sql` over a v58 schema holding an item, run, step, and
/// item_draft. Verifies CHECK constraints, nullable `step_id`, `item_draft_number_seq` untouched,
/// indexes, cascades (`step_id`, `run_id`, `item_id`), and `COMMENT ON` metadata.
#[tokio::test]
async fn migration_0059_creates_status_request() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(58, &db.pool)
        .await
        .expect("apply 0001 through 0058");
    let pool = &db.pool;
    let user = insert_user(pool, "mod154").await;
    let pk = plant_project_kind(pool, user, "sr").await;
    let box_id = insert_box(pool, user).await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let run = insert_item_run(
        pool,
        pk.0,
        item,
        "graph",
        "running",
        "2026-11-25T00:00:00Z",
        box_id,
        user,
    )
    .await
    .expect("plant a v58 item run");
    let step = insert_role_step(pool, run, 0, "step", None, None)
        .await
        .expect("plant a v58 step");
    let (_, draft_before) = insert_draft(pool, pk, (run, step), "before", "why")
        .await
        .expect("plant an item_draft");

    MIGRATOR.run_to(59, pool).await.expect("apply 0059");

    let insert_sr = async |step_id: Option<uuid::Uuid>,
                           requested_status: &'static str,
                           resolution: Option<&'static str>,
                           reason: String|
           -> Result<uuid::Uuid, sqlx::Error> {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO status_request (id, item_id, run_id, step_id, requested_status, resolution, reason) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(item)
        .bind(run)
        .bind(step_id)
        .bind(requested_status)
        .bind(resolution)
        .bind(reason)
        .execute(pool)
        .await?;
        Ok(id)
    };

    // Valid inserts: step_id nullable, open/blocked without resolution, closed with/without resolution.
    let sr_null_step = insert_sr(None, "open", None, "reopen".to_owned())
        .await
        .expect("nullable step_id admitted");
    let sr_blocked = insert_sr(Some(step), "blocked", None, "waiting".to_owned())
        .await
        .expect("blocked admitted");
    let sr_closed = insert_sr(Some(step), "closed", Some("done"), "x".repeat(2048))
        .await
        .expect("closed with resolution and 2048B reason admitted");
    let _sr_closed_none = insert_sr(Some(step), "closed", None, "close any".to_owned())
        .await
        .expect("closed without resolution admitted");

    // item_draft_number_seq is NOT consumed by status_request.
    let (_, draft_after) = insert_draft(pool, pk, (run, step), "after", "why")
        .await
        .expect("plant second item_draft");
    assert_eq!(
        draft_after,
        draft_before + 1,
        "status_request must not consume item_draft_number_seq"
    );

    // CHECK constraints on INSERT.
    for (req_status, res, reason, constraint, what) in [
        (
            "invalid",
            None,
            "why".to_owned(),
            "chk_status_request_requested_status",
            "unknown requested_status",
        ),
        (
            "open",
            Some("done"),
            "why".to_owned(),
            "chk_status_request_resolution",
            "resolution on open",
        ),
        (
            "blocked",
            Some("rejected"),
            "why".to_owned(),
            "chk_status_request_resolution",
            "resolution on blocked",
        ),
        (
            "closed",
            Some("bogus"),
            "why".to_owned(),
            "chk_status_request_resolution",
            "unknown resolution on closed",
        ),
        (
            "open",
            None,
            "   ".to_owned(),
            "chk_status_request_reason",
            "blank reason",
        ),
        (
            "open",
            None,
            "x".repeat(2049),
            "chk_status_request_reason",
            "reason over 2048 bytes",
        ),
    ] {
        let err = insert_sr(Some(step), req_status, res, reason)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }

    // CHECK constraints on decision columns.
    for (sql, id, extra, constraint, what) in [
        (
            "UPDATE status_request SET status = 'maybe', decided_by = $2, \
             decided_at = clock_timestamp() WHERE id = $1",
            sr_blocked,
            Some(user),
            "chk_status_request_status",
            "unknown status",
        ),
        (
            "UPDATE status_request SET status = 'accepted' WHERE id = $1 AND $2::uuid IS NULL",
            sr_blocked,
            None,
            "chk_status_request_decided",
            "decided without decided_by/decided_at",
        ),
        (
            "UPDATE status_request SET decided_by = $2 WHERE id = $1",
            sr_blocked,
            Some(user),
            "chk_status_request_decided",
            "pending with decided_by",
        ),
        (
            "UPDATE status_request SET status = 'accepted', decided_by = $2, \
             decided_at = clock_timestamp(), decision_reason = 'why' WHERE id = $1",
            sr_blocked,
            Some(user),
            "chk_status_request_decision_reason",
            "accepted with decision_reason",
        ),
        (
            "UPDATE status_request SET status = 'rejected', decided_by = $2, \
             decided_at = clock_timestamp(), decision_reason = repeat('x', 1025) WHERE id = $1",
            sr_blocked,
            Some(user),
            "chk_status_request_decision_reason",
            "decision_reason over 1024 bytes",
        ),
    ] {
        let err = sqlx::query(sql)
            .bind(id)
            .bind(extra)
            .execute(pool)
            .await
            .expect_err(what);
        assert_refused_by(err, constraint, what);
    }

    // Valid rejection at 1024 bytes.
    sqlx::query(
        "UPDATE status_request SET status = 'rejected', decided_by = $2, \
         decided_at = clock_timestamp(), decision_reason = repeat('x', 1024) WHERE id = $1",
    )
    .bind(sr_closed)
    .bind(user)
    .execute(pool)
    .await
    .expect("rejection with 1024B decision_reason admitted");

    // Indexes exist.
    let indexes: BTreeSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT indexname::text FROM pg_indexes WHERE schemaname = 'public' AND tablename = 'status_request'",
    )
    .fetch_all(pool)
    .await
    .expect("read pg_indexes")
    .into_iter()
    .collect();
    for idx in [
        "idx_status_request_item",
        "idx_status_request_item_pending",
        "idx_status_request_run",
        "idx_status_request_step",
    ] {
        assert!(indexes.contains(idx), "missing index {idx}: {indexes:?}");
    }

    // Comments: Not mirrored and every column commented.
    let on_table: Option<String> =
        sqlx::query_scalar("SELECT obj_description('status_request'::regclass, 'pg_class')")
            .fetch_one(pool)
            .await
            .expect("table comment");
    assert!(
        on_table
            .as_deref()
            .is_some_and(|text| text.ends_with("Not mirrored.")),
        "status_request table comment ends with Not mirrored., got {on_table:?}"
    );
    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_attribute a \
          WHERE a.attrelid = 'status_request'::regclass AND a.attnum > 0 AND NOT a.attisdropped \
            AND coalesce(col_description(a.attrelid, a.attnum), '') NOT LIKE 'MOD-154 D1: %' \
          ORDER BY a.attnum",
    )
    .fetch_all(pool)
    .await
    .expect("column comments");
    assert!(
        uncommented.is_empty(),
        "every column of status_request has a comment starting `MOD-154 D1: `, missing: {uncommented:?}"
    );

    // Cascades: deleting step drops step's rows, leaving sr_null_step; deleting item drops sr_null_step.
    sqlx::query("DELETE FROM run_step WHERE id = $1")
        .bind(step)
        .execute(pool)
        .await
        .expect("delete step");
    let remaining: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM status_request ORDER BY created_at, id")
            .fetch_all(pool)
            .await
            .expect("remaining");
    assert_eq!(remaining, vec![sr_null_step]);

    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(item)
        .execute(pool)
        .await
        .expect("delete item");
    assert_eq!(common::count(pool, "status_request").await, 0);

    db.drop_db().await;
}

/// A UTC instant from its RFC 3339 text.
fn at(text: &str) -> chrono::DateTime<chrono::Utc> {
    text.parse().expect("an RFC 3339 instant")
}

/// Plants a repo raw through the columns a v59 table has, with its id and `created_at` given so
/// the primary backfill's `(created_at, id)` order can be staged.
async fn plant_repo(
    pool: &sqlx::PgPool,
    (id, project): (uuid::Uuid, uuid::Uuid),
    name: &str,
    is_primary: bool,
    created_at: chrono::DateTime<chrono::Utc>,
) {
    sqlx::query(
        "INSERT INTO repo (id, project_id, name, is_primary, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5)",
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(is_primary)
    .bind(created_at)
    .execute(pool)
    .await
    .unwrap_or_else(|err| panic!("plant repo `{name}`: {err}"));
}

/// The `(name, needs_repo)` of every phase of `graph`, in position order.
async fn needs_repo_of(pool: &sqlx::PgPool, graph: uuid::Uuid) -> Vec<(String, bool)> {
    sqlx::query_as(
        "SELECT name, needs_repo FROM step_graph_phase WHERE graph_id = $1 ORDER BY position",
    )
    .bind(graph)
    .fetch_all(pool)
    .await
    .expect("read needs_repo")
}

/// MOD-145 P1 / MOD-106: `0060_repo_kinds.sql` over a populated v59 schema. A project with live
/// repos and no primary gets its oldest `(created_at, id)` promoted; one with a primary keeps its
/// rows byte for byte (`updated_at` included); every existing repo is a live `git` repo. The
/// `needs_repo` backfill marks `reproduce`, `implement`, `fix` and `review` of a software
/// project's own graph and nothing in a `docs` project's graph, a workspace-owned graph or a
/// scope row's graph (P9).
#[tokio::test]
async fn migration_0060_backfills_the_primary_and_needs_repo() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(59, &db.pool)
        .await
        .expect("apply 0001 through 0059");
    let pool = &db.pool;
    let user = insert_user(pool, "mod145").await;

    let unled = insert_project(pool, user, "unled").await;
    let led = insert_project(pool, user, "led").await;
    let bare = insert_project(pool, user, "bare").await;
    let late = uuid::Uuid::from_u128(0x10);
    let tied_low = uuid::Uuid::from_u128(0x20);
    let tied_high = uuid::Uuid::from_u128(0x30);
    let led_old = uuid::Uuid::from_u128(0x40);
    let led_new = uuid::Uuid::from_u128(0x50);
    plant_repo(
        pool,
        (late, unled),
        "late",
        false,
        at("2026-01-01T00:00:00Z"),
    )
    .await;
    plant_repo(
        pool,
        (tied_high, unled),
        "tied-high",
        false,
        at("2025-12-31T00:00:00Z"),
    )
    .await;
    plant_repo(
        pool,
        (tied_low, unled),
        "tied-low",
        false,
        at("2025-12-31T00:00:00Z"),
    )
    .await;
    plant_repo(
        pool,
        (led_old, led),
        "old",
        false,
        at("2025-01-01T00:00:00Z"),
    )
    .await;
    plant_repo(
        pool,
        (led_new, led),
        "new",
        true,
        at("2026-01-01T00:00:00Z"),
    )
    .await;
    let led_before: Vec<(uuid::Uuid, bool, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT id, is_primary, updated_at FROM repo WHERE project_id = $1 ORDER BY id",
    )
    .bind(led)
    .fetch_all(pool)
    .await
    .expect("read the led project's repos");

    let phases = ["implement", "review", "reproduce", "fix", "plan"];
    let software = insert_project(pool, user, "soft").await;
    let docs = insert_project(pool, user, "docs").await;
    sqlx::query("UPDATE project SET type = 'docs' WHERE id = $1")
        .bind(docs)
        .execute(pool)
        .await
        .expect("type the docs project");
    let workspace = insert_workspace(pool, user, "ws").await;
    let scope = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project (id, slug, name, created_by, type, owner_workspace_id) \
         VALUES ($1, '@ws', '@ws', $2, 'workspace', $3)",
    )
    .bind(scope)
    .bind(user)
    .bind(workspace)
    .execute(pool)
    .await
    .expect("plant the workspace's scope row");
    let software_graph = insert_graph(pool, software, "flow").await;
    let docs_graph = insert_graph(pool, docs, "flow").await;
    let scope_graph = insert_graph(pool, scope, "flow").await;
    let workspace_graph = try_scoped_graph(pool, None, Some(workspace), "flow", false)
        .await
        .expect("plant a workspace-owned graph");
    for graph in [software_graph, docs_graph, scope_graph, workspace_graph] {
        for (position, name) in (0..).zip(phases) {
            insert_phase(pool, graph, position, name, 1, 0).await;
        }
    }

    MIGRATOR.run_to(60, pool).await.expect("apply 0060");

    let primaries: Vec<(uuid::Uuid, bool)> =
        sqlx::query_as("SELECT id, is_primary FROM repo WHERE project_id = $1 ORDER BY id")
            .bind(unled)
            .fetch_all(pool)
            .await
            .expect("read the unled project's repos");
    assert_eq!(
        primaries,
        vec![(late, false), (tied_low, true), (tied_high, false)],
        "the oldest live repo by (created_at, id) becomes primary"
    );
    let led_after: Vec<(uuid::Uuid, bool, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT id, is_primary, updated_at FROM repo WHERE project_id = $1 ORDER BY id",
    )
    .bind(led)
    .fetch_all(pool)
    .await
    .expect("read the led project's repos again");
    assert_eq!(
        led_after, led_before,
        "a project with a primary is untouched"
    );
    let bare_repos: i64 = sqlx::query_scalar("SELECT count(*) FROM repo WHERE project_id = $1")
        .bind(bare)
        .fetch_one(pool)
        .await
        .expect("count the bare project's repos");
    assert_eq!(bare_repos, 0, "a project with no repos gains none");
    let kinds: Vec<(
        String,
        Option<String>,
        Option<chrono::DateTime<chrono::Utc>>,
    )> = sqlx::query_as("SELECT DISTINCT vcs, default_branch, archived_at FROM repo")
        .fetch_all(pool)
        .await
        .expect("read the repo kinds");
    assert_eq!(
        kinds,
        vec![("git".to_owned(), Some("main".to_owned()), None)],
        "every existing repo is a live git repo on its branch"
    );

    let marked = |names: &[&str]| -> Vec<(String, bool)> {
        phases
            .iter()
            .map(|name| ((*name).to_owned(), names.contains(name)))
            .collect()
    };
    assert_eq!(
        needs_repo_of(pool, software_graph).await,
        marked(&["implement", "review", "reproduce", "fix"]),
        "a software project's own graph needs a repo in its four repo phases"
    );
    for (graph, what) in [
        (docs_graph, "a docs project's graph"),
        (scope_graph, "a scope row's graph"),
        (workspace_graph, "a workspace-owned graph"),
    ] {
        assert_eq!(
            needs_repo_of(pool, graph).await,
            marked(&[]),
            "{what} is left alone"
        );
    }

    db.drop_db().await;
}

/// MOD-145 P1 / MOD-106: the rules `0060_repo_kinds.sql` adds, on a v60 schema. A second live
/// primary is refused at once (`uq_repo_primary`); a transaction that leaves live repos and no
/// primary is refused at `COMMIT` (`trg_repo_one_primary`, deferred), so a demote then promote and
/// an archive then promote commit; an archived row is never primary; the last live repo archives;
/// a folder carries no branch, no remote and no integrate other than `local`; an unknown kind is
/// refused; a name is unique among live repos only; `files_changed` is never negative; and a
/// project delete takes its repos with the trigger quiet.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one block per rule")]
async fn migration_0060_holds_one_live_primary_and_the_repo_kinds() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(60, &db.pool)
        .await
        .expect("apply 0001 through 0060");
    let pool = &db.pool;
    let user = insert_user(pool, "mod145").await;
    let project = insert_project(pool, user, "kinds").await;
    let insert = async |name: &str, is_primary: bool| -> Result<uuid::Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO repo (project_id, name, is_primary) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(project)
        .bind(name)
        .bind(is_primary)
        .fetch_one(pool)
        .await
    };
    let refused = |err: &sqlx::Error, code: &str, constraint: &str, what: &str| {
        assert_eq!(
            refusal_of(err),
            (code.to_owned(), constraint.to_owned()),
            "{what}"
        );
    };

    let columns: Vec<(String, String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text, is_nullable::text, \
                column_default::text \
           FROM information_schema.columns \
          WHERE table_schema = 'public' \
            AND (table_name, column_name) IN (('repo', 'vcs'), ('repo', 'default_branch'), \
                 ('repo', 'archived_at'), ('step_graph_phase', 'needs_repo'), \
                 ('run_step_tree', 'files_changed')) \
          ORDER BY 1, 2",
    )
    .fetch_all(pool)
    .await
    .expect("read the 0060 columns");
    let column = |table: &str, name: &str, kind: &str, nullable: &str, default: Option<&str>| {
        (
            table.to_owned(),
            name.to_owned(),
            kind.to_owned(),
            nullable.to_owned(),
            default.map(str::to_owned),
        )
    };
    assert_eq!(
        columns,
        vec![
            column(
                "repo",
                "archived_at",
                "timestamp with time zone",
                "YES",
                None
            ),
            column(
                "repo",
                "default_branch",
                "text",
                "YES",
                Some("'main'::text")
            ),
            column("repo", "vcs", "text", "NO", Some("'git'::text")),
            column("run_step_tree", "files_changed", "integer", "YES", None),
            column(
                "step_graph_phase",
                "needs_repo",
                "boolean",
                "NO",
                Some("false")
            ),
        ],
        "the columns are as P1 writes them"
    );
    let old_key: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint WHERE conname = 'repo_project_id_name_key'",
    )
    .fetch_one(pool)
    .await
    .expect("look for the old name key");
    assert_eq!(old_key, 0, "repo_project_id_name_key is dropped");
    let live_name: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' \
            AND indexname = 'uq_repo_live_name'",
    )
    .fetch_one(pool)
    .await
    .expect("read uq_repo_live_name");
    assert_eq!(
        live_name,
        "CREATE UNIQUE INDEX uq_repo_live_name ON public.repo USING btree (project_id, name) \
         WHERE (archived_at IS NULL)"
    );
    let deferral: (bool, bool) = sqlx::query_as(
        "SELECT tgdeferrable, tginitdeferred FROM pg_trigger \
          WHERE tgname = 'trg_repo_one_primary' AND tgrelid = 'repo'::regclass",
    )
    .fetch_one(pool)
    .await
    .expect("read trg_repo_one_primary");
    assert_eq!(deferral, (true, true), "the trigger waits for COMMIT");

    let first = insert("first", true).await.expect("a first, primary repo");
    let second = insert("second", false).await.expect("a second, live repo");
    let err = insert("third", true)
        .await
        .expect_err("a second live primary is refused");
    refused(&err, "23505", "uq_repo_primary", "a second live primary");

    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("UPDATE repo SET is_primary = false WHERE id = $1")
        .bind(first)
        .execute(&mut *tx)
        .await
        .expect("the demote alone passes: the trigger is deferred");
    let err = tx
        .commit()
        .await
        .expect_err("two live repos and no primary are refused at COMMIT");
    refused(
        &err,
        "23514",
        "trg_repo_one_primary",
        "a commit that leaves no primary",
    );
    assert_eq!(
        err.as_database_error().map(|db| db.message().to_owned()),
        Some(format!(
            "project {project} has 2 live repos and 0 primaries"
        )),
        "the trigger names the project and its counts"
    );
    let primary: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM repo WHERE project_id = $1 AND is_primary")
            .bind(project)
            .fetch_one(pool)
            .await
            .expect("read the primary");
    assert_eq!(primary, first, "the refused commit changed nothing");

    let mut tx = pool.begin().await.expect("begin");
    for (id, is_primary) in [(first, false), (second, true)] {
        sqlx::query("UPDATE repo SET is_primary = $2 WHERE id = $1")
            .bind(id)
            .bind(is_primary)
            .execute(&mut *tx)
            .await
            .expect("demote, then promote");
    }
    tx.commit().await.expect("a demote then promote commits");

    let err = sqlx::query("UPDATE repo SET archived_at = now() WHERE id = $1")
        .bind(second)
        .execute(pool)
        .await
        .expect_err("archiving the primary in place is refused");
    refused(
        &err,
        "23514",
        "chk_repo_archived_not_primary",
        "an archived primary",
    );
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("UPDATE repo SET is_primary = false, archived_at = now() WHERE id = $1")
        .bind(second)
        .execute(&mut *tx)
        .await
        .expect("archive the primary");
    sqlx::query("UPDATE repo SET is_primary = true WHERE id = $1")
        .bind(first)
        .execute(&mut *tx)
        .await
        .expect("promote its successor");
    tx.commit().await.expect("an archive then promote commits");

    let again = insert("second", false)
        .await
        .expect("an archived repo's name registers again");
    assert_ne!(again, second, "a new row");
    let err = insert("second", false)
        .await
        .expect_err("a second live repo of a name is refused");
    refused(&err, "23505", "uq_repo_live_name", "a second live name");

    let solo_project = insert_project(pool, user, "solo").await;
    let solo: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO repo (project_id, name, is_primary) VALUES ($1, 'solo', true) RETURNING id",
    )
    .bind(solo_project)
    .fetch_one(pool)
    .await
    .expect("a lone primary");
    sqlx::query("UPDATE repo SET is_primary = false, archived_at = now() WHERE id = $1")
        .bind(solo)
        .execute(pool)
        .await
        .expect("archiving the last live repo leaves the project repo-less");

    let try_repo =
        async |name: &str,
               vcs: &str,
               (branch, remote, integrate): (Option<&str>, Option<&str>, Option<&str>)|
               -> Result<uuid::Uuid, sqlx::Error> {
            sqlx::query_scalar(
                "INSERT INTO repo (project_id, name, vcs, default_branch, remote_url, integrate) \
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
            )
            .bind(project)
            .bind(name)
            .bind(vcs)
            .bind(branch)
            .bind(remote)
            .bind(integrate)
            .fetch_one(pool)
            .await
        };
    for (vcs, fields, constraint, what) in [
        (
            "folder",
            (Some("main"), None, None),
            "chk_repo_git_fields",
            "a folder with a branch",
        ),
        (
            "folder",
            (None, Some("git@example.invalid:f.git"), None),
            "chk_repo_git_fields",
            "a folder with a remote",
        ),
        (
            "folder",
            (None, None, Some("push")),
            "chk_repo_git_fields",
            "a folder that pushes",
        ),
        (
            "folder",
            (None, None, Some("pull_request")),
            "chk_repo_git_fields",
            "a folder that opens pull requests",
        ),
        (
            "git",
            (None, None, None),
            "chk_repo_git_fields",
            "a git repo without a branch",
        ),
        (
            "svn",
            (Some("main"), None, None),
            "chk_repo_vcs",
            "an unknown kind",
        ),
    ] {
        let err = try_repo("refused", vcs, fields).await.expect_err(what);
        refused(&err, "23514", constraint, what);
    }
    let folder = try_repo("notes", "folder", (None, None, Some("local")))
        .await
        .expect("a folder that integrates locally");
    try_repo("drafts", "folder", (None, None, None))
        .await
        .expect("a folder on the project's default");

    let box_id = insert_box(pool, user).await;
    let run = insert_run(pool, project, "graph", "done", box_id, user).await;
    let step = insert_role_step(pool, run, 0, "step", None, None)
        .await
        .expect("plant a step");
    let tree = async |files_changed: Option<i32>| -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO run_step_tree (run_step_id, repo_id, mode, path, base_ref, \
                                        files_changed) \
             VALUES ($1, $2, 'copy', '/tmp/htui-0060', 'folder:local', $3) \
             ON CONFLICT (run_step_id, repo_id) DO UPDATE SET files_changed = $3",
        )
        .bind(step)
        .bind(folder)
        .bind(files_changed)
        .execute(pool)
        .await
        .map(|_| ())
    };
    let err = tree(Some(-1))
        .await
        .expect_err("a negative count is refused");
    refused(
        &err,
        "23514",
        "chk_run_step_tree_files_changed",
        "files_changed = -1",
    );
    tree(None).await.expect("no count yet");
    tree(Some(0)).await.expect("nothing written back");
    tree(Some(3)).await.expect("three paths written back");

    // run_step_tree's repo key has no cascade (0003), so the run goes first.
    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run and its trees");
    sqlx::query("DELETE FROM project WHERE id = $1")
        .bind(project)
        .execute(pool)
        .await
        .expect("a project delete takes its repos with the trigger quiet");
    assert_eq!(
        common::count(pool, "repo").await,
        1,
        "only the solo project's archived repo is left"
    );

    db.drop_db().await;
}

/// MOD-167 M2 S1: `0061_memory_neighbours.sql` over a v61 schema. One row per (entry, version,
/// collection): a second row of a key is refused and another version or collection is admitted;
/// the collection CHECK is `IndexedCollection::name`'s shape and refuses the legacy
/// `htui_concepts_v2`; `neighbours` must be a JSON array; the entry is a foreign key and its
/// delete takes its checks, while a neighbour's id (inside the array) carries none.
#[tokio::test]
async fn migration_0061_creates_memory_neighbour_check() {
    use serde_json::json;

    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(61, &db.pool)
        .await
        .expect("apply 0001 through 0061");
    let pool = &db.pool;
    let user = insert_user(pool, "mod167").await;
    let project = insert_project(pool, user, "neighbours").await;
    let mut conn = pool.acquire().await.expect("acquire");
    let entry = insert_memory_entry(&mut conn, project, user, "first")
        .await
        .expect("plant an entry");
    let other = insert_memory_entry(&mut conn, project, user, "second")
        .await
        .expect("plant another entry");
    drop(conn);

    let workspace = "htui_ws_0123456789abcdef0123456789abcdef";
    let insert = async |entry: uuid::Uuid,
                        version: i32,
                        collection: &str,
                        neighbours: serde_json::Value|
           -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO memory_neighbour_check (entry_id, version, collection, embedder, \
                                                 neighbours) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(entry)
        .bind(version)
        .bind(collection)
        .bind(json!({"model": "m", "dim": 3}))
        .bind(neighbours)
        .execute(pool)
        .await
        .map(|_| ())
    };
    let refused = |err: &sqlx::Error, code: &str, constraint: &str, what: &str| {
        assert_eq!(
            refusal_of(err),
            (code.to_owned(), constraint.to_owned()),
            "{what}"
        );
    };

    let gone = uuid::Uuid::now_v7();
    insert(
        entry,
        1,
        workspace,
        json!([{"entry": other, "cosine": 0.9}, {"entry": gone, "cosine": 0.5}]),
    )
    .await
    .expect("a workspace collection, with a neighbour no row holds");
    insert(entry, 1, "htui_global", json!([]))
        .await
        .expect("the global collection, nothing near");
    insert(entry, 2, workspace, json!([]))
        .await
        .expect("an older version's row stays beside the newer one's");
    assert_eq!(
        common::count(pool, "memory_neighbour_check").await,
        3,
        "one row per (entry, version, collection)"
    );
    let stamped: bool =
        sqlx::query_scalar("SELECT bool_and(checked_at <= now()) FROM memory_neighbour_check")
            .fetch_one(pool)
            .await
            .expect("read checked_at");
    assert!(stamped, "checked_at defaults to now()");

    let err = insert(entry, 1, workspace, json!([]))
        .await
        .expect_err("a second row of one key is refused");
    refused(
        &err,
        "23505",
        "memory_neighbour_check_pkey",
        "the same (entry, version, collection)",
    );
    for (collection, what) in [
        ("htui_concepts_v2", "the legacy shared collection"),
        (
            "htui_ws_0123456789abcdef0123456789abcde",
            "a short workspace id",
        ),
        (
            "htui_ws_0123456789ABCDEF0123456789ABCDEF",
            "an upper-case workspace id",
        ),
        ("htui_global_", "a suffixed global name"),
        ("", "an empty collection"),
    ] {
        let err = insert(other, 1, collection, json!([]))
            .await
            .expect_err(what);
        refused(&err, "23514", "chk_memory_neighbour_check_collection", what);
    }
    for (neighbours, what) in [
        (json!({"entry": other, "cosine": 0.9}), "an object"),
        (json!("none"), "a string"),
        (json!(3), "a number"),
        (serde_json::Value::Null, "a JSON null"),
    ] {
        let err = insert(other, 1, workspace, neighbours)
            .await
            .expect_err(what);
        refused(&err, "23514", "chk_memory_neighbour_check_neighbours", what);
    }
    let err = insert(uuid::Uuid::now_v7(), 1, workspace, json!([]))
        .await
        .expect_err("a check of an entry no row holds is refused");
    refused(
        &err,
        "23503",
        "fk_memory_neighbour_check_entry",
        "an unknown entry",
    );

    insert(
        other,
        1,
        workspace,
        json!([{"entry": entry, "cosine": 0.9}]),
    )
    .await
    .expect("the other entry's check");
    sqlx::query("DELETE FROM memory_entry WHERE id = $1")
        .bind(entry)
        .execute(pool)
        .await
        .expect("delete the checked entry");
    let left: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT entry_id FROM memory_neighbour_check ORDER BY 1")
            .fetch_all(pool)
            .await
            .expect("read the rows left");
    assert_eq!(
        left,
        vec![other],
        "deleting an entry deletes its checks, and a check naming it as a neighbour stays"
    );

    db.drop_db().await;
}

/// Inserts one run of the 0062 test, straight into `run`, and answers the statement's result so a
/// refusal can be asserted. `graph` carries an empty snapshot (`ck_run_graph_snapshot`); a
/// `coordinator` or `chat` run has none.
async fn try_coordinator_era_run(
    pool: &sqlx::PgPool,
    (project, item): (uuid::Uuid, Option<uuid::Uuid>),
    (kind, status): (&str, &str),
    (box_id, user): (uuid::Uuid, uuid::Uuid),
) -> Result<uuid::Uuid, sqlx::Error> {
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO run (id, project_id, item_id, kind, mode, status, target_box_id, \
                          graph_snapshot, started_by) \
         VALUES ($1, $2, $3, $4, 'manual', $5, $6, \
                 CASE WHEN $4 = 'graph' THEN '{}'::jsonb END, $7)",
    )
    .bind(id)
    .bind(project)
    .bind(item)
    .bind(kind)
    .bind(status)
    .bind(box_id)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(id)
}

/// MOD-136 M1 S2: `0062_coordinator_runs.sql` over a v61 schema. A `coordinator` run is refused
/// before it (`run_kind_check`) and admitted after, with no item (`chk_run_coordinator_itemless`);
/// one project holds one live coordinator turn, at each pair of live statuses
/// (`uq_run_coordinator_live`), while a finished one, a live graph run and a live chat run sit
/// beside it; a kind outside the three is refused.
#[tokio::test]
async fn migration_0062_admits_one_live_coordinator_turn_per_owner() {
    use htui_core::model::RunStatus;

    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(61, &db.pool)
        .await
        .expect("apply 0001 through 0061");
    let pool = &db.pool;
    let user = insert_user(pool, "mod136").await;
    let box_id = insert_box(pool, user).await;
    let who = (box_id, user);
    let project = insert_project(pool, user, "coord").await;
    let (item_project, kind) = plant_project_kind(pool, user, "coord-items").await;
    let item = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO item (id, project_id, kind_id, key_prefix, key_number, title, status, \
         created_by) VALUES ($1, $2, $3, 'RES', 1, 'an item', 'open', $4)",
    )
    .bind(item)
    .bind(item_project)
    .bind(kind)
    .bind(user)
    .execute(pool)
    .await
    .expect("insert an item");

    let err = try_coordinator_era_run(pool, (project, None), ("coordinator", "running"), who)
        .await
        .expect_err("v61 has no coordinator kind");
    assert_eq!(
        refusal_of(&err),
        ("23514".to_owned(), "run_kind_check".to_owned()),
        "a coordinator run before 0062"
    );

    MIGRATOR
        .run_to(62, pool)
        .await
        .expect("apply 0062_coordinator_runs.sql");

    try_coordinator_era_run(pool, (project, None), ("coordinator", "done"), who)
        .await
        .expect("a finished coordinator run, no item");
    let live = try_coordinator_era_run(pool, (project, None), ("coordinator", "running"), who)
        .await
        .expect("a live coordinator run, no item");
    let err = try_coordinator_era_run(
        pool,
        (item_project, Some(item)),
        ("coordinator", "done"),
        who,
    )
    .await
    .expect_err("a coordinator run names no item");
    assert_eq!(
        refusal_of(&err),
        (
            "23514".to_owned(),
            "chk_run_coordinator_itemless".to_owned()
        ),
        "a coordinator run with an item"
    );

    let err = try_coordinator_era_run(pool, (project, None), ("coordinator", "queued"), who)
        .await
        .expect_err("a second live coordinator run is refused");
    assert_eq!(
        refusal_of(&err),
        ("23505".to_owned(), "uq_run_coordinator_live".to_owned()),
        "one live coordinator turn per project"
    );
    try_coordinator_era_run(pool, (project, None), ("coordinator", "failed"), who)
        .await
        .expect("a failed coordinator run beside the live one");
    try_coordinator_era_run(pool, (project, None), ("coordinator", "cancelled"), who)
        .await
        .expect("a cancelled coordinator run beside the live one");
    try_coordinator_era_run(pool, (project, None), ("graph", "running"), who)
        .await
        .expect("a live graph run beside the live coordinator run");
    try_coordinator_era_run(pool, (project, None), ("chat", "running"), who)
        .await
        .expect("a live chat run beside the live coordinator run");
    let err = try_coordinator_era_run(pool, (project, None), ("swarm", "running"), who)
        .await
        .expect_err("a kind outside the three is refused");
    assert_eq!(
        refusal_of(&err),
        ("23514".to_owned(), "run_kind_check".to_owned()),
        "run.kind = 'swarm'"
    );

    // Every pair of live statuses collides, each pair on a project of its own.
    let live_statuses: Vec<&str> = RunStatus::ALL
        .iter()
        .filter(|s| s.is_active())
        .map(|s| s.as_str())
        .collect();
    assert_eq!(
        live_statuses.len(),
        5,
        "queued, running, awaiting_approval, stopped, waiting"
    );
    for (i, first) in live_statuses.iter().enumerate() {
        for (j, second) in live_statuses.iter().enumerate() {
            let pair = insert_project(pool, user, &format!("pair-{i}-{j}")).await;
            try_coordinator_era_run(pool, (pair, None), ("coordinator", first), who)
                .await
                .unwrap_or_else(|err| panic!("a {first} coordinator run: {err}"));
            let err = try_coordinator_era_run(pool, (pair, None), ("coordinator", second), who)
                .await
                .expect_err("a second live coordinator run is refused");
            assert_eq!(
                refusal_of(&err),
                ("23505".to_owned(), "uq_run_coordinator_live".to_owned()),
                "a {second} coordinator run beside a {first} one"
            );
        }
    }

    // Finishing the live turn frees the owner for the next.
    sqlx::query("UPDATE run SET status = 'done', finished_at = now() WHERE id = $1")
        .bind(live)
        .execute(pool)
        .await
        .expect("finish the live turn");
    try_coordinator_era_run(pool, (project, None), ("coordinator", "running"), who)
        .await
        .expect("the next turn once the live one is done");

    db.drop_db().await;
}

/// MOD-136 M1 S2: `uq_run_coordinator_live` indexes exactly the live run statuses,
/// `RunStatus::is_active`, of the `coordinator` kind, one row per project, so the index and the
/// Rust law cannot drift apart (as `uq_run_item_live`'s test pins for graph runs).
#[tokio::test]
async fn uq_run_coordinator_live_matches_run_status_is_active() {
    use htui_core::model::RunStatus;

    let Some(db) = common::fresh_db().await else {
        return;
    };
    let def: String =
        sqlx::query_scalar("SELECT pg_get_indexdef('uq_run_coordinator_live'::regclass)")
            .fetch_one(&db.pool)
            .await
            .expect("read uq_run_coordinator_live");
    assert!(
        def.starts_with(
            "CREATE UNIQUE INDEX uq_run_coordinator_live ON public.run USING btree (project_id)"
        ),
        "one row per project, got {def}"
    );
    let quoted: BTreeSet<&str> = def.split('\'').skip(1).step_by(2).collect();
    let expected: BTreeSet<&str> = RunStatus::ALL
        .iter()
        .filter(|s| s.is_active())
        .map(|s| s.as_str())
        .chain(["coordinator"])
        .collect();
    assert_eq!(
        quoted, expected,
        "the index covers coordinator runs at exactly the live statuses, got {def}"
    );

    db.drop_db().await;
}

/// MOD-136 M1 S6: `activity_event_write` flags a coordinator turn's event as a conversation
/// (`chat`, with no item), as it does a chat's, so the feed replays the step; a graph run's event
/// keeps `chat = false`.
#[tokio::test]
async fn migration_0062_flags_a_coordinator_turns_events_as_a_conversation() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let pool = &db.pool;
    let user = db.store.this_user().as_uuid();
    let box_id = db.store.this_box().as_uuid();
    let who = (box_id, user);
    let (project, _) = plant_project_kind(pool, user, "flags").await;

    let mut seen = Vec::new();
    for kind in ["coordinator", "chat", "graph"] {
        let run = try_coordinator_era_run(pool, (project, None), (kind, "done"), who)
            .await
            .unwrap_or_else(|err| panic!("a finished {kind} run: {err}"));
        sqlx::query(
            "INSERT INTO run_step (run_id, position, phase_name, status) \
             VALUES ($1, 0, 'turn', 'running')",
        )
        .bind(run)
        .execute(pool)
        .await
        .expect("insert a running step");
        sqlx::query("UPDATE run_step SET status = 'failed' WHERE run_id = $1")
            .bind(run)
            .execute(pool)
            .await
            .expect("fail the step");
        let event: (String, bool, Option<uuid::Uuid>, Option<uuid::Uuid>) = sqlx::query_as(
            "SELECT kind, chat, item_id, step_id FROM activity_event WHERE run_id = $1",
        )
        .bind(run)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|err| panic!("read the {kind} run's event: {err}"));
        seen.push((kind, event.0, event.1, event.2, event.3.is_some()));
    }
    assert_eq!(
        seen,
        vec![
            ("coordinator", "step_failed".to_owned(), true, None, true),
            ("chat", "step_failed".to_owned(), true, None, true),
            ("graph", "step_failed".to_owned(), false, None, true),
        ],
        "a coordinator turn's failed step reads as a conversation, as a chat's does"
    );

    db.drop_db().await;
}

/// MOD-136 M2 S1: `0063_coordinator_proposals.sql` over a v62 schema holding a project, a box, a user, three
/// items, a requirement, a live `addresses` citation of the first item, and a coordinator run with its
/// step. `item_draft` and `requirement_draft` take a nullable `for_item_id` that deleting the item
/// cascades; `citation_proposal` admits a `reconfirm` with no draft and an `amend` with one, refuses the
/// shapes `chk_citation_proposal_amend`, `_action`, `_rationale`, `_status` and `_decided` name, takes
/// only a cited `(item, requirement, kind)` (live or tombstoned), and goes with its item, its draft and
/// its run. Every column, index and constraint is commented, and the table says it is not mirrored.
#[tokio::test]
async fn migration_0063_holds_coordinator_proposals() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(62, &db.pool)
        .await
        .expect("apply 0001 through 0062");
    let pool = &db.pool;
    let user = insert_user(pool, "mod136m2").await;
    let box_id = insert_box(pool, user).await;
    let pk = plant_project_kind(pool, user, "proposals").await;
    let item = plant_item(pool, pk, 1, "open", None, user).await;
    let other = plant_item(pool, pk, 2, "open", None, user).await;
    let third = plant_item(pool, pk, 3, "open", None, user).await;
    let area = insert_requirement_area(pool, pk.0, "ENT").await;
    let requirement = try_requirement(
        pool,
        pk.0,
        area,
        "ENT",
        Some(1),
        "R-ENT-1",
        None,
        None,
        user,
    )
    .await
    .expect("plant a requirement");
    for cited in [item, third] {
        sqlx::query(
            "INSERT INTO item_requirement (item_id, requirement_id, kind, requirement_version) \
             VALUES ($1, $2, 'addresses', 1)",
        )
        .bind(cited)
        .bind(requirement)
        .execute(pool)
        .await
        .expect("plant a live citation");
    }
    let run = try_coordinator_era_run(
        pool,
        (pk.0, None),
        ("coordinator", "running"),
        (box_id, user),
    )
    .await
    .expect("plant a coordinator run");
    let step: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO run_step (run_id, position, phase_name, status) \
         VALUES ($1, 0, 'turn', 'running') RETURNING id",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .expect("plant a coordinator step");

    MIGRATOR.run_to(63, pool).await.expect("apply 0063");

    // for_item_id on both draft tables: admitted, null by default, and the item's deletion takes
    // the draft with it.
    let item_draft = async |for_item: Option<uuid::Uuid>| -> Result<uuid::Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO item_draft (id, project_id, kind_id, title, run_id, step_id, for_item_id) \
             VALUES ($1, $2, $3, 'a follow-up', $4, $5, $6) RETURNING id",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(pk.0)
        .bind(pk.1)
        .bind(run)
        .bind(step)
        .bind(for_item)
        .fetch_one(pool)
        .await
    };
    let amend_draft = async |for_item: Option<uuid::Uuid>| -> Result<uuid::Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO requirement_draft (id, op, project_id, target_id, base_version, body, \
                                            why, run_id, step_id, for_item_id) \
             VALUES ($1, 'amend', $2, $3, 1, 'a new body', 'why', $4, $5, $6) RETURNING id",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(pk.0)
        .bind(requirement)
        .bind(run)
        .bind(step)
        .bind(for_item)
        .fetch_one(pool)
        .await
    };
    let untargeted = item_draft(None)
        .await
        .expect("an item draft with no target");
    let (for_other_item, for_other_requirement) = (
        item_draft(Some(other))
            .await
            .expect("an item draft for an item"),
        amend_draft(Some(other))
            .await
            .expect("a requirement draft for an item"),
    );
    let targets: Vec<(Option<uuid::Uuid>, Option<uuid::Uuid>)> = sqlx::query_as(
        "SELECT (SELECT for_item_id FROM item_draft WHERE id = $1), \
                (SELECT for_item_id FROM requirement_draft WHERE id = $2)",
    )
    .bind(untargeted)
    .bind(for_other_requirement)
    .fetch_all(pool)
    .await
    .expect("read the targets");
    assert_eq!(
        targets,
        vec![(None, Some(other))],
        "for_item_id is NULL unless given"
    );
    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(other)
        .execute(pool)
        .await
        .expect("delete the item the drafts are for");
    let left: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM item_draft UNION ALL SELECT id FROM requirement_draft")
            .fetch_all(pool)
            .await
            .expect("read the drafts left");
    assert_eq!(
        left,
        vec![untargeted],
        "deleting the item deletes the item draft and the requirement draft for it ({for_other_item}, \
         {for_other_requirement}), and leaves an untargeted one"
    );

    // citation_proposal: one reconfirm with no draft, then the shapes the CHECKs refuse.
    let proposal = async |item: uuid::Uuid,
                          kind: &str,
                          action: &str,
                          draft: Option<uuid::Uuid>,
                          rationale: &str|
           -> Result<uuid::Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO citation_proposal (id, item_id, requirement_id, kind, version_seen, \
                                            action, requirement_draft_id, rationale, run_id, \
                                            step_id) \
             VALUES ($1, $2, $3, $4, 1, $5, $6, $7, $8, $9) RETURNING id",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(item)
        .bind(requirement)
        .bind(kind)
        .bind(action)
        .bind(draft)
        .bind(rationale)
        .bind(run)
        .bind(step)
        .fetch_one(pool)
        .await
    };
    let reconfirm = proposal(item, "addresses", "reconfirm", None, "still holds")
        .await
        .expect("a reconfirm with no draft is admitted");
    let (status, decided, created): (String, bool, bool) = sqlx::query_as(
        "SELECT status, decided_at IS NOT NULL OR decided_by IS NOT NULL, created_at IS NOT NULL \
           FROM citation_proposal WHERE id = $1",
    )
    .bind(reconfirm)
    .fetch_one(pool)
    .await
    .expect("read the proposal");
    assert_eq!(
        (status.as_str(), decided, created),
        ("pending", false, true),
        "a new proposal is pending, undecided and stamped"
    );

    let own_draft = amend_draft(Some(item))
        .await
        .expect("a requirement draft for the item");
    for (what, result, constraint) in [
        (
            "an amend with no draft",
            proposal(item, "addresses", "amend", None, "why").await,
            "chk_citation_proposal_amend",
        ),
        (
            "a reconfirm with a draft",
            proposal(item, "addresses", "reconfirm", Some(own_draft), "why").await,
            "chk_citation_proposal_amend",
        ),
        (
            "an unknown action",
            proposal(item, "addresses", "ignore", None, "why").await,
            "chk_citation_proposal_action",
        ),
        (
            "a blank rationale",
            proposal(item, "addresses", "reconfirm", None, "   ").await,
            "chk_citation_proposal_rationale",
        ),
        (
            "a rationale over 2 KiB",
            proposal(item, "addresses", "reconfirm", None, &"x".repeat(2049)).await,
            "chk_citation_proposal_rationale",
        ),
    ] {
        let err = result.expect_err(what);
        assert_eq!(
            refusal_of(&err),
            ("23514".to_owned(), constraint.to_owned()),
            "{what}"
        );
    }
    proposal(item, "addresses", "reconfirm", None, &"x".repeat(2048))
        .await
        .expect("a rationale of exactly 2 KiB");
    let err = proposal(item, "reserves", "reconfirm", None, "why")
        .await
        .expect_err("a proposal on a kind the item does not cite");
    assert_eq!(
        refusal_of(&err),
        (
            "23503".to_owned(),
            "fk_citation_proposal_citation".to_owned()
        ),
        "a proposal names a cited (item, requirement, kind)"
    );
    let amend = proposal(item, "addresses", "amend", Some(own_draft), "reword it")
        .await
        .expect("an amend with its requirement draft is admitted");

    // The decision columns: a pending row carries none, a decided one carries both.
    let decide = async |status: &str, by: Option<uuid::Uuid>, at: bool| {
        sqlx::query(
            "UPDATE citation_proposal \
                SET status = $2, decided_by = $3, decided_at = CASE WHEN $4 THEN now() END \
              WHERE id = $1",
        )
        .bind(reconfirm)
        .bind(status)
        .bind(by)
        .bind(at)
        .execute(pool)
        .await
    };
    for (what, result, constraint) in [
        (
            "a pending proposal with a decider",
            decide("pending", Some(user), true).await,
            "chk_citation_proposal_decided",
        ),
        (
            "an accepted proposal with no decider",
            decide("accepted", None, false).await,
            "chk_citation_proposal_decided",
        ),
        (
            "an unknown status",
            decide("withdrawn", Some(user), true).await,
            "chk_citation_proposal_status",
        ),
    ] {
        let err = result.expect_err(what);
        assert_eq!(
            refusal_of(&err),
            ("23514".to_owned(), constraint.to_owned()),
            "{what}"
        );
    }
    decide("accepted", Some(user), true)
        .await
        .expect("an accepted proposal with its decider");
    decide("rejected", Some(user), true)
        .await
        .expect("a rejected proposal with its decider");

    // A tombstoned citation still holds a proposal: the key is the row's, live or not.
    sqlx::query("UPDATE item_requirement SET deleted_at = now() WHERE item_id = $1")
        .bind(item)
        .execute(pool)
        .await
        .expect("tombstone the citation");
    proposal(item, "addresses", "reconfirm", None, "kept on a tombstone")
        .await
        .expect("a proposal on a tombstoned citation");

    // Cascades: the draft takes its amend, the item takes its proposals, the run takes the rest.
    sqlx::query("DELETE FROM requirement_draft WHERE id = $1")
        .bind(own_draft)
        .execute(pool)
        .await
        .expect("delete the amend's draft");
    let amends: i64 = sqlx::query_scalar("SELECT count(*) FROM citation_proposal WHERE id = $1")
        .bind(amend)
        .fetch_one(pool)
        .await
        .expect("count the amend");
    assert_eq!(
        amends, 0,
        "deleting its requirement draft deletes the amend"
    );
    proposal(third, "addresses", "reconfirm", None, "for the third")
        .await
        .expect("a proposal of the third item");
    let by_item = async |item: uuid::Uuid| -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM citation_proposal WHERE item_id = $1")
            .bind(item)
            .fetch_one(pool)
            .await
            .expect("count an item's proposals")
    };
    assert_eq!((by_item(item).await, by_item(third).await), (3, 1));
    sqlx::query("DELETE FROM item WHERE id = $1")
        .bind(third)
        .execute(pool)
        .await
        .expect("delete the third item");
    assert_eq!(
        by_item(third).await,
        0,
        "deleting the item deletes its proposals"
    );
    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(run)
        .execute(pool)
        .await
        .expect("delete the run");
    assert_eq!(
        common::count(pool, "citation_proposal").await,
        0,
        "deleting the run deletes the proposals"
    );

    // Not mirrored; every column, index and constraint says what MOD-136 M2 gave it.
    let on_table: Option<String> =
        sqlx::query_scalar("SELECT obj_description('citation_proposal'::regclass, 'pg_class')")
            .fetch_one(pool)
            .await
            .expect("table comment");
    assert!(
        on_table.as_deref().is_some_and(
            |text| text.starts_with("MOD-136 M2 D6: ") && text.ends_with("Not mirrored.")
        ),
        "the table comment says whose it is and ends with Not mirrored., got {on_table:?}"
    );
    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_attribute a \
          WHERE a.attrelid = 'citation_proposal'::regclass AND a.attnum > 0 \
            AND NOT a.attisdropped \
            AND coalesce(col_description(a.attrelid, a.attnum), '') NOT LIKE 'MOD-136 M2 D6: %' \
          ORDER BY a.attnum",
    )
    .fetch_all(pool)
    .await
    .expect("column comments");
    assert!(
        uncommented.is_empty(),
        "every column of citation_proposal has a comment starting `MOD-136 M2 D6: `, missing: {uncommented:?}"
    );
    let for_item_comments: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT c.relname::text, col_description(a.attrelid, a.attnum) \
           FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
          WHERE a.attname = 'for_item_id' AND c.relname IN ('item_draft', 'requirement_draft') \
          ORDER BY c.relname",
    )
    .fetch_all(pool)
    .await
    .expect("for_item_id comments");
    assert_eq!(
        for_item_comments.len(),
        2,
        "both draft tables have the column"
    );
    for (table, comment) in &for_item_comments {
        assert!(
            comment
                .as_deref()
                .is_some_and(|text| text.starts_with("MOD-136 M2 D5: ")),
            "{table}.for_item_id has a MOD-136 M2 D5 comment, got {comment:?}"
        );
    }
    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM ( \
             SELECT conname::text AS name, obj_description(oid, 'pg_constraint') AS comment \
               FROM pg_constraint WHERE conrelid = 'citation_proposal'::regclass \
                AND (contype = 'c' OR conname LIKE 'fk_citation_proposal_%') \
             UNION ALL \
             SELECT i.indexname::text, obj_description(format('%I.%I', i.schemaname, i.indexname)::regclass, 'pg_class') \
               FROM pg_indexes i WHERE i.tablename IN ('citation_proposal', 'item_draft', 'requirement_draft') \
                AND i.indexname IN ('idx_citation_proposal_item_pending', 'idx_citation_proposal_run', \
                                    'idx_citation_proposal_step', 'idx_citation_proposal_draft', \
                                    'idx_citation_proposal_citation', \
                                    'idx_item_draft_for_item', 'idx_requirement_draft_for_item') \
         ) named WHERE coalesce(comment, '') NOT LIKE 'MOD-136 M2 D_: %' ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .expect("constraint and index comments");
    assert!(
        uncommented.is_empty(),
        "every constraint and index MOD-136 M2 adds is commented, missing: {uncommented:?}"
    );
    let indexes: BTreeSet<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes \
          WHERE tablename IN ('citation_proposal', 'item_draft', 'requirement_draft')",
    )
    .fetch_all(pool)
    .await
    .expect("indexes")
    .into_iter()
    .collect();
    for idx in [
        "idx_citation_proposal_item_pending",
        "idx_citation_proposal_run",
        "idx_citation_proposal_step",
        "idx_citation_proposal_draft",
        "idx_citation_proposal_citation",
        "idx_item_draft_for_item",
        "idx_requirement_draft_for_item",
    ] {
        assert!(indexes.contains(idx), "missing index {idx}: {indexes:?}");
    }
    // Review F1 5: the composite foreign key to the citation is backed by an index on its columns,
    // in the key's order, so a deleted citation (or item, or requirement) finds its proposals.
    let backing: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text \
           FROM pg_index i \
           JOIN pg_class c ON c.oid = i.indexrelid \
           CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(attnum, ord) \
           JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum \
          WHERE c.relname = 'idx_citation_proposal_citation' ORDER BY k.ord",
    )
    .fetch_all(pool)
    .await
    .expect("the columns of the citation foreign key's index");
    assert_eq!(
        backing,
        ["item_id", "requirement_id", "kind"],
        "fk_citation_proposal_citation is backed by an index on its columns"
    );

    db.drop_db().await;
}

/// MOD-136 M3 S1: `0064_coordinator_checklist_turns.sql` over a v63 schema holding a project, a box, a
/// user, a finished graph run and a finished coordinator turn. `run.checklist_of` is absent before it
/// and NULL on every existing row after; a coordinator turn names a run through it, a second turn of
/// the same run (`uq_run_checklist_of`, whatever either's status) and a graph or chat run that names
/// one (`chk_run_checklist_of`) are refused; turns that name none sit side by side; deleting the graph
/// run deletes its turn. The column, the check and the index are commented, and so is the key.
#[tokio::test]
async fn migration_0064_opens_one_checklist_turn_per_graph_run() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(63, &db.pool)
        .await
        .expect("apply 0001 through 0063");
    let pool = &db.pool;
    let user = insert_user(pool, "mod136m3").await;
    let box_id = insert_box(pool, user).await;
    let who = (box_id, user);
    let project = insert_project(pool, user, "checklist").await;
    let graph = try_coordinator_era_run(pool, (project, None), ("graph", "done"), who)
        .await
        .expect("plant a finished graph run");
    try_coordinator_era_run(pool, (project, None), ("coordinator", "done"), who)
        .await
        .expect("plant a finished coordinator turn");

    sqlx::query("UPDATE run SET checklist_of = $1 WHERE id = $1")
        .bind(graph)
        .execute(pool)
        .await
        .expect_err("v63 has no checklist_of column");

    MIGRATOR
        .run_to(64, pool)
        .await
        .expect("apply 0064_coordinator_checklist_turns.sql");

    let named: i64 = sqlx::query_scalar("SELECT count(*) FROM run WHERE checklist_of IS NOT NULL")
        .fetch_one(pool)
        .await
        .expect("count the runs that name a graph run");
    assert_eq!(named, 0, "an existing run names none");

    // A run of `kind`, `status`, naming `of` as the graph run its checklist is for.
    let insert = async |kind: &str, status: &str, of: Option<uuid::Uuid>| {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO run (id, project_id, kind, mode, status, target_box_id, graph_snapshot, \
                              started_by, checklist_of) \
             VALUES ($1, $2, $3, 'manual', $4, $5, CASE WHEN $3 = 'graph' THEN '{}'::jsonb END, \
                     $6, $7)",
        )
        .bind(id)
        .bind(project)
        .bind(kind)
        .bind(status)
        .bind(box_id)
        .bind(user)
        .bind(of)
        .execute(pool)
        .await
        .map(|_| id)
    };

    insert("coordinator", "done", None)
        .await
        .expect("a second turn naming no graph run");
    let turn = insert("coordinator", "done", Some(graph))
        .await
        .expect("a coordinator turn names the graph run its checklist is for");
    for status in ["done", "failed", "cancelled", "running"] {
        let err = insert("coordinator", status, Some(graph))
            .await
            .expect_err("a second checklist turn of one graph run");
        assert_eq!(
            refusal_of(&err),
            ("23505".to_owned(), "uq_run_checklist_of".to_owned()),
            "a {status} turn of a graph run whose checklist has a turn"
        );
    }
    for kind in ["graph", "chat"] {
        let err = insert(kind, "done", Some(graph))
            .await
            .expect_err("only a coordinator turn names a graph run");
        assert_eq!(
            refusal_of(&err),
            ("23514".to_owned(), "chk_run_checklist_of".to_owned()),
            "a {kind} run that names a graph run"
        );
    }
    let err = insert("coordinator", "done", Some(uuid::Uuid::now_v7()))
        .await
        .expect_err("a checklist of a run that does not exist");
    assert_eq!(
        refusal_of(&err),
        ("23503".to_owned(), "fk_run_checklist_of".to_owned()),
        "the graph run is a stored run"
    );

    let comments: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT col_description('run'::regclass, \
                    (SELECT attnum FROM pg_attribute \
                      WHERE attrelid = 'run'::regclass AND attname = 'checklist_of')) \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'chk_run_checklist_of' \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'fk_run_checklist_of' \
         UNION ALL \
         SELECT obj_description('uq_run_checklist_of'::regclass, 'pg_class')",
    )
    .fetch_all(pool)
    .await
    .expect("read the comments");
    assert_eq!(
        comments.len(),
        4,
        "the column, the check, the key and the index"
    );
    for comment in comments {
        assert!(
            comment.is_some_and(|text| text.starts_with("MOD-136")),
            "every object 0064 adds says where it comes from"
        );
    }

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(graph)
        .execute(pool)
        .await
        .expect("delete the graph run");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM run WHERE id = $1")
        .bind(turn)
        .fetch_one(pool)
        .await
        .expect("count the turn");
    assert_eq!(left, 0, "deleting the graph run deletes its checklist turn");

    db.drop_db().await;
}

/// MOD-136 M4 S1: `0065_coordinator_relays.sql` over a v64 schema holding a project, a box, a user, a
/// workspace turn and a graph run. `run.relayed_from` is absent before it and NULL on every existing
/// row after; a coordinator turn names the workspace turn that relayed it, several turns may name the
/// same origin, a graph or chat run that names one (`chk_run_relayed_from`) and a coordinator turn
/// that names both a graph run and an origin (`chk_run_relayed_not_checklist`) are refused; deleting
/// the origin leaves the relayed turn standing with its link NULL. Every object it adds is commented.
#[tokio::test]
async fn migration_0065_links_a_relayed_turn_to_the_turn_that_relayed_it() {
    let Some(db) = common::bare_db().await else {
        return;
    };
    MIGRATOR
        .run_to(64, &db.pool)
        .await
        .expect("apply 0001 through 0064");
    let pool = &db.pool;
    let user = insert_user(pool, "mod136m4").await;
    let box_id = insert_box(pool, user).await;
    let who = (box_id, user);
    let project = insert_project(pool, user, "relays").await;
    let other = insert_project(pool, user, "relaytarget").await;
    let graph = try_coordinator_era_run(pool, (project, None), ("graph", "done"), who)
        .await
        .expect("plant a finished graph run");
    let origin = try_coordinator_era_run(pool, (project, None), ("coordinator", "running"), who)
        .await
        .expect("plant a live coordinator turn");

    sqlx::query("UPDATE run SET relayed_from = $1 WHERE id = $1")
        .bind(origin)
        .execute(pool)
        .await
        .expect_err("v64 has no relayed_from column");

    MIGRATOR
        .run_to(65, pool)
        .await
        .expect("apply 0065_coordinator_relays.sql");

    let named: i64 = sqlx::query_scalar("SELECT count(*) FROM run WHERE relayed_from IS NOT NULL")
        .fetch_one(pool)
        .await
        .expect("count the runs that name an origin");
    assert_eq!(named, 0, "an existing run names none");

    // A run of `kind` and `status` on `on`, relayed by `from`, the checklist of `of`.
    let insert = async |kind: &str,
                        status: &str,
                        on: uuid::Uuid,
                        from: Option<uuid::Uuid>,
                        of: Option<uuid::Uuid>| {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO run (id, project_id, kind, mode, status, target_box_id, graph_snapshot, \
                              started_by, relayed_from, checklist_of) \
             VALUES ($1, $2, $3, 'manual', $4, $5, CASE WHEN $3 = 'graph' THEN '{}'::jsonb END, \
                     $6, $7, $8)",
        )
        .bind(id)
        .bind(on)
        .bind(kind)
        .bind(status)
        .bind(box_id)
        .bind(user)
        .bind(from)
        .bind(of)
        .execute(pool)
        .await
        .map(|_| id)
    };

    let turn = insert("coordinator", "done", other, Some(origin), None)
        .await
        .expect("a coordinator turn names the turn that relayed it");
    insert("coordinator", "done", other, Some(origin), None)
        .await
        .expect("an origin may relay to the same project again once its turn ended");
    insert("coordinator", "done", project, Some(origin), None)
        .await
        .expect("and to several projects: no unique index on the link");
    for kind in ["graph", "chat"] {
        let err = insert(kind, "done", other, Some(origin), None)
            .await
            .expect_err("only a coordinator turn is relayed");
        assert_eq!(
            refusal_of(&err),
            ("23514".to_owned(), "chk_run_relayed_from".to_owned()),
            "a {kind} run that names an origin"
        );
    }
    let err = insert("coordinator", "done", other, Some(origin), Some(graph))
        .await
        .expect_err("a turn is a checklist or a relay, never both");
    assert_eq!(
        refusal_of(&err),
        (
            "23514".to_owned(),
            "chk_run_relayed_not_checklist".to_owned()
        ),
        "a checklist turn that names an origin"
    );
    let err = insert(
        "coordinator",
        "done",
        other,
        Some(uuid::Uuid::now_v7()),
        None,
    )
    .await
    .expect_err("an origin that does not exist");
    assert_eq!(
        refusal_of(&err),
        ("23503".to_owned(), "fk_run_relayed_from".to_owned()),
        "the origin is a stored run"
    );

    let comments: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT col_description('run'::regclass, \
                    (SELECT attnum FROM pg_attribute \
                      WHERE attrelid = 'run'::regclass AND attname = 'relayed_from')) \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'fk_run_relayed_from' \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'chk_run_relayed_from' \
         UNION ALL \
         SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
          WHERE conrelid = 'run'::regclass AND conname = 'chk_run_relayed_not_checklist' \
         UNION ALL \
         SELECT obj_description('idx_run_relayed_from'::regclass, 'pg_class')",
    )
    .fetch_all(pool)
    .await
    .expect("read the comments");
    assert_eq!(
        comments.len(),
        5,
        "the column, the key, the two checks and the index"
    );
    for comment in comments {
        assert!(
            comment.is_some_and(|text| text.starts_with("MOD-136")),
            "every object 0065 adds says where it comes from"
        );
    }

    sqlx::query("DELETE FROM run WHERE id = $1")
        .bind(origin)
        .execute(pool)
        .await
        .expect("delete the origin turn");
    let relinked: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT relayed_from FROM run WHERE id = $1")
            .bind(turn)
            .fetch_one(pool)
            .await
            .expect("the relayed turn stands");
    assert_eq!(
        relinked, None,
        "deleting the origin leaves the relayed turn standing, unlinked"
    );

    db.drop_db().await;
}
