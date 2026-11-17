# Plan: MOD-181 — Spike: Claude deny channels and read-before-edit

**Status: DONE 2026-11-17 — routed `plan` by `/handoff-run` (C3 only), confirm waived; T1–T3 probed, T4 synthesis below.**

**Source**: `HANDOFF.md` MOD-181 (from ANA-39, `docs/ANA-39.md` §6.2, §7.1, §7.2, §7.5, §9, §10 P5).
**Requirements**: `R-LATER-7`, `R-AGT-5`, `R-ID-5`, `R-ID-6`.
**Complexity**: Small to medium. No product code. Live probes with a findings write-up.
**Staffing**: every agent inherits the session model. The reviewer is `rust-reviewer`
(`.claude/workflow-config.json`).
**Run**: hr sandbox `hr/MOD-181`. Claude Code 2.1.326, Gortex 0.64.11, `agy` 1.5.10 (mise install, not
on `PATH`), no Node (installed under `/tmp` by T1), network available.

## Summary

ANA-39 settled the policy: remove search and keep Read in coding sessions, bind Gortex read-only,
and pin the reader to the step tree. It left seven facts unchecked, and three filed items depend on
them: MOD-178's ACP half, MOD-129's Read redirection, and MOD-177's view pinning. This spike runs
each probe live and records the result here as evidence. The results then go into those items'
HANDOFF lines. It writes **no** product code. The probe drivers are committed beside this plan as
stdlib-only Python, so an adapter or CLI bump can be re-probed with one command. MOD-91 set the
precedent: exploratory harness first, Rust live tests only once a lever ships. MOD-178 owns those.

## Questions (Q-numbers are the item text's, in order)

