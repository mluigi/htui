# ssh targets: another Linux machine, reached by ssh

An **ssh target** is another machine this box reaches with `ssh`. htui logs in there as you, runs
its own executable there as a helper, and (from MOD-131 M2) runs a run's work there. This is
MOD-131; its docker twin is [`htui-docker.md`](htui-docker.md).

In this milestone an ssh target can be **added, probed and retired** in **Settings › Targets**,
and its remote box is listed in **Settings › Boxes**. It is not yet runnable: its status reads
`planned` and its why `planned · runs once MOD-131 lands` until runs arrive in MOD-131 M2. Every
key below is named as `keys.toml` binds it by default, with its action (see
[`htui-keys.md`](htui-keys.md) to change one).

- [Prerequisites](#prerequisites)
- [Adding](#adding)
- [Probing](#probing)
- [Logging in](#logging-in)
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
probe it, retire it, and (from M2) start runs on it.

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

## Retiring

`d` (`settings.targets.retire`) asks `retire target <name>? Its remote box stays listed in
Settings › Boxes.`, or for a target no probe has bound yet `retire target <name>? It has no box
yet; nothing stays listed in Settings › Boxes.`, answered with `y` (`confirm.yes`) or `n`
(`confirm.no`); `retired target <name>` once it applied. The remote box is then listed as
`<name> (retired)`. A target bound to a remote box is retired, never deleted: the store refuses a
delete with `target <name> is bound to its remote box; retire it instead`.

Nothing is removed on the remote, at retire or ever. What htui leaves there, under the login
directory of the ssh user:

- `~/htui-runs/<run>`, a run's directory, when the process that ran it crashed before its end
  removed it (from M2);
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
