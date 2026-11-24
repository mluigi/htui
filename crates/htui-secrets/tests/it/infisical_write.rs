//! `InfisicalProvider::write_values` against the loopback stand-in (MOD-117 M3 D6). Never a real
//! server.
//!
//! Sentinel rule (H-8), as `infisical.rs`: no assert message interpolates a token, `VALUE` or an
//! error that might carry one; errors are compared with `assert_err` and unwrapped with
//! `Quiet::must`/`must_fail`, which name the variant only.

use std::collections::BTreeMap;

use crate::support::{
    LOGIN, Quiet as _, Reply, SECRETS, Stub, TOKEN, TOKEN_2, assert_err, error, fastify_404,
    login_ok, provider, variant,
};
use htui_core::secret::{
    ResolvedSecrets, SecretError, SecretProvider as _, SecretScope, WriteReport,
};
use serde_json::{Value, json};

/// The value sentinel of the write cases.
const VALUE: &str = "write-value-sentinel-1";
/// Another value, for "changed" keys.
const VALUE_2: &str = "write-value-sentinel-2";

const FOLDERS: &str = "/api/v1/folders";

/// `POST`/`PATCH /api/v4/secrets/<key>`.
fn write_path(key: &str) -> String {
    format!("{SECRETS}/{key}")
}

/// A two-segment folder, so a missing one takes two folder creations.
fn scope() -> SecretScope {
    SecretScope::new("proj-1", "dev", "/platform/app").must("a valid scope")
}

fn values(rows: &[(&str, &str)]) -> ResolvedSecrets {
    ResolvedSecrets::new(
        rows.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<BTreeMap<_, _>>(),
    )
}

fn names(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|k| (*k).to_owned()).collect()
}

fn secret(key: &str, value: &str) -> Value {
    json!({"id": "s-1", "version": 1, "secretKey": key, "secretValue": value,
           "secretValueHidden": false, "type": "shared"})
}

/// The folder's own list: `secrets`, no imports.
fn own(secrets: Value) -> Reply {
    Reply::json(200, &json!({"secrets": secrets, "imports": []}))
}

/// A create/update 200 (the answer echoes the secret; it is never read).
fn written(key: &str) -> Reply {
    Reply::json(200, &json!({"secret": secret(key, "echoed")}))
}

fn folder_ok(name: &str) -> Reply {
    Reply::json(200, &json!({"folder": {"id": "f-1", "name": name}}))
}

/// A stub whose login answers `TOKEN` and whose own list answers `secrets`.
fn listing(secrets: Value) -> Stub {
    let stub = Stub::start();
    stub.on("POST", LOGIN, login_ok(TOKEN, 2_592_000))
        .on("GET", SECRETS, own(secrets));
    stub
}

/// `(method, path)` of every request so far.
fn routes(stub: &Stub) -> Vec<(String, String)> {
    stub.requests()
        .into_iter()
        .map(|r| (r.method, r.path))
        .collect()
}

fn route(method: &str, path: &str) -> (String, String) {
    (method.to_owned(), path.to_owned())
}

/// The first write's error of `A = VALUE` on a stub whose list is empty and whose secret POST
/// answers `reply`.
async fn post_fails_with(reply: Reply) -> SecretError {
    let stub = listing(json!([]));
    stub.on("POST", &write_path("A"), reply);
    provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must_fail("the write")
}

/// The first write's error on a stub whose folder is missing and whose folder POST answers
/// `reply`.
async fn folder_fails_with(reply: Reply) -> SecretError {
    let stub = Stub::start();
    stub.on("POST", LOGIN, login_ok(TOKEN, 2_592_000))
        .on(
            "GET",
            SECRETS,
            error(404, "SecretPathNotFound", "Folder not found"),
        )
        .on("POST", FOLDERS, reply);
    provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must_fail("the write")
}

