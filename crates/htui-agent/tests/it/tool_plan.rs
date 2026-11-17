//! The tool pre-flight and the latest-version read (plan MOD-179 M1 T2): one GET of the release,
//! one GET of its checksums and one `HEAD` of the asset, against `tool_support`'s fixture
//! server, and every refusal before consent.
//!
//! Every case runs offline: the latest reads go to the fixture's loopback address through the
//! installer's configurable bases, the managers and the installed tool are `/bin/sh` fakes on a
//! `PATH` made of one temporary directory, and the install root is under the same `tempdir`.
#![cfg(unix)]

use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use htui_agent::box_probe::spec::EffectiveSpec;
use htui_agent::install::tool::latest::{Latest, read};
use htui_agent::install::tool::{
    LatestRead, Manager, ToolAction, ToolEntry, ToolInstallRecord, ToolManifest, ToolPlan,
    ToolPlanRequest, ToolRoute, manifest_path, plan,
};
use htui_agent::install::{ArchiveFormat, InstallConfig, Installer, PlanError};
use htui_agent::probe::{ProbeEnv, platform_key};
use serde_json::{Value, json};

use crate::tool_support::{Fixture, Route, fake_env, root, test_spec};
use crate::write_executable::write_executable;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// The asset this host's platform is served by in the archive cases.
const ASSET: &str = "faketool_host.tar.gz";

/// A digest the checksums file lists for [`ASSET`].
const ASSET_SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// A wheel's digest, as the PyPI document lists it.
const WHEEL_SHA: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

fn instant() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 17, 9, 30, 0)
        .single()
        .expect("a valid instant")
}

/// One box: a `bin` directory on `PATH` holding the named fakes, and the install root.
struct BoxFixture {
    _tmp: tempfile::TempDir,
    bin: PathBuf,
    root: PathBuf,
    env: ProbeEnv,
}

impl BoxFixture {
    /// A box whose `PATH` holds a presence-only fake for each of `managers`, and `faketool`
    /// printing `faketool v<version>` when `installed` names a version.
    fn new(managers: &[&str], installed: Option<&str>) -> Self {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).expect("the PATH directory");
        for manager in managers {
            write_executable(&bin.join(manager), "#!/bin/sh\nexit 0\n");
        }
        if let Some(version) = installed {
            write_executable(
                &bin.join("faketool"),
                format!("#!/bin/sh\necho \"faketool v{version}\"\n"),
            );
        }
        let env = fake_env(tmp.path(), std::slice::from_ref(&bin));
        let root = root(tmp.path());
        Self {
            _tmp: tmp,
            bin,
            root,
            env,
        }
    }
}

/// The spec every case probes under: the tool, versioned, and the four managers, presence-only.
fn spec() -> EffectiveSpec {
    test_spec(&[
        ("faketool", &["--version"], r"^faketool v(\S+)"),
        ("brew", &[], ""),
        ("scoop", &[], ""),
        ("mise", &[], ""),
        ("uv", &[], ""),
    ])
}

/// An entry probed as `faketool`, read from `latest`, installed from `sources`.
fn entry(latest: Value, sources: Value) -> ToolEntry {
    serde_json::from_value(json!({
        "probe": "faketool",
        "license": "Apache-2.0",
        "latest": latest,
        "sources": sources,
    }))
    .expect("the entry deserialises")
}

fn github() -> Value {
    json!({"kind": "github_release", "repo": "owner/faketool"})
}

fn pypi() -> Value {
    json!({"kind": "pypi", "package": "faketool-py"})
}

/// The archive source, serving this host's platform with [`ASSET`].
fn archive_source() -> Value {
    json!({
        "kind": "archive",
        "assets": {platform_key(): {"asset": ASSET, "cmd": "faketool"}},
        "checksums": "checksums.txt",
        "disk_factor": 7
    })
}

/// Scripts the release `v<version>` with [`ASSET`] and its checksums file, listing `listed`.
fn release(fixture: &Fixture, version: &str, checksums: &str) {
    fixture.route(
        "/repos/owner/faketool/releases/latest",
        Route::json(&json!({
            "tag_name": format!("v{version}"),
            "assets": [
                {"name": ASSET, "browser_download_url": fixture.url(&format!("/dl/{ASSET}"))},
                {"name": "other.zip", "browser_download_url": fixture.url("/dl/other.zip")},
                {"name": "checksums.txt", "browser_download_url": fixture.url("/dl/checksums.txt")},
            ],
        })),
    );
    fixture.route("/dl/checksums.txt", Route::ok(checksums.to_owned()));
    fixture.route(
        &format!("/dl/{ASSET}"),
        Route {
            status: 200,
            headers: vec![("content-length".to_owned(), "12345".to_owned())],
            ..Route::default()
        },
    );
}

