# Plan: MOD-117 M2 — Components and compose

**Item**: MOD-117 — Workspace components: catalogue, compose, start and stop
**Source PRD**: `.claude/prds/mod-117-workspace-components.prd.md`
**Selected Milestone**: 2 — Components and compose
**Routing**: routed as PRD by `/handoff-run` (C2, C4); PRD gate answered (Q1-Q4, 2026-11-19). Sandbox run `hr/MOD-117`,
plan written at `20b6df31` (M1 T1-T5 landed); M1 review fixes R1a/R1b landed by `22549467`. Fact-checked at `22549467`
(seven amendments; R1a anchors re-checked). Architect deltas folded (code-architect, 2026-11-19).
**Requirements**: `R-ENT-17` (components, compose, per-project use), `R-SEC-5` (env file, no secrets), `R-TUI-14`
(components sub-tab, overview line, the wizard), `R-ENT-2` (the workspace folder), `R-TUI-10` (every key bound).
**Complexity**: Large (model, golden-tested generators; a narrow store trait on three stores, 12 cases; migration 0054
and its pins; five worker requests that write files; a sub-tab, a wizard, four acts, four stacks)
**Status**: fact-checked; architect deltas folded; ready to implement

## Summary

M2 stores **components** (per workspace, or project-only: name, kind, a **copy** of the kind's spec, version, host
ports, chosen services or clouds) and each project's **use** of a workspace component (the workspace's instance, its own
on a free port, none). Pure `htui-core` generators turn the rows into a **compose file** and each project's
**env**, byte-stable; the worker writes them into `<workspace folder>/.htui/` on every component change. The Workspaces
tab gains **sub-tabs** (overview · components: table, compose underneath, project use with its env, remove) and the
TUI's first **wizard** (type → kind → version → services/clouds → name & port → `+` preview; `U` updates the catalogue).
Not here (M3): start/stop, status, docker, passwords, Infisical, run env, prepare.

## Shared decisions

- **D1 — Names.** `htui_core::model::component` (`ComponentId`, `Component`, `NewComponent`, `ComponentPort`,
  `ProjectUse`, `UseChoice`, `ComponentProject`, `WorkspaceComponents`), trait `htui_core::store::ComponentStore`,
  tables `component`/`component_use`, generators `htui_core::compose`, worker module `crates/htui/src/components.rs`,
  TUI `ui/tabs/workspaces/{components,wizard}.rs`, kit `ui/kit/wizard.rs`. User-facing word: "component".
- **D2 — The copy (M1 "Notes for M2/M3", binding).** `add_component` copies the kind's `spec` and `spec_format` inside
  the store's write (Pg: `INSERT … SELECT spec, spec_format FROM component_kind WHERE id = $k`, so unknown fields
  survive; Mem: a clone). Compose, env and M3 read the copy; a catalogue update or a kind edit never changes a
  component. A kind whose `spec_format` is above `COMPONENT_SPEC_FORMAT` is refused (`component_kind_from_newer_htui`,
  M1): this build cannot render what it does not read. No "refresh from the catalogue" in M2.
- **D3 — Rows.** `component`: `workspace_id`; `project_id` (`None` = the workspace's, `Some` = project-only, a member
  project); `name` `^[a-z][a-z0-9-]{0,23}$`, unique in the workspace (one compose file); `kind_id` (the delete refusal);
  `spec` + `spec_format` (D2); `version` a docker tag word (M1 `TAG_WORD`), not required to be in `spec.versions` (an
  update may drop it later); `containers` the chosen keys in spec order (a one-container kind holds its one key; a
  multi-container kind ≥ 1); `services` ⊆ `spec.services.options` in options order (empty without a services spec);
  `ports` exactly one `ComponentPort { container, port, host }` per port of each chosen container, hosts distinct.
  `component_use` holds the exceptions only: `Own(ports)` (same `(container, port)` set, own hosts; plus the frozen
  `instance` word, D7) or `Unused`; **no row = the workspace's instance**, so a project added later uses the workspace's
  components (findings §4.1 "New project form"). A project-only component takes no use row. No component edit in M2
  (remove and add again).
