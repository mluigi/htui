## Architecture: MOD-117 M3, deltas to `.claude/plans/mod-117-m3-start-stop-runs.plan.md`

Base: `hr/MOD-117` at `dbc5db79`, with M2, MOD-44 M1+M2, MOD-118 M1 and MOD-132 merged. Every delta below names the plan section it replaces. Line numbers are HEAD's.

### 0. Facts that change the draft (after MOD-44 / MOD-118)

- **F1. Production now drives runs.** `production_targets` (`/home/mluigi/projects/htui/crates/htui-orch/src/target/docker.rs`) builds docker `TargetOps` for every worker (`runtime.rs:591-640`, `Kit::read` `:1442`). So D9's line "no production engine drives one (`EngineParts.targets` is `None` in production)" is false. Every docker-target run is driven.
- **F2. A driven run on a `Local` target cannot happen in production.** `driver_of` (`htui-core/src/model/target.rs:342`) returns `None` for `Local | Enrolled`. A Local run bound to another machine is walked by that machine's own executor, so it is non-driven there. The OQ5 prepare-stage branch for a local target is therefore reachable only through fixtures. **Maintainer check (Q-A):** we implement OQ5 as written and key it on `TargetKind::Local`. If "local" meant "a docker target on this box", note that a run container's loopback is not the host's 127.0.0.1, so ports would not be reachable without MOD-44 network work. Refusing stays the right answer for docker either way.
- **F3. `DockerCli` already exists.** `htui_agent::docker::cli::DockerCli` is a struct with `locate(&ProbeEnv)` (handles the podman shim), supervised spawn, the `HTUI_OWN_ENV` strip, and `classify` (daemon down, gone, stopped). A fake docker script also exists: `htui_agent::docker::testkit::FakeDocker`. htui-orch already imports both (`target/docker.rs:21`). T3's new `trait DockerCli`, `SystemDocker` and `fake::FakeDocker` would collide by name and duplicate this code. D3 also lacks the "daemon down" state that `classify` already covers.
- **F4. Driven runs already have their own verify path.** They verify through `RunPlace.verify` (`ChannelVerifier`, `target/verify.rs`), and their `command_run` goes through a `CommandShell` (`PlacedShell`). Every verify goes through the single `Engine::verify` (`engine.rs:7497`, request built at `:7524`), including `accept_artifact`'s (`:2996`).
- **F5. `htui worker` has its own `RunRuntime`** (`/home/mluigi/projects/htui/crates/htui/src/worker_cmd.rs:146-150`), outside `spawn_hosted`. T5 does not wire it, so a worker-executor box would refuse every run with components (`no_component_ops`).
- **F6. More `EngineParts` literals now.** Beyond T4's list there are `tests/it/{docker_live.rs:234, target_docker.rs:136, target_steps.rs:101}`. The rest moved: `conformance.rs:25102`; `engine.rs:13836, 13932, 16874, 16980, 20419, 23809`; `runtime.rs:1517`. Other moves: `run_to_rest` prepare call is now `engine.rs:5307`, `env_plan.apply` is `:11696`, `with_targets` `runtime.rs:1864`, `Kit.targets` `:1368`, `engine()` `:1495-1519`, `spawn_hosted` `store_worker.rs:4125`, `prepare_stage` `engine/target.rs:235`.
- **F7. MOD-118 moved the key pins.** `CATALOGUE.len()` is **273** already (`keys/catalogue.rs:3725`), so D14 becomes 273 → 274 at position 273. The act must also join `WORKSPACES_COMPONENTS_WITHOUT_SUBTABS` (`keys/views.rs:1497`, MOD-118 R1 F3), not only `WORKSPACES_COMPONENTS`.
- **F8. The tool host's scrubber cannot see run secrets.** `command_run` output is masked by the host-wide scrubber (`htui-mcp/src/host.rs:445`, prefix rules only), never the walk's `RunSecrets`. A password put in a shell's env would come back unmasked from `printenv`.

### Design Decisions

