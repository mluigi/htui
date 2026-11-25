# ssh targets: another Linux machine, reached by ssh

An **ssh target** is another machine this box reaches with `ssh`. htui logs in there as you, runs
its own executable there as a helper, and runs a run's work there: its clones, its agents and its
commands. This is MOD-131; its docker twin is [`htui-docker.md`](htui-docker.md).

An ssh target is **added, probed and retired** in **Settings › Targets**, and its remote box is
listed in **Settings › Boxes**. Before its first probe its why reads `no box yet · p probes it`;
once a probe bound it, it reads `ready` and runs start on it like on any target. Every key below is
named as `keys.toml` binds it by default, with its action (see [`htui-keys.md`](htui-keys.md) to
change one).

- [Prerequisites](#prerequisites)
- [Adding](#adding)
- [Probing](#probing)
- [Logging in](#logging-in)
- [Runs](#runs)
- [Retiring](#retiring)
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
records its error, shown as the detail's `probe error`. A failure of this box itself (no `ssh`
client, not Linux, its own `htui` executable unreadable) is only reported, never recorded: the
target is shared by every box, and another box may reach it fine. When two boxes probe a new
target at once, the second finds it bound by the first and probes that remote box. The outcome is
the section's notice too.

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
login and never sees one; in-app installs and logins come later (MOD-131 M4).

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

## Sentences

What the add, the probe, and later a run, say when something is refused. `<dest>` is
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
