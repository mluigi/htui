//! Shared fixtures of the tool installer's cases (plan MOD-179 M1): the loopback HTTP responder,
//! a box made of directories under a `tempdir`, a probe spec naming only the tools a case lists,
//! and fixed hardware.
//!
//! The responder is `install.rs`'s, copied rather than shared: that file's cases pin its exact
//! shape (the `HEAD` override, the conditional request, the split body), and a change made for a
//! tool case must not move an agent case. Every case that uses it runs **offline** and writes only
//! under its own `tempdir`, so a `cargo test` on the maintainer's box never touches the real
//! install root.
//!
//! There is no `start_paused` anywhere near these fixtures: the tool cases spawn real children
//! and talk to a real socket, and paused time would fire their timeouts instantly.
// Each consuming file (`tool_plan`, `tool_manager`, `tool_archive`) uses what it needs.
#![allow(dead_code)]
#![expect(
    clippy::disallowed_methods,
    reason = "test fakes run under no TUI panic hook"
)]

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use htui_agent::box_probe::hardware::{FixedHardware, Hardware};
use htui_agent::box_probe::spec::{EffectiveSpec, Spec, effective};
use htui_agent::launch::{ToolProbe, VersionProbe};
use htui_agent::probe::{INSTALL_ROOT_VAR, ProbeEnv};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

// ---------------------------------------------------------------------------------------------
// The fixture server
// ---------------------------------------------------------------------------------------------

/// One scripted answer: what the responder sends for one path.
#[derive(Debug, Clone, Default)]
pub struct Route {
    /// The status line's code.
    pub status: u16,
    /// Extra response headers. A `content-length` here **overrides** the body's real length,
    /// which is how a `HEAD` case declares a size while sending nothing.
    pub headers: Vec<(String, String)>,
    /// The body, sent for every method but `HEAD`.
    pub body: Vec<u8>,
    /// How long to sit on the request before answering.
    pub delay: Duration,
    /// When non-zero, the body is sent in two halves with this pause between them, so a cancel
    /// can land between two chunks.
    pub chunk_delay: Duration,
}

impl Route {
    /// `200` with `body`.
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            ..Self::default()
        }
    }

    /// `200` with `value` as JSON.
    pub fn json(value: &serde_json::Value) -> Self {
        Self::ok(serde_json::to_vec(value).expect("a JSON value serialises"))
    }
}

/// A loopback HTTP/1.1 responder with a scripted route table and a request recorder.
#[derive(Debug, Clone)]
pub struct Fixture {
    addr: SocketAddr,
    log: Arc<Mutex<Vec<String>>>,
    routes: Arc<Mutex<HashMap<String, Route>>>,
}

impl Fixture {
    /// Binds an ephemeral port and starts accepting.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("an ephemeral loopback port");
        let addr = listener.local_addr().expect("the bound address");
        let fixture = Self {
            addr,
            log: Arc::new(Mutex::new(Vec::new())),
            routes: Arc::new(Mutex::new(HashMap::new())),
        };
        let serving = fixture.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let serving = serving.clone();
                tokio::spawn(async move { serving.answer(stream).await });
            }
        });
        fixture
    }

    /// An address nothing listens on: bound, read, and immediately dropped.
    pub async fn refused() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("an ephemeral loopback port");
        listener.local_addr().expect("the bound address")
    }

    /// `http://127.0.0.1:<port>`, the value a configurable base takes.
    pub fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// The absolute URL of one path on this server.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// Scripts one path.
    pub fn route(&self, path: &str, route: Route) {
        self.routes
            .lock()
            .expect("the route table")
            .insert(path.to_owned(), route);
    }

    /// Every request line the responder has seen, as `"<METHOD> <PATH>"`, in order.
    pub fn lines(&self) -> Vec<String> {
        self.log.lock().expect("the recorder").clone()
    }

    /// Reads one request, records it, and writes the scripted answer.
    async fn answer(self, mut stream: TcpStream) {
        let Some(head) = read_head(&mut stream).await else {
            return;
        };
        let Some(request_line) = head.lines().next() else {
            return;
        };
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let target = parts.next().unwrap_or_default().to_owned();
        let path = target
            .split(['?', '#'])
            .next()
            .unwrap_or(&target)
            .to_owned();
        self.log
            .lock()
            .expect("the recorder")
            .push(format!("{method} {path}"));

        // The guard is dropped before the first `.await` below: no lock across a suspension.
        let route = self
            .routes
            .lock()
            .expect("the route table")
            .get(&path)
            .cloned();
        let Some(route) = route else {
            let _ = stream.write_all(NOT_FOUND).await;
            return;
        };
        if !route.delay.is_zero() {
            tokio::time::sleep(route.delay).await;
        }

        let declared = route
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-length"));
        let mut response = format!("HTTP/1.1 {} {}\r\n", route.status, reason(route.status));
        response.push_str("connection: close\r\n");
        for (name, value) in &route.headers {
            response.push_str(&format!("{name}: {value}\r\n"));
        }
        if !declared {
            response.push_str(&format!("content-length: {}\r\n", route.body.len()));
        }
        response.push_str("\r\n");

        let _ = stream.write_all(response.as_bytes()).await;
        if method != "HEAD" {
            if route.chunk_delay.is_zero() {
                let _ = stream.write_all(&route.body).await;
            } else {
                let (first, second) = route.body.split_at(route.body.len() / 2);
                let _ = stream.write_all(first).await;
                let _ = stream.flush().await;
                tokio::time::sleep(route.chunk_delay).await;
                let _ = stream.write_all(second).await;
            }
        }
        let _ = stream.flush().await;
    }
}

