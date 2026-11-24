# Plan: MOD-117 M3 — Start, stop and runs

**Item**: MOD-117 — Workspace components: catalogue, compose, start and stop
**Source PRD**: `.claude/prds/mod-117-workspace-components.prd.md`
**Selected Milestone**: 3 — Start, stop and runs
**Routing**: routed as PRD by `/handoff-run` (C2, C4); PRD gate answered (Q1-Q4, 2026-11-19). Sandbox run `hr/MOD-117`.
M2, MOD-44 (container targets), MOD-118 and MOD-132 are merged; every M2 citation was re-checked against the tree at
`dbc5db79` by six read-only checkers (`.claude/plans/mod-117-m3-factcheck.md`) and the code-architect
(`.claude/plans/mod-117-m3-architect.md`, C2 fired). Anchors are symbol names; a line, where given, is HEAD's.
**Requirements**: `R-ENT-17` (start and stop one component), `R-SEC-1`/`R-SEC-2`/`R-SEC-4` (provider writes, the
secret layer, no plaintext fallback), `R-SEC-5` (each project's env in Infisical when bound), `R-ORCH-15` (a run's
components up where it runs), `R-STO-1` (passwords in the OS keyring), `R-TUI-10` (every key bound).
**Complexity**: Large (a compose seam over MOD-44's docker CLI; a run-time component step in the engine; the step env
in sessions, verify and shells; Infisical writes; keyring slots; five runtime-served requests; one key)
**Status**: implemented (2026-11-24; lane T1a-T6 `7467a471`..`5d89ddb6`, review `7f1eb7d5` with R-D1/R-D2, fix
round `cd8905ed`..`d8405e16`; write-up `docs/decisions/mod/mod-117.md`). Fact-checked 2026-11-24; maintainer answers
Q-A/Q-B/Q-C folded

**Maintainer answers (binding).** 2026-11-19: run env precedence component vars < component passwords < R-SEC-2's
resolved map < Toolbox presets (OQ3). 2026-11-24:
- **Q-A (OQ5) — refuse, no local branch.** Ordinary (non-driven) runs start their project's components at the top of
  each walk. A **driven** run (docker/ssh kinds: `driver_of` gives `Local`/`Enrolled` no driver) whose project has
  instances is refused in `prepare_stage` right after the binding read and **before `targets.open`**, through
  `prepare_refusal`, with `components_not_on_target(kind)`. No Local-driven prepare-stage start, no
  `driven_with_kind(Local)` fixture. Container reach for driven runs is a follow-up (Notes for later).
- **Q-B (OQ6) — vars + masked passwords.** Agent sessions, verify commands and `command_run`/`command_start` shells of
  a run get the layer (connection vars plus the password `project_var`s), passwords masked in every output;
  `command_run`'s scrubber gains the run's mask (`StepEnv`, `ToolHost::open_step`, `run_shell_in`,
  `VerifyRequest.env`; `env_for` untouched).
- **Q-C — a promoted step's chat stays out in M3** (Notes for later).

## Summary

M3 makes components run. A **compose seam** in `htui-orch` (`ComposeCli`, real `SystemCompose` over MOD-44's
`htui_agent::docker::cli::DockerCli` and its new `run_in`, `FakeCompose`) runs `docker compose -p htui-<id8> -f
<.htui/docker-compose.yml> up -d --wait | stop | ps --format json` and label-filtered `docker rm -f`, passwords passed
only as environment variables. A **component host** in `htui` ensures each instance's password (generated once; kept
in Infisical for a bound project's own instance, else in the OS keyring), starts and stops one instance for `Space`,
reads status for the components table, removes containers by label after a remove, a use change or a delete, and
writes each bound project's env and password copy to Infisical through a new `SecretProvider::write_values`. **Runs**:
an ordinary (non-driven) run brings its project's instances up at the top of every walk (and before an accept's
verify); a driven run whose project has instances is refused in its prepare stage before its target is opened, with a
sentence naming the target kind. Every step of a run gets the component layer (vars and passwords): agent sessions
beneath R-SEC-2's map, verify commands, and `command_run`/`command_start` shells; the passwords are masked by the
walk's scrubber and by the tool session's scrubber. Chats get nothing.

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

## Patterns to Mirror

| Category | Source | Pattern |
|---|---|---|
| Runtime-served background request | `AgentRuntime::catalogue_update` (`agent_worker.rs:2629`); serve arm `:1645`; loop or-arm `store_worker.rs:4670-4703`; refused or-arm `:3330-3356`; Harness `testkit.rs:360-406` | writer or `Unreachable` first; `Background::reading(tokio::spawn(answering(…)))`; `Served::Deferred`; one `Frames` answer |
| Engine seam on `EngineParts` | `TargetOps` (`target/ops.rs`, `OpsFuture`), `EngineParts.targets`, `RunRuntime::with_targets`, `Kit.targets`/`Kit::read`/`Kit::engine`, test `with_tool_host_reaches_the_engine`, `FakeOrchestrator::target_ops` | `Option<&dyn …>`; a refusal sentence when absent |
| Prepare refusal | `engine/target.rs` `prepare_stage`, `prepare_refusal` | `interrupt_step` + `end_run(Failed)` + `release_run_host` |
| Docker CLI on this box | `htui_agent::docker::cli::{DockerCli, classify}` (`locate`, `run_spec`), `htui_agent::docker::{no_docker_cli, docker_unreachable}`, `htui_orch::target::docker::DockerProgram` | locate once, strip `HTUI_OWN_ENV`, sentences shared; never reuse the names `DockerCli`/`FakeDocker` |
| Supervised shell | `verify.rs` `run_shell_with`, `ShellVerifier::spawn_and_wait`, `CommandShell`/`PlacedShell` | env strip, group kill |
| Fake executable in tests | `tests/rust/write_executable.rs` (`#![cfg(unix)]`), `#[path]` in `htui-orch/tests/it/main.rs:20-21` | never `fs::write` + `chmod` |
| Infisical stub server | `htui-secrets/tests/it/support/mod.rs` (`Stub::start`, `on`, `requests`, `count`, `base`, `Request::query`/`json`) | last reply sticky, unscripted → 418 |
| Keyring fake | `htui-store/src/secret.rs` `FakeSlots`, `Slot::open`; `testkit::{mock_keyring, mock_keyring_broken, refuse_fake_store}` | process-wide fake under the `KEYRING` lock |
| Secret seam + fake | `htui-core/src/secret.rs` trait, `fake::FakeSecretProvider` (`:651-747`) | boxed futures, no value in `Debug` |
| Walk secrets object | `htui-orch/src/secrets.rs` `RunSecrets` (`OnceCell`, `active()`, `Scrubber` impl) | one object for env and mask |
| Key path | M2 T5 brief; MOD-118's `WORKSPACES_COMPONENTS_WITHOUT_SUBTABS` | act, row, `ALL`, `position()`, `len()` pin, stacks, print pins, keys doc |

## Tasks

Order: **(T1a ∥ T1b ∥ T3a) → (T2a ∥ T2b ∥ T3b) → (T4a ∥ T5a) → (T4b ∥ T5b) → T6.** Dependencies: T1a, T1b, T3a and
T2b need nothing new; T2a needs T1b; T3b needs T1a and T3a; T4a needs T1a, T3a, T3b; T5a needs T1a, T1b, T2b, T3a,
T3b; T4b needs T3a and T4a; T5b needs T4a and T5a; T6 needs T2a, T4b and T5b. (T1, T2 and T3 were split so no brief passes
~300 lines.) Each parallel group is file-disjoint:
- **T1a ∩ T1b ∩ T3a = ∅.** T1a: `htui-core/Cargo.toml`, `htui-core/src/{instance,lib,compose}.rs`, `htui-core/src/
  store/worker.rs`, the compose golden, `htui-core/tests/it/component_store.rs`, `htui-store/src/worker.rs`. T1b:
  `htui-core/src/secret.rs`, `htui-secrets/tests/it/{infisical,infisical_live}.rs`. T3a: `htui-orch/src/{secrets,
  verify,tools,engine}.rs`, `htui-orch/src/target/verify.rs`, `htui-orch/tests/it/target_isolate.rs`.
- **T2a ∩ T2b ∩ T3b = ∅** (the old T2 ∥ T3). T2a: `htui-secrets/src/{infisical,wire}.rs`, `htui-secrets/tests/it/
  {infisical_write,main,infisical,support/mod}.rs`, `docs/htui-secrets.md`. T2b: `htui-store/src/{secret,testkit}.rs`,
  `htui-store/tests/it/{component_passwords,main}.rs`. T3b: `htui-agent/src/docker/cli.rs`, `htui-orch/Cargo.toml`,
  `Cargo.lock`, `htui-orch/src/{components,lib,fake}.rs`, `htui-orch/tests/it/{compose_cli,main}.rs`. Only T3b moves
  `Cargo.lock`; each `tests/it/main.rs` is its own crate's.
- **T4a ∩ T5a = ∅.** T4a: `htui-orch/src/{engine,command,conformance,fake}.rs`, `engine/{components,target}.rs`,
  eight `htui-orch/tests/it` files, `htui-worker/src/runtime.rs`. T5a: `htui/src/{component_host,lib,components}.rs`.
- **T4b ∩ T5b = ∅.** T4b: `htui-orch/src/{engine,fake}.rs`, `htui-orch/tests/it/components_run.rs`, `htui-mcp/src/
  {host.rs,tools/command.rs,tools/command_async.rs}`, `htui-mcp/tests/it/tools_command.rs`. T5b: `htui/src/
  {store_worker,agent_worker,testkit,worker_cmd}.rs`, `htui/Cargo.toml`.
