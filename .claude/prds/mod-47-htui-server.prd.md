# MOD-47 — `htui server` control plane (phase 2)

> Routed as **PRD** by `/handoff-run MOD-47` (`C2`, `C3`, and `C4` fired). Ultracode recommended for
> implement; accepted. Contract: `R-NF-2`, `R-ID-2`, `R-ORCH-12`, `R-ORCH-15`, `R-STO-1`, `R-STO-5`,
> `R-USR-3`, `R-SEC-1..4`, `R-ID-7`. Design inputs: `docs/ANA-16.md` (§6.3, §7, §8 item 8),
> `docs/ANA-42.md` (§7.2, §7.4). Neighbours: MOD-40 (done, store hardening), MOD-41 (done,
> `htui worker`), MOD-42 (done, permission relay), MOD-43 (done, remote dispatch & `NOTIFY` hints),
> MOD-130 (done, `target` record & cascade), MOD-48 (`htui server` config manifest & secret
> distribution, strictly separate).

## Problem

Workers outside the trusted network or behind NAT cannot safely hold a direct Postgres DSN or
accept inbound connections from a workstation, and `TargetKind::Enrolled` (`R-ORCH-15`) remains the
only unimplemented execution target kind. Today `htui worker` connects directly to Postgres using a
full-database DSN (`R-STO-1`), `target` rows of kind `enrolled` are refused as planned (`MOD-47`),
and every worker shares the database's full privileges and connection budget without box-scoped
authorisation or protocol version tolerance (`N-1`).

## Evidence

Facts observed in the repository on 2026-11-29 (`main`):

- **`TargetKind::Enrolled` is already in the schema and refused at run start.**
  `0040_execution_targets.sql` permits `'enrolled'` in `target.kind`; `TargetKind::Enrolled.owner()`
  returns `Some("MOD-47")` and `run_start_refusal` (`crates/htui-core/src/model/target.rs`) refuses
  it until MOD-47 makes it runnable. `driver_of` already returns `None` for `TargetKind::Enrolled`,
  so enrolled runs wait in `queued` for their own worker to claim them.
- **The worker supervision library already talks through narrow store traits.** `crates/htui-worker`
  links no terminal crates (`ratatui`, `crossterm`) and reads/writes through `WorkerStore`,
  `WorkerHost`, and `RelayStore` (`crates/htui-core/src/store/worker.rs`).
- **Headless connect enforces strict schema matching and DSN sources.** `PgStore::connect_headless`
  refuses pending or ahead migrations (`R-STO-5`), and `headless_dsn` (`crates/htui-store/src/secret.rs`)
  reads from stdin, the OS keyring, or Linux `$CREDENTIALS_DIRECTORY/htui-dsn`.
- **TUI follow-up and permission relays already exist over Postgres.** MOD-42's `step_permission` /
  `run_command` tables and MOD-43's `LISTEN/NOTIFY` (`htui_hint`) already deliver ~1 s remote
  progress and permission answering to every TUI connected to Postgres.

## Users

- **Primary:** A single developer running `htui` TUI on a workstation while one or more `htui worker`
  processes run on remote boxes outside the trusted LAN or behind NAT, dialing outbound to a
  self-hosted `htui server` next to Postgres.
- **Not for:** Multi-user teams with per-user roles (`R-USR-3`, `later`), cloud-hosted SaaS control
  planes (`R-ID-2`), or full config/secret manifest distribution (MOD-48).

## Decisions (maintainer, 2026-11-29)

- **D1 — Scope & MOD-48 boundary:** MOD-47 completes the `enrolled` execution target (`R-ORCH-15`)
  for workers behind NAT or outside the trusted LAN, self-hosted by one developer. MOD-48 (manifest
  config sync, worker self-update, and server-side project secret distribution) remains strictly out
  of scope.
- **D2 — Requirement amendments approved:** All six amendments in `docs/REQUIREMENTS.md` (`R-NF-2`,
  `R-ID-2`, `R-ORCH-12`, `R-STO-1`, `R-STO-5`, and the clarifying note on `R-USR-3` keeping it
  `later`) are approved.