/// What an unscripted path answers.
const NOT_FOUND: &[u8] =
    b"HTTP/1.1 404 Not Found\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";

/// The reason phrase for the statuses this responder sends.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Internal Server Error",
    }
}

/// Reads bytes until the blank line that ends the request head.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if stream.read(&mut byte).await.ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            return String::from_utf8(head).ok();
        }
        if head.len() > 16 * 1024 {
            return None;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The box
// ---------------------------------------------------------------------------------------------

/// A box made of directories under `tmp`: `cwd`, `home`, the install root `root`, and exactly
/// `path_dirs` as `PATH`, in order.
///
/// The install root is injected as [`INSTALL_ROOT_VAR`] and asserted to be under `tmp`, so no case
/// can reach `~/.local/share/htui/agents`. The platform is this host's, because the fake
/// managers and tools are this host's executables.
pub fn fake_env(tmp: &Path, path_dirs: &[PathBuf]) -> ProbeEnv {
    for dir in ["cwd", "home", "root"] {
        std::fs::create_dir_all(tmp.join(dir)).expect("fixture directory");
    }
    let path = std::env::join_paths(path_dirs).expect("PATH entries join");
    let mut vars = BTreeMap::new();
    vars.insert("PATH".to_owned(), path.to_string_lossy().into_owned());
    vars.insert(
        INSTALL_ROOT_VAR.to_owned(),
        tmp.join("root").to_string_lossy().into_owned(),
    );
    ProbeEnv {
        cwd: tmp.join("cwd"),
        platform: htui_agent::probe::platform_key(),
        home: Some(tmp.join("home")),
        vars,
        versions: false,
        version_timeout: Duration::from_secs(5),
    }
}

/// The install root [`fake_env`] injected.
pub fn root(tmp: &Path) -> PathBuf {
    tmp.join("root")
}

/// A probe spec with exactly `tools`, as `(name, version args, pattern)`; an empty `args` with an
/// empty pattern is a presence-only probe. No tags, no GPU vendors.
pub fn test_spec(tools: &[(&str, &[&str], &str)]) -> EffectiveSpec {
    let tools = tools
        .iter()
        .map(|(name, args, pattern)| {
            let version = (!pattern.is_empty()).then(|| VersionProbe {
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                pattern: (*pattern).to_owned(),
                min: None,
            });
            (
                (*name).to_owned(),
                ToolProbe::Path {
                    names: vec![(*name).to_owned()],
                    version,
                },
            )
        })
        .collect();
    let spec = Spec {
        tools,
        tags: Vec::new(),
        gpu_vendors: Vec::new(),
    };
    effective(&spec, None)
}

/// A box whose hardware reads as a named CPU and nothing else.
pub fn hardware() -> FixedHardware {
    FixedHardware(Hardware {
        os_version: "test os".to_owned(),
        cpu: "test cpu".to_owned(),
        ram_mb: Some(1024),
        display_vendors: Vec::new(),
    })
}
