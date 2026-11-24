-- 0056_bundle.sql - MOD-128 milestone 1 (plan D5, D13). Forward-only (R-STO-5).
--
-- The tools catalogue's desired state: which catalogue entries a database has seeded, the
-- mcp_server row each of their mcp_server parts owns, and each project's switches. The entries'
-- definitions stay compiled into htui (htui_core::model::bundle::bundled); no definition JSON is
-- stored, so a fleet of mixed htui versions never rewrites one back and forth.
--
-- Maintainer decision D-A: desired state only. No run reads these tables until MOD-177 adds the
-- admission check; nothing here changes what a run is given.
--
-- bundle_entry: one row per catalogue entry a seed stored, at the catalogue revision it was last
-- seeded at. PgStore's bootstrap seeds the bundled catalogue at connect; a stored revision above
-- this build's is a newer htui's and is left as it is.
--
-- bundle_part: the mcp_server row an entry's mcp_server part owns (only that part kind becomes a
-- row). The seed creates the row and links it, never adopting a person's row of the same name.
-- An owned row refuses delete, edit and attachment in both stores; fk_bundle_part_server is ON
-- DELETE RESTRICT as the backstop (Postgres 18 answers 23001). uq_bundle_part_server: one owner
-- per row.
--
-- bundle_switch: a project's deviation from an entry's default (part NULL) or from one of its
-- linked parts' defaults. Stored only as a deviation: returning to the default deletes the row.
-- uq_bundle_switch is NULLS NOT DISTINCT, so an entry has one entry switch per project.
-- fk_bundle_switch_part (MATCH SIMPLE: a NULL part skips it) holds a part switch to a linked
-- part, and goes with it. A project delete cascades its switches; no other delete reaches these
-- tables.
--
-- Not mirrored, like component_kind (0054): the Tools view reads them online only.
-- MIRRORED_TABLES is unchanged and there is no cache migration; cache_meta.schema_version moves
-- to 56 through PgStore::schema_version(), so each box rebuilds its mirror once on first start. A
-- headless worker never migrates: migrate from a TUI first.

CREATE TABLE bundle_entry (
    key        TEXT PRIMARY KEY
               CONSTRAINT chk_bundle_entry_key CHECK (key ~ '^[a-z][a-z0-9-]{0,31}$'),
    revision   INTEGER NOT NULL
               CONSTRAINT chk_bundle_entry_revision CHECK (revision >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 0001's set_updated_at, BEFORE UPDATE only (0042_mcp_server.sql's shape).
CREATE TRIGGER trg_bundle_entry_updated_at BEFORE UPDATE ON bundle_entry
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

CREATE TABLE bundle_part (
    entry         TEXT NOT NULL REFERENCES bundle_entry(key) ON DELETE CASCADE,
    part          TEXT NOT NULL
                  CONSTRAINT chk_bundle_part_key CHECK (part ~ '^[a-z][a-z0-9-]{0,31}$'),
    mcp_server_id UUID NOT NULL
                  CONSTRAINT uq_bundle_part_server UNIQUE
                  CONSTRAINT fk_bundle_part_server REFERENCES mcp_server(id) ON DELETE RESTRICT,
    PRIMARY KEY (entry, part)
);

CREATE TABLE bundle_switch (
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    entry      TEXT NOT NULL REFERENCES bundle_entry(key) ON DELETE CASCADE,
    part       TEXT NULL,
    enabled    BOOLEAN NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT uq_bundle_switch UNIQUE NULLS NOT DISTINCT (project_id, entry, part),
    CONSTRAINT fk_bundle_switch_part FOREIGN KEY (entry, part)
        REFERENCES bundle_part(entry, part) ON DELETE CASCADE
);

COMMENT ON TABLE bundle_entry IS
    'MOD-128 M1 D13: a tools catalogue entry a seed stored, at the catalogue revision it was last '
    'seeded at. The definition is compiled into htui, never stored. Not mirrored; no run reads it '
    '(D-A).';
COMMENT ON COLUMN bundle_entry.key IS 'the catalogue key: a-z start, then a-z, 0-9 or -, at most 32 bytes';
COMMENT ON COLUMN bundle_entry.revision IS
    'the catalogue revision last seeded; a revision above this build''s is a newer htui''s and is '
    'left as it is';
COMMENT ON TABLE bundle_part IS
    'MOD-128 M1 D13: the mcp_server row an entry''s mcp_server part owns, created by the seed. An '
    'owned row refuses delete, edit and attachment. Not mirrored.';
COMMENT ON COLUMN bundle_part.entry IS 'the owning entry; the link goes with it';
COMMENT ON COLUMN bundle_part.part IS 'the part key within its entry';
COMMENT ON COLUMN bundle_part.mcp_server_id IS
    'the owned row: one owner per row, and ON DELETE RESTRICT (23001) while the link stands';
COMMENT ON TABLE bundle_switch IS
    'MOD-128 M1 D8, D13: a project''s deviation from an entry''s or a linked part''s default, '
    'stored only while it deviates. Not mirrored; no run reads it (D-A).';
COMMENT ON COLUMN bundle_switch.project_id IS 'the project; its delete cascades its switches';
COMMENT ON COLUMN bundle_switch.entry IS 'the switched entry';
COMMENT ON COLUMN bundle_switch.part IS
    'NULL for the entry''s own switch, else a linked part of the entry (fk_bundle_switch_part)';
COMMENT ON COLUMN bundle_switch.enabled IS 'the desired state, which differs from the default';
