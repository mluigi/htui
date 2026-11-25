# Plan: MOD-128 M2 - Readiness probe and probe status

**Source PRD**: `.claude/prds/mod-128-toolbox-bundles.prd.md` (D-A: desired state only, no run change)
**Selected Milestone**: 2 - Readiness probe and probe status
**Status**: complete (2026-11-25) - T1-T5 `18529b74`..`3ad28c76`, review fix round F1 `5450788a`..`a1e1ceb0`, F2 `d8049088`..`acb44d91`.
**Complexity**: Medium-Large (one catalogue field and a pure classifier in `htui-core`; one runner in `htui-agent`;
one request/reply pair in the `htui` workers; two views). No migration, no store schema, no run change.
**Plan-only waiver**: `plan`'s confirm gate is waived (run from `/handoff-run`, sandbox `hr/MOD-128`, base `8cd8423d`).
**Requirements**: `R-LATER-7`, `R-AGT-10`, `R-BOX-2`, `R-TUI-7`, `R-NF-2` (a check never starts a daemon).
Design: `docs/ANA-39.md` §7.1, §8 Q2/Q3; `docs/decisions/mod/mod-181.md`.

## Questions for the maintainer

None blocking. Every open point has a stated default; the three worth a look at the gate are D3 (what "wrong
surface" can mean), D7 (the LLM-provider fact) and D9 (a Headroom version pattern).

- **Q1 - Serena's agent interface** (carried from M1). Without `--agent-interface tools` Serena's MCP server
  publishes only its REPL tools. **Default:** unchanged, no flag; `expected_tools` stays empty. M2 does not read it.
- **Q2 - Version floors** (carried from M1). Graphify `min 0.9.119` and Headroom `0.44.0`. **Default:** unchanged.
  Effect worth knowing: the Graphify on this sandbox is 0.9.63, so M2's probe reads it as **wrong surface (0.9.63,
  want 0.9.119 or later)**, which is what the floor is for.
- **Q3 - Expected tool names are not compared in M2.** See D3: the only way to list a session's published tools is
  to spawn `gortex mcp`, which **starts a daemon even with `--proxy`** (verified). Default: version range only;
  the session-level name check belongs to MOD-177's admission, which runs the real session anyway.

## Summary

M2 adds the readiness probe as catalogue data (`ready` on each entry), a pure classifier in `htui-core` that maps
what a probe saw to `not installed | not running | warming | wrong surface | ready` (plus `unknown` when a check
could not be read), and a runner in `htui-agent` that resolves each entry's binary on the local box and runs the one
declared, read-only status command (Gortex: `daemon status --format json --loading-wait 0`), bounded by a deadline.
A new `StoreRequest::BundleReadiness { refresh }` serves it from the agent runtime with a short cache. The Skills
tab `Tools` view shows each entry's readiness, installed vs latest, daemon and binary part status and the
LLM-provider fact; Settings > Boxes `code tools` gains a `ready` cell. Nothing is stored, nothing starts, no run
changes.

## Shared decisions (every task reads this section)

- **D1 - Names.** Pure model: `htui_core::model::readiness` (`Readiness`, `LlmSeen`, `EntryStatus`, `Found`,
  `DaemonOutcome`, `classify`, `llm_seen`). Catalogue field: `ready` on `BundleEntry`. Runner:
  `htui_agent::bundle_ready`. Request: `StoreRequest::BundleReadiness { refresh: bool }`; reply
  `StoreReply::BundleReadiness(Vec<EntryStatus>)`, one row per catalogue entry in key order. The UI word is
  `ready` for the column and the state words above.
