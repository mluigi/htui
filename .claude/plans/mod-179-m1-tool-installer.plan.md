# MOD-179 M1 — Tool installer and its sources

> **Status: complete (2026-11-17)**: T1-T5 `fdf1b932`..`49328b2d`; review fix round R1a/R1b `80762c99`..`a847e406`;
> verifier lows `4b5d1b88`, `50c46c4f`.
>
> Routed as **PRD** by `/handoff-run MOD-179`; ultracode for implement (lane script). Plan drafted by
> code-architect (C2 fired), fact-checked and amended 2026-11-17 (see "Fact-check amendments").

PRD: `.claude/prds/mod-179-toolbox-tool-installer.prd.md` (D-A, D-B). Design: `docs/ANA-39.md` §6.4, §7.4.
Contract: `R-AGT-10` (amended), `R-AGT-5`, `R-AGT-6`, `R-NF-2`. Branch `hr/MOD-179`.

## Summary

The installer gains a second target beside the agent row: a **tool seed entry** keyed by name in a
compiled data file (`install/tool/tools.json`, the `box_probe/spec.json` precedent). A tool plan picks
one route, in the entry's own order, among the managers the box already has (brew cask, scoop
bucket, mise `github:`/`pipx:`, `uv tool`), then falls back to the checksummed GitHub-release archive.
Manager routes run their argv after consent and never touch htui's tree. The archive route reuses
the agent pipeline: download, sha256 from `checksums.txt`, unpack, staging and promote, under
`<root>/tools/`, plus a link in `<root>/tools/bin`. Either way the **box probe** re-probes and writes
the `box_tool` set. Each plan says whether it installs or updates, and every plan carries a
latest-version read (GitHub releases API or PyPI JSON). The agent path (`InstallPlan`, `InstallJob`,
`install::plan`/`install`, its frames and tests) keeps its shape and behaviour. M1 covers the library
and the worker only; the one UI change is a no-op match arm.

## Shared decisions

- **D1 Two target types, no trait.** `InstallPlan`/`InstallJob`/`InstallOutcome` stay as they are for
  agents. New `ToolPlan`/`ToolJob`/`ToolOutcome` sit beside them. `InstallPlan` is a wire type the
  agents pane renders field by field, and `on_install_frame` matches exhaustively. With exactly two
  targets, a trait would be a speculative abstraction.
- **D2 Manager routes are a separate pipeline.** They write outside htui's root, so the layout,
  staging and rollback do not apply. They share only the consent manifest, progress, cancel and the
  re-probe. The archive route reuses `run.rs`'s steps 0–5 through an internal, plan-agnostic input
  (`fetch::download` is kept as a wrapper, so the agent tests call the same API).
- **D3 Managers are a closed vocabulary in `src/`; tools are data.** `ToolSource` is a serde-tagged
  enum (`archive`, `brew_cask`, `scoop_bucket`, `mise_github`, `mise_pipx`, `uv_tool`), and the
  argv is built in code from it. This follows `InstallSource`'s "closed vocabulary" rule
  (`launch.rs:160-169`), keeps argv templates out of data (no injection surface), and makes npm
  unrepresentable. Manager names are mechanisms, not vendors. Tool names, packages, repos and
  buckets live only in `tools.json`.
- **D4 The re-probe is the whole box probe.** `probe_box` runs with the box's effective spec. The
  resulting `BoxProbe` goes back in the outcome, and the caller writes it with `record_box_probe`,
  which replaces the `box_tool` set (`mem.rs:3200-3254`). Probing just one tool would leave the row
  set stale or partial. The verdict is whether `BoxProbe.tools` holds the entry's `probe` key
  (`R-AGT-6`). The installer sets no status.
- **D5 The archive route lives under `<root>/tools/`, linked from `<root>/tools/bin`, which
  `probe_box` appends to `PATH`.** `Layout::new(root.join("tools"))` reuses versions, staging,
  sweep and retention unchanged. The box probe accepts `kind: path` only (`spec.rs:369-389`), so a
  tree under the root would be invisible without a `PATH` entry. Appending (not prepending) means a
  copy the user installed wins, and the outcome reports it as `shadowed_by`. Unix gets a relative
  symlink; Windows gets a hard link with a copy as fallback.
- **D6 The seed's probe keys must exist in the box-probe seed.** `spec.json` gains `kind: path`
  entries for `gortex`, `serena`, `graphify`, `headroom` and the managers `brew`, `scoop`, `mise`
  and `pipx` (`uv` is already there), as ANA-39 §7.4 asks. Managers are detected at plan time by
  resolving their spec probes on this box's `PATH`, with versions off.
- **D7 Update is a plan action in M1.** `ToolAction::{Install, Update}` is decided by the plan:
  absent → Install; present, older and recorded → Update via the **recorded** route; present and
  equal → `PlanError::Current`; present and not recorded → `PlanError::NotOurs`. That last refusal
  is because htui updates only what it installed, and "the method it was installed with" is only
  knowable from its own record. Updates are cheap (same pipelines, different argv or version), and
  M2's update key needs them. No tool self-updater runs (`gortex upgrade` would rewrite htui's
  version tree behind the layout).
