//! The tool seed, its validation, the manager argv and the tool manifest (plan MOD-179 M1 T1;
//! `R-AGT-5`, `R-AGT-10`).
//!
//! The seed is data: every tool name, package, repo and bucket lives in `tools.json` and nowhere
//! under `src/`, which `the_tool_installer_names_no_tool` in `tests/extensibility.rs` enforces.
//! This file may name them, and has to: it pins the coordinates the seed was fact-checked against
//! (plan D13, D14), so a look-alike package slipped into the seed is a red test.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{TimeZone, Utc};
use htui_agent::box_probe::spec::seed as probe_seed;
use htui_agent::install::tool::{
    ArchiveAsset, LatestRead, Manager, ToolAction, ToolEntry, ToolInstallRecord, ToolManifest,
    ToolSeed, ToolSource, seed, steps, validate,
};
use htui_agent::install::{Consent, InstallRecord, Manifest};
use htui_agent::launch::ToolProbe;
use htui_core::model::BundlePartKind;
use htui_core::model::bundle::bundled;
// The crate-root names the worker and the pane import.
#[expect(
    unused_imports,
    reason = "the import is the assertion: these names exist at the root"
)]
use htui_agent::{ToolJob, ToolOutcome, ToolPlan, ToolSeed as _, install_tool, plan_tool_install};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// A seed of one entry keyed `key`, built from JSON exactly as `tools.json` would spell it.
fn one(key: &str, entry: Value) -> ToolSeed {
    serde_json::from_value(json!({ "tools": { key: entry } })).expect("the entry deserialises")
}

/// An entry probed through `git` (which the box probe seed lists) with an archive source whose
/// one asset and `cmd` are given.
fn archive_entry(asset: &str, cmd: &str) -> Value {
    json!({
        "probe": "git",
        "latest": {"kind": "github_release", "repo": "owner/repo"},
        "sources": [{
            "kind": "archive",
            "assets": {"linux-x86_64": {"asset": asset, "cmd": cmd}},
            "checksums": "checksums.txt"
        }]
    })
}

/// `validate` against the compiled box probe seed, which must refuse.
fn refused(seed: &ToolSeed) -> String {
    validate(seed, probe_seed()).expect_err("the seed is refused")
}

fn instant() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 17, 9, 30, 0)
        .single()
        .expect("a valid instant")
}

fn record() -> InstallRecord {
    InstallRecord {
        sha256: "ab".repeat(32),
        published: true,
        archive: "https://example.invalid/tool.tar.gz".to_owned(),
        platform: "linux-x86_64".to_owned(),
        installed_at: instant(),
    }
}

fn consent() -> Consent {
    Consent {
        license: Some("Apache-2.0".to_owned()),
        license_url: None,
        accepted_at: instant(),
        version: "1.2.3".to_owned(),
    }
}

/// One row of `manager_steps_are_built_verbatim`: source, action, version, the argv expected.
type StepCase<'a> = (
    &'a ToolSource,
    ToolAction,
    Option<&'a str>,
    Vec<Vec<String>>,
);

fn strings(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|arg| (*arg).to_owned()).collect()
}

// ---------------------------------------------------------------------------------------------
// The compiled seed
// ---------------------------------------------------------------------------------------------

#[test]
fn the_tool_seed_parses_and_validates_against_the_probe_seed() {
    let seed = seed();
    let keys: Vec<&str> = seed.tools.keys().map(String::as_str).collect();
    assert_eq!(keys, ["gortex", "graphify", "headroom", "serena"]);
    assert_eq!(validate(seed, probe_seed()), Ok(()));
}

