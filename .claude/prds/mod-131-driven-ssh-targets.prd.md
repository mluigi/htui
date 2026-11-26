# MOD-131 — Driven targets over ssh: ssh and remote-docker launch, relay tunnel, remote bootstrap

> Routed as **PRD** by `/handoff-run MOD-131` (C2, C3 and C4 fired). Ultracode recommended for implement;
> accepted. Contract: `R-ORCH-15`, `R-AGT-11`, `R-AGT-5`, `R-SEC-2`, `R-BOX-4` (and `R-AGT-9`, `R-AGT-10`,
> `R-NF-2` as amended 2026-11-14). Design: `docs/ANA-42.md` §7.2-§7.4, §7.6 (all six §8 decisions accepted
> 2026-11-14), §9. Neighbours: MOD-130 (done: target record, cascade, refusals), MOD-132 (done: `TargetChannel`,
> `prepare · <target>`, `collect branch`), MOD-44 (done: the docker channel, decorator, relay mount, probe through a
> channel, Settings › Targets), MOD-117 (done: driven runs with components refused), MOD-179 (done: `ToolPlan`
> installer), MOD-185 (container install, open), MOD-187 (components on a driven run, open), MOD-177 (reader
> admission, open), MOD-184 (Windows container targets, open), MOD-108 (git credentials on a box, open).

## Problem

An item can be bound to an `ssh` or `ssh_docker` target (MOD-130), and MOD-44 runs agents in a container on this box
through a `TargetChannel`, a launch decorator and a mounted relay. Nothing reaches another machine: `ssh` and
`ssh_docker` are `Planned`, `TargetKind::owner()` answers `MOD-131`, every run start refuses them, and Settings ›
Targets can add only a docker target. The maintainer can't give an item a bigger or differently equipped machine,
or a remote docker host, without moving htui itself there. Until this item lands, `R-ORCH-15`'s ssh and remote-docker
kinds are labels.

## Evidence

- `RUNNABLE_KINDS` is `[Local, Docker]` on Linux; `Ssh | SshDocker => Some("MOD-131")`
  (`crates/htui-core/src/model/target.rs:54`, `:388-392`).
- `run_start_refusal` refuses any non-`local` target whose bound or host box is a machine other than this one
  (`BoundElsewhere`, `target.rs:283-330`). An ssh target's box is the remote machine itself, so the rule must change
  for the driven remote kinds (D1).
- MOD-44 left the reusable pieces named in the HANDOFF entry: `htui_agent::docker::{cli, channel, testkit}`,
  `box_probe::child`/`htui child-probe`, `placement::LaunchDecorator`/`RemoteStop`, the relay mount and its
  stale-socket recreate, `RunHost`, `TargetOps::{open, release, held, place}`, `ChannelIsolator`, `TreeSnapshots`,
  `PlacedShell`, the Settings › Targets add form and `target::resolve`.
