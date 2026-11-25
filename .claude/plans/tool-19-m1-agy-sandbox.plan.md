# TOOL-19 M1 — hr sandbox mounts agy, `attach --agy`, agy-only `/handoff-run`

Item: TOOL-19 (HANDOFF.md). PRD: the approved design spec
`docs/superpowers/specs/2026-11-25-hr-agy-engine-design.md` (routed PRD; the spec stands in for a
`plan-prd` artifact, which would only restate it). This plan covers **M1 only**: the sandbox mounts
`~/.gemini` safely, `scripts/hr attach --agy` starts agy's Orchestrator, and `/handoff-run` can run
under agy alone. M2 (stage engines, `hr-stage`, mixed modes) and M3 (unattended supervisor, fallback,
run state) are later runs.

Status: M1 landed 2026-11-25 (42011416..e0eb9d6d, review fix round after); live checks owed on the host.

## Shared decisions

**S1. Probed facts (agy 1.5.17, host, 2026-11-25).**
- `-p` takes the prompt as its own value: `agy --output-format json --model M -p "PROMPT"`. Writing
  `agy -p --output-format json "PROMPT"` makes `--output-format` the prompt and exits 2.
- `--output-format json` prints one object:
  `{"conversation_id":…,"status":"SUCCESS","response":"…","duration_seconds":…,"num_turns":…,"usage":{"input_tokens":…,"output_tokens":…,"thinking_tokens":…,"cache_read_tokens":…,"total_tokens":…}}`.
- `--settings '<json>'` validates known keys: `{"orchestrator":5}`, `{"orchestrator":{"planner":5}}`,
  `{"orchestrator":{"planner":{"model":…}}}` are rejected (`Error: --settings: invalid value for
  setting "orchestrator"`), `{"orchestrator":{"planner":"gemini-4-neon-medium","executor":"gemini-4-hydrogen-high"}}`
  is accepted; unknown sub-keys (`plannerEffort`) are ignored silently. So the shape is
  `planner`/`executor` = model-ID strings carrying the effort. Whether agy applies them (rather than
  only parsing them) is **not** proven headless: it is the maintainer's live check (status line shows
  the active planner). Hence the override knob in S4.
- Model IDs (`agy models`): `gemini-4-neon-{low,medium,high,xhigh}`, `gemini-4-hydrogen-{low,medium,high,xhigh}`,
  `gemini-pro-orchestrator-neon` = label `Orchestrator (Neon)`.
- A headless run writes only under `~/.gemini/antigravity-cli`: `brain/<conv>/…`,
  `conversations/<conv>.db`, `conversation_summaries.db` (+`-wal`/`-shm`), `cache/*.json`, `cli.log`,
  `log/cli-*.log`, `crashes/`, `presence/<conv>.lock`, `mcp/<server>/*.json` (tool-schema cache),
  `plugin_data/<plugin>/`, `jetbox_summaries_proto.pb`; at start it rewrites
  `antigravity-oauth-token` **in place** (inode unchanged since June: a single-file or directory bind
  both survive a refresh). Nothing under `~/.gemini/config` or `~/.gemini/claude-sync` is written.
- `~/.gemini/config/mcp_config.json` holds coolify (https, disabled), fetch (npx), gortex, headroom,
  kandev (127.0.0.1), semble (uvx), sequential-thinking(-tools) (npx), sigmap. Claude's effective set
  for htui is **gortex only**: `~/.claude.json` global `mcpServers` minus
  `projects["<repo>"].disabledMcpServers`.
- `python3 -I ~/.gemini/claude-sync/sync.py --dry-run [--project DIR]` prints `already in sync` as its
  first line when nothing would change; otherwise one action line each (`update <path>`,
  `create <path>`, `mcp: remove …`), then `(dry run: nothing written)`. **Today it is not in sync**
  (sigmap removal pending): the maintainer runs it once before the first `--agy` attach.
