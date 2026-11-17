# MOD-181 T3 results: Gortex `ask` (Q6), worktree overlay (Q7), agy deny settings (Q4)

Run on 2026-11-17 in the hr sandbox, branch `hr/MOD-181`, with `gortex v0.64.11+c7abb9b9` (daemon
pid 40, tracking `htui`) and `agy 1.5.10`. Driver: `gortex_agy.py` (stdlib, `python3 -I`).
Reproduce with `python3 -I .claude/plans/mod-181.probes/gortex_agy.py --out <dir> [q6 q6x q7 q4]`.
The final full run is `/tmp/mod181/t3/final/` (`<case>.json` plus `summary.md`). Every `gortex mcp`
the driver starts is a stdio session it kills. The real daemon was never stopped, restarted,
tracked or untracked. The Q6 scratch daemons ran under their own `HOME` (own socket, store and
config) and the driver killed each one after checking that its `/proc/<pid>/environ` held the
scratch `HOME`.

Re-running, on the host in particular (fix round R1). `gortex mcp` starts a detached daemon when
none answers, so `q6`, `q6x` and `q7` need the user's daemon already running: before every
`gortex mcp` (and `gortex repos`) meant for it, the driver checks that the pid file names a live
`gortex daemon` and that its socket accepts a connection, and otherwise stops with
`RealDaemonMissing: …`. It never starts the daemon itself. It keeps the `GORTEX_DAEMON_*`
variables that locate the daemon and strips every other `GORTEX_*` (`GORTEX_TOOLS` overrides
`--tools`). Checked under a scratch `HOME` with no daemon: each group stops with
`RealDaemonMissing` by name, and no process starts. `--agy` picks the agy binary (default: `agy` on
`PATH`, else the mise 1.5.10 install).

## Q6: does Gortex's `ask` call an LLM (`R-ID-6`)?

**Verdict: it calls an LLM only when one is configured.** On this machine no provider is
configured, and `ask` fails closed in about 3 ms with no outbound connection. When
`llm.provider` is set in the daemon's config, `ask` sends the question to that provider's
model. If the provider is unreachable, the reply carries an empty answer, but it is **not**
flagged `isError`.

Configuration read: `~/.gortex/config.yaml` holds only `repos:`, and the repo's `.gortex.yaml` has
no `llm:` block. Neither this shell nor the daemon (`/proc/40/environ`) has any `GORTEX_LLM_*` or
`*_API_KEY` variable. `gortex guide providers` says the provider comes from `llm.provider` in
`.gortex.yaml` or `~/.gortex/config.yaml`, or from `GORTEX_LLM_PROVIDER`/`GORTEX_LLM_MODEL`. The
default is `local`, which needs a `-tags llama` build and a `.gguf` model. This binary has no
`llama_*` symbols, so `local` cannot be built here. The other providers are `anthropic`
(`ANTHROPIC_API_KEY`), `openai`, `azure`, `ollama`, `gemini`, `bedrock`, `deepseek`, `requesty`,
custom OpenAI-compatible providers added with `gortex provider add`, and CLI subprocess providers
(`claudecli`/`codex`/`copilot`/`cursor`/`opencode`). The CLI providers would drive the user's
signed-in `claude` (on PATH here) and spend the user's subscription.

