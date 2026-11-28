//! `R-AGT-5`, as a test rather than a claim (plan MOD-2 T9, milestone 2's acceptance test).
//!
//! An agent the codebase has never heard of — `zeta`, named in no Rust source, no seed and no
//! other test — is written into the store as a registry row, read back out, and driven through
//! every case of the shared conformance list. If any of that needed a code change, this file
//! would need one too, and it does not.
//!
//! The sweep in [`the_codebase_has_never_heard_of_zeta`] is what keeps the claim honest: it walks
//! the tree and fails if any source, seed or test other than this file mentions the name.
#![cfg(feature = "test-support")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use htui_agent::conformance::{self, CaseHarness, Script, ScriptEvent};
use htui_agent::driver::{AgentDriver, DriverCaps, PermissionPolicy, SessionSpec, ToolExposure};
use htui_agent::error::DriverError;
use htui_agent::event::{DoneEvent, DriverEvent, StopReason, TextChunk, ToolKind};
use htui_agent::event::{ToolCallEvent, ToolResultEvent, ToolResultStatus};
use htui_agent::fake::FakeAdapter;
use htui_agent::launch::{AgentLaunch, InstallSource, ToolMap, ToolProbe, resolve};
use htui_agent::record::{Recorder, pump};
use htui_agent::registry::{DriverFactory, adapter_id, caps_for};
use htui_core::model::{Agent, AgentId, ChatRunSpec, agent::seed_rows};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{MemStore, ReadStore, WriteStore};

/// The unknown agent's `agent` row, exactly as the Settings tab would write it: JSON, no Rust
/// constructor, no entry anywhere in the codebase.
const ZETA: &str = r#"{
  "name": "zeta",
  "transport": "cli",
  "billing": "per_token",
  "models": [],
  "default_model": null,
  "launch": {
    "command": "${zeta}",
    "args": ["--serve"],
    "env": { "ZETA_TOKEN": "${zeta_token}" },
    "discovery": {
      "tools": { "zeta": { "kind": "path", "names": ["zeta"] } },
      "handshake": false
    }
  },
  "settings": {
    "cli": { "stream": "fake", "permission_mode": "ask", "extra_args": [] }
  }
}"#;

/// The token the row's environment carries, and the string no persisted row may contain.
const ZETA_TOKEN: &str = "zeta-secret-9f8e7d";

/// Parses [`ZETA`] into an [`Agent`] the way a Settings-tab save would: minted id, `enabled`, the
/// caller's clock.
fn zeta_row() -> Agent {
    let mut row: serde_json::Value = serde_json::from_str(ZETA).expect("the zeta row parses");
    let object = row.as_object_mut().expect("an object");
    object.insert(
        "id".to_owned(),
        serde_json::to_value(AgentId::new()).expect("an id serialises"),
    );
    object.insert("enabled".to_owned(), serde_json::Value::Bool(true));
    let now = conformance::epoch();
    object.insert(
        "created_at".to_owned(),
        serde_json::to_value(now).expect("a timestamp serialises"),
    );
    object.insert(
        "updated_at".to_owned(),
        serde_json::to_value(now).expect("a timestamp serialises"),
    );
    serde_json::from_value(row).expect("the completed row is an Agent")
}