- agy's `run_workflow` tool runs a Python script with top-level `await`; primitives `agent(prompt,
  schema, role=None, type_name="self", workspace="inherit", model=None)`, `parallel`, `pipeline`,
  `phase(name)`, `log(*args)`, global `args` dict; `model` is a tier: `inherit|pro|flash|flash_lite`;
  an agent that fails **raises** (Claude's `agent()` returns null); results come from the agent's
  `finish` tool checked against `schema` (required). Full text: extracted from the binary to
  `/tmp/agy-run-workflow-doc.md` (regenerate: `strings -n 1 $(readlink -f $(which agy)) | awk
  '/# Dynamic workflows with .run_workflow./{f=1} f{print; n++} n>260{exit}'`).

**S2. `~/.gemini` inside a run — default deny.** Only what agy needs is visible:
- `~/.gemini` itself is a small tmpfs (`mode 0o1777, size 16m`): nothing else of the host's
  `~/.gemini` (gemini-cli credentials `oauth_creds.json`/`google_accounts.json`, `history`, `tmp`,
  `extensions`, `antigravity-ide`, …) is mounted. Binds go over it.
- `~/.gemini/antigravity-cli` — bind, **read-write, shared**: the login (`antigravity-oauth-token`)
  and `plugin_data/` (mirrors `~/.claude/plugins/data`).
- Per run, from `$HR_AGY_DIR` (= `<run_dir>/agy`), **read-write**: directories `brain`,
  `conversations`, `knowledge`, `implicit`, `annotations`, `cache`, `presence`, `log`, `crashes`,
  `mcp`, `updater` (each `$HR_AGY_DIR/home/<name>`), and files `history.jsonl` (not `cli.log`: a host symlink agy re-points into the per-run `log/`; review fix),
  `conversation_summaries.db`, `conversation_summaries.db-wal`, `conversation_summaries.db-shm`,
  `jetbox_summaries_proto.pb`, `jetski_state.pbtxt`, `last_check.timestamp` (each
  `$HR_AGY_DIR/home/<name>`, created empty). Per-run *directories in the run dir*, not tmpfs: a run's
  agy conversations survive a container restart (M3 resumes them) and stay readable from the host.
  The three summaries-db files are masked together so the run's SQLite never meets the host's WAL.
- `settings.json` — bind of `$HR_AGY_DIR/settings.json`, read-write: a per-run copy seeded from the
  host's `~/.gemini/antigravity-cli/settings.json` when absent (`{}` when the host has none), never
  re-seeded over a run's own copy. The host file is never writable from a run.
- Read-only: `antigravity-cli/plugins`, `antigravity-cli/bin`, `antigravity-cli/builtin`,
  `~/.gemini/config` (plugins, hooks, skills.json, rules — a plugin or hook a run wrote would run in
  the maintainer's next host agy session), `~/.gemini/claude-sync`.
- `~/.gemini/config/mcp_config.json` — read-only bind of `$HR_AGY_DIR/mcp_config.json` over the
  read-only config (S3).
- Host-side preparation (`prepare_agy_mounts RUN_DIR`, called wherever `prepare_claude_mounts` is):
  every host mount point exists, user-owned, before compose runs (`create_host_path: false`
  everywhere, as today): `mkdir -p ~/.gemini/antigravity-cli/{plugins,bin,builtin,plugin_data}
  ~/.gemini/config ~/.gemini/claude-sync`, and for each masked name an existing entry of the right
  kind under `~/.gemini/antigravity-cli` (missing dir → `mkdir`; missing file → `umask 077; : >`,
  as `prepare_claude_mounts` does for its files). Then the per-run sources under `$HR_AGY_DIR/home`.
  A host without agy gets these empty directories and nothing else changes for Claude-only runs.

**S2 amended after the first live `--agy` run (2026-11-25):** agy saves `settings.json` by temp
file + rename, which fails on a single-file bind (`Failed to save settings: atomic rename …`). So
`antigravity-cli` is now `$HR_AGY_DIR/home` as one directory; `plugin_data` is bound in shared,
`plugins`/`bin`/`builtin` read-only; the login is copied in at every container start and
`settings.json`/`keybindings.json`/`installation_id`/`import_manifest.json` once. No masks, no file binds.
Second live finding: agy writes `bin/agentapi` before every `run_command` and extracts `builtin/` itself, so
read-only `bin`/`builtin` broke every command; both are per run now, only `plugins` stays read-only.

**S3. Per-run agy MCP set** = Claude's effective set for the repo, generated by
`agy_mcp_config RUN_DIR` (host, `python3 -I` inline): names = keys of `mcpServers` in
`<run_dir>/claude.json` (the run's Claude seed) ∪ keys of `projects[$HOST].mcpServers`, minus
`projects[$HOST].disabledMcpServers`; output = `~/.gemini/config/mcp_config.json` with `mcpServers`
filtered to those names and entries with `"disabled": true` dropped; a missing or unreadable agy
config → `{"mcpServers": {}}`. Written atomically (tmp + mv) to `$HR_AGY_DIR/mcp_config.json`, mode
600, at `up` and on every `attach` that (re)starts the container. Today's result: gortex only.

**S4. Orchestrator session settings.** `attach --agy` passes
`--settings '{"orchestrator":{"planner":"gemini-4-neon-medium","executor":"gemini-4-hydrogen-high"}}'`
and `--model "Orchestrator (Neon)"` (never saved). Host env `HR_AGY_ORCHESTRATOR` replaces the value of
the `orchestrator` key (a JSON object; validated with `python3 -I -c 'json.loads'` → not an object =
exit 2) so the maintainer can correct the shape after the live check without a code change.

**S5. Env contract additions** (exported by `load_run` and `cmd_up`; listed in the compose header):
`HR_AGY_DIR=<run_dir>/agy`. Inside the session `attach --agy` sets `HR_ENGINE=agy` (`-e HR_ENGINE=agy`);
a Claude attach sets nothing (absent = claude). `resolve_mise_path` appends `$m/agy/latest` when
`$m/agy/latest/agy` is executable (optional; never strict).

**S6. Claude-only runs unchanged.** A plain `attach` / `up` execs exactly the command it does today;
the new mounts are the only difference to a Claude session (agy paths it never reads). Existing runs
pick the mounts up on their next container (re)start (`compose up` recreates on the changed config,
emptying the tmpfs Postgres/Qdrant, as any compose change does).

**S7. Engine-aware skill, one copy.** `.claude/skills/handoff-run/SKILL.md` gains a short "Engines"
section: under agy (`HR_ENGINE=agy`, or the session has `invoke_subagent` and no `Agent` tool) read
`references/engine-agy.md` before step 1; every rule, stop and artifact stays as written, only the
mechanics change. No second copy of the skill.

## Verified claims

| claim | verdict | evidence |
|---|---|---|
| `--settings` accepts `orchestrator.planner/executor` as strings | true (parse only) | probes above: objects rejected, strings accepted |
| agy writes only under `antigravity-cli` headless | true | `find ~/.gemini -newer marker` after a `-p` run |
| OAuth token rewritten in place | true | inode 4065542 next to June's 4065521, mtime at run start |
| Claude effective MCP for htui = gortex | true | `~/.claude.json` global minus project `disabledMcpServers` |
| sync dry-run "in sync" signal = first line `already in sync` | true | `sync.py` lines 336-339 |
| `run_workflow` API (args, tiers, raise-on-fail) | true | built-in doc extracted from the agy binary |
| `scripts/hr` has `prepare_claude_mounts`, `load_run`, `cmd_attach`, `resolve_mise_path`, `main` menu | true | `scripts/hr` lines 504, 628, 944, 570, 1408 |
| bats has env-contract (3b), compose-mount (42), host-mount-point (43), attach (3i, 3s, 7d) cases to extend | true | `tests/hr/hr.bats` |
| T1/T2 share `scripts/hr` + `hr.bats`; T3, T4 disjoint from them and each other | true → T1, T2 serial; one lane anyway | file lists below |
| `-p` takes its value as the prompt | true | `agy -p --output-format json "…"` → exit 2 with that message |

## T1 — `~/.gemini` mounts and per-run agy files (foundation)

Files: `docker/hr/compose.hr.yaml`, `scripts/hr`, `tests/hr/hr.bats`, `tests/hr/hr_helper.bash`.

- Compose (`dev.volumes`, after the `~/.claude` block, one comment per mount saying why, as the
  `~/.claude` block does): the S2 layout, in parent-before-child order. Header comment: `HR_AGY_DIR`
  in the env contract.
- `scripts/hr`: `AGY_MASK_DIRS=(…)`, `AGY_MASK_FILES=(…)`, `AGY_RO_DIRS=(plugins bin builtin)`
  arrays (S2); `prepare_agy_mounts RUN_DIR`; `agy_mcp_config RUN_DIR` (S3);
  `agy_seed_settings RUN_DIR` (S2 settings copy, only when absent). Call all three in `cmd_up` (next
  to `prepare_claude_mounts`) and in `cmd_attach`'s not-running branch; `export HR_AGY_DIR` in
  `load_run` and `cmd_up`. `resolve_mise_path`: agy dir (S5). Failures → `die 3 "cannot create …"`.
- Tests first (fake home from `hr_fake_home`; add a fake `~/.gemini` there with a `mcp_config.json`
  holding gortex + fetch + a `disabled` coolify, and a `settings.json`):
  - 3b extended: `HR_AGY_DIR` is exported and compose's `:?` is satisfied.
  - new 44 (compose, like 42): `~/.gemini` is a tmpfs; `antigravity-cli` rw bind; every S2 per-run
    dir/file comes from `$HR_AGY_DIR/home`; `plugins`/`bin`/`builtin`, `config`, `claude-sync` and
    the `mcp_config.json` bind are read-only; no other `~/.gemini` source is bound.
  - new 45 (like 43): after `up`, every host mount point exists and is user-owned; per-run sources
    exist; a pre-existing host file is not truncated (write a byte into the fake
    `conversation_summaries.db` first and check it survives).
  - new 46: `mcp_config.json` of the run = gortex only for a seed whose project disables fetch;
    a seed with no project entry keeps every enabled server; a missing agy config gives
    `{"mcpServers":{}}`; mode 600.
  - new 47: `settings.json` is seeded from the host once; a run's edited copy is not overwritten by
    a later attach; no host settings → `{}`.
  - existing 42/43 still pass unchanged.
- Check: `bats --filter-tags '!docker' tests/hr` and `shellcheck scripts/hr`.

## T2 — `scripts/hr attach --agy`

Files: `scripts/hr`, `tests/hr/hr.bats`, `tests/hr/hr_helper.bash`.

- `cmd_attach` flags: `--agy` (engine agy). With `--shell` it opens the shell exactly as `--shell`
  does today plus `-e HR_ENGINE=agy`. `--agy --api-key` → usage error (the key is Anthropic's).
- Before anything starts a container: `agy_preflight` — `sync="${HR_AGY_SYNC:-$HOME/.gemini/claude-sync/sync.py}"`;
  missing → `die 2 "agy config sync not found at $sync"`; `python3 -I "$sync" --dry-run --project "$HOST"`;
  non-zero → `die 3`; first output line not `already in sync` → `die 1 "agy config is out of sync
  with ~/.claude (python3 -I $sync --project $HOST to fix):"` plus the action lines. Runs only for
  `--agy` (S6). Also `die 2` when `$HR_MISE_PATH` holds no executable `agy` (message names
  `mise install agy`).
