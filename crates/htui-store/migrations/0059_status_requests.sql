-- 0059_status_requests.sql - MOD-154 (D1). Forward-only (R-STO-5).
--
-- Typed item status requests: an agent proposes moving its item to open, blocked, or closed
-- (optionally with a resolution), and a person accepts or rejects it (or close-out settles it
-- atomically). Online-only coordination state (R-ID-6): not mirrored, no ReadStore read or cache
-- refresh reads status_request. Does not consume item_draft_number_seq.
--
-- cache_meta.schema_version moves to 59 through PgStore::schema_version(), so each box rebuilds
-- its mirror once on first start.

CREATE TABLE status_request (
    id               UUID PRIMARY KEY,
    item_id          UUID NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    run_id           UUID NOT NULL REFERENCES run(id) ON DELETE CASCADE,
    step_id          UUID REFERENCES run_step(id) ON DELETE CASCADE,
    requested_status TEXT NOT NULL,
    resolution       TEXT,
    reason           TEXT NOT NULL,
    status           TEXT NOT NULL DEFAULT 'pending',
    decided_by       UUID REFERENCES app_user(id),
    decided_at       TIMESTAMPTZ,
    decision_reason  TEXT,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT chk_status_request_requested_status CHECK (requested_status IN ('open', 'blocked', 'closed')),
    CONSTRAINT chk_status_request_resolution       CHECK (resolution IS NULL
                                                      OR (requested_status = 'closed'
                                                          AND resolution IN ('done', 'concluded', 'rejected', 'withdrawn', 'superseded', 'duplicate'))),
    CONSTRAINT chk_status_request_reason           CHECK (btrim(reason) <> '' AND octet_length(reason) <= 2048),
    CONSTRAINT chk_status_request_status           CHECK (status IN ('pending', 'accepted', 'rejected')),
    CONSTRAINT chk_status_request_decided          CHECK ((status = 'pending') = (decided_at IS NULL)
                                                      AND (status = 'pending') = (decided_by IS NULL)),
    CONSTRAINT chk_status_request_decision_reason  CHECK (decision_reason IS NULL
                                                      OR (status = 'rejected' AND octet_length(decision_reason) <= 1024))
);
CREATE INDEX idx_status_request_item         ON status_request (item_id, created_at, id);
CREATE INDEX idx_status_request_item_pending ON status_request (item_id) WHERE status = 'pending';
CREATE INDEX idx_status_request_run          ON status_request (run_id, created_at, id);
CREATE INDEX idx_status_request_step         ON status_request (step_id);

COMMENT ON TABLE status_request IS
    'MOD-154 D1: typed item status requests proposed by a run step (open, blocked, or closed) '
    'and decided by a person or settled atomically on close-out. Not mirrored.';
COMMENT ON COLUMN status_request.id IS
    'MOD-154 D1: StatusRequestId, a UUIDv7 minted by the caller.';
COMMENT ON COLUMN status_request.item_id IS
    'MOD-154 D1: the item whose status transition is requested; goes with it.';
COMMENT ON COLUMN status_request.run_id IS
    'MOD-154 D1: the proposing run, an item run; goes with it.';
COMMENT ON COLUMN status_request.step_id IS
    'MOD-154 D1: the proposing step; NULL is reserved for MOD-136 coordinator.';
COMMENT ON COLUMN status_request.requested_status IS
    'MOD-154 D1: open, blocked, or closed.';
COMMENT ON COLUMN status_request.resolution IS
    'MOD-154 D1: optional close-out resolution when requested_status is closed.';
COMMENT ON COLUMN status_request.reason IS
    'MOD-154 D1: why the run requests this status move, trimmed and non-blank; at most 2 KiB.';
COMMENT ON COLUMN status_request.status IS
    'MOD-154 D1: pending, accepted, or rejected; decided once.';
COMMENT ON COLUMN status_request.decided_by IS
    'MOD-154 D1: the person who accepted or rejected it (or closed the item).';
COMMENT ON COLUMN status_request.decided_at IS
    'MOD-154 D1: when it was decided, by the store clock.';
COMMENT ON COLUMN status_request.decision_reason IS
    'MOD-154 D1: a rejection''s reason, trimmed; at most 1 KiB; NULL otherwise.';
COMMENT ON COLUMN status_request.created_at IS
    'MOD-154 D1: when it was proposed, by the store clock (clock_timestamp()).';