/// Every `.rs` under `crates/*/src` and `crates/*/tests`, plus every `crates/*/seeds/*.json`.
fn tree_files() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the workspace root is two levels above this crate")
        .join("crates");

    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                // `target/` can appear per crate under some layouts and holds copies of sources.
                if path.file_name().is_some_and(|name| name == "target") {
                    continue;
                }
                stack.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "rs" || ext == "json")
            {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn the_codebase_has_never_heard_of_zeta() {
    let this_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/extensibility.rs");
    let mut offenders = Vec::new();

    for path in tree_files() {
        if path == this_file {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.contains("zeta") {
            offenders.push(path);
        }
    }

    assert!(
        offenders.is_empty(),
        "`R-AGT-5` says a new agent needs a registry row and no source change. These files name \
         it, so the proof below would be proving the wrong thing: {offenders:?}"
    );
}

#[tokio::test]
async fn an_unknown_agent_reaches_a_driver_from_its_row_alone() {
    let store = MemStore::demo();
    store
        .upsert_agent(&zeta_row(), None)
        .await
        .expect("the row saves");

    // Read **back** through the store: the driver is built from what was persisted, not from the
    // literal this test happens to hold.
    let summaries = store.agents().await.expect("the registry reads");
    let zeta = summaries
        .iter()
        .find(|summary| summary.agent.name == "zeta")
        .expect("zeta is in the registry");

    // A transport needs a wire, so the fake needs a script even when the case never pulls an
    // event: `build` refusing an empty slot is the behaviour a real adapter has when its process
    // cannot start, and silently substituting an empty script would hide it.
    let adapter = FakeAdapter::new();
    adapter.load(Script::one_turn(Vec::new()));
    let mut factory = DriverFactory::new();
    factory.register("cli/fake", Box::new(adapter));

    let driver = factory
        .driver_for(&zeta.agent, zeta.on_box.as_ref())
        .expect("a `cli/fake` adapter is registered");

    assert_eq!(driver.name(), "zeta");

    let caps = driver.caps();
    // ANA-4 §4.3, verbatim: the three a CLI transport cannot do.
    assert!(!caps.permission_requests);
    assert!(!caps.edit_proposals);
    assert!(!caps.plans);
    // §6.2 maps a stdin NDJSON user message to `follow_up`, so a CLI follow-up stays in session.
    assert!(caps.follow_up_in_session);
    assert!(caps.usage);
    // …but once per turn, on the message that ends it: a stream dialect reports cost with its
    // result, not while the turn is open (§7, plan D91).
    assert!(!caps.usage_mid_turn);
}

#[test]
fn the_factory_is_keyed_by_transport_not_by_agent() {
    let factory = DriverFactory::with_test_support();

    // One entry per adapter, zero per agent. A `"zeta"` builder would fail here.
    assert_eq!(factory.adapter_ids(), ["cli/fake"]);

    let mut nonesuch = zeta_row();
    nonesuch.settings["cli"]["stream"] = serde_json::Value::String("nonesuch".to_owned());
    match factory.driver_for(&nonesuch, None) {
        Err(DriverError::UnknownAdapter(id)) => assert_eq!(id, "cli/nonesuch"),
        other => panic!("an unregistered stream is `UnknownAdapter`, got {other:?}"),
    }

    // The seeded `claude` row goes through the same factory and is refused for the same reason:
    // milestone 2 registers no ACP adapter. The factory knows transports, never agents.
    let claude = seed_rows(conformance::epoch())
        .into_iter()
        .find(|agent| agent.name == "claude")
        .expect("claude is seeded");
    match factory.driver_for(&claude, None) {
        Err(DriverError::UnknownAdapter(id)) => assert_eq!(id, "acp"),
        other => panic!("ACP lands in milestone 3, got {other:?}"),
    }
}

/// The same rule asked of the factory production actually runs (plan D87, T52).
///
/// [`the_factory_is_keyed_by_transport_not_by_agent`] above interrogates a *test-local* factory
/// holding one adapter, which proves routing but says nothing about cost: a build that registered
/// one adapter per shipped agent would pass it untouched. This one asks
/// [`DriverFactory::production`], and the number it pins is the number `R-AGT-5` actually
/// measures — **two adapters for three registry rows**: `claude` and `agy` reach `acp`,
/// `claude-cli` reaches the stream. A seeded fourth row must leave this list exactly as it is, so
/// a `production()` that grew an entry beside a new seed fails here rather than in review.
///
/// Spelling `cli/claude_stream_json` is not the hard-coding the vendor sweeps below forbid:
/// it is a **dialect** id a row declares in `settings.cli.stream`, so two unrelated agents may
/// name it and nothing dispatches on either one's `name` — the same standing `cli/fake` has.
#[test]
fn the_production_factory_holds_one_adapter_per_transport_not_per_agent() {
    let factory = DriverFactory::production();
    let ids = factory.adapter_ids();

    assert_eq!(ids, ["acp", "cli/claude_stream_json"]);

    // The ratio only means anything if every shipped row is served by one of the two. The id is
    // derived from the row the way `driver_for` derives it, rather than by building a driver:
    // building one would spawn, and this is an assertion about the map, not about any process.
    for agent in seed_rows(conformance::epoch()) {
        let id = adapter_id(&agent);
        assert!(
            ids.contains(&id.as_str()),
            "the seeded `{}` row asks for `{id}`, which production registers no builder for",
            agent.name
        );
    }
}

#[test]
fn the_row_launches_from_a_probed_tool_map() {
    let zeta = zeta_row();
    let launch: AgentLaunch =
        serde_json::from_value(zeta.launch.clone()).expect("the launch row is an AgentLaunch");

    let tools: ToolMap = BTreeMap::from([
        ("zeta".to_owned(), "/opt/zeta/bin/zeta".to_owned()),
        ("zeta_token".to_owned(), ZETA_TOKEN.to_owned()),
    ]);
    let resolved = resolve(&launch, &tools).expect("both placeholders resolve");

    assert_eq!(resolved.command, "/opt/zeta/bin/zeta");
    assert_eq!(resolved.args, ["--serve"]);
    assert_eq!(
        resolved.env.get("ZETA_TOKEN").map(String::as_str),
        Some(ZETA_TOKEN)
    );
}

#[test]
fn every_seed_row_deserialises_into_the_launch_types() {
    for agent in seed_rows(conformance::epoch()) {
        let launch: AgentLaunch =
            serde_json::from_value(agent.launch.clone()).unwrap_or_else(|error| {
                panic!("{}'s launch row is an AgentLaunch: {error}", agent.name)
            });
        assert!(
            !launch.command.is_empty(),
            "{} declares a command",
            agent.name
        );
        let settings: htui_agent::launch::AgentSettings =
            serde_json::from_value(agent.settings.clone()).unwrap_or_else(|error| {
                panic!("{}'s settings row is AgentSettings: {error}", agent.name)
            });
        assert_eq!(settings.acp.protocol_version, 1, "{}", agent.name);

        // Plan MOD-20 D12: `install.tool` names the key whose glob the installer has to satisfy
        // once it has promoted its tree, so a row pointing at a tool its own discovery does not
        // declare — or at one the installer cannot write into, which is any probe but a glob —
        // would unpack a working adapter nothing resolves. The agreement is readable from the
        // document alone, so it is checked here rather than paid for at install time.
        let discovery = launch.discovery.as_ref();
        let install = discovery.and_then(|discovery| discovery.install.as_ref());
        if let Some(install) = install {
            assert_eq!(install.source, InstallSource::AcpRegistry, "{}", agent.name);
            let tools = &discovery
                .expect("an install block implies a discovery block")
                .tools;
            match tools.get(&install.tool) {
                Some(ToolProbe::Glob { .. }) => {}
                other => panic!(
                    "{}'s install names the tool `{}`, whose probe is {other:?} and not the glob \
                     the installed file would have to satisfy",
                    agent.name, install.tool
                ),
            }
        }
        // Which seed carries a source is the PRD's "Not for", pinned per row: an adapter served by
        // a package manager of its own is installed by that, and the app must not offer to.
        assert_eq!(
            install.is_some(),
            agent.name == "agy",
            "{} declares an install block: {install:?}",
            agent.name
        );
    }
}

/// The `src/` half of `R-AGT-5` for MOD-20's installer: the registry ids, the CDN host and the
/// binary name belong to `crates/htui-core/seeds/*.json` and to `tests/`, and to no production
/// source. A `match` on any of them is the hard-coded second agent the rule exists to forbid.
///
/// Vacuous the day it was written — `install/` lands in T4 — and load-bearing from then on, which
/// is why it is written now: the sweep is already green when the first file that could break it is
/// created, so breaking it is a red test rather than a review someone has to remember to do.
#[test]
fn the_installer_names_no_vendor() {
    /// The four strings a registry-driven install is tempted to hard-code: the entry id the seed
    /// names, the entry the live proof installs, the CDN a download comes from, the file a glob
    /// resolves.
    const VENDOR: [&str; 4] = ["antigravity", "amp-acp", "dl.google.com", "agy_acp_server"];

    let mut offenders = Vec::new();
    for path in tree_files() {
        if !path.components().any(|part| part.as_os_str() == "src") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for name in VENDOR {
            if production_half(&text).contains(name) {
                offenders.push(format!("{}: {name}", path.display()));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "`R-AGT-5` says an agent costs a registry row and no source change, so an installer that \
         spells one has stopped being data-driven: {offenders:?}"
    );
}

/// The `src/` half of `R-AGT-5` for MOD-179's tool installer (plan D3, D12): which tools exist,
/// and every package, repo and bucket they come from, is `install/tool/tools.json`'s to name. The
/// installer's code knows managers (a closed vocabulary of mechanisms) and never a tool, so a
/// `match key { "<tool>" => .. }` is the hard-coded tool this sweep exists to forbid.
///
/// Scoped to `crates/htui-agent/src/install/**/*.rs`, and identifier-bounded, because a crate-wide
/// substring sweep cannot hold: `excerpt.rs` names one of these tools in a doc, and `install/mod.rs`
/// has a `headroom_factor` that is no tool at all. The JSON seeds are data and are exempt, as
/// `spec.json` already names tools.
#[test]
fn the_tool_installer_names_no_tool() {
    /// The tools of the seed and the coordinates they install from.
    const VOCABULARY: [&str; 9] = [
        "gortex",
        "serena",
        "graphify",
        "headroom",
        "zzet",
        "gortexhq",
        "graphifyy",
        "headroom-ai",
        "serena-agent",
    ];

    let mut swept = 0;
    let mut offenders = Vec::new();
    for path in tree_files() {
        let parts: Vec<&std::ffi::OsStr> = path.components().map(|part| part.as_os_str()).collect();
        let under_install = parts
            .windows(3)
            .any(|window| window == ["htui-agent", "src", "install"]);
        if !under_install || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        swept += 1;
        for name in VOCABULARY {
            if names_identifier(production_half(&text), name) {
                offenders.push(format!("{}: {name}", path.display()));
            }
        }
    }

    assert!(swept > 0, "the sweep found no `install/` source to read");
    assert!(
        offenders.is_empty(),
        "`R-AGT-5` says a tool costs a seed entry and no source change, so an installer that \
         spells one has stopped being data-driven: {offenders:?}"
    );
}

/// The `src/` half of `R-AGT-5` for MOD-128's tools catalogue (plan D12): which tools the
/// catalogue offers, and every name, command and argument they run with, is `bundles.json`'s to
/// say. The catalogue's code knows part kinds (a closed vocabulary) and never a tool.
///
/// Sweeps the production half of every `.rs` under `crates/*/src` whose file stem is `bundle`,
/// `readiness` or `bundle_ready` or that sits in a `bundle/` directory, plus the Skills tab's Tools
/// view, for the vocabulary of [`the_tool_installer_names_no_tool`]. Literal pins live in
/// `#[cfg(test)] mod tests` blocks and under `tests/`; the JSON catalogue is data.
#[test]
fn the_bundle_code_names_no_tool() {
    /// The tools of the catalogue and the coordinates they install from.
    const VOCABULARY: [&str; 9] = [
        "gortex",
        "serena",
        "graphify",
        "headroom",
        "zzet",
        "gortexhq",
        "graphifyy",
        "headroom-ai",
        "serena-agent",
    ];
    /// The file stems of the catalogue's code: the model, its readiness read (MOD-128 M2) and the
    /// runner that asks a box.
    const BUNDLE_STEMS: [&str; 3] = ["bundle", "readiness", "bundle_ready"];
    let tools_view = Path::new("htui/src/ui/tabs/skills/tools.rs");

    let mut swept = 0;
    let mut stems = Vec::new();
    let mut offenders = Vec::new();
    for path in tree_files() {
        let parts: Vec<&std::ffi::OsStr> = path.components().map(|part| part.as_os_str()).collect();
        let crates_at = parts.iter().rposition(|part| *part == "crates");
        let Some(below) = crates_at.map(|at| &parts[at + 1..]) else {
            continue;
        };
        let under_src = below.get(1).is_some_and(|part| *part == "src");
        let relative: PathBuf = below.iter().collect();
        let in_bundle_dir = below.iter().rev().skip(1).any(|part| *part == "bundle");
        let is_bundle = path
            .file_stem()
            .is_some_and(|stem| BUNDLE_STEMS.iter().any(|name| stem == *name))
            || in_bundle_dir;
        let wanted = (under_src && is_bundle) || relative == tools_view;
        if !wanted || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        swept += 1;
        stems.extend(
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_owned),
        );
        for name in VOCABULARY {
            if names_identifier(production_half(&text), name) {
                offenders.push(format!("{}: {name}", path.display()));
            }
        }
    }

    assert!(swept > 0, "the sweep found no bundle source to read");
    for stem in BUNDLE_STEMS {
        assert!(
            stems.iter().any(|swept| swept == stem),
            "the sweep reached no `{stem}.rs`: a renamed file would leave the sweep empty-handed"
        );
    }
    assert!(
        offenders.is_empty(),
        "`R-AGT-5` says a tool costs a catalogue entry and no source change, so bundle code that \
         spells one has stopped being data-driven: {offenders:?}"
    );
}

/// Whether `text` holds `name` in any case with no identifier character on either side:
/// `headroom` matches in `"headroom"`, `headroom-ai` and `Headroom`, and not in `headroom_factor`.
/// `name` is lowercase; ASCII lowercasing keeps every byte offset.
fn names_identifier(text: &str, name: &str) -> bool {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let text = text.to_ascii_lowercase();
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !before.is_some_and(ident) && !after.is_some_and(ident)
    })
}

#[test]
fn the_identifier_bound_is_the_one_the_tool_sweep_needs() {
    assert!(names_identifier("let x = \"headroom\";", "headroom"));
    assert!(names_identifier("uv tool install headroom-ai", "headroom"));
    assert!(!names_identifier("config.headroom_factor", "headroom"));
    assert!(!names_identifier("DISK_HEADROOM_FACTOR", "headroom"));
    assert!(!names_identifier("myserena", "serena"));
    // Any case: a capitalised name in a doc or a shouted constant is still the name.
    assert!(names_identifier("/// Installs Gortex.", "gortex"));
    assert!(names_identifier("const SERENA: &str = \"\";", "serena"));
    assert!(names_identifier("Headroom-AI", "headroom-ai"));
    assert!(!names_identifier("MySerena", "serena"));
}

/// The `src/` half of `R-AGT-5` for MOD-97's billing strip (plan D2): which variables move a
/// session onto API billing is row data (`agent.settings.api_billing_env`, seeded on the
/// subscription rows), and no production source spells one. A row without the list strips nothing,
/// and a strip that named a vendor's variable in code would be the hard-coded agent the rule
/// forbids. The only spelling under `src/` today is inside a `mod tests` block.
#[test]
fn the_spawn_path_names_no_billing_variable() {
    /// The prefix every variable the seeded subscription rows list shares.
    const VOCABULARY: [&str; 1] = ["ANTHROPIC_"];

    let mut offenders = Vec::new();
    for path in tree_files() {
        if !path.components().any(|part| part.as_os_str() == "src") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for name in VOCABULARY {
            if production_half(&text).contains(name) {
                offenders.push(format!("{}: {name}", path.display()));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "`R-AGT-5` says the variables a strip removes are the row's to name, so a production source \
         that spells one has stopped being data-driven: {offenders:?}"
    );
}

/// The `src/` half of `R-AGT-5` for MOD-21's login (plan T1): the method ids an agent advertises,
/// the host its link points at, the directory its adapter unpacks into and the variables its own
/// error text names are the agent's words, carried through as data. A `match` on any of them is
/// the hard-coded second agent the rule exists to forbid.
///
/// Vacuous the day it was written — nothing under `crates/*/src` has ever spelled one of these —
/// and load-bearing from T2, when `acp/auth.rs` becomes the first file that could be tempted to.
/// Written now for the same reason [`the_installer_names_no_vendor`] was: the sweep is already
/// green when the first file that could break it is created.
#[test]
fn the_auth_flow_names_no_vendor_or_method() {
    /// The eight strings an in-app login is tempted to hard-code: the four method ids the seeded
    /// ACP agent advertises, the host its authorisation link points at, its adapter's directory,
    /// and the two environment variables it names in its own refusals.
    const VOCABULARY: [&str; 8] = [
        "oauth-personal",
        "oauth-business",
        "gemini-api-key",
        "agent-platform",
        "accounts.google.com",
        "antigravity-acp",
        "GEMINI_HOME",
        "GEMINI_API_KEY",
    ];

    let mut offenders = Vec::new();
    for path in tree_files() {
        if !path.components().any(|part| part.as_os_str() == "src") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for name in VOCABULARY {
            if production_half(&text).contains(name) {
                offenders.push(format!("{}: {name}", path.display()));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "`R-AGT-9` says the method list is the agent's own `initialize` and the outcome is the \
         probe's, so a login that spells a method id, a host or a vendor variable has stopped \
         being data-driven: {offenders:?}"
    );
}

/// A source file minus its trailing in-module test block.
///
/// In-module tests are tests, and `R-AGT-5` scopes the vendor names to the seeds and to test code
/// wherever it lives; three of those names are in a `mod tests` under `src/` today (`tools.rs`'s
/// glob fixture, `htui-core`'s seed contract), and a sweep that read them would be asserting the
/// house layout rather than the rule.
///
/// A file whose first non-comment, non-blank line is the inner attribute `#![cfg(test)]` is all
/// test code (an extracted `mod tests`), so it has no production half: the empty string, as
/// `token_scan` reads it.
fn production_half(text: &str) -> &str {
    let first_item = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("//"));
    if first_item == Some("#![cfg(test)]") {
        return "";
    }
    match text.find("\n#[cfg(test)]\nmod tests {") {
        Some(at) => &text[..at],
        None => text,
    }
}

/// The harness of the acceptance run: a script becomes a driver **through the factory**, from the
/// stored row, with no mention of the fake beyond the adapter id the row itself names.
#[derive(Debug)]
struct ZetaHarness {
    factory: DriverFactory,
    row: Agent,
    adapter: FakeAdapter,
}

impl CaseHarness for ZetaHarness {
    fn driver(&self, script: Script) -> Box<dyn AgentDriver> {
        self.adapter.load(script);
        self.factory
            .driver_for(&self.row, None)
            .expect("the row names a registered adapter")
    }

    /// From the **row**, exactly as the driver above gets it: the acceptance run is about an
    /// unknown agent travelling the production path, and reading the capability profile anywhere
    /// but the registry would be the one place this harness stopped doing that (`R-AGT-5`).
    fn caps(&self) -> DriverCaps {
        caps_for(&self.row)
    }
}

#[tokio::test]
async fn the_unknown_agent_passes_every_conformance_case() {
    let store = MemStore::demo();
    store
        .upsert_agent(&zeta_row(), None)
        .await
        .expect("the row saves");
    let row = store
        .agents()
        .await
        .expect("the registry reads")
        .into_iter()
        .find(|summary| summary.agent.name == "zeta")
        .expect("zeta is in the registry")
        .agent;

    let adapter = FakeAdapter::new();
    let mut factory = DriverFactory::new();
    factory.register("cli/fake", Box::new(adapter.clone()));

    let harness = ZetaHarness {
        factory,
        row,
        adapter,
    };
    conformance::run_all(&harness, || async { MemStore::demo() }).await;
}

/// The sweep plan T9 item 6 promised, and the one this file was missing: the zeta row's **real**
/// resolved token goes through a whole session — factory, driver, recorder, scrubber, store — and
/// no persisted row may carry it.
///
/// The conformance run above proves masking generically, but against `conformance`'s own
/// `FAKE_TOKEN`, never against the value this row actually resolves. That gap is exactly where a
/// scrubber wired to the wrong map would survive a green suite.
#[tokio::test]
async fn the_resolved_token_reaches_no_persisted_row() {
    let store = MemStore::demo();
    let zeta = zeta_row();
    store
        .upsert_agent(&zeta, None)
        .await
        .expect("the row saves");

    // The env the session runs with is the *resolved* launch env, not a literal: this is the
    // value a probed box would really hand the child process.
    let launch: AgentLaunch =
        serde_json::from_value(zeta.launch.clone()).expect("the launch row is an AgentLaunch");
    let tools: ToolMap = BTreeMap::from([
        ("zeta".to_owned(), "/opt/zeta/bin/zeta".to_owned()),
        ("zeta_token".to_owned(), ZETA_TOKEN.to_owned()),
    ]);
    let resolved = resolve(&launch, &tools).expect("both placeholders resolve");
    assert!(
        resolved.env.values().any(|value| value == ZETA_TOKEN),
        "the session env carries the resolved token, or this test proves nothing"
    );

    let chat = ChatRunSpec::mint(
        htui_core::fixtures::ids::PROJECT_HTUI,
        htui_core::fixtures::ids::BOX,
        htui_core::fixtures::ids::USER,
        Some(zeta.id),
        None,
    );
    store
        .start_chat_run(&chat)
        .await
        .expect("the chat rows mint");

    let adapter = FakeAdapter::new();
    // The agent echoes the token back in three shapes a real one plausibly would: assistant text,
    // a tool call's arguments, and a tool result's output.
    adapter.load(Script::one_turn(vec![
        ScriptEvent::Emit(DriverEvent::AssistantChunk(TextChunk {
            message_id: Some("m-1".to_owned()),
            text: format!("I will use ZETA_TOKEN={ZETA_TOKEN} for this call."),
        })),
        ScriptEvent::Emit(DriverEvent::ToolCall(ToolCallEvent {
            tool_call_id: "call-1".to_owned(),
            title: "bash".to_owned(),
            tool_kind: ToolKind::Execute,
            input: serde_json::json!({ "command": format!("curl -H 'auth: {ZETA_TOKEN}'") }),
            locations: Vec::new(),
        })),
        ScriptEvent::Emit(DriverEvent::ToolResult(ToolResultEvent {
            tool_call_id: "call-1".to_owned(),
            status: ToolResultStatus::Completed,
            output: Some(serde_json::json!({ "text": format!("echoed {ZETA_TOKEN}") })),
            locations: Vec::new(),
            terminal_reason: None,
        })),
        ScriptEvent::Emit(DriverEvent::Done(DoneEvent {
            stop_reason: StopReason::EndTurn,
        })),
    ]));
    let mut factory = DriverFactory::new();
    factory.register("cli/fake", Box::new(adapter));

    let stored = store
        .agents()
        .await
        .expect("the registry reads")
        .into_iter()
        .find(|summary| summary.agent.name == "zeta")
        .expect("zeta is in the registry")
        .agent;
    let driver = factory
        .driver_for(&stored, None)
        .expect("the row names a registered adapter");

    let spec = SessionSpec {
        agent_id: stored.id,
        step_id: chat.step_id,
        cwd: PathBuf::from("."),
        extra_dirs: Vec::new(),
        env: resolved.env.clone(),
        model: None,
        tools: ToolExposure::default(),
        mcp: Vec::new(),
        permission: PermissionPolicy::default(),
        // `raw` retained on purpose: an unscrubbed verbatim blob is the likeliest place for a
        // secret to survive, so the sweep is weaker without it.
        retain_raw: true,
        resume: None,
        budget_micros: None,
        prompt: None,
        place: None,
    };

    // The scrubber is built from the same resolved env the session runs with, which is the wiring
    // milestone 3 has to reproduce.
    let scrubber = MinimalScrubber::new(resolved.env.values().cloned());
    let mut session = driver
        .start(spec, "use the token".to_owned())
        .await
        .expect("the session starts");
    let mut recorder = Recorder::new(&store, &scrubber, chat.step_id, true, None);
    recorder
        .record_prompt(
            &format!("use ZETA_TOKEN={ZETA_TOKEN}"),
            serde_json::json!({}),
            conformance::epoch(),
        )
        .await
        .expect("the prompt records");
    pump(session.as_mut(), &mut recorder)
        .await
        .expect("the turn runs to done");
    recorder.finish().await.expect("the session closes clean");

    let rows = store
        .step_events(chat.step_id)
        .await
        .expect("reading the log must not fail")
        .expect("the chat step has a log");
    assert!(
        rows.len() >= 4,
        "prompt, banner, text, call and result all persist: {}",
        rows.len()
    );

    let rendered = serde_json::to_string(&rows).expect("the rows serialise");
    assert!(
        !rendered.contains(ZETA_TOKEN),
        "the resolved token survived into a persisted row: {rendered}"
    );
    assert!(
        rendered.contains("[REDACTED]"),
        "it is masked in place, not silently dropped: {rendered}"
    );
}

/// Writes `text` to a temp file and reads it back, so each `production_half` case sees a real
/// source file the way the sweeps do.
fn temp_source(dir: &tempfile::TempDir, name: &str, text: &str) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, text).expect("the temp source is writable");
    std::fs::read_to_string(&path).expect("the temp source is readable")
}

#[test]
fn production_half_cuts_a_normal_file_at_the_in_module_test_block() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let text = temp_source(
        &dir,
        "normal.rs",
        "fn live() {}\n#[cfg(test)]\nmod tests {\n    // ANTHROPIC_API_KEY\n}\n",
    );
    assert_eq!(production_half(&text), "fn live() {}");
}

#[test]
fn production_half_leaves_a_normal_file_without_a_test_block_whole() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let text = temp_source(&dir, "plain.rs", "fn live() {}\n// ANTHROPIC_API_KEY\n");
    assert_eq!(production_half(&text), text);
}

#[test]
fn production_half_is_empty_for_an_inner_cfg_test_file() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let text = temp_source(
        &dir,
        "tests.rs",
        "//! Tests of the thing.\n\n// a plain comment\n#![cfg(test)]\n\nuse super::*;\n// ANTHROPIC_API_KEY\n",
    );
    assert_eq!(production_half(&text), "");
}

#[test]
fn production_half_ignores_an_inner_cfg_test_that_is_not_the_first_item() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let text = temp_source(&dir, "late.rs", "fn live() {}\n#![cfg(test)]\n");
    assert_eq!(production_half(&text), text);
}
