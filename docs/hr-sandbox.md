# Running `/handoff-run` in sandboxes (`scripts/hr`)

`scripts/hr` runs each `/handoff-run` lifecycle in its own set of containers, so three or four of
them can work at the same time without getting in each other's way or in your checkout's. Each run
gets:

- a fresh clone of this repo on branch `hr/<ITEM>`, taken from your local `main` (unpushed commits
  included);
- its own Postgres and Qdrant, on the same `localhost` ports as on the host;
- the full toolchain (Rust 1.98.1, `sqlx-cli`, `cargo-insta`, `cargo-nextest`, `psql`) plus your
  own Claude Code, Gortex, serena, headroom and graphify, with the same skills, plugins, hooks and
  MCP servers; and, if you have it, Google's `agy` (Antigravity CLI) as a second engine
  ([agy in a run](#agy-in-a-run));
- no git credentials. Work leaves a sandbox only when you collect it on the host.

The sandboxes keep runs apart from **accidents**. They are not a security boundary against a run
that turns hostile: read [Threat model](#threat-model) before you trust one with anything.

Linux only. The design, and why it is built this way, is in
[`.claude/plans/tool-7-hr-sandbox.plan.md`](../.claude/plans/tool-7-hr-sandbox.plan.md) (TOOL-7).

- [Requirements](#requirements)
- [Quick start](#quick-start)
- [Building the image](#building-the-image)
- [Docker through sudo](#docker-through-sudo)
- [Starting a run](#starting-a-run)
- [Working in a run](#working-in-a-run)
- [New item IDs across runs](#new-item-ids-across-runs)
- [Bringing work home](#bringing-work-home)
- [Listing, stopping and cleaning up](#listing-stopping-and-cleaning-up)
- [Where the data lives](#where-the-data-lives)
- [What is inside a sandbox, and what is not](#what-is-inside-a-sandbox-and-what-is-not)
- [Headroom in a run](#headroom-in-a-run)
- [Threat model](#threat-model)
- [Troubleshooting](#troubleshooting)
- [Tests](#tests)

## Requirements

- **Docker 26 or newer with Compose v2** (`docker compose version`), reachable by your user:
  either you are in the `docker` group, or you have `sudo` (Omarchy keeps the socket root-only).
  With `sudo`, `scripts/hr` still runs as you and uses `sudo` for the docker commands alone; see
  [Docker through sudo](#docker-through-sudo). Never run `sudo scripts/hr` itself.
- **`gum`** for the menus (`apt install gum`). Every verb also takes plain arguments, so scripts and
  non-interactive shells work without it.
- **The host tools under `~/.local`**, installed through mise as usual: `claude`, `gortex`,
  `graphify`, `headroom`, `uv`/`uvx`. Four directories are mounted read-only into every run —
  `~/.local/bin`, `~/.local/share/mise/installs`, `~/.local/share/uv/python` and
  `~/.local/share/uv/tools` — so a sandbox always uses exactly the versions you have on the host.
  The rest of `~/.local` is never mounted: it holds credentials. `up` looks for `claude` and `uv`
  under `~/.local/share/mise/installs/<tool>/latest` (set `HR_MISE_PATH` to override). It also needs
  those four directories, `~/.claude.json`, `~/.gortex/config.yaml` and
  `~/.local/share/gortex/instructions/`. The Gortex build in use (0.64.11) keeps its config, cache,
  store and memories in `~/.gortex`; only the instructions your global `CLAUDE.md` imports live
  under XDG data (`XDG_DATA_HOME` moves that host source; the sandbox mounts it at the default
  path). A host Gortex that has not run yet may have its config at `~/.config/gortex/config.yaml`
  (`XDG_CONFIG_HOME` honoured) instead: `up` takes that file when `~/.gortex/config.yaml` is
  missing, and `HR_GORTEX_CONFIG` names the file outright. The sandbox mounts the config at
  `~/.gortex/config.yaml` and nothing at `~/.config/gortex`: Gortex moves a config it finds there
  into `~/.gortex`, which fails across a mount and leaves its daemon without the repos.
- **A git identity** (`git config user.name` and `user.email`) in this repo: the run commits as
  you.
- **For `attach --agy` only:** `agy` installed through mise
  (`~/.local/share/mise/installs/agy/latest/agy`; `up` adds it to the run's `PATH` when it is
  there and never requires it), logged in on the host, and its config synced from `~/.claude` by
  `~/.gemini/claude-sync/sync.py` (see [agy in a run](#agy-in-a-run)). Without agy nothing
  changes: `up` still creates the empty `~/.gemini` mount points, and Claude runs never read them.
- **`bats`** (through mise) if you want to run the tests.
- **Disk.** A run's clone and `target/` take 10–40 GB. Runs live on `/media` by default; see
  [Where the data lives](#where-the-data-lives).

## Quick start

```
scripts/hr build              # once, and after a uid/gid or home change or a Dockerfile change
scripts/hr up MOD-65          # clone, start the containers
scripts/hr attach MOD-65      # claude inside the run; then /handoff-run MOD-65
                              # or: scripts/hr attach MOD-65 --agy   (agy as the engine)
# ... the run ends with: branch hr/MOD-65 ready — on host: scripts/hr collect MOD-65
scripts/hr collect MOD-65
git diff main...hr/MOD-65 -- .claude scripts docker    # what would run on the host
scripts/hr collect MOD-65 --merge                      # shows that diffstat and asks first
scripts/hr down MOD-65 --purge
```

Run `scripts/hr` on its own for a menu of the verbs. Exit codes: `0` ok, `1` refused (duplicate
run, item not open, dirty tree, rewritten history, not collected, conflict, vanished lease file, no
confirmation), `2` usage or a missing dependency (a malformed `ITEM` included, on every verb), `3`
Docker, git or file I/O failed, a run's registry entry is invalid, or a mount point in the shared
cargo volume was tampered with. `attach`, `collect` and
`down` take `ITEM` optionally: in a terminal they let you pick from the registered runs. Without a
terminal, a missing choice is a usage error and a confirmation (`down --purge`, `gc`) is refused
unless you pass `--yes`.

`scripts/hr` is a host tool. Inside a sandbox it refuses to run.

## Building the image

```
scripts/hr build
```

Builds `htui-hr-dev` for your user id, group id and home directory, and creates the shared
`htui-hr-cargo` volume. The image records those three values as labels; `scripts/hr up` refuses to
start a run when they no longer match you (`rebuild`). When the image is missing, `up` offers to
build it in a terminal and otherwise exits `2` naming `scripts/hr build`.

Rebuild whenever `docker/hr/Dockerfile` changes — for instance after the change that narrowed the
`~/.local` mounts to four directories: the image creates their mount points owned by you, and Docker
would otherwise create them owned by root. The Dockerfile pins Rust, `sqlx-cli` and `cargo-insta`
to match `rust-toolchain.toml` and `Cargo.lock`, so bump it together with them. It also pins
`cargo-nextest`, the gate's test runner (TOOL-17): an image built before that has none, and the
gate's `test` step fails in it until you run `scripts/hr build`. `down --purge` and `gc` need the
image too: they check a clone in a throwaway container of it.

## Docker through sudo

When the Docker socket refuses your user (`permission denied while trying to connect to the docker
API`, as on Omarchy) and `sudo` is installed, `scripts/hr` runs every docker command as
`sudo docker …` without being told. Nothing else changes: the script, the image's uid/gid/home, the
run directories, the clone and the registry all stay yours. That is why `sudo scripts/hr …` is
refused (`do not run scripts/hr under sudo`): it would build the image for root and leave root-owned
files in your run directories.

- **The password** is asked once, up front (`sudo -v`), and again, in the foreground, if it lapses
  before a spinner. Without a terminal (a script, a hook, a pipe) `scripts/hr` exits `2` and says
  so: run `sudo -v` in a terminal first and the command within sudo's timeout, or put yourself in the
  `docker` group.
- **The environment** sudo hands docker is the variables compose reads (the env contract in the
  header of `docker/hr/compose.hr.yaml`), the terminal type, and `ANTHROPIC_API_KEY`, `HR_MODELS` and
  `HR_GORTEX_WAIT` for `attach`; nothing else. `HOME` is not among them, so docker uses root's own
  config and puts nothing root-owned in your home. Your sudoers policy has to let you keep them (the
  usual `ALL` rule does); otherwise sudo says it is not allowed to set the environment variables.
- **`HR_DOCKER`** overrides the choice. `HR_DOCKER=docker` never uses sudo (and fails with docker's
  own error); `HR_DOCKER="sudo docker"` always does. It is split on blanks unless it names one
  executable. Set it the same way for every call.
- The recipes in this document that type `docker` by hand (`docker volume rm htui-hr-cargo`, the
  `docker run … rm -rf` of [Troubleshooting](#troubleshooting)) need `sudo` in front on such a host;
  the message `scripts/hr` prints already has it.

## Starting a run

```
scripts/hr up [ITEM] [--ssd] [--from REF] [--cpus N] [--headroom|--no-headroom] [--yes]
```

- Without `ITEM` you pick from the open items in `HANDOFF.md` on `REF`; items that already have a
  run are left out. An item that is not an open checklist line is refused, and so is a second run
  for the same item.
- `--from REF` branches from `REF` instead of `main`. The clone takes the **committed** `REF` only:
  if `.claude/`, `HANDOFF.md` or `DECISIONS.md` have uncommitted or untracked changes on the host
  (your `.claude/settings.local.json` excepted), `up` lists them. In a terminal it then asks whether
  to go on with the committed `REF`; `--yes` skips the question, and without a terminal it warns and
  continues. Commit first if the run needs them.
- `--ssd` puts the run on the SSD (`~/htui-hr`) instead of `/media`.
- `--cpus N` limits the run's `dev` container (default 4).
- `--headroom` routes the run's Claude through [headroom](https://github.com/headroomlabs-ai/headroom),
  the context-compressing proxy you installed on the host. Off by default; `--no-headroom` says so
  explicitly, and giving both is refused (`2`). See [Headroom in a run](#headroom-in-a-run).

What `up` copies in besides the clone: your untracked `.claude/settings.local.json` (it carries the
Gortex and headroom hooks), a private copy of `~/.claude.json`, and your global git ignore rules
(added to the clone's `.git/info/exclude`). The clone's `origin` is the host repo, mounted
read-only, and pushing is disabled.

`up` also adds the directories tools write untracked output into — `.serena/` (serena memories),
`.claude/skills/generated/`, `.kiro/` and `graphify-out/` — to the clone's `.git/info/exclude`, as
they are untracked on the host too. Files there never block `down --purge` or `gc`, and they are
deleted with the run: commit anything worth keeping.

Before the containers start, `up` (and `attach`, when it starts them) checks the shared
`htui-hr-cargo` volume: where compose mounts over `config`, `config.toml`, `credentials`,
`credentials.toml`, `bin`, `registry` or `registry/src`, the volume must hold nothing, or a file
(the first four) or a directory (the rest) — never a symlink. Anything else means a run replaced
it; `up` exits `3` naming it and the `docker run … rm` that removes it. It also creates, owned by
you, every mount point it needs inside `~/.claude` that is missing (see
[What is inside a sandbox](#what-is-inside-a-sandbox-and-what-is-not)); it never changes one that
exists.

`up` also turns ID leasing on (`scripts/hr-mint --init`, see
[New item IDs across runs](#new-item-ids-across-runs)). It refuses (`1`) when the lease file of
this state directory has vanished since, and with a non-default `HR_STATE` it warns, once per
`up`:
`HR_STATE is non-default: export HR_STATE=… in your shell profile, or host skill mints will not see
the leases`.

If `up` fails before the containers start (clone, copies), it removes the half-made run directory
itself; Ctrl-C or a `TERM` in that window does the same. Just fix the cause and run it again. Once
the run is registered — just before `docker compose up` — it stays registered: when the containers
fail to start, `up` says so, and you clean up with `scripts/hr down ITEM --purge --force` before
retrying.

## Working in a run

```
scripts/hr attach [ITEM] [--agy] [--shell] [--api-key]
```

Starts the run's containers if `dev` is not running (after `down`, or a reboot), re-creating the
shared `htui-hr-cargo` volume first if it was pruned and checking its mount points as `up` does,
then opens
`claude --dangerously-skip-permissions` in the clone, or a login shell with `--shell`. Detaching is
just quitting `claude`; the containers keep running, and you can attach again, or from several
terminals at once.

`--api-key` bills the session to the Anthropic API instead of the shared `~/.claude` OAuth login:
the host's `ANTHROPIC_API_KEY` is forwarded into the container by name (the value never lands on a
command line), and `attach` exits `2` when it is not set. The key reaches everything the session
starts, `--shell` included. An `htui` run inside the session does **not** pass it on to a
`billing = subscription` agent row: since MOD-97 such a row's spawn drops the variables named in its
`settings.api_billing_env` (the seeded `claude` and `claude-cli` rows name `ANTHROPIC_API_KEY` and
`ANTHROPIC_AUTH_TOKEN`), logging a warning with the variable's name, so the row runs on the
subscription login or fails to authenticate when the container has none. Billing a run to the key
takes a `per_token` row (`docs/ANA-30.md` §2.3, `docs/decisions/mod/mod-97.md`). A subscription row
created from scratch starts with empty settings and strips nothing until its `api_billing_env` is set
(the Settings form does not edit that key). Which credit it draws on — a plan's monthly API credit or a purchased
one — is the Console's (`docs/ANA-30.md` §3.2).
Inside, start the lifecycle as usual:

```
/handoff-run MOD-65          # or: /handoff-run next
```

In a sandbox `/handoff-run` always works on the run's item: `next` resolves to it, and naming a
different item makes it ask you first. The run still asks you its questions — PRD
questions and the reviewer's key; it no longer waits on a route or plan confirm. Instead of pushing, the run ends with
`branch hr/<ITEM> ready — on host: scripts/hr collect <ITEM>`.

The clone sits at the same path as your checkout (`~/projects/htui`), so absolute paths in docs,
Claude's per-project memory and Gortex all line up.

### agy in a run

```
scripts/hr attach MOD-65 --agy            # agy as orchestrator; then /handoff-run MOD-65
scripts/hr attach MOD-65 --agy --shell    # a login shell, with HR_ENGINE=agy set
```

`--agy` opens `agy --dangerously-skip-permissions` in the clone instead of Claude, after the same
Gortex guard. It runs as the Orchestrator (`--model "Orchestrator (Neon)"`) with
`--settings '{"orchestrator":{"planner":"gemini-4-neon-medium","executor":"gemini-4-hydrogen-high"}}'`:
Neon Medium plans, Hydrogen High executes. Both are for this session only; nothing is saved to the
run's agy settings. `/handoff-run` then works as under Claude, with every rule, question and
artifact as written; only its mechanics change
(`.claude/skills/handoff-run/references/engine-agy.md`): subagents through `invoke_subagent`, the
task lane through `run_workflow` with `task_lane.py`, and the review gate as one headless
`gemini-4-neon-high` process (`agy -p` with the configured reviewer's prompt).

- **The session tells the skill its engine** through `HR_ENGINE=agy`, set by `--agy` (also with
  `--shell`). A Claude attach sets nothing: absent means Claude.
- **The menu.** `scripts/hr` on its own, then `attach` and a run, asks one more question: `claude`,
  `agy` or `shell`. A direct `attach` never asks.
- **No API key, no headroom.** agy logs in with a copy of your host login (`antigravity-oauth-token`), so
  `--agy --api-key` is a usage error (`2`). Headroom proxies Anthropic only: it never wraps an agy
  session, even in a run made with `--headroom`.
- **Sync agy's config first, once.** `~/.gemini/config` (agy's plugins, hooks, skills and rules,
  generated from `~/.claude`) is read-only in a run, so a stale copy cannot be fixed from inside.
  Before it starts anything, `attach --agy` runs
  `python3 -I ~/.gemini/claude-sync/sync.py --dry-run --project <repo>` and refuses (`1`) unless its
  first line is `already in sync`, printing the pending changes and the command that applies them.
  Run that once on the host, then attach again:

  ```
  python3 -I ~/.gemini/claude-sync/sync.py --project ~/projects/htui
  ```

  Re-run it after changing `~/.claude` (agents, skills, MCP servers). `attach --agy` also exits `2`
  when agy is not on the run's `PATH` (`mise install agy`, or set `HR_MISE_PATH`) or the sync script
  is missing (`HR_AGY_SYNC` points at another one), and `3` when the check itself fails. The check
  reads the host's `PATH` for the run; a container that was already running keeps the `PATH` it
  started with, so if agy was installed after that, `attach --agy` fails inside with `127`: run
  `scripts/hr down <ITEM>`, then attach again.
- **Check the Orchestrator once, live.** agy accepts the `orchestrator` setting above, but whether
  it applies it was not provable headless. In your first `--agy` session, look at the status line:
  it names the active planner. If it does not show `gemini-4-neon-medium`, correct the setting
  without a code change: `HR_AGY_ORCHESTRATOR` on the host replaces the value of the
  `orchestrator` key, as a JSON object (anything else exits `2` before a container starts):

  ```
  HR_AGY_ORCHESTRATOR='{"planner":"gemini-4-neon-medium","executor":"gemini-4-hydrogen-high"}' \
    scripts/hr attach MOD-65 --agy
  ```

  Model IDs come from `agy models` (`gemini-4-neon-{low,medium,high,xhigh}`,
  `gemini-4-hydrogen-{low,medium,high,xhigh}`).

A run sees only part of your `~/.gemini`, its own conversations and the MCP servers Claude has
for this repo: see [What is inside a sandbox](#what-is-inside-a-sandbox-and-what-is-not). A run
whose containers predate agy support has no `~/.gemini` in them (agy would start logged out):
`scripts/hr down ITEM`, then `attach` recreates them with the mounts, which, like any compose
change, empties the run's tmpfs Postgres and Qdrant.

### Databases

Postgres listens on `localhost:5439` (user `postgres`, no password) and Qdrant on
`localhost:6333`/`6334`, exactly as the host's `compose.yaml` services do, but these are the run's
own servers. The test variables are already set, and so is htui's own Qdrant URL:

```
HTUI_TEST_DATABASE_URL=postgres://postgres@localhost:5439/postgres
HTUI_TEST_QDRANT_URL=http://localhost:6334
HTUI_QDRANT_URL=http://localhost:6334
```

`HTUI_QDRANT_URL` overrides the database-wide Qdrant URL for every htui process in the run, so a
sandbox TUI or worker never reads the database's `qdrant_url` setting and cannot index into or
search another Qdrant; Settings › Qdrant shows the override. `HTUI_QDRANT_API_KEY` is not set: the
run's Qdrant has no key. Every test process inherits `HTUI_QDRANT_URL` too, so a test must never
read the Qdrant variables from its own environment (it would behave differently here than on the
host): tests pass their Qdrant settings in.

So the full suite runs as is:

```
cargo test --workspace --all-features
```

At libtest's default threads, as the gate runs it (TOOL-16); an item run filters to its crate and
module (`cargo test -p <crate> --all-features --test it <module>::`).

There is no `docker` in a sandbox. Where a note says `docker exec htui-postgres psql …`, run `psql`
directly:

```
psql -h localhost -p 5439 -U postgres
```

### Changing SQL queries in a run

`cargo sqlx prepare` needs a database with the migrations applied. Make one, then work from inside
the crate:

```
psql -h localhost -p 5439 -U postgres -c "CREATE DATABASE htui_sqlx;"
cd crates/htui-store
export DATABASE_URL=postgres://postgres@localhost:5439/htui_sqlx
cargo sqlx migrate run --source migrations
cargo sqlx prepare -- --all-targets --all-features    # regenerate .sqlx
cargo sqlx prepare --check                            # or only check it
```

Keep `--all-targets --all-features` when regenerating: without them the queries used only by tests
and the demo are deleted from `.sqlx`. `warning: potentially unused queries found in .sqlx` from
`--check` is expected.

### What a run cannot do

No `docker`, no `git push`, no `gh`. The host's `htui-postgres` and `htui-qdrant` are published on
`127.0.0.1` only (`compose.yaml`), so a run cannot reach them. The host repo is visible read-only at
`/host/htui`: a run cannot write its files directly. It can still reach the host through the
directories every run shares read-write — see [Threat model](#threat-model).

## New item IDs across runs

Two runs that each open a new item would both mint the same next ID from their own trees. So when
`scripts/hr-mint --leasing` exits 0 — always in a sandbox, and on the host once `scripts/hr up` has
been used — every mint, in a run and in `/handoff-add` or `/handoff-run` on the host, goes through
`scripts/hr-mint`, which the skills do for you:

```
scripts/hr-mint --prefix MOD --title "Ctrl-c leaves the terminal raw"
```

It takes the highest of three sources, each of which can only raise the ID: the usual
`next-item-id.sh` on the tree; in a sandbox, `next-item-id.sh` on your repo at `/host/htui`
(read-only; `HR_HOST_TREE` overrides the path), which catches IDs that reached your `main` without a
lease; and the highest ID of the prefix already leased + 1. It records the lease and prints the ID.
On stderr it says how it got there and lists what other runs leased for the same prefix recently:

```
hr-mint: leased MOD-71 for hr/MOD-65 (tree next MOD-66, host next MOD-66, lease floor MOD-70)
hr-mint: other MOD leases in the last 7 days - ask the maintainer before filing if one is the same problem:
  MOD-70  hr/MOD-64  2026-09-29T10:02:11Z  Terminal stays raw after ctrl-c
```

On the host the line has no `host next` part (`tree next MOD-66, lease floor MOD-70`); the lease
floor reads `none` when the prefix has no lease yet. In a sandbox, `host next unavailable` means the
host tree did not count, after one of these notes on stderr — neither blocks the mint:
`hr-mint: host tree /host/htui not readable - skipped (no host raise)`, or
`hr-mint: warning: host tree mint failed (next-item-id.sh exit N on /host/htui) - no host raise; …`.

When a listed title is the same problem, the run asks you before filing; you can reuse the other
run's ID instead. A leased ID that ends up unused is a harmless gap — IDs are never reused, and gaps
are allowed.

- `scripts/hr-mint --leasing` exits 0 when leasing is on, which is the skills' switch.
  `scripts/hr up` turns it on — `scripts/hr-mint --init`, host only, creates the lease file and
  stamps its lock file, `id-leases.lock`, to record that the lease file existed — and nothing turns
  it off again: `down` and `gc` prune leases, never the file. `up` also records the state
  directory in the host-only `HR_RUNS/.leases-initialized`, which `hr-mint` reads on the host
  (never in a sandbox), so leasing stays on even if a sandbox deletes the lock as well. The
  owned-ID rule allows this raise (`.claude/rules/workflow-docs.md`, "Lease raise").
- **Leasing fails closed.** In a sandbox a missing state directory or lease file is exit `1`, never
  a tree-only mint:
  `hr-mint: in a sandbox (HR_SANDBOX=1) leasing is required, but there is no lease file at /hr-state/id-leases.tsv - nothing done; the maintainer restores it on the host`
  (or `… no state dir at /hr-state - nothing done; check the /hr-state mount on the host`). On the
  host, a lease file that is missing while the lock is stamped, or while `HR_RUNS/.leases-initialized`
  names this state directory, means the file vanished: mint, prune and `--init` exit `1` with
  `hr-mint: lease file vanished: … is gone but … - nothing done. Restore it, or run
  scripts/hr-mint --init --force after checking that no live run holds leases that are not on main
  yet (their floor is lost)`, and `--leasing` still exits 0, so the skills reach that block instead
  of falling back. `scripts/hr up`, `gc` and a forced purge of an uncollected run (the one purge
  that prunes leases) refuse the same way (`hr: lease file … vanished (a sandbox or a stray rm?) —
  restore it, or run scripts/hr-mint --init --force after checking`); any other `down --purge` goes
  ahead. Restore the file, or run `scripts/hr-mint --init --force` once you are sure no live run
  holds leases that are not on `main` yet.
- Only a host that never ran `--init` has leasing off. There `hr-mint` is the plain tree mint and
  says so: `hr-mint: leasing off (no state dir at …) - MOD-6 is the tree mint only`, or
  `(no lease file at …; run scripts/hr-mint --init)`.
- Exit codes: `0` ok, `1` blocked (the tree mint found a problem, the lease file has an unparseable
  line or is missing while leasing is on, `--init` in a sandbox), `2` usage (`--force` without
  `--init` included), `3` lock timeout (30 s, `HR_MINT_LOCK_TIMEOUT`) or the state directory is not
  writable. Non-zero means no ID: fix the cause, do not fall back to `next-item-id.sh`.
- The lease file (`id-leases.tsv` in the state directory) belongs to `hr-mint`; never edit it by
  hand. Titles and owners are stored, and rows are printed, without control characters.
  `scripts/hr gc` prunes leases whose ID has reached `main`, and a forced purge of an uncollected
  run drops that run's leases; both always keep the highest lease of each prefix, so an older clone
  cannot mint below it.

## Bringing work home

```
scripts/hr collect ITEM [--merge] [--force] [--yes]
```

Without `--merge`, `collect` only fetches the run's `hr/ITEM` branch into the host repo and prints
`git log --oneline main..hr/ITEM` (subjects without control characters). The fetch runs no hooks
and checks every object it brings in (`transfer.fsckObjects`). It lands in a temporary ref
(`refs/hr-collect/ITEM`); `hr/ITEM` and the registry move only after the checks below pass on what
actually arrived, and the temporary ref is deleted on every way out but a `SIGKILL` (see
[Troubleshooting](#troubleshooting)). The registry records the
host's `hr/ITEM` as it is after the fetch. Your working tree and checked-out branch are not touched,
so it is safe at any time and can be repeated as the run makes more commits. It refuses when:

- the branch was rewritten in the run (amend, rebase), also if that happens during the fetch —
  `--force` overwrites the host copy;
- `hr/ITEM` is checked out in one of your host worktrees.

`--merge` merges `hr/ITEM` into your **current** branch (`--no-ff`) and runs
`validate-workflow-docs.sh` — the copy from your `HEAD` before the merge (with the
`workflow-patterns.sh` it sources), never the one the run brings. A red validator after a clean
merge exits `1` (`merged … but the validator is red — fix before pushing`). It never pushes.

Before anything is fetched it refuses on uncommitted changes to tracked files, a merge already in
progress, a detached `HEAD`, or a `HEAD` without the validator (exit `2`); that refusal leaves the
host exactly as it was.

After the fetch and before the merge, it prints what the run changes in files that configure or run
tools on the host — after the merge, your next `claude` session, `scripts/hr` call or image build
uses them:

```
git diff --stat HEAD...hr/ITEM -- .claude .clinerules scripts docker CLAUDE.md AGENTS.md .mcp.json .cargo rust-toolchain.toml
```

When that is not empty it always asks: in a terminal with a `gum confirm`, `--yes` or not; without
a terminal `--yes` is the confirmation, and without it `collect` exits `1` (`needs confirmation`).
Declining leaves the host as it was: no `hr/ITEM`, no registry change, nothing merged. To look at
the full diff first, run a plain `collect` and then `git diff HEAD...hr/ITEM -- …`.

### Merge conflicts

Runs that each add or close items conflict in `HANDOFF.md`, `DECISIONS.md` and the summary table.
The resolution is always the same:

1. keep every new checklist line from both sides (their IDs are distinct);
2. take the other side's edits to existing lines;
3. recount the summary table from the merged checklist;
4. run `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh` — non-zero means not
   done.

When those files (and `docs/decisions/**`) are the only conflicts, `collect --merge` prints the
recipe and, in a terminal, offers to open a host `claude` session primed with it; you stay in it and
approve as usual. That session starts in the half-merged tree, so it loads the run's `.claude/`. If
the run changed any of those tool-config paths, `collect` prints that `git diff --stat` again and
asks again, `--yes` or not; otherwise `--yes` opens the session without asking. Conflicts in code are left to you (`git merge --abort` backs out). Either way the command
exits `1` with the merge in progress, and says so — also when you leave the `claude` session with
Ctrl-C.

### After merging

Run the Postgres gate on the merged tree on the host, with no sandbox building at the same time —
parallel builds and test runs have pushed the host Postgres into recovery
(`the database system is in recovery mode`, `57P03`) before. Push when you are satisfied, as always.

## Listing, stopping and cleaning up

```
scripts/hr ls
scripts/hr down ITEM [--purge] [--force] [--yes]
scripts/hr gc [--yes]
```

- **`ls`** shows each run's state (`running`, `stopped`, `down`, plus `+collected`), branch, commits
  ahead of your `main` (a `*` means counted from the run's starting point, because your `main` has
  moved past anything the clone knows; `?` means the clone is missing), disk use and whether it is
  on the HDD or the SSD (`hdd`/`ssd`).
- **`down`** stops and removes the run's containers. The clone, the databases and the Gortex index
  stay; `attach` brings it back.
- **`down --purge`** also deletes the run's databases, Gortex store and run directory. It first
  stops the run, so nothing changes the clone while it is checked, then refuses (and lists why)
  unless:
  - `hr/ITEM` is collected — its tip is in the host's `hr/ITEM` or `main`;
  - no worktree of the clone has uncommitted changes or untracked files that are not ignored. That
    covers the clone itself and every linked worktree made in the run (implementer worktrees); a
    linked worktree that is missing or outside the clone blocks too (`git worktree prune` in the
    run). Ignored files never block: `target/`, and the tool-owned directories `up` excludes
    (`.serena/`, `.claude/skills/generated/`, `.kiro/`, `graphify-out/`). Other untracked output a
    tool leaves behind blocks: commit it, delete it in the run, or purge with `--force`;
  - the clone has no stash (`refs/stash`) — apply and commit it, or drop it;
  - every other branch in the clone, and every detached worktree `HEAD`, has its commit on the
    host. Bring branches home with `git fetch <run directory>/src <branch>:<branch>` on the host,
    or delete them in the run, or use `--force`.

  A refused purge leaves the run stopped; `attach` restarts it. The worktree checks run in a
  throwaway container of `htui-hr-dev` (no network, no capabilities, clone read-only), never on
  the host, so the image must exist; a check that cannot run (missing image, 300 s timeout) blocks
  like a finding.

  `--force` skips the stop and these checks, so everything in the clone that is not on the host —
  uncommitted work, untracked files, other branches, stashes — is deleted with it. When the run was
  not collected, a forced purge also drops its ID leases, except the highest lease of each prefix,
  which always stays as the floor; that purge alone refuses while the lease file is vanished.
  Purging always asks (or needs `--yes`). It refuses a run directory that is a symlink or not
  directly under `HR_ROOT` or `HR_SSD_ROOT`. The shared `htui-hr-cargo` volume is never removed.
- **`gc`** finds every run whose `dev` container is not running and that passes the same checks,
  offers them for purging (`--yes` purges them all; without a terminal and without `--yes` it only
  lists them and exits `1`), then prunes ID leases that have reached `main`.

## Where the data lives

| What | Where | Change with |
|---|---|---|
| Run directory: clone, `target/`, `claude.json`, `cargo-empty`, `claude-mask/`, `agy/`, `tmp/` (the container's `/tmp`) | `$HR_ROOT/<ITEM>/` (`HR_ROOT` is `/media/projects/htui-hr` unless set) | `HR_ROOT`; `--ssd` → `HR_SSD_ROOT` (`~/htui-hr`) |
| The run's agy files: `settings.json` (its settings copy), `mcp_config.json` (its MCP set), `home/` (its conversations and the rest of its agy state) | `<run directory>/agy/` (`HR_AGY_DIR`) | — |
| ID leases: `id-leases.tsv`, `id-leases.lock` | `$HR_ROOT/.state/` (`/hr-state` inside, shared read-write) | `HR_STATE` (else follows `HR_ROOT`) — every run and the host must agree |
| Run registry, its `.lock`, `.leases-initialized`, `.migrated` | `$HR_ROOT/.runs/` (host only, never mounted) | `HR_RUNS` (else follows `HR_ROOT`) — never inside `HR_STATE` (exit `2`) |
| Gortex store, extracted crate sources (`~/.cargo/registry/src`) | per-run Docker volumes, under `/var/lib/docker` | — |
| Postgres data | a tmpfs in the run's `postgres` container (RAM, up to 8 GB; emptied when the container restarts) | — |
| Qdrant storage | a tmpfs in the run's `qdrant` container (RAM, up to 2 GB; emptied when the container restarts) | — |
| Cargo download cache, index and git cache | `htui-hr-cargo` Docker volume, shared by all runs | — |
| Host repo the runs clone and collect into | the main worktree of this repo | `HR_HOST_REPO` |

These are environment variables read by `scripts/hr`. Set them the same way for every call, not
only `up`:

- **To keep everything somewhere else, export `HR_ROOT` once**, in your shell profile (a directory you
  can write; the default `/media/projects/htui-hr` assumes a disk mounted at `/media/projects`). The state
  directory and the run registry follow it (`$HR_ROOT/.state`, `$HR_ROOT/.runs`), and so do the host
  skills' ID mints: `hr-mint` derives the same defaults from the same variable. `HR_STATE` and
  `HR_RUNS` still override either one on its own. A new `HR_ROOT` starts with an empty registry, so
  runs made under the old one are not listed or touched until you set it back: `down --purge` them
  first.
- The registry records each run's directory as exactly `HR_ROOT/<ITEM>` or `HR_SSD_ROOT/<ITEM>`.
  Change `HR_ROOT` or `HR_SSD_ROOT` after `up` and that run's entry is invalid — every verb that
  reads it exits `3` (`ls` and `gc` read them all) until you set them back.
- Export a non-default `HR_ROOT` (or `HR_STATE`) in your shell profile, or host skill mints won't
  see the leases: `hr-mint` on the host reads the same variables. `up` warns about it each time.
- A registry in the old place, `$HR_STATE/runs`, is moved to `HR_RUNS` once per state directory
  (`moved N registry entries …`) and then validated like any other; `HR_RUNS/.migrated` records
  that. After that nothing is read from `$HR_STATE/runs` again — every sandbox can write there — and
  anything left there only draws a warning (`ignoring …/runs`); delete it by hand.

`HR_IMAGE` renames the image (default `htui-hr-dev`).

A run's agy conversations stay in its run directory, not in your `~/.gemini`: they survive a
container restart and you can read them from the host without resuming them. Each conversation is
a SQLite database, `<run directory>/agy/home/conversations/<id>.db` (open it read-only, e.g.
`python3 -I` with `sqlite3.connect("file:…?mode=ro", uri=True)`; its `steps` table holds one row
per prompt, model turn and tool call, payloads in protobuf), and its trajectory and artifacts are in
`<run directory>/agy/home/brain/<id>/` (`.system_generated/messages/*.json` for the task-finished
messages, `steps/<n>/output.txt` for full tool output). The id is the `conversation_id` a headless
`agy --output-format json` prints; otherwise the newest file in `conversations/`. They are deleted
with the run by `down --purge`: copy anything worth keeping first.

The run directories are the big part. Watch both disks while runs are building:

```
df -h /media /
docker system df
```

`/` holds the Docker volumes. `/tmp` is a bind mount into the run directory, so agent-made target
dirs stay off `/`. Postgres keeps its data on a tmpfs, off both disks, with the host's
`htui-postgres-test` settings (durability off, 300 connections): the suites mint and drop a
database per test, and nothing in a run needs it across a restart. A run made before the tmpfs
(2026-11-16) keeps its `pgdata18` volume, now unused, until it is purged; its Postgres picks up
the tmpfs the next time `scripts/hr up` or `attach` recreates the containers, and the old
databases are not carried over. Qdrant keeps its storage on a tmpfs too: on disk every Qdrant write waits on an fsync, and creates there took
3.5-19 s against the client's 5 s deadline, failing the live Qdrant suites. A restart empties it,
and htui's indexer rebuilds the run's collections. A run made before the tmpfs keeps its
`qdrant/` directory, now unused, until it is purged; its Qdrant container picks up the tmpfs the
next time `scripts/hr up` recreates it (the old Qdrant data is not carried over). Purge collected
runs rather than letting them pile up.

## What is inside a sandbox, and what is not

| Host | In the run | |
|---|---|---|
| the run's clone | `~/projects/htui` | read-write |
| this repo | `/host/htui` | read-only, the clone's `origin` |
| `~/.local/bin`, `~/.local/share/mise/installs`, `~/.local/share/uv/python`, `~/.local/share/uv/tools` (claude, gortex, graphify, headroom, uv) | same paths | read-only; nothing else of `~/.local` |
| `/etc/localtime` | same path | read-only; the run shows the host's local time (the image has no `tzdata`, so `TZ` alone would mean UTC). A run already up picks it up after `down` + `up` |
| `~/.claude` (login, settings, agents, commands) | same path | read-write, shared by all runs, except what the next rows mask |
| `~/.claude/plugins`, `~/.claude/skills` | same paths | **read-only**: a plugin, or a `skills/<x>/.claude-plugin` mod, that a run wrote would run in process in your next host session. Install and update plugins on the host |
| `~/.claude/plugins/data`, `~/.claude/plugins/store` | same paths | read-write, shared: plugin state (`${CLAUDE_PLUGIN_DATA}`, `$.store` files) |
| `~/.claude/projects/-home-mluigi-projects-htui` (this project's auto-memory and sessions) | same path | read-write, shared |
| the rest of `~/.claude/projects`, and `file-history`, `paste-cache`, `shell-snapshots`, `session-env`, `session-data`, `sessions`, `daemon`, `jobs`, `backups`, `metrics`, `.remember`, `dev-mods` in `~/.claude` | an empty `tmpfs` each (256 MB for `projects`, 128 MB `file-history`, 64 MB `paste-cache`, 16 MB the rest) | per container, gone when it stops |
| `~/.claude/history.jsonl`, `bash-commands.log`, `cost-tracker.log`, `security/log.txt` | an empty file each, from `claude-mask/` in the run directory | per run |
| `~/.claude.json` | a private copy | changes inside do not flow back |
| `~/.gemini` (agy, and gemini-cli's credentials, history and extensions) | an empty 16 MB `tmpfs` | nothing of the host's `~/.gemini` but the next rows: default deny |
| `~/.gemini/antigravity-cli` | `<run directory>/agy/home`, one directory | read-write, per run: agy's whole home (conversations, `brain/`, settings, caches, logs, prompt history, summaries) is the run's own, kept across container restarts and readable from the host. One directory and never a single-file bind: agy saves its files by writing a temp file and renaming it over the old one, which a file bind refuses (`Failed to save settings: atomic rename …`) |
| `antigravity-oauth-token` (agy's login) in it | a copy of the host's | copied in at every container start, so the host stays the authority; a refresh inside a run stays in the run |
| `settings.json`, `keybindings.json`, `installation_id`, `import_manifest.json` in it | copies of the host's | copied once, when the run has none (`settings.json` is `{}` without a host copy); never re-copied over the run's own, and the host files are never writable from a run |
| `~/.gemini/antigravity-cli/plugin_data` | same path | read-write, shared: plugin state, as `~/.claude/plugins/data` |
| `~/.gemini/antigravity-cli/plugins` | same path | **read-only**: a plugin a run wrote would run in your next host agy session. `bin/` and `builtin/` are the run's own (in its home): agy writes `bin/agentapi` before every command and extracts `builtin/` itself, so read-only copies of the host's broke every `run_command` |
| `~/.gemini/config` (plugins, hooks, `skills.json`, rules), `~/.gemini/claude-sync` | same paths | **read-only**, for the same reason; sync on the host ([agy in a run](#agy-in-a-run)) |
| `~/.gemini/config/mcp_config.json` | `<run directory>/agy/mcp_config.json` | read-only, per run: the run's MCP set (below) |
| `~/.gortex/config.yaml` (else `~/.config/gortex/config.yaml`; `HR_GORTEX_CONFIG`) | `~/.gortex/config.yaml` | read-only, inside the run's Gortex volume, which is the run's `~/.gortex` (store, cache, memories) |
| `~/.local/share/gortex/instructions` (`XDG_DATA_HOME` honoured) | same path | read-only; the global `CLAUDE.md` imports it |
| `~/.headroom`, `~/.serena`, `~/.cache/uv` | same path | read-write, shared. A run made with `--headroom` keeps its proxy's state and logs in `/tmp/headroom` instead, so a proxy never writes here |
| this repo's `.remember/` | `.remember/` in the clone | read-write, shared |
| state directory (ID leases) | `/hr-state` | read-write, shared |
| `htui-hr-cargo` volume | `~/.cargo` | read-write, shared by all runs; `config`, `config.toml`, `credentials` and `credentials.toml` are one empty read-only file (`cargo-empty` in the run directory); `bin` is an empty read-only `tmpfs`; `registry/src` is a per-run volume |

The project directory kept is the one Claude names after the clone's path, which is your checkout's
path (`HR_HOST_REPO`, every character outside `A-Z a-z 0-9` turned into `-`). `/rewind` history,
pasted images and shell snapshots of a run live in its `tmpfs` and are gone when the container
stops.

`up`, and every `attach` that starts the containers, creates each `~/.gemini` mount point that is
missing on the host, owned by you (empty directories and files, `{}` for `settings.json` and
`{"mcpServers": {}}` for `mcp_config.json`), and never changes one that exists.

**agy's MCP servers in a run** are the ones Claude has for this repo, not all of agy's: the servers
in the run's `claude.json` (global and this project's), minus this project's
`disabledMcpServers`, taken from your `~/.gemini/config/mcp_config.json` with entries marked
`"disabled": true` dropped (a missing or unreadable agy config gives none). Today that is Gortex
only. `scripts/hr` writes it to `<run directory>/agy/mcp_config.json` (mode 600) at `up` and on
every `attach` that starts the containers, so it follows the run's `claude.json` and your agy config
from one container start to the next.

**Not there:** `~/.gitconfig`, `~/.git-credentials`, `~/.ssh`, the rest of `~/.local`, the run
registry, other projects' Claude transcripts and memory, your prompt history, the rest of
`~/.gemini` (gemini-cli's `oauth_creds.json` and `google_accounts.json`, its `history`, `tmp`,
`extensions`, `antigravity-ide`), your agy conversations and prompt history, `gh`, Docker, Node,
and the MCP servers already disabled for this project. Commits carry
your name and email from `git config user.*`, passed in as environment variables.

Inside a run these are set: `HR_SANDBOX=1`, `HR_ITEM=<ITEM>`, `HR_STATE=/hr-state`,
`USERNAME=htui-ci`, `HTUI_TEST_DATABASE_URL`, `HTUI_TEST_QDRANT_URL`, `HTUI_QDRANT_URL`,
`UV_TOOL_DIR=/tmp/uv-tools`,
`CARGO_INSTALL_ROOT=/tmp/cargo-install`, the git identity, `HR_ENGINE=agy` in an `--agy` session
only, and a `PATH` with the mise tool directories (agy's included, when installed) ahead of
`~/.local/bin`, no `~/.cargo/bin`, and `/tmp/cargo-install/bin` last — a
`cargo install` stays in its container and cannot shadow the toolchain. `~/.cargo/bin` is also an
empty read-only `tmpfs`, because cargo looks for `cargo-<command>` there before `PATH`: `cargo sqlx`
is always the image's. `SQLX_OFFLINE` comes from
`.cargo/config.toml` as usual. There is no D-Bus and no keyring; the test suites use their mock
keyring.

Every run starts its own Gortex daemon with its own index (the first index takes about 20 seconds).
Gortex memories written in a run stay in that run and are deleted when it is purged — anything
worth keeping belongs in the repo or in Claude's memory of this project, which is shared.

## Headroom in a run

`scripts/hr up ITEM --headroom` makes the run's Claude send its API calls through a headroom proxy.
The flag is recorded in the run's registry, so `attach` after a stop or a reboot keeps it; there is
no verb to change it for an existing run (`down --purge` and `up` again). A registry written by this
version carries a `headroom=` line that an older `scripts/hr` rejects as an unknown key. Without the flag nothing
about a run changes.

**One proxy per run, in the run, not your host's proxy.** The container's `localhost` is the
run's own network namespace, so the proxy listens on `localhost:8787` there and nowhere else:
no published port, no clash with a headroom you run on the host, nothing to start on the host
first, and no need to bind the host proxy beyond `127.0.0.1` for Docker's bridge. It runs from the
read-only `~/.local/share/uv/tools` mount, so it is the version you have on the host.

- Nothing starts at `up`: the container is the same as any other run's. `attach` is the only
  place the proxy is started. It checks `http://localhost:8787/readyz` (up to 30 s, each probe
  capped at 2 s; a cold first start took 6 to 15 s in testing). Ready: it sets
  `ANTHROPIC_BASE_URL` for that Claude (or shell) only. No proxy running (the first `attach`, a
  restarted container, a proxy that died): it starts one first, under a lock, so two `attach`es at
  once start one. Still not ready: it prints
  `hr: headroom is not answering; this session runs direct` and starts Claude without the variable.
  The check exists because Claude pointed at a dead base URL does not fail, it hangs.
- The proxy's state, logs and CCR store are in `/tmp/headroom`, set on that one process, so the
  shared `~/.headroom` is never written and a run's SQLite store never meets your host's or another
  run's. The cost: a run's savings are not added to your host's totals, and the data is gone when
  the container is. The headroom hooks and CLI in an ordinary run keep using `~/.headroom`.
- No headroom process in **any** run phones home, flag or not: `compose.hr.yaml` sets
  `HEADROOM_BEACON=off` (the anonymous session-summary upload to Headroom Labs, on by default in
  headroom), `HEADROOM_TELEMETRY=off`, `HEADROOM_NO_SUBSCRIPTION_TRACKING=1` (the poller of your
  Anthropic subscription usage) and `DO_NOT_TRACK=1` for the whole container, so a proxy that a
  settings hook starts is covered too; the `attach` guard repeats them on its own proxy for
  containers made before they existed. The first `up` or `attach` after this change recreates a
  stopped run's `dev` container (compose sees a new environment): its `/tmp` is lost, the volumes
  and the clone are not. Your host's headroom is not touched: the beacon is on there unless you set
  `HEADROOM_BEACON=off` or `DO_NOT_TRACK=1` in the environment that starts it.

**What headroom sees.** Every request of the run passes through it: all prompts, file contents, tool
results and the `Authorization` it forwards upstream (the run's login). It rewrites those requests
to shorten them, so what Claude sends and what Anthropic receives differ by design. At its default
log level the proxy wrote neither a bearer token, an API key nor prompt text to its log (checked
with a canary request); do not set `HEADROOM_LOG_MESSAGES` in a run. This adds no reach a hostile
run did not have, since it already holds the login, but it does put a third-party program on the
path of every prompt.

**When the proxy is down.** At `attach`: described above, the session runs direct. Mid-session: the
proxy dying (killed, out of memory) makes that session's requests fail until you leave and
`attach` again; the check runs on every `attach`, and a session started direct stays direct.

## Threat model

The sandboxes isolate runs from **accidental** interference: a run cannot build into another run's
`target/`, write another run's database, commit to your branches, or push. They are not a boundary
against a run that turns hostile — a prompt-injected agent running with
`--dangerously-skip-permissions`. Such a run can reach the host through what every run shares
read-write:

| Shared read-write | What a hostile run can do with it |
|---|---|
| `~/.claude` — by design, so runs have your login, settings, agents and commands (`plugins` and `skills` are read-only, `dev-mods` is masked) | add hooks or settings that execute in your next host Claude session, including `enabledPlugins` and a directory marketplace in `settings.json` that points at another shared path; read or use the login (`.credentials.json`) |
| `~/.claude/projects/-home-mluigi-projects-htui` | read this project's host session transcripts; change its auto-memory, which your next host session loads |
| `~/.gemini/antigravity-cli/plugin_data`, and a copy of the agy login — by design, so runs have your agy login and plugin state (agy's home is per run, its code read-only) | read or use the agy login (its run copy); change `plugin_data/` — see the residuals below |
| `~/.cache/uv` | plant packages that `uvx` runs on the host |
| `~/.headroom`, `~/.serena` | change the state and configuration your host headroom and serena read. A `--headroom` run's own proxy does not write to `~/.headroom` (its state is in the container), but the host's hooks and CLI still read it |
| this repo's `.remember/` | replace a file such as `now.md` with a symlink to a file in your checkout; the host remember plugin then writes into the checkout |
| the state directory (`/hr-state`) | delete the lease file or hold its lock; bounded by the fail-closed rules in [New item IDs across runs](#new-item-ids-across-runs) |
| the `htui-hr-cargo` volume | change the cached `.crate` files and index other runs extract from. `registry/src` is per run, `bin/` is an empty read-only mount, the config and credentials files are read-only and empty, and `up` refuses a mount point replaced by the wrong kind of entry |

What stays protected:

- your checkout's files: the host repo is mounted read-only;
- git credentials: none are mounted, and nothing is pushed;
- your `htui-postgres` and `htui-qdrant`: `compose.yaml` publishes them on `127.0.0.1` only. Any
  other host service listening on all interfaces is reachable from a run through the Docker bridge;
- each run's databases, volumes and clone;
- host-side git never reads a clone's worktree: the purge checks run `git status` in a throwaway
  `--network none` container, and on the host only ref and object plumbing touches a clone;
  `collect` checks every fetched object, and `--merge` validates with your pre-merge validator;
- the run registry: host-only (`HR_RUNS`) and validated on every read, so a run cannot change what
  `attach` mounts or what `down -v` removes; an old registry in `$HR_STATE/runs` is imported once,
  and never again;
- your plugins and skills: read-only in a run, so a run cannot install a plugin or write a mod that the host would load in process. `dev-mods` (mods Claude writes in a session, which a host `--resume` of the run's session would load) is an empty `tmpfs`;
- the rest of `~/.claude`: other projects' transcripts and memory, `file-history`, `paste-cache`,
  `shell-snapshots`, `session-env`, `session-data`, the host's live `sessions`, the Claude
  `daemon`'s control key, `jobs`, `backups` of `~/.claude.json`, `metrics`, `.remember`, your
  prompt `history.jsonl`, `bash-commands.log`, `cost-tracker.log` and the security plugin's
  `security/log.txt` (every project's) are masked in every run;
- the rest of `~/.local`: only the four tool directories are mounted, read-only, so no keyrings,
  uv or gh credentials, or editor undo histories reach a run;
- agy's plugins and configuration: `antigravity-cli/plugins`, `~/.gemini/config`
  (plugins, hooks, `skills.json`, rules, `mcp_config.json`) and `~/.gemini/claude-sync` are
  read-only, and `antigravity-cli` itself is the run's own directory. A plugin, hook, rule, MCP server
  or setting a run wrote would run in your next host agy session, so a run cannot write one;
- the rest of `~/.gemini`: gemini-cli's credentials (`oauth_creds.json`, `google_accounts.json`),
  its history, `tmp`, `extensions` and `antigravity-ide` are not mounted at all (`~/.gemini` is an
  empty `tmpfs` with only the binds above), and your agy conversations, their summaries, its
  cross-project state and your agy prompt history stay out: the run's `antigravity-cli` is
  `<run directory>/agy/home`.

What to do about it:

- At collect time, read the tool-config diffstat `collect --merge` prints and asks about
  ([Bringing work home](#bringing-work-home)); look at the full diff before saying yes.
- After a run you distrust, inspect `~/.claude/settings.json` and the hooks it and your plugins
  register (`/hooks` in a host session), this project's auto-memory
  (`~/.claude/projects/-home-mluigi-projects-htui/memory/`), and look for symlinks in `.remember/`
  (`find .remember -type l`). For agy: `~/.gemini/antigravity-cli/plugin_data/`.

Known residuals:

- `settings.json`, `agents/`, `commands/` and `hooks/` in `~/.claude` stay read-write: a run can still add a
  settings hook, enable a plugin or a directory marketplace, or plant an agent or command. Read-only
  `plugins` and `skills` close the direct routes for a mod only (TOOL-10).
- `plugins/data` stays read-write. It is empty for the plugins installed today; a plugin that puts code
  there (a venv) would make it a route too.
- agy's `plugin_data/` stays read-write and shared (plugin state; a plugin that keeps code there
  would make it a route, as `~/.claude/plugins/data`). The rest of `antigravity-cli` is the run's
  own, so nothing else a run writes there reaches your host agy. A run uses a copy of your agy login
  and can read it, as it can read the Claude one.
- With read-only `plugins/` Claude cannot write its `.orphaned_at` markers into the plugin cache; it logs
  that at debug level and starts as usual (probed on a scratch config). A plugin install or update fails in
  a run: do it on the host.
- Per-session plugin state in `~/.claude` stays shared, by choice:
  `security_warnings_state_<session id>.json` (and its `.lock`, at the top and in `security/`) and
  the `.caveman-*` files
  (`.caveman-sessions/<session id>.mode`, `.caveman-active`, `.caveman-mode-log.jsonl`). They are
  keyed by session id and hold no transcript content: modes and `{ts, mode, prev, session_id}`
  rows (caveman); which warnings a session was shown, the paths it touched, a baseline commit and
  its last findings (security-guidance), a few hundred bytes each. A run can read that metadata of
  other sessions and change their modes or warning state.
- The download cache and index in `htui-hr-cargo` are shared. Extracted sources are per run now, so
  editing another run's `registry/src` is out; but a run that rewrites a cached `.crate` (and its
  index entry) can still get code into a later extraction in another run. `docker volume rm
  htui-hr-cargo` after a run you distrust; `build`, `up` and `attach` re-create it.
- A run can hold the lease lock: every other mint waits 30 s (`HR_MINT_LOCK_TIMEOUT`) and exits `3`.
- A run that deletes both the lease file and its lock no longer makes host mints tree-only:
  `hr-mint` on the host reads `HR_RUNS/.leases-initialized` and reports the file vanished — as long
  as it sees the same `HR_RUNS` as `scripts/hr` (export it, like `HR_STATE`, if you change it).
  The record names the state directory with symlinks resolved, so any spelling of it matches.
- A clone's `.git/commondir` can redirect the host's ref reads; the most it achieves is making its
  own run look collected, so a purge then drops that run's uncollected work.

## Troubleshooting

**`hr: headroom is not answering; this session runs direct`** (a `--headroom` run). The proxy did not
become ready in 30 s. Open a shell with `scripts/hr attach ITEM --shell` and read
`/tmp/headroom/proxy.out`; `curl -s localhost:8787/readyz` shows its state. `headroom: command not
found` there means `~/.local/bin/headroom` is missing on the host.

**`agy config is out of sync with ~/.claude`** (`attach --agy`, exit `1`). The lines below it are
what the sync would change. Run the `python3 -I … --project …` it names on the host, then attach
again ([agy in a run](#agy-in-a-run)).

**`agy not found on HR_MISE_PATH`** or **`agy config sync not found`** (exit `2`). Install agy with
mise (or point `HR_MISE_PATH` at its directory), and keep the sync script at
`~/.gemini/claude-sync/sync.py` (or set `HR_AGY_SYNC`).

**`HR_AGY_ORCHESTRATOR is not a JSON object`** (exit `2`). The variable replaces the value of
`orchestrator`, not the whole settings: `{"planner":"…","executor":"…"}`.

**agy in a run is logged out, or has no MCP servers.** The run's containers predate agy support:
`scripts/hr down ITEM`, then `attach`. If it is still logged out, log in to agy on the host; the
login is shared. Missing servers: the run gets only the ones Claude has for this repo; a server
added to `~/.claude.json` later reaches a run as described for Claude's MCP servers below.

**`docker needs sudo here and its password cannot be asked without a terminal`** (exit `2`). The
socket refuses your user, so `scripts/hr` goes through `sudo`, which wants a password and has no
terminal to ask on. Run `sudo -v` in a terminal and repeat the command, or join the `docker` group
([Docker through sudo](#docker-through-sudo)). **`sudo did not authenticate`** is the same prompt
failing.

**`do not run scripts/hr under sudo`** (exit `2`). Run it as yourself; it asks `sudo` for the docker
commands on its own.

**`up` says `run scripts/hr build` or `rebuild`.** The image is missing, or was built for a
different uid, gid or home directory. Run `scripts/hr build`.

**`up` says the run exists, or `stale run dir`.** Each item has at most one run. `scripts/hr ls`
shows it; `attach` to it, or `down --purge` it first. A run directory without a registry entry is
left over from a crash: check it for work you want, then delete it by hand.

**`registry … is invalid`** (exit `3`). The entry in `HR_RUNS` is not what `scripts/hr` writes: a
hand edit, or `HR_ROOT` / `HR_SSD_ROOT` changed since `up` (`run_dir … is not …`). Set the variables
back, or fix or remove the entry by hand.

**`the shared cargo volume htui-hr-cargo has the wrong kind of entry … where compose mounts`**
(exit `3`). A run replaced one of the volume's mount points (say, `config.toml` with a directory).
Look at it, then run the `docker run … rm -rf -- /v/…` the message prints; after a run you
distrust, `docker volume rm htui-hr-cargo` instead.

**`ignoring …/.state/runs`.** Something wrote the old registry place after the one-time move.
Nothing is read from it; delete it by hand.

**`collect --merge` says `needs confirmation`** (exit `1`). The run changes tool configuration
(the diffstat above the message). Read it, then pass `--yes`, or run it in a terminal.

**A `refs/hr-collect/<ITEM>` ref is left over.** `collect` fetches into that temporary ref and
deletes it on every way out it can catch; a `SIGKILL` (or a crash) in the middle leaves it behind.
It shows up in `git for-each-ref`, and `git push --mirror` would push it. The next `collect` of that
item overwrites it; to remove it, run `git update-ref -d refs/hr-collect/<ITEM>`.

**`HR_RUNS … must not be inside HR_STATE`** (exit `2`). Every sandbox mounts `HR_STATE`
read-write; point `HR_RUNS` somewhere else.

**`lease file … vanished`.** A sandbox or a stray `rm` deleted `id-leases.tsv`. Restore it, or run
`scripts/hr-mint --init --force` once no live run holds leases that are not on `main` yet.

**`down --purge` says `the status check failed`.** The check runs in the `htui-hr-dev` image;
`scripts/hr build` if it is missing.

**`gum not found`.** Install it (`apt install gum`) or pass the arguments the menu would ask for.

**`up` stops on `missing …`, `git user.name / user.email not set` or `claude not found`.** `up`
checks everything the run mounts before it clones. Create the missing file, set your git identity,
or install the tool with mise (or point `HR_MISE_PATH` at it).

**Gortex is missing or says `daemon already running`.** The `dev` container clears Gortex's stale
daemon files every time it starts, so `scripts/hr down ITEM` followed by `scripts/hr attach ITEM`
fixes a stuck daemon. Give a fresh run 20 seconds to index before judging. If Gortex still will not
start, the session carries on without it, as its instructions say for an integration failure.

**serena fails with `Read-only file system`.** `uvx` writes into its tool directory, and
`~/.local/share/uv/tools` is read-only in a run, so the run sets `UV_TOOL_DIR=/tmp/uv-tools`. If you
start a process some other way than `attach`, keep that variable.

**The wrong `uv` runs.** `~/.local/bin` holds an old `uv`/`uvx` (0.8.22). The run's `PATH` puts the
mise directories first, and the image's `~/.profile` deliberately does not prepend `~/.local/bin`.
Don't add it back in a shell startup file.

**MCP servers changed on the host don't show up in a run.** `~/.claude.json` is copied at `up` and
seeded into the container once. Toggles made inside a run stay there, and the copy is re-seeded
from the run directory whenever the container is re-created (`down`, then `attach`). To pick up a
new host config: `install -m 600 ~/.claude.json <run directory>/claude.json`, then `down` and
`attach`.

**A run is logged out of Claude.** All runs share `~/.claude/.credentials.json` with the host, the
same way parallel host sessions do. Log in again with `/login` in any one of them; the shared file
then serves them all. If it
keeps happening, the fallback is a long-lived token from `claude setup-token`, used as
`CLAUDE_CODE_OAUTH_TOKEN`; `scripts/hr` does not pass that variable in yet.

**A stray entry in `.remember/now.md`.** The remember plugin's save lock holds a process id, and
process ids inside a container mean nothing on the host and vice versa. When a host save and a run
save collide, an entry can land interleaved. This is a known, accepted limitation.

**Postgres in a run restarts or reports recovery mode.** Its data is on an 8 GB tmpfs: check
`df -h /var/lib/postgresql` in the run's `postgres` container for leaked `htui_test_*` databases
(the testkit's sweep drops them after an hour), and the host's free memory. A run made before
2026-11-16 that has not been recreated still keeps them in its `pgdata18` volume under
`/var/lib/docker`: check `df -h /` for it.

## Tests

```
bats --filter-tags '!docker' tests/hr              # 125 cases (95 hr, 29 hr-mint, 1 task-lane); stub docker, fixture repos
bats --filter-tags docker tests/hr/hr.bats         # D1–D5; real image and containers
python3 -I -B -m unittest discover -s tests/hr -p 'test_task_lane.py'   # the task-lane case on its own
python3 -I -B -m unittest discover -s tests/hr -p 'test_brief_tools.py' # brief-pack.py, task-check.py, lanes.py (17 cases)
```

The agy cases in `hr.bats` (50–60) check the `~/.gemini` layout in `compose.hr.yaml`, the host
mount points and per-run agy files, the MCP set and the settings seed, and `attach --agy`: the
command it runs, its preflight, `HR_AGY_ORCHESTRATOR`, `--shell` and `--api-key`, the menu, and a
plain `attach` left unchanged. `task-lane.bats` runs `tests/hr/test_task_lane.py` (11 cases), which
drives `.claude/skills/handoff-run/scripts/task_lane.py`, the agy `run_workflow` twin of
`task-lane.js`, against fake `run_workflow` primitives. None of them starts agy or touches your
`~/.gemini`: they use the fake home directory.

Case 66 pins that `HR_ROOT` alone moves the run dirs, the registry, the state dir and `hr-mint`.
Cases 61–65b cover the sudo path (`HR_DOCKER`, the detection, the kept environment, the password
prompt, the refusal of `sudo scripts/hr`, and that `build` never runs docker under `gum spin`) with a fake `sudo` that scrubs the environment as the real
one does. On a host where Docker needs sudo, run `sudo -v` before the Docker cases: they use
`sudo -n docker` when your own access is refused, and skip when that fails too.

The fast cases stub `docker`, use a fake home directory and never need a terminal. The Docker cases
use your real `$HOME` mounts and a real Docker daemon, but still clone from a fixture repo whose
items are `TOOL-9001` and `TOOL-9002` (compose projects `hr-tool-9001`/`hr-tool-9002`; a case skips
if one already exists). D1 builds the image; D2–D5 skip without it. D2 checks the mounts, the
`~/.claude` masks, the loopback-only host databases and the cargo isolation (empty read-only
`~/.cargo/bin`, per-run `registry/src`); D3 checks that two runs share neither databases nor
extracted crate sources; D5 plants a git filter in a clone and checks that it runs only in the
throwaway check container. Neither kind touches your real repo, state directory or registry: state,
runs, run directories and the fixture live under a temporary directory. The Docker cases mount your
real `~/.claude`, and `up` creates the fixture's empty project directory in `~/.claude/projects`;
the teardown removes it again (`rmdir`, so never anything with content). A fast case that needs to
read `compose.hr.yaml` as compose does runs `docker compose config` (the CLI only, no daemon) and
skips without the `docker` CLI.

Knobs that help when driving `scripts/hr` from a script or a test: `HR_INTERACTIVE=0|1` forces
non-interactive or interactive behaviour (default: interactive when stdin and stdout are
terminals), `HR_NO_GUM=1` behaves as if `gum` were not installed, `HR_MODELS=implementer=sonnet` (stage=model pairs,
comma-separated) is forwarded by `attach` to staff `/handoff-run` stages for that session, and `scripts/hr ls --tsv` prints
the table as tab-separated text.
