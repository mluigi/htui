# MOD-44 — Container execution environment (docker on this box)

> Routed as **PRD** by `/handoff-run MOD-44` (C2, C3 and C4 fired). Ultracode recommended for implement;
> accepted. The contract is `R-BOX-1..3`, `R-AGT-5`, `R-AGT-6`, `R-AGT-9`, `R-SEC-2`, `R-MCP-1`, `R-NF-1`, `R-NF-2`
> (amended 2026-11-14) and `R-ORCH-15`. The design is `docs/ANA-16.md` §5.2-§5.4, §7, §8 item 5, as **superseded where
> they differ** by `docs/ANA-42.md` §7.1-§7.6 (all six §8 decisions accepted 2026-11-14). Neighbours: MOD-130 (done:
> target record, child boxes, cascade, refusals), MOD-132 (done: `TargetChannel`, `prepare · <target>`,
> `collect branch`), MOD-43 (done: dispatch to other boxes), MOD-11 (done: the `htui mcp` relay), MOD-131 (ssh and
> remote docker, blocked on this item), MOD-123 (Settings redesign, open), MOD-105 (in-app login, open), MOD-177
> (reader admission, open), MOD-16 (Windows).

## Problem

An item can be bound to a `docker` target (MOD-130), and a driven run knows how to prepare a clone on a target and
bring its branch home (MOD-132), but nothing can run a command or an agent inside a container: `RUNNABLE_KINDS` is
`local` only, production passes `targets: None`, and no product surface creates a docker target. The maintainer
sandboxes agents in containers by hand with `scripts/hr` (TOOL-7), which works for htui itself but is a dev script,
not a product path. Until this item lands, `R-ORCH-15`'s "docker on this box" kind is a label that every run start
refuses, and MOD-131 (ssh, remote docker) has no first transport to copy.

## Evidence

- `TargetKind::Docker.owner()` answers `"MOD-44"` and `Target::status_with` reports `Planned` for it
  (`crates/htui-core/src/model/target.rs:374-388`, `:421-458`); run start refuses it with that sentence (MOD-130 M2).
- `TargetChannel` exists with only a test-only `StandInChannel`; its doc lists what a real channel owes (transport
  failures as errors, remote kill on deadline, absolute paths) and names `docker exec -i <ctr> argv` without `--` as
  MOD-44's (`crates/htui-agent/src/target_channel.rs`).
- A driven run's agent steps still work on this box (MOD-132 PRD D6): step worktrees inside the target's clone are
  this item's (D3).
- Every `create_target` call outside the store is in a test (`workspace_setup.rs`, `item_form.rs`, `divergence.rs`,
  `htui-orch` tests); the CLI is read-only by design (`docs/htui-cli.md` "No writes"); MOD-123 plans Settings ›
  Targets "add through the htui agent", which is not built. The Workspaces tab can already pick an existing target
  (`Setup::target_choices`).
- The relay command an agent starts is `/proc/<host pid>/exe` on Linux and the socket is a `0700` directory on this
  box (MOD-11, `docs/htui-mcp.md`): neither exists inside a container unless mounted.
- MOD-130 M3 Q2 and MOD-43 M1 Q2 left the pre-enqueue tag filters (`ready_items`, `missing_tags`, `missing_tags_of`,
  the Backlog hint) and the walk's reads of `EngineParts.box_id` on this box "until a container run can start".
- MOD-132 left `collect_confirm_paths` with no settings writer "until a driven run can be started".
- `scripts/hr` (TOOL-7) is the behavioural reference: a container per run, the host UID, a private clone, collect by
  bundle. It has been used for every hr run since 2026-09.

## Users

- **Primary**: the maintainer, on a Linux box with `dockerd`, who wants an item's agents to work inside a container
  (their own toolchain image, nothing written to the host tree, no host credentials reachable) and the branch to come
  home through MOD-132's collect, without `scripts/hr`.
- **Also served**: MOD-131, which reuses the launch decorator, the probe through a channel and the relay mount shape
  for ssh and remote docker.
- **Not for**: macOS and Windows hosts (D3), untrusted images or adversarial repos as a security boundary (the
  container is isolation of the host, not a sandbox against a hostile agent: ANA-16 §9.5), enrolled boxes (MOD-47).

## Decisions

From the item text and accepted analyses (not re-asked):

- **A target is a record pointing at a child box** (ANA-42 §7.1, MOD-130): the `docker` target binds a `box` of kind
  `container` with `parent_box_id` = this box, its own id and a hostname distinct from the parent's. `R-AGT-6` probe,
  `R-AGT-9` auth, capability tags and `agent_box` rows are the child box's.
- **The executor stays on this box** (ANA-42 §7.2): the engine, lease, recorder, MCP host and permission poller run
  here; the agent is a child behind a launch decorator under `TransportBuilder` (`docker exec -i`), adapters unchanged
  (`R-AGT-5`).
