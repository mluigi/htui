//! `install::target` (plan MOD-131 M4 T2): the wire of `htui target-install`, the verb's body
//! ([`serve_here`]) and the driver that runs it through a target channel ([`facts_through`],
//! [`install_through`]).
//!
//! Everything runs offline and on this box: the verb's body in-process over an injected
//! [`ProbeEnv`] whose home is a tempdir "remote", and the driver over a [`StandInChannel`] whose
//! home is another, with a stand-in helper script that records what it is sent and prints a canned
//! report. The archive comes from a loopback responder that records every request line.

#![expect(
    clippy::disallowed_methods,
    reason = "test fakes run under no TUI panic hook"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use htui_agent::acp::{AcpIo, Handshake, handshake};
use htui_agent::driver::DriverFuture;
use htui_agent::install::layout::{Layout, nonce};
use htui_agent::install::target::{
    FailureKind, RemoteInstallOutcome, SiteRef, TARGET_INSTALL_PROTOCOL, TargetInstallAnswer,
    TargetInstallDone, TargetInstallFailure, TargetInstallInput, TargetInstallJob,
    TargetInstallPlan, TargetInstallReport, TargetInstallRequest, UPLOAD_ARCHIVE_SCRIPT,
    facts_through, install_through, serve_here, target_install_busy, target_install_kind_refused,
    target_install_output_unreadable, target_install_protocol_unknown,
    target_install_root_not_kept, upload_corrupt,
};
use htui_agent::install::{
    ArchiveFormat, InstallConfig, InstallError, InstallPhase, InstallPlan, InstallRecord,
    Installer, Manifest, PlanError, RootFacts,
};
use htui_agent::launch::{AcpSettings, ResolvedLaunch};
use htui_agent::probe::{
    INSTALL_ROOT_VAR, ProbeEnv, ProbeStatus, Tier2, install_root, platform_key,
};
use htui_agent::target_channel::{
    Canned, ChannelError, ChannelFuture, ExecOutput, ExecSpec, StandInChannel, TargetChannel,
};
use htui_core::model::{Agent, AgentId, Billing, BoxId, TargetId, TargetKind, Transport};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// The registry entry every case installs.
const ID: &str = "demo-acp";
/// Its version.
const VERSION: &str = "1.1.1";
/// The command inside the archive.
const CMD: &str = "./bin/demo-server";
/// How the sentences name the target in these cases.
const PLACE: &str = "demo@remote";

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// The fixture archive: the `cmd`, unexecutable in the archive, and a sibling file.
fn zip_bytes() -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body, mode) in [
        ("bin/demo-server", &b"#!/bin/sh\nexit 0\n"[..], 0o644),
        ("share/notice.txt", &b"the rest of the tree\n"[..], 0o644),
    ] {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(mode);
        writer.start_file(name, options).expect("the entry starts");
        std::io::Write::write_all(&mut writer, body).expect("the entry is written");
    }
    writer.finish().expect("the archive closes").into_inner()
}

/// Lowercase hex sha256, the manifest's spelling.
fn hex_digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A loopback responder serving `body` at `/archive.zip`, its body split in two halves
/// `chunk_delay` apart when that is non-zero; answers the URL and every request line it saw.
async fn serve(body: Vec<u8>, chunk_delay: Duration) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("an ephemeral loopback port");
    let addr = listener.local_addr().expect("the bound address");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let body = body.clone();
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0_u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte).await {
                        Ok(1) => head.push(byte[0]),
                        _ => return,
                    }
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let line = head.lines().next().unwrap_or_default().to_owned();
                log.lock().expect("the recorder").push(line.clone());
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                    body.len()
                );
                if line.starts_with("HEAD") {
                    let _ = stream.write_all(answer.as_bytes()).await;
                    return;
                }
                if chunk_delay.is_zero() {
                    let _ = stream.write_all(answer.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                } else {
                    let (first, second) = body.split_at(body.len() / 2);
                    let _ = stream.write_all(answer.as_bytes()).await;
                    let _ = stream.write_all(first).await;
                    let _ = stream.flush().await;
                    tokio::time::sleep(chunk_delay).await;
                    let _ = stream.write_all(second).await;
                }
                let _ = stream.flush().await;
            });
        }
    });
    (format!("http://{addr}/archive.zip"), seen)
}

