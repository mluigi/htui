# `htui server` (Control Plane)

`htui server` is the stateless HTTP/TLS control plane for headless worker boxes that cannot reach
Postgres directly (for example workers behind NAT or outside a trusted LAN). Postgres remains the
single source of truth (`R-ID-3`); the server process stores no local database state.

This document covers Milestones 1 and 2 (server core, single-use enrolment, revocable box-scoped
credentials, and the versioned WebSocket worker protocol).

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

## Exit codes

- `0`: clean shutdown (`SIGINT`/`SIGTERM`) or management command succeeded.
- `1`: runtime failure after startup (listener error, unexpected store failure, or mid-run
  revocation of an active worker credential).
- `2`: operator/configuration or startup refusal (invalid/conflicting flags or URLs, plaintext
  non-loopback bind, pending/unknown schema, empty token, missing worker key, rejected initial
  handshake / unauthorized key on startup, invalid/unknown ID). Never reported to Sentry.

## Milestones

- **M1–M2 (current):** `htui server` HTTP/TLS core, health check (`/healthz`), single-use enrolment
  (`/v1/enroll`), bearer verification (`/v1/whoami`), CLI management verbs, key storage, versioned
  WebSocket worker RPC protocol (`/v1/ws` + `N-1` negotiation), `RemoteWorkerStore` + disconnect
  buffering/self-fencing, active-session revocation, `htui_hint` wake bridge, and `--enrolled` mode.
- **M3–M4 (follow-on):** `TargetKind::Enrolled` orchestration routing, and optional fail-open TUI
  live-relay WebSocket.