- **Shared decisions D3 (docker calls), replaced.** Reuse `htui_agent::docker::cli::DockerCli`. Add one method in `/home/mluigi/projects/htui/crates/htui-agent/src/docker/cli.rs`:
  ```rust
  pub async fn run_in(&self, verb: &'static str, args: &[String], cwd: &Path,
      env: &[(String, Zeroizing<String>)], strip: &[&str], timeout: Duration)
      -> Result<ExecOutput, ChannelError>;   // run_spec's build + current_dir + envs, then HTUI_OWN_ENV and `strip` removed
  ```
  The compose strip list (`COMPOSE_FILE`, `COMPOSE_PROJECT_NAME`, `COMPOSE_PROFILES`) lives in htui-orch. Errors keep `ChannelError`, and their sentences are `htui_agent::docker::{no_docker_cli, docker_unreachable}`. The htui-orch seam is renamed so nothing collides:
  ```rust
  // htui_orch::components
  pub trait ComposeCli: Send + Sync + fmt::Debug {
      fn run<'a>(&'a self, call: &'a ComposeCall) -> OpsFuture<'a, Result<ExecOutput, ChannelError>>; }
  pub struct SystemCompose { program: htui_agent::docker::target::DockerProgram /* or OnceCell<DockerCli>, located lazily */ }
  #[cfg(any(test, feature = "test-support"))] pub mod fake { pub struct FakeCompose; pub struct FakeComponentOps; }
  ```
  Use `OpsFuture` from `target/ops.rs` rather than a new `DockerFuture`. `ComposeCall { verb, args, cwd, env: Vec<(String, Zeroizing<String>)>, timeout }` gets a hand-written `Debug` that prints names only. That needs `zeroize` added to htui-orch (it is in the workspace and in htui-agent), or `env` can be a `&ResolvedSecrets`. Location: `DockerCli::locate(&ProbeEnv)` once, cached; no `which`. The T3 edit to `verify.rs` making `spawn_supervised`/`GroupGuard` `pub(crate)` is **dropped**. The T3 test file becomes `tests/it/compose_cli.rs`, and its fake script is its own: htui-agent's `FakeDocker` has no `compose` verb.
