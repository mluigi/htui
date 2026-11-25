//! The readiness runner (MOD-128 M2 T2, plan D3-D5, D9): [`probe_entries`] reads every catalogue
//! entry on this box with one version child per versioned binary and, for an entry with a
//! `daemon` probe, the one read-only command the catalogue names.
//!
//! Every case runs against fake tools in a throwaway `bin` handed to the runner as its only
//! `PATH`, through an **injected** [`ProbeEnv`] (`home: None`): nothing here spawns a real tool.
//! A fake answers exactly the argv the spec and the catalogue declare and writes a `STARTED`
//! sentinel on any other, so the never-starts rule (plan D4) is asserted after every read: the
//! sentinel is absent and the recorded argv is the declared ones, each at most once.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone, Utc};
use htui_agent::box_probe::spec::{EffectiveSpec, effective, seed};
use htui_agent::bundle_ready::probe_entries;
use htui_agent::install::tool::bin_dir;
use htui_agent::launch::ToolProbe;
use htui_agent::probe::{INSTALL_ROOT_VAR, ProbeEnv};
use htui_core::model::bundle::{BundleCatalogue, BundlePartKind, bundled, parse};
use htui_core::model::{EntryStatus, LlmSeen, Readiness};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// A fixed read instant, so a whole row compares equal.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 25, 12, 0, 0)
        .single()
        .expect("a valid instant")
}

/// The words a range reads in on a wrong surface, for the bundled gortex entry.
const GORTEX_RANGE: &str = ">=0.64.11, <0.65.0";

/// What a running, ready gortex daemon answers (shape as the sandbox's real one showed).
const READY: &str = r#"echo '{"ready":true,"version":"v0.64.11+c7abb9b9","warmup_seconds":186,"tool_preset":"core"}'"#;

/// A catalogue: the bundled one with `edit` applied to its JSON, parsed and validated again.
fn catalogue(edit: impl FnOnce(&mut Value)) -> BundleCatalogue {
    let mut value = serde_json::to_value(bundled()).expect("the catalogue is JSON");
    edit(&mut value);
    parse(&value.to_string()).expect("the edited catalogue validates")
}

/// The spec key of the entry's binary part: the tool the runner resolves.
fn probe_key(catalogue: &BundleCatalogue, entry: &str) -> String {
    let entry = &catalogue.entries[entry];
    entry
        .parts
        .iter()
        .find_map(|part| match &part.kind {
            BundlePartKind::Binary { probe } if part.key == entry.ready.binary => {
                Some(probe.clone())
            }
            _ => None,
        })
        .expect("the entry's ready.binary names a binary part")
}

/// `<tool> <version args>` as a fake records it: what the spec asks a tool for its version.
fn version_args(spec: &EffectiveSpec, tool: &str) -> String {
    match &spec.spec.tools[tool] {
        ToolProbe::Path {
            version: Some(version),
            ..
        } => version.args.join(" "),
        other => panic!("{tool} has no version probe: {other:?}"),
    }
}

/// The arguments the catalogue declares for an entry's daemon read.
fn daemon_args(catalogue: &BundleCatalogue, entry: &str) -> String {
    catalogue.entries[entry]
        .ready
        .daemon
        .as_ref()
        .expect("the entry has a daemon probe")
        .args
        .join(" ")
}

/// The row of `key`.
fn row<'a>(rows: &'a [EntryStatus], key: &str) -> &'a EntryStatus {
    rows.iter()
        .find(|row| row.key == key)
        .unwrap_or_else(|| panic!("no row for {key}"))
}

/// A box made of directories under `tmp`: `cwd`, `bin` as the whole `PATH`, and a `home`.
struct Rig {
    tmp: tempfile::TempDir,
    env: ProbeEnv,
    spec: EffectiveSpec,
}

