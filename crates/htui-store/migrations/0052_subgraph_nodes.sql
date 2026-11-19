-- 0052_subgraph_nodes.sql - MOD-143 T1 (plan S1, S2, S4, S6). Forward-only (R-STO-5).
--
-- A run can be 'waiting' (S1): parked at a subgraph node while its child runs work. A waiting run
-- is live, holds no slot (claim_run's slot counts 'running' only) but keeps its trees, so it still
-- refuses an overlapping scope, except for its own children (S9); it has no finished_at, and its
-- item reads 'running' (S2). run_status_check is dropped and re-added under the same name with
-- 'waiting' after 'stopped', the order RunStatus::ALL follows. uq_run_item_live (0024) and
-- activity_item_update() (0036) count every live status, so both are re-created with 'waiting'.
--
-- A child run names the subgraph step it runs under (S4): run.parent_run_id and
-- run.parent_step_id, both or neither (chk_run_parent_pair). One composite foreign key onto
-- 0029's uq_run_step_run_id (run_id, id) proves both that the step exists and that it belongs to
-- that parent run; run_step.run_id already references run, so parent_run_id needs no key of its
-- own. ON DELETE SET NULL clears both columns, which the pair CHECK accepts. A step runs one child
-- per item (uq_run_parent_step_item). idx_run_parent_run serves child_runs, idx_run_waiting_box
-- the worker's pending wakes.
--
-- A step_graph_phase can be a subgraph node (S6): subgraph_graph_id names the graph its children
-- run, subgraph_source where the children come from ('children' ships, 'planner' is stored and
-- refused at resolve, MOD-140). Both or neither. A subgraph node does not split and is not a
-- palette node (fan_out 1 then follows from ck_phase_split_fan_out), and never names its own
-- graph. The key is NO ACTION, so a project delete that cascades both graphs passes.
--
-- The mirror gains run.parent_run_id and run.parent_step_id in
-- cache_migrations/0015_subgraph_runs.sql; step_graph is not mirrored. schema_version becomes 52,
-- so each box rebuilds its mirror once on first start. A headless worker never migrates: migrate
-- from a TUI first.

ALTER TABLE run DROP CONSTRAINT run_status_check;
ALTER TABLE run ADD CONSTRAINT run_status_check CHECK (status IN
    ('queued','running','awaiting_approval','stopped','waiting','done','failed','cancelled'));

ALTER TABLE run
    ADD COLUMN parent_run_id  UUID NULL,
    ADD COLUMN parent_step_id UUID NULL,
    ADD CONSTRAINT fk_run_parent_step FOREIGN KEY (parent_run_id, parent_step_id)
        REFERENCES run_step (run_id, id) ON DELETE SET NULL,
    ADD CONSTRAINT chk_run_parent_pair CHECK ((parent_run_id IS NULL) = (parent_step_id IS NULL)),
    ADD CONSTRAINT uq_run_parent_step_item UNIQUE (parent_step_id, item_id);

CREATE INDEX idx_run_parent_run ON run (parent_run_id) WHERE parent_run_id IS NOT NULL;
CREATE INDEX idx_run_waiting_box ON run (executing_box_id) WHERE status = 'waiting';

DROP INDEX uq_run_item_live;
CREATE UNIQUE INDEX uq_run_item_live ON run (item_id)
    WHERE kind = 'graph' AND status IN ('queued','running','awaiting_approval','stopped','waiting');

-- item -> blocked is an unblock, with the item's newest live run (0036, with 'waiting').
CREATE OR REPLACE FUNCTION activity_item_update() RETURNS trigger AS $$
DECLARE
    v_item   item%ROWTYPE;
    v_run_id UUID;
BEGIN
    SELECT * INTO v_item FROM item WHERE id = NEW.id;
    IF NOT FOUND OR v_item.status <> NEW.status THEN
        RETURN NULL;
    END IF;
    SELECT r.id INTO v_run_id
      FROM run r
     WHERE r.item_id = v_item.id
       AND r.status IN ('queued', 'running', 'awaiting_approval', 'stopped', 'waiting')
     ORDER BY r.queued_at DESC, r.id DESC
     LIMIT 1;
    PERFORM activity_event_write('unblock', v_item.created_by, v_item.id, v_run_id, v_item.id,
                                 NULL, NULL, NULL);
    RETURN NULL;
END
$$ LANGUAGE plpgsql;

ALTER TABLE step_graph_phase
    ADD COLUMN subgraph_graph_id UUID NULL
        CONSTRAINT fk_step_graph_phase_subgraph REFERENCES step_graph(id),
    ADD COLUMN subgraph_source   TEXT NULL,
    ADD CONSTRAINT ck_phase_subgraph_source CHECK (subgraph_source IN ('children', 'planner')),
    ADD CONSTRAINT ck_phase_subgraph_pair
        CHECK ((subgraph_graph_id IS NULL) = (subgraph_source IS NULL)),
    ADD CONSTRAINT ck_phase_subgraph_split
        CHECK (subgraph_graph_id IS NULL OR (split = 'none' AND NOT palette)),
    ADD CONSTRAINT ck_phase_subgraph_not_self CHECK (subgraph_graph_id IS DISTINCT FROM graph_id);

CREATE INDEX idx_step_graph_phase_subgraph ON step_graph_phase (subgraph_graph_id)
    WHERE subgraph_graph_id IS NOT NULL;

COMMENT ON COLUMN run.parent_run_id IS
    'MOD-143 S4: the run whose subgraph step this child run runs under; set with parent_step_id.';
COMMENT ON COLUMN run.parent_step_id IS
    'MOD-143 S4: the subgraph step of parent_run_id this child run runs under; SET NULL with its '
    'step.';
COMMENT ON CONSTRAINT fk_run_parent_step ON run IS
    'MOD-143 S4: the parent step exists and is a step of parent_run_id (onto uq_run_step_run_id).';
COMMENT ON CONSTRAINT chk_run_parent_pair ON run IS
    'MOD-143 S4: parent_run_id and parent_step_id are both set or both null.';
COMMENT ON CONSTRAINT uq_run_parent_step_item ON run IS
    'MOD-143 S4: a subgraph step runs at most one child run per item.';
COMMENT ON COLUMN step_graph_phase.subgraph_graph_id IS
    'MOD-143 S6: the graph a subgraph node runs for each child item; null on every other node.';
COMMENT ON COLUMN step_graph_phase.subgraph_source IS
    'MOD-143 S6: where a subgraph node finds its child items: children (the item''s children) or '
    'planner (stored, not yet runnable, MOD-140).';
COMMENT ON CONSTRAINT fk_step_graph_phase_subgraph ON step_graph_phase IS
    'MOD-143 S6: a subgraph node names an existing graph; NO ACTION, so a project delete that '
    'cascades both graphs passes.';
COMMENT ON CONSTRAINT ck_phase_subgraph_source ON step_graph_phase IS
    'MOD-143 S6: subgraph_source is children or planner.';
COMMENT ON CONSTRAINT ck_phase_subgraph_pair ON step_graph_phase IS
    'MOD-143 S6: subgraph_graph_id and subgraph_source are both set or both null.';
COMMENT ON CONSTRAINT ck_phase_subgraph_split ON step_graph_phase IS
    'MOD-143 S6: a subgraph node does not split (split none, so fan_out 1) and is not a palette '
    'node.';
COMMENT ON CONSTRAINT ck_phase_subgraph_not_self ON step_graph_phase IS
    'MOD-143 S6: a subgraph node never names its own graph.';
