# MOD-166 - Memory freshness sweep, pins and re-validation

Origin: ANA-38 (`docs/ANA-38.md` §7.2 P4, §4.6, §6 "Staleness", §8 residual questions 2 and 5).
Builds on MOD-163 (`docs/decisions/mod/mod-163.md`) and MOD-164 (`docs/decisions/mod/mod-164.md`).
Requirements: `R-ENT-13`, `R-ENT-15`, `R-ID-6`.
Routed **PRD** by `/handoff-run` on 2026-11-17 (C2, C4; ultracode recommended for implement).

## Problem
A project's memory now fills itself (MOD-164), but nothing ever checks an entry again. A gotcha about
`engine.rs` stays in every prompt after `engine.rs` is rewritten; a lesson that rests on a requirement
stays after that requirement is amended; an entry whose runs keep failing keeps being shown. The
literature ANA-38 surveyed reports stale memory as worse than none (append-only 0.203 against no memory
0.298 and revocation 0.950, `docs/ANA-38.md` §3.3), and under v2 no person reviews entries before they
reach a prompt. Without freshness, memory grows into a standing source of wrong instructions.

## Evidence
- `R-ENT-13` (amended 2026-10-20) already promises it: "Freshness is computed by code … a suspect entry is
  held back from prompts until an automatic re-validation re-confirms, amends or retires it, and retires
  on its own after a configurable period; usage counters demote entries whose steps fail."
- The pieces exist but are unused: the `suspect` state is defined and excluded from prompts, yet no code
  sets it; MOD-164's usage counters (`shown_*`) are written by `finish_run` and read by nothing.
- Line-number citations rot within days in this repo (ANA-38 §6), so pins name paths, never lines.
- That freshness improves later runs: **Assumption — needs validation via MOD-169** (harm from stale
  entries with and without the sweep).
- False-alarm rate of a path pin on a busy file: **not measured**; MOD-169.

## Users
- **Primary:** the person running htui's backlog over git projects, who lets runs write memory and needs
  stale or harmful entries to drop out of prompts without reading every entry.
- **Secondary:** the same person, when they want to know why an entry is in a prompt, or to protect a
  hand-checked entry from automatic retirement.
- **Not for:** global entries and their tool-version stamps (MOD-168); workspace entries (scope row
  work); folder projects' pins (no git, MOD-145; they still get stamps and demotion).

## Hypothesis
We believe **code-computed suspect flags (requirement stamps, path pins, failing-usage demotion), a
re-validation turn at run end and auto-retire** will **keep stale or harmful memory out of prompts**
for **people running htui over git projects**.
We'll know we're right when **every entry whose pinned files or stamped requirements changed, or whose
shown steps mostly failed, stops reaching prompts within one sweep, and is re-confirmed, superseded or
retired within the auto-retire period, with no model deciding that an entry is stale.**

## Success Metrics
| Metric | Target | How measured |
|---|---|---|
| Entries whose pinned paths or stamped requirements changed, still shown in a prompt after the next sweep | 0 | Conformance tests; trim records |
| Suspect entries in any run's memory snapshot | 0 | Conformance tests |
| Suspect, non-trusted entries still live after the auto-retire period (default 14 days) plus one sweep | 0 | Conformance tests with a fake clock |
| Runs whose final status changes because re-validation failed, timed out or ran over budget | 0 | Conformance tests |
| Person-written entries amended or retired by a model | 0 | Conformance tests; revision history |
| Re-validation tokens per run | under the token cap; actual value TBD | Recorded step usage; MOD-169 |

## Scope
**MVP**, three milestones:

1. **Freshness facts and the sweep.**
   - **Requirement stamps.** The capture turn may name requirement keys its entry depends on. Code keeps
     only keys the run's item cites and stamps each at its current version. An entry whose stamped
     requirement has a newer version goes suspect, the `R-ENT-15` pattern.
   - **Path pin** (git projects only). The capture turn may name up to a few paths. Code keeps only paths
     that exist in the repo at the writing step's `after_hash` and pins repo, commit and paths; with no
     valid path there is no pin. Paths only: never lines, no symbols in this item.
   - **Sweep.** A background sweep, never prompt assembly, flags a live entry suspect when one of these
     holds, and records why and since when:
     - its pinned paths changed on the repo's default branch since the pinned commit;
     - a stamped requirement moved past its stamp;
     - the entry was shown to at least N steps and most of them failed. This is demotion; N and the
       failing share are constants MOD-169 tunes.
   - **Auto-retire.** The same sweep retires a suspect entry left unresolved past a configurable period
     (starting default 14 days), unless it is a person's entry or is pinned as trusted.
   - **Trusted entries.** An entry a person pinned as trusted is exempt from auto-retire and demotion,
     but is still flagged and held back when its pin or stamps go stale.
   - **Holding back.** A suspect entry is held back from prompts, as today.
2. **Re-validation turn.**
   - **When.** At the end of the project's next run, after capture, as its own step row.
   - **What it reads.** The light model re-reads up to a capped number of suspect entries. Each comes
     with an evidence pack htui builds itself: the entry and its evidence, the diff of its pinned paths
     since the pin, and the changed requirement text.
   - **Answers.** Per entry:
     - **re-confirm:** a new stamp and pin at the current commit;
     - **amend:** a new superseding version, through the MOD-164 write path and its rules;
     - **retire.**
   - **Person entries.** For a person's entry the model may only re-confirm. An amend or retire answer
     leaves the entry suspect, with the model's reason shown to the person.
   - **Gating.** The turn uses the run's frozen light model, stays under a token cap and never changes
     the run's outcome. It is skipped, with the reason recorded, when there is nothing to re-validate or
     no light model is set.
