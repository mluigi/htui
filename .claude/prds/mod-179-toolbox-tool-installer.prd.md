# MOD-179 — Installer for Toolbox tools through box tool managers

> Routed as **PRD** by `/handoff-run MOD-179` (C2, C3 and C4 fired). Ultracode recommended for
> implement; accepted. The contract is `R-AGT-10` (amended 2026-11-17: "installs, detects and
> updates agents **and the Toolbox's code-context tools**"), `R-AGT-5`, `R-AGT-6`, `R-NF-2`; the design
> is `docs/ANA-39.md` §6.4, §7.4, §7.9 and §8 Q10 (all twelve §8 decisions accepted 2026-11-17).
> Neighbours: MOD-20 (done: the registry installer this lifts), MOD-128 (open: bundle entries and
> parts that will point at this item's entries), MOD-177 (open: the admission card that offers
> "install"), MOD-105 (open: reuses the manager routes for the claude rows, lands after this),
> MOD-108 (open: probe entries for the managers).

## Maintainer decisions (2026-11-17, this run)

- **D-A. Tool install data is a seed file keyed by name.** One data file in `htui-agent` (the
  `box_probe/spec.json` precedent) holds one install entry per code-context tool (`gortex`,
  `serena`, `graphify`, `headroom`): its sources per manager, update route, latest-version read,
  licence and the probe tool that proves it. An install job names an entry by key; MOD-128's bundle
  parts later point at those keys. No migration, and no vendor name in `src/` (`R-AGT-5`).
- **D-B. The surface is Settings > Boxes.** The local box's code-context tools are listed with the
  installed version beside the latest, with install and update keys that open the consent pane the
  agent installer already uses (the exact command or archive URL, digest or "no pinned digest",
  licence). Local box only, as the agent installer is today. No htui-agent tool in this item.

## Problem

ANA-39 made Gortex the mandatory code-context reader for coding sessions (`R-LATER-7`), and the
admission card MOD-177 will build offers "install" when a box lacks it. Today the app can install
only an **agent**, and only from the ACP registry's archive: a box without Gortex, Serena, Graphify
or Headroom can only be told to go install it by hand, which is the failure `R-AGT-10` (amended)
rules out. MOD-105 needs the same tool-manager routes (brew, scoop, mise, uv) for the claude rows;
built twice, the routes would drift.

## Evidence

Facts read from the tree on 2026-11-17 (`hr/MOD-179`); each is re-checked by the plan fact-check.

- **The installer is an agent installer.** `install::plan(installer, agent: &Agent, env, now)`
  (`crates/htui-agent/src/install/plan.rs:51`) and `InstallJob { plan, agent: &Agent, box_id,
  existing: Option<&AgentBox>, ctx, tier2 }` (`install/mod.rs:559-574`); the re-probe is
  `probe_agent` with an ACP tier-2 handshake (`install/run.rs:75-169`), and `InstallOutcome::Installed`
  carries an `AgentBox` row.
- **One source kind.** The row's `discovery.install` block is `Install { source: InstallSource, id,
  tool }` (`crates/htui-agent/src/launch.rs:136-147`); the only source is the ACP registry
  (`REGISTRY_BASE`, `install/mod.rs`).
- **Reusable parts exist.** sha256 verification (`install/fetch.rs`), `.zip`/`.tar.gz` unpack with
  escape checks (`install/archive.rs`), versioned layout and staging sweep (`install/layout.rs`),
  per-box consent manifest (`install/manifest.rs`), progress throttle and phases (`install/mod.rs`).
- **Local box only.** `run_install` builds `ProbeEnv::host(cwd)` (`crates/htui/src/agent_worker.rs:3690`).
- **The box probe knows tools by path only.** `box_probe/spec.rs` accepts `kind: path` overlay tools
  and records `BoxTool { name, version, path }`.
- **Vendor names are policed.** `htui-agent/tests/extensibility.rs::the_installer_names_no_vendor`.

## Users

- **Primary**: the person running htui on a box that lacks a code-context tool — first on a fresh
  box, again after a tool ships a new version.
- **Not for**: remote boxes and targets (MOD-131/MOD-44 territory); agents (MOD-105 reuses the routes).

## Hypothesis

We believe **a data-driven tool installer with manager routes** will **let a person get and keep the
code-context tools current from inside htui** for **anyone running coding sessions**. We'll know we're
right when Gortex installs on this box from Settings > Boxes through a manager or the checksummed
archive, the box probe then reports it, the installed version shows beside the latest, and adding a
fifth tool needs only a seed entry.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Install of a seeded tool from Settings > Boxes | probe reports it after install | integration test with fake managers and a fixture server |
| Code change to add a tool | 0 lines of `src/` | a test-only seed entry installs end to end |
| Digest checked where one is published | 100 % | archive case refuses a mismatching `checksums.txt` |
| Vendor names in `src/` | 0 | `the_installer_names_no_vendor` |

## Scope

**MVP** — the installer seam lifted off `&Agent`; the tool seed; the checksummed-archive source;
manager sources (brew cask, scoop bucket, mise `github:`/`pipx:`, `uv tool`) chosen by the box's
own managers first, then the direct source; update route and latest-version read per source; the
re-probe through the box probe; Settings > Boxes listing, install and update.

**Out of scope**
- Running any vendor setup command (`gortex install`/`init`, `serena setup`, `graphify ... install`,
  `headroom wrap`/`init`/`install`) — ANA-39 §7.4.
- Starting a tool's daemon, `gortex track`, the readiness probe — MOD-128 / MOD-177.
- npm sources for Graphify or Headroom — ANA-39 §7.4 ("never npm").
- Bundle entries, roles, per-project toggles — MOD-128.
- Installing on a remote box or target — not offered by the agent installer either.
- The claude rows' manager installs — MOD-105.
- An htui-agent install tool — D-B.

## Delivery Milestones

<!-- Status: pending | in-progress | complete -->

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Tool installer and its sources | The installer takes a job that names an agent row or a tool seed entry; the seed holds the four tools; checksummed archive, brew, scoop, mise and uv sources install, ordered by the box's managers; re-probe through the box probe; update routes and latest-version read. Library and worker, tested with fake managers and a fixture server. | complete | `.claude/plans/mod-179-m1-tool-installer.plan.md` |
| 2 | Settings > Boxes shows and installs tools | The local box's code-context tools, installed vs latest; install and update keys through the consent pane; progress and outcome as for agents. | in-progress | `.claude/plans/mod-179-m2-boxes-tool-install.plan.md` |

## Open Questions

- [x] Where install data lives before MOD-128 — D-A.
- [x] Where the person installs from — D-B.
- [ ] Whether mise `github:` resolves Gortex's release assets — ANA-39 says "once verified"; a plan
      fact-check probe, else the route ships without a Gortex mise source.
- [ ] Whether a brew cask and scoop bucket for Gortex exist under the names the seed would use — a
      plan fact-check read of the vendor's release notes; a source that cannot be confirmed is left
      out of the seed, not guessed.

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Manager installs change state outside htui's root (brew/scoop/uv) | High | Medium | Consent pane shows the exact command; nothing runs without `y`; never a vendor setup command |
| scoop/winget untestable on this Linux box | High | Medium | Fake-manager tests; Windows run owed on the host (`R-NF-1`) |
| Upstream renames packages or assets | Medium | Medium | All coordinates are seed data; a missing asset is a plan error, not a crash |
| Latest-version read hits GitHub rate limits | Medium | Low | Cache with age, shown as "latest unknown" on failure |

---
*Status: requirements. Implementation planning via /plan, milestone 1 first.*