- **D8 The latest-version read has two closed kinds, `github_release {repo}` and `pypi {package}`,
  on configurable bases** (`InstallConfig.github_api_base`/`pypi_base`, defaulting to the public
  APIs, the `registry_base` precedent). A failed read is `PlanError::LatestUnknown`; caching is
  M2's. The archive URL and `checksums.txt` come from the release JSON's assets, so the seed holds
  asset names, not URLs.
- **D9 A missing digest is a refusal.** `checksums.txt` that lacks the asset → `PlanError::NoDigest`.
  A mismatch → `InstallError::DigestMismatch` with nothing unpacked (`fetch::verify_digest`).
  Manager routes say "no pinned digest: <manager> checks its own index". PyPI routes also name the
  sha256 when the release has exactly one `py3-none-any` wheel.
- **D10 The plan is consent evidence and is re-checked at run time** (H-16). The manager argv is
  rebuilt from the seed and the plan's version, then compared (`InstallError::PlanChanged`). The
  manager program is re-resolved and must canonicalise to the planned path. Archive paths go
  through `cmd_relative` again.
- **D11 Worker frames reuse `InstallFrame`,** with two new variants, `ToolPlan` and `ToolDone`. New
  requests are `ToolInstallPlan { key }` and `ToolInstallConfirm { plan }`. `InstallCancel` and the
  single install claim are shared: `LiveInstall.subject` becomes an `InstallSubject` enum. A tool
  install writes `box_tool`, so it must exclude the box probe exactly as an agent install does.
- **D12 The tool sweep is scoped to `install/**/*.rs`, word-bounded.** A crate-wide sweep cannot work:
  `excerpt.rs:685` names `serena` in a `src` doc. `install/mod.rs:105` has `headroom_factor`, so the
  match uses identifier bounds. JSON seeds are data and are exempt, as `spec.json` already names
  tools.
- **D13 Fact-checked coordinates only (2026-11-17).** brew `zzet/tap/gortex` (cask; the tap's
  `Casks/gortex.rb` carries linux and darwin URLs), scoop `gortexhq/scoop-bucket` (`gortex.json`,
  windows 64-bit), mise `github:zzet/gortex` (**verified**: `mise ls-remote` lists 0.64.8-0.64.11 and
  `mise install github:zzet/gortex@0.64.11` installed into a scratch data dir in 13 s, so it **is** in
  the seed), the archive from release assets; the three Python tools from PyPI. Gortex's source order:
  brew, scoop, mise, archive. Look-alike names are traps and never appear: PyPI `serena` (an AMQP
  client), PyPI `headroom` (another project), brew cask `headroom` (Headroom Desktop).
- **D14 Headroom installs with its `mcp` extra, through uv only.** `headroom mcp serve` needs the `mcp`
  extra (`headroom-ai` declares `mcp` under extras `mcp`/`proxy`). `UvTool` gains `extras: Vec<String>`
  (serde default empty): argv `uv tool install -p 3.13 headroom-ai[mcp]==<v>`. mise `pipx:` with an
  extra is unverified, so Headroom has no `mise_pipx` source. The latest read stays `pypi headroom-ai`.
- **D15 Archive-installed tools are reached by absolute path.** Per D5 the tool is on the box probe's
  `PATH`, not the user's shell `PATH`; a session or MOD-128 binding uses `box_tool.path`. Decided by
  this run (reversible: a later item may link into a user bin dir with consent); MOD-128 is told at
  close-out.

## Patterns to mirror

| Pattern | path:line |
|---|---|
| Compiled seed parsed once, `include_str!` + `LazyLock`, pinned by a parse test | crates/htui-agent/src/box_probe/spec.rs:134-143 |
| Seed validation returns one sentence naming the key | crates/htui-agent/src/box_probe/spec.rs:206-228, 369-389 |
| Closed source vocabulary via `wire_enum!` | crates/htui-agent/src/launch.rs:160-169 |
| Pre-flight order: refuse cheap first, network last, one GET + one HEAD | crates/htui-agent/src/install/plan.rs:51-221 |
| Consent lines composed in the library, not the pane | crates/htui-agent/src/install/plan.rs:290-337 |
| Pipeline steps 0–5, staging discard, set-aside/promote/restore | crates/htui-agent/src/install/run.rs:75-169, 228-342 |
| Bounded small GET on the short client | crates/htui-agent/src/install/http.rs:103-143 |
| Manifest written via tmp + rename | crates/htui-agent/src/install/manifest.rs:93-115 |
| Worker plan/confirm arms, claim, spawned task answering frames | crates/htui/src/agent_worker.rs:1921-2014, 3690-3777 |
| Box probe then `record_box_probe` in the worker | crates/htui/src/agent_worker.rs:3113-3201 |
| Fixture HTTP server + fake env per test | crates/htui-agent/tests/it/install.rs:60-160, 389 |
| Fake executables via `/bin/sh` child (ETXTBSY-safe) | tests/rust/write_executable.rs:1-45 |
| `src/` vocabulary sweep over the production half | crates/htui-agent/tests/extensibility.rs:312-340, 426 |

## Files to change