/// A row whose `demo_server` glob, for this build's platform, resolves the installed tree.
fn demo_row() -> Agent {
    let now = Utc::now();
    let glob = json!({
        "kind": "glob",
        "patterns": [],
        "platform": {
            platform_key(): { "patterns": [format!("%HTUI_AGENTS_ROOT%/{ID}/*/bin/demo-server")] },
        },
    });
    Agent {
        id: AgentId::new(),
        name: "demo".to_owned(),
        transport: Transport::Acp,
        launch: json!({
            "command": "${demo_server}",
            "args": [],
            "env": {},
            "discovery": {
                "tools": { "demo_server": glob },
                "handshake": true,
                "install": { "source": "acp_registry", "id": ID, "tool": "demo_server" },
            },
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

/// The machine a verb runs on: its home is `home`, its install root
/// `<home>/.local/share/htui/agents` (the token set as `ProbeEnv::host` would find it).
fn env_at(home: &Path) -> ProbeEnv {
    let root = agents_root(home);
    ProbeEnv {
        cwd: home.to_path_buf(),
        platform: platform_key(),
        home: Some(home.to_path_buf()),
        vars: BTreeMap::from([(
            INSTALL_ROOT_VAR.to_owned(),
            root.to_string_lossy().into_owned(),
        )]),
        versions: false,
        version_timeout: Duration::from_secs(1),
    }
}

/// `<home>/.local/share/htui/agents`.
fn agents_root(home: &Path) -> PathBuf {
    home.join(".local/share/htui/agents")
}

/// The plan a pre-flight would have made for `body` at `url`, under `root`.
fn plan_for(agent: &Agent, root: &Path, url: &str, body: &[u8]) -> InstallPlan {
    InstallPlan {
        agent_id: agent.id,
        agent_name: agent.name.clone(),
        tool: "demo_server".to_owned(),
        registry_id: ID.to_owned(),
        registry_name: "Demo".to_owned(),
        version: VERSION.to_owned(),
        platform: platform_key(),
        archive_url: url.to_owned(),
        format: ArchiveFormat::Zip,
        content_length: Some(body.len() as u64),
        sha256: Some(hex_digest(body)),
        cmd: CMD.to_owned(),
        args: Vec::new(),
        env: BTreeMap::new(),
        license: Some("Apache-2.0".to_owned()),
        license_url: Some("https://example.invalid/terms".to_owned()),
        root: root.to_path_buf(),
        install_dir: root.join(ID).join(VERSION),
        existing_versions: Vec::new(),
        available_bytes: Some(1 << 40),
        need_bytes: Some(body.len() as u64 * 4),
        args_differ: false,
        consent: None,
        recorded: None,
        registry_cached_age_secs: None,
        planned_at: Utc::now(),
    }
}

/// An installer that never reaches a network: the uploaded route downloads nothing.
fn offline_config() -> InstallConfig {
    InstallConfig::new("http://127.0.0.1:9", None)
}

/// Line 1 of the recorded handshake transcript: an `initialize` result a real adapter sent.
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

/// This file's tier-2 stand-in (A3): the real `acp::handshake` over a duplex whose far end
/// answers `initialize` with `result`, so no adapter is spawned.
struct DuplexTier2(Value);

impl Tier2 for DuplexTier2 {
    fn handshake<'a>(
        &'a self,
        _launch: &'a ResolvedLaunch,
        settings: &'a AcpSettings,
        _env: &'a ProbeEnv,
    ) -> DriverFuture<'a, Handshake> {
        Box::pin(async move {
            let (client_end, agent_end) = tokio::io::duplex(64 * 1024);
            let (reader, writer) = tokio::io::split(client_end);
            let result = self.0.clone();
            tokio::spawn(async move {
                let (reader, mut writer) = tokio::io::split(agent_end);
                let mut lines = tokio::io::BufReader::new(reader).lines();
                let Ok(Some(line)) = lines.next_line().await else {
                    return;
                };
                let request: Value = serde_json::from_str(&line).expect("JSON-RPC");
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": request.get("id").cloned().unwrap_or(Value::Null),
                    "result": result,
                });
                let mut text = serde_json::to_string(&response).expect("the response");
                text.push('\n');
                if writer.write_all(text.as_bytes()).await.is_err() {
                    return;
                }
                let _ = writer.flush().await;
                while let Ok(Some(_)) = lines.next_line().await {}
            });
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

/// [`DuplexTier2`] whose handshake waits for a permit of `gate`.
struct GatedTier2 {
    inner: DuplexTier2,
    gate: tokio::sync::Semaphore,
}

impl Tier2 for GatedTier2 {
    fn handshake<'a>(
        &'a self,
        launch: &'a ResolvedLaunch,
        settings: &'a AcpSettings,
        env: &'a ProbeEnv,
    ) -> DriverFuture<'a, Handshake> {
        Box::pin(async move {
            let _permit = self.gate.acquire().await.expect("the gate is never closed");
            self.inner.handshake(launch, settings, env).await
        })
    }
}

// ---------------------------------------------------------------------------------------------
// serve_here: the verb's body
// ---------------------------------------------------------------------------------------------

/// One `Install` request for `plan`, the archive having been uploaded under `nonce`, its roots
/// compared as they are (an ssh site).
fn install_input(
    plan: InstallPlan,
    agent: &Agent,
    home: &Path,
    nonce: &str,
    sha256: &str,
) -> TargetInstallInput {
    TargetInstallInput {
        protocol: TARGET_INSTALL_PROTOCOL,
        request: TargetInstallRequest::Install {
            plan,
            agent: agent.clone(),
            box_id: BoxId::new(),
            existing: None,
            home: home.to_path_buf(),
            relative_root: false,
            nonce: nonce.to_owned(),
            sha256: sha256.to_owned(),
            now: Utc::now(),
        },
    }
}

/// `input` with its roots compared relative to the homes (an install container's site, A11).
fn relative(mut input: TargetInstallInput) -> TargetInstallInput {
    if let TargetInstallRequest::Install { relative_root, .. } = &mut input.request {
        *relative_root = true;
    }
    input
}

/// Puts `bytes` where the upload script would have, under `root`.
fn land(root: &Path, nonce: &str, bytes: &[u8]) -> PathBuf {
    let at = Layout::new(root.to_path_buf()).staging_archive(ID, VERSION, nonce);
    std::fs::create_dir_all(at.parent().expect("a parent")).expect("the staging directory");
    std::fs::write(&at, bytes).expect("the uploaded archive");
    at
}

#[tokio::test]
async fn facts_on_an_empty_root_name_the_root_and_nothing_on_it() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("remote");
    let env = env_at(&home);
    let input = TargetInstallInput {
        protocol: TARGET_INSTALL_PROTOCOL,
        request: TargetInstallRequest::Facts { id: ID.to_owned() },
    };

    let report = serve_here(&input, &env, &DuplexTier2(Value::Null), offline_config())
        .await
        .expect("a facts request of this protocol is served");

    assert_eq!(report.protocol, TARGET_INSTALL_PROTOCOL);
    let TargetInstallAnswer::Facts(facts) = report.answer else {
        panic!("a facts request answers facts: {:?}", report.answer);
    };
    assert_eq!(facts.root, agents_root(&home));
    assert_eq!(facts.home, home);
    assert_eq!(facts.platform, platform_key());
    assert!(facts.existing_versions.is_empty());
    assert_eq!(facts.manifest, Manifest::default());
}

#[tokio::test]
async fn an_uploaded_zip_is_installed_with_the_probes_verdict() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("remote");
    let env = env_at(&home);
    let root = install_root(&env).expect("the token names the root");
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let upload = nonce();
    land(&root, &upload, &body);
    let plan = plan_for(&agent, &root, "http://127.0.0.1:9/archive.zip", &body);
    let input = install_input(plan, &agent, &home, &upload, &digest);

    let report = serve_here(
        &input,
        &env,
        &DuplexTier2(fixture_initialize_result()),
        offline_config(),
    )
    .await
    .expect("an install request is served");

    let TargetInstallAnswer::Installed(RemoteInstallOutcome::Installed {
        status,
        dir,
        record,
        version,
        ..
    }) = report.answer
    else {
        panic!(
            "a tree the stand-in handshakes is installed: {:?}",
            report.answer
        );
    };
    assert_eq!(status, ProbeStatus::Ready, "the probe's own verdict");
    assert_eq!(version, VERSION);
    assert_eq!(dir, root.join(ID).join(VERSION));
    assert_eq!(record.sha256, digest);
    assert!(
        dir.join("bin/demo-server").is_file(),
        "the tree is promoted"
    );
}

