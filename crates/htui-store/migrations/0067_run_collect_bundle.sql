-- 0067_run_collect_bundle.sql - MOD-47 M3 T2 (the branch return of an enrolled run).
-- Forward-only (R-STO-5). Depends on 0001_init.sql (run, repo, box) and 0043_run_collect.sql.
--
-- An enrolled worker runs its steps in its own clone, so its run branch has to travel to the box
-- of the person who collects it. The worker bundles the branch (`git bundle create - <branch>
-- ^<base>`), announces it in one run_collect_bundle row keyed (run_id, repo_id) and uploads it in
-- 256 KiB chunks (run_collect_bundle_chunk), in order; the finish checks the byte count and the
-- sha256 and only then sets complete. A bundle of size 0 (tip = base) is the "nothing to collect"
-- marker and has no chunks. The collecting box reads the chunks of a complete bundle, and the
-- rows are dropped once the repo is collected.
--
-- A bundle belongs to a run_collect row: (run_id, repo_id) references run_collect and goes with it
-- (ON DELETE CASCADE), so a worker holding its own run's lease can open a bundle only for a repo
-- its prepare stage recorded for that run, never for any repo id. The run_collect row is written
-- at prepare, before any upload. A project or repo delete reaches the bundle through run_collect:
-- 0043's repo key is deferred (checked at commit), and the cascade from the run removes the
-- run_collect row, and with it the bundle, before the commit. There is no hint trigger: the
-- run_collect state change already hints the collecting box.
--
-- Not mirrored (MIRRORED_TABLES is unchanged). cache_meta.schema_version moves to 67 through
-- PgStore::schema_version().

CREATE TABLE run_collect_bundle (
    run_id      UUID        NOT NULL REFERENCES run(id) ON DELETE CASCADE,
    repo_id     UUID        NOT NULL,
    tip         TEXT        NOT NULL
        CONSTRAINT chk_run_collect_bundle_tip CHECK (tip ~ '^[0-9a-f]{40}$'),
    base        TEXT        NOT NULL
        CONSTRAINT chk_run_collect_bundle_base CHECK (base ~ '^[0-9a-f]{40}$'),
    size        BIGINT      NOT NULL
        CONSTRAINT chk_run_collect_bundle_size CHECK (size >= 0 AND size <= 536870912
                                                  AND ((size = 0) = (tip = base))),
    sha256      TEXT        NOT NULL
        CONSTRAINT chk_run_collect_bundle_sha256 CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    chunks      INTEGER     NOT NULL DEFAULT 0
        CONSTRAINT chk_run_collect_bundle_chunks CHECK (chunks >= 0),
    complete    BOOLEAN     NOT NULL DEFAULT false,
    uploaded_by UUID        REFERENCES box(id),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, repo_id),
    FOREIGN KEY (run_id, repo_id) REFERENCES run_collect (run_id, repo_id) ON DELETE CASCADE
);

CREATE TABLE run_collect_bundle_chunk (
    run_id  UUID    NOT NULL,
    repo_id UUID    NOT NULL,
    seq     INTEGER NOT NULL
        CONSTRAINT chk_run_collect_bundle_chunk_seq CHECK (seq >= 0),
    data    BYTEA   NOT NULL
        CONSTRAINT chk_run_collect_bundle_chunk_len CHECK (octet_length(data) <= 262144),
    PRIMARY KEY (run_id, repo_id, seq),
    FOREIGN KEY (run_id, repo_id) REFERENCES run_collect_bundle (run_id, repo_id)
        ON DELETE CASCADE
);

COMMENT ON TABLE run_collect_bundle IS
    'MOD-47 M3: the branch bundle an enrolled worker stages for one run and repo, in chunks. Not mirrored.';
COMMENT ON COLUMN run_collect_bundle.run_id IS
    'MOD-47 M3: the run whose branch this is; the row goes with the run.';
COMMENT ON COLUMN run_collect_bundle.repo_id IS
    'MOD-47 M3: the repo the bundle belongs to; with run_id, the key.';
COMMENT ON COLUMN run_collect_bundle.tip IS
    'MOD-47 M3: the run branch tip, 40 lowercase hex.';
COMMENT ON COLUMN run_collect_bundle.base IS
    'MOD-47 M3: the commit the bundle is made against (the clone''s seed base), 40 lowercase hex.';
COMMENT ON COLUMN run_collect_bundle.size IS
    'MOD-47 M3: the announced bundle length in bytes; 0 exactly when tip = base (nothing to collect).';
COMMENT ON COLUMN run_collect_bundle.sha256 IS
    'MOD-47 M3: the announced sha256 of the whole bundle, 64 lowercase hex; checked at finish.';
COMMENT ON COLUMN run_collect_bundle.chunks IS
    'MOD-47 M3: how many chunks are stored so far; the next upload takes seq = chunks.';
COMMENT ON COLUMN run_collect_bundle.complete IS
    'MOD-47 M3: true once finish verified the byte count and the sha256; only then are chunks readable.';
COMMENT ON COLUMN run_collect_bundle.uploaded_by IS
    'MOD-47 M3: the box that ran the run when the upload began.';
COMMENT ON COLUMN run_collect_bundle.created_at IS
    'MOD-47 M3: when the upload began.';
COMMENT ON COLUMN run_collect_bundle.updated_at IS
    'MOD-47 M3: when the upload last changed.';

COMMENT ON TABLE run_collect_bundle_chunk IS
    'MOD-47 M3: one chunk (at most 256 KiB) of a run_collect_bundle, read in seq order. Not mirrored.';
COMMENT ON COLUMN run_collect_bundle_chunk.run_id IS
    'MOD-47 M3: the bundle''s run; with repo_id, the bundle the chunk belongs to.';
COMMENT ON COLUMN run_collect_bundle_chunk.repo_id IS
    'MOD-47 M3: the bundle''s repo.';
COMMENT ON COLUMN run_collect_bundle_chunk.seq IS
    'MOD-47 M3: the chunk''s position, contiguous from 0.';
COMMENT ON COLUMN run_collect_bundle_chunk.data IS
    'MOD-47 M3: the chunk''s bytes, at most 262144.';