#[tokio::test]
async fn a_new_folder_is_created_segment_by_segment_then_values_posted() {
    let stub = Stub::start();
    stub.on("POST", LOGIN, login_ok(TOKEN, 2_592_000))
        .on(
            "GET",
            SECRETS,
            error(
                404,
                "SecretPathNotFound",
                "Folder with path '/platform/app' not found",
            ),
        )
        .on("POST", FOLDERS, folder_ok("platform"))
        .on("POST", &write_path("DB_PASSWORD"), written("DB_PASSWORD"))
        .on("POST", &write_path("DB_URL"), written("DB_URL"));
    let report = provider(&stub)
        .write_values(
            &scope(),
            &values(&[("DB_URL", "postgres://db:5432/app"), ("DB_PASSWORD", VALUE)]),
        )
        .await
        .must("writes");
    assert_eq!(
        report,
        WriteReport {
            created: names(&["DB_PASSWORD", "DB_URL"]),
            updated: Vec::new(),
            unchanged: Vec::new(),
        }
    );
    assert_eq!(
        routes(&stub),
        [
            route("POST", LOGIN),
            route("GET", SECRETS),
            route("POST", FOLDERS),
            route("POST", FOLDERS),
            route("POST", &write_path("DB_PASSWORD")),
            route("POST", &write_path("DB_URL")),
        ]
    );
    let seen = stub.requests();
    let folder = |name: &str, path: &str| {
        json!({"projectId": "proj-1", "workspaceId": "proj-1", "environment": "dev",
               "name": name, "path": path})
    };
    assert!(
        seen[2].json() == folder("platform", "/"),
        "the first folder body"
    );
    assert!(
        seen[3].json() == folder("app", "/platform"),
        "the second folder body"
    );
    let body = |value: &str| {
        json!({"projectId": "proj-1", "environment": "dev", "secretPath": "/platform/app",
               "secretValue": value, "type": "shared"})
    };
    assert!(seen[4].json() == body(VALUE), "the DB_PASSWORD body");
    assert!(
        seen[5].json() == body("postgres://db:5432/app"),
        "the DB_URL body"
    );
    for request in &seen[1..] {
        assert!(
            request.header("authorization") == Some(&format!("Bearer {TOKEN}")[..]),
            "a data request without the token: {} {}",
            request.method,
            request.path
        );
    }
}

#[tokio::test]
async fn an_existing_folder_answer_is_success() {
    let stub = Stub::start();
    stub.on("POST", LOGIN, login_ok(TOKEN, 2_592_000))
        .on(
            "GET",
            SECRETS,
            error(404, "SecretPathNotFound", "Folder not found"),
        )
        .on(
            "POST",
            FOLDERS,
            error(
                400,
                "BadRequest",
                "Folder with name 'platform' ALREADY EXISTS",
            ),
        )
        .on("POST", FOLDERS, folder_ok("app"))
        .on("POST", &write_path("A"), written("A"));
    let report = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must("writes");
    assert_eq!(report.created, names(&["A"]));
    assert_eq!(stub.count("POST", FOLDERS), 2);
    assert_eq!(stub.count("POST", &write_path("A")), 1);
}

#[tokio::test]
async fn another_folder_400_is_a_protocol_error() {
    let err = folder_fails_with(error(400, "BadRequest", "Invalid folder name")).await;
    assert!(
        matches!(&err, SecretError::Protocol { endpoint: "/api/v1/folders", detail }
            if detail.contains("400") && detail.contains("Invalid folder name")),
        "got {}",
        variant(&err)
    );
}

#[tokio::test]
async fn equal_values_are_skipped_and_changed_ones_patched() {
    let stub = listing(json!([
        secret("SAME", VALUE),
        secret("CHANGED", VALUE),
        secret("OTHER", VALUE)
    ]));
    stub.on("PATCH", &write_path("CHANGED"), written("CHANGED"))
        .on("POST", &write_path("NEW"), written("NEW"));
    let report = provider(&stub)
        .write_values(
            &scope(),
            &values(&[("SAME", VALUE), ("CHANGED", VALUE_2), ("NEW", VALUE_2)]),
        )
        .await
        .must("writes");
    assert_eq!(
        report,
        WriteReport {
            created: names(&["NEW"]),
            updated: names(&["CHANGED"]),
            unchanged: names(&["SAME"]),
        }
    );
    // `OTHER` is not named: it is never deleted (OQ7), nor is anything else.
    assert_eq!(
        routes(&stub),
        [
            route("POST", LOGIN),
            route("GET", SECRETS),
            route("PATCH", &write_path("CHANGED")),
            route("POST", &write_path("NEW")),
        ]
    );
    let patch = &stub.requests()[2];
    assert!(
        patch.json()["secretValue"] == json!(VALUE_2),
        "the PATCH body carries the new value"
    );
}