/// A11: a plan made in one container (another home) installs under this one's home, the root
/// compared relative to each, when the request says the site is a container (A12).
#[tokio::test]
async fn a_plan_made_under_another_home_installs_under_this_one() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let planning_home = tmp.path().join("planning");
    let home = tmp.path().join("remote");
    let env = env_at(&home);
    let root = install_root(&env).expect("the token names the root");
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let upload = nonce();
    land(&root, &upload, &body);
    let plan = plan_for(
        &agent,
        &agents_root(&planning_home),
        "http://127.0.0.1:9/archive.zip",
        &body,
    );
    let input = relative(install_input(
        plan,
        &agent,
        &planning_home,
        &upload,
        &digest,
    ));

    let report = serve_here(
        &input,
        &env,
        &DuplexTier2(fixture_initialize_result()),
        offline_config(),
    )
    .await
    .expect("an install request is served");

    let TargetInstallAnswer::Installed(RemoteInstallOutcome::Installed { dir, .. }) = report.answer
    else {
        panic!("installed under this home: {:?}", report.answer);
    };
    assert_eq!(dir, root.join(ID).join(VERSION));
    assert!(
        !planning_home.exists(),
        "nothing is written under the planning home"
    );
}

/// A12: over ssh the roots are compared as they are, so a login whose `$HOME` moved between the
/// plan and the confirm is `PlanChanged`, though each root sits at the same place in its home.
#[tokio::test]
async fn over_ssh_a_plan_made_under_another_home_is_plan_changed() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let planning_home = tmp.path().join("planning");
    let home = tmp.path().join("remote");
    let env = env_at(&home);
    let root = install_root(&env).expect("the token names the root");
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let upload = nonce();
    land(&root, &upload, &body);
    let plan = plan_for(
        &agent,
        &agents_root(&planning_home),
        "http://127.0.0.1:9/archive.zip",
        &body,
    );
    let input = install_input(plan, &agent, &planning_home, &upload, &digest);

    let report = serve_here(&input, &env, &DuplexTier2(Value::Null), offline_config())
        .await
        .expect("a refused install is still an answer");

    let TargetInstallAnswer::Failed { kind, message } = report.answer else {
        panic!("a moved home is refused over ssh: {:?}", report.answer);
    };
    assert_eq!(kind, FailureKind::PlanChanged);
    assert!(
        message.starts_with("the plan no longer matches this box"),
        "{message}"
    );
    assert!(!root.join(ID).exists(), "nothing was promoted");
}

#[tokio::test]
async fn a_plan_whose_root_differs_from_this_machines_is_plan_changed() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("remote");
    let env = env_at(&home);
    let root = install_root(&env).expect("the token names the root");
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let upload = nonce();
    land(&root, &upload, &body);
    let elsewhere = home.join("elsewhere/agents");
    let plan = plan_for(&agent, &elsewhere, "http://127.0.0.1:9/archive.zip", &body);
    let input = install_input(plan, &agent, &home, &upload, &digest);

    let report = serve_here(&input, &env, &DuplexTier2(Value::Null), offline_config())
        .await
        .expect("a refused install is still an answer");

    let TargetInstallAnswer::Failed { kind, message } = report.answer else {
        panic!("a moved root is refused: {:?}", report.answer);
    };
    assert_eq!(kind, FailureKind::PlanChanged);
    assert!(
        message.starts_with("the plan no longer matches this box"),
        "{message}"
    );
    assert!(!root.join(ID).exists(), "nothing was promoted");
    assert!(
        !elsewhere.exists(),
        "nothing was written where the plan pointed"
    );
}

/// A root outside the login's home (`HTUI_AGENTS_ROOT=/opt/agents` over ssh) has no form
/// relative to the home: the roots are then compared as they are, MOD-20 H-16's absolute check.
#[tokio::test]
async fn a_root_outside_the_home_is_compared_as_it_is() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("remote");
    let root = tmp.path().join("opt/agents");
    let mut env = env_at(&home);
    env.vars.insert(
        INSTALL_ROOT_VAR.to_owned(),
        root.to_string_lossy().into_owned(),
    );
    assert_eq!(install_root(&env).as_deref(), Some(root.as_path()));
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let upload = nonce();
    land(&root, &upload, &body);
    let plan = plan_for(&agent, &root, "http://127.0.0.1:9/archive.zip", &body);
    let input = install_input(plan, &agent, &home, &upload, &digest);

    let report = serve_here(
        &input,
        &env,
        &DuplexTier2(fixture_initialize_result()),
        offline_config(),
    )
    .await
    .expect("an install request is served");

    let TargetInstallAnswer::Installed(RemoteInstallOutcome::Installed { dir, .. }) = report.answer
    else {
        panic!(
            "the same root outside the home installs: {:?}",
            report.answer
        );
    };
    assert_eq!(dir, root.join(ID).join(VERSION));
}

/// Outside the home, another absolute root is still `PlanChanged`.
#[tokio::test]
async fn another_root_outside_the_home_is_plan_changed() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("remote");
    let root = tmp.path().join("opt/agents");
    let mut env = env_at(&home);
    env.vars.insert(
        INSTALL_ROOT_VAR.to_owned(),
        root.to_string_lossy().into_owned(),
    );
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let upload = nonce();
    land(&root, &upload, &body);
    let elsewhere = tmp.path().join("srv/agents");
    let plan = plan_for(&agent, &elsewhere, "http://127.0.0.1:9/archive.zip", &body);
    let input = install_input(plan, &agent, &home, &upload, &digest);

    let report = serve_here(&input, &env, &DuplexTier2(Value::Null), offline_config())
        .await
        .expect("a refused install is still an answer");

    let TargetInstallAnswer::Failed { kind, message } = report.answer else {
        panic!("a moved root is refused: {:?}", report.answer);
    };
    assert_eq!(kind, FailureKind::PlanChanged);
    assert!(
        message.starts_with("the plan no longer matches this box"),
        "{message}"
    );
    assert!(!root.join(ID).exists(), "nothing was promoted");
    assert!(
        !elsewhere.exists(),
        "nothing was written where the plan pointed"
    );
}

#[tokio::test]
async fn a_corrupt_upload_is_upload_corrupt_and_leaves_no_tree() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("remote");
    let env = env_at(&home);
    let root = install_root(&env).expect("the token names the root");
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let upload = nonce();
    let at = land(&root, &upload, &body[..body.len() / 2]);
    let plan = plan_for(&agent, &root, "http://127.0.0.1:9/archive.zip", &body);
    let input = install_input(plan, &agent, &home, &upload, &digest);

    let report = serve_here(&input, &env, &DuplexTier2(Value::Null), offline_config())
        .await
        .expect("a refused install is still an answer");

    let TargetInstallAnswer::Failed { kind, message } = report.answer else {
        panic!("a corrupt upload is refused: {:?}", report.answer);
    };
    assert_eq!(kind, FailureKind::UploadCorrupt, "{message}");
    let short = hex_digest(&body[..body.len() / 2]);
    assert_eq!(
        message,
        InstallError::UploadCorrupt {
            path: at.clone(),
            sent: digest,
            computed: short,
        }
        .to_string(),
        "both hashes and the path"
    );
    assert!(!at.exists(), "the corrupt upload is removed");
    assert!(
        !root.join(ID).join(VERSION).exists(),
        "nothing was promoted"
    );
}

