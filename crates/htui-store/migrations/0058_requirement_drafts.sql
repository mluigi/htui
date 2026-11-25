-- 0058_requirement_drafts.sql - MOD-118 milestone 4 (plan D1, D2). Forward-only (R-STO-5).
--
-- An agent proposes a change to the requirements through requirement_propose; the proposal is a
-- draft, not a requirement (R-ID-6): four operations, new (a requirement under a scope, optionally
-- refining one), amend (body, rationale or priority of an existing requirement, against its
-- version), withdraw, and split (new project requirements refining an existing workspace one). It
-- sits here until a person accepts it, which does exactly that operation in the acceptance's
-- transaction (the mint or the compare-and-set revise, MOD-149's and MOD-166's SQL), or rejects it.
-- No requirement read, coverage, prompt, index or status move names these tables.
--
-- A sibling of item_draft (0050), not a widening of it: every item-draft read would need a kind
-- filter, and a missed one would mint an item from a requirement draft; the two shapes share only
-- the decision columns. They share the draft:<n> number space: number takes the identity sequence
-- of item_draft.number (item_draft_number_seq), so draft:<n> names exactly one draft of either
-- kind. A refused insert may burn a number: numbers are unique, never reused, not dense. Because
-- of that default, item_draft can no longer be dropped on its own; migrations are forward-only.
--
-- op decides which columns carry the proposal (chk_requirement_draft_shape): new takes one part,
-- the target when it refines; amend the target, the version it was written against and at least one
-- of body, rationale and priority (NULL leaves a column as it is); withdraw the target and the
-- version; split the target and one to eight parts. Part counts are a cross-table rule the stores
-- check at propose. status moves pending -> accepted or pending -> rejected once; the CHECKs tie
-- decided_by/decided_at to a decision, applied_version to an accepted amend or withdraw (the
-- version the accept wrote) and reason (at most 1 KiB) to a rejection. A part's minted_id is the
-- requirement an acceptance minted from it, NULL for a part a person dropped.
--
-- Cascades: a draft goes with its owner project, its target requirement, its proposing run and
-- step; a part goes with its draft and with its area; a deleted requirement leaves a part's
-- minted_id NULL, as history. step_id is nullable as item_draft's is.
--
-- Not mirrored, like item_draft (0050): a draft is online coordination state, and R-ID-6 forbids a
-- cache refresh reading unaccepted model text. The cache has neither table, MIRRORED_TABLES is
-- unchanged and there is no cache migration; cache_meta.schema_version moves to 58 through
-- PgStore::schema_version(), so each box rebuilds its mirror once on first start. A headless
-- worker never migrates: migrate from a TUI first.

