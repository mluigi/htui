//! `htui server` control-plane and `htui worker enroll` command implementation (MOD-47 M1).
//!
//! Exit codes mirror `htui worker` (`worker_cmd`):
//! - `0`: clean shutdown (`SIGINT`/`SIGTERM`) or completed management command.
//! - `1`: runtime failure after startup ([`ServerExit::Failed`]).
//! - `2`: startup or CLI refusal ([`ServerExit::Refused`]), never reported to Sentry.

use core::fmt;
use std::future::Future;
use std::io::BufRead;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use chrono::{Duration, Utc};
use htui_core::model::{
    BoxId, EnrolmentTokenId, NewEnrolmentToken, OsFamily, TargetId, UserId, WORKER_PROTOCOL_MAX,
    WORKER_PROTOCOL_MIN, WorkerCredentialId,
};
use htui_core::store::{ServerStore, StoreError};
use htui_server::{
    EnrolClient, EnrollRequest, EnrolledBoxConfig, ServerState, SessionRegistry, TlsAcceptor,
    TlsMode, WakeKind, WorkerKeyStore, generate_enrolment_token, prepare_tls, router, serve,
    sha256_hex, validate_server_url,
};
use htui_store::connect;
use htui_store::identity;
use htui_store::pg::{CONNECT_TIMEOUT, PgStore, PoolSize};
use htui_store::secret::{self, DsnSources};
use serde::{Serialize, Serializer};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use url::Url;
use zeroize::Zeroizing;

use crate::cli::{
    EnrollArgs, ServerAction, ServerArgs, ServerRunArgs, ServerWorkerAction, ServerWorkerListArgs,
    ServerWorkerRevokeArgs, TokenAction, TokenCreateArgs, TokenListArgs, TokenRevokeArgs,
};
use crate::concepts;

/// Enrolled box metadata filename stored inside the box's htui config root by default.
pub const ENROLLED_CONFIG_FILE: &str = "enrolled.toml";

/// Maximum allowed enrolment token lifetime in minutes (1 year).
pub const MAX_TOKEN_TTL_MINUTES: i64 = 525_600;

/// How `htui server` or `htui worker enroll` exits on error: mapped to process exit code in `main`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerExit {
    /// Exit 2: invalid flags/URL/ID, unsafe plaintext non-loopback bind, pending DB schema, or missing target.
    Refused(String),
    /// Exit 1: runtime failure after startup (listener or unexpected store error).
    Failed(String),
}

impl ServerExit {
    /// Returns `2` for a startup/operator refusal and `1` for a runtime failure.
    #[must_use]
    pub const fn code(&self) -> u8 {
        match self {
            Self::Refused(_) => 2,
            Self::Failed(_) => 1,
        }
    }
}

impl fmt::Display for ServerExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(msg) | Self::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ServerExit {}

/// Dispatches `htui server ...`.
///
/// # Errors
///
/// [`ServerExit::Refused`] (code 2) or [`ServerExit::Failed`] (code 1).
pub async fn run(args: ServerArgs, log: Option<&Path>) -> Result<(), ServerExit> {
    match args.action {
        ServerAction::Run(run_args) => run_server(run_args, log).await,
        ServerAction::Token(cmd) => {
            init_stderr_tracing(log)?;
            run_token_command(cmd.action).await
        }
        ServerAction::Worker(cmd) => {
            init_stderr_tracing(log)?;
            run_worker_mgmt_command(cmd.action).await
        }
    }
}

/// Dispatches `htui worker enroll ...`.
///
/// Resolves URL, CA certificate, and config destination *before* reading stdin or hitting the
/// server, and reads stdin on a dedicated OS thread so no Tokio thread blocks.
///
/// # Errors
///
/// [`ServerExit::Refused`] (code 2) or [`ServerExit::Failed`] (code 1).
pub async fn run_worker_enroll(args: EnrollArgs, log: Option<&Path>) -> Result<(), ServerExit> {
    init_stderr_tracing(log)?;
    let (client, config_path) = resolve_enroll_setup(&args, None)?;
    let token = read_enrolment_token_apart(args.token_stdin).await?;
    let result = enroll_worker_with_token(&args, token, client, config_path, |key| {
        WorkerKeyStore::save_keyring(key)
    })
    .await?;
    print_enroll_output(&result, args.json)
}

/// Validates TLS flags and resolves [`TlsMode`].
///
/// Refuses partial `--tls-cert`/`--tls-key` pairs and refuses combining direct TLS flags with
/// `--behind-tls-proxy`.
///
/// # Errors
///
/// [`ServerExit::Refused`] on contradictory or incomplete TLS flags.
pub fn resolve_tls_mode(
    tls_cert: Option<&PathBuf>,
    tls_key: Option<&PathBuf>,
    behind_tls_proxy: bool,
) -> Result<TlsMode, ServerExit> {
    match (tls_cert, tls_key, behind_tls_proxy) {
        (Some(_), _, true) | (_, Some(_), true) => Err(ServerExit::Refused(
            "cannot combine --behind-tls-proxy with --tls-cert or --tls-key".to_owned(),
        )),
        (Some(_), None, false) | (None, Some(_), false) => Err(ServerExit::Refused(
            "both --tls-cert and --tls-key must be provided together".to_owned(),
        )),
        (Some(cert), Some(key), false) => Ok(TlsMode::Direct {
            cert_path: cert.clone(),
            key_path: key.clone(),
        }),
        (None, None, true) => Ok(TlsMode::BehindProxy),
        (None, None, false) => Ok(TlsMode::LoopbackPlain),
    }
}

