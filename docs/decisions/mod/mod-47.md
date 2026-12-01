# MOD-47 - `htui server` control plane (done, 2026-12-01)

**Requirements:** `R-NF-2`, `R-ID-2`, `R-ORCH-12`, `R-ORCH-15`, `R-STO-1`, `R-STO-5`, `R-USR-3` (clarified, still
`later`), `R-SEC-1..4`, `R-ID-7`, `R-TUI-8`.
**Origin:** ANA-16 (§7, §8 item 8; option O5a, a control plane in front of the workers only, the TUI stays a Postgres
client); ANA-42 §7.2, §7.4, §7.5 (the enrolled kind is the one target its own worker drives; branch return discipline).

**Artifacts:**
- PRD: `.claude/prds/mod-47-htui-server.prd.md` (D1-D7 by the maintainer, 2026-11-29 and 2026-12-01; four milestones,
  all complete; the six requirement amendments of D2 are in `docs/REQUIREMENTS.md`).
- M1: `.claude/plans/mod-47-m1-server-enrolment-auth.plan.md` and briefs.
- M2: `.claude/plans/mod-47-m2-ws-protocol-remote-worker.plan.md` and briefs.
- M3: `.claude/plans/mod-47-m3-enrolled-target-runnable.plan.md` and briefs (T1a-T9, F1-F3).
- M4: `.claude/plans/mod-47-m4-tui-live-relay.plan.md` and briefs (T1-T7, F1-F2).
- Operator guide: `docs/htui-server.md`.

All four milestones were built on `hr/MOD-47` in an hr sandbox, to collect.

## What the maintainer can do now

**Run a control plane and enrol a box without sharing a DSN (M1).** `htui server run` is a stateless HTTP/TLS
server next to Postgres (the only worker-facing DSN holder; it refuses pending or ahead schemas, exit 2). It refuses
a non-loopback bind without `--tls-cert`/`--tls-key` or `--behind-tls-proxy`. `htui server token create|list|revoke`
mints single-use enrolment tokens (`htui_et_…`, ~1 h TTL, SHA-256 at rest, printed once). On the box,
`htui worker enroll --server … --token-stdin` exchanges one for a server-minted `box_id`, an `enrolled` target and
a revocable bearer key (`htui_wk_…`), kept in the OS keyring, `systemd-creds` or a `0600` `--key-file` (D2.4).
`htui server worker list|revoke` revokes a box's keys at once (`401` on the next request). Migration
`0066_server_enrolment.sql`.

**Run work on it over an outbound WebSocket (M2).** `htui worker --enrolled` dials `/v1/ws` (`wss://`, `ws://` on
loopback only), negotiates a protocol version (`N-1`: min/max headers, 426 on no overlap) and reaches the store
only through box-scoped RPCs (`RemoteWorkerStore` implementing `WorkerStore`/`WorkerHost`/`RelayStore`). A server
outage is buffered in memory within the 120 s lease; past it the worker self-fences and crash recovery adopts on
reconnect (D3; no spool). A revoke closes the live session with `4401`. The server's `LISTEN htui_hint` bridge wakes
a connected worker within about a second.

**Queue items on an enrolled box from the TUI (M3).** `enrolled` is runnable: it shows in Settings › Targets and the
`O` picker, is refused only on status (`unprepared` until the worker's first self-probe, `unreachable` after a
revoke), and waits as `⊗ no worker` while no worker is up. The worker probes itself (box and agents, at start and
every 6 h). A run prepares from the box's own checkout or `Repo.remote_url`, runs on the box, and returns its branch as
a git bundle uploaded through the server into Postgres (`0067_run_collect_bundle.sql`, 256 KiB chunks, 512 MiB cap).
`Collect` on the person's box takes the run over and lands it under the ANA-42 §7.5 discipline (verify, quarantined
`index-pack --strict`, `transfer.fsckObjects`, compare-and-swap). Nothing is pushed from the box.

