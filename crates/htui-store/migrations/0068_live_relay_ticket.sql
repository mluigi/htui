-- 0068_live_relay_ticket.sql - MOD-47 M4 (the live relay ticket: a TUI's short-lived, single-use
-- bearer for `GET /v1/live` on `htui server`).
-- Forward-only (R-STO-5). Depends on 0001_init.sql (box).
--
-- The TUI mints a ticket with its own DSN and presents the raw form to the server, which redeems it
-- atomically (one UPDATE). Raw tickets are never stored: only their 64-character lowercase SHA-256
-- hex digests live here. The table is not mirrored in the offline SQLite cache
-- (`MIRRORED_TABLES` is unchanged) and is online-only. No trigger: a ticket is not a run row, so
-- `htui_hint` must not fire.
--
-- Side effect: this migration raises `PgStore::schema_version()` to 68, so every box's SQLite
-- mirror rebuilds once on first start (nothing is mirrored).

CREATE TABLE live_relay_ticket (
    id          UUID PRIMARY KEY,
    ticket_hash TEXT NOT NULL CONSTRAINT uq_live_relay_ticket_hash UNIQUE
                CONSTRAINT chk_live_relay_ticket_hash CHECK (ticket_hash ~ '^[0-9a-f]{64}$'),
    box_id      UUID NOT NULL CONSTRAINT fk_live_relay_ticket_box REFERENCES box(id) ON DELETE CASCADE,
    expires_at  TIMESTAMPTZ NOT NULL,
    consumed_at TIMESTAMPTZ,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT chk_live_relay_ticket_ttl CHECK (expires_at <= created_at + interval '5 minutes')
);

CREATE INDEX idx_live_relay_ticket_expires ON live_relay_ticket (expires_at);

COMMENT ON TABLE live_relay_ticket IS
    'MOD-47 M4: single-use live relay tickets a TUI redeems at the server''s /v1/live; each lives at most five minutes. Online-only, not mirrored.';
COMMENT ON COLUMN live_relay_ticket.id IS
    'MOD-47 M4: UUIDv7 primary key.';
COMMENT ON COLUMN live_relay_ticket.ticket_hash IS
    'MOD-47 M4: 64-char lowercase SHA-256 hex digest of the raw ticket; the raw secret is never stored.';
COMMENT ON COLUMN live_relay_ticket.box_id IS
    'MOD-47 M4: box the ticket was minted for (the TUI''s own machine); deleting the box deletes its tickets.';
COMMENT ON COLUMN live_relay_ticket.expires_at IS
    'MOD-47 M4: expiry by the database clock, at most five minutes after created_at; an expired ticket cannot be redeemed.';
COMMENT ON COLUMN live_relay_ticket.consumed_at IS
    'MOD-47 M4: when the ticket was atomically redeemed; NULL until used.';
COMMENT ON COLUMN live_relay_ticket.created_at IS
    'MOD-47 M4: mint timestamp by the database clock.';