CREATE TABLE requirement_draft (
    id              UUID PRIMARY KEY,
    number          BIGINT NOT NULL UNIQUE DEFAULT nextval('item_draft_number_seq'),
    op              TEXT NOT NULL,
    project_id      UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    target_id       UUID REFERENCES requirement(id) ON DELETE CASCADE,
    base_version    INT,
    body            TEXT,
    rationale       TEXT,
    priority        TEXT,
    why             TEXT NOT NULL,
    run_id          UUID NOT NULL REFERENCES run(id) ON DELETE CASCADE,
    step_id         UUID REFERENCES run_step(id) ON DELETE CASCADE,
    status          TEXT NOT NULL DEFAULT 'pending',
    applied_version INT,
    decided_by      UUID REFERENCES app_user(id),
    decided_at      TIMESTAMPTZ,
    reason          TEXT,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT chk_requirement_draft_op CHECK (op IN ('new', 'amend', 'withdraw', 'split')),
    CONSTRAINT chk_requirement_draft_shape CHECK (
        (op = 'new'      AND base_version IS NULL AND num_nonnulls(body, rationale, priority) = 0)
     OR (op = 'amend'    AND target_id IS NOT NULL AND base_version IS NOT NULL
                         AND num_nonnulls(body, rationale, priority) >= 1)
     OR (op = 'withdraw' AND target_id IS NOT NULL AND base_version IS NOT NULL
                         AND num_nonnulls(body, rationale, priority) = 0)
     OR (op = 'split'    AND target_id IS NOT NULL AND base_version IS NULL
                         AND num_nonnulls(body, rationale, priority) = 0)),
    CONSTRAINT chk_requirement_draft_priority  CHECK (priority IS NULL OR priority IN ('must', 'later')),
    CONSTRAINT chk_requirement_draft_body      CHECK (body IS NULL OR (btrim(body) <> '' AND octet_length(body) <= 16384)),
    CONSTRAINT chk_requirement_draft_rationale CHECK (rationale IS NULL OR octet_length(rationale) <= 16384),
    CONSTRAINT chk_requirement_draft_why       CHECK (btrim(why) <> '' AND octet_length(why) <= 2048),
    CONSTRAINT chk_requirement_draft_status    CHECK (status IN ('pending', 'accepted', 'rejected')),
    CONSTRAINT chk_requirement_draft_decided   CHECK ((status = 'pending') = (decided_at IS NULL)
                                                  AND (status = 'pending') = (decided_by IS NULL)),
    CONSTRAINT chk_requirement_draft_applied   CHECK (applied_version IS NULL
                                                  OR (status = 'accepted' AND op IN ('amend', 'withdraw'))),
    CONSTRAINT chk_requirement_draft_reason    CHECK (reason IS NULL
                                                  OR (status = 'rejected' AND octet_length(reason) <= 1024))
);
CREATE INDEX idx_requirement_draft_run     ON requirement_draft (run_id, number);
CREATE INDEX idx_requirement_draft_pending ON requirement_draft (run_id) WHERE status = 'pending';
-- The other cascading foreign keys: deleting a step, a project or a requirement finds its drafts by
-- index.
CREATE INDEX idx_requirement_draft_step    ON requirement_draft (step_id);
CREATE INDEX idx_requirement_draft_project ON requirement_draft (project_id);
CREATE INDEX idx_requirement_draft_target  ON requirement_draft (target_id);

-- new: exactly one part; split: one to eight; amend, withdraw: none (the stores check the count).
CREATE TABLE requirement_draft_part (
    draft_id   UUID NOT NULL REFERENCES requirement_draft(id) ON DELETE CASCADE,
    position   SMALLINT NOT NULL,
    area_id    UUID NOT NULL REFERENCES requirement_area(id) ON DELETE CASCADE,
    body       TEXT NOT NULL,
    rationale  TEXT NOT NULL DEFAULT '',
    priority   TEXT NOT NULL DEFAULT 'must',
    minted_id  UUID REFERENCES requirement(id) ON DELETE SET NULL,
    PRIMARY KEY (draft_id, position),
    CONSTRAINT chk_requirement_draft_part_position  CHECK (position BETWEEN 0 AND 7),
    CONSTRAINT chk_requirement_draft_part_body      CHECK (btrim(body) <> '' AND octet_length(body) <= 16384),
    CONSTRAINT chk_requirement_draft_part_rationale CHECK (octet_length(rationale) <= 16384),
    CONSTRAINT chk_requirement_draft_part_priority  CHECK (priority IN ('must', 'later'))
);
CREATE INDEX idx_requirement_draft_part_area ON requirement_draft_part (area_id);
CREATE UNIQUE INDEX uq_requirement_draft_part_minted
    ON requirement_draft_part (minted_id) WHERE minted_id IS NOT NULL;

COMMENT ON TABLE requirement_draft IS
    'MOD-118 M4 D1: a change to the requirements an agent proposed through requirement_propose '
    '(new, amend, withdraw or split), which a person accepts (doing exactly that operation) or '
    'rejects. Not a requirement: no requirement read sees it. Shares the draft:<n> number space '
    'with item_draft. Not mirrored.';
COMMENT ON COLUMN requirement_draft.id IS
    'MOD-118 M4 D1: DraftId, a UUIDv7 minted by the caller.';
COMMENT ON COLUMN requirement_draft.number IS
    'MOD-118 M4 D1: the draft:<n> reference, from item_draft''s sequence so it names one draft of '
    'either kind; unique, never reused, not dense.';
COMMENT ON COLUMN requirement_draft.op IS
    'MOD-118 M4 D1: new, amend, withdraw or split; decides which other columns the row carries.';
