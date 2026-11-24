# MOD-117 — Workspace components: catalogue, compose, start and stop

> Routed as **PRD** by `/handoff-run` (C2 and C4 fired; at threshold), sandbox run `hr/MOD-117`, 2026-11-19.
> Ultracode accepted for the implement phase. PRD gate: maintainer took the recommended answer to Q1-Q4, 2026-11-19. Origin: UI redesign review,
> `docs/ui-redesign-findings-2026-10-15.md` §4.1 Components (and §4.2a targets). Requirements: `R-ENT-17`,
> `R-SEC-5`, `R-TUI-14`, with `R-ORCH-15` for the prepare stage. Every stage inherits the session model.

## Problem

A workspace's projects need local services — a database, a cache, a queue, a cloud emulator — and today the
person writes and runs a compose file by hand, outside `htui`, and copies ports and URLs into each project.
Nothing in `htui` knows which services a project needs, so a run cannot start them where it executes
(`R-ORCH-15`), and the Workspaces tab (MOD-116) has no components sub-tab. `R-ENT-17` asks for a catalogue of
component kinds in Postgres, a generated compose file in the workspace folder, per-project use and one-by-one
start and stop; `R-SEC-5` asks for each project's ports and URLs as an environment file that holds no secrets.

## Evidence

Read at `39d5203f` (branch `hr/MOD-117`). Survey: `/tmp/mod-117-survey.md` (sandbox-local).

- **Maintainer design decision, not an incident.** `R-ENT-17`/`R-SEC-5` were added 2026-10-17 in the UI review;
  §4.1 Components records the decisions (rounds 7–11). Real use is an **assumption — needs validation by adding
  the maintainer's own Postgres and floci components and running an item against them**.
- **No components code exists.** No table, no compose writer, no `docker` call, no free-port picker and no
  registry client in Rust; only `scripts/hr` runs `docker compose`. No YAML crate is in `Cargo.lock`; `reqwest`
  is (`htui-agent/src/install/http.rs`).
- **The Workspaces tab has one sub-tab.** `SUB_TABS = &["overview"]` (`ui/tabs/workspaces/mod.rs:252`), no sub-tab
  switching; `COMPONENTS_NOTE` (`forms.rs:59`) promises the compose and env files "once components arrive
  (MOD-117)". No multi-step wizard exists anywhere in the TUI. `enter` is `list.fold` there, `N` is
  `workspaces.new`, `space` is free.
- **Seeding exists but cannot update.** `PgStore::seed_if_empty_as` (`htui-store/src/pg/mod.rs:420`) inserts
  bundled seeds with `ON CONFLICT DO NOTHING` on every connect: no version, no update of an existing row.
- **Secrets are read-only and per project.** `SecretProvider` (`htui-core/src/secret.rs:28`) has `health`,
  `list_keys`, `resolve`; `InfisicalProvider` calls login, list and status only. The binding is per project
  (`project.secret_provider`, `secret_scope` = `{project_id, environment, path}`). There is no global "provider =
  infisical" setting and no workspace binding. Sessions get only resolved secrets (`RunSecrets::env_for`,
  `secrets.rs:129`, "nothing else ever goes in (R-SEC-2)").
- **The prepare stage has a slot.** `Engine::prepare_stage` (`htui-orch/src/engine/target.rs:219-325`) seeds each
  repo's clone, then passes; a components step goes after the repo loop, through a new `TargetOps` method.
  `TargetChannel::exec` takes an argv only (no cwd, no env). Only the `local` target kind runs
  (`RUNNABLE_KINDS`, `model/target.rs:53`).
- **The folder exists.** `workspace_folder` (`model/hierarchy.rs:289`) gives the folder; nothing uses `.htui/` yet.
  A lone project has no folder and so no components (`R-ENT-2`, ANA-35).
- **Name clash.** "catalogue" already names the kinds/graphs/phases catalogue (`crates/htui/src/catalogue.rs`,
  `StoreRequest::Catalogue`). The component catalogue needs a distinct name in code.

## Users

- **Primary**: the maintainer, running several projects in a workspace that share a Postgres, a cache and a
  cloud emulator, who wants them declared once, started and stopped from the TUI, and given to each project
  (and each run) as ports and URLs without hand-written compose or env files.