impl Rig {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        for dir in ["cwd", "bin", "home"] {
            std::fs::create_dir_all(tmp.path().join(dir)).expect("fixture directory");
        }
        let mut vars = BTreeMap::new();
        vars.insert(
            "PATH".to_owned(),
            tmp.path().join("bin").to_string_lossy().into_owned(),
        );
        // `versions: false`: the runner forces them on, as the box probe does.
        let env = ProbeEnv {
            cwd: tmp.path().join("cwd"),
            platform: "linux-x86_64".to_owned(),
            home: None,
            vars,
            versions: false,
            version_timeout: Duration::from_secs(5),
        };
        Self {
            tmp,
            env,
            spec: effective(seed(), None),
        }
    }

    fn bin(&self) -> PathBuf {
        self.tmp.path().join("bin")
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    fn log(&self) -> PathBuf {
        self.tmp.path().join("argv.log")
    }

    fn sentinel(&self) -> PathBuf {
        self.tmp.path().join("STARTED")
    }

    /// A fake tool `name` in `dir`: it records `<name> <argv>` and answers each `(argv, body)` of
    /// `answers` with its shell body. Any other argv writes the `STARTED` sentinel and exits 64.
    fn tool_in(&self, dir: &Path, name: &str, answers: &[(String, String)]) {
        let mut text = format!(
            "#!/bin/sh\necho \"{name} $*\" >> '{}'\ncase \"$*\" in\n",
            self.log().display()
        );
        for (argv, body) in answers {
            text.push_str(&format!("  '{argv}') {body} ;;\n"));
        }
        text.push_str(&format!(
            "  *) : > '{}'; exit 64 ;;\nesac\n",
            self.sentinel().display()
        ));
        crate::write_executable::write_executable(&dir.join(name), text);
    }

    /// A fake on `PATH` that answers its version probe with `banner` and nothing else.
    fn versioned(&self, tool: &str, banner: &str) {
        let answers = [(version_args(&self.spec, tool), format!("echo '{banner}'"))];
        self.tool_in(&self.bin(), tool, &answers);
    }

    /// A fake on `PATH` for the bundled gortex entry: `banner` for its version, `daemon` the shell
    /// body for the catalogue's one daemon read.
    fn gortex_with(&self, catalogue: &BundleCatalogue, banner: &str, daemon: &str) {
        let tool = probe_key(catalogue, "gortex");
        let answers = [
            (version_args(&self.spec, &tool), format!("echo '{banner}'")),
            (daemon_args(catalogue, "gortex"), daemon.to_owned()),
        ];
        self.tool_in(&self.bin(), &tool, &answers);
    }

    /// The bundled gortex at `0.64.11` with `daemon` as its status body.
    fn gortex(&self, daemon: &str) {
        self.gortex_with(bundled(), "gortex v0.64.11+c7abb9b9", daemon);
    }

    /// What the fakes recorded, one `<name> <argv>` per run.
    fn argv(&self) -> Vec<String> {
        std::fs::read_to_string(self.log())
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn started(&self) -> bool {
        self.sentinel().exists()
    }

    /// Reads every entry of `catalogue`, then asserts the never-starts rule (plan D4): the
    /// sentinel is absent, and every run was the version probe of a versioned tool or the one
    /// daemon read the catalogue declares, none twice.
    async fn read(&self, catalogue: &BundleCatalogue) -> Vec<EntryStatus> {
        // One read at a time: a rig may be read again, and each read's runs are its own.
        let _ = std::fs::remove_file(self.log());
        let rows = probe_entries(catalogue, &self.spec, &self.env, now()).await;
        assert!(
            !self.started(),
            "a fake ran an argv nobody declared: {:?}",
            self.argv()
        );
        let mut allowed = Vec::new();
        for (key, entry) in &catalogue.entries {
            let tool = probe_key(catalogue, key);
            if matches!(
                self.spec.spec.tools.get(&tool),
                Some(ToolProbe::Path {
                    version: Some(_),
                    ..
                })
            ) {
                allowed.push(format!("{tool} {}", version_args(&self.spec, &tool)));
            }
            if entry.ready.daemon.is_some() {
                allowed.push(format!("{tool} {}", daemon_args(catalogue, key)));
            }
        }
        let argv = self.argv();
        for line in &argv {
            assert!(allowed.contains(line), "an undeclared run: {line:?}");
            assert_eq!(
                argv.iter().filter(|other| *other == line).count(),
                1,
                "{line:?} ran more than once"
            );
        }
        rows
    }
}

// ---------------------------------------------------------------------------------------------
// The states
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_box_with_none_of_the_tools_reads_every_entry_not_installed_and_runs_nothing() {
    let rig = Rig::new();
    let rows = rig.read(bundled()).await;

    let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
    let want: Vec<&str> = bundled().entries.keys().map(String::as_str).collect();
    assert_eq!(keys, want, "one row per entry, in key order");
    for row in &rows {
        assert_eq!(row.readiness, Readiness::NotInstalled, "{}", row.key);
        assert_eq!(row.installed, None);
        assert_eq!(row.path, None);
        assert_eq!(row.daemon_version, None);
        assert_eq!(row.detail, "");
        assert_eq!(row.read_at, now());
    }
    assert_eq!(row(&rows, "gortex").llm, LlmSeen::NotSeen);
    assert_eq!(row(&rows, "graphify").llm, LlmSeen::NotProbed);
    assert!(rig.argv().is_empty(), "no tool, no child: {:?}", rig.argv());
}

#[tokio::test]
async fn a_ready_daemon_reads_ready_through_the_bundled_catalogue() {
    let rig = Rig::new();
    rig.gortex(READY);
    let rows = rig.read(bundled()).await;

    let gortex = row(&rows, "gortex");
    assert_eq!(gortex.readiness, Readiness::Ready);
    assert_eq!(gortex.installed.as_deref(), Some("0.64.11"));
    assert_eq!(gortex.daemon_version.as_deref(), Some("0.64.11"));
    assert_eq!(
        gortex.path.as_deref(),
        Some(rig.bin().join("gortex").to_string_lossy().as_ref())
    );
    assert_eq!(gortex.detail, "");
    assert_eq!(gortex.read_at, now());

    // D4: the version read, then the one command the catalogue declares, and nothing else.
    let version = version_args(&rig.spec, "gortex");
    let daemon = daemon_args(bundled(), "gortex");
    assert_eq!(
        rig.argv(),
        vec![format!("gortex {version}"), format!("gortex {daemon}")]
    );
    assert_eq!(daemon, "daemon status --format json --loading-wait 0");
}

#[tokio::test]
async fn a_daemon_that_is_not_running_reads_not_running_with_its_stderr_tail() {
    let rig = Rig::new();
    rig.gortex("echo 'starting up' >&2; echo 'daemon not reachable' >&2; exit 1");
    let rows = rig.read(bundled()).await;

    let gortex = row(&rows, "gortex");
    assert_eq!(gortex.readiness, Readiness::NotRunning);
    assert_eq!(gortex.detail, "daemon not reachable");
    assert_eq!(gortex.installed.as_deref(), Some("0.64.11"));
    assert_eq!(gortex.daemon_version, None);
}

#[tokio::test]
async fn a_loading_daemon_reads_warming_by_its_exit_code_and_by_its_ready_field() {
    for (body, daemon_version) in [
        ("exit 75", None),
        (
            r#"echo '{"ready":false,"version":"v0.64.11+c7abb9b9"}'"#,
            Some("0.64.11"),
        ),
    ] {
        let rig = Rig::new();
        rig.gortex(body);
        let rows = rig.read(bundled()).await;
        let gortex = row(&rows, "gortex");
        assert_eq!(gortex.readiness, Readiness::Warming, "{body}");
        assert_eq!(gortex.daemon_version.as_deref(), daemon_version, "{body}");
    }
}

#[tokio::test]
async fn a_daemon_above_the_verified_range_reads_wrong_surface() {
    let rig = Rig::new();
    rig.gortex(r#"echo '{"ready":true,"version":"v0.65.0+abc"}'"#);
    let rows = rig.read(bundled()).await;

    let gortex = row(&rows, "gortex");
    assert_eq!(
        gortex.readiness,
        Readiness::WrongSurface {
            found: "0.65.0".to_owned(),
            want: GORTEX_RANGE.to_owned(),
        }
    );
    assert_eq!(gortex.daemon_version.as_deref(), Some("0.65.0"));
}

#[tokio::test]
async fn a_status_without_the_ready_field_reads_wrong_surface() {
    let rig = Rig::new();
    rig.gortex(r#"echo '{"version":"v0.64.11"}'"#);
    let rows = rig.read(bundled()).await;

    assert_eq!(
        row(&rows, "gortex").readiness,
        Readiness::WrongSurface {
            found: "status without `ready`".to_owned(),
            want: GORTEX_RANGE.to_owned(),
        }
    );

    // A payload that is no JSON at all is the same surface.
    let rig = Rig::new();
    rig.gortex("echo 'daemon ok'");
    let rows = rig.read(bundled()).await;
    assert!(matches!(
        row(&rows, "gortex").readiness,
        Readiness::WrongSurface { .. }
    ));
}

/// The two pids a fake wrote on one line (`<shell> <grandchild>`), or `None` until it has.
fn read_pids(path: &Path) -> Option<(u32, u32)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut pids = text.split_whitespace().map(str::parse::<u32>);
    match (pids.next(), pids.next(), pids.next()) {
        (Some(Ok(shell)), Some(Ok(grandchild)), None) => Some((shell, grandchild)),
        _ => None,
    }
}

/// `false` once the process is gone **or** reaped-pending: a killed child nobody has waited for is
/// a zombie, dead by every measure this assertion makes. Linux-only because `/proc` is; the pid
/// is the one identifier a kill can be checked against that nothing else can answer to (the same
/// check `tests/probe.rs` makes).
fn assert_not_running(pid: u32, what: &str) {
    #[cfg(target_os = "linux")]
    {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return;
        };
        // `pid (comm) state ...`, and `comm` may hold spaces and parens: the state is the first
        // field after the **last** `)`.
        let after = stat.rsplit_once(')').map(|(_, rest)| rest).unwrap_or("");
        let state = after.trim().chars().next().unwrap_or('Z');
        assert!(
            state == 'Z' || state == 'X',
            "{what}: pid {pid} is still running (state {state})"
        );
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (pid, what);
    }
}

#[tokio::test]
async fn a_child_that_sleeps_past_its_deadline_reads_unknown() {
    let short = catalogue(|value| {
        value["entries"]["gortex"]["ready"]["daemon"]["deadline_ms"] = json!(500);
    });
    let rig = Rig::new();
    // The fake is a shell with a `sleep` of its own beneath it, and writes both pids: a kill that
    // reached the shell and missed its child would still read `Unknown` and still be fast.
    let pids = rig.tmp.path().join("tree.pids");
    let body = format!("sleep 5 & echo \"$$ $!\" > '{}'; wait", pids.display());
    rig.gortex_with(&short, "gortex v0.64.11+c7abb9b9", &body);

    // A read that was killed before the fake wrote its pids says nothing about the tree (a loaded
    // box, an `ETXTBSY` spawn that never ran): read again rather than pass without checking.
    for _ in 0..10u32 {
        let _ = std::fs::remove_file(&pids);
        let began = Instant::now();
        let rows = rig.read(&short).await;
        let took = began.elapsed();

        let gortex = row(&rows, "gortex");
        assert_eq!(
            gortex.readiness,
            Readiness::Unknown {
                why: "did not answer within 500 ms".to_owned()
            }
        );
        assert_eq!(gortex.detail, "did not answer within 500 ms");
        assert!(
            took < Duration::from_secs(4),
            "the deadline is the entry's 500 ms, not the env's 5 s or the child's 5 s: {took:?}"
        );

        let Some((shell, grandchild)) = read_pids(&pids) else {
            tokio::time::sleep(Duration::from_millis(25)).await;
            continue;
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_not_running(shell, "the daemon read's shell");
        assert_not_running(grandchild, "the daemon read's grandchild");
        return;
    }
    panic!("the fake never wrote its pids");
}

#[tokio::test]
async fn a_status_that_is_not_text_reads_unknown() {
    let rig = Rig::new();
    rig.gortex(r#"printf '\377\376{"ready":true}'"#);
    let rows = rig.read(bundled()).await;

    let gortex = row(&rows, "gortex");
    assert!(
        matches!(&gortex.readiness, Readiness::Unknown { why } if why.contains("UTF-8")),
        "{:?}",
        gortex.readiness
    );
}

// ---------------------------------------------------------------------------------------------
// Presence and version
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_presence_only_entry_reads_ready_and_is_never_run() {
    let rig = Rig::new();
    // `serena` is presence-only in the spec: a fake that answers nothing proves no child runs.
    assert!(matches!(
        rig.spec.spec.tools["serena"],
        ToolProbe::Path { version: None, .. }
    ));
    rig.tool_in(&rig.bin(), "serena", &[]);
    let rows = rig.read(bundled()).await;

    let serena = row(&rows, "serena");
    assert_eq!(serena.readiness, Readiness::Ready);
    assert_eq!(
        serena.installed.as_deref(),
        Some(""),
        "empty: presence-only"
    );
    assert_eq!(
        serena.path.as_deref(),
        Some(rig.bin().join("serena").to_string_lossy().as_ref())
    );
    assert!(rig.argv().is_empty(), "{:?}", rig.argv());
}

#[tokio::test]
async fn a_versioned_entry_is_judged_by_its_floor() {
    for (banner, want, installed) in [
        ("graphify 0.9.200", Readiness::Ready, "0.9.200"),
        ("graphify 0.9.119", Readiness::Ready, "0.9.119"),
        (
            "graphify 0.9.63",
            Readiness::WrongSurface {
                found: "0.9.63".to_owned(),
                want: ">=0.9.119".to_owned(),
            },
            "0.9.63",
        ),
    ] {
        let rig = Rig::new();
        rig.versioned("graphify", banner);
        let rows = rig.read(bundled()).await;
        let graphify = row(&rows, "graphify");
        assert_eq!(graphify.readiness, want, "{banner}");
        assert_eq!(graphify.installed.as_deref(), Some(installed));
        assert_eq!(graphify.daemon_version, None);
        assert_eq!(graphify.llm, LlmSeen::NotProbed);
    }
}

#[tokio::test]
async fn the_headroom_version_pattern_lets_its_floor_be_checked() {
    // MOD-128 M2 D9: the seed reads `--version`, shown against 0.44.0.
    let ToolProbe::Path {
        version: Some(version),
        ..
    } = &seed().tools["headroom"]
    else {
        panic!("the seed gives headroom no version probe");
    };
    assert_eq!(version.args, ["--version"]);

    for (banner, want) in [
        ("headroom, version 0.44.0", Readiness::Ready),
        ("headroom, version 0.51.2", Readiness::Ready),
        (
            "headroom, version 0.43.9",
            Readiness::WrongSurface {
                found: "0.43.9".to_owned(),
                want: ">=0.44.0".to_owned(),
            },
        ),
    ] {
        let rig = Rig::new();
        rig.versioned("headroom", banner);
        let rows = rig.read(bundled()).await;
        assert_eq!(row(&rows, "headroom").readiness, want, "{banner}");
    }
}

#[tokio::test]
async fn a_versioned_tool_whose_version_cannot_be_read_reads_unknown() {
    // The box probe counts such a tool absent (OQ-11); a readiness read says what it saw.
    let rig = Rig::new();
    rig.versioned("headroom", "something else entirely");
    let rows = rig.read(bundled()).await;

    let headroom = row(&rows, "headroom");
    assert!(
        matches!(&headroom.readiness, Readiness::Unknown { why } if why.contains("version")),
        "{:?}",
        headroom.readiness
    );
    assert_eq!(headroom.installed.as_deref(), Some(""));
    assert!(headroom.path.is_some());
}

#[tokio::test]
async fn a_daemon_tool_whose_version_cannot_be_read_reads_unknown_and_its_daemon_is_not_asked() {
    // `verified_on` attests the daemon command inside the version range only, so a binary whose
    // release is not known is never sent it, whatever it would have answered.
    let rig = Rig::new();
    rig.gortex_with(bundled(), "gortex dev", READY);
    let rows = rig.read(bundled()).await;

    let gortex = row(&rows, "gortex");
    assert!(
        matches!(&gortex.readiness, Readiness::Unknown { why } if why.contains("version")),
        "{:?}",
        gortex.readiness
    );
    assert_eq!(gortex.installed.as_deref(), Some(""));
    assert!(gortex.path.is_some());
    assert_eq!(gortex.daemon_version, None);

    let tool = probe_key(bundled(), "gortex");
    assert_eq!(
        rig.argv(),
        [format!("{tool} {}", version_args(&rig.spec, &tool))],
        "the version argv alone ran: no daemon argv"
    );
}

#[tokio::test]
async fn a_tool_the_spec_does_not_list_reads_not_installed() {
    let mut rig = Rig::new();
    rig.spec = effective(
        seed(),
        Some(&json!({"tools": {"gortex": {"disabled": true}}})),
    );
    assert!(rig.spec.error.is_none(), "{:?}", rig.spec.error);
    rig.tool_in(&rig.bin(), "gortex", &[]);
    let rows = rig.read(bundled()).await;

    assert_eq!(row(&rows, "gortex").readiness, Readiness::NotInstalled);
    assert!(rig.argv().is_empty(), "{:?}", rig.argv());
}

#[tokio::test]
async fn the_install_roots_tools_bin_is_searched_after_path() {
    let mut rig = Rig::new();
    let root = rig.tmp.path().join("root");
    rig.env.vars.insert(
        INSTALL_ROOT_VAR.to_owned(),
        root.to_string_lossy().into_owned(),
    );
    let linked = bin_dir(&root);
    let graphify = |banner: &str| {
        [(
            version_args(&rig.spec, "graphify"),
            format!("echo '{banner}'"),
        )]
    };
    rig.tool_in(&linked, "graphify", &graphify("graphify 0.9.200"));

    let rows = rig.read(bundled()).await;
    let found = row(&rows, "graphify");
    assert_eq!(found.readiness, Readiness::Ready);
    assert_eq!(found.installed.as_deref(), Some("0.9.200"));
    assert_eq!(
        found.path.as_deref(),
        Some(linked.join("graphify").to_string_lossy().as_ref())
    );

    // A copy the user put on `PATH` wins over the linked one.
    rig.tool_in(&rig.bin(), "graphify", &graphify("graphify 0.9.130"));
    let rows = rig.read(bundled()).await;
    let found = row(&rows, "graphify");
    assert_eq!(found.installed.as_deref(), Some("0.9.130"));
    assert_eq!(
        found.path.as_deref(),
        Some(rig.bin().join("graphify").to_string_lossy().as_ref())
    );
}

#[tokio::test]
async fn every_entry_gets_a_row_in_key_order_when_all_are_installed() {
    let rig = Rig::new();
    rig.gortex(READY);
    rig.versioned("graphify", "graphify 0.9.200");
    rig.versioned("headroom", "headroom, version 0.44.0");
    rig.tool_in(&rig.bin(), "serena", &[]);
    let rows = rig.read(bundled()).await;

    let seen: Vec<(&str, &Readiness)> = rows
        .iter()
        .map(|row| (row.key.as_str(), &row.readiness))
        .collect();
    let want: Vec<(&str, &Readiness)> = bundled()
        .entries
        .keys()
        .map(|key| (key.as_str(), &Readiness::Ready))
        .collect();
    assert_eq!(seen, want);
}

// ---------------------------------------------------------------------------------------------
// The LLM-provider fact (plan D7)
// ---------------------------------------------------------------------------------------------

/// The environment variable and the home-relative file of the bundled gortex entry's LLM probe.
fn llm_sources() -> (String, String, String) {
    let probe = bundled().entries["gortex"]
        .ready
        .llm
        .clone()
        .expect("the gortex entry has an llm probe");
    let file = probe.files[0].clone();
    let relative = file
        .path
        .strip_prefix("{home}/")
        .expect("a home-relative path")
        .to_owned();
    (probe.env[0].clone(), file.path, relative)
}

fn write_home_file(rig: &Rig, relative: &str, text: &str) {
    let path = rig.home().join(relative);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
    std::fs::write(&path, text).expect("write the home file");
}

fn set_home(rig: &mut Rig, var: &str) {
    rig.env
        .vars
        .insert(var.to_owned(), rig.home().to_string_lossy().into_owned());
}

#[tokio::test]
async fn a_provider_in_the_environment_is_seen_there() {
    let (name, _, _) = llm_sources();
    let mut rig = Rig::new();
    rig.gortex(READY);
    rig.env.vars.insert(name.clone(), "a-provider".to_owned());
    let rows = rig.read(bundled()).await;
    assert_eq!(row(&rows, "gortex").llm, LlmSeen::Env(name.clone()));

    // An empty variable names nothing.
    rig.env.vars.insert(name, "  ".to_owned());
    let rows = rig.read(bundled()).await;
    assert_eq!(row(&rows, "gortex").llm, LlmSeen::NotSeen);
}

#[tokio::test]
async fn a_provider_line_in_the_home_file_is_seen_there_through_home_or_userprofile() {
    let (_, path, relative) = llm_sources();
    for var in ["HOME", "USERPROFILE"] {
        let mut rig = Rig::new();
        rig.gortex(READY);
        write_home_file(
            &rig,
            &relative,
            "repos:\n  - path: /x\nllm:\n  provider: a-provider\n",
        );
        set_home(&mut rig, var);
        let rows = rig.read(bundled()).await;
        assert_eq!(
            row(&rows, "gortex").llm,
            LlmSeen::File(path.clone()),
            "{var}"
        );
    }
}

#[tokio::test]
async fn a_home_file_without_the_line_or_no_home_at_all_is_not_seen() {
    let (_, _, relative) = llm_sources();
    let mut rig = Rig::new();
    rig.gortex(READY);
    write_home_file(&rig, &relative, "repos:\n  - path: /x\n");
    set_home(&mut rig, "HOME");
    let rows = rig.read(bundled()).await;
    assert_eq!(row(&rows, "gortex").llm, LlmSeen::NotSeen);

    // No `HOME` and no `USERPROFILE`: the placeholder cannot expand, so nothing is read.
    let rig = Rig::new();
    rig.gortex(READY);
    write_home_file(&rig, &relative, "llm:\n");
    let rows = rig.read(bundled()).await;
    assert_eq!(row(&rows, "gortex").llm, LlmSeen::NotSeen);
}

#[tokio::test]
async fn the_environment_is_looked_at_before_the_home_file() {
    let (name, _, relative) = llm_sources();
    let mut rig = Rig::new();
    rig.gortex(READY);
    write_home_file(&rig, &relative, "llm:\n");
    set_home(&mut rig, "HOME");
    rig.env.vars.insert(name.clone(), "a-provider".to_owned());
    let rows = rig.read(bundled()).await;
    assert_eq!(row(&rows, "gortex").llm, LlmSeen::Env(name));
}

#[tokio::test]
async fn the_home_file_is_read_to_64_kib_and_no_further() {
    let (_, path, relative) = llm_sources();
    let filler = "# padding padding padding padding padding padding\n".repeat(2000);
    assert!(filler.len() > 64 * 1024);

    // The line past the bound is not seen.
    let mut rig = Rig::new();
    rig.gortex(READY);
    write_home_file(&rig, &relative, &format!("{filler}llm:\n"));
    set_home(&mut rig, "HOME");
    let rows = rig.read(bundled()).await;
    assert_eq!(row(&rows, "gortex").llm, LlmSeen::NotSeen);

    // The line inside it is.
    write_home_file(&rig, &relative, &format!("llm:\n{filler}"));
    let rows = rig.read(bundled()).await;
    assert_eq!(row(&rows, "gortex").llm, LlmSeen::File(path));
}

/// Frees a reader blocked in `open` on a FIFO that has no writer, when the test ends or fails.
///
/// A blocking read cannot be aborted, and a runtime waits for its blocking threads when it is
/// dropped, so a reader still parked in `open` would hang the end of the test. Opening the FIFO
/// read-write never blocks (on Linux and macOS) and counts as the writer the reader waits for;
/// once it is dropped the reader finds no data and no writer, and ends.
struct FifoRelease(PathBuf);

impl Drop for FifoRelease {
    fn drop(&mut self) {
        let _ = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.0);
    }
}

#[tokio::test]
async fn a_home_file_that_never_opens_is_not_seen_and_does_not_stall_the_read() {
    let (_, _, relative) = llm_sources();
    let mut rig = Rig::new();
    rig.gortex(READY);
    let fifo = rig.home().join(&relative);
    std::fs::create_dir_all(fifo.parent().expect("a parent")).expect("mkdir");
    // A FIFO with no writer stands for a stalled network home: `open` for reading never returns.
    match std::process::Command::new("mkfifo").arg(&fifo).status() {
        Ok(status) if status.success() => {}
        other => {
            eprintln!("skipped: `mkfifo` is not usable here ({other:?})");
            return;
        }
    }
    let _release = FifoRelease(fifo);
    set_home(&mut rig, "HOME");

    let began = Instant::now();
    let rows = tokio::time::timeout(Duration::from_secs(10), rig.read(bundled()))
        .await
        .expect("a FIFO with no writer stalled the whole read");
    let took = began.elapsed();

    let gortex = row(&rows, "gortex");
    assert_eq!(
        gortex.llm,
        LlmSeen::NotSeen,
        "a file that did not open was not read"
    );
    assert_eq!(
        gortex.readiness,
        Readiness::Ready,
        "the rest of the entry was read"
    );
    assert!(
        took < Duration::from_secs(4),
        "the file read gives up at its own deadline, not the FIFO's: {took:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Never starts anything (plan D4)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_fake_does_write_its_sentinel_for_a_command_the_catalogue_did_not_declare() {
    // The control for every `Rig::read` assertion above: a catalogue that asked for another
    // command would be caught, because the fake answers it with the sentinel.
    let other = catalogue(|value| {
        value["entries"]["gortex"]["ready"]["daemon"]["args"] = json!(["serve"]);
    });
    let rig = Rig::new();
    rig.gortex(READY);

    let rows = probe_entries(&other, &rig.spec, &rig.env, now()).await;

    assert!(rig.started(), "the sentinel is how a started daemon shows");
    assert_eq!(rig.argv().last().map(String::as_str), Some("gortex serve"));
    assert_eq!(row(&rows, "gortex").readiness, Readiness::NotRunning);
}

#[tokio::test]
async fn nothing_is_run_for_a_tool_that_is_not_there() {
    let rig = Rig::new();
    // Not on `PATH` (it sits in `home`): the read finds nothing and runs nothing.
    rig.tool_in(&rig.home(), "gortex", &[]);
    let rows = rig.read(bundled()).await;
    assert_eq!(row(&rows, "gortex").readiness, Readiness::NotInstalled);
    assert!(rig.argv().is_empty());
}
