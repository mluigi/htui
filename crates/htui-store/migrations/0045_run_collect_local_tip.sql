-- 0045_run_collect_local_tip.sql - MOD-132 milestone 3 (plan P1). Forward-only (R-STO-5).
-- Depends on 0043_run_collect.sql (run_collect).
--
-- A collect binds a person's consent to the local branch's tip as the collect found it: the
-- consent's `from` must name it, or nothing moves. run_collect kept that tip only on a rewrite
-- (rewritten_from), so a row that needs consent for host-executing paths over an existing branch
-- could not be answered. local_tip holds it on `needs_consent` (NULL when the branch did not
-- exist); every settle that writes or clears rewritten_from does the same to local_tip.
-- chk_run_collect_local_tip holds it to 40 lowercase hex, as chk_run_collect_base holds base.
--
-- Not mirrored: its reads are WriteStore's, never the cache's. cache_meta.schema_version moves to
-- 44 through PgStore::schema_version(), so each box rebuilds its mirror once on first start.

ALTER TABLE run_collect
    ADD COLUMN local_tip TEXT
        CONSTRAINT chk_run_collect_local_tip CHECK (local_tip ~ '^[0-9a-f]{40}$');
