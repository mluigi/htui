-- 0046_item_drafts.sql - MOD-112 milestone 5 (plan D1). Forward-only (R-STO-5).
--
-- An agent proposes an item through item_create; the proposal is a draft, not an item (R-MCP-2,
-- R-ID-6): it has no key and sits here until a person accepts it, which mints the item (the
-- mint_item SQL, in the acceptance's transaction) and links it to the proposing item, or rejects
-- it. number is the draft:<n> reference every surface prints; status moves pending -> accepted or
-- pending -> rejected once, and the CHECKs tie decided_by/decided_at to a decision, item_id to an
-- acceptance and reason (at most 1 KiB) to a rejection.
--
-- Cascades: a draft goes with its target project and with its proposing run (and step); a
-- deleted kind leaves it kind_id NULL; a deleted item leaves an accepted draft item_id NULL, as
-- history (so chk_item_draft_item is one-directional). step_id is nullable for MOD-135.
--
-- Not mirrored, like indexer_lease (0038) and run_collect (0043): a draft is online coordination
-- state, and R-ID-6 forbids a cache refresh reading unaccepted model text. The cache has no
-- item_draft, MIRRORED_TABLES is unchanged and there is no cache migration;
-- cache_meta.schema_version moves to 46 through PgStore::schema_version(), so each box rebuilds
-- its mirror once on first start. A headless worker never migrates: migrate from a TUI first.

CREATE TABLE item_draft (
    id          UUID PRIMARY KEY,
    number      BIGINT GENERATED ALWAYS AS IDENTITY UNIQUE,
    project_id  UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    kind_id     UUID REFERENCES item_kind(id) ON DELETE SET NULL,
    title       TEXT NOT NULL,
    body        TEXT NOT NULL DEFAULT '',
    run_id      UUID NOT NULL REFERENCES run(id) ON DELETE CASCADE,
    step_id     UUID REFERENCES run_step(id) ON DELETE CASCADE,
    status      TEXT NOT NULL DEFAULT 'pending',
    item_id     UUID REFERENCES item(id) ON DELETE SET NULL,
    decided_by  UUID REFERENCES app_user(id),
    decided_at  TIMESTAMPTZ,
    reason      TEXT,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT chk_item_draft_status  CHECK (status IN ('pending', 'accepted', 'rejected')),
    CONSTRAINT chk_item_draft_decided CHECK ((status = 'pending') = (decided_at IS NULL)
                                         AND (status = 'pending') = (decided_by IS NULL)),
    CONSTRAINT chk_item_draft_item    CHECK (item_id IS NULL OR status = 'accepted'),
    CONSTRAINT chk_item_draft_reason  CHECK (reason IS NULL OR status = 'rejected'),
    CONSTRAINT chk_item_draft_reason_size CHECK (reason IS NULL OR octet_length(reason) <= 1024),
    CONSTRAINT chk_item_draft_title   CHECK (btrim(title) <> '' AND octet_length(title) <= 256),
    CONSTRAINT chk_item_draft_body    CHECK (octet_length(body) <= 16384)
);
CREATE UNIQUE INDEX uq_item_draft_item ON item_draft (item_id) WHERE item_id IS NOT NULL;
CREATE INDEX idx_item_draft_run ON item_draft (run_id, number);
CREATE INDEX idx_item_draft_pending ON item_draft (run_id) WHERE status = 'pending';
-- The other two cascading foreign keys: deleting a step or a project finds its drafts by index.
CREATE INDEX idx_item_draft_step ON item_draft (step_id);
CREATE INDEX idx_item_draft_project ON item_draft (project_id);

COMMENT ON TABLE item_draft IS
    'MOD-112 M5 D1: an item an agent proposed through item_create, which a person accepts '
    '(minting the item) or rejects. Not an item: no key, no item read sees it. Not mirrored.';
COMMENT ON COLUMN item_draft.id IS
    'MOD-112 M5 D1: DraftId, a UUIDv7 minted by the caller.';
COMMENT ON COLUMN item_draft.number IS
    'MOD-112 M5 D1: the draft:<n> reference; short, unique, never reused.';
COMMENT ON COLUMN item_draft.project_id IS
    'MOD-112 M5 D1: the target project; the draft goes with it.';
COMMENT ON COLUMN item_draft.kind_id IS
    'MOD-112 M5 D1: the proposed kind, of the target project; NULL once that kind is deleted.';
COMMENT ON COLUMN item_draft.title IS
    'MOD-112 M5 D1: the proposed title, scrubbed and trimmed; at most 256 bytes.';
COMMENT ON COLUMN item_draft.body IS
    'MOD-112 M5 D1: the proposed body, scrubbed; at most 16 KiB.';
COMMENT ON COLUMN item_draft.run_id IS
    'MOD-112 M5 D1: the proposing run, an item run; the draft goes with it.';
COMMENT ON COLUMN item_draft.step_id IS
    'MOD-112 M5 D1: the proposing step; NULL is reserved for MOD-135.';
COMMENT ON COLUMN item_draft.status IS
    'MOD-112 M5 D1: pending, accepted or rejected; decided once.';
COMMENT ON COLUMN item_draft.item_id IS
    'MOD-112 M5 D1: the item an acceptance minted; NULL before, or once that item is deleted.';
COMMENT ON COLUMN item_draft.decided_by IS
    'MOD-112 M5 D1: the person who accepted or rejected it.';
COMMENT ON COLUMN item_draft.decided_at IS
    'MOD-112 M5 D1: when it was decided, by the store clock.';
COMMENT ON COLUMN item_draft.reason IS
    'MOD-112 M5 D1: a rejection''s reason, trimmed; at most 1 KiB; NULL otherwise.';
COMMENT ON COLUMN item_draft.created_at IS
    'MOD-112 M5 D1: when it was proposed, by the store clock (clock_timestamp()).';
