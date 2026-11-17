# Plan: MOD-127 M3 - Command and env-preset kinds

**Source PRD**: `.claude/prds/mod-127-toolbox-binding.prd.md`
**Selected Milestone**: 3 - Command and env-preset kinds
**Complexity**: Large (eleven serial tasks, one migration, seven crates; routed PRD, ultracode for implement)
**Plan-only waiver**: `plan`'s confirm gate is waived (run from `/handoff-run`, sandbox `hr/MOD-127`).
**Builds on**: M2 (`.claude/plans/mod-127-toolbox-binding-m2.plan.md`, merged to main at `60582298`): table
`mcp_server`, `BindingKind`/`BindingRef`, `resolve_mcp`, `bound_mcp_servers`, the frozen `GraphSnapshot.toolbox`
with `SnapshotPhase.mcp`, `plan_mcp`, trim record v 6 with `mcp_choices`, the Skills tab's MCP servers view.

## Summary
A person defines **commands** (a named, reusable prompt body) and **env presets** (a named set of environment
variables, secret values by reference) once, attaches them at any of the five levels through `toolbox_binding`,
and each run freezes the resolved set at start like M2's servers. A step renders its active commands into a new
`{{commands}}` prompt section (slash commands are disabled in every run, so inlining is the one delivery that
reaches every agent), and merges its active presets into the agent's environment. The step record lists every
command and preset with its level, or the reason it was skipped. The htui agent's "add without asking" (`R-AGT-11`)
lands as an htui MCP tool, `toolbox_add`, that the agent's session will be offered once MOD-121 builds that agent:
no session is offered it in M3. M2's known gap, `Binding` holding a server's id in `skill_id`, is closed first,
since two more kinds would otherwise share the pun.

## Shared decisions (every task reads this section)

- **D1 - `Binding.target` (tidy, no behaviour).** `Binding.skill_id: SkillId` (`skill.rs:180`) becomes `target:
  BindingRef`; Mem stores it. `Binding::version_in_force` (`:220`) compares `self.target ==
  BindingRef::Skill(v.skill_id)`; `BindingKey::of` (`:316`) and `resolve` (`:545`) read `target`. Every reader that
  wants a skill id matches `BindingRef::Skill(id)`. 50 sites in 14 files (claim 1: core 24, orch 10, store 8, htui
  8). Postgres: the four `sqlx::query_as!(Binding, ..)` sites cannot map a column into an enum, so they decode into
  a private row struct (`pg/rows.rs`) and convert. `skill_binding_rows` (`pg/read.rs:3944`) returns both kinds and
  does not select `kind`, so its SQL gains `b.kind` (a new `.sqlx` entry, scratch-DB recipe `docs/hr-sandbox.md`,
  memory "sqlx prepare needs a migrated scratch DB"); the other three (`read.rs:3985`, `write.rs:7020`, `:7061`)
  keep byte-identical SQL. `override_graph` (`graph.rs:1638-1648`) keeps its `NotFound{entity:"skill"}` path for
  an id in neither table. The M2 rule that skill and server ids stay disjoint is **kept** (existing tests pin it)
  and not extended: the binding key carries the kind. `Binding` is serialised nowhere persistent (claim 1).
- **D2 - Kinds.** `BindingKind::{Skill, McpServer, Command, EnvPreset}` (serde/column `command`, `env_preset`);
  `BindingRef::{.., Command(CommandId), EnvPreset(EnvPresetId)}` with `From` impls. New ids `CommandId`,
  `EnvPresetId` in `model/ids.rs` (the `McpServerId` pattern). Every exhaustive `match` over `BindingKind` /
  `BindingRef` gains its arms in T2 (`label.rs` `binding_kind`, `BINDING_KINDS`, `binding_kind_after`, `skills.rs`,
  `attach.rs`, store row mapping; the compiler lists them).
