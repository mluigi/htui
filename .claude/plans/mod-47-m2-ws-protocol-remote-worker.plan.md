# Plan: MOD-47 M2 — Versioned WebSocket protocol & worker remote-store client

**Source PRD**: `.claude/prds/mod-47-htui-server.prd.md`
**Selected Milestone**: 2 — Versioned WebSocket protocol & worker client
**Complexity**: Large (core trait/serde extensions, `htui-server` WebSocket `/v1/ws` & RPC dispatch, `RemoteWorkerStore` with disconnect buffering & self-fencing, `htui worker` control-plane mode, `htui_hint` wake bridge, Postgres E2E & docs)

## Summary

Milestone 2 delivers the bidirectional, versioned (`N-1`) WebSocket control-plane protocol (`GET /v1/ws`) in `htui-server`, active-session revocation, `RemoteWorkerStore` (implementing `WorkerHost`, `WorkerStore`, `RecorderStore`, `RelayStore`, `DraftStore`, `ComponentStore`, and `BoxHeartbeat` with in-memory disconnect event buffering and lease self-fencing), `htui worker` control-plane mode (`--enrolled`, `--server`, `--key-file`, `--key-stdin`, `--ca-cert`, `--config-path`), and the `htui server` `htui_hint` wake bridge.

## Shared Decisions

