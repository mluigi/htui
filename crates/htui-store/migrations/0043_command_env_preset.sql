-- 0043_command_env_preset.sql - MOD-127 milestone 3 (D3, D4, D5, D10). Forward-only (R-STO-5).
--
-- command is the registry of named instructions a step's prompt inlines, so the person (or an
-- item) can call one as /<name>; env_preset is the registry of named sets of environment entries
-- a step's agent is started with. Both are one global row per name, like mcp_server: no versions,
-- an edit is a compare-and-set on updated_at. An env_preset entry holds a secret by reference, as
-- mcp_server.env does: {"literal": ..} or {"secret": <name>}, the value never stored. A started run
-- reads both only from its graph_snapshot, so editing or deleting a row never changes a started run.
--
-- toolbox_binding takes the third and fourth kinds. Its ref_id has no foreign key (0041), so the
-- write path checks the referent exists and each delete removes its attachments in the same
-- transaction. A command or env_preset attachment has mcp_server's shape: pinned_version stays
-- NULL, activation is always or off, and globs and languages are empty (toolbox_binding_entry_shape,
-- beside the kept toolbox_binding_mcp_shape).
--
-- run_step.trim_record is restated for record v 7, which gains command_choices[] and
-- env_choices[]. Neither table is mirrored (skills are not). One forward step, run before the new
-- binary uses the tables.

CREATE TABLE command (
    id          UUID        PRIMARY KEY,
    name        TEXT        NOT NULL CONSTRAINT command_name_key UNIQUE,
    description TEXT        NOT NULL DEFAULT '',
    -- Not btrim(body) <> '': btrim trims spaces only, so a body of line breaks would pass.
    body        TEXT        NOT NULL CONSTRAINT command_body_check CHECK (body ~ '\S'),
    created_by  UUID        NOT NULL REFERENCES app_user(id),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- No DEFAULT '[]' on entries: an empty list always fails the CHECK.
CREATE TABLE env_preset (
    id          UUID        PRIMARY KEY,
    name        TEXT        NOT NULL CONSTRAINT env_preset_name_key UNIQUE,
    description TEXT        NOT NULL DEFAULT '',
    entries     JSONB       NOT NULL CONSTRAINT env_preset_entries_check
                            CHECK (jsonb_array_length(entries) > 0),
    created_by  UUID        NOT NULL REFERENCES app_user(id),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- 0001's set_updated_at, BEFORE UPDATE only (0042_mcp_server.sql's shape).
CREATE TRIGGER trg_command_updated_at BEFORE UPDATE ON command
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();
CREATE TRIGGER trg_env_preset_updated_at BEFORE UPDATE ON env_preset
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

ALTER TABLE toolbox_binding
    DROP CONSTRAINT toolbox_binding_kind_check,
    ADD CONSTRAINT toolbox_binding_kind_check
        CHECK (kind IN ('skill', 'mcp_server', 'command', 'env_preset')),
    ADD CONSTRAINT toolbox_binding_entry_shape CHECK (
        kind NOT IN ('command', 'env_preset')
        OR (pinned_version IS NULL
            AND activation IN ('always', 'off')
            AND cardinality(globs) = 0
            AND cardinality(languages) = 0)
    );

COMMENT ON TABLE command IS
    'MOD-127 M3 D3: a named instruction a step''s prompt inlines, attached by toolbox_binding rows '
    'of kind command. One row, no versions. Not mirrored.';
COMMENT ON COLUMN command.name IS
    '1-64 of a-z, 0-9 and single inner hyphens (the skill rule); the prompt names it /<name>; '
    'checked on write';
COMMENT ON COLUMN command.description IS 'the picker''s one-liner; may be empty';
COMMENT ON COLUMN command.body IS
    'the instruction, inlined whole into the prompt and never trimmed; not blank, at most 32 KiB, '
    'checked on write';
COMMENT ON COLUMN command.updated_at IS 'the compare-and-set token of an edit';

COMMENT ON TABLE env_preset IS
    'MOD-127 M3 D4: a named set of environment entries a step''s agent is started with, attached by '
    'toolbox_binding rows of kind env_preset. One row, no versions. Not mirrored.';
COMMENT ON COLUMN env_preset.name IS
    'a-z start, then a-z, 0-9, _ or -, at most 32 bytes; checked on write';
COMMENT ON COLUMN env_preset.description IS 'the picker''s one-liner; may be empty';
COMMENT ON COLUMN env_preset.entries IS
    'ordered [[name, {"literal": text} | {"secret": project-secret name}], ..], at least one; a '
    'literal under a name that looks secret is refused on write, and the value of a secret is '
    'substituted only when a launch spec is built, never stored';
COMMENT ON COLUMN env_preset.updated_at IS 'the compare-and-set token of an edit';

COMMENT ON COLUMN toolbox_binding.kind IS
    'the entry kind: skill, mcp_server, command or env_preset; a row of any kind but skill has no '
    'pin, no globs and is always or off';

COMMENT ON COLUMN run_step.trim_record IS
  'ANA-5 5.1 as amended by MOD-9 D42 and D118, MOD-33, MOD-163 and MOD-127: {v, template, budget, '
  'budget_source, reserve, target, estimator, estimated_before, estimated_after, sections[], '
  'skill_choices[], undigested[], excerpts, notes}, plus memory when a phase step''s run froze '
  'project memory (v 5), mcp_choices[] when the step''s frozen toolbox bound an MCP server (v 6), '
  'and command_choices[] and env_choices[] when it bound a command or an env preset, v 7. '
  'memory is {shown[], total}: shown[] is each memory entry that reached the prompt after trimming, '
  'as {id, version} in render order, empty when the cap or the trim left none, and total is how many '
  'active entries the project had when the run started. mcp_choices[] is every server the frozen '
  'toolbox bound, ordered by server name bytes, each {server, name, level, activation, active, '
  'outcome} with outcome rendered, or {skipped: off | agent_unsupported | transport_unsupported | '
  'reserved_name | {secret_missing: <name of the project secret>}}; names only, never a value. '
  'command_choices[] is every command the frozen toolbox bound, ordered by command name bytes, each '
  '{command, name, level, activation, active, outcome} with outcome rendered, or {skipped: off | '
  'not_placed}. env_choices[] is every env preset the frozen toolbox bound, in the order applied '
  '(level ascending, then name bytes), each {preset, name, level, activation, active, outcome, '
  'keys[]} with outcome applied, or {skipped: off | {secret_missing: <name of the project '
  'secret>}}, and keys[] each {key, from, replaced_by}: from is literal or {secret: <name>}, '
  'replaced_by the name of the later preset that set the key, or null; names only, never a value. '
  'undigested[] names every span rendered into the prompt but excluded from prompt_digest: '
  'box.hostname, or empty. skill_choices[] is every candidate skill, ordered by position then '
  'name, each {skill, name, version, level, activation, active, reason} with reason always, '
  'matched, no_match, off, no_path, missing_version or not_placed (ANA-22 6 item 8); a matched '
  'choice adds path, <repo>:<path>, the first matching file in repo then path byte order. A v 6 '
  'record, written before 0043, has no command_choices or env_choices; a v 5 record, written '
  'before 0042, has no mcp_choices; a v 4 record, written before 0026, has no memory and its '
  'prompt carried none; a v 3 record, written before 0010, has no undigested and digested the '
  'hostname; a v 2 record, written before 0008, has no matched or no_match; a v 1 record, written '
  'before 0007, has no skill_choices. Canonical; the prompt payload sections[] array is its '
  'abridged projection. Written at stage 3 by set_step_prompt, before the session starts.';
