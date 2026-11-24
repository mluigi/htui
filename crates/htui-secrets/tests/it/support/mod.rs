//! A loopback stand-in for Infisical (MOD-10 M2): HTTP/1.1 on a std thread, scripted answers per
//! `(method, path)`, every request recorded **before** it is answered.
//!
//! Extends `htui-store`'s `model.rs` stub with methods, query, headers, body and per-route
//! sequences. No new dev-dependency: `url` and `serde_json` are regular dependencies of the crate.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use htui_core::secret::{MachineIdentity, SecretError, SecretScope};
use htui_secrets::{InfisicalConfig, InfisicalProvider};
use serde_json::json;

/// The scripted routes: `(method, path)` → the answers still to give.
type Script = Arc<Mutex<HashMap<(String, String), VecDeque<Reply>>>>;

/// One scripted answer.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The `Content-Length` announced instead of `body.len()` (see [`Reply::truncated`]).
    pub declared_length: Option<usize>,
    /// How long to wait, after recording the request, before answering (see [`Reply::delayed`]).
    pub delay: Option<Duration>,
    /// No `Content-Length` at all: the body ends when the connection closes (see
    /// [`Reply::without_length`]).
    pub undeclared_length: bool,
}

impl Reply {
    /// `status` with a JSON body and `Content-Type: application/json`.
    pub fn json(status: u16, body: &serde_json::Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: serde_json::to_vec(body).expect("a JSON value serialises"),
            declared_length: None,
            delay: None,
            undeclared_length: false,
        }
    }

    /// `status` with a raw text body (a non-JSON answer).
    pub fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body: body.as_bytes().to_vec(),
            declared_length: None,
            delay: None,
            undeclared_length: false,
        }
    }

    /// `status` with `Location: location` and no body.
    pub fn redirect(status: u16, location: &str) -> Self {
        Self {
            status,
            headers: vec![("Location".to_owned(), location.to_owned())],
            body: Vec::new(),
            declared_length: None,
            delay: None,
            undeclared_length: false,
        }
    }

    /// One extra header (e.g. `Retry-After`).
    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Sends no `Content-Length`: the client learns the body's size only by reading it to the
    /// close (`Connection: close` delimits it).
    #[must_use]
    pub fn without_length(mut self) -> Self {
        self.undeclared_length = true;
        self
    }

    /// Answers only after `delay`: the request is recorded at once, so a client that gives up
    /// earlier has still been seen. The stub serves one connection at a time, so later
    /// connections wait behind it.
    #[must_use]
    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    /// Announces a `Content-Length` of `declared` but sends only the body, then closes: the
    /// client sees the status and headers, and its body read fails part-way.
    #[must_use]
    pub fn truncated(mut self, declared: usize) -> Self {
        assert!(
            declared > self.body.len(),
            "a truncated reply must announce more than it sends"
        );
        self.declared_length = Some(declared);
        self
    }
}

/// One recorded request.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    /// The path without the query.
    pub path: String,
    /// Decoded query pairs, in order.
    pub query: Vec<(String, String)>,
    /// Header names lowercased.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// A header by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Every value of a query key.
    pub fn query(&self, key: &str) -> Vec<&str> {
        self.query
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// The body as JSON. Panics (naming the path, never the body) if it is not JSON.
    pub fn json(&self) -> serde_json::Value {
        match serde_json::from_slice(&self.body) {
            Ok(value) => value,
            Err(_) => panic!("the body sent to {} is not JSON", self.path),
        }
    }
}

