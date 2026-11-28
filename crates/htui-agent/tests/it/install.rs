//! The registry reader and the install pre-flight (plan MOD-20 T4, D9, D11–D13, D20).
//!
//! Every case here runs **offline**, against a hand-rolled HTTP/1.1 responder on a loopback
//! [`TcpListener`], and every case writes under a `tempdir`. Both are deliberate. The responder is
//! what makes plan D13 — *no archive body byte before consent* — an assertion rather than a hope:
//! it records every request line it is sent, so a speculative range request added by a future
//! change fails `the_pre_flight_issues_one_get_and_one_head_and_nothing_else` immediately. The
//! temporary root is what keeps a `cargo test` on the maintainer's own box from writing into
//! `~/.local/share/htui/agents`, which [`InstallConfig::root_override`] exists for: `set_var` is
//! `unsafe` and forbidden here, so the install root travels as data.
//!
//! There is deliberately **no** `#[tokio::test(start_paused = true)]` in this file (blueprint
//! H-18): paused time auto-advances past a fifteen-second client timeout while the socket is not
//! yet readable, and every fetch case would fail for a reason that has nothing to do with the
//! code. Time that has to move in a test moves through `plan()`'s `now` argument instead.
//!
//! This file may name a vendor; the `install/` sources may not (`R-AGT-5`, enforced by
//! `the_installer_names_no_vendor` in `tests/extensibility.rs`).

#![expect(
    clippy::disallowed_methods,
    reason = "test fakes run under no TUI panic hook"
)]

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::{TimeDelta, Utc};
use htui_agent::acp::{AcpIo, Handshake, handshake};
use htui_agent::driver::DriverFuture;
use htui_agent::error::DriverError;
use htui_agent::install::http::content_length_header;
use htui_agent::install::layout::{Layout, nonce};
use htui_agent::install::{
    ArchiveFormat, Consent, InstallConfig, InstallError, InstallJob, InstallOutcome, InstallPhase,
    InstallProgress, InstallRecord, Installer, Manifest, PlanError, STAGING_MAX_AGE, Throttle,
    install, plan,
};
use htui_agent::launch::{AcpSettings, ResolvedLaunch};
use htui_agent::probe::{
    INSTALL_ROOT_VAR, ProbeContext, ProbeEnv, ProbeOutcome, ProbeSnapshot, ProbeStatus, Tier2,
    install_root, resolve_tool,
};
use htui_core::model::{Agent, AgentId, Billing, BoxId, Transport};
use reqwest::header::{CONTENT_LENGTH, HeaderMap, HeaderValue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------------------------
// The fixture server
// ---------------------------------------------------------------------------------------------

/// One scripted answer: what the responder sends for one path.
#[derive(Debug, Clone, Default)]
struct Route {
    status: u16,
    /// Extra response headers. A `content-length` here **overrides** the body's real length,
    /// which is how the `HEAD` cases declare 682 MB while sending nothing.
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// When set and the request's `If-None-Match` matches, the answer is `304` with no body.
    etag: Option<String>,
    /// How long to sit on the request before answering — the stall a client timeout has to cut.
    delay: Duration,
    /// When non-zero, the body is sent in two halves with this pause between them.
    ///
    /// It is what makes a cancellation land inside [`fetch::download`]'s `select!` rather than at
    /// the check that guards the top of its loop: without a gap between chunks, a body this small
    /// arrives whole before any token could be tripped, and the case would prove nothing about the
    /// arm hazard H-6 is written about.
    ///
    /// [`fetch::download`]: htui_agent::install::fetch::download
    chunk_delay: Duration,
}

/// One request the responder saw.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Recorded {
    /// `"<METHOD> <PATH>"`, which is what D13's assertion is written in terms of.
    line: String,
    if_none_match: Option<String>,
}

/// A loopback HTTP/1.1 responder with a scripted route table and a request recorder.
#[derive(Debug, Clone)]
struct Fixture {
    addr: SocketAddr,
    log: Arc<Mutex<Vec<Recorded>>>,
    routes: Arc<Mutex<HashMap<String, Route>>>,
}

