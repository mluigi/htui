-- 0063_coordinator_proposals.sql - MOD-136 M2 (plan S1; D5, D6). Forward-only (R-STO-5).
--
-- A coordinator's turn (0062) proposes for the items below it, as a run's step proposes for its own
-- item. Three changes:
--
--   (a) item_draft.for_item_id (D5): the item a coordinator's follow-up draft is for. NULL for an
--       item run's draft, whose item is the proposing run's, and for a coordinator's draft that
--       names none (a project's follow-up that no item decides). Close-out of the item accepts a
--       draft whose proposing run's item or whose for_item_id is that item. A deleted item takes
--       the drafts proposed for it with it (ON DELETE CASCADE).
--   (b) requirement_draft.for_item_id (D5): the same column, the item a coordinator's amend or
--       withdraw decides, so accepting it revises the requirement under that item's citation.
--   (c) citation_proposal (D6): what a coordinator proposes about a suspect citation of an item
--       below it: reconfirm (a person's re-confirm at the close-out stays the only write) or amend
--       (a requirement draft of op amend, written with the proposal in one transaction). The row
--       names its cited (item, requirement, kind), live or tombstoned, through a foreign key that
--       cascades, so a proposal goes with its citation, its item, its draft, its run and its step.
--       status moves pending -> accepted or pending -> rejected once, and close-out is what moves
--       it: the CHECKs tie decided_by/decided_at to a decision as 0059's do.
--
-- Not mirrored, like item_draft (0050), requirement_draft (0058) and status_request (0059): a
-- proposal is online coordination state, and R-ID-6 forbids a cache refresh reading unaccepted
-- model text. None of the three tables is in MIRRORED_TABLES, so there is no cache migration; no
-- ReadStore read, prompt, index, scheduler or status move names for_item_id or citation_proposal.
-- cache_meta.schema_version moves to 63 through PgStore::schema_version(), so each box rebuilds
-- its mirror once on first start. A headless worker never migrates: migrate from a TUI first.

ALTER TABLE item_draft
    ADD COLUMN for_item_id UUID REFERENCES item(id) ON DELETE CASCADE;
CREATE INDEX idx_item_draft_for_item ON item_draft (for_item_id) WHERE for_item_id IS NOT NULL;

ALTER TABLE requirement_draft
    ADD COLUMN for_item_id UUID REFERENCES item(id) ON DELETE CASCADE;
CREATE INDEX idx_requirement_draft_for_item ON requirement_draft (for_item_id)
    WHERE for_item_id IS NOT NULL;

CREATE TABLE citation_proposal (
    id                   UUID PRIMARY KEY,
    item_id              UUID NOT NULL,
    requirement_id       UUID NOT NULL,
    kind                 TEXT NOT NULL,
    version_seen         INT NOT NULL,
    action               TEXT NOT NULL,
    requirement_draft_id UUID REFERENCES requirement_draft(id) ON DELETE CASCADE,
    rationale            TEXT NOT NULL,
    run_id               UUID NOT NULL REFERENCES run(id) ON DELETE CASCADE,
    step_id              UUID REFERENCES run_step(id) ON DELETE CASCADE,
    status               TEXT NOT NULL DEFAULT 'pending',
    decided_by           UUID REFERENCES app_user(id),
    decided_at           TIMESTAMPTZ,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CONSTRAINT fk_citation_proposal_citation
        FOREIGN KEY (item_id, requirement_id, kind)
        REFERENCES item_requirement (item_id, requirement_id, kind) ON DELETE CASCADE,
    CONSTRAINT chk_citation_proposal_version   CHECK (version_seen >= 1),
    CONSTRAINT chk_citation_proposal_action    CHECK (action IN ('reconfirm', 'amend')),
    CONSTRAINT chk_citation_proposal_amend     CHECK ((action = 'amend') = (requirement_draft_id IS NOT NULL)),
    CONSTRAINT chk_citation_proposal_rationale CHECK (btrim(rationale) <> '' AND octet_length(rationale) <= 2048),
    CONSTRAINT chk_citation_proposal_status    CHECK (status IN ('pending', 'accepted', 'rejected')),
    CONSTRAINT chk_citation_proposal_decided   CHECK ((status = 'pending') = (decided_at IS NULL)
                                                  AND (status = 'pending') = (decided_by IS NULL))
);
CREATE INDEX idx_citation_proposal_item_pending ON citation_proposal (item_id) WHERE status = 'pending';
CREATE INDEX idx_citation_proposal_run          ON citation_proposal (run_id, created_at, id);
-- The other cascading foreign keys: deleting a step, a requirement draft or a citation (which its
-- item's or its requirement's deletion cascades to) finds its proposals by index. The composite
-- one is in the order of fk_citation_proposal_citation's columns, the order item_requirement's own
-- primary key leads with.
CREATE INDEX idx_citation_proposal_step         ON citation_proposal (step_id);
CREATE INDEX idx_citation_proposal_draft        ON citation_proposal (requirement_draft_id);
CREATE INDEX idx_citation_proposal_citation     ON citation_proposal (item_id, requirement_id, kind);

COMMENT ON COLUMN item_draft.for_item_id IS
    'MOD-136 M2 D5: the item a coordinator turn''s follow-up draft is for, which close-out of that item '
    'accepts; NULL for an item run''s draft (its item is the run''s) and for a coordinator draft that '
    'names none. Goes with the item.';
COMMENT ON INDEX idx_item_draft_for_item IS
    'MOD-136 M2 D5: finds the drafts proposed for an item (its close-out preview), and the drafts a '
    'deleted item takes with it.';
COMMENT ON COLUMN requirement_draft.for_item_id IS
    'MOD-136 M2 D5: the item a coordinator turn''s amend decides, whose citation the accept revises '
    'under; NULL for an item run''s draft and for a coordinator''s new or split. Goes with the item.';
COMMENT ON INDEX idx_requirement_draft_for_item IS
    'MOD-136 M2 D5: finds the requirement drafts proposed for an item, and the ones a deleted item '
    'takes with it.';

COMMENT ON TABLE citation_proposal IS
    'MOD-136 M2 D6: what a coordinator turn proposes about a suspect citation of an item below it '
    '(reconfirm, or amend through a requirement draft), decided at that item''s close-out. Not mirrored.';
COMMENT ON COLUMN citation_proposal.id IS
    'MOD-136 M2 D6: CitationProposalId, a UUID v7 minted by the caller.';
COMMENT ON COLUMN citation_proposal.item_id IS
    'MOD-136 M2 D6: the item whose citation it is; with requirement_id and kind, the cited row, live or tombstoned.';
COMMENT ON COLUMN citation_proposal.requirement_id IS
    'MOD-136 M2 D6: the cited requirement.';
COMMENT ON COLUMN citation_proposal.kind IS
    'MOD-136 M2 D6: the citation''s kind (addresses, amends, withdraws or reserves), as item_requirement''s; no CHECK of its own.';
COMMENT ON COLUMN citation_proposal.version_seen IS
    'MOD-136 M2 D6: the requirement version the proposer read; the store refuses it unless it was the head.';
COMMENT ON COLUMN citation_proposal.action IS
    'MOD-136 M2 D6: reconfirm (keep the requirement) or amend (change it through requirement_draft_id).';
COMMENT ON COLUMN citation_proposal.requirement_draft_id IS
    'MOD-136 M2 D6: the requirement draft (op amend) an amend proposal carries; NULL for a reconfirm. Goes with the draft.';
COMMENT ON COLUMN citation_proposal.rationale IS
    'MOD-136 M2 D6: why the coordinator proposes it, trimmed and non-blank; at most 2 KiB.';
COMMENT ON COLUMN citation_proposal.run_id IS
    'MOD-136 M2 D6: the proposing run, a coordinator turn; goes with it.';
COMMENT ON COLUMN citation_proposal.step_id IS
    'MOD-136 M2 D6: the proposing step; goes with it.';
COMMENT ON COLUMN citation_proposal.status IS
    'MOD-136 M2 D6: pending, accepted or rejected; decided once, by the close-out of the item.';
COMMENT ON COLUMN citation_proposal.decided_by IS
    'MOD-136 M2 D6: the person who closed the item, deciding it.';
COMMENT ON COLUMN citation_proposal.decided_at IS
    'MOD-136 M2 D6: when it was decided, by the store clock.';
COMMENT ON COLUMN citation_proposal.created_at IS
    'MOD-136 M2 D6: when it was proposed, by the store clock (clock_timestamp()).';

COMMENT ON CONSTRAINT fk_citation_proposal_citation ON citation_proposal IS
    'MOD-136 M2 D6: a proposal names a cited (item, requirement, kind), live or tombstoned, and goes with it.';
COMMENT ON CONSTRAINT chk_citation_proposal_version ON citation_proposal IS
    'MOD-136 M2 D6: a requirement version is at least 1.';
COMMENT ON CONSTRAINT chk_citation_proposal_action ON citation_proposal IS
    'MOD-136 M2 D6: reconfirm or amend; pinned to CitationAction::ALL.';
COMMENT ON CONSTRAINT chk_citation_proposal_amend ON citation_proposal IS
    'MOD-136 M2 D6: a requirement draft exactly when the action is amend.';
COMMENT ON CONSTRAINT chk_citation_proposal_rationale ON citation_proposal IS
    'MOD-136 M2 D6: a non-blank rationale of at most 2 KiB.';
COMMENT ON CONSTRAINT chk_citation_proposal_status ON citation_proposal IS
    'MOD-136 M2 D6: pending, accepted or rejected.';
COMMENT ON CONSTRAINT chk_citation_proposal_decided ON citation_proposal IS
    'MOD-136 M2 D6: a decision carries its decider and its time, and a pending proposal neither.';
COMMENT ON INDEX idx_citation_proposal_item_pending IS
    'MOD-136 M2 D6: finds an item''s pending proposals (its close-out preview and its close).';
COMMENT ON INDEX idx_citation_proposal_run IS
    'MOD-136 M2 D6: finds a run''s proposals in order (the per-run cap, and the run''s delete).';
COMMENT ON INDEX idx_citation_proposal_step IS
    'MOD-136 M2 D6: finds a step''s proposals, for the step''s delete.';
COMMENT ON INDEX idx_citation_proposal_draft IS
    'MOD-136 M2 D6: finds a requirement draft''s proposal, for the draft''s delete and its accept.';
COMMENT ON INDEX idx_citation_proposal_citation IS
    'MOD-136 M2 D6: finds a citation''s proposals by the composite foreign key, for the cascade when its '
    'item, its requirement or the citation itself is deleted.';