- **D2.4 — Box-scoped credential storage (`R-STO-1`):** Because an enrolled worker holds a revocable,
  box-scoped key rather than a Postgres DSN, headless boxes without a keyring or `systemd-creds` may
  store that key in a `0600` local file (alongside OS keyring, Linux `systemd-creds`, and stdin).
- **D3 — Server-down behaviour mid-run:** Keep ANA-2's single liveness marker and CLEAN-2's no-spool
  rule: while disconnected, a worker buffers events in memory and retries reconnecting within its
  120 s lease; if the lease expires, it self-fences and stops the step, and normal crash-recovery
  adoption resets and retries on reconnect.
- **D4 — Enrolment & transport security:** Single-use enrolment tokens (~1 h TTL) are exchanged once
  for a server-minted `box_id`, an `enrolled` target, and a revocable opaque bearer key (stored as a
  SHA-256 hash in Postgres). TLS is required for all non-loopback binds and connections (direct
  cert/key or behind a TLS-terminating reverse proxy; plain HTTP/WS permitted on loopback only). No
  custom X.509 CA.
- **D5 — TUI live streaming:** Keep the TUI Postgres-only in M1–M3 (using MOD-43 `NOTIFY` hints and
  MOD-42 relay rows). Add an optional, fail-open TUI live-relay WebSocket subscription in M4 for
  sub-flush deltas and instant permission push, falling back silently to Postgres `NOTIFY`.