/// The stub. Each test owns one.
#[derive(Debug)]
pub struct Stub {
    addr: SocketAddr,
    script: Script,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Stub {
    /// Binds `127.0.0.1:0` (never `localhost`, which may resolve to `::1` first) and serves
    /// connections one at a time on a std thread.
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let addr = listener.local_addr().expect("the stub's address");
        let script: Script = Arc::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (routes, record) = (Arc::clone(&script), Arc::clone(&seen));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                serve(&stream, &routes, &record);
            }
        });
        Self { addr, script, seen }
    }

    /// Appends `reply` to the route's queue. Each request pops the front; the **last** reply of a
    /// queue is sticky (served for every later request).
    pub fn on(&self, method: &str, path: &str, reply: Reply) -> &Self {
        self.script
            .lock()
            .expect("the stub's script")
            .entry((method.to_owned(), path.to_owned()))
            .or_default()
            .push_back(reply);
        self
    }

    /// `http://127.0.0.1:<port>`.
    pub fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Every request so far, in arrival order.
    pub fn requests(&self) -> Vec<Request> {
        self.seen.lock().expect("the stub's log").clone()
    }

    /// How many requests hit `(method, path)`.
    pub fn count(&self, method: &str, path: &str) -> usize {
        self.requests()
            .iter()
            .filter(|r| r.method == method && r.path == path)
            .count()
    }
}

/// A loopback base URL whose connect is refused at once, for the `Unreachable` cases. Keep it
/// alive for as long as the URL is used.
///
/// Race-free: the port is **held** on `127.0.0.1` for the guard's lifetime, so no stub (they all
/// bind `127.0.0.1:0`) can be handed it, and no wildcard listener can take it either. The URL
/// names `127.0.0.2`, another loopback address (Linux routes all of `127.0.0.0/8` to `lo`) on
/// which nothing listens on that port: the kernel answers the SYN with a reset, a connect error.
/// Pointing at the held listener itself would not do: an unaccepted connection still completes
/// its handshake through the backlog, and the request would time out instead of being refused.
#[derive(Debug)]
pub struct ClosedPort {
    _held: TcpListener,
    base: String,
}

impl ClosedPort {
    /// Reserves the port.
    pub fn new() -> Self {
        let held = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let port = held.local_addr().expect("the port's address").port();
        Self {
            _held: held,
            base: format!("http://127.0.0.2:{port}"),
        }
    }

    /// `http://127.0.0.2:<port>`.
    pub fn base(&self) -> &str {
        &self.base
    }
}

/// One request on one connection, recorded, then answered with `Connection: close`.
fn serve(stream: &TcpStream, script: &Script, seen: &Mutex<Vec<Request>>) {
    // H-7: headers and body come from the same reader, which may already hold body bytes.
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return;
    };
    let (method, target) = (method.to_owned(), target.to_owned());
    let mut headers = Vec::new();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim().to_owned());
            if name == "content-length" {
                length = value.parse().unwrap_or(0);
            }
            headers.push((name, value));
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (
            path.to_owned(),
            url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect(),
        ),
        None => (target.clone(), Vec::new()),
    };
    let key = (method.clone(), path.clone());
    seen.lock().expect("the stub's log").push(Request {
        method,
        path,
        query,
        headers,
        body,
    });
    let reply = {
        let mut script = script.lock().expect("the stub's script");
        match script.get_mut(&key) {
            Some(queue) if queue.len() > 1 => queue.pop_front(),
            Some(queue) => queue.front().cloned(),
            None => None,
        }
    }
    .unwrap_or_else(|| {
        Reply::json(
            418,
            &serde_json::json!({"message": "stub: unscripted route"}),
        )
    });
    if let Some(delay) = reply.delay {
        std::thread::sleep(delay);
    }
    let mut head = format!("HTTP/1.1 {} X\r\nConnection: close\r\n", reply.status);
    if !reply.undeclared_length {
        let length = reply.declared_length.unwrap_or(reply.body.len());
        head.push_str(&format!("Content-Length: {length}\r\n"));
    }
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let mut out = stream;
    let _ = out.write_all(head.as_bytes());
    let _ = out.write_all(&reply.body);
    let _ = out.flush();
}

// ---------------------------------------------------------------------------------------------
// Shared by the read (`infisical.rs`) and write (`infisical_write.rs`) cases
// ---------------------------------------------------------------------------------------------

