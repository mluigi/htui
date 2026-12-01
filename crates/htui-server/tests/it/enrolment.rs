//! End-to-end HTTP and TLS enrolment/auth tests over `MemStore` and `PgStore` (MOD-47 M1).
#![cfg(feature = "test-support")]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::Command;

use chrono::{Duration, Utc};
use htui_core::model::{
    EnrolmentTokenId, NewEnrolmentToken, OsFamily, WORKER_PROTOCOL_MAX, WORKER_PROTOCOL_MIN,
};
use htui_core::store::{MemStore, ServerStore, WorkerHost, WriteStore};
use htui_server::{
    ClientError, EnrolClient, EnrollRequest, ServerState, TlsMode, generate_enrolment_token,
    load_tls_acceptor, router, serve, sha256_hex, validate_bind,
};
use htui_store::testkit as common;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use url::Url;

async fn spawn_test_server<S>(
    store: S,
    tls_cert_key: Option<(&std::path::Path, &std::path::Path)>,
) -> (SocketAddr, CancellationToken, tokio::task::JoinHandle<()>)
where
    S: ServerStore + WorkerHost + Clone + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let tls = tls_cert_key.map(|(cert, key)| load_tls_acceptor(cert, key).expect("tls acceptor"));
    let shutdown = CancellationToken::new();
    let app = router(ServerState::new(store));
    let task = tokio::spawn({
        let shutdown = shutdown.clone();
        async move {
            serve(listener, tls, app, shutdown).await.expect("serve");
        }
    });
    (addr, shutdown, task)
}

fn enroll_req(token: String, hostname: &str) -> EnrollRequest {
    EnrollRequest {
        protocol_min: WORKER_PROTOCOL_MIN,
        protocol_max: WORKER_PROTOCOL_MAX,
        token: token.into(),
        hostname: hostname.to_owned(),
        os_family: OsFamily::Linux,
        os_version: "24.04".to_owned(),
        arch: "x86_64".to_owned(),
        cpu: "x86_64".to_owned(),
        ram_mb: Some(16_384),
        gpu_present: false,
        gpu_vendor: None,
        htui_version: "0.2.0".to_owned(),
        target_name: None,
        machine_fingerprint: None,
    }
}

