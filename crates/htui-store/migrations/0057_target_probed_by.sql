-- 0057_target_probed_by.sql - MOD-131 milestone 1 (plan P9). Forward-only (R-STO-5). Depends on
-- 0040_execution_targets.sql (target, box) and 0053_target_image_digest.sql (image_digest).
--
-- Any box drives an ssh target (PRD D1), so the box that ran a target's last probe is no longer
-- implied by the binding: target.probed_by_box_id records it. WriteStore::record_target_probe
-- writes it with probed_at, a good probe and a failed one alike, so it is never set without
-- probed_at (chk_target_probed_by). Every reference is ON DELETE RESTRICT (0040's house rule).
--
-- An ssh target's bound box is the remote machine itself, with no image, so its probe carries no
-- digest (chk_target_ssh_no_digest). The store refuses both shapes in code before the statement;
-- the CHECKs back it.
--
-- target is mirrored, so cache migration 0017_target_probed_by.sql adds the column to the mirror;
-- schema_version moves to 57 through PgStore::schema_version() and every box rebuilds its mirror
-- once.

ALTER TABLE target ADD COLUMN probed_by_box_id UUID
    CONSTRAINT fk_target_probed_by REFERENCES box(id) ON DELETE RESTRICT;
ALTER TABLE target ADD CONSTRAINT chk_target_probed_by
    CHECK (probed_by_box_id IS NULL OR probed_at IS NOT NULL);
ALTER TABLE target ADD CONSTRAINT chk_target_ssh_no_digest
    CHECK (kind <> 'ssh' OR image_digest IS NULL);

COMMENT ON COLUMN target.probed_by_box_id IS
    'MOD-131 M1 (P9): the box that ran the last probe through this target, good or failed. NULL '
    'until the first probe; never set without probed_at.';
