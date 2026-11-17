# ANA-39 - Mandatory context tools for coding sessions

> **Scope note:** Settle how `R-LATER-7` is met: which code-context tools a coding session gets and
> which is the default; how each agent is kept off its plain search and read tools, as registry-row
> data (`R-AGT-5`); what a coding session is; how the tools are detected and installed through
> `R-AGT-10`'s routes; what indexing costs per box and how fresh it stays; and the excerpt-provider
> half of `R-PRM-1`. Governed by `.claude/rules/workflow-docs.md`, `CONCEPTS.md` and
> `docs/REQUIREMENTS.md`. Read beside ANA-40 (Toolbox bundles), ANA-42 (execution targets), ANA-36
> §10 (htui ships no code search or read tool of its own) and ANA-35 (`project_type.coding`).
> Corrects `docs/ANA-3.md` §2 and §4, which this analysis supersedes.
>
> **Requirements addressed:** `R-LATER-7`, `R-NF-2`, `R-AGT-10`, `R-PRM-1`. Touched at their seams:
> `R-ID-4` (no files in managed repos), `R-ID-5` (htui owns every prompt), `R-ID-6` (no LLM in
> bookkeeping), `R-MCP-4` (shell denial), `R-AGT-5` (no code per agent), `R-NF-1` (Windows),
> `R-BOX-2` (probe), `R-AGT-11` (installs on a remote ask), `R-ORCH-15` (targets), `R-PRM-3`
> (provider excerpts in the trim order), `R-ENT-13` (memory stays htui's).
>
> **Status (2026-11-17): concluded; the maintainer accepted all twelve §8 recommendations.** No implementation code is
> written here. Verdict (§7): **Gortex is the one mandatory part** of the `tools` bundle and the
> default; Serena and Graphify are optional parts, off by default; **Headroom is not a code-context
> tool** (it compresses LLM traffic) and leaves the mandatory set. A coding session is a session whose
> project's type is `coding` and whose repos the reader indexes, frozen at run start. The agent's
> **search** tools are removed and its recursive grep forms denied by command text (which cannot be
> scoped by path, so `find` stays and the deny has a per-project switch); its **Read is kept**,
> because denying Read breaks Edit in Claude Code, and is steered by htui's prompt instead. Gortex is
> bound read-only: its write, memory and forge tools are denied. A coding step whose box has no ready
> reader **parks and asks**; it never silently runs without one. Gortex also becomes the first external excerpt
> provider, through a generic command-backed provider declared as data. Filed items: MOD-177..MOD-181 (P1..P5, §10).

---

## 1. Context and problem statement

`R-LATER-7` was promoted to must on 2026-10-15: code-context tools (Gortex, Serena, Graphify,
Headroom) are mandatory in coding sessions, replace the agent's plain search and read tools there,
and serve as excerpt providers for `R-PRM-1`; a missing tool is installed through `R-AGT-10`'s routes
or the user is told how (`docs/REQUIREMENTS.md:883-886`). `R-NF-2` already exempts "the code-context
tools in coding sessions" from its no-external-daemon rule (`:908-909`). ANA-40 settled the Toolbox
shape: **each tool** (gortex, serena, ...) is one entry in the `tools` group, its parts are the
tool's component kinds (MCP server, hooks, skill, env/proxy, daemon), each a linked row in its own
group with a "part of gortex" marker, each toggleable, default-on for coding projects
(`docs/ANA-40.md:116-126`); it left the tools themselves to this analysis. ANA-36 §10 rejected an
htui code search or read tool because these tools cover it (`docs/ANA-36.md:600-601`).

The earlier ANA-3 (2026-09-14) treated four tools as optional, fail-open excerpt providers and
described their interfaces: Headroom, Serena, Graphify and a structural-diff provider
(`docs/ANA-3.md` §4.1-4.4). It never mentions Gortex; the 2026-10-15 amendment put Gortex in and
left structural diff out (`docs/requirements-review-2026-10-15.md:260-263`). Several of ANA-3's
descriptions are wrong (§2.6).

Method: seven sweeps in the sandbox `hr/ANA-39` on 2026-11-17 (Gortex; Serena; Graphify and
Headroom; harness deny mechanisms; htui launch seams; htui install and probe seams; local cost and
enforcement evidence), each returning facts with file, command or URL evidence; §6 and §7 are the
synthesis. Web pages are marked *fetched* (read this session) or *recalled*. The scratch scripts for
the transcript counts live in `/tmp/ana39/` and vanish on a sandbox restart, as ANA-36's did.

## 2. Surface as read (htui today, HEAD `13d8beeb`)

### 2.1 Launch and the levers that narrow an agent's tools

- `ToolExposure{allow, deny, command_run, deny_kinds, no_tools}` is the per-session narrowing
  (`crates/htui-agent/src/driver.rs:225-246`). Today **only a persona** fills `deny_kinds`
  (`crates/htui-agent/src/persona.rs`, `narrow`); nothing keys on the project.
- Claude CLI: `argv` (`crates/htui-agent/src/cli/mod.rs:160`) emits `--tools=<allow>` and
  `--disallowedTools=<deny ∪ kinds inverted ∪ Bash(<heavy>:*)>` from `disallowed` (`:431`), never
  `--allowedTools` ("it auto-approves", I-1). The kind-to-name inversion is a **code table keyed on
  Claude**: `claude::tool_names` maps Read→`Read, NotebookRead`, Search→`Glob, Grep`,
  Execute→`Bash, BashOutput, KillShell` (`cli/claude.rs:523-536`).
- Isolation: `ISOLATION_ARGS` = `--settings {"disableAllHooks":true} --disable-slash-commands
  --setting-sources ""` (`cli/mod.rs:269`); `refuse_settings_override` rejects a `--settings` without
  `disableAllHooks` (`:352`). So **no hook runs in an isolated step**. A row that opts out of
  isolation (`user_extensions`, "mods (y/n)") skips both: `refuse_settings_override` returns `Ok`
  at once and `argv` adds `ISOLATION_ARGS` only when `!user_extensions` (`:252`), so that row runs
  the user's own hooks, on this machine including `gortex hook`.
- ACP: `isolation_meta` sends `_meta.claudeCode.options = {settings:{disableAllHooks:true},
  extraArgs:{"disable-slash-commands":""}, settingSources:[]}` (`crates/htui-agent/src/acp/mod.rs:1130`).
  The permission relay evaluates `PermissionMatch{tool_kind, tool_name, path_prefix, command_prefix,
  command_word}` rules (`crates/htui-agent/src/permission.rs`), and `on_inbound` refuses
  `fs/read_text_file` when `deny_kinds` holds Read. The `ToolExposure.no_tools` comment says "ACP
  needs no flag: the protocol cannot remove an agent's own tools" (`driver.rs:240-243`); §4.2 shows
  that is true of ACP but not of the Claude adapter.
- `R-MCP-4`'s shell denial: when `command_run` is on, `Engine::drive_once` splices one `RejectOnce`
  rule per `HEAVY_COMMAND_PREFIXES` entry (`crates/htui-core/src/model/kind.rs:94`) ahead of the
  policy (`crates/htui-orch/src/engine.rs`, around `:10670-10690`), and the CLI gets `Bash(p:*)`.
- `AgentSettings` has **no field** for a default deny or allow list; tool narrowing is persona or
  engine only (`crates/htui-agent/src/launch.rs`, `AgentSettings`).
- Seeded agent rows: `claude` (ACP via `@agentclientprotocol/claude-agent-acp`, pinned 0.75.0),
  `claude-cli`, `agy` (`crates/htui-core/seeds/agent_*.json`).

### 2.2 MCP servers on a run (MOD-127 M2, merged)

`McpServer{name, transport stdio|http, command, args, url, headers, env, allow, deny}`
(`crates/htui-core/src/model/mcp.rs:51`) binds at five levels, is frozen per run in
`GraphSnapshot.toolbox`, and is planned per step by `plan_mcp` with skip reasons recorded in
`mcp_choices` (`crates/htui-orch/src/tools.rs:236`). A server has **no probe, install, version or
`${tool}` placeholder**: `command` is literal. Chat sessions get no bound servers (MOD-127 plan D11,
`HANDOFF.md` MOD-127 recap).

### 2.3 Install and box probe

- `R-AGT-10` install exists for **agents only**: `InstallSource` has one variant, `AcpRegistry`
  (`launch.rs:167`); `install::plan` takes `&Agent`, requires a `Glob` probe, and the re-probe is the
  ACP `initialize` handshake (`crates/htui-agent/src/install/plan.rs`, `install/run.rs:75`). Digest
  check (`install/fetch.rs::verify_digest`), licence line and per-box consent manifest are reusable.
  No tool-manager route (mise, npm/volta, brew, winget, scoop) exists in code; MOD-105 owns them for
  agents (`HANDOFF.md:746-760`). `tests/extensibility.rs::the_installer_names_no_vendor` keeps vendor
  names out of `src/`.
- The box probe is data-driven but accepts only `kind: path` overlay tools
  (`crates/htui-agent/src/box_probe/spec.rs:369-375`), recording `BoxTool{name, version, path}`: no
  status, no daemon state. `TagRule.ask` can turn one command's output into a tag. `run_bounded`'s
  comment notes "No tool in the seeds daemonises" (`probe.rs`), so a probe that auto-starts a daemon
  would leak one.
- Fail-closed precedent: `claim_run` fails a run whose target box lacks a `required_tags` tag
  (`crates/htui-core/src/store/mem.rs`, `claim_run`, `missing_for`). Fail-open precedent: Qdrant,
  "knowledge search unavailable", tool withheld (`R-NF-2`; `crates/htui-core/src/qdrant.rs:249`).

### 2.4 Coding-ness

`ProjectType.coding` exists (`crates/htui-core/src/model/hierarchy.rs:107`, comment "ANA-39 and
MOD-128 read it"); of the built-ins only `software` is `coding:true` (`crates/htui-core/src/seed.rs:480`).
It is read through `WriteStore::project_types`, is not mirrored offline, and has **no runtime
consumer**: `drive_once` knows `project.project_type` but nothing resolves `coding`. Until MOD-148's
type picker lands every project is `software`, so every project is coding.

### 2.5 Excerpts

The seam ANA-5 designed is built: `trait ExcerptProvider { name; version; propose(&ExcerptRequest)
-> Result<Vec<ExcerptCandidate>, ProviderError> }`, synchronous, "never a model call, never a write"
(`crates/htui-core/src/prompt/excerpt.rs:553-564`); weights clamp to `MAX_PROVIDER_WEIGHT` (`:374`);
the runner gives each provider a thread and the `excerpt_provider_deadline_ms` deadline, default
1,500 ms (`crates/htui-agent/src/excerpt.rs:788`; `crates/htui-core/src/prompt/settings.rs:47`); paths
are re-vetted against htui's own listing. The only production provider is `BuiltinRanker`, hard-coded
in `excerpt_pass` (`excerpt.rs:984`). So "ANA-3 shipped no excerpt provider" means **no external
provider and no way to configure one**.

### 2.6 What ANA-3 got wrong

| ANA-3 claim | Finding |
|---|---|
| §4.1 Headroom "provides semantic understanding of C++ headers" | False. Headroom is "The Context Optimization Layer for LLM Applications" (`headroom --help`, 0.44.0): a compression proxy, an MCP server and a library. |
| §4.1 `headroom analyze <path> --query … --format json` with a relevance score | No `analyze` subcommand exists ("Try 'headroom --help'"); Headroom produces no relevance output. The provider has nothing to stand on. |
| §4.2 Serena is "a fast LSP-based index" | Partly wrong: a live language-server proxy with a per-file symbol pickle cache; htui's rust-analyzer took 5-50 s to start (`~/.serena/logs`). |
| §4.2 invoked as `serena find_symbols` | No such CLI command; tools are reached over MCP (Serena `cli.py`, fetched). |
| §4.2 `--cache-dir <config_dir>/cache/serena/<slug>` | No such flag. The global `project_serena_folder_location` moves `.serena/`, and an existing in-tree `.serena/` still wins (configuration page, fetched). htui itself tracks `.serena/project.yml` (`git ls-files .serena`). |
| §4.3 Graphify gives graph neighbours as candidates | Feasible, but omits that default `extract`, `label` and `cluster-only` call an LLM, that `graphify-out/` lands in the tree, and that a query took 1.7 s on htui, past the 1,500 ms deadline. |
| §2 invariant 1 "read-only tools" | Unsafe as stated: Serena exposes edit and memory tools by default and its rust-analyzer flycheck writes `target/`; Graphify's `--out` still left `graphify-out/cache/stat-index.json` in the scanned tree. |
| §1 "optional, fail-open" | Superseded by the 2026-10-15 promotion to must. |
| §4.5 enforcement through the prompt and `command_run` rejection | Half right: the prompt is the main lever, but whole-tool removal exists per harness (§4.2), and `command_run` cannot see the agent's own shell. |
| §4.4 structural-diff provider | Left out of `R-LATER-7` by the 2026-10-15 amendment; not taken up here. If wanted, it fits MOD-180 (P4)'s command-backed provider shape as a later catalogue row. |

Gortex has no ANA-3 entry to correct.

## 3. What is open

1. Which tools are in the bundle, which is the default, and what "mandatory" requires of each.
2. How each agent is kept off grep and read, per registry row as data.
3. What a coding session is.
4. Detection and installation through `R-AGT-10`'s routes, for tools rather than agents.
5. Per-box indexing cost and freshness, including step worktrees and remote targets.
6. The excerpt-provider half of `R-PRM-1`.
7. Cutting across all six: what happens when the mandatory tool is missing or not ready; and
   whether a tool's own MCP instructions breach `R-ID-5`.

## 4. Prior art

### 4.1 The four tools

| | Gortex | Serena | Graphify | Headroom |
|---|---|---|---|---|
| What it is | Code graph (tree-sitter, LSP resolution) in SQLite, served by CLI, MCP and HTTP | MCP toolkit driving real language servers | Knowledge graph of a folder (tree-sitter; optional LLM pass for docs) | LLM-traffic compression proxy, MCP and library |
| Serves source text | Yes (`read`, `search`) | Yes (`find_symbol`, `read_file`) | No (label, file, start line) | No |
| Licence | Apache-2.0 | **GPL-3.0-or-later** since 2.0.0 (SolidLSP MIT) | Apache-2.0 (with MIT file) | Apache-2.0 |
| Version seen | 0.64.11 (2026-10-26) | 2.1.0 (2026-10-19) | 0.9.111 (2026-11-15); local 0.9.63 | 0.44.0 |
| Process | One machine daemon plus a `gortex mcp` stdio proxy per session | One stdio process per session, each with its own language servers; optional HTTP | One-shot CLI; optional watcher, git hooks, `graphify-mcp` | Proxy daemon on :8787, or `headroom mcp serve` |
| Integrity | `checksums.txt` (SHA-256) plus cosign keyless and SLSA-3 provenance | PyPI sha256, no provenance | PyPI sha256, no provenance | PyPI sha256 per wheel, no provenance |
| LLM or network calls | None; telemetry off by default | None by default; news fetch; optional Anthropic token counter | **LLM by default** for docs and labels; `--code-only`, `--no-label`, `GRAPHIFY_BACKEND=none` | None of its own; **telemetry beacon on by default**; daily update check |
| Writes into the tree | Nothing by default; `gortex init` writes `.mcp.json`, hooks, CLAUDE.md blocks | `.serena/` (cache, memories, logs) | `graphify-out/` by default | `--memory` writes `.headroom/`; `wrap` may touch CLAUDE.md |

Evidence: Gortex — GitHub API and README (fetched), `gortex version`, `gortex daemon --help`,
`docs/installation.md` (fetched). Serena — PyPI JSON (fetched: `2.1.0 ... GPL-3.0-or-later`),
CHANGELOG v2.0.0 and `pyproject.toml` (fetched), `~/.serena/logs`. Graphify — `graphify --help`,
dist-info METADATA, PyPI JSON (fetched), local build. Headroom — `headroom --help`, `headroom proxy
--help`, `headroom wrap claude --help`, docs/security-model and docs/mcp (fetched), METADATA.

Points that decide the design:

- **Only Gortex and Serena can replace read and search**: Graphify returns locations without source
  (`graphify query` output), and Headroom has no repo index or relevance query (`headroom --help`).
  Headroom's own code features delegate to Serena (`wrap --code-memory serena`, `mcp reconcile`).
- **Serena's stock contexts defer read and grep to the harness rather than replace them**: the
  `claude-code` context excludes Serena's `read_file`, `search_for_pattern`, `find_file`, `list_dir`
  and shell tools; `codex` keeps only `search_for_pattern` (raw `claude-code.yml`, `codex.yml`,
  fetched). Its hooks only remind; none denies (clients page, fetched).
- **Serena on Rust runs cargo**: it sets `checkOnSave` with `check --all-targets` and sends a save
  before every diagnostics pull, and may run `rustup component add rust-analyzer`
  (`rust_analyzer.py`, fetched).
- **Graphify's npm name belongs to another project** (`registry.npmjs.org/graphifyy`: 0.10.0, MIT,
  `rhanka/graphify`), and Headroom's npm package is an SDK with no CLI.
- **Headroom's proxy sits in the auth path**: it polls `api.anthropic.com` with the Claude OAuth token
  it finds, and behind a custom base URL Claude Code drops the 1M-context header (`headroom wrap
  claude --help`; security-model page, fetched).
- **Vendor setup commands write user and repo config**: `gortex install`/`init` write user MCP config,
  skills, a `~/.claude/CLAUDE.md` block, hooks and per-repo files (`gortex install --help`);
  `graphify claude install` writes CLAUDE.md and a PreToolUse hook; `serena setup claude-code` and
  `headroom wrap`/`init` do the same kind of thing. All four clash with `R-ID-4` and `R-ID-5`.

Install routes against `R-AGT-10`'s managers:

| Manager | Gortex | Serena | Graphify | Headroom |
|---|---|---|---|---|
| brew | `brew install zzet/tap/gortex` (a **cask**, with Linux arms) | none | none | none |
| scoop | `gortexhq/scoop-bucket`, `gortex.json` pinned with sha256 | none | none | none |
| winget | none found (two paths 404; search needed auth) | none | none | none |
| npm/volta | none | none | **wrong package** | SDK only, no CLI |
| mise | `github:zzet/gortex` (recalled, not run) | `pipx:serena-agent` (`ls-remote` 1.7.0-2.1.0) | `pipx:graphifyy` (`ls-remote` 0.9.110-111) | `pipx:headroom-ai` (`ls-remote` 0.43.1, 0.44.0) |
| uv (got through any manager) | — | `uv tool install -p 3.13 serena-agent` (official) | `uv tool install graphifyy` | `uv tool install headroom-ai` |
| direct | signed archive or `get.gortex.dev` script (SHA-256 and cosign) | — | — | docker image |

Evidence: Gortex `docs/installation.md`, tap `Casks/gortex.rb`, bucket `gortex.json`,
`registry.npmjs.org/gortex` (all fetched); `mise ls-remote` runs; `formulae.brew.sh` and Scoop 404s
(fetched).

### 4.2 How harnesses deny their own tools

| Harness | Hard removal | Command-text rules | Hooks | Catch |
|---|---|---|---|---|
| Claude Code 2.1.326 | `--tools`, `--disallowedTools` (`claude --help`); deny wins at every level (permissions doc, fetched) | `Bash(grep *)`; "isn't a security boundary": `/bin/rm`, `bash -c` pass (permissions doc :251-256) | PreToolUse `deny` | **Denying Read refuses Edit and Write on that path, and older models need a Read before any Edit** (tools-reference, Edit behaviour, fetched) |
| claude-agent-acp 0.107.3 | `_meta.claudeCode.options.tools` / `disallowedTools` merged into SDK options (`dist/v1/acp-agent.js:7393-7413, 7548`) | same as Claude | client hooks are in-process callbacks only | read-only tools never reach `session/request_permission` |
| Codex | only MCP `disabled_tools`; **no built-in read or grep tool**, the model reads through the shell | execpolicy `prefix_rule(... forbidden)` | PreToolUse, **inert until trusted** in `/hooks` | "a guardrail, not a complete enforcement boundary" (hooks doc, fetched) |
| Gemini CLI | policy engine `deny` without `argsPattern` removes a tool from the model | `commandPrefix`, `commandRegex` | `BeforeTool` deny | Gemini CLI replaced by Antigravity for some tiers (docs, fetched) |
| Antigravity `agy` 1.5.10 | `permissions.deny` of `read_file(...)` etc.; `--settings` per session | `command(grep)` per token | `.agents/hooks.json` | a `read_file` deny reportedly blocks `write_file` too (third-party, fetched) |

Two facts dominate:

1. **Claude on Linux and macOS has no Grep or Glob tool by default**: it searches with `find` and
   `grep` through Bash, and those reach permission rules as `Bash` calls (tools-reference, Glob tool
   behaviour, fetched). htui's Search→`Glob, Grep` inversion is therefore close to a no-op there.
2. **Removing Read costs Edit**: "a path matched by a `Read` deny rule is refused, including creating
   a new file there"; Opus 4.6, Haiku 4.5 and older "always require the read"; newer models may edit
   unread files only "when ... the Read tool is available" (tools-reference, fetched). A `Read` deny
   rule also covers `cat`, `head`, `tail`, `sed` in Bash (permissions doc :356, fetched).

The ACP permission relay cannot carry this policy alone: ACP says the agent "MAY request permission"
(agentclientprotocol.com tool-calls, fetched), and Claude auto-allows reads and read-only shell
commands, so htui's `read`/`search` relay rules and `command_prefix:"grep"` never fire for them.

### 4.3 This dev setup's own Gortex enforcement

The maintainer's own Claude Code runs two layers: the `gortex hook` PreToolUse hook in
`~/.claude/settings.json` (deny mode), and the user mod `~/.claude/mods/gortex-enforce`, which
**redirects** a Read, `cat`, `sed -n`, `head -n` or simple `grep` on a tracked `.rs` file to Gortex
content, denies Grep/Glob and compound shell readers under tracked roots, and fails open when the
daemon is not ready (`register.ts:185-216, 254-261, 292-337`).

Transcripts on disk, 2026-10-18 to 2026-11-17 (2,267 files, `/tmp/ana39/agg.py all`):

- 126,080 tool calls: Bash 71,853 (57%), Gortex 31,438 (25%), Read 14,362, Edit 2,341, **Grep 8,
  Glob 0**. Plain search is shell traffic: the mod's 3,925 Bash denials began `sed` 1,826, `grep` 772,
  `ls` 378, `wc` 302, `cat` 267 (`probe.py`).
- Bash denials from mod and hook together were 5,273. A broad regex (any of `cargo`, `nextest`, a `/tmp`
  `.log`/`.out`/`.txt` file, a pipe into `tail` or `head`, `gate.sh`; `agg.py`) puts 2,621 of them over cargo or test-log output,
  1,510 over Rust source and 1,019 over markdown or workflow docs. The regex is coarse and its
  buckets are not comparable to ANA-36's classes.
- 5,813 Gortex denials (4.6%), close to ANA-36's 4,203 in 105,830 (4.0%; `docs/ANA-36.md:263`).
- **After a denial agents mostly route around it**: after a denied Read, the next call was Gortex
  2.6% of the time and shell `cat`/`sed`/`python` 45%; after a denied Bash, Gortex next 11%, within
  three calls 24%, another Bash 61%.
- **521 of 540 Read denials hit worktree copies under `target/wt/`**, which the index does not serve.
- **Matching the deny to the index halved the denials**: before the mod was narrowed to `.rs` on
  2026-11-13 about half its denials (1,858 of 3,925) hit docs or logs Gortex cannot serve; after it,
  non-Rust denials fell to 0-11 a day (`series_day.py`).
- Redirection beat denial: about 6,158 `.rs` Reads were served by the mod with no error.
- Memory records the failure modes: a blocked Read made Edit unusable and implementers fell back to
  scripted replaces; an architect agent limited to Read/Grep/Glob/Bash stopped without output; tool
  names drifted (`read_file` vs `read`) (`memory/gortex-in-hr-sandbox-answers-despite-inactive.md`,
  `code-architect-cannot-read-source.md`).

ANA-36 rightly called these denials "this dev setup's, not htui's" (`docs/ANA-36.md:73-76`); here
they are the best evidence available of how agents behave under the policy htui would impose.

## 5. Constraints

1. `R-AGT-5`: no code path per agent and no vendor name in `src/` (extensibility test). Tool names
   per harness, deny lists and tool catalogue entries are data.
2. `R-ID-4`: htui writes nothing into a managed repo; a tool's state lives outside `repo_box_path`.
3. `R-ID-5`: htui owns every prompt. No vendor instruction profile, CLAUDE.md block or skill.
4. `R-ID-6`: no LLM in a provider or index build (Graphify needs `--code-only`, `--no-label`).
5. `R-NF-2`: the tools' daemons are allowed only as code-context tools in coding sessions.
6. `R-NF-1`: Linux and Windows 10+ must work; macOS builds.
7. `R-AGT-10`: install from the app, verify a published digest or say there is none before
   downloading, surface the licence, re-probe after install; `R-AGT-11`: installs on a remote ask.
8. Hooks are off in every isolated step (`ISOLATION_ARGS`); a hook-based design needs MOD-129.
9. The excerpt provider is synchronous, read-only, non-LLM and bounded by a 1,500 ms default deadline.
10. An agent must never be left blind: a deny without a working replacement is worse than no deny
    (§4.3).

## 6. Options per sub-question

### 6.1 Which tools, and the default

What it touches: the bundle catalogue MOD-128 ships and what "mandatory" checks at launch. Example:
a `software` project's implement step on a fresh Windows box with only `git` and `cargo`.

- **A. All four mandatory**, as `R-LATER-7` reads. Every box needs Python 3.11+ (three tools),
  rust-analyzer per session (Serena), a GPL tool, and a token-compression proxy in the auth path, and
  two of the four cannot replace read or search at all.
- **B. Gortex mandatory (the reader), the rest optional parts.** One signed binary on all three OSes,
  a read and search surface, an excerpt CLI, and the only tool in heavy real use here (25% of calls).
- **C. Gortex or Serena, whichever the box has, as the reader.** Same guarantee with a choice; Serena
  costs a language server per session and has no non-interactive excerpt route.

Headroom in every option: it is a compressor, so it cannot count toward a guarantee about search and
read. Graphify is useful for architecture (communities, `affected`, `path`), not as a reader.

### 6.2 Denying grep and read

What it touches: the argv or session options of every coding session, per agent row. Example: on
Linux, Claude runs `grep -rn pending_collects crates/`, then `sed -n 40,80p crates/x.rs`, then Edit.

- **A. Steer only** (prompt plus the tools present and pre-approved). Cheap and never blinds the agent;
  ignores the requirement's "replace".
- **B. Remove search, keep Read.** Remove `Glob, Grep`, `Agent(Explore)`, and deny recursive shell
  searches (`grep -r`, `grep -R`, `rg`, `find`, `fd`, `ag`, `ack`, `git grep`); keep `Read`, and steer it
  to the reader through the prompt. Single-file `grep pattern log` stays allowed, which matters: by a broad
  regex, 2,621 of the 5,273 denied Bash commands in §4.3 were over cargo or test-log output. A
  command-text rule cannot be scoped by path (Claude's `Bash(x:*)` matches the command's words, and a
  `Read(path)` deny does not reach `grep -r`, permissions doc :356), so every form in the set is
  denied over docs, logs and `target/` too, where the reader serves nothing (§4.3: 1,858 of 3,925
  denials hit such files).
- **C. Remove search and Read.** Every edit must then go through the reader's edit tools (Gortex
  `edit`, Serena `replace_symbol_body`); Claude's own Edit breaks (§4.2); non-indexed files (docs,
  logs, worktree copies) become unreadable unless the index serves them.
