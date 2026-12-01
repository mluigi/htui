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
    // 0066_server_enrolment.sql (MOD-47 M1)
    "enrolment_token",
    "worker_credential",
    // 0067_run_collect_bundle.sql (MOD-47 M3 T2)
    "run_collect_bundle",
    "run_collect_bundle_chunk",
    // 0068_live_relay_ticket.sql (MOD-47 M4 T2)
    "live_relay_ticket",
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
            47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68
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
         0064_coordinator_checklist_turns.sql, MOD-136 M4's 0065_coordinator_relays.sql and MOD-47 M1's 0066_server_enrolment.sql and MOD-47 M3's 0067_run_collect_bundle.sql and MOD-47 M4's 0068_live_relay_ticket.sql, in ordinal order"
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
        82,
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
         and MOD-47 M1's 0066_server_enrolment.sql adds enrolment_token and worker_credential \
         and MOD-47 M3's 0067_run_collect_bundle.sql adds run_collect_bundle and run_collect_bundle_chunk \
         and MOD-47 M4's 0068_live_relay_ticket.sql adds live_relay_ticket \
         (MOD-136 M1's 0062_coordinator_runs.sql, MOD-136 M3's 0064_coordinator_checklist_turns.sql and MOD-136 M4's 0065_coordinator_relays.sql add no table)"
    );
    // `_sqlx_migrations` is the only extra table sqlx adds.
    assert_eq!(
        present.len(),
        TABLES.len() + 1,
        "the migrations create the 82 tables of B.1 as amended by ANA-2 §9, ANA-11 §5, \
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
         (memory_neighbour_check), MOD-136 M2's 0063_coordinator_proposals.sql \
         (citation_proposal), MOD-47 M1's 0066_server_enrolment.sql (enrolment_token, worker_credential), MOD-47 M3's 0067_run_collect_bundle.sql (run_collect_bundle, run_collect_bundle_chunk), MOD-47 M4's 0068_live_relay_ticket.sql (live_relay_ticket) and nothing else (MOD-136 M1's 0062_coordinator_runs.sql, MOD-136 M3's \
         0064_coordinator_checklist_turns.sql and MOD-136 M4's 0065_coordinator_relays.sql add no table), got {present:?}"
    );

    db.drop_db().await;
}

/// MOD-47 M3 T2: every column of the two collect-bundle tables, and the tables themselves, carry a
/// comment (`0067_run_collect_bundle.sql`).
#[tokio::test]
async fn the_collect_bundle_tables_and_columns_are_commented() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    for table in ["run_collect_bundle", "run_collect_bundle_chunk"] {
        let table_comment: Option<String> =
            sqlx::query_scalar("SELECT obj_description(to_regclass($1), 'pg_class')")
                .bind(table)
                .fetch_one(&db.pool)
                .await
                .expect("read the table comment");
        assert!(
            table_comment.is_some_and(|comment| !comment.is_empty()),
            "{table} has a table comment"
        );
        let uncommented: Vec<String> = sqlx::query_scalar(
            "SELECT a.attname::text FROM pg_catalog.pg_attribute a \
              WHERE a.attrelid = to_regclass($1) AND a.attnum > 0 AND NOT a.attisdropped \
                AND COALESCE(pg_catalog.col_description(a.attrelid, a.attnum), '') = '' \
              ORDER BY a.attnum",
        )
        .bind(table)
        .fetch_all(&db.pool)
        .await
        .expect("read the column comments");
        assert!(
            uncommented.is_empty(),
            "{table} has columns without a comment: {uncommented:?}"
        );
    }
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

/// The fixed instant every 0018 case inserts its rows at, so the trigger's bump is visible.
fn at_2026() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .expect("a literal RFC-3339 timestamp")
        .with_timezone(&chrono::Utc)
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

/// The stored `htui_target_version` document, if any (MOD-40 plan D9).
async fn target(pool: &sqlx::PgPool) -> Option<serde_json::Value> {
    sqlx::query_scalar("SELECT value FROM app_setting WHERE key = $1")
        .bind(TARGET_VERSION_KEY)
        .fetch_optional(pool)
        .await
        .expect("read the target version")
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

/// A UTC instant from its RFC 3339 text.
fn at(text: &str) -> chrono::DateTime<chrono::Utc> {
    text.parse().expect("an RFC 3339 instant")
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

/// MOD-144: the `updated_at` every row planted for 0024 carries. 0024 runs with
/// `trg_item_updated_at` off, so not one of them may move.
const PLANTED_0024_AT: &str = "2020-01-02T03:04:05Z";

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

mod auto_queue;
mod cache_links;
mod comments;
mod component_catalogue;
mod connect;
mod drafts;
mod graphs;
mod memory_hints;
mod memory_items;
mod repo_coordinator;
mod run_components;
mod scope_steps;
mod seeds;
mod toolbox;

/// MOD-47 M4 T2: the live relay ticket table and every column carry a comment
/// (`0068_live_relay_ticket.sql`).
#[tokio::test]
async fn the_live_relay_ticket_table_and_columns_are_commented() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let table = "live_relay_ticket";
    let table_comment: Option<String> =
        sqlx::query_scalar("SELECT obj_description(to_regclass($1), 'pg_class')")
            .bind(table)
            .fetch_one(&db.pool)
            .await
            .expect("read the table comment");
    assert!(
        table_comment.is_some_and(|comment| !comment.is_empty()),
        "{table} has a table comment"
    );
    let uncommented: Vec<String> = sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_catalog.pg_attribute a \
          WHERE a.attrelid = to_regclass($1) AND a.attnum > 0 AND NOT a.attisdropped \
            AND COALESCE(pg_catalog.col_description(a.attrelid, a.attnum), '') = '' \
          ORDER BY a.attnum",
    )
    .bind(table)
    .fetch_all(&db.pool)
    .await
    .expect("read the column comments");
    assert!(
        uncommented.is_empty(),
        "{table} has columns without a comment: {uncommented:?}"
    );
    db.drop_db().await;
}
