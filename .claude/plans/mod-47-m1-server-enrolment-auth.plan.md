# Plan: MOD-47 M1 — Server core, enrolment & box-scoped auth

**Source PRD**: `.claude/prds/mod-47-htui-server.prd.md`
**Selected Milestone**: 1 — Server core, enrolment & box-scoped auth
**Complexity**: Medium-Large (new core trait + conformance, migration `0066`, `PgStore`, new `htui-server` crate, CLI verbs, operator docs)

## Summary

Milestone 1 delivers the stateless `htui server` control-plane foundation, single-use box enrolment,
and box-scoped bearer authentication without modifying `write_store.rs` or touching the SQLite
mirror. Operators can start `htui server run`, mint and revoke single-use enrolment tokens, enrol
remote worker boxes via `htui worker enroll` (receiving a server-minted `box_id`, an `enrolled`
target row, and a revocable opaque bearer key stored as a SHA-256 hash in Postgres), and verify or
revoke worker credentials immediately.

## Shared Decisions

- **Scope boundary (PRD D1, D6):** M1 covers server core, enrolment, and box-scoped auth only. The
  worker WebSocket dispatch/ingest protocol (M2), making `TargetKind::Enrolled` runnable in the
  engine/TUI (M3), TUI live relay (M4), and MOD-48 (manifest/secrets) are out of scope.
- **Narrow `ServerStore` trait (`crates/htui-core/src/store/server.rs`):** Mirrors `BundleStore`
  (`crates/htui-core/src/store/bundle.rs`). **NEVER modify `crates/htui-core/src/store/traits/write_store.rs`**
  (CLEAN-15 baseline at 3,713 lines, shrink-only). Every new/edited Rust file must stay `<= 3000` lines.
- **Online-only tables, no mirror churn:** `enrolment_token` and `worker_credential` live in
  Postgres only (`0066_server_enrolment.sql`). `MIRRORED_TABLES`, SQLite cache migrations, and
  `connection__confirm.snap` are untouched.
- **Runtime `sqlx::query` in `pg/server.rs`:** Use runtime `sqlx::query` / `sqlx::Row` (as
  `pg/bundle.rs` does on dynamic queries) rather than `sqlx::query!` macros so `.sqlx/` offline
  entries stay untouched; full SQL and concurrency behavior is pinned by `pg_server.rs` against
  real Postgres 18.
- **Secret hygiene (`R-STO-1`, `R-ID-7`):**
  - Raw enrolment tokens (`htui_et_<base64url 32B>`) and worker bearer keys
    (`htui_wk_<base64url 32B>`) come from OS CSPRNG (`getrandom`), are wrapped in `Zeroizing<String>`
    in memory, redacted in custom `Debug` impls (`missing_debug_implementations = "warn"`), never
    logged, and never accepted on CLI argv (`--token-stdin` only).
  - Postgres stores only 64-char lowercase SHA-256 hex hashes (`^[0-9a-f]{64}$`).
  - On headless boxes, `WorkerKeyStore` supports OS keyring (`service = "htui"`,
    `user = "worker-key"`), Linux `$CREDENTIALS_DIRECTORY/htui-worker-key`, a `0600` local file
    (atomic write; load refuses group/world-readable modes on Unix), and stdin.
- **Protocol versioning (`R-STO-5`):** `WORKER_PROTOCOL_MIN = 1`, `WORKER_PROTOCOL_MAX = 1`,
  `negotiate_protocol(client_min, client_max, server_min, server_max) -> Option<u16>` returns
  `Some(client_max.min(server_max))` when ranges overlap. Authenticated `/v1/*` routes require
  `X-Htui-Protocol-Version` and return `426 Upgrade Required` on unsupported versions.
- **TLS & bind policy (PRD D4):** Non-loopback bind addresses (`!addr.ip().is_loopback()`) are
  refused unless `--tls-cert` + `--tls-key` or `--behind-tls-proxy` is set. `EnrolClient` refuses
  `http://` URLs unless the host is loopback (`localhost`, `127.0.0.1`, `::1`). No private keys in
  git: TLS tests generate ephemeral localhost certs via `openssl` inside `tempfile::TempDir`.