- **Scope boundary (PRD D1, D3, D4):** M2 delivers the versioned WebSocket dispatch/ingest/relay protocol (`GET /v1/ws`), `N-1` protocol negotiation, active-session revocation, `RemoteWorkerStore` implementing `WorkerHost`/`WorkerStore`/`RecorderStore`/`RelayStore`/`DraftStore`/`ComponentStore`/`BoxHeartbeat` with in-memory disconnect event buffering and lease self-fencing, `htui worker` control-plane mode (`--enrolled`/`--server`/`--key-file`/`--key-stdin`), Postgres `htui_hint` -> WS wake fan-out, and operator docs. Making `TargetKind::Enrolled` runnable in the engine/TUI is **M3**; TUI live-relay WS is **M4**; manifest/secret distribution is **MOD-48**.
- **No migrations & never touch `write_store.rs`:** M2 adds **zero** Postgres migrations (`0066` is sufficient). **NEVER modify `crates/htui-core/src/store/traits/write_store.rs`** (CLEAN-15 baseline, shrink-only). Every created/modified `.rs` file under `crates/` MUST be `<= 3000` lines (`wc -l`).
- **Workspace lints & crate graph:** `unsafe_code = "forbid"`, `missing_debug_implementations = "warn"`, `unused_qualifications = "warn"`, rustdoc intra-doc link lints denied. Never write the four-letter Greek letter starting with `z` anywhere under `crates/`. `htui-server` and `htui-worker` NEVER link `ratatui` or `crossterm` (`tests/it/deps.rs`). `htui-core` has NO `tokio` dependency. Keep `rustls` on the single `ring` provider (never enable `aws-lc-rs`).
- **Box-scoped authorization (`R-ID-7`):** Every WS session binds to one `AuthenticatedWorker { credential_id, box_id, user_id, hostname }`. The server MUST override `BoxInfo` (projected from `store.box_row(authed.box_id)`), `ThisUser` (`authed.user_id`), and `TouchBox` (`authed.box_id`) so the server's own box/user are never leaked. Every box-scoped RPC MUST verify `box_id == authed.box_id` (returning `StoreError::Constraint("box scope mismatch: ...")` otherwise). Every lease/step-fenced write (`RefreshLease`, `ReleaseLease`, `StopRun`, `WaitRun`, `AppendEvents`, `SetStepUsage`, `FinishStep`, etc.) MUST verify the target run belongs to `authed.box_id` (`executing_box_id == Some(authed.box_id) || target_box_id == Some(authed.box_id)`).
- **Revocation closes active sessions (PRD Risk #4):** Server tracks active WS sessions in `SessionRegistry` AND checks `ServerStore::is_credential_active(credential_id)` before RPC dispatch and on a periodic ticker (`revocation_check_interval`, default 2 s, configurable in tests). On revocation, server sends `ServerPush::Revoked` and closes WS with code `4401`. Worker treats `401`/`4401`/`ServerPush::Revoked` as permanent: stops reconnecting, cancels `revoked_token`, drops buffered events, and exits cleanly (`WorkerExit::Failed`).
- **Server-down behavior (PRD D3, ANA-2, CLEAN-2):** No on-disk spool ever. While disconnected, `RemoteWorkerStore::append_events` buffers `(StepFence, Vec<SessionEvent>)` in a bounded in-memory queue (default cap: 8,192 events / 16 MiB; returns `StoreError::Unreachable` if cap exceeded). On reconnect, buffered batches drain FIFO idempotently on `(run_step_id, seq)` before any `finish_step` / `set_step_usage` / subsequent writes; if a drained batch receives `StoreError::Fenced { step }`, that step is marked fenced and its remaining buffered batches are dropped. `refresh_lease` is NEVER buffered (returns `StoreError::Unreachable` while disconnected) so `htui_orch::recover::heartbeat` self-fences (`Heartbeat::Expired`) before the 120 s lease expires.
- **TLS & upgrades (`wss://`):** Server `app::serve` MUST use `builder.serve_connection_with_upgrades(io, service)` (NOT `serve_connection`). WS client uses `tokio-rustls` `ClientConfig` (`ring` provider, native roots + optional `--ca-cert`, ALPN `vec![b"http/1.1".to_vec()]`) and validates `validate_server_url` (refusing non-loopback `ws://`/`http://`).
- **Host env for cargo:** Always run cargo commands with `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN ...` so Postgres tests use port 5440 and rustc uses `1.100.1`. Commit trailer: `Co-Authored-By: <model name> <noreply@google.com>`.

## Verified Claims (Step 3.5 Fact-Check)

| Claim | Verdict | Evidence |
|---|---|---|
| `htui-core` has no `tokio` dependency | Verified | `crates/htui-core/Cargo.toml` |
| `StepFence` and `ParkOutcome` in `crates/htui-core/src/store/traits.rs` lack `Serialize`/`Deserialize` | Verified | Gortex read `traits.rs:2085,2107` |
| `MemStore` already has inherent methods for all 31 `WorkerHost` reads/writes, but lacks `impl WorkerHost for MemStore` | Verified | Gortex read `mem/handle.rs` & search `WorkerHost for` |
| `htui-server/src/app.rs::serve` calls `builder.serve_connection` (not `_with_upgrades`) | Verified | Gortex read `app.rs:156` |
| `htui-server/src/tls.rs::load_tls_acceptor` sets ALPN `["h2", "http/1.1"]` | Verified | Gortex read `tls.rs:109` |
| `axum 0.8.9` `ws` feature requires `tokio-tungstenite 0.29.0` and `sha1 0.10`; crates.io is reachable | Verified | `axum-0.8.9/Cargo.toml` & `curl https://index.crates.io/config.json` (200) |
| `htui_worker::worker::run` only uses `PgStore::this_box` and `PgStore::touch_box` beyond `WorkerHost` | Verified | Gortex read `crates/htui-worker/src/worker.rs:100-108` |
| `Recorder::flush` aborts on `Err(StoreError::Unreachable)` from `append_events`, so D3 in-memory buffering lives in `RemoteWorkerStore` | Verified | Gortex read `crates/htui-agent/src/record.rs:1399-1426` |
| `htui_orch::recover::heartbeat` already retries on `Err(StoreError::Unreachable)` and returns `Heartbeat::Expired` at `written - refresh` | Verified | Gortex read `crates/htui-orch/src/recover.rs` |
| `WorkerArgs` struct literals appear in `cli.rs` tests and `server_cmd.rs::worker_enroll_refuses_parent_worker_flags`; `lib.rs:144` guards `WorkerAction::Enroll` | Verified | Gortex search `Command::Worker` |

## Tasks

### T1: Core traits (`ServerStore` active/touch, `BoxHeartbeat`, `MemStore` `WorkerHost`, serde derives) & generic `htui_worker::worker::run_with`

- **Depends on**: `none`
- **Files**: `crates/htui-core/src/store/traits.rs`, `crates/htui-core/src/store/server.rs`, `crates/htui-core/src/store/server/conformance.rs`, `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/mem/server.rs`, `crates/htui-core/src/store/mem/worker_host.rs`, `crates/htui-core/src/store/worker.rs`, `crates/htui-core/src/store/mod.rs`, `crates/htui-core/src/model/*.rs`, `crates/htui-store/src/pg/server.rs`, `crates/htui-store/src/worker.rs`, `crates/htui-worker/src/worker.rs`
- **Action**:
  1. Add `Serialize, Deserialize` to `StepFence` and `ParkOutcome` in `crates/htui-core/src/store/traits.rs`, and audit every argument/return type of `RecorderStore`, `RelayStore`, `DraftStore`, `ComponentStore`, `WorkerStore`, and `WorkerHost` in `crates/htui-core/src/model/` — add `#[derive(Serialize, Deserialize)]` to any missing ones, plus a unit test in `htui-core` verifying `Serialize + DeserializeOwned` round-trip on representative/previously-missing DTOs.
  2. Extend `ServerStore` (`crates/htui-core/src/store/server.rs`) with:
     - `fn is_credential_active(&self, id: WorkerCredentialId) -> impl Future<Output = Result<bool>> + Send;`
     - `fn touch_enrolled_box(&self, box_id: BoxId, role: &Executor) -> impl Future<Output = Result<bool>> + Send;`
     Implement both on `MemStore` (`crates/htui-core/src/store/mem/server.rs`) and `PgStore` (`crates/htui-store/src/pg/server.rs`: runtime `sqlx::query` for `is_credential_active` — `SELECT revoked_at IS NULL FROM worker_credential WHERE id = $1` — and delegating `touch_enrolled_box` to `PgStore::touch_box`). Add conformance case `is_credential_active_and_touch_enrolled_box` to `SERVER_CASES` in `crates/htui-core/src/store/server/conformance.rs`.
  3. Create `crates/htui-core/src/store/mem/worker_host.rs` (wired in `crates/htui-core/src/store/mem.rs`) implementing `WorkerHost for MemStore` (forwarding to `MemStore`'s existing inherent and `ReadStore`/`WriteStore` methods; for `this_user`, return `self.this_user().ok_or_else(|| StoreError::NotFound { entity: "app_user", id: "default".to_owned() })`).
  4. Add `pub trait BoxHeartbeat: Send + Sync` in `crates/htui-core/src/store/worker.rs` (re-exported in `store/mod.rs`):
     - `fn box_id(&self) -> BoxId;`
     - `fn touch_box(&self, role: &Executor) -> impl Future<Output = Result<bool>> + Send;`
     Implement `BoxHeartbeat for PgStore` in `crates/htui-store/src/worker.rs` and `BoxHeartbeat for MemStore` in `crates/htui-core/src/store/mem/worker_host.rs` (forwarding to `self.this_box()` or `NotFound`/nil if unset, wait: `MemStore::this_box()` or `box_info` — check `State::this_box` and `MemStore::touch_box`).
  5. Generalize `crates/htui-worker/src/worker.rs`: add `pub async fn run_with<H>(host: H, runtime: RunRuntime<H, Unaddressed>, config: WorkerConfig, wake: Option<Arc<tokio::sync::Notify>>, shutdown: impl Future<Output = ()>)` where `H: htui_core::store::WorkerHost + htui_core::store::BoxHeartbeat`, adding a `tokio::select!` arm on `wake.notified()` (via a helper async fn returning `std::future::pending()` when `None`) that triggers an immediate sweep & command poll when pushed. Keep `pub async fn run(host: PgStore, ...)` forwarding to `run_with(host, runtime, config, None, shutdown)` so all existing callers/tests compile unchanged. Add a unit test pinning wake-triggered sweep/heartbeat on `MemStore`.
- **Check**: `cargo test -p htui-core --all-features --lib -- server:: worker:: && cargo test -p htui-core --all-features --test it server_store:: && cargo test -p htui-store --all-features --test it pg_server:: && cargo test -p htui-worker --all-features --lib`

```context
crates/htui-core/src/store/traits.rs :: StepFence, ParkOutcome
crates/htui-core/src/store/server.rs :: ServerStore
crates/htui-core/src/store/server/conformance.rs :: SERVER_CASES, run_server_case
crates/htui-core/src/store/worker.rs :: WorkerHost
crates/htui-store/src/pg/server.rs
crates/htui-store/src/worker.rs :: PgStore::writer, PgStore::box_info
crates/htui-worker/src/worker.rs :: run, beat_once
```

### T2: `htui-server` WebSocket wire protocol, RPC dispatcher, `SessionRegistry`, and `/v1/ws` endpoint

- **Depends on**: `T1`
- **Files**: `Cargo.toml`, `Cargo.lock`, `crates/htui-server/Cargo.toml`, `crates/htui-server/src/lib.rs`, `crates/htui-server/src/app.rs`, `crates/htui-server/src/ws_protocol.rs`, `crates/htui-server/src/rpc/mod.rs`, `crates/htui-server/src/rpc/types.rs`, `crates/htui-server/src/rpc/dispatch.rs`, `crates/htui-server/src/ws_server.rs`, `crates/htui-server/tests/it/ws_protocol.rs`, `crates/htui-server/tests/it/enrolment.rs`, `crates/htui-server/tests/it/main.rs`
- **Action**:
  1. Update root `Cargo.toml` and `crates/htui-server/Cargo.toml`:
     - Add `"ws"` to `axum` features in workspace `Cargo.toml` (`features = ["json", "tokio", "http1", "http2", "ws"]`).
     - Add `tokio-tungstenite = { version = "0.29", default-features = false, features = ["handshake", "tokio-rustls"] }`, `futures-util = { version = "0.3", default-features = false, features = ["sink", "std"] }`, and `rustls-native-certs = "0.8"` to workspace + `htui-server` deps (verify zero `aws-lc-rs` added and `tests/it/deps.rs` stays green).
     - Add `htui-orch = { workspace = true }` to `crates/htui-server/Cargo.toml` `[dev-dependencies]`.
  2. Create `crates/htui-server/src/ws_protocol.rs`:
     - Headers: `PROTOCOL_MIN_HEADER = "x-htui-protocol-min"`, `PROTOCOL_MAX_HEADER = "x-htui-protocol-max"`, `WS_CLOSE_REVOKED: u16 = 4401`.
     - `negotiate_ws_headers(headers: &HeaderMap, server_min: u16, server_max: u16) -> Result<u16, String>` supporting both min/max range headers (`N-1`) and single `X-Htui-Protocol-Version`.
     - `ClientFrame { Request { id: u64, op: WorkerRpc }, Ping { seq: u64 } }`, `ServerFrame { Hello(HelloPayload), Response { id: u64, result: RpcResult }, Push(ServerPush), Pong { seq: u64 } }`.
     - `HelloPayload { protocol_version: u16, server_id: String, box_id: BoxId, user_id: UserId, hostname: String, credential_id: WorkerCredentialId }`.
     - `ServerPush { Wake { kind: WakeKind }, Revoked { reason: String } }`, `WakeKind { RunQueued, Command, Permission, Hint }`.
     - `RpcResult { Ok(serde_json::Value), Err(WireStoreError) }`.
     - `WireStoreError` mapping all 7 variants of `StoreError` cleanly (with static entity/`ReadOnly` lookup tables reconstructing `StoreError::NotFound`, `Constraint`, `Fenced`, `ReadOnly`, `Unreachable`, `Backend`, `ParseEnum`).
  3. Create `crates/htui-server/src/rpc/types.rs` and `crates/htui-server/src/rpc/mod.rs`:
     - `WorkerRpc` enum covering every method of `RecorderStore`, `RelayStore`, `ComponentStore`, `DraftStore`, `WorkerStore`, `WorkerHost`, plus `TouchBox { role: Executor }` (`TimeDelta` serialized as `ttl_ms: i64` / `period_ms: i64`). Split cleanly if needed so every file stays well under 1,500 lines.
  4. Create `crates/htui-server/src/rpc/dispatch.rs`:
     - `dispatch_rpc<S: ServerStore + WorkerHost>(store: &S, authed: &AuthenticatedWorker, op: WorkerRpc) -> Result<serde_json::Value, StoreError>`.
     - Enforce box-scoped identity overrides (`BoxInfo` from `store.box_row(authed.box_id)`, `ThisUser` = `authed.user_id`, `TouchBox` on `authed.box_id`), strict `box_id == authed.box_id` checks on all box-scoped dispatch/read/write verbs, and run ownership checks (`executing_box_id == Some(authed.box_id) || target_box_id == Some(authed.box_id)`) on lease and fenced step writes.
  5. Create `crates/htui-server/src/ws_server.rs`:
     - `SessionRegistry` (`Clone`, `Debug`, backed by `Arc<RwLock<...>>`) with `register`, `unregister`, `broadcast_wake`, `wake_box`, `disconnect_box`, `disconnect_credential`, `connected_count`.
     - Axum handler `ws_upgrade` on `GET /v1/ws`: negotiates `N-1` protocol (`426`), authenticates bearer key (`401`), upgrades, sends `Hello`, runs select loop handling incoming `ClientFrame`s (checking `is_credential_active` before dispatch, bounded concurrent RPC tasks e.g. semaphore of 64), outgoing push channel (`Wake` / `Revoked`), and periodic `revocation_check_interval` ticker closing with `ServerPush::Revoked` + WS close code `4401` when revoked.
  6. Update `crates/htui-server/src/app.rs` & `lib.rs` (and `crates/htui-server/tests/it/enrolment.rs` generic bounds if `router` adds `+ WorkerHost`):
     - Add `sessions: SessionRegistry` and `revocation_check_interval: Duration` (default 2 s) to `ServerState<S>`, add builder `with_revocation_check_interval`, wire `.route("/v1/ws", get(ws_upgrade::<S>))` in `router<S: ServerStore + WorkerHost + Clone + Send + Sync + 'static>`.
     - **CRITICAL:** In `serve()`, change `builder.serve_connection(io, service)` to `builder.serve_connection_with_upgrades(io, service)` so `wss://` upgrades work over direct TLS.
  7. Add `crates/htui-server/tests/it/ws_protocol.rs` (wired in `tests/it/main.rs`) testing: `N-1` negotiation (server `1..=2` accepts worker `1..=1`, rejects `3..=3` with `426`), `401` on invalid/revoked key, live `wss://` over direct TLS (ephemeral `openssl` cert), cross-box authorization refusal, idempotent `append_events`, active session disconnect on credential revocation (`4401`), and `SessionRegistry::broadcast_wake` delivery.
- **Check**: `cargo test -p htui-server --all-features --lib && cargo test -p htui-server --all-features --test it -- deps:: enrolment:: ws_protocol::`

```context
Cargo.toml
crates/htui-server/Cargo.toml
crates/htui-server/src/lib.rs
crates/htui-server/src/app.rs :: ServerState, router, serve, bearer_token
crates/htui-server/src/protocol.rs :: PROTOCOL_VERSION_HEADER
crates/htui-core/src/store/worker.rs :: RecorderStore, RelayStore, WorkerStore, WorkerHost
crates/htui-server/tests/it/enrolment.rs :: spawn_test_server
```

### T3: `RemoteWorkerStore` client (reconnect, bounded in-memory event buffer, lease self-fencing, all store traits)

- **Depends on**: `T2`
- **Files**: `crates/htui-server/src/ws_client.rs`, `crates/htui-server/src/remote_store.rs`, `crates/htui-server/src/remote_store/worker_store.rs`, `crates/htui-server/src/lib.rs`, `crates/htui-server/tests/it/remote_worker.rs`, `crates/htui-server/tests/it/main.rs`
- **Action**:
  (Read `crates/htui-server/src/ws_protocol.rs` and `crates/htui-server/src/rpc/types.rs` created in T2 via Gortex first.)
  1. Create `crates/htui-server/src/ws_client.rs`:
     - `RemoteWorkerConfig` (`Debug` redacting `worker_key`): `server_url: Url`, `worker_key: Zeroizing<String>`, `ca_cert: Option<PathBuf>`, `protocol_min: u16`, `protocol_max: u16`, `request_timeout: Duration` (default 30 s), `reconnect_base: Duration` (default 250 ms), `reconnect_max: Duration` (default 5 s), `max_buffered_events: usize` (default 8192), `max_buffered_bytes: usize` (default 16 MiB).
     - `RemoteConnectError` (`Tls`, `CaCert`, `Unauthorized`, `ProtocolMismatch`, `Transport`).
     - TLS client connector builder using `rustls::ClientConfig` (`ring` provider, native roots + optional `--ca-cert`, ALPN `vec![b"http/1.1".to_vec()]`), enforcing `validate_server_url` and converting `http://`→`ws://`, `https://`→`wss://` appending `/v1/ws`.
     - Background connection task managing:
       - Initial connect + `Hello` handshake (fast-fail on `401` / `426` / TLS / invalid CA).
       - Multiplexed request/response map (`id -> oneshot::Sender<Result<Value, StoreError>>`).
       - Automatic reconnect loop with capped exponential backoff; immediately stops and cancels `revoked_token` on `401`, `ServerPush::Revoked`, or WS Close `4401`.
       - `wake_notify: Arc<tokio::sync::Notify>` notified on `ServerPush::Wake` and on every reconnect.
       - Bounded in-memory `EventBuffer` (no disk spool, PRD D3 & CLEAN-2):
         - `append_events(fence, events)`: if step was previously marked fenced, return `Err(StoreError::Fenced { step })`; if connected, drain any buffered batches first then send; if disconnected or send fails with transport error, push into in-memory buffer (if within event/byte cap) and return `Ok(events.len())`, else `Err(StoreError::Unreachable("in-memory event buffer full while disconnected"))`.
         - On reconnect (and before `finish_step` / `set_step_usage`): drain buffered batches FIFO idempotently on `(run_step_id, seq)`; if any batch returns `StoreError::Fenced { step }`, record `step` as fenced and discard remaining buffered batches for that step.
         - `refresh_lease` NEVER buffers and fails immediately with `StoreError::Unreachable` while disconnected.
  2. Create `crates/htui-server/src/remote_store.rs` (+ `crates/htui-server/src/remote_store/worker_store.rs` so each file stays well under 1,500 lines):
     - `RemoteWorkerStore` (`Clone`, `Debug` redacting secrets) wrapping `Arc<RemoteClientInner>`.
     - Implements `RecorderStore`, `RelayStore`, `ComponentStore`, `DraftStore`, `WorkerStore`, `WorkerHost`, and `BoxHeartbeat`.
     - Public helpers: `connect(RemoteWorkerConfig)`, `box_id()`, `user_id()`, `protocol_version()`, `server_id()`, `wake_notify()`, `revoked_token()`, `is_connected()`, `buffered_event_count()`, `close()`.
     - Re-export in `crates/htui-server/src/lib.rs`.
  3. Create `crates/htui-server/tests/it/remote_worker.rs` (wired in `tests/it/main.rs`) covering:
     - Full round-trip over `ws://` and `wss://` (TLS): `box_info`, `this_user`, `queued_runs_on_box`, `claim_run`, `refresh_lease`, `append_events` idempotency, permission relay (`open_permission`/`permission`/`apply_permission`), `pending_commands`/`resolve_command`, `touch_box`.
     - Disconnect + in-memory event buffering + reconnect replay (D3): stop server mid-step, call `append_events` while disconnected, restart server on same port, verify buffered events drain in order with gapless `seq` and zero duplicates before `finish_step`.
     - Long disconnect + lease self-fencing (D3): drive `htui_orch::recover::heartbeat` against `RemoteWorkerStore` while server is down, verify `heartbeat` returns `Heartbeat::Expired` before the TTL lapses.
     - Active revocation kick: revoke credential while connected, verify `revoked_token` fires and reconnect stops permanently.
     - In-memory buffer cap: filling cap while disconnected returns `StoreError::Unreachable`.
- **Check**: `cargo test -p htui-server --all-features --lib && cargo test -p htui-server --all-features --test it remote_worker::`

```context
crates/htui-server/src/tls.rs :: validate_server_url, install_crypto_provider
crates/htui-orch/src/recover.rs :: heartbeat, LeaseTimes, Heartbeat
crates/htui-core/src/store/worker.rs :: RecorderStore, RelayStore, WorkerStore, WorkerHost
```

### T4: `htui worker` control-plane mode, `htui server` `htui_hint` wake bridge, Postgres E2E test, and docs

- **Depends on**: `T3`
- **Files**: `crates/htui/src/cli.rs`, `crates/htui/src/lib.rs`, `crates/htui/src/worker_cmd.rs`, `crates/htui/src/server_cmd.rs`, `crates/htui/tests/it/server_worker_pg.rs`, `crates/htui/tests/it/main.rs`, `docs/htui-server.md`
- **Action**:
  1. Update `crates/htui/src/cli.rs`:
     - Add control-plane flags to `WorkerArgs` (none reading env vars, all conflicting with `--dsn-stdin` and `--qdrant-key-stdin`):
       - `--enrolled` (connect to `htui server` using `enrolled.toml` + `WorkerKeyStore`)
       - `--server <URL>` (override control-plane URL)
       - `--key-file <PATH>` (`0600` bearer key file)
       - `--key-stdin` (read bearer key from one line of stdin)
       - `--ca-cert <PATH>` (custom CA PEM file for `https://`/`wss://`)
       - `--config-path <PATH>` (override `enrolled.toml` path)
     - Update existing `WorkerArgs` struct literal patterns in `cli.rs` tests and `server_cmd.rs::worker_enroll_refuses_parent_worker_flags`; add CLI parsing tests verifying conflict with `--dsn-stdin`/`--qdrant-key-stdin` and no env var reads.
     - Update `crates/htui/src/lib.rs` `WorkerAction::Enroll` parent-flag refusal guard to also refuse `--enrolled`, `--server`, `--key-file`, `--key-stdin`, `--ca-cert`, `--config-path` placed before `enroll`.
  2. Update `crates/htui/src/worker_cmd.rs`:
     - Detect control-plane mode (`args.is_enrolled_mode()` = any of `enrolled`, `server`, `key_file`, `key_stdin`, `ca_cert`, `config_path`).
     - Implement `serve_enrolled(args, shutdown)`:
       - Resolves `server_url` (`--server` or `EnrolledBoxConfig::load(&config_path)`), validates URL (`validate_server_url`), reads worker key via `WorkerKeyStore::resolve` (with stdin read on a dedicated OS thread raced against shutdown when `--key-stdin`, never reading a Postgres DSN).
       - Connects `RemoteWorkerStore::connect(...)` (mapping `Unauthorized` / `ProtocolMismatch` / `Tls` / `CaCert` to `WorkerExit::Refused`, exit 2).
       - Builds `McpHost::new(remote.clone())` + `LateStarter` + `LateRelayer` + `RunRuntime::<RemoteWorkerStore, Unaddressed>::production().with_role(Role::Worker).with_tool_host(Arc::new(tools)).with_coordinator_root(root)` with `KeyringInfisical` secret/component host (matching direct mode, minus Postgres DSN/Qdrant/worker_log pool).
       - Races `shutdown` against `remote.revoked_token().cancelled()` and drives `htui_worker::worker::run_with(remote.clone(), runtime, WorkerConfig::PRODUCTION, Some(remote.wake_notify()), stop_signal)`.
       - Closes `remote`; returns `Err(WorkerExit::Failed("worker credential was revoked by the control plane".to_owned()))` if revoked, else `Ok(())`.
  3. Update `crates/htui/src/server_cmd.rs`:
     - In `run_server`: create `let state = ServerState::new(pg.clone());`, spawn a background task calling `htui_store::hints::listen(pg, hint_tx, htui_store::hints::HINT_PROBE)` that forwards `Heard::Hint(_)` / `Heard::Listening` to `state.sessions.broadcast_wake(WakeKind::Hint)` until `token.cancelled()`, so Postgres `htui_hint` events wake connected enrolled workers immediately.
  4. Create `crates/htui/tests/it/server_worker_pg.rs` (wired in `crates/htui/tests/it/main.rs`):
     - Real Postgres 18 E2E test over `fresh_db()`: mint token → start live `htui server` with `htui_hint` wake bridge → `enroll_worker_with_reader` (`--key-file`) → connect `RemoteWorkerStore` with ZERO Postgres DSN → verify `box_info` returns enrolled box (not server's box), `touch_box` updates `executor_seen_at`, claim & append events & permission relay work end-to-end against Postgres → revoke credential via `revoke_worker_with_store` → verify active WS disconnects (`revoked_token` fires) and reconnect fails with `Unauthorized`.
  5. Update `docs/htui-server.md`: document M2 (`htui worker --enrolled` / `--server` / `--key-file` / `--key-stdin` / `--ca-cert`, `/v1/ws` WebSocket & `N-1` negotiation, server-down buffering & self-fencing D3, active-session revocation).
- **Check**: `cargo test -p htui --all-features --lib -- cli:: worker_cmd:: server_cmd:: && cargo test -p htui --all-features --test it -- server_cmd:: server_worker_pg::`

```context
crates/htui/src/cli.rs :: WorkerArgs, WorkerAction, EnrollArgs
crates/htui/src/lib.rs :: run
crates/htui/src/worker_cmd.rs :: serve, shutdown_signal
crates/htui/src/server_cmd.rs :: run_server, worker_enroll_refuses_parent_worker_flags
crates/htui-store/src/hints.rs :: listen, Heard, HINT_PROBE
crates/htui/tests/it/server_cmd.rs
```

## Validation

Targeted checks run once by the main thread after the lane lands (never `bash scripts/gate.sh` during an item run):
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-core --all-features --lib -- server:: worker::`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-core --all-features --test it server_store::`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-store --all-features --test it pg_server::`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-worker --all-features --lib`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-worker --all-features --test it deps::`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-server --all-features --lib && cargo test -p htui-server --all-features --test it`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui --all-features --lib -- cli:: worker_cmd:: server_cmd::`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui --all-features --test it -- server_cmd:: server_worker_pg::`
- Clippy (with and without `--all-features`), `cargo fmt --check`, and `cargo doc` on touched crates.