COMMENT ON COLUMN requirement_draft.project_id IS
    'MOD-118 M4 D1: the owner the draft changes: the scope or project a new lives under, the '
    'target''s owner for an amend or a withdraw, the parent''s owner for a split; the draft goes '
    'with it.';
COMMENT ON COLUMN requirement_draft.target_id IS
    'MOD-118 M4 D1: the requirement an amend or a withdraw changes, a split splits (the W- '
    'parent) or a new refines; the draft goes with it.';
COMMENT ON COLUMN requirement_draft.base_version IS
    'MOD-118 M4 D1: the version of target_id the agent read: an amend''s and a withdraw''s '
    'compare-and-set token; NULL for a new and a split.';
COMMENT ON COLUMN requirement_draft.body IS
    'MOD-118 M4 D1: an amend''s proposed body; NULL leaves the body as it is; at most 16 KiB.';
COMMENT ON COLUMN requirement_draft.rationale IS
    'MOD-118 M4 D1: an amend''s proposed rationale; NULL leaves it as it is; at most 16 KiB.';
COMMENT ON COLUMN requirement_draft.priority IS
    'MOD-118 M4 D1: an amend''s proposed priority, must or later; NULL leaves it as it is.';
COMMENT ON COLUMN requirement_draft.why IS
    'MOD-118 M4 D1: why the agent proposes it, scrubbed and non-blank; at most 2 KiB.';
COMMENT ON COLUMN requirement_draft.run_id IS
    'MOD-118 M4 D1: the proposing run, an item run; the draft goes with it.';
COMMENT ON COLUMN requirement_draft.step_id IS
    'MOD-118 M4 D1: the proposing step; the draft goes with it.';
COMMENT ON COLUMN requirement_draft.status IS
    'MOD-118 M4 D1: pending, accepted or rejected; decided once.';
COMMENT ON COLUMN requirement_draft.applied_version IS
    'MOD-118 M4 D1: the version an accepted amend or withdraw wrote; NULL otherwise.';
COMMENT ON COLUMN requirement_draft.decided_by IS
    'MOD-118 M4 D1: the person who accepted or rejected it.';
COMMENT ON COLUMN requirement_draft.decided_at IS
    'MOD-118 M4 D1: when it was decided, by the store clock.';
COMMENT ON COLUMN requirement_draft.reason IS
    'MOD-118 M4 D1: a rejection''s reason, trimmed; at most 1 KiB; NULL otherwise.';
COMMENT ON COLUMN requirement_draft.created_at IS
    'MOD-118 M4 D1: when it was proposed, by the store clock (clock_timestamp()).';

COMMENT ON TABLE requirement_draft_part IS
    'MOD-118 M4 D1: one new requirement a new or split draft proposes: the area it is minted in '
    'and its text. A new has exactly one part, a split one to eight, an amend and a withdraw '
    'none (the stores check the count). Not mirrored.';
COMMENT ON COLUMN requirement_draft_part.draft_id IS
    'MOD-118 M4 D1: the draft; the part goes with it.';
COMMENT ON COLUMN requirement_draft_part.position IS
    'MOD-118 M4 D1: 0 to 7, in the order the agent wrote the parts.';
COMMENT ON COLUMN requirement_draft_part.area_id IS
    'MOD-118 M4 D1: the area the requirement is minted in, whose project is the part''s; the '
    'part goes with it.';
COMMENT ON COLUMN requirement_draft_part.body IS
    'MOD-118 M4 D1: the proposed body, scrubbed and non-blank; at most 16 KiB.';
COMMENT ON COLUMN requirement_draft_part.rationale IS
    'MOD-118 M4 D1: the proposed rationale, possibly empty; at most 16 KiB.';
COMMENT ON COLUMN requirement_draft_part.priority IS
    'MOD-118 M4 D1: the proposed priority, must or later.';
COMMENT ON COLUMN requirement_draft_part.minted_id IS
    'MOD-118 M4 D1: the requirement an acceptance minted from this part; NULL before, for a part '
    'a person dropped, and once that requirement is deleted. At most one part per requirement.';