#[tokio::test]
async fn the_list_reads_own_values_without_imports() {
    let stub = listing(json!([]));
    stub.on("POST", &write_path("A"), written("A"));
    provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must("writes");
    let list = &stub.requests()[1];
    let want = [
        ("projectId", "proj-1"),
        ("environment", "dev"),
        ("secretPath", "/platform/app"),
        ("viewSecretValue", "true"),
        ("expandSecretReferences", "false"),
        ("includeImports", "false"),
        ("include_imports", "false"),
        ("recursive", "false"),
        ("includePersonalOverrides", "false"),
    ];
    for (key, value) in want {
        assert_eq!(list.query(key), [value], "query key {key}");
    }
    let keys: Vec<&str> = list.query.iter().map(|(k, _)| k.as_str()).collect();
    let want_keys: Vec<&str> = want.iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, want_keys, "the query order");
}

/// A server that sends imports anyway: an imported key is not the folder's own, so it is created
/// in the folder, never patched.
#[tokio::test]
async fn an_imported_key_is_not_an_own_value() {
    let stub = Stub::start();
    stub.on("POST", LOGIN, login_ok(TOKEN, 2_592_000))
        .on(
            "GET",
            SECRETS,
            Reply::json(
                200,
                &json!({"secrets": [], "imports": [{"secrets": [secret("A", VALUE_2)]}]}),
            ),
        )
        .on("POST", &write_path("A"), written("A"));
    let report = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must("writes");
    assert_eq!(report.created, names(&["A"]));
}

#[tokio::test]
async fn a_hidden_existing_value_is_permission_denied() {
    let stub = listing(json!([
        {"secretKey": "A", "secretValue": "<hidden-by-infisical>", "secretValueHidden": true,
         "type": "shared"}
    ]));
    let err = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must_fail("the write");
    assert!(
        matches!(&err, SecretError::PermissionDenied { detail } if detail.contains("\"A\"")),
        "got {}",
        variant(&err)
    );
    assert_eq!(routes(&stub).len(), 2, "nothing is written");
}

#[tokio::test]
async fn a_refused_token_logs_in_once_and_retries_the_write() {
    let stub = listing(json!([]));
    stub.on("POST", LOGIN, login_ok(TOKEN_2, 2_592_000))
        .on(
            "POST",
            &write_path("A"),
            error(401, "UnauthorizedError", "expired"),
        )
        .on("POST", &write_path("A"), written("A"));
    let report = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must("writes after one re-login");
    assert_eq!(report.created, names(&["A"]));
    assert_eq!(stub.count("POST", LOGIN), 2);
    let last = stub.requests().pop().expect("a request");
    assert!(
        last.header("authorization") == Some(&format!("Bearer {TOKEN_2}")[..]),
        "the retry carries the fresh token"
    );

    // A token refused again right after the fresh login is an error, not a loop.
    let stub = listing(json!([]));
    stub.on(
        "POST",
        &write_path("A"),
        error(403, "TokenError", "bad token"),
    );
    let err = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must_fail("a token refused twice");
    assert!(
        matches!(
            &err,
            SecretError::Protocol {
                endpoint: "/api/v4/secrets/{secretName}",
                ..
            }
        ),
        "got {}",
        variant(&err)
    );
    assert_eq!(stub.count("POST", LOGIN), 2, "one re-login per call");
    assert_eq!(stub.count("POST", &write_path("A")), 2);

    // A token refused on the own-values list: one re-login, then the list and the write.
    let stub = Stub::start();
    stub.on("POST", LOGIN, login_ok(TOKEN, 2_592_000))
        .on("POST", LOGIN, login_ok(TOKEN_2, 2_592_000))
        .on("GET", SECRETS, error(401, "UnauthorizedError", "expired"))
        .on("GET", SECRETS, own(json!([])))
        .on("POST", &write_path("A"), written("A"));
    let report = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must("writes after a re-login on the list");
    assert_eq!(report.created, names(&["A"]));
    assert_eq!(stub.count("POST", LOGIN), 2);
    assert_eq!(stub.count("GET", SECRETS), 2);
    let bearers: Vec<Option<String>> = stub
        .requests()
        .iter()
        .filter(|r| r.method != "POST" || r.path != LOGIN)
        .map(|r| r.header("authorization").map(str::to_owned))
        .collect();
    assert!(
        bearers[0].as_deref() == Some(&format!("Bearer {TOKEN}")[..])
            && bearers[1..]
                .iter()
                .all(|b| b.as_deref() == Some(&format!("Bearer {TOKEN_2}")[..])),
        "the list's retry and the write carry the fresh token"
    );

    // A token refused on the first folder POST spends the call's one re-login: a `TokenError`
    // on the secret POST after it ends the call, with exactly two logins.
    let stub = Stub::start();
    stub.on("POST", LOGIN, login_ok(TOKEN, 2_592_000))
        .on("POST", LOGIN, login_ok(TOKEN_2, 2_592_000))
        .on(
            "GET",
            SECRETS,
            error(404, "SecretPathNotFound", "Folder not found"),
        )
        .on("POST", FOLDERS, error(401, "UnauthorizedError", "expired"))
        .on("POST", FOLDERS, folder_ok("platform"))
        .on(
            "POST",
            &write_path("A"),
            error(403, "TokenError", "bad token"),
        );
    let err = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must_fail("a token refused on the folder, then on the secret");
    assert!(
        matches!(
            &err,
            SecretError::Protocol {
                endpoint: "/api/v4/secrets/{secretName}",
                ..
            }
        ),
        "got {}",
        variant(&err)
    );
    assert_eq!(stub.count("POST", LOGIN), 2, "one re-login per call");
    assert_eq!(stub.count("POST", FOLDERS), 3);
    assert_eq!(stub.count("POST", &write_path("A")), 1);
}

