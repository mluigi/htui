-- 0064_coordinator_checklist_turns.sql - MOD-136 M3 T1 (plan S1; D2). Forward-only (R-STO-5).
--
-- A coordinator's turn (0062) can be opened by htui itself when an item's graph run settles: the
-- close-out checklist turn (D2). One checklist turn per settled graph run, whatever its outcome,
-- never re-opened automatically: run.checklist_of names the graph run the turn is the checklist
-- of, NULL for a turn a person opened with a message.
--
--   (a) run.checklist_of: the graph run a checklist turn is for. NULL on every existing run and on
--       a turn a message opened. A deleted graph run takes its turn with it (ON DELETE CASCADE).
--   (b) chk_run_checklist_of: only a coordinator turn names a graph run, so a graph or chat run
--       that does is refused. That the named run is a graph run of the turn's own project is the
--       store's check (start_coordinator_turn), as the owner checks of 0062 are.
--   (c) uq_run_checklist_of: one turn per graph run. A start whose checklist_of is taken answers
--       Checklisted and writes nothing. The index counts every status, so a turn that failed or
--       was cancelled still holds its graph run: nothing re-opens a checklist by itself (a
--       person's re-ask names no graph run). uq_run_item_live and uq_run_coordinator_live are
--       untouched.
--
-- No cache migration: run is mirrored, but no mirrored projection and no Run field reads the new
-- column. cache_meta.schema_version moves to 64 through PgStore::schema_version(), so each box
-- rebuilds its mirror once on first start. A headless worker never migrates: migrate from a TUI
-- first.

ALTER TABLE run
    ADD COLUMN checklist_of UUID CONSTRAINT fk_run_checklist_of REFERENCES run(id) ON DELETE CASCADE;

ALTER TABLE run ADD CONSTRAINT chk_run_checklist_of
    CHECK (checklist_of IS NULL OR kind = 'coordinator');

CREATE UNIQUE INDEX uq_run_checklist_of ON run (checklist_of) WHERE checklist_of IS NOT NULL;

COMMENT ON COLUMN run.checklist_of IS
    'MOD-136 M3 D2: the graph run a coordinator turn is the close-out checklist of; NULL for every '
    'other run, a turn a message opened included.';
COMMENT ON CONSTRAINT fk_run_checklist_of ON run IS
    'MOD-136 M3 D2: a checklist turn goes with the graph run it is for.';
COMMENT ON CONSTRAINT chk_run_checklist_of ON run IS
    'MOD-136 M3 D2: only a coordinator turn names a graph run as its checklist.';
COMMENT ON INDEX uq_run_checklist_of IS
    'MOD-136 M3 D2: one checklist turn per graph run, whatever the turn''s status; nothing re-opens '
    'it automatically.';