- Launch: the gortex guard runs as for claude; the headroom guard never wraps agy (headroom proxies
  Anthropic only), even for a `headroom=1` run. Exec:
  `"${COMPOSE[@]}" exec "${tty[@]}" "${envs[@]}" -e HR_ENGINE=agy dev agy --dangerously-skip-permissions --model "Orchestrator (Neon)" --settings "$settings"`,
  `settings` from S4 (`HR_AGY_ORCHESTRATOR` validated on the host before the container starts).
  `HR_MODELS` keeps being forwarded.
- Menu: when `attach` is reached from the bare `scripts/hr` gum menu (verb chosen there), it asks
  `gum choose claude agy shell` after picking the run. A direct `scripts/hr attach X` never asks.
- Usage text and the header comment list `--agy`, `HR_AGY_ORCHESTRATOR`, `HR_AGY_SYNC`.
- Tests first (stub docker records the exec argv; a stub `sync.py` via `HR_AGY_SYNC` prints
  `already in sync` or action lines; a fake `agy` in a fake mise dir):
  - 48: `attach X --agy` → exec argv ends with the agy command line above, carries
    `HR_ENGINE=agy`, and the gortex guard ran first; a headroom=1 run still execs agy directly.
  - 49: out-of-sync stub → exit 1, the message names the fix and the action lines, no compose call;
    missing sync script → 2; no agy on the mise path → 2.
  - 50: `HR_AGY_ORCHESTRATOR='{"planner":"gemini-4-neon-high","executor":"gemini-4-hydrogen-high"}'`
    replaces the orchestrator value; `HR_AGY_ORCHESTRATOR=5` → exit 2 before any compose call.
  - 51: `--agy --shell` execs `bash -l` with `HR_ENGINE=agy`; `--agy --api-key` → 2.
  - 52: plain `attach X` argv is byte-identical to today's (pin it), and never runs the preflight
    (a failing `HR_AGY_SYNC` stub does not matter).