/// R7: an install holds `<root>/<id>/.install.lock` for its whole run, so a second install of the
/// same id on the same root is refused while the first runs. The first install's probe waits
/// until the second has answered, so the two overlap whatever the scheduling.
#[tokio::test]
async fn two_concurrent_installs_of_one_id_one_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("remote");
    let env = env_at(&home);
    let root = install_root(&env).expect("the token names the root");
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let (one, two) = (nonce(), format!("{}-1", std::process::id()));
    land(&root, &one, &body);
    land(&root, &two, &body);
    let plan = plan_for(&agent, &root, "http://127.0.0.1:9/archive.zip", &body);
    let first = install_input(plan.clone(), &agent, &home, &one, &digest);
    let second = install_input(plan, &agent, &home, &two, &digest);
    let tier2 = GatedTier2 {
        inner: DuplexTier2(fixture_initialize_result()),
        gate: tokio::sync::Semaphore::new(0),
    };
    let answered = |report: Result<TargetInstallReport, String>| {
        tier2.gate.add_permits(16);
        report.expect("served").answer
    };

    let (a, b) = tokio::join!(
        async { answered(serve_here(&first, &env, &tier2, offline_config()).await) },
        async { answered(serve_here(&second, &env, &tier2, offline_config()).await) },
    );

    let (installed, refused) = match (&a, &b) {
        (TargetInstallAnswer::Installed(_), TargetInstallAnswer::Failed { .. }) => (&a, &b),
        (TargetInstallAnswer::Failed { .. }, TargetInstallAnswer::Installed(_)) => (&b, &a),
        _ => panic!("one installs and one is refused: {a:?} / {b:?}"),
    };
    assert!(
        matches!(
            installed,
            TargetInstallAnswer::Installed(RemoteInstallOutcome::Installed { .. })
        ),
        "{installed:?}"
    );
    let TargetInstallAnswer::Failed { kind, message } = refused else {
        unreachable!("matched above");
    };
    assert_eq!(*kind, FailureKind::Busy);
    assert!(
        message.contains(&format!("another install of {ID} is running")),
        "{message}"
    );
    assert!(
        root.join(ID)
            .join(VERSION)
            .join("bin/demo-server")
            .is_file(),
        "the holder's tree is promoted"
    );

    // The lock is released on every path: a third install runs.
    let three = format!("{}-2", std::process::id());
    land(&root, &three, &body);
    let third = install_input(
        plan_for(&agent, &root, "http://127.0.0.1:9/archive.zip", &body),
        &agent,
        &home,
        &three,
        &digest,
    );
    let report = serve_here(
        &third,
        &env,
        &DuplexTier2(fixture_initialize_result()),
        offline_config(),
    )
    .await
    .expect("served");
    assert!(
        matches!(report.answer, TargetInstallAnswer::Installed(_)),
        "the lock was released: {:?}",
        report.answer
    );
}

/// R11: a machine with no home answers that, not that the install root is unset.
#[tokio::test]
async fn facts_without_a_home_say_so() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let mut env = env_at(&tmp.path().join("remote"));
    env.home = None;
    let input = TargetInstallInput {
        protocol: TARGET_INSTALL_PROTOCOL,
        request: TargetInstallRequest::Facts { id: ID.to_owned() },
    };

    let report = serve_here(&input, &env, &DuplexTier2(Value::Null), offline_config())
        .await
        .expect("served");

    assert_eq!(
        report.answer,
        TargetInstallAnswer::Failed {
            kind: FailureKind::Other,
            message: PlanError::NoHome.to_string(),
        }
    );
    assert_ne!(
        PlanError::NoHome.to_string(),
        PlanError::NoRoot {
            var: INSTALL_ROOT_VAR
        }
        .to_string()
    );
}

#[tokio::test]
async fn another_protocol_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let input = TargetInstallInput {
        protocol: TARGET_INSTALL_PROTOCOL + 1,
        request: TargetInstallRequest::Facts { id: ID.to_owned() },
    };

    let refused = serve_here(
        &input,
        &env_at(tmp.path()),
        &DuplexTier2(Value::Null),
        offline_config(),
    )
    .await
    .expect_err("another protocol is refused");

    assert_eq!(
        refused,
        target_install_protocol_unknown(TARGET_INSTALL_PROTOCOL + 1)
    );
}

#[tokio::test]
async fn the_report_serialises_to_one_line_and_back() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("remote");
    let report = serve_here(
        &TargetInstallInput {
            protocol: TARGET_INSTALL_PROTOCOL,
            request: TargetInstallRequest::Facts { id: ID.to_owned() },
        },
        &env_at(&home),
        &DuplexTier2(Value::Null),
        offline_config(),
    )
    .await
    .expect("served");

    let line = serde_json::to_string(&report).expect("the report serialises");
    assert!(!line.contains('\n'), "one line: {line}");
    let back: TargetInstallReport = serde_json::from_str(&line).expect("the report parses");
    assert_eq!(back, report);
}

// ---------------------------------------------------------------------------------------------
// facts_through / install_through: the driver
// ---------------------------------------------------------------------------------------------

/// The stand-in helper: records its argv and stdin under `$HOME/.verb/`, numbered from 0, and
/// prints `$HOME/facts.json` to a facts request and `$HOME/report.json` to anything else.
const HELPER_SCRIPT: &str = r#"#!/bin/sh
d="$HOME/.verb"; mkdir -p "$d"
n=$(ls "$d" | grep -c '\.in$')
printf '%s\n' "$@" > "$d/$n.argv"
cat > "$d/$n.in"
if grep -q '"facts"' "$d/$n.in"; then cat "$HOME/facts.json"; else cat "$HOME/report.json"; fi
"#;

/// A remote: a stand-in channel at `home`, the helper on this box, every argv recorded.
struct Remote {
    tmp: tempfile::TempDir,
    channel: StandInChannel,
    helper: String,
    execs: Arc<Mutex<Vec<Vec<String>>>>,
}