/// Scripts the PyPI project at `version`, with one `py3-none-any` wheel and an sdist.
fn pypi_project(fixture: &Fixture, version: &str) {
    fixture.route(
        "/pypi/faketool-py/json",
        Route::json(&json!({
            "info": {"version": version},
            "urls": [
                {
                    "filename": format!("faketool_py-{version}-py3-none-any.whl"),
                    "packagetype": "bdist_wheel",
                    "digests": {"sha256": WHEEL_SHA},
                },
                {
                    "filename": format!("faketool_py-{version}.tar.gz"),
                    "packagetype": "sdist",
                    "digests": {"sha256": ASSET_SHA},
                },
            ],
        })),
    );
}

fn installer(fixture_base: &str, root: &Path) -> Installer {
    Installer::new(InstallConfig {
        github_api_base: fixture_base.to_owned(),
        pypi_base: fixture_base.to_owned(),
        root_override: Some(root.to_path_buf()),
        disk_override: Some(u64::MAX / 2),
        ..InstallConfig::default()
    })
    .expect("the installer builds")
}

async fn plan_for(
    installer: &Installer,
    entry: &ToolEntry,
    boxed: &BoxFixture,
) -> Result<ToolPlan, PlanError> {
    let spec = spec();
    plan(
        installer,
        ToolPlanRequest {
            key: "faketool",
            entry,
            spec: &spec,
            env: &boxed.env,
            now: instant(),
        },
    )
    .await
}

/// Records an install of `version` through `route` in the tool manifest.
async fn record(root: &Path, route: &str, version: &str) {
    ToolManifest {
        consent: None,
        installed: Some(ToolInstallRecord {
            route: route.to_owned(),
            version: version.to_owned(),
            record: None,
            installed_at: instant(),
        }),
    }
    .store(&manifest_path(root, "faketool"))
    .await
    .expect("the manifest is written");
}