- **Workspace lints & test rules:** `unsafe_code = "forbid"`, `missing_debug_implementations = "warn"`,
  `rustdoc` intra-doc link lints denied. Never write the four-letter Greek letter starting with `z`
  anywhere under `crates/` (`htui-agent/tests/extensibility.rs`). `htui-server` links no `ratatui`
  or `crossterm` (`tests/it/deps.rs`).
- **Exit codes:** `ServerExit::Refused(String)` exits `2` (never sent to Sentry);
  `ServerExit::Failed(String)` exits `1`.

## Verified Claims (Step 3.5 Fact-Check)

| Claim | Verdict | Evidence |
|---|---|---|
| Latest migration is `0065_coordinator_relays.sql`; next is `0066` | Verified | `ls crates/htui-store/migrations/` ends at `0065_coordinator_relays.sql` |
| Migration count pins `65` live in `connect.rs`, `migrations/connect.rs`, `migrations.rs` (`TABLES` 77) | Verified | Gortex `search(text:"Pending(65)")` & `read` of `migrations_apply_on_a_clean_database` |
| `write_store.rs` is the sole CLEAN-15 baseline entry (3713 lines) | Verified | `scripts/file-size-baseline.txt` line 6 |
| `target.kind` CHECK already allows `'enrolled'`; `box` has no `(user_id, hostname)` unique constraint | Verified | `0040_execution_targets.sql:29`, `0005_box_identity.sql:16` |
| `axum 0.8.9`, `hyper 1.11.1`, `hyper-util 0.1.20`, `tokio-rustls 0.26.5`, `rustls 0.23.45`, `rustls-pki-types 1.15.1`, `tower 0.5.3`, `subtle 2.6.1`, `base64 0.22.1`, `hex 0.4.3`, `getrandom 0.4.3`, `reqwest 0.13` are in `Cargo.lock` | Verified | `Cargo.lock` scan + `Cargo.toml` |
| `WorkerArgs` has 4 test pattern sites in `crates/htui/src/cli.rs` | Verified | Gortex `search(text:"Command::Worker")` lines 412, 421, 430, 605 |
| T1–T4 file sets are pairwise disjoint | Verified | Intersection across all four `- **Files**:` bullets is empty |
| `rustc` matches `rust-toolchain.toml` (`1.100.1`), `openssl` 3.6.2 available on host | Verified | `env -u RUSTUP_TOOLCHAIN rustc --version` (`1.100.1`); `openssl version` (`3.6.2`) |

## Tasks

### T1: Core server enrolment model, `ServerStore` trait, `MemStore`, and conformance suite

