-- 0046_box_local_target.sql - MOD-43 milestone 1 (PRD D1; plan P1, P3). Forward-only (R-STO-5).
-- Depends on 0040_execution_targets.sql (target, run.target_source).
--
-- A run can be sent to another box: it runs in a worktree on that box, driven by that box's own
-- executor (D1). Such a run names a local target bound to that machine. 0040 held every local row
-- to box_id NULL and allowed only one; now a local row may be bound, and the seeded unbound row
-- (box_id NULL, the box that starts the run) stays the only unbound one. uq_target_local_box keys
-- on box_id with NULLS NOT DISTINCT (Postgres 15+), so it holds one unbound local row and at most
-- one per box. chk_target_local_shape keeps the empty locator and the never-retired rule.
--
-- run.target_source gains 'picked': the person chose the box for this run, outside the cascade.
--
-- Nothing is mirrored newly: target is already mirrored as a full replace, and the cache tables
-- carry no CHECKs. cache_meta.schema_version moves to 46 through PgStore::schema_version(), so
-- each box rebuilds its mirror once on first start.

ALTER TABLE target DROP CONSTRAINT chk_target_local_shape;
ALTER TABLE target ADD CONSTRAINT chk_target_local_shape CHECK (kind <> 'local'
    OR (locator = '{}'::jsonb AND retired_at IS NULL));
DROP INDEX uq_target_one_local;
CREATE UNIQUE INDEX uq_target_local_box ON target (box_id) NULLS NOT DISTINCT
    WHERE kind = 'local';

ALTER TABLE run DROP CONSTRAINT chk_run_target_source;
ALTER TABLE run ADD CONSTRAINT chk_run_target_source
    CHECK (target_source IN ('item','workflow','project','workspace','settings','default','picked'));

COMMENT ON COLUMN target.box_id IS
    'MOD-130 M1 (D2, P4), MOD-43 M1 (D1, P1): the box the target runs on once bound; NULL on a '
    'target not yet bound and on the seeded local target, which means the box that starts the '
    'run. A local row bound to a machine is that machine''s worktree, driven by its own executor; '
    'one per machine (uq_target_local_box).';
COMMENT ON COLUMN run.target_source IS
    'MOD-130 M1 (D7), MOD-43 M1 (P3): the level that named run.target_id: item, workflow, '
    'project, workspace, settings or default (no level and no Settings default: the local '
    'target), or picked (the person chose the box for this run).';
