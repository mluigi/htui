//! The tests of the agent worker: the fixtures every topic shares, and one module per topic.
#![cfg(test)]

/// MOD-131 R1 (F3): a bind lost to another box's probe of the same unbound target.
mod bound_meanwhile;

/// MOD-44 R1 S-L5: a probe whose record failed.
mod unrecorded;

use super::*;
use htui_agent::INSTALL_ROOT_VAR;
use htui_agent::conformance::{Script, ScriptEvent};
use htui_agent::event::{
    DoneEvent, PermissionOption, PermissionOptionKind, PermissionRequestEvent, TextChunk, ToolKind,
};
use htui_agent::fake::FakeAdapter;
use htui_core::fixtures::{edit_agent, ids};
use htui_core::model::{Agent, AgentId, EventKind, EventRole, RunId, Scope, StepStatus, Transport};
use htui_core::prompt::edit_help::HelpTarget;
use htui_core::store::MemStore;
use std::sync::Arc;

// -----------------------------------------------------------------------------------------
// MOD-20: the install fixtures
//
// The fixture server, the archive builder and the row below are this file's own, per the
// repo's per-file test-helper rule. Every one of them is deliberately anonymous: `R-AGT-5`
// says the installer knows no agent's name, and a worker test that spelled one would be
// asserting the seeds rather than the plumbing.
// -----------------------------------------------------------------------------------------

/// The registry entry id these cases install. Not an agent, not a vendor: a made-up id, which
/// is the whole point — the worker never learns what it is installing.
pub(crate) const INSTALL_ID: &str = "demo-acp";

/// The version those cases install.
pub(crate) const INSTALL_VERSION: &str = "1.0.0";

/// The `discovery.tools` key whose glob must resolve what the install writes, and the file
/// inside the archive that it resolves to.
pub(crate) const INSTALL_TOOL: &str = "demo_server";

/// One scripted answer: what the fixture responder sends for one path.
#[derive(Debug, Clone, Default)]
struct Route {
    status: u16,
    body: Vec<u8>,
    /// How long to sit on the request before answering at all — the stall a loop-freedom or a
    /// shutdown case needs, so the install is provably still running when it is asserted on.
    delay: Duration,
    /// When non-zero, the body is sent in two halves with this pause between them.
    ///
    /// It is what puts a cancellation inside the download's `select!` rather than at the check
    /// that guards the next step: without a gap between chunks a body this small arrives whole
    /// before any token could be tripped.
    chunk_delay: Duration,
}

/// A loopback HTTP/1.1 responder with a scripted route table and a request recorder.
///
/// This file's own, deliberately: the repo keeps test helpers per file, and the one in
/// `htui-agent`'s `tests/install.rs` answers a different set of questions (conditional
/// requests, `HEAD` sizes, digests) that no worker case asks.
#[derive(Debug, Clone)]
struct Fixture {
    addr: std::net::SocketAddr,
    log: Arc<Mutex<Vec<String>>>,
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

