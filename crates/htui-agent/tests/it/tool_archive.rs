//! The archive route (plan MOD-179 M1 T4): verify against `checksums.txt`, unpack under
//! `<root>/tools/`, link from `<root>/tools/bin`, and let the box probe find it there.
//!
//! The fixture server serves a `.tar.gz` whose `cmd` is a shell script. The probe spec makes the
//! probe key **presence only**, so the file this process just unpacked is never executed (an
//! `exec` of a file another thread of this process may still hold open for writing is `ETXTBSY`).
//! Fakes the user installed themselves go through `write_executable`. Real time only: the fixture
//! is a real socket.
#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "the canceller is a test fake and runs under no TUI panic hook"
)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use htui_agent::box_probe::probe_box;
use htui_agent::box_probe::spec::EffectiveSpec;
use htui_agent::install::tool::{
    ARCHIVE_ROUTE, ToolAction, ToolEntry, ToolJob, ToolManifest, ToolOutcome, ToolPlan, ToolRoute,
    bin_dir, install, layout, manifest_path,
};
use htui_agent::install::{
    ArchiveFormat, InstallConfig, InstallError, InstallPhase, InstallProgress, Installer,
};
use htui_agent::probe::{INSTALL_ROOT_VAR, ProbeEnv, platform_key};
use htui_core::model::BoxId;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::tool_support::{Fixture, Route, fake_env, hardware, root, test_spec};
use crate::write_executable::write_executable;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// The version every case installs.
const VERSION: &str = "1.2.3";

/// The version a rollback case starts from.
const OLD: &str = "1.0.0";

/// The release asset's name and the fixture path it is served on.
const ASSET: &str = "faketool-1.2.3-test.tar.gz";

fn asset_path() -> String {
    format!("/release/{ASSET}")
}

fn instant() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 17, 9, 30, 0)
        .single()
        .expect("a valid instant")
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// One tar entry: a file with a body and a mode, or a directory.
struct Entry {
    name: &'static str,
    body: Option<&'static [u8]>,
}

/// A gzipped `.tar` of `entries`, in memory.
fn tar_gz(entries: &[Entry]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(gz);
    for entry in entries {
        let mut header = tar::Header::new_gnu();
        match entry.body {
            Some(body) => {
                header.set_size(body.len() as u64);
                header.set_mode(0o755);
                header.set_entry_type(tar::EntryType::Regular);
                header.set_cksum();
                builder
                    .append_data(&mut header, entry.name, body)
                    .expect("the file entry is appended");
            }
            None => {
                header.set_size(0);
                header.set_mode(0o755);
                header.set_entry_type(tar::EntryType::Directory);
                header.set_cksum();
                builder
                    .append_data(&mut header, entry.name, std::io::empty())
                    .expect("the directory entry is appended");
            }
        }
    }
    builder
        .into_inner()
        .expect("the tar closes")
        .finish()
        .expect("the gzip closes")
}

/// The archive every passing case serves: `faketool` at the root, and a notice beside it.
fn good_archive() -> Vec<u8> {
    tar_gz(&[
        Entry {
            name: "faketool",
            body: Some(b"#!/bin/sh\necho \"faketool v1.2.3\"\n"),
        },
        Entry {
            name: "NOTICE",
            body: Some(b"the rest of the tree\n"),
        },
    ])
}

/// An archive whose `faketool` is a **directory**: the pipeline promotes it (the `cmd` exists),
/// and the box probe, which only counts files, does not find it. The miss without executing
/// anything this process wrote.
fn unfindable_archive() -> Vec<u8> {
    tar_gz(&[
        Entry {
            name: "faketool/",
            body: None,
        },
        Entry {
            name: "faketool/inside",
            body: Some(b"not a command\n"),
        },
    ])
}

/// One box: `bin` is the user's whole `PATH`.
struct BoxFixture {
    tmp: tempfile::TempDir,
    bin: PathBuf,
    env: ProbeEnv,
}