// ---------------------------------------------------------------------------------------------
// The archive route
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_release_plan_names_the_asset_its_checksum_digest_and_size() {
    let fixture = Fixture::start().await;
    release(
        &fixture,
        "1.4.0",
        &format!("{}  other.zip\n{ASSET_SHA}  {ASSET}\n", "a".repeat(64)),
    );
    let boxed = BoxFixture::new(&[], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(github(), json!([archive_source()]));

    let plan = plan_for(&installer, &entry, &boxed)
        .await
        .expect("the release plans");

    assert_eq!(plan.action, ToolAction::Install);
    assert_eq!(plan.latest, "1.4.0");
    assert_eq!(plan.installed, None);
    assert_eq!(plan.platform, platform_key());
    let ToolRoute::Archive {
        version,
        url,
        format,
        content_length,
        sha256,
        checksums_url,
        cmd,
        root,
        install_dir,
        bin_dir,
        need_bytes,
        ..
    } = &plan.route
    else {
        panic!("an archive route: {:?}", plan.route);
    };
    assert_eq!(version, "1.4.0");
    assert_eq!(url, &fixture.url(&format!("/dl/{ASSET}")));
    assert_eq!(*format, ArchiveFormat::TarGz);
    assert_eq!(*content_length, Some(12345));
    assert_eq!(sha256.as_deref(), Some(ASSET_SHA));
    assert_eq!(checksums_url, &fixture.url("/dl/checksums.txt"));
    assert_eq!(cmd, "faketool");
    assert_eq!(root, &boxed.root);
    assert_eq!(install_dir, &boxed.root.join("tools/faketool/1.4.0"));
    assert_eq!(bin_dir, &boxed.root.join("tools/bin"));
    // The seed's disk factor (7) outranks the installer's (4).
    assert_eq!(*need_bytes, Some(12345 * 7));

    assert_eq!(
        fixture.lines(),
        vec![
            "GET /repos/owner/faketool/releases/latest".to_owned(),
            "GET /dl/checksums.txt".to_owned(),
            format!("HEAD /dl/{ASSET}"),
        ],
        "one GET of the release, one of its checksums, one HEAD of the asset, and no asset GET",
    );
}

#[tokio::test]
async fn a_checksums_file_without_the_asset_is_refused_before_consent() {
    let fixture = Fixture::start().await;
    release(&fixture, "1.4.0", &format!("{ASSET_SHA}  other.zip\n"));
    let boxed = BoxFixture::new(&[], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(github(), json!([archive_source()]));

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("no digest, no plan");

    assert!(
        matches!(&refused, PlanError::NoDigest { asset, .. } if asset == ASSET),
        "{refused:?}"
    );
    assert!(
        !fixture.lines().iter().any(|line| line.starts_with("HEAD")),
        "refused before the HEAD: {:?}",
        fixture.lines()
    );
}

#[tokio::test]
async fn an_archive_with_no_release_asset_for_this_platform_is_no_asset() {
    let fixture = Fixture::start().await;
    fixture.route(
        "/repos/owner/faketool/releases/latest",
        Route::json(&json!({"tag_name": "v1.4.0", "assets": []})),
    );
    let boxed = BoxFixture::new(&[], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(github(), json!([archive_source()]));

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("no asset, no plan");

    assert!(
        matches!(&refused, PlanError::NoAsset { version, .. } if version == "1.4.0"),
        "{refused:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Route selection
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_box_manager_wins_over_the_archive() {
    let fixture = Fixture::start().await;
    release(&fixture, "1.4.0", &format!("{ASSET_SHA}  {ASSET}\n"));
    let boxed = BoxFixture::new(&["brew"], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(
        github(),
        json!([
            {"kind": "brew_cask", "cask": "owner/tap/faketool"},
            archive_source(),
        ]),
    );

    let plan = plan_for(&installer, &entry, &boxed)
        .await
        .expect("the manager plans");

    let brew = boxed.bin.join("brew");
    let program = brew.to_string_lossy().into_owned();
    assert_eq!(
        plan.route,
        ToolRoute::Manager {
            manager: Manager::Brew,
            program: brew,
            steps: vec![vec![
                program,
                "install".to_owned(),
                "--cask".to_owned(),
                "owner/tap/faketool".to_owned(),
            ]],
            version: None,
            index_digest: None,
        }
    );
    assert_eq!(
        fixture.lines(),
        vec!["GET /repos/owner/faketool/releases/latest".to_owned()],
        "a manager route reads the release and fetches nothing else",
    );
}

#[tokio::test]
async fn without_a_manager_or_an_asset_there_is_no_route_and_it_says_which_managers_would_serve() {
    let fixture = Fixture::start().await;
    release(&fixture, "1.4.0", &format!("{ASSET_SHA}  {ASSET}\n"));
    let boxed = BoxFixture::new(&[], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(
        github(),
        json!([
            {"kind": "brew_cask", "cask": "owner/tap/faketool"},
            {"kind": "scoop_bucket", "bucket": "b", "url": "https://example.invalid/b", "app": "faketool"},
            {"kind": "mise_github", "repo": "owner/faketool"},
            {
                "kind": "archive",
                "assets": {"plan9-mips": {"asset": ASSET, "cmd": "faketool"}},
                "checksums": "checksums.txt"
            },
        ]),
    );

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("nothing installs it here");

    let PlanError::NoRoute {
        key,
        platform,
        wants,
    } = &refused
    else {
        panic!("no route: {refused:?}");
    };
    assert_eq!(key, "faketool");
    assert_eq!(platform, &platform_key());
    let expected: Vec<String> = [Manager::Brew, Manager::Scoop, Manager::Mise]
        .into_iter()
        .filter(|manager| manager.serves(&platform_key()))
        .map(|manager| manager.as_str().to_owned())
        .collect();
    assert_eq!(wants, &expected);
    assert!(
        refused.to_string().contains("mise"),
        "the sentence names a manager that would serve: {refused}"
    );
}

#[tokio::test]
async fn a_pypi_plan_pins_the_latest_and_names_the_wheel_digest() {
    let fixture = Fixture::start().await;
    pypi_project(&fixture, "2.1.0");
    let boxed = BoxFixture::new(&["uv", "mise"], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(
        pypi(),
        json!([
            {"kind": "uv_tool", "package": "faketool-py"},
            {"kind": "mise_pipx", "package": "faketool-py"},
        ]),
    );

    let plan = plan_for(&installer, &entry, &boxed)
        .await
        .expect("the uv route plans");

    let uv = boxed.bin.join("uv");
    assert_eq!(plan.latest, "2.1.0");
    assert_eq!(
        plan.route,
        ToolRoute::Manager {
            manager: Manager::Uv,
            program: uv.clone(),
            steps: vec![vec![
                uv.to_string_lossy().into_owned(),
                "tool".to_owned(),
                "install".to_owned(),
                "faketool-py==2.1.0".to_owned(),
            ]],
            version: Some("2.1.0".to_owned()),
            index_digest: Some((
                "faketool_py-2.1.0-py3-none-any.whl".to_owned(),
                WHEEL_SHA.to_owned()
            )),
        }
    );
    assert_eq!(
        fixture.lines(),
        vec!["GET /pypi/faketool-py/json".to_owned()]
    );
}

// ---------------------------------------------------------------------------------------------
// The action (plan D7)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_tool_already_at_latest_is_current() {
    let fixture = Fixture::start().await;
    pypi_project(&fixture, "2.1.0");
    let boxed = BoxFixture::new(&["uv"], Some("2.1.0"));
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(
        pypi(),
        json!([{"kind": "uv_tool", "package": "faketool-py"}]),
    );

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("nothing to do");

    assert_eq!(
        refused,
        PlanError::Current {
            key: "faketool".to_owned(),
            version: "2.1.0".to_owned(),
        }
    );
}

#[tokio::test]
async fn a_tool_htui_did_not_install_is_not_ours() {
    let fixture = Fixture::start().await;
    pypi_project(&fixture, "2.1.0");
    let boxed = BoxFixture::new(&["uv"], Some("2.0.0"));
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(
        pypi(),
        json!([{"kind": "uv_tool", "package": "faketool-py"}]),
    );

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("not htui's to update");

    assert_eq!(
        refused,
        PlanError::NotOurs {
            key: "faketool".to_owned(),
            path: boxed.bin.join("faketool"),
        }
    );
}

#[tokio::test]
async fn an_older_recorded_tool_plans_an_update_through_its_recorded_route() {
    let fixture = Fixture::start().await;
    pypi_project(&fixture, "2.1.0");
    let boxed = BoxFixture::new(&["uv", "mise"], Some("2.0.0"));
    record(&boxed.root, "mise", "2.0.0").await;
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(
        pypi(),
        json!([
            {"kind": "uv_tool", "package": "faketool-py"},
            {"kind": "mise_pipx", "package": "faketool-py"},
        ]),
    );

    let plan = plan_for(&installer, &entry, &boxed)
        .await
        .expect("the update plans");

    assert_eq!(plan.action, ToolAction::Update);
    assert_eq!(plan.installed.as_deref(), Some("2.0.0"));
    let mise = boxed.bin.join("mise");
    let ToolRoute::Manager { manager, steps, .. } = &plan.route else {
        panic!("a manager route: {:?}", plan.route);
    };
    assert_eq!(*manager, Manager::Mise, "the recorded route, not the first");
    assert_eq!(
        steps,
        &vec![vec![
            mise.to_string_lossy().into_owned(),
            "use".to_owned(),
            "-g".to_owned(),
            "pipx:faketool-py@2.1.0".to_owned(),
        ]]
    );
}

#[tokio::test]
async fn a_users_older_copy_shadowing_htuis_current_archive_install_is_current() {
    let fixture = Fixture::start().await;
    release(&fixture, "1.4.0", &format!("{ASSET_SHA}  {ASSET}\n"));
    // The user's own 1.0.0 is earlier on PATH than htui's link to the 1.4.0 it installed.
    let boxed = BoxFixture::new(&[], Some("1.0.0"));
    let tools_bin = boxed.root.join("tools/bin");
    std::fs::create_dir_all(&tools_bin).expect("the tools bin");
    write_executable(
        &tools_bin.join("faketool"),
        "#!/bin/sh\necho \"faketool v1.4.0\"\n",
    );
    record(&boxed.root, "archive", "1.4.0").await;
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(github(), json!([archive_source()]));

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("htui's own copy is already the latest");

    assert_eq!(
        refused,
        PlanError::Current {
            key: "faketool".to_owned(),
            version: "1.4.0".to_owned(),
        },
        "a shadowed install at latest is not an update offered forever"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_dangling_htui_link_beside_a_users_older_copy_still_offers_the_update() {
    let fixture = Fixture::start().await;
    release(&fixture, "1.4.0", &format!("{ASSET_SHA}  {ASSET}\n"));
    // htui's 1.4.0 tree is gone and its link dangles; the probe finds the user's 1.0.0.
    let boxed = BoxFixture::new(&[], Some("1.0.0"));
    let tools_bin = boxed.root.join("tools/bin");
    std::fs::create_dir_all(&tools_bin).expect("the tools bin");
    std::os::unix::fs::symlink("../faketool/1.4.0/faketool", tools_bin.join("faketool"))
        .expect("the dangling link");
    record(&boxed.root, "archive", "1.4.0").await;
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(github(), json!([archive_source()]));

    let plan = plan_for(&installer, &entry, &boxed)
        .await
        .expect("a dangling link is not htui's install, so the repair is planned");

    assert_eq!(
        plan.action,
        ToolAction::Update,
        "a dangling link must not read as a current install"
    );
}

#[tokio::test]
async fn a_checksums_file_that_cannot_be_read_names_it_and_why() {
    let fixture = Fixture::start().await;
    release(&fixture, "1.4.0", "");
    fixture.route(
        "/dl/checksums.txt",
        Route {
            status: 500,
            ..Route::default()
        },
    );
    let boxed = BoxFixture::new(&[], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(github(), json!([archive_source()]));

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("no digest, no plan");

    let checksums = fixture.url("/dl/checksums.txt");
    assert!(
        matches!(&refused, PlanError::ChecksumsUnread { url, message }
            if *url == checksums && message.contains("500")),
        "{refused:?}"
    );
    let text = refused.to_string();
    assert!(
        text.contains(&checksums) && !text.contains("latest"),
        "{text}"
    );
}

#[tokio::test]
async fn a_recorded_route_whose_manager_is_gone_is_no_route() {
    let fixture = Fixture::start().await;
    pypi_project(&fixture, "2.1.0");
    let boxed = BoxFixture::new(&["uv"], Some("2.0.0"));
    record(&boxed.root, "mise", "2.0.0").await;
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(
        pypi(),
        json!([
            {"kind": "uv_tool", "package": "faketool-py"},
            {"kind": "mise_pipx", "package": "faketool-py"},
        ]),
    );

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("the recorded manager is not on the box");

    assert!(
        matches!(&refused, PlanError::NoRoute { wants, .. } if wants == &vec!["mise".to_owned()]),
        "{refused:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Refusals before the network, and the read itself
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_probe_key_the_spec_does_not_run_is_no_probe_and_reads_nothing() {
    let fixture = Fixture::start().await;
    let boxed = BoxFixture::new(&["uv"], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let mut entry = entry(
        pypi(),
        json!([{"kind": "uv_tool", "package": "faketool-py"}]),
    );
    entry.probe = "unprobed".to_owned();

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("nothing could judge the install");

    assert!(
        matches!(&refused, PlanError::NoProbe { probe, .. } if probe == "unprobed"),
        "{refused:?}"
    );
    assert!(fixture.lines().is_empty(), "{:?}", fixture.lines());
}

#[tokio::test]
async fn a_failed_latest_read_is_latest_unknown() {
    let refused_port = Fixture::refused().await;
    let boxed = BoxFixture::new(&["uv"], None);
    let installer = installer(&format!("http://{refused_port}"), &boxed.root);
    let entry = entry(
        pypi(),
        json!([{"kind": "uv_tool", "package": "faketool-py"}]),
    );

    let refused = plan_for(&installer, &entry, &boxed)
        .await
        .expect_err("no latest, no plan");

    assert!(
        matches!(&refused, PlanError::LatestUnknown { key, .. } if key == "faketool"),
        "{refused:?}"
    );
}

#[tokio::test]
async fn the_latest_read_strips_the_tag_and_lists_the_assets() {
    let fixture = Fixture::start().await;
    release(&fixture, "1.4.0", "");
    let installer = installer(&fixture.base(), Path::new("/nonexistent"));

    let latest: Latest = read(
        &installer,
        &LatestRead::GithubRelease {
            repo: "owner/faketool".to_owned(),
        },
    )
    .await
    .expect("the release reads");

    assert_eq!(latest.version, "1.4.0");
    assert_eq!(
        latest.assets.get(ASSET),
        Some(&fixture.url(&format!("/dl/{ASSET}")))
    );
    assert_eq!(latest.assets.len(), 3);
    assert_eq!(latest.wheel_digest, None);
}

#[tokio::test]
async fn a_pypi_release_with_two_universal_wheels_names_no_digest() {
    let fixture = Fixture::start().await;
    let wheel = |name: &str| json!({"filename": name, "packagetype": "bdist_wheel", "digests": {"sha256": WHEEL_SHA}});
    fixture.route(
        "/pypi/faketool-py/json",
        Route::json(&json!({
            "info": {"version": "2.1.0"},
            "urls": [
                wheel("faketool_py-2.1.0-py3-none-any.whl"),
                wheel("faketool_py-2.1.0-1-py3-none-any.whl"),
            ],
        })),
    );
    let installer = installer(&fixture.base(), Path::new("/nonexistent"));

    let latest = read(
        &installer,
        &LatestRead::Pypi {
            package: "faketool-py".to_owned(),
        },
    )
    .await
    .expect("the project reads");

    assert_eq!(latest.version, "2.1.0");
    assert_eq!(latest.wheel_digest, None, "two candidates name no digest");
}

// ---------------------------------------------------------------------------------------------
// Consent
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_consent_lines_show_every_argv_verbatim_and_the_licence() {
    let fixture = Fixture::start().await;
    pypi_project(&fixture, "2.1.0");
    let boxed = BoxFixture::new(&["uv"], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(
        pypi(),
        json!([{"kind": "uv_tool", "package": "faketool-py", "python": "3.13", "extras": ["mcp"]}]),
    );

    let plan = plan_for(&installer, &entry, &boxed)
        .await
        .expect("the uv route plans");
    let lines = plan.consent_lines();

    let uv = boxed.bin.join("uv");
    let expected_run = format!(
        "run     {} tool install -p 3.13 faketool-py[mcp]==2.1.0",
        uv.display()
    );
    assert_eq!(
        lines[0],
        format!("install faketool 2.1.0 ({})", platform_key())
    );
    assert!(lines.contains(&expected_run), "{lines:#?}");
    assert!(
        lines.contains(&"licence Apache-2.0 — y accepts these terms".to_owned()),
        "{lines:#?}"
    );
    assert!(
        lines.iter().any(|line| line.starts_with("digest")
            && line.contains("no pinned digest: uv checks its own index")
            && line.contains(WHEEL_SHA)),
        "{lines:#?}"
    );
    assert!(
        lines.contains(&"outside htui: uv changes its own state".to_owned()),
        "{lines:#?}"
    );
}

#[tokio::test]
async fn the_archive_consent_lines_say_from_into_and_the_published_digest() {
    let fixture = Fixture::start().await;
    release(&fixture, "1.4.0", &format!("{ASSET_SHA}  {ASSET}\n"));
    let boxed = BoxFixture::new(&[], None);
    let installer = installer(&fixture.base(), &boxed.root);
    let entry = entry(github(), json!([archive_source()]));

    let plan = plan_for(&installer, &entry, &boxed)
        .await
        .expect("the release plans");
    let lines = plan.consent_lines();

    assert!(
        lines.contains(&format!(
            "from    {} — 12.1 KB",
            fixture.url(&format!("/dl/{ASSET}"))
        )),
        "{lines:#?}"
    );
    assert!(
        lines.contains(&format!(
            "into    {}",
            boxed.root.join("tools/faketool/1.4.0").display()
        )),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("digest") && line.contains(ASSET_SHA)),
        "{lines:#?}"
    );
    assert!(
        !lines.iter().any(|line| line.starts_with("run")),
        "{lines:#?}"
    );
}

#[tokio::test]
async fn a_tool_plan_round_trips_through_serde() {
    let fixture = Fixture::start().await;
    release(&fixture, "1.4.0", &format!("{ASSET_SHA}  {ASSET}\n"));
    pypi_project(&fixture, "2.1.0");
    let boxed = BoxFixture::new(&["uv"], None);
    let installer = installer(&fixture.base(), &boxed.root);

    for entry in [
        entry(github(), json!([archive_source()])),
        entry(
            pypi(),
            json!([{"kind": "uv_tool", "package": "faketool-py"}]),
        ),
    ] {
        let plan = plan_for(&installer, &entry, &boxed)
            .await
            .expect("the tool plans");
        let wire = serde_json::to_string(&plan).expect("the plan serialises");
        let back: ToolPlan = serde_json::from_str(&wire).expect("the plan deserialises");
        assert_eq!(back, plan);
    }
}