impl Fixture {
    /// Binds an ephemeral port and starts accepting.
    async fn start() -> Self {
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
    async fn refused() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("an ephemeral loopback port");
        listener.local_addr().expect("the bound address")
    }

    /// `http://127.0.0.1:<port>`, the value [`InstallConfig::registry_base`] takes.
    fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// The absolute URL of one path on this server.
    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// Scripts one path.
    fn route(&self, path: &str, route: Route) {
        self.routes
            .lock()
            .expect("the route table")
            .insert(path.to_owned(), route);
    }

    /// Every request line the responder has seen, in order.
    fn lines(&self) -> Vec<String> {
        self.log
            .lock()
            .expect("the recorder")
            .iter()
            .map(|seen| seen.line.clone())
            .collect()
    }

    /// The full recording, for the conditional-request case.
    fn recorded(&self) -> Vec<Recorded> {
        self.log.lock().expect("the recorder").clone()
    }

    /// Reads one request, records it, and writes the scripted answer.
    async fn answer(self, mut stream: TcpStream) {
        let Some(head) = read_head(&mut stream).await else {
            return;
        };
        let mut lines = head.lines();
        let Some(request_line) = lines.next() else {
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
        let if_none_match = lines.find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("if-none-match")
                .then(|| value.trim().to_owned())
        });
        self.log.lock().expect("the recorder").push(Recorded {
            line: format!("{method} {path}"),
            if_none_match: if_none_match.clone(),
        });

        // The guard is dropped before the first `.await` below, on purpose: this file lives by the
        // same rule the worker does — no lock is ever held across a suspension point.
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

        let not_modified = route
            .etag
            .as_ref()
            .is_some_and(|tag| if_none_match.as_deref() == Some(tag.as_str()));
        let status = if not_modified { 304 } else { route.status };
        let declared = route
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, value)| value.clone());

        let mut response = format!("HTTP/1.1 {status} {}\r\n", reason(status));
        response.push_str("connection: close\r\n");
        for (name, value) in &route.headers {
            response.push_str(&format!("{name}: {value}\r\n"));
        }
        if let Some(tag) = &route.etag {
            response.push_str(&format!("etag: {tag}\r\n"));
        }
        if !not_modified && declared.is_none() {
            response.push_str(&format!("content-length: {}\r\n", route.body.len()));
        }
        response.push_str("\r\n");

        let send_body = !not_modified && method != "HEAD";
        let _ = stream.write_all(response.as_bytes()).await;
        if send_body {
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

/// The reason phrase for the four statuses this responder sends.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        304 => "Not Modified",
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
// Fixtures: the pinned registry, the rows, the box
// ---------------------------------------------------------------------------------------------

/// The archive size the real `antigravity-acp` `linux-x86_64` zip reports, to the byte.
///
/// The number is the point: `reqwest::Response::content_length()` answers `Some(0)` for the same
/// `HEAD`, because a `HEAD` has no body (hazard H-2).
const REAL_ARCHIVE_BYTES: u64 = 681_969_407;

/// `tests/fixtures/registry.json`: the two live entries, verbatim, as fetched on 2026-09-09.
fn pinned_registry() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/registry.json");
    let text = std::fs::read_to_string(path).expect("the pinned registry is readable");
    serde_json::from_str(&text).expect("the pinned registry is JSON")
}

/// The pinned document with one entry's archive URL pointed at the fixture server.
///
/// The document is otherwise untouched: the `cmd`, `args`, `sha256`, `license` and `license_url`
/// a plan is asserted against are the registry's own words, not the test's.
fn with_archive(mut document: Value, id: &str, platform: &str, url: &str) -> Value {
    let agents = document["agents"]
        .as_array_mut()
        .expect("the document lists agents");
    for agent in agents {
        if agent["id"] == json!(id) {
            agent["distribution"]["binary"][platform]["archive"] = json!(url);
        }
    }
    document
}