    /// Every `"<METHOD> <PATH>"` the responder has seen, in order.
    fn lines(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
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
        // The guard is dropped before the first `.await` below, on purpose: this file lives by
        // the rule the worker does — no lock is ever held across a suspension point.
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
        if !route.delay.is_zero() {
            tokio::time::sleep(route.delay).await;
        }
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

/// A plan for [`INSTALL_ID`] under `root`, fetched from `archive_url`.
///
/// Hand-built rather than produced by `plan()`: T7 is about what the worker does with a plan,
/// and a pre-flight in front of every case would put a registry read on the path of tests
/// whose subject is the *confirm*. It is exactly what `InstallConfirm` carries — a value the
/// section round-trips — so building one is not a shortcut around anything.
pub(crate) fn demo_plan(
    agent_id: AgentId,
    root: std::path::PathBuf,
    archive_url: String,
) -> InstallPlan {
    InstallPlan {
        agent_id,
        agent_name: "demo".to_owned(),
        tool: INSTALL_TOOL.to_owned(),
        registry_id: INSTALL_ID.to_owned(),
        registry_name: "Demo".to_owned(),
        version: INSTALL_VERSION.to_owned(),
        platform: htui_agent::probe::platform_key(),
        archive_url,
        format: htui_agent::ArchiveFormat::Zip,
        content_length: None,
        sha256: None,
        cmd: format!("./{INSTALL_TOOL}"),
        args: Vec::new(),
        env: BTreeMap::new(),
        license: None,
        license_url: None,
        install_dir: root.join(INSTALL_ID).join(INSTALL_VERSION),
        root,
        existing_versions: Vec::new(),
        available_bytes: None,
        need_bytes: None,
        args_differ: false,
        consent: None,
        recorded: None,
        registry_cached_age_secs: None,
        planned_at: Utc::now(),
    }
}

/// A registry row whose glob looks under the install root, declaring an install or not.
///
/// `acp`, because only an `acp` row has a tier-2 handshake for the re-probe to run, and the
/// re-probe's verdict is what decides the outcome the confirm case reads. The pattern is the
/// seeds' own shape — `%HTUI_AGENTS_ROOT%/<id>/*/<leaf>` — so the post-promote agreement the
/// pipeline checks is a real one and not a tautology.
pub(crate) fn install_row(id: AgentId, name: &str, declared: bool) -> Agent {
    let pattern = format!("%{INSTALL_ROOT_VAR}%/{INSTALL_ID}/*/{INSTALL_TOOL}");
    let mut discovery = json!({
        "tools": { "demo_server": { "kind": "glob", "patterns": [pattern] } },
        "handshake": true,
    });
    if declared {
        discovery["install"] =
            json!({ "source": "acp_registry", "id": INSTALL_ID, "tool": INSTALL_TOOL });
    }
    Agent {
        name: name.to_owned(),
        transport: Transport::Acp,
        launch: json!({
            "command": "${demo_server}",
            "args": [],
            "env": {},
            "discovery": discovery,
        }),
        settings: json!({}),
        ..fake_row(id)
    }
}

/// A one-entry `.zip` holding `body` at [`INSTALL_TOOL`], **stored** rather than deflated.
///
/// Written by hand so this crate needs no archive dependency for one fixture: `stored` is
/// method 0, which every zip reader supports, and the only arithmetic is the CRC the reader
/// checks. The entry declares no unix mode, which is deliberate — it is the archive shape
/// hazard H-5 is about, and the promoted file is executable only because the installer made it
/// so.
fn stored_zip(body: &[u8]) -> Vec<u8> {
    stored_zip_named(INSTALL_TOOL, body)
}

/// [`stored_zip`] with its one entry at `entry` (MOD-179: a tool's archive names its own
/// command).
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

/// A registry row for the fake transport: `cli`, stream `fake`, so the factory reaches the
/// adapter by **row data** and not by name (`R-AGT-5`, plan D12).
fn fake_row(id: AgentId) -> Agent {
    Agent {
        id,
        name: "scripted".to_owned(),
        transport: Transport::Cli,
        billing: htui_core::model::Billing::PerToken,
        models: Vec::new(),
        default_model: None,
        launch: json!({ "command": "unused", "args": [] }),
        settings: json!({ "cli": { "stream": "fake", "permission_mode": "ask",
                                   "extra_args": [] } }),
        enabled: true,
        created_at: htui_core::fixtures::demo_at(0, 0),
        updated_at: htui_core::fixtures::demo_at(0, 0),
    }
}

/// A store holding the demo fixture plus the fake row, and the runtime that can drive it.
async fn fixture(script: Script) -> (MemStore, Backend, AgentRuntime, AgentId) {
    fixture_with_project_settings(script, None).await
}

/// [`fixture`], with `PROJECT_HTUI`'s `settings` column replaced.
///
/// The caps a chat enforces are that column's (MOD-2 plan D70), so the cases below need a demo
/// fixture whose project carries one. `DemoData` is public and `MemStore::from_demo` takes it,
/// which is why this needs no store method and no migration: the document is edited before the
/// store is built, exactly as an operator would edit the row.
async fn fixture_with_project_settings(
    script: Script,
    settings: Option<Value>,
) -> (MemStore, Backend, AgentRuntime, AgentId) {
    let (store, backend, runtime, agent_id, _spec) = fixture_with_spec_spy(script, settings).await;
    (store, backend, runtime, agent_id)
}

/// [`fixture_with_project_settings`], plus the slot the driver records its [`SessionSpec`] in.
///
/// What a chat puts *on* the spec is production wiring no transport-side assertion can see —
/// the fake reads the fields it needs and drops the rest — so the one case that asks whether a
/// figure reached the transport at all asks the spy instead.
async fn fixture_with_spec_spy(
    script: Script,
    settings: Option<Value>,
) -> (MemStore, Backend, AgentRuntime, AgentId, SpecSlot) {
    let mut data = htui_core::fixtures::demo_data();
    if let Some(settings) = settings {
        for project in &mut data.projects {
            if project.id == ids::PROJECT_HTUI {
                project.settings = settings.clone();
            }
        }
    }
    fixture_over(script, data).await
}

/// [`fixture_with_spec_spy`] over an edited demo fixture (MOD-11 T6: a run whose snapshot a
/// case broke).
async fn fixture_over(
    script: Script,
    data: htui_core::fixtures::DemoData,
) -> (MemStore, Backend, AgentRuntime, AgentId, SpecSlot) {
    let store = MemStore::from_demo(data);
    let agent_id = AgentId::new();
    store
        .upsert_agent(&fake_row(agent_id), None)
        .await
        .expect("the fake row lands");

    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(script);
    let spec: SpecSlot = Arc::new(Mutex::new(None));
    let mut factory = DriverFactory::new();
    factory.register(
        "cli/fake",
        Box::new(FakeBuilder(Arc::clone(&adapter), Arc::clone(&spec))),
    );

    let backend = Backend::memory(store.clone());
    let runtime = AgentRuntime::new(factory).with_grace(Duration::from_millis(0));
    (store, backend, runtime, agent_id, spec)
}

/// Where [`SpecSpy`] leaves the last spec a session was started with.
type SpecSlot = Arc<Mutex<Option<SessionSpec>>>;

/// Lets one `FakeAdapter` be shared between the test and the factory.
#[derive(Debug)]
struct FakeBuilder(Arc<FakeAdapter>, SpecSlot);

impl htui_agent::registry::TransportBuilder for FakeBuilder {
    fn build(
        &self,
        agent: &Agent,
        on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        Ok(Box::new(SpecSpy {
            inner: self.0.build(agent, on_box, caps)?,
            seen: Arc::clone(&self.1),
        }))
    }
}

/// The fake driver with one addition: it writes down the [`SessionSpec`] it was started with.
///
/// A wrapper rather than a field on the fake, because the fake is a *transport* under test in
/// two crates and this is a question about the worker that starts one.
#[derive(Debug)]
struct SpecSpy {
    inner: Box<dyn AgentDriver>,
    seen: SpecSlot,
}

impl AgentDriver for SpecSpy {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn AgentSession>> {
        // Recorded before the delegate runs, and the lock released here: the future below is
        // `Send`, and a guard held across it would not compile.
        if let Ok(mut slot) = self.seen.lock() {
            *slot = Some(spec.clone());
        }
        self.inner.start(spec, prompt)
    }
}

/// Where [`FailingStarts`] writes down every `(spec, prompt)` it was started with.
type StartLog = Arc<Mutex<Vec<(SessionSpec, String)>>>;

/// The errors [`FailingStarts`] fails its next starts with, front first.
type Failures = Arc<Mutex<VecDeque<DriverError>>>;

/// Where [`SendSpy`] writes down every follow-up its session was sent.
type SendLog = Arc<Mutex<Vec<String>>>;

/// MOD-86 (blueprint A-6): a session that writes down every follow-up text it is sent, then
/// delegates, so a case can assert on what reached the driver.
#[derive(Debug)]
struct SendSpy {
    inner: Box<dyn AgentSession>,
    sends: SendLog,
}

impl AgentSession for SendSpy {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(
        &'a mut self,
    ) -> htui_agent::driver::DriverFuture<'a, Option<DriverEnvelope>> {
        self.inner.next_event()
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> htui_agent::driver::DriverFuture<'a, ()> {
        // The lock released here: the delegate's future is `Send`.
        self.sends
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(text.clone());
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.inner.cancel(grace)
    }
}

/// MOD-37 M5: the fake driver, failing its first starts with `failures` (front first) and
/// writing down every `(spec, prompt)` it was started with.
#[derive(Debug)]
struct FailingStarts {
    inner: Box<dyn AgentDriver>,
    starts: StartLog,
    failures: Failures,
    sends: SendLog,
}

impl AgentDriver for FailingStarts {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn AgentSession>> {
        // Both locks released here, as in `SpecSpy::start`: the future below is `Send`.
        self.starts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((spec.clone(), prompt.clone()));
        let failure = self
            .failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        if let Some(err) = failure {
            return Box::pin(async move { Err(err) });
        }
        let started = self.inner.start(spec, prompt);
        let sends = Arc::clone(&self.sends);
        Box::pin(async move {
            let inner = started.await?;
            Ok(Box::new(SendSpy { inner, sends }) as Box<dyn AgentSession>)
        })
    }
}

/// [`FakeBuilder`]'s twin for [`FailingStarts`]: one queue of failures and one start log
/// shared by every driver the factory builds.
#[derive(Debug)]
struct FailingBuilder {
    adapter: Arc<FakeAdapter>,
    starts: StartLog,
    failures: Failures,
    sends: SendLog,
}

impl htui_agent::registry::TransportBuilder for FailingBuilder {
    fn build(
        &self,
        agent: &Agent,
        on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        Ok(Box::new(FailingStarts {
            inner: self.adapter.build(agent, on_box, caps)?,
            starts: Arc::clone(&self.starts),
            failures: Arc::clone(&self.failures),
            sends: Arc::clone(&self.sends),
        }))
    }
}

/// MOD-37 M5: [`fixture_with_spec_spy`]'s shape over [`FailingStarts`], whose first starts
/// fail with `failures`.
async fn fixture_with_failing_starts(
    script: Script,
    failures: Vec<DriverError>,
) -> (MemStore, Backend, AgentRuntime, AgentId, StartLog) {
    let (store, backend, runtime, agent_id, starts, _sends) =
        fixture_with_logs(script, failures).await;
    (store, backend, runtime, agent_id, starts)
}

/// MOD-86: [`fixture_with_failing_starts`] with no failures, keeping the follow-ups the
/// sessions were sent too.
async fn fixture_with_send_log(
    script: Script,
) -> (MemStore, Backend, AgentRuntime, AgentId, StartLog, SendLog) {
    fixture_with_logs(script, Vec::new()).await
}

/// The body of [`fixture_with_failing_starts`] and [`fixture_with_send_log`].
async fn fixture_with_logs(
    script: Script,
    failures: Vec<DriverError>,
) -> (MemStore, Backend, AgentRuntime, AgentId, StartLog, SendLog) {
    let store = MemStore::from_demo(htui_core::fixtures::demo_data());
    let agent_id = AgentId::new();
    store
        .upsert_agent(&fake_row(agent_id), None)
        .await
        .expect("the fake row lands");

    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(script);
    let starts: StartLog = Arc::new(Mutex::new(Vec::new()));
    let sends: SendLog = Arc::new(Mutex::new(Vec::new()));
    let mut factory = DriverFactory::new();
    factory.register(
        "cli/fake",
        Box::new(FailingBuilder {
            adapter,
            starts: Arc::clone(&starts),
            failures: Arc::new(Mutex::new(failures.into())),
            sends: Arc::clone(&sends),
        }),
    );

    let backend = Backend::memory(store.clone());
    let runtime = AgentRuntime::new(factory).with_grace(Duration::from_millis(0));
    (store, backend, runtime, agent_id, starts, sends)
}

/// The follow-ups [`SendSpy`] saw, in order.
fn sends_of(sends: &SendLog) -> Vec<String> {
    sends.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The starts [`FailingStarts`] saw, in order.
fn starts_of(starts: &StartLog) -> Vec<(SessionSpec, String)> {
    starts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn envelope(seq: Seq, request: StoreRequest) -> RequestEnvelope {
    RequestEnvelope {
        seq,
        origin: Origin::Tab(crate::ui::tabs::TabId("chat")),
        request,
    }
}

fn start(agent_id: AgentId, prompt: &str) -> StoreRequest {
    StoreRequest::ChatStart {
        project_id: ids::PROJECT_HTUI,
        agent_id,
        model: None,
        prompt: prompt.to_owned(),
    }
}

fn scope() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    }
}

/// Drives a `ChatStart` to completion inline and returns every reply it produced.
///
/// A chat does not end by itself: after its turn it waits on the user, exactly as it does in
/// the running binary. So the user's `Esc Esc` is served once the first turn's `Done` frame
/// reaches the stream ([`end_after_turn`]), the sequence `tests/chat_live.rs` drives. Since
/// MOD-87 D1 a chat reads commands while it pulls, so a cancel queued before the future is
/// polled would cut the turn rather than end the chat after it.
async fn run(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    request: StoreRequest,
) -> (StepId, Vec<ReplyEnvelope>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime.serve(backend, &tx, &envelope(7, request)).await
    else {
        panic!("a chat start opens a session")
    };
    let replies = end_after_turn(runtime, backend, (tx, rx), step_id, task).await;
    (step_id, replies)
}

/// Whether `reply` is a turn's `done` as the stream carries it.
fn is_done_frame(reply: &ReplyEnvelope) -> bool {
    matches!(
        &reply.reply,
        StoreReply::Chat(ChatFrame::Event(frame)) if matches!(frame.event, DriverEvent::Done(_))
    )
}

/// Whether the stream (seq 7: [`run`]'s `ChatStart`, [`promote_addr`]) has sent its `Ended`.
fn stream_ended(replies: &[ReplyEnvelope]) -> bool {
    replies.iter().any(|reply| {
        reply.seq == 7 && matches!(reply.reply, StoreReply::Chat(ChatFrame::Ended { .. }))
    })
}

/// Drives `task` **inline** and collects every reply. After the k-th `Done` frame it serves
/// `batches[k]` (each asserted `Served::Deferred`) unless the stream has already ended:
/// `tests/chat_live.rs`'s shape. Since MOD-87 D1 a chat reads commands while it pulls, so a
/// command queued before the first poll would land mid-turn.
///
/// Inline rather than spawned: a case may install a thread-local `tracing` default around it,
/// and `run_chat`'s D60 arm relies on being awaited inline by the harness. A spawned task is
/// passed as `async move { handle.await.expect(..) }`.
async fn converse(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    (tx, mut rx): (
        mpsc::UnboundedSender<ReplyEnvelope>,
        mpsc::UnboundedReceiver<ReplyEnvelope>,
    ),
    task: impl Future<Output = ()>,
    batches: Vec<Vec<RequestEnvelope>>,
) -> Vec<ReplyEnvelope> {
    tokio::time::timeout(Duration::from_secs(30), async move {
        let mut task = std::pin::pin!(task);
        let mut batches = batches.into_iter();
        let mut replies = Vec::new();
        loop {
            tokio::select! {
                biased;
                Some(reply) = rx.recv() => {
                    // Everything the task sent before it yielded, so a stream that already
                    // ended is seen, and a `Done` that arrived in the same batch still counts.
                    let mut fresh = vec![reply];
                    while let Ok(more) = rx.try_recv() {
                        fresh.push(more);
                    }
                    let dones = fresh.iter().filter(|reply| is_done_frame(reply)).count();
                    replies.extend(fresh);
                    for _ in 0..dones {
                        if let Some(batch) = batches.next()
                            && !stream_ended(&replies)
                        {
                            for request in batch {
                                let served = runtime.serve(backend, &tx, &request).await;
                                assert!(matches!(served, Served::Deferred), "{served:?}");
                            }
                        }
                    }
                }
                () = &mut task => break,
            }
        }
        drop(tx);
        while let Some(reply) = rx.recv().await {
            replies.push(reply);
        }
        replies
    })
    .await
    .expect("the chat ends")
}

/// The user's `Esc Esc` once the first turn is done: [`converse`] with one batch, a
/// `ChatCancel` at seq 8. A chat that ends by itself before a `Done` (a refused or failed
/// start) is sent none.
async fn end_after_turn(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    channel: (
        mpsc::UnboundedSender<ReplyEnvelope>,
        mpsc::UnboundedReceiver<ReplyEnvelope>,
    ),
    step_id: StepId,
    task: impl Future<Output = ()>,
) -> Vec<ReplyEnvelope> {
    converse(
        runtime,
        backend,
        channel,
        task,
        vec![vec![envelope(8, StoreRequest::ChatCancel { step_id })]],
    )
    .await
}

/// [`run`] as it was before MOD-87: the cancel is queued **before** the future is polled. It
/// pins a cancel read before the first pull (MOD-55 A-2), which a help's script that only a
/// cancel ends needs.
async fn run_with_cancel_queued(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    request: StoreRequest,
) -> (StepId, Vec<ReplyEnvelope>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let envelope = envelope(7, request);
    let Served::Start { step_id, task } = runtime.serve(backend, &tx, &envelope).await else {
        panic!("a chat start opens a session")
    };
    let cancel_envelope = RequestEnvelope {
        seq: 8,
        origin: envelope.origin.clone(),
        request: StoreRequest::ChatCancel { step_id },
    };
    let cancel = runtime.serve(backend, &tx, &cancel_envelope).await;
    assert!(
        matches!(cancel, Served::Deferred),
        "the session answers its own cancel: {cancel:?}"
    );
    task.await;
    drop(tx);
    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }
    (step_id, replies)
}

