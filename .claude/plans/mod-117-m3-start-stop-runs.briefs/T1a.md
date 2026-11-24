# MOD-117 M3 · T1a: Instances, states, compose labels, `WorkerStore: ComponentStore` · depends on: —

## Shared decisions

- **D1 — Where the code lives.** Pure (`htui-core`): `instance.rs` (instances, `ps` parsing, states, passwords, the
  Infisical folder, `run_env`); `compose.rs` gains the label constants and `compose_project`; `secret.rs` gains
  `SecretProvider::write_values` and `SecretError::WriteDenied`. `htui-agent`: `DockerCli::run_in` (cwd, env, extra
  strip). `htui-orch` (depends on `htui-core` and `htui-agent` only, ANA-2 invariant 10): `components.rs`
  (`ComposeCli`, `SystemCompose`, the compose verbs, `ComposeError`, `ComponentsUp`, `ComponentOps`, `BringUp`,
  sentences), `fake.rs` (`FakeCompose`, `FakeComponentOps`, behind the crate's `test-support` like every fake there),
  `secrets.rs` (`ComponentLayer`, `StepEnv`, the layer on `RunSecrets`), `verify.rs` (`VerifyRequest.env`, `run_shell_in`), `tools.rs`
  (`ToolHost::open_step`), `engine/components.rs`. `htui-mcp`: the session's env and layered scrubber. Infisical
  writes: `htui-secrets`. Keyring slots: `htui-store/src/secret.rs`. Store + keyring + Infisical together: `htui`'s
  `pub mod component_host` (`ComponentHost` for the TUI's agent runtime; `LocalComponents: ComponentOps` for the run
  runtimes of `spawn_hosted` and `htui worker`). **Names**: htui-orch already imports `htui_agent`'s `DockerCli` and
  `FakeDocker` (`target/docker.rs`, `verify.rs` tests, `tests/it/target_docker.rs`, `htui-worker/src/runtime.rs`), so
  M3 adds no type of those names; futures reuse `htui_orch::target::ops::OpsFuture`; the sync report is
  `SecretsSyncReport` (`htui_store::vector_sync::SyncReport` exists).
- **D2 — Instances** (`htui_core::instance`, pure). An *instance* is what one `up`/`stop` acts on: a workspace
  component's workspace instance, a project's own instance (`ProjectUse::Own`, its frozen `instance` word), or a
  project-only component (its owner's). `Instance { component, component_name, of: InstanceOf, services, ports,
  password }`, `InstanceOf::{Workspace, Own(ProjectId), ProjectOnly(ProjectId)}`; services from `instance_services` in
  spec order; `password: Option<InstancePassword { var: password_var(service), project_var }>` (a kind with
  `password` has one container: `ComponentKindSpec::check`). A project's instances (what its run starts) = its
  project-only components plus, for each workspace component, the instance its `use_of` names (`Workspace` → the
  workspace instance, `Own` → its own, `Unused` → none). `compose.rs` keeps its private `struct Instance<'a>`/`fn
  instances`; never `use crate::instance::Instance` there (name clash); a unit test pins that both enumerations list
  the same services (`WorkspaceComponents::service_names()`).
- **D3 — Docker calls.** Reuse MOD-44's `htui_agent::docker::cli::DockerCli`: `SystemCompose` locates it once, lazily,
  with `DockerCli::locate(&ProbeEnv)` (the podman-shim rule; no `which`); none → `ComposeError::NoDocker` worded with
  `htui_agent::docker::no_docker_cli`. New `DockerCli::run_in(verb, args, cwd, env, strip, timeout)`: `run_spec`'s
  supervised spawn plus `current_dir(cwd)` and `envs(env)`, then `HTUI_OWN_ENV` and every `strip` name removed.
  Every call: `cwd` = the `.htui` folder when it exists, else the system temp dir (compose never loads a
  `compose.yaml` from htui's own cwd); `strip` = the names in the process environment that start with `COMPOSE_`, read
  at call time (`COMPOSE_FILE`, `COMPOSE_PROJECT_NAME`, `COMPOSE_PROFILES`, `COMPOSE_ENV_FILES`, …). *Decision: the
  checker wanted a prefix rule, the architect an explicit list; htui-orch computes the list from the prefix.*
  Passwords are env vars only, **never in argv, never in a file** (Q2). Compose verbs pass `-p
  compose::compose_project(workspace)` (`htui-<last 8 hex>`) and `-f <folder>/.htui/docker-compose.yml`; `ps` passes
  `-f` only when the file exists. Verbs: `up -d --wait --wait-timeout 120 <services…>`, `stop <services…>`, `ps --all
  --format json` (NDJSON lines or one JSON array: both parse), `docker ps -a --filter label=<k>=<v> … --format json`
  then `docker rm -f <ids>` (no `-v`: named volumes stay). Timeouts: up 600 s (image pulls), stop 60 s, ps/rm 15 s.
  Errors: a `ChannelError` maps by kind (`Unreachable` → `NoDocker`/`Unreachable`, `TimedOut` → `TimedOut`, else
  `Spawn`); a non-zero exit whose stderr holds `'compose' is not a docker command` → `NoCompose`; one that
  `htui_agent::docker::cli::classify(code, stderr, "")` reads as a down daemon → `Unreachable(sentence)`; else
  `Failed { verb, code, detail }` (stderr's last line, ≤ 200 chars). `verify.rs`'s `spawn_supervised`/`GroupGuard`
  stay private (*the checker's `pub(crate)` edit is dropped: the architect reuses `DockerCli`*). A tokio test never
  mixes paused time with these children.
- **D4 — States.** `InstanceState::{Absent, Stopped, Starting, Running, Healthy, Unhealthy, Partial { up, of }}` from
  the instance's services' `ps` rows: no row → `Absent`; none `running` → `Stopped`; all `running`: any `unhealthy` →
  `Unhealthy`, any `starting` → `Starting`, all `healthy` → `Healthy`, else `Running`; some running → `Partial`. Rows
  whose `htui.component` label names no stored component are **orphans** (a removal on another box, a failed retire):
  listed, never removed by a read. Label keys are `htui_core::compose::{LABEL_WORKSPACE, LABEL_COMPONENT,
  LABEL_PROJECT}` (T1a adds them; M2 wrote literals), re-exported by `instance`.
- **D5 — Passwords** (Q2). One per instance whose kind has `password`, 64 lowercase hex from two `Uuid::new_v4()`
  (`htui-core`'s `uuid` gains `features = ["v4"]`, as `htui-agent` and `htui-mcp` already have; `Cargo.lock` does not
  move). **Home**: an `Own` or `ProjectOnly` instance of a **bound** project → Infisical, the owner's binding at
  `infisical_folder(set, owner)`, key `password_var(service)`; every other instance (a workspace instance, an unbound
  owner) → the OS keyring, user `component-password/<workspace uuid>/<service>` under service `htui` (stable: ids and
  frozen service names, never slugs), through a dynamic-user path (`Slot::open(SERVICE, &user)`; the Infisical slot
  helpers take `&'static str` users). **Copies**: each bound project using the instance gets `password.project_var` =
  the password in its folder (sync, D7). **Ensure** (every start, bring-up and sync): read the home; an empty keyring
  home adopts the first copy found in its bound users' folders (position order) before generating, so boxes sharing a
  database converge; an empty Infisical home generates and writes it. A read that fails (keyring unreadable, Infisical
  unreachable) **refuses**, never generates over an unknown (R-SEC-4). Passwords are never cleared: a removed
  component's volume keeps the old password and a re-add of the same name reuses it. Generated by the sync after an
  add (D7) and ensured again at first start (another box).
- **D6 — Infisical writes** (Q1). `SecretProvider::write_values(scope, values: &ResolvedSecrets) -> WriteReport` (key
  names only), a **default method** answering `Config(PROVIDER_READ_ONLY)`, so `Fixed` and `RefusingHealth` do not
  change. `InfisicalProvider`: token (`Need::Cached`); list the folder's **own** values with `list_url`'s query but
  `expandSecretReferences=false`, `includeImports=false` **and** `include_imports=false`, `viewSecretValue=true`,
  `recursive=false`, `includePersonalOverrides=false`, decoded with `merge` (shared only; a `secretValueHidden` key →
  `PermissionDenied` naming the key, as `validate`); a `SecretPathNotFound` creates each missing folder segment (`POST
  /api/v1/folders`, `{projectId, workspaceId, environment, name, path}`; an "already exists" 400 is success); then per
  key `POST /api/v4/secrets/{key}` (absent) or `PATCH` (different), skipped when equal; body `{projectId, environment,
  secretPath, secretValue, type: "shared"}`. One re-login on a refused token per call, as `resolve_inner`. **Never
  deletes** a key (OQ7). A secret POST/PATCH error **never quotes the server message** (a validation message may echo
  `secretValue`): details are status, error name and key only; the folder endpoint may quote the cleaned message as
  `map_list_status` does. A write 403 is the new `SecretError::WriteDenied { detail }`, Display `the machine identity
  may not write these secrets: {detail}` (*decision: a new variant keeps `PermissionDenied`'s pinned read sentence;
  three exhaustive `variant` fns and one structure match move, T1b*). Bodies live in `wire.rs` (`FolderRequest<'a>`,
  `SecretWrite<'a>`, borrowed `&'a str` fields like `LoginRequest`, no `Debug`: `Zeroizing` is not `Serialize`);
  paths are private consts in `infisical.rs` beside `SECRETS_PATH` (`FOLDERS_PATH`, `SECRET_WRITE_PATH =
  "/api/v4/secrets/{secretName}"`, the `&'static str` endpoint errors name); the per-key URL is
  `endpoint_url(SECRETS_PATH)` plus `path_segments_mut().push(key)`. The folder: `infisical_folder(set, project) =
  "/<compose_word(workspace slug)>/<env_file_names(set)[project] without .env>"` (*decision: M2's disambiguated env-file
  word; `compose_word` alone collides*). The identity needs write access: `docs/htui-secrets.md` says so (T2a).
- **D7 — When secrets are written.** A runtime-served `SyncComponentSecrets(ComponentSync::{Workspace, Project})`
  ensures every password home of the workspace(s), then for each **bound** member writes `run_env` (D8) + its password
  copies + its own instances' homes to its folder. Sent by the components sub-tab after every `ComponentsChanged` (add,
  remove, use; the view records which write it sent, T6) and by Settings › Secrets after `SecretScopeWritten` with
  `ScopeWrite::Applied`. Unbound projects keep M2's `.htui/<word>.env` files; nothing else is written for them. No sync
  on reads (network).