- **D4 — Migration `0054_workspace_components.sql`.** Forward-only, header in 0053's style.
  ```sql
  CREATE TABLE component (id UUID PRIMARY KEY,
      workspace_id UUID NOT NULL REFERENCES workspace(id) ON DELETE CASCADE, project_id UUID, name TEXT NOT NULL,
      kind_id UUID NOT NULL REFERENCES component_kind(id) ON DELETE RESTRICT, spec JSONB NOT NULL,
      spec_format SMALLINT NOT NULL, version TEXT NOT NULL, containers TEXT[] NOT NULL,
      services TEXT[] NOT NULL DEFAULT '{}', ports JSONB NOT NULL,
      created_at TIMESTAMPTZ NOT NULL DEFAULT now(), updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
      CONSTRAINT uq_component_name UNIQUE (workspace_id, name), CONSTRAINT uq_component_id_workspace UNIQUE (id, workspace_id),
      CONSTRAINT fk_component_member FOREIGN KEY (workspace_id, project_id)
          REFERENCES workspace_project(workspace_id, project_id) ON DELETE CASCADE,
      -- chk_component_name (name ~ '^[a-z][a-z0-9-]{0,23}$'), chk_component_spec (jsonb_typeof = 'object'),
      -- chk_component_format (>= 1), chk_component_version (M1's tag word), chk_component_containers
      -- (cardinality >= 1), chk_component_ports (jsonb_typeof = 'array'): one CONSTRAINT … CHECK each
  );
  CREATE INDEX idx_component_kind ON component(kind_id);  CREATE INDEX idx_component_member ON component(workspace_id, project_id);
  CREATE TABLE component_use (component_id UUID NOT NULL, workspace_id UUID NOT NULL, project_id UUID NOT NULL,
      mode TEXT NOT NULL, ports JSONB, instance TEXT,
      updated_at TIMESTAMPTZ NOT NULL DEFAULT now(), PRIMARY KEY (component_id, project_id),
      CONSTRAINT fk_component_use_component FOREIGN KEY (component_id, workspace_id) REFERENCES component(id, workspace_id) ON DELETE CASCADE,
      CONSTRAINT fk_component_use_member FOREIGN KEY (workspace_id, project_id)
          REFERENCES workspace_project(workspace_id, project_id) ON DELETE CASCADE,
      CONSTRAINT chk_component_use_mode CHECK (mode IN ('own', 'none')),
      CONSTRAINT chk_component_use_ports CHECK ((mode = 'own') = (ports IS NOT NULL)),
      CONSTRAINT chk_component_use_instance CHECK ((mode = 'own') = (instance IS NOT NULL)),
      CONSTRAINT chk_component_use_instance_word CHECK (instance ~ '^[a-z0-9-]{1,16}$'));
  CREATE INDEX idx_component_use_member ON component_use(workspace_id, project_id);
  ```
  The composite FKs make a workspace delete, a project delete and an unlink (`remove_workspace_project`) drop the rows
  they strand. Not mirrored (M1 D5): `MIRRORED_TABLES` and `connection__confirm` do not move; the cache's
  `schema_version` moves to 54 by itself (one mirror rebuild per box). `DeleteReach` and `pg_criteria.rs`'s `TABLES` do
  not move (OQ4). A row a newer htui wrote (`spec_format` above this build's) is read, its unknown fields dropped.
- **D5 — A narrow online-only trait, no mirror** (M1 D5's precedent): `ComponentStore` beside `ComponentKindStore`, on
  MemStore, PgStore and `Writer`; `UsageSpy`/`SpyStore`/`WorkerStore` grow nothing (the engine reads components only in
  M3, through its own path). Offline the components sub-tab and the wizard say "unavailable". Every write that can place
  a port (`add_component`, `set_component_use`) takes a store-wide lock first and checks against **every** stored host
  port (D10): Pg `advisory_xact_lock(&mut tx, "component_ports".into())` (`pg/write.rs:861`; the same query text as
  `claim_command`'s, so its `.sqlx` entry is reused), Mem its state lock. Deletes take no lock (they only free ports).
  Not a table lock: cascades from a workspace/project delete or an unlink take ROW EXCLUSIVE on
  `component`/`component_use` (conflicts with SHARE ROW EXCLUSIVE) while an add's INSERT takes FOR KEY SHARE on
  `workspace`/`workspace_project`/`component_kind` rows the delete holds → `40P01` deadlock.
- **D6 — Refusals** (`StoreError::Constraint` unless noted), checked in this order on `add_component`: unknown workspace
  / kind → `NotFound` (`workspace`, `component_kind`); project not a member → `project_not_in_workspace(project_slug,
  workspace_slug)`; kind from a newer htui (D2); `NewComponent::refusal(&spec)` (D3's rules); name taken →
  `component_name_taken(name)`; a generated service name already used in the workspace →
  `component_service_clash(service)`; a host port stored anywhere → `component_port_taken(port, owner)` (owner "`db` of
  platform" or "`db` (own instance of agy) of platform"). `set_component_use`: unknown component/project `NotFound`;
  non-member → `project_not_in_workspace`; project-only → `component_is_project_only(name)`; `Own` ports not the
  component's set → refusal; clash and port as above. `delete_component_kind` (M1 D11) gains
  `component_kind_in_use(slug, users)` after `NotFound` and `component_kind_is_bundled`, naming `name (workspace)`
  pairs; Pg maps a `23001` (`ON DELETE RESTRICT` on Postgres 18) from a race to the same refusal after a re-read.
- **D7 — Service and variable names** (`model::component`, pure; both stores and the generators call them). **Names
  never follow a slug** (slugs are free text and mutable, `model/hierarchy.rs:49`, `:147`; a project can be in several
  workspaces). `compose_word(slug)`: lowercase, every char outside `[a-z0-9]` → `-`, runs collapsed, ends trimmed, cut
  at 16 chars then a trailing `-` trimmed, empty → `x` (keeps `<name>-<word>-<key>` ≤ 58, inside a 63-char DNS label).
  Service: one-container kind `<name>`, multi-container `<name>-<key>`; a project's own instance inserts its frozen
  `instance` word: `db-agy`, `cloud-agy-aws` (`instance_services(component, Some(instance))`). `set_component_use(Own)`
  stores the first of `<project word>`, `<word>-2`, … whose services do not clash
  (`WorkspaceComponents::free_instance_word`) and keeps the stored word when the use is already `Own`. Volume
  `<service>-data`. Password variable `password_var(service)` = upper(service) with `-` → `_` + `_PASSWORD`
  (`DB_AGY_PASSWORD`): one per instance (M3 fills them). A kind's password is kind-level, and M1's
  `ComponentKindSpec::check` refuses `password` (and `services`) on a kind with more than one container
  (`model/component_kind.rs:656-660`), so an instance's one password goes to its single container's
  `password.container_var`. `WorkspaceComponents::service_names()` lists every service the rows generate;
  `service_clash()` names the first duplicate.
- **D8 — The compose file: a hand-written emitter, no YAML crate.** Reason: no YAML crate is in the lock; the
  maintained-crate situation is poor (`serde_yaml` archived, `serde_yml` with soundness reports); the file is a fixed,
  small subset of compose; every scalar is written as a JSON string (`serde_json::to_string`, already an `htui-core`
  dependency), which is a valid YAML 1.2 double-quoted scalar, so plain-scalar traps (`no`, `on`, `#`, `5432:5432` as
  base-60) cannot arise; keys are restricted words (D7, M1 env names). Golden tests pin the bytes; `docker compose
  config` on the host is owed. Layout (LF, trailing newline, two-space indent):
  ```yaml
  # Generated by htui for workspace "platform"; edits are overwritten when a component changes.
  # Passwords arrive as environment variables (${DB_PASSWORD}); this file holds none.
  name: "htui-3f9a2c41"
  services:
    db:
      image: "postgres:18"
      environment:
        POSTGRES_PASSWORD: "${DB_PASSWORD}"
        POSTGRES_USER: "postgres"
      labels: {"htui.component": "<uuid>", "htui.workspace": "<uuid>"}
      ports: ["127.0.0.1:5432:5432"]   # the file writes labels, ports, volumes and healthcheck as blocks
      volumes: ["db-data:/var/lib/postgresql"]
      healthcheck: {test: ["CMD", "pg_isready", "-U", "postgres"], interval: "5s", retries: 10}
  volumes:
    db-data: {}
  ```
  Rules: `name: "htui-<last 8 hex of the workspace id>"` (D7: never the slug; without it compose names the project after
  `.htui`); the slug appears only in the header comment, written as `serde_json::to_string(slug)`, never raw (a newline
  stays inside its comment). Services in byte order of their names; per service the keys `image` (`<container
  image>:<version>`), `command` (flow list, when non-empty), `environment` (a map: fixed env, then the services
  `env_var` (joined by `,` in options order) and the password's `container_var` = `"${<VAR>}"`, each **replacing** a
  fixed entry of the same name; byte order of names), `labels` (`"htui.workspace"`, `"htui.component"`, plus
  `"htui.project"` on an own instance, each `"<uuid>"`, byte order), `ports` (`"127.0.0.1:<host>:<container>"` in spec
  order), `volumes` (`"<service>-data:<path>"` for a `volume`, `"/var/run/docker.sock:/var/run/docker.sock"` for
  `docker_socket`), `healthcheck` (`["CMD", …test]`, `"<n>s"`, `retries`); top-level `volumes:` each `{}` in byte order,
  omitted when empty. Every literal scalar (command, healthcheck test, environment values, the services join) has `$`
  doubled to `$$`; only the generated `${<VAR>}` password reference is raw. One service per chosen container (floci:
  only the chosen clouds, each its own container); one more set per project-own instance, on its own ports and volume.
  No component → `Ok(None)`; `service_clash()` is `Some` → `Err(component_service_clash(..))` (no file).
- **D9 — Each project's env** (`compose::project_env`). For each member project, components in name order: its own
  project-only ones (their ports), each workspace component by its use (`Workspace` → the component's ports, `Own` → the
  use's ports, `Unused` → nothing). Each chosen container's `project_env` (spec order) is rendered through M1's
  `template_placeholders`: `{host}` = `127.0.0.1` (the address the ports are bound to; `localhost` may resolve to `::1`
  first), `{port}` the container's first port, `{port.<name>}`, `{project}` the project slug, `{workspace}` the
  workspace slug, `{component}` the component name, `{version}`. Never `password.project_var` (`R-SEC-5`; M3 delivers it
  through the secret layer). A name given twice keeps the first (component name order) and records an `EnvClash { name,
  kept, dropped }`. The env file: one header line `# Generated by htui: ports and URLs of workspace <ws> for project
  <p>, no secrets; edits are overwritten.` (`<ws>`, `<p>` as `serde_json::to_string` of the slugs, never raw), then
  `NAME=value`; a value outside `[A-Za-z0-9_./:@%+=,-]*` is double-quoted with `\`, `"`, `$` and `` ` ``
  backslash-escaped and a newline written as `\n`.
  **Amended after review (2026-11-20, K-M1):** `{project}` and `{workspace}` render as `compose_word(slug)` (only `[a-z0-9-]`) in every template; M3's database creation must use the same word.
- **D10 — Ports.** Pure (`compose`): `default_ports(spec, containers)` (each chosen container's ports, host = the kind's
  `KindPort.host`); `pick_ports(wanted, taken, is_free)`: the smallest shift `k` in `0..=1000` with every `host + k` ≤
  65535, not in `taken` and `is_free`; all ports move together (floci's five, minio's two); `shift_ports(ports, first)`:
  move all so the first is `first`, refusing a result outside 1..=65535. `taken` = every host port stored in the store,
  all workspaces, components and own instances (`ComponentStore::component_host_ports`): the database is shared by the
  boxes and each box runs a workspace's components, so "this box" is read conservatively as "anywhere". `is_free(p)` =
  `!bound(p)`, `bound(p)` = a `TcpListener::bind` on `0.0.0.0:p` or on `127.0.0.1:p` fails, in the worker at pick time,
  and again on `AddComponent` (the person may have edited the port) and on `Own`, **only when the workspace's folder
  exists on this box**; otherwise proposals skip stored ports only, `AddComponent` does not refuse for a local bind, and
  the name & port step says "checked against the database only: no folder on this box". The probe stays advisory (M3's
  start re-checks). The store re-checks stored ports on every write (D6).
- **D11 — Files on disk (worker).** `<folder>/.htui/docker-compose.yml` and one env file per member project without a
  secret binding (`project.secret_provider` `None`) that gets ≥ 1 variable (OQ1): `compose::env_file_names(set)` gives
  `<project word>.env`, and `<word>-<last 8 hex of the project id>.env` to **both** projects whose words collide.
  `folder` = `hierarchy::workspace_root` (this box's row, else `<home>/workspaces/<slug>`). Written after every
  successful component write (add, remove, use), after `NewProject` links a project, and on every `WorkspaceComponents`
  read (boxes share one database, so a read heals a `.htui/` another box left stale; told only when a file was written
  or removed). A file whose bytes are equal is not rewritten; writes go through
  `tempfile::NamedTempFile::new_in(<.htui>)` + `persist` (temp names start `.tmp`, the sweep skips them); two processes
  racing: the last rename wins, the next read heals (accepted). Only `docker-compose.yml` and `*.env` in `.htui/` whose
  first line starts with `# Generated by htui` are ever removed (when no longer wanted); any other file is never touched
  (told). Nothing is written when any component's `spec_format` is above `COMPONENT_SPEC_FORMAT`
  (`FilesOutcome::NewerHtui(component name)`) or `compose_file` is an `Err` (`Failed(sentence)`). A missing workspace
  folder is never created: `FilesOutcome::NoFolder(Option<PathBuf>)` (`None` when `workspace_root` is `None`) is told
  and the store write stands; `.htui` is created inside an existing folder; `.htui` that is not a directory is told. All
  disk work under `spawn_blocking` (`R-NF-3`).
- **D12 — Worker requests.** Five, served by `crates/htui/src/components.rs` through the writer (variants and replies in
  T4): read a workspace's components, propose free ports, add, remove, set a project's use (the worker picks `Own` ports
  itself, D10). Offline `Unreachable` before any read or disk step; a `Constraint` answers `Failed` with its sentence
  (M1 T4's shape); the read and the three writes answer the fresh rows plus the files outcome (D11). Payloads boxed (M1
  T4: clippy `large_enum_variant`).
- **D13 — The Workspaces tab's sub-tabs.** `SUB_TABS = &["overview", "components"]`, the index held by the tab;
  `pane.next_subtab`/`prev_subtab` (`l`/`]`, `h`/`[`) switch on any row (`WORKSPACES_BROWSE`'s `PANE_SCROLL` becomes
  `PANE`). **Workspace level** (group or `overview` row): a table `name · type · kind · image:tag · port · status · used
  by` (`image:tag` of the first chosen container, `+n` for more; `port` the first host port, `+n`; status `—` until M3;
  used by: project slugs on the workspace's instance, `own: agy`), project-only rows after them marked `only <project>`;
  under a rule, `.htui/docker-compose.yml` (path under `~`) and the generated text (`compose:: compose_file` over the
  held rows; an `Err` shows its sentence in the error colour), scrolled by `pgdn`/`pgup`. `d` asks (WORKSPACES_CONFIRM)
  and sends `RemoveComponent`. **Project level** (a project row): its workspace components and its own, columns `name ·
  kind · use` (`workspace's :5432`, `own :5433`, `not used`, `only this project`); `u` cycles workspace's → own → not
  used → workspace's (`SetComponentUse`); on a project-only row `u` tells "only this project uses it" and `d` removes
  it; on a workspace component `d` tells "remove it on the workspace's components". The selected row's env lines
  (`compose::component_env`) under it, clashes in the error colour. `J`/`K` move the component cursor (with the detail
  focused `j`/`k` too, `Step::by_focus`'s rule). `N` on the components sub-tab opens the wizard (T6). One
  `WorkspaceComponents` read in flight, on activation, on a cursor move onto another workspace and after a sub-tab
  switch to components; held per workspace; a `ComponentsChanged` replaces it. The files outcome is told on the status
  line ("wrote .htui/docker-compose.yml, agy.env", "folder ~/workspaces/x is not on this box"); a read's outcome only
  when it wrote or removed a file (D11).
- **D14 — The wizard.** `ui/kit/wizard.rs`: a step machine `Wizard<S: WizardStep>` (ordered steps, `advance`, `back` →
  `Moved::{Step, Done, Closed}`, `replan` keeping the current step (if the new plan lacks it: the nearest earlier step
  that is in it, `debug_assert!`ed, never a panic), a crumb line `type › kind › version › clouds › name & port ›
  preview` with done steps dim and the current one accented). `workspaces/wizard.rs`: the add wizard in the detail
  pane's place, as MOD-116's forms. Steps: **type** (seven `ComponentType`s, each with its kind count; an empty type is
  dim and says "no kind yet: add one in Settings › Catalogue"), **kind** (`Name · slug · image:default · :port`), **version**
  (`spec.versions`, the default preselected), **services** (a services spec: options, `defaults` ticked) or **clouds**
  (> 1 container: `label · image · port · serves`, `default_on` ticked; floci's AWS and console), skipped otherwise
  (`space` toggles; ≥ 1 tick kept); **name & port** (name defaults to the kind slug, `-2`… when taken; the port field is
  the first proposed port, the rest shown as moving with it; a `ProposeComponentPorts` on entering the step; without a
  folder on this box it says "checked against the database only: no folder on this box", D10); **preview**
  (`compose_file` of the held rows plus the candidate, diffed by line against the current file with `similar`, `+` on
  added lines; `y`/`Enter` sends `AddComponent`). Each step's refusal shows on its error line (`NewComponent::refusal`,
  `service_clash`, a `Failed` reply). Top line on every step: `catalogue updated 3 days ago · U update` (the age is
  `ComponentCatalogueState::updated_ago(now)`, `model/component_kind.rs:1047`; Settings' `source_line` reads `published
  · <url> · r<n> · updated <age>`, so it is not reused); `U` (pick and toggle steps) sends M1's
  `UpdateComponentCatalogue`, its report (M1's `report_line`) replaces the line, then `ComponentKinds` is read again.
  `n`/`Esc` goes back a step; on the first step it closes. Opened by `N` on the components sub-tab (project row:
  project-only) and by `N`'s chooser on the overview sub-tab (a new row `component in <workspace>`). `Moved::Done` never
  closes the wizard: preview's `y` answers `Send(AddComponent)` and the wizard stays until a `ComponentsChanged` with
  `landed`, which closes it and puts the cursor on the new row.
- **D15 — Keys.** No new context: four acts in `[workspaces]`: `next_component` `J`, `prev_component` `K`, `use` `u`
  (T5), `update_catalogue` `U` (T6). `enter` stays `list.fold` (OQ2). Stacks: `WORKSPACES_COMPONENTS` (T5) =
  `[Layer::view(Workspaces, [Open, Stop, Resume, New, Target, Use, NextComponent, PrevComponent]), Layer::only(Common,
  [Delete]), PANE_PAGE, LIST_ALL, LAYOUT, HISTORY, GLOBAL]`; T6's `WORKSPACES_WIZARD_PICK` `[view(Workspaces,
  [UpdateCatalogue]), CONFIRM, LIST, MODAL]`, `WORKSPACES_WIZARD_TOGGLE` `[view(Workspaces, [UpdateCatalogue]), TOGGLE,
  CONFIRM, LIST, MODAL]`, `WORKSPACES_WIZARD_REVIEW` `[view(Workspaces, []), CONFIRM, PANE_SCROLL, MODAL]`; the name &
  port step uses `WORKSPACES_FORM`. `DECLARED` entries appended at the end; pins: `CATALOGUE.len()` 268 → 271 (T5) → 272
  (T6), positions 268-271; `DECLARED.len()` 122 → 123 → 126; the view-led count `views.len()` (`views.rs:2684`) 115 →
  116 → 119.
- **D16 — Snapshots are reviewed, never blindly accepted** (M1 D15): each `.snap.new` read against what the task moves.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Narrow online-only trait + cases | `htui-core/src/store/component_kind.rs`, `store/component_kind/conformance.rs`, `store/mem/component_kind.rs`, `htui-store/src/pg/component_kind.rs`, `writer.rs:2632`; runs `htui-core/tests/it/component_kind_store.rs`, `htui-store/tests/it/pg_component_kinds.rs` | `fn … -> impl Future<…> + Send`; `CASES` + runner; one Pg database per case |
| Mem cascades | `MemStore` `State::delete_workspace` (`mem.rs:7030`), `remove_project` (`:7163`), `remove_workspace_project` (`:3844`) | state-level, under the lock |
| Golden output | `insta` (an `htui-core` dev-dependency); `htui-core/tests/it/snapshots/` | `assert_snapshot!` over generated text |
| Worker serve module | `crates/htui/src/component_kind_settings.rs` (`REQUEST_NAMES`, `serve`), or-arm `store_worker.rs:3394-3400`; `workspace_setup.rs` (`serve_with_home`, disk under `spawn_blocking`) | writer or `Unreachable`; `Constraint` → `Failed` |
| Sub-tab cycling | `backlog/detail/mod.rs:282-289` (`cycle_next`/`cycle_prev`), `Pane::sub_tabs` (`workspaces/mod.rs:1077`) | index state, chip strip |
| Row cursor in a sub-tab | `BACKLOG_REQS` (`views.rs:1290`), `ReqsNextRow` `J` (`catalogue.rs:2394`) | own `J`/`K`, `PANE_PAGE` |
| Form in the detail pane | `workspaces/forms.rs` (`WorkspaceForm`, preview), `kit::form` | text fields over `WORKSPACES_FORM` |
| Key path | M1 T5 (`.claude/plans/mod-117-m1-catalogue.briefs/T5.md`) | act, row, `ALL`, `position()`, `len()` pins, stacks, `DECLARED`, keys doc |

## Tasks

Order: **T1 → (T2 ∥ T3) → T4 → T5 → T6.** T1 is the foundation (`htui-core`); T2 (`htui-core`, new files plus `lib.rs`
and `tests/it/main.rs`) and T3 (`htui-store`) have disjoint files and need only T1; T4-T6 share `crates/htui/src/`, so
they are serial. The M1 review fixes (R1a/R1b) are committed (`22549467`); T1 and T3 edit `store/mem/component_kind.rs`
and `pg/component_kind.rs` and read them at HEAD first. Each task keeps `cargo check --workspace --all-targets --all-features`
green, runs its crate checks (TOOL-15), greps logs for `SIGABRT`, never writes the extensibility test's forbidden agent
name, and commits as it goes.

### T1: Component model, store trait, MemStore (foundation; `verify: foundation`)

- **Files**:
  - `crates/htui-core/src/model/component.rs` (create); `model/mod.rs` (edit: `pub mod component;`, `pub use`);
    `model/ids.rs` (edit: `ComponentId` in the `id_newtype!` list after `ComponentKindId` `:149`)
  - `crates/htui-core/src/store/component.rs`, `store/component/conformance.rs` (create); `store/mod.rs` (edit: `pub mod
    component;`, `pub use`)
  - `crates/htui-core/src/store/component_kind.rs` (edit: `component_kind_in_use`, `delete_component_kind`'s doc)
  - `crates/htui-core/src/model/component_kind.rs` (edit: `TAG_WORD` `:51` is a private `static`; expose `pub(crate) fn
    is_tag_word(&str) -> bool` for D3's version rule; anchors re-checked after R1a)
  - `crates/htui-core/src/store/mem/component.rs` (create); `store/mem.rs` (edit: `mod component;` beside `:214`; two
    `State` fields beside `:545`, their inits beside `:729`; cascades in `State::delete_workspace` `:7030`,
    `remove_project` `:7163`, `remove_workspace_project` `:3844`); `store/mem/component_kind.rs` (edit: the in-use
    refusal in `State::delete_component_kind` `:243`)
  - `crates/htui-core/tests/it/component_store.rs` (create), `tests/it/main.rs` (edit: `mod`)
- **Types** (`htui_core::model::component`; `Debug, Clone, PartialEq, Eq, Serialize, Deserialize` unless noted):
  ```rust
  pub struct ComponentPort { pub container: String, pub port: String, pub host: u16 }   // port = KindPort.name
  pub enum ProjectUse { Workspace, Own(Vec<ComponentPort>), Unused }   impl ProjectUse { pub fn choice(&self) -> UseChoice; }
  #[derive(Copy)] pub enum UseChoice { Workspace, Own, Unused }
  impl UseChoice { pub fn next(self) -> Self; pub fn label(self) -> &'static str; }   // workspace's → own → not used
  pub struct Component { pub id: ComponentId, pub workspace_id: WorkspaceId, pub project_id: Option<ProjectId>,
      pub name: String, pub kind_id: ComponentKindId, pub kind_slug: String, pub spec: ComponentKindSpec,
      pub spec_format: u32, pub version: String, pub containers: Vec<String>, pub services: Vec<String>,
      pub ports: Vec<ComponentPort>, pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc> }
  pub struct NewComponent { pub id: ComponentId, pub workspace_id: WorkspaceId, pub project_id: Option<ProjectId>,
      pub name: String, pub kind_id: ComponentKindId, pub version: String, pub containers: Vec<String>,
      pub services: Vec<String>, pub ports: Vec<ComponentPort> }
  impl NewComponent { pub fn refusal(&self, spec: &ComponentKindSpec) -> Option<String>;      // D3's rules
      pub fn preview(&self, kind: &ComponentKind, now: DateTime<Utc>) -> Component; }      // the wizard's candidate
  pub struct ComponentUseRow { pub component_id: ComponentId, pub project_id: ProjectId, pub use_: ProjectUse,
      pub instance: Option<String>,                                           // Some iff Own (D7, frozen)
      pub updated_at: DateTime<Utc> }                                         // use_ never Workspace
  pub struct ComponentProject { pub id: ProjectId, pub slug: String, pub name: String, pub bound: bool }
  pub struct WorkspaceComponents { pub workspace_id: WorkspaceId, pub workspace_slug: String,
      pub projects: Vec<ComponentProject>,     // members, workspace_project.position then slug; no scope row
      pub components: Vec<Component>,          // name byte order
      pub uses: Vec<ComponentUseRow> }         // (component, project) order
  impl WorkspaceComponents {
      pub fn use_of(&self, component: ComponentId, project: ProjectId) -> ProjectUse;   // project-only: owner Workspace, others Unused
      pub fn used_by(&self, component: ComponentId) -> Vec<(&ComponentProject, UseChoice)>;
      pub fn service_names(&self) -> Vec<String>;                // D7, every instance
      pub fn service_clash(&self) -> Option<String>;             // first duplicate
      pub fn free_instance_word(&self, component: ComponentId, project_word: &str) -> String;   // word, word-2, … (D7)
      pub fn host_ports(&self) -> Vec<(u16, String)>;            // port, owner label (D6)
  }
  pub fn compose_word(slug: &str) -> String;                     // D7, ≤ 16 chars
  pub fn service_name(component: &str, instance: Option<&str>, container: Option<&str>) -> String;
  pub fn instance_services(component: &Component, instance: Option<&str>) -> Vec<(String, &KindContainer)>;
  pub fn password_var(service: &str) -> String;                  // D7
  pub const COMPONENT_NAME_MAX: usize = 24;
  ```
- **Trait** (`htui_core::store::component`, module doc mirrors `store/component_kind.rs`'s):
  ```rust
  pub trait ComponentStore: Send + Sync {
      fn workspace_components(&self, workspace: WorkspaceId)
          -> impl Future<Output = Result<WorkspaceComponents>> + Send;        // NotFound workspace
      fn component_host_ports(&self) -> impl Future<Output = Result<Vec<(u16, String)>>> + Send;  // every workspace
      fn add_component(&self, new: NewComponent) -> impl Future<Output = Result<Component>> + Send;   // D2, D6
      fn remove_component(&self, id: ComponentId) -> impl Future<Output = Result<WorkspaceComponents>> + Send;
      fn set_component_use(&self, component: ComponentId, project: ProjectId, use_: ProjectUse)
          -> impl Future<Output = Result<WorkspaceComponents>> + Send;        // Workspace deletes the row
  }
  // refusal texts, each `-> String`: project_not_in_workspace(project, workspace), component_name_taken(name),
  // component_service_clash(service), component_port_taken(port: u16, owner), component_is_project_only(name)
  // store/component_kind.rs:
  pub fn component_kind_in_use(slug: &str, users: &[(String, String)]) -> String;   // (component, workspace slug)
  ```
  Every write moves `updated_at` with the store's clock (Mem `self.now()`). Mem builds the would-be
  `WorkspaceComponents` and asks `service_clash`/`NewComponent::refusal` as Pg does, so both refuse in the same words.
  `set_component_use(Own)` stores `free_instance_word` (or keeps the stored word when already `Own`); D5's lock covers
  `add_component` and `set_component_use` only.
- **Tests first**:
  - Unit (`model/component.rs`): `compose_words_sanitise_slugs` (`Vulkan Tutorials`, `a..b`, `@x`, empty, a 20-char slug
    cut at 16 with no trailing `-`); `free_instance_words_skip_clashes` (`agy`, then `agy-2`);
    `service_names_cover_one_and_many_containers_and_own_instances`; `password_vars_follow_services` (`db-agy` →
    `DB_AGY_PASSWORD`); `new_component_refusals_cover_each_rule` (one row per D3 rule: bad name, bad version, no
    container, unknown container, two containers of a one-container kind, unknown service, services without a spec,
    missing port, extra port, duplicate host, host 0); `use_choice_cycles_three_ways`; `use_of_reads_rows_and_defaults`
    (no row → `Workspace`; project-only owner/other); `host_ports_name_their_owner`.
  - Conformance (`store/component/conformance.rs`, `COMPONENT_CASES`, 12): factory = `MemStore::demo()` / a fresh demo
    Pg database (`WORKSPACE_PLATFORM` with `PROJECT_HTUI` and `PROJECT_AGY`, the seeded catalogue), cases generic over
    `ComponentStore + ComponentKindStore + WriteStore`: `a_workspace_starts_with_no_components` (projects in position
    order, no scope row); `adding_copies_the_kind_spec_and_format`; `a_kind_edit_or_update_leaves_the_copy` (edit
    postgres, apply a catalogue with a changed postgres: the component's spec unchanged);
    `adding_refuses_a_taken_name_a_clash_and_a_taken_port` (port taken in the **other** workspace too);
    `a_project_only_component_needs_a_member_project`; `use_moves_workspace_own_unused_and_back` (`Own` stores the
    project word, a second `Own` keeps it, a project slug rename keeps it);
    `an_own_port_is_checked_and_a_project_only_component_takes_no_use`; `removing_a_component_drops_its_uses`;
    `deleting_a_kind_in_use_is_refused_naming_its_components` (user kind; the refusal comes after `NotFound` and
    bundled); `unlinking_a_project_drops_its_uses_and_own_components`; `deleting_the_workspace_or_a_project_drops_rows`;
    `host_ports_list_every_workspace`.
  - `tests/it/component_store.rs`: `component_cases_pass_on_mem_store` and the count pin (`12`, names unique); a Mem
    unit test in `store/mem/component.rs` `adding_refuses_a_kind_from_a_newer_htui` (state edit; T3 has the Pg twin), as
    `component_kind_store.rs`.
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib model::component::
  cargo test -p htui-core --all-features --test it -- component_store:: component_kind_store:: mem_store::
  cargo clippy -p htui-core --all-targets --all-features -- -D warnings && cargo clippy -p htui-core -- -D warnings && cargo fmt -p htui-core --check
  bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T1 (copied into its brief).

### T2: Compose and env generators, port allocator (after T1; parallel with T3)

- **Files**: `crates/htui-core/src/compose.rs` (create), `crates/htui-core/src/lib.rs` (edit: `pub mod compose;`),
  `crates/htui-core/tests/it/compose.rs` (create), `tests/it/main.rs` (edit), `tests/it/snapshots/it__compose__*.snap`
  (new).
- **Signatures** (`htui_core::compose`, all pure):
  ```rust
  pub const COMPOSE_FILE: &str = "docker-compose.yml";   pub const HTUI_DIR: &str = ".htui";
  pub const GENERATED_MARK: &str = "# Generated by htui";
  pub const BIND_HOST: &str = "127.0.0.1";
  pub fn compose_file(set: &WorkspaceComponents) -> Result<Option<String>, String>; // D8; Ok(None) without components,
                                                                                  // Err(component_service_clash) on a clash
  pub struct EnvClash { pub name: String, pub kept: String, pub dropped: String }
  pub struct ProjectEnv { pub project: ProjectId, pub slug: String, pub vars: Vec<(String, String)>,
      pub clashes: Vec<EnvClash> }
  pub fn project_env(set: &WorkspaceComponents, project: ProjectId) -> ProjectEnv;   // D9
  pub fn component_env(set: &WorkspaceComponents, component: ComponentId, project: ProjectId)
      -> Vec<(String, String)>;                                                    // one component's share
  pub fn env_file_text(workspace_slug: &str, env: &ProjectEnv) -> String;          // D9's text
  pub fn env_file_names(set: &WorkspaceComponents) -> BTreeMap<ProjectId, String>; // "<word>.env"; both colliding
                                                                                  // words "<word>-<id8>.env" (D11, OQ1)
  pub fn default_ports(spec: &ComponentKindSpec, containers: &[String]) -> Vec<ComponentPort>;
  pub fn pick_ports(wanted: &[ComponentPort], taken: &BTreeSet<u16>, is_free: impl FnMut(u16) -> bool)
      -> Result<Vec<ComponentPort>, String>;                                       // D10, shift ≤ 1000
  pub fn shift_ports(ports: &[ComponentPort], first: u16) -> Result<Vec<ComponentPort>, String>;
  // private: yaml_str (serde_json::to_string, `$` → `$$` for literals), env_value (D9 quoting), render_template
  ```
- **Fixture** (built in the test file from `bundled()` kinds, workspace `platform`, projects `htui` (unbound), `agy`
  (unbound) and `web` (bound)): `db` postgres 18 (agy `Own` on 5433, web `Unused`); `cache` redis 8; `aws` localstack
  with services `s3,sqs`; `cloud` floci `latest` with `aws`, `az`, `ui` (az mounts the socket), htui `Own` shifted by +1000;
  `store` minio (command, two ports); `search` meilisearch project-only for `web`.
- **Tests first**:
  - Golden (`tests/it/compose.rs`, insta): `compose_of_the_fixture` (whole file, labels, `name` from the workspace id);
    `env_of_htui`, `env_of_agy`, `env_of_web` (`env_file_text`); `compose_of_floci_alone`;
    `the_same_rows_give_the_same_bytes` (rows and uses shuffled → identical text, `project_env` identical);
    `no_component_no_file`; `a_service_clash_is_an_err_not_a_file`; `colliding_project_words_get_distinct_env_files`.
  - Unit (`compose.rs`): `scalars_are_json_strings` (a value with `: `, `#`, `no`, a quote);
    `every_literal_dollar_is_doubled` (command, healthcheck test, env value, services join; the `${…_PASSWORD}`
    reference raw); `a_generated_variable_replaces_a_fixed_one`; `a_slug_with_a_newline_stays_in_its_comment` (compose
    and env headers); `labels_name_workspace_component_and_own_project`;
    `the_project_name_follows_the_workspace_id_not_the_slug`; `password_vars_are_variables_never_values`;
    `services_join_in_options_order`; `healthchecks_are_emitted_only_when_set`; `env_values_needing_quotes_are_quoted`
    (backtick escaped, newline as `\n`); `env_never_holds_the_password_project_var`;
    `an_env_clash_keeps_the_first_by_component_name`; `unused_gives_nothing_and_own_gives_its_ports`;
    `pick_ports_skips_taken_and_bound_together`; `pick_ports_moves_floci_five_together`;
    `pick_ports_gives_up_after_a_thousand`; `shift_ports_refuses_out_of_range`;
    `default_ports_follow_the_chosen_containers`.
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib compose::
  cargo insta test -p htui-core --all-features --test it -- compose::   # then cargo insta pending-snapshots; read each (D16)
  cargo test -p htui-core --all-features --test it compose::
  cargo clippy -p htui-core --all-targets --all-features -- -D warnings && cargo clippy -p htui-core -- -D warnings && cargo fmt -p htui-core --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T2 (copied into its brief).

### T3: Migration 0054, PgStore, `Writer` (after T1; parallel with T2)

- **Files**:
  - `crates/htui-store/migrations/0054_workspace_components.sql` (create, D4)
  - `crates/htui-store/src/pg/component.rs` (create), `crates/htui-store/src/pg/mod.rs` (edit: `mod component;`)
  - `crates/htui-store/src/pg/component_kind.rs` (edit: `delete_component_kind` in-use refusal, D6)
  - `crates/htui-store/src/writer.rs` (edit: `impl ComponentStore for Writer` beside `:2632`)
  - `crates/htui-store/.sqlx/query-<hash>.json` (create, one per new query)
  - `crates/htui-store/tests/it/pg_components.rs` (create), `tests/it/main.rs` (edit)
  - `crates/htui-store/tests/it/migrations.rs` (edit: the `TABLES` doc `:25`, `:43`; list after `:136` gains
    `component`, `component_use`; the applied list `:160` (`…, 53, 54`) and its message `:186`; `TABLES.len()` 67 → 69
    `:203-205` and the messages `:223`, `:229`, `:243`; `Pending(53)` `:4791`, `:4892`; `MigrationsPending(53)` `:4901`,
    `:4924`; the count `53` `:5076-5077`; every "fifty-three … 0053_component_catalogue.sql" text → "fifty-four …
    MOD-117 M2's 0054_workspace_components.sql"; new `migration_0054_creates_workspace_components`)
  - `crates/htui-store/tests/it/connect.rs` (edit: `Pending(53)` `:140`, `:241`, `pending, 53` `:155`, their messages)
- **PgStore** (`impl ComponentStore for PgStore`, `sqlx::query!`/`query_as!`; `spec` and `ports` through
  `sqlx::types::Json<…>`, a bad document a `StoreError::Backend`):
  - `workspace_components`: the workspace's slug (`NotFound`), members (`workspace_project` ⋈ `project` where
    `owner_workspace_id IS NULL`, by `position, slug`, `bound = secret_provider IS NOT NULL`), components ⋈
    `component_kind` for `kind_slug` (`ORDER BY name COLLATE "C"`), uses.
  - `component_host_ports`: every `ports` element of `component` and of `component_use` (`jsonb_array_elements`), with
    the owner label (D6), by port.
  - `add_component`: one transaction, D5's advisory lock first (`advisory_xact_lock`, `pg/write.rs:861`, no new `.sqlx`
    entry); D6's order; `INSERT … SELECT spec, spec_format FROM component_kind` (D2); a `23505` on `uq_component_name` →
    `component_name_taken`; a `23503` on `fk_component_member` → `project_not_in_workspace`.
  - `remove_component`: `DELETE … RETURNING workspace_id` (none → `NotFound`; no lock, D5), then the workspace's read.
  - `set_component_use`: the advisory lock; checks (D6); `Workspace` → `DELETE`; `Own`/`Unused` → upsert on the primary
    key with `updated_at = now()`; `Own` writes `instance` = the stored word when already `Own`, else
    `free_instance_word` (D7); `Unused` writes `instance` NULL; then the read.
  - `delete_component_kind`: after `NotFound` and bundled, `SELECT c.name, w.slug FROM component c JOIN workspace w …
    WHERE kind_id = $1 ORDER BY w.slug, c.name`; non-empty → `component_kind_in_use`; a `23001` from the `DELETE` →
    re-read and the same refusal.
- **`.sqlx`**: migrate the scratch DB to 54 first (`docs/hr-sandbox.md:226-236`: `htui_sqlx` on localhost:5439, `cargo
  sqlx migrate run --source migrations`, then `cargo sqlx prepare -- --all-targets --all-features` from
  `crates/htui-store`); commit only new `query-*.json`. Never prepare against the compose `htui` database.
- **Tests first**: `pg_components.rs`: `component_cases_pass_on_pg` (loops `COMPONENT_CASES`, a demo database per case,
  as `pg_component_kinds.rs`); `two_adds_at_once_never_share_a_port` (two pools, `tokio::join!`, same port: one
  `component_port_taken`); `a_workspace_delete_racing_an_add_never_deadlocks` (two pools: a workspace delete and an add
  in the same workspace at once, repeated; never `40P01`); `a_row_from_a_newer_htui_reads` (raise a component's
  `spec_format` and add an unknown spec field by SQL: it reads, fields dropped);
  `adding_refuses_a_kind_from_a_newer_htui` (raise the kind's by SQL); `the_writer_forwards_both_ways`
  (`Writer::Online`, `Writer::Memory`). `migration_0054_creates_workspace_components` (over v53 via `MIGRATOR.run_to(54,
  …)` as the 0053 test `:12266`): a bad name, an empty `containers`, a non-array `ports`, `own` without ports, `none`
  with ports, `own` without an `instance`, `none` with one, an `instance` outside `^[a-z0-9-]{1,16}$`, a use whose
  workspace differs from its component's, a non-member project are refused (`23514`/`23503`); deleting a kind in use
  answers `23001`; a workspace delete, a project delete and an unlink cascade.
- **Check**:
  ```bash
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui-store --all-features -E 'binary(it)'
  cargo test -p htui-store --all-features --lib
  (cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)
  cargo clippy -p htui-store --all-targets --all-features -- -D warnings && cargo clippy -p htui-store -- -D warnings && cargo fmt -p htui-store --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T3 (copied into its brief).

### T4: Worker requests, files in `.htui/`, the overview's components (after T2 and T3)

- **Files**:
  - `crates/htui/src/components.rs` (create: `REQUEST_NAMES`, `serve`, `serve_with_home`, `write_files`, the bind
    probe), `crates/htui/src/lib.rs` (edit: `mod`)
  - `crates/htui/src/store_worker.rs` (edit: five `StoreRequest` variants beside `:538`, `name()` arms beside `:1831`,
    three `StoreReply` variants, the or-arm beside `:3394-3400`, name pins in its tests)
  - `crates/htui/src/workspaces.rs` (edit: `WorkspaceOverview.components: WorkspaceComponents`, read in `overview`
    `:212-298`, its tests)
  - `crates/htui/src/workspace_setup.rs` (edit: after `NewProject` links a project, `components::write_files` for its
    workspace; the outcome is logged, never a refusal)
  - `crates/htui/src/testkit.rs` (edit: `Harness` holds a `tempfile::TempDir` home; the five component requests go to
    `components::serve_with_home(…, Some(home))` in **both** dispatchers: `drive`'s catch-all `(request, _)` arm
    (`:433`) and `serve_next`'s `(request, ..)` arm (`:654`), each today `store_worker::serve_with_qdrant_env`; `pub fn
    home(&self) -> &Path`)
- **Signatures**:
  ```rust
  pub const REQUEST_NAMES: [&str; 5] = ["workspace_components", "propose_component_ports", "add_component",
      "remove_component", "set_component_use"];
  pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply>;   // dirs::home_dir()
  pub async fn serve_with_home(backend: &Backend, request: &StoreRequest, home: Option<&Path>) -> Result<StoreReply>;
  pub async fn write_files(writer: &Writer, workspace: WorkspaceId, this_box: Option<BoxId>, home: Option<&Path>)
      -> Result<FilesOutcome>;   // callers pass backend.box_info()'s id, as overview does (workspaces.rs:218)
  pub struct ComponentsRead { pub set: WorkspaceComponents, pub folder: Option<PathBuf>, pub files: FilesOutcome }
  pub struct ComponentsChange { pub read: ComponentsRead, pub landed: Option<ComponentId> }   // files in read
  pub enum FilesOutcome { Written { written: Vec<PathBuf>, removed: Vec<PathBuf>, kept_foreign: Vec<PathBuf> },
      NoFolder(Option<PathBuf>), NewerHtui(String), Failed(String) }   // NoFolder(None): no workspace_root
  impl FilesOutcome { pub fn told(&self, home: Option<&Path>) -> String;   // the status line (D13)
      pub fn changed(&self) -> bool; }                                       // a read tells only when true
  fn bound(port: u16) -> bool;              // D10: 0.0.0.0:p or 127.0.0.1:p refuses a bind; spawn_blocking
  ```
  `StoreRequest::{WorkspaceComponents(WorkspaceId), ProposeComponentPorts { workspace: WorkspaceId, wanted:
  Vec<ComponentPort> }, AddComponent { new: Box<NewComponent> }, RemoveComponent { id: ComponentId }, SetComponentUse {
  component: ComponentId, project: ProjectId, to: UseChoice }}`; `StoreReply::{WorkspaceComponents(Box<ComponentsRead>),
  ComponentPortsProposed { ports: Vec<ComponentPort>, probed: bool }, ComponentsChanged(Box<ComponentsChange>)}`
  (`probed` false: no folder on this box, D10). `WorkspaceComponents`: the read, then `write_files` (D11: a read heals a
  stale `.htui/`). The bind probe runs only when the workspace's folder exists on this box (D10). `AddComponent`: the
  probe of `new.ports` first ("port 5432 is in use on this box"), then the store, then `write_files`. `SetComponentUse {
  to: Own }`: `pick_ports(component's ports, component_host_ports, !bound)` (or `|_| true` without a folder), then the
  store. `write_files` (D11): read the set and this box's folder (`hierarchy::snapshot` + `hierarchy::workspace_root`,
  as `workspaces::overview`); any component's `spec_format` > `COMPONENT_SPEC_FORMAT` → `NewerHtui(name)`, a
  `compose_file` `Err` → `Failed`, nothing written; generate (`compose_file`, `env_file_names`, `project_env` +
  `env_file_text` per unbound member with ≥ 1 variable), then one `spawn_blocking` doing D11's disk steps
  (`NamedTempFile::new_in` + `persist`). The five are served inline (no clone-length work); a new or-arm in `try_serve`.
  No new exhaustive `match` outside `store_worker.rs` and `testkit.rs` (`cargo check` lists any).
- **Tests first** (`components.rs`, `Backend::Memory(MemStore::demo())`, a temp home with `<home>/workspaces/platform`
  made by the test): `add_writes_the_compose_and_each_unbound_projects_env`; `a_bound_project_gets_no_env_file` (bind
  `agy` through Settings › Secrets' write); `an_unchanged_file_is_not_rewritten` (bytes and mtime);
  `removing_the_last_component_removes_the_generated_files`; `a_file_without_the_mark_is_never_removed` (nor a marked
  file other than `docker-compose.yml`/`*.env`, nor a `.tmp*`); `a_read_rewrites_files_another_box_left_stale`;
  `a_component_from_a_newer_htui_writes_nothing`; `a_missing_folder_is_told_and_the_store_write_stands`;
  `a_dotfile_htui_that_is_a_file_is_told`; `propose_skips_a_port_bound_on_this_box` (bind `127.0.0.1:0`, ask for that
  port: the proposal moves); `a_wildcard_listener_counts_as_bound` (bind `0.0.0.0:0`);
  `propose_ignores_local_binds_without_a_folder` (`probed` false); `propose_skips_ports_of_other_workspaces`;
  `own_use_gets_free_ports_and_rewrites_the_env`; `adding_on_a_bound_port_is_refused_in_a_sentence`;
  `a_constraint_answers_failed_with_its_sentence`; `offline_every_request_is_unreachable_before_any_disk_step`.
  `store_worker.rs`: the five names. `workspaces.rs`: `the_overview_carries_the_workspace_components`.
  `workspace_setup.rs`: `a_new_project_gets_its_env_file_when_components_exist`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- components:: store_worker:: workspaces:: workspace_setup:: testkit::
  cargo clippy -p htui --all-targets --all-features -- -D warnings && cargo clippy -p htui -- -D warnings && cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T4 (copied into its brief).

### T5: Sub-tabs, the components sub-tab, the overview line, the preview note (after T4)

- **Files**:
  - `crates/htui/src/ui/tabs/workspaces/components.rs` (create: `ComponentsView` — held read per workspace, cursor,
    scroll, table and compose lines, project-level rows and env, the remove question)
  - `crates/htui/src/ui/tabs/workspaces/mod.rs` (edit: `SubTab`, `SUB_TABS` `:252`, `render_detail` `:995` (its
    `.sub_tabs(SUB_TABS, 0)` `:1077`), `on_key` `:1759`: `PaneNextSubtab`/`PanePrevSubtab` and the components stack by
    sub-tab, `on_reply`, `wants`, `absorbs_failure` for the five names, hints)
  - `workspaces/overview.rs` (edit: `workspace_lines` `:142` a `components` line, `db postgres:18 :5432 · cache …` or
    `none · add one on the components sub-tab`; `project_lines` `:268` the ones the project uses, with its use)
  - `workspaces/forms.rs` (edit: `COMPONENTS_NOTE` `:59`, pushed `:404`, becomes `.htui/docker-compose.yml` "the
    components, generated" and `.htui/<project>.env` "ports and URLs of projects without Infisical, no secrets")
  - `crates/htui/src/keys/catalogue.rs` (edit: `Act::{WorkspacesNextComponent, WorkspacesPrevComponent, WorkspacesUse}`
    in the enum beside `WorkspacesTarget`, three rows after the `target` row `~:1932` (`J`, `K`, `u`), test `ALL`,
    `position()` 268-270, `CATALOGUE.len()` 268 → 271 with a comment line)
  - `crates/htui/src/keys/views.rs` (edit: `WORKSPACES_BROWSE` `:1418` `PANE_SCROLL` → `PANE`; `WORKSPACES_COMPONENTS`
    (D15) after `WORKSPACES_FORM`; the all-stacks list `~:1776`; `DELEGATES` `:1786` entry with a `WORKSPACES_TAB_RS`
    const if the handled-acts test asks; resolve tests beside `:2348`; the view-led count `assert_eq!(views.len(), 115)`
    `:2684` → 116 with a comment line)
  - `crates/htui/src/keys/stack.rs` (edit: `("in Workspaces > Components", views::WORKSPACES_COMPONENTS)` appended after
    `:418-422`; `DECLARED.len()` 122 → 123 `:527` with a comment line)
  - `docs/htui-keys.md` (regenerated)
  - `crates/htui/tests/it/workspaces_components.rs` (create), `tests/it/main.rs` (edit)
  - snapshots: every `it__workspaces_tab__*`, `it__workspaces_manage__*`, `it__workspaces_create__*` that draws the
    detail pane (chips `overview · components`), the overview ones (components line), `workspace_form*` (preview)
- **Behaviour**: D13. `wants_requests` is unchanged; the components read goes out from the tab's own events (as the
  overview's, `read_if_due`). Words are `pub(super) const`s so tests assert on them.
- **Tests first**:
  - Unit (`components.rs`): `the_table_lists_workspace_then_project_only_components`;
    `ports_and_images_show_plus_n_for_more`; `used_by_names_workspace_and_own_users`;
    `the_compose_under_the_table_is_the_generated_text`; `project_rows_show_use_and_the_selected_env`;
    `u_sends_the_next_use`; `u_on_a_project_only_row_tells_and_sends_nothing`; `d_asks_then_sends_remove`;
    `d_on_a_workspace_component_at_project_level_tells`; `j_k_move_the_component_cursor_when_the_detail_is_focused`;
    `a_changed_reply_replaces_the_held_rows_and_tells_the_files`; `a_read_tells_the_files_only_when_it_changed_them`;
    `offline_says_unavailable`.
  - `mod.rs` units: `l_and_h_switch_sub_tabs_on_any_row`; `switching_to_components_reads_once`.
  - `keys::` units: moved pins; `workspaces_use_is_u` and the two `J`/`K` rows; `resolve(WORKSPACES_BROWSE, "l") ==
    [PaneNextSubtab]`; `resolve(WORKSPACES_COMPONENTS, "u") == [WorkspacesUse]`, `"J"`, `"d"`, `"enter" == [ListFold]`.
  - `tests/it/workspaces_components.rs` (`Harness::demo()`, components added by request): snapshots
    `components_workspace_100` (two components, compose underneath) and `components_project_100` (agy on its own
    instance, env shown); `u_cycles_agy_and_writes_its_env_file` (under `harness.home()`); `d_removes_a_component`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- keys:: ui::tabs::workspaces::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it)'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # D16: chips, overview line, preview, new files
  cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
  cargo clippy -p htui --all-targets --all-features -- -D warnings && cargo clippy -p htui -- -D warnings && cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T5 (copied into its brief).

### T6: The add-component wizard and `U` (after T5)

- **Files**:
  - `crates/htui/src/ui/kit/wizard.rs` (create), `crates/htui/src/ui/kit/mod.rs` (edit: `pub mod wizard;`)
  - `crates/htui/src/ui/tabs/workspaces/wizard.rs` (create: `ComponentWizard`, its steps, preview diff)
  - `crates/htui/src/ui/tabs/workspaces/mod.rs` (edit: `Mode::Wizard(Box<ComponentWizard>)`, `has_form`, `N` on the
    components sub-tab, `NewWhat::Component(WorkspaceId)` and its chooser row in `begin_new` `:1112`, `chosen` `:1139`;
    replies `ComponentKinds`, `ComponentCatalogueUpdated`, `ComponentPortsProposed`, `ComponentsChanged`)
  - `crates/htui/src/ui/tabs/settings/component_catalogue.rs` (edit: `report_line` `:1111` becomes `pub(crate)`; the
    report's survival fix below; R1b edited this file, read it at HEAD)
  - `crates/htui/src/keys/catalogue.rs` (edit: `Act::WorkspacesUpdateCatalogue` (`update_catalogue`, `U`, "update
    catalogue"), `ALL`, `position()` 271, `CATALOGUE.len()` 271 → 272 with a comment line);
    `crates/htui/src/keys/views.rs` (edit: three wizard stacks (D15), all-stacks list, `DELEGATES` if asked, resolve
    tests, `views.len()` `:2684` 116 → 119 with a comment line); `crates/htui/src/keys/stack.rs` (edit: three entries
    appended, `"in the component wizard's lists"`, `"… choices"`, `"… preview"`; `len()` 123 → 126)
  - `docs/htui-keys.md` (regenerated)
  - `crates/htui/tests/it/workspaces_wizard.rs` (create), `tests/it/main.rs` (edit); snapshots: the chooser
    (`it__workspaces_create__chooser_100`), new wizard files
- **Signatures**:
  ```rust
  // ui/kit/wizard.rs
  pub trait WizardStep: Copy + Eq { fn label(self) -> &'static str; }
  pub enum Moved { Step, Done, Closed }
  pub struct Wizard<S: WizardStep> { steps: Vec<S>, at: usize }
  impl<S: WizardStep> Wizard<S> {
      pub fn new(steps: Vec<S>) -> Self;  pub fn current(&self) -> S;  pub fn position(&self) -> (usize, usize);
      pub fn advance(&mut self) -> Moved;  pub fn back(&mut self) -> Moved;
      pub fn replan(&mut self, steps: Vec<S>);            // keeps the current step, else the nearest earlier one in
                                                          // `steps` (debug_assert!, never a panic; D14)
      pub fn crumbs(&self, theme: &Theme, accent: Style) -> Line<'static>;
  }
  // ui/tabs/workspaces/wizard.rs
  pub(super) enum Step { Type, Kind, Version, Services, Clouds, NamePort, Preview }
  pub(super) struct ComponentWizard { /* workspace, project, read: ComponentsRead, kinds, state, wizard, picks,
      name/port fields, proposed ports, error, report line */ }
  pub(super) enum WizardOutcome { Stay, Send(StoreRequest), Close }
  impl ComponentWizard {
      pub(super) fn new(read: ComponentsRead, project: Option<ProjectId>) -> (Self, StoreRequest);   // asks ComponentKinds
      pub(super) fn on_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> WizardOutcome;
      pub(super) fn on_reply(&mut self, reply: &StoreReply) -> WizardOutcome;
      pub(super) fn stack(&self) -> Stack<'static>;  pub(super) fn render(&self, frame, area, ctx);
  }
  fn preview_lines(current: Option<&str>, next: &str) -> Vec<(bool, String)>;   // similar::TextDiff, true = added
  ```
- **Behaviour**: D14. The candidate is `NewComponent::preview(&kind, now)` pushed into a clone of the held set, so the
  preview, the clash check and the env read exactly as the stored rows will (D2: the store copies the same kind). The
  kind list is the `ComponentKinds` reply's; offline (`Failed`/`Unreachable`) the wizard says "the catalogue needs the
  database" and only closes. A second `U` while one runs is ignored silently, as Settings › Catalogue's `updating` flag
  does since R1b (`95d6ad00` removed `STILL_UPDATING`). `Moved::Done` never closes: preview's `y` answers
  `Send(AddComponent)` and the wizard stays until `ComponentsChanged { landed }` (D14). A `ComponentPortsProposed {
  probed: false }` shows D10's "checked against the database only" line.
- **Settings › Catalogue report survival (low from M1's review fix round)**: `settings/component_catalogue.rs:546`
  (`on_kinds`; field `report_survives_read` `:211`, set `:1329`): with `n`/`e`/`d` allowed during an update, the flag
  lets exactly one later `ComponentKinds` read keep the report, not the read the update asked for, so a form's read can
  wipe the report as soon as it arrives. Fix: tie the report's survival to the update's own read (e.g. a
  generation/token on the read the update reply triggers).
- **Tests first**:
  - Unit (`kit/wizard.rs`): `advance_and_back_walk_the_steps`; `back_on_the_first_step_closes`;
    `replan_keeps_the_current_step`; `replan_without_the_current_step_falls_back`; `crumbs_mark_done_and_current`.
  - Unit (`workspaces/wizard.rs`): `postgres_skips_services_and_clouds`; `localstack_offers_its_services_with_defaults`;
    `floci_ticks_aws_and_console_and_keeps_one`; `the_name_defaults_to_the_slug_and_avoids_taken_ones`;
    `editing_the_port_moves_the_others_together`; `the_preview_marks_only_new_lines`;
    `a_clash_or_refusal_stays_on_its_step`; `u_sends_one_update_and_the_report_replaces_the_age`;
    `a_failed_add_stays_on_the_preview_with_the_sentence`; `y_sends_the_add_and_stays_until_it_lands`;
    `without_a_folder_the_port_step_says_database_only`; `n_goes_back_and_esc_on_the_first_step_closes`;
    `a_project_row_adds_a_project_only_component`.
  - Unit (`settings/component_catalogue.rs` `tests`): `the_report_lives_until_the_updates_own_read` (a form read
    interleaved before the update's read: the report stays; the update's read keeps it; the next read drops it).
  - `keys::` units: moved pins; `workspaces_update_catalogue_is_u`; resolve over the three stacks (`space` toggles,
    `enter` is `confirm.yes`, `U`).
  - `tests/it/workspaces_wizard.rs` (`Harness::demo()`, components sub-tab, `N`): snapshots per step at 100×30
    (`wizard_type`, `wizard_clouds_floci`, `wizard_name_port`, `wizard_preview`); `adding_postgres_lands_on_its_row`
    (files under `harness.home()`); `the_chooser_offers_a_component`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- keys:: ui::kit::wizard:: ui::tabs::workspaces:: ui::tabs::settings::component_catalogue::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it)'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # D16: chooser + new files only
  cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
  cargo clippy -p htui --all-targets --all-features -- -D warnings && cargo clippy -p htui -- -D warnings && cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T6 (copied into its brief).

## Validation (after T6, the merged tree)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy --workspace -- -D warnings
bash scripts/gate.sh                        # grep the log for SIGABRT
(cd crates/htui-store && DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx cargo sqlx prepare --check -- --all-targets --all-features)
cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
```

Manual (`--demo`, a scratch `HOME` with `workspaces/platform`): `l` shows components; `N` adds PostgreSQL 18 and floci
(AWS + console ticked); compose and `.htui/` files match; `u` on `agy` moves it to its own port; `d` removes one.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| Hand-written YAML drifts from compose's grammar | Medium | JSON-quoted scalars, fixed key order, golden tests over every bundled kind shape; host `docker compose config` owed |
| A harness test writes into the real `~/workspaces/<slug>` | Medium | T4 routes component requests through the harness's temp home; folders are never created (D11) |
| The sub-tab chips move every Workspaces snapshot and hide a regression | High | D16: each `.snap.new` read; T5 lists what moves |
| Parallel items touch `store_worker.rs`, `catalogue.rs`, migrations | Medium | additions beside named anchors; T3 checks `ls migrations` first (0054 still free) |
| M1 review fixes and T1/T3 edit the same kind files | Low (R1a/R1b landed) | T1/T3 read them at HEAD; anchors re-checked at `22549467` |
| A table lock deadlocks against delete cascades | Medium | D5: an advisory lock on writes that place a port; T3's race test |

## Acceptance

- [ ] T1-T6 complete; 12 component conformance cases green on MemStore and PgStore; new `.sqlx` entries
- [ ] A component stores a copy of its kind; a kind edit or catalogue update leaves it; a kind in use cannot be deleted
- [ ] Compose and env are byte-stable for the same rows; passwords only as `${…_PASSWORD}`; env never holds a secret
- [ ] Ports never collide across workspaces; floci's ports move together; a bound port is skipped
- [ ] `.htui/docker-compose.yml` and each unbound project's env file follow every component change
- [ ] Workspaces tab: overview · components sub-tabs, table + compose, project use with env, remove, the wizard, `U`
- [ ] Every new key in `keys.toml`'s catalogue; keys doc matches; no M3 behaviour shipped; Validation passes

## Owed on the host

- `docker compose -f <ws>/.htui/docker-compose.yml config` over every bundled kind (floci with all five clouds):
  accepted, `${…_PASSWORD}` unset only. **Real use**: the maintainer's Postgres and floci added through the wizard.
  Postgres gate on the merged tree and the live-Qdrant suites (sandbox limits).

## Open questions

None blocks M2; OQ1 and OQ3 are answered by the maintainer (2026-11-19); the rest proceed on the recommendation.

- **OQ1 — The env file's shape.** R-SEC-5 is per project; the design and PRD Q1 name one `.htui/.env`, which cannot hold
  two projects' `DATABASE_URL` (dotenv has no sections) and which compose auto-reads for interpolation. **Answered by
  the maintainer, 2026-11-19: one env file per project, `.htui/<project word>.env`** (D11; colliding words get
  `-<id8>`), said by the preview; M3 reads the same file.
- **OQ2 — The key that cycles a project's use.** `Enter` is `list.fold` in the Workspaces tab. **Recommendation: `u`
  ("use"), configurable as `[workspaces] use`**; `Enter` stays the fold.
- **OQ3 — `{host}` in project URLs.** The design shows `localhost`. **Answered by the maintainer, 2026-11-19:
  `127.0.0.1`**, the address the ports are bound to (`localhost` can resolve to `::1` first and miss an IPv4-only bind).
- **OQ4 — Deleting a workspace or project with components.** **Recommendation: rows cascade (D4), uncounted in M2's
  delete warning** (`DeleteReach` unchanged); M3 counts them when it stops their containers.
- **OQ5 — A version the catalogue no longer lists.** **Recommendation: a component keeps it** (D3).

## Notes for M3

- **Status, start/stop**: key on `WorkspaceComponents::service_names()`/`instance_services` and the `htui.*` labels,
  project `htui-<last 8 hex of the workspace id>` (D8); `up -d --wait <service>` uses the emitted healthchecks; M2
  stores no status. Start/stop/prepare call `write_files` first and refuse when it fails. Remove, a use change, an
  unlink and a delete run `docker compose rm -sf <service>` (by label) before the store write.
- **Passwords**: one per instance of a kind with `password`, `password_var(service)` (`DB_PASSWORD`, `DB_AGY_PASSWORD`),
  keyed by (workspace id, service), stable under D7's frozen names; a project's `password.project_var` is that of the
  instance it uses (`use_of`). A workspace instance shared by bound and unbound projects keeps its password in the
  keyring; Infisical gets a copy at each bound project's path. When a `project_env` name equals a password's
  `project_var`, the secret layer wins and the clash is shown.
- **Infisical**: a bound project's env is `compose::project_env` (M2 writes no file for it); unbound ones read `.htui/`
  files named by `env_file_names` (OQ1). Regenerate on a binding change, an unlink and a project delete (M2 does not).
- **Prepare stage**: a project's components = its project-only ones plus each workspace component it does not mark
  `Unused`; the copy (D2) is what starts. Prepare keys on `run.workspace_id` (0019, nullable): a run without a workspace
  starts nothing; no folder on the target's box → a typed failure. Offline components are not mirrored, so an offline
  prepare fails "components need the database". **Deletes** (OQ4): count components, stop their containers, keep
  volumes.

## Verified claims

| task | claim | verdict | evidence |
|---|---|---|---|
| T1, T3, T4 | Plan base: M1 T1-T5 landed, 0053 the latest migration, 0054 free; Demo `platform` holds `htui` (pos 0), `agy` (pos 1) | true | `ls migrations` ends `0053_component_catalogue.sql`; HEAD `0aa802aa` (R1a/R1b commits on top of `20b6df31`); `fixtures.rs:736-744` |
| T1, T3 | Scope rows carry `owner_workspace_id`, never join `workspace_project`; `workspace_project` PK `(workspace_id, project_id)`, both FKs `ON DELETE CASCADE`, never altered; `remove_workspace_project` `traits.rs:911` | true | `0026_workspace_scope.sql:4-8`; `mem.rs:9715` `scope_row_of`; `0001_init.sql:161-166`, later migrations only read it; `traits.rs:911`, `:1701`, `:1711` |
| T1, T2 | `template_placeholders` checks `{port.<name>}` against the container's ports | true (re-checked after R1a) | `model/component_kind.rs:805-823` at `22549467`, fn `:867` |
| T1, T2 | Kind host ports distinct across the kind | true (re-checked after R1a) | `check_containers` `:750`, `host_ports` set outside the container loop `:753`, `:788-789` |
| T1 | D3 version uses M1's `TAG_WORD` | false → amended | `TAG_WORD` is a private `static` (`:51`, unmoved by R1a); T1 now exposes `is_tag_word` |
| T1 | `MemStore::from_demo` seeds the bundled catalogue; Kind `State` fields `mem.rs:545-547`, inits `:729-730`, `mod component_kind;` `:214`; `ComponentKindId` `ids.rs:149`; Mem cascades `delete_workspace` `:7030`, `remove_project` `:7163`, `remove_workspace_project` `:3844` (on `State`) | true | `mem.rs:738` `apply_bundled_component_catalogue()`; `mem.rs:545`, `:547`, `:729-730`, `:214`; `id_newtype!(` `ids.rs:77`, `:149`; all in `impl State` (`:2087`) |
| T1, T3 | `component_kind_is_bundled`, `component_kind_from_newer_htui(slug, format)` exist; a catalogue merge never deletes a kind (`RESTRICT` safe) | true | `store/component_kind.rs:139`, `:145`; `CataloguePlan { inserts, updates }` (`model/component_kind.rs:384`) |
| T1, T3 | Kind spec reads unknown fields leniently (D4 "fields dropped") | true | `deny_unknown_fields` only on the file's private entry types (`:432-533`), not `ComponentKindSpec` |
| T2, T6 | 7 `ComponentType`s; bundled: localstack `SERVICES`, floci 5 containers, `az` `docker_socket`, minio command, 5 healthchecks, 12 kinds | true | `catalogue/components.toml` parsed; `ComponentType` `:60-70` |
| T2 | No YAML crate in `Cargo.lock`; `serde_json` an `htui-core` dependency, `insta` a dev-dependency; no `compose` module | true | no `yaml`/`yml` in `Cargo.lock`; `htui-core/Cargo.toml:20`, `:37`; `lib.rs:11-26` |
| T2 | JSON string = valid YAML 1.2 double-quoted scalar; compose interpolates `${X}`, `$$` literal | unverifiable | YAML 1.2 is a JSON superset by spec; no YAML parser or docker in the sandbox; host `docker compose config` owed |
| T3 | D4 DDL valid; composite FKs cascade on unlink/project/workspace delete; NULL `project_id` skips the member FK; Postgres 18 answers `23001` for `ON DELETE RESTRICT` | true | scratch DB on PG 18.7 (`localhost:5439`): unlink dropped the project-only row and the use, workspace delete dropped all, non-member `23503`; same probe: `23001 … violates RESTRICT setting` |
| T3 | `pg/mod.rs` `mod component_kind;` `:8`; `impl ComponentKindStore for Writer` `writer.rs:2632`; `Writer::{Memory, Online}`; Migration pins: `migrations.rs` `:25`, `:43`, list `:134-136`, `:160`, `:186`, `:203-205`, `:223`, `:229`, `:243`, `Pending(53)` `:4791`, `:4892`, `MigrationsPending(53)` `:4901`, `:4924`, `53` `:5076-5077`; `connect.rs` `:140`, `:155`, `:241`; 0053 test `:12266` (`run_to` `:12275`); `pg_criteria.rs` `TABLES` `:3944` is `DeleteReach`'s positional list; no test enumerates FKs into project | true | `pg/mod.rs:8`; `writer.rs:2632-2639`; `git grep` at HEAD; no other `fifty-three`/`Pending(53)`/schema-53 pin in `crates/` or `docs/`; `pg_criteria.rs:3930-3944`; no `confdeltype`/`information_schema` sweep over all tables |
| T3 | `htui_sqlx` scratch DB recipe `docs/hr-sandbox.md:226-236`; DB present at v53; Pg factory: a demo database per case with the seeded catalogue | true | doc `:225-235`; `_sqlx_migrations` max 53; `cargo sqlx` 0.9.0 installed; `htui-store/src/testkit.rs:324` `demo_db` = `fresh_db` (seeded at connect) + `load_demo` |
| T4 | `component_kind_settings::REQUEST_NAMES` + or-arm `store_worker.rs:3394-3400`; variants beside `:538`, `name()` `:1831`; `workspace_setup::serve` `:134-135` (`dirs::home_dir()`), `serve_with_home` `:143` | true | `store_worker.rs:538`, `:1826-1831`, `:3394-3400`; `workspace_setup.rs:134-149` |
| T6 | `UpdateComponentCatalogue` runtime-served, one at a time; `ComponentKinds { kinds, state }`; `ComponentCatalogueUpdated(Box<…>)` | true (re-checked after R1b) | `agent_worker.rs:1644`, `:2638` `swap(true)`; `store_worker.rs:2427`, `:2440` |
| T4, T5, T6 | Harness answers non-runtime requests through `store_worker::serve` (`testkit.rs:317-410`) | false → amended | `drive`'s catch-all `:433` and `serve_next` `:654` call `serve_with_qdrant_env`; the Harness holds no home today |
| T4, T6 | `tempfile` a normal `htui` dependency `Cargo.toml:75`; `similar` an `htui` dependency | true | `htui/Cargo.toml:75`, `:77` (`similar` 3.2.0, used in `ui/diff.rs:21`) |
| T4 | `WorkspaceOverview` built once `workspaces.rs:288`, overview online-only; `hierarchy::workspace_root` `:177`; `secret_provider` `model/hierarchy.rs:78`; offline `DATABASE_UNREACHABLE` via `backend.writer()` | true | `workspaces.rs:212`, `:288`; writer or `Unreachable` (`:120-124`); `hierarchy.rs:177`; `model/hierarchy.rs:78`; `component_kind_settings.rs:43-46` |
| T5 | `SUB_TABS` `:252`, `.sub_tabs(SUB_TABS, 0)` `:1077`; `render_detail` `:1077` | false → amended | `render_detail` is `:995`; `.sub_tabs` `:1077` |
| T5, T6 | `on_key` `:1759` (`enter` = `list.fold` `:1778`, `N` = `begin_new`, `d` = `begin_delete`); `begin_new` `:1112`, `chosen` `:1139`; `WORKSPACES_FORM` = `[view, FIELD, PICK, FORM_FIELDS, MODAL]`; `TOGGLE` (`space`), `CONFIRM` exist | true | `workspaces/mod.rs:1759-1795`, `:1112`, `:1139`; `views.rs:1445-1451`, `:185`, `:73`; `catalogue.rs:2733` |
| T5 | `WORKSPACES_BROWSE` holds `PANE_SCROLL`, no sub-tab act (`views.rs:1418-1434`); `PANE` = the six pane acts; `PANE_PAGE` `~:138` | true | `views.rs:1418-1434`, `:136`, `:140`; pane positions 24-29 |
| T5, T6 | `h`, `l`, `[`, `]`, `J`, `K`, `u`, `U` unbound in every `WORKSPACES_*` stack | false → amended | `J`/`K` = `pane.scroll_*` in `WORKSPACES_BROWSE` (`views.rs:2352`); `h`/`l` = `choice.*` in `WORKSPACES_FORM`; `U` only in `SettingsCatalogue`/`GraphEditor` (`catalogue.rs:1654`, `:1761`); design unaffected (`PANE_PAGE` in the new stack) |
| T5, T6 | `CATALOGUE.len() == 268`, last `CatalogueUpdate => 267` `:3560`; `Context::ALL` 57 (no move); `DECLARED.len() == 122` `stack.rs:527`; appended after `:418-422` | true | `catalogue.rs:3618`, `:3560`, `:2978`; 268 rows parsed; `stack.rs:417-422`, `:527` |
| T5, T6 | Every pin the new stacks move is listed | false → amended | `views.rs:2684` `assert_eq!(views.len(), 115)` over view-led `DECLARED`: T5 → 116, T6 → 119 |
| T5, T6 | `target` row `~:1932`; `[workspaces]` view default `enter` → `confirm.yes` `catalogue.rs:2785`; `ReqsNextRow` `J` `:2394`; `BACKLOG_REQS` `views.rs:1290`; All-stacks list `~:1776`; `DELEGATES` `:1786`; resolve tests `:2348` | true | `catalogue.rs:1930-1936`, `:2785`, `:2394`; `views.rs:1290`; `views.rs:1773-1776`, `:1786`, `:2348-2354` |
| T5 | `COMPONENTS_NOTE` `forms.rs:59`, pushed `:404`; `workspace_lines` `:142`, `project_lines` `:268`; `backlog/detail/mod.rs:282-289` `cycle_next`/`cycle_prev`; `kit::form`; keys doc pin `keys_file.rs:817-825`; `--print-keys` | true | `forms.rs:59`, `:404`; `overview.rs:142`, `:268`; `:282`, `:289`; `ui/kit/form.rs`; `tests/it/keys_file.rs:817-830`; `cli.rs:595-602` |
| T6 | `report_line`/`source_line` private; M1's `STILL_UPDATING` word | false → amended (after R1b) | at `22549467`: `:1091`/`:1111`; `STILL_UPDATING` removed by `95d6ad00` (a second `U` is ignored); module `pub` (`settings/mod.rs:19`); D14's line: `source_line` reads `published · <url> · r<n> · updated <age>`, so the wizard uses `updated_ago` (`model/component_kind.rs:1047`, pub) |
| T6 | Replies go to the asking tab `app/update.rs:539-560` | true | `on_reply` `:540-560`, `Origin::Tab(id)` |
| T4, T5, T6 | Five new request names unused; `components.rs`, `workspaces/{components,wizard}.rs` absent; no wizard in `ui/` | true | `git grep`; `ui/kit/` has no `wizard.rs` |
| T1, T6 | RPITIT trait (`-> impl Future + Send`) implemented by `async fn`, used generically; `Wizard<S: WizardStep: Copy + Eq>` | true | scratch crate `/tmp/m2fc/probe` builds on 1.98.1 (the repo pin) |
| all | Tooling: `cargo insta` 1.48, `cargo nextest` 0.9.151, `cargo sqlx` 0.9.0 | true | `--version` in the sandbox |
| T2, T3 | T2 ∥ T3: disjoint files | true (re-checked after the deltas) | T2 owns `htui-core/{src/compose.rs, src/lib.rs, tests/it/{compose.rs, main.rs, snapshots/it__compose__*}}`; T3 only `crates/htui-store/**`; `free_instance_word`, `component_service_clash` and the `instance` field are T1's; neither adds a dependency; T3 needs T1 only |
| T1, T2, T6 | R1a re-check of `model/component_kind.rs` and the Mem kind anchors | true | at `22549467`: `TAG_WORD` `:51`, password/services one-container `:656-660`, `host_ports` `:753`/`:788-789`, port placeholders `:805-823`, `template_placeholders` `:867`, `updated_ago` `:1047`; `store/mem.rs` untouched by R1a/R1b (`git diff 20b6df31 HEAD --stat`), so `:214`, `:545-547`, `:729-730`, `:738`, `:3844`, `:7030`, `:7163` hold; Mem `State::delete_component_kind` `store/mem/component_kind.rs:243` |
| T1, T2 | D7: a kind's password goes to its one container | true | `ComponentKindSpec::check` refuses `password` (and `services`) when `containers.len() > 1` (`model/component_kind.rs:656-660`); unit case "password on several containers" `:1944` |
| T1, T2, T3 | Slugs are free text and mutable (names never follow them) | true | `WorkspacePatch.slug` `model/hierarchy.rs:49`, `ProjectPatch.slug` `:147` |
| T3 | Advisory lock helper and its `.sqlx` entry | true | `advisory_xact_lock` `pg/write.rs:861-862` (`SELECT pg_advisory_xact_lock(hashtextextended($1, 0))`), same text in `claim_command` `:14523` |
| T4 | `box_info` id beside the overview; `COMPONENT_SPEC_FORMAT` | true | `workspaces.rs:218` `backend.box_info().await?.map(\|info\| info.box_id)`; `model/component_kind.rs:28` |
| T6 | Settings › Catalogue's report survival is one-read, not the update's read | true | `report_survives_read` `settings/component_catalogue.rs:211`, consumed in `on_kinds` `:546`, set on `ComponentCatalogueUpdated` `:1329`; unit `tests` `:1396` |