// -----------------------------------------------------------------------------------------
// The per-run token cap (`docs/ANA-4.md` §7 `:1143-1150`, §11 criterion 8, plan D69-D71)
// -----------------------------------------------------------------------------------------

/// MOD-11 T6 (D11, OQ-8): a chat opens a lease on the runtime's tool host — a fresh chat is
/// scoped to its own run with no item, a promoted one to its step with the item and the kind
/// its run's snapshot names — and the lease lives exactly as long as the chat task.
mod tool_leases;

/// A registry whose every row resolves nowhere — the probe fixture rule (blueprint H-7).
///
/// This box has `node`, `claude` and the ACP adapter installed, so a test that probed an
/// unmodified seed row would spawn the real adapter inside `cargo test` and wait up to
/// `HANDSHAKE_TIMEOUT` on it. Every probe test outside `htui-agent`'s `probe_live.rs` runs
/// against this registry instead: the `discovery` names one tool that cannot exist, so tier 1
/// reports `missing` and **nothing is spawned**.
pub(crate) async fn unresolvable_registry() -> MemStore {
    let store = MemStore::demo();
    make_unresolvable(&store).await;
    store
}

/// Rewrites every registry row of `store` to [`unresolvable_registry`]'s launch (H-7).
pub(crate) async fn make_unresolvable(store: &MemStore) {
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
        edit_agent(store, &agent).await.expect("the row updates");
    }
}