impl BoxFixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).expect("the PATH directory");
        let env = fake_env(tmp.path(), std::slice::from_ref(&bin));
        Self { tmp, bin, env }
    }

    fn root(&self) -> PathBuf {
        root(self.tmp.path())
    }

    /// `<root>/tools/bin/faketool`.
    fn link(&self) -> PathBuf {
        bin_dir(&self.root()).join("faketool")
    }

    /// `<root>/tools/faketool/<version>/`.
    fn version_dir(&self, version: &str) -> PathBuf {
        layout(&self.root()).version_dir("faketool", version)
    }

    /// Every entry left under `<root>/tools/.staging/`.
    fn staging_entries(&self) -> Vec<String> {
        let Ok(read) = std::fs::read_dir(layout(&self.root()).staging()) else {
            return Vec::new();
        };
        read.filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// The version directories under `<root>/tools/faketool/`.
    fn versions(&self) -> Vec<String> {
        let Ok(read) = std::fs::read_dir(layout(&self.root()).agent_dir("faketool")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = read
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// A previous install of [`OLD`] as the archive route leaves it: the tree and the link.
    fn previous_install(&self) {
        let dir = self.version_dir(OLD);
        std::fs::create_dir_all(&dir).expect("the old version directory");
        write_executable(
            &dir.join("faketool"),
            "#!/bin/sh\necho \"faketool v1.0.0\"\n",
        );
        std::fs::create_dir_all(bin_dir(&self.root())).expect("the tools bin");
        std::os::unix::fs::symlink(format!("../faketool/{OLD}/faketool"), self.link())
            .expect("the old link");
    }
}

/// The spec every case probes under: `faketool`, presence only.
fn spec() -> EffectiveSpec {
    test_spec(&[("faketool", &[], "")])
}

/// An entry probed as `faketool`, installed from a release archive on this host's platform.
fn entry() -> ToolEntry {
    serde_json::from_value(json!({
        "probe": "faketool",
        "license": "MIT",
        "latest": {"kind": "github_release", "repo": "example/faketool"},
        "sources": [{
            "kind": "archive",
            "assets": {platform_key(): {"asset": ASSET, "cmd": "faketool"}},
            "checksums": "checksums.txt",
        }],
    }))
    .expect("the entry deserialises")
}

/// The plan the pre-flight would build for `body` served by `server`, published as `sha256`.
fn archive_plan(fixture: &BoxFixture, server: &Fixture, body: &[u8], sha256: &str) -> ToolPlan {
    let root = fixture.root();
    ToolPlan {
        key: "faketool".to_owned(),
        probe: "faketool".to_owned(),
        action: ToolAction::Install,
        installed: None,
        latest: VERSION.to_owned(),
        platform: platform_key(),
        route: ToolRoute::Archive {
            version: VERSION.to_owned(),
            url: server.url(&asset_path()),
            format: ArchiveFormat::TarGz,
            content_length: Some(body.len() as u64),
            sha256: Some(sha256.to_owned()),
            checksums_url: server.url("/release/checksums.txt"),
            cmd: "faketool".to_owned(),
            install_dir: fixture.version_dir(VERSION),
            bin_dir: bin_dir(&root),
            root,
            existing_versions: Vec::new(),
            available_bytes: None,
            need_bytes: None,
            recorded: None,
        },
        license: Some("MIT".to_owned()),
        license_url: None,
        consent: None,
        planned_at: instant(),
    }
}

/// A fixture server serving `body` as the asset, `route` supplying everything but the body.
async fn serving(body: &[u8], route: Route) -> Fixture {
    let server = Fixture::start().await;
    server.route(
        &asset_path(),
        Route {
            status: 200,
            body: body.to_vec(),
            ..route
        },
    );
    server
}

/// Runs the plan to its end, collecting every progress frame; `on_frame` sees each one.
async fn run(
    fixture: &BoxFixture,
    plan: &ToolPlan,
    cancel: &CancellationToken,
    on_frame: &mut (dyn FnMut(&InstallProgress) + Send),
) -> (Result<ToolOutcome, InstallError>, Vec<InstallProgress>) {
    let installer = Installer::new(InstallConfig::new(
        "http://127.0.0.1:9",
        Some(fixture.root()),
    ))
    .expect("an installer");
    let spec = spec();
    let hardware = hardware();
    let entry = entry();
    let job = ToolJob {
        plan,
        entry: &entry,
        box_id: BoxId::new(),
        env: &fixture.env,
        spec: &spec,
        hardware: &hardware,
        htui_version: "0.0.0-test",
        now: instant(),
    };
    let mut frames = Vec::new();
    let mut sink = |frame: InstallProgress| {
        on_frame(&frame);
        frames.push(frame);
    };
    let result = install(&installer, job, &mut sink, cancel).await;
    (result, frames)
}

fn manifest(fixture: &BoxFixture) -> ToolManifest {
    let path = manifest_path(&fixture.root(), "faketool");
    serde_json::from_slice(&std::fs::read(&path).expect("the tool manifest exists"))
        .expect("the tool manifest parses")
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

// ---------------------------------------------------------------------------------------------
// The route
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_archive_install_verifies_unpacks_links_and_the_box_probe_finds_it() {
    let fixture = BoxFixture::new();
    let body = good_archive();
    let server = serving(&body, Route::default()).await;
    let plan = archive_plan(&fixture, &server, &body, &hex(&body));

    let (result, frames) = run(&fixture, &plan, &CancellationToken::new(), &mut |_| {}).await;

    let outcome = result.expect("the route runs to the probe");
    let ToolOutcome::Installed {
        key,
        action,
        tool,
        probe,
        record,
        removed_versions,
        shadowed_by,
        ..
    } = outcome
    else {
        panic!("the probe finds the tool: {outcome:?}");
    };
    assert_eq!(key, "faketool");
    assert_eq!(action, ToolAction::Install);
    assert_eq!(
        PathBuf::from(&tool.path),
        fixture.link(),
        "the box probe finds the tool through htui's link"
    );
    assert!(
        probe.tools.contains(&tool),
        "the whole probe carries the row"
    );
    assert_eq!(shadowed_by, None);
    assert!(removed_versions.is_empty());
    let record = record.expect("the archive route records its download");
    assert_eq!(record.sha256, hex(&body));
    assert!(record.published, "the digest came from checksums.txt");
    assert_eq!(record.archive, server.url(&asset_path()));
    assert_eq!(record.installed_at, instant());

    // The tree is promoted and the link is a relative symlink into it.
    let promoted = fixture.version_dir(VERSION).join("faketool");
    assert!(promoted.is_file(), "the cmd is promoted");
    assert!(fixture.version_dir(VERSION).join("NOTICE").is_file());
    let target = std::fs::read_link(fixture.link()).expect("the link is a symlink");
    assert!(
        target.is_relative(),
        "a relative link: {}",
        target.display()
    );
    assert_eq!(canonical(&fixture.link()), canonical(&promoted));
    assert!(
        fixture.staging_entries().is_empty(),
        "nothing left in staging"
    );

    let phases: Vec<InstallPhase> = frames.iter().map(|frame| frame.phase).collect();
    for phase in [
        InstallPhase::Downloading,
        InstallPhase::Verifying,
        InstallPhase::Unpacking,
        InstallPhase::Probing,
    ] {
        assert!(phases.contains(&phase), "{phase:?} in {phases:?}");
    }
    assert_eq!(phases.last(), Some(&InstallPhase::Probing));

    let manifest = manifest(&fixture);
    let installed = manifest.installed.expect("the install is recorded");
    assert_eq!(installed.route, ARCHIVE_ROUTE);
    assert_eq!(installed.version, VERSION);
    assert_eq!(installed.record.as_ref(), Some(&record));
    let consent = manifest.consent.expect("y accepted the terms");
    assert_eq!(consent.license.as_deref(), Some("MIT"));
    assert_eq!(consent.version, VERSION);
}

#[tokio::test]
async fn a_download_that_does_not_match_checksums_unpacks_nothing_and_links_nothing() {
    let fixture = BoxFixture::new();
    let body = good_archive();
    let server = serving(&body, Route::default()).await;
    let published = "0".repeat(64);
    let plan = archive_plan(&fixture, &server, &body, &published);

    let (result, frames) = run(&fixture, &plan, &CancellationToken::new(), &mut |_| {}).await;

    let error = result.expect_err("a mismatch refuses");
    assert!(
        frames
            .iter()
            .all(|frame| frame.phase != InstallPhase::Unpacking),
        "a mismatch stops before the unpack: {frames:?}"
    );
    assert!(
        matches!(&error, InstallError::DigestMismatch { expected, computed }
            if *expected == published && *computed == hex(&body)),
        "{error:?}"
    );
    assert!(fixture.versions().is_empty(), "nothing promoted");
    assert!(
        std::fs::symlink_metadata(fixture.link()).is_err(),
        "nothing linked"
    );
    assert!(fixture.staging_entries().is_empty(), "nothing unpacked");
    assert!(
        !manifest_path(&fixture.root(), "faketool").exists(),
        "nothing recorded"
    );
}

#[tokio::test]
async fn a_probe_that_misses_the_tool_restores_the_previous_version_and_relinks_it() {
    let fixture = BoxFixture::new();
    fixture.previous_install();
    let body = unfindable_archive();
    let server = serving(&body, Route::default()).await;
    let mut plan = archive_plan(&fixture, &server, &body, &hex(&body));
    plan.action = ToolAction::Update;
    plan.installed = Some(OLD.to_owned());

    let (result, _) = run(&fixture, &plan, &CancellationToken::new(), &mut |_| {}).await;

    let outcome = result.expect("a miss is an outcome, not an error");
    let ToolOutcome::Failed {
        key,
        action,
        reason,
        probe,
        restored,
        record,
    } = outcome
    else {
        panic!("the probe misses the promoted tree: {outcome:?}");
    };
    assert_eq!(key, "faketool");
    assert_eq!(action, ToolAction::Update);
    assert!(reason.contains("faketool"), "{reason}");
    assert_eq!(restored.as_deref(), Some(OLD));
    assert!(record.is_some(), "the download is still recorded");
    assert_eq!(fixture.versions(), [OLD], "the promoted tree is gone");
    assert_eq!(
        canonical(&fixture.link()),
        canonical(&fixture.version_dir(OLD).join("faketool")),
        "the link points at the restored version again"
    );
    let found = probe
        .tools
        .iter()
        .find(|tool| tool.name == "faketool")
        .expect("the second probe describes what is left: the restored version");
    assert_eq!(PathBuf::from(&found.path), fixture.link());
    assert!(
        !manifest_path(&fixture.root(), "faketool").exists(),
        "a failed install records nothing"
    );
}

#[tokio::test]
async fn a_probe_that_misses_without_a_previous_version_leaves_the_tree() {
    let fixture = BoxFixture::new();
    let body = unfindable_archive();
    let server = serving(&body, Route::default()).await;
    let plan = archive_plan(&fixture, &server, &body, &hex(&body));

    let (result, _) = run(&fixture, &plan, &CancellationToken::new(), &mut |_| {}).await;

    let outcome = result.expect("a miss is an outcome, not an error");
    let ToolOutcome::Failed {
        restored, probe, ..
    } = outcome
    else {
        panic!("the probe misses the promoted tree: {outcome:?}");
    };
    assert_eq!(restored, None);
    assert!(probe.tools.iter().all(|tool| tool.name != "faketool"));
    assert_eq!(fixture.versions(), [VERSION], "the tree stays (rule (c))");
}

#[tokio::test]
async fn a_users_own_copy_earlier_on_path_is_reported_as_shadowing() {
    let fixture = BoxFixture::new();
    let own = fixture.bin.join("faketool");
    write_executable(&own, "#!/bin/sh\necho \"faketool v0.9.0\"\n");
    let body = good_archive();
    let server = serving(&body, Route::default()).await;
    let plan = archive_plan(&fixture, &server, &body, &hex(&body));

    let (result, _) = run(&fixture, &plan, &CancellationToken::new(), &mut |_| {}).await;

    let outcome = result.expect("the route runs to the probe");
    let ToolOutcome::Installed {
        tool, shadowed_by, ..
    } = outcome
    else {
        panic!("the probe finds a tool: {outcome:?}");
    };
    assert_eq!(PathBuf::from(&tool.path), own, "the user's copy wins");
    assert_eq!(shadowed_by, Some(own.to_string_lossy().into_owned()));
    assert!(
        fixture.link().exists(),
        "htui's copy is still installed and linked"
    );
}

#[tokio::test]
async fn cancel_mid_download_leaves_no_staging_and_no_link() {
    let fixture = BoxFixture::new();
    let body = good_archive();
    let server = serving(
        &body,
        Route {
            chunk_delay: Duration::from_millis(600),
            ..Route::default()
        },
    )
    .await;
    let plan = archive_plan(&fixture, &server, &body, &hex(&body));

    let cancel = CancellationToken::new();
    let tripping = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            cancel.cancel();
        })
    };
    let (result, frames) = run(&fixture, &plan, &cancel, &mut |_| {}).await;
    tripping.await.expect("the canceller");

    let error = result.expect_err("a tripped token stops the route");
    assert!(matches!(error, InstallError::Cancelled), "{error:?}");
    assert!(
        frames
            .iter()
            .any(|frame| frame.phase == InstallPhase::Downloading),
        "the download had started"
    );
    assert!(
        fixture.staging_entries().is_empty(),
        "{:?}",
        fixture.staging_entries()
    );
    assert!(fixture.versions().is_empty(), "nothing promoted");
    assert!(
        std::fs::symlink_metadata(fixture.link()).is_err(),
        "nothing linked"
    );
}