/// A row that declares the first entry as its source, with the seed's own glob shape.
fn agy_row() -> Agent {
    row(
        "agy",
        json!({
            "agy_acp_server": {
                "kind": "glob",
                "patterns": [],
                "platform": {
                    "linux-x86_64": {
                        "patterns": ["%HTUI_AGENTS_ROOT%/antigravity-acp/*/agy_acp_server.par"],
                        "args": ["--uid="],
                    },
                    "darwin-aarch64": {
                        "patterns": ["%HTUI_AGENTS_ROOT%/antigravity-acp/*/agy_acp_server.par"],
                    },
                },
            },
        }),
        Some(json!({
            "source": "acp_registry",
            "id": "antigravity-acp",
            "tool": "agy_acp_server",
        })),
    )
}

/// A row that declares the second entry as its source — a different vendor, a different archive
/// shape, a published digest, and not one line of code that knows either fact.
fn amp_row() -> Agent {
    row(
        "amp",
        json!({
            "amp_acp": {
                "kind": "glob",
                "patterns": [],
                "platform": {
                    "linux-x86_64": {
                        "patterns": ["%HTUI_AGENTS_ROOT%/amp-acp/*/amp-acp"],
                    },
                },
            },
        }),
        Some(json!({ "source": "acp_registry", "id": "amp-acp", "tool": "amp_acp" })),
    )
}

/// A row whose `discovery` declares tools and no source at all.
fn row(name: &str, tools: Value, install: Option<Value>) -> Agent {
    let mut discovery = json!({ "tools": tools, "handshake": true });
    if let Some(install) = install {
        discovery["install"] = install;
    }
    let now = Utc::now();
    Agent {
        id: AgentId::new(),
        name: name.to_owned(),
        transport: Transport::Acp,
        launch: json!({
            "command": "${tool}",
            "args": [],
            "env": {},
            "discovery": discovery,
        }),
        models: Vec::new(),
        default_model: None,
        billing: Billing::Subscription,
        enabled: true,
        settings: json!({}),
        created_at: now,
        updated_at: now,
    }
}

/// The box as a value, with the install root injected and **asserted** to be under `tmp`.
///
/// The assertion is not ceremony: without the override, `ProbeEnv::host` seeds the token from the
/// maintainer's own `dirs::data_local_dir()`, and a `plan()` that read it would list the real
/// installed versions and write a real registry cache. It runs before any case touches disk.
fn boxed(config: &InstallConfig, tmp: &Path, platform: &str) -> ProbeEnv {
    let env = config.apply_to(ProbeEnv {
        cwd: tmp.join("cwd"),
        platform: platform.to_owned(),
        home: Some(tmp.join("home")),
        vars: BTreeMap::new(),
        versions: false,
        version_timeout: Duration::from_secs(1),
    });
    let root = install_root(&env).expect("the override seeded the install root");
    assert!(
        root.starts_with(tmp),
        "{INSTALL_ROOT_VAR} must point inside the tempdir, not at {}",
        root.display()
    );
    env
}

/// A `GET`-able registry document with the CDN's own caching headers.
fn registry_route(document: &Value, max_age: u64, etag: &str) -> Route {
    Route {
        status: 200,
        headers: vec![
            ("content-type".to_owned(), "application/json".to_owned()),
            ("cache-control".to_owned(), format!("max-age={max_age}")),
        ],
        body: serde_json::to_vec(document).expect("the document serialises"),
        etag: Some(etag.to_owned()),
        ..Route::default()
    }
}

/// A `HEAD`-able archive that declares `size` and sends nothing.
fn archive_route(size: u64) -> Route {
    Route {
        status: 200,
        headers: vec![("content-length".to_owned(), size.to_string())],
        ..Route::default()
    }
}

/// The fixture server, an installer pointed at it, and a temporary install root.
struct Rig {
    _tmp: tempfile::TempDir,
    fixture: Fixture,
    installer: Installer,
    config: InstallConfig,
}

