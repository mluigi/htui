# MOD-44 - Container execution environment (done, 2026-11-24)

**Requirements:** `R-BOX-1..3`, `R-AGT-5`, `R-AGT-6`, `R-AGT-9`, `R-SEC-2`, `R-MCP-1`, `R-NF-1`, `R-NF-2`.
**Origin:** ANA-16 (§8 item 5); ANA-42 §7.2-§7.4 (driven targets; the `R-NF-2` amendment, `dockerd` opt-in per
target, accepted on §8 Q4 and written by MOD-130); MOD-132 (the `TargetOps`/`TargetChannel` seam this item fills for
`docker exec -i`); MOD-130 M3 Q2 and MOD-43 M1 Q2 (pre-enqueue tag filters on the target box).

**Artifacts:**
- PRD: `.claude/prds/mod-44-container-execution.prd.md` (D1-D4; three milestones, all complete).
- M1: `.claude/plans/mod-44-m1-container-channel-and-box.plan.md` and briefs (P1-P18).
- M2: `.claude/plans/mod-44-m2-agents-in-the-container.plan.md` and briefs (P19-P36).
- M1+M2 review: `.claude/plans/mod-44-m1-m2-review.md` (areas A, O, C; R1 closed).
- M3: `.claude/plans/mod-44-m3-a-person-can-start-one.plan.md` and briefs (P37-P51; re-fact-checked 2026-11-24
  against `dbc5db79`, see its "Amendments" section).
- M3 review: `.claude/plans/mod-44-m3-review.md` and briefs (areas S, E; R1 closed).

All three milestones were built on `hr/MOD-44` in an hr sandbox; M1+M2 were merged on main as `657bfc5a`.

## What the maintainer can do now