- **D7 — TUI live-relay config & auth (M4, 2026-12-01):** The relay server URL is a database-wide
  Settings value (`R-TUI-8`), empty meaning off. The TUI proves its authority by its database access:
  it inserts a short-lived (~60 s), single-use ticket (SHA-256 hash at rest) through its own DSN and
  presents the raw ticket on the WebSocket upgrade; the server redeems it atomically against Postgres.
  The relay carries only what the server already sees (enrolled workers' frames), so it speeds up
  enrolled-box runs only; everything else stays on Postgres `NOTIFY` (MOD-46 owns NOTIFY deltas).
- **D6 — Pacing:** Write the full PRD (M1–M4); plan and implement M1 only in this session.

## Hypothesis

We believe **a self-hosted, stateless `htui server` control plane with single-use box enrolment,
box-scoped bearer keys, a versioned `N-1` worker WebSocket protocol, and `TargetKind::Enrolled`
support** will **let a developer run `htui worker` safely on boxes outside their trusted LAN or
behind NAT** for **maintainers with remote or NAT-bound build boxes**. We'll know we're right when
**an enrolled worker connects over TLS without holding a Postgres DSN, runs queued `enrolled` items
to completion with its work collected, and can be revoked immediately without rotating database
credentials**.

## Success Metrics

| Metric | Target | How measured |
|---|---|---|
| Zero DSN on enrolled box | Enrolled worker authenticates with a revocable box-scoped key and never reads a Postgres DSN | Integration test + `whoami` auth rejection after credential revocation |
| Atomic single-use enrolment | Replaying, expiring, or revoking an enrolment token fails closed and mints no box/target | Store conformance + concurrent redemption Postgres test |
| `N-1` protocol tolerance | Protocol version `N-1` worker negotiates cleanly; unsupported versions fail with upgrade error | Protocol negotiation unit & HTTP/WS handshake tests |
| Remote execution end-to-end | Queued `enrolled` item runs on an enrolled worker over WebSocket and finishes `done` | End-to-end test over live `htui server` and Postgres (M2–M3) |

## Scope

**MVP (M1–M4):**

- **M1 — Server core, enrolment & box-scoped auth:** `ServerStore` trait + `MemStore` + migration
  `0066_server_enrolment.sql` + `PgStore`; `htui-server` crate (crypto, TLS/bind policy, HTTP
  `/healthz`, `/v1/enroll`, `/v1/whoami`, worker key store); `htui server run|token|worker` and
  `htui worker enroll` CLI verbs; operator docs.
- **M2 — Versioned WebSocket protocol & worker remote-store client:** WebSocket dispatch, lease
  heartbeat, event ingest idempotent on `(run_step_id, seq)`, permission/command relay, `N-1`
  negotiation, and remote `WorkerStore`/`WorkerHost`/`RelayStore` client in `htui worker` with
  in-memory disconnect buffering and lease self-fencing (D3).
- **M3 — `enrolled` target runnable in engine & TUI:** Make `TargetKind::Enrolled` runnable in
  `htui-core`/`htui-orch`, Settings/picker visibility, target probe/status over enrolled worker,
  and branch return/collection compatibility.
- **M4 — Optional TUI live-relay WebSocket subscription:** Fail-open TUI client subscribing to
  `htui server` for transient pre-flush text deltas and immediate permission notifications, with
  automatic fallback to Postgres `NOTIFY`.

**Out of scope**

- Config manifest push, worker binary self-update, and server-side project secret distribution — **MOD-48**.
- Multi-user authentication, per-user team roles, and project ACLs — **`R-USR-3` (`later`)**.
- On-disk transcript spooling or Nomad-style `unknown`/`lost_after` states — rejected per D3 (`ANA-2`, `CLEAN-2`).
- Built-in X.509 certificate authority / mTLS client cert issuance — rejected per D4.
- Putting the TUI's durable reads/writes behind the server (O5b) — rejected in `docs/ANA-16.md`.

## Delivery Milestones

| # | Milestone | Outcome | Status | Plan |
|---|---|---|---|---|
| 1 | Server core, enrolment & box-scoped auth | Operators can run `htui server`, mint/revoke single-use tokens, enrol boxes without sharing a Postgres DSN, verify box-scoped auth over TLS, and revoke worker credentials | complete | `.claude/plans/mod-47-m1-server-enrolment-auth.plan.md` |
| 2 | Versioned WebSocket protocol & worker client | Enrolled workers connect outbound over WebSocket (`N-1` capable), claim runs for their `box_id`, stream events/leases/permissions, and self-fence on expired disconnects | complete | `.claude/plans/mod-47-m2-ws-protocol-remote-worker.plan.md` |
| 3 | `enrolled` target runnable in engine & TUI | Items targeting an `enrolled` box can be queued, picked, monitored, and completed from the TUI | complete | `.claude/plans/mod-47-m3-enrolled-target-runnable.plan.md` |
| 4 | Optional TUI live-relay subscription | Configured TUIs optionally receive live sub-flush deltas from `htui server`, failing open to Postgres `NOTIFY` | in-progress | `.claude/plans/mod-47-m4-tui-live-relay.plan.md` |

## Open Questions

- [x] **Enrolled branch return (M3):** Resolved 2026-12-01 (maintainer): the branch returns as a git
  bundle uploaded by the worker through the server channel and collected under the ANA-42 §7.5
  discipline (verify, temp ref, `transfer.fsckObjects`, compare-and-swap). Nothing is pushed from the
  enrolled box (ANA-42 invariant 6); `TargetKind::Local`'s push/PR flow is not reused.
- [x] **TUI live-relay configuration (M4):** Resolved 2026-12-01 (maintainer), D7: the server URL is one
  database-wide setting stored in Postgres (as the Qdrant URL is; empty = off, TUI stays Postgres-only),
  and the TUI authenticates with a short-lived single-use ticket it writes to Postgres (hash only) and
  presents on connect; the server redeems it against Postgres. No new secret on the workstation.

## Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Enrolment token or worker key leaks via logs, argv, or `Debug` | Medium | High | `--token-stdin` only, `Zeroizing`, custom `Debug`, SHA-256 hash at rest, `0600` permissions check |
| Plain HTTP/WS accidentally bound on public interface | Medium | High | Startup refusal on non-loopback bind without TLS cert/key or explicit `--behind-tls-proxy` |
| Race condition redeems one enrolment token twice | Medium | High | `SELECT ... FOR UPDATE` inside single Postgres transaction; concurrency test in M1 |
| Stale `worker_credential` remains usable after revocation | Low | High | `authenticate_worker` checks `revoked_at IS NULL` on every request; `revoke` closes active WS sessions (M2) |
| Server outage exceeds 120 s lease TTL mid-step | Medium | Medium | Worker buffers in memory during TTL, self-fences on expiry, and crash-recovery adopts on reconnect (D3) |

---
*Status: DRAFT — requirements only. Implementation planning proceeds milestone-by-milestone via `/plan`.*