- **D8 — The step env** (Q3, Q-B). `instance::run_env(set, project)` = `compose::project_env(set, project).vars`
  minus any name starting with `RESERVED_PREFIX` (`HTUI_`), compared ASCII case-insensitively (dropped and logged).
  `ComponentLayer { vars, secrets: ResolvedSecrets }` (password `project_var` → password; `ResolvedSecrets` is not
  `Clone`). `RunSecrets::bind_components(project, layer)` binds once, in its own `OnceCell` beside `slot` (a
  provider-less project never binds `slot`); a project other than the slot's or an earlier layer's →
  `Config(FOREIGN_PROJECT)`; a second bind for the same project is ignored. `components_bound()`; `component_env() ->
  StepEnv` = vars, then the passwords over them, with a `MinimalScrubber::from_resolved` mask built once at bind.
  `StepEnv { env: Arc<BTreeMap>, mask: Option<Arc<MinimalScrubber>> }` (`Clone`, `Default`, `PartialEq` on `env`,
  `Debug` names only; `layered(base)` answers `base` with the mask over it). `RunSecrets`'s `Scrubber` masks the
  resolved map and the layer's mask (`hold_back` the larger). Consumers (`env_for` untouched): **sessions** — in
  `drive_once`, after `plan_mcp`/`plan_env` read the unmerged map (a component var never satisfies an MCP `Secret`),
  `layered = component_env().as_map().clone(); layered.extend(env); env = layered; env_plan.apply(&mut env)`; a clash
  is warned once by name, never by value: component vars < passwords < resolved map < presets. **Verify** —
  `VerifyRequest.env: StepEnv` set once in `Engine::verify` (node, fan-out and accept verifies); `ShellVerifier` applies
  it before its `HTUI_OWN_ENV` strip; the output is re-masked with `parts.scrubber` (the `RunSecrets`).
  `ChannelVerifier` ignores it (documented: a driven run with instances never walks). **Shells** — the engine's
  `open_tools` calls the new default `ToolHost::open_step(scope, shell, env)` (default: `open_placed`, so `ToolScope`'s
  ~70 literals do not move); `McpHost` overrides it, keeps `env` on its `Session` and sets the session scrubber to
  `env.layered(host scrubber)` (the host-wide scrubber knows no run secret); `Runner` runs a shell-less command through
  `verify::run_shell_in(command, cwd, env, …)` (`run_shell_with` delegates with an empty map); `PlacedShell` ignores
  it; htui's `SharedToolHost` forwards `open_step`. **Chats** (`open`/`open_placed`) get nothing; a promoted step's chat
  stays out (Q-C). *Decision: the checkers' `CommandEnv`/`LocalShell`/`component_vars` variants are dropped for the
  architect's `StepEnv`/`open_step` (Q-B named them).*