/// Sentinels (H-8): no assert message interpolates these or an error that might carry one.
pub const CLIENT_ID: &str = "cid-sentinel-1";
pub const CLIENT_SECRET: &str = "csecret-sentinel-1";
pub const TOKEN: &str = "tok-sentinel-1";
pub const TOKEN_2: &str = "tok-sentinel-2";

pub const LOGIN: &str = "/api/v1/auth/universal-auth/login";
pub const SECRETS: &str = "/api/v4/secrets";

/// H-8: `expect` and `unwrap_err` print the other side of the `Result` on failure, which for a
/// `SecretError` could be a leak. These name the case and the error variant only.
pub trait Quiet<T> {
    fn must(self, case: &str) -> T;
    fn must_fail(self, case: &str) -> SecretError;
}

impl<T> Quiet<T> for Result<T, SecretError> {
    #[track_caller]
    fn must(self, case: &str) -> T {
        match self {
            Ok(v) => v,
            Err(e) => panic!("{case}: failed with {}", variant(&e)),
        }
    }

    #[track_caller]
    fn must_fail(self, case: &str) -> SecretError {
        match self {
            Ok(_) => panic!("{case}: succeeded"),
            Err(e) => e,
        }
    }
}

/// H-8: `assert_eq!` on errors prints both on failure; this names the two variants only.
#[track_caller]
pub fn assert_err(got: &SecretError, want: &SecretError) {
    assert!(
        got == want,
        "wrong error: got {} where {} was expected",
        variant(got),
        variant(want)
    );
}

pub fn identity() -> MachineIdentity {
    MachineIdentity::new(CLIENT_ID, CLIENT_SECRET)
}

pub fn login_ok(token: &str, expires_in: u64) -> Reply {
    Reply::json(
        200,
        &json!({"accessToken": token, "expiresIn": expires_in, "accessTokenMaxTTL": 2_592_000,
                "tokenType": "Bearer"}),
    )
}

pub fn error(status: u16, name: &str, message: &str) -> Reply {
    Reply::json(
        status,
        &json!({"reqId": "req-1", "statusCode": status, "message": message, "error": name}),
    )
}

/// Fastify's default 404 for an unknown route.
pub fn fastify_404(method: &str, path: &str) -> Reply {
    Reply::json(
        404,
        &json!({"message": format!("Route {method}:{path} not found"), "error": "Not Found",
                "statusCode": 404}),
    )
}

pub fn provider(stub: &Stub) -> InfisicalProvider {
    InfisicalProvider::new(InfisicalConfig::new(stub.base()), identity())
        .must("a provider on the stub")
}

pub fn scope() -> SecretScope {
    SecretScope::new("proj-1", "dev", "/app").must("a valid scope")
}

/// Exhaustive, no wildcard: a new variant fails to compile here and needs a scenario.
pub fn variant(e: &SecretError) -> &'static str {
    match e {
        SecretError::NoIdentity => "NoIdentity",
        SecretError::Config(_) => "Config",
        SecretError::Unreachable { .. } => "Unreachable",
        SecretError::BadCredentials => "BadCredentials",
        SecretError::IdentityLocked => "IdentityLocked",
        SecretError::LoginRefusedEarlier => "LoginRefusedEarlier",
        SecretError::LoginCoolingDown { .. } => "LoginCoolingDown",
        SecretError::ProjectNotFound => "ProjectNotFound",
        SecretError::PathNotFound { .. } => "PathNotFound",
        SecretError::PermissionDenied { .. } => "PermissionDenied",
        SecretError::WriteDenied { .. } => "WriteDenied",
        SecretError::RateLimited { .. } => "RateLimited",
        SecretError::UnsupportedServer { .. } => "UnsupportedServer",
        SecretError::InvalidKey { .. } => "InvalidKey",
        SecretError::InvalidValue { .. } => "InvalidValue",
        // Raised by `htui_core::secret::check_env`, never by the provider.
        SecretError::ReservedKey { .. } => "ReservedKey",
        SecretError::Protocol { .. } => "Protocol",
    }
}