| File | Change | Task |
|---|---|---|
| crates/htui-agent/src/install/tool/mod.rs (new) | types, `steps()`, `ToolManifest`, `install()` dispatch | T1 |
| crates/htui-agent/src/install/tool/seed.rs (new) | `seed()`, `validate()` | T1 |
| crates/htui-agent/src/install/tool/tools.json (new) | four entries | T1 |
| crates/htui-agent/src/install/tool/archive.rs, manager.rs (new) | signature stubs (T1), bodies (T4, T3) | T1/T4/T3 |
| crates/htui-agent/src/install/tool/plan.rs, latest.rs (new) | pre-flight, latest read | T2 |
| crates/htui-agent/src/install/mod.rs | `pub mod tool`, config fields, `Running` phase, error variants | T1 |
| crates/htui-agent/src/install/manifest.rs | extract `store_json` helper (no behaviour change) | T1 |
| crates/htui-agent/src/lib.rs | re-exports | T1 |
| crates/htui-agent/src/box_probe/spec.json | +8 path entries | T1 |
| crates/htui-agent/src/install/http.rs | `get_small` | T2 |
| crates/htui-agent/src/install/fetch.rs, run.rs | plan-agnostic staging core | T4 |
| crates/htui-agent/src/box_probe/mod.rs | append `<root>/tools/bin` to PATH | T4 |
| crates/htui-agent/tests/it/{main.rs,tool_support.rs,tool_seed.rs} | mods, shared helpers, seed tests | T1 |
| crates/htui-agent/tests/it/box_probe.rs | 39 → 47 | T1 |
| crates/htui-agent/tests/extensibility.rs | `the_tool_installer_names_no_tool` | T1 |
| crates/htui-agent/tests/it/tool_plan.rs / tool_manager.rs / tool_archive.rs | per-task tests (T1 creates them empty) | T2/T3/T4 |
| crates/htui/src/{agent_worker.rs,store_worker.rs,testkit.rs} | requests, frames, arms, claim | T5 |
| crates/htui/src/ui/tabs/settings/agents/flows.rs | no-op arm for tool frames | T5 |

## Tasks

Dependency: **T1 (foundation)** → {T2, T3, T4} → T5. T2, T3 and T4 are independent; their file
sets (below) are disjoint. T1 writes stubs in `tool/archive.rs` and `tool/manager.rs`, and T4 and T3
each replace one of them.

### T1 — Tool seed, types and wiring (foundation)

Files owned: `crates/htui-agent/src/install/tool/{mod.rs,seed.rs,tools.json,archive.rs,manager.rs,plan.rs,latest.rs}`
(the last four as stubs), `crates/htui-agent/src/install/{mod.rs,manifest.rs}`, `crates/htui-agent/src/lib.rs`,
`crates/htui-agent/src/box_probe/spec.json`, `crates/htui-agent/tests/it/{main.rs,tool_support.rs,
tool_seed.rs,tool_plan.rs,tool_manager.rs,tool_archive.rs,box_probe.rs}`,
`crates/htui-agent/tests/extensibility.rs`.

Types (all in `install::tool`, re-exported from the crate root as `ToolPlan`, `ToolOutcome`, `ToolJob`,
`ToolSeed`, `plan_tool_install`, `install_tool`):
- `ToolSeed { tools: BTreeMap<String, ToolEntry> }`, `#[serde(deny_unknown_fields)]`;
  `pub fn seed() -> &'static ToolSeed`; `pub fn validate(seed: &ToolSeed, probe: &box_probe::spec::Spec) -> Result<(), String>`.
- `ToolEntry { probe: String, license: Option<String>, license_url: Option<String>, latest: LatestRead, sources: Vec<ToolSource> }`.
- `enum LatestRead { GithubRelease { repo }, Pypi { package } }` (tag `kind`).
- `enum ToolSource { Archive { assets: BTreeMap<String /*platform*/, ArchiveAsset>, checksums: String, disk_factor: Option<u64> }, BrewCask { cask }, ScoopBucket { bucket, url, app }, MiseGithub { repo }, MisePipx { package }, UvTool { package, python: Option<String> } }`;
  `ArchiveAsset { asset: String, cmd: String }`.
- `wire_enum!(Manager { Brew => "brew", Scoop => "scoop", Mise => "mise", Uv => "uv" })` with
  `probe_key()`, `serves(platform: &str) -> bool` (brew: linux/darwin; scoop: windows; mise, uv: all).
- `wire_enum!(ToolAction { Install => "install", Update => "update" })`.
- `pub fn steps(program: &Path, source: &ToolSource, action: ToolAction, version: Option<&str>) -> Option<Vec<Vec<String>>>`
  (pure; `None` for `Archive`). Uv: `tool install [-p <python>] <pkg>==<v>` for both actions; mise:
  `use -g {github:|pipx:}<x>@<v>`; brew: `install|upgrade --cask <cask>`; scoop: `bucket add <bucket> <url>`
  then `install <bucket>/<app>`, update `update <app>`.
- `ToolPlan` (Serialize/Deserialize): `key, probe, action, installed: Option<String>, latest: String,
  platform, route: ToolRoute, license, license_url, consent: Option<Consent>, planned_at`;
  `enum ToolRoute { Archive { version, url, format: ArchiveFormat, content_length, sha256: Option<String>,
  checksums_url, cmd, root, install_dir, bin_dir, existing_versions, available_bytes, need_bytes, recorded: Option<InstallRecord> },
  Manager { manager: Manager, program: PathBuf, steps: Vec<Vec<String>>, version: Option<String>, index_digest: Option<(String, String)> } }`.
