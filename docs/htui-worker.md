# `htui worker`: running runs without a terminal

`htui worker` is the headless half of `htui`. It runs on a box (a machine with its own `box.toml`),
connects to your Postgres, and walks that box's runs with no terminal attached, so a run outlives
the TUI session that started it. It is part of `htui`, started by you and talking only to your
Postgres; it is not a hosted service (`docs/REQUIREMENTS.md` R-ID-2, R-ORCH-12).

```
htui worker [--pool-size N] [--dsn-stdin] [--qdrant-key-stdin] [--log PATH]
```

- [What it does, and what it does not do yet](#what-it-does-and-what-it-does-not-do-yet)
- [Isolation per repo: git repos, plain folders and repo-less runs](#isolation-per-repo-git-repos-plain-folders-and-repo-less-runs)
- [Who executes on a box: the executor setting](#who-executes-on-a-box-the-executor-setting)
- [The TUI on a worker box](#the-tui-on-a-worker-box)
- [Permission requests on worker steps](#permission-requests-on-worker-steps)
- [htui's MCP tools on worker steps](#htuis-mcp-tools-on-worker-steps)
- [Cancelling a run the worker walks](#cancelling-a-run-the-worker-walks)
- [Follow-ups on worker steps](#follow-ups-on-worker-steps)
- [Upgrading: migrate from a TUI first](#upgrading-migrate-from-a-tui-first)
- [Where the DSN comes from](#where-the-dsn-comes-from)
- [Where the Qdrant API key comes from](#where-the-qdrant-api-key-comes-from)
- [Pool size](#pool-size)
- [The concepts index](#the-concepts-index)
- [Logs](#logs)
- [Exit codes](#exit-codes)
- [A run whose resume keeps failing](#a-run-whose-resume-keeps-failing)
- [A queued cancel interrupted halfway](#a-queued-cancel-interrupted-halfway)
- [Error reports](#error-reports)
- [Provisioning a remote box](#provisioning-a-remote-box)
- [Running it as a systemd service](#running-it-as-a-systemd-service)

## What it does, and what it does not do yet

What it does:

- Connects headless: it never upgrades the database and never asks anything. A pending, newer or
  dirty schema, or an `htui` build older than the database requires, is refused before anything is
  written. Start the TUI once to apply migrations, or upgrade the binary (see
  [Upgrading](#upgrading-migrate-from-a-tui-first)).
- Uses the same `box.toml` as the TUI (see [Where htui keeps its files](../README.md#where-htui-keeps-its-files)),
  so it **is** the TUI's box. Run it as the same OS user, with the same configuration directory,
  as the TUI whose runs it should take over. A worker that mints its own `box.toml` is another box,
  and never sees the TUI's runs.
- Every 5 seconds, when the box's executor is `worker`: claims the box's queued runs in the order
  they were queued, adopts the box's `running` runs that nobody holds (a lease given back or
  lapsed), and walks them. It refreshes each walk's lease and fences itself before its lease can
  lapse, exactly as the TUI does. It also lands the finished work of the box's runs on repos set to
  `push`: it takes each pending integration record under a lease, checks the run's commits are on
  the target branch, and fast-forwards the remote's target branch with the box's own git
  credentials (never forced, never prompting). A remote that moved, or a push git refuses, parks
  the record as refused with its reason and an item note; the item's dependents wait until its
  records have landed. A remote that cannot be reached (no answer, a failed lookup, a refused
  connection, a server error) leaves the record pending, and a later sweep tries again. The walk
  lands a run itself as soon as it finishes; the sweep is the recovery path after a crash or a
  lapsed lease, and its land pass runs after the sweep's claims, so a remote that does not answer
  never holds up the queue.
- Picks up a repo or checkout change (a repo added, a checkout path set or moved) at the next
  sweep when no run is walking, with no restart; `copy_max_total_bytes` is read again at that
  point. While a run is walking, the worker keeps adopting but its sweep claims no queued run
  until its walks rest, so no walk has its checkouts moved under it. A run whose claim the worker already had to put back (its slot full, or its
  scope overlapping a walk) is still claimed when one of the walks rests, with the checkouts the
  worker read before the change. A change to the box's command limits alone reaches the worker
  at its next sweep with no run walking, with no restart; while a run is walking, the worker keeps
  the limits it had, and refuses nothing.
- At start and then once an hour, after the sweep's land pass, checks the project memory of every
  workspace's projects for freshness on a task of its own, so a slow git never holds up the next
  sweep. A worker shutting down stops it between entries. An
  entry is marked suspect when a requirement it rests on changed since, when a path it is pinned
  to changed on the repo's default branch since the pinned commit, or when the prompts that
  showed it failed too often (a trusted entry is exempt from that last check). The pin check reads
  the box's own checkout and its local default branch, never fetched, so a checkout that lags
  only delays a mark. A run's entry left suspect for `memory_suspect_retire_days` (14 days unless
  the project or the app setting says otherwise) is retired; a person's entry, a trusted one, and
  one a person amended, re-confirmed or trusted are never retired. Every change is
  compare-and-set: when another box or a person changed the entry first, the worker leaves it.
  It runs whether or not `memory_capture` is on, since existing entries still reach prompts. When
  the box has no usable `git`, pins stay unchecked and the worker logs a warning once.
- Marks the box as seen (`box.last_seen_at`) once at start and then every minute, whatever the
  executor. When the box's executor is `worker`, the same beat also records the executor's own
  check-in (`box.executor_seen_at`), which the Runs pane of every TUI reads to tell a queued run's
  worker is there (see [Is it working?](#is-it-working)).
- Logs `htui worker ready` once connected, with the box id and the pool size.
- Hosts htui's MCP tools for the sessions it starts, on a private local socket; nothing listens
  on the network (see [htui's MCP tools](#htuis-mcp-tools-on-worker-steps)).
- Parks a step whose agent asks for a permission its policy does not settle, until someone
  answers it from the **Runs** pane of any TUI that holds the DSN (see
  [Permission requests](#permission-requests-on-worker-steps)).
- Applies a cancel requested from any TUI: it reads requests every second and stops the walk
  gracefully (see [Cancelling](#cancelling-a-run-the-worker-walks)).
- Sends a step's agent a follow-up queued from any TUI, when its current turn ends (see
  [Follow-ups](#follow-ups-on-worker-steps)).
- Stops on SIGINT or SIGTERM (Ctrl-C, Ctrl-Break, closing the console or a system shutdown on
  Windows): it drops its walks at once, waits a short grace period for their tasks to end and
  gives their leases back, then exits 0. A step it interrupted is reset and retried by the next sweep on the box. This stop is a hard
  drop, not a graceful cancel: a step parked on a permission request is not answered first (see
  [below](#permission-requests-on-worker-steps)).

What it does not do yet:

- It does not install itself; `htui provision <host>` installs it on another Linux machine (see
  [Provisioning a remote box](#provisioning-a-remote-box)). The
  [sample unit](#running-it-as-a-systemd-service) is for doing it by hand.

## Isolation per repo: git repos, plain folders and repo-less runs

A project's repos are git checkouts or plain folders: each is registered as one or the other in
Settings › Hierarchy, and the kind never changes (archive the repo and register it again). A step's
phase names one isolation mode, and each repo of the run's scope gets it as its kind allows:

| Phase isolation | A git repo | A plain folder |
|---|---|---|
| `worktree` | a worktree on the run's branch | a copy, as under `copy` |
| `copy` | a copy of the checkout | a copy with a manifest, copied back once the step is `done` |
| `local` | the checkout itself | the folder itself |
| `shared_serialized` | the checkout, one session at a time | refused when the run starts: `` `<repo>` is a plain folder: `shared_serialized` needs git; set `<phase>` to `copy` or `local` `` |

Each tree row of a step records the mode its repo got, so a step can hold a worktree of a git repo
beside a copy of a folder; every tree is `<run>/<step>/<repo name>/` under the box's trees
directory. A folder has no commits, branch, remote or integration record: its steps write no
commit row, no run branch names it, and it integrates `local` only. The item's close-out table
gives each folder tree of a `done` step a row: `folder: <n> files changed` (`folder: 1 file
changed`), `folder: not copied back`, or `in place` (`local`). Two more refusals when the run starts: a phase that fans out
above 1 over a folder it copies (only one copy can go back), and a `divide` phase with a folder in
scope (its parts are merged with git). A driven target never runs a folder (see
[`htui-docker.md`](htui-docker.md#what-a-run-does)).

### A folder's copy and its manifest

When a step copies a folder, htui also writes a **manifest**: the sha256 of every file the copy
starts with (a symlink by its target text), at `<run>/manifests/<step>/<repo name>.json` beside the
run's trees, outside the session's working directory, so the agent never sees it. Only the
project's own copy excludes apply: the build directories a git repo's copy skips when the project
names none (`target/`, `node_modules/`, `out/`, `dist/`, ...) are a folder's like any other, since
a folder's `out/` is as likely documents. `copy_max_total_bytes` applies as for a git repo. A
`.git` at any depth (a nested repository's own data) and special files (FIFOs, sockets, devices)
are never copied, recorded or written back. The tree's base reads `folder:sha256:<digest of the
manifest>`, and a folder worked in place `folder:local`. A copy left without its manifest by a
crash is made again when the step is retried.

Once the step is `done` and its git trees are merged, htui **copies the folder back**: every file
the agent added, changed or deleted in the copy since the manifest is written to the folder, or
removed from it, one file at a time through a temporary file and a rename. Excluded paths are never
read or written, and nothing outside the folder is ever written. The count goes on the tree row and
into the close-out. A copy-back cut short (a crash, a lapsed lease) is simply run again: a file the
folder already holds as the copy has it counts as written, and a temporary file the crash left in
the folder (`.<name>.htui-tmp-<nonce>`) is removed first. A tree row that already has its count is
not copied back a second time. The copy and its manifest go with the
run's directory when the run is cleaned up; the folder itself is never removed.

### `folder_conflict`: you and the agent changed the same file

The copy-back compares three pictures of each path: the manifest (what the copy started with), the
copy now, and the folder now. A path the agent changed is a **conflict** when the folder changed it
too, to something else. One conflict anywhere refuses the whole copy-back, and nothing is written in
any folder of the step: the step stays `done`, the run parks, and the item gets the note

```
reconcile refused for step <step> at position <n>: folder_conflict: <repo> (copy at <copy>): <path>, <path>; the step stays `done` and the run is parked
```

naming the step's copy and the first 20 paths, then `and <n> more`. To clear it, **resolve each
named file**: make the file in the folder and the file in the step's copy (`<copy>/<path>`, kept
while the run is parked; cancelling the run removes it with the run's directory, so take what you
want from it first) the same, holding your version, the agent's
or a merge of both. Then **Unblock** the item (`u`): the run reconciles the step again and copies
the folder back, now with no conflict. A file you put back as it was when the step started takes
the agent's version.

`folder_manifest_missing: <repo>: the copy's manifest is gone, so nothing is copied back` parks the
run the same way when the manifest was removed by hand: nothing can tell the agent's changes from
the folder's any more. Copy what you want from the step's copy by hand, then cancel the run.
`folder_manifest_changed: <repo>: the copy's manifest is not the one written when the copy was
made, so nothing is copied back` parks it the same way when the manifest's digest is no longer the
tree's base (the manifest sits next to the session's folder, where a step could rewrite it); the
remedy is the same.

### Runs with no repo

A project may have no live repo at all. Its steps run in a **session folder** of their own,
`<run>/<step>/` under the box's trees directory, which htui records as the step's isolation path; no
`git` is run for them, so a box with no usable git walks them. The step's verification runs there,
and a promoted step's chat opens there. A phase flagged `needs_repo` refuses such a run when it
starts: `` `<phase>` needs a repo and this project has none ``. (The seeded graphs flag no phase;
an existing software project's `reproduce`, `implement`, `fix` and `review` phases were flagged
when its database was upgraded.) An item of such a project names no touched paths: each is refused
with "this project has no repos, so it has no paths to touch".

## Sending a run to another box

A run goes to another machine (MOD-43 M1) in two ways:

- **`O` (run on box)** on the Runs pane opens the **Run on** picker, one row per machine of yours
  (containers are left out): its hostname (`· this box` on this one), its executor, when it was
  last seen (`seen 12 s`, `4 min`, `3 h`, `2 d`, by the database's clock), then `ready`, the
  item's tags it lacks (`needs <tags>`), or the item's repositories it has no checkout of
  (`no checkout of <repos>`; never on this box, whose own isolator answers a local run). `j`/`k`
  move, `y` starts the run there, `n` or `Esc` closes. A row that lacks tags or a checkout, or
  whose executor this build does not know, is listed, but `y` on it puts the reason on the status
  line and sends nothing. The run's target then reads `runs on <name> · picked for this run`.
- **A cascaded `local` target.** Each machine has one `local` target, created the first time you
  send a run there with `O`. An item, workflow, project or workspace whose target is another
  machine's `local` target, or the Settings default when it names one, sends its run there, with
  `R` and in auto mode alike.

A machine's `local` target is named after its hostname: `<hostname>`, or, when another target
already holds that name, `<hostname cut to 53 chars> (<first 8 hex of the box id>)`. It keeps that
first name when the machine's hostname changes later. The target line shows this name.

The run is created `queued` for that machine and this box never claims it: that machine's
executor (its worker, or a TUI on it if its executor is `tui`) claims it at its next poll and walks
it in a worktree of its own checkout. The Runs pane shows `queued`, its target line
`runs on <name>` and its box column the machine. A run started with `O` or `R` is not a queue
entry, so it shows there only; an entry auto mode admitted for that machine also reads
`queued for <hostname>` in the queue overlay until the run starts there, then
`running on <hostname>`. Under the run, the pane says whether that machine's executor is checking
in (see [Is it working?](#is-it-working)).

**Refusals.** A start is refused, and no run is created, when:

- the machine has no checkout of a repository in the run's scope: `box <host> has no checkout of
  <repos>; open htui on that box and set the path in Settings › Hierarchy, or choose another box`;
- the machine's executor is a value this build does not know: ``box <host>'s executor `<value>`
  is not known to this build; set it in Settings › Boxes or choose another box``;
- the machine lacks the item's required tags: the usual missing-tags sentence. After any `R`
  refused this way, this box's own start included, the pane offers the machines that have them
  (`Run on a box with <tags>`, or `no box has <tags>` on the status line), provided no key was
  pressed between `R` and the refusal. Choosing one unblocks the item and starts the run there.
  A machine with no checkout of the item's repositories is listed but cannot be chosen (`y` puts
  the no-checkout sentence on the status line), so the offer never unblocks an item it cannot
  start. Any other key drops the offer;
- this box's own executor is unknown: every start is refused here, one for another machine
  included (I-1 fails closed).

A start picked with `O` that is refused blocks nothing and writes no note; the sentence goes to the
status line. A start whose target came from the cascade blocks the item and notes the reason, as
any refused start does. A target of another kind that belongs to another box still refuses:
`target <name> belongs to box <owner>; start the run there or choose another target`.

**In auto mode** this box's runner admits an entry whose cascade names another machine's `local`
target as an `auto` run of its batch, queued for that machine. The run holds no slot here: this
box's slots count only the runs it executes or drives, and the other machine's claim checks its
own. Within one sweep each admission still counts against this box's free slots, so admissions to
other machines are paced by this box's free slots, about every 5 seconds. The batch stays open
while any of its runs is live, wherever it runs, and its spend cap covers them all. Whether an
entry is ready is judged on the box its target runs on, its required tags included: an entry
whose target is another machine's `local` target is admitted when that machine has its tags, even
if this box lacks them, and is not admitted while that machine lacks them.

**A container on this box.** A run can also go to a [docker target](htui-docker.md): a container
on this box, made from an image you name in Settings › Targets, where the run's agents, commands
and verification run, and whose branch comes back when you collect it. Such a run is walked by
this box's executor like a local one; only its place differs. Its readiness, in auto mode too, is
judged on the target's container box, whose tags are those the target's probe found in the image.

## Is it working?

The Runs pane puts a two-line label under each running step, and under each queued run (and a
running one between steps whose walk is gone): the mark and an age, then the detail. It reads the
same whichever box walks the run.

Under a running step:

- **`◉ working · 12 s`**, `last event 12 s ago`: the step's agent stored an event within the quiet
  window.
- **`◎ quiet · 4 min`**: the walk holds its lease, but nothing was stored within the quiet window:
  `last event 4 min ago`, `no event in 3 min` (nothing stored since the step started) or
  `no event yet`. An agent thinking through a long turn reads this; it is not a fault.
- **`⚠ waiting on you · 3 min`**, `2 requests · execute`: the step's agent asked for a permission
  and waits for an answer (see [Permission requests](#permission-requests-on-worker-steps)); the
  age is the oldest request's, the tool its.
- **`⧗ overdue · 12 min`**, `past its 2 h deadline`: past its phase's deadline, measured from the
  step's start as the walking box stamped it, as the walk measures it. The walk cuts the session at
  its deadline, so a live walk shows this only in the moments before the step settles.
- **`? unknown · 6 min`**: nothing proves the walk alive: `lease lapsed 6 min ago` (its executor
  stopped renewing the lease), `lease given back 2 min ago`, or `no lease held`. A walk that died
  is adopted by its box's executor at its next sweep (see
  [If the worker crashes](#if-the-worker-crashes)).
  Offline it reads `? unknown · offline`, `the database is offline`, dimmed: nothing was read.

Under a queued run:

- **`◌ queued · 20 s`**, `worker on <host> seen 20 s ago`: the box's executor (`worker`, or `tui`
  when a TUI on that box executes) checked in within the no-worker window, so something is there
  to pick the run up when it is admitted: its slots, budget, tags and workspace stops still apply,
  so a live executor can still leave it queued.
- **`⊗ no worker · 6 min`**, `worker on <host> not seen`: it has not checked in within the window,
  or **`⊗ no worker`**, `never seen`: it never has. Start the worker on that box (or a TUI, for a
  `tui` box), or send the run elsewhere. ``unknown `<value>` on <host>``: the box's executor is a
  value this build does not know, so nothing there will take it.

The check-in is the executor's own: a `worker` box is checked in by `htui worker` alone, a `tui`
box by a TUI on it alone (once when it starts, then every minute). A TUI open on a `worker` box
still marks the box as seen, but not as its executor, so it never makes a silent worker read
`queued`.

**The windows** are in Settings › Queue, app-wide: **quiet after** (default 120 s, one lease's
time to live; 10 to 86 400 s) and **no worker after** (default 150 s, two missed check-ins plus
30 s; 90 to 86 400 s). A value out of range is ignored and the default used.

**The ages** are the database's clock, as of the pane's last read: every 4 seconds while the item
has a live run, and on every notification (see [The TUI on a worker box](#the-tui-on-a-worker-box)).
They do not move between reads. Most stamps they measure from are the database's own, so the
walking box's clock does not enter them, with one exception: **`⧗ overdue`** and
**`◎ quiet · no event in …`** measure from the step's start (`run_step.started_at`), which the
walking box stamps, so that box's clock skew shows in those two ages.
`crates/htui/tests/it/liveness_pg.rs` pins the labels against a real Postgres.

## Who executes on a box: the executor setting

Each box has an **executor**, `tui` (the default) or `worker`, stored in the box's settings in
Postgres. Change it in **Settings › Boxes** with `w`, then `y` to confirm (`n` or `Esc` cancels).
`w` proposes the other value; on a value this build does not know, it proposes `tui`.
`htui provision` sets it to `worker` for the box it installs, once that box checks in (see
[Provisioning a remote box](#provisioning-a-remote-box)).

**The rule (I-1):** on a box, only the process whose role matches the executor claims queued runs,
adopts runs nobody holds, or sweeps. With `tui`, the TUI does; with `worker`, `htui worker` does.
Leases and fences, not this rule, are what keep the store correct: if two processes ever act on one
box (during a flip, or on a misconfigured box), the second one's writes are still refused. The rule
makes ownership single, so a TUI exit never interrupts a worker's run.

The executor is read on its own, so a malformed neighbouring setting never turns a `worker` box
back into a `tui` box. A value neither `tui` nor `worker` (written by a newer build, or by hand)
fails closed: **neither** process executes there. The TUI refuses `R` and the walking commands with
"box executor `…` is not known to htui <version>", and the worker idles.

**A worker on a `tui` box idles.** It keeps marking the box as seen, logs the executor once each
time it changes, re-checks it at every poll and exits 0 on a signal. So you can start the worker
before you flip the setting, and a flip in either direction needs no restart.

**Flipping never moves a live lease.**

- **`tui` → `worker`.** Walks the TUI already started keep their leases and heartbeats and run to
  their next rest in the TUI. The TUI's next sweep skips the box, its next command hands back (see
  below), and a run it had queued but not yet claimed stays queued for the worker. When the TUI
  exits, it gives its walks' leases back, and the worker adopts those runs at its next poll; a step
  that was interrupted is reset and retried.
- **`worker` → `tui`.** At its next poll the worker stops claiming and sweeping. Walks it already
  started keep heartbeating until they rest, then it idles. From its next sweep the TUI adopts runs
  whose lease was given back or has lapsed, and claims the box's queued rows, including those it
  queued for the worker, so nothing is stranded.

## The TUI on a worker box

On a box whose executor is `worker`, the TUI still records every decision you make, under the
run's lease, but it no longer walks what comes after. It gives the lease back instead (a
**hand-back**), and the worker adopts the run at its next poll, within about 5 seconds. The worker
finishes it exactly as it would finish a run whose process crashed at that point.

| Key | What the TUI does on a worker box | What the worker then does |
|---|---|---|
| `R` start | Creates the run `queued` for this box. The Runs pane shows `queued`. A run whose target is another machine's `local` target is queued for that machine instead (see [Sending a run to another box](#sending-a-run-to-another-box)). | Claims it and walks it. A run queued for another machine is that machine's to claim. |
| `a` approve, `x` reject | Records the answer, gives the lease back. | An approval merges the step's work and walks on; a rejection loops back or fails the run, as the graph says. |
| `A` accept | Runs the verification in the TUI, records the acceptance, then as `a`. | As `a`. |
| `r` retry | Records the retry and creates the new attempt, gives the lease back. | Walks the new attempt. |
| `s` select | Records the chosen fan-out result, gives the lease back. | Merges the chosen result and walks on. |
| `u` unblock (resume) | Lifts the park only, gives the lease back. | Re-checks the live graph and walks on. `u` that reopens an item or follows a run is unchanged. |
| `p` promote | Unchanged. A parked step promotes and its chat runs in the TUI. A step the worker is walking is refused: "the worker on this box is walking run …; a live step is promoted only by the process that walks it". A live session cannot move between processes. | Keeps walking. |
| `c` cancel | A `queued` run, or one nobody holds, cancels at once as before. A run the worker is walking gets a **cancel request**: the status line says "cancel requested: the run's executor applies it", the Runs pane shows `cancel requested` under the run, and a second `c` says "a cancel is already requested". | Applies it within about a second, gracefully (see [Cancelling](#cancelling-a-run-the-worker-walks)). |
| `1` … `9` | On a step whose session asks for a permission: answers it with that option (see [Permission requests](#permission-requests-on-worker-steps)). | Applies the answer within about a second and the step goes on. |
| `i` follow-up | On a running step: asks for a follow-up for the step's agent, and `Enter` queues it. The Runs pane shows `queued — sent when the current turn ends` under the step. | Sends it to the agent when the current turn ends (see [Follow-ups](#follow-ups-on-worker-steps)). |
| `C`, `T`, `o` | Unchanged. | — |

**Cleanup is not serialised with the worker.** The TUI's cleanup (`c` on a run that has rested,
and `T`) still runs `git worktree remove` in the TUI, and nothing orders it against the worker's
`git worktree add` on the same repository: the locks that order them are per process. A rare race
fails one candidate with a readable error, or leaves a tree behind that `T` removes when you run
it again. A lock across processes is deferred.

Two consequences of recovering "as after a crash":

- **A graph changed mid-run.** A run started since MOD-138 is pinned to its snapshot: the worker
  walks it on whatever was edited in the live graph, and parks it with a "snapshot tampered" note
  only if the run's own frozen phases and edges no longer match its digest. A run started before
  MOD-138 is still checked against the item's **live** step graph: if the graph's shape was edited
  after the run started, the run parks with a "topology mismatch" note instead of walking on its
  original snapshot, as the TUI would have done in process. An approval or selection has already
  been merged by then. Either park is sticky: `u` goes through the same check. Cancel the run (`c`)
  and start a new one.
- **A lost hand-back.** If giving the lease back fails (the database dropped at that moment), the
  worker cannot adopt the run until the lease lapses on its own, after the lease's full
  time-to-live instead of at its next poll. Nothing is lost; the run is just late.

**The Runs pane follows the run** without re-selecting the item. A TUI connected to Postgres
listens for the database's notifications (`LISTEN htui_hint`): every write any process makes to a
run, its steps, its permission requests, its commands, its follow-ups, its plan, its collects, its
landings or its session log tells every TUI which item and run moved, so a collect settled on
another box or a landing's outcome shows as soon as one on this box would, even on a `done` run.
The pane re-reads the item's runs within about a second of a worker's write, on this box or another, and its tool-call chips move as the agent's log grows. A
replay of a step another process is running (**Chat**, the step's log read-only) follows it the same
way: its header reads `following` while new rows arrive, and goes back to `read-only` when the step
rests.

- **How fast.** A worker's new log row reaches the Runs pane of a TUI on another box within a
  second (95 times in 100), and a replay of that step shows the row within a second too; a change of
  a run's or a step's status re-reads the runs within a second. Notifications that arrive close
  together are bunched into one re-read per quarter of a second, so a busy agent does not make
  every TUI re-read on every row.
- **The poll is the backstop.** The pane still reads the runs again every 4 seconds while the
  selected item has a `queued`, `running` or `awaiting_approval` run, and a followed replay reads
  its step again every 2 seconds while the TUI is online. The pane's poll is how a TUI with no
  listener (`--demo`, or offline on the mirror) moves, and both polls cover a notification that
  never arrives.
- **A notification can be lost.** Postgres keeps none for a listener that is not connected: what
  is written while the TUI's listening connection is down (the server restarted, the network
  dropped, the connection was killed) is never told to it. A connection that closes is noticed at
  once; one that goes silent without closing (a NAT or VPN dropped it, the laptop slept) is noticed
  by the listener's probe: after 30 seconds with no notification it asks the server a trivial query,
  and no answer within 5 seconds counts as a lost connection, so within about 30 seconds. When the
  listener connects again, every Runs pane re-reads its item and every followed replay re-reads its
  step, so nothing written meanwhile is missed for longer than that reconnect, and the polls above
  still bound it. A listener that cannot connect logs one `warn` line and retries every 5 seconds.

This is a re-read, not a liveness signal: a run queued on a worker box with no worker running
stays `queued`; the label under it reads `⊗ no worker` with the box and how long since its executor
checked in (see [Is it working?](#is-it-working)). `crates/htui/tests/it/follow_pg.rs` pins the
timings and the reconnect against a real Postgres.

## If the worker crashes

A worker killed mid-run (`kill -9`, an OOM kill, a power cut) loses **at most the step it was
walking**. Nothing is resumed inside the agent's session: the session, its process and any
permission request it was parked on die with the worker. Once the run's lease lapses (its
time-to-live, `lease_ttl_seconds`, 120 s by default), the next worker or TUI on the box that sweeps
adopts the run and decides from what reached Postgres and the step's tree:

| The worker died | What recovery does |
|---|---|
| after the step's session started, before or after some of its log was written | The step fails `interrupted` (its log so far is kept), the item gets a note "… did not finish; … retrying as attempt N", and a new attempt runs in a fresh tree. With the retry budget spent, the run parks instead. |
| after the step's output document was written, before its work was captured | As above: the document alone does not finish a step. |
| after the step's work was captured (every git repository's commit recorded; a plain folder records none) and its document written | The step is settled `done` without a new session, and the run walks on. |

A step whose checkout was used in place and was not clean when the step started is never reset:
the run parks with the tree's path and its starting commit in the note.

**A cancel survives a crash.** A cancel requested while the worker was walking the run, and not yet
applied when it died, is applied by the restarted worker **before** it recovers anything: the run
ends `cancelled`, never walked on and never finished by the recovery itself.

These outcomes are pinned by `crates/htui/tests/worker_crash_pg.rs`, which kills a real worker
process at each of these points and restarts it (MOD-24).

## Permission requests on worker steps

An agent may ask for permission before it runs a tool: an ACP agent over ACP, a `claude-cli` agent
through htui's `permission_prompt` tool (see
[`docs/htui-mcp.md`](htui-mcp.md#permission-prompts-for-claude-cli)). On a step the worker walks,
as on one the TUI walks:

1. **The agent's own policy decides first**, the same policy its chat uses: a rule that allows or
   rejects the call answers at once, and the answer is recorded in the step's log as the policy's.
2. **Otherwise the step parks and waits for a person.** The worker writes the request to Postgres
   (the tool and its title, scrubbed of secrets like the rest of the log, and the options the agent
   offers) and keeps the session open. The **Runs** pane of any TUI connected to the same database,
   on this box or another, shows it under the step: `asks: <what>`, then the options numbered as
   in a chat. Put the cursor on the step and press the option's digit. The worker reads the answer
   within about a second, hands it to the agent, records it in the step's log as yours, and the
   step goes on. The pane [follows the run](#the-tui-on-a-worker-box), so a new request shows up
   within about a second, and at most 4 seconds when a notification is lost.

Things to know:

- **One answer wins.** If two people answer the same request, the first is applied; the second is
  told what happened on the status line (for example "this permission request was already
  answered") and nothing of it is kept.
- **A parked step waits for ever.** There is no timeout. It holds its run's lease and its slot on
  the box meanwhile; cancel the run (`c`) to give both back.
- **Offline there is nothing to answer.** A TUI without a database connection shows no requests,
  and no error either.
- **Only the process walking the step can apply an answer.** A request whose process stopped or
  lost the run can no longer be answered ("the process that asked no longer holds the run") and
  drops out of the pane. When the step is walked again, its new session asks again.
- **Stopping the worker does not answer a parked request.** SIGINT or SIGTERM drops every walk at
  once, a parked one included; the request is left unanswerable and disappears from the pane once
  the lease is given back. The next sweep resets the step and retries it, and its session asks
  again. Cancel the run first if you want it to end as `cancelled` instead.

## htui's MCP tools on worker steps

Every session the worker starts gets htui's MCP server, `htui`, and the worker itself answers it:
the agent writes its document, notes and link proposals through the worker's own connection and
under the walk's lease, and never sees the DSN. What the tools do, and which session gets which, is
in [`docs/htui-mcp.md`](htui-mcp.md).

- **Nothing listens on the network.** The worker opens one local listener, at its first session: a
  Unix socket in a `0700` directory `htui-mcp-<pid>-<8 hex>` under `$XDG_RUNTIME_DIR`, else the
  temporary directory (a named pipe on Windows), and every connection must present its session's
  token. ANA-16 §5.4's "no worker listener socket" is about a control plane other machines could
  reach; this socket is per process, local, gated per session, and gone when the worker stops
  (MOD-11 OQ-1).
- **Under the [systemd unit](#running-it-as-a-systemd-service)** a system service has no
  `XDG_RUNTIME_DIR`, so the directory is in `/tmp`. A worker that is killed leaves it behind; it is
  safe to delete once that pid is gone (see [The socket](htui-mcp.md#the-socket)).
- **A worker that cannot host the tools refuses to start** (exit 2, "htui's MCP tools cannot be
  hosted: …"): every document phase would fail `missing_output` without them. Hosting only
  resolves the worker's own binary, so this happens off Linux only, when that binary has no
  absolute path. The socket is bound at the first session, not at start: a socket directory that
  cannot be created or is not private leaves the worker running and fails each step with
  `agent spawn failed: htui's MCP listener could not start: …`. Under the systemd unit, check that
  `/tmp` is writable.
- **`search_concepts`** is offered to each session that opens while a Qdrant URL is configured:
  the database-wide setting (**Settings › Qdrant** or `htui --set-qdrant-url`), or
  `HTUI_QDRANT_URL` (see [The concepts index](#the-concepts-index)). The worker reads the setting
  once at start and again in the background, at most every 30 seconds while sessions open, so a URL
  set or cleared later applies to the next sessions without a restart. A session keeps what it was
  offered. While Qdrant is down the tool stays offered, and a call answers
  `knowledge search unavailable: <cause>`; a project not indexed yet answers no hits.
- **`command_run`** runs on this box, as the worker's user and with the worker's environment, in
  the box's command queue, which the worker shares with a TUI on the same box. A worker killed
  mid-command holds its slot until the next command of that class asks, 30 seconds later at the
  earliest.

## Cancelling a run the worker walks

`c` on a run the worker is walking (on a `worker` box, or from a TUI on another box) does not stop
it from the TUI: a live session cannot be reached from another process. Instead the TUI writes a
**cancel request** to Postgres, which survives the TUI exiting, and the process that walks the run
applies it:

- **The worker reads cancel requests every second.** It stops the run's walk **gracefully**: a
  permission request the step is parked on is answered `cancelled` (and recorded in the step's
  log), the agent is asked to cancel its turn and given 2 seconds to wind down, and the walk is
  then dropped. The run and its live steps become `cancelled`, as an in-process cancel would make
  them, so a cancel usually takes effect within about 3 seconds (the 2-second grace plus one
  poll), and at most a second later if the agent does not wind down.
- **A request whose executor is not running waits.** It stays pending, with no timeout, and the
  Runs pane keeps showing `cancel requested`. If the worker died holding the run, the request waits
  until the run's lease lapses; from then on the next process on the run's box that reads cancel
  requests applies it: the worker when it starts again (before it recovers the run, see
  [If the worker crashes](#if-the-worker-crashes)), or a TUI open on that box. A run walked on
  another box is cancelled only by a process on that box.
- **A run that ended first is not cancelled.** If the run reached `done` (or failed) before its
  executor read the request, the request is refused with the run's actual status and the run is
  left as it ended.
- **Shutdown is not a cancel.** Stopping the worker drops its walks at once (see above); a pending
  cancel request is applied by the next process on the box that reads cancel requests.

A `c` on a run the TUI itself walks takes the same graceful path, at once, in the TUI.

## Follow-ups on worker steps

While a step's agent works, you can add to what it was asked. Put the cursor on a `running` step
in the **Runs** pane of any TUI connected to the same database, on this box or another, and press
`i`. The footer asks "follow-up for the running step:"; type the text and press `Enter` (`Esc`
drops it). The TUI writes the follow-up to Postgres for that step, and the pane shows
`queued — sent when the current turn ends` under it. The process walking the step, the worker or
a TUI, sends it to the agent in the same session, as its next turn, and the step goes on. Nothing
is restarted, and the step stays `running`.

- **It is sent when the current turn ends, never during one.** The walking process looks for a
  follow-up only when the agent finishes a turn; nothing steers a turn already under way. A long
  turn keeps the follow-up queued until it ends, and so does a turn parked on a
  [permission request](#permission-requests-on-worker-steps): answer it, and the follow-up goes
  when that turn ends. The pane re-reads the run when the walking process sends the follow-up, so
  the line changes to `follow-up sent` within about a second of the turn end, and at most 4 seconds
  when a notification is lost.
- **One at a time per step.** While one is queued, another is refused: "a follow-up is already
  queued". Once it is sent, the next can be queued, and it goes when the turn the first one started
  ends.
- **The TUI checks first.** On a step that cannot take one, `i` says why on the status line and
  sends nothing: "only a running step takes a follow-up; p promotes a parked or failed step to a
  chat", "a judge session takes no follow-up" or "a chat takes follow-ups in its own view". An
  empty text says "a follow-up needs text", and a text that looks like a secret says "not sent: the
  text looks like it holds a credential (…)", naming the rule; both leave the line open, so you can
  edit it.
- **Postgres checks again**, and a refusal there writes nothing and is said on the status line:
  "the run is being cancelled" (a cancel is pending), "a follow-up is already queued", "the
  process walking the step no longer holds the run", "the step's session has not started yet" (the
  step is still preparing its tree or its prompt) or "the step finished its session; promote it to
  continue" (its last turn has ended, and the walk is still finishing the step: verifying it or
  reaching its gate). Once the walk has moved the step on, it is no longer `running`, and the
  refusal is "only a running step takes a follow-up; p promotes a parked or failed step to a
  chat".
- **The walking box scrubs it again before sending.** A text its own scrubber refuses is not sent:
  the line becomes `follow-up refused`, with "the executing box's scrubber refused the text (…)"
  under it.
- **What the pane shows** is the step's latest follow-up:
  `queued — sent when the current turn ends` while it waits, `follow-up sent` once the walking
  process has taken it, or `follow-up refused` and the reason, on up to two more lines. **The text
  is never shown back.** It leaves the database only for the process that sends it, and it is erased from its row as soon as that
  process takes it or it is refused. What stays is the step's log: the follow-up is recorded
  there, scrubbed like the rest, before it is sent, and the step's replay (`Enter`) shows it.
  `follow-up sent` means the walking process took the follow-up, not that the agent received it:
  the step's log, not the label, is the evidence of delivery, and a send that fails fails the step.
- **It counts toward the step's limits.** A follow-up turn runs inside the step's deadline
  (`step_deadline_seconds`, 7200 seconds unless the project or the app setting says otherwise) and
  under the run's spending cap (`per_token_cap_run`), like any other turn. Once the deadline cuts
  the session or the cap stops it, no follow-up is sent.
- **When the session ends, a queued follow-up is refused, not kept.** A session that ended refuses
  it with "the step finished its session; promote it to continue"; a session cancelled or cut by
  its deadline, with "the step's session was cancelled before the follow-up was sent". Cancelling
  the run (`c`) refuses it with "the run was cancelled".
- **Stopping the worker refuses it.** SIGINT or SIGTERM drops every walk at once; each dropped
  walk, while it still holds the run, refuses a follow-up it had not sent with "the step finished
  its session; promote it to continue" before it gives the run back.
- **A walk that died leaves its follow-up queued.** If the worker crashes or loses the run, or a
  stop cannot finish (the database is unreachable, or a walk outlasts the stop's grace window), a
  follow-up it had not sent stays `queued` in the pane, and no process will send it. It is refused,
  "the step finished its session; promote it to continue", when a process on the run's box
  recovers the run (the worker's next sweep, see [If the worker crashes](#if-the-worker-crashes)),
  or "the run was cancelled" when you cancel it.
  Meanwhile another follow-up for the step is refused as already queued; with nothing queued, one
  typed after the dead process's lease has lapsed is refused: "the process walking the step no
  longer holds the run".
- **A database outage at the session's end can strand one.** The walking process tries for about
  30 seconds to close the session's follow-ups; if the database stays unreachable that long, a
  follow-up still queued stays pending, its text still stored. It is never sent. It is refused when
  the run is cancelled ("the run was cancelled") or recovered after a crash, and when the walking
  process gives the run back, having finished it (`done`, `failed` or `cancelled`) or parked it at
  a gate: before it releases the run, it refuses what the run's steps still hold, "the step
  finished its session; promote it to continue" ("the run was cancelled" for a cancel). Only if the
  database is unreachable then too does the row stay pending with its text stored: on a parked run
  until the run is next given back or cancelled, and on a finished run for good, since no process
  takes a finished run again and `c` on a run that has rested is cleanup, not a cancel.
- **Every box upgrades together.** Follow-ups need the migration `0017_follow_up.sql`: apply it
  from a TUI first, and upgrade every TUI and worker on the database at the same time (see
  [Upgrading](#upgrading-migrate-from-a-tui-first)).

## Upgrading: migrate from a TUI first

The worker never changes the database schema (it has no one to ask). So when a new `htui` brings a
migration, upgrade in this order:

1. **Upgrade the TUI and start it once.** It shows the pending migrations and applies them when you
   confirm.
2. **Then start (or restart) the upgraded worker.** Until the database is migrated, a worker built
   with the new migration refuses to start with exit 2 ("… schema migration(s) are pending, and a
   headless process never migrates; start `htui` once to apply them") and writes nothing. Under
   the [systemd unit](#running-it-as-a-systemd-service) below it is simply restarted every 10
   seconds and comes up once the TUI has migrated.

Upgrade the worker's binary too: a worker older than the database's schema refuses it ("schema is
newer than this htui") with the same exit 2.

For example, the permission and cancel relay above needs the migration
`0011_permission_relay.sql`: a worker built with it waits, refusing, until a TUI of the same
version has applied it.

The [follow-ups](#follow-ups-on-worker-steps) need `0017_follow_up.sql`, and it asks for more:
**upgrade every box together**. Once it is applied, a TUI or worker still running an older `htui`
can no longer request a cancel, and its cancel poll fails while a follow-up is pending on a run it
walks, or on any run of its box that has finished or whose lease has lapsed: a follow-up a dead
walk left queued, or one a database outage stranded, breaks it too. Stop every TUI and worker that uses the database, on every box, upgrade them all, start one
TUI to apply the migration, then start the workers. An older binary started after the migration
refuses the database anyway ("schema is newer than this htui").

The [liveness labels](#is-it-working) need `0049_liveness_evidence.sql`. A worker already running
when a TUI applies it keeps walking, but no older `htui` that executes on a box (a worker, or a TUI
on a `tui` box) ever records the executor's check-in, so that box's queued runs read
`⊗ no worker`, `never seen`, until it is restarted on the upgraded binary. Events stored before
the migration read as no stored event.

## Where the DSN comes from

The worker reads the Postgres connection string from exactly one of these, in this order:

1. **`--dsn-stdin`:** one line from standard input, and no other source. A blank line or end of
   input is a refusal (exit 2), never a fall-through to the others. When standard input is a
   terminal, a prompt goes to standard error; the pasted text is visible.
2. **Otherwise the OS keyring entry the TUI uses**, the one `htui --set-dsn` and
   **Settings › Connection** write. A keyring that cannot be reached (a Linux host with no Secret
   Service session, typically a service) counts as "no keyring", not as an error.
3. **Otherwise, on Linux, the systemd credential `htui-dsn`:** the file
   `$CREDENTIALS_DIRECTORY/htui-dsn` that systemd decrypts for the unit (see
   [below](#running-it-as-a-systemd-service)). `CREDENTIALS_DIRECTORY` names the directory, never
   the secret.

With none of them, the worker exits 2 with a sentence naming all three. The DSN is **never** read
from `argv`, from any other environment variable or from a plain file, and it is never written to a
log or an error report. The copy htui reads is wiped once the connection is open; the Postgres
driver keeps the password in memory for the life of the process so it can reconnect.

## Where the Qdrant API key comes from

The Qdrant URL is not a secret and is not read here: it is one setting for the whole database (see
[The concepts index](#the-concepts-index)). The API key, which a Qdrant may not need, is read from
the first of these that holds one:

1. **`HTUI_QDRANT_API_KEY`**, when set and not blank: for development and CI. htui removes it from
   the environment of every agent, step command, git command and opener it starts, so no agent sees
   it.
2. **`--qdrant-key-stdin`:** one line from standard input, read at start after the DSN line when
   `--dsn-stdin` is given too, or as the only line without it; and no other source after it. A blank
   line or end of input is a refusal (exit 2, "no Qdrant API key on stdin: the key line was blank or
   missing"), never a fall-through. When standard input is a terminal, a prompt goes to standard
   error; the pasted text is visible.
3. **Otherwise the OS keyring entry the TUI uses**, the one **Settings › Qdrant** and `htui
   --set-qdrant-key` write. A keyring that cannot be reached counts as "no keyring", as for the DSN.
4. **Otherwise, on Linux, the systemd credential `htui-qdrant-key`:** the file
   `$CREDENTIALS_DIRECTORY/htui-qdrant-key`.

With none of them the worker talks to Qdrant without a key, which is right for a Qdrant that needs
none; a Qdrant that needs one refuses, and the log says so. The key is read again for every sync and
every search, so a key stored in the keyring while the worker runs applies to the next one. The
credential is not: systemd decrypts `LoadCredentialEncrypted=` into `$CREDENTIALS_DIRECTORY` only
when the unit starts, so a credential re-encrypted by hand (`systemd-creds encrypt ...`) needs
`systemctl restart htui-worker`; `htui provision --replace-credential` restarts the service itself.
A `--qdrant-key-stdin` line is the key for the life of the process. The key is **never** read from
`argv`, Postgres or a plain file, and never written to a log.

## Pool size

`--pool-size N` sets how many Postgres connections the worker may hold. The default is 4; any value
is clamped to 2 through 8, with a warning in the log when it was moved. The pool is sized before
any setting is read from the database. The TUI keeps its own pool of 8, plus one connection of its
own for listening to the database's notifications while it is online, so 9 per TUI; keep the sum
over every running `htui` process below your server's `max_connections`. The worker holds no
listening connection. A suspended TUI (Ctrl-Z) keeps its listening connection, and Postgres holds
every notification sent since in its shared queue until that TUI reads them, so the queue grows for
as long as the TUI is stopped: resume it (`fg`) or quit it.

## The concepts index

The worker keeps the concepts index in step with every project. Each workspace has its own Qdrant
collection (`htui_ws_<workspace id>`), and there is one global collection (`htui_global`, empty
for now).

- **One process indexes each collection: the holder of its lease.** Each collection has one row
  in the database's `indexer_lease` table. Every `htui worker` and every TUI connected to the
  database (not `--demo`, not offline) competes for every collection, so on a team the collections
  are spread over whichever processes are running. Only the lease holder deletes points; a process
  that loses the lease stops at its next delete batch.
- **Every beat** (the run lease's refresh: `lease_refresh_seconds`, at most a third of
  `lease_ttl_seconds`, so 40 seconds by default, both read again every beat) the worker takes or
  renews the lease of every collection. A collection whose lease another process holds is left
  to it. A beat reads the Qdrant URL only; the API key is read when a collection is due for a
  reconcile, so a beat with nothing to reconcile never touches the keyring. A key that cannot be
  read is one `warn` line until its error changes; the worker then lets go of every lease it holds,
  so a process with a key takes the indexing over, and takes none, nor reads the key, until the
  interval below has passed.
- **A collection it holds is reconciled once when it is taken, then every `concepts_sync_minutes`
  minutes.** That is an `app_setting` key holding a positive whole number, read again every beat;
  without it, or with any other value, the interval is 15 minutes. Besides items, requirements and
  documents, the reconcile indexes item notes and the transcripts of item runs (prompts, follow-ups,
  agent text and plans; never tool calls, tool output or edits, and never a free chat), the
  transcripts after every project's items. The first reconcile after the upgrade that added them
  indexes every transcript at once, so it takes longer than the ones after it. The reconcile renews
  the lease before it deletes anything from a project's points. While one collection reconciles (the
  first build of a large workspace takes minutes), every lease the process holds, that collection's
  included, is still renewed every beat interval, so none lapses behind it. If another process has
  taken a lease meanwhile (this one stalled past the lease's time-to-live), it stops there, deletes
  nothing, and leaves the collection to the new holder. Memory entries are indexed too, one point
  each, active ones only: an entry that is retired, superseded or suspect has no point, and its
  point is removed. A store that cannot list memory (the offline mirror) indexes none and removes
  none. A held point is kept while its entry's `version` is unchanged, but each full reconcile
  (`Ctrl+R`, `htui --index-items`, a takeover) checks the entry's text against the credential
  rules again, so a rule added since removes the point of an entry the amend never reached; a
  transcript event's point, in step by its `seq` alone, is not checked again. The first reconcile
  after the upgrade that added them indexes every active entry. Each active memory entry version
  is also checked once per collection: after every project's rows, and before the transcripts, the
  reconcile looks up the entry's 5 nearest entries in the workspace and records them with their
  raw cosine, for the Memory pane and for MOD-169. The first reconcile after the upgrade that
  added the check checks every active entry, and a collection rebuilt under another embedding
  model is checked again. A check never changes an entry: its neighbours are candidates for a
  person to judge. A pass that loses its lease records no check, and a check that fails fails the
  pass, which looks for it again the next time.
- **Between reconciles, every 60 seconds, it indexes what was written since its last pass** of that
  collection: new and edited items, items with a new document version, amended requirements, new
  project documents and new notes. It reads them a little further back than its last pass, by the
  `cache_overlap_seconds` `app_setting` (300 seconds by default, the cache refresh's own), so a
  write committed late is still caught; anything older is left to the next reconcile. It also
  indexes each item run step's new transcript events: the process remembers, per step, the last
  event it read, and a pass reads the events past it. A pass with nothing to index opens nothing; a
  step whose new events are only tool calls moves its last read event on and opens nothing. A pass
  reads no API key: it reuses the one the last reconcile read, so the 60-second cycle never touches
  the keyring. It deletes only the superseded points of what it rebuilds (under the same lease check
  as a reconcile); points of a deleted row stay until the next reconcile. A pass that fails is one
  `warn` line and is retried over the same window a cycle later. A process that takes a collection
  over, restarts, or sees the Qdrant URL change reconciles it in full first, then runs passes. So
  does a workspace that gained a project since its last reconcile: its next pass is a full
  reconcile (one `info` line), which indexes the new project's items and starts its transcripts
  where they are, instead of a pass that would read all of its transcripts and none of its items;
  that reconcile is retried every 60 seconds until one completes. A workspace that only lost a
  project keeps its passes; the next reconcile removes that project's points. A pass also indexes
  a new or amended memory entry, and removes the point of one retired, superseded, flagged suspect
  or deleted since (the store has just listed that row, so no re-listing is needed). It checks
  those entries as a reconcile does, and any entry it is given that was indexed before the check
  existed.
- **Known cost: each pass reads every item run step's last event.** To find the steps with new
  transcript events, a pass reads the last `seq` of every item run step of the workspace's projects
  and sends the whole per-step list it remembers along, so its Postgres work grows with the number
  of runs ever made, not with what changed. Keeping a per-step last `seq` up to date, or reading
  only steps with recent events, would bound it; that waits for a measurement on a large database.
- **A pass request is claimed on the next beat and runs a full reconcile at once**, whatever the
  interval says (one `info` line). `Ctrl+R` and `htui --index-items` in another process record one
  on a workspace collection's lease when this process holds it. The holder claims the request
  before the reconcile reads anything, so a request made during the reconcile is served on the
  beat after. A requested reconcile that fails has used its request up; the interval, or the next
  request, retries it.
- **On shutdown the worker lets go of its leases**, so another process takes its collections over
  on its next beat rather than after the lease lapses (it waits at most 5 seconds for that; the
  TUI, whose whole shutdown has 5 seconds, waits at most 1). A worker that dies without letting go
  holds them until the lease's time-to-live (`lease_ttl_seconds`, 120 seconds by default) runs out.
- **The global collection's holder** creates that collection and drops `htui_concepts_v2`, the one
  shared collection earlier versions wrote, once per process (one `info` line when it was there).
- `Ctrl+R` in the TUI's knowledge search and `htui --index-items` index a workspace only when its
  lease is free or their own process's. When another process holds it, they ask that process to
  reindex the workspace (a pass request, above) and name its box: `indexing runs on hal (lease
  until 09:41); asked it to reindex`. Only when no request could be recorded (the holder let go and
  the lease was taken again at every try) do they just say which box indexes it. A `Ctrl+R` on a
  free lease takes it for that one press and lets it go after; one the TUI's own index job holds
  stays the job's. Every press of one TUI uses the same token, so a press stopped half-way by a
  second press leaves its lease under that token: the second press waits for the first to stop,
  then, on the same workspace, takes the lease back as its own. Another workspace's lease lapses
  within the time-to-live, or is let go when the TUI quits. Quitting the TUI lets a press's lease
  go (it waits at most 1 second for that, beside the index job's stop).
- **MCP `search_concepts`** reads the collections of the session's workspace (its run's, or every
  workspace of its project) and the global one; one that fails (a stale collection, or one another
  embedder wrote) is skipped, logged and named in the answer's `unavailable` while the others
  answer. The search fails only when no workspace collection answered.

- **The Qdrant URL is one setting for the whole database**, the `app_setting` `qdrant_url` that
  **Settings › Qdrant** and `htui --set-qdrant-url` write, so every box indexes into the same
  Qdrant. `HTUI_QDRANT_URL`, when set and not blank, overrides it for this process (development and
  CI); a value that is not a Qdrant URL is an error, never a fall-back to the setting. The API key
  comes from [these sources](#where-the-qdrant-api-key-comes-from).
- **The URL is read again every beat.** Without one, the worker takes no lease, loads no model and
  logs one `info` line ("no Qdrant URL is set; …") until a URL is set; a URL set later is indexed
  into from the next beat, with no restart; a changed URL reconciles every collection the worker
  holds in full at the next beat, and a changed key reconnects at the next reconcile. A setting
  that is not a usable URL is a `warn` line naming it, every beat.
- **An old Qdrant URL in this box's keyring is no longer read.** Earlier versions kept the URL
  there; if the worker finds one at start it says so once, at `info`, so you can make it the setting
  for every box in **Settings › Qdrant** or with `htui --set-qdrant-url`.
- The embedding model loads in the background, only once a URL is set and the worker holds a
  collection to reconcile, downloaded on first use exactly as for `--index-items`; runs never wait
  for it.
- A Qdrant that does not answer, a model that does not load or a sync that fails is a `warn` line,
  and the next interval tries again. None of it touches runs.
- **At start the worker looks at Qdrant once**, at the global collection, without the model and
  without creating anything, and says what it found in one line (see [Logs](#logs)).
- The sync shares the worker's pool, one query at a time, and is stopped on shutdown.

## Logs

- `--log PATH` appends the log to that file, exactly as the TUI does. The directory must exist.
- Without it the worker, unlike the TUI, logs to standard error (in colour only on a terminal), so
  a systemd unit's journal has it.
- `HTUI_LOG` is read too, and `HTUI_LOG_FILTER` sets the level (default `info`).
- **`--log` goes after `worker`:** `htui worker --log PATH` works, `htui --log PATH worker` is
  refused. `HTUI_LOG` works either way. Beside `worker`, no flag of the TUI may be given
  (`htui --demo worker` is refused).
- **Knowledge search at start.** Shortly after `htui worker ready`, the worker logs one line about
  its Qdrant. It starts and runs either way: only knowledge search (`search_concepts`, the index)
  is affected. The line is a `warn`, never an `error`, so it is no GlitchTip report:
  - `knowledge search unavailable: no Qdrant is configured: …`: no URL is set, or the one set is
    not usable. Set one in **Settings › Qdrant** or with `htui --set-qdrant-url`.
  - `knowledge search unavailable: Qdrant is unreachable or refuses the collection: …`: Qdrant did
    not answer within 3 seconds, or the collection was written by another embedding model.
  - `knowledge search unavailable: this box cannot read the Qdrant settings: …`: the URL setting or
    the key could not be read (a keyring that cannot be read, say), so Qdrant was never contacted.
  - `knowledge search unavailable: the Qdrant refused this box's API key: …`: a key was found and
    Qdrant refused it; give the worker the right one ([sources](#where-the-qdrant-api-key-comes-from)).
  - `knowledge search unavailable: this box lacks the Qdrant API key: …`: Qdrant wants a key and the
    worker found none.
  - At `info`, `this Qdrant answers without an API key`: it works; consider protecting it with one.

  Nothing is said when Postgres is not connected, or when Qdrant answers with a key.

### Log lines shipped to the database

Besides its file or standard error, the worker sends its log lines to the database, so the TUI on
another box can read them (the Logs tab lists one source per worker box):

- **What is sent** depends on the box's **worker log level**: `off`, `error`, `warn` (the default),
  `info` or `debug`. It is stored on the box row (`box.settings.log_level`), set from
  **Settings › Boxes**, and re-read every two seconds, so a change applies without a restart.
  `HTUI_LOG_FILTER` still sets what the file or standard error gets, and neither setting changes
  the other: a box sending `debug` does not print `debug` lines locally. `sqlx`'s own lines below
  `warn` are never sent (each send would otherwise log its own statement).
- **When.** Lines are sent every two seconds, or as soon as 200 wait.
- **While the database is unreachable** the worker keeps up to 20 000 lines and retries, waiting
  2 s, then 4, 8, 16 and at most 30 s between tries. Past 20 000 the oldest line below `error` goes
  first, an `error` line only when nothing else is held, and the next successful send starts with
  one `warn` line saying `N log lines were dropped while the database was unreachable` (`1 log
  line was dropped …` for one). The worker logs one `warn` when sending starts failing and one
  `info` when it recovers, never one per try. A database row that may or may not have been written
  (the connection dropped as it committed) is sent again, so a line can appear twice; none is lost.
- **Level changes reach waiting lines.** Lowering the level, or setting `off`, also holds back
  lines kept before the change and not yet sent.
- **At shutdown** the worker sends what it still holds, waiting at most 2 s for the database.
- **Secrets.** Every line goes through the same credential scrubber as run output before it is
  kept. A line the scrubber refuses is sent with its level and target and the text
  `[line withheld: it matched a credential rule]`; its text is never stored. A target the scrubber
  refuses is sent as `withheld`. A line longer than 8 KiB is cut to 8 KiB, ending in `…`, after
  the scrub.
- **How long they stay.** At start and then hourly the worker deletes lines older than
  `log_retention_days` days (an app setting, a whole number from 1 to 365, default 14), and every
  box's lines beyond the newest 100 000. Two workers sweeping at once is harmless. When a box row is
  deleted, its lines go too, except its `error` lines, which stay under the box's name until they
  age out.
- **Activity events age out with them.** The same hourly sweep also removes the activity feed's
  events older than `log_retention_days` days, at the same cut, and every user's events beyond the
  newest 100 000. The TUI runs the same sweep when it starts and then hourly, so events still age
  out on a database no worker serves. If either half fails, the worker tries the whole sweep again
  a minute later.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Clean shutdown on a signal. |
| `1` | Reserved for a failure after the worker started. This build produces none: a store outage is logged, not an exit (below). |
| `2` | A startup refusal: no DSN, a blank or missing `--qdrant-key-stdin` line, a connection that could not be made, a schema or build the database refuses, a `--log` file that cannot be opened, a signal handler that cannot be installed, htui's MCP tools that cannot be hosted (off Linux only, when the worker's own binary has no absolute path), or a command line `htui` refuses (a usage error, such as `htui --log PATH worker`). A schema or build refusal writes nothing to the database. Other refusals may not be clean: a first start mints `box.toml` before it connects, and a refusal while seeding or registering this box comes after some of those rows are written, as the TUI's start would write them. |
| `101` | A panic that stops the process: a bug in `htui`. It is reported to GlitchTip (see [Error reports](#error-reports)). A panic inside a run's walk is reported too, but does not stop the worker: the run is adopted again, [backed off](#a-run-whose-resume-keeps-failing). |

A store outage while running is not an exit: the worker logs it and carries on, and its walks fence
themselves until the next poll succeeds.

## A run whose resume keeps failing

When the worker adopts a run whose live graph no longer resolves (the graph, a prompt template or
an agent row it needs is gone), the resume fails, the lease goes back, and the next poll would
adopt it again. So the worker backs off **per run**: it still adopts the run, but waits before
resuming it, first 5 seconds, then twice as long each time, up to 5 minutes. It logs
"a run's resume keeps failing; the worker waits before resuming it again" at `warn` once per step
up. A resume whose walk panics is backed off the same way. A resume that succeeds clears the delay; the delays are kept in memory, so a restart starts
over. A failing database is not backed off this way. Fix what the run needs, or cancel it.

## A queued cancel interrupted halfway

Cancelling a `queued` run is a compare-and-set on every box: if a worker claims the run first, the
cancel is refused ("another orchestrator holds a live lease") and writes nothing; press `c`
again, which now [requests a cancel](#cancelling-a-run-the-worker-walks) the worker applies. When
the cancel wins, it takes two writes: the run becomes `cancelled`, then the item goes back from
`queued` to `open`. If the process or the database dies between the two, the item is left `queued`
with no active run. No command recovers that: `R` needs the item `open` or `failed`, and `u` needs it
`blocked`.

**How to notice:** the item stays `queued` in the Backlog while its Runs pane shows its latest run
`cancelled`, and nothing is `queued`, `running` or `awaiting_approval`. **How to fix it**, in
`psql`, with the item's key and project slug:

```sql
UPDATE item SET status = 'open', closed_at = NULL
 WHERE key = 'FEAT-12'
   AND project_id = (SELECT id FROM project WHERE slug = 'my-project')
   AND status = 'queued'
   AND NOT EXISTS (SELECT 1 FROM run
                    WHERE run.item_id = item.id
                      AND run.status IN ('queued', 'running', 'awaiting_approval'));
```

This is the same write the cancel's second half makes; `UPDATE 1` means it applied.

## Error reports

The `htui` binary sends crash and error reports to the maintainer's GlitchTip (Sentry-compatible)
server; this build has no setting to turn that off. For the worker:

- A panic (exit 101) or a log line at `error` level is reported, with the recent `info` and `warn`
  lines as breadcrumbs.
- A startup refusal (exit 2) is **not** sent as a report: it is a configuration state, and it goes
  to standard error and the log only.
- The DSN is never in a log line, so never in a report either.

If you self-host and do not want reports to leave your network, block outbound traffic to
`glitchtip.sette.mluigi.it` for the worker's host.

## Provisioning a remote box

```
htui provision <destination> [--dsn-stdin] [--replace-credential] [--log PATH]
```

`htui provision` installs this `htui` build as the `htui-worker` system service on another Linux
machine, with the [unit below](#running-it-as-a-systemd-service), and sets the new box's executor to
`worker`. The destination is anything `ssh` accepts: a host, `user@host` or a `~/.ssh/config`
alias. It runs your own `ssh`, so `~/.ssh/config`, `ProxyJump` and your agent apply. It opens four
short sessions; with password logins you are asked once per session, so use a key or
`ControlMaster`. Progress goes to standard error and the result to standard output. As for
`worker`, `--log` goes after `provision`. Each session is bounded: `ssh` keepalives end one whose
host has gone silent for about a minute, and `htui` closes the preflight after 120 s, the upload
after 120 s plus 2 s per MiB, the install after 300 s, and the wait for the worker after its own
minute plus 120 s. The bounds count the time `ssh` spends asking for a password or passphrase; a
session past its bound is asked to stop before it is killed, so a prompt left waiting gives your
terminal back with echo on. Text from the remote host (error lines, journal lines, the hostname) is printed
with its control characters escaped.

**What the remote host needs.**

- Linux, with the same CPU architecture as this machine: x86_64 or aarch64 (`arm64` counts as
  aarch64). Provisioning ships the binary you run, so this machine must run a Linux build too. The
  binary is uploaded unless the host already has the same build, and its size is printed; a
  release build is much smaller than a debug one.
- systemd 250 or later, with `systemd-creds` on the `PATH`.
- `sha256sum` (coreutils) on the `PATH`: the upload is checked with it, and a host without it is
  refused before anything is written.
- sudo (a password prompt is fine). When sudo wants a password, `htui` asks for it here, on your
  terminal, with no echo: `[sudo] password for <user> on <destination>:`. `Esc` or `Ctrl-C`
  cancels before anything is written. A sudo that asks a second question (a one-time code) or
  insists on a tty (`requiretty`) fails safely: exit 1, and nothing privileged is written. Give a
  host that asks for a one-time code NOPASSWD. NOPASSWD does not get around `requiretty`; turn it
  off for that user instead (`Defaults:<user> !requiretty`).
- With a password sudo, a remote `sh` with `printf` built in (dash, bash, busybox and ksh93 have
  it; posh and mksh do not). The password is handed to sudo through `printf`, and an external one
  would show it in the process list, so such a host is refused: give that user NOPASSWD. The same
  holds for the Qdrant API key (**The Qdrant API key** below), whatever sudo asks: a host
  without the builtin is refused while this machine's keyring holds a key.
- A POSIX login shell on the remote user (sh, bash, zsh, ksh); csh and tcsh are refused. fish is
  untested and likely works, since every command is a plain `sh -c '…'`.
- No `htui-worker` service already running from a unit `htui` did not write (one that is not
  `/etc/systemd/system/htui-worker.service`): such a host is refused; stop and remove that unit
  first.
- A user and group name matching `[a-z_][a-z0-9_-]{0,31}`, and a home directory whose path uses
  only `A-Z a-z 0-9 _ . / -` with no `..`. The user and the home are written into the unit file;
  the group is only checked, and written nowhere.

**What is written where.** On the remote host, for the user you log in as:

| What | Path | Written by |
|---|---|---|
| Binary | `~/.local/bin/htui` | you |
| Log | `~/.local/state/htui/worker.log` | you (the directory); the worker writes the file |
| Unit | `/etc/systemd/system/htui-worker.service` | root, through sudo |
| Credential | `/etc/credstore.encrypted/htui-dsn` | root, through sudo |
| Qdrant API key credential, when this machine's keyring holds a Qdrant API key | `/etc/credstore.encrypted/htui-qdrant-key` | root, through sudo |

The unit is the [sample below](#running-it-as-a-systemd-service) with that user's name and home
filled in and the binary in `~/.local/bin`. The worker mints its `box.toml` in `~/.config/htui/` at
its first start, so the new box belongs to that user. The DSN is encrypted by `systemd-creds` on
that host and is never in a command line, the environment, a log or a plain file on either machine.
The sudo password and the Qdrant API key, likewise, travel only on `ssh`'s standard input. The notes
under the sample apply to this unit too; to add an `Environment=` line (`PATH`, say), use a drop-in
(`sudo systemctl edit htui-worker.service`), which a re-run leaves alone. Do not set
`XDG_CONFIG_HOME` there: provisioning assumes `~/.config`, and a worker that reads another
`box.toml` is another box, with its executor still `tui`, and a later re-run would wait on the wrong
file.

**The DSN.** From your OS keyring, or one line of stdin with `--dsn-stdin` when the remote host
reaches Postgres at another address. A DSN whose host is `localhost`, a loopback address or a Unix
socket is refused, including through a `host=` or `hostaddr=` parameter: the remote host would
reach itself, not your server. With `--dsn-stdin` on a terminal, `htui` asks for the line; the
pasted text is visible.

**The Qdrant API key.** When this machine's OS keyring holds a Qdrant API key (the one **Settings ›
Qdrant** and `htui --set-qdrant-key` write), provisioning encrypts it on the host too, as the
credential `htui-qdrant-key`, and the unit gets a second `LoadCredentialEncrypted=` line for it; the
worker reads it as [its last source](#where-the-qdrant-api-key-comes-from). It travels like the DSN:
one line on `ssh`'s standard input, after the sudo password and before the DSN, handed to
`systemd-creds` by the remote `sh`'s `printf` builtin. With no key in the keyring nothing about a
key is written, and the unit is exactly the [sample below](#running-it-as-a-systemd-service), unless
the host already holds the key's credential from an earlier run (see below). A keyring that cannot
be read is a warning (`warning: the OS keyring could not be read for a Qdrant API key (…);
provisioning <destination> without one`), and the run goes on without a key. A key that holds a line
break is refused before anything is sent; store it again with `htui --set-qdrant-key`. The Qdrant
URL is not provisioned: it is one setting for the whole database (see [The concepts
index](#the-concepts-index)).

A host already provisioned and running is not sent the key by a plain re-run, which says so:
`note: the Qdrant API key was not sent; pass --replace-credential to add or replace it`.
`--replace-credential` encrypts the key again together with the DSN. When the host's `sh` has no
`printf` builtin (as in posh or mksh), sending the key is refused, so the note says to encrypt it
on the host by hand instead: the credential and its `LoadCredentialEncrypted=` line in the unit,
as in [Running it as a systemd service](#running-it-as-a-systemd-service). A re-run without a key
(from another machine, or with a keyring that cannot be read) and without `--replace-credential`
keeps a key credential already on the host, and the unit it writes again still loads it.
Re-provisioning with `--replace-credential` after the key was removed from this machine's keyring
writes the unit without the key's line; the old `/etc/credstore.encrypted/htui-qdrant-key` stays
on the host, unused, until you remove it (`sudo rm /etc/credstore.encrypted/htui-qdrant-key`).

**Do not provision through a sudo configured with `log_input`.** The DSN and the Qdrant API key
reach `systemd-creds` on sudo's standard input, so such a sudo would record them in its I/O log
(`/var/log/sudo-io`). It is off by default; `sudo -l` and `/etc/sudoers` show it when it is set.

**Verification and the executor.** After the install, the service must be active with a
`box.toml` within about a minute. The box is then checked in Postgres from this machine, which
registers or refreshes this machine's own box, as `htui --index-items` does. When the new box shows
up, or its `last_seen_at` moves past what it was once the install had returned, its executor is set
to `worker` and `htui` prints, on standard output:

```
box <id> (<hostname>) provisioned on <destination>
```

Otherwise the same line is printed, the exit is still 0, and a warning says what was not done:

- `warning: service active, box <id>; not verified in Postgres from here: <reason>`, followed by
  `set box <id>'s executor to worker in Settings › Boxes`. The reason is either why this machine
  could not use the DSN (it reaches Postgres only from the remote network, say), or
  `box <id> did not check in within 90 s; see journalctl -u htui-worker and
  ~/.local/state/htui/worker.log on <destination>`.
- `warning: box <id>'s executor is not set to worker: <reason>; set it in Settings › Boxes`, when
  the box checked in but the write did not apply.

When the box is already in Postgres once the install has returned (a re-run with
`--replace-credential`, say, or a new worker that connected at once), only a later `last_seen_at`
counts, and an `htui` TUI on that host with the same `box.toml` moves it too. The check is then
best-effort, and a line on standard error says so: `note: box <id> was already in Postgres when the
install returned, so the check-in is best-effort: an htui TUI on <destination> with the same
box.toml would also count`.

The check above reads `last_seen_at`, the box's own beat. The Runs pane's
[no-worker label](#is-it-working) reads the executor's check-in instead, which the worker records
only once the executor is `worker`: a run queued for the new box reads `⊗ no worker`, `never seen`,
for up to a minute after `htui provision` returns, until the worker's next beat.

An active service with a `box.toml` does not prove the worker connected: it writes `box.toml`
before it connects, and a worker refused at start (exit 2) is restarted every 10 seconds and looks
active in between. When the box did not check in, read the worker's log on the host
(`journalctl -u htui-worker` may need sudo; `~/.local/state/htui/worker.log` does not), fix the
cause, and flip the executor in **Settings › Boxes** once the box shows up there.

**Re-running.** On a host already provisioned with this build and running, nothing is installed
or restarted, and no sudo password is asked: `htui` reads the box's `box.toml` there (one more
unprivileged session), sets that box's executor to `worker` when it is not already, and prints
`<destination> is already provisioned with this build; box <id> (<hostname>)`, ending in
`; executor set to worker` when it changed it. When the box cannot be read there, the line is
`<destination> is already provisioned with this build; nothing was changed`; when this machine
cannot use the DSN, or the write does not apply, the same warnings as above say so. The exit is 0
either way. `--replace-credential` re-encrypts the DSN (and the Qdrant API key, when this machine
has one) and restarts the service. A host with a different build, or one set up by hand, is
refused: upgrading is not supported yet. The binary in
`~/.local/bin/htui` is replaced on a host without the unit. A run that failed partway is completed
by running it again: the binary is not sent twice, an existing credential is kept unless you pass
`--replace-credential`, and a unit that is installed but not running is written again and started.
A run that failed while waiting for the worker may leave the service running; the re-run then
finds it already provisioned and sets the executor.

**Exit codes.**

| Code | Meaning |
|---|---|
| `0` | Provisioned, or already provisioned. A warning on standard error may still ask you to set the executor by hand. |
| `2` | Refused; nothing was written on the remote host. The sentence starts `not provisioning <destination>:` and names the reason, among them: a destination that is empty, starts with `-` or contains whitespace, no DSN, a keyring that could not be read, a DSN the remote host cannot use, a local `htui` binary that cannot be read or is not a Linux build, `ssh` that could not be run (`cannot run ssh: …`) or could not connect (`ssh to <destination> failed (exit 255): …`), a preflight that did not finish (`the preflight on <destination> did not finish within 120 s; its ssh session was closed`), a login shell that did not run the preflight, the host's OS, architecture, systemd, `systemd-creds`, `sha256sum` or sudo, a password sudo, or a Qdrant API key to send, where the remote `sh` has no `printf` builtin, a Qdrant API key in this machine's keyring that holds a line break, an `htui-worker` already running from a unit `htui` did not write, a different build already installed, a user, group or home that cannot go into a unit file, or a cancelled password prompt. |
| `1` | Failed after a remote write; re-running completes it, the executor included (see **Re-running**). The sentence starts `provisioning <destination> failed:`. |

The failures:

- **The binary does not run there** (often an older glibc):
  `the htui binary does not run on <destination>: <its last error line>`. The uploaded copy is
  removed; a binary already installed stays.
- **The upload arrived altered:** `the upload to <destination> was corrupted (its sha256 is not
  this build's); nothing was replaced`. The uploaded copy is checked before it runs, and removed.
- **sudo refused:** with a password, `sudo refused the password (or needs a tty or a second
  factor) on <destination> (<sudo's last line>); nothing privileged was written`; with NOPASSWD,
  `sudo refused to run the installer as root (or needs a tty) on <destination> (<sudo's last
  line>); nothing privileged was written`. Neither the Qdrant API key nor the DSN was read.
- **ssh dropped before the privileged part:** `the ssh session to <destination> dropped before the
  privileged part (exit <code>); nothing privileged was written: <its last line>`.
- **The service did not start:** `the htui-worker service on <destination> did not start with a
  box.toml within 58 s (systemctl says <state>); if the worker cannot use its DSN, fix it and re-run
  with --replace-credential; its last journal and log lines follow:`, then the last lines of
  `journalctl -u htui-worker` and of `~/.local/state/htui/worker.log`. A plain re-run keeps the
  credential already there.
- **A session did not finish in time:** `preparing <destination> did not finish within <bound>;
  its ssh session was closed`, and likewise `installing the service on <destination>` and
  `waiting for the worker on <destination>`.
- **ssh dropped later**, or a step failed for another reason: `preparing <destination> failed (exit
  <code>): …`, `installing the service on <destination> failed (exit <code>): …` or
  `waiting for the worker on <destination> failed (exit <code>): …`, with the last lines the
  session printed. `ssh`'s own failures are exit 255.

When sudo wants a password and no terminal can be opened, the run is refused (exit 2) instead:
`sudo needs a password and there is no terminal; configure NOPASSWD or run interactively`.

**Agent login on the new box.** After a success, `htui` prints the way in on standard error:
`ssh -t <host> '~/.local/bin/htui' --dsn-stdin`, paste the DSN, then **Settings › Agents**. Keep
the quotes: without them your own shell expands `~` to your home on this machine, which is the
wrong path when the login on `<host>` is another user. The DSN is held in memory for that session
only; it is neither read from nor written to a keyring, and systemd decrypts the service's
credential only for the unit. The TUI runs as the same user with the same `box.toml` (unless that
login sets `XDG_CONFIG_HOME`), so it is the same box (see
[The TUI on a worker box](#the-tui-on-a-worker-box)). **Settings › Connection** there shows the
keyring's state, not this session's DSN, and saving a DSN from it tries a keyring the box does not
have. `--dsn-stdin` cannot be combined with `--set-dsn`, `--clear-dsn`, `--demo`, `--offline`,
`--index-items` or `--search-items`.

**Not done.** Upgrades (a host with a different build is refused), uninstalling
(`sudo systemctl disable --now htui-worker.service`, then remove the paths above by hand),
non-Linux targets on either end, and user units. The worker on the box builds the concepts index
once the database has a Qdrant URL (see [The concepts index](#the-concepts-index)).

## Running it as a systemd service

This is the unit `htui provision` writes (with the binary in `~/.local/bin`); use it by hand on a
host where sudo over ssh is not available. It is a **system** unit that runs as your user, because
user units can load an encrypted credential only from systemd 256 on, and Ubuntu 24.04 ships 255.
Check yours with `systemctl --version`.

**1. Encrypt the DSN** (as root). The credential is encrypted at rest and bound to this host (to its
TPM too, when it has one), and systemd decrypts it only for the unit:

```
sudo install -d -m 0700 /etc/credstore.encrypted
sudo systemd-creds encrypt --name=htui-dsn - /etc/credstore.encrypted/htui-dsn
```

Paste the DSN, press `Enter`, then `Ctrl-D`. Reading it from standard input keeps it out of your
shell history and the process list.

When the Qdrant needs an API key, encrypt it the same way, as its own credential:

```
sudo systemd-creds encrypt --name=htui-qdrant-key - /etc/credstore.encrypted/htui-qdrant-key
```

**2. Create the log directory** as your user: `mkdir -p ~/.local/state/htui`.

**3. The unit**, `/etc/systemd/system/htui-worker.service`, with `<you>` replaced by your user name:

```ini
[Unit]
Description=htui worker
Wants=network-online.target
After=network-online.target

[Service]
Type=exec
User=<you>
ExecStart=/home/<you>/.cargo/bin/htui worker --log /home/<you>/.local/state/htui/worker.log
LoadCredentialEncrypted=htui-dsn:/etc/credstore.encrypted/htui-dsn
Restart=on-failure
RestartSec=10s

[Install]
WantedBy=multi-user.target
```

With the Qdrant API key credential, add its line right after the `htui-dsn` one:

```ini
LoadCredentialEncrypted=htui-qdrant-key:/etc/credstore.encrypted/htui-qdrant-key
```

```
sudo systemctl daemon-reload
sudo systemctl enable --now htui-worker.service
```

Notes:

- `User=` gives the service your home directory, so it reads the same `~/.config/htui/box.toml`
  as your TUI. If your shell sets `XDG_CONFIG_HOME`, add the same value as an
  `Environment=XDG_CONFIG_HOME=…` line.
- The unit's `PATH` is systemd's default, not your shell's. If `git` or your agents live elsewhere
  (for example `~/.local/bin`), add an `Environment=PATH=…` line.
- The service has no Secret Service session, so the keyring counts as absent and the credential is
  used. The DSN never appears in the unit file, the environment or the process list.
- `Restart=on-failure` restarts on any non-zero exit (2, or 101 after a panic), which also covers a database that is not
  up yet at boot; `RestartSec=` spaces the attempts. A clean stop (exit 0) is not restarted, and
  `systemctl stop` sends SIGTERM, which the worker handles.
- Then flip the box's executor to `worker` in **Settings › Boxes**.

**User unit, systemd 256 or later only.** User-scoped encrypted credentials need systemd 256. On
such a host, encrypt as your user with `systemd-creds --user encrypt --name=htui-dsn - <path>`,
point `LoadCredentialEncrypted=htui-dsn:<path>` at it from a unit in `~/.config/systemd/user/`,
drop `User=`, use `WantedBy=default.target`, and run `loginctl enable-linger <you>` so it starts
without a login. On an older host, use the system unit above, run the worker in the foreground with
`--dsn-stdin`, or rely on the keyring from a desktop session.
