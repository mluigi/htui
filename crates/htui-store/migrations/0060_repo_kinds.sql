-- 0060_repo_kinds.sql - MOD-145 (plan P1, P8, P9) and MOD-106 (one primary repo; ANA-35 7.2, 7.3,
-- 7.9, 7.10 row 2). Forward-only (R-STO-5). Depends on 0001_init.sql (repo, project, step_graph,
-- step_graph_phase), 0003_orchestration.sql (run_step_tree), 0021_project_type.sql (project.type)
-- and 0039_integration.sql (repo.integrate).
--
-- A repo is a git repository or a plain folder (repo.vcs). A folder has no remote and no branch
-- and integrates locally only (chk_repo_git_fields), so default_branch drops its NOT NULL; its
-- DEFAULT 'main' stays, so a raw insert that names neither keeps planting a git repo, and the store
-- always passes the column. vcs never changes: a kind change is archive and register again.
--
-- A repo is archived, never deleted, once runs have used it (repo.archived_at; NULL is live). An
-- archived repo is out of scope and overlap and never primary (chk_repo_archived_not_primary); its
-- name is free again, so (project_id, name) becomes unique among live rows only
-- (uq_repo_live_name replaces 0001's repo_project_id_name_key). Its history keeps its id.
--
-- A project with live repos has exactly one live primary (MOD-106). uq_repo_primary (0001) keeps at
-- most one; trg_repo_one_primary, a constraint trigger deferred to COMMIT, refuses a transaction
-- that leaves live repos and no primary, so a demote then promote, and an archive then promote,
-- commit, and archiving the last live repo leaves the project repo-less. The trigger counts the
-- touched project's rows at COMMIT, so a project delete, whose cascade leaves none, passes. The
-- backfill below promotes the oldest live repo (created_at, id) of every project with live repos
-- and no primary, before the trigger exists; nothing else in this file writes repo.
--
-- step_graph_phase.needs_repo marks a phase that cannot run without a repo (P9): backfilled on
-- reproduce, implement, fix and review of the graphs software projects own. Workspace-owned graphs
-- (project_id NULL) and scope rows' graphs (type 'workspace', whose WS graph has a review) are left
-- alone; seeds stay false (MOD-148 seeds per type).
--
-- run_step_tree.files_changed counts the paths a folder copy wrote back to its source (P8). Its
-- base_ref stays NOT NULL (P10): a folder row carries a 'folder:' sentinel.
--
-- repo is mirrored, so cache migration 0018_repo_kinds.sql recreates the mirror's repo with a
-- nullable default_branch, vcs and archived_at (SQLite cannot drop a NOT NULL);
-- step_graph_phase.needs_repo and run_step_tree.files_changed are not mirrored (no cache reader
-- needs them). cache_meta.schema_version moves to 60 through PgStore::schema_version(), so each box
-- rebuilds its mirror once on first start; a headless worker never migrates: migrate from a TUI
-- first.

-- --------------------------------------------------------------------------------------------
-- 1. repo: kind, archive, the kind's fields, live names
-- --------------------------------------------------------------------------------------------

ALTER TABLE repo ADD COLUMN vcs TEXT NOT NULL DEFAULT 'git'
    CONSTRAINT chk_repo_vcs CHECK (vcs IN ('git', 'folder'));
ALTER TABLE repo ALTER COLUMN default_branch DROP NOT NULL;
ALTER TABLE repo ADD COLUMN archived_at TIMESTAMPTZ;
-- (vcs = 'git' AND default_branch IS NOT NULL) OR (vcs = 'folder' AND ...) under chk_repo_vcs,
-- written so an unknown vcs passes here: Postgres tests a row's CHECKs in name order, and an
-- unknown kind is chk_repo_vcs's refusal, not this one's.
ALTER TABLE repo ADD CONSTRAINT chk_repo_git_fields
    CHECK ((vcs <> 'git' OR default_branch IS NOT NULL)
       AND (vcs <> 'folder' OR (default_branch IS NULL AND remote_url IS NULL
                                AND (integrate IS NULL OR integrate = 'local'))));
ALTER TABLE repo ADD CONSTRAINT chk_repo_archived_not_primary
    CHECK (archived_at IS NULL OR NOT is_primary);
ALTER TABLE repo DROP CONSTRAINT repo_project_id_name_key;
CREATE UNIQUE INDEX uq_repo_live_name ON repo (project_id, name) WHERE archived_at IS NULL;

COMMENT ON COLUMN repo.vcs IS
    'MOD-145 (P1): git or folder. A folder has no remote and no branch and integrates locally '
    'only (chk_repo_git_fields). Never changes: a kind change is archive and register again.';
COMMENT ON COLUMN repo.archived_at IS
    'MOD-106 (P1): when the repo was archived; NULL is live. An archived repo is never primary '
    '(chk_repo_archived_not_primary), frees its name (uq_repo_live_name) and keeps its history.';

-- --------------------------------------------------------------------------------------------
-- 2. The primary backfill, then the one-primary trigger
-- --------------------------------------------------------------------------------------------

UPDATE repo r
   SET is_primary = true
  FROM (SELECT DISTINCT ON (project_id) id
          FROM repo
         WHERE archived_at IS NULL
           AND project_id NOT IN (SELECT project_id FROM repo WHERE is_primary)
         ORDER BY project_id, created_at, id) oldest
 WHERE r.id = oldest.id;

CREATE FUNCTION repo_one_primary() RETURNS trigger AS $$
DECLARE
    v_project   UUID;
    v_live      BIGINT;
    v_primaries BIGINT;
BEGIN
    FOREACH v_project IN ARRAY ARRAY[
        CASE WHEN TG_OP <> 'DELETE' THEN NEW.project_id END,
        CASE WHEN TG_OP <> 'INSERT' THEN OLD.project_id END]
    LOOP
        CONTINUE WHEN v_project IS NULL;
        SELECT count(*), count(*) FILTER (WHERE is_primary)
          INTO v_live, v_primaries
          FROM repo
         WHERE project_id = v_project AND archived_at IS NULL;
        IF v_live > 0 AND v_primaries <> 1 THEN
            RAISE EXCEPTION 'project % has % live repos and % primaries', v_project, v_live, v_primaries
                USING ERRCODE = '23514', CONSTRAINT = 'trg_repo_one_primary';
        END IF;
    END LOOP;
    RETURN NULL;
END
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER trg_repo_one_primary
    AFTER INSERT OR UPDATE OR DELETE ON repo
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    EXECUTE FUNCTION repo_one_primary();

-- --------------------------------------------------------------------------------------------
-- 3. step_graph_phase.needs_repo and its backfill (P9)
-- --------------------------------------------------------------------------------------------

ALTER TABLE step_graph_phase ADD COLUMN needs_repo BOOLEAN NOT NULL DEFAULT false;

UPDATE step_graph_phase p
   SET needs_repo = true
  FROM step_graph g
  JOIN project pr ON pr.id = g.project_id
 WHERE p.graph_id = g.id
   AND pr.type = 'software'
   AND p.name IN ('reproduce', 'implement', 'fix', 'review');

COMMENT ON COLUMN step_graph_phase.needs_repo IS
    'MOD-145 (P9): the phase refuses to resolve in a project with no live repo. 0060 set it on '
    'reproduce, implement, fix and review of software projects'' own graphs.';

-- --------------------------------------------------------------------------------------------
-- 4. run_step_tree.files_changed (P8)
-- --------------------------------------------------------------------------------------------

ALTER TABLE run_step_tree ADD COLUMN files_changed INTEGER
    CONSTRAINT chk_run_step_tree_files_changed CHECK (files_changed >= 0);

COMMENT ON COLUMN run_step_tree.files_changed IS
    'MOD-145 (P8): the paths a folder copy wrote back to its source; NULL until the copy-back, '
    'and on every other row.';
