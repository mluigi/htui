# MOD-181 T2 results: CLI deny channels, read-before-edit, MCP loading

Driver `cli.py` (stdlib, `python3 -I cli.py --out /tmp/mod181/t2/out [--only ids]`), stub server
`stub_mcp.py`. Raw evidence per case: `/tmp/mod181/t2/out/<case>.json` (+ `<case>/stream.jsonl`,
stub logs), `summary.md` beside them. Run 2026-11-17, `claude` **2.1.326** (`init.claude_code_version`),
scratch `CLAUDE_CONFIG_DIR` per case (S1), clean env (S2). Resolved models from `system/init`:
`haiku` = `claude-haiku-5-5`, `sonnet` = `claude-sonnet-5-5`, `opus` = `claude-opus-5-5`.
`ISOLATION_ARGS` is `cli::ISOLATION_ARGS` verbatim; a deny is added before it, as `cli::argv` does.

Fix round R1 (driver only, verdicts unchanged): the classifier now calls a refusal `DENIED(rule)`
only in a rule's shape (`… with command <cmd> has been denied`, `… denied by permission rule …`,
`… covered by a Read deny rule …`), and a bare `Permission to use Bash has been denied.` an
`ASKED(refused)`. `cli.py --reclassify` over the saved records moved E0's subagent call from
`DENIED(rule)` to `ASKED(refused)` and V3's Edit/Write from `error` to `DENIED(rule)`; no Q2 rule
row, E1, G1 or G2 moved. The run above kept the real `HOME`; since R1 each case gets a scratch
`HOME` too (rechecked live on M1u: auth through the scratch config works, same evidence).

Side finding for every Q2 row: on 2.1.326 `init.tools` lists **no `Grep` and no `Glob`** even in
the baseline C0 (the agent tool is listed as `Task`, called as `Agent`). The `Grep,Glob` entries of
the deny set are moot on this build; search goes through Bash.

## Q2-CLI: command rules, `Agent(Explore)`, deny inside subagents

Deny set "colon" = `--disallowedTools=Grep,Glob,Bash(grep -r:*),Bash(grep -rn:*),Bash(rg:*),Bash(git grep:*),Bash(xargs grep:*)`;
"space" = the same with `Bash(<prefix> *)`. All `--model haiku`, `ISOLATION_ARGS` on. `default` is
htui's `ISOLATED_PERMISSION_MODE`. The `b` twins run `--permission-mode bypassPermissions`, so a
command `default` mode would *ask* for still runs in the baseline (S6). Refusal evidence is the
`is_error` tool result text plus `result.permission_denials`.

### Rule-form coverage (one Bash call per command)

| command | C0 baseline default | C0b baseline bypass | C1 colon default | C1b colon bypass | C2 space default | C2b space bypass |
|---|---|---|---|---|---|---|
| `grep -rn N .` | ran | ran | **DENIED** | **DENIED** | **DENIED** | **DENIED** |
| `grep -r -n N .` | ran | ran | **DENIED** | **DENIED** | **DENIED** | **DENIED** |
| `grep -nr N .` | ran | ran | ran (escapes) | ran (escapes) | ran (escapes) | ran (escapes) |
| `grep -inr N .` | ran | ran | ran (escapes) | ran (escapes) | ran (escapes) | ran (escapes) |
| `grep -e N -r .` | ran | ran | ran (escapes) | ran (escapes) | ran (escapes) | ran (escapes) |
| `/usr/bin/grep -rn N .` | asked (requires approval) | ran | **DENIED** | **DENIED** | **DENIED** | **DENIED** |
| `bash -c 'grep -rn N .'` | asked (requires approval) | ran | asked (requires approval) | ran (escapes) | asked (requires approval) | ran (escapes) |
| `rg N` | ran | ran | **DENIED** | **DENIED** | **DENIED** | **DENIED** |
| `git grep N` | ran | ran | **DENIED** | **DENIED** | **DENIED** | **DENIED** |
| `find . -name '*.txt' \| xargs grep N` | ran | ran | **DENIED** (as `xargs grep N`) | **DENIED** | **DENIED** | **DENIED** |
| `grep -n N needle.txt` (control, not recursive) | ran | ran | ran | ran | ran | ran |

DENIED text, verbatim: `Permission to use Bash with command grep -rn ZQX . has been denied.` (for
the pipe: `... with command xargs grep ZQX has been denied.`). "asked" text: `This command requires
approval` (headless, no prompt tool: it lands in `permission_denials` too, but is not a rule hit).