- **Depends on**: `none`
- **Files**: `crates/htui-core/src/model/ids.rs`, `crates/htui-core/src/model/server.rs`, `crates/htui-core/src/model/mod.rs`, `crates/htui-core/src/store/server.rs`, `crates/htui-core/src/store/server/conformance.rs`, `crates/htui-core/src/store/mem.rs`, `crates/htui-core/src/store/mem/server.rs`, `crates/htui-core/src/store/mod.rs`, `crates/htui-core/tests/it/server_store.rs`, `crates/htui-core/tests/it/main.rs`
- **Action**:
  1. Add `EnrolmentTokenId` and `WorkerCredentialId` to `id_newtype!` in `crates/htui-core/src/model/ids.rs`.
  2. Create `crates/htui-core/src/model/server.rs` and export `pub mod server;` + re-exports in `model/mod.rs`:
     - Constants & version negotiation:
       - `pub const WORKER_PROTOCOL_MIN: u16 = 1;`
       - `pub const WORKER_PROTOCOL_MAX: u16 = 1;`
       - `pub const fn negotiate_protocol(client_min: u16, client_max: u16, server_min: u16, server_max: u16) -> Option<u16>`
       - `pub fn is_sha256_hex(s: &str) -> bool` (64 chars, ASCII lowercase hex `'0'..='9' | 'a'..='f'`).
     - Structs (`Debug, Clone, PartialEq, Eq, Serialize, Deserialize`):
       - `EnrolmentTokenRecord { id: EnrolmentTokenId, label: String, expires_at: DateTime<Utc>, consumed_at: Option<DateTime<Utc>>, consumed_by_box_id: Option<BoxId>, revoked_at: Option<DateTime<Utc>>, created_by: UserId, created_at: DateTime<Utc> }`
       - `NewEnrolmentToken { id: EnrolmentTokenId, token_hash: String, label: String, expires_at: DateTime<Utc>, created_by: UserId }` (hash checked via `is_sha256_hex`)
       - `EnrolWorkerRequest { token_hash: String, worker_key_hash: String, hostname: String, os_family: OsFamily, os_version: String, arch: String, cpu: String, ram_mb: Option<i32>, gpu_present: bool, gpu_vendor: Option<String>, htui_version: String, target_name: Option<String>, machine_fingerprint: Option<String> }`
       - `EnrolledWorker { box_id: BoxId, target_id: TargetId, target_name: String, credential_id: WorkerCredentialId, hostname: String, os_family: OsFamily, htui_version: String, enrolled_at: DateTime<Utc>, last_used_at: Option<DateTime<Utc>>, revoked_at: Option<DateTime<Utc>> }`
       - `AuthenticatedWorker { credential_id: WorkerCredentialId, box_id: BoxId, user_id: UserId, hostname: String }`
     - Shared refusal-sentence helpers (matching `bundle.rs` style): `invalid_sha256_hash()`, `enrolment_token_invalid()`, `enrolment_token_expired()`, `enrolment_token_consumed()`, `enrolment_token_revoked()`, `enrolment_hostname_empty()`.
  3. Create `crates/htui-core/src/store/server.rs` (export `pub mod server;` in `store/mod.rs`) with `#[cfg(feature = "test-support")] pub mod conformance;` and `pub trait ServerStore: Send + Sync` (methods return `impl Future<Output = Result<T>> + Send`):
     - `fn create_enrolment_token(&self, new: NewEnrolmentToken) -> impl Future<Output = Result<EnrolmentTokenRecord>> + Send;`
     - `fn list_enrolment_tokens(&self) -> impl Future<Output = Result<Vec<EnrolmentTokenRecord>>> + Send;`
     - `fn revoke_enrolment_token(&self, id: EnrolmentTokenId) -> impl Future<Output = Result<bool>> + Send;` (`NotFound("enrolment_token")` if missing; `Ok(false)` if already consumed or revoked; `Ok(true)` if newly revoked)
     - `fn redeem_enrolment_token(&self, req: EnrolWorkerRequest) -> impl Future<Output = Result<EnrolledWorker>> + Send;` (validates hashes + non-empty hostname; checks token exists, not revoked, not consumed, `expires_at > now`; marks token consumed; inserts `box` row with `kind = Machine`, `settings = {"executor": "worker"}`, `user_id = token.created_by`; inserts `target` row with `kind = TargetKind::Enrolled`, `box_id = Some(box_id)`, `locator = json!({})`, name = `target_name` trimmed or `hostname`, disambiguating duplicate names with `<base> (<8 hex of box_id>)`; inserts `worker_credential` row; returns `EnrolledWorker`)
     - `fn authenticate_worker(&self, worker_key_hash: &str) -> impl Future<Output = Result<Option<AuthenticatedWorker>>> + Send;` (validates hash format or returns `Constraint`; returns `Some` only when `revoked_at IS NULL`, updating `worker_credential.last_used_at` and `box.last_seen_at`; `None` for unknown/revoked)
     - `fn list_enrolled_workers(&self) -> impl Future<Output = Result<Vec<EnrolledWorker>>> + Send;`
     - `fn revoke_worker_credential(&self, id: WorkerCredentialId) -> impl Future<Output = Result<bool>> + Send;` (`NotFound("worker_credential")` if missing; `Ok(false)` if already revoked; `Ok(true)` if newly revoked)
     - `fn revoke_box_credentials(&self, box_id: BoxId) -> impl Future<Output = Result<u64>> + Send;` (returns count of newly revoked active credentials for `box_id`; `0` if none active)
  4. Implement `ServerStore` for `MemStore` in `crates/htui-core/src/store/mem/server.rs` (adding `enrolment_tokens` and `worker_credentials` maps to `State` in `store/mem.rs`).
  5. Write `crates/htui-core/src/store/server/conformance.rs` (`SERVER_CASES`, `run_server_case`, `run_all_server`) and `crates/htui-core/tests/it/server_store.rs` (wired in `crates/htui-core/tests/it/main.rs`) plus unit tests in `model/server.rs` (`negotiate_protocol` including `N-1`, `is_sha256_hex`).
