//! The manager routes (plan MOD-179 M1 T3): fake managers on a fake `PATH` run exactly the planned
//! argv, and the box probe, not the installer, says whether the tool is there (`R-AGT-6`).
//!
//! Every manager here is a `/bin/sh` script written with `write_executable`. It appends its argv to
//! a log, one line per run with each word followed by `|`, and, from a child `/bin/sh` of its own,
//! writes a fake tool that prints a version. Real time only: these cases spawn real children, and
//! paused time would fire the command timeout beside them instantly.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use htui_agent::box_probe::spec::EffectiveSpec;
use htui_agent::install::tool::{
    ToolAction, ToolEntry, ToolJob, ToolManifest, ToolOutcome, ToolPlan, ToolRoute, ToolSource,
    install, manifest_path, steps,
};
use htui_agent::install::{InstallConfig, InstallError, InstallPhase, InstallProgress, Installer};
use htui_agent::probe::{ProbeEnv, platform_key};
use htui_core::model::BoxId;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::tool_support::{fake_env, hardware, root, test_spec};
use crate::write_executable::write_executable;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// The version every fake manager installs.
const VERSION: &str = "1.2.3";

fn instant() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 17, 9, 30, 0)
        .single()
        .expect("a valid instant")
}

/// One box: `bin` is its whole `PATH`; `elsewhere` is a directory off it; the log sits beside both.
struct BoxFixture {
    tmp: tempfile::TempDir,
    bin: PathBuf,
    elsewhere: PathBuf,
    log: PathBuf,
    env: ProbeEnv,
}

