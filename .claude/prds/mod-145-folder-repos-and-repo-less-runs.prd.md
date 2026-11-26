# MOD-145 + MOD-106 — Plain-folder repos, repo-less runs, one primary repo

Items: **MOD-145** (from ANA-35 §7.2, spawn P2) and **MOD-106** (ANA-35 §7.3), landed together by
maintainer decision on 2026-11-26 (ANA-35 §7.10 row 2 puts them in one migration). Requirements:
`R-ENT-3`, `R-ENT-4`, `R-BOX-4`, `R-ORCH-8`. Sandbox run `hr/MOD-145`. Routed as **PRD** (C2, C4).

## Problem

htui only knows git repositories. A project whose material is a plain folder (notes, a document set, an
ops runbook directory) cannot register it, and a project with no repo at all cannot run a graph: prepare
probes git and fails. MOD-146 and MOD-147 already give htui non-software project types and a workspace
folder, so those projects exist but cannot run. Separately, `R-ENT-3` (amended 2026-10-15) says a
project with repos has exactly one primary, but "repos and no primary" is still reachable, and removing
a repo deletes its run history's anchor.

## Evidence

- ANA-35 §2.3 and §5.2 read the surface: `GixIsolator::prepare` opens every scope repo as git;
  `repo.default_branch` is `NOT NULL`; `item_spec.rs` refuses bare paths because a project may lack a
  primary; `crates/htui/src/ui/tabs/settings/hierarchy.rs` can leave a project with repos and no primary.
- `R-ENT-4` and `R-ORCH-8` were amended on 2026-10-18 to require folder repos and the per-repo
  isolation rule; the code does not meet them yet.
- MOD-148 (per-type seeds, `needs_repo` per type) is blocked on this item.

## Users

- **Primary**: the maintainer running htui projects of any type: a research or docs project whose
  material is a plain folder or nothing at all, and a software project that mixes git repos with a
  folder (a design-notes directory beside the code).
- **Not for**: cloning folders onto other boxes or driven targets (refused by design: a folder runs on
  the box that holds it); user-defined project types (ANA-33); per-type seeds (MOD-148).

## Hypothesis

We believe **a repo kind (`git` | `folder`), isolation resolved per repo, and runs that need no repo**
will **let non-software and mixed projects run their graphs** for **the maintainer**.
We'll know we're right when **a project with only a folder, and a project with no repos, each run a
graph to `done` with no git error, and a mixed software project runs its code phases with no setting
changed**.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Folder-only project runs a graph | done, files copied back | integration test over the orchestrator with a folder repo, `copy` and `local` |
| Repo-less project runs a graph | done, no git probe | integration test with an empty scope; session folder recorded as `isolation_path` |
| Refusals fire before anything starts | every row of ANA-35 §7.2's refusal list | snapshot/store tests naming the refusal text |
| "Repos but no primary" unreachable | 0 paths, on both stores | conformance suite (Pg and MemStore), plus the deferred trigger test |
| Migration preserves data | backfills correct | `run_to(N-1)` → plant rows → `run_to(N)` → assert |

## Scope

**MVP** — ANA-35 §7.2 and §7.3 as written, re-checked against today's tree (MOD-133 integration modes,
MOD-147 workspace folder and MOD-131 driven targets have landed since ANA-35):

1. **Repo kinds**: `repo.vcs` (`git`, `folder`); registration checks (git opens as a repository;
   folder is a directory, with a hint when it holds `.git`); a folder has no `remote_url` and no
   `default_branch`.
2. **One primary (MOD-106)**: the first live repo is primary whatever the flag says; un-flagging the
   primary is refused (`primary_required`); `archive_repo(repo, successor)` replaces removal, promoting
   the successor or else the oldest live repo; archiving the last repo leaves the project repo-less;
   archived repos are out of every scope, overlap and repo map and keep their history; names are unique
   among live repos only; a deferred constraint trigger backs "no live repos, or exactly one live
   primary" and MemStore enforces the same; backfill promotes the oldest repo where no primary exists.
