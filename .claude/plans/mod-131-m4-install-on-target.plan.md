# Plan: MOD-131 M4 — Install on a target (ssh, ssh_docker)

**Source PRD**: `.claude/prds/mod-131-driven-ssh-targets.prd.md`
**Selected Milestone**: 4 — Install on a target
**Complexity**: Large
**Status**: complete (2026-11-26, `cd6c9479..3ebe96cc`; review fixed in F1-F2); planned (2026-11-26), against `a1ee55c0` (M3 merged: `60345079..4d532893`); fact-checked and amended the same day (A1-A11; A12 from F1); OQ-1..OQ-4 answered by the maintainer (2026-11-26: the recommended answer each).
**Routing**: PRD path (C2, C3, C4), ultracode for implement, run by `/handoff-run MOD-131` in the `hr/MOD-131`
sandbox, which has **no `ssh`, `sshd` or `docker`**. Sandbox tests use M1's fake ssh
(`htui_agent::ssh::testkit::FakeSsh`) and, for ssh_docker, its `docker` shim over MOD-44's fake docker
(`htui_agent::docker::testkit::FakeDocker`, M3 P47), with this build's real `htui` (`CARGO_BIN_EXE_htui`) as the
uploaded helper in the `htui` crate's tests, and a local fixture registry and archive server (as
`crates/htui/tests/it/install.rs` has). The live cases (T8) are written and compiled here (`--no-run`) and **owed on
the host**.

**Numbering.** M4's decisions are **P50–P65**. P1–P14 are M1's, P20–P34 M2's, P35–P49 M3's (their plans:
`.claude/plans/mod-131-m{1-ssh-channel-and-remote-box,2-agents-run-over-ssh,3-remote-docker}.plan.md`); MOD-20's are
written `MOD-20 Dn`, MOD-179's `MOD-179 Dn`.

## Open questions

All four answered by the maintainer on 2026-11-26: **the recommended answer each** (OQ-1 yes, OQ-2 no, OQ-3 refuse
with a note on MOD-105, OQ-4 stay out). The text below is kept as the record.

- **OQ-1 — Is the consent pane in Settings › Targets the "permission card" of D2 and `R-AGT-11`?** R-AGT-11 speaks of
  the global htui agent (MOD-121, open), which does not exist yet; today every install's permission is the TUI consent
  pane (MOD-20 D12: `y` accepts exactly the plan shown). **Recommended: yes.** The pane shows the target, the remote
  install directory, the archive, the digest, the licence and the disk, and `y` sends that plan back unchanged
  (P58, P60). MOD-121's future "install on a remote box" tool asks for permission with the same
  `TargetInstallPlan`/`TargetInstallConfirm` pair; a note goes on MOD-121 at close-out.
- **OQ-2 — Code-context tools (MOD-179 `ToolPlan`: Gortex, Serena, …) on a target: in M4?** D2 says "a missing
  **agent**". ANA-39 §7.5 puts the reader on a target behind MOD-177 (reader admission, open). **Recommended: no.**
  M4 installs agent adapters only; a note on MOD-177 says the channel installer (P51) is the route for a tool's
  archive, and that a manager route on a remote is a command through the channel.
- **OQ-3 — Agent rows that declare no install source (`claude`, `claude-cli`) on a target.** No row but `agy`
  declares `discovery.install` (P50); the claude rows' npm/mise routes are MOD-105's. **Recommended:** the agents
  list marks such a row "no in-app source", `i` on it answers MOD-20's `PlanError::NoSource` sentence, and the
  login hint stays the way to reach the remote. MOD-105 gets a note that its routes must run through the target
  channel too.
- **OQ-4 — Docker-here targets (MOD-185).** The PRD keeps them out; P57's install container makes them wiring (a
  local `DockerHost` instead of a remote one). **Recommended: stay out**; the close-out note on MOD-185 names the
  wiring.

## Summary

1. **Which installer.** Agents are installed by MOD-20's registry pipeline (`install::plan`, `install::run::install`);
   MOD-179's `ToolPlan` installs Toolbox tools, not agent rows. M4 reuses MOD-20's pipeline and MOD-179's shared
   seams (the one install claim, the install frames, stream ownership, re-probe as the whole probe) (P50).
2. **The route.** The archive is **downloaded and verified on this box**, uploaded over the target's channel into the
   remote install root's `.staging/`, and unpacked, promoted, kept or rolled back there by the uploaded helper's new
   hidden verb `htui target-install`, which runs MOD-20's pipeline from step 2 on. Nothing needs root (P51–P53, P55,
   P56).
3. **Where it lands.** ssh: the login's own install root (`~/.local/share/htui/agents`), which the child probe and
   every session there resolve the same way. ssh_docker: a throwaway install container of the image over the
   target's home volume `htui-home-<id>`, so the tree lives in `/home/htui/.local/share/htui/agents`, which the probe
   container and every run container mount (P53, P57).
4. **The plan and the card.** The pre-flight reads the remote root's facts through the verb, then the registry and the
   `HEAD` here; Settings › Targets lists a target's agents (`a`), plans one (`i`), shows the consent pane, runs it
   (`y`), streams progress, cancels (`x`) (P54, P58, P60).
