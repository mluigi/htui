-- 0046_memory_freshness.sql - MOD-166 M1 (blueprint D1, D3, Q1): memory freshness. Forward-only
-- (R-STO-5). Depends on 0022_memory.sql (memory_entry, memory_entry_revision), 0033_memory_capture.sql
-- (source, shown_steps, shown_failed) and 0001_init.sql (repo, box).
--
-- memory_entry gains what the freshness sweep reads and writes, as columns rather than tables: at
-- most 5 paths and 5 requirement stamps per entry, read and written whole and never queried by
-- path (0033's evidence JSONB is the precedent), and a side table would cascade from project.
-- trusted and person_touched are a person's marks (person_touched: a person amended a run's
-- entry, or re-confirmed or trusted any entry, so a capture never supersedes it and the sweep never
-- auto-retires it; a person's entry is theirs anyway, and their amend of it leaves the mark alone).
-- suspect_reason and suspect_since say why and since when the entry is doubted; they are set
-- together, set on a suspect row, clear on an active one, and kept on a closed row for audit
-- (chk_memory_entry_suspect). The pin is a repo, a commit, 1 to 5 paths none of them NULL and
-- the box that pinned it: commit and paths are set together, and a repo or box only beside a
-- commit (chk_memory_entry_pin); a deleted repo or box leaves the commit (ON DELETE SET NULL).
-- The requirement stamps are a JSONB array of at most 5 objects {requirement_id, key, version},
-- the first two strings and the third a number, each element checked (chk_memory_entry_stamps,
-- jsonb_path_exists, IMMUTABLE: strict mode for the object test, since lax mode would unwrap a
-- nested array, and lax mode for the members, since strict mode errs on a missing key and an
-- erring filter passes). The two baselines are the usage counters as they stood at the
-- last amend or re-confirm (the text changed or a person vouched for it), within the counters.
--
-- Backfill (D3): before 0046 only a person's amend could move a live run entry past version 1, so
-- a run entry with an amended revision is person_touched. Every entry's baselines are set to its
-- counters, so the usage trigger judges usage from the deploy on, never on a history that predates
-- it. Both backfills run with trg_memory_entry_updated_at disabled: the lists walk entries newest
-- first by updated_at (0033 D6), and a deploy must not reorder them.
--
-- memory_entry_revision.author_id becomes nullable (Q1): a revision the sweep writes has no
-- author, and chk_memory_entry_revision_author allows NULL only for the sweep's four reasons.
--
-- 0033's trg_memory_entry_updated_at still covers this: every new column is outside its three
-- counters, so writing one moves updated_at.
--
-- Not mirrored: memory is not mirrored (MOD-163 D7), so no cache migration. cache_meta.schema_version
-- moves to 46 through PgStore::schema_version(), so each box rebuilds its mirror once on first
-- start; a headless worker never migrates: migrate from the TUI first.
-- --------------------------------------------------------------------------------------------
-- 1. memory_entry: marks, suspicion, pin, requirement stamps, usage baseline
-- --------------------------------------------------------------------------------------------
ALTER TABLE memory_entry
    ADD COLUMN trusted BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN person_touched BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN suspect_reason TEXT CONSTRAINT chk_memory_entry_suspect_reason
        CHECK (suspect_reason IN ('pin','requirement','usage')),
    ADD COLUMN suspect_since TIMESTAMPTZ,
    ADD COLUMN pin_repo_id UUID REFERENCES repo(id) ON DELETE SET NULL,
    ADD COLUMN pin_commit TEXT,
    ADD COLUMN pin_paths TEXT[],
    ADD COLUMN pin_box_id UUID REFERENCES box(id) ON DELETE SET NULL,
    ADD COLUMN requirement_stamps JSONB NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN baseline_shown INTEGER NOT NULL DEFAULT 0,
    ADD COLUMN baseline_failed INTEGER NOT NULL DEFAULT 0,
    ADD CONSTRAINT chk_memory_entry_suspect CHECK (
        (suspect_since IS NULL) = (suspect_reason IS NULL)
        AND (state <> 'suspect' OR suspect_since IS NOT NULL)
        AND (state <> 'active' OR suspect_since IS NULL)),
    ADD CONSTRAINT chk_memory_entry_pin CHECK (
        (pin_commit IS NULL) = (pin_paths IS NULL)
        AND (pin_paths IS NULL OR cardinality(pin_paths) BETWEEN 1 AND 5)
        AND array_position(pin_paths, NULL) IS NULL
        AND (pin_commit IS NOT NULL OR (pin_repo_id IS NULL AND pin_box_id IS NULL))),
    ADD CONSTRAINT chk_memory_entry_stamps CHECK (
        jsonb_typeof(requirement_stamps) = 'array' AND jsonb_array_length(requirement_stamps) <= 5
        AND NOT jsonb_path_exists(requirement_stamps, 'strict $[*] ? (@.type() != "object")')
        AND NOT jsonb_path_exists(requirement_stamps,
            'lax $[*] ? (!(@.requirement_id.type() == "string") || !(@.key.type() == "string")
                         || !(@.version.type() == "number"))')),
    ADD CONSTRAINT chk_memory_entry_baseline CHECK (
        baseline_shown BETWEEN 0 AND shown_steps AND baseline_failed BETWEEN 0 AND shown_failed);

-- pin_repo_id's and pin_box_id's ON DELETE SET NULL lookups, when a repo or a box is deleted.
CREATE INDEX idx_memory_entry_pin_repo ON memory_entry(pin_repo_id) WHERE pin_repo_id IS NOT NULL;
CREATE INDEX idx_memory_entry_pin_box ON memory_entry(pin_box_id) WHERE pin_box_id IS NOT NULL;

-- The backfills leave updated_at alone: the lists walk entries newest first by it (0033 D6).
ALTER TABLE memory_entry DISABLE TRIGGER trg_memory_entry_updated_at;

-- D3 backfill: before 0046 only a person's amend could move a live run entry past version 1.
UPDATE memory_entry m SET person_touched = true
 WHERE m.source = 'run'
   AND EXISTS (SELECT 1 FROM memory_entry_revision r
                WHERE r.entry_id = m.id AND r.reason = 'amended');

-- Baseline backfill (engine review M2): usage counts from the deploy on.
UPDATE memory_entry SET baseline_shown = shown_steps, baseline_failed = shown_failed
 WHERE (baseline_shown, baseline_failed) IS DISTINCT FROM (shown_steps, shown_failed);

ALTER TABLE memory_entry ENABLE TRIGGER trg_memory_entry_updated_at;

-- --------------------------------------------------------------------------------------------
-- 2. memory_entry_revision: a sweep-written revision has no author (Q1)
-- --------------------------------------------------------------------------------------------
ALTER TABLE memory_entry_revision
    ALTER COLUMN author_id DROP NOT NULL,
    ADD CONSTRAINT chk_memory_entry_revision_author CHECK (
        author_id IS NOT NULL
        OR reason IN ('suspect_pin','suspect_requirement','suspect_usage','auto_retired'));

-- --------------------------------------------------------------------------------------------
-- 3. Comments (pinned verbatim by tests/migrations.rs's MOD166_COLUMN_COMMENTS, and the restated
-- three by MOD163_COLUMN_COMMENTS)
-- --------------------------------------------------------------------------------------------
COMMENT ON COLUMN memory_entry.state IS
    'MOD-163 D4, MOD-166 D1: active and suspect are live, one per folded subject per project; '
    'superseded and retired are closed. The freshness sweep sets suspect.';
COMMENT ON COLUMN memory_entry.confirmed_at IS
    'MOD-163 D3, MOD-166 D4: when the text was last written or confirmed; create, amend and '
    'reconfirm set it, retire and supersede leave it.';
COMMENT ON COLUMN memory_entry_revision.reason IS
    'MOD-163 D1, MOD-166 D1: created, amended, retired, superseded, or a freshness reason, the '
    'sweep''s suspect_pin, suspect_requirement, suspect_usage and auto_retired among them (no '
    'CHECK, as requirement_revision.reason).';
COMMENT ON COLUMN memory_entry_revision.author_id IS
    'MOD-166 Q1: the person who wrote the revision; NULL only on a revision the freshness sweep '
    'wrote (suspect_pin, suspect_requirement, suspect_usage, auto_retired).';
COMMENT ON COLUMN memory_entry.trusted IS
    'MOD-166 D1: a person marked the entry trusted; usage never makes it suspect.';
COMMENT ON COLUMN memory_entry.person_touched IS
    'MOD-166 D3: a person amended a run''s entry, or re-confirmed or trusted any entry, so a '
    'capture never supersedes it and the sweep never auto-retires it.';
COMMENT ON COLUMN memory_entry.suspect_reason IS
    'MOD-166 D1: why the entry was last doubted, pin, requirement or usage; set with '
    'suspect_since, and kept on a closed entry for audit.';
COMMENT ON COLUMN memory_entry.suspect_since IS
    'MOD-166 D1: when the entry was last doubted; set on a suspect entry, NULL on an active one.';
COMMENT ON COLUMN memory_entry.pin_repo_id IS
    'MOD-166 D1: the repo the pin''s commit and paths are in; NULL again if that repo is '
    'deleted, which reads as a stale pin.';
COMMENT ON COLUMN memory_entry.pin_commit IS
    'MOD-166 D1: the commit the entry was true at; set with pin_paths, NULL when unpinned.';
COMMENT ON COLUMN memory_entry.pin_paths IS
    'MOD-166 D1: 1 to 5 repo-relative paths the entry rests on; set with pin_commit.';
COMMENT ON COLUMN memory_entry.pin_box_id IS
    'MOD-166 D7: the box that pinned the entry, the only box on which a pinned commit missing '
    'from the clone reads as stale; NULL again if that box is deleted.';
COMMENT ON COLUMN memory_entry.requirement_stamps IS
    'MOD-166 D1: at most 5 [{requirement_id, key, version}], the requirements the entry rests '
    'on as they stood when it was written or confirmed.';
COMMENT ON COLUMN memory_entry.baseline_shown IS
    'MOD-166 D1: shown_steps at the last amend or re-confirm, or at 0046''s deploy; the usage '
    'trigger counts from it.';
COMMENT ON COLUMN memory_entry.baseline_failed IS
    'MOD-166 D1: shown_failed at the last amend or re-confirm, or at 0046''s deploy; the usage '
    'trigger counts from it.';