#[tokio::test]
async fn a_create_race_with_an_equal_value_is_unchanged() {
    // The list saw no `A`; another writer created it with the same value before the POST.
    let stub = listing(json!([]));
    stub.on("GET", SECRETS, own(json!([secret("A", VALUE)])))
        .on(
            "POST",
            &write_path("A"),
            error(400, "BadRequest", "Secret already exist"),
        )
        .on("POST", &write_path("B"), written("B"));
    let report = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE), ("B", VALUE_2)]))
        .await
        .must("a create race with an equal value");
    assert_eq!(
        report,
        WriteReport {
            created: names(&["B"]),
            updated: vec![],
            unchanged: names(&["A"]),
        }
    );
    assert_eq!(stub.count("GET", SECRETS), 2, "the folder is read again");
    assert_eq!(stub.count("PATCH", &write_path("A")), 0, "never a PATCH");
}

#[tokio::test]
async fn a_create_race_with_another_value_is_refused_without_the_value() {
    let stub = listing(json!([]));
    stub.on("GET", SECRETS, own(json!([secret("A", VALUE_2)])))
        .on(
            "POST",
            &write_path("A"),
            error(400, "BadRequest", "Secrets already exists"),
        );
    let err = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must_fail("a create race with another value");
    assert_err(
        &err,
        &SecretError::Protocol {
            endpoint: "/api/v4/secrets/{secretName}",
            detail: "another writer created `A` in dev /platform/app while this write ran, with \
                     another value; it was left as is, and a retry adopts it"
                .to_owned(),
        },
    );
    let shown = format!("{err} {err:?}");
    for sentinel in [VALUE, VALUE_2] {
        assert!(!shown.contains(sentinel), "the error carries a value");
    }
    assert_eq!(stub.count("PATCH", &write_path("A")), 0, "never a PATCH");
    assert_eq!(stub.count("POST", &write_path("A")), 1);
}

#[tokio::test]
async fn a_403_is_write_denied_without_the_value() {
    let err = post_fails_with(error(
        403,
        "PermissionDenied",
        &format!("You are not allowed to set {VALUE}"),
    ))
    .await;
    assert_err(
        &err,
        &SecretError::WriteDenied {
            detail: "writing `A` to dev /platform/app was refused (403 PermissionDenied)"
                .to_owned(),
        },
    );
    assert!(
        !err.to_string().contains(VALUE),
        "the sentence quotes the value"
    );

    // The folder endpoint may quote its (cleaned) message: it carries no value.
    let err = folder_fails_with(error(
        403,
        "PermissionDenied",
        "No folder create permission",
    ))
    .await;
    assert_err(
        &err,
        &SecretError::WriteDenied {
            detail: "No folder create permission".to_owned(),
        },
    );
}

#[tokio::test]
async fn a_429_is_rate_limited() {
    let err =
        post_fails_with(error(429, "RateLimit", "slow down").header("Retry-After", "7")).await;
    assert_err(
        &err,
        &SecretError::RateLimited {
            retry_after_secs: Some(7),
        },
    );
    let err = folder_fails_with(error(429, "RateLimit", "slow down")).await;
    assert_err(
        &err,
        &SecretError::RateLimited {
            retry_after_secs: None,
        },
    );
}