#[tokio::test]
async fn a_transport_failure_is_transport_with_nothing_left() {
    let fixture = BoxFixture::new();
    let body = good_archive();
    let refused = Fixture::refused().await;
    let server = serving(&body, Route::default()).await;
    let mut plan = archive_plan(&fixture, &server, &body, &hex(&body));
    if let ToolRoute::Archive { url, .. } = &mut plan.route {
        *url = format!("http://{refused}{}", asset_path());
    }

    let (result, _) = run(&fixture, &plan, &CancellationToken::new(), &mut |_| {}).await;

    let error = result.expect_err("nothing listens");
    assert!(
        matches!(error, InstallError::Transport { .. }),
        "a tool route has no registry steps to offer: {error:?}"
    );
    assert!(fixture.staging_entries().is_empty());
    assert!(fixture.versions().is_empty());
}

#[tokio::test]
async fn a_plan_whose_cmd_the_seed_no_longer_names_is_refused_before_any_request() {
    let fixture = BoxFixture::new();
    let body = good_archive();
    let server = serving(&body, Route::default()).await;
    let mut plan = archive_plan(&fixture, &server, &body, &hex(&body));
    if let ToolRoute::Archive { cmd, .. } = &mut plan.route {
        "../../escape".clone_into(cmd);
    }

    let (result, _) = run(&fixture, &plan, &CancellationToken::new(), &mut |_| {}).await;

    let error = result.expect_err("the plan is data and is re-checked");
    assert!(
        matches!(error, InstallError::PlanChanged { .. }),
        "{error:?}"
    );
    assert!(server.lines().is_empty(), "no request was made");
    assert!(fixture.versions().is_empty());
}

