-- 0050_memory_revalidation.sql - MOD-166 milestone 2 (plan D1, D3, D4). Forward-only (R-STO-5).
-- Depends on 0046_memory_freshness.sql (memory_entry's suspicion columns, the revision author
-- CHECK) and 0033_memory_capture.sql (chk_run_step_stage).
--
-- A run's end re-validates the project's suspect entries in one more stage row, after capture
-- (D1): key 'revalidate' at position -5. chk_run_step_stage binds the stage keys and the reserved
-- positions, and the engine's is_capture_row matches on the key alone, so a second row under
-- 'capture' would be taken for the capture row at the next end. The CHECK is restated at -5..-1
-- with five keys; nothing binds a key to its position, as before.
--
-- memory_entry.suspect_note is why a re-validation turn declined to act on a suspect entry (a
-- person's, a trusted one, or one the model would amend or retire but may not): at most 300
-- characters, set only on a suspect entry (chk_memory_entry_suspect_note). An entry with a note is
-- not offered to the next turn (D3), so a person's suspect entry does not burn tokens every run;
-- any other revise clears it in the same statement, so the next re-confirm, amend, trust mark,
-- retire or supersede brings the entry back into play. It is a column on memory_entry, not a
-- table: one note per entry, read and written whole.
--
-- A revision the model writes has no author (as the sweep's, 0046 Q1): chk_memory_entry_revision_author
-- allows NULL for three more reasons, revalidated (a re-confirm), revalidation_retired and
-- revalidation_declined.
--
-- Not mirrored: memory is not mirrored (MOD-163 D7), and run_step is read through named columns,
-- so no cache migration. cache_meta.schema_version moves to 50 through PgStore::schema_version(),
-- so each box rebuilds its mirror once on first start; a headless worker never migrates: migrate
-- from the TUI first.
-- --------------------------------------------------------------------------------------------
-- 1. run_step: the revalidate stage at -5
-- --------------------------------------------------------------------------------------------
ALTER TABLE run_step DROP CONSTRAINT chk_run_step_stage;
ALTER TABLE run_step ADD CONSTRAINT chk_run_step_stage
    CHECK ((role = 'stage') = (position < 0)
           AND (role <> 'stage'
                OR (position BETWEEN -5 AND -1
                    AND node_key IS NOT NULL
                    AND node_key IN ('revalidate','capture','pick','prepare','collect'))));

-- --------------------------------------------------------------------------------------------
-- 2. memory_entry: why a re-validation turn left a suspect entry alone
-- --------------------------------------------------------------------------------------------
ALTER TABLE memory_entry
    ADD COLUMN suspect_note TEXT,
    ADD CONSTRAINT chk_memory_entry_suspect_note CHECK (
        suspect_note IS NULL
        OR (state = 'suspect' AND char_length(suspect_note) BETWEEN 1 AND 300));

-- --------------------------------------------------------------------------------------------
-- 3. memory_entry_revision: the model's revisions have no author
-- --------------------------------------------------------------------------------------------
ALTER TABLE memory_entry_revision DROP CONSTRAINT chk_memory_entry_revision_author;
ALTER TABLE memory_entry_revision ADD CONSTRAINT chk_memory_entry_revision_author CHECK (
    author_id IS NOT NULL
    OR reason IN ('suspect_pin','suspect_requirement','suspect_usage','auto_retired',
                  'revalidated','revalidation_retired','revalidation_declined'));

-- --------------------------------------------------------------------------------------------
-- 4. Comments (pinned verbatim by tests/migrations.rs's MOD166_M2_COLUMN_COMMENTS)
-- --------------------------------------------------------------------------------------------
COMMENT ON COLUMN memory_entry.suspect_note IS
    'MOD-166 M2 D3: why a re-validation turn declined to act on this suspect entry, 1 to 300 '
    'characters; NULL on every other entry. A noted entry is not offered to the next turn; any '
    'other revise clears the note.';
COMMENT ON COLUMN memory_entry_revision.author_id IS
    'MOD-166 Q1, M2 D4: the person who wrote the revision; NULL only on a revision the freshness '
    'sweep or a re-validation turn wrote (suspect_pin, suspect_requirement, suspect_usage, '
    'auto_retired, revalidated, revalidation_retired, revalidation_declined).';