/// Connects to Postgres as a headless control-plane host, enforcing `R-STO-5` strict schema version.
///
/// # Errors
///
/// [`ServerExit::Refused`] when machine identity cannot be loaded/written, Postgres refuses the
/// connection, or migrations are pending / ahead of this binary.
pub async fn connect_headless_with_dsn(
    dsn: &str,
    root: &Path,
    pool: PoolSize,
) -> Result<PgStore, ServerExit> {
    let presented =
        identity::load_or_mint(root).map_err(|err| ServerExit::Refused(err.to_string()))?;
    let pg = PgStore::connect_headless(dsn, &presented, CONNECT_TIMEOUT, pool)
        .await
        .map_err(|err| ServerExit::Refused(format!("{:#}", concepts::headless_refusal(err))))?;
    connect::persist_registration(root, &presented, &pg)
        .map_err(|err| ServerExit::Refused(err.to_string()))?;
    Ok(pg)
}

/// Validates `addr` + `tls_mode` once and returns an [`Option<TlsAcceptor>`] ready for [`bind_listener`].
///
/// # Errors
///
/// [`ServerExit::Refused`] if bind policy or TLS PEM loading fails.
pub fn prepare_server_tls(
    addr: SocketAddr,
    tls_mode: &TlsMode,
) -> Result<Option<TlsAcceptor>, ServerExit> {
    prepare_tls(addr, tls_mode).map_err(|err| ServerExit::Refused(err.to_string()))
}

/// Binds a TCP listener at `addr` paired with a preloaded TLS acceptor.
///
/// # Errors
///
/// [`ServerExit::Failed`] if TCP socket binding fails.
pub async fn bind_listener(
    addr: SocketAddr,
    tls: Option<TlsAcceptor>,
) -> Result<(TcpListener, Option<TlsAcceptor>), ServerExit> {
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|err| ServerExit::Failed(format!("failed to bind {addr}: {err}")))?;
    Ok((listener, tls))
}

async fn run_server(args: ServerRunArgs, log: Option<&Path>) -> Result<(), ServerExit> {
    // Validate TLS & bind policy and load PEM files once before installing tracing or touching
    // Postgres, so an unsafe non-loopback plaintext bind or bad cert fails fast with exit 2.
    let tls_mode = resolve_tls_mode(
        args.tls_cert.as_ref(),
        args.tls_key.as_ref(),
        args.behind_tls_proxy,
    )?;
    let tls_acceptor = prepare_server_tls(args.bind, &tls_mode)?;

    init_stderr_tracing(log)?;

    let shutdown_sig = shutdown_signal().map_err(|err| {
        ServerExit::Refused(format!("the signal handlers could not be installed: {err}"))
    })?;
    let token = CancellationToken::new();
    let signal_token = token.clone();
    tokio::spawn(async move {
        shutdown_sig.await;
        signal_token.cancel();
    });

    let pool = PoolSize::clamped(args.pool_size);
    let dsn = tokio::select! {
        biased;
        () = token.cancelled() => {
            tracing::info!("htui server stopped before it was ready");
            return Ok(());
        }
        res = read_dsn_apart(args.dsn_stdin) => res?,
    };
    let root = identity::config_root().map_err(|err| ServerExit::Refused(err.to_string()))?;
    let pg = tokio::select! {
        biased;
        () = token.cancelled() => {
            tracing::info!("htui server stopped before it was ready");
            return Ok(());
        }
        res = connect_headless_with_dsn(&dsn, &root, pool) => res?,
    };
    drop(dsn);

    let (listener, tls) = bind_listener(args.bind, tls_acceptor).await?;
    let bound_addr = listener
        .local_addr()
        .map_err(|err| ServerExit::Failed(format!("failed to read bound address: {err}")))?;

    tracing::info!(
        bind = %bound_addr,
        tls = ?tls.is_some(),
        behind_proxy = matches!(tls_mode, TlsMode::BehindProxy),
        "htui server ready"
    );

    let state = ServerState::new(pg.clone()).with_shutdown(token.clone());
    let (hint_listener, hint_forwarder) =
        spawn_hint_bridge(pg, state.sessions.clone(), token.clone());

    let serve_res = serve(listener, tls, router(state), token.clone())
        .await
        .map_err(|err| ServerExit::Failed(format!("htui server listener error: {err}")));
    token.cancel();
    let _ = tokio::join!(hint_listener, hint_forwarder);
    serve_res?;

    tracing::info!("htui server stopped");
    Ok(())
}