/// A hand-built archive plan for [`TOOL_KEY`] under `root`, fetched from `url`: what a
/// `ToolInstallConfirm` carries.
pub(crate) fn demo_tool_plan(root: std::path::PathBuf, url: String) -> ToolPlan {
    let tools = root.join(htui_agent::install::tool::TOOLS_DIR);
    ToolPlan {
        key: TOOL_KEY.to_owned(),
        probe: TOOL_KEY.to_owned(),
        action: htui_agent::install::tool::ToolAction::Install,
        installed: None,
        latest: TOOL_VERSION.to_owned(),
        platform: htui_agent::probe::platform_key(),
        route: htui_agent::install::tool::ToolRoute::Archive {
            version: TOOL_VERSION.to_owned(),
            url,
            format: htui_agent::ArchiveFormat::Zip,
            content_length: None,
            sha256: None,
            checksums_url: "http://127.0.0.1:1/checksums.txt".to_owned(),
            cmd: TOOL_KEY.to_owned(),
            install_dir: tools.join(TOOL_KEY).join(TOOL_VERSION),
            bin_dir: tools.join(htui_agent::install::tool::BIN_DIR),
            root,
            existing_versions: Vec::new(),
            available_bytes: None,
            need_bytes: None,
            recorded: None,
        },
        license: None,
        license_url: None,
        consent: None,
        planned_at: Utc::now(),
    }
}

// -----------------------------------------------------------------------------------------
// MOD-21: the login fixtures and cases (T6)
//
// A real child, because the subject is a runtime that spawns one: the fixture is a `sh`
// script that speaks just enough JSON-RPC to answer `initialize`, `authenticate` and
// `logout`, and writes its own pid where a case can read it. Every id, link and "credential"
// below is made up — `R-AGT-5` says this crate knows no agent's name, no method id and no
// vendor host, and a worker case that spelled one would be asserting the seeds.
// -----------------------------------------------------------------------------------------

#[cfg(unix)]
pub(crate) mod auth;

// -----------------------------------------------------------------------------------------
// MOD-7: the box probe (blueprint §6.5, §6.6; H-7, F-T)
//
// Every case runs over a fake `PATH` (`fake_env`) and fixed hardware (`fake_hardware`), and
// every registry row is rewritten to the unresolvable launch first: nothing here spawns a
// real host tool or agent, and nothing reads this box's hardware.
// -----------------------------------------------------------------------------------------

/// A box made of directories under `tmp`: `cwd` is `tmp`, `tmp/bin` is the whole `PATH`, and
/// `home` is `None`, so no `~` pattern reaches the maintainer's home (blueprint F-T).
pub(crate) fn fake_env(tmp: &std::path::Path) -> ProbeEnv {
    std::fs::create_dir_all(tmp.join("bin")).expect("the fixture bin");
    let mut vars = BTreeMap::new();
    vars.insert(
        "PATH".to_owned(),
        tmp.join("bin").to_string_lossy().into_owned(),
    );
    ProbeEnv {
        cwd: tmp.to_path_buf(),
        platform: htui_agent::probe::platform_key(),
        home: None,
        vars,
        versions: true,
        version_timeout: Duration::from_secs(5),
    }
}

