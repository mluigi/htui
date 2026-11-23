# Plan: MOD-117 M3 — Start, stop and runs

**Item**: MOD-117 — Workspace components: catalogue, compose, start and stop
**Source PRD**: `.claude/prds/mod-117-workspace-components.prd.md`
**Selected Milestone**: 3 — Start, stop and runs
**Routing**: routed as PRD by `/handoff-run` (C2, C4); PRD gate answered (Q1-Q4, 2026-11-19). Sandbox run `hr/MOD-117`,
plan written at `dadd09ba` (M1 landed) while M2 is being implemented on the same checkout: **M2's types, signatures and
file names are cited from `.claude/plans/mod-117-m2-components-compose.plan.md`** (none was on disk at `dadd09ba`); every
such citation is marked *(M2)* and its brief re-checks it against the merged M2 tree ("re-check after M2").
**Requirements**: `R-ENT-17` (start and stop one component), `R-SEC-1`/`R-SEC-2`/`R-SEC-4` (provider writes, the
secret layer, no plaintext fallback), `R-SEC-5` (each project's env in Infisical when bound), `R-ORCH-15` (a run's
components up where it runs), `R-STO-1` (passwords in the OS keyring), `R-TUI-10` (every key bound).
**Complexity**: Large (a docker seam and its real process; a run-time component step in the engine; Infisical writes;
keyring slots; five runtime-served requests; one key)
**Status**: draft; awaiting fact-check


> **Status: DRAFT, not fact-checked.** Written while M2 was being implemented, against the M2 plan's contracts.
> Next session: fact-check against the merged M2 code, run the architect review, fold, cut briefs.
>
> **Maintainer answers (2026-11-19), binding — fold into the open questions and tasks before the fact-check:**
> - OQ5 (where components start): **walk top and prepare stage**. Ordinary local runs start their project's
>   components at the top of each walk; driven runs on a local target start them in `Engine::prepare_stage` after
>   the seeds and before `pass_step`, through the same `ComponentOps`; driven runs on non-local kinds refuse with a
>   typed reason.
> - OQ6 (env reach): **every step of a run in M3**. Agent sessions, verify commands and `command_run` shells all get
>   the non-secret component env layer. Chats outside a run are not run steps and stay out. No follow-up item.

## Summary