Serial reuse of a file across groups (T1b → T2a on `htui-secrets/tests/it/infisical.rs`; T3a → T4a → T4b on
`engine.rs`; T3b → T4a → T4b on `fake.rs`) follows the order. Parallel lanes run in separate worktrees and rebase at
the join; a lane re-runs its check on the joined tree. Every task keeps `cargo check --workspace --all-targets
--all-features` green, runs featureless clippy on its crates, greps logs for `SIGABRT`, never writes the extensibility
test's forbidden agent name, never touches the real home or keyring, and commits as it goes.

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

### T1b: The secret write seam (foundation; depends on: —; parallel with T1a, T3a)

- **Files**:
  - `crates/htui-core/src/secret.rs` (edit: `write_values` default method, `WriteReport`, `PROVIDER_READ_ONLY`;
    `SecretError::WriteDenied { detail: String }` with its arms in the test fns `variant`, `every_variant` (16 → 17,
    both asserts), `every_secret_error_variant_is_covered` (free-text arm) and a line in
    `secret_error_display_is_exact`; `fake::FakeSecretProvider::storing()`)
  - `crates/htui-secrets/tests/it/infisical.rs`, `crates/htui-secrets/tests/it/infisical_live.rs` (edit: one
    `SecretError::WriteDenied { .. } => "WriteDenied"` arm in each exhaustive `fn variant`)
- **Signatures** (`htui_core::secret`):
  ```rust
  pub const PROVIDER_READ_ONLY: &str = "this secret provider cannot write values";
  #[derive(Debug, Clone, Default, PartialEq, Eq)] pub struct WriteReport { pub created: Vec<String>,
      pub updated: Vec<String>, pub unchanged: Vec<String> }        // names only
  // SecretError gains:
  #[error("the machine identity may not write these secrets: {detail}")] WriteDenied { detail: String },
  // in `SecretProvider`:
  fn write_values<'a>(&'a self, _scope: &'a SecretScope, _values: &'a ResolvedSecrets)
      -> SecretFuture<'a, WriteReport> { Box::pin(async { Err(SecretError::Config(PROVIDER_READ_ONLY.to_owned())) }) }
  // fake: FakeSecretProvider::storing() -> Self — resolve(scope) and list_keys(scope) answer what write_values
  //   stored at (project_id, environment, path) (list_keys peeks the script today); an unwritten path answers
  //   PathNotFound; resolves()/scopes() still count; Debug prints no value.
  //   fn written(&self, scope: &SecretScope) -> BTreeMap<String, String>;  fn failing_writes(self, SecretError) -> Self
  ```
  `PermissionDenied`'s read sentence and its pins (`secret.rs` unit, `docs/htui-secrets.md`) do not move. The
  `htui-orch/src/status.rs` list of causes is not exhaustive and does not move.
- **Tests first** (`secret.rs` `tests`): `a_provider_without_writes_refuses_read_only`;
  `the_storing_fake_reads_back_its_writes` (resolve and list_keys); `the_fake_reports_created_updated_unchanged`;
  `write_denied_names_the_write_and_no_value`; the moved variant tests.
- **Check**:
  ```bash
  cargo test -p htui-core --all-features --lib -- secret::
  cargo test -p htui-secrets --all-features --test it -- infisical::
  cargo clippy -p htui-core -p htui-secrets --all-targets --all-features -- -D warnings && cargo clippy -p htui-core -p htui-secrets -- -D warnings
  cargo fmt -p htui-core -p htui-secrets --check && bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T1b.

### T2a: Infisical writes (depends on: T1b; parallel with T2b, T3b)

- **Files**:
  - `crates/htui-secrets/src/infisical.rs` (edit: `write_values` in `impl SecretProvider for InfisicalProvider`;
    `write_inner`, `own_values`, `own_list_url` beside `list_url`, `ensure_folders`, `put_secret`, `map_write_status`
    beside `map_list_status`; private consts `FOLDERS_PATH`, `SECRET_WRITE_PATH` beside `SECRETS_PATH`)
  - `crates/htui-secrets/src/wire.rs` (edit: `FolderRequest<'a>`, `SecretWrite<'a>`, borrowed fields, no `Debug`; a
    camelCase serialisation unit test)
  - `crates/htui-secrets/tests/it/support/mod.rs` (edit: `identity`, `login_ok`, `error`, `fastify_404`, `provider`,
    `scope` and the `LOGIN`/`SECRETS` consts move here from `tests/it/infisical.rs`), `tests/it/infisical.rs` (edit:
    import them; *decision: move, not duplicate*)
  - `crates/htui-secrets/tests/it/infisical_write.rs` (create), `tests/it/main.rs` (edit: `mod infisical_write;`)
  - `docs/htui-secrets.md` (edit: §setup — a bound project with components needs an identity whose role may create
    folders and create/edit secrets in that environment, not only the viewer role; the two write endpoints; a
    `WriteDenied` row beside `PermissionDenied`'s in the error table)
- **Signatures**:
  ```rust
  // htui_secrets::wire (pub(crate), Serialize, camelCase, no Debug)
  struct FolderRequest<'a> { project_id: &'a str, workspace_id: &'a str, environment: &'a str, name: &'a str, path: &'a str }
  struct SecretWrite<'a> { project_id: &'a str, environment: &'a str, secret_path: &'a str, secret_value: &'a str,
      #[serde(rename = "type")] kind: &'a str }   // "shared"
  // htui_secrets::infisical (private)
  const FOLDERS_PATH: &str = "/api/v1/folders";
  const SECRET_WRITE_PATH: &str = "/api/v4/secrets/{secretName}";   // the endpoint errors name
  async fn write_inner(&self, scope: &SecretScope, values: &ResolvedSecrets) -> Result<WriteReport, SecretError>;
  fn own_list_url(&self, scope: &SecretScope) -> Result<Url, SecretError>;
  async fn own_values(&self, scope: &SecretScope, token: &str)
      -> Result<Option<Option<BTreeMap<String, Zeroizing<String>>>>, SecretError>;  // outer None: token refused;
                                                                                   // inner None: folder missing
  async fn ensure_folders(&self, scope: &SecretScope, token: &str) -> Result<Option<()>, SecretError>;
  async fn put_secret(&self, scope: &SecretScope, key: &str, value: &str, create: bool, token: &str)
      -> Result<Option<()>, SecretError>;
  fn map_write_status(endpoint: &'static str, status: StatusCode, body: &[u8], key: Option<&str>, scope: &SecretScope,
      retry_after_secs: Option<u64>) -> Option<SecretError>;   // None: token refused (401, 403 TokenError)
  ```
  D6's algorithm; a value is never in an error, a log line or a `Debug`. The per-key URL: `endpoint_url(SECRETS_PATH)`
  then `path_segments_mut().push(key)`. Folder 400 whose cleaned message holds `already exists` (case-insensitive) is
  success. Secret POST/PATCH: 403 → `WriteDenied { detail: "writing `KEY` to <env> <path> was refused (403
  <error name>)" }`; 404 Fastify → `UnsupportedServer { endpoint: SECRET_WRITE_PATH }`; 429 → `RateLimited`; else
  `Protocol { endpoint, detail: status + error name + key }` — never the server message. Folder endpoint: as
  `map_list_status`, with `WriteDenied` for 403.
- **Tests first**:
  - `infisical_write.rs` (the `Stub`, shared helpers): `a_new_folder_is_created_segment_by_segment_then_values_posted`
    (list 404 `SecretPathNotFound`, `POST /api/v1/folders` twice with `path` `/` then `/platform`, then two `POST
    /api/v4/secrets/<key>`; bodies checked); `an_existing_folder_answer_is_success`;
    `equal_values_are_skipped_and_changed_ones_patched` (report names); `the_list_reads_own_values_without_imports`
    (`includeImports=false`, `include_imports=false`, `expandSecretReferences=false` through `Request::query`);
    `a_hidden_existing_value_is_permission_denied`; `a_refused_token_logs_in_once_and_retries_the_write`;
    `a_403_is_write_denied_without_the_value`; `a_429_is_rate_limited`; `an_old_server_is_unsupported`;
    `a_write_error_never_quotes_the_server_message` (a 400 whose `message` echoes the value);
    `no_value_appears_in_any_error_or_debug`; `the_login_latch_also_guards_writes` (no write request sent).
  - `wire.rs` unit: `secret_write_serialises_camel_case_with_type_shared`.