/// Writes an executable `sh` script `name` into `tmp/bin`.
///
/// Every script of a case is written before that case's first probe: a `fork` elsewhere while
/// a write handle is open makes `execve` answer `ETXTBSY` (the gate runs `--test-threads=1`).
#[cfg(unix)]
pub(crate) fn script(tmp: &std::path::Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::create_dir_all(tmp.join("bin")).expect("the fixture bin");
    let path = tmp.join("bin").join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write the script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// Fixed facts: an AMD display device, so the seed names the GPU `amd` and derives `gpu`.
pub(crate) fn fake_hardware() -> Arc<dyn HardwareSource> {
    Arc::new(box_probe::hardware::FixedHardware(
        box_probe::hardware::Hardware {
            os_version: "Test OS 1".to_owned(),
            cpu: "Test CPU".to_owned(),
            ram_mb: Some(2048),
            display_vendors: vec!["0x1002".to_owned()],
        },
    ))
}

/// The demo world with this box never probed, and every registry row unresolvable (H-7).
pub(crate) async fn never_probed() -> MemStore {
    let mut data = htui_core::fixtures::demo_data();
    let this_box = data.this_box;
    for row in &mut data.boxes {
        if Some(row.id) == this_box {
            row.last_probed_at = None;
        }
    }
    let store = MemStore::from_demo(data);
    make_unresolvable(&store).await;
    store
}

/// Records `chat`'s pair for [`run_of`]; called by `serve` in test builds only.
pub(crate) fn minted(chat: &ChatRunSpec) {
    MINTED.with(|minted| minted.borrow_mut().insert(chat.step_id, chat.run_id));
}

/// The turn's `done`.
fn ends(stop_reason: StopReason) -> ScriptEvent {
    ScriptEvent::Emit(DriverEvent::Done(DoneEvent { stop_reason }))
}

/// MOD-55: an `EditHelp` on `PROJECT_HTUI` for the fake row.
fn help(agent_id: AgentId, body: &str, request: &str) -> StoreRequest {
    StoreRequest::EditHelp {
        project_id: ids::PROJECT_HTUI,
        agent_id,
        prompt: help_prompt(body, request),
    }
}

/// MOD-55: the agent's one turn: a reply holding a fenced proposal, then `end_turn`.
fn help_script() -> Script {
    Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            text: "Here:\n```\nnew\n```\n".to_owned(),
            message_id: Some("m1".to_owned()),
        })),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ])
}

/// Drives an `EditHelp` to its end with **no** cancel queued: the session ends itself (P4).
/// Bounded, because a help that waited on the user, as a chat does, would never return.
async fn run_help(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    request: StoreRequest,
) -> (StepId, Vec<ReplyEnvelope>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime.serve(backend, &tx, &envelope(7, request)).await
    else {
        panic!("a help turn opens a session")
    };
    tokio::time::timeout(Duration::from_secs(30), task)
        .await
        .expect("a help session ends itself after its turn");
    drop(tx);
    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }
    (step_id, replies)
}

// -----------------------------------------------------------------------------------------
// A promoted graph step (MOD-4 plan D164, D165, blueprint D205, D206)
// -----------------------------------------------------------------------------------------

/// The fixture's `plan` step of `RUN_1`, promoted: the one step with a cached log, so the
/// continuing recorder has a tail to start past.
fn promoted(agent_id: AgentId, path: OpeningPath) -> crate::run_worker::Promoted {
    crate::run_worker::Promoted {
        run: ids::RUN_1,
        step: ids::STEP_PLAN,
        project: ids::PROJECT_HTUI,
        opening: htui_orch::Opening {
            agent_id,
            agent_name: "fake".to_owned(),
            model: None,
            phase: "plan".to_owned(),
            cwd: std::env::temp_dir(),
            extra_dirs: vec![std::env::temp_dir().join("second-tree")],
            path,
        },
    }
}

/// The promotion's address: the Chat tab's `PromoteStep`, at seq 7.
fn promote_addr() -> ReplyAddr {
    ReplyAddr {
        seq: 7,
        origin: Origin::Tab(crate::ui::tabs::TabId("chat")),
    }
}

/// Attaches `promoted`, runs `between` before the session is polled, and ends it with the
/// user's `Esc Esc` after its first turn: [`run`]'s shape for a promotion.
async fn attach_and_end(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    promoted: crate::run_worker::Promoted,
    between: impl AsyncFnOnce(StepId),
) -> Vec<ReplyEnvelope> {
    let (tx, rx) = mpsc::unbounded_channel();
    let Served::Start { step_id, task } = runtime
        .attach_promoted(backend, &tx, promote_addr(), promoted)
        .await
    else {
        panic!("a promotion over a registered row opens a session")
    };
    between(step_id).await;
    end_after_turn(runtime, backend, (tx, rx), step_id, task).await
}

/// Attaches `promoted` and drives its task to the end without a cancel: for a chat that fails
/// to start, which [`attach_and_end`]'s `ChatCancel` would find already gone.
async fn attach_and_await(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    promoted: crate::run_worker::Promoted,
) -> Vec<ReplyEnvelope> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let Served::Start { task, .. } = runtime
        .attach_promoted(backend, &tx, promote_addr(), promoted)
        .await
    else {
        panic!("a promotion over a registered row opens a session")
    };
    task.await;
    drop(tx);
    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }
    replies
}

/// The chat run `serve` minted for `step` on this thread.
fn run_of(step: StepId) -> RunId {
    MINTED
        .with(|minted| minted.borrow().get(&step).copied())
        .expect("serve minted this step's run on this thread")
}

// -----------------------------------------------------------------------------------------
// MOD-179 M1 T5: the tool install requests
//
// One made-up tool, `faketool`, from a test seed injected through `with_tool_seed`: the
// worker never learns which tools the compiled seed lists. The box probe spec is the seed's
// plus a stored overlay that makes `faketool` a presence-only tool, so the re-probe finds the
// unpacked file without executing anything this process just wrote (ETXTBSY), and no script
// is written at all. Real time throughout: the fixture is a real socket.
// -----------------------------------------------------------------------------------------

/// The tool seed key, probe key and command these cases install.
const TOOL_KEY: &str = "faketool";

/// The release version they install.
const TOOL_VERSION: &str = "1.2.3";

/// The next reply, inside `limit`.
async fn next_reply(
    rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>,
    limit: Duration,
) -> ReplyEnvelope {
    tokio::time::timeout(limit, rx.recv())
        .await
        .expect("the worker answers in time")
        .expect("the reply channel is open")
}

/// Hardware that answers only once the test opens the gate: a box probe that provably holds
/// its claim for as long as a case needs, with no script and no sleep.
#[derive(Debug)]
struct GatedHardware {
    gate: Arc<tokio::sync::Notify>,
}

