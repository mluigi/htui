# `htui server` (Control Plane)

`htui server` is the stateless HTTP/TLS control plane for headless worker boxes that cannot reach
Postgres directly (for example workers behind NAT or outside a trusted LAN). Postgres remains the
single source of truth (`R-ID-3`); the server process stores no local database state.

This document covers Milestones 1 and 2 (server core, single-use enrolment, revocable box-scoped
credentials, and the versioned WebSocket worker protocol) and Milestone 3 (an enrolled box as a
runnable target; see [Enrolled targets](#enrolled-targets-milestone-3)), and Milestone 4 (an optional
live relay to the TUI; see [Live relay](#live-relay-milestone-4)).

## Running `htui server`

The server reads its Postgres DSN from the OS keyring, `$CREDENTIALS_DIRECTORY/htui-dsn`, or one
line on stdin (`--dsn-stdin`) — never from CLI arguments or environment variables (`R-STO-1`). Like
`htui worker`, it refuses pending or ahead-of-binary Postgres schemas with exit code `2`
(`R-STO-5`).

### Direct TLS (self-hosted certificate + private key)

```bash
htui server run \
  --bind 0.0.0.0:7433 \
  --tls-cert /etc/htui/server.fullchain.pem \
  --tls-key /etc/htui/server.key
```

### Behind a TLS-terminating reverse proxy (Caddy / nginx)

Bind to loopback (or a private interface) and pass `--behind-tls-proxy` when binding outside
loopback:

```bash
htui server run --bind 127.0.0.1:7433 --behind-tls-proxy
```

Plain HTTP without TLS flags is accepted on loopback addresses (`127.0.0.1`, `::1`) only. Binding a
non-loopback address without `--tls-cert` + `--tls-key` or `--behind-tls-proxy` exits immediately
with code `2` before reading the DSN or connecting to Postgres.

Send `SIGINT` or `SIGTERM` for graceful shutdown.

## Enrolment tokens (operator workflow)

Mint a single-use enrolment token (`htui_et_...`, default TTL 60 minutes). Postgres stores only its
SHA-256 hex digest, so the raw token is printed once:

```bash
htui server token create --label "gpu-runner-1" --ttl-minutes 60
```

List or revoke unconsumed tokens:

```bash
htui server token list
htui server token revoke <TOKEN_ID>
```

Pass `--json` for machine-readable output and `--dsn-stdin` if reading the Postgres DSN from stdin.

## Enrolling a worker box

Run `htui worker enroll` on the headless worker machine, piping the single-use token over stdin
(never argv):

```bash
printf '%s\n' "$ENROL_TOKEN" | htui worker enroll \
  --server https://htui-ctl.example.com:7433 \
  --token-stdin \
  --target-name gpu-runner-1 \
  --key-file /var/lib/htui/worker.key
```

Optional flags:

- `--key-file <PATH>` writes the revocable bearer key (`htui_wk_...`) atomically with `0600`
  permissions on Unix. Omit `--key-file` to store the key in the OS keyring (`service = "htui"`,
  `user = "worker-key"`). Linux systemd units may alternatively inject
  `LoadCredentialEncrypted=htui-worker-key:...` via `$CREDENTIALS_DIRECTORY`.
- `--ca-cert <PATH>` supplies a custom CA PEM file for `https://` validation (e.g. private PKI or
  reverse-proxy internal CA). Plain `http://` URLs are accepted for loopback hosts only.
- `--config-path <PATH>` overrides the location of the non-secret `enrolled.toml` metadata file
  (defaults to `<config_root>/enrolled.toml`).

## Managing & revoking enrolled workers

List enrolled boxes and their credential status:

```bash
htui server worker list
```

Revoke by either `worker_credential.id` or `box.id` (revoking all active credentials for that box):

```bash
htui server worker revoke <CREDENTIAL_OR_BOX_ID>
```

Revoked worker bearer keys immediately fail server authentication (`HTTP 401 Unauthorized`) and
terminate any active WebSocket session with close code `4401`.

## Running an enrolled worker (`--enrolled`)

Enrolled workers connect to `htui server` over WebSocket (`/v1/ws` using `wss://`, or `ws://` on
loopback only) and carry zero Postgres credentials:

```bash
htui worker --enrolled --key-file /var/lib/htui/worker.key
```

Available flags (all mutually exclusive with `--dsn-stdin` and `--qdrant-key-stdin`):

- `--enrolled`: enable control-plane WebSocket RPC mode using `enrolled.toml` and `WorkerKeyStore`.
- `--server <URL>`: override `server_url` stored in `enrolled.toml`.
- `--key-file <PATH>`: read the revocable bearer key from a `0600` file instead of the OS keyring.
- `--key-stdin`: read the worker bearer key from one line of stdin instead of `--key-file`/keyring.
- `--ca-cert <PATH>`: custom CA PEM file for `https://`/`wss://` control-plane validation.
- `--config-path <PATH>`: override the location of `enrolled.toml` (defaults to `<config_root>/enrolled.toml`).

### Protocol negotiation, disconnect behavior, and revocation

- **Version negotiation (`N-1`):** Clients send `x-htui-protocol-min` and `x-htui-protocol-max` on
  `/v1/ws`; the server negotiates the highest overlapping version (or responds `426 Upgrade Required`).
- **Wake fan-out:** `htui server` listens on Postgres `LISTEN htui_hint` and broadcasts wake frames
  to connected workers so newly queued runs, commands, and permission answers dispatch immediately.
- **Disconnect buffering & lease self-fencing (`D3`):** While temporarily disconnected,
  `RemoteWorkerStore` buffers `SessionEvent` batches in bounded memory only (no on-disk spool, capped
  at 8,192 events / 16 MiB) and drains them FIFO idempotently on reconnect before step completion.
  `refresh_lease` is never buffered and returns `StoreError::Unreachable` while offline so the worker
  self-fences before lease expiration.
- **Active revocation:** On credential revocation (`htui server worker revoke ...`), `htui server`
  pushes `ServerPush::Revoked` and closes the WebSocket with code `4401`; the worker stops
  reconnecting, drops any unacknowledged buffered events, and exits with code `1`.

## Enrolled targets (Milestone 3)

An enrolled box is a run target of kind `enrolled`: the TUI queues a run for it and the worker on
the box runs it. The worker holds no Postgres credential and the TUI cannot reach the box, so every
step below goes through Postgres and `htui server`.

### Lifecycle

1. **Enrol.** `htui server token create`, then `htui worker enroll` on the box (above). This creates
   the box and its `enrolled` target, unprepared.
2. **The worker probes itself.** `htui worker --enrolled` probes its own box and every enabled agent
   at start, again after each reconnect and every 6 hours, and reports the result in one call. The
   server records the box's tags, the agent rows and the target's last probe together.
3. **Settings shows it ready.** Once the first report lands, the target reads `ready` and its
   agents and tags count when a run is resolved. The TUI never probes an enrolled target (its probe
   says the worker does); Settings shows the worker's last-seen age instead.
4. **Queue or pick.** Start a run as for any target: the project or item cascade names the enrolled
   target, or pick the box with the "run on box" picker. The run is queued for the enrolled box; no
   other box holds it. If no worker is up it waits and shows `no worker`; it is not refused. The
   server's `LISTEN htui_hint` bridge wakes a connected worker at once, so a claim follows within a
   second or so, not at the worker's next poll.
5. **The worker prepares.** The worker clones the repo into its own run directory
   (`<run root>/htui-runs/<run>/<repo>`) from the box's own checkout of the repo (a checkout
   registered for that box), else from the repo's `remote_url` fetched with the box's own git
   credentials. Nothing is sent from the workstation. The run branch starts at the clone's
   default-branch tip.
6. **The agent works.** Steps run in that clone, on the box itself. Like any run, the run parks at
   `collect` when its last step is done.
7. **The branch is uploaded.** At the park the worker packs the run branch as a git bundle
   (against the base) and uploads it in chunks through the server into Postgres. The bundle is
   never pushed anywhere.
8. **The person collects.** `Collect` from the TUI on the box that holds the repo takes the run
   over, downloads the bundle into a quarantine directory and runs the same checks as any collect
   (verification, a quarantined `index-pack --strict`, connectivity, compare-and-swap of the local
   branch). A rewrite of the local branch and a path that executes on the host (such as
   `.claude/settings.json`) still need the person's consent. When the branch has landed, the run ends
   `done`, the bundle rows are dropped and the worker's next sweep removes its clone.

### What the box needs

- Git, and access to the repo's remote with the box's own credentials, **or** a checkout of the repo
  registered for that box. `remote_url` must carry no credential.
- Each agent the runs use installed and logged in on that box. The worker's probe is what makes an
  agent a candidate there.
- A reachable `htui server` (`wss://`, or `ws://` on loopback). No Postgres access.

### Limits and safety

- **512 MiB.** A branch whose bundle is over 512 MiB is refused at the upload: the run fails with
  `could not stage repo \`<name>\` for collect: ...` and the cap named. The work stays in the box's
  clone until its sweep removes it.
- **1 MiB per frame.** Every WebSocket message, in both directions, is at most 1 MiB; the
  server closes a session that sends more. The worker never sends one: an `AppendEvents` batch
  is split into frames under the cap, an event that alone does not fit is refused as a
  `Constraint` (and never buffered, so it cannot cut the session again after every reconnect),
  and a bundle goes up in 256 KiB chunks (about 350 KB of text each). A reply of more than 1 MiB
  from the server would close the session the same way.
- **Bundle writes are the walk's.** The server takes a bundle write only for a run that this
  worker's box is executing (the claim sets that; the hand-over to the collecting box moves it
  away), that is still live, and under the run's lease. An unleased write, another box's run, a
  run that does not exist (one sentence for the last two) and a finished run are refused.
- **Nothing is pushed from the box.** The clone's `remote.origin.pushurl` is set to a value that
  cannot be pushed to (`no-push-from-htui-target`); the only way the branch leaves the box is the
  bundle the person collects.
- **Revoke.** `htui server worker revoke` closes the worker's link (close code `4401`) and marks the
  box's target `unreachable` (`worker credential revoked`), so new runs on it are refused with
  `target <name> is unreachable; probe it before starting a run on it`. Runs already queued wait.
  A running step self-fences when its lease cannot be renewed (see disconnect behaviour above). A run
  already parked at `collect` keeps its bundle in Postgres and can still be collected.
- **Retention.** Bundle rows of a run that is cancelled and never deleted stay until the run is
  deleted (`ON DELETE CASCADE`); a sweep for them is not part of this milestone.

### Troubleshooting

- A run that fails at its first step with "repo <id> has no checkout on this box and no remote URL,
  so there is nothing to clone it from: add the checkout to this box or give the repo a remote URL":
  the box has neither a registered checkout of the repo nor a `remote_url`. Register a checkout
  for the box, or set the repo's `remote_url` (without credentials) and make sure the box's git can
  reach it.
- A collect refused with "the collected bundle needs the commit <hash>, which this box does not
  hold": the base the worker cloned is not in the collecting checkout. Fetch the remote there
  first, then collect again.
- `no worker` beside a queued run: no worker of that box is connected. Start
  `htui worker --enrolled` on it; the queued run is claimed when it connects.
- The target reads `unprepared`: the worker has not yet reported its first probe. Check that it is
  running and connected.
- The target reads `unreachable` after a revoke: enrol the box again with a new token.

## Live relay (Milestone 4)

The live relay is an optional, fail-open second path from `htui server` to the TUI. The TUI already
learns of new rows from Postgres `NOTIFY` and its follow poll; the relay adds text before it is
durable. It carries two kinds of event and nothing else:

- **Text deltas** of an enrolled worker's open recorder row (assistant or thought text), before the
  row is flushed to Postgres. A delta is droppable and superseded by the flushed rows; it is scrubbed
  as the durable rows are, and carries only the stable prefix of the open row.
- **Permission notices**, published by the server when it serves a worker's permission request. A
  notice is only a wake: the TUI still reads the `step_permission` row and answers through its own
  DSN.

Only enrolled boxes emit. A worker on a DSN and the TUI's own runs never do.

### Turning it on

In the TUI open **Settings > Live relay** and set the server's base URL (the same URL workers enrol
against, for example `https://htui-ctl.example.com:7433`). An empty value is off. Plain `http://` is
accepted for loopback hosts only; the URL has no path, user info, query or fragment. The section's
status row shows whether the link is off, connecting, up or down and why; nothing else in the TUI
reports it.

