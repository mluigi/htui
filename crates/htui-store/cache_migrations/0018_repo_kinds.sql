-- ------------------------------------------------------------------------------------------------
-- Mirror side of MOD-145 / MOD-106 (migrations/0060_repo_kinds.sql): repo.vcs, repo.archived_at and
-- a nullable repo.default_branch (a folder has no branch). repo is dropped and recreated: SQLite
-- cannot drop NOT NULL in place (0009's way). CACHE_MIGRATOR runs before the schema_version check
-- (cache/mod.rs), so this must apply on a populated 0017 file; the rows it drops come back on the
-- full rebuild schema_version 60 forces. repo.integrate stays unmirrored (0013: no cache reader
-- builds a Repo), and so do step_graph_phase.needs_repo and run_step_tree.files_changed (only the
-- online close-out reads the count).
-- ------------------------------------------------------------------------------------------------
DROP TABLE repo;
CREATE TABLE repo (
    id TEXT PRIMARY KEY, project_id TEXT NOT NULL, name TEXT NOT NULL, remote_url TEXT,
    default_branch TEXT, is_primary INTEGER NOT NULL DEFAULT 0,
    vcs TEXT NOT NULL DEFAULT 'git', archived_at INTEGER,
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX idx_cache_repo_project ON repo(project_id);