5. **Re-probe and verdict.** The install ends with the **whole target probe** (M1/M3's, recorded by this box); what
   the agent reads afterwards is that probe's row (`R-AGT-6`) (P59). Login stays printed (P61).

## Shared decisions

Every brief carries this section.

### From the PRD and its neighbours

| D | What M4 does with it |
|---|---|
| D1 | Any box installs on an ssh or ssh_docker target: the worker never asks the binding's box (as `probe_target`, `agent_worker.rs:2357-2370`). Every remote call uses this box's ssh client, config and `known_hosts`. |
| D2 | P50–P61: in-app install through the channel, a consent pane, the whole target re-probe; login printed. |
| D3 | The install site re-checks the platform (`ssh::probe::platform`) and the helper's `--version` before anything is uploaded, so a remote of another OS/arch is refused with M1's sentence. The registry platform key is the helper's own `platform_key()` (same build). |
| D4 | Not touched: an install opens no forward. |
| PRD defaults | `BatchMode=yes`, the control master for every exec (M1 P2). |
| MOD-20 | Reuse, never copy: `plan` (split into row checks, root facts and `plan_from`, P54), `stage_and_promote`/`install` (an uploaded-archive source, P56), `Layout`, `Manifest`, `consent_lines`, `ManualSteps`, `InstallError`, `InstallOutcome`. Every MOD-20 guarantee holds on the remote: nothing the glob resolves exists before the promote; the probe decides; a failed install never costs the working version. |
| MOD-179 | Reuse: the one install claim (`InstallSubject`, `claim_is_free`), `InstallFrame`'s shared frames and `InstallCancel`, stream ownership both ways (M2-D4), the re-probe as the whole probe (D4). Not used: `ToolPlan`/`ToolSource` (OQ-2). |
| MOD-44 / M3 | Reuse: `DockerHost` over ssh (`DockerCli::over_ssh`), `read_identity`, `home_volume`, `HOME_DIR`, `HELPER_PATH`, `create_argv`'s `HOME`, the probe container's start and removal (generalised, P57), `helper_runs`. |
| M1 / M2 | Reuse: `SshHost::on_this_box`, `channel_for`, `ensure_helper` (upload once per version), `StdinFrom::File` for uploads, `probe_one_ssh_target`/`probe_one_ssh_docker_target` for the re-probe. |
| R-AGT-5 | No agent name in code: every coordinate is the row's `discovery.install` and the registry document. |
| R-AGT-6 | The verdict is the re-probe's recorded row (P59); the remote pipeline's own probe only decides keep/roll back. |
| R-AGT-9 | Login stays the printed command (P61). |
| R-AGT-10 | Digest verified before any byte leaves this box; "none published" told before the download (MOD-20's consent wording); licence shown. |
| R-SEC-2 | The verb's input holds the plan, the agent row and the box's rows, the same data `child-probe` already sends; no secret, no `HTUI_OWN_ENV` value, no DSN. Values never in argv. |

### Decisions this plan takes

- **P50 — the installer is MOD-20's registry pipeline.** Evidence: `InstallPlan` is keyed on an `AgentId` and the
  row's `discovery.install` (`install/mod.rs:301-361`, `install/plan.rs:71-87`); its one source is
  `InstallSource::AcpRegistry` (`plan.rs:75-77`, `launch.rs:167`). MOD-179's `ToolPlan` is keyed on a seed
  key of `install/tool/tools.json` (box tools, `docs/decisions/mod/mod-179.md` D-A, D3) and has no agent row. Of the
  seeds only `crates/htui-core/seeds/agent_agy.json:51` declares `discovery.install` (`antigravity-acp`, a
  `.par` archive per platform); `agent_claude.json`/`agent_claude_cli.json` declare none (MOD-105, open). So
  "MOD-179's installer" in D2 reads as the installer family: MOD-20's pipeline for the bytes, MOD-179's claim, frames
  and stream rules for the worker and UI.
- **P51 — the route: download and verify here, upload, unpack there.** For a confirmed `TargetInstallPlan`:
  1. **Here**: `fetch::download` into a private scratch directory (`tempfile`), `Downloading` frames, then
     `fetch::verify_digest` against the published digest (`Verifying`). A mismatch fails with nothing sent.
  2. **Upload** (`Uploading`, P56): one exec through the site's channel, `sh -c UPLOAD_ARCHIVE_SCRIPT htui-up
     <path>`, stdin `StdinFrom::File` of the download, to `<root>/.staging/<id>-<version>-<nonce>.archive`
     (`Layout::staging_archive`, the file MOD-20's own download writes; swept after `STAGING_MAX_AGE` if
     abandoned). `UPLOAD_ARCHIVE_SCRIPT` = `d=${1%/*}; mkdir -p "$d" || exit; t="$1.part.$$"; trap 'rm -f "$t"'
     EXIT; trap 'exit 1' HUP INT TERM; cat >"$t" && mv -f "$t" "$1" && trap - EXIT` (M1's `UPLOAD_SCRIPT` without
     the `chmod`, `ssh/host.rs:81-84`).
  3. **There**: `<helper> target-install` with a `TargetInstallInput::Install` on stdin (a scratch file) and its
     report to a capped file: the verb hashes the uploaded file, refuses one that does not hash to the digest
     computed here (`upload_corrupt`: a killed client can leave a short file that `mv` still promotes), then runs
     MOD-20's pipeline from step 2 (verify against the published digest, unpack with MOD-20's archive rules, set
     aside, promote, the glob check, its own `probe_agent`, keep or roll back, retention, manifest).
  Rejected, with evidence: **fetching on the remote** (the plan's `HEAD`, cache and digest were read here; the remote
  may have no route out or another proxy; ANA-42 §7.6 keeps every download on this box, as the helper's); **`tar`/
  `unzip` on the remote** (a dependency the probe does not check, and MOD-20's zip-slip and `cmd` rules live in
  `archive::unpack`); **a package manager there** (no agent row declares one; MOD-105).
- **P52 — what needs root, what is refused.** Nothing in M4 needs root: the tree lands under the login's data
  directory (ssh) or the target's home volume (ssh_docker), as the login's user. Refused before anything is spawned,
  each with a sentence: a kind other than `ssh`/`ssh_docker` (`target_install_kind_refused`: docker names MOD-185,
  local names Settings › Agents); a retired target (`target_retired`); an unbound one (`target_not_bound`: probe it
  first); a row with no source (MOD-20 `NoSource`); the claim held; a target probe running. Refused by the site: D3;
  a helper that cannot run; on ssh_docker an install root outside `HOME_DIR` (P53). By the plan: MOD-20's own
  (`UnknownId`, `NotAvailable`, `Unsupported`, `BadCmd`, `Outranked`, `Disk` against the **remote** free space).
- **P53 — where the tree lands, and how the probe finds it.** The verb computes the root as every other helper verb
  does: `install_root(&ProbeEnv::host(cwd))` (`probe.rs:116-132`, `:204-218`), which is `$HTUI_AGENTS_ROOT` or
  `dirs::data_local_dir()/htui/agents`. `child-probe` builds the same `ProbeEnv::host` (`child_probe_cmd.rs:79`), so
  the seed glob `%HTUI_AGENTS_ROOT%/<id>/*/<cmd>` resolves the new tree at the next probe.
  - **ssh**: the exec runs in the login directory with the login's environment, as `child-probe` and
    `target-session` do, so the same root.
  - **ssh_docker**: an install container is made as the probe container is (`create_argv` sets
    `HOME=/home/htui`, `container.rs:546-547`; the home volume at `HOME_DIR`, `docker/probe.rs:181`), so the root is
    `/home/htui/.local/share/htui/agents`, on `htui-home-<id>`, which every probe and run container mounts
    (`container.rs:517`). An image whose `ENV` moves the root outside `HOME_DIR` (`XDG_DATA_HOME`,
    `HTUI_AGENTS_ROOT`) is refused at the facts step (`target_install_root_not_kept(image, root)`): the tree would
    go with the container.
  - `InstallConfig::root_override` never applies to a target: it is this box's test seam (`install/mod.rs:110-112`).
- **P54 — the plan on a target.** `install/plan.rs` splits `plan` without changing it:
  - `pub(crate) fn declared(agent) -> Result<Declared, PlanError>` (step 1 minus the root: `NoSource`,
    `NoGlobTool`; `Declared { id, tool, platform_args }`);
  - `pub struct RootFacts { root: PathBuf, platform: String, existing_versions: Vec<String>, manifest: Manifest,
    available_bytes: Option<u64> }` (serde), `RootFacts::read(env: &ProbeEnv, id: &str, disk_override: Option<u64>)
    -> Result<Self, PlanError>` (`NoRoot`; `Layout::existing_versions`, `Manifest::load`, `available_space`);
  - `pub async fn plan_from(installer, agent, facts: &RootFacts, now) -> Result<InstallPlan, PlanError>`: steps 2–7
    with the disk and manifest answers taken from `facts` (same order, same errors);
  - `plan(installer, agent, env, now)` = `declared` → `RootFacts::read` → `plan_from`; every existing
    `install` test stays green unedited.
  - `install::target::TargetInstallPlan { target: TargetId, target_name: String, place: String, plan: InstallPlan }`
    (serde); `consent_lines()` = `on      target <name> (<place>)` then `plan.consent_lines()` (whose `into` line is
    the remote directory). `place` is the ssh destination, or `image <ref> on <dest>`.
- **P55 — the verb `htui target-install`.** Hidden, as `child-probe` (`cli.rs:203-207`): one JSON input on stdin,
  one JSON line on stdout, no store, keyring, log file or network; never reaches Sentry; exits 2 refused, 1 failed.
  - `install::target`: `TARGET_INSTALL_PROTOCOL: u32 = 1`; `TargetInstallInput { protocol, request:
    TargetInstallRequest }`; `TargetInstallRequest::Facts { id: String } | Install { plan: InstallPlan, agent: Agent,
    box_id: BoxId, existing: Option<AgentBox>, nonce: String, sha256: String, now: DateTime<Utc> }`;
    `TargetInstallReport { protocol, answer: TargetInstallAnswer }` with `Facts(RootFacts) | Installed(RemoteInstallOutcome)
    | Failed { message: String }`; `RemoteInstallOutcome` = `InstallOutcome` on the wire without its rows
    (`Installed { record, version, dir, status, removed_versions, digest_changed } | Failed { record, version,
    status, stderr_tail, restored }`, `From<&InstallOutcome>`): the rows are written from the re-probe (P59).
  - `pub async fn serve_here(input: &TargetInstallInput, env: &ProbeEnv, tier2: &dyn Tier2, config: InstallConfig)
    -> Result<TargetInstallReport, String>`: the verb's whole body (testable in-process with an injected env); `Install`
    refuses a plan whose `root` differs from `install_root(env)` (`InstallError::PlanChanged`, MOD-20 H-16).
  - `crates/htui/src/target_install_cmd.rs`: `run()` reads stdin, `serve_here(…, &ProbeEnv::host(cwd),
    &SpawnTier2::default(), InstallConfig::default())`, prints the line; `TargetInstallExit::{Refused, Failed}`.
- **P56 — the pipeline from an uploaded archive.** `install/run.rs`:
  - `pub(crate) enum ArchiveSource<'a> { Download, Uploaded { nonce: &'a str, sha256: &'a str } }` on `ArchiveInput`;
    `staged` step 1 is `download_url` or `fetch::hash_file(&staging.archive)` followed by the driver-digest check;
    `Staging::with_nonce` names the entries with the upload's nonce; every later step unchanged.
  - `pub async fn install_uploaded(installer, job: InstallJob, upload: Uploaded<'_>, progress, cancel) ->
    Result<InstallOutcome, InstallError>`; `install` = the `Download` source, byte for byte today's.
  - `fetch::hash_file(path) -> Result<Downloaded, InstallError>` (sha256 on a blocking thread).
  - `InstallPhase::Uploading => "uploading"` (`install/mod.rs:227-243`); `phase_cell` prints it through `Display`
    (`agents/flows.rs:1093`), so `uploading…`.
- **P57 — the install site per kind** (`htui_agent::ssh::install`, new).
  - `pub struct InstallSite { channel: Box<dyn TargetChannel>, helper: String, place: String, container: Option<…> }`
    with `channel()`, `helper()`, `place()` and `async fn close(self)` (removes an install container; `Drop` removes it from a
    spawned task, as the probe's `Removal`, `docker/probe.rs:555-575`).
  - `pub async fn open(host: &SshHost, binding: &TargetBinding) -> Result<InstallSite, String>`, by kind:
    **ssh** — `probe::platform` (D3), `channel_for`, `ensure_helper`, `helper_runs`; **ssh_docker** — the same on
    the machine, `read_identity`, a `DockerHost::new(DockerCli::over_ssh(..), …, identity.user, <abs helper>)`,
    `ensure_home`, the image ID, then an **install container** `<install_name(target)>-<12 hex>` labelled
    `LABEL_ROLE=ROLE_INSTALL` (new, `docker.rs` beside `ROLE_PROBE`), started by the probe container's code
    generalised in `docker/probe.rs`: `pub(crate) async fn start_helper_container(host, target, image_id, name, role)
    -> Result<DockerChannel, String>` (`probe_in` uses it, behaviour unchanged); `helper_runs` in it.
  - Any other kind: `target_install_kind_refused` (P62).
- **P58 — the worker** (`crates/htui/src/agent_worker.rs`, `store_worker.rs`).
  - `StoreRequest::TargetInstallPlan { target: TargetId, agent_id: AgentId }` and
    `StoreRequest::TargetInstallConfirm { plan: Box<TargetInstallPlan> }`; `InstallCancel` unchanged (one claim).
    `InstallFrame::TargetPlan(Box<TargetInstallPlan>)` and `InstallFrame::TargetDone(Box<TargetInstallDone>)`.
    Names `target_install_plan`, `target_install_confirm`; routed with the install family (`store_worker.rs:3646-3651`,
    `:5129-5134`); the name pin (`:8833-8862`).
  - `InstallSubject::Target { target: TargetId, agent: AgentId }` (Display `agent <id> on target <id>`).
  - Refusals in the arm, before anything spawns, in this order: `install_config`; writer (`recording_writer`);
    `registered_box`; `claim_is_free`; `target_probe_running` → `TARGET_PROBE_RUNNING`; the target read (retired,
    kind, unbound, P52); the row (`row_for`, `declares_a_source`). `probe_target` (`:2317`) gains one refusal after
    `target_probe_running`: a target install holds the claim → `TARGET_INSTALL_RUNNING` (P62).
  - The plan task: `SshHost::on_this_box` (its failure is this box's, never written), `ssh::install::open`, the
    `Facts` exec, `plan_from` with `Installer::new`, `site.close()`; answers `TargetPlan`, a `Failed` with
    manual steps on a network failure, or a request failure (MOD-20's three shapes, `run_plan` `:5320-5369`).
  - The install task: the site again, P51's steps through `install::target::install_through(site, installer, job,
    progress, cancel) -> Result<RemoteInstallOutcome, InstallError>`, `site.close()`, then P59.
  - **Cancel**: observed during the download and the upload (the exec future is dropped, its partial file goes with
    the upload script's trap or the next sweep); once `target-install` runs it finishes (as MOD-20's post-promote rule)
    under `REMOTE_INSTALL_TIMEOUT` (= `COMMAND_TIMEOUT`, 30 min), and the stream reads `cancelling…` until it ends.
- **P59 — the re-probe and the verdict.** After the remote step (any outcome but a transport failure before the verb
  ran), the install task runs the **whole target probe**, exactly `ProbeTarget`'s body: `probe_one_ssh_target` or
  `probe_one_ssh_docker_target` (`agent_worker.rs:4529`, `:4716`) with a `TargetProbeArgs` built from the task's
  backend, writer, box and target (MOD-179 D4). Its rows and `record_target_probe` (`probed_by` = this box) are the
  only writes. The verdict is the agent's row on the bound box read back (`backend.agent_boxes(bound)`):
  `TargetInstallDone { target, target_name, agent_name, remote: RemoteInstallOutcome, verdict: Result<Option<ProbeStatus>,
  String> }` (`Err` = the re-probe's sentence). `TargetDone` goes after the record, so the section's re-read shows
  it. Notices (`TargetInstallDone::notice`): `<agent> <version> installed on <target> · <status>`, `… · the re-probe
  failed: <why>`, and MOD-20's failure shapes with "on <target>".
- **P60 — Settings › Targets, the card.**
  - `TargetRow.agents` becomes `Vec<TargetAgent { id: AgentId, name: String, status: Option<ProbeStatus>,
    installable: bool }>`: every **enabled** agent row (not only those the probe wrote), `status` from the bound box's
    row, `installable` = `launch::declares_install`; the detail lines read as today for rows with a status.
  - Keys (new acts, appended to the catalogue so no index pin moves): `settings.targets.agents` (`a`, "agents"),
    `settings.targets.install` (`i`, "install"), `settings.targets.cancel` (`x`, "cancel install"); stacks
    `TARGETS_AGENTS` (`BOXES_TOOLS`' shape) and `TARGETS_CONSENT` (`BOXES_CONSENT`'s). `a` on a bound ssh or
    ssh_docker target opens its agents list (name, status, `installable` or `no in-app source`, the progress cell of
    a running install); `i` plans; the pane shows `TargetInstallPlan::consent_lines`; `ConfirmYes` sends
    `TargetInstallConfirm` with the plan unchanged; `ConfirmNo`/`Back` closes it (`install declined`); `x` sends
    `InstallCancel`; a `Failed` with manual steps renders `ManualSteps`' lines under the list. `TargetDone`: the notice
    and `StoreRequest::Targets`.
  - Stream ownership (MOD-179 M2-D4, both ways): Targets acts on `Progress`/`Cancelling`/`Cancelled`/`Failed` only
    while it owns a stream, ignores `Plan`/`Done`/`ToolPlan`/`ToolDone` and a refused `install_cancel` it did not
    send; Agents (`flows.rs:969`) and Boxes (`boxes.rs:1371`) ignore `TargetPlan`/`TargetDone`.
  - `docs/htui-keys.md`'s toml block regenerated (`keys_file.rs` pins it to the default print).
- **P61 — login: no gap.** M1 prints `ssh -t [-p][-l] -- <host>` for each `unauthenticated` row of an ssh target
  (`ssh/probe.rs:239-266`), M3 the `docker run --rm -it … htui-home-<id>:/home/htui … sh -l` through it for
  ssh_docker (`ssh/docker_probe.rs:146-178`); `target_settings::snapshot` derives them on every read (`:339-367`). An
  adapter installed by M4 that probes `unauthenticated` gets its hint at the next read. M4 changes no login code;
  `docs/htui-ssh.md:116` and `:278` ("in-app installs … come later (MOD-131 M4)") are rewritten (T7).
- **P62 — sentences** (one `pub fn … -> String` or `pub const` each, names through `escape_controls`):
  `install::target`: `target_install_kind_refused(name, kind)`, `target_install_root_not_kept(image, root)`,
  `upload_corrupt(place)`, `target_install_output_unreadable(place, why)`, `target_install_protocol_unknown(got)`;
  `agent_worker`: `TARGET_INSTALL_RUNNING`; Settings: `NO_INSTALL_SOURCE` (`no in-app source`), `AGENTS_TITLE`.
- **P63 — testing without ssh, sshd or docker.**
  - Both fakes drop `XDG_DATA_HOME` and `HTUI_AGENTS_ROOT` from a remote command's environment (FakeSsh's run
    line, `ssh/testkit.rs:141`, `:150`; FakeDocker's `exec` without `-e`, `docker/testkit.rs:432-436`), so a real
    helper never resolves the test runner's data directory. Their suites stay green.
  - `htui-agent`: `serve_here` in-process with an injected `ProbeEnv` (`HTUI_AGENTS_ROOT` in `vars`, `FakeTier2`);
    `install_through` over `target_channel::StandInChannel` (runs the upload script locally; the verb `Canned`).
  - `htui`: the verb as `CARGO_BIN_EXE_htui` with `HTUI_AGENTS_ROOT` on the child `Command`; the worker end to end
    in `tests/it/install.rs` with its `Fixture` server, `with_ssh_cli(FakeSsh)` and `with_ssh_helper(CARGO_BIN_EXE_htui)`.
    The fake docker keeps a volume's contents across containers (`vdata/`, `docker/testkit.rs:21-25`), so the
    install container's tree reaches the next probe container.
- **P64 — live, owed on the host.** One case each in `crates/htui/tests/it/ssh_live.rs` and `ssh_docker_live.rs`
  (`#[ignore]`, their module locks, `live-docker-ssh` group already filters them): an install from the fixture server
  through a real sshd (and docker), the re-probe finds the tree, a second install of the same version re-uses
  consent and replaces it.
- **P65 — close-out (main thread, after minting).** Docs land in T7. The follow-ups to file (IDs minted at close-out,
  not here): (1) **macOS, Windows and cross-arch remotes** (D3), and then `TargetKind::owner()` for `Ssh | SshDocker`
  answers that ID instead of `MOD-131` (T9); (2) **relay over the exec stream** for servers that refuse forwarding
  (D4, ANA-42 6.3 C), shared with MOD-184 (a cross-link note there). Notes on open items: **MOD-185** (the install
  container of P57 over a local `DockerHost` is the wiring), **MOD-105** (its npm/mise routes on a target run through
  the channel; the claude rows still declare no source), **MOD-177** (OQ-2), **MOD-121** (OQ-1). HANDOFF's MOD-131
  entry gets the Phase 4 note; the item archives as one write-up covering M1–M4.

### Fact-check amendments (2026-11-26; they override any text above or in a task section)

- **A1 — the registry cache is this box's, not the remote root (P54, T1).** `plan`'s step 2 is
  `read_registry(installer.http(), config, &root, now)` (`install/plan.rs:89`), and the cache lives at
  `<root>/.registry/` (`install/registry.rs:125-138`, `:237-243`). With `RootFacts.root` a **remote** path, "steps
  2–7 unchanged" would read and write a cache at that path on this box. Corrected: `plan_from(installer, agent, facts:
  &RootFacts, cache_root: &Path, now)`; `plan` passes its own `root` (byte for byte today's behaviour); the target plan
  task passes this box's root, `install_root(&config.apply_to(ProbeEnv::host(cwd)))`, and refuses with the existing
  `PlanError::NoRoot` when this box has none. Every other use of `root` in steps 2–7 (`ManualSteps.unpack_into`,
  `Outranked.path`, `Disk.root`, `install_dir`) stays `facts.root` (the remote).
- **A2 — `tempfile` is not an htui-agent dependency (P51, P57, T2, T3, "Files to change").** In
  `crates/htui-agent/Cargo.toml` `tempfile = "3"` is under `[dev-dependencies]` (:79-85) only; htui has it as a normal
  dependency (`crates/htui/Cargo.toml:75`). The "No `Cargo.toml` change" line stands only if no htui-agent library code
  names `tempfile`: every scratch directory is made by the caller in htui (`agent_worker`, as `ProbeInputs.scratch`
  is, `agent_worker.rs:4646-4650`) and passed down as a path, as `ProbeRequest.scratch` already is
  (`docker/probe.rs:56-71`). So `facts_through`/`install_through` keep their `scratch: &Path` (P51 step 1's "private
  scratch directory (`tempfile`)" is the caller's), and `ssh::install::open` becomes
  `open(host: &SshHost, binding: &TargetBinding, scratch: &Path)` (its ssh_docker `facts_through` needs one).
- **A3 — there is no `FakeTier2` (P63, T2).** No type of that name exists in the workspace. The tier-2 stand-ins are
  per-file test helpers: `DuplexTier2`/`FailingTier2`/`WatchingTier2`/`JammingTier2` in
  `crates/htui-agent/tests/it/install.rs:2683-2761`, `CannedTier2` in `tests/it/probe.rs:1289`, `CountingTier2` in
  `tests/it/child_probe.rs:148`. `tests/it/target_install.rs` defines its own (modelled on `install.rs`'s
  `DuplexTier2`), or uses a fixture row with `handshake` off.
- **A4 — `UPLOAD_ARCHIVE_SCRIPT` is M1's `UPLOAD_SCRIPT` without the `chmod` *and* without its stale-partial `find`
  sweep (P51 step 2).** `ssh/host.rs:81-84` has a second line, `find "$d" -maxdepth 1 -type f -name "${1##*/}.part.*"
  -mmin +10 -exec rm -f {} +`, tied to the helper's 600 s `UPLOAD_TIMEOUT` (:86-87). The plan's script omits it, which
  is right for `.staging/`: `Layout::sweep` removes any entry there older than `STAGING_MAX_AGE` (1 h,
  `install/mod.rs:70`; `layout.rs:156-199`). The script text in P51 is unchanged; a sh probe confirmed it lands the file
  byte for byte with no `.part` left, and leaves nothing on a failed `cat`.
- **A5 — the verb's dispatch is in `lib.rs`, not `main.rs` (T4).** `child-probe` is dispatched in `htui::run`
  (`crates/htui/src/lib.rs:125-129`, beside `mcp` and `target-session`, before `logging::init` at :146).
  `main.rs` holds only `sentry_options` (:73-83, `ChildProbe` at :77), `exit_code` (:137-177, `ChildProbeExit` at
  :166-170), `reports_to_sentry` (:192-212, `ChildProbeExit` at :206-208) and their tests (:331-352, :401-410).
  `child-probe` **does** take the teardown grace (`teardown_grace`, main.rs:41; pinned by
  `only_mcp_and_target_session_skip_the_teardown_grace`, :315), so `target-install` keeps it too and that test is
  untouched.
- **A6 — a third request list: the test Harness (P58, T5).** `crates/htui/src/testkit.rs:393-432` lists every request
  the Harness hands to the agent runtime (`InstallPlan`, `ToolInstallConfirm`, `ProbeTarget`, …); a request not
  listed there never reaches `AgentRuntime::serve` in a Harness test, and `tests/it/install.rs` drives the worker
  through `htui::testkit::Harness` (:22). T5 owns `crates/htui/src/testkit.rs` and adds `TargetInstallPlan` and
  `TargetInstallConfirm` there.
- **A7 — T8's sandbox check is crate-scoped.** `cargo nextest run -p htui --all-features --no-run` (T8 touches only
  `crates/htui/tests/it/`), not `--workspace`.
- **A8 — no `"MOD-131"` pin in `store/conformance.rs` (T9).** `git grep -n '"MOD-131"' -- crates` finds
  `htui-core/src/model/target.rs:416, :917-918, :1308-1309, :1582, :1613` (plus the sentence at :1615), a query fixture
  `htui-bench/queries/ana37-r2.json:53` (a search target, not an owner pin), and `htui-orch/src/engine.rs:22627`, a
  test that builds a `TargetRefusal::NotRunnable` with a literal `owner` and never reads `owner()`; neither of the
  last two moves with `owner()`.
- **A9 — the re-probe's inputs and writes (P59, T5).** `TargetProbeArgs` (`agent_worker.rs:4296-4304`) also has
  `program: TargetProgram` and `frames: Frames`; the probe functions do not read them (`..` at :4549, :4737), but the
  struct needs them: the install task fills `frames` with its own and `program` with the `TargetProgram` built as
  `probe_target` builds it (:2359-2369). On ssh_docker the re-probe also writes the machine's `record_box_probe`
  (:4823-4837) before `record_probe`; those are "its rows" too.
- **A10 — `docs/htui-ssh.md:278` (T7, P61).** :116 says "in-app installs and logins come later (MOD-131 M4)"; :278-279
  says only "In-app logins come later (MOD-131 M4)". Both lose the M4 promise: :116 says installs are in-app, :278 that
  logins stay printed (MOD-105).
- **A11 — U1 settled by the main thread (2026-11-26; a test-harness choice, not a product one).** Under FakeDocker
  every container's `HOME` is `<fake>/<container>/home/htui` (`docker/testkit.rs:404-405`, `:432`), so absolute
  roots differ between containers there, while real docker gives every container `HOME=/home/htui`
  (`container.rs:546-547`). Roots are therefore compared **relative to the home the verb reports**, and FakeDocker is
  **not** changed:
  - `RootFacts` gains `home: PathBuf` (the verb's `dirs::home_dir()`; `NoRoot` when absent). P53's ssh_docker
    refusal `target_install_root_not_kept(image, root)` fires when `root` is not under `facts.home` (in production
    `home` is `HOME_DIR`, so this is P53's rule unchanged).
  - P55: `TargetInstallRequest::Install` gains `home: PathBuf` (the planning container's home). `serve_here` refuses
    `PlanChanged` when `plan.root.strip_prefix(home)` differs from `install_root(env).strip_prefix(dirs::home_dir())`
    (either prefix missing is `PlanChanged` too). On ssh, and on real docker, both homes are equal, so this is MOD-20
    H-16's absolute check.
  - The upload never targets a path taken from the plan: the install site runs `Facts` in the **install** container
    (ssh: the same login) first, uploads into that answer's `<root>/.staging/`, then sends `Install` to the same
    container. The plan container is removed before the install container is made (its `Removal` as today), so
    FakeDocker's volume hand-over (`vdata/`, `docker/testkit.rs:79-90`, `run -d`) carries the home's contents across,
    as real docker's named volume does.
  - Tests (T3, T5): over FakeDocker, a plan made in one container is confirmed and installed in another over the same
    volume, and the next probe container finds the tree; a root outside `home` is refused; ssh behaves byte for byte
    as with an absolute check.
- **A12 — roots over ssh outside the home (from F1, 2026-11-26; overrides A11 where they differ).** Over ssh an install
  root outside the login's home (e.g. `HTUI_AGENTS_ROOT=/opt/agents`) still installs, so `same_root` keeps an
  absolute-path fallback; roots are compared relative to the homes only for an install container (the request's
  `relative_root`, set from the site); over ssh a `$HOME` that moved between plan and confirm is `PlanChanged`.

## Patterns to mirror

| Category | Source | Pattern |
|---|---|---|
| Pre-flight / pipeline | `crates/htui-agent/src/install/plan.rs:51` `plan`; `install/run.rs:76` `install`, `:215` `stage_and_promote` | refusals in cost order; staging never walkable; the probe decides |
| Hidden helper verb | `crates/htui/src/child_probe_cmd.rs`; `htui_agent::box_probe::child::probe_here` | body in htui-agent, verb thin, stdout is the protocol |
| Upload over a channel | `crates/htui-agent/src/ssh/host.rs:500` `ensure_helper` | `StdinFrom::File`, partial file + `mv`, verify after |
| Helper container | `crates/htui-agent/src/docker/probe.rs:132` `probe_target_within`, `:162` `probe_in` | labelled, home volume, helper bind, removed on every path |
| Worker install arm | `crates/htui/src/agent_worker.rs:2593` `install_plan`, `:2644` `install_confirm`, `:5320` `run_plan`, `:5384` `run_install` | refusals before spawn, one claim, frames at the request's address |
| Section stream | `crates/htui/src/ui/tabs/settings/boxes.rs:1367` `on_tool_frame`; `agents/flows.rs:905` | owns-a-stream guard, consent pane, `x` cancel |
| Keys | `crates/htui/src/keys/catalogue.rs:1679-1703`; `keys/views.rs:633-655` | one act per key, own stacks per section |

## Tasks

Every task's check also runs `cargo fmt -p <crates> -- --check` and both clippy forms on its crates
(`cargo clippy -p <crate> --all-features --all-targets -- -D warnings`, `cargo clippy -p <crate> -- -D warnings`), and
`bash scripts/gate.sh --only doc` when it touches pub docs. No task runs the workspace gate.

### T1 — The installer's seams: root facts, `plan_from`, an uploaded source (foundation)

- **Depends on**: none.
- **Files** (owned): `crates/htui-agent/src/install/plan.rs` (`Declared`, `declared`, `RootFacts` + `read`,
  `plan_from`, `plan` through them); `crates/htui-agent/src/install/run.rs` (`ArchiveSource`, `Uploaded`,
  `Staging::with_nonce`, `install_uploaded`); `crates/htui-agent/src/install/fetch.rs` (`hash_file`);
  `crates/htui-agent/src/install/mod.rs` (`InstallPhase::Uploading`, re-exports `RootFacts`, `install_uploaded`);
  `crates/htui-agent/src/lib.rs` (re-exports, if `InstallPlan`'s are there); `crates/htui-agent/tests/it/install.rs`
  (new cases).
- **Add**: P54 (`declared`, `RootFacts`, `plan_from`), P56. Per A1, `plan_from` takes `cache_root: &Path` for the
  registry cache (`plan` passes its own root); every other root use is `facts.root`.
- **Tests first**:
  - `plan_from` with `RootFacts::read` of a root equals `plan` on that root (fixture registry), field by field;
    `RootFacts` round-trips through serde; `NoRoot` on an env without the token;
  - `plan_from` with facts naming an outranking version is `Outranked`, with a small `available_bytes` is `Disk`
    (the remote's numbers, no local disk read);
  - `install_uploaded` with an archive already at `staging_archive(id, v, nonce)`: promoted, probed, manifest
    written; a file that does not hash to `Uploaded.sha256` fails with nothing unpacked and the staging entry
    removed; a published-digest mismatch is `DigestMismatch`; cancel before the unpack leaves nothing;
  - every existing `install::` case green unedited; `Uploading` displays `uploading`.
- **Check**: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^install::/) or test(/^tool_/))'`;
  `cargo test -p htui-agent --all-features --lib -- install::`.
- **Verifier**: yes (foundation: pipeline seams other tasks call).

### T2 — `install::target`: the wire, the verb's body, the driver (foundation)

- **Depends on**: T1.
- **Files** (owned): `crates/htui-agent/src/install/target.rs` (new); `crates/htui-agent/src/install/mod.rs`
  (`pub mod target;` only); `crates/htui-agent/tests/it/target_install.rs` (new), `crates/htui-agent/tests/it/main.rs`.
- **Add**: P55 (types, `serve_here`), P54's `TargetInstallPlan` + `consent_lines`, P59's `TargetInstallDone` +
  `notice`, `RemoteInstallOutcome` + `From<&InstallOutcome>`, P51's `UPLOAD_ARCHIVE_SCRIPT`, `REMOTE_INSTALL_TIMEOUT`,
  and the driver:
  - `pub async fn facts_through(channel: &dyn TargetChannel, helper: &str, id: &str, place: &str, scratch: &Path) ->
    Result<RootFacts, String>`;
  - `pub async fn install_through(site: SiteRef<'_> { channel, helper, place }, installer, job: TargetInstallJob<'_> {
    plan: &TargetInstallPlan, agent, box_id, existing }, scratch: &Path, progress, cancel) ->
    Result<RemoteInstallOutcome, InstallError>` (download, verify, upload, verb, report);
  - P62's `install::target` sentences.
- **Tests first**:
  - `serve_here`: `Facts` on an empty root (no versions, empty manifest, `platform_key()`); `Install` of a fixture
    zip placed at its staging path: `Installed` with the verdict of this file's own tier-2 stand-in (A3: no `FakeTier2`
    exists); a root that differs from the plan's
    is `PlanChanged`; another protocol is refused; the report serialises to one line;
  - `install_through` over `StandInChannel` (home = a tempdir "remote"): the upload lands byte for byte at
    `<root>/.staging/<id>-<v>-<nonce>.archive` with no `.part` left; the verb's argv is `<helper> target-install`
    with `StdinFrom::File` holding `Install { nonce, sha256 }` (sha256 of the download); frames run `Downloading`,
    `Verifying`, `Uploading`, then the verb's (canned) report is returned; a published-digest mismatch sends
    nothing (no upload exec); cancel during the download sends nothing; an unparsable report is
    `target_install_output_unreadable`;
  - `TargetInstallPlan::consent_lines` opens with the target line then MOD-20's lines; `notice` per P59.
- **Check**: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^target_install::/) or test(/^install::/))'`.
- **Verifier**: yes (foundation: wire shared by T4, T5).

### T3 — The install site: ssh and the ssh_docker install container

- **Depends on**: T2 (sentences), serial lane.
- **Files** (owned): `crates/htui-agent/src/ssh/install.rs` (new: `InstallSite`, `open`, `close`);
  `crates/htui-agent/src/ssh.rs` (`pub mod install;`); `crates/htui-agent/src/docker/probe.rs`
  (`start_helper_container`, `Removal` `pub(crate)`, `image_id` `pub(crate)`, `probe_in` through them);
  `crates/htui-agent/src/docker.rs` (`ROLE_INSTALL`, `install_name(target)`, `LABEL_ROLE`'s doc);
  `crates/htui-agent/src/ssh/testkit.rs` and `crates/htui-agent/src/docker/testkit.rs` (P63's env drop + module
  doc lines); `crates/htui-agent/tests/it/ssh_install.rs` (new), `crates/htui-agent/tests/it/main.rs`.
- **Add**: P57, P53's root check (`open` for ssh_docker runs `facts_through` once and refuses a root outside
  the home the verb reports (A11); the caller re-uses those facts). Per A2, `open(host, binding, scratch: &Path)`: the scratch directory
  is the caller's (no `tempfile` in htui-agent library code). Per A11, roots compare relative to
  the verb's reported home, the install container answers its own `Facts` before the upload, and FakeDocker is not
  changed; write the ssh cases first.
- **Tests first** (FakeSsh host `h`; for ssh_docker its `docker` shim over FakeDocker; a stand-in helper script that
  answers `--version` and copies stdin for the upload checks):
  - ssh: `open` runs platform, helper upload (once), `--version`; a remote of another arch is
    `remote_platform_mismatch`; an unbound target `target_not_bound`; an upload through `site.channel()` lands in
    the fake home;
  - ssh_docker: the install container is `run -d` with `LABEL_ROLE=install`, the home volume at `/home/htui`, the
    helper bind and `--user <uid>:<gid>`; `close()` removes it, and a dropped site removes it too; a file uploaded
    into `/home/htui/...` is found by the next container made over the same volume; a root outside `HOME_DIR` is
    `target_install_root_not_kept`;
  - `probe_in` unchanged: every `docker_probe::`, `ssh_docker_probe::` and `ssh_probe::` case green; the fakes'
    env drop pinned (a command printing `$XDG_DATA_HOME` prints nothing).
- **Check**: `cargo nextest run -p htui-agent --all-features -E 'binary(it) and (test(/^ssh_install::/) or test(/^ssh_probe::/) or test(/^ssh_docker_probe::/) or test(/^docker_probe::/) or test(/^ssh_docker_cli::/) or test(/^docker_host::/) or test(/^ssh_launch::/))'`;
  `cargo test -p htui-agent --all-features --lib -- docker:: ssh::`.
- **Verifier**: no.

### T4 — The hidden verb `htui target-install`

- **Depends on**: T2.
- **Files** (owned): `crates/htui/src/target_install_cmd.rs` (new); `crates/htui/src/cli.rs` (`Command::TargetInstall`,
  hidden); `crates/htui/src/main.rs` (exit codes 2/1 and no Sentry, per A5: `sentry_options` :77, `exit_code` :166-170,
  `reports_to_sentry` :206-208 and their unit tests :331-352, :401-410; the teardown grace stays, as `child-probe`'s);
  `crates/htui/src/lib.rs` (`pub mod target_install_cmd;` and the dispatch arm in `run()` beside `ChildProbe`'s at
  :125-129, before any subscriber); `crates/htui/tests/it/target_install_cmd.rs` (new),
  `crates/htui/tests/it/main.rs`.
- **Tests first** (the real binary, `HTUI_AGENTS_ROOT` and `HOME` set on the child `Command` only):
  - `Facts` prints one line naming the root and no versions; after an `Install` of a fixture zip at its staging
    path, `Facts` lists the version and the manifest's record;
  - `Install` answers `Installed` or `Failed` as the pipeline's probe decides (a fixture row whose glob the tree
    satisfies, `handshake` off); a corrupt upload answers `Failed` with `upload_corrupt`'s text and leaves no tree;
  - garbage stdin exits 2 with the sentence on stderr; the verb is absent from `--help`; `main.rs`'s sentry and
    exit-code unit tests gain the verb.
- **Check**: `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^target_install_cmd::/) or test(/^child_probe_cmd::/))'`;
  `cargo test -p htui --all-features --bin htui`.
- **Verifier**: no.

### T5 — The worker: requests, claim, tasks, re-probe

- **Depends on**: T1–T4.
- **Files** (owned): `crates/htui/src/store_worker.rs` (P58's variants, names, routing lists, the name pin);
  `crates/htui/src/agent_worker.rs` (`InstallSubject::Target`, the two arms and their serve dispatch beside
  `:1827-1860`, `probe_target`'s refusal, `run_target_install_plan`, `run_target_install`, `TARGET_INSTALL_RUNNING`,
  the re-probe call and the verdict read); `crates/htui/src/ui/tabs/settings/agents/flows.rs` and
  `crates/htui/src/ui/tabs/settings/boxes.rs` (one ignore arm each for `TargetPlan | TargetDone`, so the crate
  compiles); `crates/htui/src/testkit.rs` (A6: the Harness's runtime list :393-432 gains `TargetInstallPlan` and
  `TargetInstallConfirm`); `crates/htui/tests/it/install.rs` (new cases). Per A9 the re-probe's `TargetProbeArgs`
  carries the task's `frames` and a `program` built as `probe_target` builds it. Per A11, the ssh_docker end-to-end
  case plans in one container and installs in another over the same volume.
- **Tests first**:
  - unit (`agent_worker`): the refusal order (no installer, offline, unregistered, claim held by an agent/tool
    install, target probe running, retired, docker/local/enrolled kind, unbound, no source), each before any spawn;
    a running target install refuses `ProbeTarget` with `TARGET_INSTALL_RUNNING`, an agent install and a tool install
    (the claim sentence names `agent … on target …`); `InstallCancel` trips it;
  - integration (`install.rs`, fixture server, FakeSsh, real helper): an ssh target bound by a first probe;
    `TargetInstallPlan` answers `TargetPlan` with `into` under the fake remote home and the fixture saw the registry
    `GET` and the `HEAD` only; `TargetInstallConfirm` streams `downloading`, `verifying`, `uploading`, `probing`
    and ends `TargetDone` whose verdict is the re-probe's row for the agent on the remote box, with the target's
    `probed_by` this box; a second box (another `AgentRuntime` over the same store) installs on the same target (D1);
    the same over ssh_docker (fake docker shim): the tree is in the target's home volume and the image probe finds it;
    `x` during the download ends `Cancelled` and the remote has no `.staging` entry; a published-digest mismatch
    ends `Failed` and nothing was uploaded;
  - `store_worker`: the request names and routing.
- **Check**: `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^install::/) or test(/^ssh_probe::/) or test(/^ssh_docker_probe::/) or test(/^box_settings::/) or test(/^settings::/))'`;
  `cargo test -p htui --all-features --lib -- agent_worker:: store_worker::`.
- **Verifier**: yes (claim and stream rules, re-probe recording).

### T6 — Settings › Targets: the agents list, the card, the keys

- **Depends on**: T5.
- **Files** (owned): `crates/htui/src/target_settings.rs` (`TargetAgent`, `agent_statuses` → every enabled row);
  `crates/htui/src/ui/tabs/settings/targets.rs` (`Mode::Agents`, install state, consent pane, progress cell, manual
  steps, hints, `on_install_frame`); `crates/htui/src/keys/catalogue.rs` (three acts, rows, the count pins
  `every_act_has_exactly_one_row` 296 → 299 and the index map); `crates/htui/src/keys/views.rs` (`TARGETS_AGENTS`,
  `TARGETS_CONSENT`, their lists and the `the_targets_acts_are_configurable` test); `crates/htui/src/keys/stack.rs`
  (help listing beside `:445` if stacks are listed there); `docs/htui-keys.md` (regenerated);
  `crates/htui/tests/it/target_settings.rs`, `crates/htui/tests/it/settings.rs`, `crates/htui/tests/it/box_settings.rs`
  (stream-ownership cases); snapshots (new): `crates/htui/tests/it/snapshots/it__target_settings__agents_{list,consent,running,done,manual}.snap`; any moved one named in the report.
- **Tests first**:
  - snapshot rows carry every enabled agent with its status (or none), `installable`, and today's detail text for the
    probed ones (existing target snapshots unmoved, or each move named);
  - `a` opens the list on a bound ssh/ssh_docker target only (a docker target's `a` says MOD-185's sentence); `i`
    sends `TargetInstallPlan`; the `TargetPlan` frame opens the pane; `y` sends the same plan; `n` declines; `x`
    while running sends `InstallCancel`; `TargetDone` shows the notice and re-reads;
  - ownership: an agent or tool install's frames leave Targets alone; a target install's leave Agents' and Boxes'
    panes alone; a refused `install_cancel` Targets did not send is ignored;
  - keys: `resolve(TARGETS_AGENTS, "i")`, `"x"`, `resolve(TARGETS_BROWSE, "a")`, rebinding, no collision; the key
    reference page equals the default print.
- **Check**: `cargo nextest run -p htui --all-features -E 'binary(it) and (test(/^target_settings::/) or test(/^settings::/) or test(/^box_settings::/) or test(/^keys/))'`;
  `cargo test -p htui --all-features --lib -- keys:: target_settings:: ui::tabs::settings::`;
  `cargo insta test -p htui --all-features --test it -- target_settings::` then `cargo insta pending-snapshots -p htui`.
- **Verifier**: no.

### T7 — Docs

- **Depends on**: none (wording from P51–P62); may run beside T1–T6.
- **Files** (owned): `docs/htui-ssh.md` (new "Installing an agent" section for ssh, and one under ssh_docker: the
  keys, the pane's lines, where the tree lands and why it survives, that the download and digest check happen on
  this box, the re-probe and its verdict, cancel's rule, what is refused and why; the contents list; `:116` and
  `:278-279` rewritten (A10: :116 promises installs and logins, :278 logins only): installs are in-app, logins stay
  printed (MOD-105 for in-app login); P62's sentences in the two
  sentence tables); `docs/htui-docker.md` (one line: a docker-here target's agents still come from its image or its
  login shell, MOD-185).
- **Check**: `bash .claude/skills/handoff-run/scripts/validate-workflow-docs.sh` (links); a read-through against
  P62's final wording after T5/T6.
- **Verifier**: no.

### T8 — Live install cases (owed on the host)

- **Depends on**: T5.
- **Files** (owned): `crates/htui/tests/it/ssh_live.rs`, `crates/htui/tests/it/ssh_docker_live.rs` (one case each, P64).
- **Check (sandbox)**: `cargo nextest run -p htui --all-features --no-run` (A7).
- **Owed on the host**: `cargo nextest run -p htui --all-features --run-ignored only -E 'binary(it) and (test(/^ssh_live::/) or test(/^ssh_docker_live::/))'`.
- **Verifier**: no.

### T9 — Close-out: `owner()` names the D3 follow-up (main thread, after minting)

- **Depends on**: T1–T8 and the follow-up ID minted at close-out (`<D3-ID>`).
- **Files** (owned): `crates/htui-core/src/model/target.rs` (`owner` `:412-418` and its doc `:409-410`; pins
  `:916-918`, `:1302-1310`, `:1543-1545`, `:1582`, `:1613-1615`); any further `"MOD-131"` pin a
  `git grep -n '"MOD-131"' -- crates` finds, each named in the report (A8: none in `store/conformance.rs`;
  `htui-orch/src/engine.rs:22627` and `htui-bench/queries/ana37-r2.json:53` do not read `owner()` and stay).
- **Check**: `cargo nextest run -p htui-core --all-features`; `cargo check --workspace --all-features --tests`.
- **Verifier**: no.

## Lane

One serial lane on `hr/MOD-131`: T1 → T2 → T3 → T4 → T5 → T6 → T8, then T9 at close-out. T7 may run beside it (docs
only, no shared file). Shared registration lines rule out more: `install/mod.rs` (T1, T2), `htui-agent/tests/it/main.rs`
(T2, T3), `htui/tests/it/main.rs` (T4), `agent_worker.rs`/`store_worker.rs` (T5 only), `flows.rs`/`boxes.rs` (T5's
one arm each, then untouched). Verifiers: T1, T2, T5.

## Files to change

| File | Action | Task |
|---|---|---|
| `crates/htui-agent/src/install/{plan,run,fetch,mod}.rs`, `src/lib.rs`, `tests/it/install.rs` | UPDATE | T1 (`mod.rs` also T2) |
| `crates/htui-agent/src/install/target.rs`, `tests/it/target_install.rs` | CREATE | T2 |
| `crates/htui-agent/src/ssh/install.rs`, `tests/it/ssh_install.rs` | CREATE | T3 |
| `crates/htui-agent/src/{ssh.rs,docker.rs,docker/probe.rs,ssh/testkit.rs,docker/testkit.rs}`, `tests/it/main.rs` | UPDATE | T3 (`main.rs` also T2) |
| `crates/htui/src/target_install_cmd.rs`, `tests/it/target_install_cmd.rs` | CREATE | T4 |
| `crates/htui/src/{cli,main,lib}.rs`, `tests/it/main.rs` | UPDATE | T4 |
| `crates/htui/src/{agent_worker,store_worker,testkit}.rs`, `ui/tabs/settings/{agents/flows,boxes}.rs`, `tests/it/install.rs` | UPDATE | T5 (`testkit.rs`: A6) |
| `crates/htui/src/{target_settings.rs,ui/tabs/settings/targets.rs,keys/catalogue.rs,keys/views.rs,keys/stack.rs}`, `docs/htui-keys.md`, `tests/it/{target_settings,settings,box_settings}.rs`, new snapshots | UPDATE/CREATE | T6 |
| `docs/htui-ssh.md`, `docs/htui-docker.md` | UPDATE | T7 |
| `crates/htui/tests/it/{ssh_live,ssh_docker_live}.rs` | UPDATE | T8 |
| `crates/htui-core/src/model/target.rs` (+ pins found) | UPDATE | T9 |

No migration, no new table or column (the rows are `agent_box` and the target probe M1–M3 already write). No
`Cargo.toml` change (`sha2`, `serde_json` are htui-agent and htui dependencies already; `tempfile` is htui's only,
 htui-agent's is dev-only, so scratch directories come from the caller: A2). Three new keys:
`keys.toml`'s default print, `docs/htui-keys.md` and the catalogue count move (T6).

## Validation

```bash
bash scripts/gate.sh            # the maintainer's, on the host, at merge (item runs never run it)
# live, on the host only: T8's command (real sshd, and a docker daemon for ssh_docker)
```

## Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| An image or login that sets `XDG_DATA_HOME`/`HTUI_AGENTS_ROOT` elsewhere: the install lands where a run container does not look | Low | Install and probe share `ProbeEnv::host` and `create_argv`'s env; ssh_docker refuses a root outside `HOME_DIR` (P53) |
| A killed upload leaves a short archive that `mv` promotes | Medium | The verb hashes the upload against the digest computed here (`upload_corrupt`); the sweep removes `.staging` residue after an hour |
| The local download needs disk on this box too (a 682 MB adapter) | Low | The remote disk check is MOD-20's 4×; this box's is the scratch `tempdir`, failing as `InstallError::Io` with the path |
| `x` during the remote step is not immediate | Certain | Documented (P58): the step is bounded by `REMOTE_INSTALL_TIMEOUT`; the probe decides what it left |
| The fakes leak the test runner's data directory to a real helper | Medium | P63's env drop in both fakes, pinned by a T3 case |
| A remote `noexec` data directory: the tree promotes but cannot run | Low | The pipeline's own probe fails it and rolls back to the previous version (MOD-20 D16); the notice carries the probe's line |
| Only `agy` declares a source, so the feature reaches one row today | Certain | OQ-3; MOD-105 widens it; R-AGT-5 keeps the code row-agnostic |
| A probe container and an install container of one target at once | Low | Different name stems (`probe_name`/`install_name`), and a target install excludes `ProbeTarget` in this process (P58) |

## Acceptance

- [ ] T1–T8 complete (T9 at close-out); verifiers on T1, T2, T5 clean.
- [ ] An agent missing on an ssh target and on an ssh_docker target installs from Settings › Targets behind the consent
      pane, and the whole target re-probe's row is the verdict (T5 over the fakes, T6 snapshots).
- [ ] Nothing is downloaded on the remote; the digest is checked here before any upload; no value on any argv.
- [ ] Every local install, tool install, docker, ssh and ssh_docker path unchanged: their suites green unedited but
      for the pins named.
- [ ] Owed on the host: T8's live cases, an install from the TUI on a real ssh and ssh_docker target, the gate on the
      merged tree.

## Claims to verify

| claim | where to check |
|---|---|
| `InstallPlan` is keyed on an `AgentId` and carries `root`, `install_dir`, `existing_versions`, `available_bytes`, `consent`, `recorded`, `platform` | `crates/htui-agent/src/install/mod.rs:301-361` |
| `plan` reads the row, `install_root(env)`, the registry, `Layout::existing_versions`, `Manifest::load`, the `HEAD`, `available_space`, in that order | `install/plan.rs:51-223` |
| The only install source is `InstallSource::AcpRegistry` | `install/plan.rs:75-77`; `crates/htui-agent/src/launch.rs:167` |
| Only `agent_agy.json` declares `discovery.install`; the claude seeds declare none | `crates/htui-core/seeds/agent_agy.json:51`; `agent_claude.json`, `agent_claude_cli.json` |
| `ToolPlan`/`ToolSource` install seed tools, not agent rows | `install/tool/{plan,mod}.rs`; `docs/decisions/mod/mod-179.md` D-A, D3 |
| `install` runs `stage_and_promote` (sweep, download, verify, unpack, set aside, promote), the glob check, `probe_agent`, keep/roll back | `install/run.rs:76-175`, `:215-401` |
| `ArchiveInput` and `stage_and_promote` are `pub(crate)` and shared with the tool archive route | `install/run.rs:180-230` |
| `Layout::staging_archive` is `<root>/.staging/<id>-<version>-<nonce>.archive`; `sweep` removes entries older than `max_age` | `install/layout.rs:91-96`, `:156-199` |
| `fetch::download` is pub and hashes while writing; `verify_digest` is pub | `install/fetch.rs:49`, `:192` |
| `Manifest`, `Consent`, `InstallRecord` derive `Serialize`/`Deserialize` | `install/manifest.rs:27-62` |
| `InstallPhase` is a `wire_enum!` with six variants, displayed by `phase_cell` | `install/mod.rs:227-243`; `ui/tabs/settings/agents/flows.rs:1093-1102` |
| `InstallConfig::root_override` is a test seam applied to this box's `ProbeEnv` | `install/mod.rs:110-112`, `:182-190` |
| `ProbeEnv::host` seeds `HTUI_AGENTS_ROOT` from `dirs::data_local_dir()/htui/agents` unless set; `install_root` reads only the var | `crates/htui-agent/src/probe.rs:116-132`, `:204-218` |
| `htui child-probe` probes with `ProbeEnv::host(cwd)` and prints one JSON line; it is hidden and skips Sentry | `crates/htui/src/child_probe_cmd.rs:65-93`; `cli.rs:203-207`; `main.rs:77-79`, `:331-351` |
| The probe container mounts `home_volume(target)` at `HOME_DIR` and the helper at `HELPER_PATH`, workdir `HOME_DIR`; it is removed on every path | `crates/htui-agent/src/docker/probe.rs:132-218`, `Removal` `:555-575` |
| `create_argv` sets `HOME=/home/htui` and `--user` for every container; a run container mounts the home volume at `HOME_DIR` | `docker/container.rs:529-574`, `:517` |
| `HOME_DIR` is `/home/htui`, `HELPER_PATH` `/opt/htui/bin/htui`; `ROLE_RUN`/`ROLE_PROBE`/`ROLE_HOME` exist, no `ROLE_INSTALL` | `crates/htui-agent/src/docker.rs:64-70`, `:92-96` |
| `image_id` (pull when absent) is private in `docker::probe` | `docker/probe.rs:221` |
| `ssh::docker_probe::probe_target` builds a remote `DockerHost` from `read_identity` and the uploaded helper's absolute path | `crates/htui-agent/src/ssh/docker_probe.rs:65-101`; `ssh/docker.rs:128` |
| `SshHost::ensure_helper` uploads with `StdinFrom::File` through `UPLOAD_SCRIPT` and checks the hash after | `ssh/host.rs:81-84`, `:500-553` |
| `DockerChannel` passes `-i` exactly for `StdinFrom::File` | `docker/channel.rs:95-112`, `:172` |
| `StandInChannel` (feature `test-support`) runs argv locally with `HOME` its home, and answers `Canned` for matched argv | `crates/htui-agent/src/target_channel.rs:191`, `:238-300` |
| `ssh::probe::platform` refuses another OS/arch with `remote_platform_mismatch` | `ssh/probe.rs:57-88` |
| M1/M3 print login hints only for `unauthenticated` rows; ssh's is `ssh -t [-p] [-l] -- <host>`, ssh_docker's a `docker run --rm -it … sh -l` through it | `docker/probe.rs:499-518`; `ssh/probe.rs:239-266`; `ssh/docker_probe.rs:146-178` |
| `target_settings::snapshot` derives login hints per kind on every read | `crates/htui/src/target_settings.rs:339-367` |
| `TargetRow.agents` is `Vec<(String, ProbeStatus)>` from rows with a status only | `target_settings.rs:89-91`, `:236-249` |
| `InstallSubject` has `Agent`/`Tool`; `claim_is_free` names the holder; one `self.install` slot | `crates/htui/src/agent_worker.rs:443-484`, `:3217-3240` |
| `install_plan`/`install_confirm` refuse before spawning, in the order documented | `agent_worker.rs:2579-2686` |
| `probe_target` refuses a second probe with `TARGET_PROBE_RUNNING`; ssh kinds skip the binding check | `agent_worker.rs:2317-2391`, `:214` |
| `probe_one_ssh_target`/`probe_one_ssh_docker_target` read only `backend`, `writer`, `here`, `target` from `TargetProbeArgs` and record with `record_probe` | `agent_worker.rs:4296-4304`, `:4529-4641`, `:4716-4862` |
| `run_plan` answers `Plan`, `Failed{manual}` on a network failure, else a request failure | `agent_worker.rs:5320-5369` |
| `InstallFrame` has `Plan`, `Progress`, `Done`, `Cancelling`, `Cancelled`, `Failed`, `ToolPlan`, `ToolDone` | `crates/htui/src/store_worker.rs:3224-3266` |
| The install requests are listed together in two routing matches and one name-pin test | `store_worker.rs:3646-3651`, `:5129-5134`, `:8833-8862`; names `:2104-2108` |
| Agents ignores `ToolPlan`/`ToolDone` with an explicit arm; Boxes ignores `Plan`/`Done`; both guard shared frames by owning a stream | `agents/flows.rs:905-971`; `boxes.rs:1367-1377` |
| Settings › Targets binds `p`, `d`, `n`, `r`; `a`, `i`, `x` are free in `TARGETS_BROWSE`'s layers | `keys/views.rs:778-790`; the stack collision tests |
| The catalogue has 296 rows; `Act` indices are a fixed map; `docs/htui-keys.md` is pinned to the default print | `keys/catalogue.rs:4035`, `:3600-3880`; `crates/htui/tests/it/keys_file.rs:825-845` |
| `docs/htui-ssh.md` says in-app installs come with M4 | `docs/htui-ssh.md:116`, `:278` |
| FakeSsh runs a command with `HOME`, `TMPDIR`, `PATH` set and the rest inherited | `ssh/testkit.rs:24-30`, `:141`, `:150` |
| FakeDocker's `exec` without `-e` inherits the fake's env with `HOME` the container's; volume contents survive `rm` via `vdata/` | `docker/testkit.rs:14-34`, `:432-436` |
| `htui/tests/it/install.rs` has a fixture registry/archive server and an `install_row` with a glob tool | `crates/htui/tests/it/install.rs:58-280` |
| `TargetKind::owner` answers `MOD-131` for `Ssh | SshDocker`, pinned in model tests | `crates/htui-core/src/model/target.rs:409-418`, `:916-918`, `:1302-1310`, `:1582`, `:1613-1615` |
| MOD-185 and MOD-105 are open HANDOFF items with the texts this plan cites | `HANDOFF.md:1044-1050`, `:654-675` |

## Verified claims

Fact-check of 2026-11-26 against `d596d80a` (Gortex graph plus source reads; a `sh` probe for the upload script).

| claim | verdict | evidence |
|---|---|---|
| `InstallPlan` keyed on `AgentId`, carries root/install_dir/existing_versions/available_bytes/consent/recorded/platform | VERIFIED | `install/mod.rs:301-361` |
| `plan` reads row, `install_root`, registry, `existing_versions`, `Manifest::load`, `HEAD`, `available_space` in that order | VERIFIED | `plan.rs:59-86`, `:89`, `:129`, `:143`, `:151`, `:173` |
| P54 `plan_from` = steps 2–7 unchanged over remote facts | FALSIFIED → A1 | step 2 caches the registry under `<root>/.registry/` (`plan.rs:89`, `registry.rs:125-138`, `:237-243`) |
| Only install source is `InstallSource::AcpRegistry` | VERIFIED | `plan.rs:75-77`; `launch.rs:165-168` |
| Only `agent_agy.json` declares `discovery.install`; claude seeds none | VERIFIED | `agent_agy.json:51`; no `"install"` in `agent_claude.json`/`agent_claude_cli.json` |
| `ToolPlan`/`ToolSource` install seed tools, not agent rows | VERIFIED | `docs/decisions/mod/mod-179.md:33` (D-A), `:39` (D3) |
| `install` runs `stage_and_promote`, glob check, `probe_agent`, keep/roll back | AMENDED-OK | `run.rs:76-175`; `stage_and_promote` is `:215-230`, steps 0–5 in `staged` `:289-401` |
| `ArchiveInput`/`stage_and_promote` `pub(crate)`, shared with the tool archive route | VERIFIED | `run.rs:180`, `:215`; `tool/archive.rs:23`, `:91`, `:104` |
| `Layout::staging_archive` path; `sweep` removes entries older than `max_age` | VERIFIED | `layout.rs:91-96`, `:156-199` |
| `fetch::download` pub, hashes while writing; `verify_digest` pub | VERIFIED | `fetch.rs:49` (takes `&InstallPlan`), `:117`, `:192` |
| `Manifest`, `Consent`, `InstallRecord` serde | VERIFIED | `manifest.rs:27-62` |
| `InstallPhase` `wire_enum!`, six variants, shown by `phase_cell` | VERIFIED | `install/mod.rs:227-243`; `flows.rs:1093-1102` |
| `InstallConfig::root_override` is a test seam applied to this box's env | VERIFIED | `install/mod.rs:110-112`, `:182-190` |
| `ProbeEnv::host` seeds `HTUI_AGENTS_ROOT`; `install_root` reads only the var | VERIFIED | `probe.rs:116-132`, `:204-206`, `:216-218` |
| `child-probe` uses `ProbeEnv::host(cwd)`, one JSON line, hidden, skips Sentry | VERIFIED | `child_probe_cmd.rs:65-93`; `cli.rs:203-207`; `main.rs:77-79`, `:331-352` |
| T4: `main.rs` holds the dispatch before any subscriber | FALSIFIED → A5 | dispatch is `lib.rs:125-129`; `teardown_grace` `main.rs:41`, test `:315` |
| Probe container mounts home volume/helper, workdir `HOME_DIR`, removed on every path | VERIFIED | `docker/probe.rs:132-218`; `Removal` `:553-585` |
| `create_argv` sets `HOME`, `--user`; run container mounts the home volume | VERIFIED | `container.rs:529-574`, `:517` |
| `HOME_DIR`, `HELPER_PATH`; `ROLE_RUN/PROBE/HOME`, no `ROLE_INSTALL` | VERIFIED | `docker.rs:67`, `:70`, `:92-96`; no `ROLE_INSTALL` in `crates/` |
| `image_id` private in `docker::probe` | VERIFIED | `docker/probe.rs:221` |
| `ssh::docker_probe::probe_target` builds a remote `DockerHost` from `read_identity` and the helper's absolute path | AMENDED-OK | `ssh/docker_probe.rs:65-101`; `read_identity` is `ssh/docker.rs:127` |
| `ensure_helper` uploads with `StdinFrom::File` via `UPLOAD_SCRIPT`, hashes after | VERIFIED | `ssh/host.rs:81-84`, `:499-552` |
| P51: `UPLOAD_ARCHIVE_SCRIPT` = `UPLOAD_SCRIPT` minus `chmod` | FALSIFIED → A4 | `UPLOAD_SCRIPT` also has a `find … -mmin +10` sweep (`host.rs:82`); script behaviour probed with `sh` in /tmp |
| `DockerChannel` passes `-i` exactly for `StdinFrom::File` | VERIFIED | `docker/channel.rs:95-112`, `:172` |
| `StandInChannel` runs argv locally with `HOME` its home; `Canned` answers | VERIFIED | `target_channel.rs:191`, `:238-305` |
| `ssh::probe::platform` refuses another OS/arch | VERIFIED | `ssh/probe.rs:56-87` |
| Login hints only for `unauthenticated` rows; ssh and ssh_docker commands | VERIFIED | `docker/probe.rs:497-518`; `ssh/probe.rs:239-266`; `ssh/docker_probe.rs:146-178` |
| `target_settings::snapshot` derives login hints per kind | VERIFIED | `target_settings.rs:339-367` |
| `TargetRow.agents` is `Vec<(String, ProbeStatus)>`, rows with a status only | VERIFIED | `target_settings.rs:89-91`, `:236-249` |
| `InstallSubject` `Agent`/`Tool`; `claim_is_free` names holder; one `install` slot | VERIFIED | `agent_worker.rs:443-452`, `:470-484`, `:3217-3237` |
| `install_plan`/`install_confirm` refuse before spawning in documented order | VERIFIED | `agent_worker.rs:2593-2686` |
| `probe_target` refuses `TARGET_PROBE_RUNNING`; ssh kinds skip the binding check | VERIFIED | `agent_worker.rs:2317-2391`, `:214`, `:2357-2370` |
| `probe_one_ssh_*` read only backend/writer/here/target, record with `record_probe` | AMENDED-OK → A9 | `agent_worker.rs:4529-4641`, `:4716-4862`; struct also needs `program`, `frames` (`:4302-4303`); ssh_docker also `record_box_probe` `:4823-4837` |
| `run_plan` answers `Plan`, `Failed{manual}` on network, else request failure | VERIFIED | `agent_worker.rs:5320-5369` |
| `InstallFrame` has the eight variants | VERIFIED | `store_worker.rs:3224-3266` |
| Install requests listed in two routing matches and one name pin | VERIFIED | `store_worker.rs:3646-3651`, `:5129-5134`, `:8833-8858`, names `:2104-2108` |
| …and nowhere else T5 must touch | FALSIFIED → A6 | third list in `htui/src/testkit.rs:393-432` (Harness → runtime) |
| Agents ignores `ToolPlan`/`ToolDone`; Boxes ignores `Plan`/`Done`; both guard by stream ownership | VERIFIED | `flows.rs:905-971` (`:969`); `boxes.rs:1366-1375` |
| Targets binds `p`,`d`,`n`,`r`; `a`,`i`,`x` free in `TARGETS_BROWSE`'s layers | VERIFIED | `views.rs:780-790`, layers `:64-70`; `a`/`i`/`x` bound only in other contexts in `catalogue.rs` |
| Catalogue 296 rows; fixed `Act` index map; key page pinned to the default print | VERIFIED | `catalogue.rs:4035` in `every_act_has_exactly_one_row` `:4010`; map ends `:3880` (295); `keys_file.rs:827-846` |
| `the_targets_acts_are_configurable` exists | VERIFIED | `views.rs:2325` |
| `docs/htui-ssh.md:116`, `:278` say in-app installs come with M4 | AMENDED-OK → A10 | `:116` installs and logins; `:278-279` logins only |
| FakeSsh runs with `HOME`, `TMPDIR`, `PATH` set, rest inherited | VERIFIED | `ssh/testkit.rs:24-30`, `:141`, `:150` |
| FakeDocker `exec` without `-e` inherits env with container `HOME`; volume contents survive `rm` via `vdata/` | VERIFIED | `docker/testkit.rs:8`, `:14-34`, `:432-437` |
| P63/T3/T5: install over FakeDocker sees the same root and paths in every container | FALSIFIED → U1, settled by A11 | `HOME=$base/home/htui`, `base=$root/$ctr` (`docker/testkit.rs:404-405`, `:432`); no `/home/htui` rewrite (`:409-415`) |
| `htui/tests/it/install.rs` fixture server and a glob-tool `install_row` | VERIFIED | `install.rs:58-280`, `install_row` `:234-258` |
| `TargetKind::owner` answers `MOD-131`, pinned in model tests | VERIFIED | `target.rs:409-418`, `:916-918`, `:1302-1310`, `:1543-1545`, `:1582`, `:1613-1615` |
| T9: a further `"MOD-131"` pin in `store/conformance.rs` | FALSIFIED → A8 | `git grep`: none there; `htui-orch/src/engine.rs:22627` is a literal not read from `owner()` |
| MOD-185 and MOD-105 open with the cited texts | VERIFIED | `HANDOFF.md:1044-1050`, `:654-674` |
| No `Cargo.toml` change: `tempfile` is an htui-agent dependency | FALSIFIED → A2 | `htui-agent/Cargo.toml:79-85` (dev only); `htui/Cargo.toml:75` (normal) |
| `FakeTier2` exists for `serve_here` tests | FALSIFIED → A3 | no such type; per-file tier-2 stand-ins in `htui-agent/tests/it/{install,probe,child_probe}.rs` |
| `COMMAND_TIMEOUT` 30 min; `STAGING_MAX_AGE` 1 h | VERIFIED | `install/mod.rs:85`, `:70` |
| `launch::declares_install`; `AgentRuntime::with_ssh_cli`/`with_ssh_helper`; `Backend::agent_boxes`; `helper_runs` generic over `TargetChannel` | VERIFIED | `launch.rs:153`; `agent_worker.rs:1020`, `:1029`; `htui-store/src/backend.rs:655`; `docker/probe.rs:281` |
| Patterns table anchors | AMENDED-OK | `boxes.rs` `on_tool_frame` is `:1366`; `ensure_helper` `:499`; the rest exact |
| `live-docker-ssh` group already filters `ssh_live`/`ssh_docker_live` | VERIFIED | `.config/nextest.toml` override `binary(it) and test(/^(docker\|ssh\|ssh_docker)_live::/)` |
| Test modules named in checks exist (or are created by the task) | VERIFIED | htui-agent `tests/it/main.rs`: install, tool_*, ssh_probe, ssh_docker_probe, docker_probe, ssh_docker_cli, docker_host, ssh_launch; htui: install, child_probe_cmd, ssh_probe, ssh_docker_probe, box_settings, settings, target_settings, keys, keys_file, ssh_live, ssh_docker_live; new: target_install, ssh_install, target_install_cmd |
| Lib-test filters select tests | AMENDED-OK | T1 `--lib -- install::` selects only `install::component_catalogue` unit tests (no other `install/` file has `#[cfg(test)]`); T3/T5/T6 filters hit existing `#[cfg(test)]` modules |
| Every check is crate-scoped | FALSIFIED → A7 | T8 used `--workspace --no-run` |
| Task independence: T7 (the only task marked parallel) vs T1–T6, T8, T9 | VERIFIED | T7 owns `docs/htui-ssh.md`, `docs/htui-docker.md`; no other task lists either; intersection empty. Serial-lane overlaps (not parallel): T1∩T2 `install/mod.rs`, T2∩T3 `htui-agent/tests/it/main.rs` |