- **Code goes in and out by bundle** (ANA-42 §7.5, §7.6; MOD-132 D3, D4). This replaces ANA-16's "trees bind-mounted
  at identical paths": prepare seeds a push-disabled clone **inside the container**, step worktrees are made inside
  that clone and registered as the container box's checkout (`repo_box_path`), and collect brings the branch home.
  Host trees are never mounted into the container.
- **Secrets are resolved here and injected per exec** (ANA-42 §7.4): as environment of the `docker exec`, never argv
  or a file; `R-SEC-2` unchanged. The container never holds the DSN or any `HTUI_OWN_ENV` value.
- **The relay rides a bind-mounted socket directory** (ANA-42 §7.3 for docker-here; MOD-11 OQ-1): the per-session
  socket directory is mounted, and the relay helper is this box's `htui` binary mounted read-only; `sun_path` length
  is checked. The relay protocol, token and `RELAY_VERSION` are unchanged.

Maintainer answers (2026-11-19, this PRD):

- **D1 — A minimal Settings form creates docker targets.** MOD-44 adds a small Targets form: add a docker target (name,
  image), probe it, retire it, and the project's `collect_confirm_paths` field MOD-132 left without a writer. MOD-123
  redesigns the surface later; picking the target at a level uses the pickers that exist.
- **D2 — One container per run.** Created by `prepare · <target>`, it holds the run's clone and step worktrees; each
  agent session is a `docker exec` whose own process group is killed inside the container on cancel; the container
  is removed when the run ends, is cancelled, or is swept by recovery. Secrets given per exec end with that exec.
- **D3 — Linux only.** Windows gets a follow-up item, filed at close-out (a Windows host's relay is a named pipe, which
  a Linux container cannot open). macOS comes later and is not filed now (the helper must be a Linux build and Docker
  Desktop does not, in general, connect a host Unix socket bind-mounted into a container).
- **D4 — Login by command.** The probe reports an agent not logged in inside the container, and htui shows the exact
  command to run (`docker run --rm -it` with the target's home volume and image, then the agent's login). Logins
  persist on a per-target named home volume that htui never reads (`R-AGT-9`). API-key agents get their key by secret
  injection.

## Hypothesis

We believe **a `docker exec` target channel and launch decorator over one container per run, probed like any box, with
the relay mounted in and a minimal form to create the target** will **let the maintainer run an item's agents inside
a container of their own image and collect the branch, without `scripts/hr`** for **the maintainer on Linux**.

We'll know we're right when **an item whose project names a docker target runs end to end on a Linux box with
`dockerd`: prepare creates the container and seeds its clone, every agent step works in a worktree inside it and
reaches htui's MCP tools through the relay, the run waits at `collect branch`, `b` brings the branch home, and the
container is gone; and after a cancel no agent process is left in or out of the container** — with every local run
unchanged.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| End to end | A docker-target item: prepare, ≥2 agent steps in worktrees inside the container, collect, integrate | `#[ignore]`d live docker test run on the host; engine tests over a fake `docker` CLI in the sandbox |
| Agents unchanged | ACP and CLI adapters run through the decorator with no change to any agent row | Adapter tests with the decorator; agent registry diff empty |
| No process left | After cancel and after run end, `docker ps -a` shows no container of the run and no agent process remains on this box | Live test; fake-CLI test of the argv sequence |
| Secrets | A run secret is visible to the agent's environment and not in `docker inspect` of the container, its argv, or any file; the DSN and `HTUI_OWN_ENV` never reach the container | Live test inspecting the container; unit tests of the exec argv |
| Relay | An agent in the container calls an htui MCP tool and gets an answer; a mismatched `RELAY_VERSION` is refused as today | Live test; relay tests |
| Ownership | Every file the container writes in its volume is owned by the host UID/GID; nothing in the host repo changes until collect | Live test |
| Probe | Probing the target fills the child box's `os_family`, tags, tools and `agent_box` rows, records the image digest, and sets `probed_at` or `probe_error`; an agent not logged in shows the exact login command | Probe tests over the fake CLI; live probe |
| Runnable gate | `docker` joins `RUNNABLE_KINDS`; a docker target without the `docker` tag on its parent, or never probed, is refused at run start with a sentence | Model and engine tests |
| Tag filters | `ready_items`, `missing_tags`, `missing_tags_of`, the Backlog hint and the walk's box reads use the resolved target box | Engine/store tests: a tag only the container has admits the item |
| Creatable | A person can add, probe and retire a docker target and set `collect_confirm_paths` in Settings; every key is in `keys.toml` | `insta` snapshots; key catalogue |
| Local unchanged | Every existing local run path behaves as before | The full gate; existing tests unedited except pinned counts |

## Scope