/// Bridges Postgres `LISTEN htui_hint` wake notifications onto connected WebSocket worker
/// sessions (MOD-47 M2).
///
/// Broadcasts [`WakeKind::Hint`] on [`htui_store::hints::Heard::Listening`] (so connected workers
/// catch up after any missed window) and on each [`htui_store::hints::Heard::Hint`], exiting cleanly
/// once `shutdown` cancels.
pub fn spawn_hint_bridge(
    pg: PgStore,
    sessions: SessionRegistry,
    shutdown: CancellationToken,
) -> (tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let listen_shutdown = shutdown.clone();
    let listener = tokio::spawn(async move {
        tokio::select! {
            () = listen_shutdown.cancelled() => {}
            () = htui_store::hints::listen(pg, tx, htui_store::hints::HINT_PROBE) => {}
        }
    });
    let forwarder = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break,
                msg = rx.recv() => match msg {
                    Some(
                        htui_store::hints::Heard::Listening | htui_store::hints::Heard::Hint(_),
                    ) => {
                        let _ = sessions.broadcast_wake(WakeKind::Hint);
                    }
                    Some(htui_store::hints::Heard::Lost(why)) => {
                        tracing::debug!(%why, "htui server hint listener lost connection");
                    }
                    None => break,
                }
            }
        }
    });
    (listener, forwarder)
}

fn serialize_zeroizing<S: Serializer>(
    val: &Zeroizing<String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(val.as_str())
}

/// Output produced by [`create_token_with_store`]; holds raw token inside [`Zeroizing`].
#[derive(Clone, Serialize)]
pub struct TokenCreateOutput {
    /// Minted token UUID.
    pub id: EnrolmentTokenId,
    /// Single-use raw bearer enrolment token (`htui_et_...`), printed once and zeroized on drop.
    #[serde(serialize_with = "serialize_zeroizing")]
    pub token: Zeroizing<String>,
    /// Operator-provided label.
    pub label: String,
    /// RFC3339 expiration timestamp.
    pub expires_at: chrono::DateTime<Utc>,
}

impl fmt::Debug for TokenCreateOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenCreateOutput")
            .field("id", &self.id)
            .field("token", &"[REDACTED]")
            .field("label", &self.label)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Output produced by [`revoke_worker_with_store`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RevokeWorkerOutput {
    /// Input UUID string that was revoked.
    pub id: String,
    /// Whether the UUID matched a `"credential"` or a `"box"`.
    pub kind: &'static str,
    /// Number of credentials revoked (1 for a credential ID, >=1 for a box ID).
    pub revoked_count: u64,
}

/// Non-secret summary emitted by [`enroll_worker_with_reader`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnrollOutput {
    /// Negotiated worker protocol version.
    pub protocol_version: u16,
    /// Server-minted `box.id`.
    pub box_id: BoxId,
    /// Bound `target.id`.
    pub target_id: TargetId,
    /// Unique `target.name`.
    pub target_name: String,
    /// Active `worker_credential.id`.
    pub credential_id: WorkerCredentialId,
    /// Where the revocable worker bearer key was persisted (`"key-file"` or `"keyring"`).
    pub key_storage: &'static str,
    /// Path where non-secret `enrolled.toml` metadata was written.
    pub config_path: PathBuf,
}

/// Validates `--ttl-minutes` and returns a safe expiration timestamp.
///
/// # Errors
///
/// [`ServerExit::Refused`] if `ttl_minutes` is `< 1`, exceeds [`MAX_TOKEN_TTL_MINUTES`], or overflows.
pub fn compute_token_expiry(ttl_minutes: i64) -> Result<chrono::DateTime<Utc>, ServerExit> {
    if !(1..=MAX_TOKEN_TTL_MINUTES).contains(&ttl_minutes) {
        return Err(ServerExit::Refused(format!(
            "--ttl-minutes must be between 1 and {MAX_TOKEN_TTL_MINUTES}"
        )));
    }
    let delta = Duration::try_minutes(ttl_minutes).ok_or_else(|| {
        ServerExit::Refused(format!(
            "--ttl-minutes {ttl_minutes} exceeds supported range"
        ))
    })?;
    Utc::now().checked_add_signed(delta).ok_or_else(|| {
        ServerExit::Refused(format!(
            "--ttl-minutes {ttl_minutes} overflows timestamp range"
        ))
    })
}

/// Mints a single-use enrolment token in `store` and returns its one-time raw string + metadata.
///
/// # Errors
///
/// [`ServerExit::Refused`] if `ttl_minutes` is invalid or store constraints fail;
/// [`ServerExit::Failed`] on store backend errors.
pub async fn create_token_with_store<S>(
    store: &S,
    label: String,
    ttl_minutes: i64,
    created_by: UserId,
) -> Result<TokenCreateOutput, ServerExit>
where
    S: ServerStore + ?Sized,
{
    let expires_at = compute_token_expiry(ttl_minutes)?;
    let raw = generate_enrolment_token()
        .map_err(|err| ServerExit::Failed(format!("failed to generate enrolment token: {err}")))?;
    let token_hash = sha256_hex(&raw);
    let id = EnrolmentTokenId::new();
    let rec = store
        .create_enrolment_token(NewEnrolmentToken {
            id,
            token_hash,
            label,
            expires_at,
            created_by,
        })
        .await
        .map_err(map_store_err)?;
    Ok(TokenCreateOutput {
        id: rec.id,
        token: raw,
        label: rec.label,
        expires_at: rec.expires_at,
    })
}

/// Lists stored enrolment tokens via `store`.
///
/// # Errors
///
/// [`ServerExit`] on store failures.
pub async fn list_tokens_with_store<S>(
    store: &S,
) -> Result<Vec<htui_core::model::EnrolmentTokenRecord>, ServerExit>
where
    S: ServerStore + ?Sized,
{
    store.list_enrolment_tokens().await.map_err(map_store_err)
}

