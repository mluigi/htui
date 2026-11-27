-- 0062_coordinator_runs.sql - MOD-136 M1 T1 (plan S1, S2, S6). Forward-only (R-STO-5).
--
-- A run can be a coordinator turn (R-ORCH-14): run.kind 'coordinator', declared after 'chat' in
-- RunKind::ALL. It names no item (chk_run_coordinator_itemless: kind 'coordinator' implies
-- item_id NULL) and is owned by a project or by a workspace's scope row, whose project_id the run
-- carries either way (run.project_id; run.workspace_id says which workspace, when it is a
-- workspace's). run_kind_check is dropped and re-added under the same name with 'coordinator'
-- after 'chat'.
--
-- One live coordinator turn per owner (plan D4): uq_run_coordinator_live indexes project_id of the
-- coordinator runs at the live statuses, the set RunStatus::is_active names and uq_run_item_live
-- (0024, 0052) already counts, 'stopped' and 'waiting' included. The scope row's project_id makes
-- it one per workspace too. uq_run_item_live is untouched: it covers graph runs only.
--
-- activity_event_write (0036) flags an event's run as a conversation (activity_event.chat) when
-- the run is item-less: 'chat' as before, and now 'coordinator' too, so the feed replays a
-- coordinator turn's step rather than marking it deleted (S6). The body is 0036's, verbatim,
-- except for that flag.
--
-- The mirror has no CHECK on run.kind and gains no column, so there is no cache migration.
-- schema_version becomes 62, so each box rebuilds its mirror once on first start. A headless
-- worker never migrates: migrate from a TUI first.

ALTER TABLE run DROP CONSTRAINT run_kind_check;
ALTER TABLE run ADD CONSTRAINT run_kind_check CHECK (kind IN ('graph','chat','coordinator'));

ALTER TABLE run ADD CONSTRAINT chk_run_coordinator_itemless
    CHECK (kind <> 'coordinator' OR item_id IS NULL);

CREATE UNIQUE INDEX uq_run_coordinator_live ON run (project_id)
    WHERE kind = 'coordinator' AND status IN ('queued','running','awaiting_approval','stopped','waiting');

-- One event of p_kind about p_subject, for p_user (0036), with the chat flag widened (S6): an
-- item-less conversation is a chat or a coordinator turn, every kind but 'graph'.
CREATE OR REPLACE FUNCTION activity_event_write(
    p_kind TEXT,
    p_user UUID,
    p_subject UUID,
    p_run_id UUID,
    p_item_id UUID,
    p_step_id UUID,
    p_permission_id UUID,
    p_text TEXT
) RETURNS void AS $$
DECLARE
    v_run          run%ROWTYPE;
    v_item         item%ROWTYPE;
    v_project_id   UUID;
    v_workspace_id UUID;
    v_slug         TEXT;
    v_step_name    TEXT;
BEGIN
    IF p_run_id IS NOT NULL THEN
        SELECT * INTO v_run FROM run WHERE id = p_run_id;
    END IF;
    IF COALESCE(p_item_id, v_run.item_id) IS NOT NULL THEN
        SELECT * INTO v_item FROM item WHERE id = COALESCE(p_item_id, v_run.item_id);
    END IF;
    v_project_id := COALESCE(v_run.project_id, v_item.project_id);

    -- Plan D5: the run's recorded workspace, the scope row's owner, the only workspace, or NULL.
    v_workspace_id := v_run.workspace_id;
    IF v_workspace_id IS NULL THEN
        SELECT owner_workspace_id INTO v_workspace_id FROM project WHERE id = v_project_id;
    END IF;
    IF v_workspace_id IS NULL THEN
        SELECT (array_agg(wp.workspace_id))[1] INTO v_workspace_id
          FROM workspace_project wp
         WHERE wp.project_id = v_project_id
        HAVING count(*) = 1;
    END IF;

    SELECT slug INTO v_slug FROM project WHERE id = v_project_id;
    IF p_step_id IS NOT NULL THEN
        SELECT phase_name INTO v_step_name FROM run_step WHERE id = p_step_id;
    END IF;

    INSERT INTO activity_event (user_id, kind, workspace_id, project_id, project_slug, item_id,
                                item_key, run_id, chat, step_id, step_name, permission_id, text,
                                subject)
    VALUES (p_user, p_kind, v_workspace_id, v_project_id, COALESCE(v_slug, ''), v_item.id,
            CASE WHEN v_item.id IS NOT NULL THEN v_item.key_prefix || '-' || v_item.key_number END,
            v_run.id, COALESCE(v_run.kind <> 'graph', false), p_step_id, v_step_name,
            p_permission_id, left(COALESCE(p_text, ''), 500), p_subject)
    ON CONFLICT (txid, kind, subject) DO NOTHING;
END
$$ LANGUAGE plpgsql;

COMMENT ON CONSTRAINT run_kind_check ON run IS
    'MOD-136 S2: a run is a graph run, a chat or a coordinator turn.';
COMMENT ON CONSTRAINT chk_run_coordinator_itemless ON run IS
    'MOD-136 S2: a coordinator turn names no item; it belongs to a project or a workspace''s '
    'scope row.';
COMMENT ON INDEX uq_run_coordinator_live IS
    'MOD-136 D4: one live coordinator turn per owner (the project, or the workspace''s scope row); '
    'the live statuses are RunStatus::is_active''s.';
COMMENT ON FUNCTION activity_event_write(TEXT, UUID, UUID, UUID, UUID, UUID, UUID, TEXT) IS
    'MOD-122 M3 plan D3, MOD-136 S6: one activity event; chat is true for every item-less run '
    '(a chat or a coordinator turn).';