- **Check**: `cargo test -p htui-core --all-features --lib -- server:: && cargo test -p htui-core --all-features --test it server_store::`

```context
crates/htui-core/src/model/ids.rs :: id_newtype
crates/htui-core/src/store/bundle.rs :: BundleStore
crates/htui-core/src/store/mem.rs :: MemStore
crates/htui-core/tests/it/bundle_store.rs
```

### T2: Migration `0066_server_enrolment.sql`, `PgStore` `ServerStore`, and Postgres tests/pins

- **Depends on**: `T1`
- **Files**: `crates/htui-store/migrations/0066_server_enrolment.sql`, `crates/htui-store/src/pg/server.rs`, `crates/htui-store/src/pg/mod.rs`, `crates/htui-store/tests/it/pg_server.rs`, `crates/htui-store/tests/it/main.rs`, `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/migrations/connect.rs`, `crates/htui-store/tests/it/connect.rs`
- **Action**:
  1. Create `crates/htui-store/migrations/0066_server_enrolment.sql`:
     - `CREATE TABLE enrolment_token`: `id UUID PRIMARY KEY`, `token_hash TEXT NOT NULL UNIQUE CHECK (token_hash ~ '^[0-9a-f]{64}$')`, `label TEXT NOT NULL DEFAULT ''`, `expires_at TIMESTAMPTZ NOT NULL`, `consumed_at TIMESTAMPTZ`, `consumed_by_box_id UUID REFERENCES box(id) ON DELETE RESTRICT`, `revoked_at TIMESTAMPTZ`, `created_by UUID NOT NULL REFERENCES app_user(id)`, `created_at TIMESTAMPTZ NOT NULL DEFAULT now()`, `CONSTRAINT chk_enrolment_consumed_pair CHECK ((consumed_at IS NULL) = (consumed_by_box_id IS NULL))`, `CONSTRAINT chk_enrolment_not_both CHECK (NOT (consumed_at IS NOT NULL AND revoked_at IS NOT NULL))`.
     - `CREATE TABLE worker_credential`: `id UUID PRIMARY KEY`, `box_id UUID NOT NULL REFERENCES box(id) ON DELETE RESTRICT`, `target_id UUID NOT NULL REFERENCES target(id) ON DELETE RESTRICT`, `key_hash TEXT NOT NULL UNIQUE CHECK (key_hash ~ '^[0-9a-f]{64}$')`, `created_at TIMESTAMPTZ NOT NULL DEFAULT now()`, `last_used_at TIMESTAMPTZ`, `revoked_at TIMESTAMPTZ`.
     - `CREATE UNIQUE INDEX uq_worker_credential_active_box ON worker_credential (box_id) WHERE revoked_at IS NULL;` and helpful indexes on `(expires_at)` / `(box_id)`.
     - Add `COMMENT ON TABLE` and `COMMENT ON COLUMN` on both tables and all columns.
  2. Implement `ServerStore for PgStore` in `crates/htui-store/src/pg/server.rs` (wired via `mod server;` in `pg/mod.rs`) using runtime `sqlx::query` / `sqlx::Row` (no `sqlx::query!` macros):
     - `redeem_enrolment_token`: single transaction using `SELECT ... FROM enrolment_token WHERE token_hash = $1 FOR UPDATE`, checking `clock_timestamp()` for expiry, inserting `box` (`settings = '{"executor":"worker"}'::jsonb`), inserting `target` (`kind = 'enrolled'`, savepoint retry on `uq_target_name` conflict using `<base> (<8 hex>)`), inserting `worker_credential`, updating `enrolment_token`, committing.
     - `authenticate_worker`: validate hash format first; `UPDATE worker_credential SET last_used_at = clock_timestamp() WHERE key_hash = $1 AND revoked_at IS NULL RETURNING id, box_id, target_id`, then update `box.last_seen_at = clock_timestamp()` and join/read `user_id, hostname`.
  3. Create `crates/htui-store/tests/it/pg_server.rs` (wired in `tests/it/main.rs`) running every `SERVER_CASES` case over `fresh_db()` + `concurrent_redemption_allows_exactly_one_winner` spawning two `tokio::join!` `redeem_enrolment_token` calls on the same token.
  4. Update migration pins from `65` to `66` (and `TABLES` 77 to 79, adding `"enrolment_token"`, `"worker_credential"`) in `crates/htui-store/tests/it/migrations.rs`, `crates/htui-store/tests/it/migrations/connect.rs`, and `crates/htui-store/tests/it/connect.rs`.