#[tokio::test]
async fn an_old_server_is_unsupported() {
    let err = post_fails_with(fastify_404("POST", &write_path("A"))).await;
    assert_err(
        &err,
        &SecretError::UnsupportedServer {
            endpoint: "/api/v4/secrets/{secretName}",
        },
    );
    let err = folder_fails_with(fastify_404("POST", FOLDERS)).await;
    assert_err(
        &err,
        &SecretError::UnsupportedServer {
            endpoint: "/api/v1/folders",
        },
    );
}

#[tokio::test]
async fn a_write_error_never_quotes_the_server_message() {
    let err = post_fails_with(error(
        400,
        "BadRequest",
        &format!("Invalid secretValue {VALUE} for key A"),
    ))
    .await;
    assert_err(
        &err,
        &SecretError::Protocol {
            endpoint: "/api/v4/secrets/{secretName}",
            detail: "status 400 BadRequest writing `A`".to_owned(),
        },
    );
}

#[tokio::test]
async fn no_value_appears_in_any_error_or_debug() {
    let echo = format!("echo {VALUE} {VALUE_2}");
    let array = Reply::json(
        422,
        &json!({"message": [echo.clone()], "error": "ValidationError", "statusCode": 422}),
    );
    let scenarios = [
        error(400, "BadRequest", &echo),
        error(403, "PermissionDenied", &echo),
        error(404, "NotFound", &echo),
        error(404, "SecretNotFound", &echo),
        error(409, "Conflict", &echo),
        array,
        error(500, "InternalServerError", &echo),
        Reply::text(502, &echo),
    ];
    for reply in scenarios {
        let status = reply.status;
        let err = post_fails_with(reply).await;
        let (shown, debug) = (err.to_string(), format!("{err:?}"));
        for sentinel in [VALUE, VALUE_2] {
            assert!(
                !shown.contains(sentinel) && !debug.contains(sentinel),
                "a {status} answer leaks a value through {}",
                variant(&err)
            );
        }
    }

    // A PATCH that fails says nothing of the old or the new value either.
    let stub = listing(json!([secret("A", VALUE)]));
    stub.on("PATCH", &write_path("A"), error(400, "BadRequest", &echo));
    let err = provider(&stub)
        .write_values(&scope(), &values(&[("A", VALUE_2)]))
        .await
        .must_fail("the patch");
    let (shown, debug) = (err.to_string(), format!("{err:?}"));
    for sentinel in [VALUE, VALUE_2] {
        assert!(
            !shown.contains(sentinel) && !debug.contains(sentinel),
            "a failed PATCH leaks a value"
        );
    }

    // The report and the provider name keys only.
    let stub = listing(json!([secret("A", VALUE)]));
    stub.on("POST", &write_path("B"), written("B"));
    let provider = provider(&stub);
    let report = provider
        .write_values(&scope(), &values(&[("A", VALUE), ("B", VALUE_2)]))
        .await
        .must("writes");
    let debug = format!("{report:?} {provider:?}");
    for sentinel in [VALUE, VALUE_2, TOKEN] {
        assert!(!debug.contains(sentinel), "a Debug leaks a sentinel");
    }
}

#[tokio::test]
async fn the_login_latch_also_guards_writes() {
    let stub = Stub::start();
    stub.on(
        "POST",
        LOGIN,
        error(401, "UnauthorizedError", "Invalid credentials"),
    );
    let provider = provider(&stub);
    let first = provider
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must_fail("the first write");
    assert_err(&first, &SecretError::BadCredentials);
    let second = provider
        .write_values(&scope(), &values(&[("A", VALUE)]))
        .await
        .must_fail("the second write");
    assert_err(&second, &SecretError::LoginRefusedEarlier);
    assert_eq!(
        routes(&stub),
        [route("POST", LOGIN)],
        "no write request, and no second login"
    );
}

#[tokio::test]
async fn an_empty_write_sends_nothing() {
    let stub = Stub::start();
    let report = provider(&stub)
        .write_values(&scope(), &values(&[]))
        .await
        .must("an empty write");
    assert_eq!(report, WriteReport::default());
    assert!(
        stub.requests().is_empty(),
        "no request for nothing to write"
    );
}