- Check: `bats --filter-tags '!docker' tests/hr` and `shellcheck scripts/hr`.

## T3 — agy mechanics for `/handoff-run`: reference, `run_workflow` twin, memory rule

Files: `.claude/skills/handoff-run/SKILL.md` (the S7 section only),
`.claude/skills/handoff-run/references/engine-agy.md` (new),
`.claude/skills/handoff-run/scripts/task_lane.py` (new), `tests/hr/test_task_lane.py` (new),
`tests/hr/task-lane.bats` (new, one case running the unittest file),
`.agents/rules/claude-memory.md` (new).

- `engine-agy.md` (≤ ~150 lines): per SKILL.md step, the agy mechanics. Mapping: `Agent` →
  `invoke_subagent` (stages inherit = the Orchestrator's executor, Hydrogen High; never name a
  Claude model); `Workflow` + `task-lane.js` → `run_workflow(ScriptPath="<repo>/.claude/skills/handoff-run/scripts/task_lane.py", Args={…same args…})`;
  `AskUserQuestion` → ask in the conversation and stop the turn; `model:` on a stage → tiers only
  (`HR_MODELS`/`--model` values `sonnet|opus|haiku` are a usage error under agy, `pro|flash|flash_lite|inherit` are accepted);
  selection subagent → `invoke_subagent` with `flash`. **Reviewer**: always a headless Neon High
  process, run from the checkout with `run_command`:
  `agy --dangerously-skip-permissions --output-format json --model gemini-4-neon-high -p "$(cat <prompt file>)" > <out>.json`,
  the prompt file = the reviewer prompt of SKILL.md step 4.6 prefixed with the body of the configured
  reviewer agent (`~/.gemini/config/plugins/claude-sync/agents/<reviewer>.md`, frontmatter dropped);
  read `.response` from the JSON; `status != "SUCCESS"` = the stage failed (report, do not
  substitute). The prompt is passed as `-p`'s own value (S1). Commit trailer for agy agents:
  `Co-Authored-By: <the model you run as> <noreply@google.com>`. Item-run rules unchanged (no full
  gate, targeted checks, incremental commits, one milestone). Probe before writing the `--agent`
  alternative: if `agy --agent <reviewer> -p …` loads the converted agent, document that form
  instead of the prefix; say which one was verified.
