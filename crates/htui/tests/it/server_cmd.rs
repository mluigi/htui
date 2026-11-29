//! Integration tests for `htui server` and `htui worker enroll` against live Postgres 18 (MOD-47 M1).

use std::io::Cursor;

use htui::cli::{EnrollArgs, ServerAction, ServerArgs, ServerRunArgs};
use htui::server_cmd::{
    self, ServerExit, connect_headless_with_dsn, create_token_with_store,
    enroll_worker_with_reader, list_tokens_with_store, list_workers_with_store, prepare_server_tls,
    revoke_worker_with_store,
};
use htui_server::{
    ClientError, EnrolClient, EnrolledBoxConfig, ServerState, TlsMode, WorkerKeyStore, router,
    serve,
};
use htui_store::pg::PoolSize;
use htui_store::testkit;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use url::Url;

#[tokio::test(flavor = "multi_thread")]
async fn pending_schema_is_refused_with_exit_2() {
    let Some(db) = testkit::bare_db().await else {
        return;
    };
    sqlx::query("DROP TABLE _sqlx_migrations")
        .execute(&db.pool)
        .await
        .expect("drop bookkeeping table");
    let root = tempfile::tempdir().expect("temp config root");

    let err = match connect_headless_with_dsn(&db.url, root.path(), PoolSize::WORKER_DEFAULT).await
    {
        Ok(_) => panic!("pending schema must be refused"),
        Err(err) => err,
    };
    assert!(matches!(err, ServerExit::Refused(_)), "{err:?}");
    assert_eq!(err.code(), 2);
    assert!(err.to_string().contains("pending"), "{err}");

    let absent: Vec<Option<bool>> = sqlx::query_scalar(
        "SELECT to_regclass(name) IS NULL FROM unnest(ARRAY['_sqlx_migrations', 'box']) AS name",
    )
    .fetch_all(&db.pool)
    .await
    .expect("check tables remain absent");
    assert_eq!(absent, [Some(true), Some(true)]);
    db.drop_db().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn non_loopback_plaintext_bind_is_refused_with_exit_2_before_db_connect() {
    let public_bind = "0.0.0.0:7433".parse().unwrap();

    let Err(err) = prepare_server_tls(public_bind, &TlsMode::LoopbackPlain) else {
        panic!("must refuse plaintext non-loopback bind");
    };
    assert!(matches!(err, ServerExit::Refused(_)), "{err:?}");
    assert_eq!(err.code(), 2);

    // `server_cmd::run` must refuse immediately on bind/TLS policy before reading `--dsn-stdin`
    // or connecting to Postgres.
    let err = server_cmd::run(
        ServerArgs {
            action: ServerAction::Run(ServerRunArgs {
                bind: public_bind,
                tls_cert: None,
                tls_key: None,
                behind_tls_proxy: false,
                pool_size: 4,
                dsn_stdin: true,
            }),
        },
        None,
    )
    .await
    .expect_err("run must refuse non-loopback plaintext bind before stdin/DB");
    assert_eq!(err.code(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn token_create_live_loopback_enroll_whoami_and_revoke_lifecycle() {
    let Some(db) = testkit::fresh_db().await else {
        return;
    };
    let server_root = tempfile::tempdir().expect("server config root");
    let worker_dir = tempfile::tempdir().expect("worker temp dir");

    let pg = connect_headless_with_dsn(&db.url, server_root.path(), PoolSize::WORKER_DEFAULT)
        .await
        .expect("connect fresh db");

    let actor = pg.this_user();
    let created = create_token_with_store(&pg, "e2e-runner".to_owned(), 60, actor)
        .await
        .expect("create enrolment token");
    assert!(created.token.starts_with("htui_et_"));

    let tokens = list_tokens_with_store(&pg).await.expect("list tokens");
    assert!(
        tokens
            .iter()
            .any(|t| t.id == created.id && t.consumed_at.is_none())
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let shutdown = CancellationToken::new();
    let server_task = tokio::spawn(serve(
        listener,
        None,
        router(ServerState::new(pg.clone())),
        shutdown.clone(),
    ));

    let base_url = format!("http://{addr}");
    let key_path = worker_dir.path().join("worker.key");
    let config_path = worker_dir.path().join("enrolled.toml");

    let enroll_args = EnrollArgs {
        server: base_url.clone(),
        token_stdin: true,
        target_name: Some("enr-ci-box".to_owned()),
        key_file: Some(key_path.clone()),
        ca_cert: None,
        config_path: Some(config_path.clone()),
        json: false,
    };
    let mut token_stdin = Cursor::new(format!("{}\n", *created.token).into_bytes());
    let enrolled = enroll_worker_with_reader(
        &enroll_args,
        &mut token_stdin,
        false,
        Some(worker_dir.path()),
        |_| panic!("keyring should not be touched when --key-file is passed"),
    )
    .await
    .expect("worker enroll over live loopback server");

    assert_eq!(enrolled.target_name, "enr-ci-box");
    assert_eq!(enrolled.key_storage, "key-file");
    assert_eq!(enrolled.config_path, config_path);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&key_path)
            .expect("key metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let worker_key = WorkerKeyStore::load_key_file(&key_path).expect("load worker key");
    assert!(worker_key.starts_with("htui_wk_"));

    let cfg = EnrolledBoxConfig::load(&config_path).expect("load enrolled config");
    assert_eq!(cfg.server_url, base_url);
    assert_eq!(cfg.box_id, enrolled.box_id);
    assert_eq!(cfg.target_id, enrolled.target_id);

    let client = EnrolClient::new(Url::parse(&base_url).unwrap(), None).expect("client");
    let who = client
        .whoami(&worker_key)
        .await
        .expect("whoami succeeds while active");
    assert_eq!(who.box_id, enrolled.box_id);
    assert_eq!(who.credential_id, enrolled.credential_id);

    let workers = list_workers_with_store(&pg).await.expect("list workers");
    assert!(
        workers
            .iter()
            .any(|w| w.box_id == enrolled.box_id && w.revoked_at.is_none())
    );

    let revoked = revoke_worker_with_store(&pg, &enrolled.box_id.to_string())
        .await
        .expect("revoke worker by box id");
    assert_eq!(revoked.kind, "box");
    assert_eq!(revoked.revoked_count, 1);

    let err = client
        .whoami(&worker_key)
        .await
        .expect_err("revoked credential must return 401");
    assert!(
        matches!(err, ClientError::Http { status: 401, .. }),
        "{err:?}"
    );

    shutdown.cancel();
    server_task
        .await
        .expect("join server task")
        .expect("clean server shutdown");
    db.drop_db().await;
}