impl HardwareSource for GatedHardware {
    fn read<'a>(&'a self, _env: &'a ProbeEnv) -> box_probe::hardware::HardwareFuture<'a> {
        Box::pin(async move {
            self.gate.notified().await;
            box_probe::hardware::Hardware {
                os_version: "Test OS 1".to_owned(),
                cpu: "Test CPU".to_owned(),
                ram_mb: Some(2048),
                display_vendors: Vec::new(),
            }
        })
    }
}

// -----------------------------------------------------------------------------------------
// MOD-55: an editor's help turn (plan P1-P4, P11; blueprint §3.8)
// -----------------------------------------------------------------------------------------

/// MOD-55: what the cases below ask about: a skill's body and the user's request.
fn help_prompt(body: &str, request: &str) -> HelpPrompt {
    HelpPrompt {
        target: HelpTarget::Skill {
            name: "rust-style".to_owned(),
        },
        body: body.to_owned(),
        request: request.to_owned(),
    }
}

// -----------------------------------------------------------------------------------------
// MOD-55 review H1: a help's cancel with nothing parked
// -----------------------------------------------------------------------------------------

/// Where [`StallSession`] stops and waits for the case.
#[derive(Debug, Clone, Copy)]
enum StallAt {
    /// The pull after the first reply chunk never resolves until the session is cancelled:
    /// an agent mid-reply, with no permission request parked.
    AfterChunk,
    /// `cancel` waits for [`StallProbe::release`]: the turn's `Done` is in, and the help is
    /// ending itself.
    InCancel,
    /// MOD-87 (blueprint A-5): the pull after the first reply chunk waits for
    /// [`StallProbe::release`], once. Each pull that re-enters the stall notifies `reached`
    /// again, so a case can tell a command was served mid-turn and the turn went on.
    AfterChunkUntilReleased,
}

/// What a [`StallSession`] shares with its case.
#[derive(Debug, Default)]
struct StallProbe {
    /// Set once the session's `cancel` ran.
    cancelled: AtomicBool,
    /// Notified when the session reaches its [`StallAt`].
    reached: tokio::sync::Notify,
    /// What an [`StallAt::InCancel`] or [`StallAt::AfterChunkUntilReleased`] session waits
    /// for.
    release: tokio::sync::Notify,
}

/// The fake driver whose sessions stall at `at`.
#[derive(Debug)]
struct StallDriver {
    inner: Box<dyn AgentDriver>,
    probe: Arc<StallProbe>,
    at: StallAt,
    sends: SendLog,
}

impl AgentDriver for StallDriver {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn caps(&self) -> DriverCaps {
        self.inner.caps()
    }

    fn start<'a>(
        &'a self,
        spec: SessionSpec,
        prompt: String,
    ) -> htui_agent::driver::DriverFuture<'a, Box<dyn AgentSession>> {
        Box::pin(async move {
            let inner = self.inner.start(spec, prompt).await?;
            // The spy sits under the stall, so it sees only what reached the driver.
            let inner = Box::new(SendSpy {
                inner,
                sends: Arc::clone(&self.sends),
            });
            Ok(Box::new(StallSession {
                inner,
                probe: Arc::clone(&self.probe),
                at: self.at,
                chunk_seen: false,
                cancelled: false,
                released: false,
            }) as Box<dyn AgentSession>)
        })
    }
}

/// The fake session, stalled at `at`.
#[derive(Debug)]
struct StallSession {
    inner: Box<dyn AgentSession>,
    probe: Arc<StallProbe>,
    at: StallAt,
    chunk_seen: bool,
    cancelled: bool,
    /// Whether an [`StallAt::AfterChunkUntilReleased`] stall was released.
    released: bool,
}

impl AgentSession for StallSession {
    fn session_ref(&self) -> Option<&AgentSessionRef> {
        self.inner.session_ref()
    }

    fn next_event<'a>(
        &'a mut self,
    ) -> htui_agent::driver::DriverFuture<'a, Option<DriverEnvelope>> {
        Box::pin(async move {
            if matches!(self.at, StallAt::AfterChunk) && self.chunk_seen && !self.cancelled {
                self.probe.reached.notify_one();
                // Cancel-safe: dropping a pending future drops nothing.
                std::future::pending::<()>().await;
            }
            if matches!(self.at, StallAt::AfterChunkUntilReleased)
                && self.chunk_seen
                && !self.released
            {
                self.probe.reached.notify_one();
                // Cancel-safe too: a dropped `Notified` is re-registered by the next pull,
                // which notifies `reached` again first.
                self.probe.release.notified().await;
                self.released = true;
            }
            let pulled = self.inner.next_event().await?;
            if pulled
                .as_ref()
                .is_some_and(|envelope| matches!(envelope.event, DriverEvent::AssistantChunk(_)))
            {
                self.chunk_seen = true;
            }
            Ok(pulled)
        })
    }

    fn send_follow_up<'a>(&'a mut self, text: String) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.inner.send_follow_up(text)
    }

    fn answer_permission<'a>(
        &'a mut self,
        request_id: PermissionRequestId,
        answer: PermissionAnswer,
    ) -> htui_agent::driver::DriverFuture<'a, ()> {
        self.inner.answer_permission(request_id, answer)
    }

    fn cancel<'a>(&'a mut self, grace: Duration) -> htui_agent::driver::DriverFuture<'a, ()> {
        Box::pin(async move {
            self.cancelled = true;
            self.probe.cancelled.store(true, Ordering::SeqCst);
            if matches!(self.at, StallAt::InCancel) {
                self.probe.reached.notify_one();
                self.probe.release.notified().await;
            }
            self.inner.cancel(grace).await
        })
    }
}

/// [`StallDriver`]'s builder over one shared fake.
#[derive(Debug)]
struct StallBuilder {
    adapter: Arc<FakeAdapter>,
    probe: Arc<StallProbe>,
    at: StallAt,
    sends: SendLog,
}

impl htui_agent::registry::TransportBuilder for StallBuilder {
    fn build(
        &self,
        agent: &Agent,
        on_box: Option<&AgentBox>,
        caps: DriverCaps,
    ) -> Result<Box<dyn AgentDriver>, DriverError> {
        Ok(Box::new(StallDriver {
            inner: self.adapter.build(agent, on_box, caps)?,
            probe: Arc::clone(&self.probe),
            at: self.at,
            sends: Arc::clone(&self.sends),
        }))
    }
}

/// [`fixture`] over [`StallDriver`].
async fn fixture_with_stall(
    script: Script,
    at: StallAt,
) -> (MemStore, Backend, AgentRuntime, AgentId, Arc<StallProbe>) {
    let (store, backend, runtime, agent_id, probe, _sends) =
        fixture_with_stall_and_sends(script, at).await;
    (store, backend, runtime, agent_id, probe)
}

