//! The `comments` topic of `migrations`.

use super::*;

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
