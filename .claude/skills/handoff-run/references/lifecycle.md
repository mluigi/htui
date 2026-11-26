# Lifecycle bookkeeping — /handoff-run

Operational procedure. **Law lives in `.claude/rules/workflow-docs.md`** — this file is the
ordered checklist the router executes, not a restatement of the rule. On any conflict, the
rule wins.

## P0 — Opening a new item (e.g. an ANA verdict spawns a MOD)

1. Mint the ID — run the script, do not derive it by eye:

   **When leasing is on, lease the ID.** On Linux, if `scripts/hr-mint --leasing` exits 0
   (always inside a sandbox; on the host once `scripts/hr up` has been used — nothing turns it
   off again), mint with `scripts/hr-mint --prefix <PREFIX> --title "<one-line title>"` instead of the
   commands below. It runs the same `next-item-id.sh` over this tree — and, inside a sandbox,
   over the read-only host tree at `/host/htui` too — and returns the highest of those and the
   highest ID of the prefix already leased + 1, so parallel runs never share an ID; the owned-ID
   rule below still decides the floor and every other source can only raise it (law:
   `workflow-docs.md`, "Lease raise"). Stdout is the
   bare ID. Stderr says how it was reached — in a sandbox
   `hr-mint: leased MOD-6 for hr/MOD-65 (tree next MOD-6, host next MOD-6, lease floor none)`
   (`host next unavailable` after a `hr-mint: host tree … not readable` note or a
   `hr-mint: warning: host tree mint failed …`; neither blocks), on the host the same without
   `host next` — and, under
   `hr-mint: other MOD leases in the last 7 days - ask the maintainer before filing if one is the same problem:`,
   lists other leases for the prefix with their titles. If one looks like the same problem, ask
   the maintainer before filing; on reuse, cite that ID instead (a leased-but-unused ID is a
   harmless gap). **Non-zero exit blocks the mint** exactly as below — `1` findings, an
   unparseable lease file, or a lease file missing while leasing is on (in a sandbox:
   `hr-mint: in a sandbox (HR_SANDBOX=1) leasing is required, but there is no lease file at …`
   or `… no state dir at …`; on the host: `hr-mint: lease file vanished: …`), `2` usage, `3`
   lock timeout or state-dir I/O; never fall back to the plain script while leasing is on, that
   is how two runs mint one ID. A missing lease file is the maintainer's to restore on the host
   (`docs/hr-sandbox.md`); report it and stop. A `hr-mint: leasing off` notice — only on a host
   that never ran `scripts/hr-mint --init` — means the ID came from the tree alone. Otherwise:

   ```
   bash .claude/skills/handoff-run/scripts/next-item-id.sh --prefix <PREFIX>   # macOS/Linux
   pwsh .claude/skills/handoff-run/scripts/next-item-id.ps1 -Prefix <PREFIX>   # Windows
   ```

   It prints `max open` / `max archived` / `next`, and **non-zero exit blocks the mint** —
   an error means the ID space cannot be trusted, so fix the finding first (the report
   still shows the max, flagged `UNTRUSTED`, to help you fix it). `-All` reports every
   prefix; `-IdOnly` prints the bare ID for capture, and prints nothing at all when the
   space is untrustworthy.

   The rule it implements, which stays the definition: **owned IDs only** — max over open
   checklist lines (`^- \[ \] \*\*PREFIX-N`) in `HANDOFF.md` **plus** the archive: index
   lines in `DECISIONS.md` (`^- \*\*\[PREFIX-N\]`), cross-checked against the
   `docs/decisions/<prefix>/` directory listing. Then +1. Do **not** grep raw `PREFIX-N`
   mentions: cross-repo references (`<repo> PREFIX-N` mentions of other repos' items)
   pollute the count and inflate the ID. Two traps the index closes, both real: a
   compound header like `## MOD-18/19/20` hid two IDs from every `^## MOD-\d+` scan, and
   an index line that fails to parse drops its ID out of the count entirely — which is
   why both the script and the validator error on an unparseable line instead of skipping
   it. If `validate-workflow-docs.sh`/`.ps1` reports `decision-index`, do not mint until it
   is fixed.
2. Add the checklist line under the correct section
   (`- [ ] **PREFIX-N - Title.** body...`), noting origin if spawned ("from ANA-N").
3. Recount the summary table.
4. If the item originates from / blocks another repo: two-way cross-links per rule 5.

## P1 — Phase note (multi-phase item, not yet done)

1. Item's checklist line stays open; append `**Phase N landed (commit/date):** one-line
   note` to its body (rule 4).
2. No DECISIONS entry, no summary-table change, no status-line change.

## P2 — Close-out (item complete)

Ordered; do not interleave:

1. **Write-up**: create `docs/decisions/<prefix>/<prefix>-N.md` (lowercase dir, lowercase
   file — `MOD-7` → `docs/decisions/mod/mod-7.md`), opening with
   `# PREFIX-N - Title (status, YYYY-MM-DD)`. Full write-up: what was decided/built, why,
   commit hashes. For multi-phase items: one file covering all phases.
2. **DECISIONS.md**: prepend the index line at the **top** of the index
   (reverse-chronological):
   `- **[PREFIX-N](docs/decisions/<prefix>/<prefix>-N.md)** - Title (status, YYYY-MM-DD)`.
   Format law: `.claude/rules/workflow-docs.md` § Index line format.
3. **HANDOFF.md**: delete the item's checklist line. If the item still holds live
   coordinates other open work depends on (registry baselines, port REFs, pinned hashes),
   keep those in a one-line recap pointer near the status line (rule 6) — coordinates stay
   in HANDOFF, narrative goes to the write-up file.
4. **Summary table**: recount open items per prefix.
5. **Status line** (`**Current status (date):**`): update date, lead with this completion,
   and **cap the recap at the most recent ~2-3 completions** — drop the oldest mention
   rather than appending (rule 3).
   The line never lists `scripts/hr collect <ITEM>` as owed and never says the work is "on the
   branch" or "built on `hr/<ITEM>`": it reaches `main` only through that collect and merge, so
   on `main` both are false the moment they are read. Collect belongs in the done-report alone.
   What is owed after the merge (the full gate, live suites, the Windows build) stays.
   **Parallel runs**: remove the closed ID from HANDOFF's "Parallel runs" section, and
   move every item whose blockers are now all done up to the earliest wave it fits; when
   wave 1 holds fewer than ten, refill it from `scripts/next-item.sh`'s ranking
   (dependencies only, one `ID: model` line per item; a refilled item gets a suggested implementer model).
6. **Cross-links**: any other item (this repo or another repo's HANDOFF) that pointed at
   this item as a blocker → update it to point at the item's write-up file / new owning
   item.
7. **Artifacts**: if the item had a PRD, set its milestone row complete; the plan file
   stays in `.claude/plans/` as record.
8. **Validate**: run
   `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh` (macOS/Linux) or
   `pwsh .claude/skills/handoff-run/scripts/validate-workflow-docs.ps1` (Windows) from the
   repo root. Non-zero exit → fix findings before reporting the item done. The router
   never reports lifecycle-complete over a red validator. The same validator also runs
   automatically at commit time (`pre-commit` hook, installed by
   `install-workflow-hooks.sh`/`.ps1`, M3 — **on Windows install with the `.ps1`, which
   writes `pwsh` call sites into the hook; a bash-installed hook makes every workflow-doc
   commit hang instead of fail**) — but the hook blocks only on findings in the
   files that commit stages, so this manual whole-repo run is the one that must be green
   before the done-report. Pre-existing findings elsewhere show up in the hook output as
   `[WARNING] ... (pre-existing ...)`. Human escape hatch: `WORKFLOW_SKIP_HOOK=1`. In htui the
   workspace hook is committed (`scripts/githooks/`, TOOL-9): the installer only sets
   `core.hooksPath` to it, and it dispatches to `pre-commit.ps1` on Windows by itself. The full
   gate is `scripts/gate.sh` / `scripts/gate.ps1`.

## P3 — Cross-repo pointers (rule 5 recap)

- Dependent entry notes: blocked on `<repo> <PREFIX-N>` (`<path>/HANDOFF.md`).
- Owning entry notes: originates from `<repo> <PREFIX-N>`.
- Never duplicate the other repo's item body; keep the pointer current instead.
- IDs are per-repo — always prefix with the repo name when referencing across repos.

## Commit & push

Bookkeeping edits ride with the work's commit(s) where possible, message per repo
convention. Push stays deliberate (the repo's `AGENTS.md` push policy): push when the
work was agreed/asked, never as an automatic router side effect.
