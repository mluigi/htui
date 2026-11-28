# htui

`htui` is a keyboard-driven terminal app for running a backlog of work through AI coding agents.
It keeps your work items, their documents, the runs agents performed and full chat transcripts in
one Postgres database, and lets you browse and drive all of it from the terminal, across several
projects, repositories and machines.

- **One place for everything.** Items, documents, notes, runs, requirements, skills and prompt
  templates live in Postgres. Credentials live in your OS keyring, never in a config file.
- **Works offline.** A local copy of what you browse is kept on each machine, so `htui` opens
  instantly and stays readable when the server is out of reach.
- **Talks to real agents.** Chat with Claude Code or Google's Antigravity (`agy`) from inside the
  app, and replay any recorded conversation later.
- **Drives runs step by step.** Start a run on an item, approve or reject each step, retry, cancel
  and close out, all from the Backlog.
- **Never blocks.** Network, database and agent work happen in the background, so the UI stays
  responsive.

It runs on Windows 10+, Linux and macOS.

## Contents

- [Quick start](#quick-start)
- [Building from source](#building-from-source)
- [Connecting to your database](#connecting-to-your-database)
- [Using htui](#using-htui)
- [Setting up agents](#setting-up-agents)
- [Search](#search)
- [Scripting htui](#scripting-htui)
- [Use htui from Claude Code](#use-htui-from-claude-code)
- [Where htui keeps its files](#where-htui-keeps-its-files)
- [Troubleshooting](#troubleshooting)
- [Development](#development)
- [Further reading](#further-reading)

## Quick start

Try it without a database, using built-in sample data:

```
cargo run -p htui -- --demo
```

The demo opens on the **Graphics** workspace with a few projects, items, runs, notes and
documents to look around. Press `?` at any time to see the keys for the screen you are on, and `q`
to quit.

## Building from source

You need:

- **Rust 1.100.1.** The exact version is pinned in `rust-toolchain.toml`, so `rustup` downloads it
  on your first build.
- **On Linux:** nothing extra to build. The keyring integration uses the pure-Rust Secret Service
  client (`zbus`), so no `libdbus-1` development files are needed (`Cargo.lock` has no `dbus` or
  `libdbus-sys` crate). At run time it
  needs a Secret Service provider on the session bus (GNOME Keyring, KWallet, ...).
- **Network access on first use of the concepts index.** Nothing is downloaded while building.
  The embedding model (about 134 MB) is downloaded into your user cache directory the first time
  you index or search, and checked against a pinned hash. An existing download from an earlier
  htui is reused. On a machine without network access, place `onnx/model.onnx` (saved as
  `model.onnx`) and `tokenizer.json` from `Xenova/bge-small-en-v1.5` at commit
  `ea104dacec62c0de699686887e3f920caeb4f3e3` in
  `<user cache>/htui/model/bge-small-en-v1.5-ea104dac/` (`~/.cache` on Linux,
  `~/Library/Caches` on macOS, `%LOCALAPPDATA%` on Windows): files whose sha256 matches the pins
  in `crates/htui-store/src/model.rs` are used and nothing is downloaded.
- **`git`** on your `PATH`, for running work in repositories.

Then build:

```
cargo build --release
```

The binary is `target/release/htui` (`target/release/htui.exe` on Windows).

To install it onto your `PATH` (`~/.cargo/bin`) instead, use `cargo install`. htui is not published
to crates.io, so install from git or from a checkout:

```
cargo install --git https://git.mluigi.it/htui.git htui --locked
cargo install --path crates/htui --locked
```

### Toolchain

`workspace.package.rust-version` in `Cargo.toml` and `clippy.toml` both say `1.100`, matching the
pinned toolchain on purpose: with an exact pin, the only minimum version that is both true and
checkable is the one everybody actually builds with. Keep all three in step when you move the pin.

### Command-line options

| Option                                                                      | What it does                                                                                                                                                                                                                                                                                                                                                                                                                |
| --------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--demo`                                                                    | Start with the built-in sample data in memory instead of connecting to a database.                                                                                                                                                                                                                                                                                                                                          |
| `--offline`                                                                 | Open from the local copy only and never try to connect.                                                                                                                                                                                                                                                                                                                                                                     |
| `--set-dsn`                                                                 | Read a Postgres connection string from standard input, save it in the OS keyring and exit.                                                                                                                                                                                                                                                                                                                                  |
| `--clear-dsn`                                                               | Remove the saved connection string from the OS keyring and exit.                                                                                                                                                                                                                                                                                                                                                            |
| `--dsn-stdin`                                                               | Read the connection string for this session from standard input; it is never stored. For a TUI over `ssh -t` on a machine with no keyring.                                                                                                                                                                                                                                                                                  |
| `--keys <PATH>`                                                             | Read key bindings from this file instead of `keys.toml`. See [Changing keys](#changing-keys).                                                                                                                                                                                                                                                                                                                               |
| `--default-keys`                                                            | Ignore `keys.toml` for this run and use the default keys.                                                                                                                                                                                                                                                                                                                                                                   |
| `--print-keys`                                                              | Print every key binding in force as a commented `keys.toml` and exit. With an invalid file, print its errors and exit with status 2.                                                                                                                                                                                                                                                                                        |
| `--index-items`                                                             | Update the search index from the database, then exit. See [Search](#search).                                                                                                                                                                                                                                                                                                                                                |
| `--search-items <QUERY>`                                                    | Search items, their documents, notes and run transcripts, and requirements, print the results and exit. Exits 3 when the database or the search index cannot be reached, 2 on a refusal (for example no index address or connection string saved) and 1 on any other failure.                                                                                                                                               |
| `--project <SLUG>`                                                          | With `--index-items` or `--search-items`: only this project. `status` and `waiting` take their own `--project`, after the subcommand.                                                                                                                                                                                                                                                                                       |
| `--decisions`                                                               | With `--search-items`: only decisions, meaning items closed as done, concluded or rejected, and their documents.                                                                                                                                                                                                                                                                                                            |
| `--limit <N>`                                                               | With `--search-items`: how many results to print, from 1 to 1000 (default 10).                                                                                                                                                                                                                                                                                                                                              |
| `--json`                                                                    | With `--search-items`: print one JSON document instead of lines. See [Scripting htui](#scripting-htui).                                                                                                                                                                                                                                                                                                                     |
| `--cwd <PATH>`                                                              | With `--search-items`: only the project whose repository, registered on this machine, contains `PATH`. Cannot be combined with `--project`.                                                                                                                                                                                                                                                                                 |
| `--log <PATH>`                                                              | Append logs to a file. Also read from `HTUI_LOG`; `HTUI_LOG_FILTER` changes the level (default `info`). Logs never go to the terminal, since the terminal is the app (`htui worker`, which has none, logs to standard error without it). The TUI keeps its log in memory either way, and **Settings › Logging** sets the filter and a log file while it runs; `--log` and `HTUI_LOG_FILTER` win over those for the session. |
| `worker [--pool-size N] [--dsn-stdin] [--log PATH]`                         | Run this machine's runs with no terminal, so they outlive the TUI: `htui worker`. Needs the box's executor set to `worker` in **Settings › Boxes**; no other option may be given beside it, and `--log` goes after `worker`. See [`docs/htui-worker.md`](docs/htui-worker.md).                                                                                                                                              |
| `provision <DESTINATION> [--dsn-stdin] [--replace-credential] [--log PATH]` | Install this build as the `htui-worker` service on another Linux machine over `ssh`, with the DSN encrypted there by `systemd-creds`, and set that box's executor to `worker`. See [`docs/htui-worker.md`](docs/htui-worker.md#provisioning-a-remote-box).                                                                                                                                                                  |
| `status [--json] [--project SLUG \| --cwd PATH] [--log PATH]`               | Print the top bar's facts and exit: the workspace, this machine, and how many runs are working and how many things wait on you. Reads only. See [Scripting htui](#scripting-htui).                                                                                                                                                                                                                                          |
| `waiting [--json] [--project SLUG \| --cwd PATH] [--log PATH]`              | Print what waits on you, as the waiting-on-you list shows it (agents' item drafts included), with how long each has waited, and exit. Reads only. See [Scripting htui](#scripting-htui).                                                                                                                                                                                                                                    |
| `--help`, `--version`                                                       | Print usage or the version and exit.                                                                                                                                                                                                                                                                                                                                                                                        |

## Connecting to your database

`htui` needs **Postgres 18 or newer**.

### Run a local server

The repository includes a `compose.yaml` that starts Postgres 18 on port **5439**, so it does not
clash with a Postgres you may already have on 5432:

```
docker compose up -d
echo postgres://postgres:<password>@localhost:5439/htui | htui --set-dsn
```

`<password>` is `POSTGRES_PASSWORD` in `compose.yaml`.

The same file also starts Qdrant, which is only needed for [Search](#search).

### Save your connection string

The connection string (DSN) is stored in your **OS keyring**: Windows Credential Manager, the macOS
Keychain, or the Secret Service on Linux. There is no environment variable or config file for it,
so it never ends up in your shell history or process list.

You can save it in either of two ways:

- **From inside the app:** open **Settings › Connection** and press `e`. The input is masked. Press
  `Enter` to save, and `htui` connects straight away without a restart. A machine with no saved
  connection opens on this screen automatically.
- **From the command line:** run `htui --set-dsn`, paste the DSN and press `Enter`. You can also
  pipe it in, as in the example above. `htui --clear-dsn` removes it again.

TLS follows whatever your DSN asks for, for example `?sslmode=require`.

### Online and offline

`htui` opens from its local copy first and connects in the background. The top bar shows where it
stands:

| Top bar        | Meaning                                                                                                                           |
| -------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| `memory`       | Running with `--demo`. No server and no local copy.                                                                               |
| `connecting`   | The first connection attempt has not answered yet.                                                                                |
| `online`       | Connected. The local copy is kept up to date in the background.                                                                   |
| `offline · 3m` | No connection for three minutes. You can browse what was copied locally, but nothing can be changed and no chat or run can start. |

While offline, `htui` retries every 30 seconds and goes back online on its own. Use `--offline` to
look at the local copy on purpose.

### Database upgrades

When a new version of `htui` needs to upgrade your database, it asks first and never upgrades on
its own:

```
3 schema migrations are pending. Apply them now?

y apply · n / Esc stay offline
```

Press `y` to upgrade and go online, or `n` / `Esc` to leave the database untouched and keep
browsing the local copy. If the database is _newer_ than your copy of `htui`, `htui` stays offline
and says why on the status line; update `htui` to connect.

## Using htui

Everything happens in a **workspace**. Press `w` for the **Workspaces** tab, select one and press
`o` to open it; htui reopens the last one you opened when it starts. If the database has none yet,
press `N` on the Workspaces tab to create one.

`htui` has six tabs. Switch with `Ctrl+PgDn` / `Ctrl+PgUp` or the number keys `1` to `6`.

| Tab              | What it is for                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **1 Workspaces** | Every workspace with its state (open, in the background, stopping, stopped) and an overview of each, its runs and its projects; `o` opens one, `s` stops its runs, `r` resumes them, `N` creates a workspace or a project (an existing git folder, a git URL it clones, or a new repo; a project's further repos, added in Settings › Hierarchy, may be git checkouts or plain folders), `e` edits a workspace, `d` deletes it, `T` sets its default target. Its **requirements** sub-tab (`l`) shows the workspace's and each project's requirements, nested, with which items cover them. |
| **2 Backlog**    | The workspace's items, grouped by project, with details on the right. This is also where you drive runs.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| **3 Skills**     | Your skill library and prompt templates: browse versions, compare them, edit, import, and attach skills to projects and repositories.                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| **4 Settings**   | Agents, workspaces and projects, item kinds, prompt settings, the database connection, the search server, this machine's profile, agent personas and logging.                                                                                                                                                                                                                                                                                                                                                                                                                               |
| **5 Chat**       | A live conversation with an agent, and replays of recorded ones.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| **6 Logs**       | htui's own log as it runs, by source (store, orchestrator, agents and so on), with a minimum level and follow, and the log each headless worker ships to the database.                                                                                                                                                                                                                                                                                                                                                                                                                      |

**Press `?` on any screen for its full list of keys.** The ones below are the essentials.

### Everywhere

| Key                       | Action                                                                                                                             |
| ------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `q` / `Ctrl+c`            | Leave htui: a dialog lists every live workspace; `Enter` or a second `Ctrl+c` leaves, `S` stops them gracefully first, `Esc` stays |
| `Tab` / `Shift+Tab`       | Next / previous pane                                                                                                               |
| `Ctrl+PgDn` / `Ctrl+PgUp` | Next / previous tab                                                                                                                |
| `1` … `6`                 | Go to a tab                                                                                                                        |
| `w`                       | Go to the Workspaces tab (`o` there opens the selected workspace)                                                                  |
| `Ctrl+w`                  | What waits on you: gates, permission requests, blocked items and agents' item drafts; `Enter` opens the row                        |
| `?`                       | Show or hide the key help                                                                                                          |
| `Esc`                     | Close the open pop-up                                                                                                              |

Most lists use `j` / `k` (or the arrow keys) to move, and `h` / `l` (or `[` / `]`) to switch
between sub-tabs or sections.

A tab laid out with the **activity panel** (`p` cycles a tab's layouts, `F3` shows or hides the
panel) lists what happened in every workspace, newest first: runs that started, finished or
failed, with what waits on you pinned on top under `needs you` and counted in the panel's title.
`Tab` to it; `f` cycles its filter (all workspaces, needs you, failures, this workspace), and
`Enter` opens the row: the item's step in the Backlog's Runs, entering the item's workspace first
when it is another one, or a chat's replay. `Backspace` comes back to the panel.

### Changing keys

htui reads your key bindings from `keys.toml` in its configuration directory (see
[Where htui keeps its files](#where-htui-keeps-its-files)); `--keys <PATH>` reads another file
instead. The file is optional. List only what you change: a list replaces that action's keys, and
`[]` unbinds it. `htui --print-keys` prints every action with its keys as a commented `keys.toml`:
start from it, and run it again to check your file.

```toml
version = 2

[global]
quit = ["ctrl-y"]

[overlay]
close = ["f2"]
```

Every key is an action you can rebind, the keys of a text field and of a choice included; only a
character typed into a text field is text. `Esc` is the exception: it is never configurable, a
`version = 2` file cannot list it, and every action marked `Esc always` in `--print-keys` keeps it
(`close = ["f2"]` above closes on `F2` and `Esc`). `ctrl-c` binds like any key: by default it opens
the leave dialog and a second press leaves, and htui refuses a file that leaves no way to leave it.
A file without `version`, or with `version = 1`, was written before these rules and three of them
do not apply to it: it may list `Esc` on a row marked `Esc always` (`Esc` on any other row is refused
in either version); where a newer default takes one of its keys, the default gives way with a
notice; and its `quit` keeps `ctrl-c` unless the file binds `ctrl-c` elsewhere, so `quit = []` there
leaves `ctrl-c` (a `version = 2` file with `quit = []` is refused).

Within one table, your keys win over the defaults you leave alone: if a key you list is the
default of another action in the same table, that action gives it up, and is unbound if it had
no other key. htui starts anyway and says so on stderr, with the file's path and line, as in
`[global] quit = "ctrl-q" takes "ctrl-q" from global.queue, which is now unbound`;
`htui --print-keys` marks that action's line `(unbound by quit)`. List the action with another
key to keep it.

htui refuses to start on an invalid file and names every bad line, as in (a `version = 2` file)
`keys.toml:3: [overlay] close = "esc": esc always closes, cancels or goes back and cannot be bound`;
`htui --default-keys` starts with the default keys anyway. Two actions you list with the same key
are an error. In a `version = 2` file a default gives way to a key from another table in one case
only: a `[global]` key may take the in-pane editor's abort key (`ctrl-x`) from `[editor] abort`,
which is then unbound, with the same notice. Otherwise a key shared between a pop-up's keys and
`[global] help` is an error in either direction (such as `f1` for `[overlay] close`).
`[editor] focus` must keep a key, and no other action in any table may use it.
`[global] quit` and `[leave] confirm` (opening the leave dialog and leaving it), `[leave] stay`
and `[field] cancel` must keep a key too. The `[editor]` rules are in
[`docs/htui-editor.md`](docs/htui-editor.md#the-editor-keys-in-keystoml).

A table named after a Settings section, a Skills view, `[requirements]`, a Backlog sub-tab
(`[backlog.runs]`, `[backlog.docs]`, …), `[chat]` or a pop-up changes a shared action there alone:
`[settings.boxes] reload = ["f5"]` reloads Boxes on `F5`, and every other section keeps `r`.
`[backlog]` holds the Backlog's own keys (filter, new item, queue, …), `[queue]` the queue
overlay's (`Ctrl+q`: move, reorder, pause, dequeue, open) and `[picker]` the directory picker's
(**Settings › Hierarchy**, `b`);
`[backlog.runs] filter = ["/"]` moves the filter key in the Runs sub-tab alone.
`htui --print-keys` prints every table that has keys. To see what a table may change, write a name
htui does not know in it: the error lists every action that table has and every shared action it
may override. A line copied from `--print-keys` into such a table, like
`[settings.agents] next_field`, replaces that row, so it stops following the shared `[form]`,
`[common]` or `[confirm]` line; delete it to let it follow again.

A global key must not be a key that Settings, Skills, Workspaces, the Backlog, Chat or a pop-up
already uses: `[global] quit = ["x"]` is refused, because `x` cancels in **Settings › Agents** and
rejects a step in the Backlog's **Runs**; so is `[global] quit = ["f"]`, because `f` opens the
Backlog filter. A shared table is checked the same way on every screen that uses it:
`[list] down = ["G"]` is refused, because `G` jumps to the bottom in Chat, and in a `version = 2`
file so is `[pane] next_subtab = ["tab"]`, because `Tab` moves to the next pane. Some Settings
forms also move between fields with `Down` / `Up`. A `[form] next_field` line changes them too, and
they keep `Down`; write `[settings.agents] next_field = [...]` to replace it in that form alone.
While a text field takes typing, a printable key is text; the field's other keys are the `[field]`
table (`submit`, `cancel`, the cursor, delete and page keys). A choice's value keys (`Space` and
`h` / `l` on the Backlog filter's rows) are the `[choice]` table, the digits that answer a
permission request `[answer]`, and the requirement form's priority keys `m` / `l`
`[requirements] priority_must` / `priority_later`. Giving one of those keys to another action on
the same screen is a clash like any other: in a `version = 2` file `[backlog.filter_form] clear =
["space"]` is refused until `[choice] toggle` moves off `Space`. Until a later release, a field
key you move (other than `Esc`) can still work under its old key on a screen where another action
also uses that key. `[global] next_tab` / `prev_tab` (`Ctrl+PgDn` / `Ctrl+PgUp`) still leave a
Skills editor with the draft kept. In the Backlog's item form and the Notes and Docs editors,
`[form] save` and `[form] external_editor` replace `Ctrl+s` and `Ctrl+e`.

The row above the status line names the keys of what you are in, and follows your `keys.toml`;
`?` lists all of them. Every action with its default keys is in
[`docs/htui-keys.md`](docs/htui-keys.md), the output of `htui --default-keys --print-keys`.

### Workspaces › requirements

On the Workspaces tab, `l` / `h` cycle the right pane through the **overview**, **components**
and **requirements** sub-tabs. Select a workspace (or its overview row) to see the requirements of the
workspace itself (keys `W-…`); select a project to see that project's (`R-…`). They are grouped by
area, and a requirement can be split into nested ones (`R-DRV-1.1` under `R-DRV-1`) or into
requirements of the workspace's projects. Each requirement shows whether it is covered: `●`
covered, `◐` in progress, `○` open. Under it are the items that cite it (`↳`), the project
requirements it is split into (`⇢`), or the workspace requirement it comes from (`↑ from`).
Select a requirement to see its full text, rationale, priority and revision history. Withdrawn
requirements stay in the list, dimmed and marked `withdrawn`. Offline, the coverage comes from
this machine's copy of the database, which may miss other projects' splits, and the pane says so.

`v` draws the same requirements as a graph instead of a tree: each requirement, the other
owner's requirement a `↑` or `⇢` row names, and each item that cites one are boxes, with a solid
arrow from a requirement to the ones it is split into and a dotted arrow to the items that cite
it. `j` / `k` walk the boxes in the tree's order and the view follows the selected one (a graph
that fits the pane stays whole on screen); `Enter` goes where that box's row goes in the tree.
The detail under the graph is the selected box's own requirement, and `e`, `W` and `n` act on
it; on another project's (or workspace's) box they are refused, and `Enter` goes there instead.
`v` again goes back to the tree on the same row.

| Key                              | Action                                                                                                                                                                           |
| -------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Tab`                            | Move into the tree (`j` / `k` then move in it)                                                                                                                                   |
| `j` / `k`, `g` / `G`             | Move, jump to the first / last row                                                                                                                                               |
| `Enter`                          | On a `↳` row, open the item in the Backlog; on a `⇢` or `↑` row, go to that requirement; on an area or a requirement with nested ones, fold or unfold it. `Backspace` comes back |
| `J` / `K`, `PageUp` / `PageDown` | Scroll the detail pane                                                                                                                                                           |
| `/`                              | Filter the tree as you type (`Enter` keeps the filter, `Esc` clears it)                                                                                                          |
| `v`                              | Switch between the tree and the graph                                                                                                                                            |
| `a`                              | Add an area                                                                                                                                                                      |
| `n`                              | On an area, write a new requirement in it; on a requirement, a nested one under it                                                                                               |
| `e`                              | Amend the requirement                                                                                                                                                            |
| `W`                              | Withdraw the requirement (asks you to type its key to confirm)                                                                                                                   |

In the forms, `Tab` moves between fields and `Ctrl+s` saves. An amend or a withdraw names the
item that decided it, and that item then cites the requirement.

A project's requirements belong to whoever first added an area or a requirement to it. Anyone
can read them, but only the owner can add, amend or withdraw; for everyone else, and while offline,
the write keys are greyed out and the status line says why. If someone else changed a requirement
while you were amending it, your text is kept and `Ctrl+s` saves over the new version.

### Backlog

Select an item on the left to see it on the right. The detail pane has seven sub-tabs: **Body**,
**Runs**, **Graph** (linked items), **Docs**, **Notes**, **Prompt** and **Reqs** (the requirements
the item cites).

| Key                              | Action                                                                                                                                    |
| -------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| `j` / `k`, `g` / `G`             | Move, jump to the first / last row                                                                                                        |
| `Enter` on a project             | Fold or unfold the project                                                                                                                |
| `h` / `l`                        | Previous / next detail sub-tab                                                                                                            |
| `J` / `K`, `PageUp` / `PageDown` | Scroll the detail pane; in Runs, Graph, Docs and Reqs `J` / `K` move the pane's cursor, and in Graph `PageUp` / `PageDown` move it a page |
| `f` / `F`                        | Filter the list / clear the filter                                                                                                        |
| `N` / `e`                        | New item / edit the item                                                                                                                  |
| `m`                              | Open the Graph sub-tab                                                                                                                    |
| `Q` / `P`                        | Queue or dequeue the item / pause or resume this box's queue                                                                              |
| `?`                              | Every key of the pane you are in                                                                                                          |

The row above the status line names the keys of the focused sub-tab, then the list's when they
fit. `Ctrl+q` opens this box's queue: `j` / `k` move, `J` / `K` reorder, `P` pauses or resumes,
`Q` dequeues and `Enter` opens the item.

**Item drafts.** An agent never creates an item: it proposes a **draft** (`draft:7`), which waits
on you as a `draft` row in the waiting-on-you list (`Ctrl+w`), on the item and step that proposed
it. `Enter` on the row opens the new-item form here, prefilled in the draft's project with its
kind, title and body; set the rest, then `Ctrl+s` accepts it (the item is created, with an
`origin` link to the item that proposed it), `Ctrl+r` rejects it, and `Esc` leaves it for later.
See [drafts](docs/htui-mcp.md#drafts).

**Runs.** The Runs sub-tab lists an item's runs and their steps. Move between steps with `J` / `K`.
If an action isn't allowed right now, the status line says why and nothing happens.

| Key            | Action                                                                                                                                                                    |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `R`            | Start a run on the item                                                                                                                                                   |
| `O`            | Start a run on a box you pick: each box shows its executor, when it was last seen and the tags or repository checkouts it lacks; a box that lacks either cannot be chosen |
| `a` / `x`      | Approve / reject the step (rejecting asks for a note)                                                                                                                     |
| `r`            | Retry the step                                                                                                                                                            |
| `s`            | Pick this step as the winner of a fan-out                                                                                                                                 |
| `A`            | Accept the step's output                                                                                                                                                  |
| `o`            | Read the step's output document                                                                                                                                           |
| `p`            | Continue the step as a chat                                                                                                                                               |
| `i`            | Send a running step's agent a follow-up; it is sent when the current turn ends                                                                                            |
| `Enter`        | Replay the step's conversation in the Chat tab                                                                                                                            |
| `c`            | Cancel the run                                                                                                                                                            |
| `T`            | Retry the run's cleanup                                                                                                                                                   |
| `u`            | Unblock the item                                                                                                                                                          |
| `C`            | Close out the item: pick how it ends with `←` / `→`, press `y`, then type the item's key to confirm                                                                       |
| `v`            | Switch between the list and the flow view                                                                                                                                 |
| `+` / `-`, `=` | In the flow view: zoom in / out, fit the whole run                                                                                                                        |

The flow view draws the run under the cursor as a graph. Fan-out candidates sit side by side, the
judge goes below them, and a retry follows the attempt it replaces. It uses the same cursor as the
list, so `J` / `K` and every key above work in both views.

When you close out an item, the picker offers only the endings that fit its status. A `done` item
starts on `done` and can end as done, concluded, rejected, withdrawn, superseded or duplicate. An
open, blocked or failed item starts on `withdrawn` and can also end as rejected, superseded or
duplicate.

Runs need a connection to the database.

**Graph.** The Graph sub-tab draws the items the selected one links to. `J` / `K` and `PageUp` /
`PageDown` move the cursor, `+` / `-` show more or fewer links deep, and `Enter` re-roots the
graph on the item under the cursor.

**Docs.** `J` / `K` move between the item's documents, `a` writes a new document and `v` a new
version of the one under the cursor; `Ctrl+s` saves.

**Notes.** `a` adds a note to the item; `Ctrl+s` saves it.

**Prompt.** The Prompt sub-tab shows exactly what an agent would be sent for this item: the
assembled text, its token budget, what was trimmed to fit, and which files were picked as
context. `n` / `p` switch between the project's templates. Looking at a prompt changes nothing and
starts nothing.

**Reqs.** The Reqs sub-tab lists the requirements the item cites, and how: it _addresses_ a
requirement, _reserves_ it for later, or is the item that _amends_ or _withdraws_ it. A citation is
marked `! suspect` when the requirement has changed since the item cited it.

| Key       | Action                                                                                                |
| --------- | ----------------------------------------------------------------------------------------------------- |
| `J` / `K` | Move between citations                                                                                |
| `r`       | Re-confirm a suspect citation against the requirement as it reads now                                 |
| `c`       | Cite another requirement of the item's project (`Enter` picks it, then `a` addresses or `v` reserves) |
| `u`       | Remove the citation (asks you to confirm with `y`)                                                    |

A citation made by amending or withdrawing a requirement is part of that decision and stays.
Citing needs a connection to the database.

### Chat

| Key                  | Action                                               |
| -------------------- | ---------------------------------------------------- |
| `i` / `Enter`        | Write a message (`Enter` sends, `Esc` stops writing) |
| `a`                  | Pick another agent (before the first message)        |
| `1` … `9`            | Answer the agent's permission request                |
| `Esc` `Esc`          | End the conversation                                 |
| `t`                  | Show or hide the agent's thinking                    |
| `j` / `k`, `g` / `G` | Scroll                                               |

The header shows the agent, the model and the project. If the agent can't do something, such as
ask for permission or propose edits, a banner says so before you start typing.

Chats need a connection to the database. When you quit, `htui` stops every running agent and waits
for it to exit.

**Replays** open read-only over the Chat tab. `Esc` closes the replay and brings back your live
conversation exactly as it was.

### Logs

| Key       | Action                                                                     |
| --------- | -------------------------------------------------------------------------- |
| `j` / `k` | Pick a source in the list, or scroll the lines when they have focus        |
| `v`       | Raise the minimum level: trace, debug, info, warn, error, then trace again |
| `F`       | Follow the newest line, or pause where you are                             |
| `G`       | Jump to the newest line and follow again                                   |

The list shows `all` first, then each part of htui, with how many lines it holds and how many of
them are warnings or errors. htui keeps the last 10 000 lines its log filter lets through in memory,
whether or not it writes a log file. Lines arrive when you switch to the tab, then once a second
while it is in front; scrolling up pauses following, so the lines you are reading stay put.

Under a `workers` heading, the list then shows one row per headless worker box that has shipped a
line (`worker · <box>` in the lines pane's title, `✕` beside a box since deleted): that worker's
shipped log, read from the database about once a second, at the box's `worker level` set in
Settings › Boxes. `all` stays this process's own lines only.

### Settings

| Section        | What you do there                                                                                                                                                                                                                                                                                                                                                                                |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Agents**     | See which agents work on this machine (`r` checks again), install an agent's adapter (`i`), and log in (`a`).                                                                                                                                                                                                                                                                                    |
| **Hierarchy**  | The open workspace's projects and repositories (`n` creates, `e` edits), and where each repository lives on this machine (`b` picks a directory, or `i` detects them). The workspace heads the tree, read only: workspaces are created, edited and deleted on the Workspaces tab.                                                                                                                |
| **Kinds**      | Item kinds, their phases and step graphs; a phase's `persona` field binds a persona to it.                                                                                                                                                                                                                                                                                                       |
| **Prompt**     | Prompt settings such as the token budget.                                                                                                                                                                                                                                                                                                                                                        |
| **Connection** | The database connection string (`e` edit, `c` clear) and rebuilding the local copy (`R`).                                                                                                                                                                                                                                                                                                        |
| **Qdrant**     | The search server's address and API key (`e` edit, `c` clear).                                                                                                                                                                                                                                                                                                                                   |
| **Boxes**      | This machine's profile: tags (`t`), quirks (`e`), who runs its runs, the TUI or [`htui worker`](docs/htui-worker.md) (`w`), how much of its log that worker sends to the database, the `worker level` row (`v` cycles `off`, `error`, `warn`, `info`, `debug`; default `warn`), and a fresh check of its tools (`p`).                                                                            |
| **Personas**   | Agent personas: create (`n`), edit the fields (`e`), the body (`b`) and the permission rules (`r`), delete (`d`), and import `.md` persona files (`I`). See [`docs/personas.md`](docs/personas.md).                                                                                                                                                                                              |
| **Logging**    | Which lines `htui` keeps (the filter, an `EnvFilter` directive such as `info` or `htui=debug`) and a file to append its log to (`e` edits; `~/` is your home directory, and a path that is not a regular file, such as a pipe, is refused). Both apply at once and are kept in `ui-state.toml`; a field set by `--log` or `HTUI_LOG_FILTER` says so and cannot be changed here for that session. |
| **Targets**    | Where runs execute: this machine's own target and [docker targets](docs/htui-docker.md), an item's agents in a container on this machine (Linux). `n` adds a docker target from an image, `p` probes it from this machine and shows how to log its agents in, `d` retires it. A workspace's default target is picked with `T` on the Workspaces tab.                                             |

Deleting a project in **Hierarchy** or a workspace on the Workspaces tab shows what would be removed
and asks you to type a confirmation, because it cannot be undone.

## Setting up agents

`htui` comes with three agents:

| Agent        | What it is                                                                                                |
| ------------ | --------------------------------------------------------------------------------------------------------- |
| `claude`     | Claude Code over ACP, the Agent Client Protocol. **The recommended choice.**                              |
| `claude-cli` | Claude Code through its command-line JSON stream. A fallback for when the ACP adapter can't be installed. |
| `agy`        | Google Antigravity, through Google's ACP server.                                                          |

Check **Settings › Agents** to see which ones work on this machine. `n` adds an agent and `e`
edits the selected one.

### Installing an adapter

Some agents need a separate adapter program. For `agy`, that is Google's `agy_acp_server`, which
the `agy` command-line tool does not install. In **Settings › Agents**, select the agent and press
`i`. Before anything is downloaded, `htui` shows what it will install: the version, where it comes
from, its size, where it will go, its licence, and whether its checksum can be verified. Press `y`
to go ahead, `n` to decline, or `x` to stop an install in progress.

Adapters are installed under:

- Linux: `~/.local/share/htui/agents` (or `$XDG_DATA_HOME/htui/agents`)
- macOS: `~/Library/Application Support/htui/agents`
- Windows: `%LOCALAPPDATA%\htui\agents`

Set `HTUI_AGENTS_ROOT` to install somewhere else. If `htui` can't download the adapter (no network,
a proxy), it shows the steps to install it by hand instead. Unpack the **whole** archive, not just
the server, and make sure the server file is executable.

### Logging in

An installed adapter still has to be logged in. For `agy`, logging into the `agy` command-line tool
is not enough: the adapter keeps its own credential. In **Settings › Agents**, press `a` on the
agent, pick a login method with `j` / `k` and `Enter`, and press `o` to open the link the agent
gives you. `x` cancels.

`htui` never sees or stores your agent credentials. It starts the agent's own login flow and then
checks the agent again, so what **Settings › Agents** shows is what actually works.

Two of `agy`'s methods, **Gemini API key** and **Gemini Enterprise Agent Platform**, are not
browser logins. They need an environment variable (for example `GEMINI_API_KEY`) set before you
start `htui`, and the agent tells you which one.

### Claude Code without ACP

Use `claude` when you can. `claude-cli` uses the same Claude Code login but has fewer abilities:

- It asks you for permission through htui's own MCP tool (`permission_prompt`), not its own
  channel: whatever its permission mode does not settle reaches you in the Runs pane or the chat.
  When htui hosts no MCP tools, its permission mode decides alone, and refusals show up in the
  transcript. See [`docs/htui-mcp.md`](docs/htui-mcp.md#permission-prompts-for-claude-cli).
- It shows edits as the tool calls that made them, not as diffs you can review.
- It doesn't produce plans.
- With [`mods (y/n)`](#your-claude-code-mods-hooks-and-skills) at `n`, a `--settings` in the
  agent's `settings.cli.extra_args` would replace the one `htui` passes to keep your hooks off,
  and any `--setting-sources` there would read your settings files again. So the session refuses
  to start on a `--settings` whose value is not inline JSON setting `"disableAllHooks": true`, or
  on any `--setting-sources`. Add that key or remove that flag, or set `mods (y/n)` to `y`.

### Your Claude Code mods, hooks and skills

A Claude Code session that `htui` starts leaves out your own mods, the hooks in your
`settings.json` files, and your skills and slash commands, so that no mod or settings hook answers
a tool call before `htui` is asked. Your settings files are not read at all, so their permission
rules no longer settle a call first. The `claude` adapter still reads their `defaultMode` itself,
so the seeded `claude` row pins its mode to `default`; an ACP Claude Code agent you add needs the
same pin (see [the docs](docs/htui-mcp.md#isolation-from-your-claude-code-setup)). The plugins
those files enable go with them, agents and MCP servers included, and so do the project's
`.mcp.json` servers (seen on `claude-cli`). Whether your own MCP servers in `~/.claude.json` and
the claude.ai connectors still load is not verified. The repository's instructions still load: its
`CLAUDE.md`, or with none, its `AGENTS.md` (Claude Code 2.1.277 or later).

The agent form's `mods (y/n)` field turns this off for one agent. It defaults to `n`. Set it to `y`
to load your mods, settings files (their hooks and permission rules included) and skills in that
agent's sessions again, as before. It only matters for Claude Code agents (`claude` and
`claude-cli`), and it applies to sessions started after you save. A new agent starts at `n`, even
when it copies the settings of an agent set to `y`.

Every session `htui` starts has `HTUI_SESSION=1` in its environment, so a mod you let back in can
tell it is running under `htui`. See
[`docs/htui-mcp.md`](docs/htui-mcp.md#isolation-from-your-claude-code-setup).

### Spending limits

A project can cap how much a single run may spend, with the `per_token_cap_run` project setting.
The value is in **millionths of a dollar**, so `5000000` means $5. When a run reaches the cap, the
agent is stopped and the run fails with a clear message. An invalid value refuses the chat rather
than being ignored.

The figures are the agent's own estimates, so treat a cap as a safety net, not as your bill.
`per_token_cap_batch` can be set but is not enforced yet.

**Settings › Agents** also shows the remaining allowance per agent where the agent reports one,
such as a subscription's usage window. It updates as you chat.

## Search

`htui` can search your items, their documents, their notes, their runs' transcripts and your
requirements by meaning and by exact words.
This is optional and needs a [Qdrant](https://qdrant.tech/) server, which `docker compose up -d`
also starts.

1. In **Settings › Qdrant**, press `e` and enter the server's gRPC address (with the included
   `compose.yaml`, that is `http://localhost:6334`), then an API key if your server needs one.
   Both are kept in the OS keyring.
2. Build the index:

   ```
   htui --index-items
   ```

   The first run downloads the embedding model (about 134 MB) into your user cache directory and
   checks it against a pinned hash.

   When another htui (a TUI or `htui worker`) is already indexing a workspace, this run asks it to
   reindex that workspace instead, and prints a line naming the box it runs on.

3. Search:

   ```
   htui --search-items "retry after timeout"
   htui --search-items "database choice" --decisions --project my-project --limit 5
   ```

Each result says what matched: an item, one of its documents, a requirement, a note, a run
transcript or a memory entry. A closed item also shows how it closed, for example `item (rejected)`,
and a withdrawn requirement shows `requirement (withdrawn)`. A note says who wrote it,
`note (person)` or `note (agent)`. A transcript result is a prompt, a follow-up, the agent's text or
its plan, with the step's phase, for example `agent text (implement)` or `prompt (plan)`; only these
are indexed, not tool calls, tool output or edits, and only from item runs, never from a free chat.
A memory entry shows its kind, for example `memory (gotcha)`. In the app, `Ctrl+f` searches the same
index, and `Enter` on a result opens its item, or for a transcript the item's Runs sub-tab at that
step, where `Enter` replays it; on a memory entry it opens nothing.

Run `--index-items` again to pick up changes. When an upgrade changes what the index stores for
each point, htui drops its collection (`htui_concepts_v2`) on first use and the next
`--index-items` rebuilds it; nothing needs deleting by hand. An index written by a newer htui is
refused, never dropped: upgrade htui, or delete the collection. A leftover `htui_concepts_v1`
collection from an older htui is no longer read; you can drop it with
`curl -X DELETE http://localhost:6333/collections/htui_concepts_v1` (Qdrant's HTTP port, not the
gRPC one).

If a later htui embeds with another model, it refuses the old index and says so; delete it with
`curl -X DELETE http://localhost:6333/collections/htui_concepts_v2` and run `htui --index-items`
again.

## Scripting htui

Three commands read htui's state without starting the app, for scripts, status bars and other
tools. Each prints one answer and exits:

```
htui status --json
htui waiting --json --cwd .
htui --search-items "retry after timeout" --json
```

`status` and `waiting` read the first workspace by default (the one the app opens on); `--project
<SLUG>` reads one project, and `--cwd <PATH>` reads the project whose repository on this machine
contains `PATH`. `--search-items` still searches every workspace unless you narrow it.

With `--json`, each prints exactly one JSON document on one line. The exit code says how it ended:

| Exit | Meaning                                                                 |
| ---- | ----------------------------------------------------------------------- |
| 0    | Answered.                                                               |
| 3    | The database (or, for a search, the search index) could not be reached. |
| 2    | Refused, for example no connection string saved or an unknown project.  |
| 1    | Any other failure.                                                      |

None of them writes anything: the database session is read-only, and nothing is created on this
machine, with one exception: the first `--search-items` on a machine downloads the embedding model
(about 134 MB) into your user cache directory. An empty standard output means the command failed before it could answer. The documents,
every field and every error code are described in [`docs/htui-cli.md`](docs/htui-cli.md).

## Use htui from Claude Code

If you work in a plain `claude` session beside htui, `htui claude emit` writes a Claude Code plugin
named `htui`: a skill that reads htui's state with the commands above and hands work to htui
instead of doing it inline, and a mod that shows what waits on you above the prompt, opens a
`/htui` pane, and answers `/htui status`, `/htui waiting` and `/htui search <query>`.

```
htui claude emit
claude plugin marketplace add ~/.local/share/htui/claude-plugin
claude plugin install htui@htui
```

`emit` writes under your local data directory (`~/.local/share/htui/claude-plugin` on Linux;
`--dir PATH` picks another) and prints the two `claude plugin` commands with the directory it
used. It never edits `~/.claude`. After upgrading htui, run `htui claude emit --force` (with the
same `--dir` if you gave one), then `/reload-plugins` in Claude Code. Options, what the mod shows
and the Claude Code version it needs are in [`docs/htui-claude-plugin.md`](docs/htui-claude-plugin.md).

## Where htui keeps its files

Everything local lives in your user configuration directory: `~/.config/htui` on Linux,
`~/Library/Application Support/htui` on macOS, `%APPDATA%\htui` on Windows.

| Path                      | What it is                                                                                                     |
| ------------------------- | -------------------------------------------------------------------------------------------------------------- |
| `box.toml`                | This machine's identity. It survives a hostname change.                                                        |
| `keys.toml`               | Your key bindings, if you change any. htui only reads it. See [Changing keys](#changing-keys).                 |
| `cache/<id>/cache.sqlite` | The local copy of one database. Each server gets its own folder, and the name never contains your credentials. |

Deleting `cache/` is safe: it is refilled from the server. You can also rebuild it from
**Settings › Connection** with `R`.

## Troubleshooting

**Logging in an agent on a remote machine.** When `htui` runs on a server, the agent's login link
redirects your browser to `127.0.0.1` on _your_ computer, where nothing is listening. Copy the
failed address (`http://127.0.0.1:<port>/?code=…&state=…`) from the browser's address bar and
open it on the server:

```bash
curl -s "http://127.0.0.1:<port>/?code=…&state=…"
```

Forwarding the port with `ssh -L` also works on some setups.

**Garbled lines or boxes on Windows.** Use **Windows Terminal**. The old console (`conhost.exe`,
or `cmd.exe` outside Windows Terminal) works, but box-drawing characters depend on its font and
code page.

**An agent reads `failed` or `unauthenticated`.** Press `r` in **Settings › Agents** to check again,
`i` to reinstall the adapter, or `a` to log in.

**The agent program isn't found.** Point `htui` at it with an `HTUI_TOOL_<NAME>` environment
variable, for example `HTUI_TOOL_NODE` or `HTUI_TOOL_CLAUDE_AGENT_ACP`.

**Something went wrong and you want details.** Start `htui` with `--log htui.log` and look at the
file.

## Development

### Tests

```
cargo test --workspace --all-features
cargo fmt --all -- --check
cargo clippy --workspace --all-features --all-targets -- -D warnings
```

Tests that need Postgres read `HTUI_TEST_DATABASE_URL`, a DSN for a user allowed to create
databases. Each test creates its own `htui_test_<hex>` database and drops it when it finishes.
Without the variable those tests print `skipped: HTUI_TEST_DATABASE_URL not set` and pass.

```
docker compose up -d
HTUI_TEST_DATABASE_URL=postgres://postgres:<password>@localhost:5440/postgres cargo test --workspace --all-features
```

That is the separate test server, `htui-postgres-test` on port 5440 (data in RAM, durability off),
not the `htui` database on 5439; `<password>` is `POSTGRES_PASSWORD` in `compose.yaml`.

The Qdrant tests read `HTUI_TEST_QDRANT_URL` the same way (`http://localhost:6336`, the
included `compose.yaml`'s `htui-qdrant-test`, whose storage is a tmpfs; not the dev Qdrant on
6334). The gate's `qdrant` step reports whether they ran: skipped while
`HTUI_TEST_QDRANT_URL` is unset, failed when its host and port do not answer within 3 seconds.

The Infisical live test reads `HTUI_TEST_INFISICAL_URL`, `HTUI_TEST_INFISICAL_CLIENT_ID`,
`HTUI_TEST_INFISICAL_CLIENT_SECRET`, `HTUI_TEST_INFISICAL_PROJECT_ID` and
`HTUI_TEST_INFISICAL_ENVIRONMENT` (`cargo test -p htui-secrets --all-features --test it infisical_live::`); without the
URL it prints `skipped: HTUI_TEST_INFISICAL_URL not set` and passes. Use a throwaway identity with
read access to one test environment.

The test suite never touches your real configuration directory or keyring entry. A test run that is
killed halfway can leave `htui_test_…` databases behind; drop them by hand.

Keep an eye on free disk space. `target/` grows quickly, and a full disk makes Postgres tests fail
in confusing ways (`the database system is in recovery mode`). Deleting
`target/debug/incremental` is usually enough.

### UI snapshots

The UI tests compare rendered screens against `insta` snapshots in `crates/htui/tests/snapshots/`
and `crates/htui/src/snapshots/`. When you change a screen on purpose, re-record them with
`INSTA_UPDATE=always cargo test --workspace --all-features`, run the suite again without the
variable to check they match, and commit the `.snap` files.

### Changing SQL queries

Postgres queries are checked at compile time against the committed data in
`crates/htui-store/.sqlx/`, so building never needs a database. After adding or changing a
`query!`, regenerate that data from inside the crate:

```
cargo install sqlx-cli --no-default-features --features postgres,sqlite   # once
psql postgres://postgres:<password>@localhost:5439/postgres -c "CREATE DATABASE htui_sqlx;"
DATABASE_URL=postgres://postgres:<password>@localhost:5439/htui_sqlx cargo sqlx migrate run --source crates/htui-store/migrations

cd crates/htui-store
DATABASE_URL=postgres://postgres:<password>@localhost:5439/htui_sqlx cargo sqlx prepare -- --all-targets --all-features
```

Keep `--all-targets --all-features`: without them, the queries used only by tests and the demo are
dropped. `cargo sqlx prepare --check` verifies the data is current.

### Keeping raw agent messages

Set `HTUI_KEEP_RAW_EVENTS=1` to store the original wire message alongside every recorded chat
event. It is off by default.

### Windows-specific code

Only `htui-agent` has Windows-only code (process supervision and command lookup). It can't be
lint-checked from Linux without a C toolchain that targets MSVC, so check it by running
`cargo test -p htui-agent` on Windows, including the ignored live tests.

### Running several `/handoff-run` sessions at once

`scripts/hr` gives each run its own container set: a fresh clone on branch `hr/<ITEM>`, a private
Postgres and Qdrant, and the full toolchain, so three or four runs can work side by side without
getting in each other's way. That guards against accidents, not against a hostile agent: every run
shares your Claude login and settings, this project's Claude memory and a few other directories
with the host read-write (your plugins and skills are read-only in a run); other projects' transcripts and your prompt history are masked
(see the threat model in the guide). Linux only; needs Docker. `gum` is needed only for the menus: every verb takes plain
arguments. See [`docs/hr-sandbox.md`](docs/hr-sandbox.md).

## Further reading

- [`CONCEPTS.md`](CONCEPTS.md): what `htui` is, and the design decisions behind it.
- [`docs/REQUIREMENTS.md`](docs/REQUIREMENTS.md): the full requirements.
- [`docs/personas.md`](docs/personas.md): agent personas and how they narrow a step.
- [`docs/htui-mcp.md`](docs/htui-mcp.md): htui's MCP server, the tools every agent session gets.
- [`docs/htui-docker.md`](docs/htui-docker.md): docker targets, an item's agents in a container on this box: the image, Settings › Targets, logging in, what a run does there, cleanup and troubleshooting.
- [`docs/htui-cli.md`](docs/htui-cli.md): `htui status`, `htui waiting` and `--search-items --json` for scripts: every JSON document, the exit codes and the versioning rule.
- [`docs/htui-secrets.md`](docs/htui-secrets.md): the Infisical secret provider — machine identity, base URL, errors.
- [`docs/htui-editor.md`](docs/htui-editor.md): `E`/`Ctrl+E`, `$VISUAL`/`$EDITOR`, and the in-pane editor (`HTUI_EDITOR_PANE`): working in other tabs while it waits, the quit and abort questions, and the `[editor]` key table.
- [`docs/htui-dev.md`](docs/htui-dev.md): the `htui-dev` Claude Code mod for work on this repository: the guards (what they refuse and why, the fix each refusal names), the status line (item, phase, branch, disk, Postgres, gate) and the `/gate`, `/next` and `/validate` commands, and how to turn it off.
