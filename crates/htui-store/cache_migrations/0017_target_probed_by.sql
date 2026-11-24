-- ------------------------------------------------------------------------------------------------
-- Mirror side of MOD-131 M1 (migrations/0056_target_probed_by.sql; plan P9): target gains
-- probed_by_box_id. Type mapping as 0001_mirror.sql: UUID -> TEXT; no CHECKs and no REFERENCES.
-- CACHE_MIGRATOR runs before the schema_version check, so this must apply on a populated 0016
-- file; schema_version moves to 56 through PgStore::schema_version() and forces a full rebuild,
-- so there is no backfill.
-- ------------------------------------------------------------------------------------------------
ALTER TABLE target ADD COLUMN probed_by_box_id TEXT;