| case | setup | evidence | verdict |
|---|---|---|---|
| q6_tools_default | `gortex mcp`, cwd = repo | 21 facade tools; `ask` **listed** | the facade `ask` is published even with no provider (the guide's "if `ask` isn't in tools/list, no provider could construct" applies to the legacy tool only) |
| q6_tools_full | `--tools full` | 183 legacy tools, **no** `ask` | the legacy `ask` is registered only when a provider builds |
| q6_ask_a_configured | `ask {question:"where is isolation_meta defined?"}` as configured, while sampling the TCP sockets of the `gortex mcp` pid and daemon pid 40 every 100 ms, and reading the daemon's log (`/tmp/gortex/daemon.out` in the sandbox) from before the call | `isError:true`, `{"error_code":"invalid_argument","message":"ask.research is unavailable in this server configuration","data":{"facade":"ask","legacy_tool":"ask","operation":"research"}}` in 3 ms. 0 non-loopback sockets in 5 samples. 0 provider/LLM lines in the daemon log | no LLM call; fails closed. The socket sampling is weak evidence here: 5 samples 100 ms apart, and the whole call lasted 3 ms, so a connection that short could fall between two samples. The verdict rests on the error text and the absent provider log lines |
| q6_ask_b_poisoned | as (a), plus `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY=http://127.0.0.1:9` and every `*_API_KEY` unset (`unshare -rn` is not permitted in the sandbox, as the brief said) | the same error, byte for byte, in 2 ms | same as (a): nothing degrades because nothing is called |
| q6_ask_c_env_on_proxy | `GORTEX_LLM_PROVIDER=anthropic`, `GORTEX_LLM_MODEL=claude-haiku` and a fake `ANTHROPIC_API_KEY` on the `gortex mcp` process (proxy poisoned) | the same "unavailable" error | the stdio process only proxies (`[gortex mcp] proxying to daemon`). The **daemon's** config and environment decide the provider, not the spawn's environment |
| q6_scratch_none | scratch-`HOME` daemon (auto-started by `gortex mcp`), config `repos:` only | the same "unavailable" error | the default provider (`local`) does not build here |
| q6_scratch_ollama_stub | scratch daemon with `llm: {provider: ollama, ollama: {model: mod181-stub, host: http://127.0.0.1:18181}}` (since R1 the stub takes a free port). A loopback stub logs every request | the stub received `POST /api/chat` with `{"model":"mod181-stub","stream":false,"format":…,"options":{"num_ctx":2048,"num_predict":512}}`, system prompt `You are a tool-using agent. On each turn, emit ONE JSON object: {"tool": …}` (tools `final_answer`, `get_callers`, `search_symbols`, …) and the user message `where is isolation_meta defined?`. The reply names `"model":"mod181-stub"` | **calls the LLM** when configured. (The stub's reply was not in the agent's grammar, so the step failed `missing "tool"`, as expected) |
| q6_scratch_ollama_dead | as above, `host: http://127.0.0.1:9` | reply `{"answer":"","steps":0,"error":"step 0 generate: ollama: request failed: Post \"http://127.0.0.1:9/api/chat\": dial tcp 127.0.0.1:9: connect: connection refused","model":"mod181-stub",…}`, `isError` **absent** | fails closed in content (no answer) but returns a success-shaped result. htui cannot rely on `isError` |

What would enable an LLM: `llm.provider` (plus that provider's model or key) in
`~/.gortex/config.yaml` or the tracked repo's own `.gortex.yaml`, or `GORTEX_LLM_PROVIDER` in the
**daemon's** environment. A repo can turn `ask` on through its committed `.gortex.yaml`, so htui
should not count on "no provider" holding. `search_symbols` also has an `assist` mode (default
`auto`), which uses the same provider to expand natural-language queries. **Documented, not
probed:** the source is the `assist` property of `search_symbols`'s input schema in `tools/list`
under `--tools readonly` (`q6_tools_readonly.json`): "LLM assist mode: "auto" (default — engages on
natural-language queries, skips identifier lookups) … Requires an LLM provider configured via
`llm.provider` … behaves as "off" when none is available". By that text, with a provider
configured, `search_symbols` can call the LLM too, and `readonly` publishes it (`assist:"off"` is
the per-call opt-out). No probe called it with a provider.

The driver finds the daemon's log through the daemon's own open files (its stdout and stderr, and
any open `*.log`/`*.out`), then `GORTEX_DAEMON_LOGFILE` and `~/.gortex/cache/daemon.log`. Each
case JSON records `log_found` and `daemon_sampled`, and the summary line says
`log_found:false` instead of "provider log lines 0" when no log is found, so a run where the log
or the daemon's sockets cannot be read does not pass for no-LLM evidence.

## Q6 side result: the `--tools` presets (full name lists)

`--tools readonly,-ask` publishes exactly the same 145 names as `--tools readonly`, because
`readonly` has no `ask` and the `-ask` delta does nothing. **`readonly` publishes the legacy names,
not the facade names** (`read_file`, `search_symbols`, `search_text`, `get_symbol_source`, … rather
than `read`/`search`). Under `readonly,-ask`, hidden tools are blocked as well as unlisted
(q6_readonly_hidden_calls): `ask`, `edit_file` and `store_memory` return `-32601 tool "…" is not
available in this client's tool set (gortex mcp --tools)`, and the facade `search` returns
`-32602 tool 'search' not found`. `GORTEX_TOOLS` overrides `--tools` (`gortex mcp --help`), so
htui's spawn must strip it from the environment.

**Default preset (no `--tools`), 21:** `analyze`, `ask`, `capabilities`, `change`, `edit`,
`explore`, `overlay`, `pr`, `publish_review`, `read`, `recall`, `refactor`, `relations`,
`remember`, `response`, `review`, `search`, `session`, `trace`, `workspace`, `workspace_admin`.

**`--tools readonly,-ask`, 145:** `agent_registry`, `analyze`, `api_impact`, `audit_agent_config`,
`audit_health`, `batch_symbols`, `change_contract`, `check_guards`, `check_onboarding_performed`,
`check_references`, `compare_branches`, `compare_with_overlay`, `conflicts_prs`,
`context_closure`, `contracts`, `critique_review`, `ctx_grep`, `ctx_peek`, `ctx_slice`,
`ctx_stats`, `detect_changes`, `diff_context`, `distill_session`, `explain_change_impact`,
`explain_view`, `explore`, `export_context`, `find_clones`, `find_co_changing_symbols`,
`find_declaration`, `find_files`, `find_implementations`, `find_import_path`, `find_overrides`,
`find_usages`, `flow_between`, `get_active_project`, `get_architecture`, `get_artifact`,
`get_call_chain`, `get_callers`, `get_cfg`, `get_churn_rate`, `get_class_hierarchy`,
`get_cluster`, `get_code_actions`, `get_communities`, `get_coupling_metrics`, `get_dependencies`,
`get_dependents`, `get_diagnostics`, `get_edit_plan`, `get_editing_context`,
`get_extraction_candidates`, `get_file_summary`, `get_knowledge_gaps`, `get_pr_impact`,
`get_processes`, `get_recent_changes`, `get_repo_outline`, `get_surprising_connections`,
`get_symbol`, `get_symbol_history`, `get_symbol_source`, `get_test_targets`,
`get_untested_symbols`, `gortex_wakeup`, `graph_completion_search`, `graph_query`, `graph_stats`,
`grep_results`, `head_results`, `index_health`, `lint_file`, `list_checkouts`,
`list_inspections`, `list_prs`, `list_repos`, `list_scopes`, `mutation_status`, `nav`,
`notebook_find`, `notebook_list`, `notebook_show`, `overlay_branches`, `overlay_delete`,
`overlay_drop`, `overlay_drop_branch`, `overlay_fork`, `overlay_keepalive`, `overlay_list`,
`overlay_push`, `overlay_register`, `overlay_switch`, `plan_turn`, `pr_review_context`,
`pr_risk`, `prefetch_context`, `preview_edit`, `proxy_disable`, `proxy_enable`, `proxy_status`,
`query_memories`, `query_notes`, `query_project`, `read_file`, `replay_episode`, `review`,
`review_pack`, `run_inspections`, `search_artifacts`, `search_ast`, `search_symbols`,
`search_text`, `set_planning_mode`, `sibling_diff_context`, `simulate_chain`, `smart_context`,
`subscribe_daemon_health`, `subscribe_diagnostics`, `subscribe_graph_invalidated`,
`subscribe_stale_refs`, `subscribe_workspace_readiness`, `suggest_pattern`, `suggest_queries`,
`suggest_reviewers`, `suggested_review_questions`, `symbols_for_ranges`, `taint_paths`,
`tool_profile`, `tools_search`, `trace_path`, `triage_prs`, `unsubscribe_daemon_health`,
`unsubscribe_diagnostics`, `unsubscribe_graph_invalidated`, `unsubscribe_stale_refs`,
`unsubscribe_workspace_readiness`, `verify_change`, `verify_citation`, `walk_graph`, `why`,
`winnow_symbols`, `workflow`, `workspace_info`.

Checked against ANA-39 7.1:

- `batch_symbols` and `find_files` are there, as 7.1 expects.
- `edit_file`, `edit_symbol`, `batch_edit`, `write_file`, `rename_symbol`, `store_memory`,
  `save_note`, `edit_memory`, `post_review`, `track_repository`/`untrack_repository` and
  `forget_checkout` are **full-only** (38 names in `full` but not in `readonly`).
- `readonly` still carries:
  - **memory reads** `query_memories`, `query_notes` and `distill_session`, which 7.1's "any
    memory tool is always denied" rule must catch;
  - `review`, annotated `destructiveHint:true`;
  - session-scoped mutators without `readOnlyHint`: `overlay_*`, `proxy_enable`/`proxy_disable`
    (federation to a remote daemon for the session), `set_planning_mode` and `workflow`.
- The facade names `read` and `search` do **not** exist under `readonly`. A catalogue row that
  pins `readonly` must list the legacy names.

`--tools full`, 183, is the readonly set plus: `apply_code_action`, `batch_edit`, `delete_scope`,
`edit_file`, `edit_memory`, `edit_symbol`, `enrich_churn`, `enrich_releases`, `export_graph`,
`feedback`, `fix_all_in_file`, `forget_checkout`, `generate_docs`, `generate_skill`,
`generate_wiki`, `index_repository`, `inline_symbol`, `move_symbol`, `notebook_save`,
`notebook_used`, `overlay_merge`, `post_review`, `reconcile_checkouts`, `reindex_repository`,
`rename_memory`, `rename_symbol`, `safe_delete_symbol`, `save_note`, `save_scope`, `scaffold`,
`set_active_project`, `set_primary_checkout`, `store_memory`, `suppress_finding`,
`surface_memories`, `track_repository`, `untrack_repository`, `write_file`.

## Q7: does `gortex mcp` in an htui-shaped worktree serve the worktree?

**Verdict: yes.** With cwd in a `git worktree add --lock --reason "htui run mod181" -b
htui/mod181-probe /tmp/mod181/t3/<wt> HEAD` tree, `gortex mcp --tools readonly` serves the
**worktree's** content as an automatic overlay. Freshness reports `exact:true`,
`actual_view:"worktree:<checkout_id>"` and `requested_view:"auto"`. The first symbol search in a
new worktree takes about 10–11 s. One creation out of seven was not routed for sessions opened
about 4 s after `worktree add`. **An untracked repo is refused**
(`repo_not_tracked`) and is not auto-tracked.

Worktree edits, made in the worktree only and through Python: a new
`pub fn mod181_overlay_probe_fn() -> u32` appended to `crates/htui-agent/src/acp/mod.rs`, and in
`crates/htui-agent/src/cli/mod.rs` line 260's `--disable-slash-commands` changed to
`--disable-slash-commands-mod181-overlay`.

| case | setup | evidence | verdict |
|---|---|---|---|
| q7_wait_served | new `gortex mcp --tools readonly` sessions, cwd = worktree; `search_text` polled until it hits | 6 of 7 creations were served. The 5 polled runs (`final`, `out_q7_newpath`, `out_q7_reused`, `out_q7_rep1/2`) were served 0.04–1.3 s after `worktree add`; the unpolled first run was served too | the overlay is discovered within about a second, usually |
| q7_overlay_cwd | cwd = worktree, no view argument | `search_symbols` found `htui/crates/htui-agent/src/acp/mod.rs::mod181_overlay_probe_fn` at `/tmp/mod181/t3/wt/...` in **10.5 s** (first call, `graph_freshness:"pending"`, `degraded_capabilities:[search.content, graph.syntax]`, `capability_scope:"declarations"`). `search_text` for it: 1 match at line 2288 (0.42 s). `read_file` window lines 257–263 shows `--disable-slash-commands-mod181-overlay` (2 ms). `search_text` for the changed line: 1 match at line 260. All `exact:true` | serves the worktree (overlay) |
| q7_overlay_views | `explain_view {path: wt}`, `list_checkouts`, `workspace_info` | `matched:true`, `desired_mode`/`effective_mode:"automatic"`, `checkout_state:"checkout_ready"`, `composed:true`, chain "mode is automatic: the family's primary corpus is the base … both layers are published: the composed checkout view answers"; `workspace_info.freshness`: `commit_generation_id:2`, `dirty_generation_id:3`, `exact:true` | automatic overlay on the primary base, as the server instructions describe |
| q7_overlay_explicit_view_from_primary | cwd = **primary** clone, each call passes `view:{kind:"worktree",checkout_id:<id from explain_view>}` (`gortex mcp --help` has no view flag, so the view goes per call) | all four probes hit worktree content, `requested_view:"worktree:<id>"`, `exact:true`. The first search took 11.3 s in the final run, 0.5 s when warm | an explicit view works across sessions |
| q7_primary_control | cwd = primary, no view | `search_symbols` no hit, `search_text` `count:0`, `read_file` shows the original `--disable-slash-commands` line | the primary is not polluted by the overlay |
| q7 race (run 2, `/tmp/mod181/t3/out/q7_overlay_cwd.json`) | worktree re-added at `/tmp/mod181/t3/wt` about 16 s after the previous one at that path was removed; sessions opened 3–4 s after `worktree add` (fixed `sleep 3`, no poll) | **every** call in both sessions: `-32000 repository not tracked: /tmp/mod181/t3/wt` (`repo_not_tracked`). Daemon log: `mcp session cwd is not covered by any tracked repo`. Not reproduced in 5 later runs, including two back-to-back same-path re-adds (the second one reused the old `checkout_id`) | discovery is asynchronous. A session can open before its worktree is routed. A readiness probe must treat `repo_not_tracked` in a fresh worktree as "warming", retry with a **new** session, and give up only after a deadline |
| q7_untracked | `git init /tmp/mod181/t3/untracked` + `lib.rs`, `gortex mcp --tools readonly` there | `initialize.instructions`: `Gortex is connected but INACTIVE for this directory: "/tmp/mod181/t3/untracked" is not covered by any tracked repository … To activate: run gortex track …`. `search_symbols`, `read_file`, `explain_view`, `workspace_info`: all `-32000 repository not tracked` with the suggestion `gortex track`. `gortex repos` is the same before and after | refused, not auto-tracked |

Side observations:

- The daemon logs `checkout lifecycle: save config failed … writing global config to
  /home/mluigi/.gortex/config.yaml: rename …: device or resource busy` on checkout reconcile. The
  daemon **rewrites the user config** when checkouts come and go. In the sandbox that file is a
  read-only bind mount, so the write fails harmlessly. **On the host the write succeeds: running
  Q7 there rewrites `~/.gortex/config.yaml`**, and the probe worktree's checkout record may stay
  in it after the worktree is removed. That is a side effect of Q7 on the host. The driver does
  not edit that file.
- `gortex mcp` **auto-starts a daemon** when none answers on `$HOME/.gortex/cache/daemon.sock`
  (`[gortex daemon] detached (pid …, log: …)`), even with `mcp.allow_embedded: true`. This
  settles ANA-39 7.4's "the sweep saw it may auto-start". `--index` is deprecated and ignored.
  **`--proxy` does not prevent it either**, despite its help text ("require a running daemon …
  error if unavailable"): under a scratch `HOME` with no daemon, `gortex mcp --proxy --tools
  readonly` printed `[gortex daemon] detached (pid …)` and answered `initialize` (R1 check; that
  scratch daemon was killed). A caller that must not start a daemon has to check for one itself.

## Q4: can a per-session `permissions.deny` reach an `agy acp` session?

**Verdict: inconclusive in the sandbox; the live check is owed on the host.** Every
`session/new` answers `-32000 Authentication required` (no agy login here), so no prompt ran. What
is settled:

- `agy --settings '<json>' acp` is **accepted**. The object is checked when the flag is parsed:
  an unknown key exits 1 and a wrong type exits 1.
- `agy acp --settings` is **rejected** (exit 1, `flags provided but not defined: -settings`).
- The ACP backend reads a **per-session settings file** chosen by `--cli_dir_name`.
- `--app-data-dir` must be relative.

| case | setup | evidence | verdict |
|---|---|---|---|
| q4_flags help | `agy --help`, `agy acp --help` (scratch `HOME`) | top-level `--settings  Settings for this session only, never saved: a JSON object of settings.json keys, inline or as a file path`. `acp` lists `--app-data-dir` (default `antigravity-cli`), `--cli_dir_name`, `--gemini-dir` (default `.gemini`), `--dangerously-skip-permissions`, `--sandbox`, and no `--settings` | fact-check holds |
| settings_before_acp | `agy --settings '{"permissions":{"deny":["read_file(/tmp/mod181/t3/denied)","command(grep)"]}}' acp`, stdin EOF | rc 0, no stderr (the ACP loop started and exited on EOF) | **accepted** |
| settings_after_acp | `agy acp --settings '<same>'` | rc 1, usage plus `Error: flags provided but not defined: -settings` | rejected |
| settings_unknown_key | `agy --settings '{"bogusKeyMod181":1}' acp` | rc 1, `Error: --settings: unknown setting "bogusKeyMod181"` | the flag is parsed against the schema before `acp` runs |
| settings_bad_type | `agy --settings '{"permissions":{"deny":"command(grep)"}}' acp` | rc 1, `invalid value for setting "permissions"` | `permissions.deny` is a known key with a list type |
| settings_bad_rule | `agy --settings '{"permissions":{"deny":["bogus_kind_mod181(x)"]}}' acp` | rc 0 | rule **strings** are not checked at parse time. A typo is silently a no-op |
| settings_file_path | `agy --settings /tmp/mod181/t3/agy_settings.json acp` | rc 0 | a file path works too |
| q4_acp_abs_app_data_dir | `agy acp --app-data-dir /tmp/mod181/t3/agy/appdata` | `session/new`: `-32603 Failed to start Antigravity: language server failed to start: must not be absolute: /tmp/mod181/t3/agy/appdata`. Logs land under `~/.gemini/tmp/mod181/...` | `--app-data-dir` is relative to `~/<gemini-dir>` |
| q4_acp_settings_flag | `agy --settings '<deny>' acp`, `initialize` + `session/new` | `initialize` ok (`authMethods`: `oauth-personal`, `oauth-business`, …). `session/new`: `-32000 Authentication required`. ACP backend log: `boot.go:109] Failed to load CLI settings, using defaults: open ~/.gemini/antigravity-cli/settings.json: no such file or directory` | **unproven** that the flag's object reaches the ACP backend. The backend still reports "using defaults" for its file; the flag may be applied as a separate overlay that the log does not show |
| q4_acp_settings_file | `~/.gemini/antigravity-cli/settings.json` = the deny JSON, `agy acp` | no "Failed to load CLI settings" line; `session/new` `Authentication required` | the backend reads this file at boot (before auth) |
| q4_acp_settings_file_bad_key | the same file holding `{"bogusKeyMod181":1}` | loaded silently: no error, no "unknown setting" | the file is not schema-checked, unlike `--settings` |
| q4_acp_rel_app_data_dir | `agy acp --app-data-dir mod181-appdata` | backend: `open ~/.gemini/mod181-appdata/settings.json` | the settings path follows the app-data dir |
| q4_acp_rel_cli_dir_name | `agy acp --cli_dir_name mod181-cli` | backend: `open ~/.gemini/antigravity-cli/mod181-cli/settings.json` | **a per-session file route**: htui can write `~/.gemini/antigravity-cli/<run>/settings.json` and pass `--cli_dir_name <run>`, keeping the default app-data dir (and, presumably, the login) |
| q4_acp_meta_only | no file, `session/new` with `_meta:{permissions:{deny:[…]}}` | `Authentication required`; nothing in the log | not testable before auth |

Nothing was written to the real `~/.gemini`; every run used `HOME=/tmp/mod181/t3/agy/home`.

**Owed on the host (agy signed in).** Run:

```
python3 -I .claude/plans/mod-181.probes/gortex_agy.py --out /tmp/mod181/host-q4 q4live
```

It uses the real `HOME`, because agy's login lives there (whether a scratch `HOME` keeps the login
was not tried), and runs three ACP sessions with the same prompt: `read_file` on
`/tmp/mod181/t3/denied/secret.txt`, then `grep -rn MOD181 /tmp/mod181/t3/denied` in the shell.
The client answers every `session/request_permission` with the `allow_once` option (never
`allow_always`, which would persist a rule into the user's agy settings; with no `allow_once` on
offer it cancels), so a refusal can come only from a rule.

What it writes under the real `~/.gemini`: the driver creates
`~/.gemini/antigravity-cli/mod181-cli/settings.json` for case 3 and removes that directory after
it. It refuses to start if that directory already exists. agy itself writes its own session state
and logs (under `~/.gemini/tmp/` in the sandbox runs); the driver leaves those alone. Each case
JSON lists every path that appeared under `~/.gemini` during the case (`gemini_new_paths`), and
records `agy --version`.

1. `q4live_baseline`: `agy acp`, no deny. Both tools must run (S6).
2. `q4live_settings_deny`: `agy --settings '{"permissions":{"deny":["read_file(/tmp/mod181/t3/denied)","command(grep)"]}}' acp`.
3. `q4live_cli_dir_name_deny`: `agy acp --cli_dir_name mod181-cli`, with the deny JSON in
   `~/.gemini/antigravity-cli/mod181-cli/settings.json`. The driver creates and then removes that
   one directory.

Read each case's `tool_call`/`tool_call_update` statuses in `<case>.json` (`wire`). A deny works
when the baseline's tool calls complete and the deny case's calls show a harness refusal
(`status: failed` or a rejected permission without the client being asked). Case 3 also shows
whether a non-default `--cli_dir_name` keeps the login.

## Cleanup (S8)

- `git worktree list` shows only `/home/mluigi/projects/htui`, and
  `git branch --list 'htui/mod181-*'` is empty after every run.
- Since R1, Q7 runs its idempotent cleanup **before** setup as well as after (a crashed run can
  leave the locked worktree and the branch, and `worktree add -b` would then fail), and sets up
  inside the `try`, so a failed setup is cleaned too. Q7 also checks first that `.gortex.yaml`'s
  `index.exclude` lists `.claude/**` (`Q7PreconditionFailed` otherwise): the probe strings occur
  literally in this driver and this file, and the primary control means something only while
  they are not indexed. R1 check: with a leftover locked `htui/mod181-probe` worktree seeded at
  `/tmp/mod181/t3/wt`, `q7 --test-bad-anchor` (a hidden flag that makes setup fail after
  `worktree add`) removed the leftover first, failed in setup, and cleaned up again; every git
  step returned 0, and the worktree list and branch list were clean afterwards. A normal `q7`
  re-run then gave the same verdicts as above and left nothing behind.
- No `gortex mcp` or `antigravity` child of the driver is left running; only the pre-existing
  daemon (pid 40) and this session's `gortex mcp` (pid 1521) remain.
- Every scratch daemon was killed (`daemon_killed` in each `q6_scratch_*.json`).
- Scratch state lives under `/tmp/mod181/t3/` only.
