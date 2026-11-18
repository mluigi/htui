-- 0049_liveness_evidence.sql - MOD-43 milestone 3 (plan P2, P3). Forward-only (R-STO-5).
-- Depends on 0001_init.sql (session_event, box) and MOD-41's box.settings.executor key (I-1).
--
-- The Runs pane says whether a run is alive (working, quiet, waiting on you, overdue, unknown,
-- queued with or without a worker). Two stamps carry the evidence, both on the server's clock, so
-- no age the pane shows depends on any box's clock:
--
-- session_event.stored_at: when the row reached the server. The default is set by a second
-- statement on purpose: a volatile default given in ADD COLUMN rewrites the table, set afterwards
-- it does not. Every row stored before this migration stays NULL and reads as "no stored event";
-- every later insert is stamped, append_events' explicit column list included.
--
-- box.executor_seen_at: the last beat by the process that is this box's executor
-- (box.settings.executor, missing key = tui). touch_box stamps it only when the beating role is
-- that executor, so a TUI open on a worker box does not make the box's queued runs look served.
--
-- A headless worker never migrates: until the database reaches 49 a worker cannot start, and a
-- worker binary from before 49 never stamps executor_seen_at, so its box reads "never seen"
-- until that binary is upgraded too.
--
-- Not mirrored: liveness is read Online only, and the mirror selects named columns. No new
-- table. cache_meta.schema_version moves to 49 through PgStore::schema_version(), so each box
-- rebuilds its mirror once on first start.

ALTER TABLE session_event ADD COLUMN stored_at TIMESTAMPTZ;
ALTER TABLE session_event ALTER COLUMN stored_at SET DEFAULT clock_timestamp();

ALTER TABLE box ADD COLUMN executor_seen_at TIMESTAMPTZ;

COMMENT ON COLUMN session_event.stored_at IS
    'MOD-43 M3 (P2): when the row reached the server, on its clock (clock_timestamp() at the '
    'insert). NULL on every row stored before 0049: no stored event. The Runs pane reads a '
    'step''s newest stamp as its last sign of work.';
COMMENT ON COLUMN box.executor_seen_at IS
    'MOD-43 M3 (P3): last beat by the process that is this box''s executor '
    '(settings.executor, missing = tui), on the server''s clock. NULL = never seen. The Runs '
    'pane reads it to tell a queued run waiting for a live executor from one with no worker.';