- **D. Redirect Read** to the reader's content, as the dev mod does. The best observed behaviour
  (§4.3), but it needs an htui-owned hook or mod in the session (MOD-129), and whether a redirected
  Read satisfies read-before-edit is untested.

Channels per transport: CLI argv (`--disallowedTools`, existing); ACP Claude through
`_meta.claudeCode.options.disallowedTools` (present in adapter 0.107.3, **not verified on the pinned
0.75.0**); agy through `--settings` `permissions.deny` (unverified under `agy acp`); the permission relay
only for calls the agent asks about.

### 6.3 What a coding session is

What it touches: which sessions get the bundle, the deny set and the admission check. Example: a
`research` project's summary step, and a `software` project's planning step.

- **A. Project type** (`project_type.coding`), as ANA-35 concluded. Simple, one switch per type and the
  per-project off switch ANA-40 already gives.
- **B. Phase or step kind** (implement, review). Needs a phase taxonomy htui does not have; a planning
  step in a software project reads code too.
- **C. Type and phase**. Extra configuration for little gain; a persona can already narrow further.

### 6.4 Detection and installation

What it touches: the box probe spec, the installer, and the toolbox catalogue. Example: Gortex
missing on a Windows box with scoop; Serena missing on a Linux box with mise and no uv.

- Detection: **A.** `kind: path` entries in the probe seed (`gortex`, `serena`, `uv`, `graphify`,
  `headroom`, `pipx`, `mise`, `brew`, `scoop`), data only, presence and version. **B.** plus a
  readiness probe kind (a command with a deadline and an expected exit code or output, or an MCP
  `initialize` plus `tools/list`), which the probe lacks (`spec.rs:369-375`).