### How the TUI authenticates

For each connect attempt the TUI mints a single-use ticket (`htui_lt_...`, 60 seconds) by writing
its SHA-256 hash through its own Postgres DSN, then connects to `GET /v1/live` with the raw ticket in
`Authorization: Bearer ...` (never in the URL). The server redeems the hash against the Postgres it
already uses, so it needs no new setting. An unknown, used or expired ticket is refused with
`401`. Every subscriber receives every event: the ticket proves its holder can read the whole database
already.

A reverse proxy must pass the WebSocket upgrade on `/v1/live` as it does on `/v1/ws`.

### Private CAs

The TUI validates `https://` with the platform's native roots. `SSL_CERT_FILE` or `SSL_CERT_DIR` in
the TUI's environment **replace** those roots; they do not add to them. Point them at a bundle that
holds the public roots plus the private CA. A path that cannot be read leaves no roots, and every
handshake then fails as an unknown issuer.

### Fail-open behaviour

The relay never shows an error in a tab. If the URL is empty, the machine is no registered box, the
server is down or a ticket is refused, the TUI carries on with `NOTIFY` and its poll as before. After
a failure it retries with a backoff from 1 second to 60 seconds, with jitter, reading the URL again
before each attempt. When a subscription opens, or the TUI fell behind the server's buffer, the TUI
catches up from Postgres.

