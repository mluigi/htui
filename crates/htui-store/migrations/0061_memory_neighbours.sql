-- 0061_memory_neighbours.sql - MOD-167 milestone 2 (plan S1, S2). Forward-only (R-STO-5). Depends on
-- 0022_memory.sql (memory_entry) and takes the collection shape of 0038_indexer_lease.sql.
--
-- memory_neighbour_check is the near-duplicate check of one memory entry: when the indexer of a
-- workspace's collection has filled the entry's point, it asks Qdrant for the entries nearest to it
-- and records the answer here, one row per (entry, version, collection). An older version's row
-- stays (MOD-169 reads the history); recording the same key again replaces the row. embedder is
-- the EmbedderIdentity of the model the collection held, as serde_json writes it: a check counts
-- as done only for that exact value, so a collection rebuilt under another model is checked again.
-- neighbours is a JSON array of {"entry": <uuid>, "cosine": <number>}, highest cosine first.
--
-- The rows are derived data and go with their entry (ON DELETE CASCADE). A neighbour's id inside
-- the array carries no foreign key: a gone neighbour is left out when read. A neighbour is a
-- candidate for a person to judge; nothing reads cosine to write an entry's state, kind or text
-- (R-STO-8).
--
-- Not mirrored (PRD D5): the cache has no memory_neighbour_check, MIRRORED_TABLES is unchanged and
-- there is no cache migration; cache_meta.schema_version moves to 61 through
-- PgStore::schema_version(), so each box rebuilds its mirror once on first start. A headless
-- worker never migrates: migrate from a TUI first.

CREATE TABLE memory_neighbour_check (
    entry_id   UUID        NOT NULL
               CONSTRAINT fk_memory_neighbour_check_entry
               REFERENCES memory_entry(id) ON DELETE CASCADE,
    version    INTEGER     NOT NULL,
    collection TEXT        NOT NULL
               CONSTRAINT chk_memory_neighbour_check_collection
               CHECK (collection ~ '^htui_(global|ws_[0-9a-f]{32})$'),
    embedder   JSONB       NOT NULL,
    neighbours JSONB       NOT NULL
               CONSTRAINT chk_memory_neighbour_check_neighbours
               CHECK (jsonb_typeof(neighbours) = 'array'),
    checked_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (entry_id, version, collection)
);

COMMENT ON TABLE memory_neighbour_check IS
    'MOD-167 M2 S1: the near-duplicate check of a memory entry, one row per (entry, version, '
    'collection), written by the indexer of the collection''s lease holder. Candidates for a '
    'person to judge, by raw cosine; nothing acts on them (R-STO-8). Not mirrored (D5).';
COMMENT ON COLUMN memory_neighbour_check.embedder IS
    'MOD-167 M2 S2: the EmbedderIdentity of the model the collection held when the check was '
    'made, as serde_json writes it; a check counts as done only for that exact value.';
COMMENT ON COLUMN memory_neighbour_check.neighbours IS
    'MOD-167 M2 S1: a JSON array of {"entry": uuid, "cosine": number}, highest cosine '
    'first, never floored; candidates for a person to judge, nothing acts on them (R-STO-8).';
