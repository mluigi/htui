-- 0053_target_image_digest.sql - MOD-44 milestone 1 (plan P12). Forward-only (R-STO-5). Depends
-- on 0040_execution_targets.sql (target).
--
-- A docker target's probe records which image its container ran: target.image_digest, the image
-- id docker answers (sha256: and 64 lowercase hex). WriteStore::record_target_probe writes it with
-- probed_at and probe_error, in one transaction with the bound box's probe: a good probe sets it
-- and clears probe_error, a failed one sets probe_error and keeps it. The local target runs on the
-- box that starts the run and is never probed through, so it never holds one
-- (chk_target_local_no_digest). The store refuses both shapes in code before the statement; the
-- CHECKs back it.
--
-- target is mirrored, so cache migration 0016_target_image_digest.sql adds the column to the
-- mirror; schema_version moves to 53 through PgStore::schema_version() and every box rebuilds its
-- mirror once.

ALTER TABLE target ADD COLUMN image_digest TEXT CONSTRAINT chk_target_image_digest
    CHECK (image_digest IS NULL OR image_digest ~ '^sha256:[0-9a-f]{64}$');
ALTER TABLE target ADD CONSTRAINT chk_target_local_no_digest
    CHECK (kind <> 'local' OR image_digest IS NULL);

COMMENT ON COLUMN target.image_digest IS
    'MOD-44 M1 (P12): the id (sha256: and 64 lowercase hex) of the image the last good probe '
    'through this target ran in. A failed probe keeps it; NULL until the first good probe, and '
    'always on the local target.';