impl Remote {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let helper = tmp.path().join("bin/htui");
        crate::write_executable::write_executable(&helper, HELPER_SCRIPT);
        let home = tmp.path().join("remote");
        std::fs::create_dir_all(&home).expect("the remote home");
        let execs = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&execs);
        let channel = StandInChannel::new(&home).canned(move |argv| {
            seen.lock().expect("the exec log").push(argv.to_vec());
            None
        });
        let remote = Self {
            tmp,
            channel,
            helper: helper.to_string_lossy().into_owned(),
            execs,
        };
        remote.answer_facts(&RootFacts {
            root: agents_root(&remote.home()),
            home: remote.home(),
            platform: platform_key(),
            existing_versions: Vec::new(),
            manifest: Manifest::default(),
            available_bytes: None,
        });
        remote
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("remote")
    }

    fn root(&self) -> PathBuf {
        agents_root(&self.home())
    }

    fn scratch(&self) -> PathBuf {
        self.tmp.path().join("scratch")
    }

    /// An ssh site: roots compared as they are.
    fn site(&self) -> SiteRef<'_> {
        self.site_over(&self.channel, false)
    }

    /// A site over `channel` at this remote's helper and place.
    fn site_over<'a>(&'a self, channel: &'a dyn TargetChannel, relative_root: bool) -> SiteRef<'a> {
        SiteRef {
            channel,
            helper: &self.helper,
            place: PLACE,
            relative_root,
        }
    }

    fn answer_facts(&self, facts: &RootFacts) {
        let report = TargetInstallReport {
            protocol: TARGET_INSTALL_PROTOCOL,
            answer: TargetInstallAnswer::Facts(facts.clone()),
        };
        std::fs::write(
            self.home().join("facts.json"),
            serde_json::to_vec(&report).expect("the facts serialise"),
        )
        .expect("the canned facts");
    }

    fn answer_install(&self, bytes: &[u8]) {
        std::fs::write(self.home().join("report.json"), bytes).expect("the canned report");
    }

    fn execs(&self) -> Vec<Vec<String>> {
        self.execs.lock().expect("the exec log").clone()
    }

    /// What the helper was sent on its `n`th call.
    fn input(&self, n: usize) -> TargetInstallInput {
        let bytes =
            std::fs::read(self.home().join(format!(".verb/{n}.in"))).expect("the helper's stdin");
        serde_json::from_slice(&bytes).expect("the helper's stdin is an input")
    }

    fn argv(&self, n: usize) -> String {
        std::fs::read_to_string(self.home().join(format!(".verb/{n}.argv")))
            .expect("the helper's argv")
    }
}

/// The outcome the canned verb reports.
fn canned_outcome(remote: &Remote, digest: &str) -> RemoteInstallOutcome {
    RemoteInstallOutcome::Installed {
        record: InstallRecord {
            sha256: digest.to_owned(),
            published: true,
            archive: "http://127.0.0.1:9/archive.zip".to_owned(),
            platform: platform_key(),
            installed_at: Utc::now(),
        },
        version: VERSION.to_owned(),
        dir: remote.root().join(ID).join(VERSION),
        status: ProbeStatus::Ready,
        removed_versions: Vec::new(),
        digest_changed: false,
    }
}

fn installed_report(outcome: &RemoteInstallOutcome) -> Vec<u8> {
    serde_json::to_vec(&TargetInstallReport {
        protocol: TARGET_INSTALL_PROTOCOL,
        answer: TargetInstallAnswer::Installed(outcome.clone()),
    })
    .expect("the report serialises")
}

/// The target plan for `body` at `url`, made on `remote`'s root.
fn target_plan(remote: &Remote, agent: &Agent, url: &str, body: &[u8]) -> TargetInstallPlan {
    TargetInstallPlan {
        target: TargetId::new(),
        target_name: "remote-1".to_owned(),
        place: PLACE.to_owned(),
        home: remote.home(),
        plan: plan_for(agent, &remote.root(), url, body),
    }
}

/// One `install_through` over `remote`'s ssh site, every frame recorded.
async fn run_through(
    remote: &Remote,
    plan: &TargetInstallPlan,
    agent: &Agent,
    cancel: &CancellationToken,
    on_frame: &mut (dyn FnMut(InstallPhase) + Send),
) -> Result<RemoteInstallOutcome, TargetInstallFailure> {
    run_at(remote, remote.site(), plan, agent, cancel, on_frame).await
}

/// One `install_through` over `site`, its scratch `remote`'s, every frame recorded.
async fn run_at(
    remote: &Remote,
    site: SiteRef<'_>,
    plan: &TargetInstallPlan,
    agent: &Agent,
    cancel: &CancellationToken,
    on_frame: &mut (dyn FnMut(InstallPhase) + Send),
) -> Result<RemoteInstallOutcome, TargetInstallFailure> {
    let mut config = InstallConfig::new("http://127.0.0.1:9", None);
    config.progress_every = Duration::from_millis(1);
    let installer = Installer::new(config).expect("a client builds");
    install_through(
        site,
        &installer,
        TargetInstallJob {
            plan,
            agent,
            box_id: BoxId::new(),
            existing: None,
        },
        &remote.scratch(),
        &mut |frame| on_frame(frame.phase),
        cancel,
    )
    .await
}

/// Entries left in `dir`, sorted; none when it does not exist.
fn entries(dir: &Path) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn facts_through_answers_the_verbs_facts() {
    let remote = Remote::new();

    let facts = facts_through(
        &remote.channel,
        &remote.helper,
        ID,
        PLACE,
        &remote.scratch(),
    )
    .await
    .expect("the verb answers facts");

    assert_eq!(facts.root, remote.root());
    assert_eq!(facts.home, remote.home());
    assert_eq!(remote.argv(0), "target-install\n");
    assert_eq!(
        remote.input(0).request,
        TargetInstallRequest::Facts { id: ID.to_owned() }
    );
    assert!(
        entries(&remote.scratch()).is_empty(),
        "the scratch files are removed"
    );
}