/// [`fixture_with_stall`], keeping the follow-ups that reached the driver too.
async fn fixture_with_stall_and_sends(
    script: Script,
    at: StallAt,
) -> (
    MemStore,
    Backend,
    AgentRuntime,
    AgentId,
    Arc<StallProbe>,
    SendLog,
) {
    let store = MemStore::from_demo(htui_core::fixtures::demo_data());
    let agent_id = AgentId::new();
    store
        .upsert_agent(&fake_row(agent_id), None)
        .await
        .expect("the fake row lands");
    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(script);
    let probe = Arc::new(StallProbe::default());
    let sends: SendLog = Arc::new(Mutex::new(Vec::new()));
    let mut factory = DriverFactory::new();
    factory.register(
        "cli/fake",
        Box::new(StallBuilder {
            adapter,
            probe: Arc::clone(&probe),
            at,
            sends: Arc::clone(&sends),
        }),
    );
    let backend = Backend::memory(store.clone());
    let runtime = AgentRuntime::new(factory).with_grace(Duration::from_millis(0));
    (store, backend, runtime, agent_id, probe, sends)
}

/// Spawns `served`'s task, waits for its session to reach the stall, serves `then(step_id)` in
/// order (each `Deferred`), releases the stall, and drives the task to its end.
async fn at_stall(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    (tx, mut rx): (
        mpsc::UnboundedSender<ReplyEnvelope>,
        mpsc::UnboundedReceiver<ReplyEnvelope>,
    ),
    served: Served,
    probe: &StallProbe,
    then: impl FnOnce(StepId) -> Vec<RequestEnvelope>,
) -> (StepId, Vec<ReplyEnvelope>) {
    let Served::Start { step_id, task } = served else {
        panic!("a session opens: {served:?}")
    };
    let task = tokio::spawn(task);
    tokio::time::timeout(Duration::from_secs(30), probe.reached.notified())
        .await
        .expect("the session reaches its stall");
    for request in then(step_id) {
        let served = runtime.serve(backend, &tx, &request).await;
        assert!(matches!(served, Served::Deferred), "{served:?}");
    }
    probe.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the session ends once cancelled, without its agent finishing the turn")
        .expect("the session task does not panic");
    drop(tx);
    let mut replies = Vec::new();
    while let Some(reply) = rx.recv().await {
        replies.push(reply);
    }
    (step_id, replies)
}

/// Serves `request` (a help or a chat) at seq 7, waits for its session to reach the stall,
/// serves a `ChatCancel` at seq 8, releases the stall, and drives the session to its end.
async fn cancel_at_stall(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    request: StoreRequest,
    probe: &StallProbe,
) -> (StepId, Vec<ReplyEnvelope>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let served = runtime.serve(backend, &tx, &envelope(7, request)).await;
    at_stall(runtime, backend, (tx, rx), served, probe, |step_id| {
        vec![envelope(8, StoreRequest::ChatCancel { step_id })]
    })
    .await
}

/// The replies at `seq`.
fn at_seq(replies: &[ReplyEnvelope], seq: Seq) -> Vec<&StoreReply> {
    replies
        .iter()
        .filter(|reply| reply.seq == seq)
        .map(|reply| &reply.reply)
        .collect()
}

/// An `acp` registry row the fake transport answers for, whose `launch` names a command that
/// does not exist.
///
/// The re-probe cases need a row that is **`acp`** (so tier 2 is in scope) and whose launch
/// resolves without ever reaching a real binary: `command: "unused"` has no `${placeholder}`,
/// so tier 1 is trivially complete, and `launch::spawn`'s lookup then fails — `failed`, with
/// no process anywhere near this test (blueprint H-7).
fn acp_fake_row(id: AgentId) -> Agent {
    Agent {
        // A name of its own: `agent.name` is unique, and one test registers this row beside
        // `fake_row`'s.
        name: "scripted-acp".to_owned(),
        transport: Transport::Acp,
        ..fake_row(id)
    }
}

/// A factory whose `acp` transport is the scripted fake.
fn acp_factory(script: Script) -> DriverFactory {
    let adapter = Arc::new(FakeAdapter::new());
    adapter.load(script);
    let mut factory = DriverFactory::new();
    factory.register(
        "acp",
        Box::new(FakeBuilder(Arc::clone(&adapter), SpecSlot::default())),
    );
    factory
}

/// An `agent_box` row for `agent_id` last probed at `probed_at`.
fn probed_row(agent_id: AgentId, probed_at: Option<DateTime<Utc>>) -> AgentBox {
    AgentBox {
        agent_id,
        box_id: ids::BOX,
        enabled: true,
        version: Some("0.48.0".to_owned()),
        path: None,
        probed_at,
        quota: None,
        quota_at: None,
        updated_at: probed_at.unwrap_or_else(Utc::now),
        probe: Some(json!({ "status": "ready", "source": "probe" })),
    }
}

/// This box's `agent_box` row for `agent_id`, read back through the store.
async fn stored_box(store: &MemStore, agent_id: AgentId) -> AgentBox {
    store
        .agents()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|summary| summary.agent.id == agent_id)
        .expect("the registry row is still there")
        .on_box
        .expect("this box has a row for that agent")
}

/// `probe.status`, the one key every re-probe case reads.
fn probe_status(row: &AgentBox) -> Option<&str> {
    row.probe
        .as_ref()
        .and_then(|probe| probe.get("status"))
        .and_then(Value::as_str)
}

/// The runtime every registration case drives: opted in, over the fake env and hardware.
fn box_runtime(tmp: &std::path::Path) -> AgentRuntime {
    AgentRuntime::new(DriverFactory::production())
        .with_registration_probe()
        .with_probe_env(fake_env(tmp), fake_hardware())
}

/// This box's record, as `boxes()` answers it.
async fn this_box_record(store: &MemStore) -> htui_core::model::BoxRecord {
    store
        .boxes()
        .await
        .expect("the memory store never fails")
        .into_iter()
        .find(|record| record.row.id == ids::BOX)
        .expect("this box is listed")
}

/// One `Online` swap as the store loop makes it: `on_online`, then the box task to its end.
async fn swap(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
) {
    runtime.on_online(backend, tx);
    runtime.finish_background(Duration::from_secs(10)).await;
}

/// Every reply sent so far.
fn sent(rx: &mut mpsc::UnboundedReceiver<ReplyEnvelope>) -> Vec<ReplyEnvelope> {
    let mut replies = Vec::new();
    while let Ok(reply) = rx.try_recv() {
        replies.push(reply);
    }
    replies
}

