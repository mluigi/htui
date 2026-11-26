//! MOD-20 D19 end to end: the Settings action, through the shell, over a fixture registry.
//!
//! What `tests/settings.rs` asserts about the section in isolation this file asserts about the
//! whole path — a key, a request, the agent runtime, an HTTP server, the installer, the probe, and
//! the frame that comes back. The one claim only this level can make is the negative one: pressing
//! `i` fetches the registry document and asks for the archive's size, and **not one byte of the
//! archive itself**, which is `R-AGT-10`'s rule and which only a recorder in front of a real
//! socket can witness.
//!
//! The fixture server, the archive builder and the registry document below are this file's own,
//! per the repo's per-file test-helper rule. Every one of them is deliberately anonymous
//! (`R-AGT-5`): a made-up entry id, a made-up tool, a loopback URL. A case that spelled a vendor's
//! name would be asserting the seeds rather than the plumbing.
#![cfg(feature = "testkit")]

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use htui::agent_worker::AgentRuntime;
use htui::testkit::Harness;
use htui::ui::tabs::settings::{AgentsSection, BoxesSection, SettingsTab};
use htui_agent::box_probe::hardware::{FixedHardware, Hardware};
use htui_agent::probe::ProbeEnv;
use htui_agent::registry::DriverFactory;
use htui_agent::{INSTALL_ROOT_VAR, InstallConfig, ToolSeed, platform_key};
use htui_core::fixtures::edit_agent;
use htui_core::model::{Agent, AgentId, Billing, Transport};
use htui_core::store::{MemStore, WriteStore};
use serde_json::{Value, json};

/// The registry entry id these cases install. Not an agent and not a vendor: a made-up id, which
/// is the point — nothing between the key and the unpacked tree learns what it is installing.
const ENTRY_ID: &str = "demo-acp";

/// The version the fixture registry serves.
const ENTRY_VERSION: &str = "1.0.0";

/// The `discovery.tools` key whose glob must resolve what the install writes, and the name of the
/// file inside the archive that it resolves to.
const TOOL: &str = "demo_server";

/// The registry row's name. It sorts after the two seeded rows, which is why the cases press `j`
/// twice before `i`: the cursor is what `i` acts on, and landing on the wrong row would install
/// something else.
const ROW: &str = "demo";

/// How long a case waits for an install that is meant to finish.
const PATIENCE: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------------------------
// The fixture server
// ---------------------------------------------------------------------------------------------

/// One scripted answer: what the responder sends for one path.
#[derive(Debug, Clone, Default)]
struct Route {
    /// The status line's code.
    status: u16,
    /// The body, sent whole unless `chunk_delay` says otherwise.
    body: Vec<u8>,
    /// When non-zero, the body is sent in two halves with this pause between them.
    ///
    /// It is what puts a cancellation inside the download's `select!` rather than at the check
    /// that guards the next step: without a gap between chunks a body this small arrives whole
    /// before any token could be tripped.
    chunk_delay: Duration,
}

/// A loopback HTTP/1.1 responder with a scripted route table and a request recorder.
#[derive(Debug, Clone)]
struct Fixture {
    /// Where it is listening.
    addr: std::net::SocketAddr,
    /// Every `"<METHOD> <PATH>"` it has answered, in order.
    log: Arc<Mutex<Vec<String>>>,
    /// What it answers each path with.
    routes: Arc<Mutex<HashMap<String, Route>>>,
}

impl Fixture {
    /// Binds an ephemeral port and starts accepting.
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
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

    /// `http://127.0.0.1:<port>`, the value `InstallConfig::registry_base` takes.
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
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_owned(), route);
    }

    /// Every request line the responder has seen, in order.
    fn lines(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether the archive's *body* was ever asked for.
    ///
    /// A `HEAD` is not a fetch: it is what the pre-flight is allowed to spend, and it transfers
    /// headers and no adapter.
    fn fetched_the_archive(&self) -> bool {
        self.lines().iter().any(|line| line == "GET /archive.zip")
    }

    /// Reads one request, records it, and writes the scripted answer.
    async fn answer(self, mut stream: tokio::net::TcpStream) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match stream.read(&mut byte).await {
                Ok(0) | Err(_) => return,
                Ok(_) => head.push(byte[0]),
            }
            if head.ends_with(b"\r\n\r\n") || head.len() > 16 * 1024 {
                break;
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let mut parts = head.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let target = parts.next().unwrap_or_default();
        let path = target.split(['?', '#']).next().unwrap_or(target).to_owned();
        // The guard is dropped before the first `.await` below, on purpose: this file lives by the
        // rule the worker does — no lock is ever held across a suspension point.
        let route = {
            let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
            log.push(format!("{method} {path}"));
            drop(log);
            self.routes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&path)
                .cloned()
        };
        let Some(route) = route else {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n")
                .await;
            return;
        };
        let head = format!(
            "HTTP/1.1 {} OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
            route.status,
            route.body.len()
        );
        let _ = stream.write_all(head.as_bytes()).await;
        if method == "HEAD" {
            let _ = stream.flush().await;
            return;
        }
        if route.chunk_delay.is_zero() {
            let _ = stream.write_all(&route.body).await;
        } else {
            let (first, second) = route.body.split_at(route.body.len() / 2);
            let _ = stream.write_all(first).await;
            let _ = stream.flush().await;
            tokio::time::sleep(route.chunk_delay).await;
            let _ = stream.write_all(second).await;
        }
        let _ = stream.flush().await;
    }
}

// ---------------------------------------------------------------------------------------------
// The documents
// ---------------------------------------------------------------------------------------------

/// A one-entry registry document listing [`ENTRY_ID`] for **this** box's platform.
///
/// The platform key is read rather than written: a document pinned to `linux-x86_64` would make
/// every other box's run of this suite assert `NotAvailable`.
fn registry_document(archive_url: &str) -> Value {
    json!({
        "version": "1.0.0",
        "agents": [{
            "id": ENTRY_ID,
            "name": "Demo",
            "version": ENTRY_VERSION,
            "license": "proprietary",
            "license_url": "https://example.invalid/terms",
            "distribution": {
                "binary": {
                    platform_key(): {
                        "archive": archive_url,
                        "cmd": format!("./{TOOL}"),
                        "args": [],
                    },
                },
            },
        }],
        "extensions": [],
    })
}

/// The registry row: a glob under the install root, and a declared source.
///
/// `acp` with a handshake, because the re-probe after promotion is what decides the outcome, and a
/// transport with no tier 2 would let a case pass without ever asking the box a question.
fn install_row(id: AgentId) -> Agent {
    let pattern = format!("%{INSTALL_ROOT_VAR}%/{ENTRY_ID}/*/{TOOL}");
    Agent {
        id,
        name: ROW.to_owned(),
        transport: Transport::Acp,
        billing: Billing::Subscription,
        models: Vec::new(),
        default_model: None,
        launch: json!({
            "command": format!("${{{TOOL}}}"),
            "args": [],
            "env": {},
            "discovery": {
                "tools": { TOOL: { "kind": "glob", "patterns": [pattern] } },
                "handshake": true,
                "install": { "source": "acp_registry", "id": ENTRY_ID, "tool": TOOL },
            },
        }),
        settings: json!({}),
        enabled: true,
        created_at: htui_core::fixtures::demo_at(0, 0),
        updated_at: htui_core::fixtures::demo_at(0, 0),
    }
}

/// A one-entry `.zip` holding `body` at [`TOOL`]: [`stored_zip_named`] under the agent cases'
/// entry name.
fn stored_zip(body: &[u8]) -> Vec<u8> {
    stored_zip_named(TOOL, body)
}