async fn exercise_enrolment_and_revocation<S>(store: S)
where
    S: ServerStore + WorkerHost + WriteStore + Clone + Send + Sync + 'static,
{
    let actor = store.boxes().await.expect("boxes")[0].row.user_id;
    let raw_token = generate_enrolment_token().expect("token");
    let token_id = EnrolmentTokenId::new();
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: token_id,
            token_hash: sha256_hex(&raw_token),
            label: "e2e".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");

    let (addr, shutdown, task) = spawn_test_server(store.clone(), None).await;
    let client = EnrolClient::new(Url::parse(&format!("http://{addr}")).unwrap(), None).unwrap();

    let health = client.healthz().await.expect("healthz");
    assert_eq!(health.status, "ok");
    assert_eq!(health.protocol_min, WORKER_PROTOCOL_MIN);
    assert_eq!(health.protocol_max, WORKER_PROTOCOL_MAX);

    let enrolled = client
        .enroll(&enroll_req((*raw_token).clone(), "nat-worker"))
        .await
        .expect("first enroll succeeds");
    assert_eq!(enrolled.protocol_version, WORKER_PROTOCOL_MAX);
    assert_eq!(enrolled.target_name, "nat-worker");

    // Replaying the same single-use token must fail with 409 Conflict.
    let replay = client
        .enroll(&enroll_req((*raw_token).clone(), "replay-worker"))
        .await
        .expect_err("replay must be refused");
    assert!(matches!(replay, ClientError::Http { status: 409, .. }));

    // Active worker key authenticates on /v1/whoami.
    let me = client.whoami(&enrolled.worker_key).await.expect("whoami");
    assert_eq!(me.box_id, enrolled.box_id);
    assert_eq!(me.credential_id, enrolled.credential_id);
    assert_eq!(me.hostname, "nat-worker");

    // Unsupported protocol version returns 426 Upgrade Required.
    let bad_proto_client = client.clone().with_protocol_version(99);
    let err_proto = bad_proto_client
        .whoami(&enrolled.worker_key)
        .await
        .expect_err("unsupported protocol version must fail");
    assert!(matches!(err_proto, ClientError::Http { status: 426, .. }));

    // Revoking the credential immediately makes /v1/whoami return 401.
    assert!(
        store
            .revoke_worker_credential(enrolled.credential_id)
            .await
            .expect("revoke")
    );
    let revoked_err = client
        .whoami(&enrolled.worker_key)
        .await
        .expect_err("revoked credential must be rejected");
    assert!(matches!(revoked_err, ClientError::Http { status: 401, .. }));

    // Expired token is rejected with 401.
    let exp_token = generate_enrolment_token().expect("expired token");
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: sha256_hex(&exp_token),
            label: "expired".to_owned(),
            expires_at: Utc::now() - Duration::seconds(10),
            created_by: actor,
        })
        .await
        .expect("create expired");
    let exp_err = client
        .enroll(&enroll_req((*exp_token).clone(), "late-worker"))
        .await
        .expect_err("expired token rejected");
    assert!(matches!(exp_err, ClientError::Http { status: 401, .. }));

    // Revoked unused token is rejected with 401.
    let rev_token = generate_enrolment_token().expect("revoked token");
    let rev_id = EnrolmentTokenId::new();
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: rev_id,
            token_hash: sha256_hex(&rev_token),
            label: "revoked".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create revoked");
    assert!(
        store
            .revoke_enrolment_token(rev_id)
            .await
            .expect("revoke token")
    );
    let rev_tok_err = client
        .enroll(&enroll_req((*rev_token).clone(), "revoked-worker"))
        .await
        .expect_err("revoked token rejected");
    assert!(matches!(rev_tok_err, ClientError::Http { status: 401, .. }));

    shutdown.cancel();
    task.await.expect("server shuts down");
}

#[tokio::test]
async fn enrolment_lifecycle_over_http_with_mem_store() {
    exercise_enrolment_and_revocation(MemStore::demo()).await;
}

#[tokio::test]
async fn a_v2_client_enrols_and_authenticates_against_a_v1_server() {
    let store = MemStore::demo();
    let actor = store.boxes().await.expect("boxes")[0].row.user_id;
    let raw_token = generate_enrolment_token().expect("token");
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: sha256_hex(&raw_token),
            label: "v1-server".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let shutdown = CancellationToken::new();
    let app = router(ServerState::new(store).with_protocol_range(1, 1));
    let task = tokio::spawn({
        let shutdown = shutdown.clone();
        async move {
            serve(listener, None, app, shutdown).await.expect("serve");
        }
    });
    let client = EnrolClient::new(Url::parse(&format!("http://{addr}")).unwrap(), None).unwrap();

    // `htui worker enroll`'s request shape: the worker's whole range, the server picks 1.
    let enrolled = client
        .enroll(&enroll_req((*raw_token).clone(), "v2-worker"))
        .await
        .expect("a v2 worker enrols against a v1 server");
    assert_eq!(enrolled.protocol_version, 1);

    // The default legacy single version is inside every server's range (N-1).
    let me = client
        .whoami(&enrolled.worker_key)
        .await
        .expect("whoami with the default version");
    assert_eq!(me.box_id, enrolled.box_id);

    shutdown.cancel();
    task.await.expect("server shuts down");
}

#[tokio::test]
async fn enrolment_lifecycle_over_http_with_pg_store() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    exercise_enrolment_and_revocation(db.store.clone()).await;
    db.drop_db().await;
}

