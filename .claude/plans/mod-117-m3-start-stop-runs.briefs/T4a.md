# MOD-117 M3 · T4a: The engine's component step, the prepare refusal, the run runtime · depends on: T1a, T3a, T3b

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

### T4a: The engine's component step, the prepare refusal, the run runtime (depends on: T1a, T3a, T3b; parallel with T5a)

- **Files**:
  - `crates/htui-orch/src/engine/components.rs` (create: `components_ready`, `run_instances`, `RunComponents`,
    `components_refusal`)
  - `crates/htui-orch/src/engine.rs` (edit: `mod components;` beside `pub mod target;`; `EngineParts.components` after
    `targets` and its line in the hand-written `Debug`; the walk-top call in `run_to_rest` right after
    `Box::pin(self.prepare_stage(run))`; the `accept_artifact` call after `secrets_ready`, before `take_lease`;
    `failure_text` renders `Components` as its `reason`; `components: orch.component_ops()` in `fake_parts_with`;
    `components: None` in the six `super::Engine::new(super::EngineParts {` test literals)
  - `crates/htui-orch/src/engine/target.rs` (edit, `prepare_stage`: the refusal right after the `binding` read, before
    `targets.open`)
  - `crates/htui-orch/src/command.rs` (edit: `EngineError::Components`; a case in
    `the_named_refusals_say_what_went_wrong`)
  - `crates/htui-orch/src/conformance.rs` (edit: `components: None` in its `EngineParts` literal)
  - `crates/htui-orch/src/fake.rs` (edit: `FakeOrchestrator::with_component_ops(Arc<FakeComponentOps>)` /
    `component_ops()`, mirroring `target_ops()` and carried by `restarted`)
  - `crates/htui-orch/tests/it/{docker_live,gix_isolator,run_branch,target_docker,target_run,target_steps}.rs` (edit:
    `components: None` in each `EngineParts` macro literal)
  - `crates/htui-orch/tests/it/components_run.rs` (create), `tests/it/main.rs` (edit: `mod components_run;`)
  - `crates/htui-worker/src/runtime.rs` (edit: `Shared.components: Option<Arc<dyn ComponentOps>>` beside
    `Shared.targets`, `None` in `assemble`; `with_components` beside `with_targets` on the generic `RunRuntime<H, P>`;
    `Kit.components` beside `Kit.targets`, set in `Kit::read` from `shared.components.clone()`; `components:
    self.components.as_deref()` in `Kit::engine`; import `htui_orch::components::ComponentOps` only — the file already
    imports `htui_agent`'s `DockerCli`)
- **Signatures**:
  ```rust
  // EngineParts
  /// MOD-117 M3 D9: how a run's components come up on this box; `None` refuses a run that has some.
  pub components: Option<&'a dyn crate::components::ComponentOps>,
  // command.rs
  #[error("{reason}")] Components { run: RunId, reason: String },   // a refused accept; nothing written
  // engine/components.rs
  struct RunComponents { set: WorkspaceComponents, instances: Vec<Instance>, members: Vec<Project>,
      folder_row: Option<WorkspaceBoxPath> }
  impl<…> Engine<…> {
      /// D9: Ok(Ok) = layer bound (possibly empty), already bound, or a driven run; Ok(Err(sentence)) = refusal.
      pub(super) async fn components_ready(&self, row: &Run) -> Result<Result<(), String>, EngineError>;
      async fn run_instances(&self, row: &Run) -> Result<Option<RunComponents>, EngineError>;
      /// end_run(Failed, Some(sentence)), cancel_unsettled(&row, None), cleanup_walk(run), the rest.
      async fn components_refusal(&self, row: &Run, sentence: &str) -> Result<Rest, EngineError>;
  }
  // htui_worker::runtime
  pub fn with_components(mut self, components: Arc<dyn ComponentOps>) -> Self;   // panics after serving, as with_targets
  ```
  D9's order and three call sites (walk top, prepare refusal, accept). `run_instances` returns `None` for no workspace
  or a gone workspace (`NotFound`); `members` = the set's bound projects that use any instance, read through
  `WorkerStore::project`; the folder row is this box's (`self.parts.box_id`). `run_instances` is the prepare
  refusal's read too (instances non-empty → refused with `components_not_on_target(binding.target.kind)`).
- **Tests first** (`components_run.rs`: `FakeOrchestrator` over `MemStore::demo()` with `db` postgres added through
  `ComponentStore`, an item of `htui` started in workspace `platform`, `orch.with_component_ops(FakeComponentOps)`
  answering vars `DATABASE_URL` and a secret `PGPASSWORD`; the `EngineParts` macro shape of `target_run.rs`):
  `a_run_without_a_workspace_starts_nothing`; `a_project_without_components_starts_nothing_and_walks`;
  `a_run_brings_up_its_projects_instances_before_its_first_session` (one `bring_up` with `[db]`, recorded before the
  driver's first start); `an_unused_component_is_not_started`; `an_own_instance_is_started_instead_of_the_workspaces`
  (`db-agy` for `agy`); `bring_up_gets_the_bound_members_and_this_boxs_folder_row`;
  `a_refusal_fails_the_run_with_its_sentence` (run `failed`, failure `components could not start: …`);
  `one_bring_up_per_secrets_object` (a resumed walk with fresh parts calls again; the same `RunSecrets` does not);
  `a_walk_top_failure_on_a_resumed_walk_cleans_up` (park at a gate, the second `bring_up` fails: run `failed`, gate row
  `cancelled`, no `running` step); `an_engine_without_component_ops_refuses_a_run_with_components`;
  `a_driven_docker_run_with_components_is_refused_before_open` (`FakeOrchestrator::driven`: prepare row `failed` with
  `components_not_on_target(docker)`, `FakeTargets` saw no open and no seed); `a_driven_run_without_components_walks`;
  `a_cancel_before_bring_up_starts_nothing`; `a_refused_accept_writes_nothing` (`EngineError::Components`, no row
  moved). `htui-worker` unit: `with_components_reaches_the_engine` (mirrors `with_tool_host_reaches_the_engine`).
- **Check**:
  ```bash
  cargo test -p htui-orch --all-features --test it -- components_run:: target_run:: run_branch:: gix_isolator:: target_steps:: target_docker:: docker_live::
  cargo nextest run -p htui-orch --all-features
  cargo test -p htui-worker --all-features --lib -- runtime::
  cargo clippy -p htui-orch -p htui-worker --all-targets --all-features -- -D warnings && cargo clippy -p htui-orch -p htui-worker -- -D warnings
  cargo fmt -p htui-orch -p htui-worker --check && bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T4a.

## Verified claims (T4a rows)

| task | claim | verdict | evidence |
|---|---|---|---|
| T3b, T4a | htui-orch cannot name htui-store | true | htui-orch/Cargo.toml deps comment (ANA-2 invariant 10): htui-core, htui-agent only |
| T1a, T3b, T4a, T5a | `instance.rs`, orch `components.rs`, `engine/components.rs`, `component_host.rs` absent | true | git ls-files: none |
| T1a, T4a | MemStore, PgStore, Writer implement `ComponentStore`; only `WorkerStore` implementors | true | mem/component.rs:22, pg/component.rs:581, writer.rs:2737; worker impls :1100, :128, :934 |
| T3b, T4a | `ComponentLayer.secrets` can be scripted repeatedly | false→amended | `ResolvedSecrets` not Clone; the fake rebuilds per call |
| T4a | `components_not_on_driven_target(target)` sentence | false→amended | Q-A: `components_not_on_target(kind)` |
| T4a | `EngineParts.targets` at engine.rs:584 | true | last field; struct :524 |
| T4a | No production engine drives a run | false→amended | runtime.rs:671-686 `production_targets`; `Kit::read` :1442; `RUNNABLE_KINDS` [Local, Docker] |
| T4a | `Run::is_driven` at model/run.rs:374 | true | model/run.rs:374 |
| T4a | `prepare_stage` acts on driven runs only | true | engine/target.rs:236-239 |
| T4a | A driven run can be on a Local target | false→amended | `driver_of` model/target.rs:341-347; `attach_child_box` mem.rs:13587; Q-A |
| T4a | `run_to_rest` prepare call :5289 | stale-anchor→amended | engine.rs:5306-5308 |
| T4a | `pass_step` at :310 | stale-anchor→amended | engine/target.rs:341-343; seeds end :338; `targets.open` :297 |
| T4a | `prepare_refusal` at :399 | stale-anchor→amended | engine/target.rs:425 |
| T4a | `workspace_components` answers `NotFound` for an unknown workspace | true | store/component.rs:32-41 |
| T4a | `TargetKind::Local` exists | true | model/target.rs:26 |
| T3b, T4a | `ComponentOps` as a boxed-future dyn trait via `as_deref()` | true | probe /tmp/probe-t4 |
| T4a | Chat runs carry no workspace | true | mem.rs:3594-3599 |
| T4a | `EngineParts` literals are 12 | false→amended | 15: engine.rs:13429, :13806, :13902, :16853, :16959, :20398, :23788; conformance.rs:25081; docker_live:210, gix_isolator:105, run_branch:63, target_docker:112, target_run:78, target_steps:80; runtime.rs:1496 |
| T4a | `fake_parts_with` takes `components: None` | stale-anchor→amended | fn :13401 lends `orch.target_ops()` → `orch.component_ops()` |
| T4a | conformance literal at :23919 | stale-anchor→amended | conformance.rs:25081 |
| T4a | tests/it `targets` lines | true | gix_isolator.rs:126, run_branch.rs:84, target_run.rs:99 |
| T4a | `EngineParts` `Debug` at :590 | true | engine.rs:590 |
| T4a | engine.rs has `mod target;` | true | engine.rs:927 |
| T4a | `FakeOrchestrator::driven` seeds a Docker target | true | fake.rs:3666; `target_ops` :3643 |
| T4a, T4b | The fake driver's `SessionSpec.env` is readable | true | `spec_for` fake.rs:3788; engine.rs:31660-31664 |
| T4a | Cancel check shape | true | engine/target.rs:324-326 |
| T4a | htui-worker anchors (Shared :231, `with_targets` :1744, Kit :1253, `engine()` :1380) | stale-anchor→amended | Shared :243 (targets :259, `assemble` :1608/:1619); `with_targets` :1864; Kit :1337/:1368; `Kit::read` :1373/:1442; `engine` :1495-1519 |
| T4a | A `with_*_reaches_the_engine` test pattern exists | true | runtime.rs:6469 |
| T4a | `components_run::` is a unique filter | true | htui-orch tests/it/main.rs |
| T4a | runtime.rs already imports a `DockerCli` | true | runtime.rs:15 |
| T4a | A walk-top refusal on a resumed walk owes cleanup | true | `cleanup_walk` engine.rs:10482, `cancel_unsettled` :5674 |
| T4a | No exhaustive `match` on `EngineError` | true | plan: `EngineError::ItemBlocked` only in constructors, doc links, `matches!`; `failure_text` engine.rs:12712 |
