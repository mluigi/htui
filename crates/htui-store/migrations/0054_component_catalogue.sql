-- 0054_component_catalogue.sql - MOD-117 milestone 1 (plan D4). Forward-only (R-STO-5).
--
-- The component catalogue: the kinds of infrastructure component a project can run (a database,
-- a cache, a cloud emulator), each one JSONB spec, and the state of the catalogue last applied.
--
-- component_kind: slug is the merge key (uq_component_kind_slug) and is never edited. spec is
-- ComponentKindSpec (all of a kind but its slug); component_type copies spec.component_type for
-- its CHECK and the list order. origin 'bundled' rows came from a catalogue file and carry base, the file's spec last
-- applied (versions as written into spec), so an untouched kind has spec = base and edited is
-- false; origin 'user' rows were added by a person and have no base (chk_component_kind_base).
-- spec_format is the COMPONENT_SPEC_FORMAT of the htui that last wrote the row: a row from a
-- newer htui is read with its unknown fields dropped and never rewritten. A later spec field is
-- a serde default, never a migration.
--
-- component_catalogue: one row (singleton), written by the first apply (PgStore's bootstrap seeds
-- the bundled file at connect): the revision last applied, its source, when an apply last ran,
-- and the published URL (NULL = the build's PUBLISHED_CATALOGUE_URL), set in Settings ›
-- Catalogue.
--
-- Both tables are global (no project, workspace or box), so no delete reaches them. Not
-- mirrored, like item_draft (0050): Settings › Catalogue reads them online only, and M2's
-- components snapshot the spec they were made from. MIRRORED_TABLES is unchanged and there is no
-- cache migration; cache_meta.schema_version moves to 54 through PgStore::schema_version(), so
-- each box rebuilds its mirror once on first start. A headless worker never migrates: migrate
-- from a TUI first.

CREATE TABLE component_kind (
    id             UUID PRIMARY KEY,
    slug           TEXT NOT NULL,
    component_type TEXT NOT NULL,
    origin         TEXT NOT NULL,
    spec           JSONB NOT NULL,
    spec_format    SMALLINT NOT NULL,
    base           JSONB,
    edited         BOOLEAN GENERATED ALWAYS AS (base IS NOT NULL AND spec <> base) STORED,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT uq_component_kind_slug    UNIQUE (slug),
    CONSTRAINT chk_component_kind_slug   CHECK (slug ~ '^[a-z0-9][a-z0-9-]{0,39}$'),
    CONSTRAINT chk_component_kind_type   CHECK (component_type IN
        ('database', 'cache', 'queue', 'cloud_emulator', 'object_storage', 'search',
         'custom_image')),
    CONSTRAINT chk_component_kind_origin CHECK (origin IN ('bundled', 'user')),
    CONSTRAINT chk_component_kind_spec   CHECK (jsonb_typeof(spec) = 'object'),
    CONSTRAINT chk_component_kind_format CHECK (spec_format >= 1),
    CONSTRAINT chk_component_kind_base   CHECK ((origin = 'bundled') = (base IS NOT NULL))
);

CREATE TABLE component_catalogue (
    singleton  BOOLEAN PRIMARY KEY DEFAULT true,
    revision   INTEGER NOT NULL,
    source     TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    url        TEXT,
    CONSTRAINT chk_component_catalogue_singleton CHECK (singleton),
    CONSTRAINT chk_component_catalogue_revision  CHECK (revision >= 0),
    CONSTRAINT chk_component_catalogue_source    CHECK (source IN ('bundled', 'published'))
);
