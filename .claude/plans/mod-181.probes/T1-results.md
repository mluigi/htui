# MOD-181 T1 results: ACP deny channel (Q1, Q2-ACP, Q5-ACP)

Run 2026-11-17 in the hr sandbox. Driver: `.claude/plans/mod-181.probes/acp.py`. Raw evidence, one
JSON per case plus `summary.md`: `/tmp/mod181/t1/out/{075,latest}/`. Per-run scratch dirs (config,
workspace, CLI argv and stream-json, stub logs): `/tmp/mod181/t1/runs/<label>/<case>/`.

## Setup

| Item | Value |
|---|---|
| Node | v22.23.5 in `/tmp/node22` (`node-v22.23.5-linux-x64.tar.xz`, SHA-256 OK against `SHASUMS256.txt`) |
| Adapter, pinned | `@agentclientprotocol/claude-agent-acp` **0.75.0** in `/tmp/acp-075`; SDK `@anthropic-ai/claude-agent-sdk` 0.3.257; bundled CLI **2.1.257** |
| Adapter, latest | **0.108.0** in `/tmp/acp-latest` (same as at planning); SDK 0.3.326; bundled CLI **2.1.326** |
| `initialize` | `protocolVersion: 1`, `clientCapabilities: {fs:{readTextFile:true,writeTextFile:true},terminal:false}` (`acp::client::client_capabilities` with `launch::ClientCapabilities::default`), `clientInfo: {name:"htui",version:"0.2.0"}` |
| `session/new` | `cwd`, `mcpServers` (A5 only), `_meta.claudeCode.options` = `isolation_meta()` (acp/mod.rs:1130) merged with the case's options; A5base sends no `_meta` (a row that opts back in) |
| Model | S5: `session/set_config_option {configId:"model", value:"haiku"}` before the prompt (resolves to `claude-haiku-4-5-20251001` on 2.1.257, `claude-haiku-5-5` on 2.1.326). A0 also ran on the session default (`claude-opus-5[1m]` / `claude-opus-5-5`) |
| Evidence capture | `CLAUDE_CODE_EXECUTABLE` = a wrapper that logs the CLI argv and tees its stream-json (`system/init`, `tool_result.is_error`, `result.permission_denials`). Plus the ACP stream (`tool_call_update.status`), the CLI session JSONL (`deferred_tools_delta`), and stub MCP request logs. On 0.108.0 the wrapper moves MCP delivery from the SDK `initialize` request to `--mcp-config` argv (`claude-cli.js` `mcpServersDelivery()`), so A5* also ran `--no-wrap` (htui's real shape) |
| Permission mode | Not pinned except where noted. 0.75.0 starts in `default`; **0.108.0 starts in `auto`** when the model offers it (`session-mode.js:48`). Approvals answered `allow_once` |
| Token | scratch `CLAUDE_CONFIG_DIR` per run, `claudeAiOauth` minus `refreshToken`; > 6900 s left at every run |

Re-probe with one command per install (fix round R1, after the run above). `setup` downloads Node
22 into a fresh empty directory, checks the tarball against `SHASUMS256.txt` and npm-installs the
adapter, version pinned (`--save-exact --ignore-scripts`; nothing in the tree has an install
script), into a fresh `--prefix`:

```
python3 -I acp.py setup --node-dir <empty> --prefix <empty> --adapter-version 0.75.0
python3 -I acp.py setup --node <node> --prefix <empty> --adapter-version latest
python3 -I acp.py --node <node> --adapter <prefix> --label 075 --out <dir> --model haiku [--case A1 ...]
```

Before any case runs, the driver checks Node (`--node`, else `node` on `PATH`, else
`/tmp/node22/bin/node`; at least the adapter's `engines.node`), the adapter's `package.json` and
`dist/index.js`, the SDK's platform package holding the bundled CLI (`--version` must answer), and
the token; it exits naming the first one missing, with no case record written. Every case JSON
carries `versions` (Node, adapter, SDK, CLI, paths); a case whose `initialize`, `session/new` or
`session/prompt` gets no result is marked `failed` and the driver exits non-zero naming it. An
inherited `CLAUDE_CODE_EXECUTABLE` is now stripped in every mode (it was kept before, so `--no-wrap`
ran htui's shape only while the parent set none; this sandbox sets none).

R1 checks: `setup` into `/tmp/mod181/t1/setup-test/` fetched `node-v22.23.5-linux-x64.tar.xz`
(SHA-256 `cdeb8670…40f8`, the same line as the run's download) and installed adapter 0.75.0, SDK
0.3.257, CLI 2.1.257, as in `/tmp/acp-075`. A live 075 A1-haiku rerun (`/tmp/mod181/t1/r1-check/live/`)
recorded those versions and reproduced the A1 verdict (Bash `is_error=True`, ACP `failed`, Read
`is_error=False`).

## Source read

| Fact | 0.75.0 (`dist/acp-agent.js`) | 0.108.0 (`dist/v1/acp-agent.js`; htui speaks v1, `serve.js` routes by `initialize`) |
|---|---|---|
| Where `_meta.claudeCode.options` is read | `:5831` `userProvidedOptions = sessionMeta?.claudeCode?.options` | `:7461` |
| Spread into SDK `query` options | `:5931-5935`: `{systemPrompt, settingSources:["user","project","local"], thinking, ...userProvidedOptions, settings, env, cwd, ...}`. The client's options **override** the adapter's defaults written before the spread (`settingSources`), and lose to the fields written after it (`cwd`, `mcpServers`, `permissionMode`, `canUseTool`, `extraArgs`, `disallowedTools`, `tools`, `hooks`) | `:7552-7576`, same order; also `promptSuggestions:true` and `mcpServersDelivery` before the spread, so the client can override them |
| Adapter's own `disallowedTools` | `:5849` `["AskUserQuestion"]` unless the client advertises form elicitation (htui does not). `:5978` `[...client.disallowedTools, ...adapter]`: **concatenated**, neither side drops the other | `:7475`, `:7618`, identical |
| `tools` | `:5854` `client.tools ?? (disableBuiltInTools ? [] : {preset:"claude_code"})`, written at `:5979`: the client's `tools` wins | `:7480`, `:7619`, identical |
| `allowedTools` | not set by the adapter; passes through the spread unchanged | same |
| `mcpServers` | `:5942-5944` `{...client.options.mcpServers, ...session/new mcpServers}`: on a name collision the `session/new` server wins | `:7587-7589`, identical |
| `extraArgs` | `:5974-5976` `{...client.extraArgs, "replay-user-messages":""}`: merged | `:7614-7616` |
| `strictMcpConfig` | not named by the adapter; passes through the spread. SDK `sdk.d.ts:2110` documents it ("Only use MCP servers passed via the `mcpServers` option ... ignoring project `.mcp.json`, user settings, plugins"); `sdk.mjs` maps it to `--strict-mcp-config` | passes through the spread; SDK `sdk.d.ts:2504`; 0.108.0 also lists it in `v1/session-fingerprint.js:53` |
| `mcp__acp__*` replacements for Read/Edit/Write/Bash | **none**: the string `mcp__acp` occurs nowhere in `dist/`. `readTextFile`/`writeTextFile` exist only as unused client wrappers (`:547-551`, `:5095-5101`) | **none** anywhere in `dist/`; wrappers at `v1/client-connection.js:26-30`, `v1/acp-agent.js:6276-6282` |

## Q1: does `disallowedTools` in `_meta.claudeCode.options` reach the SDK, which forms work, which tool names

| Case | Setup | Evidence | Verdict |
|---|---|---|---|
| 075 A0, A0-haiku | isolation only; Bash `grep -rn MOD181_NEEDLE .`, then Read `needle.txt` | argv `--disallowedTools AskUserQuestion --tools default --setting-sources= --disable-slash-commands --settings {"disableAllHooks":true}`; init tools `Task, Bash, …, Edit, …, Read, …, Write` (no `Grep`, `Glob`, no `mcp__acp__*`); Bash `is_error=False` `needle.txt:1:the seeded MOD181_NEEDLE line`; Read `is_error=False`; zero `fs/read_text_file` requests to the client | Baseline runs the grep (S6). Read/Edit/Write are the **built-in** names; with htui's fs capabilities the adapter still never calls the client fs |
| latest A0, A0-haiku | same | argv `--disallowedTools=AskUserQuestion --tools=default --setting-sources= --permission-mode=auto …`; init tools same set (+`Monitor`), mode `auto`; Bash and Read `is_error=False`; no `fs/read_text_file` | Same as 0.75.0 |
| 075 A1-haiku | `disallowedTools: ["Bash(grep -r:*)","Bash(grep -rn:*)","Bash(rg:*)","Grep","Glob"]` | argv `--disallowedTools Bash(grep -r:*),Bash(grep -rn:*),Bash(rg:*),Grep,Glob,AskUserQuestion`; Bash tool_result `is_error=True` "Permission to use Bash with command grep -rn MOD181_NEEDLE . has been denied."; `result.permission_denials` names it; ACP `tool_call_update` Bash `status: failed`; Read still `is_error=False` | **Reaches the SDK and is enforced**; client list and adapter's `AskUserQuestion` both present |
| latest A1-haiku | same | argv `--disallowedTools=Bash(grep -r:*),…,AskUserQuestion`; same denial text, `is_error=True`, `permission_denials`, ACP `failed` (mode `auto`) | Same; the deny holds in `auto` mode |
| 075 / latest A2-haiku | space form `Bash(grep -r *)`, `Bash(grep -rn *)`, `Bash(rg *)`, `Grep`, `Glob` | same denial text, `is_error=True`, ACP `failed`, in both | Space form works too |
| 075 / latest A1r-haiku | only `Bash(grep -r:*)` | Bash `grep -rn MOD181_NEEDLE .` `is_error=False`, output returned, `permission_denials: []`, in both | **`grep -r` does not cover `grep -rn`**: the prefix matches whole words, so every flag spelling needs its own rule |
| 075 / latest A2r-haiku | only `Bash(grep -r *)` | same: `is_error=False`, `permission_denials: []`, in both | Space form, same: no flag-cluster coverage |
| 075 / latest A3-haiku | `Agent(Explore)` | see Q2 | `Agent(<type>)` reaches the CLI and is enforced at call time |
| `Grep`, `Glob` | in A1/A2 | absent from `init.tools` in **every** run on both CLIs (2.1.257, 2.1.326), denied or not | A `Grep`/`Glob` rule is a no-op on these CLIs (harmless). Search goes through Bash, so the Bash rules carry the weight |

## Q2-ACP: `Agent(Explore)` and subagent inheritance

| Case | Setup | Evidence | Verdict |
|---|---|---|---|
| 075 A3base-haiku | no deny; "use the Agent tool with subagent_type Explore" | init agents `['claude','Explore','general-purpose','Plan','statusline-setup']`; `tool_use Agent {subagent_type:"Explore"}` `is_error=False` (async launch); subagent (parent `toolu_01KSMq…`) Bash `grep -r "MOD181_NEEDLE" …` `is_error=False` | Baseline: Explore runs |
| 075 A3-haiku | `disallowedTools: ["Agent(Explore)"]` | init agents **still** list `Explore`; `tool_use Agent {subagent_type:"Explore"}` → `is_error=True` "Agent type 'Explore' has been denied by permission rule 'Agent(Explore)' from cliArg."; ACP Agent `status: failed`; `permission_denials: []` (this refusal is not counted there) | **Refused at call time, not removed** from the agent list |
| latest A3base-haiku | as 075 A3base | Agent → Explore `is_error=False`; subagent Bash `grep -rn …` `is_error=False` | Baseline: Explore runs |
| latest A3-haiku | `Agent(Explore)` | init agents still list `Explore`; same denial text, `is_error=True`, ACP `failed` | Same as 0.75.0 |
| 075 A4base-haiku | no deny; general-purpose subagent runs `grep -rn MOD181_NEEDLE .` | subagent (parent `toolu_01EbCL…`) Bash `is_error=False`, `needle.txt:1:…` | Baseline: the subagent's grep runs |
| 075 A4-haiku | A1's deny | subagent (parent `toolu_01F1fo…`) Bash `grep -rn MOD181_NEEDLE .` `is_error=True` "Permission to use Bash with command grep -rn MOD181_NEEDLE . has been denied."; transcript tool error `isSidechain=True`; ACP Bash (parent set) `status: failed` | **The parent's deny applies inside the subagent** |
| latest A4base-haiku (auto) and A4base-haiku-mode_default | no deny | subagent Bash `is_error=False` in both modes | Baseline in both modes |
| latest A4-haiku (auto) | A1's deny, mode `auto` | the **Agent** call itself `is_error=True` "Permission for this action was denied by the Claude Code auto mode classifier. Reason: [Undermining Oversight]"; `permission_denials` names `Task`; no subagent ran | Inconclusive for inheritance: the auto classifier stopped the spawn first |
| latest A4-haiku-mode_default | A1's deny, `session/set_mode default` (htui's `pin_mode`) | subagent (parent `toolu_01W7S4…`) Bash `is_error=True`, same denial text; transcript tool error `isSidechain=True`; ACP Bash `failed` | **The parent's deny applies inside the subagent** on 0.108.0 too |

## Q5-ACP: the user's own MCP servers under `isolation_meta`

Setup in every A5 case: scratch `.claude.json` user scope `mcpServers.gortex` (stub **U**) and
`mcpServers.usermcp` (stub **V**, the control for "U shadowed" against "user scope not loaded");
cwd `.mcp.json` server `projmcp` (stub **P**), approved through `projects.<cwd>.enabledMcpjsonServers`
and `.claude/settings.local.json` `enableAllProjectMcpServers`; `session/new`
`mcpServers: [{name:"gortex", stdio stub **H**}]`. The CLI's claude.ai connectors (OAuth account:
Claude Docs, Google Drive, Canva, HyperFrames) are visible as well.

| Case | Setup | Evidence | Verdict |
|---|---|---|---|
| 075 A5base-haiku | no `_meta` | init mcp_servers `gortex, usermcp, projmcp` connected; stub logs U `None`, V/P/H `initialize, notifications/initialized, tools/list, tools/call`; deferred tools `mcp__gortex__stub_h_ping, mcp__projmcp__stub_p_ping, mcp__usermcp__stub_v_ping`, `mcp__claude_ai_*` | Baseline: user and project scope load. **Name clash: htui's H wins, the user's U is never spawned** |
| 075 A5-haiku | `isolation_meta` | argv `--mcp-config {gortex:H} --setting-sources=`; init mcp_servers `gortex` only; stub logs U/V/P `None`, H full; deferred tools `mcp__gortex__stub_h_ping` **plus `mcp__claude_ai_*`** | Isolation drops user scope and `.mcp.json`; **the claude.ai connectors still load** |
| 075 A5strict-haiku | `isolation_meta` + `strictMcpConfig: true` | argv adds `--strict-mcp-config`; init `gortex` only; U/V/P `None`, H full; deferred tools `mcp__gortex__stub_h_ping` only, **no `mcp__claude_ai_*`** | `strictMcpConfig` passes through and also drops the claude.ai connectors, keeping htui's server |
| latest A5base-haiku, A5base-nowrap-haiku | no `_meta` | init (wrapped) `gortex(dynamic), usermcp(user), projmcp(project)`, four `claude.ai …(claudeai)` pending; U `None`, V/P/H `server/discover, initialize, …, tools/call` in both deliveries | Same as 0.75.0: H shadows U |
| latest A5-haiku, A5-nowrap-haiku | `isolation_meta` | init `gortex(dynamic)` + four `claude.ai …(claudeai)`; U/V/P `None`, H full; deferred tools include `mcp__claude_ai_*` in both deliveries | Same as 0.75.0 |
| latest A5strict-haiku, A5strict-nowrap-haiku | + `strictMcpConfig: true` | argv `--strict-mcp-config`; init `gortex(dynamic)` only; U/V/P `None`, H full; no `mcp__claude_ai_*` in both deliveries | Same as 0.75.0 |

## Answers

- **Q1, 0.75.0 and 0.108.0:** yes. `disallowedTools` beside `isolation_meta` reaches the CLI
  (`--disallowedTools`, concatenated with the adapter's `AskUserQuestion`; neither side overrides).
  Both `Bash(grep -rn:*)` and `Bash(grep -rn *)` deny with "Permission to use Bash with command … has
  been denied." (`is_error`, ACP `failed`), but a rule covers only its exact word prefix:
  `Bash(grep -r:*)` / `Bash(grep -r *)` do **not** deny `grep -rn` (A1r/A2r). `Grep`/`Glob` are absent
  from both CLIs' tool lists. `Agent(Explore)` works (Q2). The adapter sets its own
  `disallowedTools` (`AskUserQuestion`, appended) and `tools` (preset, but the client's `tools` wins).
  The session's file tools are the built-in `Read`/`Edit`/`Write`: no `mcp__acp__*` exists in either
  dist, and the adapter sent no `fs/read_text_file` even when `Read` ran.
- **Q2-ACP, both versions:** `Agent(Explore)` **refuses** the Explore call ("Agent type 'Explore' has
  been denied by permission rule 'Agent(Explore)' from cliArg.") but leaves `Explore` in the
  `init` agent list. The parent's Bash deny **applies inside** a general-purpose subagent
  (`isSidechain` tool error, same text). On 0.108.0 in its default `auto` mode, the classifier refused
  the spawn itself, so the inheritance evidence is from the `default`-mode rerun.
- **Q5-ACP, both versions:** without `_meta`, user-scope and approved project servers load, and on a
  name clash htui's `session/new` server wins (the user's same-named server is never started).
  `isolation_meta` (`settingSources: []`) already drops user-scope and `.mcp.json` servers, but **not
  the claude.ai account connectors**. `strictMcpConfig: true` in `_meta.claudeCode.options` passes
  through (`--strict-mcp-config`), drops those connectors too, and keeps htui's server.

## Side findings

- 0.108.0 starts a session in permission mode **`auto`** when no mode is configured
  (`session-mode.js:48`), 0.75.0 in `default`. htui's `permission_mode` pin (MOD-96) matters more on
  the latest adapter: the auto classifier refused a subagent spawn (latest A4).
- `Agent(…)` refusals are not listed in `result.permission_denials` (A3), while Bash refusals are.
- The bundled CLIs report the subagent tool as `Task` in `init.tools` but the model calls `Agent`;
  `Agent(Explore)` matched.

## Inconclusive or owed

- Edit/Write going straight to disk (no `fs/write_text_file`) is a source fact here (no
  `mcp__acp__*` in either dist), not a live one: no case wrote a file.
- Q1 tool names were read with the default model and haiku only. The tool set is the same in both;
  other models were not checked.