impl Rig {
    /// A rig whose `/registry.json` serves `document` and whose `path` is a `HEAD`-able archive.
    async fn new(document: Value, archive_path: &str, size: u64) -> Self {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let fixture = Fixture::start().await;
        let document = with_archive(
            document,
            "antigravity-acp",
            "linux-x86_64",
            &fixture.url(archive_path),
        );
        let document = with_archive(
            document,
            "amp-acp",
            "linux-x86_64",
            &fixture.url(archive_path),
        );
        fixture.route("/registry.json", registry_route(&document, 300, "\"v1\""));
        fixture.route(archive_path, archive_route(size));
        let config = InstallConfig::new(fixture.base(), Some(tmp.path().join("agents")));
        let installer = Installer::new(config.clone()).expect("a client builds");
        Self {
            _tmp: tmp,
            fixture,
            installer,
            config,
        }
    }

    /// The default rig: the pinned document, a `.zip` archive declaring the real size.
    async fn pinned() -> Self {
        Self::new(pinned_registry(), "/archive.zip", REAL_ARCHIVE_BYTES).await
    }

    fn tmp(&self) -> &Path {
        self._tmp.path()
    }
}

// ---------------------------------------------------------------------------------------------
// T5 fixtures: an install root, a tree, and the two archive shapes built from it
// ---------------------------------------------------------------------------------------------

/// The registry id the T5 cases install under.
///
/// It carries a dash on purpose: the sweep has to split `<id>-<version>-<nonce>` back into an id
/// and a version to know which directory a `.previous` belongs to, and an id without one would
/// prove nothing about that split (hazard H-7).
const ID: &str = "demo-acp";

/// The version those cases install.
const VERSION: &str = "1.1.1";

/// The command inside the archive, in a subdirectory and spelled the way the registry spells one.
///
/// The subdirectory is what makes "the whole tree, not the `cmd` alone" an assertion rather than a
/// hope, and the `./` is the unix spelling `cmd_relative` normalises.
const CMD: &str = "./bin/demo-server";

/// A temporary install root, asserted to be under the tempdir before anything writes to it.
fn rooted(tmp: &tempfile::TempDir) -> PathBuf {
    let root = tmp.path().join("agents");
    assert!(
        root.starts_with(tmp.path()),
        "every T5 case writes under the tempdir and nowhere else"
    );
    root
}

/// One entry of a fixture archive: the path inside it, its bytes, and the mode it declares.
struct Entry {
    name: &'static str,
    body: &'static [u8],
    /// The unix mode the archive itself carries. `0o644` on the `cmd` is the case hazard H-5
    /// exists for: `launch::spawn` runs `which` even on an absolute path, and `which` refuses a
    /// file nobody may execute.
    mode: u32,
}

/// The tree both fixture archives carry: the `cmd`, unexecutable in the archive, and a sibling
/// file that is not the `cmd` at all.
fn tree() -> Vec<Entry> {
    vec![
        Entry {
            name: "bin/demo-server",
            body: b"#!/bin/sh\nexit 0\n",
            mode: 0o644,
        },
        Entry {
            name: "share/notice.txt",
            body: b"the rest of the tree\n",
            mode: 0o755,
        },
    ]
}

/// `tree()` as a deflate `.zip`, in memory.
fn zip_bytes(entries: &[Entry]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for entry in entries {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(entry.mode);
        writer
            .start_file(entry.name, options)
            .expect("the entry starts");
        std::io::Write::write_all(&mut writer, entry.body).expect("the entry is written");
    }
    writer.finish().expect("the archive closes").into_inner()
}

/// `tree()` as a gzipped `.tar`, in memory.
fn tar_gz_bytes(entries: &[Entry]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(gz);
    for entry in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(entry.body.len() as u64);
        header.set_mode(entry.mode);
        header.set_cksum();
        builder
            .append_data(&mut header, entry.name, entry.body)
            .expect("the entry is appended");
    }
    builder
        .into_inner()
        .expect("the tar closes")
        .finish()
        .expect("the gzip closes")
}