- **D3 - Command record.** `htui-core/src/model/command.rs`: `Command { id, name, description, body, created_by,
  created_at, updated_at }`, `NewCommand`, `CommandPatch { name, description, body }` with `apply`. Name rule: the
  skill rule (`skill::validate_name`, 1-64 of `[a-z0-9-]`, no edge or doubled hyphen); `invalid_command_name`.
  Body: non-empty after trim, no NUL, at most `COMMAND_BODY_MAX` = 32 KiB. No versions: one row, CAS on
  `updated_at` (the `mcp_server` precedent; ANA-40 §126's version history for text kinds is not in the PRD's MVP
  and is left for MOD-124's editor). `new_command_refusal`, `command_patch_refusal(current, patch)`.
- **D4 - Env preset record.** `htui-core/src/model/env_preset.rs`: `EnvPreset { id, name, description, entries:
  Vec<(String, EnvValue)>, created_by, created_at, updated_at }`, `NewEnvPreset`, `EnvPresetPatch`. Name rule: the
  MCP rule (`^[a-z][a-z0-9_-]{0,31}$`, `validate_env_preset_name`); no reserved name. Entries: at least one; each
  key an env name (`[A-Za-z_][A-Za-z0-9_]*`), not starting with `secret::RESERVED_PREFIX` (ASCII
  case-insensitive), not listed twice; a `Literal` under a secret-looking key refused (M2's `SECRET_WORDS`), a
  `Secret(name)` must name something. **Share, do not copy**: T2 makes `mcp.rs`'s `is_env_name` (`:261`),
  `looks_secret` (`:225`) `pub(crate)` and `pairs_refusal` becomes `pub(crate) fn pairs_refusal(table: &str, what:
  &str, pairs, valid, case_insensitive)`; M2 passes `"mcp_server"` so its four table-named sentences
  (`:284,294,305,310`) stay byte-identical; presets pass `("env_preset", "env", ..)` (the reserved-prefix arm keys
  on `what == "env"`). "At least one entry" is checked in `env_preset.rs`.
- **D5 - Attachment rules.** Rows of kind `command` and `env_preset`: pin `NULL`, activation `always` or `off`,
  globs and languages empty, position irrelevant: exactly M2's `mcp_server` rule. `check_attachment` applies the
  M2 refusal to every kind but `skill` (one arm, `traits.rs:3979`, generalising `check_mcp_attachment` `:4018`);
  its sentences become builders taking the kind (`binding_has_no_versions(kind)` etc.) whose `mcp_server` output
  equals the existing `pub const`s `MCP_BINDING_HAS_NO_VERSIONS`/`NEVER_GLOBS`/`HAS_NO_GLOBS` (`:3858-3866`, kept,
  pinned by `conformance.rs:17552-17649`); `references_no_row(.., kind.as_str())`. `BindingFacts.target_exists`
  covers the new kinds. Pg's kind-exhaustive spots gain arms: `read.rs:3981` match and the attach-time
  `FOR KEY SHARE` lock on the referent (`write.rs:7005`). Postgres: `toolbox_binding_mcp_shape` is **kept** (its
  name is pinned at `mcp_servers.rs:469-504`) and `toolbox_binding_entry_shape CHECK (kind NOT IN
  ('command','env_preset') OR (pinned_version IS NULL AND activation IN ('always','off') AND cardinality(globs) = 0
  AND cardinality(languages) = 0))` is added (probed on Postgres 18, claim B1c).
- **D6 - Resolution.** Commands resolve exactly like servers: per command the most specific level wins whole,
  `off` hides it (returned inactive), ordered by name bytes. Presets resolve the same way **per preset**
  (`BoundEnvPreset`). To avoid three copies of `resolve_mcp`, T2 extracts the body into a generic
  `resolve_most_specific<T>(candidates, id_of, name_of)` in `model/skill.rs` (or a new `model/toolbox.rs`) that
  `resolve_mcp`, `resolve_commands` and `resolve_env_presets` call; M2's tests stay unchanged; `BoundSkill::collapse`
  is left alone. New seams `bound_commands(scope) -> Vec<BoundCommand>` and `bound_env_presets(scope) ->
  Vec<BoundEnvPreset>` exactly where `bound_mcp_servers` is: traits `WorkerHost` (`store/worker.rs:693`) and
  `GraphSource` (`graph.rs:146`); inherent `MemStore` (`mem.rs:812`), `PgStore` (`pg/read.rs:2218`), `Backend`
  (`backend.rs:391`); trait impls `PgStore`/`Backend` (`htui-store/src/worker.rs`), `Failing`
  (`htui-worker/src/runtime.rs`), `MemStore` GraphSource (`htui-orch/src/fake.rs:1640`), `FakeGraphSource`
  (`fake.rs:1766`), `TestSource` (`graph.rs:2594`), `HostGraphs` (`htui-worker/src/graphs.rs:20`). Not on
  `WorkerStore`. The new `WriteStore` methods have five implementers: `MemStore`, `PgStore`, `Writer`, and the
  spies `UsageSpy` (`htui-agent/src/conformance.rs`) and `SpyStore` (`htui-agent/tests/it/recorder.rs`), which
  forward like their M2 mcp methods.
- **D7 - Env merge.** The key-level merge happens at launch, over the frozen picks (D8), in one pure function
  `plan_env(toolbox, picks, secrets) -> EnvPlan { env: BTreeMap<String,String>, choices: Vec<EnvChoice> }` in
  `htui-orch/src/tools.rs` beside `plan_mcp`. Active presets apply in order of **level ascending, then name
  bytes**, so for one key the most specific level wins and, at one level, the preset whose name sorts last wins;
  every key records which preset set it and whether a later one replaced it. A preset whose `Secret(name)` the
  secrets map lacks is skipped **whole** (`secret_missing(name)`) and contributes no key. `plan_env` and `plan_mcp`
  both read the **unmerged** project-secrets map (so a preset key never satisfies a server's `Secret`); the
  preset map is applied over it only when the spec env is built, after `plan_mcp` and just before `SessionSpec`
  (`engine.rs` after `:10629`): `env.extend(env_plan.env)`. So the agent row's launch env < project secrets <
  presets, and the drivers' `strip_billing_env` and `mark_session` still run after (`cli/mod.rs:626-629`,
  `acp/mod.rs:335-338`). Presets go into the agent's own environment only: not `run_shell` checks, not chat
  sessions (M2 D11 stands). htui sets the env of the stdio servers it renders from their own records; whatever
  the agent process itself passes down to children it starts is the agent's behaviour, not htui's.
- **D8 - Freeze.** `SnapshotToolbox` gains `commands: Vec<SnapshotCommand>` and `env_presets:
  Vec<SnapshotEnvPreset>` (full record, secret **names** only; `#[serde(default, skip_serializing_if =
  "Vec::is_empty")]`, deduped by content, sorted name bytes then id); `SnapshotPhase` gains `commands:
  Vec<TogglePick>` and `env: Vec<TogglePick>` where `TogglePick { index: usize, level, active }` (M2's `McpPick`
  stays as is: renaming it moves serde). `freeze_toolbox` (`graph.rs:643`) does the three reads per distinct live
  phase and sets `toolbox` when any of the three lists is non-empty (today it returns early on `servers.is_empty()`
  at `:681`: restructure). `toolbox` is envelope, outside `topology`; **`phases[]` is hashed**, and
  `SnapshotPhase.mcp` stays out only because `without_picks` (`graph.rs:462-476`, used at `:447`, `:1362`) clears
  it: it must clear `commands` and `env` too, all-empty fast path included, and the new `SnapshotPhase` fields get
  `#[serde(default, skip_serializing_if = "Vec::is_empty")]`. `FEATURE_TOPOLOGY`/`_V2` (`graph.rs:2518,2524`) must
  not move. `GraphSnapshot::V` (2) not bumped. A snapshot written by M2 decodes with both lists empty
  (`SnapshotToolbox` has no `deny_unknown_fields`): no command, no preset.
- **D9 - Prompt.** New section placeholder `Placeholder::Commands`, token `commands`, allowed in the **phase**
  role only (judge and handoff: no), a `SectionName::Commands`, `PromptSpec.commands: Vec<FrozenCommand>`
  (`name`, `body`, `level`), `render::commands` emitting, in name byte order, one
  `<command name="..">\n{body}\n</command>` block per active command after one fixed lead sentence
  (`COMMANDS_LEAD`, a `prompt_digest` input like `COMMAND_QUEUE_TEXT`): "These are the commands attached to this
  step. When the item or a document names one as `/<name>`, follow its body as the instruction." The section is
  placed in the eight default phase bodies **on the skills line**, `{{skills}}{{commands}}`: a section on its own
  line would add an LF between two rendered sections, which `canonical` (`digest.rs:38-66`) does not collapse
  (claim 7), while on one line an empty `commands` renders nothing and every prompt with no command stays
  byte-identical. Places a new variant goes (claim 6): `template.rs` `ALL` (`:161`) and `token` (`:186`)
  (`from_token`, `allowed_in`, `is_section` follow from the deny/allow lists: phase-only section with no edit);
  `SectionName` (`prompt/mod.rs:381-430`) with `render` (`:435`) and `is_protected` (`:466`); `render_sections`
  (`:992`); `trim.rs` `Source` match (`:640-675`) and diff match (`:1115-1133`). **Protected like skills**
  (`Source::Fixed`, not in `trim_order`, added to the `is_protected` test list `mod.rs:1740-1749`): no trim, so no
  `Trimmed` reason; each body is capped at 32 KiB on write. `scrubbed_inputs` masks command names and bodies as it
  masks skills' (`mod.rs:1199-1203`). Existing projects' templates do not hold the token: a bound command is then
  recorded `not_placed`, detected as skills do (`mod.rs:1340` `parsed.used.contains(..)`), and the person adds
  `{{commands}}` in the Templates tab, whose placeholder table (`edit_help::placeholder_table`, iterates `ALL`)
  lists the new token. Pins that move: the Templates-tab snapshots that show default bodies or the placeholder
  table (`it__templates__{browse,browse_80,changed_elsewhere,missing_item_confirm,unknown_placeholder_cursor,
  edit_help,agent_help_asking,agent_help_proposal}`), `it__prompt_render__template_frame` and any golden whose
  template token estimate moves (found by running insta in full, not by grep).
- **D10 - Step record v 7.** `TrimRecord` gains `command_choices: Vec<CommandChoice>` and `env_choices:
  Vec<EnvChoice>` (each `skip_serializing_if = Vec::is_empty`, like `mcp_choices`). `CommandChoice { command:
  CommandId, name, level, activation, active, outcome: CommandOutcome::{Rendered, Skipped(SkipReason)} }` with
  `Skipped(Off)` and new `SkipReason::NotPlaced` (template has no `{{commands}}`; also the outcome for a judge
  or handoff role, which never places it); `EnvChoice { preset: EnvPresetId, name, level, activation, active, outcome:
  EnvOutcome::{Applied, Skipped(SkipReason)}, keys: Vec<EnvKeyChoice { key, from: EnvSource::{Literal,
  Secret(name)}, replaced_by: Option<String> }> }` (names only, never a value; `to_value` scrubs names).
  `RECORD_VERSION` 6 -> 7 (`trim.rs:65`, doc lines `:61,:291,:327`) **and** `TRIM_RECORD_VERSION`
  (`capture.rs:47`); pins that move: `htui-core/src/store/conformance.rs:37527` (`"v": 6`),
  `htui-core/tests/it/prompt_digest.rs:1021`, `prompt_hostname.rs:269`, `prompt_memory.rs:667,678,688`,
  `htui-orch/src/engine.rs:27994`; no `.snap` holds `"v": 6`. The `0043` migration restates the
  `run_step.trim_record` comment for v 7 and the `toolbox_binding.kind` comment for four kinds (pins
  `htui-store/tests/it/migrations.rs:958-975`, T3). The Prompt pane
  (`backlog/detail/prompt.rs`) adds one `command` row per command choice and one `env` row per preset choice, the
  `mcp` row style.
- **D11 - `toolbox_add` (R-AGT-11, unasked add).** One htui MCP tool, `htui-mcp/src/tools/toolbox.rs`, mirroring
  `note_add` (`tools/note.rs`: private args struct with `Deserialize, JsonSchema, deny_unknown_fields`, `DEF`
  with `advertised`, `call` = `args::<T>()` then `scrubbed()` then the store). The argument is a dedicated struct
  per kind, internally tagged `kind: "command" | "env_preset" | "mcp_server" | "skill"`, holding the record's
  fields **without** `id` and `created_by` (the `McpServerDraft` pattern, `htui/src/skills.rs:316`; `New*` carry
  both and derive no `JsonSchema`); the tool mints the id (UUIDv7) and takes `created_by` from `scope.user`. It
  creates the entry **unattached** and returns its kind, id and name. It never edits, deletes or attaches (edits,
  deletions and attaching ask under `R-AGT-11`; no tool for them in M3). Secrets: an env or header value may only
  be a `secret` **reference** or a literal under a key that does not look secret (the D4 rule refuses the rest);
  a secret value is never a tool argument (MOD-121's design note). Text fields go through `scrubbed()` (fails
  closed). Advertised only when `ToolScope.toolbox_writes` is `true`: `ToolScope` lives in
  `htui-orch/src/tools.rs:29`; the new field is `false` in every scope M3 builds (item steps, chats, help), and its
  18 full-literal construction sites gain it (claim B4b: `htui-mcp/src/host.rs:623`,
  `htui-mcp/src/tools/command_async.rs:743`, `htui-mcp/tests/it/{channel,tools_backlog,tools_command,
  tools_command_async,tools_command_log,tools_permission,tools_search}.rs`, `htui-orch/src/engine.rs:10855,27245`,
  `htui-orch/src/tools.rs:654`, `htui/src/agent_worker.rs:1103,2435`, `htui/src/store_worker.rs:8574`,
  `htui/tests/it/mcp_stdio.rs:35`); MOD-121 sets it for the htui agent. Not in `ASKING_TOOLS` (`tools.rs:147`, its
  pin does not move), so `pre_approve` allows it unasked when advertised. Store path: new
  `WorkerStore::{create_command, create_env_preset, create_mcp_server, create_skill}` forwarding to `WriteStore`
  (no fence), implemented by the three `WorkerStore` types only: `MemStore` (`htui-core/src/store/worker.rs:839`),
  `PgStore` and `Writer` (`htui-store/src/worker.rs:121,744`). `create_skill` returns `(Skill, SkillVersion)`.
  `ALL` (`htui-mcp/src/tools/mod.rs:48`) grows to 13, with a `dispatch` arm, the module doc's "twelve tools", and
  the pinned order test `the_table_is_the_pinned_order`.
- **D12 - Forms.** Two new views beside Skills, Templates and MCP servers in the Skills tab (PRD default;
  MOD-124 regroups): `View` (`tabs/skills/mod.rs:67`) gains `Commands` and `EnvPresets`, with `ALL` (`:101`),
  `VIEWS` (`:146`), `stale_kind` (`:91`) and `write_kind` (`:81`). **Commands**: list; editor with name,
  description and a multi-line body built on `crate::ui::text_area::TextArea` (`ui/text_area.rs:53`; the Library's
  `Editor` is private and skill-bound). **Env presets**: list; form with name, description and an entries editor
  in M2's syntax, one `NAME=value` per line with `NAME=@SECRET` a secret reference and `@@` a literal `@`. M2's
  `split_words`, `quote_word`, `pair`, `pairs`, `parse_pairs` and `delete_question` move together from `mcp.rs`
  into a shared `tabs/skills/pairs.rs` as `pub(super)` (their `mcp.rs` tests move with them or stay calling the
  moved functions). Delete asks first and names its binding count. The attach pane works for the new kinds over
  `BindingRef`. Keys: view switching already cycles `View::ALL` (`skills.switch_view`/`skills.prev_view`), so no
  new switch key; each view adds its key stacks in `htui/src/keys/views.rs` (M2's `MCP_BROWSE/MCP_FORM/MCP_CONFIRM`
  pattern) with their test registrations (`source!("ui/tabs/skills/<file>.rs")`, the all-stacks list, the
  stack-to-file table, the form list) and `assert_eq!(views.len(), 101)` (`views.rs:2398`) grows by three per view;
  the `SkillsSwitchView` doc in `catalogue.rs` names the views. Every key and hint goes through `Keys` (guard
  `no_hardcoded_keys`). Pins that move: `htui/tests/it/keys.rs::prev_view_goes_back_and_wraps_over_three_views`
  (four, then five views), and every `it__skills__*`/`it__templates__*` snapshot's chip line (M2 moved about 20;
  `view_chips_if_room` may hide chips at 80 columns).
- **D13 - Scope limits.** Item runs only (chat sessions get no bound command or preset: M2 D11). No versions for
  commands. No per-agent capability flag: commands (inlined) and env (subprocess env) reach every agent, so the
  only skips are `off`, `secret_missing`, `not_placed`. `toolbox_add` is built and tested but offered
  to no session until MOD-121.
- **Migration** `0043_command_env_preset.sql` (next free after `0042`; renumbers at `scripts/hr collect` if a
  sibling lands first, which moves the count pins listed in T3). Tables `command` and `env_preset`; `kind` CHECK
  widened to four kinds; D5's shape CHECK; the trim-record comment for v 7. Not mirrored into the offline cache.
- **Rules for every task.** TDD (tests first); crate-scoped checks only; no workspace gate in an agent;
  `cargo fmt` and `cargo clippy -p <crate> --all-features -- -D warnings` on each crate touched; commit the task
  when its check is green (small commits); never `--no-verify`; never the literal the `htui-agent`
  extensibility test forbids (memory note "zeta").

## Patterns to Mirror
| Category | Source | Pattern |
|---|---|---|
| Record + refusals | `htui-core/src/model/mcp.rs` (whole file) | record, New/Patch, `apply`, one refusal chain, sentences without values |
| Resolver | `mcp.rs` `resolve_mcp` | most specific wins whole, off kept inactive, name bytes |
| Attachment rule | `store/traits.rs` `check_attachment` (`:3959`), `BindingFacts` (`:3871`) | one refusal chain both stores call |
| Store CRUD + CAS | `traits.rs:1357-1379` (`create/update/delete_mcp_server`), `pg/write.rs`, `mem.rs` | CAS on `updated_at`; delete removes its bindings, returns count |
| Migration | `migrations/0042_mcp_server.sql` | table, trigger, CHECKs, comments, trim-record comment |
| Freeze | `htui-orch/src/graph.rs:643` `freeze_toolbox`; `model/run.rs:795-868` | one read per live phase, dedup, index picks |
| Launch plan | `htui-orch/src/tools.rs:236` `plan_mcp`; `engine.rs` `assemble_prompt` (`:9642`), `drive_once` | pure plan feeds spec and record |
| Prompt section | `prompt/template.rs:76` `Placeholder`, `prompt/render.rs:484` `skills`, `prompt/mod.rs:992` `render_sections`, `defaults.rs` | closed enum, section render, default placement |
| Step record | `prompt/trim.rs:160-210` (`McpChoice`, `SkipReason`), `backlog/detail/prompt.rs` | choices list, `describe()`, dim rows |
| MCP tool | `htui-mcp/src/tools/note.rs`, `tools/mod.rs:29-82` | `DEF` + `call`, `advertised`, `args::<T>()`, `scrubbed()` |
| UI worker | `htui/src/store_worker.rs:1049-1071`, `skills.rs` | request enum, `StaleWhat`, snapshot re-read |
| UI view | `htui/src/ui/tabs/skills/mcp.rs`, `library.rs` editor | view, form, delete question |

## Files to Change
| Task | Files | Action |
|---|---|---|
| T1 | `htui-core/src/model/skill.rs` (`Binding.target`), `fixtures.rs`, `store/{mem,conformance}.rs`; `htui-store/src/pg/{read,rows,write,demo}.rs`, `.sqlx` (one new entry), `htui-store/tests/it/skill_attachments.rs`; `htui-orch/src/graph.rs`; `htui/src/skills.rs`, `htui/src/ui/tabs/skills/attach.rs`, `htui/tests/it/{skills,skills_pg}.rs` (50 sites, claim 1) | UPDATE |
| T2 | `htui-core/src/model/{command,env_preset}.rs` (CREATE), `model/{mod,ids,skill,mcp}.rs`, `store/{traits,mod}.rs` (`check_attachment`, sentence builders, trait decls, `BindingFacts`), `store/worker.rs` (`WorkerHost` decls), minimal stubs in every implementer listed in D6 (`htui-core/src/store/mem.rs`, `htui-store/src/{pg/read,pg/write,writer,backend,worker}.rs`, `htui-orch/src/{graph,fake}.rs`, `htui-worker/src/{graphs,runtime}.rs`, `htui-agent/src/conformance.rs`, `htui-agent/tests/it/recorder.rs`), `htui/src/ui/kit/label.rs` and the other exhaustive `match` sites the compiler names (`htui/src/skills.rs`, `tabs/skills/attach.rs`, `pg/read.rs:3981`) | CREATE/UPDATE |
| T3 | `htui-store/migrations/0043_command_env_preset.sql` (CREATE, both tables); command CRUD + `bound_commands` in `htui-core/src/store/mem.rs`, `htui-store/src/pg/{read,write,rows}.rs`, `src/{worker,writer,backend}.rs`, `htui-orch/src/fake.rs`; `.sqlx/query-*.json`; `htui-core/src/store/conformance.rs`, `htui-core/tests/it/mem_store.rs` (case count); `htui-store/tests/it/{migrations,connect,pg_conformance,commands,main}.rs` | CREATE/UPDATE |
| T4 | env-preset CRUD + `bound_env_presets` in the same store files as T3; `.sqlx`; conformance + the two case counts; `htui-store/tests/it/{env_presets,main}.rs` | UPDATE/CREATE |
| T5 | `htui-core/src/model/run.rs` (`SnapshotToolbox`, `SnapshotCommand`, `SnapshotEnvPreset`, `TogglePick`, `SnapshotPhase`), `htui-orch/src/graph.rs` (`freeze_toolbox`, `without_picks`), tests | UPDATE |
| T6 | `htui-core/src/prompt/{template,mod,render,defaults,trim,fixtures}.rs`, `htui-core/src/capture.rs`, `htui-core/src/store/conformance.rs` (`"v": 6`), `htui-core/tests/it/{prompt_digest,prompt_hostname,prompt_memory}.rs`, `htui-core/tests/it/snapshots/*` that move, `htui/tests/it/snapshots/it__templates__*.snap` that move | UPDATE |
| T7 | `htui-orch/src/{tools,engine,promote}.rs` (`plan_env`; `assemble_prompt` fills commands and choices; judge literal `:8925`; fan-out `:7342` and judge `:9122` records; `drive_once` env; `engine.rs:27994` pin), `htui/src/ui/tabs/backlog/detail/prompt.rs`, snapshots that move | UPDATE |
| T8 | `htui-mcp/src/tools/{toolbox,mod}.rs`, `htui-orch/src/tools.rs` (`ToolScope.toolbox_writes`, tests), `htui-core/src/store/worker.rs` (four `WorkerStore` creates + `MemStore` impl), `htui-store/src/worker.rs` (`PgStore`, `Writer`), the 18 `ToolScope` literal sites of D11 (`htui-mcp/src/{host,tools/command_async}.rs`, `htui-mcp/tests/it/*`, `htui-orch/src/engine.rs`, `htui/src/{agent_worker,store_worker}.rs`, `htui/tests/it/mcp_stdio.rs`) | CREATE/UPDATE |
| T9 | `htui/src/{skills,store_worker}.rs` (requests, replies, `StaleWhat`, a request-names const beside `MCP_REQUEST_NAMES` `skills.rs:310` and its pin, `try_serve` routing `store_worker.rs:2911`, snapshot lists for both kinds) | UPDATE |
| T10 | `htui/src/ui/tabs/skills/{commands,pairs,mod,mcp}.rs` (`commands.rs`, `pairs.rs` CREATE), `htui/src/ui/kit/label.rs`, `htui/src/keys/{catalogue,views}.rs`, `htui/tests/it/{skills,keys}.rs`, `htui/tests/it/snapshots/it__{skills,templates}__*.snap` | CREATE/UPDATE |
| T11 | `htui/src/ui/tabs/skills/{env_presets,mod}.rs` (`env_presets.rs` CREATE), `label.rs`, `keys/{catalogue,views}.rs`, `htui/tests/it/{skills,keys}.rs`, snapshots | CREATE/UPDATE |
| close | `HANDOFF.md` close-out (MOD-127 done), `DECISIONS.md`, `docs/decisions/mod/mod-127.md`, PRD milestone row | per lifecycle P2 |

File-set independence (claim B7): by the table, T4/T5, T5/T6 and T9/T10 share no file, but each later task
compiles against the earlier one's types (T5 needs T2-T4's records, T6's `CommandChoice` is read by T7, T10 needs
T9's requests), and T6/T7 share snapshots and the record. No split is worth a second worktree; the lane runs
T1..T11 serially on one checkout.

## Tasks

### Task 1: `Binding.target`, no behaviour  (foundation: verifier)
- **Change**: D1. Compiler-driven; Pg row struct maps `kind` + `ref_id`; Mem stores the ref; one regenerated
  `.sqlx` entry for `skill_binding_rows`.
- **Tests first**: `a_binding_reads_back_its_target_kind` (conformance, Mem and Pg: a skill binding and a server
  binding both list with the right `BindingRef` from `skill_bindings(home)`). Existing tests change only
  mechanically (`.skill_id` -> `.target` / `BindingRef::Skill(..)`, including inside assertions such as
  `conformance.rs:15797`, `graph.rs:3828`, `htui/tests/it/skills.rs:2450`); no expected value changes. The new case
  moves the case counts `htui-core/tests/it/mem_store.rs:65` and `htui-store/tests/it/pg_conformance.rs:86`.
- **Check**: `cargo check --workspace --all-targets --all-features`; `cargo test -p htui-core --all-features --lib
  model::skill store::`; `cargo test -p htui-core --all-features --test it mem_store::`; `cargo test -p htui-store
  --all-features --test it skill_attachments:: mcp_servers:: skill_writers:: pg_conformance::`; `cargo test -p
  htui-orch --all-features --lib graph::`; `cargo test -p htui --features testkit --test it skills`; fmt, clippy on
  touched crates.
- **Commit**: `refactor(core): MOD-127 M3 T1 Binding carries its target`.

### Task 2: command and env-preset records, rules, resolvers (pure)
- **Add**: D2-D6 types, refusals and resolvers; shared helpers out of `mcp.rs`; generic `resolve_most_specific`;
  `check_attachment` arm with kind-parametrised sentence builders (D5); `WriteStore::{commands() ->
  Result<Vec<Command>>, create_command(NewCommand) -> Result<Command>, update_command(id, expected: DateTime<Utc>,
  patch) -> Result<CasOutcome<Command>>, delete_command(id) -> Result<u64>, env_presets, create_env_preset,
  update_env_preset, delete_env_preset}` (the M2 `mcp_server` signatures, `traits.rs:1345-1379`);
  `bound_commands`/`bound_env_presets` on `WorkerHost` and `GraphSource` (D6); minimal stubs so the workspace
  compiles (T3/T4 replace the store ones; spies forward).
- **Tests first** (in `command.rs`, `env_preset.rs`): name rules; body empty/NUL/too long;
  `a_patch_is_judged_against_the_record_it_lands_on` (both); entries: env name, reserved prefix, listed twice,
  literal under secret-looking key refused (each word), secret reference accepted, at least one entry;
  `most_specific_level_wins_whole`, `off_at_a_more_specific_level_hides_it`, `output_orders_by_name_bytes` for
  both resolvers; `pin_glob_and_languages_are_refused_for_a_command_and_a_preset_binding`; serde spellings of the
  two new `BindingKind`s. M2's `mcp.rs` tests run unchanged.
- **Check**: `cargo test -p htui-core --all-features --lib model::`; `cargo check --workspace --all-targets
  --all-features`; fmt, clippy.
- **Commit**: `feat(core): MOD-127 M3 T2 command and env-preset records, rules and resolvers`.

### Task 3: migration and command store  (foundation: verifier)
- **Add**: `0043_command_env_preset.sql` (one transaction, forward-only, `0042`'s shape): `command (id UUID PK,
  name TEXT NOT NULL UNIQUE, description TEXT NOT NULL DEFAULT '', body TEXT NOT NULL CONSTRAINT
  command_body_check CHECK (btrim(body) <> ''), created_by UUID NOT NULL REFERENCES app_user(id), created_at,
  updated_at)` and `env_preset (.., entries JSONB NOT NULL CONSTRAINT env_preset_entries_check CHECK
  (jsonb_array_length(entries) > 0), ..)` (no `DEFAULT '[]'`: it would always fail the CHECK), both with the
  `set_updated_at` trigger; `toolbox_binding_kind_check` widened to four kinds; `toolbox_binding_entry_shape` added
  beside the kept `toolbox_binding_mcp_shape` (D5); table and column comments; the `toolbox_binding.kind` comment
  restated for four kinds; the `run_step.trim_record` comment restated for v 7 (D10's fields, written now so T6
  need not touch the migration). Command CRUD (CAS) and `bound_commands` on Mem and Pg (two queries into
  `resolve_commands`); `delete_command` removes its bindings (`kind = 'command'`) in the same transaction; attach
  takes `FOR KEY SHARE` on the `command` row (the `write.rs:7005` pattern); `set_skill_binding` accepts the kind;
  the `MemStore` `GraphSource` stub in `htui-orch/src/fake.rs` becomes real. `.sqlx` regenerated.
- **Tests first**: conformance (Mem and Pg, names in `CASES` and `run_case_inline`):
  `command_create_edit_delete_with_cas`, `command_refuses_by_rule`, `command_binding_attach_change_detach_at_each_level`,
  `a_command_binding_refuses_pin_and_glob`, `deleting_a_command_takes_its_bindings`,
  `bound_commands_resolves_all_five_levels`. `commands.rs` (mirror `mcp_servers.rs`: `Plant` table on both stores,
  constraint checks, the attach/delete race). `migrations.rs` pins that move (claim B2): applied list and message
  (`:146`, `:166`), `TABLES` entries and its count 61 -> 63 (`:122`, `:184`, `:199`, `:205`, `:216`, doc `:40`),
  `MigrationsPending(42)` (`:4529-4530`, `:4630-4631`, `:4639-4640`, `:4662-4663`), `_sqlx_migrations` count
  (`:4814-4815`), the `MOD127_M2_COLUMN_COMMENTS` entries for `toolbox_binding.kind` and `run_step.trim_record`
  (`:957-975`) plus a new `MOD127_M3_*` comment const chained at `:1509/:1545/:1593/:1620`; `connect.rs:140-141`,
  `:155-157`, `:241-243` (`Pending(42)`, "forty-two"); conformance case counts (`mem_store.rs:65`,
  `pg_conformance.rs:86`). `cache.rs` holds none. A new test that the CHECKs refuse a pinned command binding and a
  blank body on Postgres 18.
- **Check**: `cargo test -p htui-core --all-features --lib store::`; `cargo test -p htui-core --all-features
  --test it mem_store::`; `cargo test -p htui-store --all-features --test it commands:: migrations:: connect::
  pg_conformance:: mcp_servers::`; `cargo check --workspace --all-targets --all-features`; fmt, clippy. Read the
  names that ran.
- **Commit**: `feat(store): MOD-127 M3 T3 command and env_preset tables, command store`.

### Task 4: env-preset store
- **Add**: env-preset CRUD (CAS), `bound_env_presets`, delete takes bindings, as T3 for commands.
- **Tests first**: the T3 conformance list for presets plus `env_preset_entries_round_trip_in_order_with_secret_names`;
  `env_presets.rs` parity table.
- **Check**: as T3 with `env_presets::` (and `mem_store::`, `pg_conformance::` for the case counts).
- **Commit**: `feat(store): MOD-127 M3 T4 env-preset store`.

### Task 5: freeze commands and presets at run start  (foundation: verifier)
- **Change**: D8 in `run.rs` and `freeze_toolbox`. A store error refuses the run start (existing path).
- **Tests first**: `the_frozen_toolbox_holds_commands_and_presets_per_phase_row`,
  `a_phase_attachment_reaches_only_its_phase` (both kinds), `a_toolbox_with_only_a_preset_is_frozen`,
  `an_m2_snapshot_decodes_with_no_command_or_preset`, `a_later_edit_does_not_change_a_started_runs_set`,
  `the_snapshot_carries_secret_names_not_values` (preset, sentinel value), `topology_ignores_the_new_lists`
  (`without_picks` clears them; `FEATURE_TOPOLOGY`/`_V2` unchanged), `resuming_a_run_does_not_refreeze`.
- **Check**: `cargo test -p htui-orch --all-features --lib graph::`; `cargo test -p htui-core --all-features
  --lib model::run`; fmt, clippy.
- **Commit**: `feat(orch): MOD-127 M3 T5 frozen commands and env presets`.

### Task 6: `{{commands}}` section and record v 7 (core)
- **Change**: D9 and D10's types, `RECORD_VERSION`/`TRIM_RECORD_VERSION` 7 and the D10 pins; `PromptSpec.commands`
  (frozen `name`, `body`, `level`, `active`); command choices come out of `assemble` (`Rendered` when placed and
  active, `Skipped(Off)` when inactive, `Skipped(NotPlaced)` when the template lacks the token); env choices are
  set by T7 (assembly does not know the env). The migration comment was written by T3.
- **Tests first**: `commands_render_in_name_order_after_the_lead_sentence`,
  `a_step_with_no_command_renders_byte_identical_prompts` (every default body rendered with the full fixture spec
  before and after the `{{skills}}{{commands}}` edit), `commands_is_a_phase_only_placeholder`,
  `the_commands_section_is_protected`, `a_template_without_the_token_records_not_placed`,
  `command_names_and_bodies_are_scrubbed`, `command_choices_and_env_choices_serialise_names_only`,
  `a_v6_record_decodes`; defaults tests (`every_default_body_parses_in_its_role`, the wrong-role table) stay green.
  Snapshots that move (D9 list) are reviewed and accepted, each diff read.
- **Check**: `cargo test -p htui-core --all-features --lib prompt::`; `cargo test -p htui-core --all-features
  --test it prompt_`; `cargo test -p htui-core --all-features --test it capture::`; `cargo test -p htui-core
  --all-features --lib store::`; `cargo test -p htui --features testkit --test it templates::` (insta; snapshots);
  fmt, clippy.
- **Commit**: `feat(core): MOD-127 M3 T6 commands section and trim record v 7`.

### Task 7: launch - commands into the prompt, presets into the env, the record
- **Change**: `assemble_prompt` (`engine.rs:9642`) fills `PromptSpec.commands` from the phase's frozen command
  picks, beside `with_excerpts` (**not** `phase_spec`, which the handoff shares via `promote::handoff_spec`'s
  `..phase`); the judge spec literal (`:8925-8960`) gets `commands: Vec::new()`. `plan_env` (D7) pure in
  `tools.rs`. `mcp_choices` (`:9694-9721`) becomes one pass that fetches the secrets once when either pick list is
  non-empty and sets both `mcp_choices` and `env_choices`; the records rewritten at `:7342` (fan-out, per
  candidate) and `:9122` (judge, `judge_phase` picks) set `env_choices` too. `drive_once` runs `plan_env` over the
  unmerged secrets and does `env.extend(env_plan.env)` after `plan_mcp`, just before `SessionSpec` (D7). A failed
  secrets fetch fails the step as today. Prompt pane rows (D10). Pin `engine.rs:27994` moved by T6 already.
- **Tests first**: `plan_env`: `the_most_specific_level_wins_a_key`, `at_one_level_the_later_name_wins_and_the_record_says_replaced`,
  `an_off_preset_is_listed_and_sets_nothing`, `a_missing_secret_skips_the_whole_preset`,
  `a_secret_value_reaches_the_env_and_no_record`, `presets_apply_over_project_secrets`.
  Engine also: `a_preset_key_never_satisfies_an_mcp_servers_secret`, `a_handoff_prompt_carries_no_commands`.
  Engine: `a_run_launches_with_the_frozen_presets_in_its_env` (fake driver records `SessionSpec.env`; a preset
  attached after start is absent), `a_run_renders_its_frozen_commands`, `an_m2_snapshot_launches_with_no_preset`.
  Prompt pane: snapshot with one command row, one applied and one skipped preset row.
- **Check**: `cargo test -p htui-orch --all-features --lib tools:: engine::` (read names); `cargo test -p htui
  --features testkit --test it prompt` (insta, full run of the file set it names; impact by running); fmt, clippy.
- **Commit**: `feat(orch): MOD-127 M3 T7 launch commands and env presets and record each choice`.

### Task 8: `toolbox_add` MCP tool (R-AGT-11)
- **Change**: D11.
- **Tests first** (`htui-mcp` tests beside `note_add`'s): `toolbox_add_creates_each_kind_unattached`,
  `a_literal_secret_is_refused_with_the_rule_sentence`, `an_unknown_field_is_refused`,
  `toolbox_add_is_offered_only_with_toolbox_writes`, `no_scope_m3_builds_offers_it` (item step, chat, help),
  `it_is_pre_approved_not_asked` (`htui-orch` `tools.rs`), `a_reply_never_echoes_a_secret_reference_value` (the
  reply names the entry only), the pinned `ALL` order with 13 tools; `WorkerStore` creates on Mem and Pg.
- **Check**: `cargo test -p htui-mcp --all-features`; `cargo test -p htui-orch --all-features --lib tools::`;
  `cargo test -p htui --features testkit --test it mcp_stdio::`; `cargo check --workspace --all-targets
  --all-features`; fmt, clippy.
- **Commit**: `feat(mcp): MOD-127 M3 T8 toolbox_add adds entries unasked`.

### Task 9: UI worker plumbing
- **Change**: `StoreRequest::{CreateCommand, EditCommand, DeleteCommand, CreateEnvPreset, EditEnvPreset,
  DeleteEnvPreset}` (`Box`ed drafts and patches as `CreateMcpServer{draft: Box<McpServerDraft>}`,
  `store_worker.rs:1049-1071`; `StoreRequest::name` arms `:1654`; routed in `try_serve` `:2911` to `skills::serve`),
  replies `CommandWritten`/`EnvPresetWritten` (the `McpServerWritten` shape `:1980`) and `StaleWhat::{Command,
  EnvPreset}` (`skills.rs:191`); `CommandDraft`/`EnvPresetDraft` (the `McpServerDraft` pattern `skills.rs:316`,
  shared with T8's tool args if the shapes match); `SkillsSnapshot` gains `commands`, `env_presets` and
  `command_of`/`env_preset_of(&Binding)` (`:44`, `:159`). Request names: `COMMAND_REQUEST_NAMES` and
  `ENV_PRESET_REQUEST_NAMES` beside `MCP_REQUEST_NAMES` (`skills.rs:310`) with the sibling pin of
  `request_names_match_the_name_arms`.
- **Tests first**: `create_edit_delete_a_command`, `create_edit_delete_an_env_preset`, `a_stale_edit_answers_stale`
  (both), `the_snapshot_lists_commands_presets_and_their_bindings`.
- **Check**: `cargo test -p htui --features testkit --lib skills:: store_worker::`; fmt, clippy `htui`.
- **Commit**: `feat(ui): MOD-127 M3 T9 command and env-preset requests and snapshot`.

### Task 10: Skills tab - Commands view
- **Change**: D12 for commands; `pairs.rs` extraction from `mcp.rs` (M2 behaviour unchanged, its tests green);
  view stacks in `keys/views.rs` with their registrations; `prev_view_goes_back_and_wraps_over_three_views`
  becomes four views; chip lines in the skills and templates snapshots move (each diff read: only the chip line).
- **Tests first**: `create_a_command_through_the_editor`, `an_empty_body_is_refused_inline`,
  `attach_a_command_at_item_kind_level`, `deleting_a_command_names_its_bindings`, snapshot
  `it__skills__commands`.
- **Check**: `cargo test -p htui --features testkit --test it skills templates keys no_hardcoded_keys::
  kit_chrome::` (substring filters: `keys` also runs `backlog_keys::` and `keys_file::`; read the names);
  `cargo test -p htui --features testkit --lib keys::`; fmt, clippy; snapshot diffs read.
- **Commit**: `feat(ui): MOD-127 M3 T10 Commands view`.

### Task 11: Skills tab - Env presets view
- **Change**: D12 for presets (entries in M2's `NAME=value` / `NAME=@SECRET` syntax via `pairs.rs`); the
  prev-view test becomes five views; chip lines move again.
- **Tests first**: `create_a_preset_through_the_form`, `a_literal_secret_is_refused_inline`,
  `a_reserved_prefix_key_is_refused_inline`, `attach_a_preset_at_workspace_level`,
  `deleting_a_preset_names_its_bindings`, snapshot `it__skills__env_presets`.
- **Check**: as T10.
- **Commit**: `feat(ui): MOD-127 M3 T11 Env presets view`.

## Run shape and review
- **Lane shape**: `scripts/task-lane.js`, one lane T1-T11 serial on this checkout, one implementer per task from
  `.claude/plans/mod-127-toolbox-binding-m3.briefs/Tn.md`. **Verifier** for T1, T3, T5 (foundation) and the fix
  round only.
- **Gate**: once after the lane, `bash scripts/gate.sh`, plus `cargo clippy --workspace -- -D warnings`
  (featureless).
- **Review**: `rust-reviewer` once over `git diff <base>..HEAD` (base = this plan's commit), one fix round.
- **Owed on the host**: merged-tree Postgres gate and count pins if a sibling migration lands first; one real
  Claude CLI run with a bound command and preset (a sandbox has no logged-in CLI).

## Validation
```bash
cargo test -p htui-core --all-features --lib model:: prompt:: store::
cargo test -p htui-store --all-features --test it commands:: env_presets:: migrations:: pg_conformance:: skill_attachments:: mcp_servers::
cargo test -p htui-orch --all-features --lib graph:: tools:: engine::
cargo test -p htui-mcp --all-features
cargo test -p htui --features testkit --test it skills:: prompt
bash scripts/gate.sh && cargo clippy --workspace -- -D warnings
```

## Risks
| Risk | Likelihood | Mitigation |
|---|---|---|
| T1 tidy touches many readers of `skill_id` | High | alone, no behaviour, compile-driven, verifier |
| Default-body edit moves golden prompts or digests | Medium | `{{skills}}{{commands}}` on one line (claim 7); `a_step_with_no_command_renders_byte_identical_prompts`; full insta run in T6/T7 |
| A secret value lands in a record, snapshot, log or tool reply | Low, High impact | names only (D4, D7, D10, D11); sentinel tests in T5, T7, T8 |
| Env merge order surprises a person | Medium | D7 states it; the record shows each key's source and replacement |
| `toolbox_add` offered somewhere by accident | Low | `toolbox_writes` false everywhere; `no_scope_m3_builds_offers_it` |
| New migration moves count pins | High | T3 lists them; renumber at collect |
| Three resolvers drift | Medium | one generic `resolve_most_specific` |

## Acceptance
- [ ] T1-T11 committed; every earlier skill, M1 and M2 test unchanged in assertion (pins named in D10 excepted)
- [ ] A command and a preset attached at each of five levels resolve most-specific-wins on both stores
- [ ] A run renders exactly its frozen commands and launches with exactly its frozen presets' env; later edits
      do not reach it; every command and preset appears in the step record with its level or skip reason
- [ ] No secret value in any stored record, snapshot, log, `Debug` output, tool reply or managed-repo file
- [ ] `toolbox_add` creates each kind unattached, unasked, and is offered to no M3 session
- [ ] Gate green (or the named flake); reviewer findings applied or deferred with the maintainer

## Verified claims
Step 3.5, 2026-11-16, against the tree at `f7433a54` (two read-only fact-check agents; the plan above is already
amended where a claim was off).

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| A1 | `Binding.skill_id` -> `target` is constructor edits only, no `.sqlx` | **falsified, amended** | rustc with the field `#[deprecated]` (tree copy): 50 sites in 14 files; four `query_as!(Binding, ..)` sites (`pg/read.rs:3944,3985`, `pg/write.rs:7020,7061`); `skill_binding_rows` returns both kinds without `kind` -> SQL change, new `.sqlx`; some sites sit in assertions. `Binding` not persisted anywhere |
| A2 | `mcp.rs` env helpers shareable, M2 sentences unchanged | amended | `pairs_refusal` hard-codes "mcp_server" in four sentences (`:284,294,305,310`): add a `table` parameter; reserved-prefix arm keys on `what == "env"` |
| A3 | `resolve_mcp` expressible as a generic | confirmed | stable sort by `Reverse(level)`, first per id, name bytes (`mcp.rs:487-509`); `collapse` unrelated |
| A4 | one non-skill arm in `check_attachment` | amended | arm at `traits.rs:3979` -> `check_mcp_attachment` `:4018`; sentences are pinned `pub const`s (`:3858-3866`, `conformance.rs:17552-17649`): kind builders whose mcp output equals them; Pg `read.rs:3981` match and `write.rs:7005` lock gain arms |
| A5 | `bound_mcp_servers` on `WorkerStore` | **falsified, amended** | on `WorkerHost` (`store/worker.rs:693`) and `GraphSource` (`graph.rs:146`); impls listed in D6; spies implement only `ReadStore`/`WriteStore` |
| A6 | placing `Placeholder::Commands`; skills trimmable | **amended** | `ALL`/`token` plus `SectionName`/`render`/`is_protected`/`render_sections`/`trim.rs` matches; skills is protected and never trimmed (`mod.rs:473`, `trim.rs:671`): commands protected, no `Trimmed` reason; scrub like skills (`mod.rs:1199-1203`); `not_placed` from `mod.rs:1340` |
| A7 | own-line `{{commands}}` keeps prompts byte-identical | **falsified, amended** | `canonical` collapses only 3+ LFs (`digest.rs:38-66`), `wrap` ends without LF: an extra `\n` between sections. `{{skills}}{{commands}}` on one line keeps bytes; Templates-tab snapshots still move |
| A8 | `toolbox` outside topology; M2 snapshots decode | amended | `phases[]` is hashed; `without_picks` (`graph.rs:462-476`) clears `mcp` and must clear the new lists; `freeze_toolbox` early-returns on no servers (`:681`); no `deny_unknown_fields` |
| A9 | `drive_once` order; merge point | amended | `env_for` `:10526` -> `check_env_files` `:10539` -> `plan_mcp` `:10601` -> `SessionSpec` `:10641`; merging before `plan_mcp` would let a preset satisfy a server secret: merge after it. Driver precedence confirmed `cli/mod.rs:626-629`, `acp/mod.rs:335-338` |
| A10 | `PromptSpec.commands` filled in `phase_spec` | **amended** | `phase_spec` is shared with the handoff (`promote::handoff_spec` uses `..phase`): fill in `assemble_prompt`; judge literal `:8925`; records also rewritten at `:7342`, `:9122` |
| A11 | v 6 pins | confirmed, list completed | `trim.rs:65`, `capture.rs:47`, `conformance.rs:37527`, `prompt_digest.rs:1021`, `prompt_hostname.rs:269`, `prompt_memory.rs:667,678,688`, `engine.rs:27994`, `migrations.rs:958-975` |
| B1 | `0043` free; draft migration applies; constraint names | confirmed / amended | `sqlx migrate run` 1-42 then the draft on Postgres 18 (scratch DBs dropped): pinned command, glob preset, pinned server refused; plain rows insert; blank body and empty entries refused. Keep `toolbox_binding_mcp_shape` (name pinned `mcp_servers.rs:469-504`); `created_by NOT NULL`; no `DEFAULT '[]'` on `entries` |
| B2 | new-migration pins | amended | list in T3 (`connect.rs`, `migrations.rs`, conformance counts); `cache.rs` holds none |
| B3 | M2 CRUD signatures | amended | delete returns `Result<u64>`; Pg delete removes `kind = 'mcp_server'` bindings in one transaction; attach `FOR KEY SHARE` |
| B4 | `ToolScope` in `htui-mcp`; tool args are `New*`; spies implement `WorkerStore` | **falsified, amended** | `ToolScope` is `htui-orch/src/tools.rs:29` with `user: UserId`; 18 literal sites; `New*` carry `id`/`created_by` and no `JsonSchema` -> draft structs; `WorkerStore` impls are `MemStore`, `PgStore`, `Writer` only; `ALL` `[&ToolDef; 12]` + `dispatch` + doc; `ASKING_TOOLS` pin does not move |
| B5 | view-switch keys; `pairs` syntax; editor widget | **falsified, amended** | no switch keys (views cycle `View::ALL`); stacks in `views.rs` (`views.len()` 101); `prev_view_goes_back_and_wraps_over_three_views` moves; syntax `NAME=@SECRET`, `@@`; five helpers move together; `TextArea` (`ui/text_area.rs:53`); guards are `it` modules |
| B6 | T9 plumbing | amended | `MCP_REQUEST_NAMES` `skills.rs:310` + sibling pin; `StaleWhat` `skills.rs:191`; `try_serve` `store_worker.rs:2911` |
| B7 | every neighbour shares a file | **falsified, amended** | T4/T5, T5/T6, T9/T10 disjoint by file; serial anyway by compile dependency |
