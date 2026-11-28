# htui's MCP server: the tools an agent session gets

Every agent session htui starts gets one MCP server, named `htui`. Its tools let the agent write
its step's output document, add notes, propose links and status changes, look up the machine it
runs on, search the project, and run heavy commands through a per-box queue. The agent sees them
as `mcp__htui__<tool>`. This is MOD-11 (`docs/REQUIREMENTS.md` R-MCP-1 to R-MCP-4).

The server belongs to htui, not to the agent: the htui process that started the session (the TUI,
or `htui worker`) answers every call with its own database connection, under the session's own
scope. The agent never gets a database connection string, and it never names a run, a step, a
project or a box.

- [How it works](#how-it-works)
- [The tools](#the-tools)
- [Which session gets which tools](#which-session-gets-which-tools)
- [Scope: what a session can touch](#scope-what-a-session-can-touch)
- [The output instruction in the prompt](#the-output-instruction-in-the-prompt)
- [`command_run` and the command queue](#command_run-and-the-command-queue)
- [Command logs: `command_output_read`](#command-logs-command_output_read)
- [Started commands: `command_start`, `command_wait`, `command_cancel`](#started-commands-command_start-command_wait-command_cancel)
- [Heavy commands outside the queue (R-MCP-4)](#heavy-commands-outside-the-queue-r-mcp-4)
- [Permission prompts for `claude-cli`](#permission-prompts-for-claude-cli)
- [Isolation from your Claude Code setup](#isolation-from-your-claude-code-setup)
- [Personas can hide htui's tools](#personas-can-hide-htuis-tools)
- [The socket](#the-socket)
- [`htui mcp`: the relay](#htui-mcp-the-relay)
- [Troubleshooting](#troubleshooting)

## How it works

1. When htui starts a session, it registers the session with its **tool host**, which mints a
   random 256-bit token for that session alone.
2. The session's agent is told to start an MCP server over stdio: the command `<htui binary> mcp`
   with two environment variables, `HTUI_MCP_ADDR` (where the host listens) and `HTUI_MCP_TOKEN`
   (the session's token).
   - An ACP agent gets it in its `session/new` request, as a stdio entry of `mcpServers`.
   - `claude-cli` gets it as one argument, `--mcp-config=<path>`. The path names a private file
     (mode `0600`, in an `htui-cli-*` directory of mode `0700`) that holds the server's JSON, so
     the token never appears on the command line. The file is removed when the session ends.
     htui does not pass `--strict-mcp-config`, so the MCP servers you configured for Claude Code
     yourself stay available.
   - The binary is htui's own: on Linux `/proc/<pid>/exe` of the host process, which stays valid
     for the host's life even if the file on disk is replaced; elsewhere the path htui was started
     from.
3. `htui mcp` connects to the host's [socket](#the-socket), presents the token, and from then on
   copies bytes between its stdin/stdout and the socket. It never reads the MCP it carries.
4. The host process answers the MCP: newline-delimited JSON-RPC 2.0, MCP protocol versions
   `2025-11-25`, `2025-06-18`, `2025-03-26` and `2024-11-05` (the newest when the agent asks for
   another). A message longer than 1 MiB is refused with a parse error, and the connection goes
   on.
5. When the session ends, its token is unregistered. A call still running then ends, and any later
   call answers `session ended`.

Which processes host the tools:

- **The TUI** runs one tool host for its walks and its chats. If the host cannot be created, the
  TUI logs a warning ("htui's MCP tools are not hosted this session") and runs without tools; a
  step that must write a document then fails `missing_output`.
- **`htui worker`** runs one for the runs it walks. A worker that cannot create it refuses to start
  (exit 2, "htui's MCP tools cannot be hosted: …"), because every document phase would fail.

Creating the host only resolves htui's own binary, so it fails only off Linux, when that binary
has no absolute path; on Linux it never fails. The [socket](#the-socket) is bound later, at the
first session: a socket directory that cannot be created or is not private does not stop the TUI
or the worker from starting, and instead fails each step with
[`agent spawn failed: htui's MCP listener could not start: …`](#troubleshooting).

## The tools

Every answer is one text item. A successful call answers compact JSON; a refused one answers a
one-line reason with `isError: true`. Every argument object except `permission_prompt`'s refuses
keys it does not list, so a `run_id`, `item_id` or `box_id` argument is refused as
`invalid arguments: unknown field …`. `permission_prompt`'s object stays open, because the Claude
Code CLI may add keys to its call: an extra key there is ignored.

| Tool | Arguments | Answer |
|---|---|---|
| `box_profile` | none | `{"profile": {…}, "text": "…"}`: the box's OS, CPU, RAM, GPU and detected tools, as JSON and as the prompt's `box` section renders it |
| `document_write` | `body` (Markdown), `title` (optional; the output kind when omitted) | `{"document_id", "kind", "version"}` |
| `note_add` | `body`, at most 16384 bytes | `{"note_id"}` |
| `item_status` | `status`, `reason` (at most 2048 bytes), `resolution` (optional, only with `closed`) | `{"request_id", "requested_status", "status": "pending", "resolution"?}`: a status request, not a status move |
| `item_link` | `op` (`add` or `remove`), `to` (an item key: `FEAT-12` in this project, `api:FEAT-12` in another project of its workspaces, `@shop:WS-1` for a workspace's own item), `kind` | `{"from", "to", "kind", "live"}`; `to` is canonical: bare in this project, `slug:KEY` elsewhere |
| `search_concepts` | `query`, `project` (optional), `types` (optional), `statuses` (optional), `limit` (optional, 1 to 20, default 10) | `{"hits": […], "unavailable"?: […]}` |
| `command_run` | `class` (`build`, `test` or `run`), `command`, `cwd` (optional), `timeout_secs` (optional, 1 to 1800, default 1800), `repo` (optional: another of the step's repo directories, [below](#what-a-call-does)) | `{"exit_code", "status", "output", "truncated", "command_run_id"}` |
| `command_start` | as `command_run` | `{"command_run_id", "status": "queued"}`, at once |
| `command_wait` | `command_run_id`, `deadline` (RFC 3339, at most 300 s away), `pattern` (optional), `after_line` (optional, default 0) | `{"status", "exit_code", "matched", "line_no", "line", "tail", "next_line", "total_lines", "deadline_reached"}` |
| `command_cancel` | `command_run_id` | `{"command_run_id", "status", "exit_code"}` |
| `command_output_read` | `command_run_id` (optional, default the run's latest), one of `tail_lines` (default 200), `from_line` with `to_line`, or `pattern` with `context` (0 to 20, default 2); `max_bytes` (1 to 65536, default 16384) | `{"command_run_id", "status", "exit_code", "total_lines", "log_truncated", "text", "first_line", "last_line", "capped"}` |
| `permission_prompt` | `tool_name`, `input`, `tool_use_id` (the Claude Code CLI's contract) | `{"behavior": "allow", "updatedInput": …}` or `{"behavior": "deny", "message": …}` |
| `item_query` | `text` (optional), `statuses` (optional: `open`, `blocked`, `closed`), `project` (optional, a slug of the workspace: `api`, `@shop`), `limit` (optional, 1 to 50, default 20), `cursor` (optional) | `{"items": [{"key", "title", "state", "project"}…], "total", "next_cursor"}`; `next_cursor` only when more items follow |
| `item_read` | `key` (optional; the session's item when omitted), `cursor` (optional) | the item, its links, documents, notes and runs ([below](#reads-across-the-workspace)) |
| `document_read` | `owner` (optional: an item key, or a slug of the workspace for that project's own documents; the session's item when omitted), `kind` (optional), `version` (optional, at least 1; the latest when omitted), `section` (optional, an outline `id`), `cursor` (optional), `outline_from` (optional, an outline `id`) | without `kind`, `{"owner", "documents": […], "kinds_truncated"}`; with it, `{"owner", "kind", "version", "latest", "title", "author", "bytes", "outline": [{"id", "level", "title", "bytes"}…], "outline_truncated", "outline_next", "body"}`; with `section` or `cursor`, `{"owner", "kind", "version", "section", "title", "text", "next_cursor"}` ([below](#documents)) |
| `requirement_query` | `text` (optional), `states` (optional: `active`, `withdrawn`), `project` (optional, a slug of the workspace), `limit` (optional, 1 to 50, default 20), `cursor` (optional) | `{"requirements": [{"key", "project", "state", "priority", "summary"}…], "total", "next_cursor"}`; `next_cursor` only when more follow |
| `requirement_read` | `key` | `{"key", "project", "state", "priority", "version", "body", "rationale", "refines", "refinements", "citations", "citations_total"}` ([below](#requirements)) |
| `transcript_read` | `step` (a step `id` from `item_read`), `cursor` (optional) | `{"step", "phase", "attempt", "fanout", "status", "agent", "events": [{"seq", "turn", "kind", "role", "text", "truncated"}…], "next_cursor"}` ([below](#step-transcripts)) |
| `item_create` | `title` (at most 256 bytes), `body` (optional, at most 16384 bytes; empty when omitted), `kind` (a kind of the target project by prefix or name, any case: `FEAT`, `feature`), `project` (optional, a slug of the workspace: `api`, `@shop`; the run's own project when omitted) | `{"draft": "draft:7", "draft_id", "project", "kind", "title", "status": "pending"}`: a draft, not an item ([below](#drafts)) |
| `requirement_propose` | `kind` (`new`, `amend`, `withdraw` or `split`), `why` (at most 2048 bytes), `key` and `version` (an `amend` or `withdraw`: the requirement and the version `requirement_read` answered; a `split` names `key` only), `scope` (a `new`'s, a slug of the workspace: `api`, `@shop`; the run's own project when omitted), `area` (a `new`'s area code), `refines` (a requirement key a `new` refines), `body`, `rationale` and `priority` (`must` or `later`; a `new`'s or an `amend`'s), `parts` (a `split`'s one to eight `{"project", "area", "body", "rationale"?, "priority"?}`) | `{"draft": "draft:9", "draft_id", "kind", "status": "pending", "scope", "key"?, "version"?, "parts"?: [{"project", "area"}]}`: a requirement draft, not a change ([below](#requirement-drafts)) |
| `coordinator_relay` | `project` (a member project of the coordinator's workspace by slug, never its scope row), `message` (at most 4096 bytes, scrubbed first) | `{"project", "run_id", "status": "opened"}`: opens a turn in that project's coordinator that reads the message as information and no consent; its reply reaches the workspace coordinator at its next turn. A person allows the call first; a refusal reads `refused: <sentence>` (the relayer's, and a message over the size limit), `out of scope: project <slug> is not a project of this workspace` (a project that is no member, the scope row included) or `invalid arguments: message is empty` (a blank message) |

**`box_profile`** describes the box the session runs on. When the project's `box_hostname` switch
is off, the JSON has no `hostname` key and the text starts at `os:`, exactly like the prompt's
`box` section. A box with no stored profile answers `not found: box <id>`.

**`document_write`** writes the step's output document on the run's item, with the kind the phase
names (`output_kind`); the agent cannot choose either. Each call writes a new version, and the
newest one is the step's document. The title and the body are
[scrubbed](#scope-what-a-session-can-touch) first.

**`note_add`** adds a note to the run's item, recorded as written through this step (and on this
box). The limit is counted after scrubbing: a longer body is refused as
`refused: note is <n> bytes, the limit is 16384`.

**`item_status`** proposes a status change as a typed status request (`status_request`); it never
moves `item.status` and writes no note. `status` is one of `open`, `blocked` or `closed`;
`resolution` is one of `done`, `concluded`, `rejected`, `withdrawn`, `superseded` or `duplicate`,
and goes with `closed` only (`refused: a resolution goes with closed only`). `reason` is scrubbed
first (fail closed), trimmed, must be non-empty (`invalid arguments: reason is empty`) without NUL
(`invalid arguments: reason may not contain NUL`), and at most 2048 bytes
(`refused: reason is <n> bytes, the limit is 2048`). A run may propose at most 20 status requests
of any status (`refused: this run has proposed 20 status requests, the most a run may`). The
session's own `item_read` lists that run's status requests as `status_requests` (each
`{"request_id", "requested_status", "resolution"?, "status", "reason"?, "author"}`, with
`reason` holding a rejection's reason when present); no other run's session sees them (`R-ID-6`),
and `notes:`/`runs:` cursor pages carry none. The item's status is moved by a person deciding the
request or by close-out, never by this tool.

**`item_link`** proposes (`add`) or withdraws (`remove`) a link that reads
`<this item> <kind> <to>`, where `kind` is `blocked_by`, `origin`, `relates` or `supersedes`. The
link always starts at the run's item. `to` is a key: a bare `FEAT-12` is looked up in the
session's project, `api:FEAT-12` in project `api`, and `@shop:WS-1` names an item of workspace
`shop` itself. The link may reach the session's project, each workspace that holds it, and those
workspaces' member projects (a step on a workspace's own item reaches that workspace and its
members). A key no project has, or an `add` to an item outside that reach, answers
`out of scope: <to> is not an item of this project or its workspaces`, with `to` as given. The
answer's `to` is canonical: bare for an item of the session's project (`htui:FEAT-1` from an
`htui` session answers `FEAT-1`), `slug:KEY` for any other.
`add` revives a withdrawn link, and leaves a live link exactly as it was, proposer included. A run
can withdraw only a link one of its own steps proposed; a live link another run (or a person)
proposed answers `not yours: <from> <kind> <to> was not proposed by this run`. A `remove` of a
link that is not live (it never existed, or it is already withdrawn) answers
`not found: item_link <from-id>-<kind>-><to-id>`, with the two items' ids, when `to` is an item of
the session's project. To an item of any other project, inside the reach or outside it, it answers
`not yours: <from> <kind> <to> is no live link this run proposed` instead, keys only: `remove`
checks no reach (it can only withdraw this run's own proposals), and the store's sentence would
print the id of an item outside it. That covers a second `remove` of a link this run did propose
and has already withdrawn. `live` says whether the link is in force after the call.

**`search_concepts`** searches the concepts index (see the README's
[Search](../README.md#search)) across the session's reach, the same as the reads'
([Reads across the workspace](#reads-across-the-workspace)): the session's project, then the
member projects and the `@slug` scope row of its run's workspace (of every workspace that holds
its project, for a run that recorded none and for a chat), read again at each call. It searches
those workspaces' collections and the global one. `project` narrows the search to one project of the
reach by slug (`api`, or `@shop` for workspace `shop`'s own items); a project outside it answers
`out of scope: project <slug> is not in this workspace`.

- **`types`** keeps `item`, `document`, `requirement`, `note`, `transcript` or `memory` points, all
  six when omitted (an unknown name answers `invalid arguments: unknown type <name>`).
  **`statuses`** keeps items in those statuses and their documents: naming any status leaves
  requirements, project documents, notes, transcripts and memory entries out.
- **A hit** carries `point_type`, `owner_kind` (`item`, `requirement` or `project`), `key`,
  `project` (the slug of the hit's project), `score` and `snippet`, and when they apply
  `document_kind`, `resolution` (a closed item's) and `state` (a requirement's). `key` is
  canonical as in the reads: bare in the session's project, `api:FEAT-12` elsewhere. A `project`
  hit is a section of one of the project's own documents (not an item's), and its `key` is the
  project's slug. A `note` hit's `author` is `{"by":"person"}` or `{"by":"agent"}`, as
  `item_read`'s notes mark it. A `transcript` hit, one event of a step's transcript, carries
  `run_id`, `step_id`, `phase`, `seq`, `event_kind` and `role`, `transcript_read`'s author mark:
  `htui` on a prompt or follow-up, `agent` on agent text or a plan. A `memory` hit is an active
  memory entry of the project (or of the workspace's `@slug` scope row, for a workspace-wide one):
  its `owner_kind` is `project`, its `key` the project's slug, and it carries `memory_kind`
  (`fact`, `decision`, `gotcha` or `lesson`), `scope` (`project` or `workspace`), `source` (`person`
  or `run`), `trust` and the entry's whole `subject` and `body`, which no other hit carries. `trust`
  is the label the prompt's `<entry>` block carries for the same entry: `person-trusted` when a
  person marked it trusted, else `person-written` or `model-written`, so an entry no person has
  vouched for is marked as unverified in a search answer as it is in a prompt. A hit is what the
  index holds: the search looks nothing else up.
- **Following a hit up.** `item_read` reads the `key` of any hit, the note's phase, attempt and
  agent included. `transcript_read` reads a hit's `step_id` only when the step is one of the
  session's own item; another item's transcript stays a snippet (`R-PRM-1`).
- **Snippets** are the start of the indexed text (whitespace folded, control characters dropped,
  at most 280 characters), and the whole answer is scrubbed as the reads' answers are, failing
  closed: a text a credential rule matches is withheld as
  `[withheld: it matched credential rule <rule>]`.
- **`unavailable`** names, by its `@slug`, each workspace whose collection failed (a stale one, or
  one another embedder wrote) while another answered; it is absent when every collection
  answered.

A search that cannot answer at all (Qdrant down or refusing the key, an index written by another
embedding model, the model failing to load) answers `knowledge search unavailable: <cause>`. A
project that was never indexed answers no hits, and the search creates nothing in Qdrant.

**`command_run`**: see [below](#command_run-and-the-command-queue); **`command_output_read`**:
[Command logs](#command-logs-command_output_read); **`command_start`**, **`command_wait`** and
**`command_cancel`**: [Started commands](#started-commands-command_start-command_wait-command_cancel).

**`permission_prompt`**: see [below](#permission-prompts-for-claude-cli). Claude Code hides this
tool from the model; only the CLI calls it.

**`item_query`**, **`item_read`**, **`document_read`**, **`requirement_query`**,
**`requirement_read`** and **`transcript_read`** read the session's workspace, not only its
project: see [Reads across the workspace](#reads-across-the-workspace).

## Which session gets which tools

A tool a session is not offered is absent from its `tools/list`, and calling it anyway is a
JSON-RPC error (`-32602`, `unknown tool: <name>`).

| Tool | Offered when |
|---|---|
| `box_profile` | always |
| `document_write` | the session has an item **and** an output kind |
| `note_add`, `item_status`, `item_link` | the session has an item |
| `search_concepts` | a Qdrant URL is configured (below) |
| `command_run`, `command_output_read`, `command_start`, `command_wait`, `command_cancel` | the step's command queue is exposed ([below](#when-command_run-is-offered)) |
| `permission_prompt` | the agent uses the CLI transport (`claude-cli`) |
| `item_query`, `item_read` | always |
| `document_read`, `requirement_query`, `requirement_read` | always |
| `transcript_read` | the session has an item |
| `item_create` | the session has an item |
| `requirement_propose` | the session has an item, or is a workspace coordinator's turn (a `new` or a `split`; its `amend` and `withdraw` are refused, it amends through `citation_propose` of an item) |
| `run_query`, `waiting_query`, `follow_up_propose`, `resolution_propose`, `citation_propose` | a coordinator's turn; its below set is its own project, or a workspace's scope row and its member projects |
| `item_enqueue` | a coordinator's turn on a host with a run starter; asks a person. Its key reaches the coordinator's below set, so a workspace coordinator can ask for a run of any member project's item (`agy:ANA-1`), the scope row's own included; a project outside the workspace is refused. Every request waits on a person |
| `coordinator_relay` | a workspace coordinator's turn on a host with a turn relayer (the TUI and `htui worker`); asks a person |

What that gives each kind of session:

- **An engine step** (a phase of a run, in the TUI or the worker) has its run's item. It gets
  `document_write` when its phase names an output kind, and `command_run` when the phase exposes
  the queue. A fan-out judge call writes its verdict document with `document_write` and never gets
  `command_run`.
- **A fresh chat** has no item: `box_profile`, `search_concepts`, `item_query`, `item_read`,
  `document_read`, `requirement_query` and `requirement_read`, plus `permission_prompt` for
  `claude-cli`.
- **A promoted step's chat** has the step's item, so it also gets `note_add`, `item_status`,
  `item_link`, `transcript_read`, `item_create` and `requirement_propose`, and `document_write` when the phase's output kind can be read from the run's
  snapshot (a snapshot that does not decode withholds that one tool, never the chat). A chat never
  gets `command_run`.

`search_concepts` is offered per session, by the TUI and by `htui worker` alike, while a Qdrant
URL is configured: `HTUI_QDRANT_URL`, or a usable URL stored in Settings › Qdrant (or with
`htui --set-qdrant-url`). Whether one is configured is read in the background and cached, so
opening a session never waits on it: a URL set or cleared in this process applies to the next
session at once. One set or cleared on another box is read again, in the background, when a session
opens more than 30 seconds after the last read, and applies from the session after that, with no
restart. A session keeps what it was offered when it opened. While Qdrant is down a configured workspace keeps the tool, and
every call answers `knowledge search unavailable: <cause>`. See
[`docs/htui-worker.md`](htui-worker.md#the-concepts-index) for the worker.

## Scope: what a session can touch

- **The token is the scope.** The session's run, step, item, project, box, working directory and
  fence come from the token, never from arguments.
- **Every item write is fenced.** An engine step writes under its walk's lease: once another
  process has taken the run over (an adoption after a crash, a lapsed lease), every
  `document_write`, `note_add`, `item_status` and `item_link` answers `fenced: lease lost` and
  writes nothing. A chat writes without a lease, and is refused the same way once a walk holds the
  run again. A step only ever writes on its own run's item.
- **`command_run` checks the lease too.** Its queue rows take no lease of their own, so the call
  reads the run's lease before it queues the command, when the queue admits it, and every 10
  seconds while it waits or runs. A session whose run another process holds is refused with
  `fenced: lease lost` and queues nothing. A command already running is killed, its row
  `cancelled` with `[stopped: fenced: lease lost]` before what it printed, and the call answers
  `fenced: lease lost`. A read that fails (the database is unreachable) does not stop a command
  already queued or running; only a call not yet queued is refused, with `store unavailable: …`.
  The check is a plain read, so a command can run for about 10 seconds after its lease is lost.
- **No agent moves a status** (R-ENT-8): see `item_status`.
- **Every text an agent writes, and every command's output, is scrubbed first, and fails
  closed** (R-ID-7, R-SEC-3): note and document bodies, document titles, command lines and output
  tails. A text that matches one of htui's credential rules (an API key's prefix, for example) is
  refused as `refused: the text matched credential rule <rule>; nothing was written`; an output
  tail is [withheld](#what-a-call-does) instead. The answer names the rule, never the
  text. The answers of the reads (`item_query`, `item_read`, `document_read`,
  `requirement_query`, `requirement_read` and `transcript_read`) are scrubbed too, every key,
  title and text in them:
  a text a credential rule matches is withheld as `[withheld: it matched credential rule <rule>]`
  and the rest of the answer stands ([below](#reads-across-the-workspace)). A withheld text can be
  longer than what it replaced, so an answer is measured again after the scrub: past 48 KiB its
  longest list loses entries from the end and the answer carries `truncated: true`; with no list
  left to shorten it answers
  `refused: the answer grew past the read budget after scrubbing; narrow the read`. A text a
  read cuts to a cap never ends inside a run of credential characters (`A-Z`, `a-z`, `0-9`, `_`,
  `.`, `-`): the cut moves back to the run's start, at most 256 bytes, so no credential's first
  characters are left behind. `search_concepts`'
  answer is scrubbed the same way; only `box_profile`'s profile is returned as stored,
  unscrubbed.
- **A token outlives nothing.** It is registered for exactly the session's life and never logged.
  When the session ends (the agent exits, the step settles, the chat ends, htui quits), the token
  is unregistered, and a call on a connection still open answers `session ended`, whether it
  arrives later or was still running. A call that arrives later writes nothing; one still running
  may already have written. A queued or running `command_run` is killed and its row `cancelled`,
  unless it had already finished, and so is every command the session started with
  `command_start`.
- **The token is never on a command line.** For `claude-cli`, htui writes the session's MCP server
  list, token included, to a file `mcp.json` in a new directory `htui-cli-<pid>-<8 hex>`, and starts
  the CLI with `--mcp-config=<path>`, so the process list shows only the path. On Linux and macOS the
  file has mode `0600` and the directory `0700` (htui refuses a directory that is not private), under
  the same base directory as [the socket](#the-socket). On Windows the directory is under your
  temporary directory (usually `%LOCALAPPDATA%\Temp`) and inherits its permissions: your account,
  SYSTEM and Administrators. This path is compiled but not yet exercised on Windows (MOD-16). htui
  removes the file and its directory when the session ends. An ACP agent receives the token over its
  stdin instead.

### Reads across the workspace

The reads (`item_query`, `item_read`, `document_read`, `requirement_query`, `requirement_read`
and `transcript_read`) read wider than the tools that write. Their reach is the session's
project, then its workspace: an engine step reads the workspace its run recorded, and a run that
recorded none, like every chat, reads every workspace that holds its project. A workspace brings
its own items (its `@slug` scope row) and its member projects, in their order. The reach is read
again at each call, so a project that joins or leaves a workspace counts from the next call. The
writes keep theirs: `note_add`, `item_status` and `document_write` write on the run's item only,
and `item_link` keeps the reach [above](#the-tools).

- **Keys** read as `item_link`'s do: `FEAT-12` in the session's project, `api:FEAT-12` in project
  `api`, `@shop:WS-1` for workspace `shop`'s own item. An answer names an item bare in the
  session's project and qualified elsewhere. A key no item has and a key outside the reach answer
  the same, `out of scope: <key> is not an item of this workspace`, so a read never tells which
  keys exist elsewhere; a `project` outside the reach answers
  `out of scope: project <slug> is not in this workspace`.
- **`item_query`** lists in the reach's order (project by project, then by prefix and number),
  20 items a page by default and at most 50. `text` is matched literally, ignoring case, in an
  item's key, title and body (`%` and `_` are plain characters); it needs no Qdrant, so it works
  where `search_concepts` is not offered. `text` holding a NUL answers
  `invalid arguments: text may not contain NUL`, and a `limit` that is not a whole number 1 to 50
  answers `invalid arguments: limit is 1 to 50`. A title is cut to one line. `next_cursor`,
  `q:<offset>`, fetches the next page. The cursor is not tied to the query that handed it out: any
  `q:<offset>` pages the query it is passed with from that offset, and anything else answers
  `invalid arguments: unknown cursor`.
- **`item_read`** answers the item's `key`, `project`, `title`, `status`, `state`, `resolution`
  and `body` (cut at 12 KiB, with `body_truncated: true`); its live `links` both ways
  (`direction` `out` or `in`, `kind`, and the other end's `key`, `title` and `state`) and its
  `document_links`; its `documents`, one entry per kind with the latest version, title, version
  count and author, without the bodies; its `notes`, newest first, at most 10 and 16 KiB of
  bodies a page (a longer first note is cut, `truncated: true`); and its `runs`,
  newest first, three a page, each with its steps (each with the `id` that
  [`transcript_read`](#step-transcripts) takes), their outcomes and their commits (a failure or
  gate note is cut at 1 KiB). `notes_next` and `runs_next` come only when more follow; passed
  back as `cursor`, they answer just `key` and the next page.
- **Sizes and the 48 KiB budget.** Every size above counts the bytes JSON writes, so an escaped
  newline or quote is 2 and another control character 6. A whole answer, a notes or runs page
  included, stays under 48 KiB. Past it the read sheds entries from the end of its lists, in
  order `links`, `document_links`, the steps of the last run that has any, the run's
  `status_requests`, `requirement_drafts`, and `drafts` ([below](#drafts)), the notes after the
  first, `documents`, and marks each list it cut: `links_truncated`, `document_links_truncated`,
  `steps_truncated` on the run, `status_requests_truncated`, `requirement_drafts_truncated`,
  `drafts_truncated`, `documents_truncated` (each `true`, absent when nothing was cut);
  shed notes are left to `notes_next`, which then names the last note kept. Only when nothing else
  is left is the `title` cut, with `title_truncated: true`.
- **A link whose other end is outside the reach** is not opened: it carries `stub`, the same
  one line the prompt shows for such an item, `- <key> - <title> (<state>)`.
- **Authors**: a note or document written by hand reads `{"by": "person"}`; one an agent's step
  wrote reads `{"by": "agent", "phase", "attempt", "agent"}` when that step belongs to one of the
  item's runs, else `{"by": "agent"}`. No person's name is given.
- **Scrubbed, withheld, not refused.** A credential the scrubber knows is masked. A text it
  cannot mask (an old note holding an API key) is replaced by
  `[withheld: it matched credential rule <rule>]`, and the read still answers. Only an answer that
  is wholly such a text is refused, as `refused: the read matched credential rule <rule>`.
- The reads are offered to every session (`transcript_read` only to one with an item) and,
  like the other tools that run nothing, are pre-approved: under the default `ask` they never
  prompt.

#### Documents

`document_read` reads an item's documents and a project's own documents (a workspace's goals, for
example), by the `owner`, `doc_kind` and `version` that `item_read`'s `document_links` print, so a
link is followed by passing those back (`doc_kind` as `kind`).

- **The owner** is an item key, read as `item_read`'s are, or a slug of the reach (`api`,
  `@shop`), which names that project's own documents; omitted, it is the session's item, and a
  session with none answers `invalid arguments: name an owner`. Anything else, an item or project
  outside the reach included, answers
  `out of scope: <owner> is not an item or project of this workspace`.
- **Without `kind`** the answer lists the owner's kinds, `{"owner", "documents": […]}`, one entry
  per kind with its latest version, title (on one line, cut at 100 bytes), version count and
  author, as `item_read`'s `documents`. It is the only listing of a project's own documents. A
  list past 48 KiB loses kinds from the end, with `kinds_truncated: true`. `version`, `section`,
  `cursor` or `outline_from` without `kind` answers `invalid arguments: name a kind`. A kind the
  owner lacks answers `invalid arguments: <owner> has no <kind> document; its kinds: a, b` (or
  `; it has none`).
- **With `kind`** it reads the latest version, or `version`; a version the kind lacks answers
  `invalid arguments: <owner>'s <kind> has versions 1 to <n>`. The answer is the version's
  `outline`, under the version's `title` (on one line, cut at 100 bytes): one entry per ATX
  heading (`#` to `######` followed by a space, a tab or the line end, not inside a fenced code
  block; setext headings are not headings here), with an `id`, its `level`, its `title` and its
  size in `bytes`. Fences follow CommonMark: a fence closes on a run of its character at least as
  long as the opening one with nothing but blanks after it, and three backticks followed by an
  info string that holds a backtick open no fence. An `id` is the heading's slug, GitHub's anchor
  rule: lowercased, letters, digits, `-` and `_` kept, anything else dropped, then each space one
  `-`, never collapsed (`Tasks & Risks` is `tasks--risks`), cut at 64 bytes; a heading with
  nothing left is `section`, and a repeated id gets `-1`, `-2` and so on in document order. Text
  before the first heading, unless blank, is the section `_top`, titled with the document's
  title; the id is reserved, so a heading titled `_top` reads `_top-1`. At most 150 entries are
  listed, fewer when the answer would pass 48 KiB; a cut outline carries
  `outline_truncated: true` and `outline_next`, its last entry's id, and passing that back as
  `outline_from` (with the same `version`) lists the sections after it. An `outline_from` the
  version lacks answers `invalid arguments: <owner>'s <kind> v<n> has no section <id>`, and one
  given with `section` or `cursor` answers
  `invalid arguments: outline_from goes on with an outline, not a section`. A body of at most
  8 KiB comes inline as `body`.
- **`section`** names an outline `id`; a section holds its heading's line and everything up to the
  next heading of the same or a higher level, so its subsections too. An id the version lacks
  answers `invalid arguments: <owner>'s <kind> v<n> has no section <id>`. A page holds at most
  16 KiB of the section, cut at a line end where it can, else after the last character that
  cannot be part of a credential (one outside `A-Z`, `a-z`, `0-9`, `_`, `.` and `-`), so a
  credential is not split between two pages; `next_cursor` comes while the section goes on. A
  line of credential characters only is cut where the page ends, and a page is withheld whole
  (`text` reads `[withheld: it matched credential rule <rule>]`, `known_secret` for one of the
  session's secrets) when a credential or a secret runs across its edge with the page before or
  after it. The cursor names its version, so the pages of one section all come from the version the
  first page read, even after a newer version is written. With `cursor`, pass `owner` and `kind`
  again, but not `section` or `version` (`invalid arguments: a cursor carries its section and
  version`).

#### Requirements

`requirement_query` lists and `requirement_read` reads the requirements of the reach.

- **Keys**: a bare `R-ENT-1` is a requirement of the session's project; a bare `W-ORCH-1` is the
  workspace's, looked up in the session's own project when that is a workspace's scope row, else
  in every workspace of the reach. When two workspaces both hold it the read answers
  `invalid arguments: W-ORCH-1 is in several workspaces; name it as @a:W-ORCH-1 or @b:W-ORCH-1`.
  `slug:KEY` names it in that project or workspace of the reach. A key that is not `R-…` or `W-…`
  answers `invalid arguments: <key> is not a requirement key`; a key no requirement of the reach
  has, and one outside it, both answer
  `out of scope: <key> is not a requirement of this workspace`.
- **`requirement_query`** lists the reach project by project, each by area and then key, a
  refinement right after its parent, 20 a page by default and at most 50. `text` is matched
  literally, ignoring case, in a requirement's key or body (a requirement has no title; its
  rationale is not searched); it needs no Qdrant. Withdrawn requirements are listed, marked by
  their `state`, unless `states` leaves them out. `summary` is the body on one line (line breaks
  and runs of spaces read as one space), cut at 100 bytes with `...`. `text`, `limit` and
  `cursor` are refused and paged as `item_query`'s are.
- **`requirement_read`** answers the requirement's text (`body` and `rationale`, each cut at
  8 KiB as JSON writes it, with `body_truncated` or `rationale_truncated`), the requirement it
  `refines`, those refining it (`refinements`, at most 50, `refinements_truncated: true` when more
  exist) and its live `citations`, at most 80, with `citations_total` counting them all. The answer
  stays under 48 KiB: past it, citations are shed from the end first (`citations_total` still
  counts them all), then refinements (`refinements_truncated: true`). A citation carries its
  `kind` as stored (`addresses`, `amends`, `reserves`, `withdraws` today, and any kind the store
  gains later), the citing item's
  `key`, `title`, `state` and `resolution`, the `stamped_version` it was made at and `suspect`, true
  when the requirement changed since. Anything outside the reach shows no text: a parent or
  refinement there reads as its qualified key and state, a citing item there as its `stub` line.

#### Step transcripts

`transcript_read` reads what was said in one step of the session's own item: `step` is a step `id`
from `item_read`'s runs, a step of this item's runs whichever workspace the run was queued from.
A step of any other item, or an id no step has, answers
`out of scope: step <id> is not a step of this item`; another item's transcript is never read
through it (`R-PRM-1`). An id that does not parse answers
`invalid arguments: step is not a step id`. A fresh chat has no item and is not offered the tool.

- **Four kinds only**: `prompt`, `follow_up`, `assistant_text` and `plan` (a plan reads as one
  `[<status>] <content>` line per entry). Thoughts, tool calls and their results, edit proposals,
  permission requests, usage and errors are left out: they are the bulky part and where secrets
  turn up, and they are not what knowledge search indexes either.
- **`role`** says who wrote each event: `htui` (the prompt htui sent), `user` or `agent`.
- **Newest last.** A page walks back from the newest event and takes at most 20 events and 24 KiB
  of text, each event cut at 8 KiB (`truncated: true`), both counted as JSON writes the text, so a
  page stays under 48 KiB; it is returned oldest first.
  `next_cursor`, `before:<seq>`, comes while older events remain; any other cursor answers
  `invalid arguments: unknown cursor`.

## Drafts

An agent never creates an item. `item_create` proposes one as a **draft**, and a person accepts or
rejects it in the TUI. A draft is not an item: it has no key, and people and documents name it by
its reference, `draft:<n>` (`draft:7`), a number that is never reused. A document or note may cite
`draft:7` as written; htui never rewrites that text once the draft is accepted, so the reference
keeps pointing at the draft, and the draft at its item.

- **Who reads a draft.** Only the run that proposed it, through `item_read` on the session's own
  item, and people: the waiting-on-you list, `htui waiting` and the TUI's form. Another run's
  session never sees a pending draft. No other read, prompt section, index, queue row or
  scheduler sees it either: `item_query`, the other reads, `search_concepts`, the prompt's
  upstream summaries and the ready queue read items, and a pending draft is none.
- **Limits.** A run may propose at most 20 drafts, of every status: the 21st answers
  `refused: this run has proposed 20 drafts, the most a run may`. A title over 256 bytes answers
  `refused: title is <n> bytes, the limit is 256`, a body over 16 KiB
  `refused: body is <n> bytes, the limit is 16384`. Title and body are scrubbed first, and a
  credential the scrubber cannot mask refuses the call
  (`refused: the text matched credential rule <rule>; nothing was written`), so a stored draft
  is always clean. A target outside the workspace answers
  `out of scope: project <slug> is not in this workspace`, a kind the project lacks
  `invalid arguments: <slug> has no kind <kind>; its kinds: FEAT (feature), FIX (fix)`.
- **`item_read` shows the run's drafts.** On the session's own item, the answer carries
  `drafts`, the drafts this run proposed in number order: each `{"draft": "draft:7", "project",
  "kind"?, "title", "status", "item"?, "reason"?, "author": {"by": "agent", "phase"?,
  "attempt"?, "agent"?}}`, with `item` (the minted item's key) once accepted and `reason` (at
  most 1 KiB) once rejected with one; past the 48 KiB budget drafts go from the end, marked
  `drafts_truncated: true`. An item
  minted from a draft carries `from_draft`, `{"draft": "draft:7", "proposed_by_step"?,
  "accepted_at"}`, for every reader: the "accepted draft" mark on its author. Neither field
  rides on a `notes:` or `runs:` page.
- **Accepting.** A draft waits on the waiting-on-you list as a `draft` row on the proposing item
  and step. `Enter` on it opens the new-item form in the Backlog, prefilled in the draft's target
  project with its kind, title and body; priority, tags, paths and graph are the person's to set.
  `Ctrl+S` accepts it as the form holds it: the item is minted, the draft marked accepted, and
  the new item gets an `origin` link to the proposing item, all in one write. `Ctrl+R`
  (`backlog.item.reject_draft`) rejects it; `Esc` leaves it pending. A draft accepted or rejected
  elsewhere meanwhile refuses the accept or the reject: the form closes with a notice and the
  waiting list is read again.

### Requirement drafts

An agent never edits a requirement either (`R-AGT-8`). `requirement_propose` proposes a change as a
**requirement draft**, which a person accepts or rejects. It numbers in the item drafts' space, so
`draft:9` names exactly one draft of either kind, and it is none of the requirements: no
`requirement_read`, `requirement_query`, coverage, prompt section, index or status move sees it
until a person accepts it. Four kinds:

- **`new`** writes a requirement under a scope: `scope` (a project of the workspace, `@shop` for the
  workspace's own; the run's project when omitted), `area` (an area code of that scope; omitted when
  `refines` names a requirement of the same scope, it takes that one's area), `body`, and
  optionally `rationale`, `priority` (`must` when omitted) and `refines`, the requirement it
  refines: nested under a requirement of its own scope, or, in a project, under the workspace's.
- **`amend`** changes the `body`, `rationale` or `priority` of `key`, any of the three; it names the
  `version` the agent read.
- **`withdraw`** retires `key` at `version`.
- **`split`** refines the workspace requirement `key` with one to eight `parts`, new requirements in
  projects of the workspace (never its scope row), each with its `project`, `area` and `body`.

A field the kind does not take is refused (`invalid arguments: withdraw does not take body`), and
`why` is required for every kind: the person deciding reads it first.

- **Order of refusals.** One sentence each, the first that applies: the arguments (`invalid
  arguments: kind is new, amend, withdraw or split, not <kind>`, `… <kind> needs key and version`,
  `… amend needs a body, a rationale or a priority to change`, `… split needs 1 to 8 parts, not
  <n>`, `… priority is must or later, not <text>`), then a blank text (`invalid arguments: why is
  empty`, `… parts[1].body is empty`), then the caps (`refused: body is <n> bytes, the limit is
  16384`; `why` 2048), then the reach (`out of scope: project <slug> is not in this workspace`, a key
  as `requirement_read` refuses it), then the area (`invalid arguments: <slug> has no area <code>;
  its areas: DRV`, or `; it has no areas yet`), then the refinement rules (a split of a project
  requirement: `invalid arguments: split refines a workspace requirement; R-API-1 is a project's`; a
  split part in the scope row; a refinement outside its reach, `refused: <key> cannot be refined
  here: …`; a nested `new` in another area than its parent's), then a withdrawn requirement
  (`refused: requirement W-PLT-1 is withdrawn`), then a stale version (`refused: W-PLT-1 is at
  version 3, not 2: read it again`), then the store's own: a run may propose at most 20
  requirement drafts, of every status and apart from the item drafts, and the 21st answers
  `refused: this run has proposed 20 requirement drafts, the most a run may`; a session whose lease
  is lost answers `fenced: lease lost`. Every text is scrubbed first, as an item draft's is.
- **`item_read` shows the run's requirement drafts.** On the session's own item, the answer carries
  `requirement_drafts`, the drafts this run proposed in number order: each `{"draft": "draft:9",
  "kind", "scope", "key"?, "version"?, "status", "keys"?, "version_written"?, "reason"?, "author"}`.
  `key` and `version` name what an `amend`, `withdraw` or `split` was about; `keys` are the
  requirements an accepted `new` or `split` minted, `version_written` the version an accepted
  `amend` or `withdraw` wrote, `reason` a rejection's. The `why` and the texts are the agent's own
  and are not repeated. Past the 48 KiB budget requirement drafts go from the end, before `drafts`
  do, marked `requirement_drafts_truncated: true`. No other run's session sees them, and no
  `notes:` or `runs:` page carries them.
- **Accepting.** A requirement draft waits on the waiting-on-you list as a `draft` row on the
  proposing item and step (`htui waiting --json` marks it `draft_of: "requirement"`), and as a row
  in the Workspaces tab's requirements sub-tab. `Enter` on either opens the review: for a `new` or
  a `split`, the new-requirement modal at its review step; for an `amend` or a `withdraw`, the
  amend or withdraw form. The operation, target, parent, area and version are the draft's and
  fixed; the text is editable. In a `split`, `↑↓` and `Space` keep or drop each part, and `Ctrl+S`
  or `Enter` accepts the kept ones, minting them in one write. Dropping every part rejects the
  draft. The reject key (`backlog.item.reject_draft`, `Ctrl+R` by default) rejects it, and `Esc`
  leaves it pending. Accepting and rejecting need the requirement's maintainer, as editing the
  requirement does.

## The output instruction in the prompt

When a session is offered `document_write`, its prompt ends with one more protected section,
`<section name="output">`, holding exactly:

```
Write your `<kind>` document by calling the `document_write` tool of the `htui` MCP server; text left only in your reply is not recorded.
```

with the phase's output kind in place of `<kind>`. The engine adds it to phase prompts when it has
a tool host and the phase names an output kind, and to every judge prompt when it has a tool host.
A promoted step's handoff prompt keeps it. The section is protected: no token budget trims it,
and it is part of the prompt digest. A session that is not offered `document_write` gets no such
section. The Backlog prompt preview does not show it.

There is **no fallback**: a session that writes no document leaves no document, whatever its reply
says, and the step fails `missing_output` as before.

## `command_run` and the command queue

`command_run` runs a build, test or run command through a queue shared by every htui process on
the box, so several agents do not run heavy builds at once. The command runs on the box of the htui
process that hosts the session, as your user, with that process's environment.

### When `command_run` is offered

A phase's `command_queue` setting decides (shown in Settings › Kinds). The same setting offers
`command_output_read`, `command_start`, `command_wait` and `command_cancel` with it:

| `command_queue` | `command_run` offered |
|---|---|
| `off` | never |
| `always` | always |
| `fan_out_only` | when the phase fans out to more than one agent, or the item carries the tag `heavy_build` |

Every seeded phase is `fan_out_only`, so a single-agent step gets the queue only on an item tagged
`heavy_build` (the `tags` field of the item's form in Backlog). That field is the item's required
box tags (`R-ORCH-10`), so the tag is also a requirement: the item runs only on a box whose tags
include `heavy_build`. No probe sets it, so declare it on each box meant to take such items
(**Settings › Boxes**, `t`); on any other box a run is refused and the item is blocked with the
note `missing tags: heavy_build`, and auto mode does not pick the item there. A phase whose
`command_queue` is `always` gives a single-agent step the queue without tying the item to a box;
Settings › Kinds shows that setting but does not edit it (it is the `step_graph_phase` row's
`command_queue` column). A persona with `command-run: false`, or one that denies the `execute`
kind, takes it away (see
[`docs/personas.md`](personas.md#narrow-only-what-a-persona-can-and-cannot-change)), and an
engine that does not host htui's tools offers it to no step, nor refuses the heavy commands
below. The prompt's `command_queue` section follows the same rules, so the prompt never names a
tool the session lacks. Judge calls and chats never get it. Before MOD-11 a `fan_out_only` phase
rendered that section on every step; a single-agent step without `heavy_build` no longer does, so
its prompt digest differs from the same step's before the upgrade.

### Limits

Each `(box, class)` pair runs at most its limit of commands at once. The limit is the app setting
`command_limits`, seeded `{"build":1,"test":4,"verify":1}`, overlaid key by key with the box's own
`command_limits` object in the box row's `settings`. A class missing from both (`run`, with the
seed) is 1, and so is 0. An entry that is not a whole number is skipped (a box's `command_limits`
that does not parse is also warned about in the log). The limits are read again on every call.
No screen edits them yet: set them in Postgres, for example:

```sql
UPDATE app_setting SET value = '{"build":2,"test":4,"run":2,"verify":1}' WHERE key = 'command_limits';
```

The class `verify` belongs to the orchestrator's own verification: `command_run` refuses it
(`refused: verify is the orchestrator's`), and any class other than `build`, `test` or `run`.

### What a call does

1. **Checks.** `repo`, when given, names one of the session's other directories (a promoted
   step's extra worktrees, for example) by its last path component, and the command runs there
   instead of in the session's working directory. A name that is none of them is refused as
   ``refused: repo `x` is not one of: a, b``, and one that two directories share as
   ``refused: repo `x` names more than one directory``. Those directories are the step's other
   trees, one per live repo of its scope (an archived repo has none): a git repo's worktree, copy
   or checkout, and a plain folder's copy (`worktree` and `copy` phases) or the folder itself
   (`local`). A session with no other directory (one repo, or a project with none) answers
   ``refused: repo `x` is not one of: (none)``. `cwd`, when given, must be a relative path with no
   `..` that names an existing directory under that directory (or under the session's
   working directory); the default is that directory itself. The
   command may not be empty. `timeout_secs` must be 1 to 1800. A session runs one `command_run`
   at a time: a call while its previous one is still queued or running is refused at once with
   `refused: a command_run is already queued or running in this session`, and queues nothing.
2. **Queues.** A `queued` row is written to `command_run`, with the command line scrubbed (the
   shell still runs what the agent wrote).
3. **Waits for admission.** Every second the call asks for a slot. Rows of one `(box, class)` are
   admitted oldest first, while fewer than the limit are running.
4. **Runs.** `sh -c <command>` (`cmd /C` on Windows) in that directory, with stdin closed and stdout
   and stderr merged. When the timeout elapses, the command and everything it started are killed
   (the whole process group; a job object on Windows). When the shell exits, output still in
   flight is read for up to 2 more seconds, then whatever the command left running in the
   background is killed the same way, so `server & echo started` neither holds the call nor
   outlives it (a process that left the group, for example with `setsid`, is not reached).
5. **Answers.** The last 64 KiB of output is kept, scrubbed and stored on the row, then returned.
   The merged output is also kept, up to 2 MiB, as the row's [log](#command-logs-command_output_read).
   When more was printed, `truncated` is `true` and the tail opens with the line
   `[… earlier output truncated]`. A timed-out command's output opens with the line
   `[killed: the <n> s timeout elapsed]`, before that one. Output that cannot be masked is
   replaced by `[output withheld: it matched credential rule <rule>]`.

`status` is `done` when the command exited (check `exit_code`: a failing build is still `done`),
and `failed` when it timed out, was killed by a signal, could not start, or was reaped (see
below); `exit_code` is then `null`. `cancelled` means the queue cancelled the row while the
command ran.

### Liveness, crashes and cancellation

- A running command's claim is renewed every 10 seconds. A `running` row whose renewal is older
  than 30 seconds belongs to a host that died: the next claim of the same `(box, class)` marks it
  `failed` and appends `reaped: its host stopped heartbeating (MOD-11 OQ-3)` to its output, so its
  slot is free again. A `queued` row whose caller stopped asking for 30 seconds is `cancelled` the
  same way. A crashed TUI or worker therefore holds a slot only until a command of the same class
  asks for it more than 30 seconds later.
- If the host's own command is reaped or cancelled while it runs, it is killed, and the call
  answers the row's status with what the command printed so far.
- If the agent cancels the call, or the agent exits (its connection closes) while the call is
  queued or running, the row is `cancelled` and the command is killed.
- If the session ends while the call is queued or running (the step settles or is cancelled, the
  chat ends, htui quits), the call answers `session ended` at once, even on a connection still
  open, the row is `cancelled` and the command is killed.
- If the session's run is taken over by another process while the call is queued or running, the
  call notices within about 10 seconds, the row is `cancelled` and the command is killed (see
  [Scope](#scope-what-a-session-can-touch)).
- An agent that asked for progress (`_meta.progressToken`) gets an MCP progress notification every
  second while the call waits, and every 10 seconds while the command runs.

**Long calls and the agent's own timeout.** A command may run for 30 minutes. Some MCP clients
give up on a tool call earlier; the progress notifications help those that wait as long as
progress arrives. For a command that runs long, use
[`command_start`](#started-commands-command_start-command_wait-command_cancel) instead: it answers
at once, and each `command_wait` lasts at most 5 minutes.

## Command logs: `command_output_read`

Every command row, blocking or started, keeps a log of its merged output (stdout and stderr in the
order they arrived), apart from the 64 KiB tail on the row itself:

- **Size.** The log keeps the last 2 MiB. A cut log opens with the line
  `[… earlier output truncated] (lines 1-N)`, standing for the N lines it dropped, and starts on
  a whole line; `log_truncated` says so. A single line longer than 2 MiB is dropped whole, never
  kept from its middle.
- **Scrubbed, fail closed.** The log is scrubbed as one text before it is stored. A log that cannot
  be masked is stored as `[log withheld: it matched credential rule <rule>]`, and every slice a
  read answers is scrubbed again the same way. A NUL byte is stored as U+FFFD.
- **Written before the row ends**, so a log can be read as soon as a row is `done`, `failed` or
  `cancelled`. A row reaped after its host crashed has no log (its row output says why); reading
  it answers `not found: command log`.
- **Scope.** A session reads the rows of its own run, of any of its steps: a later step can read an
  earlier step's build log. Without `command_run_id`, the read is the run's latest row.

A read answers one slice, at most `max_bytes`: the last `tail_lines` lines (the default, 200), the
lines `from_line` to `to_line` (both included), or the lines matching `pattern` (a Rust regular
expression, matched per line) numbered `N:`, with `context` lines around each numbered `N-` and
groups separated by `--`. `capped` is `true` when `max_bytes` cut the slice.

**Line numbers** are those of the command's output, counted from the first line it printed, in
`from_line`/`to_line`, `first_line`/`last_line`, `total_lines` and every `N:`. A cut log keeps
them: its truncation line takes the number N of the last line it stands for, and the first line
kept is N+1. A line keeps its number while the live log slides past 2 MiB and once the log is
stored. A log that cannot be masked is the one withheld line, numbered 1.

A command this session started with `command_start` and that still runs is read from its live
log: complete lines only (a line still being written is held back), scrubbed as one text before
`pattern` sees it. A command that ended while the read looked is read from the store.

## Started commands: `command_start`, `command_wait`, `command_cancel`

`command_start` runs a command through the same queue as `command_run`, with the same arguments,
checks, class limits, lease checks, scrubbing and log, but answers `{"command_run_id", "status":
"queued"}` at once. The command runs in the background of the htui process that hosts the session.

- **At most 4 at once.** A session may have 4 started commands queued or running; a fifth is
  refused as `refused: 4 commands are already queued or running in this session`. This limit is
  separate from `command_run`'s one call at a time, and both share the box's class
  [limits](#limits) with every other command.
- **`command_wait`** answers when the command has ended, when a line after `after_line` matches
  `pattern` (a Rust regular expression, per line), or when `deadline` passes, whichever is first.
  The deadline is an RFC 3339 time (`2026-11-13T10:00:00Z`); one more than 300 seconds away is
  read as 300 seconds, and one already passed answers at once. The answer:
  - `status` (`queued`, `running`, `done`, `failed` or `cancelled`) and `exit_code`;
  - `matched`, with the matched line's number `line_no` and its text `line` (at most 4 KiB);
  - `tail`: the last 20 lines (at most 4 KiB);
  - `next_line`: pass it as `after_line` to look for the next match; it is the matched line, or
    the last line read;
  - `total_lines` and `deadline_reached`.

  Lines are numbered as the command printed them, counted from its first line, also once the log
  passed 2 MiB (see [line numbers](#command-logs-command_output_read)). While a command runs,
  only complete lines count. The whole log is scrubbed as one text before its `tail`, its `line`
  or `pattern` sees it: a masked secret never matches nor shows in part, and a log that cannot be
  masked matches nothing and its tail is withheld. Any command row of the session's run
  can be waited on; a row another session runs is read from the store about once a second.
  An agent that asked for progress gets a notification every 5 seconds while it waits.
- **`command_cancel`** stops a command this session started: a queued row is `cancelled` and
  never runs, a running one has its process group killed. It answers the row's settled status; a
  command that had already ended answers how it ended, read from the store once the session has
  ended more than 64 started commands since. Any other row, of another session or
  another run, answers `not found: command_run <id>`.
- **Ends.** A cancelled row's output opens with `[stopped: cancelled by command_cancel]`; one the
  end of the session stopped (the step settles or is cancelled, the chat ends, htui quits) with
  `[stopped: the session ended]`; one whose run another process took over with
  `[stopped: fenced: lease lost]`, within about 10 seconds. What the command printed follows.
  A row cancelled before it ran keeps no output, and its log is that one line.

## Heavy commands outside the queue (R-MCP-4)

While a step has `command_run`, htui refuses the heavy commands an agent might run in its own shell
instead, so it routes them through the queue. A command is refused when it **starts with** one of
these, as a whole word (the command ends there or a space follows, so `make` refuses `make` and
`make -j8` but not `makepkg`, and `cargo build` does not refuse `cargo build-sbf`):

`cargo build`, `cargo test`, `cargo nextest`, `cargo clippy`, `cmake --build`, `ctest`, `make`,
`ninja`, `msbuild`, `dotnet build`, `dotnet test`, `npm test`, `pnpm test`, `go build`, `go test`.

- **ACP agents:** the step's permission policy opens with one `reject_once` rule per prefix, ahead
  of the persona's and the agent's own rules. The agent reads the reason
  ``run `<prefix>` through htui's `command_run` tool (R-MCP-4)``.
- **`claude-cli`:** `Bash(<prefix>:*)` per prefix is added to `--disallowedTools`.

This is a nudge, not a fence. On ACP a rule compares the start of the command string only, so
`cd app && cargo build`, `env cargo build` or a script that runs `make` are not refused, and only
a command the agent asks permission for can be refused at all. On
`claude-cli` the CLI matches `Bash(<prefix>:*)` by its own rules, and a script that runs `make`
still passes. The list is fixed in this build; it is not a setting.

## Permission prompts for `claude-cli`

Claude Code without ACP has no permission channel of its own. When htui hosts the tools, it starts
`claude-cli` with `--permission-prompt-tool mcp__htui__permission_prompt`. An isolated session
reads no settings file, so the CLI's permission mode is the one htui passes from the row
([below](#isolation-from-your-claude-code-setup)). The seeded `claude-cli` runs in `acceptEdits`:
file edits inside the session's directories proceed after the CLI's own safety checks, and shell
commands ask. Every tool call that mode does not settle is sent to htui as an
ordinary permission request:

- **In an engine step**, the step's policy answers it first (the agent's rules and the persona's,
  as for ACP); otherwise the step parks and the **Runs** pane asks you, in the TUI or for a worker
  (see [`docs/htui-worker.md`](htui-worker.md#permission-requests-on-worker-steps)).
- **In a chat**, the chat asks you with the usual `1` … `9`, and no banner says the agent cannot
  ask.

**htui's own tools are pre-approved.** On both transports, in a step and in a chat, the session's
policy answers `allow_once` for every htui tool the session is offered except `command_run`,
`command_start`, `command_cancel`, `item_enqueue` and `coordinator_relay` (and `permission_prompt`, the channel itself), so
`document_write`, `note_add`, `command_wait` or `command_output_read` never waits for you.
These rules come after the R-MCP-4 refusals, the persona's rules and the agent's own, just ahead of
the remembered choices and the default, so they only replace the default `ask`: a persona that
rejects the kind htui's tools carry (`other`), or a rule of yours that names one of them, still
wins. A policy whose default is not `ask` gets none of them: under a persona's or an agent's
`deny` default htui's tools stay rejected, and under `allow` the default already allows them.
`command_run` and `command_start` run any command, and `command_cancel` stops one, so under the
default `ask` they still ask, as do `item_enqueue`, which starts a run, and `coordinator_relay`, which opens a turn in another project; `command_wait` and `command_output_read` run nothing.

The options are **Allow** and **Reject**. An allow lets the call run with its input unchanged; a
reject answers the CLI `denied in htui`. A cancel answers every pending prompt
`the session was cancelled`. A session that ends answers a prompt still pending with the error
`session ended`, as any call in flight (the CLI is being stopped then). A denied
call is recorded once, by its answer.

**Gated phases.** A phase with a gate other than `never` needs an agent that can be asked inline.
Before MOD-11 every `claude-cli` candidate was skipped there (`missing_capability:
inline_approval`). An engine with a tool host now admits it, because the prompt tool asks inline.
If such a session nevertheless starts without the prompt tool, the step fails at once with
`agent spawn failed: missing_capability: inline_approval — a gated CLI step needs htui's
permission_prompt tool` (unlike the selection-time skip above, it carries the spawn prefix).

## Isolation from your Claude Code setup

By default, a Claude Code session that htui starts does not load your own Claude Code extensions,
so that no mod, settings hook or settings-file permission rule answers a tool call before htui is
asked. One that did would settle the call before htui's
[permission prompt](#permission-prompts-for-claude-cli) or the ACP permission request, and the
call would then never reach htui's policy or its record.

**Off by default:**

- your mods, from user-scope plugins and from plugins in a project's `.claude/skills/` directory;
- hooks from your `settings.json` files (user, project and local);
- skills and slash commands, yours and the project's. htui puts a step's bound skills into the
  prompt itself, so a session never needs them;
- your settings files themselves (user, project and local `settings.json`): their `permissions`
  rules and `defaultMode`, and with them `env`, `model`, `apiKeyHelper`, `enabledPlugins`,
  `enabledMcpjsonServers` and `additionalDirectories`. The `claude` adapter still reads
  `defaultMode` itself (see the permission mode, below);
- the plugins enabled in your settings files (`enabledPlugins`), and with them their agents and
  MCP servers: a `claude-cli` session listed only Claude Code's built-in plugins. A plugin loaded
  another way (`--plugin-dir`, `CLAUDE_CODE_PLUGIN_DIRS`) was not tested;
- the MCP servers in the project's `.mcp.json`, which need an `enabledMcpjsonServers` approval
  from a settings file.

The plugin and `.mcp.json` findings were observed on `claude-cli`. An ACP session gets the same
`settingSources: []`, but they were not checked there. Whether the claude.ai connector MCP servers
(`claude.ai …`) stay is not settled: one isolated run listed none, another listed them as
`pending`.

**Still on:**

- the MCP servers you added to `~/.claude.json` yourself, and the prompts they offer as commands:
  htui does nothing to stop them, but whether they still load with no settings file read has not
  been verified;
- the repository's `CLAUDE.md`, or its `AGENTS.md` when it has no `CLAUDE.md` (Claude Code
  2.1.277 or later; observed under these levers on 2.1.310);
- managed (policy) settings, which htui cannot turn off;
- Claude Code's built-in mods, which it loads whatever the settings say;
- htui's own `htui` server and its `permission_prompt` tool.

**How it is done:**

| Agent | What htui sends |
|---|---|
| `claude-cli` | `--settings '{"disableAllHooks":true}' --disable-slash-commands --setting-sources ""`, after the tool narrowing and before the row's `extra_args` |
| `claude` (ACP) | `_meta.claudeCode.options` on `session/new`, `session/resume` and `session/load`: `settings: {disableAllHooks: true}`, `extraArgs: {"disable-slash-commands": ""}` and `settingSources: []`, and `session/set_mode` when the row pins a mode (below) |

The `claude` adapter's own hooks keep working: `disableAllHooks` stops hooks from settings files
and plugins, not the ones the adapter registers in code. Over ACP, `--disable-slash-commands` also
empties the list of built-in commands the adapter reports. htui sends no slash command, so nothing
is lost. Every ACP agent receives the same `_meta`; an agent that does not know the `claudeCode`
key ignores it, as ACP requires. On an isolated ACP session, the `_meta` `settings` block replaces
the settings the adapter would derive from a `CLAUDE_MODEL_CONFIG` set in the row's launch `env`.

**The permission mode.** htui states the mode rather than leave it to a settings file's
`defaultMode`:

- **`claude-cli`:** a row's `settings.cli.permission_mode` passes as written, `acceptEdits`
  included. An isolated row that names none gets `--permission-mode default`; left to itself, the
  CLI was seen to pick `auto`. A row that has opted back in and names none passes no mode, so its
  settings files' `defaultMode` applies. A session with no tools passes no mode at all.
- **`claude` (ACP):** `settings.acp.permission_mode` (seeded `default` on `claude`, absent on
  `agy`) is pinned after `session/new`, `session/resume` and `session/load`: htui sends
  `session/set_mode` unless the agent already reports that mode as current. The pin is the row's
  own setting, not an isolation lever, so it applies whether or not the row has opted back in
  (`mods (y/n)` at `y`). No value sends nothing.

**An ACP row with no pinned mode.** The `claude` adapter reads your settings files' `defaultMode`
itself, and `settingSources: []` does not reach that read. So an isolated ACP row with no
`acp.permission_mode` starts in whatever `defaultMode` your settings files name, possibly `auto`,
and a call that mode settles never reaches htui. htui logs a warning when an isolated ACP session
starts with no pinned mode while the agent reports session modes; an agent that reports none
(`agy`) cannot be pinned and gets no warning. The seeded `claude` row pins `default`. A row you create in
**Settings › Agents** carries the pin only when it copies the settings of a row that has it;
otherwise add `"permission_mode": "default"` under `acp` in its `settings` by hand.

An ACP agent that reports no session modes, or none with that id, is refused before the session
starts, and the error names the mode:

```
cannot pin `settings.acp.permission_mode` `default`: the agent reports no session modes
cannot pin `settings.acp.permission_mode` `default`: the agent offers no such mode (it offers [...])
```

On an existing install, migration `0018` adds `permission_mode: "default"` to the seeded `claude`
row, whether or not it has opted back in. A `claude` row whose `acp.permission_mode` is already
set is left alone. The `claude-cli` row is not touched: it keeps `acceptEdits`.

**Upgrade every box together.** An older `htui` or `htui worker` still running when `0018` is
applied keeps reading your settings files (it sends no `--setting-sources ""` or
`settingSources: []`) and pins no mode. An older one started afterwards refuses the database
("schema is newer than this htui"). Stop every TUI and worker on the database, upgrade them all,
then migrate from a TUI (see
[`docs/htui-worker.md`](htui-worker.md#upgrading-migrate-from-a-tui-first)).

**Letting your extensions back in.** In **Settings › Agents**, edit the agent (`e`) and set
`mods (y/n)` to `y`. That row's sessions then start as they did before: no `--settings`,
`--disable-slash-commands` or `--setting-sources`, and no `_meta.claudeCode`. That also brings back
your settings files' permission rules and `defaultMode`, so a call they settle never reaches htui;
the row's own permission mode still applies. It applies to sessions started after the save. The
field is stored as `settings.user_extensions`; `n`, or no value, means isolated.

**Bringing back one setting.** To stay isolated on `claude-cli` but keep something your settings
files set, such as `env` or `apiKeyHelper`, put an inline `--settings` in the row's
`settings.cli.extra_args` that sets `"disableAllHooks": true` and the keys you need. htui allows
that (see below). Leave out any `permissions` keys (`allow`, `defaultMode`, …): settings passed by
flag are always applied, so those would settle calls before htui is asked.

**`HTUI_SESSION=1`.** Every agent session htui starts has `HTUI_SESSION=1` in its environment,
whichever way the field is set, on both transports (the ACP adapter passes it on to the Claude
Code it runs). A mod or hook you let back in can check it and stand down under htui. htui's
agent checks and logins do not set it.

**Your own `--settings` on `claude-cli`.** Claude Code keeps only the last `--settings` it is
given, and does not merge them. A row's `settings.cli.extra_args` come after htui's flags, so a
`--settings` there would replace htui's and undo the isolation. An isolated session therefore
refuses to start when `extra_args` carry `--settings` (as two arguments or as `--settings=…`),
unless the value is inline JSON that itself sets `"disableAllHooks": true`. A file path is
refused, because htui does not read your file. The error names the flag but never its value:

```
an isolated session refuses this row's `--settings` extra argument: a later `--settings`
replaces htui's own, so it must set `"disableAllHooks": true` itself, or set `mods (y/n)` to `y`
in Settings > Agents
```

Nothing is started. Fix it by adding `"disableAllHooks":true` to that JSON, or by setting
`mods (y/n)` to `y`. A row that has opted back in is not checked. A `--settings` in the row's
launch `args` comes before htui's flags, so htui's replaces it.

**Your own `--setting-sources` on `claude-cli`.** Claude Code keeps only the last
`--setting-sources` too, so one in `extra_args` would replace htui's `--setting-sources ""` and
read your settings files again. An isolated session therefore refuses to start when `extra_args`
carry `--setting-sources`, as two arguments or as `--setting-sources=…`, whatever the value, `""`
included, or with no value at all. The error names the flag but never its value:

```
an isolated session refuses this row's `--setting-sources` extra argument: a later
`--setting-sources` replaces htui's own and would let your settings files' permission rules
answer before htui, so remove it, or set `mods (y/n)` to `y` in Settings > Agents
```

Nothing is started. Remove the flag, or set `mods (y/n)` to `y`. A row that has opted back in is
not checked. A `--setting-sources` in the row's launch `args` comes before htui's flags, so htui's
wins.

## Personas can hide htui's tools

A persona's `disallowed-tools` reaches `claude-cli`'s `--disallowedTools` unchanged. An entry that
covers htui's tools, such as `mcp__*` or `mcp__htui__*`, hides them from the agent, including
`document_write`. htui honours this as the persona's deliberate choice and does not refuse such a
persona; a step bound to it that must write a document then fails `missing_output`. To keep the
tools, name only the MCP tools you mean to remove. ACP agents do not enforce tool names, so there
the entry has no effect. See [`docs/personas.md`](personas.md#htuis-own-mcp-tools).

## The socket

Nothing listens on the network: there is no TCP port. Each htui process that hosts tools opens one
local listener, at its first session, and the token gates every connection.

- **Linux and macOS:** a Unix socket named `s` inside a new directory
  `htui-mcp-<pid>-<8 hex>`, created with mode `0700` (htui refuses to use it if it is not
  private). The directory is under `$XDG_RUNTIME_DIR` when that is set to an existing absolute
  directory, otherwise under the temporary directory (`$TMPDIR`, else `/tmp`). A worker run as a
  systemd system service has no `XDG_RUNTIME_DIR`, so its directory is in `/tmp`.
- **Windows:** a named pipe `\\.\pipe\htui-mcp-<32 hex>`, created with Windows' default security for
  your account and refusing remote clients. This path is compiled but not yet exercised on Windows
  (MOD-16).
- **In a run's container** (a [docker target](htui-docker.md), Linux only): the agent runs inside
  the run's container, `htui-run-<run id>`, which mounts three things from this box. The socket file
  itself, not its directory, is bound at `/opt/htui/mcp.sock`, so the container sees no other
  session's files; the run's own directory on this box (mode `0700`, where a `claude-cli` session's
  MCP config is written) is bound read-only at `/opt/htui/run`; and this box's `htui` is bound
  read-only at `/opt/htui/bin/htui`. The agent there starts `/opt/htui/bin/htui mcp` with
  `HTUI_MCP_ADDR` set to `/opt/htui/mcp.sock`; the token gates it as on this box. The container is
  labelled `htui.relay` with the socket it mounts: when htui restarts and its socket moves, the
  next session there removes that container (its volume keeps the clone) and makes it again with
  the new one.

The socket and its directory are removed when the htui process exits normally, and a `claude-cli`
session's `htui-cli-*` directory when the session ends. A crash (`kill -9`, a power cut) leaves them
behind; nothing sweeps them. A token left in an `htui-cli-*` directory is dead once its htui process
has exited. Both are safe to delete once no htui process with that pid runs:

```
ls -d "${XDG_RUNTIME_DIR:-${TMPDIR:-/tmp}}"/htui-mcp-* "${XDG_RUNTIME_DIR:-${TMPDIR:-/tmp}}"/htui-cli-*
```

A connection must send its token within 5 seconds, or it is closed.

## `htui mcp`: the relay

```
htui mcp
```

It is started by the agent htui launched, never by hand. It reads `HTUI_MCP_ADDR` and
`HTUI_MCP_TOKEN`, writes only MCP to standard output, logs nothing, and exits when the agent closes
its standard input or the host ends the connection. A failure is one line on standard error,
`htui: <sentence>`, and is never sent as an error report.

| Code | Meaning |
|---|---|
| `0` | The agent closed stdin, or the host ended the connection. |
| `1` | The host could not be reached (`cannot reach the htui host at <address>: …`), or the stream broke (`relay i/o: …`). |
| `2` | A variable is unset or empty (`HTUI_MCP_ADDR is not set: …never by hand`), the address is not UTF-8, or the token is not 64 lowercase hex characters. The sentence never prints the token. |
| `3` | The host refused the handshake: `the htui host refused this relay: <reason>`, the reason being `no live htui session has this token (it ended, or it never existed)`, a version mismatch, or `malformed handshake`. |

## Troubleshooting

**The agent has no `htui` tools, and a step fails `missing_output`.** The agent could not start or
keep the server. Look at the agent's own MCP log or status (Claude Code reports each server as
`connected` or `failed`) for the relay's line on standard error and its exit code (see the
[table](#htui-mcp-the-relay)). Also check:

- A **sandboxed agent** that does not share the host's `/proc` (bubblewrap, a container) cannot
  start `/proc/<pid>/exe`, nor reach a socket outside its sandbox. An agent htui runs in a
  [docker target](htui-docker.md)'s container is not this case: it starts `/opt/htui/bin/htui`
  and reaches `/opt/htui/mcp.sock`, both mounted there ([The socket](#the-socket)). An agent that
  sandboxes itself again inside that container needs those two paths let through.
- The TUI logged "htui's MCP tools are not hosted this session" at start.
- A [persona](#personas-can-hide-htuis-tools) hides the tools.

**A step fails with `agent spawn failed: htui's tools cannot be hosted offline: no store to write
to`.** The TUI had
no database connection when the session started. Reconnect, then retry.

**A step on a docker target fails with `agent spawn failed: htui's MCP relay is not mounted in
<target>, so the agent there cannot reach htui's tools: remove the run's container and run the step
again`.** htui's listener was not open when the run's container was made, or when the session
started, so the container mounts no socket. Remove the container only, `docker rm -f
htui-run-<run id>` (its volume keeps the clone), and retry the step: the container is made again
with the relay.

**A step fails with `agent spawn failed: htui's MCP listener could not start: …`.** The socket
directory could not be created or is not private: check that `$XDG_RUNTIME_DIR` (or the temporary
directory) is writable and yours.

**A step fails with `agent spawn failed: cannot write the MCP config: …`.** htui could not create
the private directory or the file that hands `claude-cli` its MCP servers. Check that
`$XDG_RUNTIME_DIR` (or the temporary directory) is writable and yours.

**`session ended`.** The call came after its session ended, or was still running when it ended:
the step settled or was cancelled, the chat ended, or htui quit. A call that arrived after the
end wrote nothing. One still running may or may not have written (a note or document whose write
had already committed stays). A `command_run` that was queued or running was killed and its row
`cancelled`, unless it had already finished, and so was every command started with
`command_start`.

**`fenced: lease lost`.** Another process took the run over while this session was still running
(it had lost its lease, for example after a long database outage). Nothing was written; the run
goes on in the process that holds it. For `command_run` and `command_start`, a command still
running was killed and its row `cancelled`, keeping what it printed ([Scope](#scope-what-a-session-can-touch)).

**`version mismatch: the host is htui <x>, this relay is <y>; restart the agent`** (exit 3). The
binary the agent started is not the build the host runs: htui was upgraded on disk while it was
running, with a release or relay change between the two builds. On Linux the agent always starts
the host's own binary (`/proc/<pid>/exe`), so this happens on other platforms. Restart htui, so
that the host and the binary on disk are the same build.

**`no live htui session has this token` (exit 3).** The agent restarted its MCP server after its
session ended, or someone ran `htui mcp` with an old token.

**`cannot reach the htui host at <address>: …` (exit 1).** The htui process that started the
session has exited or crashed, or its socket directory was deleted while it ran.

**`HTUI_MCP_ADDR is not set` (exit 2).** `htui mcp` was run by hand, or by an agent that does not
pass the server's environment.

**`knowledge search unavailable: <cause>`.** The concepts index cannot answer: the cause says
whether Qdrant is unreachable, refuses this box's API key, or holds an index written by another
embedding model. Check Settings › Qdrant, then build the index (`htui --index-items`); see the
README's [Search](../README.md#search). **`search_concepts` is missing from `tools/list`**: no
Qdrant URL is configured; store one in Settings › Qdrant.

**A long `command_run` call is abandoned by the agent.** Its MCP client timed out before the
command finished: see [Long calls](#liveness-crashes-and-cancellation). The queue cancels the row
and kills the command when the call is cancelled or the session ends. Run it with `command_start`
and `command_wait` instead.

**`command_run` waits for ever.** Another command of the same class on the box holds the slot.
Its row is reaped 30 seconds after its host stops renewing it; a live one ends when it finishes or
times out (at most 30 minutes). Raise the class's [limit](#limits) to run more at once.
