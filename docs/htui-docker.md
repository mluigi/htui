# Docker targets: an item's agents in a container on this box

A **docker target** runs a run's work in a container on this box instead of in a worktree of your
checkout. The run gets a clone of its repositories inside its own container, its agents, commands
and verification run there, and its branch comes back to your checkout only when you collect it.
A plain folder is never cloned: a run whose repositories include one is refused at prepare, since
a folder runs only on the box that holds it.
Your checkout, your home directory and your agents' settings on this box are out of the agents'
reach. This is MOD-44. A machine reached by ssh is an ssh target instead, and a container on
such a machine's docker an ssh_docker target: see [`htui-ssh.md`](htui-ssh.md) and its [ssh_docker
targets](htui-ssh.md#ssh_docker-targets).

A docker target is created in **Settings › Targets**, probed from this box, logged in once, and
then picked as a workspace's default target on the Workspaces tab. Every key below is named as
`keys.toml` binds it by default, with its action (see [`htui-keys.md`](htui-keys.md) to change
one).

- [Prerequisites](#prerequisites)
- [The image](#the-image)
- [Settings › Targets](#settings--targets)
- [Logging in](#logging-in)
- [Picking the target](#picking-the-target)
- [What a run does](#what-a-run-does)
- [Secrets](#secrets)
- [Paths a collect asks about](#paths-a-collect-asks-about)
- [Cleanup](#cleanup)
- [Troubleshooting](#troubleshooting)

## Prerequisites

- **Linux.** A container runs as this box's own UID and GID, so the files it writes in its volumes
  are yours. On any other OS the section still lists targets, but adding and probing one are
  refused: `docker targets run on Linux only: htui runs a container as this box's UID and GID,
  which only a Linux docker host maps onto a volume's files`.
- **A docker daemon** this user can reach, and the `docker` CLI on the `PATH`. htui drives
  containers only through that CLI; podman alone is not driven.
- **This box probed with the `docker` tag.** Probe this box in **Settings › Boxes** (`p`,
  `settings.boxes.probe`): the probe gives it the `docker` tag when it finds a `docker` (or
  `podman`) CLI. A tag you
  declare there (`t`, `settings.boxes.edit_tags`) counts too. Without it every **probed** docker
  target of this box reads `this box has no docker tag · probe it in Settings › Boxes` and is
  `unreachable` (one never probed reads `never probed` first).
- **The executor on this box.** A docker target belongs to this box: the run is walked by this
  box's executor (the TUI, or [`htui worker`](htui-worker.md)), and a start on another box is
  refused with `target <name> belongs to box <owner>; start the run there or choose another
  target`.

## The image

htui builds nothing. You name an image that is already on this box, or that `docker pull` can
fetch; the first probe pulls it when it is absent. A run never pulls: it uses the image the last
probe ran in, by its ID.

The image needs:

- **a libc this box's `htui` runs on.** htui mounts its own executable read-only in the container
  at `/opt/htui/bin/htui` and runs it there, for the probe and for the agents' MCP relay. A glibc
  build of htui needs a glibc image at least as new as the one it was built against: the same
  distribution release as this box is the simple choice. An Alpine (musl) image does not run it.
- **`git`**, on the `PATH`: a run's clone is made with it.
- **`sh`**, plus `sleep` and `chown` (any base image has them): the container's entrypoint is
  replaced by `sleep`, and htui hands the volumes to your user once when it creates a container.
- **the agents** you mean to run there, on the `PATH`. htui installs nothing into the image.
  Install them outside `/home/htui`: that path is the target's logins volume, mounted over
  whatever the image has there.

A docker target's agents still come from its image, or from what you install through its login
shell ([Logging in](#logging-in)): Settings › Targets installs agents in-app on ssh and ssh_docker
targets only, and an in-app install into a docker target is MOD-185.

A reference Dockerfile, to adapt:

```dockerfile
# The same release as this box, or newer, so this box's htui runs inside.
FROM ubuntu:24.04

RUN apt-get update \
 && apt-get install -y --no-install-recommends git ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*

# Install each agent you run here as its vendor documents, system-wide, on the PATH
# (for example under /usr/local/bin), not under /home/htui.
```

Build it with `docker build -t htui-agents:1 .` and name `htui-agents:1` as the target's image.
After you rebuild the image under the same name, probe the target again (`p`): runs keep using the
image the last probe recorded until then.

## Settings › Targets

The section lists every target that is not retired, this box's own `local` target included, with
its kind and status. The detail on the right shows the selected target's image, the digest its last
probe recorded (`sha256:` and 12 hex digits), its status and why, its container box and the
machine that runs it (`(this box)`), when it was last probed and from which box (`probed from`),
the agents the probe found with their status, how to log each one in, and a pointer for `collect
asks` (see [Paths a collect asks about](#paths-a-collect-asks-about)).

| Key | Action |
|---|---|
| `j` / `k` | Move (`list.down`, `list.up`) |
| `n` (`common.new`) | Add a docker target |
| `p` (`settings.targets.probe`) | Probe the selected target from this box |
| `d` (`settings.targets.retire`) | Retire the selected target |
| `r` (`common.reload`) | Read the list again |

A `local` target, and a docker target whose machine is another box, are only shown. `p` on a
`local` target says `target <name>: only a docker, ssh or ssh_docker target is probed here; a machine's own
target is probed in Settings › Boxes`, and `d` says `target <name> is this machine's own target; it is not
retired` (`target <name> is <host>'s own target; it is not retired` when it is another box's own
target, whose detail reads `<host>'s own target; probe it on that machine`). On another box's
docker target both say `target <name> belongs to box <host>; manage it
there`. Without a database connection the list is the local copy's, every docker row's status
reads `offline` (`offline · its status needs the server`), and `n`, `p` and `d` are refused.

**Status.** A docker target is one of:

- `unprepared`: it has no container box yet (`no container box yet · p probes it`), or was never
  probed (`never probed · p probes it`);
- `unreachable`: its last probe failed (the why is the probe's error), or this box has no `docker`
  tag;
- `ready`: `ready · probed <age>`.

A run starts only on a `ready` target; otherwise the start is refused with `target <name> is
<status>; probe it before starting a run on it`.

**Adding.** `n` opens the form (`new docker target, bound to a container of this box`) on its
`name`, below a `kind` row that reads `docker` (`Right`/`l`, `choice.next`, there makes it an
[ssh target](htui-ssh.md#adding)), with two fields, `name` and `image`. `Tab`
(`settings.targets.next_field`) and `Shift+Tab` (`settings.targets.prev_field`) move between the
rows, `Enter` (`field.submit`) adds, `Esc`
(`field.cancel`) cancels. The image is a reference such as `htui-agents:1`; one that is empty,
longer than 512 bytes, starts with `-`, or holds a space is refused with `target <name>: the image
must be 1 to 512 bytes, not start with -, and hold no space or control character`. The add
creates the target and a container box for it under this box, named after the target (`<name>
(container)` when that is this box's own hostname), and selects it: `added target <name> · p
probes it`. The add does not probe.

**Probing.** `p` probes the selected target from this box, off the screen's thread; its row reads
`probing…` until it answers, and one probe runs at a time (`a target probe is running on this
box; try again once it has finished`). A probe:

1. reads the image's ID, pulling the image first only when it is absent from this box;
2. creates the target's logins volume, `htui-home-<target id>`, when it is absent;
3. starts a throwaway probe container `htui-probe-<target id>-<12 hex digits>` from the image (the
   suffix is the probe's own, so two probes of one target never meet), as your user, with the
   logins volume at `/home/htui` and this box's `htui` at `/opt/htui/bin/htui`;
4. runs `htui --version` there, then `htui child-probe`, which looks for the image's tools and
   agents the way the probe of a box does, and refuses an image without `git`;
5. records what it found on the container box and the target (its image ID, the agents and their
   status), and removes the probe container, whatever happened.

A failed probe records its error: the target is `unreachable` and the error is its why until a
probe succeeds. The probe's outcome is the section's notice too (`target <name> probed: <status> ·
<n> agent rows`, or `target <name> probe failed: <why>`).

**Retiring.** `d` asks `retire target <name>? Its container box stays listed in Settings › Boxes;
the logins volume htui-home-<target id> is kept.`, answered with `y` (`confirm.yes`) or `n`
(`confirm.no`). Once retired the target leaves the list and no new run starts on it:
`retired target <name> · docker volume rm htui-home-<target id> removes its logins`. If the target
changed under the question (a probe finished meanwhile), nothing is retired and the list is read
again: `changed elsewhere; nothing was retired — reloaded; d asks again`. A target that an item,
a workflow, a project, a workspace or the Settings default still names is not retired: `target
<name> is used by <users>; set them to inherit or another target first`.

## Logging in

An agent the probe finds installed but not logged in is listed `unauthenticated`, and the
`logins` line shows how to log it in, for example:

```
logins          claude run:
docker run --rm -it --user 1000:1000 -e HOME=/home/htui -v
htui-home-<target id>:/home/htui --entrypoint sh htui-agents:1 -l
                then log in to claude there as its vendor documents
```

The command has lines of its own across the whole detail pane, broken only at spaces, so a word of
it is never split. Copy the command into a terminal on this box. It opens a login shell in a throwaway container of
the image, as your user, with the target's logins volume as its home. Log the agent in there as
its vendor documents, then leave the shell. The login is kept in the volume `htui-home-<target
id>`, which every probe and every run of this target mounts at `/home/htui`, so it is done once
per target, not per run. Probe the target again (`p`): the agent then reads `ready` and, once
every agent does, the line reads `all logged in`.

The command is derived from the probe's rows every time the section reads them; htui stores no
login and never sees one.

## Picking the target

On the Workspaces tab, `T` (`workspaces.target`) on a workspace opens its **Default target**
picker. Each target is listed with its kind; one that is not ready carries its why (`never
probed`, the probe's error, …). Choosing one that is not ready still saves it, and says so:
`default target of <workspace> is <name>, which is <status>: runs there are refused until it is
ready (<why>)`.

An item runs on the first target set on its item, its workflow, its project, its workspace or the
Settings default, in that order; a workspace's default reaches every item under it that sets none
of its own. In auto mode, in the queue overlay and in the Backlog filter's `ready here`, an item whose
target is a docker target is judged on its container box: its required tags are checked against
the tags the target's probe found in the image, not this box's. Without a database connection
the `ready here` filter judges every item on this box, as before.

## What a run does

A run on a docker target starts like any other, with `R` (`backlog.runs.start_run`) or in auto
mode, and is walked by this box's executor. The Runs pane shows its stages as steps:

1. **`prepare · <target>`.** htui makes the run's container, `htui-run-<run id>`, from the image
   the last probe recorded, with a volume of the same name at `/htui`, the logins volume at
   `/home/htui`, and this box's `htui`, MCP relay socket and run directory under `/opt/htui`. It
   then seeds a clone of each repository of the run from a git bundle made from your checkout on
   this box: the container needs no git credentials and no network for it, and the clone cannot
   push. A run with a plain folder among its repositories is refused here, before the container is
   made: a folder runs on the box that holds it only.
2. **The steps.** Each step's agent runs in the container, through `docker exec`, in a worktree of
   that clone, and so do its `command_run` calls and the step's verification. The command queue,
   its class limits and its rows stay this box's: the container shares this box's CPU. A step's
   agent reaches htui's MCP tools through the relay socket mounted in the container (see
   [`htui-mcp.md`](htui-mcp.md#the-socket)). A step that ran there cannot be promoted to a chat:
   `step <step> ran in its run's container on the target, not on this box; a chat with it is not
   supported yet` (MOD-186 brings it).
3. **`collect branch`.** After the last step the run parks, and the step reads `b collects the
   branch`. `b` (`backlog.runs.collect`) brings the run's branch back to this box as a bundle,
   checks it before any object reaches your repository, and moves the local branch
   `htui/item/<key>` (`htui/run/<run id>` when the item's key makes no branch name) to its tip.
   The branch must not be checked out anywhere. When the collect would rewrite that branch, or
   the run changed a path that runs code on this box, the **Collect branch** question lists them
   (`` `<repo>` changes <paths> ``, `` `<repo>` replaces <branch> at <short> ``) and asks
   `collect it?`: `y` (`confirm.yes`) collects, `n` (`confirm.no`) leaves it parked. The Waiting
   overlay lists a parked collect too.

When the run ends, its container, its volume and its run directory on this box are removed. The
logins volume stays.

## Secrets

The environment a step's agent is launched with, its project's secrets from the [secret
provider](htui-secrets.md) among it, is passed into each `docker exec` by name, `-e NAME`, with the value in the `docker` client's own environment: no value is written on a
command line, in the image or in the container's configuration, and each exec gets only its own.
Two kinds of name cannot be passed, because the `docker` client on this box would read them for
itself: `HOME` and every name starting `DOCKER_` (`the environment variable <name> cannot be passed
into a container: the docker client on this box reads it for its own configuration (HOME and every
DOCKER_ name)`).

## Paths a collect asks about

A collect always asks before it moves a branch whose new commits change a path that runs code on
this box once you check the branch out or work in it: agent instructions and settings
(`.claude/`, `CLAUDE.md`, `AGENTS.md`, `.mcp.json`, …), git hooks, editor and devcontainer
settings, `.cargo/`, `build.rs`, `package.json`, `.envrc`, `Makefile`, `compose.yaml` and the like.

A project adds its own in **Settings › Prompt**, on the project's `collect_confirm_paths` row
(`e` (`common.edit`)): a comma-separated list of up to 64 repo-relative paths, where one ending in
`/` is a directory. An empty text clears it. The target's detail points there:
`per project: collect_confirm_paths in Settings › Prompt`.

## Cleanup

Everything htui makes in docker carries labels, so nothing is stored to find it again:

- `htui.box`: the box that made it;
- `htui.role`: `run` (a run's container and its volume), `probe` (a probe container) or `home` (a
  target's logins volume);
- `htui.target`, and on a run's container and volume `htui.run` and `htui.server` (the database
  that made it).

A run's container and volume are removed when the run ends. A removal that fails is left to the
**sweep**: on every sweep of this box's executor, htui lists the run containers and volumes
labelled with this box and this database, and removes those whose run is gone or has ended. A
live run's container is kept. The sweep never touches what another box, another database or a
person made.

A probe container is not swept: the probe removes its own on every path, a cancelled probe
included. Only one whose htui process was killed mid-probe is left; list and remove it by hand
(while no probe runs):

```
docker ps -a --filter label=htui.role=probe
docker rm -f htui-probe-<target id>-<suffix>
```

A target's logins volume is never removed by htui, not even when the target is retired. List and
remove one by hand:

```
docker volume ls --filter label=htui.role=home
docker volume rm htui-home-<target id>
```

## Troubleshooting

Each sentence below is quoted as htui says it; `<…>` stands for the part that varies.

**`no usable docker CLI on this box (<detail>): htui drives containers through the docker CLI,
and podman alone is not driven`.** No `docker` was found on the `PATH` of the process that walks
the run. Install the docker CLI, or put it on that `PATH` (a worker run as a service has the
service's).

**`the docker daemon cannot be reached from this box: <line>`.** The daemon is down, or this user
cannot use its socket. Check `docker info` as the same user.

**`htui cannot find its own executable to mount in a run's container (<detail>): docker targets
need it`.** The running `htui` binary was moved or deleted. Restart htui.

**`this box's htui cannot run inside image <image>: <line>; the image needs a libc this build runs
on`.** The image's libc is older than, or other than, the one this box's `htui` needs. Use a base
of the same release as this box, or newer ([The image](#the-image)).

**`image <image> has no git on its PATH: a run prepares its clone with git`.** Install `git` in the
image and probe again.

**`the probe inside the container answered no readable report: <why>`.** `htui child-probe` printed
something htui could not read as its report; the why says how. Probe again.

**`target <name> has never been probed: probe it so htui knows which image a run uses`.** Probe it
(`p`).

**`the image target <name> was probed in (<image>, <digest>) is no longer on this box: probe target
<name> again`.** The image was removed or rebuilt. Probe again, which records the image now under
that name.

**`target <name> is <status>; probe it before starting a run on it`.** The target is not ready; its
why in Settings › Targets says what is missing.

**`target <name>: the image must be 1 to 512 bytes, not start with -, and hold no space or control
character`.** The add's image field is empty, too long, starts with `-` (docker would read it as
an option), or holds a space.

**`a target probe is running on this box; try again once it has finished`.** Wait for the first
probe; its row reads `probing…` until it answers.

**`target <name>: only a docker, ssh or ssh_docker target is probed here; a machine's own target is probed in
Settings › Boxes`.** Probe this box in Settings › Boxes instead.

**`target <name> belongs to box <host>; manage it there`.** The target's container runs on another
machine: probe or retire it from htui on that machine.

**`the agent has no launch recorded in <target>: probe the agent on this target, then run the step
again`.** The image's last probe did not find the step's agent. Install it in the image, probe the
target again, then retry the step.

**`htui's MCP relay is not mounted in <target>, so the agent there cannot reach htui's tools:
remove the run's container and run the step again`.** The run's container was made without this
box's relay socket mounted: the relay was not open when it was made, or when the session
started. Remove the container only, `docker rm -f htui-run-<run id>`: its volume keeps
the clone, and the step's retry makes the container again with the relay.

**`the run directory <dir> is not private: htui needs it to be a directory of its own user with
mode 0700, since it holds a session's MCP config; remove it and run the step again`.** Something
else created or loosened that directory on this box. Remove it and retry the step.

**`repo <repo> has no clone on this run's target`.** The run's clone is missing from its container
(for example, its volume was removed by hand). Cancel the run and start a new one.

**`` prepare could not reach target `<target>`: `<repo>` is a plain folder: it runs on this box only ``.**
The run's scope holds a plain folder, which is never cloned onto a target; the run fails at its
`prepare` step and no container is made. Run the item on this box's own target instead.

**`the tree <path> is gone from the target`.** A step's worktree was removed from the container
while the run was live, so its command never ran. Cancel the run and start a new one.

**`the committed tree of <dir> could not be copied to this box: <why>`.** The snapshot htui reads
the step's files from (for excerpts) could not be made; the why says how.

**`copy isolation runs as a worktree on a target: the clone is the run's own`.** Not an error: a
`copy` phase works in a worktree of the run's clone, and its step notes it. Only git repositories
reach a target: a plain folder's `copy` (its manifest and copy-back, see
[`htui-worker.md`](htui-worker.md#a-folders-copy-and-its-manifest)) happens on this box only.

**`step <step> ran in its run's container on the target, not on this box; a chat with it is not
supported yet`.** `p` (`backlog.runs.promote`) on a step of a container run. Approve, reject or retry it instead.