/// The same, with the entry names written **raw** into the header.
///
/// `tar::Builder::append_data` refuses a path containing `..` outright — which is a decent crate
/// being decent, and exactly why it cannot be the installer's guard: the archives an installer
/// reads are written by somebody else. This helper writes the bytes a hostile archive would
/// carry, so the refusal under test is `install/archive.rs`'s own and not `tar`'s.
fn hostile_tar_gz_bytes(entries: &[Entry]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(gz);
    for entry in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(entry.body.len() as u64);
        header.set_mode(entry.mode);
        header.set_entry_type(tar::EntryType::Regular);
        let raw = &mut header.as_old_mut().name;
        raw.fill(0);
        raw[..entry.name.len()].copy_from_slice(entry.name.as_bytes());
        header.set_cksum();
        builder
            .append(&header, entry.body)
            .expect("the raw entry is appended");
    }
    builder
        .into_inner()
        .expect("the tar closes")
        .finish()
        .expect("the gzip closes")
}

/// One entry in the shapes an archive can carry beyond a plain file.
///
/// [`Entry`] says what an entry *contains*; this says what it **is** — a directory, a symlink, or
/// the metadata header `git archive` writes. Every name and every link target goes into the header
/// raw, for [`hostile_tar_gz_bytes`]'s reason: the archives an installer reads are written by
/// somebody else, so a fixture that let `tar` normalise a path first would be asserting `tar`'s
/// guard rather than `install/archive.rs`'s.
enum Item {
    /// A regular file with the mode the archive declares.
    File {
        name: &'static str,
        body: &'static [u8],
        mode: u32,
    },
    /// A directory entry.
    Dir { name: &'static str },
    /// A symlink at `name` pointing at `target`.
    Link {
        name: &'static str,
        target: &'static str,
    },
    /// The `pax_global_header` `git archive` puts at the head of every tarball it writes. It
    /// carries repository metadata and no file, and it has no counterpart in a zip.
    PaxGlobal { body: &'static [u8] },
}

/// `items` as a `.zip`. The `PaxGlobal` shape has no zip spelling and is skipped.
fn zip_items(items: &[Item]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .unix_permissions(0o755);
    for item in items {
        match item {
            Item::File { name, body, mode } => {
                let options = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .unix_permissions(*mode);
                writer.start_file(*name, options).expect("the entry starts");
                std::io::Write::write_all(&mut writer, body).expect("the entry is written");
            }
            Item::Dir { name } => {
                writer
                    .add_directory(*name, stored)
                    .expect("the directory entry");
            }
            Item::Link { name, target } => {
                writer
                    .add_symlink(*name, *target, stored)
                    .expect("the symlink entry");
            }
            Item::PaxGlobal { .. } => {}
        }
    }
    writer.finish().expect("the archive closes").into_inner()
}

/// `items` as a gzipped `.tar`, every header field written by hand.
fn tar_gz_items(items: &[Item]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(gz);
    for item in items {
        let mut header = tar::Header::new_gnu();
        let (name, body): (&str, &[u8]) = match item {
            Item::File { name, body, mode } => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(*mode);
                (name, body)
            }
            Item::Dir { name } => {
                header.set_entry_type(tar::EntryType::Directory);
                header.set_mode(0o755);
                (name, b"")
            }
            Item::Link { name, target } => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_mode(0o777);
                let raw = &mut header.as_old_mut().linkname;
                raw.fill(0);
                raw[..target.len()].copy_from_slice(target.as_bytes());
                (name, b"")
            }
            Item::PaxGlobal { body } => {
                header.set_entry_type(tar::EntryType::XGlobalHeader);
                header.set_mode(0o644);
                ("pax_global_header", body)
            }
        };
        header.set_size(body.len() as u64);
        let raw = &mut header.as_old_mut().name;
        raw.fill(0);
        raw[..name.len()].copy_from_slice(name.as_bytes());
        header.set_cksum();
        builder
            .append(&header, body)
            .expect("the raw entry is appended");
    }
    builder
        .into_inner()
        .expect("the tar closes")
        .finish()
        .expect("the gzip closes")
}