#[tokio::test]
async fn an_install_downloads_verifies_uploads_and_returns_the_verbs_report() {
    let remote = Remote::new();
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let (url, seen) = serve(body.clone(), Duration::ZERO).await;
    let plan = target_plan(&remote, &agent, &url, &body);
    let canned = canned_outcome(&remote, &digest);
    remote.answer_install(&installed_report(&canned));

    let mut phases = Vec::new();
    let outcome = run_through(
        &remote,
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |phase| phases.push(phase),
    )
    .await
    .expect("the install runs");

    assert_eq!(outcome, canned, "the verb's report is the answer");
    phases.dedup();
    assert_eq!(
        phases,
        vec![
            InstallPhase::Downloading,
            InstallPhase::Verifying,
            InstallPhase::Uploading,
        ]
    );
    assert_eq!(seen.lock().expect("the recorder").len(), 1, "one GET");

    // facts, the upload, the verb.
    let execs = remote.execs();
    assert_eq!(execs.len(), 3, "{execs:?}");
    assert_eq!(
        execs[0],
        vec![remote.helper.clone(), "target-install".to_owned()]
    );
    assert_eq!(
        execs[2],
        vec![remote.helper.clone(), "target-install".to_owned()]
    );
    let TargetInstallRequest::Install {
        nonce: upload,
        sha256,
        home,
        plan: sent,
        ..
    } = remote.input(1).request
    else {
        panic!("the second verb call is the install");
    };
    assert_eq!(sha256, digest, "the digest computed on this box");
    assert_eq!(home, remote.home(), "the planning home (A11)");
    let TargetInstallRequest::Install { relative_root, .. } = remote.input(1).request else {
        panic!("the second verb call is the install");
    };
    assert!(
        !relative_root,
        "an ssh site compares roots as they are (A12)"
    );
    assert_eq!(sent, plan.plan, "the plan as consented");
    let at = Layout::new(remote.root()).staging_archive(ID, VERSION, &upload);
    assert_eq!(
        execs[1],
        vec![
            "sh".to_owned(),
            "-c".to_owned(),
            UPLOAD_ARCHIVE_SCRIPT.to_owned(),
            "htui-up".to_owned(),
            at.to_string_lossy().into_owned(),
        ]
    );
    assert_eq!(
        std::fs::read(&at).expect("the upload landed"),
        body,
        "byte for byte"
    );
    assert_eq!(
        entries(at.parent().expect("staging")),
        vec![
            at.file_name()
                .expect("a name")
                .to_string_lossy()
                .into_owned()
        ],
        "no partial file is left"
    );
    assert!(
        entries(&remote.scratch()).is_empty(),
        "the scratch files are removed"
    );
}

