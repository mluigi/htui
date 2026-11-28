-- 0065_coordinator_relays.sql - MOD-136 M4 T1 (plan S1; D8). Forward-only (R-STO-5).
--
-- A workspace's coordinator can relay a message to a project's coordinator (D8): the relay opens a
-- coordinator turn in the target project, and that turn remembers the workspace turn it came from.
-- The relayed text is information, never consent; the link only lets the workspace coordinator's next
-- turn read the replies of the turns it opened.
--
--   (a) run.relayed_from: the workspace turn that relayed this turn's message. NULL on every
--       existing run and on a turn a person or a close-out checklist opened. A deleted origin
--       leaves the relayed turn standing, unlinked (ON DELETE SET NULL).
--   (b) chk_run_relayed_from: only a coordinator turn is relayed, so a graph or chat run that names
--       an origin is refused. That the origin is a live turn of a workspace's scope row, that it is
--       not itself relayed, and that the turn's project is one of that workspace's, are the
--       store's checks (start_coordinator_turn), as the owner checks of 0062 are.
--   (c) chk_run_relayed_not_checklist: a checklist turn is htui's, a relayed one an agent's; no turn
--       is both.
--   (d) idx_run_relayed_from: the seed of a workspace turn reads its relays by origin. No unique
--       index: an origin turn may relay to several projects, and a project may be relayed to again
--       once its turn ended. uq_run_coordinator_live already makes "one live turn per owner" the
--       exclusion a relay needs.
--
-- No cache migration: run is mirrored, but refresh_run and adopt_runs name their columns and no
-- mirrored projection reads the new one. cache_meta.schema_version moves to 65 through
-- PgStore::schema_version(), so each box rebuilds its mirror once on first start. A headless worker
-- never migrates: migrate from a TUI first.

ALTER TABLE run
    ADD COLUMN relayed_from UUID CONSTRAINT fk_run_relayed_from REFERENCES run(id) ON DELETE SET NULL;

ALTER TABLE run ADD CONSTRAINT chk_run_relayed_from
    CHECK (relayed_from IS NULL OR kind = 'coordinator');

ALTER TABLE run ADD CONSTRAINT chk_run_relayed_not_checklist
    CHECK (relayed_from IS NULL OR checklist_of IS NULL);

CREATE INDEX idx_run_relayed_from ON run (relayed_from) WHERE relayed_from IS NOT NULL;

COMMENT ON COLUMN run.relayed_from IS
    'MOD-136 M4 D8: the workspace coordinator''s turn that relayed this turn''s message; NULL for '
    'every other run, and for a relayed turn whose origin was deleted.';
COMMENT ON CONSTRAINT fk_run_relayed_from ON run IS
    'MOD-136 M4 D8: a deleted origin leaves the relayed turn standing, unlinked.';
COMMENT ON CONSTRAINT chk_run_relayed_from ON run IS
    'MOD-136 M4 D8: only a coordinator turn is relayed.';
COMMENT ON CONSTRAINT chk_run_relayed_not_checklist ON run IS
    'MOD-136 M4 D8: a checklist turn is htui''s and a relayed one an agent''s; no turn is both.';
COMMENT ON INDEX idx_run_relayed_from IS
    'MOD-136 M4 D8: the relays of a workspace turn, read by origin.';