- **D9 (the engine's component step), replaced.** One helper serves three call sites. It is bound once per walk: `RunSecrets` is per `Kit`, so it is per walk or command.
  ```rust
  // /home/mluigi/projects/htui/crates/htui-orch/src/engine/components.rs
  /// Ok(Ok) = layer bound (possibly empty) or already bound in this RunSecrets; Ok(Err(sentence)) = refusal.
  pub(super) async fn components_ready(&self, row: &Run) -> Result<Result<(), String>, EngineError>;
  async fn run_instances(&self, row: &Run) -> Result<Option<RunComponents>, EngineError>;
  struct RunComponents { set: WorkspaceComponents, instances: Vec<Instance>, members: Vec<Project>, folder_row: Option<WorkspaceBoxPath> }
  ```
  Order inside `components_ready`:
  1. `self.parts.secrets.components_bound()` → return `Ok(Ok)`. This means one bring-up per walk, so the accept followed by its continued walk costs one.
  2. `row.workspace_id` is `None` → bind empty.
  3. Read the set; `NotFound` → bind empty.
  4. No instance (D2) → bind empty.
  5. `parts.components` is `None` → `Err(no_component_ops())`.
  6. Cancel check → `EngineError::Cancelled`.
  7. `Box::pin(ops.bring_up(&req))`, boxed for debug-stack headroom (pg_conformance).
  8. `Ok(up)` → `bind_components(row.project_id, up.layer)`. A foreign project here is `EngineError::Secrets`.
  9. `Err(s)` → `Err(components_failed(&s))`.

  The folder row is `workspace_box_paths(ws)` filtered by **`self.parts.box_id`**, the driving box, never `row.target_box_id`. The non-driven walk-top check "target kind not Local → refused" is dropped: by F2, non-driven runs are only `Local` or `Enrolled`, and `Enrolled` is not runnable. That removes a binding read per walk.
- **Call site 1: walk top** (`run_to_rest`, right after the `prepare_stage` call at `engine.rs:5307`). It runs when the run is `Running` and either (a) not driven, or (b) driven, on a `Local` binding, with its prepare row `Done` (a resume after prepare, so components are re-ensured and the layer re-bound). A driven non-Local run binds nothing here and warns once by name if the project gained instances after prepare. On a refusal, a new `components_refusal(row, s)` does `end_run(Failed, Some(s))`, then `cancel_unsettled(&row, None)` for rows a resume or recovery left live, then `cleanup_walk(run)`, and returns `Rest { run: Failed, .. }`. This mirrors `settle_walk` steps 2 and 4, so no step row stays `running` after a refusal on recovery.
- **Call site 2: `prepare_stage`** (`engine/target.rs`), for driven runs only.
  - (i) Right after the `binding` read and **before `targets.open`**: if `binding.target.kind != Local` and `run_instances` is non-empty → `prepare_refusal(&row, stage, &components_not_on_target(kind))`. Nothing is opened or seeded on the target.
  - (ii) After the seed loop and before `pass_step`, for `Local`: `components_ready(&row)`. `Err(s)` → `prepare_refusal(&row, stage, &prepare_refused(&binding.target.name, &s))`.
  - Resume: the `Stopped`/`Running` re-entry runs (ii) again; it is idempotent. The `Done` early return is handled by call site 1(b).
- **Call site 3: `accept_artifact`** (`engine.rs:2952`), after `secrets_ready` and before `take_lease`. A refusal becomes the new `EngineError::Components { run, reason }`: nothing is written and the accept can be retried, the same shape as a `Secrets` refusal. Per the enum-variant memory, T4 lists every exhaustive `match` on `EngineError` (`command.rs:399`) across htui-orch, htui-worker and htui.
- **D8, the OQ6 part, replaced.** The layer is exposed as one value type, not a raw map:
  ```rust
  // /home/mluigi/projects/htui/crates/htui-orch/src/secrets.rs
  #[derive(Clone, Default)] pub struct StepEnv { env: Arc<BTreeMap<String, String>>, mask: Option<Arc<MinimalScrubber>> }
  impl StepEnv { pub fn as_map(&self) -> &BTreeMap<String, String>; pub fn mask(&self) -> Option<&Arc<MinimalScrubber>>; pub fn is_empty(&self) -> bool; }
  // PartialEq/Eq on `env`; Debug prints key names only, never values.
  impl RunSecrets {
      pub fn bind_components(&self, project: ProjectId, layer: ComponentLayer) -> Result<(), SecretError>; // OnceLock; mask built here once
      pub fn components_bound(&self) -> bool;
      pub fn component_env(&self) -> StepEnv;   // vars, then password project_vars over them
  }
  ```
  `env_for` is untouched. The three consumers:
  - **Agent sessions.** At `engine.rs:11696`, **after** `plan_mcp`/`plan_env`, which keep reading the unmerged R-SEC-2 map, so a component var never satisfies an MCP `Secret`. Then `let mut layered = component_env().as_map().clone(); layered.extend(env); env = layered; env_plan.apply(&mut env);`. Clashes are warned once by name. Precedence stays component < resolved < presets.
  - **Verify commands.** `VerifyRequest` gains `pub env: StepEnv`, set in `Engine::verify` (`:7524`) as `self.parts.secrets.component_env()`. That one spot covers the node, fan-out and accept verifies. `ShellVerifier::spawn_and_wait` adds `.envs(env)` **before** its `HTUI_OWN_ENV` removal loop (`verify.rs:389`). `ChannelVerifier` ignores `env` and says so in its doc: docker kinds are refused at prepare, and a Local driven place is `None`, so `ShellVerifier` runs it. Output is already remasked with `parts.scrubber` (`:7550`), which is the `RunSecrets` whose `Scrubber` impl layers the component mask. 13 literal sites take `env: StepEnv::default()`.
  - **`command_run` / `command_start` shells.** Do **not** add a field to `ToolScope` (about 70 literals). Add a default trait method instead:
    ```rust
    // htui_orch::tools::ToolHost
    fn open_step(&self, scope: ToolScope, shell: Option<Arc<dyn CommandShell>>, env: StepEnv)
        -> Result<ToolLease, ToolHostError> { let _ = env; self.open_placed(scope, shell) }
    ```
    The engine's `open_tools` calls `open_step`. `McpHost` overrides it and stores `env` on `Session`. The session scrubber becomes the host's layered with `env.mask()` (F8). `SharedToolHost` (`store_worker.rs:~4170`) **must forward** it; a test pins that. In htui-mcp, `Runner` carries `env`. `verify.rs` gains `pub async fn run_shell_in(command, cwd, env: &BTreeMap<String,String>, budget, stop, sink)`, and `run_shell_with` delegates to it with an empty map, so its signature does not move. `env` is applied before the `HTUI_OWN_ENV` strip. `PlacedShell` ignores `env`, for the same reason as `ChannelVerifier`.
  - **Chats** outside a run call `open`/`open_placed` and get nothing.
  - **Q-B (maintainer).** OQ6 calls it "the non-secret component env layer". We read that as D8's layer: URL/port vars plus the password `project_var`s, masked. If it means URL/port vars only, `StepEnv` would carry no passwords and the mask goes away.
  - **Q-C (maintainer).** A promoted step's chat (`agent_worker.rs:1335`, `open_chat_lease`) continues a run step but runs no walk. Recommendation: it stays out in M3, named in Notes for later.
- **T3 signatures for `BringUp` / `ComponentOps`, replaced.**
  ```rust
  pub struct BringUp<'a> { pub run: RunId, pub project: &'a Project, pub set: &'a WorkspaceComponents,
      pub instances: &'a [Instance], pub members: &'a [Project], pub folder_row: Option<&'a WorkspaceBoxPath> }
  pub trait ComponentOps: Send + Sync + fmt::Debug {
      fn bring_up<'a>(&'a self, req: &'a BringUp<'a>) -> OpsFuture<'a, Result<ComponentsUp, String>>; }
  ```
  - `members` holds the full `Project` rows of the bound members that use any of the instances. D5's ensure and adopt step needs their `secret_scope`, and `ComponentProject` only has `bound: bool`. With `members`, `LocalComponents` needs **no store handle**, which matters for `htui worker` (its store is a `PgStore`, not htui's `Writer`).
  - `folder_row` is the `WorkspaceBoxPath` row, because `workspace_folder` takes the row.
  - Nothing target-specific is added. For a Local driven run the compose runs on the driving box, from that box's workspace folder `.htui/`, under the workspace's own compose project `htui-<id8>`. That is the same instance the TUI's `Space` starts, which is intended. The target clone dir plays no part.
  - `Notes for later` changes: docker and ssh targets would need a per-run compose project and network reachability, not just a different `ComponentOps`.
