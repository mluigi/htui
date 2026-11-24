# MOD-117 M3 · T5b: The runtime-served requests and the wiring · depends on: T4a, T5a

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

### T5b: The runtime-served requests and the wiring (depends on: T4a, T5a; parallel with T4b)

- **Files**:
  - `crates/htui/src/store_worker.rs` (edit: five `StoreRequest` variants after `SetComponentUse`; `name()` arms after
    `"set_component_use"`; four `StoreReply` variants after `ComponentsChanged`; the `try_serve` refused or-arm ending
    `| StoreRequest::UpdateComponentCatalogue` (no wildcard); the runtime-served or-arm in the loop; `spawn_hosted`
    builds one `Arc<ComponentHost>` when `!matches!(started.backend, Backend::Memory(_))` (as `run_worker::production_for`
    decides demo; signature unchanged), `ComponentHost::production(secrets.clone())`, for
    `runtime.with_components(Arc::clone(&host))` and `runs.with_components(Arc::new(LocalComponents::new(host)))`;
    `SharedToolHost::open_step` forwards; name pins in `name_arms_are_stable`)
  - `crates/htui/src/agent_worker.rs` (edit: field `components: Option<Arc<ComponentHost>>` after `catalogue_update`;
    `#[must_use] pub fn with_components(mut self, host: Arc<ComponentHost>) -> Self` after `with_secret_source`; five
    arms after the `UpdateComponentCatalogue` arm, each as `catalogue_update`: writer or
    `Err(StoreError::Unreachable(components_need_database()))`, `this_box` from `backend.box_info()`,
    `Background::reading(tokio::spawn(answering(…)))`, `Served::Deferred`; `RetireComponents` skips the writer check;
    `components: None` answers "start and stop are off under --demo")
  - `crates/htui/src/worker_cmd.rs` (edit: the headless `htui worker` `RunRuntime` gains
    `.with_components(Arc::new(LocalComponents::new(Arc::new(ComponentHost::production(Some(Arc::clone(&source)))))))`,
    sharing one `KeyringInfisical` `Arc` with `.with_secret_source`)
  - `crates/htui/src/testkit.rs` (edit: the `Harness::drive` runtime or-arm gains the five; `Harness::with_components(
    compose: FakeCompose)` sets the host on the runtime `with_agent_runtime` installed, or installs `AgentRuntime::new(…)`
    with it when none — never replaces a test's runtime; host = `ComponentHost::new(Arc::new(compose),
    Arc::new(MemoryVault::default()), None, Some(self.home().to_path_buf()))`)
  - `crates/htui/Cargo.toml` (edit: `testkit = ["htui-store/test-support", "htui-orch/test-support"]`)
- **Signatures**: `StoreRequest::{ComponentStatus(WorkspaceId), StartComponent { component: ComponentId, project:
  Option<ProjectId> }, StopComponent { component: ComponentId, project: Option<ProjectId> },
  RetireComponents(Retire), SyncComponentSecrets(ComponentSync)}`; `StoreReply::{ComponentStatus(Box<StatusRead>),
  ComponentToggled(Box<Toggled>), ComponentsRetired(Box<RetireReport>),
  ComponentSecretsSynced(Box<SecretsSyncReport>)}`; names = `component_host::REQUEST_NAMES` (never added to
  `components::REQUEST_NAMES`, which `testkit::is_component` and `components::serve_with` route on). `impl ToolHost for
  SharedToolHost { fn open_step(…) { self.inner.open_step(scope, shell, env) } }`.
- **Tests first**: `agent_worker.rs`: `component_requests_are_deferred_off_the_loop`;
  `offline_start_is_unreachable_before_docker` (mirrors `components.rs`'s
  `offline_every_request_is_unreachable_before_any_disk_step`); `retire_is_served_offline`;
  `a_runtime_without_a_host_says_start_and_stop_are_off`. `store_worker.rs`: the five names;
  `shared_tool_host_forwards_open_step`; `spawn_hosted_installs_no_host_on_a_memory_backend`. `worker_cmd.rs`:
  `the_headless_runtime_carries_components`. `testkit.rs`: `with_components_keeps_an_installed_runtime`.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- store_worker:: agent_worker:: worker_cmd:: testkit::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it)'
  cargo clippy -p htui --all-targets --all-features -- -D warnings && cargo clippy -p htui -- -D warnings && cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T5b.

## Verified claims (T5b rows)

| task | claim | verdict | evidence |
|---|---|---|---|
| T4b, T5b | `command_run`/`command_start` go through `Session.shell`, set via `open_placed` | true | command.rs:400; command_async.rs:352; `open_tools` :11927-11985; FakeToolHost fake.rs:2456-2467; SharedToolHost store_worker.rs:4186-4192 |
| T5a, T5b | M2 component requests are served off the loop | false→amended | store_worker.rs:3470-3474 inline |
| T5b | `StoreRequest` variants beside :538 | stale-anchor→amended | M2 block :546-582 |
| T5b | `name()` arms beside :1831 | stale-anchor→amended | :1820; M2 arms :1877-1882 |
| T5b | Four boxed `StoreReply` variants | true | `StoreReply` :2070 `Debug, Clone`; :2494, :2505 |
| T5b | Refused or-arm at :3288 | stale-anchor→amended | :3330-3356; no wildcard |
| T5b | Runtime-served or-arm at :4585-4598 | stale-anchor→amended | :4670-4703 |
| T5b | `spawn_hosted` at :4051 with a demo flag | stale-anchor→amended | :4125, no flag; `production_for` run_worker.rs:52 |
| T5b | `secret_source` at lib.rs:397 | stale-anchor→amended | lib.rs:404 |
| T5b | The host is wired only through `spawn_hosted` | false→amended | worker_cmd.rs:148-152 |
| T5b | `AgentRuntime` field beside :645 | stale-anchor→amended | :644 secrets, :650 `catalogue_update` |
| T5b | `with_secret_source` at :834 | true | agent_worker.rs:834 |
| T5b | Serve arms beside :1644 | true | :1645; `other =>` fallback |
| T5b | `catalogue_update` pattern at :2620 | stale-anchor→amended | agent_worker.rs:2629 |
| T5b | Offline answers `Unreachable` | true | `failed()` :6575; error.rs:42 |
| T5b | Harness runtime arm :340-375 | stale-anchor→amended | `drive` :345; or-arm :360-387; refusal :406 |
| T5a, T5b | Harness has a throwaway home | true | testkit.rs:110, :188; `is_component` :44 |
| T5b | `Harness::with_components` installs an `AgentRuntime` | false→amended | `with_agent_runtime` :197 exists; never replace |
| T5b | `testkit` gains `htui-orch/test-support` only if needed | false→amended | certain; htui/Cargo.toml:26; dev-dep :108 |
| T5a, T5b | New request and type names are free | true | git grep; `SyncReport` taken (htui_store::vector_sync) → `SecretsSyncReport` |
| T5b | Runtime tasks never block the loop | true | store_worker.rs:4659-4669; components.rs:350 |
| T5b, T6 | M3 names can join `components::REQUEST_NAMES` | false→amended | components.rs:45 gates `serve_with` :337, `is_component` testkit.rs:44 |