- **Check**:
  ```bash
  cargo test -p htui-secrets --all-features --test it -- infisical_write:: infisical::
  cargo test -p htui-secrets --all-features --lib
  cargo clippy -p htui-secrets --all-targets --all-features -- -D warnings && cargo clippy -p htui-secrets -- -D warnings && cargo fmt -p htui-secrets --check
  bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T2a.

### T2b: Keyring component passwords (depends on: —; parallel with T2a, T3b)

- **Files**:
  - `crates/htui-store/src/secret.rs` (edit: `COMPONENT_PASSWORD_PREFIX`, `component_password_user`,
    `get_component_password`, `set_component_password` over `Slot::open(SERVICE, &user)` (blank → `None`, other
    errors `Err`); their own fake branches keyed by `component_password_user` (`read_slot`/`write_slot` stay
    Infisical-only); `FakeSlots.component_passwords: BTreeMap<String, String>`; `FakeSlots.refuse_store:
    Option<String>`, honoured by the Infisical and component-password slots; the module doc and the `refuse_store` doc
    say so)
  - `crates/htui-store/src/testkit.rs` (edit: `fake_component_passwords()`, panicking outside a guard and under a broken
    one as `fake_qdrant_dsn`; `refuse_fake_store(user: &str)`: every caller passes a const, so source-compatible)
  - `crates/htui-store/tests/it/component_passwords.rs` (create), `tests/it/main.rs` (edit: `mod`)
- **Signatures**:
  ```rust
  // htui_store::secret (blocking; callers use spawn_blocking)
  pub const COMPONENT_PASSWORD_PREFIX: &str = "component-password";
  pub fn component_password_user(workspace: WorkspaceId, service: &str) -> String; // "component-password/<uuid>/<service>"
  pub fn get_component_password(workspace: WorkspaceId, service: &str) -> Result<Option<Zeroizing<String>>>;
  pub fn set_component_password(workspace: WorkspaceId, service: &str, password: &str) -> Result<()>;
  // htui_store::testkit
  pub fn fake_component_passwords() -> BTreeMap<String, String>;
  pub fn refuse_fake_store(user: &str);
  ```
  `Fake::Broken` answers `Err` for the component slots too. Never touches the real keyring in a test.
- **Tests first**: `component_passwords.rs` (`mock_keyring()` first statement; `mock_keyring_broken()`):
  `a_component_password_round_trips`; `two_services_and_workspaces_are_separate_entries`;
  `an_empty_entry_reads_none`; `a_broken_keyring_is_an_error_not_none`; `refuse_store_fails_the_write`.
- **Check**:
  ```bash
  cargo test -p htui-store --all-features --test it component_passwords::
  cargo test -p htui-store --all-features --lib -- secret:: testkit::
  cargo test -p htui --all-features --test it secrets_settings::
  cargo clippy -p htui-store --all-targets --all-features -- -D warnings && cargo clippy -p htui-store -- -D warnings && cargo fmt -p htui-store --check
  bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T2b.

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

### T3b: The compose seam and `ComponentOps` (depends on: T1a, T3a; parallel with T2a, T2b)