/// Parses an [`EnrolmentTokenId`] from CLI text without touching Postgres.
fn parse_token_id(raw_token_id: &str) -> Result<EnrolmentTokenId, ServerExit> {
    let uuid = uuid::Uuid::parse_str(raw_token_id.trim())
        .map_err(|err| ServerExit::Refused(format!("invalid token id `{raw_token_id}`: {err}")))?;
    Ok(EnrolmentTokenId::from_uuid(uuid))
}

/// Revokes an unconsumed enrolment token by string UUID via `store`.
///
/// # Errors
///
/// [`ServerExit::Refused`] if the UUID is invalid, unknown, already consumed, or already revoked.
pub async fn revoke_token_with_store<S>(
    store: &S,
    raw_token_id: &str,
) -> Result<EnrolmentTokenId, ServerExit>
where
    S: ServerStore + ?Sized,
{
    let id = parse_token_id(raw_token_id)?;
    let changed = store
        .revoke_enrolment_token(id)
        .await
        .map_err(map_store_err)?;
    if !changed {
        return Err(ServerExit::Refused(format!(
            "enrolment token `{id}` is already consumed or revoked"
        )));
    }
    Ok(id)
}

/// Lists enrolled worker boxes and credentials via `store`.
///
/// # Errors
///
/// [`ServerExit`] on store failures.
pub async fn list_workers_with_store<S>(
    store: &S,
) -> Result<Vec<htui_core::model::EnrolledWorker>, ServerExit>
where
    S: ServerStore + ?Sized,
{
    store.list_enrolled_workers().await.map_err(map_store_err)
}

fn parse_worker_or_box_uuid(raw_id: &str) -> Result<uuid::Uuid, ServerExit> {
    uuid::Uuid::parse_str(raw_id.trim())
        .map_err(|err| ServerExit::Refused(format!("invalid worker/box id `{raw_id}`: {err}")))
}

/// Revokes a worker credential (`worker_credential.id`) or all active credentials of a box (`box.id`).
///
/// # Errors
///
/// [`ServerExit::Refused`] if `raw_id` is not a UUID or matches neither an active credential nor a box.
pub async fn revoke_worker_with_store<S>(
    store: &S,
    raw_id: &str,
) -> Result<RevokeWorkerOutput, ServerExit>
where
    S: ServerStore + ?Sized,
{
    let uuid = parse_worker_or_box_uuid(raw_id)?;
    let cred_id = WorkerCredentialId::from_uuid(uuid);
    match store.revoke_worker_credential(cred_id).await {
        Ok(true) => Ok(RevokeWorkerOutput {
            id: cred_id.to_string(),
            kind: "credential",
            revoked_count: 1,
        }),
        Ok(false) => Err(ServerExit::Refused(format!(
            "worker credential `{cred_id}` is already revoked"
        ))),
        Err(StoreError::NotFound { .. }) => {
            let box_id = BoxId::from_uuid(uuid);
            let revoked_count = store
                .revoke_box_credentials(box_id)
                .await
                .map_err(map_store_err)?;
            if revoked_count == 0 {
                return Err(ServerExit::Refused(format!(
                    "no active worker credential or box found for `{uuid}`"
                )));
            }
            Ok(RevokeWorkerOutput {
                id: box_id.to_string(),
                kind: "box",
                revoked_count,
            })
        }
        Err(err) => Err(map_store_err(err)),
    }
}

/// Validates URL, builds `EnrolClient` (loading any `--ca-cert`), and resolves `config_path` before
/// touching stdin or redeeming a single-use enrolment token on the server.
fn resolve_enroll_setup(
    args: &EnrollArgs,
    default_config_root: Option<&Path>,
) -> Result<(EnrolClient, PathBuf), ServerExit> {
    let url = Url::parse(args.server.trim())
        .map_err(|err| ServerExit::Refused(format!("invalid --server URL: {err}")))?;
    validate_server_url(&url).map_err(|err| ServerExit::Refused(err.to_string()))?;

    let config_path = match args.config_path.clone() {
        Some(path) => path,
        None => match default_config_root {
            Some(root) => root.join(ENROLLED_CONFIG_FILE),
            None => identity::config_root()
                .map_err(|err| ServerExit::Refused(err.to_string()))?
                .join(ENROLLED_CONFIG_FILE),
        },
    };

    let client = EnrolClient::new(url, args.ca_cert.as_deref()).map_err(|err| match err {
        htui_server::ClientError::Tls(_) | htui_server::ClientError::CaCert { .. } => {
            ServerExit::Refused(err.to_string())
        }
        other => ServerExit::Failed(other.to_string()),
    })?;

    Ok((client, config_path))
}

/// Runs `htui worker enroll` against explicit `BufRead`, config override, and keyring saver.
///
/// Kept synchronous-reader friendly for unit/integration tests without mutating process stdin or
/// the user's real config directory / OS keyring.
///
/// # Errors
///
/// [`ServerExit::Refused`] on invalid URL, empty token, rejected enrolment, or key-save refusal;
/// [`ServerExit::Failed`] on transport/server failure.
pub async fn enroll_worker_with_reader<R, F>(
    args: &EnrollArgs,
    token_reader: &mut R,
    prompt_on_tty: bool,
    default_config_root: Option<&Path>,
    save_keyring: F,
) -> Result<EnrollOutput, ServerExit>
where
    R: BufRead,
    F: FnOnce(&str) -> Result<(), htui_server::KeyStoreError>,
{
    let (client, config_path) = resolve_enroll_setup(args, default_config_root)?;
    let token = read_enrolment_token_line(token_reader, prompt_on_tty && !args.token_stdin)?;
    enroll_worker_with_token(args, token, client, config_path, save_keyring).await
}

