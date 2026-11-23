-- ------------------------------------------------------------------------------------------------
-- Mirror side of MOD-44 M1 (migrations/0053_target_image_digest.sql; plan P12): target gains
-- image_digest. Type mapping as 0001_mirror.sql: TEXT -> TEXT; no CHECKs. CACHE_MIGRATOR runs
-- before the schema_version check, so this must apply on a populated 0015 file; schema_version
-- moves to 53 through PgStore::schema_version() and forces a full rebuild, so there is no
-- backfill.
-- ------------------------------------------------------------------------------------------------
ALTER TABLE target ADD COLUMN image_digest TEXT;