- Installation: **A.** generalise the agent installer: catalogue rows declare sources per manager,
  ordered by the box's own managers, then the direct source; **B.** tell the user the command only;
  **C.** run the vendor's own installer script.

### 6.5 Per-box cost and freshness

What it touches: box resources, run start latency and what the agent sees in a step worktree.
Measured on htui in this sandbox (12 CPUs, Gortex on 4 threads):

| | Gortex | Serena | Graphify (`--code-only`) |
|---|---|---|---|
| First build | queryable 59 s, complete 160 s (`daemon: warmup summary`) | rust-analyzer start 5.4-50.6 s per session (`~/.serena/logs`) | 18.5-28.4 s |
| Disk | 1.22 GB store for 33 MB of source (about 37×) | 103 MB of language servers; `.serena/cache` | 138-147 MB |
| Memory | 1.44-1.58 GB RSS steady, 3.5 GiB peak (`/proc/36/status` VmHWM), 35-51 MB per session proxy | not measured | n/a (CLI) |
| Freshness | fsnotify watch, 150 ms debounce; HEAD vs indexed shown by `gortex repos` | file-change polling | manual `update` (15.2 s after a one-line edit), watcher or git hooks |
| Worktrees | linked worktree served as an overlay of the tracked primary (MCP server instructions); overlay cost unmeasured; an htui `copy`-mode tree carries its own `.git` (`crates/htui-orch/src/isolate/copy.rs`), so it is a separate repo with no overlay | one project per process | one graph per folder |

