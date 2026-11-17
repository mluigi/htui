# ANA-39 - Mandatory context tools for coding sessions (concluded, 2026-11-17)

Full analysis: `docs/ANA-39.md` (surface as read, the four tools, harness deny mechanisms, this dev setup's own
Gortex enforcement as evidence, options, verdict, risks). Origin: the 2026-10-15 requirements review, which
promoted `R-LATER-7` to must. Addresses `R-LATER-7`, `R-NF-2`, `R-AGT-10`, `R-PRM-1`; touches `R-ID-4/5/6`,
`R-MCP-4`, `R-AGT-5`, `R-NF-1`, `R-BOX-2`, `R-ORCH-15`, `R-PRM-3` and `R-ENT-13` at their seams. Supersedes
`docs/ANA-3.md` §2 and §4.

## Verdict

- **One mandatory reader.** Gortex is the code-context reader every coding session gets, and the default. Serena
  and Graphify are optional bundle entries, off by default; Headroom compresses LLM traffic, is not a reader, and
  stays optional on its MCP route only. Each tool is one `tools` bundle entry (ANA-40 §4.2) with a role
  (`reader`, `excerpt`, `architecture`, `compressor`).
- **Gortex is bound read-only** (`gortex mcp --tools readonly,-ask`): its edit tools join `McpServer.deny` when the
  step denies edits, and its memory and forge tools are always denied. Tool names are pinned by a version range
  plus the preset and checked against `tools/list`.
- **Search removed, Read kept.** In a coding session the agent loses its search kind and Explore subagent, and the
  recursive search commands (`rg`, `ag`, `ack`, `git grep`, recursive `grep`) are denied by command text, which
  cannot be path-scoped, so `find`/`fd` stay, a per-project "search deny" switch exists, and the deny applies only
  where the reader indexes the repo's languages. Read stays because denying it breaks Claude's Edit; htui's prompt
  section (MOD-151) steers reads to the reader. Tool names and deny lists move into agent-row data (`R-AGT-5`).
- **A coding session** is one whose project type has `coding`, whose reader is not switched off, and which has a
  repo in a language the reader indexes; frozen in the run snapshot.
- **Missing means ask.** At admission a not installed, not running, warming (120 s deadline) or wrong-surface
  reader parks the step with a card: install, start the daemon, run without, switch off for this project. Never a
  silent fallback; "run without", copy-mode steps and "reader lost" are recorded on the step.
- **Install and update as catalogue data** through brew, scoop, mise, uv and a signed archive with checksum; htui
  never runs the vendors' own setup commands.
- **Cost and freshness.** One Gortex index per box with step worktrees as overlays; measured on htui in the hr
  sandbox: queryable after 59 s, fully indexed after 160 s, about 1.2 GB on disk, 1.5 GB resident (3.5 GiB peak).
  On a driven target the reader is installed and indexed inside `prepare · <target>`.
- **Excerpts.** A generic command-backed `ExcerptProvider` declared as data, seeded with `gortex context`, ranked
  below tier 1, local box only.

## Maintainer decisions (2026-11-17)

All twelve §8 decisions accepted as recommended (`docs/ANA-39.md` §8, "Answers"): Gortex as the mandatory reader;
Serena and Graphify off by default (amends ANA-40's default-on, noted in `docs/decisions/ana/ana-40.md`); Headroom
MCP-only; keep Read and deny search behind a per-project switch; coding session keyed on project type; park and
ask with no "on missing" setting; bound servers' own instructions count as tool documentation under `R-ID-5`;
`gortex track` as a permission card per repo and box; the tool installer as its own item before MOD-105; phase 1
ships before MOD-148 with "switch off" on the card; Gortex bound read-only.

Requirements amended in place by that decision (`docs/REQUIREMENTS.md` header, 2026-11-17): `R-LATER-7` (one
mandatory reader; the step waits for the person when it is missing), `R-NF-2` (code-context daemons may outlive a
session, never a system service unasked), `R-AGT-10` (also installs the code-context tools).

## Spawned items

- **MOD-177** - Coding sessions: frozen coding-ness and reader admission. Blocked on MOD-128.
- **MOD-178** - Agent-row tool dialect and context deny set. Blocked on MOD-128; ACP half on MOD-181.
- **MOD-179** - Installer for Toolbox tools through box tool managers. Not blocked; lands before MOD-105.
- **MOD-180** - Command-backed excerpt provider. Blocked on MOD-128 and MOD-127's command kind.
- **MOD-181** - Spike: Claude deny channels and read-before-edit. Not blocked.

Existing items given input: MOD-128 (entries, roles, defaults, readiness probe; no longer blocked on ANA-39),
MOD-129 (htui-owned hook for Read redirection), MOD-151 (the reader prompt section), MOD-108 (`uv`, `pipx`),
MOD-105 (reuses MOD-179's routes), MOD-131 and MOD-132 (the reader on a driven target). ANA-3 is marked superseded.

## Not verified

`docs/ANA-39.md` §9: the Claude ACP deny channel on the pinned adapter, Read-before-Edit under a redirect, user MCP
servers under isolation, the overlay on an htui worktree, whether Gortex's `ask` calls an LLM (all MOD-181);
overlay and incremental re-index latency; any Windows run (`R-NF-1`).