- **D2 - Catalogue data** (`bundles.json`, every entry gets `ready`; `revision` stays 1 because `ready` is not
  stored and moves no seed plan; a test pins that the seed plan is unchanged by it):
  ```json
  "ready": {
    "binary": "binary",
    "daemon": { "args": ["daemon","status","--format","json","--loading-wait","0"], "deadline_ms": 5000,
                "ready_field": "ready", "version_field": "version",
                "version_pattern": "^v?([0-9][0-9.]*)", "warming_exit": 75, "verified_on": "0.64.11" } | null,
    "llm": { "env": ["GORTEX_LLM_PROVIDER"],
             "files": [ { "path": "{home}/.gortex/config.yaml", "line": "^llm:" } ] } | null
  }
  ```
  `binary` is the key of the entry's `binary` part; the probe runs that part's resolved tool (`binary.probe` is a
  `box_probe/spec.json` key), so no command name lives in code. Only `gortex` has `daemon` and `llm`; the other
  three have both `null` (their readiness is presence plus version). Validation (extends `bundle::validate`, one
  sentence naming the entry, first refusal wins): `binary` names a part of kind `binary`; `daemon` set only when the
  entry has a `daemon` part, and then required; `args` non-empty, no NUL, no `{`; `deadline_ms` in 500..=30000;
  `ready_field` and `version_field` non-empty; `version_pattern` compiles with exactly one capture group;
  `warming_exit` in 1..=255; `verified_on` a dotted numeric version admitted by the entry's `version` range;
  `llm.env` names pass `mcp::is_env_name`; `llm.files[].path` starts with `{home}/` and has no other placeholder;
  `llm.files[].line` compiles. D12 of M1 stands: no tool name appears in code (`the_bundle_code_names_no_tool`).
- **D3 - Classification** (pure, `readiness::classify(entry, found, daemon) -> Classified`; first match wins):
  1. no `found` binary → `NotInstalled`;
  2. entry has no `daemon` probe: a version known and not admitted by `entry.version` → `WrongSurface { found, want }`,
     else `Ready` (a presence-only tool with no version reads `Ready`);
  3. `daemon` outcome `Unreadable(why)` (spawn failed, deadline, not UTF-8) → `Unknown { why }`;
  4. exit code equal to `warming_exit` → `Warming`;
  5. any other non-zero exit → `NotRunning` (the stderr tail rides in `detail`);
  6. exit 0 and stdout not a JSON object holding `ready_field` as a bool → `WrongSurface { found: "status without
     `<field>`", want: <range> }`; `ready_field` false → `Warming`; `ready_field` true → the `version_field` text
     through `version_pattern`; a version not admitted by `entry.version` → `WrongSurface`, else `Ready`.
  **Wrong surface means the version range only.** The expected tool names are not compared: the only listing of a
  session's tools is `gortex mcp`, which starts a daemon (fact-check C6), and `gortex tools list/describe` follows
  the daemon's own preset and mode, not a session's `--tools` (C7). `VersionRange::admits(&self, &str) ->
  Option<bool>` (`None` for a non-numeric string; dotted numeric compare, missing parts are 0) is added in T1.
- **D4 - Never start anything.** The runner runs exactly `<resolved binary> <daemon.args>` once per entry. No other
  subcommand, no `mcp`, no `daemon start`, nothing spawned from a tool's own help. The catalogue's `verified_on`
  names the release the command was shown read-only on (C1, C2). The runner's fake in tests records every argv and
  gives every other subcommand a branch that writes a `STARTED` sentinel; each case asserts the sentinel absent and
  the recorded argv equal to the catalogue's (success metric: 0 daemons started). `--exact` (recounts the whole
  store) and `--watch` (never exits) stay out of `args`; validation cannot name tool flags (D12 of M1), so the
  fake's argv assertion is the guard.
- **D5 - Where it runs.** `htui_agent::bundle_ready::probe_entries(catalogue, spec, env, now) -> Vec<EntryStatus>`,
  local box only, on demand. Each entry's binary resolves through `probe::resolve_tool` with
  `<install root>/tools/bin` appended to `PATH` exactly as `box_probe::probe_box` does (`append_to_path`,
  `pub(crate)`), with versions forced on; the daemon child runs through the same bounded runner as the box probe's
  `ask` children with `version_timeout` set to the entry's `deadline_ms`. Entries run concurrently (at most four).
  The agent runtime caches a read for `READY_TTL` (30 s); `refresh: true` bypasses it. Joined and cached exactly like
  `ToolVersions` (mirror `ask_tool_versions`, `ToolRead`, `Background::reading`, the panic last word).
- **D6 - Installed vs latest.** `EntryStatus.installed` is the resolved binary's version (`None` when absent, empty
  for presence-only). `latest` is not part of this reply: a view that wants it also sends the existing
  `StoreRequest::ToolVersions { refresh: false }` and joins by `entry.install` == `ToolLatest.key`; the word comes
  from `htui_agent::install::tool::plan::older` (the one comparison the install plan uses).