- **Not for**: the htui agent's "ask it to update the catalogue" (MOD-121); Settings' redesign (MOD-123; a plain
  Catalogue section is enough here); the docker, ssh and remote-docker targets (not runnable yet; they get the
  step's contract, not a working implementation); requirements and memory sub-tabs (MOD-118, `R-ENT-13`).

## Hypothesis

We believe **a component catalogue in Postgres, a components sub-tab with an add wizard, a generated compose and
env file, one-by-one start and stop, and a prepare stage that brings an item's components up** will **replace
hand-written compose files and copied ports** for **a person running several projects in one workspace**.
We'll know we're right when **a component added through the wizard appears in a compose file `docker compose
config` accepts, starts and stops from `Space`, each project's env names the right host port for its use (the
workspace's, its own, none), and a run on this box finds its components up before its first step**.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Catalogue seeded and updatable | first connect seeds every bundled kind; an update adds new kinds and versions, keeps user kinds and user edits | store conformance (MemStore and PgStore) + unit tests over the merge |
| Compose is valid and stable | generated file passes `docker compose config` (host) and is byte-stable for the same rows | golden tests; host-owed `docker compose config` smoke |
| Ports never collide | every component and every project-own instance gets a distinct free port; floci shifts its five ports together | unit tests over the allocator |
| Env per project is right | for each use (workspace / own / none) the project's env names the right port and URL and holds no secret | golden tests over the env generator |
| Start and stop one | `Space` runs `docker compose up -d <svc>` / `stop <svc>` for that service only, status reads back | integration test with a fake `docker` script; host-owed real-docker smoke |
| Runs get their components | prepare stage starts the item's project's components on a local target before passing, and a missing docker fails the stage with a typed reason | engine tests with a fake `docker` |
| Nothing hardcoded | every new key is in `keys.toml`'s catalogue | key catalogue tests, `docs/htui-keys.md` regenerated |

## Scope

**MVP**:

- **Catalogue** in Postgres: types (database, cache, queue, cloud emulator, object storage, search, custom image),
  kinds with image, default port(s), env template, versions, emulated services or clouds (floci: AWS 4566, Azure
  4577 with the docker socket, GCP 4588, Oracle 4599, console 4500). Seeded at first start from a bundled
  catalogue file; updated on request from the published catalogue file and from registry tags; user kinds that
  an update never touches. "catalogue updated n days ago" shown in the wizard; `U` updates; a Settings ›
  Catalogue section lists kinds, updates, and adds a user kind.
- **Components** per workspace (and project-only components, `N` at project level): name, kind, version, host
  port, chosen services or clouds. **Per-project use**: the workspace's instance, its own instance on a free
  port, or not used; the selected row shows the env the project gets.
- **Components sub-tab** (workspace and project): table (name, type, kind, image:tag, port, status, used by), the
  generated compose underneath, `Space` start/stop one, `d` remove, the add wizard (type → kind → version →
  services/clouds → name and free port → compose preview with `+` lines).
- **Generated files** in `<workspace folder>/.htui/`: `docker-compose.yml` (ports on localhost, passwords as
  `${NAME_PASSWORD}`, named volumes for data, one extra service per project-own instance, only the chosen floci
  clouds) and the env file for unbound projects (bound ones get theirs in Infisical, Q1).
- **Prepare stage**: after the seeds, start the item's project's components on the target (local: this box's
  compose), before the stage passes; non-local kinds get a typed "not supported yet" refusal.

**Out of scope**
- Starting or stopping the whole stack with the workspace — decided round 8: never tied to the lifecycle.
- A run's private compose project (the docker target's own Postgres on free ports) — the docker target is not
  runnable yet (MOD-130/MOD-131 territory); the step's contract is shaped for it.
- The htui agent updating the catalogue (MOD-121).
- Registry auth for private registries — public tags only.

## Delivery Milestones

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Catalogue | kinds seeded at first start, updatable from the published file and registry tags, user kinds; Settings › Catalogue | complete | `.claude/plans/mod-117-m1-catalogue.plan.md` |
| 2 | Components and compose | components and per-project use stored; compose and env generated into `.htui/`; components sub-tab with table, compose view, project use, remove and the add wizard | complete | `.claude/plans/mod-117-m2-components-compose.plan.md` |
| 3 | Start, stop and runs | `Space` starts/stops one component with live status; passwords generated into Infisical or the keyring, env written to Infisical or `.htui/.env`, run sessions given the component env; prepare stage brings the item's components up | complete | `.claude/plans/mod-117-m3-start-stop-runs.plan.md` |

## Open Questions

All answered at the PRD gate (maintainer took the recommended answer to each, 2026-11-19):

- [x] **Q1 — Infisical writes: added in this item.** The Infisical provider gains create-folder and upsert-values.
  A project bound to Infisical gets its component env at `/<workspace>/<project>` in its binding's Infisical
  project and environment; an unbound project gets `<workspace folder>/.htui/.env` beside the compose file.
- [x] **Q2 — passwords: provider, else the OS keyring.** `htui` generates a password when a component that needs
  one is added; it is stored in Infisical when the project is bound, else in the OS keyring under
  workspace/component. It reaches `docker compose` as an environment variable, never in a file.
- [x] **Q3 — run sessions get the component env as a non-secret layer.** The project's component env (ports and
  URLs, no secrets) goes to every session and step of the run, on its own path beside `R-SEC-2`'s secrets.
- [x] **Q4 — catalogue URL is configurable, default the GitHub mirror's raw `catalogue/components.toml` on main.**
  The mirror's owner/repo is not in the tree: the default is a named constant the maintainer fills on the host
  (host-owed at collect); until then "update" reads the bundled copy and the registry tags and says so.

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| No docker in the sandbox | certain | real start/stop unproven here | fake `docker` script in tests; real-docker and `docker compose config` smoke owed on the host |
| Hand-written YAML drifts from compose's grammar | medium | invalid file | small emitter with golden tests over every catalogue kind; host `docker compose config` check |
| Registry tag APIs differ (Docker Hub, ghcr, mcr) | medium | update misses versions | OCI distribution `tags/list` with anonymous token; failures per kind are reported, never fatal |
| Free port taken between pick and start | low | start fails | re-check at start; the error names the port and the component |
| Catalogue name clash with the kinds catalogue | certain | confusing code | distinct names in code (`component_kind`, `ComponentCatalogue`) |

---
*Status: COMPLETE — all three milestones built (M3 2026-11-24); write-up `docs/decisions/mod/mod-117.md`.*