- `ToolJob<'a> { plan, entry: &ToolEntry, box_id: BoxId, env: &ProbeEnv, spec: &EffectiveSpec, hardware: &dyn HardwareSource, htui_version: &str, now }`
  (hand-written `Debug`, no env dump, per `mod.rs:576-591`).
- `enum ToolOutcome { Installed { key, action, version: String, tool: ProbedTool, probe: BoxProbe, record: Option<InstallRecord>, removed_versions: Vec<String>, shadowed_by: Option<String> }, Failed { key, action, reason: String, probe: BoxProbe, restored: Option<String>, record: Option<InstallRecord> } }` (`#[must_use]`).
- `ToolManifest { consent: Option<Consent>, installed: Option<ToolInstallRecord> }`, with
  `ToolInstallRecord { route: String /*"archive" | Manager::as_str*/, version, record: Option<InstallRecord>, installed_at }`
  and `load`/`store`. `manifest.rs` gains `pub(crate) async fn store_json<T: Serialize>(value, path)`, which both use.
- `pub(crate) async fn reprobe(job: &ToolJob<'_>) -> (BoxProbe, Option<ProbedTool>)` (calls `probe_box`).
- **Module skeleton (so T2-T4 never edit `tool/mod.rs` or `lib.rs`):** T1 declares every submodule
  (`seed`, `plan`, `latest`, `archive`, `manager`) and creates `tool/plan.rs` and `tool/latest.rs` as
  stubs with their final signatures (T2's below) returning an error, and `lib.rs` re-exports
  `plan_tool_install` from the stub.
- `pub async fn install(installer, job, progress, cancel) -> Result<ToolOutcome, InstallError>` dispatches
  on `job.plan.route` to `archive::install` / `manager::install` (same signature). T1 stubs both to
  return `InstallError::Io { what: "tool route", message: "not built" }`.
- `install/mod.rs`: `InstallConfig` gets `github_api_base`, `pypi_base` and `command_timeout`
  (30 min) on `Default`; `InstallPhase::Running => "running"`; `PlanError` gets `UnknownTool { key }`,
  `NoProbe { key, probe }`, `NoRoute { key, platform, wants: Vec<String> }`, `Current { key, version }`,
  `NotOurs { key, path }`, `LatestUnknown { key, message }`, `NoAsset { key, version, platform }`,
  `NoDigest { asset, checksums }`; `InstallError` gets `Command { argv: Vec<String>, status: Option<i32>,
  stderr_tail: Vec<String> }`, `Transport { message }` and `PlanChanged { what }`.
- `tools.json`: gortex (`probe: gortex`, Apache-2.0, `github_release zzet/gortex`, brew `zzet/tap/gortex`,
  scoop `gortex`/`https://github.com/gortexhq/scoop-bucket`/`gortex`, archive assets
  `{linux-x86_64: gortex_linux_amd64.tar.gz, linux-aarch64: gortex_linux_arm64.tar.gz,
  darwin-x86_64: gortex_darwin_amd64.tar.gz, darwin-aarch64: gortex_darwin_arm64.tar.gz,
  windows-x86_64: gortex_windows_amd64.zip}`, cmd `gortex`/`gortex.exe`, `checksums.txt`,
  `disk_factor: 7`); serena (`pypi serena-agent`, GPL-3.0-or-later, `uv_tool` with python `3.13`, `mise_pipx`);
  graphify (`pypi graphifyy`, Apache-2.0, `uv_tool`, `mise_pipx`); headroom (`pypi headroom-ai`,
  Apache-2.0, `uv_tool` with `extras: ["mcp"]` and python `3.13`, no mise source, D14). Gortex also
  gets `mise_github zzet/gortex` (D13), ordered brew, scoop, mise, archive. The Windows zip's inner cmd path must be listed before it is
  written; if the zip cannot be listed, leave the windows asset out.
- `spec.json`: `brew` (`^Homebrew (\S+)`), `scoop` (presence only), `mise` (`^(\d+\.\d+\.\d+)`),
  `pipx` (`^(\S+)$`), `gortex` (args `["version"]`, `^gortex v([^+\s]+)`), `graphify`
  (`^graphify (\S+)`), `headroom` and `serena` (presence only until the fact-check in Risks clears).

Tests first:
- `tool_seed.rs`: `the_tool_seed_parses_and_validates_against_the_probe_seed` (four keys, `validate` Ok);
  `the_seed_pins_the_verified_coordinates` (exact repo, cask, bucket, packages and extras of D13/D14;
  no look-alike name);
  `every_tool_names_a_path_probe_the_box_probe_runs`; `an_npm_source_does_not_deserialise`;
  `an_archive_source_needs_a_release_read`; `an_asset_the_installer_cannot_unpack_is_refused` (`.deb`);
  `a_cmd_that_climbs_out_is_refused`; `a_tool_key_that_collides_with_the_layout_is_refused` (`bin`,
  `.staging`); `manager_steps_are_built_verbatim` (table over every source × action, exact argv);
  `a_manager_serves_only_its_own_platforms`; `the_tool_manifest_round_trips_and_the_agent_manifest_bytes_are_unchanged`.
- `box_probe.rs`: rename to `the_seed_lists_forty_seven_path_tools` (47 tools, the eight new keys).
- `extensibility.rs`: `the_tool_installer_names_no_tool`, an identifier-bounded match over the
  production half of `crates/htui-agent/src/install/**/*.rs` for `gortex`, `serena`, `graphify`,
  `headroom`, `zzet`, `gortexhq`, `graphifyy`, `headroom-ai`, `serena-agent`.
- `tool_support.rs`: fixture server (copied from `install.rs:60-160`), `fake_env(tmp, path_dirs)`,
  `test_spec(tools)`, `FixedHardware` builder. `tool_plan.rs`, `tool_manager.rs` and
  `tool_archive.rs` are created empty, each with a module doc.

Check: `cargo test -p htui-agent --all-features --test it -- tool_seed:: box_probe:: install::` ·
`cargo test -p htui-agent --all-features --test extensibility` · `cargo clippy -p htui-agent --all-features -- -D warnings` ·
`cargo clippy -p htui-agent -- -D warnings` · `RUSTDOCFLAGS="-D warnings" cargo doc -p htui-agent --all-features --no-deps`.

### T2 — Tool pre-flight and latest-version read (independent after T1)

Files owned: `crates/htui-agent/src/install/tool/{plan.rs,latest.rs}`, `crates/htui-agent/src/install/http.rs`,
`crates/htui-agent/tests/it/tool_plan.rs`.

Signatures:
- `HttpClient::get_small(&self, url: &str, accept: Option<&str>) -> Result<Vec<u8>, HttpError>`
  (short client, `REGISTRY_MAX_BYTES` bound twice, as `get_registry`).
- `latest::read(installer, read: &LatestRead) -> Result<Latest, HttpError|String>`;
  `Latest { version: String, assets: BTreeMap<String, String> /*name→url*/, wheel_digest: Option<(String, String)> }`.
  GitHub: `<base>/repos/<repo>/releases/latest`, `tag_name` with a leading `v` stripped. PyPI:
  `<base>/pypi/<pkg>/json`, `info.version`, and the sha256 of the single `py3-none-any`
  `bdist_wheel`, if there is exactly one.
- `pub async fn plan(installer, req: ToolPlanRequest<'_>) -> Result<ToolPlan, PlanError>`,
  `ToolPlanRequest { key, entry, spec: &EffectiveSpec, env: &ProbeEnv, now }`. Order, cheapest first:
  probe key in spec (`NoProbe`) → resolve installed tool (versions on) and managers (versions off)
  → `ToolManifest` → latest read (`LatestUnknown`) → action per D7 → route (Install: first source
  whose manager is present and `serves` the platform, else the archive with an asset for the
  platform, else `NoRoute`; Update: the recorded route) → archive: asset URL (`NoAsset`), GET
  checksums and parse `<hex>  <name>` (`NoDigest`), HEAD, `Outranked`, disk with
  `max(config.headroom_factor, disk_factor)`; manager: `steps()` with the resolved program.
- `impl ToolPlan { pub fn consent_lines(&self) -> Vec<String> }`: `install|update <key> <version> (<platform>)`;
  each argv on its own `run` line exactly as executed, or `from <url> — <size>` and `into`; the licence
  line (wording from `plan.rs:362-382`); the digest line per D9; `outside htui: <manager> changes
  its own state` for manager routes.

Tests first (`tool_plan.rs`, fixture server, fake PATH via `write_executable`):
- `a_release_plan_names_the_asset_its_checksum_digest_and_size`. The fixture saw exactly a GET of
  the release, a GET of checksums and a HEAD of the asset. No asset GET.
- `a_checksums_file_without_the_asset_is_refused_before_consent` → `NoDigest`.
- `a_box_manager_wins_over_the_archive` (brew on PATH → `Manager::Brew`, `program` is the fake's path).
- `without_a_manager_or_an_asset_there_is_no_route_and_it_says_which_managers_would_serve`.
- `a_pypi_plan_pins_the_latest_and_names_the_wheel_digest` (uv route, argv `pkg==<latest>`).
- `a_tool_already_at_latest_is_current`, `a_tool_htui_did_not_install_is_not_ours`,
  `an_older_recorded_tool_plans_an_update_through_its_recorded_route`.
- `a_failed_latest_read_is_latest_unknown` (refused port).
- `the_consent_lines_show_every_argv_verbatim_and_the_licence`; `a_tool_plan_round_trips_through_serde`.

Check: `cargo test -p htui-agent --all-features --test it -- tool_plan:: install::` ·
`cargo clippy -p htui-agent --all-features -- -D warnings` · `cargo clippy -p htui-agent -- -D warnings`.

### T3 — Manager route execution (independent after T1)

Files owned: `crates/htui-agent/src/install/tool/manager.rs`, `crates/htui-agent/tests/it/tool_manager.rs`.

Signatures: `pub(crate) async fn install(installer: &Installer, job: ToolJob<'_>, progress: &mut (dyn FnMut(InstallProgress) + Send), cancel: &CancellationToken) -> Result<ToolOutcome, InstallError>`.
Steps:
1. Re-check per D10: the seed entry still lists this source; `steps()` rebuilt from it equals
   `plan.route.steps` (`PlanChanged`); the manager probe re-resolves to a path that canonicalises to
   `program` (`PlanChanged`).
2. For each step: `tokio::process::Command` with `kill_on_drop`, `env_clear` + `job.env.vars`,
   cwd `env.home` (never a repo: mise reads project config), stdin null, stdout/stderr piped and
   tailed to 20 lines. Bounded by `config.command_timeout`; `select!` on `cancel` kills the child →
   `Cancelled`. Progress is `Running` with `done = i`, `total = Some(n)`. A non-zero exit is
   `InstallError::Command`.
3. `Probing` → `tool::reprobe`. If found → write the `ToolManifest` (route, version as probed, and
   consent when `plan.consent` is `None`) → `Installed`. If not → `Failed { reason: "<manager>
   finished but the box probe does not find <probe> on PATH" }`, manifest untouched.
Never runs anything but `steps` (no vendor setup command can be reached: the argv vocabulary is D3's).

Tests first (`tool_manager.rs`). Fake managers are `/bin/sh` scripts written with `write_executable`
that append their argv to a log and, from their own child process, write a fake tool that prints a
version. Real time only, never paused (paused time fires the timeout beside a real child):
- `a_uv_install_runs_the_planned_argv_and_the_box_probe_reports_the_tool` (log == plan steps;
  `ProbedTool.version`; `probe.tools` contains it; manifest route `uv`).
- `a_scoop_route_runs_bucket_add_then_install_in_order_with_running_frames`.
- `a_manager_that_exits_non_zero_is_a_command_error_with_its_stderr_tail`.
- `a_tool_the_manager_left_off_path_ends_failed_from_the_probe` (`R-AGT-6`).
- `an_argv_the_seed_would_not_build_is_refused_before_anything_runs` (the log stays absent).
- `a_manager_that_moved_since_consent_is_refused`.
- `cancel_kills_a_running_manager_and_answers_cancelled` (sleeping fake, bounded wait).

Check: `cargo test -p htui-agent --all-features --test it -- tool_manager::` ·
`cargo clippy -p htui-agent --all-features -- -D warnings` · `cargo clippy -p htui-agent -- -D warnings`.

### T4 — Archive route through the shared pipeline (independent after T1)

Files owned: `crates/htui-agent/src/install/tool/archive.rs`, `crates/htui-agent/src/install/{run.rs,fetch.rs}`,
`crates/htui-agent/src/box_probe/mod.rs`, `crates/htui-agent/tests/it/tool_archive.rs`.

Signatures:
- `fetch.rs`: `pub(crate) async fn download_url(installer, url: &str, content_length: Option<u64>, into, throttle, progress, cancel, network: &dyn Fn(String) -> InstallError) -> Result<Downloaded, InstallError>`;
  `download(plan, …)` becomes a wrapper (signature unchanged).
- `run.rs`: `pub(crate) struct ArchiveInput<'a> { id, version, url, content_length, sha256: Option<&str>, format, cmd: &str, platform, recorded: Option<&InstallRecord>, now }`
  and `pub(crate) async fn stage_and_promote(installer, input, layout, progress, cancel) -> Result<Promoted, InstallError>`
  (today's `Staging` + `staged`, with `discard` on error), plus `pub(crate) async fn roll_back_version(layout, id, version, previous)`.
  `install()` for agents calls them and behaves the same.
- `box_probe/mod.rs::probe_box`: when `install_root(env)` is `Some`, append `<root>/tools/bin` to
  the cloned env's `PATH` (`std::env::join_paths`, so `;` on Windows).
- `archive::install(…)`: `Layout::new(root.join("tools"))` → `stage_and_promote` → point
  `bin/<cmd file>` at `<key>/<version>/<cmd>` (tmp name + rename; relative symlink on unix, hard
  link then copy on Windows) → `reprobe`. Found: `retain_only`, `ToolManifest`, `Installed`, with
  `shadowed_by = Some(path)` when the probed path is not the link. Missing: with a previous version,
  roll back, re-point the link at it, probe again, `Failed { restored }`; without one, the tree stays
  (the `run.rs:131-140` (c) rule). Network errors map to `InstallError::Transport`.

Tests first (`tool_archive.rs`; fixture serves a tar.gz/zip whose `cmd` is a shell script; the test
spec makes the probe key **presence only**, so the in-process-unpacked file is never exec'd):
- `an_archive_install_verifies_unpacks_links_and_the_box_probe_finds_it`.
- `a_download_that_does_not_match_checksums_unpacks_nothing_and_links_nothing`.
- `a_probe_that_misses_the_tool_restores_the_previous_version_and_relinks_it`.
- `a_users_own_copy_earlier_on_path_is_reported_as_shadowing`.
- `the_box_probe_appends_the_tool_bin_after_the_users_path` and `without_a_root_the_path_is_unchanged`.
- `cancel_mid_download_leaves_no_staging_and_no_link`.
- Regression: the whole `install::` module passes unchanged (its tests are not edited).

Check: `cargo test -p htui-agent --all-features --test it -- tool_archive:: install:: box_probe::` ·
`cargo clippy -p htui-agent --all-features -- -D warnings` · `cargo clippy -p htui-agent -- -D warnings`.

### T5 — Worker: requests, frames, claim (after T2, T3, T4)

Files owned: `crates/htui/src/agent_worker.rs`, `crates/htui/src/store_worker.rs`, `crates/htui/src/testkit.rs`,
`crates/htui/src/ui/tabs/settings/agents/flows.rs`.

Changes:
- `StoreRequest::ToolInstallPlan { key: String }` and `ToolInstallConfirm { plan: Box<htui_agent::ToolPlan> }`;
  `name()` → `"tool_install_plan"`/`"tool_install_confirm"`; added to the runtime-served lists
  (`store_worker.rs:2949`, `:4176`, `testkit.rs:341`).
- `InstallFrame::ToolPlan(Box<ToolPlan>)`, `InstallFrame::ToolDone(Box<ToolOutcome>)`. `flows.rs`
  `on_install_frame` gets `InstallFrame::ToolPlan(_) | InstallFrame::ToolDone(_) => {}` ("Settings >
  Boxes owns these, M2").
- `enum InstallSubject { Agent(AgentId), Tool(String) }` replaces `LiveInstall.agent_id`. The agent
  refusal text is unchanged; a tool's reads "an install is already running for tool `<key>`".
- `AgentRuntime::with_tool_seed(ToolSeed)` test seam (production uses `tool::seed()`).
- `tool_install_plan` / `tool_install_confirm` mirror `install_plan`/`install_confirm`
  (`recording_writer`, `registered_box`, `claim_is_free`, `UnknownTool` before any spawn). Each task
  builds `config.apply_to(probe_env)`, the effective spec (as `run_box_probe:3135-3139`) and the
  hardware. `run_tool_install` writes `outcome.probe` with `writer.record_box_probe` for **both**
  arms, then sends `ToolDone`. Errors map like `run_install` (`Transport`/`Command`/`PlanChanged`
  → `Failed { manual: None }`).

Tests first (in-module `agent_worker.rs` tests, beside `confirm_streams_frames_at_the_confirm_seq`).
They use the archive route on a fixture server, a test seed and a `box_probe_spec` app-setting
overlay that adds a presence-only tool. No scripts are written in `src` tests:
- `a_tool_plan_answers_one_tool_plan_frame`; `an_unknown_tool_key_is_refused_by_name`.
- `a_tool_confirm_streams_progress_then_done_and_the_box_lists_the_tool`.
- `a_tool_install_and_a_box_probe_exclude_each_other` (both directions); `install_cancel_stops_a_tool_install`.
- `store_worker.rs`: extend `the_install_requests_are_named_and_refused_without_a_runtime` with the two names.

Check: `cargo test -p htui --all-features --lib -- agent_worker::tests::a_tool agent_worker::tests::an_unknown_tool agent_worker::tests::install store_worker::tests::the_install_requests` ·
`cargo test -p htui --all-features --test it install::` · `cargo clippy -p htui --all-features -- -D warnings` · `cargo clippy -p htui -- -D warnings`.

## Risks

| Risk | Mitigation |
|---|---|
| `spec.json` +8 moves the seed digest: every box re-probes once at the next connect (`needs_probe`) | Expected and harmless; T1 checks with the `box_probe::` module. No `.snap` names a spec tool (git grep) |
| MOD-108 (1) owns the manager probe entries | T1 adds `brew`/`scoop`/`mise`/`pipx` as ANA-39 §7.4 asks; MOD-108's HANDOFF line should note it is done |
| `headroom --version` may run its daily update check (a probe must not touch the network, box_probe.rs:240) | Presence only until a run under no network shows otherwise; then add the pattern `^headroom, version (\S+)` |
| `serena --version` output unverified (not installed here) | Presence only in T1; installed-vs-latest reads "unknown" for it until verified |
| `scoop bucket add` of an existing bucket may exit non-zero | Windows run owed (`R-NF-1`); if so, the bucket step is skipped when `scoop bucket list` names it, decided at plan time |
| Gortex unpacks to 5.4× its archive (319 MB from 58.8 MB) | `disk_factor: 7` in the seed; the agent factor is untouched |
| ETXTBSY when the box probe execs a file this process just unpacked | Archive tests use presence-only probes; fake tools are written by `/bin/sh` children |
| GitHub API unauthenticated rate limit (60/h) | One read per plan; `LatestUnknown` is a clean refusal; caching in M2 |
| Windows `PATH` key casing in `ProbeEnv.vars` | T4 uses whatever key `ProbeEnv::host` stores; Windows run owed |
| `InstallPhase::Running` renders through `Display` only (`flows.rs:1067`) | No exhaustive `InstallPhase` match exists in `htui` (search) |

## Verified claims

| Claim | Verdict | Evidence |
|---|---|---|
| `plan` takes `&Agent`; `InstallJob` holds `agent`, `existing`, `tier2` | true | install/plan.rs:51-56; install/mod.rs:559-574 |
| `InstallPlan` is Serialize/Deserialize and travels in `InstallConfirm` | true | install/mod.rs:259-260; store_worker.rs:620-624 |
| The re-probe is `probe_agent` (ACP tier 2) at two call sites | true | install/run.rs:116, 160 |
| `fetch::download` takes `&InstallPlan`; network errors carry registry `ManualSteps` | true | install/fetch.rs:49-56, 176-181 |
| Digest check refuses on mismatch, `None` records unverified | true | install/fetch.rs:156-165 |
| Small GETs are bounded at 4 MiB on the short client | true | install/http.rs:30, 103-143 |
| `InstallConfig` is built only by `Default`/`new`; no struct literal elsewhere | true | install/mod.rs:83-121 (text search "InstallConfig {": 4 hits, all in mod.rs) |
| `InstallSource` is a closed `wire_enum` with one value | true | launch.rs:160-169 |
| Box probe seed accepts `kind: path` only; Glob resolution yields no version | true | box_probe/spec.rs:369-389; probe.rs:360-419 |
| Seed has 39 tools incl. `uv`, no mise/brew/scoop/pipx/tool entries; a test pins 39 | true | box_probe/spec.json:2-41; tests/it/box_probe.rs:221-224 |
| `record_box_probe` replaces the box's whole tool set | true | htui-core store/mem.rs:3200-3254; store/traits.rs:673 |
| `ProbeEnv::host` seeds `HTUI_AGENTS_ROOT` | true | probe.rs:99-131, 191, 216-218 |
| Worker box probe = `probe_box` then `record_box_probe` | true | agent_worker.rs:3113-3201 (3186) |
| Install worker: plan 1921, confirm 1972, `run_install` 3690, env `config.apply_to(ProbeEnv::host(cwd))` | true | agent_worker.rs:1921, 1972, 3690, 3718 |
| One claim covers install, login, box probe, tool paths | true | agent_worker.rs:2184-2231; `LiveInstall` 276-285 |
| `on_install_frame` matches `InstallFrame` exhaustively | true | ui/tabs/settings/agents/flows.rs:896-947 |
| Runtime-served request lists that must name new requests | true | store_worker.rs:2949, 4176; testkit.rs:341; name() 1665-1666 |
| Vendor sweep scans `.rs` and `.json` under `src` | true | tests/extensibility.rs:76-105, 312-340 |
| A crate-wide tool-name sweep would fail on existing text | true | htui-agent/src/excerpt.rs:685 ("serena"); install/mod.rs:105 (`headroom_factor`) |
| `write_executable` is included only in `tests/it` binaries | true | htui-agent/tests/it/main.rs:29-30; htui/tests/it/main.rs:77 |
| Gortex v0.64.11 assets: `gortex_{linux,darwin}_{amd64,arm64}.tar.gz`, `gortex_windows_amd64.zip`, `checksums.txt` (`<sha256>  <name>`) | true | GitHub API + checksums.txt fetched 2026-11-17 |
| The linux tarball holds `gortex` (319 493 880 B), LICENSE.md and README.md at its root | true | `tar tzv` of the streamed asset, 2026-11-17 |
| PyPI: serena-agent 2.1.0 GPL-3.0-or-later (one py3 wheel); graphifyy 0.9.111 Apache-2.0; headroom-ai 0.44.0 per-platform wheels | true | pypi.org/pypi/<pkg>/json fetched 2026-11-17 |
| Version lines: `gortex version` → `gortex v0.64.11+c7abb9b9`; `graphify --version` → `graphify 0.9.63`; `mise --version` → `2026.11.8 linux-x64 (…)` | true | run on this box 2026-11-17 |
| brew cask `zzet/tap/gortex`, scoop `gortexhq/scoop-bucket` | true | raw `zzet/homebrew-tap/main/Casks/gortex.rb` (`cask "gortex"`, linux+darwin URLs); raw `gortexhq/scoop-bucket/main/gortex.json` (`bin: gortex.exe`), fetched 2026-11-17 |
| mise `github:zzet/gortex` resolves and installs the release asset | true (amended: plan said unverified) | `mise ls-remote github:zzet/gortex` → 0.64.8..0.64.11; `mise install …@0.64.11` into a scratch `MISE_DATA_DIR`, 13 s, 2026-11-17 |
| `uv tool install pkg==X` replaces an installed `==Y`, up or down, no `--force` | true | scratch `UV_TOOL_DIR`: cowsay 5.0 → 6.1 → 6.0, `uv tool list` shows each, 2026-11-17 |
| Headroom's MCP server needs the `mcp` extra; PyPI `serena`/`headroom` and brew cask `headroom` are unrelated projects | true | pypi.org/pypi/headroom-ai/json `requires_dist` (`mcp…; extra == "mcp"`); pypi `serena` 0.9.1 AMQP; cask `headroom` = Headroom Desktop, 2026-11-17 |
| Only `flows.rs:896` matches `InstallFrame` exhaustively in `src`; `StoreRequest` arms live in T5's files | true | search `InstallFrame::Done`, `StoreRequest::InstallConfirm` (agent_worker.rs, store_worker.rs, testkit.rs, flows.rs) |
| Box probe seed holds 39 tools | true | `json.load(spec.json)['tools']` → 39 |
| Task file sets T2 ∩ T3 ∩ T4 = ∅ (after the T1 skeleton amendment) | true | T2 {tool/plan.rs, tool/latest.rs, http.rs, it/tool_plan.rs}; T3 {tool/manager.rs, it/tool_manager.rs}; T4 {tool/archive.rs, run.rs, fetch.rs, box_probe/mod.rs, it/tool_archive.rs} |

## Fact-check amendments (2026-11-17)

1. mise `github:zzet/gortex` verified, added to Gortex's sources (D13).
2. Headroom: `mcp` extra, uv only (D14); `UvTool.extras` added.
3. uv update needs no `--force` (risk row removed).
4. T1 creates every `tool/` submodule and the `lib.rs` re-exports, so T2-T4 stay disjoint.
5. D15 records the absolute-path consequence of D5 (architect's open question 1), decided by this run.
6. MOD-108 (1)'s manager probe entries land here (T1); its HANDOFF line is updated at close-out.