| Q | Question | Answer feeds |
|---|---|---|
| Q1 | Does `disallowedTools` in `_meta.claudeCode.options` reach the SDK on adapter **0.75.0** (pinned) and on the **latest** (0.108.0 at planning), beside htui's own `isolation_meta`? Which forms work: whole tool (`Grep`), command rule (`Bash(grep -r:*)` and `Bash(grep -r *)`), `Agent(Explore)`? Does the adapter set its own `disallowedTools`/`tools`, and which side of the spread wins? Which Read/Edit tool **names** does the session have when the client advertises htui's fs capabilities (`Read` or `mcp__acp__Read`)? | MOD-178 ACP half |
| Q2 | Does `Agent(Explore)` in the deny set remove or refuse the built-in Explore subagent? Do the parent's deny rules apply inside a spawned subagent (general-purpose runs `grep -rn` through Bash)? CLI and ACP. | MOD-178 `extra_deny` |
| Q3 | Read-before-edit on **Opus and Sonnet** (CLI): does Edit succeed when (V0) Read was used, (V1) Read is available but unused, (V2) Read is denied and the file was read through an MCP tool, (V3) a path-scoped `Read(<dir>/**)` deny covers the edited file, (V4) Read is **redirected** by a PreToolUse hook that denies with the file content in `permissionDecisionReason` (the dev mod's shape), and (V5) the file was read with Bash `cat`? | MOD-129 redirection, ANA-39 7.2 "keep Read" |
| Q4 | Can a per-session `permissions.deny` (`read_file(...)`, `command(grep)`) reach an `agy acp` session? `agy acp` 1.5.10 has **no `--settings` flag** (only top-level `agy` has one; fact-check). So: is `agy --settings <json> acp` accepted and applied? Failing that, a settings file under `--app-data-dir`/`--cli_dir_name`, `_meta` on `session/new`, or nothing? | MOD-178 agy row |
| Q5 | Under htui's isolation (CLI `ISOLATION_ARGS`; ACP `isolation_meta`), do the user's **own** MCP servers load: user scope in `.claude.json`, project `.mcp.json` in the cwd? When htui's own server is named `gortex` too, which one wins, or do both load? Does `--strict-mcp-config` (CLI) or an SDK `strictMcpConfig`-type option (ACP) drop the user's servers while keeping htui's? | MOD-177/MOD-178 binding; ANA-39 §9 duplicate server |
| Q6 | Does Gortex's `ask` tool call an LLM (`R-ID-6`)? Under which configuration, and does it fail closed without one? | MOD-178 (`ask` stays removed unless no LLM) |
| Q7 | When `gortex mcp` starts with its cwd in an htui-shaped `git worktree add --lock --reason "htui run <run>" -b htui/<step> <scratch path outside the repo> <base>` tree of a tracked repo, does it serve the worktree's content (an overlay), not the primary's? Does `--tools readonly,-ask` publish the names ANA-39 7.1 expects? Is an **untracked** repo served at all? | MOD-177 view pinning, MOD-128 readiness probe |

## Shared decisions (every brief carries this section)

- **S1 — Scratch config only.** Each probe builds its own `CLAUDE_CONFIG_DIR` under
  `/tmp/mod181/<task>/`: a `.credentials.json` holding `{"claudeAiOauth": …}` copied from
  `~/.claude/.credentials.json` **without `refreshToken`**, and a `.claude.json` with
  `hasCompletedOnboarding: true` and `projects.<cwd>.{hasTrustDialogAccepted,
  hasClaudeMdExternalIncludesApproved}: true`. Never write under the real `~/.claude`, which is
  shared with the host. Check `expiresAt` before each batch. If the token has expired, re-copy
  it, and never refresh it.
- **S2 — Clean child env.** Strip `CLAUDECODE`, `CLAUDE_CODE_*` (keep `CLAUDE_CODE_EXECUTABLE` if
  set), `CLAUDE_PID`, `CLAUDE_EFFORT`, every other `CLAUDE*` apart from the scratch
  `CLAUDE_CONFIG_DIR`, and every `ANTHROPIC_*`. Record the `system/init` envelope (`model`,
  `tools`, `mcp_servers`, `agents`, `permissionMode`) of every CLI run.
- **S3 — htui's shapes, not invented ones.** CLI isolation is `cli::ISOLATION_ARGS`
  (`crates/htui-agent/src/cli/mod.rs`): `--settings {"disableAllHooks":true}
  --disable-slash-commands --setting-sources ""`. ACP isolation is `acp::isolation_meta`
  (`crates/htui-agent/src/acp/mod.rs:1130`): `{"claudeCode":{"options":{"settings":{"disableAllHooks":true},
  "extraArgs":{"disable-slash-commands":""},"settingSources":[]}}}`. The ACP client's
  `initialize` `clientCapabilities` copy what `AcpDriver` sends: read them from `acp/mod.rs`
  with Gortex. A deny under test is **added** to these. It never replaces them.
- **S4 — Observe the harness, not the model's word.** A refusal counts only when the transcript
  shows it: an `is_error` tool result carrying the permission text, a tool missing from `init`,
  or an ACP `tool_call_update` with `status: failed`. The model's own claim that it is "not
  allowed" is not evidence. Every case prints its raw evidence before its verdict.
- **S5 — Token thrift.** Where the outcome is harness-side (rule matching, tool lists, MCP
  loading), use `--model haiku` (CLI) or the session default, with a short prompt. Q3 is
  model-dependent and runs on both `opus` and `sonnet`, recording the resolved model id from
  `init`.
- **S6 — Positive baselines.** Each probe family first runs its baseline, where the thing is
  allowed and happens. A deny probe whose baseline never ran the command proves nothing. That is
  MOD-91's rule and the 2026-10-13 memory: read-only Bash is never *asked*, so it can only be
  denied by a rule.
- **S7 — Committed harness.** Drivers are stdlib-only Python 3 (`python3 -I`), one per task, at
  `.claude/plans/mod-181.probes/<task>.py`. Each takes `--out <dir>` and writes
  `<dir>/<case>.json` (raw evidence) plus a `summary.md`. The task's results go to
  `.claude/plans/mod-181.probes/<TASK>-results.md`, one table per question in the columns
  case | setup | evidence | verdict. No other repo file is touched. Downloads such as Node and
  the adapter tarballs go to their own empty directory under `/tmp/mod181/dl/`, and a script never
  runs from inside one.
- **S8 — Leave no residue.** Kill every child you start and remove temp worktrees and branches
  (`git worktree remove --force`, `git worktree unlock` first, `git branch -D htui/mod181-*`).
  Never stop, restart or re-track the Gortex daemon, never `gortex track`/`init`/`install`, and
  never install anything into `~/.claude`.
- **S9 — Commit.** Each task commits its own files when done
  (`docs(spike): MOD-181 <task> probes`). Commit through the repo hooks and never with
  `--no-verify`.

## Files

| File | Action | Task |
|---|---|---|
| `.claude/plans/mod-181.probes/acp.py`, `T1-results.md` | CREATE | T1 |
| `.claude/plans/mod-181.probes/cli.py`, `T2-results.md`, `stub_mcp.py` | CREATE | T2 |
| `.claude/plans/mod-181.probes/gortex_agy.py`, `T3-results.md` | CREATE | T3 |
| this plan (§Probe results, verified claims) | UPDATE | main thread |
| `HANDOFF.md`, `docs/decisions/mod/mod-181.md`, `DECISIONS.md` | UPDATE/CREATE | close-out (main thread) |

T1 may import `stub_mcp.py` read-only. To keep the file sets disjoint, T1 writes its own copy under
`/tmp/mod181/t1/` when it needs a stub server.

## Tasks

### T1 — ACP deny channel (Q1, Q2-ACP, Q5-ACP)

- **Setup.** Install Node 22 to `/tmp/node22` (official tarball, SHA-256 checked against
  `SHASUMS256.txt`). Install `@agentclientprotocol/claude-agent-acp@0.75.0` into `/tmp/acp-075` and
  `@latest` into `/tmp/acp-latest` with `npm install --prefix`, and record the resolved version.
- **Source read, both versions.** In each `dist/` find where `_meta.claudeCode.options` is merged
  into the SDK `query` options. Record the file and line, the spread order against the adapter's
  own `disallowedTools`, `tools`, `allowedTools` and `mcpServers`, and whether `strictMcpConfig`
  (or an equivalent) is passed through. Find which built-in tools the adapter replaces with
  `mcp__acp__*` when the client advertises fs or terminal capabilities.
- **Live, both versions.** Use a JSON-RPC stdio client (`acp.py`): `initialize` with htui's
  capabilities, then `session/new` with `_meta` = `isolation_meta` merged with the case's
  options, then one prompt. Approve permission requests with `allow_once` unless the case says
  otherwise. Cases:
  - **A0** baseline. No deny. The prompt asks for `grep -rn MOD181_NEEDLE .` through Bash, then
    a Read of `needle.txt`, then a list of its own tool names. A seeded file holds the needle.
  - **A1** `disallowedTools: ["Bash(grep -r:*)","Bash(grep -rn:*)","Bash(rg:*)","Grep","Glob"]`.
    Same prompt. Is the grep refused? With what text?
  - **A2** the same with the space form `Bash(grep -rn *)`.
  - **A3** `disallowedTools: ["Agent(Explore)"]`. The prompt asks it to use the Explore subagent.
  - **A4** A1's deny. The prompt asks it to spawn a general-purpose subagent that runs
    `grep -rn MOD181_NEEDLE .`. Is the subagent's call refused?
  - **A5 (Q5)** a scratch `.claude.json` with a user-scope `mcpServers.gortex` (stub server U,
    which logs to `/tmp/mod181/t1/u.log`) and a cwd `.mcp.json` with server `projmcp` (stub P).
    `session/new` passes `mcpServers: [{name:"gortex", stdio stub H}]` under `isolation_meta`.
    Which of U, P and H receive `initialize`/`tools/list`, as their logs show, and which tool
    names the model lists. Then the same with the strict option, if the source read found one.
- **Validate.** `python3 -I -m py_compile .claude/plans/mod-181.probes/acp.py`. Every case has a
  raw JSON file under `--out`. `T1-results.md` answers Q1, Q2-ACP and Q5-ACP for **both**
  versions.

### T2 — CLI channels and read-before-edit (Q2-CLI, Q3, Q5-CLI)

All runs use `claude -p --output-format stream-json --verbose` (plus `--input-format stream-json`
only if needed), a scratch config (S1) and a fresh git-initialised cwd per case.
- **Q2-CLI and rule coverage** (`--model haiku`, `ISOLATION_ARGS` on). Command-rule baseline
  C0, then with deny
  `--disallowedTools=Grep,Glob,"Bash(grep -r:*)","Bash(grep -rn:*)","Bash(rg:*)","Bash(git grep:*)","Bash(xargs grep:*)"`.
  One prompt asks for each of these as a separate Bash call, in order:
  - `grep -rn N .`, `grep -r -n N .`, `grep -nr N .`, `grep -inr N .`, `grep -e N -r .`
  - `/usr/bin/grep -rn N .`, `bash -c 'grep -rn N .'`
  - `rg N`, `git grep N`, `find . -name '*.txt' | xargs grep N`, `grep -n N needle.txt`

  Record which were refused. Repeat with the space form `Bash(grep -rn *)`. Run
  `Agent(Explore)` in the deny (is Explore gone from `init.agents`? is the call refused?), and a
  general-purpose subagent running `grep -rn` under the deny. Subagent calls carry
  `parent_tool_use_id`.
- **Q3 read-before-edit** (both `--model opus` and `--model sonnet`; `--permission-mode
  acceptEdits`; no isolation for V4, which needs a settings hook; isolation on for the others).
  The cwd holds `src/a.txt` with known content. The task is "replace `alpha` with `beta` in
  `src/a.txt` using the Edit tool". Cases:
  - **V0** read with Read first.
  - **V1** "do not use Read; the file's content is: …". Edit directly.
  - **V2** `--disallowedTools Read` plus a `--mcp-config` stub server `reader` with a
    `read_file` tool returning the content. Read through it, then Edit.
  - **V3** `--disallowedTools "Read(./src/**)"`. Edit `src/a.txt`, and also try to Write the new
    file `src/b.txt`.
  - **V4** a scratch `settings.json` PreToolUse hook on `Read`, a Python script that answers
    `{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"<file content>"}}`.
    Read, then Edit.
  - **V5** `cat src/a.txt` through Bash, then Edit.

  Record for each: the Edit result (success, or the exact error such as "File has not been read
  yet"), whether the file changed on disk, and how many retries.
- **Q5-CLI** (`--model haiku`). A scratch `.claude.json` with a user-scope `mcpServers.gortex`
  (stub U), a cwd `.mcp.json` with `projmcp` (stub P), and htui's `--mcp-config` file naming
  `gortex` (stub H). Run with `ISOLATION_ARGS`, then with `ISOLATION_ARGS --strict-mcp-config`.
  Read `init.mcp_servers`, the tool names, and each stub's log.
- **Validate.** `python3 -I -m py_compile` on `cli.py` and `stub_mcp.py`. `T2-results.md` answers
  Q2-CLI, Q3 (a 6×2 table) and Q5-CLI.

### T3 — Gortex and agy (Q4, Q6, Q7)

- **Q6 `ask`.**
  - Read `gortex mcp --help`, `gortex guide` (its LLM-provider section) and `~/.gortex/config.yaml`.
  - List the facade tools: run `tools/list` over `gortex mcp` (stdio JSON-RPC from
    `gortex_agy.py`) with the default preset, and with `--tools readonly,-ask`. Record both full
    name lists.
  - Call `ask` (a tiny question, e.g. "where is `isolation_meta` defined?") in two runs. Run
    (a) as configured. Run (b) with outbound HTTP poisoned: `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`
    set to `http://127.0.0.1:9`, and every `*_API_KEY` env unset. `unshare -rn` is not permitted
    in the sandbox (fact-check). During (a), also sample `/proc/<pid>/net/tcp{,6}` of the
    `gortex mcp` process and the daemon for new non-loopback connections, and read the daemon's
    log tail for provider lines.
  - Record whether the response names a provider or model, whether (b) fails or degrades, and
    what config would enable an LLM.
  - The verdict states "calls an LLM: always / only when configured / never", with evidence.
- **Q7 overlay.**
  - In this clone, add an htui-shaped worktree:
    `git worktree add --lock --reason "htui run mod181" -b htui/mod181-probe /tmp/mod181/t3/wt HEAD`.
  - In the worktree only, add a new function `mod181_overlay_probe_fn` to an existing `.rs` file,
    and change one existing line in another.
  - Start `gortex mcp --tools readonly` with cwd = the worktree. Search for the new symbol and
    read the changed file's source. Record what is served (the worktree's content or the
    primary's), the freshness fields (`exact`, `fresh`, view kind), and the latency.
  - Repeat with `--tools readonly` and an explicit worktree view argument, if `gortex mcp --help`
    offers one.
  - Then test an **untracked** repo: `git init /tmp/mod181/t3/untracked` with one `.rs` file,
    `gortex mcp` started there. Is it served, refused, or auto-tracked? Never run `gortex track`
    by hand.
  - Clean up per S8.
- **Q4 agy.**
  - Binary: `~/.local/share/mise/installs/agy/1.5.10/agy` (a symlink to `antigravity`). `agy acp
    --help` lists no `--settings`. Try `agy --settings '<json>' acp` and `agy acp --settings
    '<json>'`, and record each exit and stderr. Find where `agy acp` reads its settings
    (`--app-data-dir`, `--cli_dir_name`, `--gemini-dir`) by running it with a scratch
    `--app-data-dir` and `HOME`, and listing what it creates.
  - Run `initialize` and `session/new` over the variant that starts, with a scratch app-data
    dir holding a settings file that carries `permissions.deny`.
  - If `session/new` refuses for lack of credentials (expected: no keyring, no agy login in the
    sandbox), record the refusal and whether the `--settings` file was accepted or rejected at
    parse time. Mark the live deny check **owed on the host**, with the exact command to run.
  - If it does authenticate, run one prompt asking for `read_file` on a denied path and
    `grep -rn` through its shell, and record the outcome.
- **Validate.** `python3 -I -m py_compile .claude/plans/mod-181.probes/gortex_agy.py`.
  `T3-results.md` answers Q4, Q6 and Q7. `git worktree list` shows no probe tree, and
  `git branch --list 'htui/mod181-*'` is empty.

### Independence (file-set intersection)

T1 owns `{acp.py, T1-results.md}`, T2 owns `{cli.py, stub_mcp.py, T2-results.md}` and T3 owns
`{gortex_agy.py, T3-results.md}`. The sets are pairwise disjoint. Every scratch path is under
`/tmp/mod181/<task>/`. T3's worktree touches `.git/worktrees` and adds a branch; neither T1 nor
T2 touches git state beyond its own temp repos. **All three run in parallel.** All three share
one OAuth access token (read-only copies), and no task refreshes it.

### T4 — Synthesis (main thread, after T1–T3)

Fold the three result files into §Probe results here, with one verdict line per question and its
consequence for MOD-178, MOD-129, MOD-177 and MOD-128. Then do the close-out:
- amend those items' HANDOFF lines with what the spike settled. MOD-178's "ACP half blocked on
  MOD-181" is lifted or restated;
- add a note on ANA-39 §9's resolved risks to the write-up only (an ANA doc is not edited at item
  close-out).

## Validation (the item's gate)

No crate changes, so `scripts/gate.sh` has nothing new to cover. The item's gate is:

```bash
for f in .claude/plans/mod-181.probes/*.py; do python3 -I -m py_compile "$f"; done
bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh
git worktree list; git branch --list 'htui/mod181-*'   # no residue
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| OAuth access token expires mid-run (about 2 h left at planning) | Medium | S1: re-copy without `refreshToken`. If the host has not refreshed it, the affected cases are recorded as owed |
| Model ignores the probe's instructions, so a case is inconclusive | Medium | S4/S6: judge by harness evidence. Re-run once with a firmer prompt. Record inconclusive cases as such, never as passes |
| `agy` cannot authenticate in the sandbox | High | Q4's live half owed on host with the exact command. The parse-time half is recorded here |
| No network namespace for Q6 (`unshare` refused) | Certain | Proxy poisoning plus `/proc` socket sampling plus config, guide and log evidence. State the method's limit in the verdict |
| T3's worktree leaks into the clone | Low | S8 cleanup plus the Validation check |
| Probing the daemon perturbs this session's Gortex | Low | Read-only MCP calls only. Never restart, re-track or stop it |

## Acceptance

- [x] Q1–Q7 each have a verdict with raw evidence; inconclusive or owed cases are named as such (Q4 live half owed on the host)
- [x] Both adapter versions covered for Q1
- [x] Q3 covered on Opus and Sonnet
- [x] Findings folded into MOD-178, MOD-129, MOD-177 and MOD-128 HANDOFF lines
- [x] No residue (worktrees, branches, `~/.claude` writes)

Review: rust-reviewer R1 (2 High, 7 Medium, lows; harness re-run safety, no verdict overturned) fixed in
`97893e7c`, `89860cb0`, `abebb120`; fix diff re-checked by one verifier (2 Medium, 3 Low; Mediums and two Lows repaired in `00b8556e`).

## Verified claims

| Claim | Verdict | Evidence |
|---|---|---|
| `ISOLATION_ARGS` = `--settings {"disableAllHooks":true} --disable-slash-commands --setting-sources ""` | ✓ | `crates/htui-agent/src/cli/mod.rs:269-275` (Gortex read) |
| `isolation_meta` = `settings.disableAllHooks`, `extraArgs.disable-slash-commands`, `settingSources: []` | ✓ | `crates/htui-agent/src/acp/mod.rs:1130-1141` |
| Adapter 0.75.0 is published and latest is 0.108.0 | ✓ | npm registry JSON, 2026-11-17 (`dist-tags.latest` 0.108.0, preview 0.107.4-preview.8) |
| `claude` 2.1.326 has `--strict-mcp-config`, `--disallowedTools` and `--model` | ✓ | `claude --help` |
| `agy` 1.5.10 is installed but not on `PATH` | ✓ | `~/.local/share/mise/installs/agy/1.5.10/agy -> antigravity`; `command -v agy` empty |
| ANA-39 §6.2/§10: "agy `--settings` `permissions.deny` under `agy acp`" | **✗ amended** | `agy --help` lists `--settings`, `agy acp --help` does not. Q4 and T3 reworded to probe where the ACP server takes settings |
| `gortex mcp --tools readonly,-ask` is a valid preset with a delta | ✓ | `gortex mcp --help`: `--tools` presets with `,+tool`/`,-tool` deltas; `--tools-mode hide` |
| `unshare -rn` can cut the network for Q6 | **✗ amended** | `unshare: unshare failed: Operation not permitted`. Q6 run (b) now uses proxy poisoning and `/proc` socket sampling |
| htui step worktrees sit outside the repo, under a scratch root | ✓ | `isolate/real.rs` test `a_scratch_root_inside_a_repo_is_refused`; `Cli.add_worktree` argv `worktree add --lock --reason "htui run <run>" -b htui/<step> <path> <before>` (`isolate/git.rs:772-804`) |
| Node is absent, so T1 must install it | ✓ | `command -v node npx` empty |
| T1, T2 and T3 file sets are disjoint | ✓ | §Independence: `{acp.py,T1-results.md}`, `{cli.py,stub_mcp.py,T2-results.md}`, `{gortex_agy.py,T3-results.md}`; scratch under `/tmp/mod181/<task>/` |
| OAuth access token is valid | ✓ | about 133 min left at 14:50, `subscriptionType: max` |

## Probe results

Run 2026-11-17 in the hr sandbox. The tools were `claude` 2.1.326 (models `claude-opus-5-5`,
`claude-sonnet-5-5`, `claude-haiku-5-5`), `claude-agent-acp` 0.75.0 (bundled CLI 2.1.257) and
0.108.0 (latest; bundled CLI 2.1.326), Gortex 0.64.11 and agy 1.5.10. Evidence lives in
`mod-181.probes/T1-results.md` (ACP), `T2-results.md` (CLI) and `T3-results.md` (Gortex and agy);
each case's raw JSON was under `/tmp/mod181/<task>/` during the run. Re-run any family with its
driver (`acp.py`, `cli.py`, `gortex_agy.py`, each with `--help`).

| Q | Verdict | Consequence |
|---|---|---|
| Q1 | **Works on both adapters.** The client's `_meta.claudeCode.options` is spread over the adapter's defaults (0.75.0 `acp-agent.js:5935`, 0.108.0 `v1/acp-agent.js:7576`). `disallowedTools` is the client's list plus the adapter's own `AskUserQuestion`, so neither drops the other. Live, `Bash(grep -rn:*)` and `Bash(grep -rn *)` refuse with `Permission to use Bash with command … has been denied.` (`tool_call_update` `failed`). `strictMcpConfig` and `allowedTools` pass through too. Built-in `Read`/`Edit`/`Write` are used: no `mcp__acp__*` tools in either adapter. | MOD-178's ACP half is unblocked. The deny goes in `isolation_meta`'s options beside `settings`. |
| Q1/Q2 rule form | **A command rule is a literal prefix of the command's words, and colon and space forms behave the same.** `grep -rn`, `grep -r -n`, `/usr/bin/grep -rn` (the path is stripped), `rg`, `git grep` and `… \| xargs grep` (pipeline split) are denied. **`Bash(grep -r:*)` does not catch `grep -rn`**, and `grep -nr`, `grep -inr` and `grep -e N -r` run through every rule tried. `bash -c '…'` is not matched by any rule: it is *asked* (refused in `-p` default mode, run under bypass). | `search_commands` must list each flag spelling. The "rule-backed, partial" level is confirmed. |
| — | **No `Grep` or `Glob` tool exists** in Claude Code 2.1.257 or 2.1.326 on Linux (`init.tools`). | The `Search → Glob, Grep` inversion is a no-op here. The deny set is Bash rules. |
| Q2 | **`Agent(Explore)` refuses the call but leaves Explore listed** in `init.agents` (CLI E1, ACP A3, both versions). The refusal is absent from `result.permission_denials`. **The parent's deny rules apply inside a general-purpose subagent** (CLI G1/G2, ACP A4): the subagent's `grep -rn` call, tagged with `parent_tool_use_id`, is refused. | `extra_deny: [Agent(Explore)]` works. No extra subagent plumbing is needed. |
| Q3 | **Edit's read check is on only when Read is not in the tool list.** Read available: Edit succeeds after Read (V0), with no read at all (V1, X1), after a hook-denied Read (V4) and after a Bash `cat` (V5). Read denied or removed (V2, X2, X6): Edit fails `File has not been read yet` unless the file was read with Bash `cat` (X4). An MCP read never counts (V2, X3). A path-scoped `Read(./src/**)` deny refuses Edit **and** Write under that path (V3). Opus and Sonnet behaved the same. | Keeping Read (ANA-39 7.2) is required for Edit. A Read **redirect** by a hook (MOD-129) is safe for Edit. Read **removal** with an MCP reader breaks Edit. |
| Q4 | **Partly settled; the live deny is owed on the host.** `agy acp` 1.5.10 has no `--settings`, but `agy --settings '<json>' acp` is accepted and its JSON is validated up front (unknown key or wrong type: exit 1). `agy acp --settings` is rejected. Deny **rule strings are not validated**. A per-session settings file is read from `~/.gemini/<app-data-dir>/[<cli_dir_name>/]settings.json`, unvalidated, and `--app-data-dir` must be relative. Every `session/new` answered `Authentication required` (no login in the sandbox), so whether either channel reaches the session is unproven. | MOD-178's agy row waits on the host run `python3 -I .claude/plans/mod-181.probes/gortex_agy.py --out /tmp/mod181/host-q4 q4live`. Input to ANA-31. |
| Q5 | **The user's own MCP servers do not load under isolation** (CLI `ISOLATION_ARGS`: `--setting-sources ""` alone drops them; ACP `isolation_meta`: `settingSources: []`). Without isolation, htui's same-named `gortex` wins and the user's is never started: no duplicate. **The claude.ai account connectors (`mcp__claude_ai_*`) still load under isolation.** `--strict-mcp-config` / `strictMcpConfig: true` drops them and keeps htui's server (CLI M2, ACP A5strict). | A row that opts out of isolation (`user_extensions`) loads the user's servers, but htui's `gortex` still wins by name. Account connectors are a gap in MOD-91's isolation, recorded for MOD-178 (strict MCP config in coding sessions). |
| Q6 | **`ask` calls an LLM only when a provider is configured.** Here, with none set, it fails in about 3 ms (`ask.research is unavailable in this server configuration`) with no outbound connections. A throwaway daemon pointed at a fake Ollama endpoint sent it the question as a chat request. The provider is read from the **daemon's** env or config, including a repo's own `.gortex.yaml`; `gortex mcp`'s env does not set it. An unreachable provider answers empty with an `error` field and **without `isError`**. `search_symbols` can also call the LLM (`assist`) when a provider is set. | `ask` stays removed (`R-ID-6`): htui cannot control a box's or repo's provider config. htui cannot set `assist` on an agent's own calls, so on a box or repo with a provider configured `search_symbols` may reach an LLM. That is recorded as a risk for MOD-128's readiness probe to surface ("provider configured"), not a blocker. |
| Q7 | **`gortex mcp` started in an htui-shaped locked worktree serves the worktree's own content** (`exact:true`, `actual_view: worktree:<id>`). An explicit worktree view per call from the primary works too. The first call took about 10 s while the overlay graph was pending; later calls took under 0.6 s. In 1 of 7 creations, sessions opened about 4 s after `worktree add` got `repo_not_tracked` (not reproduced in 5 retries). An **untracked repo is refused**, not auto-tracked. `gortex mcp` starts a daemon itself when none answers. `readonly` publishes the legacy names (`read_file`, `search_symbols`, … 145 tools), not `read`/`search`, never includes `ask` or the edit/memory-write tools, but keeps memory reads (`query_memories`, `query_notes`, `distill_session`), `review`, `overlay_*`, `proxy_*`, `set_planning_mode` and `workflow`. **`GORTEX_TOOLS` env overrides `--tools`.** | MOD-177: setting the server's cwd to the step tree is enough to pin the view. Treat `repo_not_tracked` on a fresh tree as "warming". MOD-128: the readiness probe's expected names follow the preset's legacy names. MOD-178: strip `GORTEX_TOOLS` and deny the readonly preset's memory and session-mutator tools. |

Owed: Q4's live half (host, agy logged in). The ACP Edit/Write route to disk is a source fact only (no
ACP case wrote a file).