/// A one-entry `.zip` holding `body` at `entry`, **stored** rather than deflated.
///
/// Written by hand so this crate needs no archive dependency for one fixture: `stored` is method
/// 0, which every zip reader supports, and the only arithmetic is the CRC the reader checks. The
/// entry declares no unix mode, which is deliberate — it is the archive shape hazard H-5 is about,
/// and the promoted file is executable only because the installer made it so.
fn stored_zip_named(entry: &str, body: &[u8]) -> Vec<u8> {
    /// The CRC-32 (IEEE) of `bytes`, which is the one number a zip reader recomputes.
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                let carry = crc & 1;
                crc >>= 1;
                if carry == 1 {
                    crc ^= 0xEDB8_8320;
                }
            }
        }
        !crc
    }

    let name = entry.as_bytes();
    let crc = crc32(body);
    let size = u32::try_from(body.len()).expect("the fixture archive is tiny");
    let name_len = u16::try_from(name.len()).expect("the entry name is short");
    let mut zip = Vec::new();

    // The local file header, then the bytes themselves.
    zip.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
    zip.extend_from_slice(&20_u16.to_le_bytes()); // version needed
    zip.extend_from_slice(&0_u16.to_le_bytes()); // flags
    zip.extend_from_slice(&0_u16.to_le_bytes()); // method: stored
    zip.extend_from_slice(&0_u16.to_le_bytes()); // modification time
    zip.extend_from_slice(&0x21_u16.to_le_bytes()); // modification date: 1980-01-01
    zip.extend_from_slice(&crc.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes()); // compressed
    zip.extend_from_slice(&size.to_le_bytes()); // uncompressed
    zip.extend_from_slice(&name_len.to_le_bytes());
    zip.extend_from_slice(&0_u16.to_le_bytes()); // extra field length
    zip.extend_from_slice(name);
    zip.extend_from_slice(body);

    // The central directory, which is what a reader opens the archive by.
    let directory_at = u32::try_from(zip.len()).expect("the fixture archive is tiny");
    zip.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
    zip.extend_from_slice(&20_u16.to_le_bytes()); // version made by
    zip.extend_from_slice(&20_u16.to_le_bytes()); // version needed
    zip.extend_from_slice(&0_u16.to_le_bytes()); // flags
    zip.extend_from_slice(&0_u16.to_le_bytes()); // method: stored
    zip.extend_from_slice(&0_u16.to_le_bytes()); // modification time
    zip.extend_from_slice(&0x21_u16.to_le_bytes()); // modification date
    zip.extend_from_slice(&crc.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes());
    zip.extend_from_slice(&name_len.to_le_bytes());
    zip.extend_from_slice(&0_u16.to_le_bytes()); // extra field length
    zip.extend_from_slice(&0_u16.to_le_bytes()); // comment length
    zip.extend_from_slice(&0_u16.to_le_bytes()); // disk number
    zip.extend_from_slice(&0_u16.to_le_bytes()); // internal attributes
    zip.extend_from_slice(&0_u32.to_le_bytes()); // external attributes: no unix mode
    zip.extend_from_slice(&0_u32.to_le_bytes()); // offset of the local header
    zip.extend_from_slice(name);

    // The end-of-central-directory record.
    let directory_len =
        u32::try_from(zip.len()).expect("the fixture archive is tiny") - directory_at;
    zip.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    zip.extend_from_slice(&0_u16.to_le_bytes()); // this disk
    zip.extend_from_slice(&0_u16.to_le_bytes()); // the disk the directory starts on
    zip.extend_from_slice(&1_u16.to_le_bytes()); // entries on this disk
    zip.extend_from_slice(&1_u16.to_le_bytes()); // entries in total
    zip.extend_from_slice(&directory_len.to_le_bytes());
    zip.extend_from_slice(&directory_at.to_le_bytes());
    zip.extend_from_slice(&0_u16.to_le_bytes()); // comment length
    zip
}

// ---------------------------------------------------------------------------------------------
// The rig
// ---------------------------------------------------------------------------------------------

/// A shell over the demo store plus the installable row, an install runtime pointed at a fixture
/// server, and a temporary install root.
struct Rig {
    /// Kept alive: dropping it removes the install root mid-test.
    tmp: tempfile::TempDir,
    /// The root the runtime was actually given, so a test can prove it is under [`Self::tmp`].
    root: std::path::PathBuf,
    /// The server, for the recorder.
    fixture: Fixture,
    /// The shell, settled and with the cursor on [`ROW`].
    harness: Harness,
}

impl Rig {
    /// A rig whose archive route is `archive`, with the cursor already on the installable row.
    async fn new(archive: Route) -> Self {
        let tmp = tempfile::tempdir().expect("a temporary install root");
        let fixture = Fixture::start().await;
        fixture.route("/archive.zip", archive);
        fixture.route(
            "/registry.json",
            Route {
                status: 200,
                body: serde_json::to_vec(&registry_document(&fixture.url("/archive.zip")))
                    .expect("the document serialises"),
                chunk_delay: Duration::ZERO,
            },
        );

        let store = MemStore::demo();
        store
            .upsert_agent(&install_row(AgentId::new()), None)
            .await
            .expect("the row lands");

        // How far down the installable row sits, counted rather than hard-coded — read here
        // because `store` is moved into the harness below. See the note in `tests/auth.rs`: this
        // was two `j`s against a two-row seed set until MOD-2 D79 added a third.
        let before = store
            .agents()
            .await
            .expect("the memory store never fails")
            .iter()
            .filter(|summary| summary.agent.name.as_str() < ROW)
            .count();

        let root = tmp.path().join("agents");
        let runtime = AgentRuntime::new(DriverFactory::new())
            .with_installer(InstallConfig::new(fixture.base(), Some(root.clone())));
        let mut harness = Harness::over(store)
            .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
                AgentsSection::new(),
            )])))
            .with_agent_runtime(runtime);
        harness.drive().await;

        // Onto the installable row.
        for _ in 0..before {
            harness.key("j");
        }
        Self {
            tmp,
            root,
            fixture,
            harness,
        }
    }
}

/// Where `on this box` starts in a rendered row, behind `kit::list`'s gutter cell: the seven
/// columns before it — MOD-2 D89's `name` 10, then 9, 12, 6, D76's `default` 21, `enabled` 6 and
/// D73's `quota` 13 — plus one space of spacing after each.
///
/// **D89 moved this by 2**, and the eighth column is now a fixed 13 rather than the one that
/// absorbs the slack: `name` takes every spare column, so inside the Settings pane's border —
/// where the section draws 98, one of them the gutter since MOD-115 M3 — `name` is 10 and
/// everything after it starts where `enabled` in 6 puts it, its header starting in the gap
/// before it (MOD-81).
///
/// This file's progress cells never fitted the eighth column and still do not:
/// `downloading 12.0 MB` is 19 against 13, and it exceeded the 15 the column drew before D89 as
/// well. No width was ever spent on them, which is why a cut byte count is not a regression
/// here — it is a figure that keeps ticking on the next frame.
const ON_BOX_AT: usize = 84;