- **D1 / D10, crate boundaries.** These hold: htui-orch depends on htui-core and htui-agent only. `ComponentOps`, `StepEnv` and the compose seam live in htui-orch. `run_env`/`instance` live in htui-core. `ComponentHost`/`LocalComponents` (keyring, Infisical, `write_set_files`) live in htui. htui-worker only gets `with_components(Arc<dyn ComponentOps>)`. htui-mcp sees `StepEnv` through htui-orch. `WorkerStore: ComponentStore` is confirmed: the only implementors are MemStore (`store/worker.rs:1100`), PgStore and Writer, and all three already implement `ComponentStore`.

### Files to Create

| File | Purpose | Priority |
|---|---|---|
| `/home/mluigi/projects/htui/crates/htui-orch/src/components.rs` | `ComposeCli`, `SystemCompose`, compose verbs, `ComponentOps`, `BringUp`, sentences (adds `components_not_on_target(kind)`; drops `components_target_unsupported`), `fake::{FakeCompose, FakeComponentOps}` | T3 |
| `/home/mluigi/projects/htui/crates/htui-orch/src/engine/components.rs` | `components_ready`, `run_instances`, `components_refusal` | T4 |
| `/home/mluigi/projects/htui/crates/htui-orch/tests/it/compose_cli.rs` | was `docker_cli.rs`; fake compose script via `write_executable` | T3 |
| `/home/mluigi/projects/htui/crates/htui-orch/tests/it/components_run.rs` | T4 cases plus the additions below | T4 |

### Files to Modify (beyond the draft's lists)