async fn enroll_worker_with_token<F>(
    args: &EnrollArgs,
    token: Zeroizing<String>,
    client: EnrolClient,
    config_path: PathBuf,
    save_keyring: F,
) -> Result<EnrollOutput, ServerExit>
where
    F: FnOnce(&str) -> Result<(), htui_server::KeyStoreError>,
{
    let fingerprint = identity::machine_fingerprint().await.map(|fp| fp.as_hex());

    let req = EnrollRequest {
        protocol_min: WORKER_PROTOCOL_MIN,
        protocol_max: WORKER_PROTOCOL_MAX,
        token,
        hostname: this_hostname(),
        os_family: this_os_family(),
        os_version: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        cpu: String::new(),
        ram_mb: None,
        gpu_present: false,
        gpu_vendor: None,
        htui_version: env!("CARGO_PKG_VERSION").to_owned(),
        target_name: args.target_name.clone(),
        machine_fingerprint: fingerprint,
    };

    let resp = client.enroll(&req).await.map_err(|err| match err {
        htui_server::ClientError::Http {
            status: 400..=499, ..
        } => ServerExit::Refused(err.to_string()),
        other => ServerExit::Failed(other.to_string()),
    })?;

    let key_storage = if let Some(path) = args.key_file.as_deref() {
        WorkerKeyStore::save_key_file(path, &resp.worker_key)
            .map_err(|err| ServerExit::Refused(err.to_string()))?;
        "key-file"
    } else {
        save_keyring(&resp.worker_key).map_err(|err| ServerExit::Refused(err.to_string()))?;
        "keyring"
    };

    let cfg = EnrolledBoxConfig {
        server_url: args.server.trim().to_owned(),
        box_id: resp.box_id,
        target_id: resp.target_id,
    };
    cfg.save(&config_path)
        .map_err(|err| ServerExit::Failed(err.to_string()))?;

    Ok(EnrollOutput {
        protocol_version: resp.protocol_version,
        box_id: resp.box_id,
        target_id: resp.target_id,
        target_name: resp.target_name,
        credential_id: resp.credential_id,
        key_storage,
        config_path,
    })
}

async fn run_token_command(action: TokenAction) -> Result<(), ServerExit> {
    // Validate CLI inputs before reading DSN or connecting to Postgres (M5).
    match &action {
        TokenAction::Create(a) => {
            let _ = compute_token_expiry(a.ttl_minutes)?;
        }
        TokenAction::List(_) => {}
        TokenAction::Revoke(a) => {
            let _ = parse_token_id(&a.token_id)?;
        }
    }
    let dsn_stdin = match &action {
        TokenAction::Create(a) => a.dsn_stdin,
        TokenAction::List(a) => a.dsn_stdin,
        TokenAction::Revoke(a) => a.dsn_stdin,
    };
    let pg = connect_management_pg(dsn_stdin).await?;
    match action {
        TokenAction::Create(TokenCreateArgs {
            label,
            ttl_minutes,
            json,
            ..
        }) => {
            let created_by = pg.this_user();
            let out = create_token_with_store(&pg, label, ttl_minutes, created_by).await?;
            print_token_created(&out, json)
        }
        TokenAction::List(TokenListArgs { json, .. }) => {
            let rows = list_tokens_with_store(&pg).await?;
            print_tokens(&rows, json)
        }
        TokenAction::Revoke(TokenRevokeArgs { token_id, json, .. }) => {
            let id = revoke_token_with_store(&pg, &token_id).await?;
            if json {
                print_json(&serde_json::json!({ "revoked": true, "id": id }))?;
            } else {
                println!("revoked enrolment token {id}");
            }
            Ok(())
        }
    }
}

async fn run_worker_mgmt_command(action: ServerWorkerAction) -> Result<(), ServerExit> {
    if let ServerWorkerAction::Revoke(a) = &action {
        let _ = parse_worker_or_box_uuid(&a.id)?;
    }
    let dsn_stdin = match &action {
        ServerWorkerAction::List(a) => a.dsn_stdin,
        ServerWorkerAction::Revoke(a) => a.dsn_stdin,
    };
    let pg = connect_management_pg(dsn_stdin).await?;
    match action {
        ServerWorkerAction::List(ServerWorkerListArgs { json, .. }) => {
            let rows = list_workers_with_store(&pg).await?;
            print_workers(&rows, json)
        }
        ServerWorkerAction::Revoke(ServerWorkerRevokeArgs { id, json, .. }) => {
            let out = revoke_worker_with_store(&pg, &id).await?;
            if json {
                print_json(&out)?;
            } else {
                println!(
                    "revoked {} credential(s) for {} {}",
                    out.revoked_count, out.kind, out.id
                );
            }
            Ok(())
        }
    }
}

