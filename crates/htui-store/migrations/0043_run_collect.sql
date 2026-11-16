-- 0043_run_collect.sql - MOD-132 milestone 2 (plan P5). Forward-only (R-STO-5).
-- Depends on 0001_init.sql (run, repo, app_user).
--
-- A driven run (another box drives its work on a target) works in a push-disabled clone of each
-- repo of its scope on the target. run_collect holds one row per such run and repo, keyed
-- (run_id, repo_id): its prepare stage seeds the clone and writes the row `prepared` with the
-- clone's directory, its run branch, the seeded base and the local branch the collect moves here.
-- At its collect stage the run parks and the rows become `waiting`. A person's collect request
-- moves `waiting`, `needs_consent` and `refused` rows to `requested` (with a consent, JSONB, or
-- NULL; who and when), and the driving box settles each one: `collected` or `nothing` (home),
-- `needs_consent` (the tip, the local tip a rewrite would drop, the host-executing paths) or
-- `refused` (the sentence). chk_run_collect_refusal ties `refused` to its reason and
-- chk_run_collect_tip holds a tip on `needs_consent` and `collected`.
--
-- A row goes with its run (ON DELETE CASCADE). repo_id and requested_by have no cascade. repo_id's
-- key is checked at commit (DEFERRABLE INITIALLY DEFERRED): a project delete cascades to its runs
-- and its repos in one statement, and the repo's check, queued before the run cascade reaches the
-- rows, would refuse it; at commit the rows are gone. A repo delete that leaves rows is still
-- refused, at commit. There is no updated_at trigger: every write stamps updated_at itself (a
-- request and a settle at the instant they are given, the other writes at the store's clock).
--
-- Not mirrored: its reads are WriteStore's, never the cache's. cache_meta.schema_version moves to
-- 43 through PgStore::schema_version(), so each box rebuilds its mirror once on first start.

CREATE TABLE run_collect (
    run_id         UUID        NOT NULL REFERENCES run(id) ON DELETE CASCADE,
    repo_id        UUID        NOT NULL REFERENCES repo(id) DEFERRABLE INITIALLY DEFERRED,
    target_dir     TEXT        NOT NULL,
    run_branch     TEXT        NOT NULL,
    base           TEXT        NOT NULL
        CONSTRAINT chk_run_collect_base CHECK (base ~ '^[0-9a-f]{40}$'),
    local_branch   TEXT        NOT NULL,
    state          TEXT        NOT NULL DEFAULT 'prepared'
        CONSTRAINT chk_run_collect_state CHECK (state IN ('prepared', 'waiting', 'requested',
                                                          'needs_consent', 'refused',
                                                          'collected', 'nothing')),
    tip            TEXT,
    rewritten_from TEXT,
    config_paths   TEXT[]      NOT NULL DEFAULT '{}',
    refusal        TEXT,
    consent        JSONB,
    requested_by   UUID        REFERENCES app_user(id),
    requested_at   TIMESTAMPTZ,
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, repo_id),
    CONSTRAINT chk_run_collect_refusal CHECK ((state = 'refused') = (refusal IS NOT NULL)),
    CONSTRAINT chk_run_collect_tip CHECK (state NOT IN ('needs_consent', 'collected')
                                          OR tip IS NOT NULL)
);

-- pending_collects: the parked runs with a requested row.
CREATE INDEX idx_run_collect_requested ON run_collect (run_id) WHERE state = 'requested';

COMMENT ON TABLE run_collect IS
    'MOD-132 M2 P5: one driven run''s collect of one repo from its target clone. Not mirrored.';