3. **`needs_repo` per phase**: the snapshot refuses a run whose phase needs a repo in a project with no
   live repos, before anything starts; backfilled true for software `reproduce`, `implement`, `fix`,
   `review`.
4. **Isolation per repo**: the step's mode applies to each git repo; a folder under `worktree` takes
   `copy`, under `copy`/`local` that mode, under `shared_serialized` the snapshot refuses naming the
   folder; fan-out above 1 refuses when a folder resolves to `copy`. Prepare partitions the scope by
   `vcs`, each step-tree row records the mode its repo got, and capture and reconcile follow it.
5. **Folder `copy`**: a digest manifest at prepare; reconcile copies back files unchanged in the folder
   since, and parks `folder_conflict: <paths>` otherwise. `local` works in place. No commit rows for
   folders; close-out says "folder: n files changed" or "in place".
6. **Repo-less runs**: no git probe for an empty scope; the session folder is the step's
   `isolation_path`; verify and promoted chat fall back to it.
7. **Refusals and edges**: `touched_paths` entries refused at item write for repo-less projects; cwd →
   project via `--project` or the workspace folder; clone onto a box and driven targets refused for
   folders; integration `local` only for folders and repo-less projects; diff surfaces absent.
8. **Surfaces**: Settings repo form chooses the kind and shows archived repos greyed out with an archive
   action naming a successor; MCP and cache mirror carry `vcs`/`archived_at`.

**Out of scope**
- Per-type `needs_repo` seeds and default isolation per type — MOD-148.
- Cloning a folder onto a box, or into a driven target — refused by design (ANA-35 §7.2).
- New-project sources (`git init`, clone into workspace folder) — MOD-116.
- `local`-only integration *checks* beyond refusing `push`/`pull_request` — MOD-133 owns the modes.

## Delivery Milestones

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Repo kinds and one primary | Folders register; "repos but no primary" is unreachable; repos archive instead of deleting; `needs_repo` stored | complete | `.claude/plans/mod-145-folder-repos-and-repo-less-runs.plan.md` |
| 2 | Runs over folders and no repos | A folder-only, a mixed and a repo-less project each run a graph; refusals fire at snapshot | complete | `.claude/plans/mod-145-folder-repos-and-repo-less-runs.plan.md` |
| 3 | Edges and surfaces | `touched_paths`, cwd → project, clone and driven-target refusals; Settings kind picker and archive; MCP | complete | `.claude/plans/mod-145-folder-repos-and-repo-less-runs.plan.md` |

The milestones are one plan executed in one run (the plan may merge or split them); they are listed so
the phase notes have names.

## Open Questions

- [x] Does MOD-106 land in this run? — **Yes** (maintainer, 2026-11-26): both items close together.
- [ ] Anything ANA-35 §11 left unverified that the plan's fact-check falsifies (constraint names,
  `Prepared` shape for mixed modes, `reset`/`release`/recovery on an empty scope, `copy_exclude`
  defaults for non-code folders). These are resolved in the plan, and only one the plan cannot settle
  goes back to the maintainer.

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Migration number collides with a parallel Wave 1 run (MOD-108, MOD-129…) | high | low | renumber at `scripts/hr collect`; noted in the write-up |
| MOD-108 (boxes and repos) touches repo/box code in parallel | medium | medium | keep the clone refusal a small seam; note the overlap |
| Deferred trigger interacts with existing repo writes in one transaction (primary switch) | medium | high | conformance tests for switch, archive and create in one transaction |
| Copy-back races a person editing the folder | medium | medium | the manifest digest check parks `folder_conflict` rather than overwrite |
| Snapshot sweep across TUI tests (repo rows gain a kind) | medium | low | count in the plan's fact-check |

---
*Status: COMPLETE (2026-11-26) — all three milestones landed on hr/MOD-145; write-up docs/decisions/mod/mod-145.md.*