impl BoxFixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let bin = tmp.path().join("bin");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&bin).expect("the PATH directory");
        std::fs::create_dir_all(&elsewhere).expect("the off-PATH directory");
        let env = fake_env(tmp.path(), std::slice::from_ref(&bin));
        let log = tmp.path().join("argv.log");
        Self {
            tmp,
            bin,
            elsewhere,
            log,
            env,
        }
    }

    fn root(&self) -> PathBuf {
        root(self.tmp.path())
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    /// A manager called `name` in `dir` that logs its argv and its working directory, runs `body`,
    /// and exits with what `body` left.
    fn manager_in(&self, dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        let log = self.log.display();
        let cwd_log = self.tmp.path().join("cwd.log");
        let cwd_log = cwd_log.display();
        write_executable(
            &path,
            format!(
                "#!/bin/sh\nfor word in \"$0\" \"$@\"; do printf '%s|' \"$word\" >> '{log}'; done\n\
                 printf '\\n' >> '{log}'\npwd >> '{cwd_log}'\n{body}\n"
            ),
        );
        path
    }

    /// A manager on `PATH` that installs `faketool` printing [`VERSION`] into `into`.
    fn installing_manager(&self, name: &str, into: &Path) -> PathBuf {
        let tool = into.join("faketool");
        let body = format!(
            "/bin/sh -c 'printf \"#!/bin/sh\\necho \\\"faketool v{VERSION}\\\"\\n\" > \"$1\" && \
             /bin/chmod 755 \"$1\"' sh '{}'\nexit 0",
            tool.display()
        );
        self.manager_in(&self.bin, name, &body)
    }

    /// Every logged run, one argv per entry.
    fn runs(&self) -> Vec<Vec<String>> {
        let Ok(text) = std::fs::read_to_string(&self.log) else {
            return Vec::new();
        };
        text.lines()
            .map(|line| {
                line.split_terminator('|')
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn cwds(&self) -> Vec<String> {
        std::fs::read_to_string(self.tmp.path().join("cwd.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

/// The spec every case probes under: the tool, versioned, and the managers, presence-only.
fn spec() -> EffectiveSpec {
    test_spec(&[
        ("faketool", &["--version"], r"^faketool v(\S+)"),
        ("brew", &[], ""),
        ("scoop", &[], ""),
        ("mise", &[], ""),
        ("uv", &[], ""),
    ])
}

fn uv_source() -> Value {
    json!({"kind": "uv_tool", "package": "faketool-py", "python": "3.13", "extras": ["mcp"]})
}

fn scoop_source() -> Value {
    json!({
        "kind": "scoop_bucket",
        "bucket": "fakebucket",
        "url": "https://example.invalid/fakebucket",
        "app": "faketool"
    })
}

/// An entry probed as `faketool`, installed from `sources`.
fn entry(sources: Value) -> ToolEntry {
    serde_json::from_value(json!({
        "probe": "faketool",
        "license": "Apache-2.0",
        "latest": {"kind": "pypi", "package": "faketool-py"},
        "sources": sources,
    }))
    .expect("the entry deserialises")
}

/// The plan the pre-flight would build for `source` run by `program`.
fn manager_plan(program: &Path, source: &Value) -> ToolPlan {
    let source: ToolSource = serde_json::from_value(source.clone()).expect("a source");
    let manager = source.manager().expect("a manager source");
    let version = matches!(
        source,
        ToolSource::UvTool { .. } | ToolSource::MiseGithub { .. } | ToolSource::MisePipx { .. }
    )
    .then(|| VERSION.to_owned());
    ToolPlan {
        key: "faketool".to_owned(),
        probe: "faketool".to_owned(),
        action: ToolAction::Install,
        installed: None,
        latest: VERSION.to_owned(),
        platform: platform_key(),
        route: ToolRoute::Manager {
            manager,
            program: program.to_path_buf(),
            steps: steps(program, &source, ToolAction::Install, version.as_deref())
                .expect("a manager source has steps"),
            version,
            index_digest: None,
        },
        license: Some("Apache-2.0".to_owned()),
        license_url: None,
        consent: None,
        planned_at: instant(),
    }
}

fn planned_steps(plan: &ToolPlan) -> Vec<Vec<String>> {
    match &plan.route {
        ToolRoute::Manager { steps, .. } => steps.clone(),
        ToolRoute::Archive { .. } => panic!("a manager plan"),
    }
}

fn installer(fixture: &BoxFixture, command_timeout: Duration) -> Installer {
    Installer::new(InstallConfig {
        command_timeout,
        ..InstallConfig::new("http://127.0.0.1:9", Some(fixture.root()))
    })
    .expect("an installer")
}

/// Runs the plan to its end, collecting every progress frame.
async fn run(
    fixture: &BoxFixture,
    plan: &ToolPlan,
    entry: &ToolEntry,
    cancel: &CancellationToken,
) -> (Result<ToolOutcome, InstallError>, Vec<InstallProgress>) {
    run_with(fixture, plan, entry, cancel, Duration::from_secs(60)).await
}

async fn run_with(
    fixture: &BoxFixture,
    plan: &ToolPlan,
    entry: &ToolEntry,
    cancel: &CancellationToken,
    command_timeout: Duration,
) -> (Result<ToolOutcome, InstallError>, Vec<InstallProgress>) {
    let installer = installer(fixture, command_timeout);
    let spec = spec();
    let hardware = hardware();
    let job = ToolJob {
        plan,
        entry,
        box_id: BoxId::new(),
        env: &fixture.env,
        spec: &spec,
        hardware: &hardware,
        htui_version: "0.0.0-test",
        now: instant(),
    };
    let mut frames = Vec::new();
    let mut sink = |frame: InstallProgress| frames.push(frame);
    let result = install(&installer, job, &mut sink, cancel).await;
    (result, frames)
}

fn manifest(fixture: &BoxFixture) -> ToolManifest {
    let path = manifest_path(&fixture.root(), "faketool");
    serde_json::from_slice(&std::fs::read(&path).expect("the tool manifest exists"))
        .expect("the tool manifest parses")
}

fn manifest_absent(fixture: &BoxFixture) -> bool {
    !manifest_path(&fixture.root(), "faketool").exists()
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_uv_install_runs_the_planned_argv_and_the_box_probe_reports_the_tool() {
    let fixture = BoxFixture::new();
    let uv = fixture.installing_manager("uv", &fixture.bin);
    let plan = manager_plan(&uv, &uv_source());
    let entry = entry(json!([uv_source()]));

    let (result, frames) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;

    let outcome = result.expect("the route runs to the probe");
    assert_eq!(fixture.runs(), planned_steps(&plan));
    assert_eq!(
        planned_steps(&plan)[0][1..],
        ["tool", "install", "-p", "3.13", "faketool-py[mcp]==1.2.3"]
    );
    assert_eq!(
        fixture.cwds(),
        [fixture.home().display().to_string()],
        "a manager runs in the box's home, never a repo"
    );
    let ToolOutcome::Installed {
        key,
        action,
        version,
        tool,
        probe,
        record,
        shadowed_by,
        ..
    } = outcome
    else {
        panic!("the probe finds the tool: {outcome:?}");
    };
    assert_eq!(key, "faketool");
    assert_eq!(action, ToolAction::Install);
    assert_eq!(version, VERSION);
    assert_eq!(tool.version, VERSION);
    assert!(
        probe.tools.contains(&tool),
        "the whole probe carries the row"
    );
    assert!(record.is_none() && shadowed_by.is_none());
    assert_eq!(
        frames.last().map(|frame| frame.phase),
        Some(InstallPhase::Probing)
    );

    let manifest = manifest(&fixture);
    let installed = manifest.installed.expect("the install is recorded");
    assert_eq!(installed.route, "uv");
    assert_eq!(installed.version, VERSION);
    assert_eq!(installed.installed_at, instant());
    let consent = manifest.consent.expect("y accepted the terms");
    assert_eq!(consent.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(consent.version, VERSION);
}

#[tokio::test]
async fn a_scoop_route_runs_bucket_add_then_install_in_order_with_running_frames() {
    let fixture = BoxFixture::new();
    let scoop = fixture.installing_manager("scoop", &fixture.bin);
    let plan = manager_plan(&scoop, &scoop_source());
    let entry = entry(json!([scoop_source()]));

    let (result, frames) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;

    assert!(
        matches!(result, Ok(ToolOutcome::Installed { .. })),
        "{result:?}"
    );
    let runs = fixture.runs();
    assert_eq!(runs, planned_steps(&plan));
    assert_eq!(
        runs[0][1..],
        [
            "bucket",
            "add",
            "fakebucket",
            "https://example.invalid/fakebucket"
        ]
    );
    assert_eq!(runs[1][1..], ["install", "fakebucket/faketool"]);
    let running: Vec<(u64, Option<u64>)> = frames
        .iter()
        .filter(|frame| frame.phase == InstallPhase::Running)
        .map(|frame| (frame.done, frame.total))
        .collect();
    assert_eq!(running, [(0, Some(2)), (1, Some(2)), (2, Some(2))]);
    assert_eq!(
        frames.last().map(|frame| frame.phase),
        Some(InstallPhase::Probing)
    );
    assert_eq!(
        manifest(&fixture).installed.map(|r| r.route).as_deref(),
        Some("scoop")
    );
}

#[tokio::test]
async fn a_manager_that_exits_non_zero_is_a_command_error_with_its_stderr_tail() {
    let fixture = BoxFixture::new();
    let body = "i=1\nwhile [ $i -le 25 ]; do echo \"line $i\" >&2; i=$((i+1)); done\nexit 3";
    let uv = fixture.manager_in(&fixture.bin, "uv", body);
    let plan = manager_plan(&uv, &uv_source());
    let entry = entry(json!([uv_source()]));

    let (result, _) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;

    let Err(error) = result else {
        panic!("a command error: {result:?}");
    };
    let InstallError::Command {
        argv,
        status,
        stderr_tail,
        timed_out,
    } = &error
    else {
        panic!("a command error: {error:?}");
    };
    let (status, timed_out) = (*status, *timed_out);
    assert_eq!(argv, &planned_steps(&plan)[0]);
    assert_eq!(status, Some(3));
    assert!(!timed_out);
    assert!(
        error.to_string().ends_with("exited with status 3"),
        "{error}"
    );
    let expected: Vec<String> = (6..=25).map(|i| format!("line {i}")).collect();
    assert_eq!(
        stderr_tail, &expected,
        "the last twenty lines, oldest first"
    );
    assert!(manifest_absent(&fixture));
}

#[tokio::test]
async fn a_tool_the_manager_left_off_path_ends_failed_from_the_probe() {
    let fixture = BoxFixture::new();
    let uv = fixture.installing_manager("uv", &fixture.elsewhere);
    let plan = manager_plan(&uv, &uv_source());
    let entry = entry(json!([uv_source()]));

    let (result, _) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;

    assert!(
        fixture.elsewhere.join("faketool").exists(),
        "the manager ran"
    );
    let Ok(ToolOutcome::Failed {
        key,
        reason,
        probe,
        restored,
        record,
        ..
    }) = result
    else {
        panic!("the probe's verdict, not an error: {result:?}");
    };
    assert_eq!(key, "faketool");
    assert_eq!(
        reason,
        "uv finished but the box probe does not find faketool on PATH"
    );
    assert!(probe.tools.iter().any(|tool| tool.name == "uv"));
    assert!(!probe.tools.iter().any(|tool| tool.name == "faketool"));
    assert!(restored.is_none() && record.is_none());
    assert!(manifest_absent(&fixture), "the manifest is untouched");
}

#[tokio::test]
async fn an_argv_the_seed_would_not_build_is_refused_before_anything_runs() {
    let fixture = BoxFixture::new();
    let uv = fixture.installing_manager("uv", &fixture.bin);

    // An argv with a word the seed does not build.
    let mut tampered = manager_plan(&uv, &uv_source());
    if let ToolRoute::Manager { steps, .. } = &mut tampered.route {
        steps[0].insert(3, "--index-url=http://127.0.0.1:9/simple".to_owned());
    }
    let (result, _) = run(
        &fixture,
        &tampered,
        &entry(json!([uv_source()])),
        &CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(result, Err(InstallError::PlanChanged { .. })),
        "{result:?}"
    );

    // A source the seed no longer lists.
    let plan = manager_plan(&uv, &uv_source());
    let other = json!({"kind": "uv_tool", "package": "another-py"});
    let (result, _) = run(
        &fixture,
        &plan,
        &entry(json!([other])),
        &CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(result, Err(InstallError::PlanChanged { .. })),
        "{result:?}"
    );

    assert!(!fixture.log.exists(), "nothing ran");
    assert!(manifest_absent(&fixture));
}

#[tokio::test]
async fn a_manager_that_moved_since_consent_is_refused() {
    let fixture = BoxFixture::new();
    fixture.installing_manager("uv", &fixture.bin);
    // The plan names a uv the box no longer resolves first.
    let moved = fixture.manager_in(&fixture.elsewhere, "uv", "exit 0");
    let plan = manager_plan(&moved, &uv_source());
    let entry = entry(json!([uv_source()]));

    let (result, _) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;
    let Err(InstallError::PlanChanged { what }) = result else {
        panic!("refused: {result:?}");
    };
    assert!(what.contains("uv"), "{what}");

    // And a manager that is gone from PATH altogether.
    std::fs::remove_file(fixture.bin.join("uv")).expect("remove the manager");
    let plan = manager_plan(&fixture.bin.join("uv"), &uv_source());
    let (result, _) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;
    assert!(
        matches!(result, Err(InstallError::PlanChanged { .. })),
        "{result:?}"
    );

    assert!(!fixture.log.exists(), "nothing ran");
    assert!(manifest_absent(&fixture));
}

/// Whether `pid` has exited: gone from `/proc`, or a zombie waiting for its reaper.
#[cfg(target_os = "linux")]
fn exited(pid: &str) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .is_some_and(|state| state == "Z" || state == "X"),
    }
}

#[tokio::test]
async fn cancel_kills_a_running_manager_and_answers_cancelled() {
    let fixture = BoxFixture::new();
    let pids = fixture.tmp.path().join("pids");
    let body = format!(
        "/bin/sleep 30 &\necho $! > '{pids}.tmp'\n/bin/mv '{pids}.tmp' '{pids}'\nwait",
        pids = pids.display()
    );
    let uv = fixture.manager_in(&fixture.bin, "uv", &body);
    let plan = manager_plan(&uv, &uv_source());
    let entry = entry(json!([uv_source()]));
    let cancel = CancellationToken::new();

    let canceller = async {
        for _ in 0..500 {
            if pids.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel.cancel();
    };
    let started = std::time::Instant::now();
    let ((result, _), ()) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(run(&fixture, &plan, &entry, &cancel), canceller)
    })
    .await
    .expect("cancel answers well before the sleep would end");

    assert!(matches!(result, Err(InstallError::Cancelled)), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(manifest_absent(&fixture));

    // The manager's own child went with it.
    #[cfg(target_os = "linux")]
    {
        let pid = std::fs::read_to_string(&pids).expect("the sleeper's pid");
        let pid = pid.trim();
        let mut gone = false;
        for _ in 0..250 {
            if exited(pid) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(gone, "the manager's child {pid} outlived the cancel");
    }
}

#[tokio::test]
async fn a_manager_past_the_command_timeout_is_killed_as_a_command_error() {
    let fixture = BoxFixture::new();
    let uv = fixture.manager_in(&fixture.bin, "uv", "echo starting >&2\nexec /bin/sleep 30");
    let plan = manager_plan(&uv, &uv_source());
    let entry = entry(json!([uv_source()]));

    let started = std::time::Instant::now();
    let (result, _) = run_with(
        &fixture,
        &plan,
        &entry,
        &CancellationToken::new(),
        Duration::from_millis(500),
    )
    .await;

    assert!(started.elapsed() < Duration::from_secs(20));
    let Err(error) = result else {
        panic!("a command error: {result:?}");
    };
    let InstallError::Command {
        argv,
        status,
        stderr_tail,
        timed_out,
    } = &error
    else {
        panic!("a command error: {error:?}");
    };
    let (status, timed_out) = (*status, *timed_out);
    assert_eq!(argv, &planned_steps(&plan)[0]);
    assert_eq!(status, None);
    assert!(timed_out, "the timeout is named as such");
    let message = error.to_string();
    assert!(
        message.contains("timed out") && !message.contains("signal"),
        "{message}"
    );
    assert_eq!(stderr_tail.first().map(String::as_str), Some("starting"));
    assert!(
        stderr_tail
            .last()
            .is_some_and(|line| line.contains("timed out")),
        "{stderr_tail:?}"
    );
    assert!(manifest_absent(&fixture));
}

#[tokio::test]
async fn a_manager_plan_whose_probe_names_another_tool_is_refused_before_anything_runs() {
    let fixture = BoxFixture::new();
    let uv = fixture.installing_manager("uv", &fixture.bin);
    let mut plan = manager_plan(&uv, &uv_source());
    "othertool".clone_into(&mut plan.probe);
    let entry = entry(json!([uv_source()]));

    let (result, _) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;

    let Err(InstallError::PlanChanged { what }) = result else {
        panic!("refused: {result:?}");
    };
    assert!(what.contains("othertool"), "{what}");
    assert!(!fixture.log.exists(), "nothing ran");
    assert!(manifest_absent(&fixture));
}

#[tokio::test]
async fn a_pinned_version_that_is_not_the_plans_latest_or_not_plain_is_refused() {
    let fixture = BoxFixture::new();
    let uv = fixture.installing_manager("uv", &fixture.bin);
    let entry = entry(json!([uv_source()]));
    let source: ToolSource = serde_json::from_value(uv_source()).expect("a source");

    // The argv the seed would build for each tampered pin, so only the pin itself is wrong.
    let tampered = |version: Option<&str>, latest: &str| {
        let mut plan = manager_plan(&uv, &uv_source());
        latest.clone_into(&mut plan.latest);
        if let ToolRoute::Manager {
            steps: planned,
            version: pinned,
            ..
        } = &mut plan.route
        {
            *pinned = version.map(str::to_owned);
            *planned = steps(&uv, &source, ToolAction::Install, version).expect("uv has steps");
        }
        plan
    };
    for plan in [
        tampered(Some("9.9.9"), VERSION),
        tampered(None, VERSION),
        tampered(Some("1.2.3 --pre"), "1.2.3 --pre"),
        tampered(Some("-1.2.3"), "-1.2.3"),
    ] {
        let (result, _) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;
        assert!(
            matches!(result, Err(InstallError::PlanChanged { .. })),
            "{plan:?}: {result:?}"
        );
    }
    assert!(!fixture.log.exists(), "nothing ran");
    assert!(manifest_absent(&fixture));
}

#[tokio::test]
async fn a_manager_never_sees_htuis_own_secret_variables() {
    let mut fixture = BoxFixture::new();
    for key in htui_core::secret::HTUI_OWN_ENV {
        fixture
            .env
            .vars
            .insert(key.to_owned(), "not-for-the-manager".to_owned());
    }
    let dump = fixture.tmp.path().join("env.dump");
    let tool = fixture.bin.join("faketool");
    let body = format!(
        "/usr/bin/env > '{dump}'\n/bin/sh -c 'printf \"#!/bin/sh\\necho \\\"faketool v{VERSION}\\\"\\n\" > \"$1\" && \
         /bin/chmod 755 \"$1\"' sh '{tool}'\nexit 0",
        dump = dump.display(),
        tool = tool.display()
    );
    let uv = fixture.manager_in(&fixture.bin, "uv", &body);
    let plan = manager_plan(&uv, &uv_source());
    let entry = entry(json!([uv_source()]));

    let (result, _) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;

    assert!(
        matches!(result, Ok(ToolOutcome::Installed { .. })),
        "{result:?}"
    );
    let seen = std::fs::read_to_string(&dump).expect("the manager dumped its environment");
    assert!(seen.lines().any(|line| line.starts_with("PATH=")), "{seen}");
    for key in htui_core::secret::HTUI_OWN_ENV {
        assert!(
            !seen
                .lines()
                .any(|line| line.starts_with(&format!("{key}="))),
            "{key} reached the manager"
        );
    }
}

#[tokio::test]
async fn a_manifest_that_cannot_be_written_still_answers_installed_with_the_probe() {
    let fixture = BoxFixture::new();
    // `<root>/tools/faketool` is a file, so `<root>/tools/faketool/manifest.json` cannot be made.
    let parent = manifest_path(&fixture.root(), "faketool")
        .parent()
        .expect("the manifest has a parent")
        .to_path_buf();
    std::fs::create_dir_all(parent.parent().expect("the tools directory"))
        .expect("the tools directory");
    std::fs::write(&parent, b"in the way\n").expect("a file where the directory goes");
    let uv = fixture.installing_manager("uv", &fixture.bin);
    let plan = manager_plan(&uv, &uv_source());
    let entry = entry(json!([uv_source()]));

    let (result, _) = run(&fixture, &plan, &entry, &CancellationToken::new()).await;

    let Ok(ToolOutcome::Installed { tool, probe, .. }) = result else {
        panic!("the probe found the tool, so the install stands: {result:?}");
    };
    assert_eq!(tool.version, VERSION);
    assert!(
        probe.tools.contains(&tool),
        "the caller still gets the probe"
    );
}