/// `unpack` over `items` in both shapes, into a fresh directory named after the shape.
///
/// Answers `(the shape, the directory it unpacked into, what it answered)`, so a case can make the
/// same assertion twice without writing the loop twice.
async fn unpack_both(
    tmp: &Path,
    case: &str,
    items: &[Item],
) -> Vec<(&'static str, PathBuf, Result<(), InstallError>)> {
    let cancel = CancellationToken::new();
    let written = std::sync::atomic::AtomicU64::new(0);
    let mut answers = Vec::new();
    for (shape, format, bytes) in [
        ("zip", ArchiveFormat::Zip, zip_items(items)),
        ("tar", ArchiveFormat::TarGz, tar_gz_items(items)),
    ] {
        let archive = archive_file(tmp, &format!("{case}-{shape}.bin"), &bytes).await;
        // A directory of its own per shape, so "nothing outside the tree" is asserted about a
        // parent this case owns rather than about the tempdir every other case shares.
        let outside = tmp.join(format!("{case}-{shape}"));
        let into = outside.join("into");
        std::fs::create_dir_all(&outside).expect("the enclosing directory");
        let answer =
            htui_agent::install::archive::unpack(&archive, &into, format, &cancel, &written);
        answers.push((shape, outside, answer));
    }
    answers
}

// ---------------------------------------------------------------------------------------------
// MOD-131 M4 T1: the installer's seams — root facts, `plan_from`, an uploaded source
// ---------------------------------------------------------------------------------------------

use htui_agent::install::{RootFacts, Uploaded, install_uploaded, plan_from};

// ---------------------------------------------------------------------------------------------
// T5: the unpacker
// ---------------------------------------------------------------------------------------------

/// The bytes of one archive, written under `tmp` because the unpacker reads a file and never a
/// stream: a zip's directory is at its **end**, and the digest is checked over the whole file
/// before an entry of it is trusted (plan D10).
async fn archive_file(tmp: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    tokio::fs::create_dir_all(tmp).await.expect("the directory");
    let path = tmp.join(name);
    tokio::fs::write(&path, bytes)
        .await
        .expect("the archive is written");
    path
}