- **D7 - The LLM-provider fact.** `LlmSeen::{ NotProbed, Env(name), File(path), NotSeen }`, only for an entry with
  `llm` data. Sources are this process's environment (what a daemon htui starts would inherit) and one line pattern
  per file (`^llm:` in `~/.gortex/config.yaml`; no YAML dependency exists in the workspace). Gortex's status payload
  carries no provider field and its daemon's own environment cannot be read from outside (C8). The view says
  `seen in <name>` or `not seen here (the daemon's own env is not readable)`, **never "not configured"**. A repo's
  `.gortex.yaml` is per target and belongs to MOD-177.
- **D8 - Nothing stored.** Readiness is read, cached in memory and shown; no table, migration, `BundleStore`
  method or conformance case changes, so no count pin moves.
- **D9 - Spec change.** `box_probe/spec.json` gains a version pattern for `headroom`
  (`{"args": ["--version"], "pattern": "^headroom, version (\\S+)"}`, shown against 0.44.0, C9), so its floor can be
  checked. `serena` stays presence-only (not installed on this box; unverified). A versioned tool counts present
  only when its version was captured (box probe OQ-11), so a Headroom whose `--version` prints something else reads
  absent on the next box probe; the spec digest changes, which moves whatever pins it (T2 lists them).
- **D10 - Keys.** `skills.tools_probe` (refresh readiness) is new; its default key is chosen by T4 from keys free in
  the Skills tools stack (the catalogue's conflict test names a clash); nothing is hardcoded. Settings > Boxes reuses
  its existing tools-view refresh. The Skills view asks for readiness once when first shown and again only on the
  key; nothing polls.
- **D11 - Test fixtures.** A fake tool is a script written with `tests/rust/write_executable.rs` (`#[path]`), never
  `fs::write` plus `chmod`. Tests of the real tool are not written (host-owed, below).
- **D12 - Gates.** Task checks are crate-scoped. Agents never run `scripts/gate.sh`; the main thread runs it once
  after the lane. The review gate is `rust-reviewer`, once.

## Verified claims (plan fact-check, 2026-11-25, sandbox Gortex v0.64.11+c7abb9b9)

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| C1 | `gortex daemon status --format json --loading-wait 0` against a running daemon exits 0 with JSON holding `ready`, `version`, `warmup_seconds`, `tool_preset` | **verified** | run in this sandbox: `ready: true`, `version: "v0.64.11+c7abb9b9"`, `warmup_seconds: 186`, `tool_preset: "core"` |
| C2 | The same command with no daemon exits 1, prints "daemon not reachable", and starts nothing | **verified** | scratch `HOME`/`XDG_RUNTIME_DIR`: exit 1; `pgrep` count before = after; the scratch dir stayed empty. `gortex status` and `gortex tools list` behave the same (exit 1, no spawn) |
| C3 | A daemon that is still loading reads as `ready: false` in that JSON, or exit 75 | **plausible, not shown** | `--help` ties exit 75 to `--loading-wait 0` for graph queries; the session banner showed "warming up" for a running daemon, and a started daemon logged phase `parallel_parse`. Could not be induced without starting a daemon; D3 accepts both. **Owed on the host:** one status read while a daemon loads |
| C4 | `gortex daemon status` is read-only | **verified by behaviour + help** | no process, socket or file appeared (C2); help describes it as "Show daemon PID, uptime, ..."; `--exact` recounts the store (heavy) and is never used |
| C5 | `gortex mcp --proxy` errors when no daemon runs | **falsified** | with a scratch `HOME` it printed "[gortex daemon] detached (pid ...)" and proxied to a daemon it had just started. The scratch daemon was killed and its dirs removed. Nothing in M2 spawns `gortex mcp` |
| C6 | "Wrong surface" can be checked by listing a session's tools after the state probe says ready | **falsified** | needs `gortex mcp` (C5); a daemon dying between the two steps would start one |
| C7 | `gortex tools list/describe` shows the surface a `--tools readonly,-ask` session publishes | **falsified** | the daemon's registry follows its own `tool_preset: core` / `tool_preset_mode: defer`: `tools describe read_file` and `find_usages` answer "no tool named ... is registered" (exit 0); `tools list` output stops at ~25 KB (36 of the readonly preset). D3 uses the version range only |
| C8 | The status payload says whether an LLM provider is configured | **falsified** | keys: `binary_checked, build_lane, enrichment, ..., tool_preset, tool_preset_mode, version, views, warmup_seconds, workspaces`; no provider field. `gortex provider list` lists registered custom providers and gateway presets only; `~/.gortex/config.yaml` here holds `repos:` and no `llm:` |
| C9 | `headroom --version` prints a version a pattern can read | **verified** | `headroom, version 0.44.0` (exit 0, offline env set). `graphify --version` prints `graphify 0.9.63` (matches the existing pattern). `serena` is not installed here: not probed |
| C10 | `probe::run_bounded` and `box_probe::append_to_path` are `pub(crate)` in `htui-agent`, so the runner must live in that crate | **verified** | source of both (`probe.rs:1048`, `box_probe/mod.rs`) |
| C11 | `run_bounded` takes its deadline from `ProbeEnv.version_timeout`; a copy of the env with another timeout is how a caller sets one | **verified** | `run_bounded` source: `tokio::time::timeout(env.version_timeout, ...)`; `probe_box` clones `ProbeEnv` |
| C12 | The tool-versions request has a cache, joined reads and a panic last word to mirror | **verified** | `AgentRuntime.tool_versions` (`agent_worker.rs:2937`), `ask_tool_versions`, `ToolRead`, `run_tool_versions` (5381) |
| C13 | A new request touches `store_worker.rs` (`StoreRequest`, `try_serve`, `spawn_with_concepts` lists), `agent_worker.rs` (`serve_request`) and `testkit.rs` (`Harness::drive` list) | **verified** | `search text StoreRequest::ToolVersions`: those sites, plus `settings/boxes.rs` `on_reply` |
| C14 | `older` is callable from the `htui` crate | **verified** | `settings/boxes.rs` imports `install::tool::plan::older` |
| C15 | Settings > Boxes `code tools` is one row per tool seed key and is the local box only | **verified** | `render_tools`: header "code tools on {host} (this box)", cells key/installed/latest/state |
| C16 | No YAML crate in the workspace | **verified** | no `serde_yaml`/`serde_norway` line in the root or `htui-agent` `Cargo.toml` |
| C17 | `revision` need not move: `ready` is not stored | **verified by design** | M1 D2: Postgres holds seeded entry key and revision, owned rows and switches only |
| C18 | Task independence | **verified** | file sets below; T1, T2, T3 are chained by types, T4 and T5 both read T3's reply and share no file; run as one serial lane |
| C19 | Integration tests are `crates/<crate>/tests/it/<name>.rs`, registered by a `mod <name>;` line in `tests/it/main.rs`; `htui-agent/tests/extensibility.rs` stays outside `it` | **verified** | `ls crates/htui-agent/tests` (`extensibility.rs`, `fixtures`, `it`), `tests/it/main.rs` opens with `mod acp_conformance; ...`; `htui` Tools-view tests are the "Tools view (MOD-128 M1 T6)" section of `tests/it/skills.rs`; keys are documented in `docs/htui-keys.md` and defined in `keys/catalogue.rs` only (no keys file) |
| C20 | `the_bundle_code_names_no_tool` sweeps `src` files whose stem is `bundle` (or under a `bundle/` dir) and `skills/tools.rs`, production half only, for `gortex serena graphify headroom zzet gortexhq graphifyy headroom-ai serena-agent` | **verified** | its source (`extensibility.rs:402`). `readiness.rs` and `bundle_ready.rs` are outside it today; T2 widens the sweep to them. Test halves (`#[cfg(test)] mod tests`, `tests/`) may name tools |

## Task file sets (independence check)

| Task | Files owned |
|---|---|
| T1 | `crates/htui-core/src/model/bundle.rs`, `crates/htui-core/src/model/bundles.json`, `crates/htui-core/src/model/readiness.rs` (new), `crates/htui-core/src/model/mod.rs` |
| T2 | `crates/htui-agent/src/bundle_ready.rs` (new), `crates/htui-agent/src/lib.rs`, `crates/htui-agent/src/box_probe/spec.json`, `crates/htui-agent/tests/it/bundle_ready.rs` (new), `crates/htui-agent/tests/it/main.rs` (`mod bundle_ready;`), `crates/htui-agent/tests/extensibility.rs` (the no-tool sweep), the pins a spec change moves (found by the run) |
| T3 | `crates/htui/src/store_worker.rs`, `crates/htui/src/agent_worker.rs`, `crates/htui/src/testkit.rs` |
| T4 | `crates/htui/src/ui/tabs/skills/tools.rs`, `crates/htui/src/ui/tabs/skills/mod.rs`, `crates/htui/src/keys/catalogue.rs`, `crates/htui/src/keys/views.rs` (only if the view's key stack lives there), `docs/htui-keys.md`, `crates/htui/tests/it/skills.rs` (the Tools-view section) and its snapshots |
| T5 | `crates/htui/src/ui/tabs/settings/boxes.rs`, `crates/htui/tests/it/box_settings.rs`, its snapshots |

Intersections: T1/T2 meet only through `htui_core::model` types (T2 starts after T1 lands); T3 only through T2's
function; T4 and T5 share nothing but T3's reply type. One lane, serial: T1 → T2 → T3 → T4 → T5.

## Tasks

### T1 - Catalogue `ready` data, `admits`, and the pure classifier (`htui-core`)

Read: the shared decisions D1-D4, D7. Owns the `htui-core` files in the table.

- `bundle.rs`: `pub struct ReadyProbe { pub binary: String, pub daemon: Option<DaemonProbe>, pub llm: Option<LlmProbe> }`,
  `DaemonProbe { args: Vec<String>, deadline_ms: u32, ready_field: String, version_field: String, version_pattern:
  String, warming_exit: u8, verified_on: String }`, `LlmProbe { env: Vec<String>, files: Vec<LlmFile> }`,
  `LlmFile { path: String, line: String }` (strict serde, `deny_unknown_fields`); `BundleEntry.ready: ReadyProbe`
  (required, so a new entry must say). `VersionRange::admits(&self, version: &str) -> Option<bool>`.
  Validation per D2 added to `bundle::validate`. `bundles.json`: `ready` on all four entries (gortex with
  `daemon` and `llm`, the others `null`/`null` with `binary: "binary"`).
- `readiness.rs`: `Readiness { NotInstalled, NotRunning, Warming, WrongSurface { found: String, want: String },
  Ready, Unknown { why: String } }` with `word(&self) -> &'static str` (`not installed`, `not running`, `warming`,
  `wrong surface`, `ready`, `unknown`); `LlmSeen`; `Found { version: Option<String>, path: String }`;
  `DaemonOutcome { Answered { exit: i32, stdout: String, stderr: String }, Unreadable(String) }`;
  `Classified { readiness: Readiness, daemon_version: Option<String>, detail: String }`;
  `classify(entry: &BundleEntry, found: Option<&Found>, daemon: Option<&DaemonOutcome>) -> Classified`
  (D3); `llm_seen(probe: &LlmProbe, env: &dyn Fn(&str) -> Option<String>, file: &dyn Fn(&str) -> Option<String>) ->
  LlmSeen` (env names first, then files in order; `file` receives the path with `{home}` unexpanded and the caller
  expands, so this stays pure); `EntryStatus { key, readiness, installed: Option<String>, path: Option<String>,
  daemon_version: Option<String>, llm: LlmSeen, detail: String, read_at: DateTime<Utc> }` (`Clone, PartialEq`) and
  `EntryStatus::part_word(&self, part: &BundlePart) -> String` (daemon part: `running` for `Ready` and
  `WrongSurface`, `warming`, `not running`, `-` when not installed; binary part: the installed version, `installed`
  for presence-only, `not installed`).
- Tests (unit, in `readiness.rs` and `bundle.rs` beside M1's): every D3 branch with the bundled gortex entry (not
  installed; no daemon probe, version below and above the range, none; unreadable; exit 75; exit 1; exit 0 with
  `ready:false`; with `ready:true` in and out of range; not JSON; JSON without the field; a pattern that does not
  match); `admits` edges (`0.64.11` in, `0.65.0` out, `0.64` in, `x` is `None`); each validation refusal names the
  entry; a test-only fifth entry with a `ready` block loads (the "zero lines of src" metric); `llm_seen` env first,
  then file, then `NotSeen`; the seed plan built from the bundled catalogue equals the one before this task (D2).
- Check: `cargo test -p htui-core --all-features --lib -- model::readiness:: model::bundle::` then
  `cargo clippy -p htui-core --all-features -- -D warnings` and `cargo fmt -p htui-core -- --check`.

### T2 - The runner and the spec change (`htui-agent`)

Read: D2-D5, D9, D11. Needs T1's types.

- `bundle_ready.rs`: `pub async fn probe_entries(catalogue: &BundleCatalogue, spec: &EffectiveSpec, env: &ProbeEnv,
  now: DateTime<Utc>) -> Vec<EntryStatus>`. Per entry: take the `binary` part's `probe` key, look up its `ToolProbe`
  in `spec.spec.tools` (absent from the spec → `NotInstalled`), resolve it on a copy of `env` with versions on and
  the install root's `tools/bin` appended (D5), build `Found`; when `ready.daemon` is set and the binary was found,
  run `<found.path> <args>` through a `ResolvedLaunch` and the bounded runner with `version_timeout` =
  `deadline_ms` → `DaemonOutcome` (`None` from the runner → `Unreadable("did not answer within <n> ms")`; a
  non-UTF-8 stdout → `Unreadable`); `classify`; `llm_seen` with `env.vars` for names and a bounded (64 KiB) file read
  for paths, `{home}` expanded from `HOME` or `USERPROFILE`. Entries run on a `JoinSet` (at most four, no semaphore
  needed). Never fails; a failure is a state. `probe::run_bounded` stays `pub(crate)`; if its signature has no way to
  take the deadline except through `env`, use the env copy (C11), do not widen it.
- `spec.json`: the `headroom` version pattern (D9). List the pins the change moves (the spec digest in box-probe
  tests and snapshots) and move them in this task.
- `tests/extensibility.rs`: widen `the_bundle_code_names_no_tool` to the stems `readiness` and `bundle_ready`
  (C20), so the production half of the new files cannot name a tool.
- Tests (`tests/it/bundle_ready.rs`, a fake tool per case, a fake `PATH`): not installed (empty `PATH`); not running
  (exit 1, stderr tail kept in `detail`); warming by exit 75 and by `ready:false`; ready; wrong surface by
  version above `below`; wrong surface for a payload without the field; unknown on a child that sleeps past a
  500 ms deadline (a test-only catalogue entry shortens the deadline); `llm` seen from an env var and from a file
  line, and not seen; the **never-starts** test of D4 (recorded argv equals the catalogue's, sentinel absent, every
  case); one case through the bundled catalogue with a fake named for the bundled gortex probe key; a presence-only
  entry reads `Ready`; a version-bearing one below its floor reads `WrongSurface`.
- Check: `cargo test -p htui-agent --all-features --test it bundle_ready::`, the box-probe module the pin change
  touches (`--test it box_probe::`) and `--test extensibility`, then clippy `-D warnings` and rustfmt for
  `htui-agent`.

### T3 - Request, reply, cache (`htui` workers)

Read: D1, D5, D6, D8, D10 and the `ToolVersions` code named in C12/C13. Needs T2's function.

- `store_worker.rs`: `StoreRequest::BundleReadiness { refresh: bool }` and `StoreReply::BundleReadiness(Vec<EntryStatus>)`
  with doc comments saying what answers it; the request joins the agent-runtime lists beside `ToolVersions`
  (`try_serve`, `spawn_with_concepts`) and the refusal text without a runtime (the
  `the_install_requests_are_named_and_refused_without_a_runtime` test is extended).
- `agent_worker.rs`: `serve_request` arm; `AgentRuntime::bundle_readiness(replies, addr, refresh)` mirroring
  `tool_versions`: serve from the cache within `READY_TTL` unless `refresh`, join a read in flight, otherwise
  spawn one `Background::reading` task that builds the effective box-probe spec the way the box probe does, calls
  `probe_entries` with `bundled()` and answers every joined address; a panic's last word is a refusal the view
  can show (name the request as `ToolVersions`' does). No install claim is taken (a status read runs beside an
  install).
- `testkit.rs`: the `Harness::drive` request list.
- Tests: first read probes, second within the TTL is cached (a counting fake proves one run), `refresh:true` runs
  again, two requests in flight share one run, the read takes no install claim (mirror
  `tool_versions_takes_no_install_claim`), the reply rows are in catalogue key order, a runtime-less worker
  refuses it by name.
- Check: `cargo test -p htui --features testkit --lib -- agent_worker:: store_worker::` (read the names that run),
  then `cargo clippy -p htui --all-features -- -D warnings` and rustfmt for `htui`.

### T4 - The Skills tab `Tools` view shows status

Read: D6, D7, D10 and `tools.rs`'s header (browse-only view, no tool named, the catalogue supplies every name).
Needs T3's reply.

- `tools.rs`: the view holds `readiness: Option<Vec<EntryStatus>>` and `latest: Vec<ToolLatest>`; on first show it
  sends `BundleReadiness { refresh: false }` and `ToolVersions { refresh: false }` once; `on_reply` stores both;
  an entry row gets `ready: <word>` (`reading…` before the answer, `unknown (<why>)` when unread); the record pane
  shows installed vs latest (`current`, `update available`, `latest unknown`, from `older`), each part's
  `part_word`, the daemon's reported version, the `detail` line when set, and the LLM line per D7 for an entry with
  `llm` data. A part's switch and `space` behaviour are unchanged. New act `skills.tools_probe` re-sends both
  requests with `refresh: true`; the status keeps showing the previous rows with `reading…` until the answer.
- `mod.rs` (reply routing and the request seam), `keys/catalogue.rs` (+ `keys/views.rs` if the Tools stack lists its
  acts there) and `docs/htui-keys.md`: the act, its default key (D10), its hint text; the catalogue tests
  (`skills_tools_keys_are_space_and_p` and the conflict test) are extended. `tools.rs` stays inside the no-tool
  sweep (C20): every name shown comes from the catalogue or the reply.
- Tests: view tests over a harness with canned replies for all six states (rendered words), the refresh key sends
  `refresh: true` once, an `unknown` row shows its reason, the LLM line for seen/not seen, no daemon-start wording
  anywhere in the pane; insta snapshots moved or added, **reviewed by reading the diff**, not accepted blindly
  (run the full `it` binary for `htui` once: snapshot impact by grep undercounts).
- Check: `cargo test -p htui --all-features --test it skills::` (substring: read the names that run) and the keys
  catalogue tests (`--lib -- keys::`); clippy and rustfmt for `htui`.

### T5 - Settings > Boxes `code tools` gets a `ready` cell

Read: D1, D6, C15. Needs T3's reply.

- `boxes.rs`: `BoxesSection` holds the latest `Vec<EntryStatus>` beside `versions`; it sends
  `BundleReadiness { refresh }` wherever it sends `ToolVersions` (first read and its refresh), `on_reply` stores it;
  `render_tools` appends one cell: the readiness word for a row whose seed key equals some entry's `install`
  (matched through the catalogue, no name in code), `-` otherwise, `reading…` before the answer. `tool_summary`
  keeps its text (installed and updates); the ready cell is the only addition. A state that is not `ready` also
  puts its `detail` in the pane under the list when the cursor is on that row.
- Tests: `box_settings` cases for a ready row, a not-running row, a row with no entry (`-`) and the pre-answer
  state; the existing tools-view snapshots move by one cell, reviewed.
- Check: `cargo test -p htui --all-features --test it box_settings::` (substring: it also runs `settings`-named
  kin; read the names); clippy and rustfmt for `htui`.

## After the lane (main thread)

`bash scripts/gate.sh` once (`cargo clippy --workspace -- -D warnings` featureless as well, per the repo's gate), then
`rust-reviewer` over `git diff 8cd8423d..HEAD` with this plan path and the low findings carried from any verifier,
one fix round, then close-out: P1 phase note on `MOD-128` (M2 landed; the item stays open only if a milestone
remains: none does, so P2 full close-out with `docs/decisions/mod/mod-128.md` and a `DECISIONS.md` line), PRD row 2
`complete`, the PRD's four open questions answered with C1-C8, `validate-workflow-docs.sh`.

Owed on the host, for the phase note and the done-report: C3 (a status read while a daemon loads: `ready:false` or
exit 75), a real Gortex/Graphify/Headroom/Serena readiness on the host's box, `scripts/hr collect MOD-128`, the
merged-tree Postgres gate.

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| A later Gortex makes `daemon status` start something | Low | High (`R-NF-2`) | `verified_on` attests the release; a version above `below` reads wrong surface only after the command ran, so the range stays tight (`0.65.0`) and a bump re-runs the fact-check |
| Warming does not show as `ready:false` or exit 75 | Medium | Low | it would read `ready` while indexing; C3 is owed on the host and the classifier has the one place to extend |
| The headroom pattern drops Headroom from the box probe on a box where `--version` differs | Low | Low | D9; the readiness row says `not installed` there, and the pattern is data |
| Snapshot churn in two views | High | Low | full `it` run, diffs read per task |
| `READY_TTL` hides a state change | Medium | Low | the key and the Settings refresh bypass it |
| Reading `~/.gortex/config.yaml` misses a provider set elsewhere | Medium | Low | wording is `not seen here`, never `not configured` (D7) |
