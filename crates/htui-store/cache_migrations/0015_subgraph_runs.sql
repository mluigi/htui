-- ------------------------------------------------------------------------------------------------
-- Mirror side of MOD-143 T1 (migrations/0052_subgraph_nodes.sql; plan S4): run gains the parent
-- link of a child run, parent_run_id and parent_step_id. Type mapping as 0001_mirror.sql: UUID ->
-- TEXT; no CHECKs and no foreign keys, so the new 'waiting' run status needs no change here.
-- CACHE_MIGRATOR runs before the schema_version check, so this must apply on a populated 0014
-- file; schema_version moves to 52 through PgStore::schema_version() and forces a full rebuild, so
-- there is no backfill. step_graph is not mirrored, so step_graph_phase's subgraph columns are not
-- either.
-- ------------------------------------------------------------------------------------------------
ALTER TABLE run ADD COLUMN parent_run_id TEXT;
ALTER TABLE run ADD COLUMN parent_step_id TEXT;