/// Over ssh a root outside the login's home (`HTUI_AGENTS_ROOT=/opt/agents`) installs: the
/// site's root and the plan's are compared as they are, and the upload lands under that root.
#[tokio::test]
async fn a_root_outside_the_home_uploads_and_installs() {
    let remote = Remote::new();
    let root = remote.tmp.path().join("opt/agents");
    remote.answer_facts(&RootFacts {
        root: root.clone(),
        home: remote.home(),
        platform: platform_key(),
        existing_versions: Vec::new(),
        manifest: Manifest::default(),
        available_bytes: None,
    });
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let mut plan = target_plan(&remote, &agent, &url, &body);
    plan.plan = plan_for(&agent, &root, &url, &body);
    let canned = canned_outcome(&remote, &digest);
    remote.answer_install(&installed_report(&canned));

    let outcome = run_through(
        &remote,
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect("the same root outside the home installs");

    assert_eq!(outcome, canned);
    let TargetInstallRequest::Install { nonce: upload, .. } = remote.input(1).request else {
        panic!("the second verb call is the install");
    };
    let at = Layout::new(root).staging_archive(ID, VERSION, &upload);
    assert_eq!(std::fs::read(&at).expect("the upload landed"), body);
}

#[tokio::test]
async fn a_published_digest_mismatch_uploads_nothing() {
    let remote = Remote::new();
    let agent = demo_row();
    let body = zip_bytes();
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let mut plan = target_plan(&remote, &agent, &url, &body);
    plan.plan.sha256 = Some("0".repeat(64));

    let error = run_through(
        &remote,
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect_err("the download does not match");

    assert!(
        matches!(error.error, InstallError::DigestMismatch { .. }),
        "{error:?}"
    );
    assert!(!error.verb_started, "nothing reached the target");
    assert!(
        remote.execs().is_empty(),
        "nothing was sent: {:?}",
        remote.execs()
    );
    assert!(
        entries(&remote.scratch()).is_empty(),
        "the download is removed"
    );
}

#[tokio::test]
async fn a_cancel_during_the_download_sends_nothing() {
    let remote = Remote::new();
    let agent = demo_row();
    let body = zip_bytes();
    let (url, _seen) = serve(body.clone(), Duration::from_millis(500)).await;
    let plan = target_plan(&remote, &agent, &url, &body);
    let cancel = CancellationToken::new();
    let trip = cancel.clone();

    let error = run_through(&remote, &plan, &agent, &cancel, &mut |phase| {
        if phase == InstallPhase::Downloading {
            trip.cancel();
        }
    })
    .await
    .expect_err("the install is cancelled");

    assert_eq!(error.error, InstallError::Cancelled);
    assert!(!error.verb_started);
    assert!(
        remote.execs().is_empty(),
        "nothing was sent: {:?}",
        remote.execs()
    );
    assert!(
        entries(&remote.scratch()).is_empty(),
        "the partial download is removed"
    );
}

#[tokio::test]
async fn an_unparsable_report_is_target_install_output_unreadable() {
    let remote = Remote::new();
    let agent = demo_row();
    let body = zip_bytes();
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let plan = target_plan(&remote, &agent, &url, &body);
    remote.answer_install(b"this is not a report\n");

    let error = run_through(
        &remote,
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect_err("an unreadable report fails");

    assert!(
        error.verb_started,
        "the verb ran: the target may have changed"
    );
    let InstallError::Transport { message } = &error.error else {
        panic!("a transport failure: {error:?}");
    };
    assert!(
        message.starts_with(&target_install_output_unreadable(PLACE, "")),
        "{message}"
    );
}

#[tokio::test]
async fn a_failed_answer_is_the_remotes_sentence() {
    let remote = Remote::new();
    let agent = demo_row();
    let body = zip_bytes();
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let plan = target_plan(&remote, &agent, &url, &body);
    remote.answer_install(
        &serde_json::to_vec(&TargetInstallReport {
            protocol: TARGET_INSTALL_PROTOCOL,
            answer: TargetInstallAnswer::Failed {
                kind: FailureKind::Archive,
                message: "the archive is refused: \u{1b}[2J".to_owned(),
            },
        })
        .expect("the report serialises"),
    );

    let error = run_through(
        &remote,
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect_err("the remote failed");

    assert_eq!(
        error,
        TargetInstallFailure {
            verb_started: true,
            error: InstallError::Remote {
                kind: FailureKind::Archive,
                message: "the archive is refused: \\u{1b}[2J".to_owned(),
            },
        },
        "the remote's kind, and its sentence escaped"
    );
}

/// The canned report `kind`, `message`.
fn failed_report(kind: FailureKind, message: &str) -> Vec<u8> {
    serde_json::to_vec(&TargetInstallReport {
        protocol: TARGET_INSTALL_PROTOCOL,
        answer: TargetInstallAnswer::Failed {
            kind,
            message: message.to_owned(),
        },
    })
    .expect("the report serialises")
}

/// R3: the remote's upload-hash mismatch names the place, not a path, and keeps both hashes.
#[tokio::test]
async fn a_remote_upload_corrupt_names_the_place_and_keeps_both_hashes() {
    let remote = Remote::new();
    let agent = demo_row();
    let body = zip_bytes();
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let plan = target_plan(&remote, &agent, &url, &body);
    let detail = InstallError::UploadCorrupt {
        path: remote.root().join(".staging/x.archive"),
        sent: "a".repeat(64),
        computed: "b".repeat(64),
    }
    .to_string();
    remote.answer_install(&failed_report(FailureKind::UploadCorrupt, &detail));

    let error = run_through(
        &remote,
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect_err("the upload was corrupt");

    assert!(error.verb_started);
    let InstallError::Remote { kind, message } = &error.error else {
        panic!("a remote failure: {error:?}");
    };
    assert_eq!(*kind, FailureKind::UploadCorrupt);
    assert!(message.starts_with(&upload_corrupt(PLACE)), "{message}");
    assert!(message.contains(&"a".repeat(64)), "{message}");
    assert!(message.contains(&"b".repeat(64)), "{message}");
}

/// R7: a held lock on the target is said with the target's place.
#[tokio::test]
async fn a_remote_busy_answer_names_the_target() {
    let remote = Remote::new();
    let agent = demo_row();
    let body = zip_bytes();
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let plan = target_plan(&remote, &agent, &url, &body);
    remote.answer_install(&failed_report(FailureKind::Busy, "held"));

    let error = run_through(
        &remote,
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect_err("another install runs");

    assert!(error.verb_started);
    assert_eq!(
        error.error,
        InstallError::Remote {
            kind: FailureKind::Busy,
            message: target_install_busy(ID, PLACE),
        }
    );
}

/// A channel that runs `inner`, except its `nth` (from 0) `target-install` exec, which fails with
/// `fail()` as a timeout or a dropped connection would, after the verb started.
#[derive(Debug)]
struct VerbFails {
    inner: StandInChannel,
    nth: usize,
    seen: std::sync::atomic::AtomicUsize,
    fail: fn() -> ChannelError,
}

impl TargetChannel for VerbFails {
    fn describe(&self) -> String {
        self.inner.describe()
    }

    fn exec<'a>(&'a self, spec: &'a ExecSpec) -> ChannelFuture<'a, ExecOutput> {
        let verb = spec.argv.get(1).map(String::as_str) == Some("target-install");
        if verb && self.seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == self.nth {
            let error = (self.fail)();
            return Box::pin(async move { Err(error) });
        }
        self.inner.exec(spec)
    }
}

/// R1: a verb that times out or whose connection drops after it started has started.
#[tokio::test]
async fn a_verb_that_times_out_or_drops_has_started() {
    let fails: [fn() -> ChannelError; 2] = [
        || ChannelError::TimedOut {
            verb: "htui target-install",
            after: Duration::from_secs(1800),
        },
        || ChannelError::Unreachable("the connection to demo@remote was closed".to_owned()),
    ];
    for fail in fails {
        let remote = Remote::new();
        let agent = demo_row();
        let body = zip_bytes();
        let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
        let plan = target_plan(&remote, &agent, &url, &body);
        let channel = VerbFails {
            inner: remote.channel.clone(),
            nth: 1,
            seen: std::sync::atomic::AtomicUsize::new(0),
            fail,
        };

        let error = run_at(
            &remote,
            remote.site_over(&channel, false),
            &plan,
            &agent,
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .expect_err("the verb's exec failed");

        assert!(error.verb_started, "{error:?}");
        assert_eq!(
            error.error,
            InstallError::Transport {
                message: fail().to_string()
            }
        );
        assert!(
            entries(&remote.scratch()).is_empty(),
            "the scratch files are removed"
        );
    }
}

/// R1: a facts request that fails, or an upload that fails, has not started the verb.
#[tokio::test]
async fn a_failed_facts_or_upload_has_not_started_the_verb() {
    // The facts.
    let remote = Remote::new();
    let agent = demo_row();
    let body = zip_bytes();
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let plan = target_plan(&remote, &agent, &url, &body);
    std::fs::write(
        remote.home().join("facts.json"),
        failed_report(FailureKind::Other, "no root there"),
    )
    .expect("the canned facts");

    let error = run_through(
        &remote,
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect_err("the facts failed");

    assert!(!error.verb_started, "{error:?}");
    assert_eq!(remote.execs().len(), 1, "{:?}", remote.execs());

    // The upload.
    let remote = Remote::new();
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let plan = target_plan(&remote, &agent, &url, &body);
    let channel = remote.channel.clone().canned(|argv| {
        (argv.first().map(String::as_str) == Some("sh")).then(|| Canned {
            stdout: Vec::new(),
            code: 1,
        })
    });

    let error = run_at(
        &remote,
        remote.site_over(&channel, false),
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect_err("the upload failed");

    assert!(!error.verb_started, "{error:?}");
    let InstallError::Transport { message } = &error.error else {
        panic!("a transport failure: {error:?}");
    };
    assert!(
        message.starts_with(&format!("the upload of the archive to {PLACE} failed")),
        "{message}"
    );
    assert_eq!(remote.execs().len(), 2, "facts and the upload, no verb");
}

/// `remote` answers facts whose home is `home` and whose root sits at the same place under it.
fn facts_under(remote: &Remote, home: &Path) {
    remote.answer_facts(&RootFacts {
        root: agents_root(home),
        home: home.to_path_buf(),
        platform: platform_key(),
        existing_versions: Vec::new(),
        manifest: Manifest::default(),
        available_bytes: None,
    });
}

/// R2 (A12): over ssh a login whose home moved since the plan is `PlanChanged`, before anything
/// is uploaded.
#[tokio::test]
async fn over_ssh_a_site_whose_home_moved_is_plan_changed() {
    let remote = Remote::new();
    let moved = remote.tmp.path().join("moved");
    facts_under(&remote, &moved);
    let agent = demo_row();
    let body = zip_bytes();
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let plan = target_plan(&remote, &agent, &url, &body);

    let error = run_through(
        &remote,
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect_err("the home moved");

    assert!(!error.verb_started);
    assert!(
        matches!(error.error, InstallError::PlanChanged { .. }),
        "{error:?}"
    );
    assert_eq!(remote.execs().len(), 1, "facts only: {:?}", remote.execs());
}

/// R2 (A11): an install container's home may differ from the planning one's; the roots are then
/// compared relative to the homes, and the verb is told so.
#[tokio::test]
async fn in_a_container_a_site_whose_home_differs_installs_relative() {
    let remote = Remote::new();
    let other = remote.tmp.path().join("other-container");
    facts_under(&remote, &other);
    let agent = demo_row();
    let body = zip_bytes();
    let digest = hex_digest(&body);
    let (url, _seen) = serve(body.clone(), Duration::ZERO).await;
    let plan = target_plan(&remote, &agent, &url, &body);
    let canned = canned_outcome(&remote, &digest);
    remote.answer_install(&installed_report(&canned));

    let outcome = run_at(
        &remote,
        remote.site_over(&remote.channel, true),
        &plan,
        &agent,
        &CancellationToken::new(),
        &mut |_| {},
    )
    .await
    .expect("installs relative to the homes");

    assert_eq!(outcome, canned);
    let TargetInstallRequest::Install { relative_root, .. } = remote.input(1).request else {
        panic!("the second verb call is the install");
    };
    assert!(relative_root, "the verb compares relative to the homes too");
}

// ---------------------------------------------------------------------------------------------
// Consent, notice, sentences
// ---------------------------------------------------------------------------------------------

#[test]
fn the_consent_lines_open_with_the_target_then_mod_20s() {
    let agent = demo_row();
    let body = zip_bytes();
    let root = PathBuf::from("/home/demo/.local/share/htui/agents");
    let plan = TargetInstallPlan {
        target: TargetId::new(),
        target_name: "remote\u{1b}-1".to_owned(),
        place: "image alpine:3 on demo@remote".to_owned(),
        home: PathBuf::from("/home/demo"),
        plan: plan_for(&agent, &root, "https://example.invalid/a.zip", &body),
    };

    let lines = plan.consent_lines();

    assert_eq!(
        lines[0],
        "on      target remote\\u{1b}-1 (image alpine:3 on demo@remote)"
    );
    assert_eq!(lines[1..], plan.plan.consent_lines()[..]);
    assert!(
        lines
            .iter()
            .any(|line| line == &format!("into    {}", root.join(ID).join(VERSION).display())),
        "the into line is the remote directory: {lines:?}"
    );
}

fn done(
    remote: RemoteInstallOutcome,
    verdict: Result<Option<ProbeStatus>, String>,
) -> TargetInstallDone {
    TargetInstallDone {
        target: TargetId::new(),
        target_name: "remote-1".to_owned(),
        agent_name: "demo".to_owned(),
        remote,
        verdict,
    }
}

fn record() -> InstallRecord {
    InstallRecord {
        sha256: "ab".repeat(32),
        published: true,
        archive: "https://example.invalid/a.zip".to_owned(),
        platform: platform_key(),
        installed_at: Utc::now(),
    }
}

#[test]
fn the_notice_names_the_agent_the_version_the_target_and_the_verdict() {
    let installed = RemoteInstallOutcome::Installed {
        record: record(),
        version: VERSION.to_owned(),
        dir: PathBuf::from("/r/demo-acp/1.1.1"),
        status: ProbeStatus::Ready,
        removed_versions: Vec::new(),
        digest_changed: false,
    };
    assert_eq!(
        done(installed.clone(), Ok(Some(ProbeStatus::Unauthenticated))).notice(),
        "demo 1.1.1 installed on remote-1 \u{b7} unauthenticated"
    );
    assert_eq!(
        done(installed.clone(), Err("ssh: no route".to_owned())).notice(),
        "demo 1.1.1 installed on remote-1 \u{b7} the re-probe failed: ssh: no route"
    );
    assert_eq!(
        done(installed, Ok(None)).notice(),
        "demo 1.1.1 installed on remote-1 \u{b7} the re-probe wrote no row for it"
    );

    let restored = RemoteInstallOutcome::Failed {
        record: record(),
        version: VERSION.to_owned(),
        status: ProbeStatus::Failed,
        stderr_tail: Some(vec!["initialize timed out".to_owned()]),
        restored: Some("1.0.0".to_owned()),
    };
    assert_eq!(
        done(restored, Ok(Some(ProbeStatus::Ready))).notice(),
        "install of 1.1.1 on remote-1 failed: initialize timed out; 1.0.0 restored"
    );
    let left = RemoteInstallOutcome::Failed {
        record: record(),
        version: VERSION.to_owned(),
        status: ProbeStatus::Missing,
        stderr_tail: None,
        restored: None,
    };
    assert_eq!(
        done(left.clone(), Ok(Some(ProbeStatus::Missing))).notice(),
        "install of 1.1.1 on remote-1 failed: missing; the tree is left in place"
    );
    assert_eq!(
        done(left, Err("gone".to_owned())).notice(),
        "install of 1.1.1 on remote-1 failed: missing; the tree is left in place \u{b7} the re-probe \
         failed: gone"
    );
}

#[test]
fn the_sentences_escape_what_they_name() {
    assert!(target_install_kind_refused("a\u{1b}", TargetKind::Docker).contains("MOD-185"));
    assert!(target_install_kind_refused("a\u{1b}", TargetKind::Docker).contains("a\\u{1b}"));
    assert!(
        target_install_kind_refused("box", TargetKind::Local).contains("Settings \u{203a} Agents")
    );
    assert!(target_install_kind_refused("box", TargetKind::Enrolled).contains("enrolled"));
    let kept = target_install_root_not_kept("img\u{7}", Path::new("/data/agents"));
    assert!(
        kept.contains("img\\u{7}") && kept.contains("/data/agents"),
        "{kept}"
    );
    assert!(upload_corrupt("x\u{1b}").contains("x\\u{1b}"));
    let busy = target_install_busy("i\u{1b}", "p\u{7}");
    assert!(
        busy.contains("another install of i\\u{1b} is running on p\\u{7}"),
        "{busy}"
    );
    assert!(target_install_output_unreadable("p\u{1b}", "why").contains("p\\u{1b}"));
    assert!(target_install_protocol_unknown(7).contains('7'));
}

/// The remote outcome is the pipeline's without the rows, and survives the wire.
#[test]
fn a_remote_outcome_round_trips_through_serde() {
    let outcome = RemoteInstallOutcome::Failed {
        record: record(),
        version: VERSION.to_owned(),
        status: ProbeStatus::Failed,
        stderr_tail: Some(vec!["x".to_owned()]),
        restored: None,
    };
    let text = serde_json::to_string(&outcome).expect("serialises");
    let back: RemoteInstallOutcome = serde_json::from_str(&text).expect("parses");
    assert_eq!(back, outcome);
}
