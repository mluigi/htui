# ssh targets: another Linux machine, reached by ssh

An **ssh target** is another machine this box reaches with `ssh`. htui logs in there as you, runs
its own executable there as a helper, and runs a run's work there: its clones, its agents and its
commands. This is MOD-131; its docker twin is [`htui-docker.md`](htui-docker.md). An **ssh_docker
target** runs a run's work in a container on such a machine's docker instead (see [ssh_docker
targets](#ssh_docker-targets)).

An ssh target is **added, probed and retired** in **Settings › Targets**, and its remote box is
listed in **Settings › Boxes**. Before its first probe its why reads `no box yet · p probes it`;
once a probe bound it, it reads `ready` and runs start on it like on any target. Every key below is
named as `keys.toml` binds it by default, with its action (see [`htui-keys.md`](htui-keys.md) to
change one).

- [Prerequisites](#prerequisites)
- [Adding](#adding)
- [Probing](#probing)
- [Installing an agent](#installing-an-agent)
- [Logging in](#logging-in)
- [Runs](#runs)
- [Retiring](#retiring)
- [ssh_docker targets](#ssh_docker-targets)
- [Sentences](#sentences)

## Prerequisites

- **This box is Linux.** htui uploads its own executable to the remote, so the remote must run it.
  On any other OS adding and probing an ssh target are refused: `ssh targets are driven from Linux
  only: htui uploads its own executable to the remote, which must be a Linux machine of this box's
  architecture`. There `n` offers no kind at all, and its notice gives docker's refusal (see
  [`htui-docker.md`](htui-docker.md#prerequisites)), a `;`, then this one.
- **The remote is Linux, of this box's architecture**, with a libc this build of htui runs on: the
  same distribution release as this box, or newer, is the simple choice.
- **An `ssh` client** on this box's `PATH` (OpenSSH).
- **A login without a prompt.** htui never types a password or a passphrase and never answers a
  host-key question: this box needs a key (or an ssh agent) the remote accepts, and the remote's
  host key must already be in your `known_hosts`. Run the login command once by hand, for example
  `ssh -p 2222 -l ci dev.example`, to check both.
- **A POSIX login shell** on the remote (`sh`, `bash`, `zsh`; not `fish` or `csh`), with `git` on
  its `PATH`.
- **Stream-local forwarding** allowed by the remote's sshd: `AllowStreamLocalForwarding yes` (or
  `all`) and `DisableForwarding no` (the defaults). A run's agent sessions reach this box through a
  forwarded socket.

Any box of yours drives an ssh target: it is not bound to the box that added it, and any box can
probe it, retire it, and start runs on it. The box that starts a run drives it: it logs in, and a
target it cannot reach fails the run at prepare as `unreachable from <this box>` (see
[Sentences](#sentences)), even when another box reaches it fine.

## Adding

`n` (`common.new`) opens the form on its `name`, below a `kind` row. Move to the `kind` row with
`Shift+Tab` or `Up` (`settings.targets.prev_field`) and pick `ssh` with `Right` or `l`
(`choice.next`; `Left` or `h`, `choice.prev`, goes back to `docker`). The header then reads `new
ssh target, a machine this box reaches by ssh`, and the fields are:

- `name`: the target's name;
- `host`: what you type after `ssh`, a hostname, an address, or an alias from your
  `~/.ssh/config`;
- `user` (optional): the login name, `-l`; left blank (or only spaces), there is no user and
  ssh's configuration decides;
- `port` (optional): `-p`; left blank, ssh's configuration decides.

`Enter` (`field.submit`) adds, `Esc` (`field.cancel`) cancels. A host that is empty, longer
than 255 characters, holds anything but ASCII letters, digits and `._:%[]-`, or starts with `-`
is refused; so is a user that is not blank and holds anything but ASCII letters, digits and `._-`,
or starts with `-` (no shell metacharacter reaches the remote's login shell); and a port that is
not a number from 1 to 65535 (see
[Sentences](#sentences)). The add stores the target unbound and selects it (`added target <name> ·
p probes it`); it does not probe and does not connect.

The detail shows the target's `host`, `user` and `port` (a dash for what ssh's configuration
decides), its status and why, its remote `box` (`none yet` before the first probe), the last probe
and the box it was probed from, the agents found there and how to log each in.

## Probing

`p` (`settings.targets.probe`) probes the selected ssh target from this box; its row reads
`probing…` until it answers. A probe:

1. asks the remote what it is (`uname -s`, `uname -m`, `uname -n`) and refuses one that is not
   Linux of this box's architecture;
2. binds a target probed for the first time to a new **remote box**, a machine box named by the
   remote's `uname -n`, listed in Settings › Boxes as `machine · remote · ssh target <name>`. Each
   ssh target gets a box of its own, even when the remote runs an htui box of its own: the probe
   sees the ssh login's view, which may differ from that box's;
3. checks that the login shell reads POSIX quoting;
4. uploads this box's `htui` to `~/.cache/htui/helper/<version>-<hash>/htui` on the remote when
   it is not already there, checks its sha256, and runs `htui --version` there;
5. checks that the remote's sshd forwards a socket to this box;
6. runs `htui child-probe` there, which looks for the remote's tools and agents the way the probe
   of a box does, and refuses a remote without `git`;
7. records what it found on the remote box and the target, naming this box as its prober.

A probe that fails before the target has a remote box (the remote cannot be reached, or its
platform is refused) is reported and not recorded. Once the target has a box, a failed probe
records its error, whose first line is the detail's `why` (off Linux, where the kind reads
`planned`, its `probe error` row). A failure of this box itself (no `ssh`
client, not Linux, its own `htui` executable unreadable) is only reported, never recorded: the
target is shared by every box, and another box may reach it fine. When two boxes probe a new
target at once, the second finds it bound by the first and probes that remote box. The outcome is
the section's notice too.

## Installing an agent

An agent whose row declares an in-app source (the registry entry Settings › Agents installs on
this box) is installed on a bound ssh target from **Settings › Targets**, from any box of yours:
every remote call goes through this box's own `ssh` client, configuration and `known_hosts`, never
through the box that probed the target.

- `a` (`settings.targets.agents`) on a bound ssh or ssh_docker target opens its agents list,
  headed `agents on target <name>`: one row per enabled agent, with its name, its status on the
  target's remote box (`—` when no probe wrote one), and `installable`, `no in-app source`, or
  the progress cell of the install that runs it. `Esc` (`common.back`) leaves the list, `r`
  (`common.reload`) reads it again.
- `i` (`settings.targets.install`) plans an install of the highlighted agent; its row reads
  `planning…`. Planning asks the remote for its install root (the versions already there, its
  install manifest, its free space), reads the registry here, and opens the question under the
  list, for example:

  ```
  on      target devbox (ci@dev.example port 2222)
  install <registry id> <version> for <agent> (<platform>)
  from    <archive URL> — 41.2 MiB
  into    /home/ci/.local/share/htui/agents/<registry id>/<version>
  licence <licence> — y accepts these terms
  digest  sha256 published: verified before unpacking
  disk    3.1 GiB free, 164.8 MiB needed (4× the archive)
  existing none
  ```

  The `into` line, the free space and the existing versions are the remote's. A registry entry
  that publishes no digest says so on the `digest` line before anything is downloaded.
- `y` (`confirm.yes`) installs exactly what the question shows; `n` or `Esc` declines
  (`install declined`).
- `x` (`settings.targets.cancel`) cancels the running install (see the rule below).

A plan that fails because the registry or the archive cannot be reached shows the manual steps
under the list instead, as Settings › Agents does.

**The steps**, as the progress cell reads them:

1. `downloading…`, `verifying…`: the archive is downloaded **on this box**, into a private
   scratch directory, and its sha256 checked against the registry's. A mismatch fails the install
   and nothing is sent to the remote. The remote needs no route to the registry, no proxy and no
   `curl`, `tar` or `unzip`: it never fetches anything.
2. `uploading…`: the verified archive goes over the ssh connection into `<root>/.staging/` on
   the remote, under the root the remote reports at that moment (one that moved since the plan
   fails the install: plan again). A staging entry left behind is removed by a later install once
   it is an hour old.
3. On the remote, `htui target-install` (the helper the probe uploaded) hashes the uploaded file
   and refuses one that is not the archive this box downloaded, then runs the same pipeline as an
   install on this box: the published digest again, the unpack (with its archive rules), the new
   version set aside, promoted, probed, then kept or rolled back to the version before it. A
   failed install never costs the version that worked.
4. `probing…`: this box then probes **the whole target**, exactly as `p` does, and records
   it on the target and its remote box with this box as the prober. The agent's status in that
   probe is the verdict: `<agent> <version> installed on <target> · <status>`, or `… · the
   re-probe failed: <why>`. A failed install reads `install of <version> on <target> failed:
   <line>; <previous version> restored` (or `the tree is left in place` when there was none).
   The remote pipeline's own probe only decides keep or roll back; the row is the re-probe's.
   Once `htui target-install` started, a failure (its `Failed` answer, a timeout, a lost
   connection or report) may still have changed the target, so the re-probe runs all the same
   and the failure reads `on <target>: <why> · the re-probe reads <agent> <status>`. A failure
   before it (the download, the upload) re-probes nothing and reads `on <target>: <why>`.

**Where the tree lands.** Under the login's own data directory, as the login's user: nothing
needs root. The root is `$HTUI_AGENTS_ROOT` when the login's environment sets it, else
`$XDG_DATA_HOME/htui/agents`, else `~/.local/share/htui/agents`, and a version lives in
`<root>/<registry id>/<version>/`. `htui child-probe` runs in the same login with the same
environment, so every later probe finds the tree there. It survives the run, the probe and htui
itself: it is outside `~/htui-runs`, and nothing htui removes on the remote touches it, a retire
included.

**Cancel.** `x` stops the install while it downloads, verifies and uploads (a partial upload is
removed by the upload itself, or by the next install's sweep). Once `htui target-install` runs on
the remote it finishes, as an install on this box does past its promote, within 30 minutes: the
row reads `cancelling…` until it ends, and the target is re-probed as after any install.

**What is refused**, each before anything is sent, and why:

- a target of another kind: a docker target's agents come from its image (MOD-185 installs into
  one), a machine's own target's from Settings › Agents;
- a retired target, and an unbound one (probe it first: the install needs the remote box the
  probe binds);
- an agent with no in-app source (`no in-app source` in the list);
- a second install, a login or a box probe on this box: one install at a time, since each ends by
  writing an agent's row;
- an install while this box probes a target, and a target probe (`p`) while an install runs:
  the install ends with the target's whole re-probe, and two would race on its rows;
- a remote of another OS or architecture than this box (the probe's sentence): this box's `htui`
  runs there;
- a remote where the helper does not run, and every refusal of an install on this box: no
  archive for the remote's platform, too little free space **on the remote**, a newer version
  already there.

An agent installed this way that probes `unauthenticated` gets its `logins` line at once; log
it in as below.

## Logging in

An agent the probe finds installed but not logged in is listed `unauthenticated`, and the
`logins` line shows how to log it in, for example:

```
logins          claude run:
ssh -t -p 2222 -l ci -- dev.example
                then log in to claude there as its vendor documents
```

Run the command in a terminal on this box, log the agent in on the remote as its vendor documents,
and leave the shell. Probe the target again (`p`): the agent then reads `ready`. htui stores no
login and never sees one. An agent missing on the remote is installed in-app
([Installing an agent](#installing-an-agent)); its login stays this printed command (an in-app
login is MOD-105).

## Runs

A run on an ssh target lives in one directory under the ssh user's login directory,
`~/htui-runs/<run>`: each repo's clone (`htui-runs/<run>/<repo>`), the steps' own trees under
`steps/`, the run's marker `.htui-run` (which server and box drive it), and `.htui`, a directory of
the user's own (mode `0700`) for what the run's processes need:

- `htui-exec-<token>.pid`, the process group of each agent session and command, and the
  `.killed` marks a stop leaves;
- `<token>.sock`, each agent process's socket back to this box, which ssh forwards to htui's MCP
  relay here, so the agent reaches htui's tools;
- `<session>.addr`, each session's address, a link to its live process's socket;
- `cfg/`, the configuration a CLI agent is handed each turn;
- `.sweep`, the mark the run's sweep compares pid files against.

**The login directory.** A socket's path is at most 107 bytes, and a run's sockets live under
`<home>/htui-runs/<run>/.htui/`, so the login directory may be **36 bytes at most**
(`/home/someone` fits easily; a deep home does not). It must also hold no `:` and no whitespace,
which a socket forward cannot name. Both are checked when the run opens, before anything is made
there, and refused with their own sentence (see [Sentences](#sentences)).

**What an agent gets.** The agent runs under the uploaded `htui` as `htui target-session`, in the
remote login's environment, minus what htui strips for every agent, plus the run's variables. The
variables (the agent's settings, the run's secrets, the relay's token) cross on the session's
stdin, before the agent's own input, and never as an argument on either machine, so no process
list shows them. Your database connection string never reaches the remote. As on any box, a
variable is visible in the agent's `/proc/<pid>/environ` for as long as it runs. A command (a
verify, a check) gets the login's environment only. ssh agent forwarding stays off.

**A CLI agent's configuration.** It names htui's tools and holds the relay's token. On the
remote it is never a file: the helper keeps it in an anonymous in-memory file (`memfd`) and links
its path under `cfg/` to that, for the life of the turn. Only on a remote that refuses `memfd` is it
a file of mode `0600`, removed when the turn ends, or with the run's directory when the turn is
killed.

**One connection per session.** htui's commands on a remote (git, the clones, a verify, a stop)
share one ssh connection, kept open 60 seconds after the last. An agent session does not: each
session, and each turn of a CLI agent (a new process each turn), opens a connection of its own, so
its socket forward lives and dies with it and a lost shared connection never takes every session
down. Each costs a handshake: a key that asks for a touch or a confirmation (a FIDO key,
`ssh-add -c`) asks once per session and once per CLI turn.

**Stops and losses.** Cancelling a run, or a step's stop, signals the agent's process group on the
remote through the shared connection, then kills it. A lost connection fails the turn like any
agent that ended, and the run resumes as it would here; the process the link left on the remote
is killed at the run's next session, whose open sweeps every recorded group the run no longer
holds. The run's end, or its cancel, kills every group it recorded and removes `~/htui-runs/<run>`.

**After a crash.** When the process driving a run dies before the run's end, its directory stays
on the remote, with any agent still running there. The next run that opens on the same target,
from any box of the same server (database), finds it by its marker, and the run sweep releases
it once the run it belongs to has ended or is gone: its groups killed, its directory removed. Each
htui process looks for such runs at its first open on each target, and there also removes the
`.killed` marks under `~/.cache/htui/run` older than an hour.

## Retiring

`d` (`settings.targets.retire`) asks `retire target <name>? Its remote box stays listed in
Settings › Boxes.`, or for a target no probe has bound yet `retire target <name>? It has no box
yet; nothing stays listed in Settings › Boxes.`, answered with `y` (`confirm.yes`) or `n`
(`confirm.no`); `retired target <name>` once it applied. The remote box is then listed as
`<name> (retired)`. A target bound to a remote box is retired, never deleted: the store refuses a
delete with `target <name> is bound to its remote box; retire it instead`.

Nothing is removed on the remote at retire. What htui leaves there, under the login directory of
the ssh user:

- `~/htui-runs/<run>`, a run's directory, when the process that ran it crashed before its end
  removed it and no run opened on the target since (see [Runs](#runs));
- `~/.cache/htui/helper/<version>-<hash>/htui`, the uploaded helper, one per version of htui;
- `~/.cache/htui/run`, a directory of the user's own (mode `0700`) with the pid files and kill
  marks of the commands htui runs there.

Remove them by hand once no box drives the remote any more.

## ssh_docker targets

An **ssh_docker target** runs a run's work in a container on another Linux machine's docker,
reached by `ssh`: [docker targets](htui-docker.md)' container, on an [ssh target](#adding)'s
machine. Every docker command goes to the docker CLI of the remote login, through the same ssh
client, configuration and `known_hosts` as an ssh target's; this box needs no `docker` of its own.
Any box of yours drives one, as an ssh target.

### Prerequisites

Everything an [ssh target](#prerequisites) needs, the 36-byte login directory included (see
[Runs](#runs)), and on the remote machine:

- **`docker` on the login's `PATH`**, the CLI of a running daemon;
- **a rootful daemon without `userns-remap`.** A container runs as the login's own user and group
  ids, so the files it writes in the run's directory there are the login's. Rootless docker, or a
  daemon that remaps user namespaces, maps them to other ids and is refused at the probe;
- **a login in the `docker` group** (or one that may otherwise use the daemon's socket). Without
  it every docker command is refused with `the login on <dest> may not use its docker daemon: …`;
- **an image** the remote's docker has or can `docker pull`, built as a docker target's is (see
  [`htui-docker.md`](htui-docker.md#the-image)): a libc this box's `htui` runs on, `git`, `sh`, and
  the agents, installed outside `/home/htui`.

A run of a project that uses components is refused at prepare (`the project uses components,
which start on this box only: a ssh_docker target cannot run them; run it on the local target`):
`docker compose` is never run over ssh.

### Adding

`n` (`common.new`), then on the `kind` row `Right` or `l` (`choice.next`) past `ssh` to
`ssh_docker`. The header reads `new ssh_docker target, a container on a machine this box reaches
by ssh`, and the fields are an ssh target's (`name`, `host`, `user`, `port`, checked the same way)
then `image`, a reference such as `htui-agents:1`, checked as a docker target's image. The add
stores the target unbound and selects it (`added target <name> · p probes it`); it does not probe
and does not connect. Off Linux the kind is not offered, and an add is refused with the ssh
targets' `ssh targets are driven from Linux only: …`.

The detail shows the `host`, `user`, `port` and `image`, the digest the last probe recorded, the
status and why, the container box and the remote machine, the last probe and the box it was
probed from, the agents found in the image and how to log each in. Before the first probe the why
reads `no box yet · p probes it`; a target whose remote machine has no `docker` tag is
`unreachable`, with `the remote machine has no docker tag · p probes it`.

### Probing

`p` (`settings.targets.probe`) probes the selected ssh_docker target from this box in two steps.

1. **The machine.** A target probed for the first time is bound to two new boxes: the remote
   machine, named by the remote's `uname -n` and listed in Settings › Boxes as `machine · remote ·
   ssh_docker target <name>`, and its container box, named after the target (`<name> (container)`
   when that is the machine's own name); the machine's box takes the remote's `uname -m` as its
   architecture. Then the machine is probed as an ssh target's remote is
   ([Probing](#probing), steps 1 and 3 to 6, with no agents): its platform, the login shell's
   quoting, the helper uploaded to `~/.cache/htui/helper/` and run, the forwarding check, and the
   machine's tools and tags. Its outcome is recorded on the remote machine's box once the whole
   probe has succeeded, the image step included: a failure in either step is recorded on the
   target alone, and the machine's box keeps what its last good probe found.
2. **The image.** htui reads the login's user and group ids and its home (`id -u`, `id -g`,
   `$HOME`), then asks the daemon `docker info --format '{{json .SecurityOptions}}'` and refuses
   one that runs rootless or with `userns-remap`; a failed `docker info`, or an answer that is not
   a JSON array, fails the probe. Then it runs a docker target's probe
   ([`htui-docker.md`](htui-docker.md#settings--targets), steps 1 to 5) on the remote's docker: the
   image's ID (pulled there when absent), the logins volume `htui-home-<target id>` there, a
   throwaway probe container as the login's ids with the uploaded helper at `/opt/htui/bin/htui`,
   `htui --version` and `htui child-probe` inside it, and the probe container removed on every
   path. Its outcome (the image ID, the agents and their status) is recorded on the target and its
   container box.

As for an ssh target, a failure of this box's own (no `ssh` client, not Linux, its own `htui`
unreadable), or one before the target has its boxes, is reported and not recorded; once the target
is bound, a failed probe records its error, whose first line is the detail's `why` (off Linux,
its `probe error` row).

### Installing an agent

`a`, `i`, `y` and `x` work as on an ssh target ([Installing an agent](#installing-an-agent)),
with the same steps, verdict and cancel rule. The question's `on` line names the place as
`image <image> on <dest>`, and on the remote:

- the remote machine is checked as for a probe (its platform, the helper uploaded and run), then
  htui reads the login's ids and makes an **install container** of the target's image,
  `htui-install-<target id>-<12 hex>`, as the probe container is made: the login's ids, the helper
  at `/opt/htui/bin/htui` (which must run in the image), and the target's logins volume
  `htui-home-<target id>` at `/home/htui`. The upload and `htui target-install` run in it, and
  it is removed on every path, a cancel included;
- the tree lands in `/home/htui/.local/share/htui/agents/<registry id>/<version>/`, on that
  volume. Every probe and run container mounts it, so the tree survives the install container and
  a new image; a retire leaves it with the volume. The image is never changed: agents baked into
  it stay as they are;
- an image whose `ENV` puts the install root outside `/home/htui` (`XDG_DATA_HOME` or
  `HTUI_AGENTS_ROOT`) is refused: a tree there would go with the container.

### Logging in

The `logins` line of an agent the probe found `unauthenticated` logs in inside a throwaway
container of the image on the remote, with the target's logins volume, where the login persists:

```
logins          claude run:
ssh -t -p 2222 -l ci -- dev.example 'docker run --rm -it --user "$(id -u):$(id -g)" -e HOME=/home/htui -v htui-home-<target id>:/home/htui --entrypoint sh htui-agents:1 -l'
                then log in to claude there as its vendor documents
```

The remote's shell expands `$(id -u)` and `$(id -g)`, so the container runs as the login's ids, as
a run's does. Log in, leave the shell, and probe again (`p`). The login stays this printed
command, for an agent installed in-app too (an in-app login is MOD-105).

### Runs

A run opens as on an ssh target: `~/htui-runs/<run>` on the remote, its marker, its `.htui`
directory (mode `0700`), the run sweep's checks; the same **36-byte login directory** rule holds,
because the sessions' sockets are forwarded into that `.htui`. Then htui makes the run's
container on the remote's docker, `htui-run-<run id>`, from the image ID the last probe recorded,
as the login's ids, with:

- a volume of the same name at `/htui`, where each repository's clone is seeded from a git bundle
  of your checkout on this box (the container needs no git credentials and no network for it);
- the target's logins volume `htui-home-<target id>` at `/home/htui`;
- the uploaded helper, read-only, at `/opt/htui/bin/htui`;
- the run's `.htui` directory, read-write, at **`/opt/htui/.htui`**: each session's forwarded
  socket, its address and its staged CLI configuration live there, seen from the container.

A container made by another build of htui (another helper) is made again, the run's volume kept.

**Sessions.** Each agent session, and each turn of a CLI agent, is one ssh connection of its own,
`ssh -T -R … -- <host> docker exec -i -w /htui/<…> htui-run-<run id> …`: the socket forward, the
variables and the agent's input share that one connection, so the forward lives and dies with
the `docker exec`. The agent runs under `htui target-session` inside the container. Its variables
cross on the session's stdin, as on an ssh target: neither this box's `ssh` command line nor the
remote's `docker exec` holds a value, and your database connection string never reaches the
remote. htui's own commands (git, a verify, a stop) share one connection, as on an ssh target.

**Stops and sweeps.** The process groups a run's sessions start are recorded inside the
container, under `/tmp/pids-htui-run-<run id>`, never on the remote machine itself. A stop
signals, then kills, the group with a `docker exec` on the shared connection. Each open of the
run sweeps, inside the container, every recorded group the run no longer holds.

**Cleanup.** When the run ends, or is cancelled, its container (with every process in it), its
volume, `~/htui-runs/<run>` on the remote and its directory on this box are removed. A removal
that fails, or a run whose driving process crashed, is left to the run sweep: once a run opens on
the same target, the sweep of any box of the same database (`htui.server`) lists the run
containers on the remote's docker and removes those whose run has ended or is gone, whichever box
made them. A live run's container is kept. The logins volume stays. So a run cancelled after
htui restarted, before any run on an ssh_docker target opened in the new process, keeps its
container and volume on the remote until a later open on the same target finds them.

**Retiring** is an ssh target's ([Retiring](#retiring)): its boxes stay listed, the store refuses
a delete of a bound target, and nothing is removed on the remote. Besides what an ssh target
leaves, the logins volume `htui-home-<target id>` stays on the remote's docker: the question of a
bound target names it, and once the retire applied the notice gives the command that removes it,
`ssh [-p <port>] [-l <user>] -- <host> docker volume rm htui-home-<target id>`; run it once no box
uses the target.

### ssh_docker sentences

Besides every [ssh sentence](#sentences) for the login, and a docker target's for the image and
its container (whose `image_gone` still reads `on this box` for the remote's image):

| When | Sentence |
|---|---|
| No `docker` on the login's `PATH` | ``no `docker` on the PATH of <dest>'s login: an ssh_docker target runs its containers through the docker CLI there`` |
| The daemon does not answer | `the docker daemon on <dest> cannot be reached by its login's docker CLI: <docker's line>` |
| The login is not in the `docker` group | ``the login on <dest> may not use its docker daemon: add it to the `docker` group, or use a login that is in it`` |
| Rootless docker or `userns-remap` | `the docker daemon on <dest> runs rootless or with userns-remap: an ssh_docker target runs its containers as the login's own user and group ids, which such a daemon maps to others, so the run's files there would not be the login's` |
| The login's ids or home unreadable | `the user, group and home of the login on <dest> could not be read: <why>` |
| `docker info` failed or answered no JSON array | `docker info failed: <line>` |
| A `docker compose` over ssh | `docker compose is not run on <dest> over ssh: a run's components start only on this box's own docker, so a run with components cannot use an ssh_docker target` |
| The helper does not run in the image | `this box's htui cannot run inside image <image>: <line>; the image needs a libc this build runs on` |
| Binding a remote container to another kind (a store refusal) | `only an ssh_docker target takes a remote machine and its container; <name> is <kind>` |
| An install into an image whose `ENV` moves the install root off the logins volume | `image <image> puts the agents' install root at <root>, outside the home volume every container of the target mounts: an install there would go with the container; unset XDG_DATA_HOME and HTUI_AGENTS_ROOT in the image` |

## Sentences

What the add, the probe, an install, and later a run, say when something is refused. `<dest>` is
`[user@]host`, then ` port <n>` when a port is set.

| When | Sentence |
|---|---|
| A bad host | `` "<host>" cannot be an ssh host: a host is what follows `ssh`, 1 to 255 of ASCII letters, digits and `._:%[]-`, not starting with `-` `` |
| A bad user | `` "<user>" cannot be an ssh user: a user is 1 to 255 of ASCII letters, digits and `._-`, not starting with `-` `` |
| A bad port | `<port> cannot be an ssh port: a port is a number from 1 to 65535` |
| No `ssh` on this box | `no usable ssh client on this box (<detail>): htui reaches ssh targets through it` |
| Unknown host key | `` the host key of <dest> is not known on this box: run `<login command>` once by hand to check and accept it `` |
| Changed host key | `the host key of <dest> has changed since this box last saw it: …` |
| Login refused | `<dest> refused the login: htui logs in without a prompt, so this box needs a key (or an agent) <dest> accepts; …` |
| Unreachable | `<dest> cannot be reached over ssh: <ssh's line>` |
| Another platform | `target <name> is a <os> <arch> machine, and this box drives only Linux <arch> ones over ssh: htui runs its own executable there` |
| Not a POSIX login shell | `the login shell on <dest> does not read POSIX shell quoting (a quoted argument came back changed): …` |
| The helper does not run | `this box's htui cannot run on <dest>: <line>; the remote needs a libc this build runs on` |
| A corrupt upload | `the htui executable uploaded to <dest> does not match this box's (its sha256 differs), so it was removed; …` |
| No forwarding | `<dest> refused to forward a socket: its sshd needs AllowStreamLocalForwarding yes (or all) and DisableForwarding no` |
| No `git` there | the probe of a box's own sentence for a missing `git` |
| The link was lost | `the ssh connection to <dest> was lost while a command ran there; it may still be running on <dest>` |
| Not reachable from the box that drives the run | `` prepare could not reach target `<name>`: unreachable from <this box>: <why> ``, `<why>` one of the sentences above |
| A login directory too long for a run's sockets | `the login directory <home> on <dest> is too long: a run's sockets live under it, and a socket's path leaves room for a login directory of 36 bytes at most` |
| A login directory with `:` or whitespace | ``the login directory <home> on <dest> holds `:` or whitespace, which a socket forward cannot name: htui needs a login directory without them there`` |
| This box's MCP relay is not open | `htui's MCP relay is not open on this box, so the agent on <dest> cannot reach htui's tools: check this box's log for why the relay did not start, then run the step again` |
| A variable name an environment cannot carry | ``the variable name "<name>" cannot be passed to an ssh target: a name is not empty and holds no `=` or NUL`` |
| A variable value with a NUL byte (the value is never shown) | `the value of the variable <name> holds a NUL byte, which no process environment carries, so it cannot be passed to an ssh target` |
| A command given variables | `a command on <dest> cannot be given variables: htui passes them to an ssh target on a session's stdin only, never as an argument` |
| A CLI configuration that cannot be staged (outside its directory, or over 1 MiB in all) | `the file <path> cannot be staged on the ssh target: <why>` |
| The helper could not set a session up (the agent never ran; exit 125) | `htui-exec: <why>`, for example `htui-exec: the session's stdin preamble was refused: <why>` |
| An install on a target of another kind (`a` or `i`) | `target <name> is a docker target: installing an agent into one comes with MOD-185`; `target <name> runs on this box: install its agents in Settings › Agents` |
| An install on a target no probe has bound | `target <name> is not bound to a box; attach one before probing it` (probe it with `p`) |
| An install of an agent with no in-app source | ``nothing declares how to install `<agent>` `` (the list reads `no in-app source`) |
| An install while another install, a login or a box probe runs on this box | `an install is already running for agent <id> on target <id>` (or the running one's own sentence) |
| An install while this box probes a target | `a target probe is running on this box; try again once it has finished` |
| A target probe (`p`) while a target install runs | `an agent install on a target is running on this box; probe once it has finished` |
| The archive on the remote is not the one this box downloaded (`<dest>` reads `image <image> on <dest>` on ssh_docker) | `the archive uploaded to <dest> does not match the one this box downloaded (its sha256 differs), so it was removed and nothing was unpacked; check the target's disk space and install again` |
| `htui target-install` answered something unreadable | `htui target-install on <dest> answered no readable report: <why>` |
| The remote's helper speaks another install protocol | `htui target-install speaks protocol <n>, and the input is protocol <m>` |