- **D9 — The engine's component step** (Q-A). `ComponentOps` (dyn, `OpsFuture`) on `EngineParts.components: Option<&'a
  dyn ComponentOps>` (after `targets`). `WorkerStore` gains `ComponentStore` as a supertrait (MemStore, PgStore and
  Writer, its only implementors, already implement it) and forwards `WriteStore::workspace_box_paths` as its ninth
  WriteStore read. `components_ready(row) -> Result<Result<(), String>, EngineError>` (inner `Err` = the refusal
  sentence): (0) driven → `Ok(Ok)`, nothing bound; (1) `components_bound()` → `Ok(Ok)` (one bring-up per walk); (2)
  `workspace_id` `None` → bind empty; (3) the set read, `NotFound` → bind empty; (4) no instance (D2) → bind empty; (5)
  `parts.components` `None` → `Err(no_component_ops())`; (6) cancel check → `EngineError::Cancelled`; (7)
  `Box::pin(ops.bring_up(&req))` (debug-stack headroom); (8) `Ok(up)` → `bind_components(row.project_id, up.layer)`,
  a foreign project → `EngineError::Secrets`; (9) `Err(s)` → `Err(components_failed(&s))`. `run_instances` reads the
  set, the instances, the bound members using any of them (`WorkerStore::project`) and this box's folder row
  (`workspace_box_paths` filtered by **`self.parts.box_id`**, never `row.target_box_id`). Call sites: **(1) walk top** —
  `run_to_rest`, right after `Box::pin(self.prepare_stage(run))`, for a `Running`, non-driven run; a refusal goes
  through `components_refusal(row, s)`: `end_run(Failed, Some(s))`, `cancel_unsettled(&row, None)`,
  `cleanup_walk(run)`, the rest (a resumed walk may hold trees and an `awaiting_approval` row). A driven run binds
  nothing here (prepare refused it if it had instances; instances added later are warned once by name). **(2)
  `prepare_stage`** — right after the `binding` read and **before `targets.open`**: `run_instances` non-empty →
  `prepare_refusal(&row, stage, &components_not_on_target(binding.target.kind))`; nothing is opened or seeded. **(3)
  `accept_artifact`** — after `secrets_ready`, before `take_lease`: a refusal is `EngineError::Components { run, reason
  }`; nothing is written and the accept can be retried. No exhaustive `match` on `EngineError` exists in any crate
  (`cargo check --workspace` confirms); `failure_text` renders `Components` as its `reason`. Facts: production drives
  docker-target runs since MOD-44 (`production_targets`); a driven `Local`-kind run cannot exist (`driver_of`,
  `attach_child_box`). A run without a workspace, and every chat, starts nothing. Offline there is no walk.
- **D10 — TUI requests** (runtime-served on background tasks, as `AgentRuntime::catalogue_update`: docker and Infisical
  never block the store loop, R-NF-3): `ComponentStatus(WorkspaceId)`, `StartComponent { component, project:
  Option<ProjectId> }`, `StopComponent { component, project }` (`project` `Some` = the instance that project uses;
  `None` = the workspace instance, or a project-only component's own), `RetireComponents(Retire)` (`Retire::{Component,
  Instance { component, project }, Workspace, Project}` → containers by label; needs no database, so served offline
  too), `SyncComponentSecrets(ComponentSync)`. Replies `ComponentStatus(Box<StatusRead>)`, `ComponentToggled(Box<
  Toggled>)`, `ComponentsRetired(Box<RetireReport>)`, `ComponentSecretsSynced(Box<SecretsSyncReport>)` (payloads
  derive `Debug, Clone`, as `StoreReply` does). Their names are `component_host::REQUEST_NAMES`, **apart from**
  `components::REQUEST_NAMES` (which routes M2's five to `components::serve`). Offline: status/start/stop/sync answer
  `Unreachable(components_need_database())` before any docker or keyring call. **Locks**: one compose verb per
  workspace at a time in this process, through a per-workspace compose lock in `ComponentHost` (a Weak-pruned map like
  M2's `components::workspace_lock`), shared with `LocalComponents`. M2's requests are served **inline** in
  `try_serve` and take `components::workspace_lock`, so the host takes that lock only inside `write_set_files` (set
  read + disk), which releases it before the compose lock is taken (*decision: the architect's order, files first,
  over the checker's compose-then-workspace order; both avoid re-entry*). Under `--demo` no host is installed:
  requests answer "start and stop are off under --demo"; runs with components are refused (`no_component_ops`).
- **D11 — Start and stop** (`ComponentHost`). Start: read the set → the instance (`None` → "agy does not use db") →
  `components::write_set_files(&set, folder, home)`: anything but `FilesOutcome::Written` whose `kept_foreign` does not
  hold `.htui/docker-compose.yml` refuses with `outcome.told(home)` (an unmarked compose file is kept yet answers
  `Written`: compose would run the person's file) → compose lock → `ps`; already up → told → re-check, under
  `spawn_blocking` with M2's `bound()`, the host ports of the instance's services `ps` does not show running ("port 5432
  of db is in use on this box"; a `Partial` instance's running services hold their own ports) → ensure the password
  (D5) → `up` → `ps` → `Toggled` told `db started · healthy · 127.0.0.1:5432`. Stop: `ps`; not up → told; `stop` →
  told **`db stopped · its data stays in its volume`** (design §4.1). No question before either (stop keeps data).
  `LocalComponents::bring_up` does the same for every instance of the run's project that is not up, in one `up`, then
  requires each to be up (`db did not come up: unhealthy`); its folder is the row's path, else
  `workspace_folder(slug, None, home)`, as `hierarchy::workspace_root` answers; it needs no store (`BringUp.members`).
- **D12 — Removal (amends M2's Notes for M3).** Containers are found **by label**, so the retire runs **after** the
  store write, from the TUI, on the write's reply: remove → `Retire::Component`; a use leaving `Own` →
  `Retire::Instance`; a workspace delete (`WorkspacesTab::delete_outcome`'s `DeleteOutcome::Deleted` arm) →
  `Retire::Workspace`; a project delete (the Settings hierarchy section's `on_reply` arm `StoreReply::Deleted { target:
  DeleteTarget::Project(_) }`) → `Retire::Project`. Label lookup needs no rows; a box without docker can still remove;
  the store loop is never blocked. So `Retire::Project` finds project-only components, the compose emitter puts
  `htui.project` on **project-only** services too (T1a). No TUI path unlinks a project. A failed retire is told with the
  manual command (`docker rm -f …`); the write stands (OQ10). Volumes are never removed.
- **D13 — Status in the tab.** Workspace-level rows show the workspace instance's state (`+own: 1 up` when own instances
  run); project rows gain a `status` column (`PROJECT_HEADER` [name, kind, use, status]; *decision: added, M2 had
  none*) showing the instance that project uses (`—` when `Unused`). Read beside the components read (`read_components`
  / on landing of `WorkspaceComponents`), after a `Toggled`, and every fifth `on_refresh` (≈ 5 s) while `self.subtab ==
  SubTab::Components` (`backlog/mod.rs`'s `REFRESHES_PER_RUNS_POLL` counter); one read in flight. A refused read
  (offline, `--demo`, a harness without a runtime) leaves every cell `—`, draws no docker line, and `absorbs_failure`
  keeps it off the status line. Without docker the column shows `—` and one line under the table is
  `StatusRead.docker` (the host's `no_docker` sentence, not a TUI copy).
- **D14 — Key.** One act, `Act::WorkspacesStartStop`, `[workspaces] start_stop = ["space"]`, help "start or stop the
  component", in the `WORKSPACES_COMPONENTS` **and** `WORKSPACES_COMPONENTS_WITHOUT_SUBTABS` view layers (MOD-118's
  MERGED before-stack, so `met_in_merge` checks its chord); `space` is bound only to `choice.toggle`. Pins:
  `CATALOGUE.len()` 273 → 274 with the comment `// MOD-117 M3 D14: \`workspaces.start_stop\`, 274.`; `position()` →
  273, appended after `Act::RequirementsOpen` in the test `ALL`; `DECLARED` (126) and `views.len()` (119) do not move;
  the `[workspaces]` print pins in `keys/print.rs` and `tests/it/keys_file.rs` gain the line; `docs/htui-keys.md`
  regenerated.