Headroom's `mcp serve` used 190 MB RSS per session. Upstream Gortex figures (README, fetched): 10.7k
files about 1 min and 580 MB peak heap; 70k files about 3 min and 5.07 GB.

Options: **A.** the machine daemon indexes the box's primary checkout; step worktrees ride as
overlays; **B.** an index per run; **C.** an index per worktree. B and C multiply a 1 GB store. Under
A a `copy`-mode step (the mode for a repo `git worktree` cannot serve: submodules, LFS) gets no
overlay; serving it needs C for that step, about 1 GB and 1-3 minutes each.

### 6.6 The excerpt-provider half

What it touches: the `providers` vector in `excerpt_pass`. Example: the item "add a code-context
excerpt provider to the initial agent prompt".

- **A. One Rust provider per tool.** Vendor names in `src/`, against the extensibility test.
- **B. A generic command-backed provider declared as data**: argv with placeholders (`{task}`,
  `{repo_path}`, `{n}`), a JSON pointer map to `path`, `start_line`, optional `end_line` and weight, and a
  deadline. Gortex's `gortex context -t <task> -n N -f json` returns `relevant_symbols[]{file_path,
  start_line, ...}` and a `retrieval_note.verdict` in 0.21 s (`time`). The declared shape also needs
  a confidence pointer and its "low" value (`/retrieval_note/verdict`, `"low"`), a path-prefix strip
  (Gortex returns repo-qualified `htui/crates/...` paths) and one call per `ExcerptRequest.roots`
  entry. The request carries `item_body`, not a title, so `{task}` is the body, bounded for argv
  (Windows' 32 KiB command line, `R-NF-1`) or passed on stdin.
- **C. An MCP-client provider** speaking to the session's server. Needs async MCP inside a sync trait,
  and Serena's 5-50 s warm-up defeats any prompt-time deadline.

Quality warning: on the vague example task Gortex's own `retrieval_note.verdict` was `"low"` and the
pack was mostly test helpers. Graphify's query took 1.7 s, past the deadline.

### 6.7 When the reader is missing or not ready

What it touches: run admission and the "mandatory" guarantee. Example: an auto-mode backlog on a
new docker target where Gortex is installed but still indexing.

- **Refuse** (the `required_tags` pattern): the run fails and the item blocks. Strong, but a warm-up
  of a minute or two would fail runs.
- **Fail open** (the Qdrant pattern): withhold the tools and deny nothing, say so once, run. Silently
  turns "mandatory" into "when convenient".
- **Ask**: wait for readiness up to a deadline, then park the step as waiting on the person with a
  card: install (the planned route), run this step without (recorded on the step), or switch the
  part off for the project.

## 7. Verdict

**7.1 Gortex is the reader and the default (6.1 B).** ANA-40 §4.2's shape holds unchanged: each
tool (gortex, serena, graphify, headroom) is one **bundle entry** in the `tools` group, and its parts
are its component rows (Gortex: an MCP server, the daemon, later a hook). This analysis adds two
**attributes of the entry**, not of a part: a **role** — `reader` (serves source search and read;
Gortex, and Serena as an alternative), `excerpt` (proposes candidates; Gortex, later Graphify),
`architecture` (Graphify), `compressor` (Headroom) — and whether the entry is the mandatory reader.
"Mandatory" means **one ready reader per coding session**; Gortex is that reader by default. Serena
and Graphify are optional entries, **off by default**, which amends ANA-40's "default-on" for those
two (§8 Q2). Headroom leaves the mandatory set and stays an optional MCP-only entry; its proxy route
is not offered (auth path, base-URL change, telemetry on by default).

Gortex's MCP part binds as an MOD-127 `McpServer` row, **read-only**:
`gortex mcp --tools readonly,-ask` (`gortex mcp --help`: presets `core` (default) | `full` |
`readonly` | `edit` | `nav`, with `,+tool`/`,-tool` deltas, `--tools-mode hide` removing hidden tools
from `tools/list` and blocking their calls). The default `core` preset carries `batch_edit`,
`edit_file` and `edit_symbol` (`gortex tools list`), and the facade surface carries `edit`,
`refactor`, `remember`, `pr` and `publish_review`. On Claude ACP every MCP tool reaches htui as kind
`other` (claude-agent-acp `GenericReporter`), and `claude::tool_names` inverts `deny_kinds` to
Claude's own names only, so a persona's `deny-kinds: edit` (the seeded reviewer) never reaches a
Gortex edit tool. Two rules close that, as catalogue data per entry (an `edit_tools` list beside
`tools`): when the step's `deny_kinds` holds `edit`, htui adds the entry's edit tools to
`McpServer.deny`; and `pr`, `publish_review`, `remember`, `recall` and any memory tool are always
denied (a second memory store in `~/.gortex` would sit outside `R-ENT-13`, and forge posting is not
the reader's job). Whether `ask` calls an LLM (`R-ID-6`) is a MOD-181 (P5) check; it stays removed until then.

The server name `gortex` pins the **prefix** only (`mcp__gortex__*`). It does not pin tool
names: §4.3's drift was a rename (`read_file` to `read`), and the preset decides which names exist
(`readonly` publishes `batch_symbols`, `find_files`, ...; the facade publishes `read`, `search`).
Tool names are pinned by a minimum and maximum Gortex version per catalogue row plus the preset, and
the readiness probe (7.4) checks `tools/list` against the names the row expects; a mismatch is "not
ready", not a silent deny of nothing. `McpServer.allow` pre-approves the row's read tools (the
navigation, search, source and relations tools of the pinned preset), so the agent is never asked
about a read.

**7.2 Search is removed, Read is kept and steered (6.2 B).** In a coding session htui adds
`deny_kinds: [search]` beside the persona's, plus a **context deny set** taken from the agent row:

- `settings.tool_names`: the kind-to-name table as row data (today's `claude::tool_names` becomes the
  seed value), so a new row (Codex, Gemini) brings its own names;
- `settings.search_commands`: the recursive content-search forms only — `rg`, `ag`, `ack`,
  `git grep`, and `grep`/`egrep`/`fgrep` with a recursive flag in the forms the seed can list
  (`-r`, `-R`, `-rn`, `-nr`, `-Rn`, `-nR`, `-rni`, `-n -r`, `--recursive`), plus `xargs grep` —
  rendered as `Bash(<p>:*)` on the CLI, as the same names in
  `_meta.claudeCode.options.disallowedTools` on Claude ACP, and as `execute` + `command_prefix`
  reject rules on the relay for agents that ask. `find` and `fd` are **kept**: they find files by
  name, including the logs, `target/` outputs and docs the reader does not index. Command-text rules
  cannot be scoped by path and match words in order, so the list cannot be complete (`grep -inr`,
  `grep -e x -r`, `bash -c`); the row's level reads **rule-backed, partial**;
- `settings.extra_deny`: `Agent(Explore)` for Claude, whose built-in Explore subagent is a read-only
  searcher (sub-agents doc, fetched).

The search deny is applied **only when the reader indexes the repo's languages** (the catalogue row
lists the languages it serves; a repo is matched by its languages as the box probe or the repo's own
index config reports them) and only while the project's **search deny** switch is on (default on).
Because the deny cannot be path-scoped, it still refuses `rg TODO docs/` in an indexed repo; the
prompt names the routes left: `grep -n <pattern> <files or glob>` (non-recursive) and Read for
non-indexed files, `find`/`fd` to locate them. A project whose work is mostly in non-indexed files
switches the deny off (§8 Q4).

`Read` stays, because removing it breaks Edit (§4.2) and because a kept Read is what saves a session
when the reader dies mid-run. htui's prompt section (MOD-151) names the reader's tools as the way to
find and read this repository's source and keeps plain Read for non-indexed files (docs, logs). A
denied command reaches the agent with Claude's own generic refusal: `--disallowedTools` and
`permissions.deny` carry no custom reason (only a PreToolUse hook's `permissionDecisionReason` does,
and hooks are off under isolation), so the route to the reader comes from the prompt section, and a
per-denial message waits for MOD-129's htui-owned hook. Each
row shows its enforcement level in Settings: **removed** (argv or session options),
**rule-backed** (command-text rules, advisory by every vendor's own account), or **steered only**.
Read redirection (6.2 D) and Read removal (6.2 C) wait for the MOD-181 (P5) spike and MOD-129's htui-owned
hooks; neither is in phase 1.

**7.3 A coding session is keyed on the project type (6.3 A).** A session is a coding session when its
project's type has `coding:true`, the reader entry is not switched off for the project, and the
session has at least one repo root whose languages the reader indexes. A repo-less session (MOD-145)
or one whose repos are all in languages the reader does not serve (a docs-only repo) is **not** a
coding session: it gets no reader binding, no deny set and no admission check.
The flag is **resolved once and frozen in the run snapshot** beside `GraphSnapshot.toolbox`, so
editing a type mid-run changes nothing. Phases and kinds do not enter; a `no_tools` session gets
nothing. Chat sessions follow once MOD-127's D11 gap closes.

**7.4 Detection and install as catalogue data (6.4 A + B, install A).**

- Probe seed gains `kind: path` entries for the four tools and the managers (`mise`, `brew`, `scoop`,
  `uv`, `pipx`); MOD-108 (1) already owns the managers.
- A **readiness probe** kind: a declared command with a deadline and an expected outcome, run at
  admission rather than at box probe. For Gortex, a status command; `--loading-wait` defaults to 0 off
  a TTY and exits 75 while a repo is loading (global flags), which is the "warming" signal. Probes
  must never auto-start a daemon (`run_bounded`'s caveat); whether `gortex status` starts one is
  unverified. The readiness states are **not installed**, **not running** (installed, daemon down:
  the state after every reboot or sandbox restart), **warming** and **ready**, plus **wrong
  surface** when `tools/list` lacks the names the row expects (7.1).
- **Daemon lifecycle.** htui owns starting the daemon only on a person's say-so: the "not running"
  card offers **start the daemon** (`gortex daemon start --detach`, a permission card, remembered per
  box) beside install, run without and off. The agent's own `gortex mcp` spawn may also start one
  (the sweep saw it may auto-start); that is accepted under `R-NF-2`, which exempts these daemons in
  coding sessions, and is recorded on the step. htui never installs a system service unasked.
- **Update** (`R-AGT-10`'s "updates ... shows the installed version beside the latest"): each source
  declares an update route — `gortex upgrade` ("using the method it was installed with",
  `gortex --help`), `brew upgrade --cask`, `scoop update`, `uv tool upgrade`, the mise pin — and a
  latest-version read (GitHub releases API for Gortex, PyPI JSON for the Python tools). MOD-128's
  probe status shows installed beside latest.
- Install: catalogue rows declare sources per manager. Gortex: brew cask, scoop bucket, the signed
  archive verified against `checksums.txt` (digest from the release) and mise `github:` once verified.
  Serena, Graphify, Headroom: `uv tool install <pkg>==<pin>` or mise `pipx:`, with the PyPI sha256
  named; **never npm** for Graphify or Headroom. Graphify releases too often to pin a digest; pin a
  minimum version and say "no pinned digest" before the download.
- The installer leaves `&Agent` behind: a job names a catalogue part, re-probes with the box probe
  (not ACP `initialize`), and reuses the digest check, licence line, consent manifest and staging.
  Serena's licence line reads GPL-3.0-or-later.
- htui never runs `gortex install`/`init`, `graphify claude install`/`hook install`, `serena setup`,
  or `headroom wrap`/`init`/`install`. Per-tool hygiene is part of the row: Graphify with
  `--code-only --no-label GRAPHIFY_BACKEND=none --out <htui cache>`; Serena with `SERENA_HOME` under
  htui's data dir, dashboard off, `CHAR_COUNT` token estimator; Headroom with `HEADROOM_OFFLINE=1`,
  `DO_NOT_TRACK=1`, `HEADROOM_UPDATE_CHECK=off`, workspace dir outside the repo.

**7.5 One index per box, worktrees as overlays (6.5 A).** The box's Gortex daemon indexes each repo's
`repo_box_path`; `gortex track <path>` writes the user's `~/.gortex/config.yaml`, not the repo, so it
is allowed under `R-ID-4` but is shown once as a permission card per repo and box. Step trees in
`worktree` mode are linked worktrees, served as overlays when the session's working directory is the
worktree. That is only as good as the `gortex mcp` process's cwd: it inherits the agent's, and
`McpServer` has no `cwd` field (`model/mcp.rs:51`), so the binding must pin it — a `cwd` field set
to the step tree, or the worktree view passed in the server's args — and MOD-181 (P5) probes the overlay on an
htui `worktree add --lock` tree. Step trees in `copy` mode (submodules, LFS) carry their own `.git`
and get no overlay; they run **without a reader, recorded on the step** (the reader is listed as
"not served: copy mode", with no park), unless the project opts into an index per copy at about 1 GB
and 1-3 minutes each. htui never writes `.gortex.yaml`; a repo may carry its own. On a driven target (ANA-42) the agent and its stdio
MCP server run on the target, so the tool is probed, installed and indexed **there**, inside
`prepare · <target>`; a fresh clone pays the first build (about 1-3 minutes for htui's size). The
first build is shown in the box's probe status (MOD-128), never hidden in a step's run time.

**7.6 Excerpts through a command-backed provider (6.6 B).** A catalogue entry may declare an
`excerpt` command (6.6 B's shape); `excerpt_pass` builds its `providers` from the run's frozen
toolbox's ready excerpt entries, after `BuiltinRanker`. Gortex's `context -f json` is the first.
`select` clamps every provider weight to at most tier 1 today (`MAX_PROVIDER_WEIGHT =
TIER1_TOUCHED`, `excerpt.rs:374`); MOD-180 (P4) adds a new rule that the command provider's ceiling sits
**below** tier 1 (for example 90), halved when the tool's own confidence field says low; candidates
outside htui's listing are refused as today. The call runs with a non-TTY fail-fast and the 1,500 ms
deadline. Provider candidates fall under the same `excerpt_*` caps and `Trimmer::trim_excerpts`
(`R-PRM-3`), which drops the worst-ranked file first, so with the lower ceiling they go before tier-1
files; the provider set and version are recorded in `ExcerptAudit.provider_set`.

Where it runs: prompt assembly runs on the executor box (ANA-42 keeps the engine there), and
`gortex context` needs a local daemon tracking that checkout. So the provider runs **on the local box
only**; on a docker or ssh target it is skipped and recorded (`provider_set` names it
`gortex:skipped-remote`) until a later item routes it through the `TargetTransport`. The Backlog
preview shares `step_pass` but has no run, hence no frozen toolbox (`excerpt.rs` module doc): it
builds providers from the **resolved** toolbox, so preview and run match whenever the toolbox has
not changed in between. Graphify may be added later through the same shape; Serena and Headroom are
not providers, so a project whose reader is Serena has `BuiltinRanker` only.

**7.7 Missing means ask, never silent (6.7 Ask).** At admission of a coding session htui checks the
reader on the target box: installed (`box_tool`) and ready (readiness probe). "Ready" means the
reader **answers queries** (index built; LSP enrichment may still be running). Not installed: park
the step with the three-way card. Not running: park with the "start the daemon" card (7.4).
Warming: wait up to `context_tool_ready_deadline` (default 120 s: the measured 59 s to queryable,
doubled for slower boxes; one box, 12 CPUs, Gortex on 4 threads; the 160 s figure is enrichment
finishing), then the same card. "Run without" drops the deny set and the
reader's tools for that step, says so in the prompt, and records it on the step; it never becomes a
standing default unless the person switches the part off. A reader that fails mid-session cannot be
fixed without a relaunch: the step records "reader lost" and continues with Read, which is why Read
is kept. Unattended runs park the same way and raise the waiting-on-you count.

**7.8 `R-ID-5` and server instructions.** Gortex's MCP server sends its own `instructions` (this
session received them). htui does not proxy MCP servers, so it cannot strip them. Treat a bound
server's instructions and tool descriptions as **part of the tool**, like any MCP tool description,
not as a prompt htui failed to own; htui's prompt remains the authority, and Settings shows which
bound servers send instructions. The Gortex instruction profiles, CLAUDE.md blocks and skills are
never installed.

**7.9 Phasing.**

1. **Phase 1 — Gortex reader:** coding-ness frozen per run; Gortex catalogue part bound as an MCP
   server; probe entries and readiness probe; admission card; search removal on `claude-cli`; prompt
   section; install by brew, scoop and signed archive (MOD-177, MOD-178, MOD-179, MOD-128, MOD-151). Until MOD-148
   every project is `software`, so phase 1 would make park-and-ask apply to every run in a Rust
   repo on a box without a ready Gortex, unattended backlogs included. 7.3's repo and language
   condition keeps docs-only and repo-less runs out; for the rest, phase 1 ships with the
   per-project reader switch on the admission card itself (Q11).
2. **Phase 2 — ACP and excerpts:** search removal through the Claude adapter's session options after
   the MOD-181 (P5) spike; the command-backed excerpt provider (MOD-180 (P4)).
3. **Phase 3 — optional parts:** Serena (with an htui-owned context YAML), Graphify, Headroom MCP;
   mise and uv routes; Read redirection only if MOD-181 (P5) and MOD-129 show it is safe.

**7.10 Requirement text changes proposed** (edited only by maintainer decision):

- `R-LATER-7`: "In coding sessions — sessions of a project whose type is a coding type, over repos
  the reader indexes — a code-context **reader** (default Gortex; Serena may serve instead) is
  mandatory: the agent's plain search tools are removed or denied there and its plain reads are
  steered to the reader; a reader with an excerpt route (Gortex) also serves as an excerpt provider
  for R-PRM-1. Serena and Graphify are optional parts; Headroom is
  an optional context-compression part, not a reader. When the reader is missing or not ready, `htui`
  installs it (R-AGT-10's routes) or tells the user how, and the step waits for the person; it never
  runs without one unless the person says so for that step or project."
- `R-NF-2`: after "except the code-context tools in coding sessions" add "(their daemons may outlive
  a session; `htui` never installs one as a system service unasked)".
- `R-AGT-10`: "installs, detects and updates agents **and the Toolbox's code-context tools**".

## 8. Maintainer decisions requested

1. **Gortex as the mandatory reader and default (7.1).** It touches every coding run: one signed
   binary per box, about 1.2 GB of index for an htui-sized repo. Example: a fresh box gets Gortex
   only. **Recommended: accept**; Serena as an alternative reader per project only in phase 3 (it
   needs an htui-owned context YAML), and such projects get no external excerpt provider.
2. **Serena and Graphify off by default (7.1)**, amending ANA-40's "default-on for coding
   projects" for those parts. Example: a new software project shows them unticked. **Recommended:
   accept**: Serena costs a language server and cargo checks per session and is GPL; Graphify serves
   no source.
3. **Headroom out of the mandatory set, MCP route only (7.1).** Example: Headroom never sits between
   Claude and Anthropic. **Recommended: accept**; revisit the proxy route only as its own item.
4. **Keep Read, remove search (7.2).** Example: Claude may still `Read crates/x.rs` and `find target
   -name '*.log'`, but `grep -rn foo crates/` and `rg TODO docs/` are refused with Claude's generic
   refusal; htui's prompt section (MOD-151) names `mcp__gortex__search` as the route. The deny cannot
   be path-scoped, so it also refuses recursive searches over docs, which `grep -n <pattern> <glob>`
   and Read still reach. **Recommended: accept**, with the per-project "search deny" switch
   (default on) and the deny applied only where the reader indexes the repo's languages; Read
   removal only after MOD-181 (P5).
5. **Coding session = project type, frozen per run (7.3).** **Recommended: accept** (ANA-35's answer).
6. **Missing, stopped or warming reader parks and asks (7.7)**, rather than refuse or fail open.
   Example: an auto backlog on a new target waits on the person after 120 s of indexing. **Recommended: accept**;
   the alternative is a per-project "on missing" setting (ask | run without | refuse) defaulting to
   ask, which costs one more setting.
7. **Bound servers' own instructions count as tool documentation under `R-ID-5` (7.8).**
   **Recommended: accept**; the alternative is an MCP proxy htui does not have.
8. **`gortex track` on a box is a permission card (7.5).** It edits the user's own Gortex config.
   **Recommended: accept**, once per repo and box.
9. **Requirement text (7.10)** for `R-LATER-7`, `R-NF-2` and `R-AGT-10`. **Recommended: accept as
   written**, or reword.
10. **The tool installer as a new item (P3) or folded into MOD-105.** **Recommended: new item**:
    MOD-105 is about the claude rows; MOD-179 (P3) shares its tool-manager routes and should land first.
11. **Phase 1 before MOD-148 (7.9).** Every project is `software` until the type picker lands, so
    every Rust-repo run on a box without a ready Gortex would park. Example: an unattended backlog on
    a fresh Windows box waits on the person. **Recommended: ship phase 1 without waiting**, with the
    "switch off for this project" choice on the admission card and 7.3's repo and language
    condition; the alternative is to hold phase 1 until MOD-148.
12. **Gortex bound read-only (7.1).** `--tools readonly,-ask`, edit tools denied when the step denies
    edits, memory and forge tools always denied. Example: the reviewer persona cannot call
    `mcp__gortex__edit`. **Recommended: accept**; `ask` returns only if MOD-181 (P5) shows it calls no LLM.

### Answers (2026-11-17)

The maintainer accepted all twelve as recommended:

1. **Accepted:** Gortex is the mandatory reader and the default; Serena may serve as an alternative reader
   per project only in phase 3, and such projects get no external excerpt provider.
2. **Accepted:** Serena and Graphify are optional and off by default, amending ANA-40's "default-on for
   coding projects" for those parts (MOD-128).
3. **Accepted:** Headroom leaves the mandatory set; MCP route only, never as a proxy.
4. **Accepted:** Read is kept, search is removed and recursive search forms denied, behind a per-project
   "search deny" switch (default on), applied only where the reader indexes the repo's languages; Read
   removal or redirection only after MOD-181 (P5) and MOD-129.
5. **Accepted:** a coding session is keyed on the project type (with 7.3's reader and language
   conditions), frozen per run.
6. **Accepted:** a missing, stopped or warming reader parks and asks; no per-project "on missing"
   setting.
7. **Accepted:** a bound server's own instructions count as tool documentation under `R-ID-5`.
8. **Accepted:** `gortex track` is a permission card, once per repo and box.
9. **Accepted:** the 7.10 wording for `R-LATER-7`, `R-NF-2` and `R-AGT-10`, applied to
   `docs/REQUIREMENTS.md` at close-out.
10. **Accepted:** the tool installer is its own item, MOD-179 (P3), landing before MOD-105.
11. **Accepted:** phase 1 ships without waiting for MOD-148, with "switch off for this project" on the
    admission card.
12. **Accepted:** Gortex is bound read-only (`--tools readonly,-ask`); its edit tools are denied when the
    step denies edits, its memory and forge tools always.

## 9. Risks and unknowns

- **Claude ACP deny channel**: `disallowedTools` in `_meta.claudeCode.options` is read from adapter
  0.107.3's source; the seed pins 0.75.0. Unverified on the pin, and unprobed live (P5).
- **Read-before-edit under a redirect** is untested; so is whether `--disallowedTools` reaches tools
  inside built-in subagents (only rule inheritance is documented).
- **Plugins and user MCP servers under isolation**: whether `--setting-sources ""` without
  `--strict-mcp-config` still loads a user's own Gortex server beside htui's binding (a duplicate
  `gortex` server) is unverified (`cli/mod.rs` comment on MOD-91/MOD-96). A row that opts out of
  isolation (`user_extensions`) certainly loads the user's own hooks and MCP servers, so on a box
  like this one the user's `gortex hook` and Gortex server stack with htui's read-only binding:
  two `gortex` servers, one of them with edit tools, and a hook that denies on its own terms.
- **The reader's view**: the `gortex mcp` process must serve the step tree, not the primary
  checkout; it inherits the agent's cwd today and nothing in `McpServer` pins it (7.5).
- **Copy-mode steps** run without a reader under 7.5, so "mandatory" has a recorded hole there.
- **Daemon lifecycle**: after a reboot or sandbox restart the daemon is down; who starts it (the
  card, or the agent's `gortex mcp` spawn) decides whether the first run of the day parks (7.4).
- **Phase-1 regression**: until MOD-148 every project is `software`, so park-and-ask reaches every
  Rust-repo run on a box without a ready Gortex, Windows before 1803 included (7.9, Q11).
- **Overlay cost and incremental re-index latency** were not measured; nor whether an untracked repo
  is served at all when `gortex mcp` starts in its worktree.
- **Advisory denial**: every vendor documents bypasses (`/usr/bin/grep`, `bash -c`, `python -c`);
  §4.3 shows agents retry around a block. The guarantee is presence plus prompt, not the deny list.
- **Over-broad denial blinds**: the dev hook's pattern heuristic blocked log greps and plain `echo`;
  the deny set must stay to recursive search forms and match what the index serves.
- **Windows**: Gortex ships amd64 only (ARM by emulation); its daemon needs Win10 1803+ for AF_UNIX
  sockets; service management is documented for systemd and launchd only; winget has no Gortex
  package found. No Windows host run was made (`R-NF-1`).
- **Upstream drift**: Gortex tool surfaces have already been renamed once; Graphify ships most days;
  Serena relicensed to GPL in a minor-looking release.
- **Sandbox cost**: the hr sandbox re-indexes from scratch on every start (about 160 s, 1.3 GB) unless
  `~/.gortex` persists; MOD-132 targets will pay the same per prepared clone.
- **htui's own `.serena/project.yml`** is tracked and overrides any configured Serena folder; if
  Serena is enabled for htui itself, that file needs a decision.
- **Excerpt quality**: Gortex's `context` ranking is lexical on vague tasks; the provider may add noise
  until weights are tuned (ANA-25's learned weights are the place).

## 10. Spawned items (filed 2026-11-17)

- **MOD-177** (P1) - **Coding sessions: frozen coding-ness and reader admission.** Resolve `project_type.coding`
  and the bundle's reader part at run start into the snapshot; at session admission run the reader's
  readiness probe on the target box (not installed, not running, warming, wrong surface, ready); the
  park-and-ask card (install, start the daemon, run without, switch off) with a ready deadline
  setting; the reader's cwd or view pinned to the step tree; record "run without", "not served: copy
  mode" and "reader lost" on the step. `R-LATER-7`, `R-NF-2`. Blocked on MOD-128.
- **MOD-178** (P2) - **Agent-row tool dialect and context deny set.** Move `claude::tool_names` into row data
  (`tool_names`, `search_commands`, `extra_deny`), seeded for `claude-cli`, `claude` and `agy`; apply
  in coding sessions on the CLI argv, on Claude ACP's session options, and as relay rules; the
  per-project "search deny" switch; the reader entry's `edit_tools` added to `McpServer.deny` when
  the step denies edits, memory and forge tools always; show each row's enforcement level in
  Settings. `R-AGT-5`, `R-MCP-4`, `R-LATER-7`, `R-ENT-13`. ACP half blocked on MOD-181 (P5).
- **MOD-179** (P3) - **Installer for Toolbox tools through box tool managers.** Decouple `install::plan`/`run` from
  `&Agent`; new `InstallSource` values for brew (cask), scoop (bucket), mise (`github:`, `pipx:`), uv
  tool and a signed archive with a checksum file; an update route per source (`gortex upgrade`,
  `brew upgrade --cask`, `scoop update`, `uv tool upgrade`, the mise pin) and a latest-version read
  (GitHub releases API, PyPI JSON); re-probe with the box probe; licence and consent manifest reused.
  MOD-105 reuses its manager routes for agents. `R-AGT-10`, `R-AGT-11`.
- **MOD-180** (P4) - **Command-backed excerpt provider.** A generic `ExcerptProvider` that runs a part's declared
  excerpt command with placeholders and maps its JSON to candidates (confidence pointer, prefix
  strip, one call per root, body on stdin or bounded); a ceiling below tier 1; local box only, skipped
  and recorded on a remote target; `excerpt_pass` takes providers from the frozen toolbox, the
  preview from the resolved one; Gortex `context` seeded. `R-PRM-1`, `R-PRM-3`, `R-ID-6`.
- **MOD-181** (P5) - **Spike: Claude deny channels and read-before-edit.** Probe on the pinned and latest adapter:
  `disallowedTools` in `_meta.claudeCode.options`; `Agent(Explore)` and subagent inheritance; Edit
  after a denied or redirected Read on Opus and Sonnet; agy `--settings` `permissions.deny` under
  `agy acp`; whether a user's own MCP servers load under isolation; whether Gortex's `ask` calls an
  LLM (`R-ID-6`); the Gortex overlay served for an htui `worktree add --lock` tree when `gortex mcp`
  starts there. Scratch `CLAUDE_CONFIG_DIR` only.

Existing items gain input instead of new items:

- **MOD-128** (bundles): the four catalogue entries with roles and parts (7.1), defaults (Q2, Q3),
  per-tool hygiene (7.4), the readiness probe kind, probe seed entries, and an installed-vs-latest
  column in the probe status; MOD-177 (P1) and MOD-180 (P4) build on it. HANDOFF's MOD-128 line reads "parts" as the
  four tools; at filing it is reworded to ANA-40 §4.2's shape (7.1).
- **MOD-127** (bindings): M2's server kind carries Gortex's row; M3's command kind is where an excerpt
  command is declared; D11 (chat gets no servers) bounds 7.3.
- **MOD-129** (hooks, mods): an htui-owned PreToolUse hook (`gortex hook --agent <x>` speaks Claude,
  Codex, Gemini and Antigravity) for Read redirection, phase 3.
- **MOD-151** (tool guidance): the prompt section naming the reader's tools, the "plain Read for
  non-indexed files" sentence, and the "run without" notice.
- **MOD-108** (wider probe): the manager entries; **MOD-105**: reuses MOD-179 (P3)'s routes;
  **MOD-132**/**MOD-131**: `prepare · <target>` probes, installs and indexes the reader there (7.5).
- **ANA-3**: at close-out, mark it superseded by this analysis (§2.6).

## 11. Sources

- Requirements: `docs/REQUIREMENTS.md` R-ID-4/5/6 (:145-160), R-AGT-5 (:458), R-AGT-10 (:482-494),
  R-PRM-1/3 (:611-628), R-MCP-4 (:700-702), R-LATER-7 (:883-886), R-NF-1/2 (:900-917).
- Docs: `docs/ANA-3.md`; ANA-35 §7; `docs/ANA-36.md:73-76, 263, 600-601`; `docs/ANA-40.md:56-62,
  116-126, 222-243`; `docs/ANA-42.md` §7.2, §7.6; `HANDOFF.md:195-207`, MOD-105 (:746-760), MOD-108
  (:784-791), MOD-151 (:517), MOD-127/128/129 recaps.
- Code (under `crates/`): `htui-agent/src/{driver.rs:225-246, cli/mod.rs:160,269,352,431,
  cli/claude.rs:523-536, acp/mod.rs:1130, permission.rs, persona.rs, launch.rs:167, install/,
  box_probe/spec.rs:369-375, probe.rs, excerpt.rs:788,979-984}`; `htui-core/src/{prompt/excerpt.rs:
  374,553-564, prompt/settings.rs:47, model/hierarchy.rs:107, seed.rs:480, model/kind.rs:94,
  model/mcp.rs:51}`, `htui-core/seeds/agent_*.json`; `htui-orch/src/{tools.rs:236, engine.rs}`.
- Commands, hr sandbox, 2026-11-17: `gortex version|daemon status|repos|context|explore|hook|install
  --print-config`; `/proc/36/status`, `ps`, `du`; `graphify extract --code-only|update|query`;
  `headroom --help` and an MCP probe; `mise ls-remote pipx:…`; `curl` of PyPI and npm JSON;
  `/tmp/ana39/{agg,probe,series_day}.py` over `~/.claude/projects/*/*.jsonl`.
- Local files: `~/.claude/settings.json`, `~/.claude/mods/gortex-enforce/hooks/register.ts`,
  `~/.gortex/config.yaml`, `.gortex.yaml`, `~/.serena/{serena_config.yml,logs/}`,
  `.serena/project.yml`, the memory notes cited in §4.3.
- Web, fetched: github.com/zzet/gortex (README, installation, agents, API), its tap cask and scoop
  bucket; github.com/oraios/serena (CHANGELOG, pyproject, `rust_analyzer.py`, contexts) and
  oraios.github.io/serena; PyPI JSON for serena-agent, graphifyy, headroom-ai; npm registry for
  gortex, graphifyy, headroom-ai; Graphify-Labs/graphify and headroomlabs-ai/headroom docs;
  code.claude.com/docs/en/{tools-reference, permissions, hooks, sub-agents};
  agentclientprotocol.com tool-calls; geminicli.com reference; Codex config-reference and hooks;
  antigravity.google settings and permissions; npm tarball `claude-agent-acp` 0.107.3.
- Recalled or unverified: mise `github:zzet/gortex`; winget absence; the older `mcp__acp__Read`
  adapter design.