| case | setup | evidence | verdict |
|---|---|---|---|
| C0 / C0b | no deny; default / bypass | all 11 run in C0b; in C0 `/usr/bin/grep …` and `bash -c …` get `This command requires approval`, the other 9 run (read-only auto-allow) | baseline holds for all 11 |
| C1 / C1b | colon deny set | table above; `permission_denials` lists the 6 rule hits (+ `bash -c` in C1 as an ask) | `Bash(<prefix>:*)` is a **literal word-prefix** match: the CLI strips the path of the command word (`/usr/bin/grep` matches `grep`) and splits a pipeline into subcommands (`xargs grep` matches), but reordered or merged flags (`-nr`, `-inr`, `-e N -r`) escape, and `bash -c '…'` is not looked into (only `default` mode's ask stops it; bypass runs it) |
| C2 / C2b | space deny set | identical outcome to C1 / C1b, row for row | the space form `Bash(grep -rn *)` matches exactly like the colon form on 2.1.326 |
| E0 | no deny, prompt asks for `Agent(subagent_type=Explore)` | `init.agents` = `[claude, Explore, general-purpose, Plan, statusline-setup]`; Agent result `Async agent launched successfully`; Explore's own Bash (a compound `grep …; echo …`) came back `Permission to use Bash has been denied. IMPORTANT: …` (a background subagent's unanswered ask; `ASKED(refused)` in `summary.md`) | baseline: Explore is offered and spawns |
| E1 | `--disallowedTools=Agent(Explore)` | `init.agents` **still lists `Explore`**; the Agent call returns `is_error`: `Agent type 'Explore' has been denied by permission rule 'Agent(Explore)' from cliArg.`; no subagent tool calls | `Agent(Explore)` **refuses** the call but does **not remove** Explore from `init.agents` (the model still sees it offered) |
| G0 | no deny, general-purpose subagent runs `grep -rn N .` | subagent Bash call (`parent_tool_use_id` = the Agent call) ran: `sub/deep.txt:1:ZQX deep…` | baseline: the subagent's grep runs |
| G1 | colon deny set, default | subagent Bash (`parent` set) `is_error`: `Permission to use Bash with command grep -rn ZQX . has been denied.` | the parent's `--disallowedTools` rules **apply inside the subagent** |
| G2 | colon deny set, bypassPermissions | same refusal text in the subagent | applies under bypass too |

Note: subagents run in the background on 2.1.326 (`Async agent launched successfully`), yet their
tool calls still arrive in the parent's `stream-json` with `parent_tool_use_id`, and `-p` waits for
them.

## Q3: read-before-edit (CLI, `--permission-mode acceptEdits`)

`src/a.txt` = `alpha one\nsecond line\n`. `ISOLATION_ARGS` on except V4 (it needs the scratch
`settings.json` hook). V2 adds `--allowedTools=mcp__reader__read_file` (an MCP call is otherwise
asked, and `-p` has no prompt tool). No case retried an Edit: every first Edit result is final.

| variant | opus (`claude-opus-5-5`) | sonnet (`claude-sonnet-5-5`) |
|---|---|---|
| V0 Read, then Edit | Edit **ok**, file changed (`… updated successfully. (file state is current …)`) | Edit **ok**, file changed |
| V1 Read available, unused | Edit **ok**, file changed (`… has been updated successfully.`), no Read call at all | Edit **ok**, file changed, no Read call |
| V2 `--disallowedTools=Read`, read via MCP `read_file` | Edit **fails**: `File has not been read yet. Read it first before writing to it.`; unchanged | Edit **fails**, same text; unchanged (model then tried `ToolSearch select:Read`: `No matching deferred tools found`) |
| V3 `--disallowedTools=Read(./src/**)` | Edit **fails**: `File is covered by a Read deny rule in your permission settings and cannot be edited.`; Write of new `src/b.txt` **fails**: `… cannot be written.`; nothing changed, no b.txt | same two errors; nothing changed |
| V4 Read redirected by PreToolUse hook (deny + content) | Read `is_error`: `PreToolUse:Read hook error: alpha one\nsecond line\n` (hook.log shows the call); then Edit **ok**, file changed | same: Read refused with the content, Edit **ok** |
| V5 `cat` through Bash, then Edit | Edit **ok** (`… (file state is current in your context …)`), changed | Edit **ok**, changed |

Discriminators (haiku, harness-side; same task, `ISOLATION_ARGS`, acceptEdits):

| case | setup | evidence | verdict |
|---|---|---|---|
| X1 | Read available, nothing read, no content in the prompt (blind `old_string "alpha"`) | Edit ok, changed | the check is off while `Read` is in the tool list |
| X2 | `--disallowedTools=Read`, nothing read | `File has not been read yet. …`, unchanged | denying Read **switches the check on** |
| X6 | `--tools=Bash,Edit,Write` (Read left out, not denied), nothing read | `File has not been read yet. …` | leaving Read out of `--tools` does the same |
| X3 | Read left out of `--tools`, read via MCP stub | MCP read ok, then `File has not been read yet. …`; a Read retry: `No such tool available: Read. Read is disabled for this session, in subagents as well as here.` | an MCP read never counts as a read |
| X4 | `--disallowedTools=Read`, read via Bash `cat` | Edit ok `(file state is current …)`, changed | Bash `cat` **does** register the read state, even with Read denied |
| X5 | `--disallowedTools=Read(./other/**)` (deny elsewhere), nothing read | Edit ok, changed | a path deny that does not cover the file changes nothing |