/// The `on this box` cell of the installable row.
///
/// By character offset since D73's `quota` column landed in front of it: that cell holds spaces of
/// its own (`62% to 09-08 08:00`), so the columns after it can no longer be counted in words.
fn on_box_cell(frame: &str) -> String {
    // Behind the border and `kit::list`'s gutter cell (MOD-115 M3).
    let line = frame
        .lines()
        .map(|line| {
            let line = line.trim_matches('\u{2502}');
            line.char_indices().nth(1).map_or("", |(at, _)| &line[at..])
        })
        .find(|line| line.starts_with(ROW))
        .unwrap_or_else(|| panic!("the `{ROW}` row is rendered:\n{frame}"));
    line.chars()
        .skip(ON_BOX_AT)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

// ---------------------------------------------------------------------------------------------
// The cases
// ---------------------------------------------------------------------------------------------

/// `R-AGT-10` at the app level: `i` puts the whole consent on screen and the recorder proves that
/// nothing was downloaded to produce it.
///
/// Two request lines and no third: the registry document, and a `HEAD` for the archive's size. The
/// `HEAD` is what makes the `disk` and `from` lines of the pane true, and it transfers no adapter.
#[tokio::test]
async fn i_shows_the_consent_pane_without_fetching_the_archive() {
    let mut rig = Rig::new(Route {
        status: 200,
        body: stored_zip(b"htui install fixture, not an executable\n"),
        chunk_delay: Duration::ZERO,
    })
    .await;

    rig.harness.key("i");
    rig.harness.drive_to_end().await;

    let frame = rig.harness.render();
    assert!(
        frame.contains(&format!("install Demo {ENTRY_VERSION} for {ROW}")),
        "the pre-flight's own headline: {frame}"
    );
    assert!(
        frame.contains("y install \u{b7} n cancel"),
        "and the hint line says what answers it: {frame}"
    );
    assert_eq!(
        rig.fixture.lines(),
        vec![
            "GET /registry.json".to_owned(),
            "HEAD /archive.zip".to_owned()
        ],
        "one document and one size, in that order and nothing else"
    );
    assert!(!rig.fixture.fetched_the_archive());
}

/// `n` is the other half of the same claim: a consent that is refused costs the box nothing.
#[tokio::test]
async fn n_closes_the_pane_and_still_nothing_was_fetched() {
    let mut rig = Rig::new(Route {
        status: 200,
        body: stored_zip(b"htui install fixture, not an executable\n"),
        chunk_delay: Duration::ZERO,
    })
    .await;

    rig.harness.key("i");
    rig.harness.drive_to_end().await;
    rig.harness.key("n");
    rig.harness.drive_to_end().await;

    let frame = rig.harness.render();
    assert!(
        !frame.contains(&format!("install Demo {ENTRY_VERSION}")),
        "the pane is gone: {frame}"
    );
    assert!(frame.contains("install declined"), "{frame}");
    assert!(
        !rig.fixture.fetched_the_archive(),
        "and the archive was never asked for: {:?}",
        rig.fixture.lines()
    );
    assert_eq!(
        on_box_cell(&frame),
        "not probed",
        "the row is exactly where it was"
    );
}

/// `y` runs the whole pipeline, and what the cell then says is the **probe's** verdict, read back
/// through a fresh `StoreRequest::Agents` (`R-AGT-6`).
///
/// The archive's one entry is a text file, so the tree promotes and then fails to hand-shake. That
/// is the point rather than a shortcut: the download, the unpack, the promotion and the glob check
/// all succeed, the probe says no, and the section renders the no. There is no "installed" state
/// anywhere in the UI for it to say otherwise with.
#[tokio::test]
async fn y_streams_to_done_and_the_cell_reads_the_probes_verdict() {
    let mut rig = Rig::new(Route {
        status: 200,
        body: stored_zip(b"htui install fixture, not an executable\n"),
        chunk_delay: Duration::ZERO,
    })
    .await;

    rig.harness.key("i");
    rig.harness.drive_to_end().await;
    rig.harness.key("y");
    tokio::time::timeout(PATIENCE, rig.harness.drive_to_end())
        .await
        .expect("the install finishes inside a minute");

    let frame = rig.harness.render();
    assert!(
        rig.fixture.fetched_the_archive(),
        "this time the archive was fetched: {:?}",
        rig.fixture.lines()
    );
    assert!(
        frame.contains(&format!("install of {ENTRY_VERSION} failed")),
        "the notice says what happened: {frame}"
    );
    assert_eq!(
        on_box_cell(&frame),
        // MOD-83, D-18: the probe's verdict as its `kit::label` mark.
        "\u{2717} failed",
        "and the cell is the probe's answer, not the installer's: {frame}"
    );
    assert!(
        frame.contains("i install"),
        "the section is idle again: {frame}"
    );
}

/// `x` mid-download: the runtime is asked to stop, the stream ends `Cancelled`, and the row goes
/// back to whatever the probe last said about it — which here is that it was never probed.
#[tokio::test]
async fn x_mid_download_ends_cancelled_and_the_cell_goes_back() {
    let mut rig = Rig::new(Route {
        status: 200,
        body: stored_zip(b"htui install fixture, not an executable\n"),
        // Half the body, then a pause: the download is inside its `select!` when the token trips.
        chunk_delay: Duration::from_secs(30),
    })
    .await;

    rig.harness.key("i");
    rig.harness.drive_to_end().await;
    rig.harness.key("y");
    rig.harness.drive().await;
    // The *phase* is deliberately not asserted: `Harness::drive` yields only through the store's
    // own awaits, so whether the spawned install task has been polled — and therefore whether the
    // cell still reads `planning…` or already reads `downloading…` — is a scheduling detail. What
    // matters is that an install is in flight and offering its cancel key.
    let rendered = rig.harness.render();
    assert!(
        rendered.contains("x cancel install"),
        "an install is running before the cancel is pressed: {rendered}"
    );

    rig.harness.key("x");
    tokio::time::timeout(PATIENCE, rig.harness.drive_to_end())
        .await
        .expect("a cancelled install ends inside a minute");

    let frame = rig.harness.render();
    assert!(frame.contains("install cancelled"), "{frame}");
    assert_eq!(
        on_box_cell(&frame),
        "not probed",
        "a cancelled install leaves the box nothing to describe: {frame}"
    );
}

/// `r` while an install runs is refused by name: the install is about to spawn a process of its
/// own, and a probe beside it would race it for the same `agent_box` row.
#[tokio::test]
async fn r_during_an_install_is_refused() {
    let mut rig = Rig::new(Route {
        status: 200,
        body: stored_zip(b"htui install fixture, not an executable\n"),
        chunk_delay: Duration::from_secs(30),
    })
    .await;

    rig.harness.key("i");
    rig.harness.drive_to_end().await;
    rig.harness.key("y");
    rig.harness.drive().await;

    rig.harness.key("r");
    assert_eq!(
        rig.harness.app().status.as_deref(),
        Some("an install is running; probe afterwards"),
    );
    assert_eq!(
        on_box_cell(&rig.harness.render()),
        "planning\u{2026}",
        "and the install is untouched by the refusal"
    );

    rig.harness.key("x");
    tokio::time::timeout(PATIENCE, rig.harness.drive_to_end())
        .await
        .expect("the install is stopped so the suite does not wait on the fixture's pause");
}

/// This file must never reach the maintainer's own install root. Asserted against the [`Rig`] the
/// cases actually use — an assertion about `InstallConfig::new` alone would still pass on a `Rig`
/// that dropped the override on its way to the runtime.
#[tokio::test]
async fn the_install_root_is_always_overridden() {
    let rig = Rig::new(Route {
        status: 200,
        body: stored_zip(b"unused\n"),
        chunk_delay: Duration::ZERO,
    })
    .await;
    assert!(
        rig.root.starts_with(rig.tmp.path()),
        "the rig installs under its own tempdir, not {:?}",
        rig.root
    );
}

// ---------------------------------------------------------------------------------------------
// MOD-179 M2 T3: Boxes installs a seeded code tool
// ---------------------------------------------------------------------------------------------

/// The seed key, probe key and archive entry of the one code tool these cases install. Made up,
/// like [`ENTRY_ID`]: nothing between `i` and the linked file learns what the tool is.
const TOOL_KEY: &str = "faketool";

/// The version the fixture release is tagged with (`v1.2.3`).
const TOOL_VERSION: &str = "1.2.3";

/// The release asset's name.
const TOOL_ASSET: &str = "faketool.zip";

/// Where the fixture serves the asset.
const TOOL_ASSET_PATH: &str = "/dl/faketool.zip";

/// The one latest read the seed's `github_release` source makes.
const TOOL_RELEASE_GET: &str = "GET /repos/owner/faketool/releases/latest";

/// The archive: one `faketool` entry, a shell text that is never executed.
fn tool_archive() -> Vec<u8> {
    stored_zip_named(TOOL_KEY, b"#!/bin/sh\necho faketool\n")
}

/// Lowercase hex SHA-256, the checksums file's spelling.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// One `faketool` entry, from a GitHub-style release, through an archive for this platform.
fn tool_seed() -> ToolSeed {
    serde_json::from_value(json!({
        "tools": {
            TOOL_KEY: {
                "probe": TOOL_KEY,
                "license": "MIT",
                "latest": { "kind": "github_release", "repo": "owner/faketool" },
                "sources": [{
                    "kind": "archive",
                    "assets": {
                        platform_key(): { "asset": TOOL_ASSET, "cmd": TOOL_KEY }
                    },
                    "checksums": "checksums.txt"
                }]
            }
        }
    }))
    .expect("the test seed deserialises")
}

/// Scripts the release, its checksums file and the asset.
fn tool_release(fixture: &Fixture, archive: &[u8]) {
    fixture.route(
        "/repos/owner/faketool/releases/latest",
        Route {
            status: 200,
            body: serde_json::to_vec(&json!({
                "tag_name": format!("v{TOOL_VERSION}"),
                "assets": [
                    { "name": TOOL_ASSET, "browser_download_url": fixture.url(TOOL_ASSET_PATH) },
                    {
                        "name": "checksums.txt",
                        "browser_download_url": fixture.url("/dl/checksums.txt")
                    },
                ],
            }))
            .expect("a JSON value serialises"),
            chunk_delay: Duration::ZERO,
        },
    );
    fixture.route(
        "/dl/checksums.txt",
        Route {
            status: 200,
            body: format!("{}  {TOOL_ASSET}\n", sha256_hex(archive)).into_bytes(),
            chunk_delay: Duration::ZERO,
        },
    );
    fixture.route(
        TOOL_ASSET_PATH,
        Route {
            status: 200,
            body: archive.to_vec(),
            chunk_delay: Duration::ZERO,
        },
    );
}

/// The demo world with `faketool` added to the stored probe spec as a presence-only tool, and
/// every registry row rewritten to resolve nowhere (blueprint H-7, as `box_probe.rs` does).
async fn tool_store() -> MemStore {
    let store = MemStore::demo();
    store.set_app_setting(
        htui_agent::box_probe::spec::SETTING_KEY,
        json!({ "tools": { TOOL_KEY: { "kind": "path", "names": [TOOL_KEY] } } }),
    );
    for summary in store.agents().await.expect("the memory store never fails") {
        let mut agent = summary.agent;
        agent.launch = json!({
            "command": "${gone}",
            "args": [],
            "env": {},
            "discovery": {
                "tools": {
                    "gone": { "kind": "path", "names": ["htui-no-such-binary-2f8e"] }
                },
                "handshake": true
            }
        });
        edit_agent(&store, &agent).await.expect("the row updates");
    }
    store
}

/// A box made of directories under `tmp`: `tmp/bin` is the whole `PATH`, `home` is `None`.
fn fake_env(tmp: &Path) -> ProbeEnv {
    std::fs::create_dir_all(tmp.join("bin")).expect("the fixture bin");
    let mut vars = BTreeMap::new();
    vars.insert(
        "PATH".to_owned(),
        tmp.join("bin").to_string_lossy().into_owned(),
    );
    ProbeEnv {
        cwd: tmp.to_path_buf(),
        platform: platform_key(),
        home: None,
        vars,
        versions: true,
        version_timeout: Duration::from_secs(5),
    }
}

/// The Boxes section alone over [`tool_store`], a runtime that reads releases from the fixture,
/// installs under a temporary root, probes a fake box and offers only [`tool_seed`]'s tool.
struct ToolRig {
    /// Kept alive: dropping it removes the install root and the fake box mid-test.
    _tmp: tempfile::TempDir,
    /// The server, for the recorder.
    fixture: Fixture,
    /// The store the shell reads, shared with it: what the install's re-probe recorded.
    store: MemStore,
    /// The shell, with the first versions read answered.
    harness: Harness,
}

impl ToolRig {
    /// A rig serving [`tool_archive`], with the selection on this box (the demo's first row).
    async fn new() -> Self {
        let tmp = tempfile::tempdir().expect("a temporary box");
        let fixture = Fixture::start().await;
        tool_release(&fixture, &tool_archive());
        let store = tool_store().await;

        let runtime = AgentRuntime::new(DriverFactory::new())
            .with_installer(InstallConfig {
                github_api_base: fixture.base(),
                pypi_base: fixture.base(),
                disk_override: Some(u64::MAX / 2),
                ..InstallConfig::new(fixture.base(), Some(tmp.path().join("root")))
            })
            .with_probe_env(
                fake_env(tmp.path()),
                Arc::new(FixedHardware(Hardware {
                    os_version: "Test OS 1".to_owned(),
                    cpu: "Test CPU".to_owned(),
                    ram_mb: Some(2048),
                    display_vendors: vec!["0x1002".to_owned()],
                })),
            )
            .with_tool_seed(tool_seed());
        // Wide enough for the consent's digest line: a 64-digit hash and the checksums URL.
        let mut harness = Harness::over(store.clone())
            .size(240, 40)
            .with_tab(Box::new(SettingsTab::with_sections(vec![Box::new(
                BoxesSection::new(),
            )])))
            .with_agent_runtime(runtime);
        harness.drive_to_end().await;
        Self {
            _tmp: tmp,
            fixture,
            store,
            harness,
        }
    }

    /// Whether the archive's body was ever asked for.
    fn fetched_the_archive(&self) -> bool {
        self.fixture
            .lines()
            .iter()
            .any(|line| *line == format!("GET {TOOL_ASSET_PATH}"))
    }

    /// This box's tool names, as the store has them.
    async fn this_box_tools(&self) -> Vec<String> {
        let this_box = self
            .store
            .boxes()
            .await
            .expect("the memory store never fails")
            .into_iter()
            .find(|record| record.row.hostname == "DESKTOP-HTUI")
            .expect("this box is listed");
        this_box.tools.into_iter().map(|tool| tool.name).collect()
    }
}

/// The tools view's `faketool` row, behind the border and the list's gutter.
fn tool_row(frame: &str) -> String {
    frame
        .lines()
        .find_map(|line| {
            let at = line.find(TOOL_KEY)?;
            Some(
                line[at..]
                    .trim_end()
                    .trim_end_matches('\u{2502}')
                    .trim_end()
                    .to_owned(),
            )
        })
        .unwrap_or_else(|| panic!("the `{TOOL_KEY}` row is rendered:\n{frame}"))
}

/// How many latest reads the fixture has answered.
fn release_gets(fixture: &Fixture) -> usize {
    fixture
        .lines()
        .iter()
        .filter(|line| *line == TOOL_RELEASE_GET)
        .count()
}

/// MOD-179 M2-D1, D2: the first read lists the seed's one tool with the release's latest, and
/// `c` opens the tools view on this box. The network sees release `GET`s and nothing else, and
/// once the cache holds the answer neither Browse `r` nor `c` reads again.
///
/// The harness activates the tab twice at start (`register_tab`, then the first workspace's scope
/// change), and both asks reach the runtime before the first read lands: the second joins the
/// read in flight (review L1), so the rig settles on one `GET`.
#[tokio::test]
async fn boxes_lists_the_seeded_tool_with_its_latest_and_c_opens_it() {
    let mut rig = ToolRig::new().await;
    assert_eq!(
        release_gets(&rig.fixture),
        1,
        "the cold asks at start share one read: {:?}",
        rig.fixture.lines()
    );
    assert!(
        !rig.this_box_tools()
            .await
            .iter()
            .any(|name| name == TOOL_KEY),
        "the fake box has no faketool yet"
    );

    let browse = rig.harness.render();
    assert!(
        browse.contains("0 of 1 installed \u{b7} c lists them"),
        "the code tools row sums the one seed key: {browse}"
    );

    // Browse `r` (M2-D2b) asks again without `refresh`: the cache answers it.
    rig.harness.key("r");
    rig.harness.drive_to_end().await;
    rig.harness.key("c");
    let frame = rig.harness.render();
    assert!(
        frame.contains("code tools on DESKTOP-HTUI (this box)"),
        "{frame}"
    );
    let row = tool_row(&frame);
    assert!(row.contains(TOOL_VERSION), "the release's latest: {row:?}");
    assert!(row.ends_with("not installed"), "{row:?}");
    assert_eq!(
        rig.fixture.lines(),
        vec![TOOL_RELEASE_GET.to_owned()],
        "latest reads only, and none once the cache holds the answer"
    );
}

/// `R-AGT-10` for a code tool: `i` puts the plan's consent on screen (the archive URL and the
/// digest), `n` declines it, and the archive itself was never fetched.
#[tokio::test]
async fn boxes_tool_consent_then_n_fetches_no_archive() {
    let mut rig = ToolRig::new().await;

    rig.harness.key("c");
    rig.harness.key("i");
    rig.harness.drive_to_end().await;

    let frame = rig.harness.render();
    assert!(
        frame.contains(&format!(
            "install {TOOL_KEY} {TOOL_VERSION} ({})",
            platform_key()
        )),
        "the plan's headline: {frame}"
    );
    assert!(
        frame.contains(&format!("from    {}", rig.fixture.url(TOOL_ASSET_PATH))),
        "the archive URL: {frame}"
    );
    assert!(
        frame.contains(&format!("digest  sha256 {}", sha256_hex(&tool_archive()))),
        "the digest the checksums file publishes: {frame}"
    );
    assert!(!rig.fetched_the_archive(), "{:?}", rig.fixture.lines());

    rig.harness.key("n");
    rig.harness.drive_to_end().await;

    let frame = rig.harness.render();
    assert!(frame.contains("install declined"), "{frame}");
    assert!(
        !frame.contains(&format!("install {TOOL_KEY} {TOOL_VERSION} (")),
        "the question is gone: {frame}"
    );
    assert!(
        !rig.fetched_the_archive(),
        "and the archive was never asked for: {:?}",
        rig.fixture.lines()
    );
}

/// `y` runs the install to its end; the notice says what landed, the row reads `installed` (a
/// presence-only probe has no version), and the box's re-read lists the tool (`R-AGT-6`). The
/// latest re-read after `ToolDone` is answered from the cache the plan seeded (M2-D2): no `GET`.
#[cfg(unix)]
#[tokio::test]
async fn boxes_tool_install_y_streams_to_installed_and_the_probe_lists_it() {
    let mut rig = ToolRig::new().await;

    rig.harness.key("c");
    rig.harness.key("i");
    rig.harness.drive_to_end().await;
    let planned = release_gets(&rig.fixture);
    rig.harness.key("y");
    tokio::time::timeout(PATIENCE, rig.harness.drive_to_end())
        .await
        .expect("the install finishes inside a minute");

    assert!(rig.fetched_the_archive(), "{:?}", rig.fixture.lines());
    let frame = rig.harness.render();
    assert!(
        frame.contains(&format!("installed {TOOL_KEY} {TOOL_VERSION}")),
        "the notice says what landed: {frame}"
    );
    let row = tool_row(&frame);
    assert!(
        row.ends_with("installed") && !row.ends_with("not installed"),
        "the probe finds it, with no version to compare: {row:?}"
    );
    assert!(
        rig.this_box_tools()
            .await
            .iter()
            .any(|name| name == TOOL_KEY),
        "the re-probe recorded the tool"
    );
    assert_eq!(
        release_gets(&rig.fixture),
        planned,
        "the re-read after `ToolDone` reads the cache: {:?}",
        rig.fixture.lines()
    );

    rig.harness.key("esc");
    let browse = rig.harness.render();
    assert!(
        browse.contains("1 of 1 installed"),
        "the box re-read reached the section: {browse}"
    );
}

// ---------------------------------------------------------------------------------------------
// MOD-131 M4 T5: an install on an ssh or ssh_docker target, through the worker
// ---------------------------------------------------------------------------------------------

/// MOD-131 M4 T5 (P58, P59, P63): `TargetInstallPlan` and `TargetInstallConfirm` served by the
/// agent runtime over this file's fixture registry, the fake ssh (with the fake docker on its
/// remote's `PATH` for ssh_docker) and this build's `htui` as the helper: the uploaded helper,
/// and the fake docker's stand-in for the image's, are each a two-line script that `exec`s it, so
/// every `child-probe` and `target-install` on the "remote" is the real verb without copying a
/// debug binary into every fake home.
///
/// The row installed declares no handshake, so the remote probe resolves the promoted tree by its
/// glob and never runs it; the demo's seeded rows are switched off, so the re-probe asks about
/// this row alone.
#[cfg(target_os = "linux")]
mod on_target {
    use std::path::PathBuf;

    use htui::agent_worker::Served;
    use htui::store_worker::{
        InstallFrame, Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest,
    };
    use htui_agent::docker::testkit::FakeDocker;
    use htui_agent::docker::{LABEL_ROLE, ROLE_INSTALL, home_volume};
    use htui_agent::install::target::{RemoteInstallOutcome, TargetInstallDone, TargetInstallPlan};
    use htui_agent::probe::ProbeStatus;
    use htui_agent::ssh::cli::SshCli;
    use htui_agent::ssh::testkit::FakeSsh;
    use htui_core::fixtures::{demo_data, ids};
    use htui_core::model::{BoxId, NewRemoteBox, NewTarget, OsFamily, TargetId, TargetKind};
    use htui_core::store::ReadStore;
    use htui_store::Backend;
    use tokio::sync::mpsc;

    use super::*;
    use crate::write_executable::write_executable;

    const HTUI: &str = env!("CARGO_BIN_EXE_htui");
    /// The ssh destination (a short one: the control sockets live under the scratch directory).
    const DEST: &str = "h";
    /// What the remote's `uname -n` answers.
    const MACHINE: &str = "machine.example";
    /// The target's name.
    const NAME: &str = "remote-dev";
    const IMAGE: &str = "example/dev:1";
    const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    /// Long enough for a probe, a plan or an install over the fakes on a loaded box.
    const LIMIT: Duration = Duration::from_secs(240);
    /// The archive's one file: a shell text the probe resolves and never runs.
    const BODY: &[u8] = b"#!/bin/sh\necho demo\n";

    /// [`install_row`] with no handshake.
    fn target_row(id: AgentId) -> Agent {
        let mut row = install_row(id);
        row.launch["discovery"]["handshake"] = json!(false);
        row
    }

    /// A fixture registry, the fake ssh whose [`DEST`] is Linux on this box's architecture with
    /// the fake docker on its `PATH` and [`IMAGE`] there, the helpers, and a store with only
    /// the target row enabled.
    struct Rig {
        scratch: tempfile::TempDir,
        fixture: Fixture,
        ssh: FakeSsh,
        docker: FakeDocker,
        helper: PathBuf,
        store: MemStore,
        backend: Backend,
        agent: AgentId,
    }

    impl Rig {
        /// `archive` at `/archive.zip`, published with `sha256` when given, over `store`.
        async fn new(archive: Route, sha256: Option<&str>, store: MemStore) -> Self {
            let scratch = tempfile::Builder::new()
                .prefix("t")
                .tempdir_in("/tmp")
                .expect("scratch");
            let fixture = Fixture::start().await;
            fixture.route("/archive.zip", archive);
            let mut document = registry_document(&fixture.url("/archive.zip"));
            if let Some(sha256) = sha256 {
                document["agents"][0]["distribution"]["binary"][platform_key()]["sha256"] =
                    json!(sha256);
            }
            fixture.route(
                "/registry.json",
                Route {
                    status: 200,
                    body: serde_json::to_vec(&document).expect("the document serialises"),
                    chunk_delay: Duration::ZERO,
                },
            );

            let ssh = FakeSsh::new(scratch.path().join("f"));
            ssh.platform(DEST, "Linux", std::env::consts::ARCH, MACHINE);
            let docker = FakeDocker::new(scratch.path().join("d"));
            docker.add_image(IMAGE, DIGEST);
            ssh.docker(DEST, &docker.program());
            let wrapper = format!("#!/bin/sh\nexec '{HTUI}' \"$@\"\n");
            let helper = scratch.path().join("b").join("htui");
            write_executable(&helper, &wrapper);
            docker.helper(&wrapper);

            for summary in store.agents().await.expect("the memory store never fails") {
                let mut agent = summary.agent;
                if agent.enabled {
                    let at = agent.updated_at;
                    agent.enabled = false;
                    store
                        .upsert_agent(&agent, Some(at))
                        .await
                        .expect("a seeded row is switched off");
                }
            }
            let agent = AgentId::new();
            store
                .upsert_agent(&target_row(agent), None)
                .await
                .expect("the row lands");
            let backend = Backend::memory(store.clone());
            Self {
                scratch,
                fixture,
                ssh,
                docker,
                helper,
                store,
                backend,
                agent,
            }
        }

        /// A runtime installing from the fixture (its registry cache under the scratch
        /// directory), driving the fake as its ssh and the wrapper as this box's `htui`.
        fn runtime(&self) -> AgentRuntime {
            AgentRuntime::new(DriverFactory::new())
                .with_installer(InstallConfig::new(
                    self.fixture.base(),
                    Some(self.scratch.path().join("agents")),
                ))
                .with_ssh_cli(
                    SshCli::at(self.ssh.program()).with_control_dir(self.scratch.path().join("c")),
                )
                .with_ssh_helper(&self.helper)
        }

        /// A target of `kind` reaching [`DEST`] (from [`IMAGE`] for ssh_docker), unbound.
        async fn target(&self, kind: TargetKind) -> TargetId {
            let locator = if kind == TargetKind::SshDocker {
                json!({ "host": DEST, "image": IMAGE })
            } else {
                json!({ "host": DEST })
            };
            self.store
                .create_target(NewTarget {
                    id: TargetId::new(),
                    name: NAME.to_owned(),
                    kind,
                    locator,
                })
                .await
                .expect("a target")
                .id
        }

        /// The remote's home, canonical, as its `$HOME` names it.
        fn home(&self) -> PathBuf {
            std::fs::canonicalize(self.ssh.home(DEST)).expect("the fake home")
        }

        /// The helper as [`Rig::new`] writes it, except that an install request (the only one
        /// that carries a nonce) runs the real verb with its report thrown away, then runs
        /// `tail`: what the driver reads is `tail`'s, while the tree was installed. Called before
        /// [`Rig::runtime`].
        fn verb_then(&self, tail: &str) {
            let wrapper = format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = target-install ]; then\n\
                 input=$(cat)\n\
                 case \"$input\" in\n\
                 *'\"nonce\"'*)\n\
                 printf '%s\\n' \"$input\" | '{HTUI}' \"$@\" >/dev/null\n\
                 {tail}\n\
                 ;;\n\
                 esac\n\
                 printf '%s\\n' \"$input\" | exec '{HTUI}' \"$@\"\n\
                 fi\n\
                 exec '{HTUI}' \"$@\"\n"
            );
            write_executable(&self.helper, &wrapper);
        }

        /// When the target was last probed.
        async fn probed_at(&self, target: TargetId) -> Option<chrono::DateTime<chrono::Utc>> {
            self.store
                .target(target)
                .await
                .expect("the target")
                .probed_at
        }

        /// Whether any ssh call wrote under an install root's `.staging/`.
        fn uploaded_an_archive(&self) -> bool {
            self.ssh
                .calls()
                .iter()
                .flatten()
                .any(|arg| arg.contains("/.staging/"))
        }
    }

    /// The first frames of `request`, served by `runtime`, up to and including its last.
    async fn stream(
        runtime: &mut AgentRuntime,
        backend: &Backend,
        request: StoreRequest,
    ) -> Vec<StoreReply> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let served = runtime.serve(backend, &tx, &envelope(request)).await;
        assert!(
            matches!(served, Served::Deferred),
            "served from a task: {served:?}"
        );
        to_the_end(&mut rx).await
    }

    fn envelope(request: StoreRequest) -> RequestEnvelope {
        RequestEnvelope {
            seq: 1,
            origin: Origin::App,
            request,
        }
    }

    /// Whether `reply` ends a stream.
    fn ends(reply: &StoreReply) -> bool {
        matches!(
            reply,
            StoreReply::Install(
                InstallFrame::TargetPlan(_)
                    | InstallFrame::TargetDone(_)
                    | InstallFrame::Cancelled
                    | InstallFrame::Failed { .. }
            ) | StoreReply::Failed { .. }
                | StoreReply::TargetProbed(_)
        )
    }

    /// Every frame until one that ends the stream.
    async fn to_the_end(rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>) -> Vec<StoreReply> {
        let mut out = Vec::new();
        loop {
            let reply = tokio::time::timeout(LIMIT, rx.recv())
                .await
                .expect("a frame in time")
                .expect("the stream is open")
                .reply;
            let end = ends(&reply);
            out.push(reply);
            if end {
                return out;
            }
        }
    }

    /// Binds `target` with a first probe from `runtime`.
    async fn bind(runtime: &mut AgentRuntime, rig: &Rig, target: TargetId) {
        let replies = stream(runtime, &rig.backend, StoreRequest::ProbeTarget(target)).await;
        match replies.last() {
            Some(StoreReply::TargetProbed(report)) => {
                assert!(report.outcome.is_ok(), "the first probe binds: {report:?}");
            }
            other => panic!("a target probe report: {other:?}"),
        }
    }

    /// The plan `TargetInstallPlan` answers.
    async fn plan(runtime: &mut AgentRuntime, rig: &Rig, target: TargetId) -> TargetInstallPlan {
        let replies = stream(
            runtime,
            &rig.backend,
            StoreRequest::TargetInstallPlan {
                target,
                agent_id: rig.agent,
            },
        )
        .await;
        match replies.last() {
            Some(StoreReply::Install(InstallFrame::TargetPlan(plan))) => (**plan).clone(),
            other => panic!("a target plan: {other:?}"),
        }
    }

    /// The phases a stream went through, each once, in order.
    fn phases(replies: &[StoreReply]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for reply in replies {
            if let StoreReply::Install(InstallFrame::Progress { phase, .. }) = reply {
                let phase = phase.to_string();
                if out.last() != Some(&phase) {
                    out.push(phase);
                }
            }
        }
        out
    }

    /// The `TargetDone` a stream ended with.
    fn done(replies: &[StoreReply]) -> TargetInstallDone {
        match replies.last() {
            Some(StoreReply::Install(InstallFrame::TargetDone(done))) => (**done).clone(),
            other => panic!("the install ends TargetDone: {other:?}"),
        }
    }

    /// The agent's status on `target`'s bound box, as the store holds it.
    async fn stored_status(rig: &Rig, target: TargetId) -> Option<ProbeStatus> {
        let bound = rig
            .store
            .target(target)
            .await
            .expect("the target")
            .box_id
            .expect("bound");
        rig.store
            .agent_boxes(bound)
            .await
            .expect("the bound box's rows")
            .into_iter()
            .find(|row| row.agent_id == rig.agent)
            .and_then(|row| row.probe?.get("status").cloned())
            .and_then(|status| serde_json::from_value(status).ok())
    }

    fn archive(chunk_delay: Duration) -> Route {
        Route {
            status: 200,
            body: stored_zip(BODY),
            chunk_delay,
        }
    }

    /// P54, P58, P59 over ssh: the plan's `into` is under the remote's home and cost the registry
    /// `GET` and the `HEAD` only; the install streams its phases and ends `TargetDone` whose
    /// verdict is the re-probe's row for the agent on the remote box, recorded by this box.
    #[tokio::test]
    async fn an_ssh_target_plans_installs_and_reads_the_reprobes_verdict() {
        let rig = Rig::new(archive(Duration::ZERO), None, MemStore::demo()).await;
        let target = rig.target(TargetKind::Ssh).await;
        let mut runtime = rig.runtime();
        bind(&mut runtime, &rig, target).await;

        let plan = plan(&mut runtime, &rig, target).await;
        let home = rig.home();
        assert_eq!(plan.target, target);
        assert_eq!(plan.target_name, NAME);
        assert_eq!(plan.place, DEST);
        assert_eq!(plan.home, home);
        assert_eq!(plan.plan.root, home.join(".local/share/htui/agents"));
        assert!(
            plan.plan.install_dir.starts_with(&plan.plan.root),
            "{:?}",
            plan.plan.install_dir
        );
        assert!(
            plan.consent_lines()[0].starts_with(&format!("on      target {NAME} ({DEST})")),
            "{:?}",
            plan.consent_lines()
        );
        assert_eq!(
            rig.fixture.lines(),
            vec![
                "GET /registry.json".to_owned(),
                "HEAD /archive.zip".to_owned()
            ],
            "the document and the size, and no archive byte"
        );
        assert!(!rig.uploaded_an_archive());

        let replies = stream(
            &mut runtime,
            &rig.backend,
            StoreRequest::TargetInstallConfirm {
                plan: Box::new(plan),
            },
        )
        .await;
        assert_eq!(
            phases(&replies),
            ["downloading", "verifying", "uploading", "probing"],
            "{replies:?}"
        );
        let done = done(&replies);
        assert_eq!(done.target, target);
        assert_eq!(done.target_name, NAME);
        assert_eq!(done.agent_name, ROW);
        assert!(
            matches!(&done.remote, RemoteInstallOutcome::Installed { version, status: ProbeStatus::Ready, .. } if version == ENTRY_VERSION),
            "{:?}",
            done.remote
        );
        assert_eq!(done.verdict, Ok(Some(ProbeStatus::Ready)));
        assert_eq!(stored_status(&rig, target).await, Some(ProbeStatus::Ready));
        let written = rig.store.target(target).await.expect("the target");
        assert_eq!(written.probed_by, Some(ids::BOX), "this box re-probed it");
        assert_eq!(written.probe_error, None);
        assert!(
            home.join(".local/share/htui/agents")
                .join(ENTRY_ID)
                .join(ENTRY_VERSION)
                .join(TOOL)
                .is_file(),
            "the tree is on the remote"
        );
        assert!(
            !home.join(".local/share/htui/agents/.registry").exists(),
            "the registry cache is this box's, never the remote's"
        );
        runtime.shutdown(Duration::ZERO).await;
    }

    /// D1: a target another box bound is installed on from this box, and the re-probe is this
    /// box's.
    #[tokio::test]
    async fn a_target_another_box_bound_is_installed_from_this_box() {
        let mut data = demo_data();
        let mut other = data
            .boxes
            .iter()
            .find(|row| row.id == ids::BOX)
            .expect("the fixture box")
            .clone();
        other.id = BoxId::new();
        other.hostname = "OTHER-BOX".to_owned();
        let other_id = other.id;
        data.boxes.push(other);
        let rig = Rig::new(archive(Duration::ZERO), None, MemStore::from_demo(data)).await;
        let target = rig.target(TargetKind::Ssh).await;
        rig.store
            .bind_remote_box(NewRemoteBox {
                id: BoxId::new(),
                owner: other_id,
                hostname: MACHINE.to_owned(),
                os_family: OsFamily::Linux,
                target,
            })
            .await
            .expect("bound by the other box");

        let mut runtime = rig.runtime();
        let plan = plan(&mut runtime, &rig, target).await;
        let replies = stream(
            &mut runtime,
            &rig.backend,
            StoreRequest::TargetInstallConfirm {
                plan: Box::new(plan),
            },
        )
        .await;
        assert_eq!(done(&replies).verdict, Ok(Some(ProbeStatus::Ready)));
        let written = rig.store.target(target).await.expect("the target");
        assert_eq!(written.probed_by, Some(ids::BOX));
        runtime.shutdown(Duration::ZERO).await;
    }

    /// P53, P57, A11 over ssh_docker: the plan is made in one install container and the install
    /// runs in another over the same home volume; the re-probe's image probe finds the tree there.
    #[tokio::test]
    async fn an_ssh_docker_target_installs_into_its_home_volume() {
        let rig = Rig::new(archive(Duration::ZERO), None, MemStore::demo()).await;
        let target = rig.target(TargetKind::SshDocker).await;
        let mut runtime = rig.runtime();
        bind(&mut runtime, &rig, target).await;

        let plan = plan(&mut runtime, &rig, target).await;
        assert_eq!(plan.place, format!("image {IMAGE} on {DEST}"));
        assert!(
            plan.plan.root.starts_with(&plan.home),
            "the root is in the home volume: {:?} under {:?}",
            plan.plan.root,
            plan.home
        );
        let replies = stream(
            &mut runtime,
            &rig.backend,
            StoreRequest::TargetInstallConfirm {
                plan: Box::new(plan),
            },
        )
        .await;
        assert_eq!(
            phases(&replies),
            ["downloading", "verifying", "uploading", "probing"],
            "{replies:?}"
        );
        let done = done(&replies);
        assert!(
            matches!(done.remote, RemoteInstallOutcome::Installed { .. }),
            "{:?}",
            done.remote
        );
        assert_eq!(done.verdict, Ok(Some(ProbeStatus::Ready)));
        assert_eq!(stored_status(&rig, target).await, Some(ProbeStatus::Ready));

        let role = format!("{LABEL_ROLE}={ROLE_INSTALL}");
        let installs: Vec<String> = rig
            .docker
            .calls()
            .into_iter()
            .filter(|call| call.first().map(String::as_str) == Some("run"))
            .filter(|call| call.contains(&role))
            .filter_map(|call| {
                let at = call.iter().position(|arg| arg == "--name")?;
                call.get(at + 1).cloned()
            })
            .collect();
        assert_eq!(installs.len(), 2, "one for the plan, one for the install");
        assert_ne!(installs[0], installs[1], "two containers");

        // Every container is gone; the tree waits in the volume for the next one.
        let tree = rig
            .docker
            .root()
            .join("vdata")
            .join(home_volume(target))
            .join(".local/share/htui/agents")
            .join(ENTRY_ID)
            .join(ENTRY_VERSION)
            .join(TOOL);
        let mut kept = false;
        for _ in 0..100 {
            if tree.is_file() {
                kept = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(kept, "the tree is in the home volume: {}", tree.display());
        runtime.shutdown(Duration::ZERO).await;
    }

    /// `x` during the download: the stream ends `Cancelled`, nothing reached the remote's
    /// `.staging/`, and nothing was re-probed.
    #[tokio::test]
    async fn x_during_the_download_ends_cancelled_with_nothing_on_the_remote() {
        let rig = Rig::new(archive(Duration::from_secs(30)), None, MemStore::demo()).await;
        let target = rig.target(TargetKind::Ssh).await;
        let mut runtime = rig.runtime();
        bind(&mut runtime, &rig, target).await;
        let probed_at = rig
            .store
            .target(target)
            .await
            .expect("the target")
            .probed_at;
        let plan = plan(&mut runtime, &rig, target).await;
        let root = plan.plan.root.clone();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let served = runtime
            .serve(
                &rig.backend,
                &tx,
                &envelope(StoreRequest::TargetInstallConfirm {
                    plan: Box::new(plan),
                }),
            )
            .await;
        assert!(matches!(served, Served::Deferred), "{served:?}");
        loop {
            let reply = tokio::time::timeout(LIMIT, rx.recv())
                .await
                .expect("a frame in time")
                .expect("open")
                .reply;
            match reply {
                StoreReply::Install(InstallFrame::Progress { phase, .. })
                    if phase.to_string() == "downloading" =>
                {
                    break;
                }
                other => assert!(!ends(&other), "the download is under way: {other:?}"),
            }
        }
        let cancelling = runtime
            .serve(&rig.backend, &tx, &envelope(StoreRequest::InstallCancel))
            .await;
        assert!(
            matches!(
                cancelling,
                Served::Reply(StoreReply::Install(InstallFrame::Cancelling))
            ),
            "{cancelling:?}"
        );
        let rest = to_the_end(&mut rx).await;
        assert!(
            matches!(
                rest.last(),
                Some(StoreReply::Install(InstallFrame::Cancelled))
            ),
            "{rest:?}"
        );
        assert!(!rig.uploaded_an_archive());
        let staged = std::fs::read_dir(root.join(".staging"))
            .map(|entries| entries.count())
            .unwrap_or(0);
        assert_eq!(staged, 0, "no .staging entry on the remote");
        assert_eq!(
            rig.store
                .target(target)
                .await
                .expect("the target")
                .probed_at,
            probed_at,
            "a cancelled install re-probes nothing"
        );
        runtime.shutdown(Duration::ZERO).await;
    }

    /// R-AGT-10: an archive that does not hash to the published digest ends `Failed`, and nothing
    /// was uploaded.
    #[tokio::test]
    async fn a_digest_mismatch_fails_with_nothing_uploaded() {
        let rig = Rig::new(
            archive(Duration::ZERO),
            Some(&"0".repeat(64)),
            MemStore::demo(),
        )
        .await;
        let target = rig.target(TargetKind::Ssh).await;
        let mut runtime = rig.runtime();
        bind(&mut runtime, &rig, target).await;
        let probed_at = rig.probed_at(target).await;
        let plan = plan(&mut runtime, &rig, target).await;
        let root = plan.plan.root.clone();

        let replies = stream(
            &mut runtime,
            &rig.backend,
            StoreRequest::TargetInstallConfirm {
                plan: Box::new(plan),
            },
        )
        .await;
        match replies.last() {
            Some(StoreReply::Install(InstallFrame::Failed { message, manual })) => {
                assert!(manual.is_none(), "not a network failure");
                assert!(message.contains("sha256"), "{message}");
                // R4: the failure names the target.
                assert!(message.starts_with(&format!("on {NAME}: ")), "{message}");
            }
            other => panic!("a mismatch fails the install: {other:?}"),
        }
        assert!(!rig.uploaded_an_archive(), "nothing was sent");
        assert!(!phases(&replies).contains(&"uploading".to_owned()));
        // R1: the verb never started, so nothing is re-probed.
        assert!(!phases(&replies).contains(&"probing".to_owned()));
        assert_eq!(
            rig.probed_at(target).await,
            probed_at,
            "a failure before the verb re-probes nothing"
        );
        assert!(
            !root.join(".staging").exists()
                || std::fs::read_dir(root.join(".staging"))
                    .map(|e| e.count())
                    .unwrap_or(0)
                    == 0
        );
        runtime.shutdown(Duration::ZERO).await;
    }

    /// A confirmed install whose verb started and then failed (`tail` replaces its report):
    /// the stream re-probes, then ends `Failed`, sent after the probe was recorded. Answers the
    /// failure's sentence.
    async fn a_started_verb_that_failed(tail: &str) -> String {
        let rig = Rig::new(archive(Duration::ZERO), None, MemStore::demo()).await;
        rig.verb_then(tail);
        let target = rig.target(TargetKind::Ssh).await;
        let mut runtime = rig.runtime();
        bind(&mut runtime, &rig, target).await;
        let probed_at = rig.probed_at(target).await;
        assert_ne!(
            stored_status(&rig, target).await,
            Some(ProbeStatus::Ready),
            "nothing installed yet"
        );
        let plan = plan(&mut runtime, &rig, target).await;
        let replies = stream(
            &mut runtime,
            &rig.backend,
            StoreRequest::TargetInstallConfirm {
                plan: Box::new(plan),
            },
        )
        .await;
        assert_eq!(
            phases(&replies),
            ["downloading", "verifying", "uploading", "probing"],
            "{replies:?}"
        );
        let message = match replies.last() {
            Some(StoreReply::Install(InstallFrame::Failed {
                message,
                manual: None,
            })) => message.clone(),
            other => panic!("the install ends Failed: {other:?}"),
        };
        assert!(message.starts_with(&format!("on {NAME}: ")), "{message}");
        // The verdict is the probe's (R-AGT-6): the verb did install before its report was lost.
        assert!(
            message.ends_with(&format!("the re-probe reads {ROW} ready")),
            "{message}"
        );
        assert_eq!(stored_status(&rig, target).await, Some(ProbeStatus::Ready));
        let written = rig.store.target(target).await.expect("the target");
        assert_eq!(written.probed_by, Some(ids::BOX), "this box re-probed it");
        assert!(written.probed_at > probed_at, "re-probed after the verb");
        runtime.shutdown(Duration::ZERO).await;
        message
    }

    /// R1: a verb that answered `Failed` may have changed the target: the whole target probe
    /// runs, its rows are the ones stored, and the failure names the target and the verdict.
    #[tokio::test]
    async fn a_verb_that_answers_failed_reprobes_the_target() {
        let answer = format!(
            "printf '%s\\n' '{{\"protocol\":{},\"answer\":{{\"failed\":{{\"kind\":\"io\",\"message\":\"the disk filled up\"}}}}}}'\nexit 0",
            htui_agent::install::target::TARGET_INSTALL_PROTOCOL
        );
        let message = a_started_verb_that_failed(&answer).await;
        assert!(message.contains("the disk filled up"), "{message}");
    }

    /// R1: a verb whose report never came back (its connection lost, its timeout passed, its
    /// output unreadable) may have run: the target is re-probed as after a success.
    #[tokio::test]
    async fn a_verb_whose_report_is_lost_reprobes_the_target() {
        let message = a_started_verb_that_failed("exit 3").await;
        assert!(message.contains("htui target-install"), "{message}");
    }

    /// R8: the plan's install container is closed before the registry is read, so it is not
    /// kept alive through the registry calls.
    #[tokio::test]
    async fn the_plans_install_container_is_gone_before_the_registry_is_read() {
        let rig = Rig::new(archive(Duration::ZERO), None, MemStore::demo()).await;
        let document = registry_document(&rig.fixture.url("/archive.zip"));
        rig.fixture.route(
            "/registry.json",
            Route {
                status: 200,
                body: serde_json::to_vec(&document).expect("the document serialises"),
                chunk_delay: Duration::from_secs(3),
            },
        );
        let target = rig.target(TargetKind::SshDocker).await;
        let mut runtime = rig.runtime();
        bind(&mut runtime, &rig, target).await;

        let (tx, mut rx) = mpsc::unbounded_channel();
        let served = runtime
            .serve(
                &rig.backend,
                &tx,
                &envelope(StoreRequest::TargetInstallPlan {
                    target,
                    agent_id: rig.agent,
                }),
            )
            .await;
        assert!(matches!(served, Served::Deferred), "{served:?}");
        let mut asked = false;
        for _ in 0..1200 {
            if rig
                .fixture
                .lines()
                .iter()
                .any(|line| line == "GET /registry.json")
            {
                asked = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            asked,
            "the plan reads the registry: {:?}",
            rig.fixture.lines()
        );
        let role = format!("{LABEL_ROLE}={ROLE_INSTALL}");
        let calls = rig.docker.calls();
        let container = calls
            .iter()
            .filter(|call| call.first().map(String::as_str) == Some("run"))
            .filter(|call| call.contains(&role))
            .find_map(|call| {
                let at = call.iter().position(|arg| arg == "--name")?;
                call.get(at + 1).cloned()
            })
            .expect("the plan's install container");
        assert!(
            calls
                .iter()
                .any(|call| call.first().map(String::as_str) == Some("rm")
                    && call.contains(&container)),
            "{container} is removed before the registry answered: {calls:?}"
        );
        let rest = to_the_end(&mut rx).await;
        assert!(
            matches!(
                rest.last(),
                Some(StoreReply::Install(InstallFrame::TargetPlan(_)))
            ),
            "{rest:?}"
        );
        runtime.shutdown(Duration::ZERO).await;
    }
}
