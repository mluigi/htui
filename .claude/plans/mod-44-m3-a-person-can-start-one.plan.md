# Plan: MOD-44 M3 — A person can start one

**Source PRD**: `.claude/prds/mod-44-container-execution.prd.md`
**Selected Milestone**: 3 — A person can start one
**Complexity**: Large
**Status**: complete (2026-11-24): T1-T9 `adbac530`..`a33a8050`, review R1 `83f30715`..`cd3bb4d2`, gate green 11,155/11,155. Re-fact-checked and amended 2026-11-24 against `dbc5db79` (see Amendments).

**Against what**: M1 committed in full (`995331da`, T1–T8: `git log --oneline main..HEAD`), M1's plan
(`.claude/plans/mod-44-m1-container-channel-and-box.plan.md`, P1–P18) and M2's plan
(`.claude/plans/mod-44-m2-agents-in-the-container.plan.md`, P19–P36, Q-1..Q-3 answered: M2 was widened, so a driven
run is never refused for its phases). **M2 is not built.** Every task here starts after M2's T11. These are the M2
names this plan relies on; the implementer checks each against M2's committed code before the task and adapts this
text mechanically, but the decisions stand:

- `RUNNABLE_KINDS` holds `Docker` on Linux (M2 P34). `TargetKind::Docker.owner()` is left to M3 (M2 P34: "M3 repoints
  it").
- `htui_orch::target::docker::{production_targets, ProductionTargets, UnreachableTargets}` (M2 P32, T9).
- `Engine::place_of`, `binding_of(run)` in `engine/target.rs`, `RunPlace`, `TargetSession` (M2 P19, P28, T8).
- `ToolHost::open_placed` and `PlacedShell`. The `command_run` row keeps `box_id` = this box and this box's class
  limits (M2 P29a).
- Excerpt roots for a driven run come from snapshots (M2 P29b).
- `RunRuntime::with_docker_cli` (M2 P32) and `run_host_sweep` (M2 P33).
- M2 leaves `docs/htui-mcp.md` ("The socket", "Troubleshooting") and `docs/htui-cli.md` to M3 (M2 "Files to
  change").

**Routing**: PRD path, ultracode for implement, in the `hr/MOD-44` sandbox, which has **no `docker` binary**. The
form's probe is tested over M1's `FakeDocker` with the real `htui` binary as its helper (M1 T5's shape). One live case
is owed on the host (T4).

## Maintainer answers and open questions

- **Q-1 (maintainer, answered 2026-11-19: Settings › Prompt, the recommendation) — where the `collect_confirm_paths` field lives.**
  - D1 lists it with the Targets form. But it is a key of `project.settings`, read per project
    (`crates/htui-core/src/model/collect.rs:262`, `:273`). Every other project-settings key is written through one
    seam: `SettingKey`, `validate` and `StoreRequest::SetSetting` (`crates/htui-core/src/prompt/settings.rs:208`,
    `:689`; `crates/htui/src/store_worker.rs:997`). Settings › Prompt draws a row for each key whose spec admits the
    `Project` rung, with no further code (`crates/htui/src/prompt_settings.rs:126` `project_keys`). The project's
    other run-ending key, `integrate`, is edited there (MOD-133).
  - **Recommendation:** add `collect_confirm_paths` as a project-only `SettingKey`, edited on the project rows of
    Settings › Prompt (P44). The Targets section's detail names it in one line ("what a collect asks you to confirm:
    Settings › Prompt › <project> › collect_confirm_paths"). The Targets section is per box, not per project, and a
    field there would need a project picker that MOD-123 then redesigns.
  - **Alternative:** a `c` act in the Targets section that edits the setting of a project chosen from the open
    workspace's projects. That adds a picker, one more `Act` and two snapshots.
  - The plan is written to the recommendation. Only T1 depends on the answer: under the alternative, T1's registry
    half stands and its UI half moves into T5.

PRD open questions: none left (M1 settled naming, recovery, the clone and install; M2 settled the token).

## Summary

1. **Settings › Targets, the minimal form (D1).** One new section, appended last. It lists this box's targets with
   their status and why. `n` adds a docker target from a name and an image, `p` probes it, and `d` retires it after
   a y/n question. The selected target shows its container box, digest, agents and, for an agent not logged in, the
   exact login command (D4, M1 P14). Every key is a `keys.toml` act (P37–P43).
2. **`collect_confirm_paths` gets its writer**: a project-only `SettingKey` of a new path-list kind, edited in
   Settings › Prompt (Q-1, P44).
3. **The pickers warn.** The Workspaces target picker shows each target's status. A runnable target that is not
   `ready` carries a note before it is chosen and a warning when saved. `TargetKind::Docker.owner()` names the
   Windows follow-up (P45).
4. **The pre-enqueue tag filters judge each item on its own target box**: auto mode's admission, the queue overlay's
   "missing tags" and the Backlog's "ready here" filter. One resolver shared with `enqueue_with` gives each item's
   box (P46).
5. **The walk's remaining reads follow the run's target box**: candidate rows at selection, the resume
   re-resolve, and the box profile in the prompt and the `box_profile` tool. Lease, adoption, resume ownership,
   notes, landing and command records stay on the driver (P47, P48).
6. **Docs and close-out**: `docs/htui-docker.md` (new), README, `docs/htui-worker.md`, `docs/htui-mcp.md`,
   `docs/htui-cli.md`, `docs/htui-keys.md`; HANDOFF notes and the two follow-up items (bookkeeping section).

## Shared decisions

Every brief carries this section.

### From the PRD, M1, M2 and their neighbours

| D | What M3 does with it |
|---|---|
| D1 | A minimal Targets section (P37–P43). Picking a target at a level stays with the Workspaces picker (`Setup::target_choices`, `crates/htui/src/workspace_setup.rs:664`); M3 adds its status note (P45). MOD-123 redesigns both. |
| D3 | Linux only. On another OS the section still lists targets, but `n` and `p` refuse with M1's `not_linux()` (`HostUser::current`, `crates/htui-agent/src/docker/container.rs:41`). |
| D4 | The login command is derived on every read from the child box's `unauthenticated` rows. It is never stored (P40). |
| M1 P12 | `record_target_probe` moves `target.updated_at`, so the retire question's token can go stale; the section re-reads and asks again (P41). |
| M1 P13 | The probe is `probe_target` + `record_probe` (`crates/htui-agent/src/docker/probe.rs:102`, `:365`), run off the UI thread (P39). |
| M1 P15, Q-1 | No install verb. The image carries its agents, or the person installs them from the login shell. The follow-up is filed at close-out. |
| M2 P29a | `command_run` rows and the verify record keep `box_id` = this box and this box's class limits. The container shares this box's CPU, and the class queue is this box's (P47). |
| M2 P29b | A driven run's excerpt roots are snapshots, so the walk's `repo_box_path` read for excerpts is already off this box (P47). |
| M2 P34 | M3 repoints `TargetKind::Docker.owner()` to the Windows follow-up (P45). |
| MOD-130 | "Target setters should warn before saving a kind that cannot run" (`docs/decisions/mod/mod-130.md:131-133`): P45. |
| R-AGT-5 | No agent name anywhere in code; `htui-agent`'s extensibility test also forbids the literal `zeta`. |
| Every key | Through `keys.toml` (the `Act` catalogue): no hardcoded key, no reserved key. The catalogue count is pinned (P43). |

### Decisions this plan takes

- **P37 — the section.**
  - `TargetsSection` (`crates/htui/src/ui/tabs/settings/targets.rs`, `SectionId("targets")`, title `Targets`) is
    registered **last** in `register_all` (`crates/htui/src/app/mod.rs:78-100`), after Logging, with the file's
    comment style ("Last (MOD-44 M3, P37): appending moves no existing section's line").
  - It lists every **non-retired** target, `local` ones included, sorted as `ReadStore::targets` returns them (name,
    then id). A retired target is not listed: no verb un-retires one.
  - Layout mirrors Settings › Boxes: the list on the left, the selected row's detail on the right. The selection is
    kept by id across reloads (`boxes.rs:795` `replace`).
  - **List row**: `<name>  <kind>  <status>`, with `probing…` in place of the status while that target's probe
    runs.
  - **Detail rows**, in order:
    - `kind`;
    - `image` (the locator's `image`, `—` for other kinds);
    - `digest` (`sha256:` + the first 12 hex, or `not probed`);
    - `status` and its why (P42);
    - `container` (the child box's hostname, or `none yet`);
    - `parent` (the host's hostname, with `(this box)`);
    - `last probe` (time, or `never`);
    - `agents` (one line per child `agent_box` row: `<agent name>  <probe status>`);
    - `logins` (P40);
    - `collect asks` (Q-1's pointer line).
  - A `local` target is read only: its detail says `this machine's own target; probe it in Settings › Boxes`.
  - A docker target whose host is another machine is read only: `n` is unaffected; `p` and `d` refuse with
    `target <name> belongs to box <host>; manage it there`.
  - **Offline** (no writer), the list comes from the cache read as Boxes does, and `n`, `p` and `d` refuse with the
    house offline sentence.
- **P38 — add a docker target: two store calls, one request.** `StoreRequest::AddDockerTarget { name, image }` is
  served by `target_settings::serve` on the store worker:
  1. **Validate.** The image is trimmed and must be 1..=512 bytes with no whitespace or control character
     (`image_refused`). Everything else about the reference is docker's to answer at the probe. The name is the
     store's own `target_name_refusal` rule. On a non-Linux build the request refuses with `not_linux()`.
  2. **Create.** `create_target(NewTarget { id: TargetId::new(), name, kind: Docker, locator })`, where the locator
     is `DockerLocator { image }.to_value()`, a new serialiser beside `DockerLocator::of` (T2).
  3. **Attach.** `attach_child_box(NewChildBox { id: BoxId::new(), parent: this box, hostname, target })`. The
     hostname is the target's name, or `<name> (container)` when that equals the parent's hostname: the PRD wants a
     hostname distinct from the parent's, and the store allows duplicates (`0005_box_identity.sql:15`).
  4. **On an attach failure**, best effort `delete_target(id)` (it has no runs and no level names it), then answer
     `Failed` with the attach sentence. If the delete fails too, the row stays unbound, and P39 step 2 repairs it at
     its first probe.
  - The reply is `StoreReply::Targets(snapshot)` with the new row selected (`added: Some(id)`).
  - The add does **not** probe. The row reads `unprepared · never probed · p probes it`, and probing stays one key,
    because a probe can take minutes (a pull).
- **P39 — probe: a store request served by the agent runtime.** This mirrors `ProbeBox` (`store_worker.rs:308`;
  `agent_worker.rs:1568`, `:1953`, `:3563`).
  - `StoreRequest::ProbeTarget(TargetId)` → `StoreReply::TargetProbed(Box<TargetProbeReport>)`.
  - `TargetProbeReport { target: TargetId, name: String, outcome: Result<ProbedTarget, String>, login:
    Vec<LoginHint> }`, with `ProbedTarget { status: TargetStatus, agents_written: usize }`, and `status_line()` for
    the shell (beside `BoxProbed`'s at `crates/htui/src/app/update.rs:685`).
  - **Before spawning**, `AgentRuntime::probe_target` refuses:
    - offline (`REGISTRY_ON_SERVER_ONLY`);
    - an unregistered box;
    - another target probe in flight (`TARGET_PROBE_RUNNING`): one slot per process, `AgentRuntime.target_probe`,
      apart from the box-probe slot;
    - an unknown or retired target, the store's sentence;
    - a kind other than docker (`probe_kind_refused(name)`: "only a docker target is probed here; a machine's own
      target is probed in Settings › Boxes");
    - a host other than this box (P37's sentence).
  - **`run_target_probe`**, spawned under `answering("target probe", …)`, replies exactly once:
    1. Read the target and `boxes()`.
    2. **Repair**: an unbound docker target is attached first, as P38 step 3 does.
    3. `binding = TargetBinding { target, bound: child row, host: this box's row }`.
    4. `host = DockerHost::on_this_box(box_id, &probe_env)` (T2). That is `HostUser::current()`, then
       `DockerCli::locate`, or the runtime's injected `with_docker_cli`, then the helper, `current_exe()`
       canonicalised as M2 P24 does.
    5. `ProbeRequest`, with:
       - `spec_overlay` the `box_probe::spec::SETTING_KEY` app setting (as `run_box_probe` reads it);
       - `agents` the **enabled** registry rows;
       - `existing` = `backend.agent_boxes(child)` (`crates/htui-store/src/backend.rs:645`);
       - `scratch` a `tempfile::tempdir()`;
       - `now`.
    6. `outcome = probe_target(&host, &req)`. If step 4 failed, `outcome = Err(why)`, so a missing docker CLI or
       a non-Linux build is recorded on the target as its `probe_error`. The row then reads `unreachable · <why>`,
       which is the fact the person needs.
    7. `record_probe(writer, &host_or_none, …)`. When step 4 failed there is no `DockerHost` to pass, so the task
       writes `record_target_probe(Failed { error })` directly.
    8. Reply.
  - The section clears `probing`, re-reads `Targets`, and puts the outcome in its notice. A `Failed { request:
    "probe_target" }` clears it too.
- **P40 — login hints on every read.** T2 adds `pub fn login_hints_for(program: &Path, user: HostUser, binding:
  &TargetBinding, rows: &[AgentBox], agents: &[Agent]) -> Vec<LoginHint>` beside `login_hints`, which becomes a
  call to it with `host.cli().program()` and `host.user()`.
  - The `Targets` read calls it with `Path::new("docker")`: the command a person types, not this process's
    resolved path. A read never locates docker.
  - The `TargetProbed` reply carries `TargetProbeSummary.login` as M1 builds it.
  - When `HostUser::current()` fails (non-Linux) there are no hints.
  - Rendered one per agent under `logins`: `<agent name>  run: <command>`, then M1's own trailing text. A target
    with every agent logged in shows `logins  all logged in`. A long line wraps in the detail column and is never
    cut (the command must be copyable).
- **P41 — retire.**
  - `d` asks `retire target <name>? Its container box stays listed in Settings › Boxes; the logins volume
    htui-home-<id> is kept.` followed by `asked(…, answers(keys, views::TARGETS_CONFIRM))`, as Qdrant asks
    (`qdrant.rs:852`).
  - `y` sends `StoreRequest::RetireTarget { id, expected: target.updated_at }`, served by `retire_target`
    (`traits.rs:3769`):
    - `Applied` re-reads;
    - `Stale` answers `TargetsStale(snapshot)`, so the question closes and the notice is `changed_elsewhere`,
      mirroring Boxes' `on_stale` (`boxes.rs:845`);
    - `target_in_use` arrives as `Failed`, and its sentence is the notice (it names the levels to change).
  - Retire removes nothing in docker. Run containers already go with their runs (M1 `release`, the sweep). The
    home volume is the person's logins, so it is documented, not deleted (`docker volume rm htui-home-<id>`).
  - No delete verb: `delete_target` stays the add's rollback only.
- **P42 — the status and its why** (`target_settings::why(target, bound, host) -> String`, a pure function over
  `status_with(RUNNABLE_KINDS, …)` in the same first-match order, `target.rs:517`):
  - `Planned` → `planned · runs once <owner> lands`;
  - `Unprepared` with no bound box → `no container box yet · <p> probes it`;
  - `Unprepared` never probed → `never probed · <p> probes it`;
  - `Unreachable` with a probe error → the error's first line;
  - `Unreachable` with no `docker` tag on the host → `this box has no docker tag · probe it in Settings › Boxes`;
  - `Ready` → `ready · probed <age>`.

  `<p>` is the first chord of `TargetsProbe` through the section's stack (`keys.label`), and is dropped when
  unbound.
- **P43 — keys.**
  - A new context `SettingsTargets`, table `settings.targets`, heading `in Settings > Targets`
    (`crates/htui/src/keys/catalogue.rs:95`, `:192`, `:254`, `:~310`).
  - Four acts:

    | Act | Name | Default | Help |
    |---|---|---|---|
    | `TargetsProbe` | `probe` | `p` | probe |
    | `TargetsRetire` | `retire` | `d` | retire |
    | `TargetsNextField` | `next_field` | `tab`, `down` | next field |
    | `TargetsPrevField` | `prev_field` | `backtab`, `up` | previous field |

  - `n` is `Common::New` and `r` is `Common::Reload`, through the stack's `Common` layer.
  - Stacks (`keys/views.rs`), each also in `VIEW_STACKS`, `DELEGATES` (`SETTINGS_TAB_RS`) and `stack::DECLARED`
    (appended at the end):
    - `TARGETS_BROWSE`: `[TargetsProbe, TargetsRetire]`, then `SETTINGS`, `Layer::only(Common, &[New, Reload,
      Dismiss])`, `LIST`, `HISTORY`, `GLOBAL`;
    - `TARGETS_FORM`: `[TargetsNextField, TargetsPrevField]`, then `FIELD`;
    - `TARGETS_CONFIRM`: `CONFIRM`.

    Each is modelled on its Boxes or Hierarchy sibling (`views.rs:600-649`).
  - The catalogue pin moves by **+4** (267 at `HEAD`, `catalogue.rs:3586`, with a comment line
    `MOD-44 M3 P43: settings.targets, 271`). `ALL` and `position` are extended, and `docs/htui-keys.md` is
    regenerated (`cargo run -q -p htui -- --default-keys --print-keys`).
  - `d` under `settings.targets` does not clash: `Common::Delete` is not in the stack.
- **P44 — `collect_confirm_paths` in the registry (Q-1).**
  - `SettingKey::CollectConfirmPaths`, key and project key `collect_confirm_paths`, in key byte order, so it becomes
    discriminant **2**, between `box_hostname` and `compete_fan_out`, and every later discriminant moves by one.
    `ALL` and `SPECS` become `[_; 19]`, and "eighteen" becomes "nineteen" (`settings.rs:195`, `:301`, `:2043`).
  - The spec: `kind: SettingKind::PathList` (new), `rungs: Rungs::PROJECT`, `min 0`, `max 64` (entries), unit
    `paths`, doc "Extra paths a collect of a run from a container target asks you to confirm before they reach this
    box."
  - `validate`'s `PathList` arm accepts a JSON array of at most 64 strings, each:
    - 1..=4096 bytes, with no control character;
    - not absolute (no leading `/` or `\`, no `X:`);
    - with no `..` component;
    - not a duplicate.

    A trailing `/` is kept: it names a directory, as `target_collect.rs:603` uses `ops/`. `null` is refused, since
    clearing is `ClearSetting`. The reader (`collect.rs:273`) accepts a superset of this, so nothing written is
    refused at collect.
  - **Settings › Prompt**:
    - the editor's text is the list joined by `, `;
    - `Enter` splits on `,`, trims each part and drops empty parts;
    - an empty text clears the key, as every row does.

    The `PathList` arms go in `prompt.rs`'s matches at `:817` (parse), `:1437` (display: the list or `none`),
    `:1457` (unit) and `:1472` (range text `up to 64 paths · rungs project`). A path holding `,` cannot be entered
    here, which is documented.
  - `Defaults::value_of` (`settings.rs:134`) answers `[]` for it.
- **P45 — the pickers warn; the owner moves.**
  - `TargetChoice` (`workspace_setup.rs:93`) gains `status: TargetStatus` and `why: Option<String>` (P42's
    sentence, `None` when `Ready`). `target_choices` reads `boxes()` once to build each binding.
  - In `open_targets` (`workspaces/mod.rs:1365`):
    - a planned kind stays disabled with its note, as today;
    - a runnable target that is not ready is **enabled** and its row carries the why as its note.
  - Choosing it saves, and the tab's notice then says `default target of <workspace> is <name>, which is
    <status>: runs there are refused until it is ready (<why>)`. That is the warning before the person relies on
    it, and the row note was the warning before the save. A `local` target is always ready, so the existing
    `target_picker_100` snapshot does not move.
  - `TargetKind::Docker.owner()` (`target.rs:380`) answers `"MOD-184"`, the Windows follow-up (bookkeeping B1, done: MOD-184 filed `bc1effa7`) on every
    build: it is read only where `docker` is not runnable. macOS shares it until a macOS item is filed (D3). The
    per-OS pin M2 T10 writes in `every_kind_but_local_is_planned_in_this_build` moves with it.
- **P46 — the pre-enqueue filters, per item, on the item's target box.**
  - **The resolver** is a new `crates/htui-orch/src/target/resolve.rs`:
    ```rust
    /// The cascade `enqueue_with` resolves for an unpicked start of `item` from `workspace` (MOD-130 M2 P11).
    pub async fn cascade<S: WorkerStore + ?Sized>(store: &S, app: &BTreeMap<String, Value>, item: &Item,
        project: &Project, workspace: Option<WorkspaceId>, workflow: Option<TargetId>)
        -> Result<ResolvedTarget, EngineError>;
    /// Each item's box the work runs on (`runs_on`), reading each project, graph and binding once.
    pub async fn target_boxes<S: WorkerStore + ?Sized, G: GraphSource + ?Sized>(store: &S, graphs: &G,
        app: &BTreeMap<String, Value>, here: BoxId, workspace: Option<WorkspaceId>, items: &[ItemId])
        -> Result<BTreeMap<ItemId, BoxId>, EngineError>;
    ```
    - `Engine::cascade_target` (`engine.rs:1922`) becomes a call to `cascade`, so the two can never disagree.
      `target_boxes` reads each item, its graph (`graph::read_graph`, whose `target_id` is the workflow level, as
      `enqueue_with` uses it at `:1558`), its project, and `target_binding`, with per-call caches by project and by
      target.
    - An item whose cascade fails to read is answered as `here`. That is today's judgement, logged at `debug`;
      `enqueue_with` refuses it properly later.
    - A local item answers `here` at the cost of its reads. The binding of the local target is cached, so a
      backlog of local items costs one graph read per item.
  - **Callers** group the items by box and call the existing store reads once per distinct box. No store trait
    changes:
    - **Auto mode** (`htui-worker/src/runtime.rs:2794` `admit`): `ready = ⋃_b { i ∈ ready_items(scope, b) | box(i)
      = b }`. The `workspace` passed to `target_boxes` is the one `admit` passes to the engine's enqueue for that
      entry. The store and graphs are the Kit's, built as M2's `run_host_sweep` builds one.
    - **The queue overlay** (`crates/htui/src/queue_overview.rs:28` `overview`):
      - the same `ready` union;
      - `missing_tags_of(items_b, b)` per box;
      - `next_is_exactly_what_admission_would_admit` (`:720`) keeps holding by construction.
      - `overview` gains the store worker's `Writer` for the resolver.
    - **"Ready here"** (`store_worker.rs:3774` `read_items`, `:3796` `runnable_here`): an item is kept when its
      target box's tags (from `boxes()`) cover its required tags. Online only. **Offline** (no writer) the filter
      judges on this box as today, and the filter chip's text is unchanged. The cache cannot resolve graphs,
      which is documented.
  - `enqueue_with`'s own tag check (`:1600`) is unchanged. It was already on the target box.
- **P47 — the walk's reads: which move and which stay.** Each site is named by function, since line numbers move
  with M2:
  - **Moves to `run.target_box_id`** (equal to `EngineParts.box_id` for every run that is not driven, so no local
    behaviour changes):
    - `walk_candidates`' `graphs.agent_boxes(box_id)` (`engine.rs:~6515`; quota and readiness in
      `select::skip_cause`, `select.rs:202`, `:248`);
    - `resume_window`'s `resolve_or_refused(.., box_id)` (`:~6202`);
    - the prompt's box section (P48).
  - **Stays on the driver**, by design: `run_start_refusal`, `runs_on` and `driver_of` inputs; claim, lease,
    `take_lease`, `adopt_runs`, `resume_run` and `wake_run`; `cancel_lease_less`; `land`'s `take_integrations`; every
    `NewNote.box_id` and `GateContext.box_id` (the note's author); `CloseOutFollowUps.box_id`.
  - **Command records** (`NewCommandRun.box_id` for the verify record and `ToolScope.box_id` for `command_run`)
    stay this box's (M2 P29a). The HANDOFF note's "command records" is answered there.
  - **Paths**: the excerpt roots are M2 P29b's.
  - **Residual, stated in the risks:** `Kit::driver`'s switched-off check (`runtime.rs:1357`) still reads this box's
    row, because `DriverFor` carries no run (M2). Selection now skips an agent switched off in the container. An
    agent switched off **here** but on in the container is refused at spawn.
- **P48 — the box a session is told about.**
  - `GraphSource` gains `async fn box_profile(&self, id: BoxId) -> Result<Option<BoxProfile>> { Ok(None) }`. Only
    `HostGraphs` (`htui-worker/src/graphs.rs`, delegating to `WorkerHost::box_profile`) and the orch fake `MemStore`
    (`fake.rs:~1850`, delegating to `MemStore::box_profile`, `mem.rs:984`) implement it.
  - For a driven run, the prompt's `box_profile` (`engine.rs:~9845`, `:~10935`) is
    `graphs.box_profile(run.target_box_id)`, falling back to `parts.box_profile` when that is `None`. A local run
    makes no read.
  - `ToolScope` gains `pub work_box_id: BoxId`, "the box the session's agent runs on: `box_profile`'s subject"
    (`tools.rs:46`). `box_id`'s doc becomes "this box: command rows, class limits and notes".
  - `open_tools` sets `work_box_id = run.target_box_id`, and every other `ToolScope {` literal sets it to its
    `box_id` (the compiler names them).
  - `htui-mcp`'s `box_profile` tool reads `scope.work_box_id` (`tools/box_profile.rs:36`).
- **P49 — docs.**
  - **`docs/htui-docker.md` (new)**, "Docker targets: an item's agents in a container on this box". It covers:
    - what it is;
    - prerequisites (Linux, `dockerd`, this box probed with the `docker` tag);
    - the image (glibc that runs this box's `htui`, `git`, `sh`, the agents; a reference Dockerfile as text,
      nothing built);
    - adding, probing and retiring in Settings › Targets;
    - logging in with the shown command, and the `htui-home-<id>` volume;
    - picking it on the Workspaces tab;
    - what a run does: prepare, steps in the container, `collect branch`, `b`;
    - secrets per exec;
    - `collect_confirm_paths`;
    - cleanup: labels `htui.box`/`htui.role`, the sweep, and removing a home volume by hand;
    - troubleshooting by sentence (P51, M1 P17, M2 P36).
  - **README**: a `Targets` row in the Settings table, and a link under "Further reading".
  - **`docs/htui-worker.md`** "Sending a run to another box": a paragraph pointing to the docker doc. Its auto-mode
    sentence "whether an entry is ready is still judged on this box" becomes "on the box its target runs on" (P46).
  - **`docs/htui-mcp.md`**: "The socket" gains the container mount (`/opt/htui/mcp.sock`, `/opt/htui/run`, the
    helper at `/opt/htui/bin/htui`; M2 P24). "Troubleshooting" gains a sandboxed or containerised agent on a docker
    target and `relay_not_mounted`.
  - **`docs/htui-cli.md`**: only what M2 changed in an envelope or a reason. Its "Internal verbs" paragraph is M1's
    and stays.
  - **`docs/htui-keys.md`**: regenerated (T5).
- **P50 — testing.**
  - The store-worker half runs over `htui::store_worker::serve(&Backend::memory(store), &req)`, as
    `box_settings.rs` does (`tests/it/box_settings.rs:43-108`).
  - The section half runs over `SectionBench` and `Harness::over(…).with_tab(SettingsTab::with_sections(vec![…]))`
    (`box_settings.rs:601-646`; `testkit.rs:792-911`).
  - The probe runs through `Harness::with_agent_runtime` and a new `AgentRuntime::with_docker_cli(DockerCli)` over
    `FakeDocker`, whose `helper` is `env!("CARGO_BIN_EXE_htui")` (M1 T5's `crates/htui/tests/it/docker_probe.rs`).
    The bind source is not read by the fake.
  - One `#[ignore]`d case joins `crates/htui/tests/it/docker_live.rs` under its lock and the `live-docker` group.
- **P51 — sentences.** One named `pub fn … -> String` each, naming the target:
  - `htui`: `image_refused`, `probe_kind_refused`, `target_elsewhere`, `TARGET_PROBE_RUNNING`;
  - `htui-orch` `target/resolve.rs`: none (it answers the store's own errors).

  No agent name, and no `zeta`.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Section with list, detail, editor, CAS | `crates/htui/src/ui/tabs/settings/boxes.rs:401` `BoxesSection`, `:640` `Mode`, `:795` `replace`, `:813` `on_boxes`, `:845` `on_stale`, `:1541` Browse `on_key`, `:2164` `stack`, `:2201` `hint_text` | selection by id, one `busy`, re-read on every write |
| Worker half of a section | `crates/htui/src/box_settings.rs:70` `snapshot`, `:86` `tree_order`, `:122` `serve`, `REQUEST_NAMES` | `Applied` → fresh, `Stale` → `…Stale(fresh)` |
| Long action through the agent runtime | `crates/htui/src/agent_worker.rs:1568` `serve_request`, `:1953` `probe_box`, `:3534` `BoxProbeArgs`, `:3563` `run_box_probe`; `store_worker.rs:3191-3214`, `:4483-4512`; `testkit.rs:331-357` | refuse before spawning, reply once, `answering` |
| Question with the confirm keys | `crates/htui/src/ui/tabs/settings/qdrant.rs:852`; `settings/mod.rs:101` `answers`, `:111` `asked` | the answers as bound |
| Field editor with next/prev | `crates/htui/src/ui/tabs/settings/hierarchy.rs:953` `open_edit`, `:1413` `submit` | Tab between fields, Enter submits |
| Keys | `crates/htui/src/keys/catalogue.rs:1543-1610` (Boxes rows), `:2997` `ALL`, `:3313` `position`, `:3586` count; `keys/views.rs:600-649`, `:1639` `VIEW_STACKS`, `:1758` `DELEGATES`; `keys/stack.rs:226`, `:410` | MOD-179's three acts |
| Docker probe from this box | `crates/htui-agent/src/docker/probe.rs:102`, `:365`, `:446`; `container.rs:41`, `:68`, `:142`, `:484`; `crates/htui/tests/it/docker_probe.rs:72` | the binding, the host, the request |
| Project setting kinds | `crates/htui-core/src/prompt/settings.rs:208`, `:434` `SPECS`, `:689` `validate`; `crates/htui/src/ui/tabs/settings/prompt.rs:470` `cycle_integrate`, `:800-818` text parse | one registry row, one validator arm |
| Target picker | `crates/htui/src/workspace_setup.rs:93`, `:664`; `crates/htui/src/ui/tabs/workspaces/mod.rs:1185-1210`, `:1365` | planned disabled, note per row |
| Cascade | `crates/htui-orch/src/engine.rs:1540-1600` (`enqueue_with`), `:1922` `cascade_target` | one read of the graph per item |
| Admission | `crates/htui-worker/src/runtime.rs:2760-2830` `admit`; `crates/htui/src/queue_overview.rs:28-100` | ready set, then missing tags |
| Tests | `crates/htui/tests/it/box_settings.rs:43-108`, `:585-670`; `insta::with_settings!` + `assert_snapshot!("demo", frame)` (`:2390`) | worker half, section half, named snapshots |

## Tasks

Every task's check also runs:
- `cargo fmt -p <crates> -- --check`;
- `cargo clippy -p <crate> --all-features --all-targets -- -D warnings` and the featureless `cargo clippy -p <crate> -- -D warnings`;
- `bash scripts/gate.sh --only doc` for a task that touches pub docs.

Several filters go after `--`.

### T1 — `collect_confirm_paths` as a project setting (P44)

- **Depends on**: none. It is independent of M2 and can start first.
- **Files**:
  - `crates/htui-core/src/prompt/settings.rs`: the variant, `ALL`, `SPECS`, `SettingKind::PathList`, `validate`,
    `Defaults::value_of`, the docs' counts, and the unit tests;
  - `crates/htui-core/src/model/collect.rs`: a doc line naming the writer;
  - `crates/htui/src/ui/tabs/settings/prompt.rs`: the four `PathList` arms and the text parse;
  - `crates/htui/tests/it/prompt_settings.rs`;
  - the five moved snapshots: `crates/htui/tests/it/snapshots/it__prompt_settings__{clamped,demo,demo_80,editor_fraction,stale}.snap`.
  - Any other exhaustive `match` on `SettingKey` or `SettingKind` the compiler names joins this task, and the commit
    says so.
- **Add**: P44 exactly.
- **Tests first**:
  - `settings.rs` units:
    - nineteen keys, strictly ascending;
    - `CollectConfirmPaths` is project-only, and the `App` rung refuses it;
    - `validate` accepts `[".envrc", "ops/"]` and `[]`;
    - `validate` refuses `null`, a number, a mixed array, an absolute path, `../x`, a duplicate, a 4097-byte entry, a
      control character and 65 entries, each with its sentence;
    - every value `validate` accepts reads back through `collect_confirm_paths` unchanged.
  - `prompt_settings::`:
    - the project row shows `none`;
    - `e`, typing `ops/, .envrc`, then `Enter` stores `["ops/", ".envrc"]` and keeps foreign keys (mirror
      `:496`);
    - an empty text clears;
    - `../x` is refused in the notice and writes nothing;
    - stale behaves as for any row.
  - **Snapshots**: the five listed move by one row; nothing else should. Run the module through insta and review
    each diff.
- **Check**:
  - `cargo test -p htui-core --all-features --lib prompt::settings::`;
  - `cargo test -p htui-core --all-features --lib model::collect::`;
  - `cargo test -p htui --all-features --test it prompt_settings::`;
  - `cargo test -p htui --all-features --lib ui::tabs::settings::prompt::`;
  - `cargo check -p htui-store -p htui-orch -p htui-worker --all-features --tests`;
  - fmt and both clippy forms on `htui-core` and `htui`;
  - `bash scripts/gate.sh --only doc`.

### T2 — Docker helpers for the form (`htui-agent`)

- **Depends on**: M2 complete (it edits M2's production builder).
- **Files**:
  - `crates/htui-agent/src/docker/container.rs`:
    - `DockerLocator::to_value(&self) -> Value` and `DockerLocator::new(image) -> Self`;
    - `DockerHost::on_this_box(box_id: BoxId, env: &ProbeEnv, cli: Option<DockerCli>) -> Result<Self, String>`
      (P39 step 4; `cli` is the injected one, else `locate`);
  - `crates/htui-agent/src/docker/probe.rs`: `login_hints_for` (P40), with `login_hints` delegating;
  - `crates/htui-orch/src/target/docker.rs`: M2's `production_targets` steps 1–3 call `on_this_box`, so there is one
    place that finds docker, the user and the helper. If M2 built them otherwise, the commit says how;
  - `crates/htui-agent/tests/it/{docker_host,docker_probe}.rs`.
- **Tests first**:
  - `to_value` round-trips through `DockerLocator::of`;
  - `on_this_box` over a `FakeDocker` program gives `cli().program()` = the fake, `user()` = `HostUser::current()`,
    and a canonical helper path;
  - `on_this_box` with no docker on an empty `PATH` is `no_docker_cli`'s sentence;
  - `login_hints_for(Path::new("docker"), …)` gives M1's pinned command with `docker` as the program, and
    `login_hints` still gives the fake's path;
  - M2's `target_docker::` cases pass unchanged.
- **Check**:
  - `cargo test -p htui-agent --all-features --test it -- docker_host:: docker_probe::`;
  - `cargo test -p htui-orch --all-features --test it target_docker::`;
  - fmt and both clippy forms on `htui-agent` and `htui-orch`;
  - `bash scripts/gate.sh --only doc`.

### T3 — The Targets worker half: read, add, retire (foundation)

- **Depends on**: T2.
- **Files**:
  - `crates/htui/src/target_settings.rs` (new): `TargetsSnapshot { here: Option<BoxId>, host: Option<BoxRow>,
    rows: Vec<TargetRow>, added: Option<TargetId>, offline: bool }`, `TargetRow { target, bound: Option<BoxRow>,
    status, why, agents: Vec<(String, ProbeStatus)>, login: Vec<LoginHint> }`, `snapshot`, `why` (P42), `serve`,
    `REQUEST_NAMES`, `image_refused`, `target_elsewhere`;
  - `crates/htui/src/lib.rs`: `pub mod target_settings;`;
  - `crates/htui/src/store_worker.rs`:
    - `StoreRequest::{Targets, AddDockerTarget { name, image }, RetireTarget { id, expected }}` and their names;
    - `StoreReply::{Targets(Box<TargetsSnapshot>), TargetsStale(Box<TargetsSnapshot>)}`;
    - routing in `try_serve` beside `box_settings::serve` (`:3302`);
  - `crates/htui/tests/it/target_settings.rs` (new; worker half) and `crates/htui/tests/it/main.rs`.
- **Add**: P37's data, P38, P40's read half, P41's request half, P42.
  - `snapshot` reads `targets()`, `boxes()`, `agents()`, and `agent_boxes(child)` per bound docker row.
  - `here` is `box_info()`.
  - `offline` is set when the backend serves from the cache, as Boxes reads it.
- **Tests first** (`target_settings::`, MemStore demo, this box probed with the `docker` tag):
  - the read lists the local target read only and no retired row;
  - add `dev`/`img:1`:
    - one target, docker, `{"image":"img:1"}`;
    - a child container box of this box named `dev`;
    - `added` set, `why` = `never probed · p probes it`;
  - add with this box's hostname as name gives a `<name> (container)` child;
  - refusals write nothing: an empty or spaced image, a taken name (the store's sentence), and offline;
  - an attach refused after the create (a store double that refuses `attach_child_box`) deletes the target, so the
    read shows no row;
  - `why` covers each P42 branch, including no `docker` tag on this box;
  - an `unauthenticated` child row gives one login hint whose command starts `docker run --rm -it`;
  - retire: `Applied` drops the row; a stale token answers `TargetsStale`; a target named by a workspace answers
    `Failed` with `target_in_use`'s sentence and writes nothing.
- **Check**:
  - `cargo test -p htui --all-features --test it target_settings::`;
  - `cargo test -p htui --all-features --lib -- target_settings:: store_worker::`;
  - fmt and both clippy forms on `htui`;
  - `bash scripts/gate.sh --only doc`.

### T4 — Probe a target from the TUI (P39)

- **Depends on**: T3.
- **Files**:
  - `crates/htui/src/agent_worker.rs`: `AgentRuntime::probe_target`, `run_target_probe`, the `target_probe` slot,
    `TARGET_PROBE_RUNNING`, `probe_kind_refused`, `with_docker_cli`, and `TargetProbeReport`/`ProbedTarget` with
    `status_line`;
  - `crates/htui/src/store_worker.rs`: `StoreRequest::ProbeTarget`, `StoreReply::TargetProbed`, and the three
    runtime lists (`:3191-3214`, `:4483-4512`);
  - `crates/htui/src/testkit.rs`: `Harness::drive`'s list (`:331-357`) and a `with_docker_cli` pass-through;
  - `crates/htui/src/app/update.rs`: the status line beside `BoxProbed`'s (`:685`);
  - `crates/htui/tests/it/target_settings.rs` (probe cases);
  - `crates/htui/tests/it/docker_live.rs`: one `#[ignore]`d case.
- **Tests first** (`target_settings::`, `Harness::with_agent_runtime`, `FakeDocker` with the image and the real
  `htui` helper):
  - a probe of a fresh docker target makes it `ready`, gives the child `linux` with `git` among its tools, sets the
    digest, writes agent rows on the child, and replies once with `outcome: Ok`;
  - the fake's argv sequence ends with `rm -f htui-probe-<id>`;
  - a second probe while one runs is `TARGET_PROBE_RUNNING`, and nothing is spawned;
  - offline, a local target, a target of another box and an unknown id each refuse before spawning;
  - no docker (`with_docker_cli` pointing at a missing path) records `probe_error` = `no_docker_cli`'s sentence, so
    the read says `unreachable · …`;
  - an unbound docker target is attached, then probed;
  - the helper's report marks an agent `unauthenticated`, and the reply carries one `LoginHint`;
  - the status line names the target and the outcome.
  - **Live, owed on the host**: `docker_live::tui_probe_of_a_real_image_is_ready` (glibc image with git:
    `HTUI_TEST_DOCKER_IMAGE`, M1 P16).
- **Check**:
  - `cargo test -p htui --all-features --test it -- target_settings:: docker_probe:: docker_live::` (the last
    reports ignored only);
  - `cargo test -p htui --all-features --lib -- agent_worker:: store_worker::`;
  - `cargo nextest show-config test-groups --all-features` lists the new live case under `live-docker`;
  - fmt and both clippy forms on `htui`;
  - `bash scripts/gate.sh --only doc`.

### T5 — Settings › Targets: the section and its keys (P37, P41, P43)

- **Depends on**: T4.
- **Files**:
  - `crates/htui/src/ui/tabs/settings/targets.rs` (new): `TargetsSection`, `Mode::{Browse, Add(Form),
    Retire(Question)}`, `probing: Option<TargetId>`, `busy`, `notice`, the `HINT_*` constants, and the unit tests
    (`the_product_registers_targets_last`, 12 presses of `l`, `" Logging  Targets "`, mirroring
    `settings/logging.rs:823`);
  - `crates/htui/src/ui/tabs/settings/mod.rs`: `pub mod targets;`, `pub use`, and the module doc's list;
  - `crates/htui/src/app/mod.rs`: `register_all`, appended last;
  - `crates/htui/src/keys/{catalogue,views,stack}.rs`: P43;
  - `docs/htui-keys.md`: regenerated;
  - `crates/htui/tests/it/target_settings.rs` (section half) and its new snapshots
    `it__target_settings__{local_only,docker_ready,never_probed,add_form,retire_question,probing,login_hint,offline,stale,demo_80}.snap`.
- **Add**:
  - Browse:
    - `n` opens the form: name, image, `TargetsNextField`/`TargetsPrevField`, `Enter` submits, `Esc` cancels;
    - `p` sends `ProbeTarget` and sets `probing`;
    - `d` asks P41's question;
    - `r` re-reads;
    - `j`/`k` move.
  - The hint suffix is `probing…` / `saving…`, as Boxes' `hint_text` does.
  - `wants_requests` is `[Targets]`.
  - `on_reply` handles `Targets`, `TargetsStale`, `TargetProbed` (then a re-read) and `Failed` for each request
    name.
  - The form refuses an empty name or image locally, with the same sentences as the worker.
- **Tests first** (`SectionBench` and `Harness`):
  - each key sends the request its act names, through a rebound `keys.toml` too (bind `probe = ["P"]` and check that
    `p` does nothing and `P` probes);
  - the form's next and previous field;
  - a refused add keeps the form and its text, with the store's sentence;
  - `y` on the question sends `RetireTarget` with the row's `updated_at`, `n`/`Esc` sends nothing, and a stale answer
    closes the question with `changed elsewhere`;
  - `p` on a local row says P42's local sentence and sends nothing;
  - the snapshots listed;
  - `the_product_registers_targets_last`;
  - the catalogue pin is 271;
  - `keys_file::the_key_reference_page_is_the_default_print` passes after regeneration.
- **Snapshot impact**: only new files. Appending last moves no chip row: no `.snap` shows a strip reaching
  `Logging` (`grep` of `crates/htui/tests/it/snapshots/`). Confirm with insta over `settings::`, `box_settings::`
  and `keys_file::`.
- **Check**:
  - `cargo test -p htui --all-features --test it -- target_settings:: settings:: keys_file:: box_settings::`;
  - `cargo test -p htui --all-features --lib -- keys:: ui::tabs::settings::`;
  - fmt and both clippy forms on `htui`;
  - `bash scripts/gate.sh --only doc`.

### T6 — The picker warns; `Docker.owner()` moves (P45)

- **Depends on**: T3 (`target_settings::why`), M2 T10 (the moved pins), and **bookkeeping B1** (the brief carries
  the minted Windows ID).
- **Files**:
  - `crates/htui/src/workspace_setup.rs`: `TargetChoice.status` and `why`, `target_choices`, and the unit test at
    `:2373`;
  - `crates/htui/src/ui/tabs/workspaces/mod.rs`: `open_targets`'s row note and the save notice;
  - `crates/htui/tests/it/workspaces_manage.rs` and a new snapshot `it__workspaces_manage__target_picker_unprepared_100.snap`;
  - `crates/htui-core/src/model/target.rs`: `owner()`, its doc, and M2 T10's per-OS pins (`:751`, `:1087` rows naming
    `"MOD-44"`, if any remain).
- **Tests first**:
  - `target_choices` gives a never-probed docker target `status: Unprepared` and its why, and a ready one `None`;
  - the picker shows the note, and choosing the row saves and puts the warning in the notice;
  - a planned kind (`ssh`) is still disabled with `runs once MOD-131 lands`;
  - `owner()` of `Docker` is the minted ID;
  - `target_picker_100` does not move.
- **Check**:
  - `cargo test -p htui --all-features --lib workspace_setup::`;
  - `cargo test -p htui --all-features --test it -- workspaces_manage:: workspaces_tab::`;
  - `cargo test -p htui-core --all-features --lib model::target::`;
  - fmt and both clippy forms on `htui` and `htui-core`.

### T7 — Pre-enqueue tag filters on each item's target box (P46, foundation)

- **Depends on**: M2 complete. It is file-disjoint from T1–T6 except `store_worker.rs` (T3, T4), so it runs after
  T4 in the lane.
- **Files**:
  - `crates/htui-orch/src/target/resolve.rs` (new) and `crates/htui-orch/src/target.rs` (`pub mod resolve;`);
  - `crates/htui-orch/src/engine.rs`: `cascade_target` delegates; no other change;
  - `crates/htui-worker/src/runtime.rs`: `admit`;
  - `crates/htui-worker/tests/it/auto_queue.rs`;
  - `crates/htui/src/queue_overview.rs` (and its unit tests) and the `QueueOverview` serve site in
    `store_worker.rs`;
  - `crates/htui/src/store_worker.rs`: `read_items` and `runnable_here`, plus the unit tests at `:6521`, `:6569`,
    `:6658`;
  - `crates/htui/tests/it/backlog.rs` (`ready_here_*`);
  - `crates/htui-orch/tests/it/target_resolve.rs` (new) and `crates/htui-orch/tests/it/main.rs`.
- **Tests first**:
  - `target_resolve::` (orch fake MemStore and its graph source):
    - for every level that sets the target (item, workflow, project, scope row, Settings, none), `target_boxes`
      equals `runs_on` of what `enqueue_with` resolves for the same item and workspace;
    - a docker target bound to a child answers the child;
    - a backlog of local items reads the local binding once;
    - an unreadable item answers `here`.
  - `auto_queue::` (the worker over MemStore, M2's production parts with `FakeDocker` not needed: the binding alone
    decides):
    - an entry whose project names a docker target whose child has the tag `gpu` and this box has not is admitted;
    - one whose child lacks `gpu` while this box has it waits unblocked;
    - `a_queued_item_missing_a_tag_waits_unblocked` is unchanged;
    - an entry cascaded to another machine's `local` target is judged on that machine's tags (the MOD-43 M1 Q2
      case).
  - `queue_overview` units:
    - `next_is_exactly_what_admission_would_admit` with a mixed local and docker queue;
    - missing tags are named per the item's box.
  - "ready here":
    - a docker-target item that needs a tag only the child has is listed;
    - offline it is judged on this box;
    - the existing pins hold for local items.
- **Check**:
  - `cargo test -p htui-orch --all-features --test it target_resolve::`;
  - `cargo test -p htui-orch --all-features --lib engine::` (the cascade's existing cases, unchanged);
  - `cargo test -p htui-worker --all-features --test it auto_queue::`;
  - `cargo test -p htui --all-features --lib -- queue_overview:: store_worker::`;
  - `cargo test -p htui --all-features --test it -- backlog:: queue_overlay::`;
  - fmt and both clippy forms on `htui-orch`, `htui-worker` and `htui`;
  - `bash scripts/gate.sh --only doc`.

### T8 — The walk reads the target box; the session is told about it (P47, P48)

- **Depends on**: T7 (`engine.rs` serial order).
- **Files**:
  - `crates/htui-orch/src/engine.rs`: `walk_candidates`, `resume_window`, the two prompt `box_profile` sites, and
    `open_tools`' `work_box_id`;
  - `crates/htui-orch/src/graph.rs`: `GraphSource::box_profile` with its default body;
  - `crates/htui-orch/src/fake.rs`: the fake `MemStore`'s `box_profile`;
  - `crates/htui-worker/src/graphs.rs`: `HostGraphs::box_profile`;
  - `crates/htui-orch/src/tools.rs`: `ToolScope.work_box_id` and its docs;
  - `crates/htui-mcp/src/tools/box_profile.rs` and its tests;
  - every `ToolScope {` literal the compiler names (`htui-orch`, `htui-mcp`, `htui` chat and help scopes);
  - `crates/htui-orch/src/conformance.rs` (cases, `CASES`, the count pin) and
    `crates/htui-orch/tests/it/fake_conformance.rs` (the pin).
- **Tests first** (conformance, MemStore, `driven()`, a child box with its own `agent_box` rows):
  1. selection skips an agent that is switched off on the child and enabled here, and picks one enabled on the
     child and absent here;
  2. a local run's selection still reads this box (a driven run beside it does not change it);
  3. a resume of a driven run re-resolves against the child's rows;
  4. a driven run's prompt box section is the child's profile (its `os`, its tools), and a local run's is this
     box's, with no extra read (count the fake's reads);
  5. `box_profile` from a driven session's tools answers the child; `command_run` rows of the same session keep this
     box's id (M2 P29a);
  6. notes, gates and the lease of a driven run still name this box.
- **Check**:
  - `cargo nextest run -p htui-orch --all-features -E 'binary(it) and (test(/^fake_conformance::/) or
    test(/^target_steps::/))'`;
  - `cargo test -p htui-orch --all-features --lib -- engine:: graph:: tools::`;
  - `cargo test -p htui-mcp --all-features --lib tools::box_profile::`;
  - `cargo test -p htui-mcp --all-features --test it`;
  - `cargo check -p htui-worker -p htui --all-features --tests`;
  - fmt and both clippy forms on `htui-orch`, `htui-mcp`, `htui-worker` and `htui`;
  - `bash scripts/gate.sh --only doc`.

### T9 — Docs (P49)

- **Depends on**: T1–T8, whose sentences and keys the docs quote.
- **Files**:
  - `docs/htui-docker.md` (new);
  - `README.md`;
  - `docs/htui-worker.md`;
  - `docs/htui-mcp.md`;
  - `docs/htui-cli.md` (only as P49 says).
- **Rules**:
  - every key is named as `keys.toml` binds it by default, with the act path (`settings.targets.probe`);
  - every sentence is quoted from code, not paraphrased (grep each one);
  - no agent name in a product example beyond what README already uses.
- **Check**:
  - every quoted sentence and key appears in code (a `python3 -I` grep over `crates/`, since the hook blocks `grep` on
    symbol names);
  - `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh` (link targets);
  - `cargo test -p htui --all-features --test it keys_file::`.

## Lane

There is one serial lane on `hr/MOD-44`, after M2's T11: **T1 → T2 → T3 → T4 → T5 → T6 → T7 → T8 → T9**.

- **Bookkeeping B1** (mint the Windows follow-up) runs on the main thread before T6.
- **Parallelism is possible and not recommended.**
  - T1 is disjoint from everything but `prompt.rs`, and could run beside T2.
  - T7 and T8 are disjoint from T5 and T6, but share `store_worker.rs` with T3 and T4 and `engine.rs` with each
    other.
  - The `tests/it/main.rs` files and the snapshot directory couple the rest.
- **Verifiers:**
  - T3 (`foundation`). Attack:
    - an add that leaves a target without its box on any path;
    - a refusal that writes;
    - a retire that ignores its token;
    - a read that locates docker or touches the network;
    - a login hint for an agent that is logged in.
  - T7 (`foundation`). Attack:
    - any item whose `target_boxes` answer differs from `enqueue_with`'s `runs_on`;
    - an admission or overview that now admits what enqueue refuses for tags;
    - a local-only backlog whose reads grow by more than one per item;
    - the offline "ready here" changing.
- T1, T2, T4, T5, T6, T8 and T9 go to the gate and the reviewer.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-core/src/prompt/settings.rs`, `model/collect.rs` | UPDATE | T1 |
| `crates/htui/src/ui/tabs/settings/prompt.rs`, `tests/it/prompt_settings.rs`, five `it__prompt_settings__*.snap` | UPDATE | T1 |
| `crates/htui-agent/src/docker/{container,probe}.rs`, `tests/it/{docker_host,docker_probe}.rs` | UPDATE | T2 |
| `crates/htui-orch/src/target/docker.rs` | UPDATE | T2 |
| `crates/htui/src/target_settings.rs` | CREATE | T3 |
| `crates/htui/src/lib.rs` | UPDATE | T3 |
| `crates/htui/src/store_worker.rs` | UPDATE | T3, T4, T7 |
| `crates/htui/tests/it/target_settings.rs` / `tests/it/main.rs` | CREATE / UPDATE | T3, T4, T5 |
| `crates/htui/src/agent_worker.rs`, `testkit.rs`, `app/update.rs`, `tests/it/docker_live.rs` | UPDATE | T4 |
| `crates/htui/src/ui/tabs/settings/targets.rs`, `it__target_settings__*.snap` | CREATE | T5 |
| `crates/htui/src/ui/tabs/settings/mod.rs`, `app/mod.rs`, `keys/{catalogue,views,stack}.rs`, `docs/htui-keys.md` | UPDATE | T5 |
| `crates/htui/src/workspace_setup.rs`, `ui/tabs/workspaces/mod.rs`, `tests/it/workspaces_manage.rs` (+1 snapshot) | UPDATE | T6 |
| `crates/htui-core/src/model/target.rs` | UPDATE | T6 |
| `crates/htui-orch/src/target/resolve.rs`, `tests/it/target_resolve.rs` | CREATE | T7 |
| `crates/htui-orch/src/target.rs`, `tests/it/main.rs` | UPDATE | T7 |
| `crates/htui-orch/src/engine.rs` | UPDATE | T7, T8 |
| `crates/htui-worker/src/runtime.rs`, `tests/it/auto_queue.rs` | UPDATE | T7 |
| `crates/htui/src/queue_overview.rs`, `tests/it/backlog.rs` | UPDATE | T7 |
| `crates/htui-orch/src/{graph,fake,tools,conformance}.rs`, `tests/it/fake_conformance.rs` | UPDATE | T8 |
| `crates/htui-worker/src/graphs.rs`, `crates/htui-mcp/src/tools/box_profile.rs`, `ToolScope` literals | UPDATE | T8 |
| `docs/htui-docker.md` | CREATE | T9 |
| `README.md`, `docs/{htui-worker,htui-mcp,htui-cli}.md` | UPDATE | T9 |

There is no migration and no store-trait change. The `htui-orch` `CASES` pins move by T8's cases from M2 T8's count.
The `Act` catalogue moves from 267 to 271.

## Snapshot impact

- **Moved, expected**: `it__prompt_settings__{clamped,demo,demo_80,editor_fraction,stale}.snap`, which gain the
  `collect_confirm_paths` row (T1). These are the only snapshots holding the project setting rows: a scan for
  `box_hostname` found these five.
- **New**: the ten `it__target_settings__*` (T5) and `it__workspaces_manage__target_picker_unprepared_100` (T6).
- **Not moved, by construction**:
  - no `.snap` shows a section strip reaching `Logging`, so appending Targets moves none;
  - `it__workspaces_manage__target_picker_100` lists only the local target, which is ready and carries no note;
  - local-run prompts are unchanged (T8).
- **The true measure**: one full `cargo insta test -p htui --all-features --test it` on the main thread after T6, and
  again after T8. Modules to watch: `prompt_settings`, `settings`, `box_settings`, `workspaces_manage`,
  `workspaces_tab`, `workspaces_create`, `backlog`, `queue_overlay`, `hierarchy`, `kinds`, `prompt_preview`.

## Amendments (fact-check 2026-11-24, against `dbc5db79`) — these override the text above

M2, MOD-117 and MOD-118 merged after this plan was written; line numbers above are from `995331da`. Where this
section and the text above disagree, this section wins. Locate symbols by name; the anchors below are current.

### Every task

- M2 is built and merged (`657bfc5a`); every "Not verified here" M2 name exists: `binding_of` `engine/target.rs:1128`,
  `place_of` `:1178` (both `pub(super)`), `open_tools` `engine.rs:11927` (takes `there: Option<&TargetSession>`),
  `RunRuntime::with_docker_cli` `htui-worker/src/runtime.rs:1875` (calls `with_docker_program(DockerProgram::At(cli))`),
  `ProductionTargets` `htui-orch/src/target/docker.rs:107` (fields `server_id`, `docker: DockerProgram`; enum
  `DockerProgram::{At, OnPath(ProbeEnv)}` `:97`), `production_parts` `:141-170`, `UnreachableTargets` `:183`,
  `login_command` `htui-agent/src/docker/container.rs:751`, `RUNNABLE_KINDS` `[Local, Docker]` on Linux
  `htui-core/src/model/target.rs:54-58`.
- `DockerHost::new(cli, box_id, server_id, user, helper)` (`container.rs:187-193`) takes a **`server_id`** (the
  `htui.server` label, MOD-44 R1 C-H1). Every new `DockerHost` built in M3 gets it from `WorkerStore::server_id`
  on the writer.

### T1

- **More exhaustive matches** than P44 lists: `Defaults::integer` `settings.rs:167` (`CollectConfirmPaths => 0`, as
  Integrate/LightModel) and `prompt.rs` `effective` `:1263` (match `:1272`), whose new arm resolves through
  `model::collect::collect_confirm_paths(project)`.
- **More pins move**: the project-only filter in the `app_keys` test `settings.rs:1928-1931`, and
  `crates/htui/tests/it/prompt_settings.rs:197-210` (the project key list gains `CollectConfirmPaths` after
  `BoxHostname`; `values[0..=5]`/`values[6]` become `values[0..=6]`/`values[7]`).
- Anchors: `SettingKey` `settings.rs:208-252`, `ALL` `:256`, `SPECS` `:434`, "eighteen" `:195`, `:301`, `:2043`
  (unchanged); `validate`'s match `:708`. `prompt.rs`: parse `:799-818`, `value_text` `:1433`, `unit` `:1450`,
  `range_text` `:1464`; `:463` is `is_choice`'s non-exhaustive `matches!` and needs no arm; `cycle_integrate` `:474`.
  `StoreRequest::SetSetting` `store_worker.rs:1086`.

### T2

- **`on_this_box` signature** becomes `DockerHost::on_this_box(box_id: BoxId, server_id: impl Into<String>, docker:
  DockerProgram) -> Result<Self, String>`. **Move `DockerProgram`** (`At(DockerCli)`, `OnPath(ProbeEnv)`) from
  `htui-orch/src/target/docker.rs:97` into `htui_agent::docker` (beside `DockerHost`), and re-export it from
  `htui_orch::target::docker` so its existing paths keep compiling. `production_parts` (`target/docker.rs:141-170`)
  then calls `on_this_box` for user, CLI and helper (its `git` locate and `.with_sessions(..)` stay there).
- Tests: `on_this_box(.., DockerProgram::At(fake))` gives the fake's program; `DockerProgram::OnPath(env)` with an
  empty `PATH` is `no_docker_cli`'s sentence.
- Anchors: `HostUser::current` `container.rs:87`; `not_linux()` `htui-agent/src/docker.rs:173`; `DockerLocator`
  `container.rs:110-131` (`of` `:120`); `DockerHost` `:174`; `login_command` `:751`; `login_hints` `probe.rs:446`;
  `probe_target` `:102`, `record_probe` `:365`, `ProbeRequest` `:51-64` (it also has a `binding` field).

### T3

- Routing goes in `try_serve` beside `box_settings::serve` (`store_worker.rs:3441`) or
  `component_kind_settings::serve` (`:3464`). `TargetChoices`/`SetWorkspaceTarget` are at `store_worker.rs:668`/`:672`.
- Store anchors: `traits.rs` `create_target` `:3628`, `attach_child_box` `:3672`, `retire_target` `:3788`,
  `delete_target` `:3805`; `target_in_use` `:5828`; `target_name_refusal` `model/target.rs:611`;
  `Backend::agent_boxes` `htui-store/src/backend.rs:655`; `status_with` `model/target.rs:522-555`.
- Patterns: `box_settings.rs` `snapshot` `:70`, `tree_order` `:86`, `serve` `:122`, `REQUEST_NAMES` `:204`;
  `SectionBench` `testkit.rs:828`.

### T4

- P39 step 4: `host = DockerHost::on_this_box(box_id, server_id, program)` (T2's signature), where `server_id` is
  `WorkerStore::server_id(&writer)` and `program` is `DockerProgram::At(cli)` when the runtime was built
  `with_docker_cli`, else `DockerProgram::OnPath(probe_env)`.
- Lists: `try_serve`'s no-runtime list `store_worker.rs:3330-3353` (its comment "all twenty-four" at `:3326` becomes
  "twenty-five"), the worker loop list `:4670-4693`, `testkit.rs` `drive` `:345` (list `:360-387`).
- Anchors: `StoreRequest::ProbeBox` `store_worker.rs:314`; `AgentRuntime` `agent_worker.rs:525` (no docker field
  today); ProbeBox arm in `serve_request` `:1580`; `probe_box` `:1971`; `BoxProbeArgs` `:3590`; `run_box_probe`
  `:3619`; `answering` `:5576`; `box_probe` slot `:616`; `BoxProbed` status line `app/update.rs:689`. MOD-117's
  one-slot `UpdateComponentCatalogue` (`agent_worker.rs:646`, `:778`, `:2621`) is a nearer sibling for the slot.

### T5

- **Registration**: Settings has 13 sections; **Catalogue** (`ComponentCatalogueSection`, MOD-117,
  `app/mod.rs:99`) is last, not Logging. Targets is appended after it as the 14th (`register_all`
  `app/mod.rs:72-100`), comment "Last (MOD-44 M3, P37): appending moves no existing section's line."
- **"Registers last" test**: mirror `crates/htui/tests/it/component_catalogue.rs:15-29` (Settings tab `"4"`),
  **13 presses of `l`**, assert `" Catalogue  Targets "`. Update the "Catalogue, the last section" wording at
  `component_catalogue.rs:14`, `:23`, `:47`.
- **Snapshot**: `it__component_catalogue__catalogue_section.snap` shows the strip reaching Catalogue, so it moves
  (gains `Targets` or a `›`). It joins this task's files; add `component_catalogue::` to the check.
- **Keys (replaces P43's act table)**: no section has its own next/prev field acts. Use the house form keys:
  - two acts only, `TargetsProbe` (`probe`, `p`) and `TargetsRetire` (`retire`, `d`);
  - `TARGETS_FORM = [view(SettingsTargets, &[]), FIELD, FORM_FIELDS, MODAL]` (`FORM_FIELDS` = `Form::{FormNextField,
    FormPrevField}`, `views.rs:76`), plus `VIEW_DEFAULTS` rows `(SettingsTargets, FormNextField, ["down"])` and
    `(SettingsTargets, FormPrevField, ["up"])` (`catalogue.rs:2806-2832`);
  - `TARGETS_CONFIRM = [view(SettingsTargets, &[]), CONFIRM, MODAL]`;
  - closest sibling: `COMPONENT_CATALOGUE_{BROWSE,FORM,DELETE}` `views.rs:757-776`.
- **Pins**: `CATALOGUE.len()` **273 → 275** (`catalogue.rs:3725`, comment `MOD-44 M3 P43: settings.targets, 275`);
  `Context::ALL.len()` **57 → 58** (`catalogue.rs:3034`; `SettingsTargets` after `SettingsCatalogue`, so later
  `context_position`s move by one, `:2990+`); add `(Context::SettingsTargets, "settings.targets", "Targets")` to the
  context test list (`:4025-4045`); `stack::DECLARED.len()` **126 → 129** (`stack.rs:551`; append before `];` at `:444`).
- Anchors: Boxes rows `catalogue.rs:1570-1640`, Act `ALL` `:3073`, `position` `:3352`, Context enum `:107`,
  `Context::ALL` `:195`, names `:280`, titles `:345`, `is_view` `:405`; `VIEW_STACKS` `views.rs:1818`, `DELEGATES`
  `:1946`, `SETTINGS_TAB_RS` `:1769`, Boxes stacks `:600-655`; `answers`/`asked` `settings/mod.rs:104`/`:114`;
  `open_edit`/`submit` `settings/hierarchy.rs:941`/`:1385`; `qdrant.rs:852`; `boxes.rs` `Mode` `:641`.

### T6

- **`TargetKind::Docker.owner()` → `"MOD-184"`** (B1 done). `owner()` is at `target.rs:385` (arm `:388`). Pins that
  move: `:786` (inside `every_kind_but_local_and_linux_docker_is_planned_in_this_build`, `:764`) and the non-Linux
  row `(TargetKind::Docker, "MOD-44")` at `:1132`. The literal sentences at `target.rs:1345-1347`,
  `htui-orch/src/command.rs:2352`, `:2359` and `fake.rs:6572` are not `owner()`; leave them.
- Anchors: `TargetChoice` `workspace_setup.rs:94` (`planned` `:102`), `target_choices` `:679` (built `:690-704`), unit
  test `target_choices_list_live_targets_and_mark_planned_kinds` `:2448` (uses an `Ssh` "builder"); `open_targets`
  `workspaces/mod.rs:1699` (planned note `:1714-1729`), disabled-row notice `:1437-1442`, save `set_target` `:1742`;
  `target_picker_100` test `workspaces_manage.rs:589`.

### T7

- **Writer and graphs**: there is no `Writer` handed to `overview`/`read_items`. Derive them: `backend.writer()`
  (`htui-store/src/backend.rs:167`) and `HostGraphs(backend.clone())` (`impl WorkerHost for Backend`,
  `htui-store/src/worker.rs:1696`). `overview(backend)` is `queue_overview.rs:29` (offline already refused at
  `queue_rows`); in `read_items` (`store_worker.rs:3931`), `writer() == None` keeps today's judgement on this box.
- **`admit`** is `htui-worker/src/runtime.rs:2978`; its `ready_items` read (`:3024`) comes before `Kit::read`
  (`:3174`). Do **not** reorder: resolve with `host.writer()` + `HostGraphs(host.clone())`, as the stop read at
  `:3099` does. The workspace per entry is `entry.workspace_id` (`workspace_of`, `:3091-3094`; enqueue `:3189`).
- Anchors: `enqueue_with` `engine.rs:1533` (`read_graph` `:1564`, cascade `:1580`, `runs_on` `:1602`, tag check
  `:1606`); `cascade_target` `:1928`; `target_binding` `htui-core/src/store/worker.rs:806`; `queue_overview.rs` ready
  `:68`, `missing_tags_of` `:85`, test `:720`; `runnable_here` `store_worker.rs:3953`, its tests `:6702`, `:6750`,
  `:6776`, `:6817`; `backlog.rs:2344` `ready_here_*`; `auto_queue.rs:890`.

### T8

- Anchors: `walk_candidates` `engine.rs:6513` (read `:6532`); `resume_window` `:6186` (`:6212-6219`); prompt
  `box_profile` `:9914`, `:11010` (field `:567`); `open_tools` `:11927` (literal `:11947`); `GraphSource`
  `graph.rs:84`, impls `fake.rs:1819` (MemStore), `fake.rs:1957` (FakeGraphSource), `graph.rs:2976` (test),
  `htui-worker/src/graphs.rs:20`; `MemStore::box_profile` `htui-core/src/store/mem.rs:1023`;
  `WorkerHost::box_profile` `htui-core/src/store/worker.rs:892`; MCP tool `htui-mcp/src/tools/box_profile.rs:35`;
  `Kit::driver` residual `runtime.rs:1473`; `select.rs:198`, `:248-252` (a missing row is ready).
- **`ToolScope {` literals: 45** (htui-mcp 32, mostly `tests/it/*`; htui 8 incl. `tests/it/{mcp_stdio,docker_live,
  qdrant_worker}.rs`; htui-orch 5). They join this task's files.
- `CASES` is **338** at `conformance.rs:24117` and `tests/it/fake_conformance.rs:18`; it moves by T8's cases.
- **Chat on a driven run is re-deferred to MOD-186** (maintainer, 2026-11-24): reword the two comments in
  `crates/htui-orch/src/command.rs` that say "carrying the place into the chat is MOD-44 M3's" (the `PromoteDriven`
  doc, `:731-733`, and `promote_enabled`, `:1396`) to name MOD-186. The refusal itself is unchanged.

### T9

- `docs/htui-cli.md` needs nothing from M2 (its only MOD-44 change is M1's "Internal verbs"): leave it.
- README's Settings table (`README.md:472-480`) ends at Logging and has no Catalogue row; put `Targets` after Logging.
- `relay_not_mounted` is `htui-agent/src/placement.rs:133`; `docs/htui-mcp.md` has both "The socket" and
  "Troubleshooting".
- Keys are T5's amended set: `settings.targets.probe` (`p`), `settings.targets.retire` (`d`); the form uses the
  house form keys (`form.*`), not per-section field acts.
- The chat refusal on a driven step (`PromoteDriven`) is MOD-186's; the troubleshooting text may name it.

### Fact-check record

Re-verified by one read-only agent on 2026-11-24 over every claim in "Verified claims" and "Not verified here"; all
M2-dependent claims are now verified (above). Falsified: the `Act` pin (273, not 267), Logging last (Catalogue is),
no strip reaching Logging (`catalogue_section` shows one), `DockerHost::new` arity (`server_id`), the per-OS pin
test's name, a `Writer` at the store-worker serve sites (derived instead), per-section field acts as house style
(they are not; Q-2 below). Missed and added: `Context::ALL` and `DECLARED` pins, `Defaults::integer`, `effective`,
two `SettingKey` test pins, 45 `ToolScope` literals.

- **Q-2 (main thread, 2026-11-24) — form field keys:** amended to the house `FORM_FIELDS` (T5 above), mechanically,
  since every key stays in `keys.toml`.
- **Q-3 (maintainer, 2026-11-24) — chat on a driven run:** M2 deferred it to M3 in code, M3 had no task.
  Re-deferred: filed **MOD-186**; T8 rewords the two comments.

## Verified claims (2026-11-19, against `995331da`)

| Claim | Verdict | Evidence |
|---|---|---|
| M2's names exist as M3 uses them (main thread, after M2's lane, 2026-11-19) | true | `place_of`/`binding_of` `engine/target.rs:1159`/`:1110`; `ToolScope` `tools.rs:33`; `open_tools` `engine.rs:11918`; `with_docker_cli` `runtime.rs:1845`; `ProductionTargets` `target/docker.rs:107`; `login_hints` `docker/probe.rs:446`; `login_command` `docker/container.rs:721`; `RUNNABLE_KINDS` `[Local, Docker]` on Linux `model/target.rs:54` |
| A docker target and its box are two store calls; `attach_child_box` is idempotent and transactional on Postgres | true | `crates/htui-core/src/store/traits.rs:3613`, `:3654` |
| `retire_target` is CAS on `updated_at` and refuses `target_in_use`; `delete_target` refuses one with runs | true | `traits.rs:3769`, `:3786` |
| Box hostnames are not unique | true | `crates/htui-store/migrations/0005_box_identity.sql:15` |
| No TUI request creates, attaches, retires or probes a target; only the workspace picker's two exist | true | `store_worker.rs:579`, `:583` |
| No production code calls `probe_target` / `record_probe` | true | usages: tests only |
| There is no serialiser for the docker locator; callers write `json!({"image": …})` | true | `docker/container.rs:68-78`; `tests/it/docker_probe.rs:72` |
| `login_hints` needs a `DockerHost`; `login_command` takes a program path | true | `docker/probe.rs:446`; `container.rs:484` |
| The box probe is a `StoreRequest` served by the agent runtime and answered once | true | `store_worker.rs:308`, `:4498`; `agent_worker.rs:1568`, `:1953`, `:3563`, `:3574` |
| `Backend::agent_boxes(box_id)` exists | true | `crates/htui-store/src/backend.rs:645` |
| `collect_confirm_paths` is a `project.settings` key with no writer; not a `SettingKey` (18 keys) | true | `model/collect.rs:262`, `:273`; `prompt/settings.rs:208`, `:256` |
| Settings › Prompt draws every project-rung key; `SetSetting` is the writer | true | `prompt_settings.rs:126`; `prompt.rs:800-830` |
| Exhaustive `SettingKind` matches | `settings.rs:~757` and `prompt.rs:463`, `:817`, `:1437`, `:1457`, `:1472` | text search |
| Sections are registered in `register_all`; appending is the convention | true | `crates/htui/src/app/mod.rs:78-100` |
| The `Act` catalogue pin is 267 | true | `keys/catalogue.rs:3586` |
| `docs/htui-keys.md` must equal `--print-keys` | true | `tests/it/keys_file.rs:825` |
| No snapshot shows a strip reaching Logging; five show project setting rows | true | Python scan of `crates/htui/tests/it/snapshots/` |
| The Workspaces picker disables planned kinds and shows no status | true | `workspace_setup.rs:93`, `:664`; `workspaces/mod.rs:1197`, `:1365` |
| `ready_items`, `missing_tags_of` and "ready here" judge on this box; `enqueue_with` already on the target box | true | `runtime.rs:2794`; `queue_overview.rs:69`, `:85`; `store_worker.rs:3796`; `engine.rs:1596-1600` |
| No helper answers "item → target box"; the cascade is `cascade_target` + `read_graph` + `target_binding` | true | `engine.rs:1558`, `:1576-1596`, `:1922`; `store/worker.rs:803` |
| `target_binding` is on `WorkerStore` (MemStore, PgStore, Writer), not `WorkerHost` | true | `store/worker.rs:803`, `:1645`; `htui-store/src/worker.rs:691`, `:1494` |
| `walk_candidates` reads `agent_boxes(EngineParts.box_id)`; `resume_window` resolves on `box_id` | true | `engine.rs:~6515`, `:~6202` |
| The prompt's box profile is `EngineParts.box_profile`; the `box_profile` tool reads `ToolScope.box_id` | true | `engine.rs:567`, `:9845`, `:10935`; `htui-mcp/src/tools/box_profile.rs:36` |
| `BoxProfile::project(row, tools)` builds a profile; `WorkerHost::box_profile` exists | true | `mem.rs:984-995`; `store/worker.rs:889` |
| `tempfile` is a normal dependency of `htui`; `htui` depends on `htui-worker` | true | `crates/htui/Cargo.toml:33`, `:75` |

**Not verified here:**
- **Depends on M2 code not yet built**:
  - `production_targets`' internals (T2's change to it);
  - `RUNNABLE_KINDS` holding `Docker` on Linux and M2 T10's moved pins (T6);
  - `ToolScope` and `open_tools` after M2 T7/T8 (T8's literal sweep);
  - `place_of` / `binding_of`;
  - the post-M2 line numbers in `engine.rs` (cited with `~`);
  - `AgentRuntime` and `RunRuntime::with_docker_cli`'s exact shape (T4 mirrors it);
  - that M2 changed nothing in `docs/htui-cli.md`'s envelopes (T9 checks).
- The workspace `admit` passes to enqueue per entry (T7 reads it at `runtime.rs` `admit`).
- That the store worker holds a `Writer` where `QueueOverview` and `Items` are served (T7).
- That `select::skip_cause` treats a missing row as ready, so switching the read only bites where the child has
  rows (`select.rs:248`, reported).
- Docker's behaviour against a real image (T4's live case, M1's T8).

## Validation

```bash
cargo nextest run -p htui-core --all-features
cargo nextest run -p htui-agent --all-features
cargo nextest run -p htui-orch --all-features
cargo nextest run -p htui-worker --all-features
cargo nextest run -p htui-mcp --all-features
cargo nextest run -p htui --all-features
cargo insta test -p htui --all-features --test it     # review: only the listed snapshots move
cargo clippy --workspace --all-features --all-targets -- -D warnings && cargo clippy --workspace -- -D warnings
bash scripts/gate.sh   # main thread, once for the lane
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| M2's names differ from its plan when it lands | Medium | Each task checks the named symbols first; the decisions stand and only the text adapts |
| `target_boxes` drifts from `enqueue_with`'s cascade | Medium | One `cascade` function for both (P46); T7's verifier compares them level by level |
| "Ready here" over a large backlog costs one graph read per item | Medium | Caches per project and target; only while the filter is on; offline unchanged |
| An attach failure leaves an unbound target | Low | P38's rollback; P39's repair at the first probe |
| `Kit::driver` refuses an agent switched off here but on in the container | Low | Stated (P47); selection already honours the container's rows |
| A probe pulls a large image for minutes | Medium | Off the UI thread, one slot, `probing…` in the row; M1's `PULL_TIMEOUT` bounds it |
| A login command line is wider than the detail column | Medium | Wrapped, never cut (P40); the docker doc repeats the shape |
| The `owner()` ID is not minted before T6 | Low | B1 is a lane step on the main thread |
| `collect_confirm_paths`' writer is stricter than its reader | Certain, by design | The reader still accepts older values; the editor shows any stored list |

## Acceptance

- [ ] T1–T9 committed, each with its check green
- [ ] Gate green on the lane; the insta run moves only the listed snapshots
- [ ] A person can add, probe and retire a docker target and set `collect_confirm_paths` from Settings, every key in
  `keys.toml` (PRD "Creatable")
- [ ] A tag only the container has admits the item in auto mode, the overlay and "ready here" (PRD "Tag filters")
- [ ] The T4 live case listed as owed in the done-report
- [ ] Q-1 answered
- [ ] Reviewer findings applied or deferred with the maintainer

## Close-out bookkeeping (main thread, not a task)

- **B1 — done 2026-11-19: MOD-184 filed (`bc1effa7`); MOD-185 (agent install, M1 Q-1) filed with it.** (D3).
  - Title: "Windows container targets".
  - A Windows host's relay is a named pipe a Linux container cannot open, so it needs a relay over the exec stream or
    a TCP loopback with the token, plus a Linux build of the helper.
  - Docker Desktop's WSL2 backend is the deployment to check. Cite `R-ORCH-15`, `R-MCP-1`, ANA-42 §7.3, and MOD-16
    for the Windows verification.
  - Its ID goes into T6's brief (`TargetKind::Docker.owner()`).
  - macOS is **not** filed (D3).
- **B2 — at close-out: file "Install an agent into a container target"** (M1 Q-1).
  - The ACP-registry archive and MOD-179's `archive` route unpack on this box's disk, which the container never
    sees.
  - The manager routes `mise_github`, `mise_pipx` and `uv_tool` could run through the channel into the home volume,
    as the host UID, under `R-AGT-10`'s consent (M1 P15).
  - The Targets section is where the verb would go.
- **HANDOFF notes** (dated, citing `docs/decisions/mod/mod-44.md`):
  - **MOD-131**: what it reuses:
    - the `TargetChannel` for `docker exec` and its fake CLI (`htui_agent::docker::{cli, channel, testkit}`);
    - the probe through a channel (`box_probe::child`, `htui child-probe`, `docker::probe::probe_target`,
      `record_target_probe`);
    - the launch decorator and remote stop (`placement::LaunchDecorator`, `RemoteStop`, `docker::launch`);
    - the relay mount shape and its stale-socket recreate (M2 P24);
    - `RunHost`, `TargetOps::{open, release, held, place}`, `ChannelIsolator`, `TreeSnapshots`, `PlacedShell`;
    - the Targets section's add form (a kind choice is MOD-131's);
    - `target::resolve`.

    `RUNNABLE_KINDS` gains `ssh`/`ssh_docker` there.
  - **MOD-123**: the minimal Settings › Targets section (`ui/tabs/settings/targets.rs`, `settings.targets.*` keys)
    and the `collect_confirm_paths` row in Prompt are what it redesigns. Still open there: the Settings default-target
    setter (`set_default_target` has no TUI writer) and adding a target through the htui agent. Project, workflow and
    item target setters do not exist yet either; only the Workspaces picker sets a level.
  - **MOD-105**: D4's login is a printed command (`login_command`, `docker run --rm -it … --entrypoint sh <image>
    -l`). An in-app login inside a container would run that through the channel against the home volume.
  - **MOD-177**: a coding session in a container runs whatever reader the image carries. Its probe is
    `child-probe`'s, and its excerpts come from snapshots with the built-in ranker (M2 P29b). Reader admission on a
    container target belongs there.
  - **MOD-16**: the Windows follow-up (B1) owns the relay over a named pipe.
- **Archive MOD-44**:
  - remove its HANDOFF line; its MOD-130 M3 Q2, MOD-43 M1 Q2 and MOD-132 `collect_confirm_paths` notes are resolved
    by M3 (P44, P46, P47);
  - write `docs/decisions/mod/mod-44.md` (M1–M3, commits, the owed list), the `DECISIONS.md` index line, the status
    line, and the summary table;
  - "Parallel runs": drop MOD-44 and promote MOD-131;
  - validate with `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh`.
- **Owed on the host** (done-report):
  - `cargo nextest run --workspace --all-features --run-ignored only -E 'test(/^docker_live::/)'` (M1 T8, M2 T11, M3
    T4);
  - one real docker-target item end to end: add, probe, log in with the shown command, run, `b`, integrate;
  - the merged-tree Postgres gate;
  - `scripts/hr collect MOD-44`.