**See an enrolled run's text as it streams (M4, optional).** Settings › Live relay holds one database-wide server URL
(`app_setting` `live_relay_url`, CAS like the Qdrant URL; empty = off). With it set, each TUI mints a 60 s single-use
ticket through its own DSN (`0068_live_relay_ticket.sql`, hash only) and subscribes to `/v1/live` with it in the
`Authorization` header; the server redeems it atomically. An enrolled worker (protocol v2) sends scrubbed,
seam-safe deltas of its open recorder row (the durable seams' `R-ID-7` guarantee and their documented residuals);
a followed replay shows them as a transient tail that the flushed rows replace. The server also pushes a notice for
every permission request it serves, which the TUI treats as a hint. Every failure (no URL, server down, bad ticket,
protocol mismatch, a slow TUI) falls back silently to Postgres `NOTIFY`; the Settings status row is the only trace.
Only enrolled boxes emit deltas: runs on DSN workers stay on `NOTIFY` (MOD-46).

## Decisions

- **D1 scope:** MOD-47 completes the `enrolled` target for boxes behind NAT or outside the trusted LAN, for one
  self-hosting developer; manifest sync, self-update and server-side secrets are MOD-48.
- **D2 amendments:** `R-NF-2`, `R-ID-2`, `R-ORCH-12`, `R-STO-1`, `R-STO-5` amended, `R-USR-3` clarified and kept
  `later`; D2.4 allows a `0600` key file for an enrolled worker.
- **D3 server down:** in-memory buffering inside the lease, self-fence on expiry, no spool, no `unknown`/`lost`
  states.
- **D4 security:** single-use enrolment tokens, opaque revocable bearer keys hashed at rest, TLS on every
  non-loopback link, no custom CA.
- **D5/D7 TUI:** the TUI stays a Postgres client; the live relay is optional and fail-open, configured by one
  database-wide URL, authenticated by a DB-issued ticket (the TUI's database access is its authority; no new secret on
  the workstation).
- **Branch return (M3):** a git bundle through the server channel, collected on the person's box; `TargetKind::Local`'s
  push/PR flow is not reused.
- **Protocol (M4):** `WORKER_PROTOCOL_MAX` 2 (v2 = the server accepts `ClientFrame::Live`); v1 workers run unchanged on
  a v2 server, a v2 worker sends no live frame to a v1 server, and `EnrolClient::whoami` sends the minimum version so
  a v2 client authenticates against a v1 server.

## Review

Each milestone had one review pass (`rust-reviewer`) and one fix round. M4: two area reviewers over ~9.2k lines found
no Critical/High; fixed: idle `/v1/live` subscribers dropped after 45 s, ordered delta publishing, live frames on their
own queue behind RPCs, ownership verdicts expiring after 30 s, a URL change ending an open subscription, link changes
pushed to Settings, a bounded TUI relay queue, stale-task link writes refused, and `tungstenite::handshake` always off
in every log filter htui builds (it logged the `Authorization` header at trace, which since M2 had also covered the
worker's `htui_wk_` key).

## Commits

- M1: `adc447c78`-`346f7d85d`.
- M2: `37d57bba1`-`f77183683`.
- M3: `faa292af4`-`770235271` (docs `3e7ed0360`).
- M4: `799a8952a` (plan), `6d9c8e38b`, `49ad16356`, `d2fbee2c5`, `a2f53a03d`, `2bbba8d49`, `9398bc10d`, `672a2f4e6`,
  `2f92ded3b`, `15e83e81e`, `f1827b3b9`, `07e7d2a3a`, `37a990c8f`, `2e9a1f196`, `5a62e962c`.

## Owed and deferred

- **On the host:** the full gate on the merged tree. Migrations `0066`-`0068` renumber if another branch lands a
  migration first; `0067` was edited in place before release, so a dev database that applied an earlier `0067` needs a
  reset; `0068` raises `schema_version()`, so every box's SQLite mirror rebuilds once. `htui-store`
  `cache::refresh::the_spawned_refresher_passes_and_follows_the_scope` failed on the M3 base too, and `htui-store`'s
  `cargo doc -D warnings` reports unresolved `probe` links in `vector.rs`, which M4 did not touch.
- **Maintainer's call:** `R-TUI-8` does not name Settings › Live relay yet.
- **Deferred Lows:** pg `put_chunk` recomputes `sum(octet_length)` per chunk and `finish` holds the run-row lock while
  hashing; quarantine files left by a SIGKILL and orphaned bundle rows (MOD-100); the recorder tap and worker pump run
  even with no relay URL or subscriber (stopping them needs a protocol message); the live tail ignores `message_id`, and
  at a 16 KiB split its text vanishes until the flushed row arrives; the ticket-in-logs test captures `tracing` only
  (tungstenite logs through `log`).
