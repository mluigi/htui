//! `htui target-install` end to end (plan MOD-131 M4 T4, P55): the real binary, started as the
//! install site starts it on a target, with one JSON input on stdin and nothing in its environment
//! but `PATH`, `HOME` and `HTUI_AGENTS_ROOT`.
//!
//! The archive is put where the upload script would have put it (`<root>/.staging/`), so the verb
//! runs MOD-20's pipeline from an uploaded archive with no network. The rows' tool is a glob over
//! the install root, so the verb's own probe finds the tree it promoted.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use chrono::Utc;
use htui_agent::install::layout::{Layout, nonce};
use htui_agent::install::target::{
    FailureKind, RemoteInstallOutcome, TARGET_INSTALL_PROTOCOL, TargetInstallAnswer,
    TargetInstallInput, TargetInstallReport, TargetInstallRequest,
};
use htui_agent::install::{ArchiveFormat, InstallError, InstallPlan, RootFacts};
use htui_agent::probe::{INSTALL_ROOT_VAR, ProbeStatus, platform_key};
use htui_core::model::{Agent, AgentId, Billing, BoxId, Transport};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const HTUI: &str = env!("CARGO_BIN_EXE_htui");
const BUDGET: Duration = Duration::from_secs(60);

/// The registry entry every case installs.
const ID: &str = "demo-acp";
/// Its version.
const VERSION: &str = "1.1.1";
/// The archive's one entry, and the row's `cmd`.
const ENTRY: &str = "bin/demo-server";

/// The machine the verb runs on: `<dir>/home` its home, the install root under it.
struct Remote {
    tmp: tempfile::TempDir,
}