- `task_lane.py`: the twin of `task-lane.js` — same `args` (header comment copied and adapted), same
  phases (`Implement`, `Verify`, `Repair`), same prompts (text kept in step with the JS; differences
  only where the engine differs: Gortex tool names under agy are `call_mcp_tool(ServerName="gortex", …)`,
  the trailer line), same REPORT/FINDINGS schemas, same control flow: one implementer per task,
  verifier only when `t.verify`, one repair of medium/high, one re-check of the repair diff only when
  a high was repaired, stop the lane on a dead implementer or `checks_passed == false`. Differences
  forced by the engine: a failing `agent()` raises → catch it where the JS checks for null;
  `models` values are tiers (`inherit|pro|flash|flash_lite`, anything else raises `ValueError`
  before the first agent). Returns `{"item":…, "results":[…]}` as the trailing expression / printed
  JSON.
- `tests/hr/test_task_lane.py` (`python3 -I -m unittest`): loads `task_lane.py` source, compiles it
  with `ast.PyCF_ALLOW_TOP_LEVEL_AWAIT`, runs it with fake `agent/phase/log/parallel/pipeline/args`
  that record calls and return scripted results. Cases: plain task → 1 implementer, no verifier;
  `verify: 'foundation'` with a medium finding → repair, no re-check; with a high → repair + re-check
  on `<repairBase>..HEAD`; implementer raises → lane stops, `stopped: True`; `checks_passed false` →
  later tasks not run; `skipImpl` → no implementer; a bad `models` tier → `ValueError` before any
  agent; `models.implementer = "flash"` reaches the implementer's `model=` and a missing one passes
  no `model`.