### Worker protocol 2 and the N-1 rule

The worker protocol goes to 2 (minimum stays 1); version 2 only means the server accepts a worker's
`Live` frames. A version 2 worker enrols, authenticates and connects to a Milestone 3 server at
protocol 1 and sends no deltas there. A Milestone 3 worker on a version 2 server works unchanged: it
sends no deltas, and its permission notices are still published.

### Troubleshooting

- `unauthorized`: the TUI and the server use different Postgres databases, or the ticket was
  already used or its 60 seconds lapsed (the TTL is counted by Postgres, not by either clock).
- `protocol mismatch`: the server and the TUI share no live protocol version; upgrade the older one.
- `too many subscribers`: the server serves at most 64 live subscribers; close other TUIs.

## Exit codes

- `0`: clean shutdown (`SIGINT`/`SIGTERM`) or management command succeeded.
- `1`: runtime failure after startup (listener error, unexpected store failure, or mid-run
  revocation of an active worker credential).
- `2`: operator/configuration or startup refusal (invalid/conflicting flags or URLs, plaintext
  non-loopback bind, pending/unknown schema, empty token, missing worker key, rejected initial
  handshake / unauthorized key on startup, invalid/unknown ID). Never reported to Sentry.

## Milestones

- **M1–M2:** `htui server` HTTP/TLS core, health check (`/healthz`), single-use enrolment
  (`/v1/enroll`), bearer verification (`/v1/whoami`), CLI management verbs, key storage, versioned
  WebSocket worker RPC protocol (`/v1/ws` + `N-1` negotiation), `RemoteWorkerStore` + disconnect
  buffering/self-fencing, active-session revocation, `htui_hint` wake bridge, and `--enrolled` mode.
- **M3:** `TargetKind::Enrolled` orchestration routing: the worker's self-probe, queued runs
  claimed by the enrolled worker on the hint, the clone from the box's checkout or `remote_url`, the
  branch returned as a bundle through Postgres and collected on the person's box.
- **M4 (current):** the optional fail-open live relay: worker text deltas and permission notices
  pushed to the TUI over `/v1/live`, worker protocol 2.