3. **Visibility in the Memory pane.**
   - **Detail view ("why is this here").** It shows:
     - provenance and evidence;
     - the pin, stamps, suspect reason and since when;
     - the usage counters and recent runs that showed the entry;
     - its revisions.
   - **Person actions:**
     - re-confirm (clears suspect);
     - pin as trusted, and unpin;
     - add or edit paths and requirement keys on their own entries. These are code-checked like a
       run's, and a path is pinned at the checkout's current default-branch commit.
   - **List.** The suspect reason is shown in the list.

**Out of scope**
- Global scope and its tool-version stamps — MOD-168.
- Symbol-level pins, content hashes to cut path false positives — later refinement (ANA-38 §6).
- A standalone "maintenance run" kind for re-validation — rejected at the PRD gate in favour of the next
  run's end. A project with no runs relies on auto-retire.
- Tuning of N, failing share, the re-validation cap and the token caps — MOD-169.
- Qdrant near-duplicates — MOD-167. Lesson detector — MOD-165.
- Pins for folder projects (no git; MOD-145).
- A retention rule for the store itself (retired and superseded rows stay for audit).

## Delivery Milestones
<!-- Status: pending | in-progress | complete -->

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Freshness facts and sweep | Entries carry requirement stamps and path pins. A sweep flags stale or failing entries suspect (held back from prompts) and auto-retires unresolved ones after the period. Trusted and person entries keep their exemptions. | complete | `.claude/plans/mod-166-m1-freshness.plan.md` |
| 2 | Re-validation turn | The project's next run ends with a recorded re-validation step. It re-confirms, amends or retires suspect entries from an htui-built evidence pack, only re-confirms person entries, and never changes the run's outcome. | complete | `.claude/plans/mod-166-m2-revalidation.plan.md` |
| 3 | Visibility | The Memory pane explains every entry (provenance, evidence, pin, stamps, suspect reason, usage, runs shown in). A person can re-confirm, trust, untrust, and pin or stamp their own entries. | complete | `.claude/plans/mod-166-m3-visibility.plan.md` |

## Open Questions
Answered at the PRD gate (maintainer, 2026-11-17):
- [x] **Re-validation host:** the project's next run end, after capture, as its own step row; no
  maintenance run kind.
- [x] **Stamps:** the capture turn names requirement keys; code keeps those the run's item cites, at
  their current version.
- [x] **Pin paths:** the capture turn names paths; code keeps those that exist at the pinned commit; no
  valid path, no pin.
- [x] **Person entries:** may go suspect; the model may only re-confirm them; an amend or retire answer
  leaves them suspect with the reason shown; they never auto-retire.
- [x] **Demotion:** built here, as a suspect trigger (shown at least N, mostly failed; constants MOD-169
  tunes); trusted entries exempt.
- [x] **Person pins:** yes, in the pane, checked like a run's; pinned at the checkout's current
  default-branch commit.

Still open (for `/plan`):
- [ ] Which process runs the freshness sweep, and how only one does. No global sweep lease exists. Run
  sweeps are per box, and MOD-159 has a per-collection indexer lease. The pin check also needs a box that
  has the repo checked out (`repo_box_path`). TBD — plan.
- [ ] What "the default branch head" is on the sweeping box. Is it the local `default_branch` ref of its
  checkout, which may lag the remote? And how is a pinned commit that is no longer reachable (rebased or
  squashed) treated? Conservative default: suspect. TBD — plan.
- [ ] Where pins and stamps live. Columns on `memory_entry`, or side tables (several paths and several
  requirements per entry)? This decides the migration and the store verbs across MemStore and PgStore.
  TBD — plan.
- [ ] Which run's end re-validates a project's suspect entries when runs overlap, and how two runs avoid
  re-validating one entry twice (compare-and-set on `version` is the default). TBD — plan.
- [ ] Whether re-validation follows the `memory_capture` switch or gets its own. Default: the same
  switch. TBD — plan.
- [ ] How "recent runs that showed the entry" is found. Trim records hold the shown ids per step; a scan
  needs a bound. TBD — plan.
- [ ] The trust label rendered in prompts for a trusted entry. MOD-163's code expects a `pinned` trust
  value. TBD — plan.

## Risks
| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| The re-validation model wrongly re-confirms a stale entry | Medium | Medium | The evidence pack is htui-built (the diff since the pin); the new stamp is code-written; demotion catches an entry whose runs then fail. |
| Path pins on busy files cause many false alarms and re-validation cost | Medium | Medium | The model names few paths, code checks them; re-validation per run is capped; MOD-169 measures. |
| Projects with no runs never re-validate | High | Low | Auto-retire after the period (run entries); person entries stay suspect, visible in the pane. |
| A stale local checkout makes the sweep miss changes | Medium | Medium | Plan decides which ref is read; the miss is a delay, never a false "fresh" stamp written by a model. |
| Demotion thresholds are unmeasured and flag good entries | Medium | Low | A flagged entry is re-validated, not deleted; trusted entries are exempt; MOD-169 tunes. |
| Re-validation step breaks run end, stop, resume or recovery | Low | High | It reuses MOD-164's run-end path (once per run, own step row, never fails the run); plan covers crash leftovers. |
| Migration renumber at collect (parallel branches) | High | Low | Known procedure: renumber at merge and move the count pins. |

---
*Status: complete — all three milestones built (2026-11-18); write-up `docs/decisions/mod/mod-166.md`.*