async fn connect_management_pg(dsn_stdin: bool) -> Result<PgStore, ServerExit> {
    let dsn = read_dsn_apart(dsn_stdin).await?;
    let root = identity::config_root().map_err(|err| ServerExit::Refused(err.to_string()))?;
    let pg = connect_headless_with_dsn(&dsn, &root, PoolSize::TUI).await?;
    drop(dsn);
    Ok(pg)
}

async fn read_enrolment_token_apart(
    token_stdin_flag: bool,
) -> Result<Zeroizing<String>, ServerExit> {
    let (answer, answered) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("htui-enroll-token".to_owned())
        .spawn(move || {
            let stdin = std::io::stdin();
            let terminal = std::io::IsTerminal::is_terminal(&stdin);
            let mut lock = stdin.lock();
            let res = read_enrolment_token_line(&mut lock, terminal && !token_stdin_flag);
            drop(answer.send(res));
        })
        .map_err(|err| {
            ServerExit::Refused(format!("the enrolment token could not be read: {err}"))
        })?;
    answered.await.unwrap_or_else(|_| {
        Err(ServerExit::Refused(
            "the enrolment token could not be read: its reader stopped".to_owned(),
        ))
    })
}

fn read_enrolment_token_line<R: BufRead>(
    reader: &mut R,
    prompt_on_tty: bool,
) -> Result<Zeroizing<String>, ServerExit> {
    if prompt_on_tty {
        eprintln!("paste the enrolment token and press Enter (it will be visible):");
    }
    let mut line = Zeroizing::new(String::new());
    reader
        .read_line(&mut line)
        .map_err(|err| ServerExit::Refused(format!("failed to read enrolment token: {err}")))?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(ServerExit::Refused(
            "enrolment token from stdin must not be empty".to_owned(),
        ));
    }
    Ok(Zeroizing::new(trimmed.to_owned()))
}

async fn read_dsn_apart(dsn_stdin: bool) -> Result<Zeroizing<String>, ServerExit> {
    let (answer, answered) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("htui-server-dsn".to_owned())
        .spawn(move || {
            let credentials = std::env::var_os("CREDENTIALS_DIRECTORY").map(PathBuf::from);
            let stdin = std::io::stdin();
            let terminal = std::io::IsTerminal::is_terminal(&stdin);
            let mut lock = stdin.lock();
            if dsn_stdin && terminal {
                eprintln!("paste the DSN and press Enter (it will be visible):");
            }
            let res = secret::headless_dsn(DsnSources {
                stdin: dsn_stdin.then_some(&mut lock as &mut dyn BufRead),
                credentials_dir: credentials.as_deref(),
            })
            .map_err(|err| ServerExit::Refused(err.to_string()));
            drop(answer.send(res));
        })
        .map_err(|err| ServerExit::Refused(format!("the DSN could not be read: {err}")))?;
    answered.await.unwrap_or_else(|_| {
        Err(ServerExit::Refused(
            "the DSN could not be read: its reader stopped".to_owned(),
        ))
    })
}

fn map_store_err(err: StoreError) -> ServerExit {
    match err {
        StoreError::NotFound { .. } | StoreError::Constraint(_) => {
            ServerExit::Refused(err.to_string())
        }
        other => ServerExit::Failed(other.to_string()),
    }
}

fn this_hostname() -> String {
    let raw = gethostname::gethostname().to_string_lossy().into_owned();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "unknown-host".to_owned()
    } else {
        trimmed.to_owned()
    }
}

const fn this_os_family() -> OsFamily {
    match std::env::consts::OS.as_bytes() {
        b"macos" => OsFamily::Macos,
        b"windows" => OsFamily::Windows,
        _ => OsFamily::Linux,
    }
}

fn print_json<T: Serialize + ?Sized>(value: &T) -> Result<(), ServerExit> {
    let encoded = serde_json::to_string_pretty(value)
        .map_err(|err| ServerExit::Failed(format!("failed to format JSON output: {err}")))?;
    println!("{encoded}");
    Ok(())
}

fn print_token_created(out: &TokenCreateOutput, json: bool) -> Result<(), ServerExit> {
    if json {
        let encoded =
            Zeroizing::new(serde_json::to_string_pretty(out).map_err(|err| {
                ServerExit::Failed(format!("failed to format JSON output: {err}"))
            })?);
        println!("{}", *encoded);
        return Ok(());
    }
    println!(
        "id: {}\ntoken: {}\nlabel: {}\nexpires_at: {}",
        out.id,
        *out.token,
        out.label,
        out.expires_at.to_rfc3339()
    );
    Ok(())
}

fn print_tokens(
    rows: &[htui_core::model::EnrolmentTokenRecord],
    json: bool,
) -> Result<(), ServerExit> {
    if json {
        return print_json(rows);
    }
    if rows.is_empty() {
        println!("no enrolment tokens");
        return Ok(());
    }
    let now = Utc::now();
    for row in rows {
        let state = if row.consumed_at.is_some() {
            "consumed"
        } else if row.revoked_at.is_some() {
            "revoked"
        } else if row.expires_at <= now {
            "expired"
        } else {
            "active"
        };
        println!(
            "{}  {state:8}  expires={}  label={:?}",
            row.id,
            row.expires_at.to_rfc3339(),
            row.label
        );
    }
    Ok(())
}