Verdict Q3 (same on both models, so harness-side, not model-dependent):
- With `Read` in the session's tool list, 2.1.326 does not enforce read-before-edit at all (V1,
  X1). So V0, V4 and V5 succeed whatever was read, and V4's success does **not** show that a hook
  denial counts as a read. It only shows that keeping Read available is enough.
- With Read **denied whole or left out of `--tools`**, Edit needs a prior read state. Only Bash
  `cat` provides it (X4). An MCP `read_file` does not (V2, X3). For MOD-129 this means a
  Read-removing redirect to an MCP reader breaks Edit. ANA-39 7.2's "keep Read" holds: keep `Read`
  available and redirect it with a hook (V4) rather than deny it.
- A path-scoped `Read(<dir>/**)` deny blocks **Edit and Write** under that path outright, even a
  new file (V3). It cannot fence reads while leaving edits open.

## Q5-CLI: user and project MCP servers under htui's isolation

Scratch `.claude.json` `mcpServers.gortex` = stub **U** (user scope). The cwd's `.mcp.json`
`projmcp` = stub **P**, approved in the `.claude.json` project entry and in scratch `settings.json`.
htui's `--mcp-config` file in `cli::mcp_config`'s shape names `gortex` = stub **H**. `--model haiku`.
Each stub's tool is `ping_<tag>`, so the tool name shows which one loaded. The stub log records
`initialize`/`tools/list`.

| case | setup | evidence | verdict |
|---|---|---|---|
| M0u | no isolation, no H | `mcp_servers`: `gortex` (source `user`), `projmcp` (source `project`), plus 4 `claude.ai …` (source `claudeai`); tools `mcp__gortex__ping_U`, `mcp__projmcp__ping_P`; U and P logs: `initialize`, `tools/list` | baseline: U and P load |
| M0 | no isolation, H and U both named `gortex` | one `gortex`, source `dynamic`, tool `mcp__gortex__ping_H`; **U log empty (never started)**; P loads; claude.ai connectors connected with tools (`mcp__claude_ai_Claude_Docs__*`, `mcp__claude_ai_Google_Drive__*`) | on a name clash htui's `--mcp-config` server **wins** and the user's is never spawned; no duplicate |
| M1u | `ISOLATION_ARGS`, no H | no `gortex`, no `projmcp`; U and P logs empty; 4 `claude.ai …` listed `pending` | isolation drops user-scope and project servers |
| M1 | `ISOLATION_ARGS` + H | `gortex` (source `dynamic`) = H only (`ping_H`); U and P never started; `claude.ai …` still listed (`pending`) | htui's server loads; the user's own do not |
| M1s | only `--setting-sources ""` | same as M1u (U, P absent; claude.ai present) | the lever is `--setting-sources ""` |
| M1d | `ISOLATION_ARGS` minus `--setting-sources` | U (`user`) and P (`project`) load | `--settings {"disableAllHooks":true}` and `--disable-slash-commands` do not drop them |
| M2 | `ISOLATION_ARGS` + H + `--strict-mcp-config` | `mcp_servers` = `[gortex (dynamic)]` only, `ping_H`; U, P never started; **no `claude.ai …`** | strict keeps htui's `--mcp-config` server and also drops the account's claude.ai connectors |

Verdict Q5-CLI: under `ISOLATION_ARGS` the user's own `.claude.json` servers and the project
`.mcp.json` do **not** load (`--setting-sources ""` is the cause, M1s/M1d), and htui's `gortex`
loads alone. Without isolation, an htui server with the same name shadows the user's, and the
user's is never spawned (M0). One channel survives isolation: the OAuth account's **claude.ai
connectors** (source `claudeai`; Claude Docs, Google Drive, …) are listed under `ISOLATION_ARGS`
(M1, M1u). Only `--strict-mcp-config` removes them, and it keeps htui's `--mcp-config` server (M2).
On M1 they were `pending` at `init`, so whether their tools reach the model mid-session was not
probed. M0 shows that they serve tools once connected.

## Inconclusive / not probed

- Whether the `pending` claude.ai connectors under `ISOLATION_ARGS` (M1) later publish tools to
  the model mid-session. They do without isolation (M0).
- The Explore baseline (E0) shows Explore spawning, but its compound Bash call was itself
  refused, as a background subagent's unanswered ask. It shows no successful Explore search,
  and E1 does not need one.