impl Remote {
    fn new() -> Self {
        let remote = Self {
            tmp: tempfile::tempdir().expect("tempdir"),
        };
        for sub in ["bin", "home", "cwd"] {
            std::fs::create_dir_all(remote.tmp.path().join(sub)).expect("fixture directory");
        }
        remote
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    /// `<home>/.local/share/htui/agents`, set as `HTUI_AGENTS_ROOT` on the child only.
    fn root(&self) -> PathBuf {
        self.home().join(".local/share/htui/agents")
    }

    /// `htui target-install` here, fed `stdin`, to its end.
    async fn verb(&self, stdin: &[u8]) -> Output {
        let dir = self.tmp.path();
        let mut child = Command::new(HTUI)
            .arg("target-install")
            .env_clear()
            .env("PATH", dir.join("bin"))
            .env("HOME", self.home())
            .env(INSTALL_ROOT_VAR, self.root())
            .current_dir(dir.join("cwd"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("htui target-install spawns");
        let mut pipe = child.stdin.take().expect("a piped stdin");
        pipe.write_all(stdin).await.expect("the input is written");
        drop(pipe);
        tokio::time::timeout(BUDGET, child.wait_with_output())
            .await
            .expect("htui target-install ends within the budget")
            .expect("htui target-install is waited on")
    }

    /// The verb's one report for `input`; it must exit 0 with exactly one line.
    async fn report(&self, input: &TargetInstallInput) -> TargetInstallReport {
        let out = self
            .verb(&serde_json::to_vec(input).expect("the input serialises"))
            .await;
        assert!(
            out.status.success(),
            "{}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).expect("UTF-8 stdout");
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines.len(), 1, "exactly one line: {stdout:?}");
        let report: TargetInstallReport = serde_json::from_str(lines[0]).expect("one JSON report");
        assert_eq!(report.protocol, TARGET_INSTALL_PROTOCOL);
        report
    }

    /// The facts of the root for [`ID`].
    async fn facts(&self) -> RootFacts {
        let report = self
            .report(&TargetInstallInput {
                protocol: TARGET_INSTALL_PROTOCOL,
                request: TargetInstallRequest::Facts { id: ID.to_owned() },
            })
            .await;
        match report.answer {
            TargetInstallAnswer::Facts(facts) => facts,
            other => panic!("a facts request answers facts: {other:?}"),
        }
    }

    /// Puts `bytes` where the upload script would have, under the root; answers the path.
    fn land(&self, upload: &str, bytes: &[u8]) -> PathBuf {
        let at = Layout::new(self.root()).staging_archive(ID, VERSION, upload);
        std::fs::create_dir_all(at.parent().expect("a parent")).expect("the staging directory");
        std::fs::write(&at, bytes).expect("the uploaded archive");
        at
    }

    /// One `Install` request of `body`, uploaded under `upload` and sent as hashing to `sha256`.
    fn install(
        &self,
        agent: &Agent,
        body: &[u8],
        upload: &str,
        sha256: &str,
    ) -> TargetInstallInput {
        TargetInstallInput {
            protocol: TARGET_INSTALL_PROTOCOL,
            request: TargetInstallRequest::Install {
                plan: plan_for(agent, &self.root(), body),
                agent: agent.clone(),
                box_id: BoxId::new(),
                existing: None,
                home: self.home(),
                relative_root: false,
                nonce: upload.to_owned(),
                sha256: sha256.to_owned(),
                now: Utc::now(),
            },
        }
    }
}

/// An `acp` row whose tool is a glob over the install root for this build's platform, so the
/// verb's probe finds the promoted tree; `handshake` decides whether the probe also spawns it.
fn demo_row(handshake: bool) -> Agent {
    let now = Utc::now();
    let glob = json!({
        "kind": "glob",
        "patterns": [],
        "platform": {
            platform_key(): { "patterns": [format!("%HTUI_AGENTS_ROOT%/{ID}/*/{ENTRY}")] },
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
                "handshake": handshake,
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

/// The plan a pre-flight would have made for `body` under `root`.
fn plan_for(agent: &Agent, root: &Path, body: &[u8]) -> InstallPlan {
    InstallPlan {
        agent_id: agent.id,
        agent_name: agent.name.clone(),
        tool: "demo_server".to_owned(),
        registry_id: ID.to_owned(),
        registry_name: "Demo".to_owned(),
        version: VERSION.to_owned(),
        platform: platform_key(),
        archive_url: "http://127.0.0.1:9/archive.zip".to_owned(),
        format: ArchiveFormat::Zip,
        content_length: Some(body.len() as u64),
        sha256: Some(hex_digest(body)),
        cmd: format!("./{ENTRY}"),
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

/// Lowercase hex sha256, the manifest's spelling.
fn hex_digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The fixture archive: an adapter that exits at once (a probe that spawns it fails).
fn archive() -> Vec<u8> {
    stored_zip_named(ENTRY, b"#!/bin/sh\nexit 0\n")
}

/// A one-entry `.zip` holding `body` at `entry`, **stored** rather than deflated (the shape of
/// `install.rs`'s fixture, which this crate builds by hand rather than take an archive dependency).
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

#[tokio::test]
async fn facts_name_the_root_and_after_an_install_its_version_and_record() {
    let remote = Remote::new();

    let empty = remote.facts().await;
    assert_eq!(empty.root, remote.root());
    assert_eq!(empty.home, remote.home());
    assert_eq!(empty.platform, platform_key());
    assert!(empty.existing_versions.is_empty(), "{empty:?}");
    assert!(empty.manifest.installs.is_empty(), "{empty:?}");

    let agent = demo_row(false);
    let body = archive();
    let digest = hex_digest(&body);
    let upload = nonce();
    remote.land(&upload, &body);
    let report = remote
        .report(&remote.install(&agent, &body, &upload, &digest))
        .await;
    let TargetInstallAnswer::Installed(RemoteInstallOutcome::Installed {
        status,
        dir,
        version,
        record,
        ..
    }) = report.answer
    else {
        panic!("a tree the probe finds is installed: {:?}", report.answer);
    };
    assert_eq!(status, ProbeStatus::Ready, "the probe's own verdict");
    assert_eq!(version, VERSION);
    assert_eq!(dir, remote.root().join(ID).join(VERSION));
    assert_eq!(record.sha256, digest);
    assert!(dir.join(ENTRY).is_file(), "the tree is promoted");

    let after = remote.facts().await;
    assert_eq!(after.existing_versions, vec![VERSION.to_owned()]);
    assert_eq!(
        after
            .manifest
            .installs
            .get(VERSION)
            .map(|r| r.sha256.as_str()),
        Some(digest.as_str()),
        "{after:?}"
    );
}

#[tokio::test]
async fn an_install_whose_probe_fails_answers_failed() {
    let remote = Remote::new();
    let agent = demo_row(true);
    let body = archive();
    let digest = hex_digest(&body);
    let upload = nonce();
    remote.land(&upload, &body);

    let report = remote
        .report(&remote.install(&agent, &body, &upload, &digest))
        .await;

    let TargetInstallAnswer::Installed(RemoteInstallOutcome::Failed {
        status, version, ..
    }) = report.answer
    else {
        panic!(
            "an adapter that exits before initialize fails its probe: {:?}",
            report.answer
        );
    };
    assert_eq!(status, ProbeStatus::Failed, "the probe's own verdict");
    assert_eq!(version, VERSION);
}

#[tokio::test]
async fn a_corrupt_upload_answers_upload_corrupt_and_leaves_no_tree() {
    let remote = Remote::new();
    let agent = demo_row(false);
    let body = archive();
    let digest = hex_digest(&body);
    let upload = nonce();
    let at = remote.land(&upload, &body[..body.len() / 2]);

    let report = remote
        .report(&remote.install(&agent, &body, &upload, &digest))
        .await;

    assert_eq!(
        report.answer,
        TargetInstallAnswer::Failed {
            kind: FailureKind::UploadCorrupt,
            message: InstallError::UploadCorrupt {
                path: at.clone(),
                sent: digest,
                computed: hex_digest(&body[..body.len() / 2]),
            }
            .to_string(),
        }
    );
    assert!(!at.exists(), "the corrupt upload is removed");
    assert!(
        !remote.root().join(ID).join(VERSION).exists(),
        "nothing was promoted"
    );
}

#[tokio::test]
async fn garbage_exits_2_with_the_sentence_on_stderr() {
    let remote = Remote::new();

    let out = remote.verb(b"{ this is not json").await;

    assert_eq!(out.status.code(), Some(2), "{}", out.status);
    assert!(
        out.stdout.is_empty(),
        "{:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("htui: the target install input is not readable: "),
        "{stderr}"
    );
}

#[tokio::test]
async fn another_protocol_exits_2_with_the_sentence_on_stderr() {
    let remote = Remote::new();
    let input = TargetInstallInput {
        protocol: TARGET_INSTALL_PROTOCOL + 1,
        request: TargetInstallRequest::Facts { id: ID.to_owned() },
    };

    let out = remote
        .verb(&serde_json::to_vec(&input).expect("the input serialises"))
        .await;

    assert_eq!(out.status.code(), Some(2), "{}", out.status);
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.trim_end(),
        format!(
            "htui: {}",
            htui_agent::install::target::target_install_protocol_unknown(
                TARGET_INSTALL_PROTOCOL + 1
            )
        )
    );
    assert!(!remote.root().exists(), "nothing was read or written");
}

#[tokio::test]
async fn the_verb_is_absent_from_help() {
    let out = Command::new(HTUI)
        .arg("--help")
        .output()
        .await
        .expect("htui --help runs");
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("worker"), "the verbs are listed: {help}");
    assert!(!help.contains("target-install"), "{help}");
}