/// Runs `plan` and asserts the re-check refused it before the fixture saw any request.
async fn refused_before_any_request(fixture: &BoxFixture, server: &Fixture, plan: &ToolPlan) {
    let (result, _) = run(fixture, plan, &CancellationToken::new(), &mut |_| {}).await;
    let error = result.expect_err("the plan is data and is re-checked");
    assert!(
        matches!(error, InstallError::PlanChanged { .. }),
        "{error:?}"
    );
    assert!(server.lines().is_empty(), "no request was made");
    assert!(fixture.versions().is_empty());
    assert!(std::fs::symlink_metadata(fixture.link()).is_err());
}

#[tokio::test]
async fn an_archive_plan_without_a_published_digest_is_refused_before_any_request() {
    let fixture = BoxFixture::new();
    let body = good_archive();
    let server = serving(&body, Route::default()).await;
    let planned = archive_plan(&fixture, &server, &body, &hex(&body));

    // What comes back through the confirm request is data: no digest at all ...
    let mut wire = serde_json::to_value(&planned).expect("a plan serialises");
    wire["route"]["sha256"] = serde_json::Value::Null;
    let plan: ToolPlan = serde_json::from_value(wire).expect("the plan deserialises");
    assert!(matches!(
        &plan.route,
        ToolRoute::Archive { sha256: None, .. }
    ));
    refused_before_any_request(&fixture, &server, &plan).await;

    // ... or a digest that is not 64 lowercase hex digits.
    for digest in [
        hex(&body).to_ascii_uppercase(),
        "abc".to_owned(),
        String::new(),
    ] {
        let plan = archive_plan(&fixture, &server, &body, &digest);
        refused_before_any_request(&fixture, &server, &plan).await;
    }
}