M3 makes components run. A **docker seam** in `htui-orch` (`DockerCli`, real `SystemDocker`, `FakeDocker`) runs `docker
compose -p htui-<id8> -f <.htui/docker-compose.yml> up -d --wait | stop | ps --format json` and label-filtered `docker rm
-f`, passwords passed only as environment variables. A **component host** in `htui` ensures each instance's password
(generated once; kept in Infisical for a bound project's own instance, else in the OS keyring), starts and stops one
instance for `Space`, reads status for the components table, removes containers by label after a remove, a use change or
a delete, and writes each bound project's env and password copy to Infisical at `/<workspace>/<project>` through a new
`SecretProvider::write_values`. **Runs**: the engine brings the run's project's instances up at the top of every walk
of a non-driven local run (a driven run with components is refused at its prepare stage), and every session gets the
component env as a non-secret layer beneath R-SEC-2's map, with the passwords masked by the walk's scrubber.

## Shared decisions

- **D1 — Where the code lives.** Pure (`htui-core`): `instance.rs` (instances, `ps` parsing, states, password
  generation, the Infisical folder), `SecretProvider::write_values`. Docker process and the engine's seam (`htui-orch`):
  `components.rs` (`DockerCli`, `SystemDocker`, the compose verbs, `ComponentOps`, sentences, `fake`), plus the
  component layer in `secrets.rs` and the engine step `engine/components.rs`. Infisical writes: `htui-secrets`. Keyring
  slots: `htui-store/src/secret.rs`. Side effects with the store, keyring and Infisical together: `htui`'s
  `component_host.rs` (`ComponentHost`, shared by the TUI's agent runtime and, as `LocalComponents: ComponentOps`, by
  the run runtime). Reason: the two callers are the TUI worker (`Space`, status, retire, sync) and the engine (runs);
  `htui-orch` cannot name `htui-store`'s keyring nor `htui`'s `components::write_files` *(M2)*, so the engine's seam is
  store-free and receives the rows it read itself (D9).
- **D2 — Instances** (`htui_core::instance`, pure). An *instance* is what one `up`/`stop` acts on: a workspace
  component's workspace instance, a project's own instance (`ProjectUse::Own`, its frozen `instance` word *(M2 D7)*), or
  a project-only component (its owner's). `Instance { component, component_name, of: InstanceOf, services, ports,
  password }`, `InstanceOf::{Workspace, Own(ProjectId), ProjectOnly(ProjectId)}`; services from
  `instance_services` *(M2 D7)* in spec order; `password: Option<InstancePassword { var: password_var(service),
  project_var }>` (a kind with `password` has one container, M1 `model/component_kind.rs:656-660`). A project's
  instances (what its run starts) = its project-only components plus, for each workspace component, the instance its
  `use_of` names (`Workspace` → the workspace instance, `Own` → its own, `Unused` → none) *(M2 Notes for M3)*.
- **D3 — Docker calls.** Every call: an explicit `cwd` (the `.htui` folder when it exists, else the system temp dir,
  so compose never loads a `compose.yaml` from htui's own cwd); the process environment minus `HTUI_OWN_ENV`
  (`htui-core/src/secret.rs`, as `verify.rs`'s `run_shell` strips it) and minus `COMPOSE_FILE`, `COMPOSE_PROJECT_NAME`,
  `COMPOSE_PROFILES`; passwords added as env vars, **never in argv, never in a file** (Q2). Compose verbs pass `-p
  htui-<last 8 hex of the workspace id>` *(M2 D8)* and `-f <folder>/.htui/docker-compose.yml`; `ps` passes `-f` when
  the file exists. Verbs: `up -d --wait --wait-timeout 120 <services…>` (M2 emits healthchecks; `--wait` waits for
  healthy or running), `stop <services…>`, `ps --all --format json` (NDJSON lines or one JSON array: both parse),
  `docker ps -a --filter label=<k>=<v> … --format json` then `docker rm -f <ids>` (no `-v`: named volumes stay).
  Timeouts: up 600 s (image pulls), stop 60 s, ps/rm 15 s; the spawn kills the process group on timeout
  (`verify.rs`'s `spawn_supervised`, made `pub(crate)`). Binary: `which("docker")` once; none →
  `DockerError::NoDocker`; stderr `'compose' is not a docker command` → `NoCompose`. A tokio test never mixes paused
  time with these children (memory: paused time + real child).
- **D4 — States.** `InstanceState::{Absent, Stopped, Starting, Running, Healthy, Unhealthy, Partial { up, of }}` from
  the instance's services' `ps` rows: no row → `Absent`; none `running` → `Stopped`; all `running`: any `unhealthy` →
  `Unhealthy`, any `starting` → `Starting`, all `healthy` → `Healthy`, else `Running`; some running → `Partial`. Rows
  whose `htui.component` label names no stored component are **orphans** (a removal on another box, a failed retire):
  listed, never removed by a read.
- **D5 — Passwords** (Q2, M2 Notes for M3). One per instance whose kind has `password`, 64 lowercase hex from two
  `Uuid::new_v4()` (workspace `uuid` gains `v4`: `v4 = ["rng"]` like `v7`, `getrandom 0.4.3` already in the lock, no new
  package). **Home**: an `Own` or `ProjectOnly` instance of a **bound** project → Infisical, the owner's binding at
  `infisical_folder(ws, project)`, key `password_var(service)`; every other instance (a workspace instance, an unbound
  owner) → the OS keyring, user `component-password/<workspace uuid>/<service>` under service `htui` (stable: ids and
  frozen service names, never slugs). **Copies**: each bound project using the instance gets `password.project_var` =
  the password in its Infisical folder (sync, D7). **Ensure** (on every start, bring-up and sync): read the home; a
  keyring home that is empty adopts the first copy found in its bound users' folders (position order) before
  generating, so boxes sharing a database converge; an Infisical home that is empty generates and writes it. A read that
  fails (keyring unreadable, Infisical unreachable) **refuses** — never generates over an unknown (R-SEC-4). Passwords
  are never cleared: a removed component's volume keeps the old password and a re-add of the same name reuses it.
  Generated on add (the tab's sync after `ComponentsChanged`, D7) and ensured again at first start (another box).
- **D6 — Infisical writes** (Q1). `SecretProvider::write_values(scope, values: &ResolvedSecrets) -> WriteReport`
  (key names only), a **default method** answering `Config(PROVIDER_READ_ONLY)`, so `Fixed` (`secret.rs:1330`) and
  `RefusingHealth` (`htui/tests/it/secrets_settings.rs:177`) do not change. `InfisicalProvider`: token
  (`Need::Cached`), list the folder's **own** secrets (`includeImports=false`, `expandSecretReferences=false`); a
  `SecretPathNotFound` creates each missing folder segment (`POST /api/v1/folders`, `{projectId, workspaceId, environment,
  name, path}`; an "already exists" 400 is success); then per key `POST /api/v4/secrets/{key}` (absent) or `PATCH`
  (different), skipped when equal; body `{projectId, environment, secretPath, secretValue, type: "shared"}`. One
  re-login on a refused token per call, as `resolve_inner` (`infisical.rs:277`). **Never deletes** a key (OQ7). Paths
  and bodies live in `wire.rs` so a host correction is one place (endpoint shapes are host-owed). The folder:
  `infisical_folder(ws_slug, p_slug) = "/<compose_word(ws)>/<compose_word(p)>"` *(M2 D7's `compose_word`)*.
- **D7 — When secrets are written.** A runtime-served `SyncComponentSecrets(ComponentSync::{Workspace, Project})`
  ensures every password home of the workspace(s), then for each **bound** member writes `run_env` (D8) + its password
  copies + its own instances' homes to its folder. Sent by the components sub-tab after every `ComponentsChanged`
  (add, remove, use) and by Settings › Secrets after `SecretScopeWritten` (a binding change). Unbound projects get
  M2's `.htui/<word>.env` files *(M2 D11)*; nothing else is written for them. No sync on reads (network).
- **D8 — The run env layer** (Q3). `instance::run_env(set, project)` = `compose::project_env(set, project).vars`
  *(M2 D9, amended after review K-M1: `{project}` and `{workspace}` render as `compose_word(slug)`)* minus any name starting `HTUI_` (`RESERVED_PREFIX`, dropped and logged). The engine's walk binds
  `ComponentLayer { vars, secrets }` on `RunSecrets` once (`bind_components`); `component_env()` = vars, then the
  password `project_var`s over them. Session env precedence (low → high): component vars < component passwords <
  R-SEC-2's resolved map (`env_for`, **unchanged**) < Toolbox presets (`env_plan.apply`); a clash is warned once by
  name, never by value (OQ3). The scrubber masks the layer's `secrets` (built with `MinimalScrubber::from_resolved`)
  as well as the resolved map; vars (ports, URLs) are never masked. Chats, verify commands and `command_run` shells get
  no layer in M3 (OQ6).
- **D9 — The engine's component step.** `ComponentOps` (dyn, `OpsFuture`) on `EngineParts.components: Option<&'a dyn
  ComponentOps>`. `WorkerStore` gains `ComponentStore` *(M2)* as a supertrait (its three implementors MemStore, PgStore
  and Writer already implement it, *(M2 D5)*) and forwards `WriteStore::workspace_box_paths` (`traits.rs:935`) as its
  ninth "WriteStore read". `Engine::components_step(run)` runs in `run_to_rest` right after `prepare_stage`
  (`engine.rs:5289`), **on every walk** (claim, resume, recovery, gate answer), because `prepare_stage` only exists for
  driven runs (`Run::is_driven`, `model/run.rs:374`) and no production engine drives one (`EngineParts.targets` is
  `None` in production, `engine.rs:580-584`): a running, non-driven run with `workspace_id` → the project's instances
  (D2) → none: bind an empty layer and walk on; a target whose kind is not `Local` → refused; `components` `None` →
  refused (`no_component_ops`); else `bring_up` → `Ok(up)` binds the layer, `Err(sentence)` ends the run `failed` with
  `components_failed(sentence)`. A **driven** run whose project has instances is refused inside `prepare_stage`
  before `pass_step` (`engine/target.rs:310`) through `prepare_refusal` (`:399`) with
  `components_not_on_driven_target(target)`. A run without a workspace starts nothing. Offline there is no walk (no
  writer), so the M2 note's "components need the database" belongs to the TUI requests (D10).
- **D10 — TUI requests** (runtime-served on background tasks, as `UpdateComponentCatalogue`, `agent_worker.rs:2620`:
  docker and Infisical never block the store loop, R-NF-3): `ComponentStatus(WorkspaceId)`, `StartComponent {
  component, project: Option<ProjectId> }`, `StopComponent { component, project }` (`project` `Some` = the instance that
  project uses; `None` = the workspace instance, or a project-only component's own), `RetireComponents(Retire)`
  (`Retire::{Component(ComponentId), Instance { component, project }, Workspace(WorkspaceId), Project(ProjectId)}` →
  containers by label; needs no database, so served offline too), `SyncComponentSecrets(ComponentSync)`. Replies
  `ComponentStatus(Box<StatusRead>)`, `ComponentToggled(Box<Toggled>)`, `ComponentsRetired(Box<RetireReport>)`,
  `ComponentSecretsSynced(Box<SyncReport>)`. Offline: status/start/stop/sync answer `Unreachable("components need the
  database")` before any docker or keyring call. One compose verb per workspace at a time in this process (a
  per-workspace `tokio::sync::Mutex` in `ComponentHost`, shared with `LocalComponents`). Under `--demo` no host is
  installed: requests answer "start and stop are off under --demo"; runs with components are refused (`no_component_ops`).
- **D11 — Start and stop** (`ComponentHost`). Start: read the set → the instance (`None` → "agy does not use db") →
  M2's `write_files` *(M2 T4)*; anything but written/unchanged refuses with its `told()` → lock → `ps`; already up →
  told → re-check every host port with M2's `bound()` *(M2 D10)* ("port 5432 of db is in use on this box") → ensure the
  password (D5) → `up` → `ps` → `Toggled` told `db started · healthy · 127.0.0.1:5432`. Stop: `ps`; not up → told;
  `stop` → told **`db stopped · its data stays in its volume`** (design §4.1 wording). No question before either
  (stop keeps data). `LocalComponents::bring_up` does the same for every instance of the run's project that is not up,
  in one `up`, then requires each to be up (`db did not come up: unhealthy`).
- **D12 — Removal (amends M2's Notes for M3).** Containers are found **by label**, so the retire runs **after** the store
  write, from the TUI, on the write's reply: remove → `Retire::Component`; a use leaving `Own` → `Retire::Instance`; a
  workspace delete (`workspaces/delete.rs:224`) → `Retire::Workspace`; a project delete (Settings › Hierarchy,
  `settings/hierarchy.rs:1201`) → `Retire::Project`. Reason: label lookup needs no rows; a removal stays possible on a
  box without docker; the store loop is never blocked. So `Retire::Project` can find project-only components, the
  compose emitter adds `htui.project` to **project-only** services too (M2 D8 puts it on own instances only). No
  TUI path unlinks a project (`remove_workspace_project` has test callers only), so no unlink retire. A retire that
  fails is told with the manual command (`docker rm -f …`); the write stands (OQ10). Volumes are never removed.
- **D13 — Status in the tab.** Workspace-level rows show the workspace instance's state (`+own: 1 up` when own instances
  run); project-level rows show the state of the instance that project uses (`—` when `Unused`). Read on entering the
  components sub-tab, after a `Toggled`, and every fifth `on_refresh` (≈ 5 s; `app/update.rs:375`, 4 × 250 ms per
  refresh) while the components sub-tab is shown; one read in flight. Without docker the column shows `—` and one line
  under the table says `docker is not installed on this box: start and stop need it` (no status-line repeat).
- **D14 — Key.** One act, `Act::WorkspacesStartStop`, `[workspaces] start_stop = ["space"]`, help "start or stop the
  component", in M2's `WORKSPACES_COMPONENTS` view layer *(M2 D15)*; `space` is bound only to `choice.toggle`
  (`TOGGLE`), not in that stack. Pins *(after M2 D15)*: `CATALOGUE.len()` 272 → 273 with a comment line, position 272,
  test `ALL`; `DECLARED` and `views.len()` do not move. `docs/htui-keys.md` regenerated.
- **D15 — Snapshots are reviewed, never blindly accepted** (M1 D15): each `.snap.new` read against what the task moves.

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Runtime-served background request | `agent_worker.rs:2620-2650` `catalogue_update`; serve arm `:1644`; loop or-arm `store_worker.rs:4585-4598`; refused arm `:3288`; Harness `testkit.rs:340-375` | writer or `Unreachable` first; `Background::reading(tokio::spawn(answering(…)))`; `Served::Deferred`; one `Frames` answer |
| Engine seam on `EngineParts` | `TargetOps` (`target/ops.rs:70`, `OpsFuture`), `EngineParts.targets` (`engine.rs:584`), runtime `with_targets` (`htui-worker/src/runtime.rs:1744`), Kit field `:1253`, `engine()` `:1380-1404` | `Option<&dyn …>`; `None` in fakes; a refusal sentence when absent |
| Prepare refusal | `engine/target.rs` `prepare_stage` `:219-325`, `prepare_refusal` `:399` | `interrupt_step` + `end_run(Failed, Some(sentence))` |
| Supervised child process | `verify.rs` `run_shell_with` `:568`, `spawn_supervised` `:744`, `GroupGuard` `:692`; `HTUI_OWN_ENV` strip | group kill on timeout, env strip |
| Fake executable in tests | `tests/rust/write_executable.rs:26`, `htui-orch/tests/it/main.rs:15` (`#[path]`) | never `fs::write` + `chmod` |
| Infisical stub server | `htui-secrets/tests/it/support/mod.rs` (`Stub::start`, `on(method, path, Reply)`, `requests()`) | scripted per `(method, path)`, requests recorded |
| Keyring fake | `htui-store/src/secret.rs` `FakeSlots` `:71-84`, `read_slot`/`write_slot`; `testkit::mock_keyring` `:550`, `mock_keyring_broken` `:576` | process-wide fake under the `KEYRING` lock |
| Secret seam + fake | `htui-core/src/secret.rs` trait `:28-37`, `fake::FakeSecretProvider` `:660-745`, `FakeSecretSource` | boxed futures, counters, no value in `Debug` |
| Walk secrets object | `htui-orch/src/secrets.rs` `RunSecrets` (`OnceCell`, `active()`, `Scrubber` impl) | one object for env and mask |
| Key path | M2 T5 (`.claude/plans/mod-117-m2-components-compose.briefs/T5.md`) | act, row, `ALL`, `position()`, `len()` pin, stack, keys doc |

## Tasks

Order: **T1 → (T2 ∥ T3) → T4 → T5 → T6.** T1 is the foundation. T2 owns `htui-secrets/**` and
`htui-store/src/{secret,testkit}.rs` + one new `htui-store/tests/it` file; T3 owns `htui-orch/src/{components,secrets,
lib,verify}.rs` and one new `htui-orch/tests/it` file: disjoint (each edits its own crate's `tests/it/main.rs`). T4-T6
are serial (T4: `htui-orch` engine and `htui-worker`; T5-T6 share `crates/htui/src/`). **M2 must be merged first**;
every *(M2)* anchor is re-checked in the brief. Each task keeps `cargo check --workspace --all-targets --all-features`
green, runs featureless clippy on its crates, greps logs for `SIGABRT`, never writes the extensibility test's forbidden
agent name, never touches the real home or keyring, and commits as it goes.

### T1: Instances, states, passwords, the write seam, `WorkerStore: ComponentStore` (foundation; `verify: foundation`)

- **Files**:
  - `Cargo.toml` (edit: workspace `uuid` features `["v4", "v7", "serde"]`, with a comment: D5's password)
  - `crates/htui-core/src/instance.rs` (create), `crates/htui-core/src/lib.rs` (edit: `pub mod instance;`)
  - `crates/htui-core/src/compose.rs` *(M2 T2)* (edit: `htui.project` label on project-only services, D12; expose
    the compose project name as `pub fn compose_project(workspace: WorkspaceId) -> String` if M2 kept it private) and
    its golden `tests/it/snapshots/it__compose__compose_of_the_fixture.snap` (the `search` service gains one label)
  - `crates/htui-core/src/secret.rs` (edit: `write_values` default method, `WriteReport`, `PROVIDER_READ_ONLY`;
    `fake::FakeSecretProvider` gains `storing()` and records writes)
  - `crates/htui-core/src/store/worker.rs` (edit: `WorkerStore: RecorderStore + RelayStore + DraftStore +
    ComponentStore` `:184`; `workspace_box_paths` in the WriteStore reads block `:300`, its count comment 8 → 9;
    `impl WorkerStore for MemStore` `:1097` forward)
  - `crates/htui-store/src/worker.rs` (edit: the forward in `impl WorkerStore for PgStore` `:128` and `for Writer`
    `:931`)
- **Signatures** (`htui_core::instance`, pure; `Debug, Clone, PartialEq, Eq` unless noted):
  ```rust
  pub const LABEL_WORKSPACE: &str = "htui.workspace";  pub const LABEL_COMPONENT: &str = "htui.component";
  pub const LABEL_PROJECT: &str = "htui.project";        // reuse M2's constants if compose.rs has them
  #[derive(Copy)] pub enum InstanceOf { Workspace, Own(ProjectId), ProjectOnly(ProjectId) }
  pub struct InstancePassword { pub var: String, pub project_var: Option<String> }
  pub struct Instance { pub component: ComponentId, pub component_name: String, pub of: InstanceOf,
      pub services: Vec<String>, pub ports: Vec<ComponentPort>, pub password: Option<InstancePassword> }
  impl Instance { pub fn owner(&self) -> Option<ProjectId>;            // Own / ProjectOnly
      pub fn label(&self, set: &WorkspaceComponents) -> String; }      // "db", "db (own instance of agy)"
  pub fn instances(set: &WorkspaceComponents) -> Vec<Instance>;        // every instance, service byte order
  pub fn instance_for(set: &WorkspaceComponents, component: ComponentId, project: Option<ProjectId>)
      -> Option<Instance>;                                             // D10's `project` rule; Unused → None
  pub fn project_instances(set: &WorkspaceComponents, project: ProjectId) -> Vec<Instance>;   // D2
  pub fn users(set: &WorkspaceComponents, instance: &Instance) -> Vec<ProjectId>;            // position order
  pub struct PsRow { pub name: String, pub service: String, pub state: String, pub health: String,
      pub labels: BTreeMap<String, String> }
  pub fn parse_ps(stdout: &str) -> Result<Vec<PsRow>, String>;   // NDJSON or array; `Labels` "k=v,k=v" or a map
  #[derive(Copy)] pub enum InstanceState { Absent, Stopped, Starting, Running, Healthy, Unhealthy,
      Partial { up: usize, of: usize } }
  impl InstanceState { pub fn word(self) -> String; pub fn is_up(self) -> bool; }
  pub fn instance_state(instance: &Instance, rows: &[PsRow]) -> InstanceState;                // D4
  pub fn orphans(set: &WorkspaceComponents, rows: &[PsRow]) -> Vec<String>;                  // service names
  pub fn generate_password() -> String;                              // D5: 64 lowercase hex
  pub fn infisical_folder(workspace_slug: &str, project_slug: &str) -> String;               // D6
  pub fn run_env(set: &WorkspaceComponents, project: ProjectId) -> (BTreeMap<String, String>, Vec<String>);
                                                                     // D8: vars, dropped HTUI_ names
  // htui_core::secret
  pub const PROVIDER_READ_ONLY: &str = "this secret provider cannot write values";
  #[derive(Default)] pub struct WriteReport { pub created: Vec<String>, pub updated: Vec<String>,
      pub unchanged: Vec<String> }                                    // names only
  // in `SecretProvider`:
  fn write_values<'a>(&'a self, _scope: &'a SecretScope, _values: &'a ResolvedSecrets)
      -> SecretFuture<'a, WriteReport> { Box::pin(async { Err(SecretError::Config(PROVIDER_READ_ONLY.to_owned())) }) }
  // fake: FakeSecretProvider::storing() -> Self   // resolve(scope) answers what write_values stored at
  //   (project_id, environment, path); an unwritten path answers PathNotFound
  //       fn written(&self, scope: &SecretScope) -> BTreeMap<String, String>;  fn failing_writes(self, SecretError) -> Self
  // htui_core::store::WorkerStore (WriteStore reads):
  fn workspace_box_paths(&self, workspace: WorkspaceId) -> impl Future<Output = Result<Vec<WorkspaceBoxPath>>> + Send;
  ```
- **Tests first**:
  - Unit (`instance.rs`): `instances_cover_workspace_own_and_project_only` (M2's compose fixture shape built from
    `bundled()` kinds: `db` with agy `Own`, web `Unused`, floci clouds, a project-only `search`);
    `a_projects_instances_follow_its_use` (Workspace/Own/Unused, project-only owner and other);
    `instance_for_none_is_the_workspace_or_project_only_instance`; `passwords_ride_one_container_kinds_only`;
    `ps_parses_ndjson_and_an_array_and_both_label_shapes`; `ps_garbage_is_an_err_naming_the_line`;
    `states_follow_rows` (one row per D4 rule, `Partial` for floci 2 of 3); `orphans_are_labels_with_no_component`;
    `passwords_are_64_hex_and_differ`; `infisical_folders_use_compose_words` (`Vulkan Tutorials`, newline slug);
    `run_env_drops_reserved_names` (a user kind's `HTUI_X`).
  - Unit (`secret.rs` `tests`): `a_provider_without_writes_refuses_read_only`; `the_storing_fake_reads_back_its_writes`;
    `the_fake_reports_created_updated_unchanged`.
  - `compose.rs` unit `project_only_services_carry_the_project_label`; the golden moves by that line only (D15).
  - `htui-core/tests/it/mem_store.rs` (or `component_store.rs`): `worker_store_reads_box_paths_and_components`
    (MemStore through `WorkerStore` and `ComponentStore`).
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib -- instance:: secret:: compose::
  cargo insta test -p htui-core --all-features --test it -- compose::   # then cargo insta pending-snapshots (D15)
  cargo test -p htui-core --all-features --test it -- compose:: component_store:: mem_store::
  cargo clippy -p htui-core --all-targets --all-features -- -D warnings && cargo clippy -p htui-core -- -D warnings && cargo fmt -p htui-core --check
  cargo clippy -p htui-store --all-targets --all-features -- -D warnings && cargo clippy -p htui-store -- -D warnings
  bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T1 (copied into its brief).

### T2: Infisical writes and keyring passwords (after T1; parallel with T3)

- **Files**:
  - `crates/htui-secrets/src/infisical.rs` (edit: `write_values` in `impl SecretProvider` `:478`; `write_inner`,
    `own_list_url` beside `list_url` `:331`, `ensure_folders`, `put_secret`, `map_write_status` beside
    `map_list_status` `:561`), `crates/htui-secrets/src/wire.rs` (edit: `FolderRequest`, `SecretWrite` with
    `Zeroizing` value, no `Debug`; path consts `FOLDERS_PATH = "/api/v1/folders"`, `SECRET_PATH_PREFIX =
    "/api/v4/secrets/"`)
  - `crates/htui-secrets/tests/it/infisical_write.rs` (create), `tests/it/main.rs` (edit: `mod`)
  - `crates/htui-store/src/secret.rs` (edit: `COMPONENT_PASSWORD_PREFIX`, `component_password_user`,
    `get_component_password`, `set_component_password`; `FakeSlots.component_passwords: BTreeMap<String, String>`,
    `refuse_store` honoured for them)
  - `crates/htui-store/src/testkit.rs` (edit: `pub fn fake_component_passwords() -> BTreeMap<String, String>`,
    panicking outside a guard as `fake_qdrant_dsn` `:590`)
  - `crates/htui-store/tests/it/component_passwords.rs` (create), `tests/it/main.rs` (edit)
- **Signatures**:
  ```rust
  // htui_store::secret (blocking; callers use spawn_blocking)
  pub const COMPONENT_PASSWORD_PREFIX: &str = "component-password";
  pub fn component_password_user(workspace: WorkspaceId, service: &str) -> String;   // "component-password/<uuid>/<service>"
  pub fn get_component_password(workspace: WorkspaceId, service: &str) -> Result<Option<Zeroizing<String>>>;
  pub fn set_component_password(workspace: WorkspaceId, service: &str, password: &str) -> Result<()>;
  // htui_secrets::infisical (private)
  async fn write_inner(&self, scope: &SecretScope, values: &ResolvedSecrets) -> Result<WriteReport, SecretError>;
  async fn own_values(&self, scope: &SecretScope, token: &str) -> Result<Option<Option<BTreeMap<String, Zeroizing<String>>>>, SecretError>;
      // outer None: token refused; inner None: SecretPathNotFound (folder missing)
  async fn ensure_folders(&self, scope: &SecretScope, token: &str) -> Result<Option<()>, SecretError>;
  async fn put_secret(&self, scope: &SecretScope, key: &str, value: &str, create: bool, token: &str) -> Result<Option<()>, SecretError>;
  fn map_write_status(endpoint: &'static str, status: StatusCode, body: &[u8], scope: &SecretScope,
      retry_after_secs: Option<u64>) -> Option<SecretError>;   // None: token refused (401, 403 TokenError)
  ```
  D6's algorithm; a value is never in an error, a log line or a `Debug`; the folder 400 "already exists" (match on the
  cleaned message, case-insensitive `already exists`) is success; 403 → `PermissionDenied { detail }` naming the
  write; 404 Fastify → `UnsupportedServer`; 429 → `RateLimited`; else `Protocol`.
- **Tests first**:
  - `infisical_write.rs` (the `Stub`): `a_new_folder_is_created_segment_by_segment_then_values_posted` (list 404
    `SecretPathNotFound`, then `POST /api/v1/folders` twice with `path` `/` then `/platform`, then two `POST
    /api/v4/secrets/<key>`; bodies checked); `an_existing_folder_answer_is_success`;
    `equal_values_are_skipped_and_changed_ones_patched` (report names); `the_list_reads_own_values_without_imports`
    (query `includeImports=false`); `a_refused_token_logs_in_once_and_retries_the_write`;
    `a_403_is_permission_denied_without_the_value`; `a_429_is_rate_limited`;
    `an_old_server_is_unsupported`; `no_value_appears_in_any_error_or_debug` (a distinctive value, every error
    `Display`/`Debug` searched); `the_login_latch_also_guards_writes` (bad credentials: no write request sent).
  - `component_passwords.rs` (`mock_keyring()` first statement; `mock_keyring_broken()`):
    `a_component_password_round_trips`; `two_services_and_workspaces_are_separate_entries`;
    `an_empty_entry_reads_none`; `a_broken_keyring_is_an_error_not_none`; `refuse_store_fails_the_write`.
- **Check**:
  ```bash
  cargo test -p htui-secrets --all-features --test it infisical_write::
  cargo test -p htui-secrets --all-features --lib
  cargo test -p htui-store --all-features --test it component_passwords::
  cargo clippy -p htui-secrets --all-targets --all-features -- -D warnings && cargo clippy -p htui-secrets -- -D warnings && cargo fmt -p htui-secrets --check
  cargo clippy -p htui-store --all-targets --all-features -- -D warnings && cargo clippy -p htui-store -- -D warnings && cargo fmt -p htui-store --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T2 (copied into its brief).

### T3: The docker seam, `ComponentOps`, the walk's component layer (after T1; parallel with T2)

- **Files**:
  - `crates/htui-orch/src/components.rs` (create), `crates/htui-orch/src/lib.rs` (edit: `pub mod components;`)
  - `crates/htui-orch/src/verify.rs` (edit: `spawn_supervised` `:744` and `GroupGuard` `:692` → `pub(crate)`)
  - `crates/htui-orch/src/secrets.rs` (edit: `ComponentLayer`, `bind_components`, `component_env`, the scrubber)
  - `crates/htui-orch/tests/it/docker_cli.rs` (create), `tests/it/main.rs` (edit: `mod`)
- **Signatures** (`htui_orch::components`):
  ```rust
  pub type DockerFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
  pub struct DockerCall { pub verb: &'static str, pub args: Vec<String>, pub env: Vec<(String, Zeroizing<String>)>,
      pub cwd: PathBuf, pub timeout: Duration }        // hand-written Debug: args and env NAMES only
  pub struct DockerOutput { pub code: i32, pub stdout: String, pub stderr: String }
  #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
  pub enum DockerError { NoDocker, NoCompose, TimedOut { verb: &'static str, secs: u64 }, Spawn(String),
      Failed { verb: &'static str, code: i32, detail: String } }   // detail: stderr's last line, ≤ 200 chars
  pub trait DockerCli: Send + Sync + fmt::Debug {
      fn run<'a>(&'a self, call: &'a DockerCall) -> DockerFuture<'a, Result<DockerOutput, DockerError>>; }
  pub struct SystemDocker { binary: Option<PathBuf> }
  impl SystemDocker { pub fn detect() -> Self; pub fn at(binary: PathBuf) -> Self; }   // `at`: tests (no PATH edits)
  pub struct ComposeTarget { pub project: String, pub file: Option<PathBuf>, pub dir: PathBuf }   // D3
  pub async fn compose_up(cli: &dyn DockerCli, target: &ComposeTarget, services: &[String],
      env: &[(String, Zeroizing<String>)]) -> Result<(), DockerError>;
  pub async fn compose_stop(cli: &dyn DockerCli, target: &ComposeTarget, services: &[String]) -> Result<(), DockerError>;
  pub async fn compose_ps(cli: &dyn DockerCli, target: &ComposeTarget) -> Result<Vec<PsRow>, DockerError>;
  pub async fn remove_labelled(cli: &dyn DockerCli, filters: &[(&str, String)]) -> Result<Vec<String>, DockerError>;
  pub const UP_TIMEOUT: Duration; pub const STOP_TIMEOUT: Duration; pub const PS_TIMEOUT: Duration;
  pub const WAIT_TIMEOUT_SECS: u32 = 120;
  // the engine's seam (D9)
  pub struct BringUp<'a> { pub run: RunId, pub project: &'a Project, pub set: &'a WorkspaceComponents,
      pub folder_row: Option<&'a Path>, pub instances: &'a [Instance] }
  pub struct ComponentLayer { pub vars: BTreeMap<String, String>, pub secrets: ResolvedSecrets }
  pub struct ComponentsUp { pub layer: ComponentLayer, pub started: Vec<String> }
  pub trait ComponentOps: Send + Sync + fmt::Debug {
      fn bring_up<'a>(&'a self, req: &'a BringUp<'a>) -> DockerFuture<'a, Result<ComponentsUp, String>>; }
  // sentences (one fn each): no_docker, no_compose, components_failed(reason), components_need_database,
  // components_target_unsupported(kind), components_not_on_driven_target(target), no_component_ops,
  // port_in_use(port, label), did_not_come_up(label, state), not_used_by(project, component)
  #[cfg(any(test, feature = "test-support"))] pub mod fake {
      pub struct FakeDocker;   // scripted per verb ("up", "stop", "ps", "ps-labels", "rm"), records every DockerCall;
                               // `calls()`, `env_of(i, name)`, `answer(verb, Result<DockerOutput, DockerError>)`, `missing()`
      pub struct FakeComponentOps;  // scripted Result<ComponentsUp, String>; records (run, project, services)
  }
  // htui_orch::secrets
  impl RunSecrets {
      pub fn bind_components(&self, project: ProjectId, layer: ComponentLayer) -> Result<(), SecretError>;  // once;
          // another project → Config(FOREIGN_PROJECT); a second bind for the same project is ignored
      pub fn component_env(&self) -> BTreeMap<String, String>;   // vars, then secrets over them (D8)
  }
  ```
  `SystemDocker::run`: `tokio::process::Command` through `spawn_supervised`, both pipes captured separately (≤ 1 MiB
  each), stdin null, D3's env; `kill_on_drop`; a timeout kills the group → `TimedOut`. `Scrubber for RunSecrets`: the
  active scrubber, then the layer's (from `layer.secrets` only); `hold_back` the larger; `Debug` adds
  `component_keys: n`. `env_for` is not edited (R-SEC-2).
- **Tests first**:
  - Unit (`components.rs`): `up_args_name_project_file_wait_and_services`; `ps_without_a_file_omits_f`;
    `env_strips_own_and_compose_variables_and_adds_passwords`; `call_debug_prints_no_value`;
    `stderr_compose_not_a_command_is_no_compose`; `failed_detail_is_the_last_line_cut`;
    `remove_labelled_removes_only_what_ps_listed` (FakeDocker); `the_fake_records_env_names_and_values`.
  - `docker_cli.rs` (a fake `docker` written with `write_executable`, logging argv and the env names it saw, answering
    by verb): `a_missing_binary_is_no_docker`; `an_up_reaches_the_binary_with_its_args`;
    `the_password_is_in_the_env_never_the_argv`; `own_secret_variables_never_reach_docker` (`HTUI_QDRANT_API_KEY`
    set **only on the call's env base** through a test seam, never `set_var`); `ps_stdout_parses_rows`;
    `a_slow_docker_is_killed_at_its_timeout` (1 s timeout, script sleeps 30 s, real time); `a_nonzero_exit_is_failed`.
  - Unit (`secrets.rs` `tests`): `component_env_layers_passwords_over_vars`; `env_for_ignores_the_layer`;
    `the_scrubber_masks_a_component_password_and_not_a_url`; `a_layer_for_another_project_is_refused`;
    `a_second_bind_keeps_the_first`; `debug_counts_component_keys_without_names`.
- **Check**:
  ```bash
  cargo test -p htui-orch --all-features --lib -- components:: secrets::
  cargo test -p htui-orch --all-features --test it docker_cli::
  cargo clippy -p htui-orch --all-targets --all-features -- -D warnings && cargo clippy -p htui-orch -- -D warnings && cargo fmt -p htui-orch --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T3 (copied into its brief).

### T4: The engine's component step and the run runtime (after T3)

- **Files**:
  - `crates/htui-orch/src/engine/components.rs` (create: `components_step`, `run_instances`), `crates/htui-orch/src/engine.rs`
    (edit: `mod components;` beside the engine's `mod target;`; `EngineParts.components` after `targets` `:584` and its
    `Debug` `:590-…`; the call in `run_to_rest` after `:5289`; the session env merge before `env_plan.apply(&mut env)`
    `~:11586` (D8); `components: None` in `fake_parts_with` `:13290` and the six test literals `:13667`, `:13763`,
    `:16714`, `:16820`, `:20259`, `:23648`)
  - `crates/htui-orch/src/engine/target.rs` (edit: the driven-run refusal before `pass_step` `:310`)
  - `crates/htui-orch/src/conformance.rs` (edit: `components: None` `:23919`)
  - `crates/htui-orch/tests/it/{gix_isolator.rs:126, run_branch.rs:84, target_run.rs:99}` (edit: `components: None`)
  - `crates/htui-orch/tests/it/components_run.rs` (create), `tests/it/main.rs` (edit)
  - `crates/htui-worker/src/runtime.rs` (edit: `Shared.components: Option<Arc<dyn ComponentOps>>` beside `:231` and its
    init in `assemble`; `with_components` beside `with_targets` `:1744`; `Kit.components` beside `:1253`, read in
    `Kit::read`; `components: self.components.as_deref()` in `engine()` `:1380-1404`)
- **Signatures**:
  ```rust
  // EngineParts
  /// MOD-117 M3 D9: how a run's components come up on this box; `None` refuses a run that has some.
  pub components: Option<&'a dyn crate::components::ComponentOps>,
  // engine/components.rs
  impl<…> Engine<…> {
      /// D9. `None` walks on (no workspace, no instance, a driven run — refused at prepare); `Some` is the rest
      /// of a run this step ended `failed`.
      pub(super) async fn components_step(&self, run: RunId) -> Result<Option<Rest>, EngineError>;
      /// The run project's instances (D2) and this box's folder row, read through `WorkerStore`.
      async fn run_instances(&self, run: &Run) -> Result<Option<(WorkspaceComponents, Vec<Instance>, Option<PathBuf>)>, EngineError>;
  }
  // htui_worker::runtime
  pub fn with_components(mut self, components: Arc<dyn ComponentOps>) -> Self;   // panics after serving, as with_targets
  ```
  `components_step` order: run not `Running` or driven → `None`; `workspace_id` `None` → `None`; the set read
  (`NotFound` → `None`, the workspace is gone); no instance → bind an empty layer, `None`; target kind not `Local` →
  refusal; `components` `None` → refusal; cancel check (`(self.parts.control)(run).signal().is_cancel()` →
  `Cancelled`); `bring_up` boxed (debug-stack headroom, memory: htui-orch test stack); `Ok` → `bind_components`
  (an `Err` from a foreign project is `EngineError::Secrets`); `Err(s)` → `end_run(Failed, Some(&components_failed(&s)))`
  and the rest. The driven-run refusal in `prepare_stage` reuses `run_instances`. The session merge: `let mut layered =
  self.parts.secrets.component_env(); layered.extend(env); env = layered;` with the clash names warned once.
- **Tests first** (`components_run.rs`, `FakeOrchestrator` over `MemStore::demo()` with `db` postgres added through
  `ComponentStore`, an item of `htui` started in workspace `platform`, `FakeComponentOps` answering a layer
  `DATABASE_URL`/`PGPASSWORD`; the `EngineParts` macro shape of `target_run.rs:78`):
  `a_run_without_a_workspace_starts_nothing`; `a_project_without_components_starts_nothing_and_walks`;
  `a_run_brings_up_its_projects_instances_before_its_first_session` (one `bring_up` with `[db]`; the first session's
  `SessionSpec.env` — the fake driver's recorded spec — holds both names); `an_unused_component_is_not_started`;
  `an_own_instance_is_started_instead_of_the_workspaces` (`db-agy` for `agy`); `a_refusal_fails_the_run_with_its_sentence`
  (`no_docker()` → run `failed`, failure `components could not start: docker is not installed …`);
  `a_resumed_walk_brings_up_again` (park at a gate, answer: two calls); `resolved_secrets_win_over_the_component_layer`
  (`FakeSecretSource` resolving `DATABASE_URL`); `an_engine_without_component_ops_refuses_a_run_with_components`;
  `a_driven_run_with_components_is_refused_at_prepare` (`FakeOrchestrator::driven`, prepare row `failed` with the
  sentence); `a_cancel_before_bring_up_starts_nothing`. `htui-worker` unit: `with_components_reaches_every_engine`.
- **Check**:
  ```bash
  cargo test -p htui-orch --all-features --test it -- components_run:: target_run:: run_branch:: gix_isolator::
  cargo nextest run -p htui-orch --all-features -E 'binary(it)'
  cargo test -p htui-orch --all-features --lib
  cargo test -p htui-worker --all-features --lib runtime::
  cargo clippy -p htui-orch -p htui-worker --all-targets --all-features -- -D warnings && cargo clippy -p htui-orch -p htui-worker -- -D warnings
  cargo fmt -p htui-orch -p htui-worker --check && bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T4 (copied into its brief).

### T5: The component host, the runtime-served requests, the wiring (after T2 and T4)

- **Files**:
  - `crates/htui/src/component_host.rs` (create), `crates/htui/src/lib.rs` (edit: `mod`)
  - `crates/htui/src/components.rs` *(M2 T4)* (edit: split `write_files` into the store read and `pub(crate) async fn
    write_set_files(set: &WorkspaceComponents, folder: Option<&Path>) -> FilesOutcome` (the disk half, D11 of M2);
    `bound` → `pub(crate)`)
  - `crates/htui/src/store_worker.rs` (edit: five `StoreRequest` variants beside `:538`, `name()` arms beside `:1831`,
    four `StoreReply` variants; the refused or-arm `:3288`; the runtime-served or-arm `:4585-4598`; `spawn_hosted`
    `:4051` builds one `ComponentHost` (none under `--demo`, as `secret_source`, `lib.rs:397`) for
    `AgentRuntime::with_components` and `RunRuntime::with_components(Arc::new(LocalComponents::new(host)))`; name pins)
  - `crates/htui/src/agent_worker.rs` (edit: field `components: Option<Arc<ComponentHost>>` beside `:645`,
    `with_components` beside `:834`, five serve arms beside `:1644`, each a background task as `catalogue_update`)
  - `crates/htui/src/testkit.rs` (edit: the runtime arm `:340-375` gains the five; `Harness::with_components(FakeDocker)`
    installing an `AgentRuntime` whose host uses the Harness home *(M2 T4)*, a `MemoryVault` and no source)
  - `crates/htui/Cargo.toml` (edit, only if `testkit` code names `htui_orch::components::fake`: `testkit` gains
    `"htui-orch/test-support"`)
- **Signatures** (`crate::component_host`):
  ```rust
  pub trait PasswordVault: Send + Sync + fmt::Debug {   // keyring homes only (D5)
      fn get(&self, workspace: WorkspaceId, service: &str) -> Result<Option<Zeroizing<String>>, String>;
      fn set(&self, workspace: WorkspaceId, service: &str, password: &str) -> Result<(), String>; }
  pub struct KeyringVault;                               // htui_store::secret, under spawn_blocking by the caller
  #[cfg(any(test, feature = "testkit"))] pub struct MemoryVault;
  pub struct ComponentHost { docker: Arc<dyn DockerCli>, vault: Arc<dyn PasswordVault>,
      secrets: Option<Arc<dyn SecretSource>>, home: Option<PathBuf>, locks: Mutex<HashMap<WorkspaceId, Arc<tokio::sync::Mutex<()>>>> }
  impl ComponentHost {
      pub fn production(secrets: Option<Arc<dyn SecretSource>>) -> Self;   // SystemDocker::detect, KeyringVault, dirs::home_dir
      pub fn new(docker, vault, secrets, home) -> Self;
      pub async fn status(&self, writer: &Writer, workspace: WorkspaceId, this_box: Option<BoxId>) -> Result<StatusRead, StoreError>;
      pub async fn start(&self, writer: &Writer, component: ComponentId, project: Option<ProjectId>, this_box: Option<BoxId>) -> Result<Toggled, StoreError>;
      pub async fn stop(&self, writer: &Writer, component: ComponentId, project: Option<ProjectId>, this_box: Option<BoxId>) -> Result<Toggled, StoreError>;
      pub async fn retire(&self, retire: &Retire) -> RetireReport;           // no store; docker missing → "nothing to remove here"
      pub async fn sync_secrets(&self, writer: &Writer, sync: &ComponentSync) -> Result<SyncReport, StoreError>;
      async fn ensure_password(&self, set: &WorkspaceComponents, projects: &[Project], instance: &Instance)
          -> Result<Zeroizing<String>, String>;                                 // D5
  }
  pub struct LocalComponents(Arc<ComponentHost>);  impl ComponentOps for LocalComponents { … }   // D11, D8
  pub struct StatusRead { pub workspace: WorkspaceId, pub states: Vec<(ComponentId, InstanceOf, InstanceState)>,
      pub orphans: Vec<String>, pub docker: Option<String> }              // docker: the refusal sentence, if any
  pub struct Toggled { pub workspace: WorkspaceId, pub component: ComponentId, pub of: InstanceOf,
      pub state: InstanceState, pub told: String }
  pub enum Retire { Component(ComponentId), Instance { component: ComponentId, project: ProjectId },
      Workspace(WorkspaceId), Project(ProjectId) }
  pub struct RetireReport { pub removed: Vec<String>, pub told: String }
  pub enum ComponentSync { Workspace(WorkspaceId), Project(ProjectId) }
  pub struct SyncReport { pub lines: Vec<String>, pub failed: bool }      // one line per bound project, names only
  ```
  Requests and replies as D10 (`Box` payloads; `Retire`/`ComponentSync` are small). Writer or
  `Unreachable(components_need_database())` before any docker or keyring call (retire excepted). Start/stop as D11;
  `status` reads the set and the folder (`write_files` is **not** called by a status read), runs `ps`, maps states,
  orphans; `docker` holds `no_docker()` when absent (the reply is still `Ok`). `ensure_password` as D5: vault calls under
  `spawn_blocking`; Infisical through `secrets.provider()` (`resolve` at the folder scope; `write_values` for an
  Infisical home); the bound users' scopes from `project_scope` over `writer.project(id)`. `sync_secrets` as D7:
  values `ResolvedSecrets::new(run_env vars ∪ copies ∪ homes)`; source `None` → "no Infisical identity on this box"
  per bound project. `LocalComponents::bring_up`: folder = `workspace_folder(set.workspace_slug, req.folder_row,
  home)`, `write_set_files` must write or keep (`told()` otherwise), then D11; answers `ComponentLayer { vars: run_env,
  secrets: {project_var: password} }`.
- **Tests first** (unit, `component_host.rs`: `Backend::Memory(MemStore::demo())`, `FakeDocker`, `MemoryVault`,
  `FakeSecretProvider::storing()`, a temp home with `workspaces/platform`, components added through M2's requests):
  `start_writes_files_then_ups_only_that_instances_services`; `the_password_is_env_only_never_in_args_or_files` (every
  file under the temp home searched); `a_password_is_generated_once_and_reused`;
  `a_bound_projects_own_instance_keeps_its_password_in_infisical`; `a_keyring_home_adopts_an_infisical_copy`;
  `an_unreachable_infisical_refuses_instead_of_generating`; `a_broken_vault_refuses`;
  `start_refuses_a_port_bound_on_this_box` (bind `127.0.0.1:0`, set the component's port to it);
  `start_of_a_running_instance_tells_and_ups_nothing`; `start_without_docker_is_a_plain_refusal`;
  `start_without_a_folder_refuses_with_its_told`; `stop_tells_its_data_stays_in_its_volume`;
  `an_unused_projects_start_names_it`; `status_maps_rows_and_names_orphans`; `status_without_docker_is_ok_with_a_line`;
  `retire_removes_by_label_and_answers_without_docker`; `retire_project_finds_project_only_components`;
  `sync_writes_each_bound_projects_env_and_copies_and_skips_unbound`; `sync_without_a_source_tells_per_project`;
  `bring_up_answers_vars_and_masked_passwords`; `bring_up_refuses_an_instance_that_stays_unhealthy`;
  `two_starts_on_one_workspace_run_one_after_the_other`; `keyring_vault_round_trips` (`mock_keyring()` first).
  `agent_worker.rs` tests: `component_requests_are_deferred_off_the_loop`; `offline_start_is_unreachable_before_docker`;
  `retire_is_served_offline`. `store_worker.rs`: the five names.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- component_host:: components:: store_worker:: agent_worker::
  cargo clippy -p htui --all-targets --all-features -- -D warnings && cargo clippy -p htui -- -D warnings && cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T5 (copied into its brief).

### T6: Status, `Space`, retire and sync from the TUI (after T5)

- **Files**:
  - `crates/htui/src/ui/tabs/workspaces/components.rs` *(M2 T5)* (edit: held `StatusRead` per workspace, the status
    column and project-row status (D13), the docker line, `Space` (`StartComponent`/`StopComponent` by the held state;
    "starting db…"/"stopping db…" while in flight; a second `Space` on that row is ignored), told lines, the follow-ups
    of D12 and D7 on `ComponentsChanged` (remove → `Retire::Component` + sync; a use leaving `Own` →
    `Retire::Instance` + sync; add or other use → sync))
  - `crates/htui/src/ui/tabs/workspaces/mod.rs` (edit: `on_refresh` cadence (D13); replies `ComponentStatus`,
    `ComponentToggled`, `ComponentsRetired`, `ComponentSecretsSynced` routed to the view; `absorbs_failure` and
    `wants` for the five names; the `Space` dispatch on the components stack; hints)
  - `crates/htui/src/ui/tabs/workspaces/delete.rs` (edit: on `Deleted { Workspace(id) }` → `RetireComponents(Workspace)`)
  - `crates/htui/src/ui/tabs/settings/hierarchy.rs` (edit: on `Deleted { Project(id) }` after `:1201`'s send →
    `RetireComponents(Project)`), `crates/htui/src/ui/tabs/settings/secrets.rs` (edit: on `SecretScopeWritten` →
    `SyncComponentSecrets(Project(id))`; the sync's lines on its status line)
  - `crates/htui/src/keys/catalogue.rs` (edit: `Act::WorkspacesStartStop` beside M2's workspace acts, the row
    (`start_stop`, `space`, "start or stop the component"), test `ALL`, `position()` 272, `CATALOGUE.len()` 272 → 273
    with a comment line), `crates/htui/src/keys/views.rs` (edit: `WORKSPACES_COMPONENTS` *(M2 T5)* view layer gains
    the act; resolve test `resolve(WORKSPACES_COMPONENTS, "space") == [WorkspacesStartStop]`), `docs/htui-keys.md`
    (regenerated)
  - `crates/htui/tests/it/workspaces_components.rs` *(M2 T5)* (edit), snapshots `it__workspaces_components__*` (the
    status column), new `components_status_100`
- **Behaviour**: D11-D14. Words are `pub(super) const`s (`STOPPED_DATA_STAYS`, `NO_DOCKER_LINE`, `STARTING`,
  `STOPPING`). Offline (`Unreachable`) a `Space` tells "components need the database". The table's status column
  replaces M2's `—` placeholder.
- **Tests first**:
  - Unit (`components.rs`): `the_status_column_shows_each_instance_state`; `project_rows_show_the_used_instances_state`;
    `space_starts_a_stopped_instance_and_stops_a_running_one`; `space_on_an_unused_project_row_tells`;
    `a_second_space_while_in_flight_is_ignored`; `a_toggled_reply_tells_and_reads_status_again`;
    `without_docker_the_column_is_a_dash_and_one_line_says_why`; `a_remove_sends_retire_then_sync`;
    `leaving_own_retires_that_instance`; `an_add_sends_sync`; `orphans_are_shown_under_the_table`.
  - `mod.rs` units: `status_is_read_every_fifth_refresh_on_the_components_sub_tab_only`;
    `entering_the_components_sub_tab_reads_status_once`.
  - `delete.rs`: `a_deleted_workspace_retires_its_containers`; `settings/hierarchy.rs`:
    `a_deleted_project_retires_its_containers`; `settings/secrets.rs`: `a_binding_write_syncs_component_secrets`.
  - `keys::` units: the moved pin; `workspaces_start_stop_is_space`; the resolve test.
  - `tests/it/workspaces_components.rs` (`Harness::demo().with_components(FakeDocker answering ps)`):
    `components_status_100` snapshot (db healthy, cache stopped); `space_starts_db_and_the_status_moves`;
    `removing_db_retires_its_container` (FakeDocker's `rm` call by label).
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- keys:: ui::tabs::workspaces:: ui::tabs::settings::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it)'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # D15: status column, new file only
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
cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
```

No migration, no `.sqlx` entry, no mirrored table in M3. Manual in the sandbox: none useful (no docker, no keyring, no
network); everything real is owed on the host.

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| `docker compose ps --format json` shape differs by compose version (array vs NDJSON, `Labels` string vs map) | Medium | `parse_ps` takes both shapes; unit cases per shape; host check owed |
| Infisical write endpoints or bodies differ from D6 (no network here) | Medium | paths and bodies in `wire.rs`; the Stub pins what we send; real write owed on the host before collect |
| Compose warns for unset `${…_PASSWORD}` of services not being started | Certain | warnings only; `up` names its services; only the needed passwords are read (no Infisical call for others) |
| Two processes (two htui on one box) run compose on one project at once | Low | in-process lock per workspace; compose is idempotent for `up`/`stop`; told failures name the service |
| Boxes sharing a database generate different keyring passwords for one workspace instance | Medium | each box has its own volume; D5's adopt-a-copy makes bound workspaces converge |
| A headless box without a keyring cannot start a component with a password | Certain (sandbox) | a typed refusal naming the keyring; bound projects' own instances use Infisical |
| Image pulls exceed `UP_TIMEOUT` on a slow link | Low | 600 s; the refusal names the timeout; a second start resumes the pull |
| EngineParts gains a field: 12 literals move | Certain | T4 lists every site; `cargo check --workspace` |
| A session path that skips `components_step` gets no layer | Low | every walk enters `run_to_rest`; T4's resume test |

## Acceptance

- [ ] T1-T6 complete; `Space` starts and stops one instance through `docker compose -p htui-<id8> -f … up -d --wait /
      stop <services>`, the status column reads back; no docker → a plain refusal
- [ ] Passwords: generated once per instance, Infisical for a bound project's own instances, else the keyring, adopted
      before generated, reach docker only as environment variables, never in argv or a file
- [ ] Each bound project's env and password copy written to Infisical at `/<workspace>/<project>`; unbound projects keep
      M2's `.htui/<word>.env`
- [ ] A non-driven local run brings its project's instances up before its first session; sessions get the component
      env beneath R-SEC-2's map, passwords masked, URLs not; `env_for` untouched; a driven run with components refused
      at prepare; a run without a workspace starts nothing
- [ ] Remove, own-instance change, workspace and project delete remove containers by label; volumes kept
- [ ] Every new key in `keys.toml`'s catalogue; keys doc matches; Validation passes

## Owed on the host

- Real docker: `Space` start/stop and status for postgres 18 and floci (AWS + console) through the wizard's components;
  `up --wait` against every bundled kind's healthcheck; `ps --format json` shape of the host's compose; `docker
  compose -p … ps` without `-f`; retire by label after a remove; a run of an item of a project with `db` finding it up
  before its first session (PRD hypothesis).
- Real Infisical: folder creation and per-key create/update with a write-permitted machine identity (D6's endpoints and
  bodies); a bound project's `/<workspace>/<project>` folder holding `DATABASE_URL` and `PGPASSWORD`.
- Real keyring: `component-password/<ws>/<service>` round trip; the Postgres gate and live-Qdrant suites (sandbox limits).

## Open questions

None blocks M3; each proceeds on its recommendation, named so the maintainer can override it.

- **OQ1 — When a password is generated** (PRD Q2 "on add, or at first start — decide"). **Recommendation: both** — the
  sync after an add generates it (Q2's "when added"); start and bring-up ensure it, so another box or a cleared keyring
  heals (D5).
- **OQ2 — Where a workspace instance's password lives.** Q2's "Infisical when the project is bound" names one project; a
  workspace instance serves several (bound to different Infisical projects, or unbound). **Recommendation: the
  keyring, with a copy under `password.project_var` in each bound user's folder; an empty keyring adopts a copy before
  generating** (D5); an own instance of a bound project lives in Infisical.
- **OQ3 — Precedence when names clash in a session.** **Recommendation: component vars < component passwords < the
  project's resolved Infisical secrets < Toolbox presets**, each clash warned by name (D8): an explicit binding wins.
- **OQ4 — Removal order** (M2's note said "before the store write"). **Recommendation: after, by label, from the TUI**
  (D12): no rows are needed, the store loop never waits on docker, and a box without docker can still remove.
- **OQ5 — Runs: walk top, not the prepare stage.** `prepare_stage` exists for driven runs only and production drives
  none. **Recommendation: a component step at the top of every walk of a non-driven local run; a driven run with
  components is refused inside its prepare stage** (D9); the docker/ssh targets get the step's contract later.
- **OQ6 — Verify commands, `command_run` shells and chats.** **Recommendation: not in M3** (agent sessions only, Q3's
  "sessions"); a follow-up item gives verify and `command_run` the same layer (tests needing `DATABASE_URL`).
- **OQ7 — Stale keys in Infisical** after a component is removed. **Recommendation: never delete** (the folder may hold
  the person's own keys); the sync report names keys htui no longer writes.
- **OQ8 — `--demo`.** **Recommendation: no host** — start/stop say they are off and runs with components are refused;
  a demo never runs docker or touches the keyring.
- **OQ9 — Timeouts.** **Recommendation: constants** (up 600 s, `--wait-timeout` 120 s, stop 60 s, ps/rm 15 s), not
  settings, until real use asks.
- **OQ10 — A retire that fails.** **Recommendation: the store write stands; the failure is told with the manual command**
  (`docker rm -f <names>`); the next status read lists the leftovers as orphans.

## Notes for later

- The docker target (MOD-44) and ssh targets (MOD-131) implement `ComponentOps` over their channel: a private compose
  project per run, its own ports (PRD out of scope). `BringUp` already carries the set, the folder row and the
  instances.
- `DeleteReach` still does not count components (M2 OQ4); the retire's told line names what was removed.
- **Database creation (M2 K-M1 amendment):** M3 creates no per-project databases inside Postgres/MySQL; any future database creation must use `compose_word(slug)` (not the raw slug) to match `project_env`'s `{project}`.

## Verified claims

| task | claim | verdict | evidence |
|---|---|---|---|