- **Files**:
  - `crates/htui-agent/src/docker/cli.rs` (edit: `DockerCli::run_in` over a private `command_in` builder; units)
  - `crates/htui-orch/Cargo.toml` (edit: `zeroize = { workspace = true }`, comment: D3's password env), `Cargo.lock`
  - `crates/htui-orch/src/components.rs` (create), `crates/htui-orch/src/lib.rs` (edit: `pub mod components;`)
  - `crates/htui-orch/src/fake.rs` (edit: `FakeCompose`, `FakeComponentOps`)
  - `crates/htui-orch/tests/it/compose_cli.rs` (create, `#![cfg(unix)]`), `tests/it/main.rs` (edit: `mod compose_cli;`)
- **Signatures**:
  ```rust
  // htui_agent::docker::cli
  impl DockerCli {
      pub async fn run_in(&self, verb: &'static str, args: &[String], cwd: &Path,
          env: &[(String, Zeroizing<String>)], strip: &[String], timeout: Duration)
          -> Result<ExecOutput, ChannelError>;   // run_spec's supervised spawn and output tail; + current_dir, envs,
                                                 // then HTUI_OWN_ENV and `strip` removed
  }
  // htui_orch::components
  pub struct ComposeCall { pub verb: &'static str, pub args: Vec<String>, pub cwd: PathBuf,
      pub env: Vec<(String, Zeroizing<String>)>, pub timeout: Duration }   // hand-written Debug: args, env NAMES
  #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
  pub enum ComposeError { NoDocker(String), NoCompose, Unreachable(String), TimedOut(String), Spawn(String),
      Failed { verb: &'static str, code: Option<i32>, detail: String } }   // D3
  pub trait ComposeCli: Send + Sync + fmt::Debug {
      fn run<'a>(&'a self, call: &'a ComposeCall) -> OpsFuture<'a, Result<ExecOutput, ComposeError>>; }
  pub struct SystemCompose { cli: OnceCell<Option<DockerCli>> }   // located lazily with DockerCli::locate
  impl SystemCompose { pub fn detect() -> Self; pub fn at(cli: DockerCli) -> Self; }   // `at`: tests, no PATH edits
  pub struct ComposeTarget { pub project: String, pub file: Option<PathBuf>, pub dir: PathBuf }   // D3
  pub async fn compose_up(cli: &dyn ComposeCli, target: &ComposeTarget, services: &[String],
      env: &[(String, Zeroizing<String>)]) -> Result<(), ComposeError>;
  pub async fn compose_stop(cli: &dyn ComposeCli, target: &ComposeTarget, services: &[String]) -> Result<(), ComposeError>;
  pub async fn compose_ps(cli: &dyn ComposeCli, target: &ComposeTarget) -> Result<Vec<PsRow>, ComposeError>;
  pub async fn remove_labelled(cli: &dyn ComposeCli, filters: &[(&str, String)]) -> Result<Vec<String>, ComposeError>;
  pub fn compose_strip() -> Vec<String>;   // process env names starting COMPOSE_
  pub const UP_TIMEOUT: Duration; pub const STOP_TIMEOUT: Duration; pub const PS_TIMEOUT: Duration;
  pub const WAIT_TIMEOUT_SECS: u32 = 120;
  pub struct ComponentsUp { pub layer: crate::secrets::ComponentLayer, pub started: Vec<String> }
  pub struct BringUp<'a> { pub run: RunId, pub project: &'a Project, pub set: &'a WorkspaceComponents,
      pub instances: &'a [Instance], pub members: &'a [Project], pub folder_row: Option<&'a WorkspaceBoxPath> }
  pub trait ComponentOps: Send + Sync + fmt::Debug {
      fn bring_up<'a>(&'a self, req: &'a BringUp<'a>) -> OpsFuture<'a, Result<ComponentsUp, String>>; }
  // sentences (one fn each): components_failed(reason), components_need_database(),
  // components_not_on_target(kind: TargetKind), no_component_ops(), port_in_use(port, label),
  // did_not_come_up(label, state), not_used_by(project, component); NoDocker/Unreachable reuse htui_agent's words
  // htui_orch::fake (crate `test-support`)
  pub struct FakeCompose;        // scripted per verb ("up", "stop", "ps", "ps-labels", "rm"); records every call;
                                 // calls(), env_of(i, name), answer(verb, Result<ExecOutput, ComposeError>), missing()
  pub struct FakeComponentOps;   // scripts Result<(BTreeMap vars, BTreeMap secrets), String>, builds a fresh
                                 // ComponentsUp per call (ResolvedSecrets is not Clone); records (run, project, services)
  ```
  `SystemCompose::run`: a `NoDocker` when `locate` found nothing; else `run_in` with `compose_strip()`, mapped per D3.
  Check that `run_in`'s output tail holds a `ps --all --format json` of a workspace (a few KiB per service); if the tail
  is smaller, `run_in` takes the stdout mode as a parameter. Unit tests of `components.rs` that use the fakes sit in a
  `#[cfg(all(test, feature = "test-support"))]` module, as `engine.rs`'s fake-using tests do.
- **Tests first**:
  - `htui-agent` units (`docker/cli.rs`, over `command_in`'s `tokio::process::Command`: `get_args`, `get_envs`,
    `get_current_dir`; no process env is set): `run_in_sets_cwd_and_env_and_strips_compose_vars`;
    `run_in_never_passes_a_value_in_argv`; `run_in_strips_own_secret_variables` (`HTUI_QDRANT_API_KEY` removed).
  - Unit (`components.rs`): `up_args_name_project_file_wait_and_services`; `ps_without_a_file_omits_f`;
    `compose_strip_takes_every_compose_prefixed_name`; `call_debug_prints_no_value`;
    `stderr_compose_not_a_command_is_no_compose`; `a_down_daemon_is_unreachable`; `failed_detail_is_the_last_line_cut`;
    `remove_labelled_removes_only_what_ps_listed` (FakeCompose); `the_fake_records_env_names_and_values`;
    `fake_component_ops_answers_twice`.
  - `compose_cli.rs` (a fake `docker` written with `write_executable`, logging argv and the env names it saw,
    answering by verb; `SystemCompose::at(DockerCli::at(path))`): `a_missing_binary_is_no_docker`;
    `an_up_reaches_the_binary_with_its_args`; `the_password_is_in_the_env_never_the_argv`; `ps_stdout_parses_rows`;
    `a_slow_docker_is_killed_at_its_timeout` (1 s timeout, script sleeps 30 s, real time); `a_nonzero_exit_is_failed`;
    `a_down_daemon_is_unreachable`.
- **Check**:
  ```bash
  cargo test -p htui-agent --all-features --lib -- docker::cli::
  cargo test -p htui-orch --all-features --lib -- components::
  cargo test -p htui-orch --all-features --test it -- compose_cli::
  cargo clippy -p htui-agent -p htui-orch --all-targets --all-features -- -D warnings && cargo clippy -p htui-agent -p htui-orch -- -D warnings
  cargo fmt -p htui-agent -p htui-orch --check && bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T3b.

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

### T4b: The step env reaches sessions, verify and shells (depends on: T3a, T4a; parallel with T5b)

- **Files**:
  - `crates/htui-orch/src/engine.rs` (edit: in `drive_once`, the session merge just before `env_plan.apply(&mut env)`,
    after `plan_mcp`/`plan_env`; `env: self.parts.secrets.component_env()` in `Engine::verify`'s `VerifyRequest`;
    `open_tools` calls `host.open_step(scope, shell, self.parts.secrets.component_env())`)
  - `crates/htui-orch/src/fake.rs` (edit: `FakeVerifier` records each request's env names; `FakeToolHost` overrides
    `open_step`, recording the env names and whether a mask came; its `shells` pins do not move)
  - `crates/htui-orch/tests/it/components_run.rs` (edit: the cases below)
  - `crates/htui-mcp/src/host.rs` (edit: `McpHost::open_step` override; `Session.env: StepEnv`; the session scrubber
    `env.layered(Arc::clone(&config.scrubber))`; `open`/`open_placed` keep `StepEnv::default()`)
  - `crates/htui-mcp/src/tools/command.rs`, `crates/htui-mcp/src/tools/command_async.rs` (edit: `Runner` carries the
    session's env; a shell-less command runs through `verify::run_shell_in(command, cwd, env.as_map(), …)`)
  - `crates/htui-mcp/tests/it/tools_command.rs` (edit: the cases below)
- **Signatures**:
  ```rust
  // drive_once, before env_plan.apply(&mut env):
  let mut layered = self.parts.secrets.component_env().as_map().clone();
  for name in env.keys().filter(|k| layered.contains_key(*k)) { /* warn once, by name */ }
  layered.extend(env); env = layered;
  // htui_mcp::host
  impl ToolHost for McpHost { fn open_step(&self, scope: ToolScope, shell: Option<Arc<dyn CommandShell>>,
      env: StepEnv) -> Result<ToolLease, ToolHostError>; }
  pub(crate) struct Session<S> { /* … */ /// D8: the run step's env; empty for chats. pub(crate) env: StepEnv }
  ```
  Precedence (D8): component vars < passwords < `env_for`'s map < presets. `plan_mcp`/`plan_env` keep reading the
  unmerged map. A placed session keeps its `PlacedShell` (ignores env). A `Session` literal the compiler finds elsewhere
  takes `env: StepEnv::default()`.
- **Tests first**:
  - `components_run.rs`: `a_session_gets_the_layer_beneath_resolved_secrets` (`orch.spec_for(&key)`: `DATABASE_URL`
    and `PGPASSWORD`); `resolved_secrets_win_over_the_component_layer` (`FakeSecretSource` resolving `DATABASE_URL`);
    `a_component_var_never_satisfies_an_mcp_secret`; `a_verify_command_gets_the_layer` (`FakeVerifier` records both
    names); `accept_verify_gets_the_component_env`; `a_run_opens_its_tools_with_the_step_env` (`FakeToolHost`: env
    names and a mask); `a_project_without_components_opens_tools_with_an_empty_env`.
  - `htui-mcp` `tools_command.rs`: `command_run_sees_the_component_env_and_masks_the_password` (`printenv`: the var
    shows, the password is masked in the answer and the stored log); `command_start_sees_the_component_env`;
    `a_chat_session_gets_no_env` (`open`).
- **Check**:
  ```bash
  cargo test -p htui-orch --all-features --test it -- components_run::
  cargo nextest run -p htui-orch --all-features
  cargo test -p htui-mcp --all-features --test it -- tools_command::
  cargo test -p htui-mcp --all-features --lib
  cargo clippy -p htui-orch -p htui-mcp --all-targets --all-features -- -D warnings && cargo clippy -p htui-orch -p htui-mcp -- -D warnings
  cargo fmt -p htui-orch -p htui-mcp --check && bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T4b.

### T5a: The component host (depends on: T1a, T1b, T2b, T3a, T3b; parallel with T4a)

- **Files**:
  - `crates/htui/src/component_host.rs` (create), `crates/htui/src/lib.rs` (edit: `pub mod component_host;` beside
    `pub mod components;` — a private module breaks `gate.sh --only doc` once `StoreReply`'s docs link its types)
  - `crates/htui/src/components.rs` (edit: `pub(crate) async fn write_set_files(set, folder, home) -> FilesOutcome` =
    `workspace_lock(set.workspace_id)` held around `write_set_with(set, folder, home, &RealOps)` only; `bound` and
    `blocking` → `pub(crate)`; `pub(crate) async fn folder_of(writer, workspace, this_box, home) ->
    Result<Option<PathBuf>>` (this box's `workspace_box_paths` row, else `workspace_folder(slug, None, home)`, as
    `hierarchy::workspace_root`); `REQUEST_NAMES` unchanged)
- **Signatures** (`crate::component_host`; every type `Debug`, the replies' payloads also `Clone`):
  ```rust
  pub const REQUEST_NAMES: [&str; 5] = ["component_status", "start_component", "stop_component",
      "retire_components", "sync_component_secrets"];
  pub trait PasswordVault: Send + Sync + fmt::Debug {   // keyring homes only (D5)
      fn get(&self, workspace: WorkspaceId, service: &str) -> Result<Option<Zeroizing<String>>, String>;
      fn set(&self, workspace: WorkspaceId, service: &str, password: &str) -> Result<(), String>; }
  pub struct KeyringVault;                               // htui_store::secret, under spawn_blocking by the caller
  #[cfg(any(test, feature = "testkit"))] #[derive(Default)] pub struct MemoryVault;
  pub struct ComponentHost { compose: Arc<dyn ComposeCli>, vault: Arc<dyn PasswordVault>,
      secrets: Option<Arc<dyn SecretSource>>, home: Option<PathBuf>,
      locks: Mutex<HashMap<WorkspaceId, Weak<tokio::sync::Mutex<()>>>> }   // D10's compose lock
  impl ComponentHost {
      pub fn production(secrets: Option<Arc<dyn SecretSource>>) -> Self;   // SystemCompose::detect, KeyringVault, dirs::home_dir
      pub fn new(compose: Arc<dyn ComposeCli>, vault: Arc<dyn PasswordVault>,
          secrets: Option<Arc<dyn SecretSource>>, home: Option<PathBuf>) -> Self;
      pub async fn status(&self, writer: &Writer, workspace: WorkspaceId, this_box: Option<BoxId>) -> Result<StatusRead, StoreError>;
      pub async fn start(&self, writer: &Writer, component: ComponentId, project: Option<ProjectId>, this_box: Option<BoxId>) -> Result<Toggled, StoreError>;
      pub async fn stop(&self, writer: &Writer, component: ComponentId, project: Option<ProjectId>, this_box: Option<BoxId>) -> Result<Toggled, StoreError>;
      pub async fn retire(&self, retire: &Retire) -> RetireReport;           // no store; no docker → "nothing to remove here"
      pub async fn sync_secrets(&self, writer: &Writer, sync: &ComponentSync) -> Result<SecretsSyncReport, StoreError>;
      async fn ensure_password(&self, set: &WorkspaceComponents, members: &[Project], instance: &Instance)
          -> Result<Zeroizing<String>, String>;                                 // D5
  }
  pub struct LocalComponents(Arc<ComponentHost>);
  impl LocalComponents { pub fn new(host: Arc<ComponentHost>) -> Self; }
  impl ComponentOps for LocalComponents { … }                                    // D11, D8; no store
  pub struct StatusRead { pub workspace: WorkspaceId, pub states: Vec<(ComponentId, InstanceOf, InstanceState)>,
      pub orphans: Vec<String>, pub docker: Option<String> }              // docker: the refusal sentence, if any
  pub struct Toggled { pub workspace: WorkspaceId, pub component: ComponentId, pub of: InstanceOf,
      pub state: InstanceState, pub told: String }
  pub enum Retire { Component(ComponentId), Instance { component: ComponentId, project: ProjectId },
      Workspace(WorkspaceId), Project(ProjectId) }
  pub struct RetireReport { pub removed: Vec<String>, pub told: String }
  pub enum ComponentSync { Workspace(WorkspaceId), Project(ProjectId) }
  pub struct SecretsSyncReport { pub lines: Vec<String>, pub failed: bool }   // one line per bound project, names only
  ```
  Start/stop as D11 (files via `write_set_files`, then the compose lock, never `components::workspace_lock` across a
  compose verb). `status` reads the set and `folder_of` (no file write), runs `ps`, maps states and orphans; `docker`
  holds the `NoDocker`/`Unreachable` sentence (the reply is still `Ok`). `ensure_password` as D5: vault calls under
  `spawn_blocking`; Infisical through `secrets.provider()` (`resolve` at the folder scope; `write_values` for an
  Infisical home); the bound users' scopes from `project_scope` over their `Project` rows (`writer.project(id)` for the
  TUI paths; `BringUp.members` for `LocalComponents`). `sync_secrets` as D7: values `ResolvedSecrets::new(run_env vars ∪
  copies ∪ homes)`; source `None` → "no Infisical identity on this box" per bound project. `LocalComponents::bring_up`:
  folder = the row's path, else `workspace_folder(&set.workspace_slug, None, home)`, else none; `write_set_files` with
  D11's rule; then D11 for every instance not up; answers `ComponentLayer { vars: run_env, secrets: {project_var:
  password} }`. Its doc names its callers: the walk top of an ordinary run and an accept (D9).
- **Tests first** (unit, `component_host.rs`: `Backend::Memory(MemStore::demo())` (bound projects through
  `MemStore::set_project_secret_columns`), `FakeCompose`, `MemoryVault`, `FakeSecretProvider::storing()`, a temp home
  with `workspaces/platform`, components added through M2's requests):
  `start_writes_files_then_ups_only_that_instances_services`; `the_password_is_env_only_never_in_args_or_files` (every
  file under the temp home searched); `a_password_is_generated_once_and_reused`;
  `a_bound_projects_own_instance_keeps_its_password_in_infisical`; `a_keyring_home_adopts_an_infisical_copy`;
  `an_unreachable_infisical_refuses_instead_of_generating`; `a_broken_vault_refuses`;
  `start_refuses_a_port_bound_on_this_box` (bind `127.0.0.1:0`, set the component's port to it);
  `start_of_a_partial_instance_skips_its_own_ports`; `start_refuses_a_foreign_compose_file` (unmarked
  `.htui/docker-compose.yml`: told, no `up`); `start_of_a_running_instance_tells_and_ups_nothing`;
  `start_without_docker_is_a_plain_refusal`; `start_without_a_folder_refuses_with_its_told`;
  `stop_tells_its_data_stays_in_its_volume`; `an_unused_projects_start_names_it`; `status_maps_rows_and_names_orphans`;
  `status_without_docker_is_ok_with_a_line`; `retire_removes_by_label_and_answers_without_docker`;
  `retire_project_finds_project_only_components`; `sync_writes_each_bound_projects_env_and_copies_and_skips_unbound`;
  `sync_without_a_source_tells_per_project`; `bring_up_answers_vars_and_masked_passwords`;
  `bring_up_reads_members_not_the_store`; `bring_up_refuses_an_instance_that_stays_unhealthy`;
  `two_starts_on_one_workspace_run_one_after_the_other`; `an_inline_components_read_is_not_blocked_by_an_up` (a
  scripted slow `up`; M2's `WorkspaceComponents` request answers meanwhile); `keyring_vault_round_trips`
  (`mock_keyring()` first).
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- component_host:: components::
  cargo clippy -p htui --all-targets --all-features -- -D warnings && cargo clippy -p htui -- -D warnings && cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  cargo check --workspace --all-targets --all-features
  ```
- **Claims this task relies on**: the Verified claims rows tagged T5a.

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

### T6: Status, `Space`, retire and sync from the TUI (depends on: T2a, T4b, T5b)

- **Files**:
  - `crates/htui/src/ui/tabs/workspaces/components.rs` (edit: held `StatusRead` per workspace; the workspace status
    cell (was `NO_STATUS`) and a project `status` column (`PROJECT_HEADER` [name, kind, use, status]); the docker line
    under the table; `Space` = the `Act::WorkspacesStartStop` arm in `on_act` (`StartComponent`/`StopComponent` by the
    held state; "starting db…"/"stopping db…" while in flight; a second `Space` on that row is ignored; offline:
    `ctx.top_bar.offline()` tells `UNAVAILABLE` without sending); `writing: Option<ComponentId>` becomes
    `Option<Writing>`, `Writing::{Use { component, project, from: UseChoice }, Remove(ComponentId)}` (`cycle_use`
    records `from = read.set.use_of(id, project).choice()`; the remove question records `Remove(id)`); on
    `ComponentsChanged`: `landed.is_some()` → `SyncComponentSecrets(Workspace)`; `Remove(id)` →
    `RetireComponents(Retire::Component(id))` + sync; `Use { from: Own, .. }` → `RetireComponents(Retire::Instance)` +
    sync; any other use → sync; new `on_reply` arms (`ComponentStatus`, `ComponentToggled`, `ComponentsRetired`,
    `ComponentSecretsSynced`, `Failed` for the M3 names) return `false`; `HINT_WORKSPACE`/`HINT_PROJECT` gain
    `Hint::One(Act::WorkspacesStartStop, "start/stop")` after the `J/K component` pair; `Toggled.told` and
    `RetireReport.told` used verbatim; only `STARTING`/`STOPPING` are TUI consts)
  - `crates/htui/src/ui/tabs/workspaces/mod.rs` (edit: `fn on_refresh` in `impl Tab for WorkspacesTab` with a refresh
    counter (D13); the status read beside `read_components`; `absorbs_failure` adds `||
    crate::component_host::REQUEST_NAMES.contains(&request)`; `delete_outcome`'s `DeleteOutcome::Deleted { workspace }`
    arm sends `RetireComponents(Retire::Workspace(workspace))`. Reply routing and the key dispatch already reach
    `ComponentsView`)
  - `crates/htui/src/ui/tabs/settings/hierarchy.rs` (edit: in the section's `on_reply` arm `StoreReply::Deleted {
    target: DeleteTarget::Project(id), .. }`, `ctx.request(StoreRequest::RetireComponents(Retire::Project(*id)))`, never
    `self.send` (it sets `busy`); a `ComponentsRetired` told on the status line)
  - `crates/htui/src/ui/tabs/settings/secrets.rs` (edit: in `on_scope_written`'s `ScopeWrite::Applied` branch,
    `SyncComponentSecrets(ComponentSync::Project(project))`; never on `Stale`; the sync's lines on the section's
    notice line)
  - `crates/htui/src/keys/catalogue.rs` (edit: `Act::WorkspacesStartStop` after `WorkspacesUpdateCatalogue`; the row
    `row(Act::WorkspacesStartStop, Workspaces, "start_stop", &["space"], "start or stop the component")` after the
    `update_catalogue` row; test `ALL` appends it after `RequirementsOpen`; `position()` 273; `CATALOGUE.len()` 273 →
    274 with the comment line; test `workspaces_start_stop_is_space`)
  - `crates/htui/src/keys/views.rs` (edit: `WORKSPACES_COMPONENTS` and `WORKSPACES_COMPONENTS_WITHOUT_SUBTABS` view
    layers gain the act; resolve tests `resolve(WORKSPACES_COMPONENTS, "space") == [WorkspacesStartStop]`,
    `resolve(WORKSPACES_BROWSE, "space") == []`)
  - `crates/htui/src/keys/print.rs` (edit: the `[workspaces]` print pin), `crates/htui/tests/it/keys_file.rs` (edit:
    the `[workspaces]` default pin), `docs/htui-keys.md` (regenerated)
  - `crates/htui/tests/it/workspaces_components.rs` (edit), snapshots
    `it__workspaces_components__components_{workspace,project}_100.snap` (hint row; project header) and new
    `it__workspaces_components__components_status_100.snap`
- **Behaviour**: D11-D14. An `Unreachable` refusal from the host is told as its message.
- **Tests first**:
  - Unit (`components.rs`): `the_status_column_shows_each_instance_state`; `project_rows_show_the_used_instances_state`;
    `space_starts_a_stopped_instance_and_stops_a_running_one`; `space_on_an_unused_project_row_tells`;
    `space_offline_tells_unavailable_and_sends_nothing`; `a_second_space_while_in_flight_is_ignored`;
    `a_toggled_reply_tells_and_reads_status_again`; `without_docker_the_column_is_a_dash_and_one_line_says_why`;
    `a_refused_status_read_leaves_dashes_and_no_line`; `a_remove_sends_retire_then_sync`;
    `leaving_own_retires_that_instance`; `an_add_sends_sync`; `orphans_are_shown_under_the_table`.
  - `mod.rs` units: `status_is_read_every_fifth_refresh_on_the_components_sub_tab_only`;
    `entering_the_components_sub_tab_reads_status_once`; `a_deleted_workspace_retires_its_containers` (feed
    `StoreReply::Deleted { target: DeleteTarget::Workspace(id), .. }` in `Mode::Deleting`).
  - `settings/hierarchy.rs`: `a_deleted_project_retires_its_containers`; `settings/secrets.rs`:
    `a_binding_write_syncs_component_secrets`, `a_stale_binding_write_does_not_sync`.
  - `keys::` units: the moved pins; `workspaces_start_stop_is_space`; the resolve tests.
  - Moved pins, reviewed per D15: `mod.rs` `switching_to_components_reads_once` (the first `l` also sends
    `ComponentStatus` — pin it); `components.rs` `u_and_d_wait_for_the_write_in_flight_and_reread_on_failure` (if
    `read_if_due` sends the status read); `workspaces_wizard.rs`'s `N new · J/K component` prefix holds.
  - `tests/it/workspaces_components.rs`: the file's `open()` (`Harness::over(MemStore::demo())` kept as a clone,
    `WorkspacesTab::with_home`) chained with `.with_components(FakeCompose …)`, advancing with `harness.drive()`:
    `components_status_100` snapshot (db healthy, cache stopped); `space_starts_db_and_the_status_moves`;
    `removing_db_retires_its_container` (the `rm` call by label). The M2 cases stay on `settle()`: their status, retire
    and sync requests are refused and absorbed.
- **Check**:
  ```bash
  cargo test -p htui --all-features --lib -- keys:: ui::tabs::workspaces:: ui::tabs::settings::
  env -u HTUI_TEST_QDRANT_URL cargo nextest run -p htui --all-features -E 'binary(it)'
  cargo insta test -p htui --all-features; cargo insta pending-snapshots   # D15: hint row, project header, new file
  cargo run -q -p htui -- --default-keys --print-keys | diff - <(sed -n '/^```toml$/,/^```$/p' docs/htui-keys.md | sed '1d;$d')
  cargo clippy -p htui --all-targets --all-features -- -D warnings && cargo clippy -p htui -- -D warnings && cargo fmt -p htui --check
  bash scripts/gate.sh --only doc
  ```
- **Claims this task relies on**: the Verified claims rows tagged T6.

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
| Infisical write endpoints or bodies differ from D6 (no network here) | Medium | paths in `infisical.rs`, bodies in `wire.rs`; the Stub pins what we send; real write owed on the host |
| An identity with the viewer role refuses every write | Certain (old setups) | `WriteDenied` names the write; `docs/htui-secrets.md` asks for write access |
| Compose warns for unset `${…_PASSWORD}` of services not being started | Certain | warnings only; `up` names its services; only the needed passwords are read |
| Two processes (two htui on one box) run compose on one project at once | Low | in-process lock per workspace; compose is idempotent for `up`/`stop`; told failures name the service |
| Boxes sharing a database generate different keyring passwords for one workspace instance | Medium | each box has its own volume; D5's adopt-a-copy makes bound workspaces converge |
| Two workspaces whose slugs share a compose word write one Infisical folder | Low | the project word is disambiguated (D6); a workspace collision needs two workspaces bound to one Infisical project and environment; the sync report names the folder |
| A headless box without a keyring cannot start a component with a password | Certain (sandbox) | a typed refusal naming the keyring; bound projects' own instances use Infisical |
| Image pulls exceed `UP_TIMEOUT` on a slow link | Low | 600 s; the refusal names the timeout; a second start resumes the pull |
| Docker-target runs of projects with components are refused in production (MOD-44 drives them) | Certain | `components_not_on_target(kind)` before the target opens; follow-up for container reach |
| A workspace folder missing on the walking box fails every run with components | Medium | the sentence names the folder (`FilesOutcome::told`) |
| `EngineParts` gains a field: 15 literals; `VerifyRequest` gains `env`: 10 literals | Certain | T3a/T4a list every site; `cargo check --workspace` |
| A step path that skips `components_ready` gets no layer | Low | walk top on every walk, accept before its verify; T4a's resume tests |
| A password printed by a command reaches a log | Low | session scrubber layered with the run's mask; verify output re-masked by `RunSecrets`; T4b pins both |

## Acceptance

- [ ] T1a-T6 complete; `Space` starts and stops one instance through `docker compose -p htui-<id8> -f … up -d --wait /
      stop <services>`, the status column reads back (workspace and project rows); no docker → a plain refusal
- [ ] Passwords: generated once per instance, Infisical for a bound project's own instances, else the keyring, adopted
      before generated, reach docker only as environment variables, never in argv or a file
- [ ] Each bound project's env and password copy written to Infisical at its folder; unbound projects keep M2's
      `.htui/<word>.env`; a write 403 is `WriteDenied`
- [ ] An ordinary run brings its project's instances up before its first session and before an accept's verify; a
      driven run with components is refused at prepare, before its target is opened, naming the kind; a run without a
      workspace starts nothing; `htui worker` runs start them too
- [ ] Sessions, verify commands and `command_run`/`command_start` shells of a run get the layer; passwords masked in
      session output, verify output and the command log; URLs not masked; `env_for` untouched; chats get nothing
- [ ] Remove, own-instance change, workspace and project delete remove containers by label; volumes kept
- [ ] Every new key in `keys.toml`'s catalogue; keys doc matches; Validation passes

## Owed on the host

- Real docker: `Space` start/stop and status for postgres 18 and floci (AWS + console) through the wizard's components;
  `up --wait` against every bundled kind's healthcheck; `ps --format json` shape and size of the host's compose;
  `docker compose -p … ps` without `-f`; the `'compose' is not a docker command` stderr; a down daemon's wording;
  `DockerCli::locate` through the podman shim; retire by label after a remove; a run of an item of a project with `db`
  finding it up before its first session and its `command_run` `printenv` masked (PRD hypothesis); `htui worker` on
  the host running the same item; a docker-target run of that project refused before its container opens.
- Real Infisical: folder creation and per-key create/update with a write-permitted machine identity (D6's endpoints and
  bodies, the "already exists" 400); a viewer identity answering `WriteDenied`; a bound project's folder holding
  `DATABASE_URL` and `PGPASSWORD`.
- Real keyring: `component-password/<ws>/<service>` round trip; the Postgres gate and live-Qdrant suites (sandbox
  limits).

## Open questions

All answered or decided; none blocks M3.

- **OQ1 — When a password is generated.** **Both**: the sync after an add generates it; start and bring-up ensure it,
  so another box or a cleared keyring heals (D5).
- **OQ2 — Where a workspace instance's password lives.** **The keyring, with a copy under `password.project_var` in
  each bound user's folder; an empty keyring adopts a copy before generating** (D5); an own instance of a bound project
  lives in Infisical.
- **OQ3 — Precedence in a session.** **Answered (2026-11-19): component vars < component passwords < resolved secrets
  < Toolbox presets**, each clash warned by name (D8).
- **OQ4 — Removal order.** **After, by label, from the TUI** (D12).
- **OQ5 — Where runs start components. Answered (Q-A, 2026-11-24): refuse, no local branch.** Ordinary runs start them
  at the top of each walk (and before an accept's verify). A driven run whose project has instances is refused in
  `prepare_stage` right after the binding read and before `targets.open`, through `prepare_refusal`, with
  `components_not_on_target(kind)` (D9). Container reach for driven runs is a follow-up (Notes for later).
- **OQ6 — Env reach. Answered (Q-B, 2026-11-24): vars + masked passwords, every step of a run.** Sessions, verify
  commands (`VerifyRequest.env`) and `command_run`/`command_start` shells (`ToolHost::open_step`, `run_shell_in`) get
  the layer; passwords masked in every output, the command log through the session's layered scrubber (D8). Chats stay
  out; a promoted step's chat stays out (Q-C).
- **OQ7 — Stale keys in Infisical.** **Never delete**; the sync report names keys htui no longer writes.
- **OQ8 — `--demo`.** **No host**: start/stop say they are off, runs with components are refused.
- **OQ9 — Timeouts.** **Constants** (up 600 s, `--wait-timeout` 120 s, stop 60 s, ps/rm 15 s).
- **OQ10 — A retire that fails.** **The store write stands; told with the manual command**; the next status read lists
  the leftovers as orphans.

## Notes for later

- Follow-up item filed at close-out: components reachable from a driven run's container (host.docker.internal, host
  networking or joining the compose network). The docker (MOD-44) and ssh (MOD-131) targets would also need a compose
  project per run, not just another `ComponentOps`.
- A promoted step's chat (`agent_worker.rs` `open_chat_lease`) continues a run step but runs no walk: it gets no
  component layer in M3 (Q-C).
- `DeleteReach` still does not count components (M2 OQ4); the retire's told line names what was removed.
- **Database creation (M2 K-M1 amendment):** M3 creates no per-project databases inside Postgres/MySQL; any future
  database creation must use `compose_word(slug)` (not the raw slug) to match `project_env`'s `{project}`.

## Verified claims

Six read-only checkers (2026-11-24, `.claude/plans/mod-117-m3-factcheck.md`) and the plan stage (`plan`). Lines are
HEAD's (`dbc5db79`).

| task | claim | verdict | evidence |
|---|---|---|---|
| T3b, T4a | htui-orch cannot name htui-store | true | htui-orch/Cargo.toml deps comment (ANA-2 invariant 10): htui-core, htui-agent only |
| T5a | `components::write_files` exists, out of htui-orch's reach | true | htui/src/components.rs:633 |
| T1a, T3b, T4a, T5a | `instance.rs`, orch `components.rs`, `engine/components.rs`, `component_host.rs` absent | true | git ls-files: none |
| T3a | `RunSecrets` with `env_for` in htui-orch secrets.rs | true | secrets.rs:25, :129 |
| T3b | No docker CLI wrapper exists to reuse | false→amended | MOD-44 `htui_agent::docker::cli::DockerCli` (cli.rs:30, `locate` :49, `run` :80, own-env strip :111); target/docker.rs:22 imports it |
| T1a | A password kind has one container (`component_kind.rs:656-660`) | stale-anchor→amended | `ComponentKindSpec::check`, component_kind.rs:663 |
| T1a | `ProjectUse::{Workspace, Own, Unused}`; own instance's frozen word | true | model/component.rs:50; `ComponentUseRow.instance` :349 |
| T1a | `instance_services(component, word)` in spec order | true | model/component.rs:575 |
| T1a, T5a | `password_var(service)` exists | true | model/component.rs:600 (`db-agy` → `DB_AGY_PASSWORD`) |
| T1a | `use_of` maps Workspace/Own/Unused; project-only owner → Workspace | true | model/component.rs:399 |
| T1a | `PasswordSpec.project_var: Option<String>` | true | component_kind.rs:206-211 |
| T1a | Component names re-exported from `htui_core::model` | true | model/mod.rs:155-159 |
| T1a | `bundled()` exists | true | component_kind.rs:1020, not re-exported |
| T1a | No instance type exists in htui-core | false→amended | compose.rs:66 private `struct Instance<'a>`, :75 `fn instances` |
| T3a, T3b | `HTUI_OWN_ENV` in htui-core; verify.rs strips it | true | secret.rs:467; verify.rs:590-591, :389-390 |
| T3b | `spawn_supervised` private, to be made `pub(crate)` | true | verify.rs:1032 (GroupGuard :980, private fields); M3 leaves both private |
| T3a | Anchors `run_shell_with` :568, `spawn_supervised` :744, `GroupGuard` :692 | stale-anchor→amended | :572, :1032, :980 |
| T1a, T5a | `.htui` and compose file names | true | compose.rs:24, :27 |
| T5a | M2 emits healthchecks | true | compose.rs `service_text` healthcheck block |
| T3b | `which`, `process-wrap` are htui-orch deps | true | htui-orch/Cargo.toml:39 (M3 uses `DockerCli::locate`) |
| T3b | compose `ps --format json` shape, `'compose' is not a docker command`, `--wait-timeout` | unverifiable→owed on host | no docker in the sandbox |
| T1a | Label constants exist in compose.rs | false→amended | compose.rs:216-219 literals |
| T1a | A compose project name helper exists | false→amended | compose.rs:154 inline `format!("htui-{}", id8(..))`; `id8` :275 private |
| T1a | uuid `v4 = ["rng"]` like v7; getrandom 0.4.3 locked; no new package | true | uuid-1.26.0 features; Cargo.lock:7297; probe |
| T1a | uuid v4 enabled nowhere | false→amended | htui-agent/Cargo.toml:66, htui-mcp/Cargo.toml:30 have it; htui-core/Cargo.toml:17 not |
| T1a | 64 lowercase hex from two `Uuid::new_v4()` | true | probe: two `.simple()` = 64 hex, distinct |
| T2b | Keyring service `htui` | true | htui-store secret.rs:43 |
| T2b | Keyring slot helpers take a per-instance user | false→amended | `read_slot` :611/`write_slot` :626 `&'static str`; fake `infisical_field` :600 `unreachable!`; `Slot::open(&str,&str)` :823 |
| T1a | `infisical_folder` output is a valid `SecretScope` path | true | `SecretScope::new` secret.rs:100; compose words `[a-z0-9-]` |
| T6 | `ComponentsChanged`, `SecretScopeWritten` replies exist | true | htui/src/components.rs:451; hierarchy.rs:389 |
| T1b | `SecretProvider` trait, boxed `SecretFuture` | true | secret.rs:24, :28-37 |
| T1b | A default `write_values` keeps `Fixed`/`RefusingHealth`, dyn-callable, `Send` | true | probes; implementors secret.rs:721, :1330, infisical.rs:478, secrets_settings.rs:177 |
| T1b | `fake::FakeSecretProvider` at :660-745 | stale-anchor→amended | struct :658, impl :721-747; `list_keys` peeks the script :735 |
| T1b | `SecretError` is Clone; `Config`, `PathNotFound` | true | secret.rs:315, :323, :367 |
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
| T5a | `ComponentHost` needs a new per-workspace lock | false→amended | components.rs:238 private `workspace_lock` (files); the compose lock is the host's own (D10) |
| T2a | `impl SecretProvider for InfisicalProvider` at :478 | true | infisical.rs:478-493 |
| T2a | `list_url` at :331 | true | infisical.rs:331 |
| T2a | `map_list_status` at :561 | true | None for 401, 403 TokenError |
| T2a | `resolve_inner` re-logs in once per call | true | infisical.rs:277-293 |
| T2a | Token via `Need::Cached` | true | infisical.rs:141-149 |
| T2a | The login latch guards every `token()` call | true | infisical.rs:206-210; `no_login` :403 |
| T2a | The read list asks imports and expansion; own values must not | true | infisical.rs:331-345 (both import spellings); pinned tests/it/infisical.rs:272 |
| T2a | Path consts belong in wire.rs | false→amended | wire.rs JSON shapes only; `LOGIN_PATH` :33, `SECRETS_PATH` :35, `STATUS_PATH` :37 in infisical.rs |
| T2a | `SecretWrite` can hold `Zeroizing` and derive `Serialize` | false→amended | probe E0277; zeroize 1.9 has no serde; wire.rs:20-21 |
| T2a | A borrowed `SecretWrite<'a>` serialises to D6's body | true | probe printed `{"projectId",…,"type":"shared"}` |
| T2a | Wire shapes carry no `Debug` | true | wire.rs:3 |
| T2a | Error `endpoint` can name the per-key path | false→amended | `&'static str` (secret.rs:330, :395, :425); `endpoint_url(&'static str)` |
| T2a | `PermissionDenied { detail }` exists | true | secret.rs:374-379 |
| T1b, T2a | A write 403 as `PermissionDenied` reads correctly | false→amended | Display "may not read" (secret.rs:375), pinned :1142, docs/htui-secrets.md:589 → `WriteDenied` |
| T2a | `UnsupportedServer { endpoint }` exists | true | secret.rs:392-397 |
| T2a | `RateLimited { retry_after_secs }` exists | true | secret.rs:385-390; `retry_after` infisical.rs:826 |
| T2a | `Protocol { endpoint, detail }` exists | true | secret.rs:420-428 |
| T1b | `Config(String)` for `PROVIDER_READ_ONLY` | true | secret.rs:322-323 |
| T2a | `SecretPathNotFound` maps to `PathNotFound` | true | `map_list_status` 404 |
| T1b, T3a, T5a | `ResolvedSecrets`: map, `Debug` keys only, zeroized, not Clone/Serialize | true | secret.rs:206-247 |
| T2a | `SecretScope` accessors | true | secret.rs:44-48, :182-198 |
| T2a | Stub API | true | support/mod.rs:156, :173 (last reply sticky), :189; unscripted 418 |
| T2a | tests/it/main.rs takes a mod | true | `mod infisical; mod infisical_live; mod support;` |
| T2a | Write tests can reuse the read tests' helpers | false→amended | private in tests/it/infisical.rs:17-142; moved to support |
| T2a | Errors quote the cleaned server message | true | `clean_message` :808; secret writes never quote it |
| T2a | `merge()` can serve own values | true | infisical.rs:861-880 |
| T2a | Bodies read into wiped buffers | true | `read_body` :719 |
| T2a | No new dependency for htui-secrets | true | reqwest json, url, serde, zeroize present |
| T2b | `FakeSlots` at :71-84 | true | htui-store secret.rs:72-84 |
| T2b | `refuse_store` can be honoured for component entries | false→amended | `Option<&'static str>` :83; `refuse_fake_store(&'static str)` :641 |
| T2b | `Slot::open` dynamic user; blank reads `None` | true | secret.rs:823, :830 |
| T2b, T5a | `testkit::mock_keyring` at :550 | true | testkit.rs:550 |
| T2b | `mock_keyring_broken` at :576 | true | testkit.rs:576 |
| T2b | `fake_qdrant_dsn` at :590 | stale-anchor→amended | testkit.rs:589 |
| T2b | Widening `refuse_fake_store` to `&str` breaks no caller | true | consts at secret.rs:1698, :1714, :1776; htui secrets.rs:670; secrets_settings.rs:443, :453, :562 |
| T2b | `component_password_user` formats `WorkspaceId` | true | ids.rs:48-50 hyphenated |
| T2b | `component_passwords::` filter is unique | true | htui-store tests/it/main.rs |
| T1a | `compose_word` in `model::component`, not injective | true | component.rs:542 |
| T1a | `infisical_folder` from `compose_word` names one folder per project | false→amended | not injective; `env_file_names` compose.rs:512 disambiguates |
| T2a | Infisical write endpoints, bodies, "already exists" 400 | unverifiable→owed on host | no network in the sandbox |
| T2a | User docs allow a write-capable identity | false→amended | docs/htui-secrets.md:42-51 viewer role |
| T2a, T2b | Nothing in T2's scope moved since `dadd09ba` | true | git log: no commits |
| T3b | Timeouts kill the process group | true | `kill_within_grace` isolate/git.rs:2581; `ProcessGroup::leader` |
| T3b | `Zeroizing` env compiles in htui-orch | false→amended | no zeroize dep; workspace Cargo.toml:94 |
| T3b | `DockerCli`/`FakeDocker` are new names in htui-orch | false→amended | target/docker.rs:22, verify.rs:1713-1721, tests/it/target_docker.rs:25-27 |
| T3b | htui-orch fakes are `any(test, test-support)` | false→amended | lib.rs:48-49 `#[cfg(feature = "test-support")] pub mod fake;` |
| T3a | `RunSecrets`: `OnceCell`, `active()`, `Scrubber` impl | true | secrets.rs:25-32, :146, :164-174 |
| T3a, T4b | `env_for` is the R-SEC-2 env, unedited | true | secrets.rs:128-140 |
| T3a | `FOREIGN_PROJECT` sentence | true | secrets.rs:14 |
| T3a | `MinimalScrubber::from_resolved` | true | scrub.rs:264; `MIN_MASKED_LEN` 6 |
| T3a | Component vars hold no password | true | component_kind.rs:871-900; compose.rs test :1019 |
| T3b, T4a | `ComponentLayer.secrets` can be scripted repeatedly | false→amended | `ResolvedSecrets` not Clone; the fake rebuilds per call |
| T3a | A once-only bind on `&self` keeps `RunSecrets` `Send + Sync` | true | probe /tmp/probe-t3 |
| T3a, T4b | Chats, verify, `command_run` get no layer (old OQ6) | false→amended | Q-B: every run step, vars + masked passwords |
| T4b | `env_plan.apply` at ~:11586 | stale-anchor→amended | engine.rs:11696; `env_for` :11578-11583; `plan_mcp`/`plan_env` :11659-11660 |
| T3b | `write_executable.rs:26` | true | `#![cfg(unix)]` |
| T3b | htui-orch tests/it `#[path]` at :15 | stale-anchor→amended | main.rs:20-21 |
| T3b | `PsRow` from htui-core (T1) | true | htui-core dep; T3 after T1 |
| T3b | A test env seam for the own-secret strip is defined | false→amended | none; M3 tests the strip on `command_in`'s `get_envs` (htui-agent units) |
| T4a | `components_not_on_driven_target(target)` sentence | false→amended | Q-A: `components_not_on_target(kind)` |
| T3a | Verify env is the process env; no per-request env | true | verify.rs:364-392; `VerifyRequest` :144 |
| T3a, T4b | Shells chosen by `Runner` from `session.shell` | true | htui-mcp tools/command.rs:400, :519-523; command_async.rs:372; engine `open_tools` :11976-11982; chats `.open` agent_worker.rs:3158 |
| T4b | `command_run` output masked by the walk's secrets | false→amended | host.rs:445 host-wide; default `MinimalScrubber::new([])` :257 |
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
| T3b | `ComponentOps` uses `OpsFuture` | false→amended | T3 drafted `DockerFuture`; M3 reuses `OpsFuture` (target/ops.rs:44) |
| T4a | Chat runs carry no workspace | true | mem.rs:3594-3599 |
| T4b | The engine re-masks verify output | true | engine.rs:7553 |
| T4a | `EngineParts` literals are 12 | false→amended | 15: engine.rs:13429, :13806, :13902, :16853, :16959, :20398, :23788; conformance.rs:25081; docker_live:210, gix_isolator:105, run_branch:63, target_docker:112, target_run:78, target_steps:80; runtime.rs:1496 |
| T4a | `fake_parts_with` takes `components: None` | stale-anchor→amended | fn :13401 lends `orch.target_ops()` → `orch.component_ops()` |
| T4a | conformance literal at :23919 | stale-anchor→amended | conformance.rs:25081 |
| T4a | tests/it `targets` lines | true | gix_isolator.rs:126, run_branch.rs:84, target_run.rs:99 |
| T4a | `EngineParts` `Debug` at :590 | true | engine.rs:590 |
| T4a | engine.rs has `mod target;` | true | engine.rs:927 |
| T4b | `env_for` is the only start of a session's env | true | engine.rs:10726 (prompt choices), :11582 |
| T4a | `FakeOrchestrator::driven` seeds a Docker target | true | fake.rs:3666; `target_ops` :3643 |
| T4a, T4b | The fake driver's `SessionSpec.env` is readable | true | `spec_for` fake.rs:3788; engine.rs:31660-31664 |
| T4a | Cancel check shape | true | engine/target.rs:324-326 |
| T4a | htui-worker anchors (Shared :231, `with_targets` :1744, Kit :1253, `engine()` :1380) | stale-anchor→amended | Shared :243 (targets :259, `assemble` :1608/:1619); `with_targets` :1864; Kit :1337/:1368; `Kit::read` :1373/:1442; `engine` :1495-1519 |
| T4a | A `with_*_reaches_the_engine` test pattern exists | true | runtime.rs:6469 |
| T4a | `components_run::` is a unique filter | true | htui-orch tests/it/main.rs |
| T4a | runtime.rs already imports a `DockerCli` | true | runtime.rs:15 |
| T3a | `VerifyRequest` literals: 10 | true | engine.rs:7524; verify.rs:1303, :1817, :1831, :1936, :1980, :2002, :2049; target_isolate.rs:926, :954 |
| T4b, T5b | `command_run`/`command_start` go through `Session.shell`, set via `open_placed` | true | command.rs:400; command_async.rs:352; `open_tools` :11927-11985; FakeToolHost fake.rs:2456-2467; SharedToolHost store_worker.rs:4186-4192 |
| T4a | A walk-top refusal on a resumed walk owes cleanup | true | `cleanup_walk` engine.rs:10482, `cancel_unsettled` :5674 |
| T5a | A plain `mod component_host` | false→amended | rustdoc `private_intra_doc_links` probe; siblings `pub mod` (lib.rs:12-63) |
| T5a | `write_files` must be split | false→amended | `write_set` (cfg(test)) :659-667, `write_set_with` :669, `write_set_within` :680 |
| T5a | `write_files` is serialised per workspace | true | components.rs:650; `workspace_lock` :238 |
| T5a, T5b | M2 component requests are served off the loop | false→amended | store_worker.rs:3470-3474 inline |
| T5a | `FilesOutcome::told` | true | components.rs:141 (takes home) |
| T5a | `FilesOutcome` has written/unchanged outcomes | false→amended | :78-108 incl. `Stopped`; an unmarked compose is `kept_foreign` in `Written` (:797-800) |
| T5a | `bound` is private | true | components.rs:622; `blocking` :594 |
| T5a | `workspace_folder(slug, row, home)` as drafted | false→amended | hierarchy.rs:289 `(&str, Option<&WorkspaceBoxPath>, &Path)`; `workspace_root` :177 |
| T5a | Status reads the folder | true | `RealOps::folder` :302 |
| T5a | `WorkspaceComponents.workspace_slug`, per-project `bound` | true | component.rs:371-383, :356-365 |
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
| T5a | `SecretSource::provider`, `project_scope` | true | secret.rs:496-501, :510 |
| T5a | `writer.project` and the component reads on `Writer` | true | traits.rs:207, :950; writer.rs:149, :2737 |
| T5a | `ResolvedSecrets::new` | true | secret.rs:213 |
| T5a | `FakeSecretProvider::storing()` exists | false→amended | T1 adds it |
| T5a | Demo projects are unbound; binding seam | true | mem.rs:3749, :3991; `set_project_secret_columns` :1163 |
| T5a, T5b | New request and type names are free | true | git grep; `SyncReport` taken (htui_store::vector_sync) → `SecretsSyncReport` |
| T5b | Runtime tasks never block the loop | true | store_worker.rs:4659-4669; components.rs:350 |
| T5a | Stop wording is design §4.1 | true | docs/ui-redesign-findings-2026-10-15.md:206-207 |
| T5a | Re-check every host port with `bound()` | false→amended | a Partial instance's own ports (components.rs:615-623; `BIND_HOST` compose.rs:34) |
| T5a | `bring_up` can ensure over the bound users' rows | false→amended | `ComponentProject` has no scope; worker_cmd store is `PgStore` → `BringUp.members` |
| T6 | `ComponentsView`, `Level`, hints, `on_act`, `on_reply` exist | true | components.rs:136, :149, :164, :218, :313, :444 |
| T6 | Follow-ups decidable on `ComponentsChanged` | false→amended | `ComponentsChange{read, landed}` :69-74; `writing` :237-239; `cycle_use` :346 |
| T6 | The status column replaces M2's `—` | false→amended | workspace rows only (:115, :797); `PROJECT_HEADER` :118 |
| T6 | Refresh cadence 4 × 250 ms | true | update.rs:29, :375, :405-409; event_loop.rs:23 |
| T6 | `on_refresh` override pattern | true | registry.rs:123; backlog/mod.rs:123, :687-690 |
| T6 | mod.rs must route the replies | stale-anchor→amended | mod.rs:2192 forwards every reply |
| T6 | mod.rs `absorbs_failure` and `wants` | false→amended | `absorbs_failure` mod.rs:2428 (:2439); no `wants` |
| T6 | `Space` dispatch in mod.rs | stale-anchor→amended | `on_key` offers acts to `on_act` (mod.rs:2125-2135, :2580; components.rs:313-336) |
| T6 | Hints in mod.rs | false→amended | `HINT_*` components.rs:136, :149 |
| T6 | Sub-tab strip and entry points | true | mod.rs:284, :288-310, :709, :1093, :2602-2607 |
| T6 | delete.rs sends on `Deleted` (anchor :224) | false→amended | `Deleting::on_reply` has no Ctx (:243-256); `delete_outcome` mod.rs:1656, :1667-1673 |
| T6 | Project delete anchor hierarchy.rs:1201 | stale-anchor→amended | reply arm :1827 in `on_reply` :1732 |
| T6 | secrets.rs handles `SecretScopeWritten` | true | :1696 → `on_scope_written` :1441; `ScopeWrite` hierarchy.rs:93 |
| T6 | Settings replies reach every section | true | settings/mod.rs:465-468, :479-484 |
| T6 | `CATALOGUE.len()` 272 → 273 | false→amended | catalogue.rs:3725 asserts 273 → 274 |
| T6 | `position()` 272 | false→amended | `RequirementsOpen => 272` (:3626) → 273 |
| T6 | Act enum and rows beside M2's | true | catalogue.rs:636-647, :1956-1981 |
| T6 | `space` is only `choice.toggle` | true | catalogue.rs:2786; views.rs:185, :1556-1576 |
| T6 | `WORKSPACES_COMPONENTS` exists | true | views.rs:1556; tests :2588-2602 |
| T6 | `DECLARED`, `views.len()` do not move | true | stack.rs:551 (126); views.rs:2955 (119) |
| T6 | views.rs edit is one layer | false→amended | `WORKSPACES_COMPONENTS_WITHOUT_SUBTABS` views.rs:1497-1517 in MERGED :1525-1534; `met_in_merge` validate.rs:541-560 |
| T6 | Keys doc regenerated | true | docs/htui-keys.md:28-453; keys_file.rs `reference_page` :823-841 |
| T6 | Key pins are catalogue, views and doc | false→amended | keys/print.rs:222-245; tests/it/keys_file.rs:405-420 |
| T6 | workspaces_components.rs and its snapshots | true | 4 tests; 2 snapshots |
| T6 | `Harness::demo().with_components(…)` | false→amended | `open()` :34-45 over a store clone; `settle` :647 runtime-free; `drive` :345 |
| T5b, T6 | M3 names can join `components::REQUEST_NAMES` | false→amended | components.rs:45 gates `serve_with` :337, `is_component` testkit.rs:44 |
| T6 | Only status snapshots move | false→amended | mod.rs:2858; components.rs:1594; workspaces_wizard.rs:298; both snapshots' hint row |
| T6 | No TUI path unlinks a project | true | test callers only |
| T6 | New M3 names are free | true | git grep -w |
| T1b | `SecretError` has three exhaustive `variant` fns and one structure match | true | plan: secret.rs:1197, :1281, `every_variant` 16 (:1270-1276); htui-secrets infisical.rs:1722, infisical_live.rs:93 |
| T4a | No exhaustive `match` on `EngineError` | true | plan: `EngineError::ItemBlocked` only in constructors, doc links, `matches!`; `failure_text` engine.rs:12712 |
| T1a | `env_file_names` values end in `.env` | true | plan: compose.rs:512-548 |
| T5a | `write_set` is test-only; `write_set_with(set, folder, home, ops)` private | true | plan: components.rs:660, :669 |
| T3b | `ChannelError` (not Clone); `ExecOutput { code: Option<i32>, stdout, stderr, stdout_bytes }` | true | plan: target_channel.rs:86-137 |
| T3b | `run_spec` strips own env, spawns supervised, maps a spawn error to `no_docker_cli` | true | plan: cli.rs:105-136 |
| T4b | `Session.scrubber: Arc<dyn Scrubber>`, `Session.shell` | true | plan: htui-mcp host.rs:90-120 |
| T3a | `ToolHost` requires `open`, `open_placed`, `close` | true | plan: tools.rs:607-648 |