#[tokio::test]
async fn an_archive_plan_whose_probe_names_another_tool_is_refused_before_any_request() {
    let fixture = BoxFixture::new();
    let body = good_archive();
    let server = serving(&body, Route::default()).await;
    let mut plan = archive_plan(&fixture, &server, &body, &hex(&body));
    "othertool".clone_into(&mut plan.probe);

    refused_before_any_request(&fixture, &server, &plan).await;
}

#[tokio::test]
async fn an_archive_plan_whose_version_is_not_a_plain_version_is_refused_before_any_request() {
    let fixture = BoxFixture::new();
    let body = good_archive();
    let server = serving(&body, Route::default()).await;
    for version in ["-1.2.3", "1.2.3 beta", "1.2.3;x"] {
        let mut plan = archive_plan(&fixture, &server, &body, &hex(&body));
        if let ToolRoute::Archive {
            version: planned, ..
        } = &mut plan.route
        {
            version.clone_into(planned);
        }
        version.clone_into(&mut plan.latest);
        refused_before_any_request(&fixture, &server, &plan).await;
    }
}

// ---------------------------------------------------------------------------------------------
// The box probe's PATH
// ---------------------------------------------------------------------------------------------

/// `faketool` in the user's `bin` and in `<root>/tools/bin`, `onlyours` only in the latter.
fn both_copies(fixture: &BoxFixture) -> (PathBuf, PathBuf) {
    let tools_bin = bin_dir(&fixture.root());
    std::fs::create_dir_all(&tools_bin).expect("the tools bin");
    let own = fixture.bin.join("faketool");
    write_executable(&own, "#!/bin/sh\nexit 0\n");
    write_executable(&tools_bin.join("faketool"), "#!/bin/sh\nexit 0\n");
    let ours = tools_bin.join("onlyours");
    write_executable(&ours, "#!/bin/sh\nexit 0\n");
    (own, ours)
}