- **Check**: `cargo test -p htui-store --all-features --test it -- pg_server:: migrations:: connect::`

```context
crates/htui-store/migrations/0040_execution_targets.sql
crates/htui-store/migrations/0047_box_local_target.sql
crates/htui-store/src/pg/mod.rs :: PgStore::register_box
crates/htui-store/tests/it/pg_bundles.rs
crates/htui-store/tests/it/migrations.rs :: migrations_apply_on_a_clean_database
crates/htui-store/tests/it/connect.rs :: start_reports_the_pending_count_over_a_bare_database
crates/htui-store/tests/it/migrations/connect.rs :: a_headless_connect_never_migrates, applying_migrations_raises_the_target_and_never_lowers_it
```

### T3: New ratatui-free `htui-server` crate (crypto, TLS/bind policy, HTTP router, client, worker key store)

- **Depends on**: `T1, T2`
- **Files**: `Cargo.toml`, `crates/htui-server/Cargo.toml`, `crates/htui-server/src/lib.rs`, `crates/htui-server/src/crypto.rs`, `crates/htui-server/src/tls.rs`, `crates/htui-server/src/protocol.rs`, `crates/htui-server/src/app.rs`, `crates/htui-server/src/client.rs`, `crates/htui-server/src/key_store.rs`, `crates/htui-server/tests/it/main.rs`, `crates/htui-server/tests/it/deps.rs`, `crates/htui-server/tests/it/enrolment.rs`
- **Action**:
  1. Update root `Cargo.toml`: add `"crates/htui-server"` to `[workspace] members`, add `htui-server = { path = "crates/htui-server" }` and workspace deps for already-locked crates (`axum = "0.8.9"`, `hyper = "1.11"`, `hyper-util = { version = "0.1", features = ["tokio", "server-auto", "http1", "http2"] }`, `tokio-rustls = "0.26"`, `rustls-pki-types = "1.15"`, `tower = "0.5"`, `subtle = "2.6"`, `base64 = "0.22"`, `getrandom = "0.4"`, `hex = "0.4"`). Keep `reqwest` matching workspace `Cargo.toml` (`rustls-no-provider`, etc.) — verify `cargo tree -p htui-server -e normal` has no `ratatui`/`crossterm` and offline build works cleanly.
  2. Create `crates/htui-server`:
     - `crypto.rs`: `generate_enrolment_token() -> Result<Zeroizing<String>, CryptoError>` (`htui_et_` + 32 random bytes base64url-nopad), `generate_worker_key() -> Result<Zeroizing<String>, CryptoError>` (`htui_wk_` + 32 random bytes base64url-nopad), `sha256_hex(&str) -> String`, `constant_time_eq(&[u8], &[u8]) -> bool`.
     - `tls.rs`: `TlsMode { LoopbackPlain, BehindProxy, Direct { cert_path: PathBuf, key_path: PathBuf } }`, `validate_bind(addr: SocketAddr, mode: &TlsMode) -> Result<(), TlsError>` (refuses non-loopback `LoopbackPlain`, verifies `cert_path`/`key_path` exist/loadable), `load_tls_acceptor(cert, key) -> Result<TlsAcceptor, TlsError>` (ensures ring CryptoProvider installed once), `validate_server_url(url: &Url) -> Result<(), TlsError>` (requires `https` for non-loopback; allows `http` only for `localhost`/`127.0.0.1`/`::1`).
     - `protocol.rs`: `PROTOCOL_VERSION_HEADER = "x-htui-protocol-version"`, `HealthResponse`, `EnrollRequest`, `EnrollResponse` (with custom `Debug` redacting `worker_key`!), `WhoamiResponse`, `ErrorBody`, `parse_protocol_header`.
     - `app.rs`: `ServerState<S>` (`Debug` impl), `router(state)` with:
       - `GET /healthz` -> `200 OK` JSON `{ status: "ok", protocol_min, protocol_max }`
       - `POST /v1/enroll` -> validates request protocol version (`426` if unsupported) and raw token -> hashes token, generates fresh `worker_key`, calls `store.redeem_enrolment_token`, returns `201 Created` `EnrollResponse` (`401`/`409`/`400` on invalid/expired/consumed/revoked)
       - `GET /v1/whoami` -> checks `X-Htui-Protocol-Version` (`426` if missing/unsupported), extracts `Authorization: Bearer <key>`, hashes and calls `store.authenticate_worker` -> `200 OK` `WhoamiResponse` or `401 Unauthorized`
       - `serve(listener, tls, router, shutdown)`: plain `axum::serve` or `tokio_rustls` + `hyper_util::server::conn::auto::Builder` accepting connections with graceful shutdown.
     - `client.rs`: `EnrolClient` (wraps `reqwest::Client`, validates `validate_server_url`, optional custom CA PEM file, sends `X-Htui-Protocol-Version` header), methods `healthz()`, `enroll(&EnrollRequest)`, `whoami(&str)`.
     - `key_store.rs`: `WorkerKeyStore` (OS keyring `service = "htui"`, `user = "worker-key"`, Linux `$CREDENTIALS_DIRECTORY/htui-worker-key`, `0600` file `save_key_file` / `load_key_file` refusing `mode & 0o077 != 0` on Unix, stdin reader), and `EnrolledBoxConfig` (`server_url`, `box_id`, `target_id`) TOML read/write.
  3. Tests: `tests/it/deps.rs`, unit tests in `crypto.rs`, `tls.rs`, `protocol.rs`, `key_store.rs`, and `tests/it/enrolment.rs` covering HTTP + real `https://` TLS (using ephemeral `openssl` localhost cert in `TempDir`), replay refusal, expired/revoked token, revoked worker key (`401`), bad protocol version (`426`), bind/URL refusals.
