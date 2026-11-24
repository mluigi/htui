# MOD-117 M3 · T3a: The step env on `RunSecrets`, verify and the tool host · depends on: —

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

### T3a: The step env on `RunSecrets`, verify and the tool host (depends on: —; parallel with T1a, T1b)

- **Files**:
  - `crates/htui-orch/src/secrets.rs` (edit: `ComponentLayer`, `StepEnv`, `bind_components`, `components_bound`,
    `component_env`, the layered `Scrubber`, `Debug` gains `component_keys: n`)
  - `crates/htui-orch/src/verify.rs` (edit: `VerifyRequest.env: StepEnv`; `ShellVerifier::spawn_and_wait` applies it
    before its `HTUI_OWN_ENV` loop; `run_shell_in`, `run_shell_with` delegating with an empty map; `env:
    StepEnv::default()` in the seven test literals)
  - `crates/htui-orch/src/target/verify.rs` (edit: `ChannelVerifier`'s doc: it ignores `env`, D8)
  - `crates/htui-orch/src/tools.rs` (edit: `ToolHost::open_step` default method)
  - `crates/htui-orch/src/engine.rs` (edit: one line, `env: StepEnv::default()` in `Engine::verify`'s `VerifyRequest`
    literal; T4b fills it)
  - `crates/htui-orch/tests/it/target_isolate.rs` (edit: `env: StepEnv::default()` in fn `request` and the
    `.run(VerifyRequest {` below it)
- **Signatures**:
  ```rust
  // htui_orch::secrets
  pub struct ComponentLayer { pub vars: BTreeMap<String, String>, pub secrets: ResolvedSecrets }   // Debug: names
  #[derive(Clone, Default)] pub struct StepEnv { env: Arc<BTreeMap<String, String>>, mask: Option<Arc<MinimalScrubber>> }
  impl StepEnv { pub fn as_map(&self) -> &BTreeMap<String, String>; pub fn mask(&self) -> Option<&Arc<MinimalScrubber>>;
      pub fn is_empty(&self) -> bool; pub fn layered(&self, base: Arc<dyn Scrubber>) -> Arc<dyn Scrubber>; }
      // PartialEq/Eq on env; Debug prints names only
  impl RunSecrets {
      pub fn bind_components(&self, project: ProjectId, layer: ComponentLayer) -> Result<(), SecretError>;
      pub fn components_bound(&self) -> bool;
      pub fn component_env(&self) -> StepEnv;   // vars, then the passwords over them (D8)
  }
  // htui_orch::verify
  pub struct VerifyRequest { /* … */ /// D8: the run's step env, applied beneath the HTUI_OWN_ENV strip.
      pub env: StepEnv }
  pub async fn run_shell_in(command: &str, cwd: &Path, env: &BTreeMap<String, String>, budget: Duration,
      stop: impl Future<Output = ()> + Send, sink: &(dyn Fn(&[u8]) + Send + Sync)) -> ShellRun;
  // htui_orch::tools::ToolHost
  fn open_step(&self, scope: ToolScope, shell: Option<Arc<dyn CommandShell>>, env: StepEnv)
      -> Result<ToolLease, ToolHostError> { let _ = env; self.open_placed(scope, shell) }
  ```
  `bind_components` (D8): its own `tokio::sync::OnceCell` beside `slot`; the mask is built at bind with
  `MinimalScrubber::from_resolved` over `layer.secrets`; a project other than the slot's or an earlier layer's →
  `Config(FOREIGN_PROJECT)`; a second bind for the same project is ignored. `RunSecrets`'s `Scrubber`: the active
  scrubber, then the mask; `hold_back` the larger. `env_for` is not edited (R-SEC-2). `run_shell_in` applies `env`
  before the `HTUI_OWN_ENV` strip.
- **Tests first**:
  - Unit (`secrets.rs`): `component_env_layers_passwords_over_vars`; `env_for_ignores_the_layer`;
    `the_scrubber_masks_a_component_password_and_not_a_url`; `a_layer_for_another_project_is_refused`;
    `a_layer_for_a_project_other_than_the_resolved_one_is_refused`; `a_second_bind_keeps_the_first`;
    `step_env_debug_prints_names_only`; `layered_masks_base_and_layer`.
  - Unit (`verify.rs` `shell_tests`, unix): `run_shell_in_layers_env_under_the_own_strip` (`A=1` and
    `HTUI_QDRANT_API_KEY=x` given: the shell prints `A=1`, not the key); `shell_verifier_sees_the_component_env`
    (`printenv A`). `tools.rs`: `open_step_defaults_to_open_placed`.
- **Check**:
  ```bash
  cargo test -p htui-orch --all-features --lib -- secrets:: verify:: tools::
  cargo test -p htui-orch --all-features --test it -- target_isolate::
  cargo clippy -p htui-orch --all-targets --all-features -- -D warnings && cargo clippy -p htui-orch -- -D warnings && cargo fmt -p htui-orch --check
  bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T3a.

## Verified claims (T3a rows)

| task | claim | verdict | evidence |
|---|---|---|---|
| T3a | `RunSecrets` with `env_for` in htui-orch secrets.rs | true | secrets.rs:25, :129 |
| T3a, T3b | `HTUI_OWN_ENV` in htui-core; verify.rs strips it | true | secret.rs:467; verify.rs:590-591, :389-390 |
| T3a | Anchors `run_shell_with` :568, `spawn_supervised` :744, `GroupGuard` :692 | stale-anchor→amended | :572, :1032, :980 |
| T1b, T3a, T5a | `ResolvedSecrets`: map, `Debug` keys only, zeroized, not Clone/Serialize | true | secret.rs:206-247 |
| T3a | `RunSecrets`: `OnceCell`, `active()`, `Scrubber` impl | true | secrets.rs:25-32, :146, :164-174 |
| T3a, T4b | `env_for` is the R-SEC-2 env, unedited | true | secrets.rs:128-140 |
| T3a | `FOREIGN_PROJECT` sentence | true | secrets.rs:14 |
| T3a | `MinimalScrubber::from_resolved` | true | scrub.rs:264; `MIN_MASKED_LEN` 6 |
| T3a | Component vars hold no password | true | component_kind.rs:871-900; compose.rs test :1019 |
| T3a | A once-only bind on `&self` keeps `RunSecrets` `Send + Sync` | true | probe /tmp/probe-t3 |
| T3a, T4b | Chats, verify, `command_run` get no layer (old OQ6) | false→amended | Q-B: every run step, vars + masked passwords |
| T3a | Verify env is the process env; no per-request env | true | verify.rs:364-392; `VerifyRequest` :144 |
| T3a, T4b | Shells chosen by `Runner` from `session.shell` | true | htui-mcp tools/command.rs:400, :519-523; command_async.rs:372; engine `open_tools` :11976-11982; chats `.open` agent_worker.rs:3158 |
| T3a | `VerifyRequest` literals: 10 | true | engine.rs:7524; verify.rs:1303, :1817, :1831, :1936, :1980, :2002, :2049; target_isolate.rs:926, :954 |
| T3a | `ToolHost` requires `open`, `open_placed`, `close` | true | plan: tools.rs:607-648 |
