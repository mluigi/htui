-- 0066_server_enrolment.sql - MOD-47 M1 (`htui server` enrolment tokens and worker credentials).
-- Forward-only (R-STO-5). Depends on 0001_init.sql (app_user, box) and 0040_execution_targets.sql (target).
--
-- Single-use enrolment tokens and revocable box-scoped worker bearer credentials for enrolled
-- workers (R-STO-1, R-ORCH-12, R-ORCH-15). Raw secrets are never stored in Postgres: only their
-- 64-character lowercase SHA-256 hex digests live here. Neither table is mirrored in the offline
-- SQLite cache (`MIRRORED_TABLES` is unchanged).

CREATE TABLE enrolment_token (
    id                 UUID PRIMARY KEY,
    token_hash         TEXT NOT NULL CONSTRAINT uq_enrolment_token_hash UNIQUE
                       CONSTRAINT chk_enrolment_token_hash CHECK (token_hash ~ '^[0-9a-f]{64}$'),
    label              TEXT NOT NULL DEFAULT '',
    expires_at         TIMESTAMPTZ NOT NULL,
    consumed_at        TIMESTAMPTZ,
    consumed_by_box_id UUID CONSTRAINT fk_enrolment_consumed_box REFERENCES box(id) ON DELETE RESTRICT,
    revoked_at         TIMESTAMPTZ,
    created_by         UUID NOT NULL CONSTRAINT fk_enrolment_created_by REFERENCES app_user(id) ON DELETE RESTRICT,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT chk_enrolment_consumed_pair CHECK ((consumed_at IS NULL) = (consumed_by_box_id IS NULL)),
    CONSTRAINT chk_enrolment_not_both CHECK (NOT (consumed_at IS NOT NULL AND revoked_at IS NOT NULL))
);

CREATE INDEX idx_enrolment_token_expires ON enrolment_token (expires_at);

CREATE TABLE worker_credential (
    id           UUID PRIMARY KEY,
    box_id       UUID NOT NULL CONSTRAINT fk_worker_credential_box REFERENCES box(id) ON DELETE RESTRICT,
    target_id    UUID NOT NULL CONSTRAINT fk_worker_credential_target REFERENCES target(id) ON DELETE RESTRICT,
    key_hash     TEXT NOT NULL CONSTRAINT uq_worker_credential_hash UNIQUE
                 CONSTRAINT chk_worker_credential_hash CHECK (key_hash ~ '^[0-9a-f]{64}$'),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at TIMESTAMPTZ,
    revoked_at   TIMESTAMPTZ
);

CREATE UNIQUE INDEX uq_worker_credential_active_box ON worker_credential (box_id) WHERE revoked_at IS NULL;
CREATE INDEX idx_worker_credential_box ON worker_credential (box_id);

COMMENT ON TABLE enrolment_token IS
    'MOD-47 M1: single-use enrolment tokens for provisioning enrolled boxes without sharing a Postgres DSN. Online-only.';
COMMENT ON COLUMN enrolment_token.id IS
    'MOD-47 M1: UUIDv7 primary key.';
COMMENT ON COLUMN enrolment_token.token_hash IS
    'MOD-47 M1: 64-char lowercase SHA-256 hex digest of the raw enrolment token; raw secret is never stored.';
COMMENT ON COLUMN enrolment_token.label IS
    'MOD-47 M1: operator-supplied label for auditing token issuance.';
COMMENT ON COLUMN enrolment_token.expires_at IS
    'MOD-47 M1: expiration timestamp; expired tokens cannot be redeemed.';
COMMENT ON COLUMN enrolment_token.consumed_at IS
    'MOD-47 M1: timestamp when the token was atomically redeemed; NULL until used.';
COMMENT ON COLUMN enrolment_token.consumed_by_box_id IS
    'MOD-47 M1: box minted when this token was redeemed; set together with consumed_at.';
COMMENT ON COLUMN enrolment_token.revoked_at IS
    'MOD-47 M1: timestamp when an unused token was revoked; mutually exclusive with consumed_at.';
COMMENT ON COLUMN enrolment_token.created_by IS
    'MOD-47 M1: app_user who minted the token; enrolled boxes inherit this user.';
COMMENT ON COLUMN enrolment_token.created_at IS
    'MOD-47 M1: creation timestamp.';

COMMENT ON TABLE worker_credential IS
    'MOD-47 M1: revocable box-scoped bearer keys for enrolled workers (R-STO-1). Online-only.';
COMMENT ON COLUMN worker_credential.id IS
    'MOD-47 M1: UUIDv7 primary key.';
COMMENT ON COLUMN worker_credential.box_id IS
    'MOD-47 M1: box authorized by this credential; at most one non-revoked credential per box.';
COMMENT ON COLUMN worker_credential.target_id IS
    'MOD-47 M1: enrolled target row bound to box_id at enrolment.';
COMMENT ON COLUMN worker_credential.key_hash IS
    'MOD-47 M1: 64-char lowercase SHA-256 hex digest of the opaque worker bearer key.';
COMMENT ON COLUMN worker_credential.created_at IS
    'MOD-47 M1: enrolment timestamp.';
COMMENT ON COLUMN worker_credential.last_used_at IS
    'MOD-47 M1: database timestamp of the latest authenticated worker request.';
COMMENT ON COLUMN worker_credential.revoked_at IS
    'MOD-47 M1: revocation timestamp; NULL while active.';