- `.agents/rules/claude-memory.md`: `trigger: model_decision`, description "Read at the start of
  every task in this repo: the maintainer's durable gotchas for it."; body: the Claude auto-memory
  index lives at `~/.claude/projects/<P>/memory/MEMORY.md`, `<P>` = the repo's absolute path with
  every character outside `[A-Za-z0-9]` replaced by `-`; read the index, then the entries relevant
  to the task; never write there from agy (it is Claude's store). Generated-rule header comment
  like the other `.agents/rules` files, but stating it is hand-written.
- SKILL.md: the S7 "Engines" section (≤ 12 lines) after "References", plus one line in References
  for `references/engine-agy.md` and `scripts/task_lane.py`.
- Check: `python3 -I -m unittest discover -s tests/hr -p 'test_*.py'`,
  `bats tests/hr/task-lane.bats`, `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh`.

## T4 — user guide

Files: `docs/hr-sandbox.md`.

- Quick start / Working in a run: `scripts/hr attach ITEM --agy` (Orchestrator: Neon Medium planner,
  Hydrogen High executor; reviewer Neon High headless), `--agy --shell`, the menu choice, the
  one-time `python3 -I ~/.gemini/claude-sync/sync.py --project <repo>` and the preflight refusal,
  `HR_AGY_ORCHESTRATOR` and the live check (status line shows the planner; if it does not, set the
  override), `HR_ENGINE`.
- "What is inside a sandbox": the `~/.gemini` layout of S2 with a reason per mount; the agy MCP set
  (S3).
- Threat model: `~/.gemini` rows (shared rw login and plugin_data; per-run conversations/state;
  read-only config, plugins, bin, builtin, claude-sync; nothing else mounted) and why — a plugin, hook
  or setting a run wrote must never run in the host's next agy session. Known residuals: what a run
  can still change in the shared `antigravity-cli` dir (any file agy creates there that S2 does not
  mask; `keybindings.json`), mirroring the `~/.claude` residuals section.
- Where the data lives: `<run_dir>/agy/` (settings copy, MCP config, per-run agy state), and how to
  read a run's agy conversations from the host (`<run_dir>/agy/home/conversations/<id>.db`,
  `…/brain/<id>/`).
- Tests section: the new bats counts and `tests/hr/test_task_lane.py`.
- Check: `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh`.

## Owed on the host (maintainer)

Live: `scripts/hr build` not needed (no image change); run `sync.py --project`, then one small item
with `attach --agy`: Orchestrator status line shows Neon planner; gortex answers; `invoke_subagent`
and `run_workflow` with `task_lane.py` work; the reviewer command runs; `bats --filter-tags docker`.
