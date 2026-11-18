-- 0048_run_hints.sql - MOD-43 milestone 2 (plan P1). Forward-only (R-STO-5).
-- Depends on 0001_init.sql (run, run_step, session_event), 0011_permission_relay.sql
-- (step_permission, run_command), 0017_follow_up.sql (follow_up_window), 0029_divided_fanout.sql
-- (run_plan), 0039_integration.sql (integration) and 0043_run_collect.sql (run_collect).
--
-- History: the M2 fix round (R1a) added run_collect, integration and run_plan to the row
-- triggers in place, before this migration left its branch; a scratch database that applied the
-- earlier text fails sqlx's checksum and is re-created.
--
-- A box follows a run another box executes by listening on channel htui_hint: every write to a
-- run's rows sends a short hint naming what moved, and the listener re-reads it. A hint carries
-- no data, only addresses, so a lost one costs nothing the poll would not repair. A payload is
-- ASCII and space-separated, with no JSON, at most about 112 bytes (Postgres allows 8000):
--
--   e <item> <run> <step>   rows of session_event landed for <step>
--   r <item> <run>          a row of run, run_step, step_permission, run_command,
--                           follow_up_window, run_collect, integration or run_plan of <run>
--                           was inserted or updated
--
-- <item> is '-' when run.item_id is NULL (a free-standing chat). A notification is sent at
-- commit and Postgres folds identical payloads within one transaction, so two updates of one run
-- in a transaction are one hint.
--
-- htui_hint_events() is statement-level over the NEW TABLE transition, one hint per step a
-- statement inserted rows for: the recorder's INSERT ... ON CONFLICT DO NOTHING sees only the rows
-- it inserted, so a fully conflicting replay or a fenced batch sends nothing. htui_hint_row() is
-- row-level with no column filter: a lease refresh costs one throttled re-read.
--
-- No table is mirrored and no column is added. cache_meta.schema_version becomes 48 through
-- PgStore::schema_version(), so each box rebuilds its mirror once on first start; a headless
-- worker never migrates.

CREATE FUNCTION htui_hint_events() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('htui_hint',
                      concat_ws(' ', 'e', coalesce(r.item_id::text, '-'), s.run_id, s.id))
       FROM (SELECT DISTINCT run_step_id FROM new_rows) n
       JOIN run_step s ON s.id = n.run_step_id
       JOIN run r ON r.id = s.run_id;
    RETURN NULL;
END $$;

CREATE FUNCTION htui_hint_row() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    hint_run  uuid;
    hint_item uuid;
BEGIN
    IF TG_TABLE_NAME = 'run' THEN
        hint_run := NEW.id;
        hint_item := NEW.item_id;
    ELSE
        hint_run := NEW.run_id;
        SELECT r.item_id INTO hint_item FROM run r WHERE r.id = NEW.run_id;
    END IF;
    PERFORM pg_notify('htui_hint',
                      concat_ws(' ', 'r', coalesce(hint_item::text, '-'), hint_run));
    RETURN NULL;
END $$;

CREATE TRIGGER trg_session_event_hint AFTER INSERT ON session_event
    REFERENCING NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION htui_hint_events();

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['run','run_step','step_permission','run_command','follow_up_window',
                           'run_collect','integration','run_plan']
  LOOP EXECUTE format('CREATE TRIGGER trg_%s_hint AFTER INSERT OR UPDATE ON %I
                       FOR EACH ROW EXECUTE FUNCTION htui_hint_row()', t, t);
  END LOOP; END $$;