- **D15 — Snapshots are reviewed, never blindly accepted** (M1 D15): each `.snap.new` read against what the task moves.

### T1a: Instances, states, compose labels, `WorkerStore: ComponentStore` (foundation; depends on: —; parallel with T1b, T3a)

- **Files**:
  - `crates/htui-core/Cargo.toml` (edit: `uuid = { workspace = true, features = ["v4"] }`, comment: D5's password)
  - `crates/htui-core/src/instance.rs` (create), `crates/htui-core/src/lib.rs` (edit: `pub mod instance;`)
  - `crates/htui-core/src/compose.rs` (edit: `pub const LABEL_WORKSPACE`, `LABEL_COMPONENT`, `LABEL_PROJECT`, used in
    `service_text`; `pub fn compose_project(workspace) -> String { format!("htui-{}", id8(workspace.as_uuid())) }`,
    called from `compose_file`; in the private `fn instances`, the component's own push sets `project:
    component.project_id` (was `None`) so project-only services carry `htui.project` (D12); `Instance::project`'s doc:
    "an own instance's project, or a project-only component's owner")
  - `crates/htui-core/tests/it/snapshots/it__compose__compose_of_the_fixture.snap` (the `search` service gains
    `"htui.project": "01900000-0000-7000-8000-000000000103"` between its component and workspace labels; nothing else)
  - `crates/htui-core/src/store/worker.rs` (edit: `WorkerStore: RecorderStore + RelayStore + DraftStore +
    ComponentStore`; `workspace_box_paths` in the `// -- 8 WriteStore reads` block, comment 8 → 9; `impl WorkerStore
    for MemStore` forwards by path `WriteStore::workspace_box_paths(self, workspace)`; import `WorkspaceBoxPath`; module
    doc: "MOD-117 M3 (plan D9) makes [`ComponentStore`] a supertrait and adds the read `workspace_box_paths`")
  - `crates/htui-store/src/worker.rs` (edit: the forward, by path through `WriteStore`, in `impl WorkerStore for
    PgStore` and `for Writer`; import `WorkspaceBoxPath`)
  - `crates/htui-core/tests/it/component_store.rs` (edit: one case)
- **Signatures** (`htui_core::instance`, pure; `Debug, Clone, PartialEq, Eq` unless noted):
  ```rust
  pub use crate::compose::{LABEL_COMPONENT, LABEL_PROJECT, LABEL_WORKSPACE};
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
  pub fn running_services(instance: &Instance, rows: &[PsRow]) -> Vec<String>;               // D11's port re-check
  pub fn orphans(set: &WorkspaceComponents, rows: &[PsRow]) -> Vec<String>;                  // service names
  pub fn generate_password() -> String;                              // D5: 64 lowercase hex
  pub fn infisical_folder(set: &WorkspaceComponents, project: ProjectId) -> Option<String>; // D6; None: not a member
  pub fn run_env(set: &WorkspaceComponents, project: ProjectId) -> (BTreeMap<String, String>, Vec<String>);
                                                                     // D8: vars, dropped HTUI_ names
  // htui_core::compose
  pub const LABEL_WORKSPACE: &str = "htui.workspace"; pub const LABEL_COMPONENT: &str = "htui.component";
  pub const LABEL_PROJECT: &str = "htui.project";
  pub fn compose_project(workspace: WorkspaceId) -> String;
  // htui_core::store::WorkerStore (WriteStore reads):
  fn workspace_box_paths(&self, workspace: WorkspaceId) -> impl Future<Output = Result<Vec<WorkspaceBoxPath>>> + Send;
  ```
  `run_env`: `project_env(...).vars` is a `Vec<(String, String)>` with unique names; drop a name whose first five
  characters equal `RESERVED_PREFIX` ignoring ASCII case, as `check_env` does. `infisical_folder`: the workspace's
  `compose_word` and the project's `env_file_names` value with its `.env` cut. `instance.rs` units rebuild their
  fixture (the `compose.rs` test helpers and `tests/it/compose.rs`'s `fixture()` are private), with `bundled()` from
  `model::component_kind` (not re-exported).
- **Tests first**:
  - Unit (`instance.rs`): `instances_cover_workspace_own_and_project_only` (M2's compose fixture shape: `db` with agy
    `Own`, web `Unused`, floci clouds, a project-only `search`); `instances_list_every_service_name` (flattened ==
    `set.service_names()` as a set); `a_projects_instances_follow_its_use`;
    `instance_for_none_is_the_workspace_or_project_only_instance`; `passwords_ride_one_container_kinds_only`;
    `ps_parses_ndjson_and_an_array_and_both_label_shapes`; `ps_garbage_is_an_err_naming_the_line`;
    `states_follow_rows` (one row per D4 rule, `Partial` for floci 2 of 3); `running_services_names_only_running`;
    `orphans_are_labels_with_no_component`; `passwords_are_64_hex_and_differ`; `infisical_folders_use_env_file_words`
    (`Vulkan Tutorials`, a newline slug, two colliding slugs get distinct `-<8 hex>` words);
    `run_env_drops_reserved_names` (a user kind's `HTUI_X` and `htui_y`).
  - `compose.rs` units `project_only_services_carry_the_project_label`, `compose_project_is_htui_and_the_last_8_hex`;
    the golden moves by that one line (D15).
  - `htui-core/tests/it/component_store.rs`: `worker_store_reads_box_paths_and_components` (MemStore through
    `WorkerStore` and `ComponentStore`, both called by path: method syntax under both bounds is E0034).
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib -- instance:: compose::
  cargo insta test -p htui-core --all-features --test it -- compose::   # then cargo insta pending-snapshots (D15)
  cargo test -p htui-core --all-features --test it -- compose:: component_store::
  cargo clippy -p htui-core -p htui-store --all-targets --all-features -- -D warnings && cargo clippy -p htui-core -p htui-store -- -D warnings
  cargo fmt -p htui-core -p htui-store --check && bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T1a.

## Verified claims (T1a rows)

| task | claim | verdict | evidence |
|---|---|---|---|
| T1a, T3b, T4a, T5a | `instance.rs`, orch `components.rs`, `engine/components.rs`, `component_host.rs` absent | true | git ls-files: none |
| T1a | A password kind has one container (`component_kind.rs:656-660`) | stale-anchor→amended | `ComponentKindSpec::check`, component_kind.rs:663 |
| T1a | `ProjectUse::{Workspace, Own, Unused}`; own instance's frozen word | true | model/component.rs:50; `ComponentUseRow.instance` :349 |
| T1a | `instance_services(component, word)` in spec order | true | model/component.rs:575 |
| T1a, T5a | `password_var(service)` exists | true | model/component.rs:600 (`db-agy` → `DB_AGY_PASSWORD`) |
| T1a | `use_of` maps Workspace/Own/Unused; project-only owner → Workspace | true | model/component.rs:399 |
| T1a | `PasswordSpec.project_var: Option<String>` | true | component_kind.rs:206-211 |
| T1a | Component names re-exported from `htui_core::model` | true | model/mod.rs:155-159 |
| T1a | `bundled()` exists | true | component_kind.rs:1020, not re-exported |
| T1a | No instance type exists in htui-core | false→amended | compose.rs:66 private `struct Instance<'a>`, :75 `fn instances` |
| T1a, T5a | `.htui` and compose file names | true | compose.rs:24, :27 |
| T1a | Label constants exist in compose.rs | false→amended | compose.rs:216-219 literals |
| T1a | A compose project name helper exists | false→amended | compose.rs:154 inline `format!("htui-{}", id8(..))`; `id8` :275 private |
| T1a | uuid `v4 = ["rng"]` like v7; getrandom 0.4.3 locked; no new package | true | uuid-1.26.0 features; Cargo.lock:7297; probe |
| T1a | uuid v4 enabled nowhere | false→amended | htui-agent/Cargo.toml:66, htui-mcp/Cargo.toml:30 have it; htui-core/Cargo.toml:17 not |
| T1a | 64 lowercase hex from two `Uuid::new_v4()` | true | probe: two `.simple()` = 64 hex, distinct |
| T1a | `infisical_folder` output is a valid `SecretScope` path | true | `SecretScope::new` secret.rs:100; compose words `[a-z0-9-]` |
| T1a | `RESERVED_PREFIX = "HTUI_"`; a user kind may name `HTUI_X` | true | secret.rs:453; component_kind.rs:858; case-insensitive :531 |
| T1a | `project_env(..).vars` renders compose words | true | compose.rs:313 |
| T1a | `WorkerStore: RecorderStore + RelayStore + DraftStore` | true | store/worker.rs:184 |
| T1a | WriteStore reads block :300, count 8 | stale-anchor→amended | worker.rs:303 `// -- 8 WriteStore reads` |
| T1a | `impl WorkerStore for MemStore` :1097 | stale-anchor→amended | :1100 |
| T1a | htui-store impls PgStore :128, Writer :931 | stale-anchor→amended | :128, :934 |
| T1a | `WriteStore::workspace_box_paths` traits.rs:935 | stale-anchor→amended | traits.rs:950 |
| T1a, T4a | MemStore, PgStore, Writer implement `ComponentStore`; only `WorkerStore` implementors | true | mem/component.rs:22, pg/component.rs:581, writer.rs:2737; worker impls :1100, :128, :934 |
| T1a | `ComponentStore` as a supertrait clashes with no method | true | method names disjoint |
| T1a | Adding `workspace_box_paths` to `WorkerStore` breaks no caller | true | conformance.rs:8158 under `S: WriteStore`; both bounds by method syntax is E0034 (probe) |
| T1a | The forwards need `WorkspaceBoxPath` imported | true | model/hierarchy.rs:267; neither worker.rs imports it |
| T1a | The golden moves one line (`search` gains `htui.project`) | true | tests/it/compose.rs:131; snap :115-120 |
| T1a | Project-only services carry no `htui.project` today | true | compose.rs `instances()` `project: None`; label :218 |
| T1a | htui-core it files exist | true | `mem_store`, `component_store`, `compose` |
| T1a, T1b | cargo-insta and `gate.sh --only doc` available | true | cargo-insta 1.48.0; gate.sh:12 |
| T1a | worker.rs module doc records supertrait additions | true | store/worker.rs:40-41 |
| T1a | `compose_word` in `model::component`, not injective | true | component.rs:542 |
| T1a | `infisical_folder` from `compose_word` names one folder per project | false→amended | not injective; `env_file_names` compose.rs:512 disambiguates |
| T1a | `env_file_names` values end in `.env` | true | plan: compose.rs:512-548 |