/// Everything under `dir`, as paths relative to it, sorted — what "the whole tree" is asserted in.
fn walk_relative(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(
                    path.strip_prefix(dir)
                        .expect("under the tree")
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    found.sort();
    found
}

// ---------------------------------------------------------------------------------------------
// T5: the fetch, and the sequence an install makes of these pieces
// ---------------------------------------------------------------------------------------------

/// A one-entry registry document, built here rather than pinned: these cases are about the bytes
/// an archive URL serves, and the entry exists only to carry that URL, a `cmd` and a digest.
fn one_entry_registry(archive: &str, cmd: &str, sha256: Option<&str>) -> Value {
    let mut binary = json!({ "archive": archive, "cmd": cmd, "args": [], "env": {} });
    if let Some(digest) = sha256 {
        binary["sha256"] = json!(digest);
    }
    json!({
        "version": "1.0.0",
        "agents": [{
            "id": ID,
            "name": "Demo",
            "version": VERSION,
            "license": "Apache-2.0",
            "license_url": "https://example.invalid/terms",
            "distribution": { "binary": { "linux-x86_64": binary } },
        }],
    })
}

/// The glob the row declares and the installer has to satisfy: the seed shape, with the install
/// root as a token and the version as the `*`.
fn demo_glob() -> Value {
    json!({
        "kind": "glob",
        "patterns": [],
        "platform": {
            "linux-x86_64": {
                "patterns": [format!("%HTUI_AGENTS_ROOT%/{ID}/*/bin/demo-server")],
            },
        },
    })
}

/// Lowercase hex sha256, the spelling `identity::db_fingerprint` uses and the one the manifest
/// records.
fn hex_digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A fixture server serving one archive, a row that declares it, and everything [`install`] is
/// told about the box.
struct Pipeline {
    _tmp: tempfile::TempDir,
    installer: Installer,
    plan: htui_agent::InstallPlan,
    layout: Layout,
    env: ProbeEnv,
    agent: Agent,
    box_id: BoxId,
}

impl Pipeline {
    /// The rig, with the pre-flight already run: `/archive.zip` serves `body`, the entry publishes
    /// `sha256`, and the row's `discovery` declares `glob`.
    async fn new(glob: Value, body: Vec<u8>, sha256: Option<String>, route: Route) -> Self {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let fixture = Fixture::start().await;
        let document = one_entry_registry(&fixture.url("/archive.zip"), CMD, sha256.as_deref());
        fixture.route("/registry.json", registry_route(&document, 300, "\"v1\""));
        fixture.route(
            "/archive.zip",
            Route {
                status: 200,
                body,
                ..route
            },
        );
        let mut config = InstallConfig::new(fixture.base(), Some(rooted(&tmp)));
        config.progress_every = Duration::from_millis(1);
        let installer = Installer::new(config.clone()).expect("a client builds");
        let env = boxed(&config, tmp.path(), "linux-x86_64");
        let agent = resolving_row(glob);
        let plan = plan(&installer, &agent, &env, Utc::now())
            .await
            .expect("the pre-flight succeeds");
        let layout = Layout::new(plan.root.clone());
        Self {
            _tmp: tmp,
            installer,
            plan,
            layout,
            env,
            agent,
            box_id: BoxId::new(),
        }
    }

    /// The default rig: the two-entry tree as a `.zip`, digest published, body sent in one go.
    async fn ready() -> Self {
        let body = zip_bytes(&tree());
        let digest = hex_digest(&body);
        Self::new(demo_glob(), body, Some(digest), Route::default()).await
    }

    /// Writes `<root>/<id>/<version>/bin/demo-server`, executable, with `at` as its mtime.
    ///
    /// The mtime is an argument because plan D4's whole point is that it must stop deciding: a
    /// version directory whose file is *newer* than the freshly promoted one still loses.
    fn seed_version(&self, version: &str, at: SystemTime) {
        let cmd = self
            .layout
            .version_dir(&self.plan.registry_id, version)
            .join("bin/demo-server");
        std::fs::create_dir_all(cmd.parent().expect("a parent")).expect("the version directory");
        // Never a write handle on the cmd in this process (TOOL-16, `crate::write_executable`).
        #[cfg(unix)]
        crate::write_executable::write_executable(&cmd, b"#!/bin/sh\nexit 0\n");
        #[cfg(not(unix))]
        std::fs::write(&cmd, b"#!/bin/sh\nexit 0\n").expect("the seeded cmd");
        // A file the fixture archive does **not** carry, so "the old tree came back" can be told
        // apart from "the new tree was never removed" — the two are otherwise identical on disk.
        std::fs::write(
            cmd.parent().expect("a parent").join("seeded"),
            b"this tree was here first\n",
        )
        .expect("the marker");
        // Read-only: the owner may set the times through any handle.
        std::fs::File::open(&cmd)
            .expect("open for mtime")
            .set_modified(at)
            .expect("set mtime");
    }

    /// One `install` call over this rig.
    async fn run(
        &self,
        tier2: &dyn Tier2,
        cancel: &CancellationToken,
        progress: &mut (dyn FnMut(InstallProgress) + Send),
    ) -> Result<InstallOutcome, InstallError> {
        let ctx = ProbeContext {
            env: self.env.clone(),
            now: Utc::now(),
        };
        install(
            &self.installer,
            InstallJob {
                plan: &self.plan,
                agent: &self.agent,
                box_id: self.box_id,
                existing: None,
                ctx: &ctx,
                tier2,
            },
            progress,
            cancel,
        )
        .await
    }

    /// The version directories under the id, sorted.
    async fn versions(&self) -> Vec<String> {
        self.layout.existing_versions(&self.plan.registry_id).await
    }

    /// The names of everything left in `.staging/`, sorted.
    fn staging_entries(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.layout.staging()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// What the row's own glob resolves on this box right now — no override tier, which is what
    /// the post-promote check asks (hazard H-11).
    async fn glob_resolves(&self) -> Option<PathBuf> {
        let launch: htui_agent::launch::AgentLaunch =
            serde_json::from_value(self.agent.launch.clone()).expect("the row's launch parses");
        let discovery = launch.discovery.expect("the row declares a discovery");
        let probe = discovery
            .tools
            .get(&self.plan.tool)
            .expect("the row declares the install tool");
        resolve_tool(probe, &self.env)
            .await
            .expect("the resolver runs")
            .map(|found| found.path)
    }
}

// ---------------------------------------------------------------------------------------------
// T6 fixtures: the two tier-2 seams, a row that resolves what is installed, and the pipeline
// ---------------------------------------------------------------------------------------------

/// The buffer each half of the in-process pipe gets, as `tests/probe.rs` sizes it.
const DUPLEX_BYTES: usize = 64 * 1024;

/// Line 1 of the recorded `claude` transcript: the `initialize` **result** a real adapter sent.
///
/// Copied here rather than shared with `tests/probe.rs`, which is this repository's rule for test
/// helpers: an integration test binary is its own crate, and a `mod common` would make two
/// suites move together for no gain.
fn fixture_initialize_result() -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude_acp_handshake.jsonl");
    let text = std::fs::read_to_string(path).expect("the recorded handshake fixture");
    let line = text.lines().next().expect("the fixture has a first line");
    let document: Value = serde_json::from_str(line).expect("the first line is JSON");
    document
        .get("result")
        .cloned()
        .expect("line 1 records the initialize result")
}

/// A tier 2 that fails without a process: the seam that lets a case be about what the *installer*
/// does with a `failed` verdict, with no adapter to run and no timing to depend on.
struct FailingTier2(&'static str);

impl Tier2 for FailingTier2 {
    fn handshake<'a>(
        &'a self,
        _launch: &'a ResolvedLaunch,
        _settings: &'a AcpSettings,
        _env: &'a ProbeEnv,
    ) -> DriverFuture<'a, Handshake> {
        Box::pin(async move { Err(DriverError::Transport(self.0.to_owned())) })
    }
}