#[test]
fn the_seed_pins_the_verified_coordinates() {
    let tools = &seed().tools;

    let gortex = &tools["gortex"];
    assert_eq!(gortex.probe, "gortex");
    assert_eq!(gortex.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(
        gortex.latest,
        LatestRead::GithubRelease {
            repo: "zzet/gortex".to_owned()
        }
    );
    let assets: BTreeMap<String, ArchiveAsset> = [
        ("darwin-aarch64", "gortex_darwin_arm64.tar.gz", "gortex"),
        ("darwin-x86_64", "gortex_darwin_amd64.tar.gz", "gortex"),
        ("linux-aarch64", "gortex_linux_arm64.tar.gz", "gortex"),
        ("linux-x86_64", "gortex_linux_amd64.tar.gz", "gortex"),
        ("windows-x86_64", "gortex_windows_amd64.zip", "gortex.exe"),
    ]
    .into_iter()
    .map(|(platform, asset, cmd)| {
        (
            platform.to_owned(),
            ArchiveAsset {
                asset: asset.to_owned(),
                cmd: cmd.to_owned(),
            },
        )
    })
    .collect();
    // Plan D13's order: brew, scoop, mise, then the archive.
    assert_eq!(
        gortex.sources,
        vec![
            ToolSource::BrewCask {
                cask: "zzet/tap/gortex".to_owned()
            },
            ToolSource::ScoopBucket {
                bucket: "gortex".to_owned(),
                url: "https://github.com/gortexhq/scoop-bucket".to_owned(),
                app: "gortex".to_owned(),
            },
            ToolSource::MiseGithub {
                repo: "zzet/gortex".to_owned()
            },
            ToolSource::Archive {
                assets,
                checksums: "checksums.txt".to_owned(),
                disk_factor: Some(7),
            },
        ]
    );

    let serena = &tools["serena"];
    assert_eq!(serena.probe, "serena");
    assert_eq!(serena.license.as_deref(), Some("GPL-3.0-or-later"));
    assert_eq!(
        serena.latest,
        LatestRead::Pypi {
            package: "serena-agent".to_owned()
        }
    );
    assert_eq!(
        serena.sources,
        vec![
            ToolSource::UvTool {
                package: "serena-agent".to_owned(),
                python: Some("3.13".to_owned()),
                extras: Vec::new(),
            },
            ToolSource::MisePipx {
                package: "serena-agent".to_owned()
            },
        ]
    );

    let graphify = &tools["graphify"];
    assert_eq!(graphify.probe, "graphify");
    assert_eq!(graphify.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(
        graphify.latest,
        LatestRead::Pypi {
            package: "graphifyy".to_owned()
        }
    );
    assert_eq!(
        graphify.sources,
        vec![
            ToolSource::UvTool {
                package: "graphifyy".to_owned(),
                python: None,
                extras: Vec::new(),
            },
            ToolSource::MisePipx {
                package: "graphifyy".to_owned()
            },
        ]
    );

    // Plan D14: the `mcp` extra, through uv only.
    let headroom = &tools["headroom"];
    assert_eq!(headroom.probe, "headroom");
    assert_eq!(headroom.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(
        headroom.latest,
        LatestRead::Pypi {
            package: "headroom-ai".to_owned()
        }
    );
    assert_eq!(
        headroom.sources,
        vec![ToolSource::UvTool {
            package: "headroom-ai".to_owned(),
            python: Some("3.13".to_owned()),
            extras: vec!["mcp".to_owned()],
        }]
    );

    // The look-alikes D13 names are other projects, and never a coordinate of this seed.
    for (key, entry) in tools {
        let latest = match &entry.latest {
            LatestRead::GithubRelease { repo } => repo,
            LatestRead::Pypi { package } => package,
        };
        assert!(
            !["serena", "headroom"].contains(&latest.as_str()),
            "`{key}` reads its latest from the look-alike `{latest}`"
        );
        for source in &entry.sources {
            let name = match source {
                ToolSource::UvTool { package, .. } | ToolSource::MisePipx { package } => package,
                ToolSource::BrewCask { cask } => cask,
                _ => continue,
            };
            assert!(
                !["serena", "headroom"].contains(&name.as_str()),
                "`{key}` installs the look-alike `{name}`"
            );
        }
    }
}

#[test]
fn every_tool_names_a_path_probe_the_box_probe_runs() {
    for (key, entry) in &seed().tools {
        let probe = probe_seed().tools.get(&entry.probe);
        assert!(
            matches!(probe, Some(ToolProbe::Path { .. })),
            "`{key}` is probed as `{}`, which the box probe seed does not run as a path tool",
            entry.probe
        );
    }
    let mut stray = one("sample", archive_entry("x_linux_amd64.tar.gz", "x"));
    stray.tools.get_mut("sample").expect("the entry").probe = "no-such-probe".to_owned();
    let error = refused(&stray);
    assert!(
        error.contains("tools.sample") && error.contains("no-such-probe"),
        "{error}"
    );
}

#[test]
fn every_manager_is_probed_by_the_box_probe_seed() {
    for manager in Manager::ALL {
        assert!(
            matches!(
                probe_seed().tools.get(manager.probe_key()),
                Some(ToolProbe::Path { .. })
            ),
            "`{manager}` has no path probe"
        );
    }
}

/// MOD-128 D2: the tools catalogue lives in `htui-core`, which sees neither seed, so its
/// cross-seed rules are pinned here: every entry the catalogue installs is a tool seed key.
#[test]
fn every_bundle_install_key_is_a_tool_seed_key() {
    let mut installs = 0;
    for (key, entry) in &bundled().entries {
        let Some(install) = &entry.install else {
            continue;
        };
        installs += 1;
        assert!(
            seed().tools.contains_key(install),
            "tools entry `{key}` installs `{install}`, which is no key of tools.json"
        );
    }
    assert_eq!(installs, 4);
}

/// MOD-128 D2: every `binary` part's probe is a tool the box probe seed runs.
#[test]
fn every_binary_part_probe_is_a_box_probe_tool() {
    let mut probes = Vec::new();
    for (key, entry) in &bundled().entries {
        for part in &entry.parts {
            if let BundlePartKind::Binary { probe } = &part.kind {
                assert!(
                    probe_seed().tools.contains_key(probe),
                    "tools entry `{key}` part `{}` probes `{probe}`, which is no tool of the box \
                     probe spec",
                    part.key
                );
                probes.push(probe.as_str());
            }
        }
    }
    assert_eq!(probes, ["gortex", "graphify", "headroom", "serena"]);
}

// ---------------------------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------------------------

#[test]
fn an_npm_source_does_not_deserialise() {
    let npm = serde_json::from_value::<ToolSource>(json!({"kind": "npm", "package": "x"}));
    assert!(npm.is_err(), "{npm:?}");
    // Nor can a known kind smuggle a field its argv would have to carry.
    let extra = serde_json::from_value::<ToolSource>(
        json!({"kind": "uv_tool", "package": "x", "index_url": "https://example.invalid"}),
    );
    assert!(extra.is_err(), "{extra:?}");
    let unknown_top = serde_json::from_value::<ToolSeed>(json!({"tools": {}, "extra": 1}));
    assert!(unknown_top.is_err(), "{unknown_top:?}");
}

#[test]
fn an_archive_source_needs_a_release_read() {
    let mut entry = archive_entry("x_linux_amd64.tar.gz", "x");
    entry["latest"] = json!({"kind": "pypi", "package": "x"});
    let error = refused(&one("sample", entry));
    assert!(
        error.contains("tools.sample") && error.contains("github_release"),
        "{error}"
    );
}

#[test]
fn an_asset_the_installer_cannot_unpack_is_refused() {
    let error = refused(&one("sample", archive_entry("x_linux_amd64.deb", "x")));
    assert!(
        error.contains("tools.sample") && error.contains("x_linux_amd64.deb"),
        "{error}"
    );
    // The two shapes the unpacker reads pass.
    for asset in ["x.tar.gz", "x.tgz", "x.zip"] {
        assert_eq!(
            validate(&one("sample", archive_entry(asset, "git")), probe_seed()),
            Ok(()),
            "{asset}"
        );
    }
}

#[test]
fn a_cmd_that_climbs_out_is_refused() {
    for cmd in ["../x", "/usr/bin/x", "sub\\..\\..\\x", "C:\\x.exe", ""] {
        let error = refused(&one("sample", archive_entry("x.tar.gz", cmd)));
        assert!(
            error.contains("tools.sample") && error.contains(&format!("`{cmd}`")),
            "{cmd}: {error}"
        );
    }
    assert_eq!(
        validate(
            &one("sample", archive_entry("x.tar.gz", "./bin/git")),
            probe_seed()
        ),
        Ok(())
    );
}

#[test]
fn a_cmd_whose_file_stem_the_probe_does_not_look_for_is_refused() {
    // The link under `<root>/tools/bin` is named after the `cmd` file, and the box probe looks
    // for the probe entry's names: a `cmd` called anything else is installed and never found.
    for cmd in ["x", "bin/gitx", "git-cli.exe"] {
        let error = refused(&one("sample", archive_entry("x.tar.gz", cmd)));
        assert!(
            error.contains("tools.sample") && error.contains(&format!("`{cmd}`")),
            "{cmd}: {error}"
        );
    }
    for cmd in ["git", "bin/git", "./bin/git", "git.exe"] {
        assert_eq!(
            validate(&one("sample", archive_entry("x.tar.gz", cmd)), probe_seed()),
            Ok(()),
            "{cmd}"
        );
    }
}

#[test]
fn a_tool_key_that_collides_with_the_layout_is_refused() {
    for key in [
        "bin",
        ".staging",
        ".previous",
        "",
        "..",
        "a/b",
        "a\\b",
        "Upper",
    ] {
        let error = refused(&one(key, archive_entry("x.tar.gz", "x")));
        assert!(error.contains(&format!("`{key}`")), "{key}: {error}");
    }
}

#[test]
fn a_coordinate_that_reads_as_an_option_is_refused() {
    for source in [
        json!({"kind": "uv_tool", "package": "--index-url=https://example.invalid"}),
        json!({"kind": "mise_pipx", "package": "a b"}),
        json!({"kind": "brew_cask", "cask": ""}),
        json!({"kind": "uv_tool", "package": "x", "extras": ["a]"]}),
        json!({"kind": "uv_tool", "package": "x", "python": "-3"}),
    ] {
        let seed = one(
            "sample",
            json!({
                "probe": "git",
                "latest": {"kind": "pypi", "package": "x"},
                "sources": [source]
            }),
        );
        let error = refused(&seed);
        assert!(error.contains("tools.sample"), "{error}");
    }
}

#[test]
fn a_tool_without_sources_is_refused() {
    let seed = one(
        "sample",
        json!({"probe": "git", "latest": {"kind": "pypi", "package": "x"}, "sources": []}),
    );
    assert!(refused(&seed).contains("tools.sample"));
}

// ---------------------------------------------------------------------------------------------
// The argv
// ---------------------------------------------------------------------------------------------

#[test]
fn manager_steps_are_built_verbatim() {
    let program = Path::new("/opt/fake/manager");
    let p = "/opt/fake/manager";
    let uv = ToolSource::UvTool {
        package: "pkg".to_owned(),
        python: None,
        extras: Vec::new(),
    };
    let uv_pinned = ToolSource::UvTool {
        package: "pkg".to_owned(),
        python: Some("3.13".to_owned()),
        extras: vec!["mcp".to_owned(), "proxy".to_owned()],
    };
    let mise_github = ToolSource::MiseGithub {
        repo: "owner/repo".to_owned(),
    };
    let mise_pipx = ToolSource::MisePipx {
        package: "pkg".to_owned(),
    };
    let brew = ToolSource::BrewCask {
        cask: "owner/tap/cask".to_owned(),
    };
    let scoop = ToolSource::ScoopBucket {
        bucket: "bucket".to_owned(),
        url: "https://example.invalid/bucket".to_owned(),
        app: "app".to_owned(),
    };

    let table: Vec<StepCase<'_>> = vec![
        (
            &uv,
            ToolAction::Install,
            Some("1.2.3"),
            vec![strings(&[p, "tool", "install", "pkg==1.2.3"])],
        ),
        (
            &uv,
            ToolAction::Update,
            Some("1.2.4"),
            vec![strings(&[p, "tool", "install", "pkg==1.2.4"])],
        ),
        (
            &uv,
            ToolAction::Install,
            None,
            vec![strings(&[p, "tool", "install", "pkg"])],
        ),
        (
            &uv_pinned,
            ToolAction::Install,
            Some("0.9.0"),
            vec![strings(&[
                p,
                "tool",
                "install",
                "-p",
                "3.13",
                "pkg[mcp,proxy]==0.9.0",
            ])],
        ),
        (
            &uv_pinned,
            ToolAction::Update,
            Some("0.9.1"),
            vec![strings(&[
                p,
                "tool",
                "install",
                "-p",
                "3.13",
                "pkg[mcp,proxy]==0.9.1",
            ])],
        ),
        (
            &mise_github,
            ToolAction::Install,
            Some("0.64.11"),
            vec![strings(&[p, "use", "-g", "github:owner/repo@0.64.11"])],
        ),
        (
            &mise_github,
            ToolAction::Update,
            Some("0.64.12"),
            vec![strings(&[p, "use", "-g", "github:owner/repo@0.64.12"])],
        ),
        (
            &mise_github,
            ToolAction::Install,
            None,
            vec![strings(&[p, "use", "-g", "github:owner/repo"])],
        ),
        (
            &mise_pipx,
            ToolAction::Install,
            Some("2.0"),
            vec![strings(&[p, "use", "-g", "pipx:pkg@2.0"])],
        ),
        (
            &mise_pipx,
            ToolAction::Update,
            Some("2.1"),
            vec![strings(&[p, "use", "-g", "pipx:pkg@2.1"])],
        ),
        (
            &brew,
            ToolAction::Install,
            Some("1.0"),
            vec![strings(&[p, "install", "--cask", "owner/tap/cask"])],
        ),
        (
            &brew,
            ToolAction::Update,
            Some("1.1"),
            vec![strings(&[p, "upgrade", "--cask", "owner/tap/cask"])],
        ),
        (
            &scoop,
            ToolAction::Install,
            Some("1.0"),
            vec![
                strings(&[
                    p,
                    "bucket",
                    "add",
                    "bucket",
                    "https://example.invalid/bucket",
                ]),
                strings(&[p, "install", "bucket/app"]),
            ],
        ),
        (
            &scoop,
            ToolAction::Update,
            Some("1.1"),
            vec![strings(&[p, "update", "app"])],
        ),
    ];
    for (source, action, version, expected) in table {
        assert_eq!(
            steps(program, source, action, version),
            Some(expected),
            "{source:?} {action} {version:?}"
        );
    }

    let ToolSource::Archive { .. } = &seed().tools["gortex"].sources[3] else {
        panic!("gortex's fourth source is its archive");
    };
    for action in ToolAction::ALL {
        assert_eq!(
            steps(
                program,
                &seed().tools["gortex"].sources[3],
                *action,
                Some("1.0")
            ),
            None,
            "an archive runs no manager"
        );
    }
}

#[test]
fn a_manager_serves_only_its_own_platforms() {
    let platforms = [
        "linux-x86_64",
        "linux-aarch64",
        "darwin-x86_64",
        "darwin-aarch64",
        "windows-x86_64",
        "windows-aarch64",
    ];
    for platform in platforms {
        let windows = platform.starts_with("windows-");
        assert_eq!(
            Manager::Brew.serves(platform),
            !windows,
            "brew on {platform}"
        );
        assert_eq!(
            Manager::Scoop.serves(platform),
            windows,
            "scoop on {platform}"
        );
        assert!(Manager::Mise.serves(platform), "mise on {platform}");
        assert!(Manager::Uv.serves(platform), "uv on {platform}");
    }
    assert!(!Manager::Brew.serves("freebsd-x86_64"));
    assert_eq!(
        Manager::ALL
            .iter()
            .map(|m| m.probe_key())
            .collect::<Vec<_>>(),
        ["brew", "scoop", "mise", "uv"]
    );
    let sources = &seed().tools["gortex"].sources;
    assert_eq!(
        sources.iter().map(ToolSource::manager).collect::<Vec<_>>(),
        [
            Some(Manager::Brew),
            Some(Manager::Scoop),
            Some(Manager::Mise),
            None
        ]
    );
}

// ---------------------------------------------------------------------------------------------
// The manifests
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_tool_manifest_round_trips_and_the_agent_manifest_bytes_are_unchanged() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // The agent manifest: written through the shared writer, byte for byte what it always was.
    let mut agent = Manifest {
        consent: Some(consent()),
        installs: BTreeMap::new(),
    };
    agent.installs.insert("1.2.3".to_owned(), record());
    let agent_path = tmp.path().join("agent").join("manifest.json");
    agent
        .store(&agent_path)
        .await
        .expect("the agent manifest stores");
    let bytes = std::fs::read(&agent_path).expect("the agent manifest reads");
    assert_eq!(
        bytes,
        serde_json::to_vec_pretty(&agent).expect("serialises")
    );
    assert_eq!(Manifest::load(&agent_path).await, agent);

    // The tool manifest: an archive record and a manager record, each round-tripping.
    for installed in [
        ToolInstallRecord {
            route: "archive".to_owned(),
            version: "0.64.11".to_owned(),
            record: Some(record()),
            installed_at: instant(),
        },
        ToolInstallRecord {
            route: Manager::Uv.as_str().to_owned(),
            version: "1.0.0".to_owned(),
            record: None,
            installed_at: instant(),
        },
    ] {
        let manifest = ToolManifest {
            consent: Some(consent()),
            installed: Some(installed),
        };
        let path = tmp
            .path()
            .join("tools")
            .join("sample")
            .join("manifest.json");
        manifest
            .store(&path)
            .await
            .expect("the tool manifest stores");
        assert_eq!(ToolManifest::load(&path).await, manifest);
        let value: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("reads")).expect("JSON");
        assert!(value["installed"]["route"].is_string(), "{value}");
        assert!(value["installed"]["installed_at"].is_string(), "{value}");
        // No temporary is left beside it.
        let names: Vec<String> = std::fs::read_dir(path.parent().expect("a parent"))
            .expect("lists")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["manifest.json"]);
    }

    // Absent and unparsable both read as empty: a hand-edited file never blocks an install.
    let absent = tmp.path().join("absent.json");
    assert_eq!(ToolManifest::load(&absent).await, ToolManifest::default());
    let garbage = tmp.path().join("garbage.json");
    std::fs::write(&garbage, b"{not json").expect("writes");
    assert_eq!(ToolManifest::load(&garbage).await, ToolManifest::default());
    assert!(!ToolManifest::default().consent_covers(None, None));
}

#[test]
fn a_tool_manifest_consent_covers_only_the_same_terms() {
    let manifest = ToolManifest {
        consent: Some(consent()),
        installed: None,
    };
    assert!(manifest.consent_covers(Some("Apache-2.0"), None));
    assert!(!manifest.consent_covers(Some("MIT"), None));
    assert!(!manifest.consent_covers(Some("Apache-2.0"), Some("https://example.invalid/terms")));
}

#[test]
fn a_tool_entry_round_trips_through_serde() {
    for (key, entry) in &seed().tools {
        let text = serde_json::to_string(entry).expect("serialises");
        let back: ToolEntry = serde_json::from_str(&text).expect("deserialises");
        assert_eq!(&back, entry, "{key}");
    }
}