**Add a docker target (M3).** Settings › Targets (the 14th section, after Catalogue) lists this box's targets with
their status and why. `n` adds a docker target from a name and an image, `p` probes it (off the UI thread, one probe at a
time per process; `probing…` in the row; the outcome in the section's notice and the status line), and `d` retires it
after a y/n question that names the kept `htui-home-<id>` logins volume. The selected target shows its kind, image,
digest, status and why, its container box, parent, last probe, the agents the probe found, and for each agent that is
not logged in the exact `docker run --rm -it … --entrypoint sh <image> -l` command, drawn full width and broken only at
spaces so it can be copied (D4). Keys are `settings.targets.probe`/`retire` plus the house form keys, all in `keys.toml`.

**Pick it, and be warned (M3).** The Workspaces target picker shows each target's status; a runnable target that is not
`ready` carries its why before it is chosen and a warning in the tab's notice when it is saved.

**Run there (M1, M2).** A run whose cascade names a docker target creates one container per run as this box's UID/GID
(labels `htui.box`, `htui.role`, `htui.run`, `htui.server`), clones into it, runs every step's agent through
`docker exec -i` with per-exec secrets and the MCP relay mounted (`/opt/htui/mcp.sock`, helper at
`/opt/htui/bin/htui`), runs `command_run` in the container, and collects back (`collect branch`; `b` in the Runs pane).
Cancel and kill remove the container; a sweep removes run containers whose run is gone. Agent logins live on the
target's named home volume; the container never holds the DSN.

**Admission follows the target (M3).** Auto mode's admission, the queue overlay's "missing tags" and the Backlog's
"ready here" judge each item on the box its target runs on, through one cascade shared with `enqueue_with`
(`htui_orch::target::resolve`). An item that needs no tag is not resolved (its answer is the same on every box).
Offline, "ready here" judges on this box as before. The walk's agent candidates, resume re-resolve, the prompt's box
section and the `box_profile` MCP tool follow the run's target box; leases, adoption, notes, gates and command records
stay on the driver.

**`collect_confirm_paths` (M3, Q-1).** A project-only setting in Settings › Prompt: extra relative paths a collect of a
container run asks to confirm before they reach this box (comma-separated in the editor; validated: relative, no `..`,
no duplicates, at most 64).

Guide: `docs/htui-docker.md` (prerequisites, the image, a reference Dockerfile, adding/probing/retiring, logging in,
what a run does, cleanup, troubleshooting by sentence).

## What was built

### M1 - The container channel and box (`52f9daa8`..`995331da`)

Migration `0053_target_image_digest`, cache `0016`; `record_target_probe`; `DockerChannel` (a `TargetChannel` over
`docker exec -i`); a per-run `DockerHost`; `htui child-probe` (the probe inside the image, through this build's own
binary as helper); `TargetOps::{open, release, held}`; `sweep_run_hosts`. Gate green 10,669/10,669.

### M2 - Agents in the container (`ef3fb806`..`3f50f3c8`)

The launch decorator (`docker exec -i`, adapters unchanged), the relay mount, `ChannelIsolator` (in-place and divided
runs), tree snapshots for excerpts, `command_run` in the container through `PlacedShell`, `docker` runnable on Linux
(`RUNNABLE_KINDS`), and production wiring (`production_targets`, `RunRuntime::with_docker_cli`, `run_host_sweep`).

### M1+M2 review R1 (`ec317486`..`a460d8f3`)

Highs fixed: `A-H1`, `O-H1`, `O-H2` (promote-to-chat refused on driven runs), `C-H1` (the `htui.server` label from
`pg_control_system()` + `current_database()`). Mediums fixed except `A-M5`, rejected with a live pin. The `keyring`
crate moved to pure-Rust `async-secret-service`/`async-io`, so the helper needs no `libdbus-1.so.3` in a container;
`docker_live`'s default image became `buildpack-deps:resolute-scm` (glibc 2.43). Verified on the host at `a460d8f3`:
`docker_live` 21/21 and the full gate (10,812/10,812, Postgres and Qdrant).

### M3 - A person can start one (`adbac530`..`a33a8050`)

- T1 `adbac530`: `SettingKey::CollectConfirmPaths` (19 keys), `SettingKind::PathList`, the Settings › Prompt row.
- T2 `16165b31`: `DockerLocator::{new, to_value}`, `DockerHost::on_this_box` (one place that finds the user, docker
  and the helper; `DockerProgram` and `no_helper` moved to `htui_agent::docker`, re-exported from `htui-orch`),
  `login_hints_for`.
- T3 `85c71aad`: `target_settings` (read, add = create + attach with rollback, retire with CAS), `StoreRequest::{Targets,
  AddDockerTarget, RetireTarget}`.
- T4 `9370f02f`: `StoreRequest::ProbeTarget` served by the agent runtime (one slot, refusals before spawning, reply
  once), `AgentRuntime::with_docker_cli`, one `#[ignore]`d live case.
- T5 `3e4fb0ec`: the section and its keys (catalogue 273 → 275, contexts 57 → 58, `DECLARED` 126 → 129).
- T6 `b0f36285`..`355d5ac7`: the picker's status and warning; `TargetKind::Docker.owner()` is `MOD-184`.
- T7 `d6edc75c`..`b77e5714`: `target::resolve::{cascade, target_boxes, ready_on_targets}`; `cascade_target` delegates.
- T8 `2e69e6c8`..`788688e2`: `GraphSource::box_profile`, `ToolScope.work_box_id`, the walk's reads on the target box;
  `CASES` 338 + 6; the `PromoteDriven` comments name MOD-186.
- T9 `a33a8050`: `docs/htui-docker.md`, README, `docs/htui-worker.md`, `docs/htui-mcp.md`.

The plan was re-fact-checked on 2026-11-24 after M2, MOD-117 and MOD-118 merged (`8891a70c`): 21 anchors and counts
amended; the form uses the house `FORM_FIELDS` instead of two per-section acts; chat on a driven run, which M2 had
deferred to M3 in code, was re-deferred by the maintainer to MOD-186.

### M3 review R1 (`83f30715`..`cd3bb4d2`)

No critical or high. Area S: the login command is copyable (S-M1); each probe names its container
`htui-probe-<id>-<suffix>` so two processes cannot remove each other's (S-M2); a write whose follow-up read fails is
reported as applied; another box's `local` target names its host; a stored non-list opens the path editor empty; an
image starting with `-` is refused; a probe keeps its reason when its record fails; the probe outcome is the section's
notice, and never replaces an open retire question (verifier repair `6974840e`). Area E: one cascade (`place` calls
`cascade` through a caching adapter, E-M1); untagged entries are not resolved (E-M2); "ready here" reads missing tags per
target box; a row whose target fails to resolve keeps its admission order; tests for offline "ready here", the scope-row
level, read counts and the second-machine negative case. Verifier lows fixed on the main thread (`cd3bb4d2`): the live
probe checks find probe containers by label. Gate on `cd3bb4d2`: PASSED, 11,155/11,155.

## Deferred

From the M1+M2 review, for the maintainer: `A-L3`, `A-L7`, area A verifier's two lows (`.killed` marker debris in the
container's `/tmp`; `htui-exec: started` kept in a placed session's `stderr_tail`), `O-L3`, `O-L5`, `O-L6`, `O-L7`
(project MCP specs in containers), `C-L2`, lane M2 T1 (`tests/it/placement.rs`), lane M2 T8 (`repo_box_path`
fallback in `fake.rs`). Residual by design (M3 P47): `Kit::driver`'s switched-off check reads this box's agent row, so an
agent switched off here but on in the container is refused at spawn.

Follow-ups filed: MOD-184 (Windows hosts), MOD-185 (install an agent into a container target), MOD-186 (chat with a
step of a container run).

## Owed on the host

- `cargo nextest run -p htui --all-features --run-ignored only -E 'test(/^docker_live::/)'` (M3 adds
  `tui_probe_of_a_real_image_is_ready`; its and M1's probe checks now find containers by label), with
  `HTUI_TEST_DOCKER_IMAGE` a glibc image with git, or the default.
- The merged-tree Postgres gate after `scripts/hr collect MOD-44`.
- The Windows build (non-Linux paths: `not_linux()` refusals, the per-OS `owner()` pins).