fn print_workers(rows: &[htui_core::model::EnrolledWorker], json: bool) -> Result<(), ServerExit> {
    if json {
        return print_json(rows);
    }
    if rows.is_empty() {
        println!("no enrolled workers");
        return Ok(());
    }
    for row in rows {
        let state = if row.revoked_at.is_some() {
            "revoked"
        } else {
            "active"
        };
        println!(
            "box={}  cred={}  {state:7}  target={:?}  host={:?}  os={:?}",
            row.box_id, row.credential_id, row.target_name, row.hostname, row.os_family
        );
    }
    Ok(())
}

fn print_enroll_output(out: &EnrollOutput, json: bool) -> Result<(), ServerExit> {
    if json {
        return print_json(out);
    }
    println!(
        "enrolled box {} (target {} = {:?}, credential {}, protocol v{}, key saved via {}, config {})",
        out.box_id,
        out.target_id,
        out.target_name,
        out.credential_id,
        out.protocol_version,
        out.key_storage,
        out.config_path.display()
    );
    Ok(())
}

fn init_stderr_tracing(log: Option<&Path>) -> Result<(), ServerExit> {
    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let filter = tracing_subscriber::EnvFilter::try_from_env("HTUI_LOG_FILTER")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let fmt_layer = if let Some(path) = log {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|err| {
                ServerExit::Refused(format!("cannot open the log {}: {err}", path.display()))
            })?;
        tracing_subscriber::fmt::layer()
            .with_writer(std::sync::Mutex::new(file))
            .with_ansi(false)
            .boxed()
    } else {
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::stderr)
            .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
            .boxed()
    };
    let _ = tracing_subscriber::registry()
        .with(
            fmt_layer
                .and_then(sentry_tracing::layer())
                .with_filter(filter),
        )
        .try_init();
    Ok(())
}