**MVP** — the docker `TargetChannel` (`docker exec -i`, transport failures as errors, remote group kill on deadline);
the per-run container lifecycle (create at prepare as host UID/GID with the target's home volume and a run volume,
remove at end, cancel and recovery sweep); the box probe, install and the login hint through the channel; the launch
decorator for agent sessions (per-exec secrets, step worktree as working directory, cancel and kill-tree); step
worktrees inside the container's clone registered as its checkout; the relay mount (helper binary and socket
directory); `docker` in `RUNNABLE_KINDS` and `targets: Some(..)` in production; the pre-enqueue tag filters and walk
reads on the target box; the minimal Settings form (D1); docs and HANDOFF notes.

**Out of scope**

- **macOS and Windows hosts** — D3; Windows follow-up item filed at close-out, macOS later.
- **ssh and remote docker**, relay forwarding over ssh, helper shipping to a remote — **MOD-131**.
- **Building or publishing an image.** The target names an existing image; a reference Dockerfile may be documented,
  not shipped as a build step.
- **Resource limits and an egress policy** on the container (ANA-16 §8 item 5 listed them) — later, on demand.
- **In-app interactive login** — **MOD-105** (D4).
- **The code-context reader inside the container** (ANA-39 §7.5) and its admission park — **MOD-177**; a session in a
  container runs with whatever the image has, and the excerpt provider stays local-only (ANA-39 §7.6).
- **Components and compose on the target** — **MOD-117**.
- **The Settings redesign of Targets** and adding a target through the htui agent — **MOD-123**, **MOD-121**.
- **A static relay-only helper** (ANA-42 §9) — deferred; the MVP requires an image whose libc runs this box's `htui`.
- **Cached preparation** across runs — deferred (ANA-42 §9).

## Delivery Milestones

<!-- Status: pending | in-progress | complete -->

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | The container channel and box | A docker target's container is created per run as the host UID/GID and removed after; commands run in it through a real `TargetChannel`; the child box is probed (tags, tools, agents, digest, login hint). MOD-132's prepare and collect run against it. | complete | `.claude/plans/mod-44-m1-container-channel-and-box.plan.md` |
| 2 | Agents run in the container | Agent sessions launch through the `docker exec -i` decorator with per-exec secrets, in step worktrees inside the container's clone, reach htui's MCP tools through the mounted relay, and leave nothing behind on cancel. `docker` is runnable and production wires the targets. | in-progress | `.claude/plans/mod-44-m2-agents-in-the-container.plan.md` |
| 3 | A person can start one | Settings form to add, probe and retire a docker target and set `collect_confirm_paths`; pre-enqueue tag filters and walk reads use the target box; docs, HANDOFF notes, the Windows follow-up filed. | in-progress | `.claude/plans/mod-44-m3-a-person-can-start-one.plan.md` |

## Open Questions

- [x] D1-D4 answered by the maintainer on 2026-11-19 (above).
- [ ] **Container naming and recovery.** How a sweep finds the containers of runs that died with their driver (a label
  carrying the run id is the likely answer). TBD in the M1 plan from `scripts/hr`'s own cleanup.
- [ ] **Where the clone lives in the container.** A per-run named volume or the container's own filesystem; either
  ends with the run (D2). TBD in the M1 plan against MOD-132's run root (`~/htui-runs/<item>` or "the container
  volume", ANA-42 §7.6).
- [ ] **How the token reaches the relay.** Per-exec environment (as secrets) or a stdin preamble (ANA-42 §7.3 for
  ssh). TBD in the M2 plan; never argv or a file.
- [ ] **Install inside the container.** Which install sources work against the target's home volume (npm prefix,
  mise) through MOD-179's `ToolPlan`. TBD in the M1 plan by fact check; anything that needs root is out.

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| The hr sandbox has no `docker`, so no live test runs where the item is built | Certain | Medium | Unit and engine tests over a fake `docker` CLI script that records argv and answers; `#[ignore]`d live docker tests in their own module (one-at-a-time lock, nextest group) owed on the host and listed in the done-report |
| Killing the local `docker exec` client does not stop the process inside (ANA-16 §9.4) | High | High | Wrap the in-container command in its own process group with a recorded pid and kill it with `docker exec kill`; container removal at run end is the backstop |
| The image's libc cannot run this box's `htui` as relay helper | Medium | Medium | The probe runs the helper's `--version` inside and reports a refusal naming the cause; static helper deferred |
| `sun_path` length: the mounted socket path exceeds 108 bytes inside the container | Low | Medium | Mount the socket directory at a short fixed path inside; check the length at launch |
| `docker exec -e NAME` exposes values through `/proc` of the exec | Medium | Low | Values live only for the exec; documented as the same exposure as a local agent's environment |
| MOD-132's prepare assumes a run root that does not fit a volume layout | Low | Medium | M1 fact-checks `ChannelTargets` against the container's paths before planning |
| Containers leak after a crash of the driving htui | Medium | Low | Label by run id; recovery sweep removes containers of finished or reset runs |
</content>
</invoke>