| File | Changes | Priority |
|---|---|---|
| `crates/htui-agent/src/docker/cli.rs` | `DockerCli::run_in` (cwd, env, extra strip) | T3 |
| `crates/htui-orch/src/secrets.rs` | `StepEnv`, `components_bound`, layered `Scrubber`, `Debug` `component_keys` | T3 |
| `crates/htui-orch/src/verify.rs` | `VerifyRequest.env`; `ShellVerifier` envs; `run_shell_in`; **no** `pub(crate)` changes | T3 |
| `crates/htui-orch/src/target/verify.rs` | `ChannelVerifier` ignores `env` (doc line) | T3 |
| `crates/htui-orch/src/tools.rs` | `ToolHost::open_step` default method | T3 |
| `crates/htui-orch/src/engine.rs` | walk-top call (`:5307`); `accept_artifact` call; session merge (`:11696`); `open_tools` → `open_step`; `Engine::verify` env; `EngineParts.components` | T4 |
| `crates/htui-orch/src/engine/target.rs` | kind refusal before `targets.open`; Local `components_ready` before `pass_step` | T4 |
| `crates/htui-orch/src/command.rs` | `EngineError::Components { run, reason }` plus every exhaustive match | T4 |
| EngineParts literal sites (F6 list, including `docker_live.rs`, `target_docker.rs`, `target_steps.rs`) | `components: None` | T4 |
| `crates/htui-mcp/src/host.rs`, `tools/command.rs`, `tools/command_async.rs` | `open_step` override; `Session.env`; layered scrubber; `Runner` → `run_shell_in` | T4 (htui-mcp is a new crate in the task's file set) |
| `crates/htui/src/store_worker.rs` | `SharedToolHost::open_step` forwards; `spawn_hosted` wiring (`:4125`) | T5 |
| `crates/htui/src/worker_cmd.rs` | `.with_components(Arc::new(LocalComponents::new(ComponentHost::production(Some(source)))))` beside `with_secret_source` (`:150`) | T5 |
| `crates/htui/src/components.rs` | `write_set_files` exposed over the existing private `write_set_with`. Its own `workspace_lock` stays inside; the host's compose lock is taken **after** the file write (no re-entry) | T5 |
| `crates/htui/src/keys/{catalogue,views}.rs` | pins 273 → 274; both components stacks | T6 |

### Data Flow

1. The walk opens and `prepare_stage` runs. Driven non-Local runs with instances are refused before `open`. Driven Local runs get `components_ready` after their seeds.
2. Walk top: `components_ready`, skipped if already bound. `run_instances` reads the set, the instances, the bound members' `Project` rows and this box's folder row through `WorkerStore`.
3. `ComponentOps::bring_up` → `LocalComponents`: write the files, take the lock, `ps`, ensure passwords, `up` with env only, `ps`. It returns `ComponentLayer`.
4. `RunSecrets::bind_components` stores the `StepEnv` and its mask.
5. Sessions get vars < passwords < `env_for` < presets. Verify gets `VerifyRequest.env` and is remasked by `RunSecrets`. `command_run` gets `open_step(env)` → `Session` → `run_shell_in`, masked by host plus layer.
6. Recovery, resume and gate answers: a new `Kit` means a fresh bind → `ps`, then `up` only for what is missing. `accept_artifact` binds first, and its continued walk skips.

### Build Sequence (dependency order; T1 → (T2 ∥ T3) → T4 → T5 → T6 is unchanged)

1. **T3** adds: `DockerCli::run_in` (htui-agent unit tests: `run_in_sets_cwd_and_env_and_strips_compose_vars`, `run_in_never_passes_a_value_in_argv`); `StepEnv`; `VerifyRequest.env` with `shell_verifier_sees_the_component_env`; `run_shell_in` with `run_shell_in_layers_env_under_the_own_strip`; `ToolHost::open_step`. Check line `cargo test -p htui-agent --all-features --lib -- docker::cli::`, plus `gate.sh --only doc`, since pub docs move.
2. **T4** adds these tests: `a_driven_docker_run_with_components_is_refused_before_open` (no `open`, no seed recorded); `a_driven_local_run_brings_up_after_seeds_before_prepare_passes` (needs a Local-kind driven fixture, see below); `a_resumed_driven_local_run_rebinds_after_prepare_done`; `a_refusal_on_recovery_leaves_no_running_step`; `accept_verify_gets_the_component_env`; `a_refused_accept_writes_nothing`; `command_run_sees_the_component_env_and_masks_the_password` (htui-mcp it); `shared_tool_host_forwards_open_step` (htui).
   - The fixture: `FakeOrchestrator::driven()` writes a **Docker** binding (`fake.rs:3675`), so add `driven_with_kind(TargetKind::Local)`.
   - T4's check lines also run `cargo test -p htui-mcp --all-features --test it tools_command::`.
3. **T5** adds `worker_cmd` wiring and `bring_up_reads_members_not_the_store`. `ComponentHost::production` locates docker lazily through `DockerCli::locate`.
4. **T6**: F7 pins.
5. **Docs**: rewrite OQ5/OQ6 as decided (walk top and prepare; every run step), drop "follow-up item", and add Q-A, Q-B and Q-C as open questions. Update the Summary sentence "(a driven run with components is refused at its prepare stage)" to "driven runs on a Local target start them at prepare; other kinds are refused there". The Risks row "EngineParts gains a field: 12 literals" becomes 15 sites (F6). Add the Risks row "a workspace folder missing on the walking box fails every run with components; the sentence names the folder".