fn shutdown_signal() -> std::io::Result<impl Future<Output = ()> + Send + 'static> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        let mut int = signal(SignalKind::interrupt())?;
        Ok(async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
        })
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_shutdown};
        let (mut c, mut b, mut cl, mut sd) =
            (ctrl_c()?, ctrl_break()?, ctrl_close()?, ctrl_shutdown()?);
        Ok(async move {
            tokio::select! {
                _ = c.recv() => {}
                _ = b.recv() => {}
                _ = cl.recv() => {}
                _ = sd.recv() => {}
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use htui_core::model::EnrolWorkerRequest;
    use htui_core::store::MemStore;
    use std::io::Cursor;

    #[test]
    fn server_exit_codes_are_2_for_refused_and_1_for_failed() {
        assert_eq!(ServerExit::Refused("no".into()).code(), 2);
        assert_eq!(ServerExit::Failed("err".into()).code(), 1);
    }

    #[test]
    fn resolve_tls_mode_rejects_partial_and_conflicting_flags() {
        let cert = PathBuf::from("cert.pem");
        let key = PathBuf::from("key.pem");
        assert_eq!(
            resolve_tls_mode(None, None, false).unwrap(),
            TlsMode::LoopbackPlain
        );
        assert_eq!(
            resolve_tls_mode(None, None, true).unwrap(),
            TlsMode::BehindProxy
        );
        assert_eq!(
            resolve_tls_mode(Some(&cert), Some(&key), false).unwrap(),
            TlsMode::Direct {
                cert_path: cert.clone(),
                key_path: key.clone()
            }
        );
        assert_eq!(
            resolve_tls_mode(Some(&cert), None, false)
                .unwrap_err()
                .code(),
            2
        );
        assert_eq!(
            resolve_tls_mode(None, Some(&key), false)
                .unwrap_err()
                .code(),
            2
        );
        assert_eq!(
            resolve_tls_mode(Some(&cert), Some(&key), true)
                .unwrap_err()
                .code(),
            2
        );
    }

    #[test]
    fn compute_token_expiry_refuses_zero_negative_and_overflow_values() {
        assert_eq!(compute_token_expiry(0).unwrap_err().code(), 2);
        assert_eq!(compute_token_expiry(-5).unwrap_err().code(), 2);
        assert_eq!(compute_token_expiry(i64::MAX).unwrap_err().code(), 2);
        assert_eq!(
            compute_token_expiry(MAX_TOKEN_TTL_MINUTES + 1)
                .unwrap_err()
                .code(),
            2
        );
        assert!(compute_token_expiry(MAX_TOKEN_TTL_MINUTES).is_ok());
    }

    #[tokio::test]
    async fn enroll_refuses_empty_stdin_non_loopback_http_and_bad_ca_before_http() {
        let bad_url_args = EnrollArgs {
            server: "http://worker-ctl.example.com".to_owned(),
            token_stdin: true,
            target_name: None,
            key_file: None,
            ca_cert: None,
            config_path: None,
            json: false,
        };
        let mut reader = Cursor::new(b"htui_et_abc\n".as_slice());
        let err = enroll_worker_with_reader(&bad_url_args, &mut reader, false, None, |_| Ok(()))
            .await
            .unwrap_err();
        assert_eq!(err.code(), 2);

        let missing_ca_args = EnrollArgs {
            server: "http://127.0.0.1:7433".to_owned(),
            token_stdin: true,
            target_name: None,
            key_file: None,
            ca_cert: Some(PathBuf::from("/nonexistent/ca.pem")),
            config_path: Some(PathBuf::from("enrolled.toml")),
            json: false,
        };
        let mut reader2 = Cursor::new(b"   \n".as_slice());
        // Missing --ca-cert must fail during pre-flight before empty stdin or HTTP is touched.
        let err =
            enroll_worker_with_reader(&missing_ca_args, &mut reader2, false, None, |_| Ok(()))
                .await
                .unwrap_err();
        assert_eq!(err.code(), 2);
        assert!(err.to_string().contains("CA certificate"), "{err}");

        let ok_url_args = EnrollArgs {
            server: "http://127.0.0.1:7433".to_owned(),
            token_stdin: true,
            target_name: None,
            key_file: None,
            ca_cert: None,
            config_path: Some(PathBuf::from("enrolled.toml")),
            json: false,
        };
        let mut empty = Cursor::new(b"   \n".as_slice());
        let err = enroll_worker_with_reader(&ok_url_args, &mut empty, false, None, |_| Ok(()))
            .await
            .unwrap_err();
        assert_eq!(err.code(), 2);
    }

    #[tokio::test]
    async fn worker_enroll_refuses_parent_worker_flags() {
        let args = crate::cli::Args {
            command: Some(crate::cli::Command::Worker(crate::cli::WorkerArgs {
                action: Some(crate::cli::WorkerAction::Enroll(EnrollArgs {
                    server: "http://127.0.0.1:7433".to_owned(),
                    token_stdin: true,
                    target_name: None,
                    key_file: None,
                    ca_cert: None,
                    config_path: Some(PathBuf::from("enrolled.toml")),
                    json: false,
                })),
                pool_size: Some(8),
                dsn_stdin: true,
                qdrant_key_stdin: false,
                enrolled: false,
                server: None,
                key_file: None,
                key_stdin: false,
                ca_cert: None,
                config_path: None,
            })),
            demo: false,
            log: None,
            set_dsn: false,
            clear_dsn: false,
            set_qdrant_url: None,
            clear_qdrant_url: false,
            set_qdrant_key: false,
            clear_qdrant_key: false,
            dsn_stdin: false,
            keys: None,
            default_keys: false,
            print_keys: false,
            offline: false,
            index_items: false,
            search_items: None,
            project: None,
            decisions: false,
            limit: None,
            json: false,
            cwd: None,
        };
        let err = crate::run(args).await.unwrap_err();
        let exit = err.downcast_ref::<ServerExit>().expect("ServerExit");
        assert_eq!(exit.code(), 2);

        let enrolled_args = crate::cli::Args {
            command: Some(crate::cli::Command::Worker(crate::cli::WorkerArgs {
                action: Some(crate::cli::WorkerAction::Enroll(EnrollArgs {
                    server: "http://127.0.0.1:7433".to_owned(),
                    token_stdin: true,
                    target_name: None,
                    key_file: None,
                    ca_cert: None,
                    config_path: Some(PathBuf::from("enrolled.toml")),
                    json: false,
                })),
                pool_size: None,
                dsn_stdin: false,
                qdrant_key_stdin: false,
                enrolled: true,
                server: None,
                key_file: None,
                key_stdin: false,
                ca_cert: None,
                config_path: None,
            })),
            demo: false,
            log: None,
            set_dsn: false,
            clear_dsn: false,
            set_qdrant_url: None,
            clear_qdrant_url: false,
            set_qdrant_key: false,
            clear_qdrant_key: false,
            dsn_stdin: false,
            keys: None,
            default_keys: false,
            print_keys: false,
            offline: false,
            index_items: false,
            search_items: None,
            project: None,
            decisions: false,
            limit: None,
            json: false,
            cwd: None,
        };
        let err = crate::run(enrolled_args).await.unwrap_err();
        let exit = err.downcast_ref::<ServerExit>().expect("ServerExit");
        assert_eq!(exit.code(), 2);
    }

    #[tokio::test]
    async fn revoke_worker_accepts_credential_or_box_id_and_refuses_unknown() {
        use htui_core::store::WriteStore as _;

        let store = MemStore::demo();
        let actor = store.boxes().await.expect("boxes")[0].row.user_id;
        let created = create_token_with_store(&store, "test".to_owned(), 15, actor)
            .await
            .expect("create token");
        assert!(format!("{created:?}").contains("[REDACTED]"));
        let enrolled = store
            .redeem_enrolment_token(EnrolWorkerRequest {
                token_hash: sha256_hex(&created.token),
                worker_key_hash: sha256_hex("htui_wk_unit"),
                hostname: "unit-box".to_owned(),
                os_family: OsFamily::Linux,
                os_version: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                cpu: String::new(),
                ram_mb: None,
                gpu_present: false,
                gpu_vendor: None,
                htui_version: "0.2.0".to_owned(),
                target_name: Some("unit-box".to_owned()),
                machine_fingerprint: None,
            })
            .await
            .expect("redeem");

        let by_box = revoke_worker_with_store(&store, &enrolled.box_id.to_string())
            .await
            .expect("revoke by box id");
        assert_eq!(by_box.kind, "box");
        assert_eq!(by_box.revoked_count, 1);

        let err = revoke_worker_with_store(&store, &enrolled.box_id.to_string())
            .await
            .expect_err("already revoked box must refuse");
        assert_eq!(err.code(), 2);

        let err = revoke_worker_with_store(&store, "not-a-uuid")
            .await
            .expect_err("bad uuid must refuse");
        assert_eq!(err.code(), 2);
    }
}