- **Check**: `cargo test -p htui-server --all-features --lib && cargo test -p htui-server --all-features --test it`

```context
Cargo.toml
crates/htui-worker/Cargo.toml
crates/htui-worker/tests/it/deps.rs
crates/htui-store/src/secret.rs :: headless_dsn
```

### T4: `htui server` & `htui worker enroll` CLI integration, exit codes, and operator docs

- **Depends on**: `T2, T3`
- **Files**: `crates/htui/Cargo.toml`, `crates/htui/src/cli.rs`, `crates/htui/src/server_cmd.rs`, `crates/htui/src/lib.rs`, `crates/htui/src/main.rs`, `crates/htui/tests/it/server_cmd.rs`, `crates/htui/tests/it/main.rs`, `docs/htui-server.md`
- **Action**:
  1. Add `htui-server = { workspace = true }` to `crates/htui/Cargo.toml`.
  2. Update `crates/htui/src/cli.rs`:
     - Add `Command::Server(ServerArgs)` with `ServerAction::{Run(ServerRunArgs), Token(TokenCommand), Worker(ServerWorkerCommand)}` implementing:
       - `htui server run [--bind 127.0.0.1:7433] [--tls-cert PATH] [--tls-key PATH] [--behind-tls-proxy] [--pool-size N] [--dsn-stdin]`
       - `htui server token create [--label TEXT] [--ttl-minutes 60] [--dsn-stdin] [--json]`
       - `htui server token list [--dsn-stdin] [--json]`
       - `htui server token revoke <TOKEN_ID> [--dsn-stdin] [--json]`
       - `htui server worker list [--dsn-stdin] [--json]`
       - `htui server worker revoke <ID> [--dsn-stdin] [--json]` (matches `WorkerCredentialId` or `BoxId`!)
     - Add `#[command(subcommand)] pub action: Option<WorkerAction>` to `WorkerArgs` with `WorkerAction::Enroll(EnrollArgs)` (`--server <URL> [--token-stdin] [--target-name NAME] [--key-file PATH] [--ca-cert PATH] [--json]`). Update the 4 existing `WorkerArgs` struct patterns in `cli.rs` tests and add parsing tests for all new subcommands.
  3. Create `crates/htui/src/server_cmd.rs`:
     - `pub enum ServerExit { Refused(String), Failed(String) }` (`Refused` -> code 2, `Failed` -> code 1).
     - `run_server(args, log)`: validates bind/TLS policy before DB connect, installs tracing (stderr or `--log`), signal handlers (SIGINT/SIGTERM), connects via `PgStore::connect_headless` (`R-STO-5` strict schema enforcement), logs `htui server ready`, serves until signal.
     - `run_server_command(args, log)`: dispatches `run`, `token ...`, `worker ...`.
     - `run_worker_enroll(args)`: reads single-use token from stdin (refuses empty), calls `EnrolClient::enroll`, persists worker key (`--key-file` with `0600` or OS keyring) and non-secret `EnrolledBoxConfig`, prints JSON or concise human summary.
  4. Wire `Command::Server` and `WorkerArgs { action: Some(WorkerAction::Enroll(_)), .. }` in `crates/htui/src/lib.rs` (before TUI/logging init, matching `Command::Worker`), and wire `ServerExit` into `crates/htui/src/main.rs::exit_code` and Sentry skip (with unit test).
  5. Create `crates/htui/tests/it/server_cmd.rs` (wired in `tests/it/main.rs`): end-to-end tests against `fresh_db()` / `bare_db()` covering pending-schema refusal (exit 2), non-loopback bind without TLS refusal (exit 2), token create -> live loopback server -> worker enroll (`--key-file`) -> `whoami` -> worker revoke -> `whoami` 401.
  6. Write `docs/htui-server.md`: operator guide for M1 (`htui server run`, TLS / reverse proxy, token management, `htui worker enroll`, revocation, exit codes).
- **Check**: `cargo test -p htui --all-features --lib -- cli:: server_cmd:: && cargo test -p htui --all-features --test it server_cmd::`

```context
crates/htui/src/cli.rs :: Command, WorkerArgs
crates/htui/src/worker_cmd.rs :: WorkerExit, run, connect
crates/htui/src/lib.rs :: run
crates/htui/src/main.rs :: exit_code
```

## Validation

Targeted checks run once by the main thread after the lane lands (never `bash scripts/gate.sh` during an item run):
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-core --all-features --lib -- server::`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-core --all-features --test it server_store::`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-store --all-features --test it -- pg_server:: migrations:: connect::`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui-server --all-features --lib && cargo test -p htui-server --all-features --test it`
- `set -a; . ./.env; set +a; env -u RUSTUP_TOOLCHAIN cargo test -p htui --all-features --lib -- cli:: server_cmd:: && cargo test -p htui --all-features --test it server_cmd::`
- Clippy (with and without `--all-features`), `cargo fmt --check`, and `cargo doc` on touched crates.