/// A tier 2 that runs the **real** `acp::handshake` over a duplex whose far end answers `result`:
/// everything but the spawn.
struct DuplexTier2(Value);

impl Tier2 for DuplexTier2 {
    fn handshake<'a>(
        &'a self,
        _launch: &'a ResolvedLaunch,
        settings: &'a AcpSettings,
        _env: &'a ProbeEnv,
    ) -> DriverFuture<'a, Handshake> {
        Box::pin(async move {
            let (client_end, agent_end) = tokio::io::duplex(DUPLEX_BYTES);
            let (reader, writer) = tokio::io::split(client_end);
            tokio::spawn(scripted_initialize(agent_end, self.0.clone()));
            handshake(
                AcpIo {
                    reader: Box::new(reader),
                    writer: Box::new(writer),
                    child: None,
                },
                settings,
                Duration::from_secs(5),
            )
            .await
        })
    }
}

/// A row whose `command` is the tool its own `discovery` declares, so a complete resolution is a
/// launch tier 2 can be handed.
///
/// [`row`]'s `${tool}` placeholder names no declared tool, which is fine for T4 and T5 — neither
/// spawns anything — but T6 probes for real, and a launch that cannot substitute is `missing`
/// before tier 2 is ever reached.
fn resolving_row(glob: Value) -> Agent {
    let mut agent = row(
        "demo",
        json!({ "demo_server": glob }),
        Some(json!({ "source": "acp_registry", "id": ID, "tool": "demo_server" })),
    );
    agent.launch["command"] = json!("${demo_server}");
    agent
}

/// An agent that answers exactly one request — `initialize` — with `result`, then reads until the
/// client goes away.
async fn scripted_initialize(stream: tokio::io::DuplexStream, result: Value) {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = tokio::io::BufReader::new(reader).lines();
    let Ok(Some(line)) = lines.next_line().await else {
        return;
    };
    let request: Value = serde_json::from_str(&line).expect("the client speaks JSON-RPC");
    let response = json!({
        "jsonrpc": "2.0",
        "id": request.get("id").cloned().unwrap_or(Value::Null),
        "result": result,
    });
    let mut text = serde_json::to_string(&response).expect("the response serialises");
    text.push('\n');
    if writer.write_all(text.as_bytes()).await.is_err() {
        return;
    }
    let _ = writer.flush().await;
    while let Ok(Some(_)) = lines.next_line().await {}
}

mod download;
mod layout;
mod pipeline;
mod planning;
mod unpack;
mod upload;