#[tokio::test]
async fn enrolment_over_real_https_with_ephemeral_cert() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ca_key_path = dir.path().join("ca.key");
    let ca_cert_path = dir.path().join("ca.pem");
    let csr_path = dir.path().join("server.csr");
    let ext_path = dir.path().join("server.ext");
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");

    let ca_out = match Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            ca_key_path.to_str().unwrap(),
            "-out",
            ca_cert_path.to_str().unwrap(),
            "-days",
            "1",
            "-subj",
            "/CN=htui-test-ca",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ])
        .output()
    {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => panic!("failed to run openssl req (CA): {err}"),
    };
    assert!(
        ca_out.status.success(),
        "openssl CA generation failed: {}",
        String::from_utf8_lossy(&ca_out.stderr)
    );

    let csr_out = Command::new("openssl")
        .args([
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            key_path.to_str().unwrap(),
            "-out",
            csr_path.to_str().unwrap(),
            "-subj",
            "/CN=localhost",
        ])
        .output()
        .expect("run openssl req (CSR)");
    assert!(
        csr_out.status.success(),
        "openssl CSR generation failed: {}",
        String::from_utf8_lossy(&csr_out.stderr)
    );

    std::fs::write(
        &ext_path,
        "basicConstraints=critical,CA:FALSE\n\
         keyUsage=critical,digitalSignature,keyEncipherment\n\
         extendedKeyUsage=serverAuth\n\
         subjectAltName=DNS:localhost,IP:127.0.0.1\n",
    )
    .expect("write ext");

    let sign_out = Command::new("openssl")
        .args([
            "x509",
            "-req",
            "-in",
            csr_path.to_str().unwrap(),
            "-CA",
            ca_cert_path.to_str().unwrap(),
            "-CAkey",
            ca_key_path.to_str().unwrap(),
            "-CAcreateserial",
            "-out",
            cert_path.to_str().unwrap(),
            "-days",
            "1",
            "-extfile",
            ext_path.to_str().unwrap(),
        ])
        .output()
        .expect("run openssl x509");
    assert!(
        sign_out.status.success(),
        "openssl cert signing failed: {}",
        String::from_utf8_lossy(&sign_out.stderr)
    );

    let mode = TlsMode::Direct {
        cert_path: cert_path.clone(),
        key_path: key_path.clone(),
    };
    validate_bind(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 7433),
        &mode,
    )
    .expect("TLS direct mode allows 0.0.0.0");

    let store = MemStore::demo();
    let actor = store.boxes().await.expect("boxes")[0].row.user_id;
    let raw_token = generate_enrolment_token().expect("token");
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: sha256_hex(&raw_token),
            label: "tls".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");

    let (addr, shutdown, task) = spawn_test_server(store, Some((&cert_path, &key_path))).await;
    let url = Url::parse(&format!("https://127.0.0.1:{}", addr.port())).unwrap();
    let client = EnrolClient::new(url, Some(&ca_cert_path)).expect("client with custom CA");

    let health = client.healthz().await.expect("TLS healthz");
    assert_eq!(health.status, "ok");

    let enrolled = client
        .enroll(&enroll_req((*raw_token).clone(), "tls-box"))
        .await
        .expect("TLS enroll");
    let me = client
        .whoami(&enrolled.worker_key)
        .await
        .expect("TLS whoami");
    assert_eq!(me.box_id, enrolled.box_id);

    shutdown.cancel();
    task.await.expect("TLS server shuts down");
}

#[tokio::test]
async fn enrol_client_refuses_http_redirects_instead_of_forwarding_tokens() {
    use axum::Router;
    use axum::http::{HeaderValue, StatusCode, header::LOCATION};
    use axum::response::IntoResponse as _;
    use axum::routing::post;

    let app = Router::new().route(
        "/v1/enroll",
        post(|| async {
            let mut resp = StatusCode::TEMPORARY_REDIRECT.into_response();
            resp.headers_mut().insert(
                LOCATION,
                HeaderValue::from_static("http://10.0.0.50:7433/v1/enroll"),
            );
            resp
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(serve(listener, None, app, shutdown.clone()));

    let client = EnrolClient::new(
        Url::parse(&format!("http://127.0.0.1:{}", addr.port())).unwrap(),
        None,
    )
    .expect("client");
    let err = client
        .enroll(&enroll_req("htui_et_secret_token".to_owned(), "r-box"))
        .await
        .expect_err("redirect must not be followed");
    assert!(
        matches!(err, ClientError::Http { status: 307, .. }),
        "{err:?}"
    );

    shutdown.cancel();
    task.await.expect("shutdown").expect("serve ok");
}