/// The one `BoxProbed` among `replies`, at `UNSOLICITED` and `Origin::App`.
fn the_report(replies: &[ReplyEnvelope]) -> BoxProbeReport {
    assert_eq!(replies.len(), 1, "exactly one reply: {replies:?}");
    assert_eq!(replies[0].seq, UNSOLICITED);
    assert_eq!(replies[0].origin, Origin::App);
    let StoreReply::BoxProbed(report) = &replies[0].reply else {
        panic!("the box task answers BoxProbed: {:?}", replies[0].reply)
    };
    report.clone()
}

fn cancel_at(seq: Seq, step_id: StepId) -> RequestEnvelope {
    envelope(seq, StoreRequest::ChatCancel { step_id })
}

fn send_at(seq: Seq, step_id: StepId, text: &str) -> RequestEnvelope {
    envelope(
        seq,
        StoreRequest::ChatSend {
            step_id,
            text: text.to_owned(),
        },
    )
}

/// The text of a `follow_up` frame, if `reply` is one.
fn follow_up_text(reply: &StoreReply) -> Option<&str> {
    match reply {
        StoreReply::Chat(ChatFrame::Event(envelope)) => match &envelope.event {
            DriverEvent::Other(other) if other.update == "follow_up" => other.body["text"].as_str(),
            _ => None,
        },
        _ => None,
    }
}

async fn kinds_of(store: &MemStore, step: StepId) -> Vec<EventKind> {
    store
        .step_events(step)
        .await
        .expect("the log reads")
        .unwrap_or_default()
        .iter()
        .map(|row| row.kind)
        .collect()
}

async fn run_status(store: &MemStore, step_id: StepId) -> RunStatus {
    store
        .run(run_of(step_id))
        .await
        .expect("the read answers")
        .expect("the chat's run")
        .status
}

/// A runtime that installs from `fixture` into `root`, and knows no transport at all.
///
/// `DriverFactory::new()`: an install never builds a driver, and a runtime that could would
/// let a case pass for the wrong reason.
fn installing_runtime(fixture: &Fixture, root: &std::path::Path) -> AgentRuntime {
    AgentRuntime::new(DriverFactory::new())
        .with_installer(InstallConfig::new(fixture.base(), Some(root.to_path_buf())))
}

/// MOD-37 M5: `run_step.opening` of the fixture's step, read through the item's run summary,
/// the read the Runs pane makes.
async fn opening_of(store: &MemStore, step: StepId) -> Option<StepOpening> {
    let item = store
        .run(ids::RUN_1)
        .await
        .expect("the read answers")
        .expect("the fixture's run")
        .item_id
        .expect("the fixture's run is an item's");
    store
        .runs(item)
        .await
        .expect("the read answers")
        .into_iter()
        .find(|run| run.id == ids::RUN_1)
        .expect("the fixture's run is the item's")
        .steps
        .into_iter()
        .find(|summary| summary.id == step)
        .expect("the fixture's step is the run's")
        .opening
}

/// Whether `reply` is the tab's copy of the `resume_failed` notice.
fn is_resume_failed_frame(reply: &ReplyEnvelope) -> bool {
    matches!(
        &reply.reply,
        StoreReply::Chat(ChatFrame::Event(envelope))
            if matches!(&envelope.event, DriverEvent::Other(other)
                if other.update == htui_agent::event::RESUME_FAILED)
    )
}

/// `pairs` as the request's map.
fn tool_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(tool, path)| ((*tool).to_owned(), (*path).to_owned()))
        .collect()
}

/// `SetToolPaths { agent_id, pairs }` at `seq`.
async fn set_paths(
    runtime: &mut AgentRuntime,
    backend: &Backend,
    tx: &mpsc::UnboundedSender<ReplyEnvelope>,
    seq: Seq,
    agent_id: AgentId,
    pairs: &[(&str, &str)],
) -> Served {
    runtime
        .serve(
            backend,
            tx,
            &envelope(
                seq,
                StoreRequest::SetToolPaths {
                    agent_id,
                    paths: tool_map(pairs),
                },
            ),
        )
        .await
}

/// The message of the `Failed { "set_tool_paths" }` a refusal answers on the arm.
fn refused(served: Served) -> String {
    match served {
        Served::Reply(StoreReply::Failed { request, message }) => {
            assert_eq!(request, SET_TOOL_PATHS);
            message
        }
        other => panic!("a refused SetToolPaths answers Failed on the arm: {other:?}"),
    }
}

/// The events a reply stream carried, as `DriverEvent`s.
fn stream_events(replies: &[ReplyEnvelope]) -> Vec<DriverEvent> {
    replies
        .iter()
        .filter_map(|reply| match &reply.reply {
            StoreReply::Chat(ChatFrame::Event(envelope)) => Some(envelope.event.clone()),
            _ => None,
        })
        .collect()
}

thread_local! {
    /// MOD-24 review L1: the run of every chat `serve` minted on this thread, by its step.
    /// No store read goes from a step to its run, and a case only learns the step
    /// (`Served::Start { step_id }`).
    static MINTED: std::cell::RefCell<HashMap<StepId, RunId>> =
        std::cell::RefCell::default();
}

// -----------------------------------------------------------------------------------------
// MOD-10 M3 T6a: a chat's secrets (D12, D13, D15, blueprint A-12)
// -----------------------------------------------------------------------------------------

/// MOD-10 M3 (blueprint §D.6): a chat on a provider project resolves its secrets in its own
/// task, starts with exactly that map as its env and records through a scrubber built from
/// the same map; a refusal answers `secrets_refused: …`, writes no run and starts no session.
/// Every case uses `FakeSecretSource`, never the keyring (H-9).
mod chat_secrets;

/// MOD-44 M3 P39: the target probe's slot, its refusal and its status line.
mod target_probe;

// -----------------------------------------------------------------------------------------
// MOD-131 M4 T5: a target install's refusals, its claim and its cancel (plan P58)
// -----------------------------------------------------------------------------------------

mod target_install;

// -----------------------------------------------------------------------------------------
// MOD-128 M2 T3: the bundle readiness read and its cache (plan D5)
// -----------------------------------------------------------------------------------------

/// [`StoreRequest::BundleReadiness`] through the runtime over fake tools, each case counting
/// how many times the catalogue's one daemon command ran.
///
/// The box is a throwaway `bin` as the whole `PATH` (an injected [`ProbeEnv`]), holding a fake
/// of the bundled gortex that logs every argv, answers the two the spec and the catalogue
/// declare, and writes a `STARTED` sentinel on any other (plan D4). No real tool is run and
/// none is started. The runtime has **no installer**: a readiness read needs none.
#[cfg(unix)]
mod bundle_readiness;

mod box_probes;
mod chat_commands;
mod chat_scrub;
mod component_catalogue;
mod help_turn;
mod install;
mod panics;
mod promoted_steps;
mod reprobe;
mod rewrite_turn;
mod run_cap;
mod tool_paths;
mod tool_versions;