- **Spike, 2026-11-24, in this sandbox** (OpenSSH 9.6p1 client and a user-level sshd, `.claude/prds/mod-131-spike/spike.sh`):
  - `ssh -T -R <remote.sock>:<local.sock>` forwards a Unix socket; a client on the remote reaches the local listener.
    The remote socket is created `0600` (sshd's default `StreamLocalBindMask 0177`).
  - A second session per ControlMaster adds its own `-R`; it works through the mux.
  - The remote socket **outlives the session**, and with sshd's default `StreamLocalBindUnlink no` the next bind on
    the same path fails (`remote port forwarding failed for listen path`, exit 255 with `ExitOnForwardFailure=yes`).
    The same failure answers a missing remote directory.
  - A remote path over the `sun_path` limit is rejected by the client at parse time (`Bad remote forwarding
    specification`).
  - A stdin preamble (lines, a blank line, then the payload) reaches a remote reader intact.
  - **SIGKILL of the local `ssh` client leaves the remote process running** (no pty under `-T`); a recorded process
    group killed by a second exec (`kill -TERM -- -<pgid>`) is gone.
- The sandbox has no `ssh`, `sshd` or `docker`; live tests run on the host (as MOD-44's `docker_live`).

## Users

- **Primary**: the maintainer, on a Linux box, who wants an item's agents to work on another Linux machine they reach
  by `ssh` (a bigger box, a box with a GPU or a different toolchain), or in a container on that machine's docker, and the
  branch to come home through MOD-132's collect.
- **Not for**: macOS or Windows hosts, or a remote whose OS or CPU differs from this box (D3, follow-up). Enrolled boxes
  (MOD-47). A remote treated as a security boundary against a hostile agent.

## Decisions

From the item text and accepted analyses (not re-asked):

- **The executor stays on this box** (ANA-42 §7.2): lease, recorder, MCP host and permission poller run here; the
  agent is a remote child behind a launch decorator (`ssh -T host --`; `docker exec -i` on the remote's docker),
  adapters unchanged (`R-AGT-5`). `target_box_id` is the remote (or its container), `executing_box_id` is the driver.
- **The relay rides a forwarded socket** (ANA-42 §7.3, 6.3 A; spike above): a per-session socket on the target,
  forwarded to this box's listener; the token reaches the remote child by a **stdin preamble**, never argv or a file;
  the relay protocol and `RELAY_VERSION` are unchanged.
- **The helper is this box's `htui`, uploaded** (ANA-42 §7.6): shipped over the channel to a per-version path on the
  target, never downloaded there.
- **Secrets are resolved here and injected** (ANA-42 §7.4): through the same stdin preamble, turned into the agent's
  environment by the helper; never argv, never a file; `R-SEC-2` unchanged. The target never holds the DSN or any
  `HTUI_OWN_ENV` value.
- **Code goes in and out by bundle** (ANA-42 §7.5, MOD-132): prepare seeds a push-disabled clone under a run root on
  the target (`~/htui-runs/<item>`, or the remote container's volume), step worktrees live inside it and are registered
  as the target box's checkout, and collect brings the branch home. No credentials are copied (git credentials on a
  remote are MOD-108's).
- **Driven runs with workspace components stay refused** at prepare (MOD-117 Q-A) until MOD-187.
- **The code-context reader on a target** (ANA-39 §7.5) is whatever the target has; its admission is MOD-177's. Excerpts
  come from tree snapshots over the channel, as for docker (MOD-44 M2).

Maintainer answers (2026-11-24, this PRD):

- **D1 — Any box that reaches it drives it.** An `ssh` or `ssh_docker` target is not tied to the box that added it:
  any htui box may start a run on it, using that box's own ssh configuration, keys and `known_hosts`. Reachability
  from the driving box is checked at prepare, and a failure there is a distinct, reported "target unreachable from
  `<box>`" refusal, not a provider failure (`R-SEC-4`). `BoundElsewhere` no longer applies to these kinds. A probe
  records which box probed it, so a status read on another box says where the probe came from.
- **D2 — In-app install as well as printed login.** The probe reports each agent missing or not logged in on the
  target. A missing agent can be installed **in-app through the channel**, using MOD-179's installer, as a permission card
  (`R-AGT-11`), then re-probed. Login stays a printed command (`ssh -t <host> …` / the container's equivalent), copyable as
  in MOD-44 D4 (`R-AGT-9`: htui never handles the login).
- **D3 — Linux to Linux, same CPU architecture.** The driving box and the remote are both Linux with the same arch and
  a libc that runs this box's `htui`. Anything else is refused at probe with a sentence naming the mismatch. macOS and
  Windows hosts and cross-arch remotes are a follow-up item filed at close-out.
- **D4 — A server that refuses forwarding is refused at probe.** The probe tests stream-local forwarding; an sshd that
  refuses it (`AllowStreamLocalForwarding no`, `DisableForwarding yes`) makes the target `unreachable` with that
  setting named. The relay over the exec stream (ANA-42 6.3 C) stays a follow-up, shared with MOD-184.

Defaults taken (no question; the plan may refine them):

- htui runs the system `ssh` non-interactively (`BatchMode=yes`, `ExitOnForwardFailure=yes`) under the user's own
  config and `known_hosts`; an unknown host key is a refusal telling the person to connect once by hand. Agent forwarding
  is off unless a per-target opt-in says otherwise (ANA-42 §7.6).
- One connection master per driver and target carries the sessions of a run.
- Per-session socket paths are unique, length-checked against `sun_path` before launch, and removed at session end;
  prepare sweeps stale ones.
- A dropped link is a failed turn that resumes through the driver's existing path (ANA-42 §7.2, §9); the orphaned
  remote process group is killed by its recorded id on the next exec or at release.
- The run root is removed when the run ends, is cancelled, or is swept, as a docker run's container is.

## Hypothesis

We believe **an `ssh -T` target channel and launch decorator, with the relay forwarded per session, secrets and token by
stdin preamble, the helper uploaded, the remote probed, and agents installed in-app** will **let the maintainer run an
item's agents on another Linux machine, or in a container on its docker, and collect the branch** for **the maintainer
on Linux**.

We'll know we're right when **an item whose project names an ssh target runs end to end from a Linux box: prepare
reaches the remote, uploads the helper, seeds the clone; every agent step works in a worktree there and reaches htui's
MCP tools through the forwarded socket; the run waits at `collect branch`, `b` brings the branch home; after a cancel or
a dropped link, no agent process of the run is left on the remote; and the same holds for an `ssh_docker` target** —
with every local and docker-here run unchanged.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| End to end, ssh | Prepare, ≥2 agent steps in worktrees on the remote, collect, integrate | `#[ignore]`d live ssh test on the host against a local sshd; engine tests over a fake `ssh` CLI in the sandbox |
| End to end, ssh_docker | Same, in a container on the remote's docker | `#[ignore]`d live test on the host; fake-CLI engine tests |
| Agents unchanged | ACP and CLI adapters run through the ssh decorator with no change to any agent row | Adapter tests with the decorator; agent registry diff empty |
| No process left | After cancel, run end and a killed local `ssh`, no process of the run remains on the remote and no socket file under the run's socket dir | Live test; fake-CLI argv tests of the kill sequence |
| Secrets | A run secret is in the agent's environment and not in the remote argv (`ps`), any remote file, or this box's `ssh` argv; DSN and `HTUI_OWN_ENV` never reach the remote | Live test; unit tests of the preamble and argv |
| Relay | An agent on the remote calls an htui MCP tool and gets an answer; a mismatched `RELAY_VERSION` is refused as today; a stale socket from a dead session does not block the next | Live test; relay tests |
| Probe | Probing fills the remote box's `os_family`, tags, tools and `agent_box` rows, records the probing box, and sets `probed_at` or `probe_error`; OS/arch mismatch (D3) and refused forwarding (D4) are named refusals | Probe tests over the fake CLI; live probe |
| Drivers | A second box starts a run on the same ssh target; a box that cannot reach it is refused at prepare with "unreachable from `<box>`" | Engine tests with two boxes; model tests of `run_start_refusal` |
| Install | A missing agent is installed on the target in-app behind a permission card and the re-probe finds it; login shows the exact command | Installer tests over the channel; `insta` snapshots |
| Creatable | Settings › Targets adds an ssh and an ssh_docker target (kind choice), probes and retires them; every key is in `keys.toml` | `insta` snapshots; key catalogue |
| Local unchanged | Every local and docker-here path behaves as before | The full gate; existing tests unedited except pinned counts |

## Scope

**MVP** — the ssh `TargetChannel` (`ssh -T`, non-interactive, connection master per driver and target, transport
failures as errors, remote group kill on deadline); helper upload and version check; the probe through the channel,
with the remote box row on first probe, the probing box recorded, and the D3 and D4 checks; the ssh launch decorator
(stdin preamble for token and secrets read by the helper, process group recorded, kill-tree by group); per-session relay
forwarding with unique, length-checked, cleaned-up sockets; MOD-132 prepare and collect on a remote run root, step
worktrees registered as the remote's checkout, `command_run` on the remote; `ssh` and `ssh_docker` in
`RUNNABLE_KINDS`, `run_start_refusal` per D1; `ssh_docker` through the remote's docker with the forwarded socket and the
uploaded helper mounted into the container; in-app agent install through the channel (D2) and printed login; the
Settings › Targets kind choice and ssh fields; docs and HANDOFF notes.

**Out of scope**

- **macOS and Windows hosts, cross-arch or non-Linux remotes** — D3; follow-up filed at close-out.
- **Relay over the exec stream** (ANA-42 6.3 C) for servers without forwarding — D4; follow-up, shared with MOD-184.
- **Git credentials and agent forwarding by default on a remote** — MOD-108; agent forwarding is an opt-in per target.
- **Components on a driven run** — MOD-187 (the refusal stays).
- **Reader admission on a target** — MOD-177.
- **In-app login** — MOD-105 (login is a printed command).
- **Installing into a docker-here container** — MOD-185, which the channel installer of D2 should make mostly wiring;
  noted on MOD-185 at close-out.
- **Chat with a step of a driven run** — MOD-186.
- **Enrolled boxes** — MOD-47.
- **Cached preparation, a static relay-only helper** — deferred (ANA-42 §9).

## Delivery Milestones

<!-- Status: pending | in-progress | complete -->

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | The ssh channel and the remote box | A person adds an ssh target in Settings › Targets and probes it: htui reaches the remote non-interactively, uploads its helper, checks OS/arch and forwarding, and fills the remote box (tags, tools, agents, login commands). MOD-132's prepare and collect run against a remote run root. | complete | `.claude/plans/mod-131-m1-ssh-channel-and-remote-box.plan.md` |
| 2 | Agents run over ssh | Agent sessions launch through the ssh decorator with token and secrets by stdin preamble, in worktrees on the remote, reach htui's MCP tools through a per-session forwarded socket, and leave nothing behind on cancel, end or a dropped link. `ssh` is runnable from any box that reaches it (D1). | complete | `.claude/plans/mod-131-m2-agents-run-over-ssh.plan.md` |
| 3 | Remote docker | An `ssh_docker` target runs a per-run container on the remote's docker with the forwarded socket and helper mounted, end to end as docker-here does. | complete | `.claude/plans/mod-131-m3-remote-docker.plan.md` |
| 4 | Install on a target | A missing agent on an ssh or ssh_docker target is installed in-app through the channel behind a permission card and re-probed (D2); docs, HANDOFF notes, the follow-ups filed. | complete | `.claude/plans/mod-131-m4-install-on-target.plan.md` |

## Open Questions

- [x] D1-D4 answered by the maintainer on 2026-11-24 (above).
- [ ] **Where the probing box is recorded** (D1): a target column, a locator field or a probe record. TBD in the M1 plan
  against MOD-130's schema and the "names and locators, never values" rule.
- [ ] **Box identity of a remote that already is an htui box** (fingerprint match on probe): reuse the existing box row
  or create a new one. TBD in the M1 plan from `box_probe` and MOD-43's box registration.
- [ ] **`ssh_docker` reach:** a docker context on this box (`docker --context X`, ANA-42 §7.2) or the remote's `docker`
  CLI run through the ssh channel. The relay socket and helper must exist on the remote host for the bind mount either
  way. TBD in the M3 plan; the second needs no docker CLI on this box.
- [x] **Which MOD-179 install sources work on a remote** (npm prefix, mise, archive into the remote home) and what
  needs root (out). Answered in the M4 plan, P50-P53 (2026-11-26): MOD-20's registry pipeline, archive downloaded
  and verified on this box, uploaded and unpacked there by `htui target-install`; nothing needs root; npm/mise routes are
  MOD-105's.

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| The hr sandbox has no `ssh`, `sshd` or `docker` | Certain | Medium | Fake `ssh` CLI tests (as MOD-44's fake `docker`); a user-level sshd from extracted debs worked for the spike and may back an `#[ignore]`d live module; `ssh_live` owed on the host |
| Killing the local `ssh` leaves the remote agent running (spike) | Certain | High | The helper starts the agent in its own process group and reports its id; kill-tree and release kill it by a second exec; prepare and release sweep recorded groups |
| Stale forwarded sockets block the next bind (spike) | High | Medium | Unique per-session paths, removed at session end; a prepare-time sweep; never depend on the server's `StreamLocalBindUnlink` |
| D1: probe status read on another box than the one that probed | Medium | Low | Record the probing box; reachability re-checked at prepare by the driving box |
| A host key prompt or password prompt hangs a non-interactive run | Medium | Medium | `BatchMode=yes`; a refusal that names the first manual `ssh` |
| The remote's libc cannot run this box's `htui` | Medium | Medium | The probe runs the uploaded helper's `--version` and refuses with the cause (D3) |
| Upload of the full `htui` binary as helper over a slow link per version | Medium | Low | Upload once per version and content hash, reuse across runs |
| Driving several sessions over one connection master: a master death fails them all | Low | Medium | A dropped master is a failed turn per session; the next exec restarts the master |