async fn probe_paths(env: &ProbeEnv) -> Vec<(String, String)> {
    let spec = test_spec(&[("faketool", &[], ""), ("onlyours", &[], "")]);
    let probe = probe_box(
        BoxId::new(),
        env,
        &hardware(),
        &spec,
        "0.0.0-test",
        instant(),
    )
    .await;
    probe
        .tools
        .into_iter()
        .map(|tool| (tool.name, tool.path))
        .collect()
}

#[tokio::test]
async fn the_box_probe_appends_the_tool_bin_after_the_users_path() {
    let fixture = BoxFixture::new();
    let (own, ours) = both_copies(&fixture);

    let found = probe_paths(&fixture.env).await;

    assert_eq!(
        found,
        [
            ("faketool".to_owned(), own.to_string_lossy().into_owned()),
            ("onlyours".to_owned(), ours.to_string_lossy().into_owned()),
        ],
        "the user's PATH first, then <root>/tools/bin"
    );
}

#[tokio::test]
async fn without_a_root_the_path_is_unchanged() {
    let fixture = BoxFixture::new();
    let (own, _) = both_copies(&fixture);
    let mut env = fixture.env.clone();
    env.vars.remove(INSTALL_ROOT_VAR);

    let found = probe_paths(&env).await;

    assert_eq!(
        found,
        [("faketool".to_owned(), own.to_string_lossy().into_owned())],
        "no install root, no tools bin"
    );
}
