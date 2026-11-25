//! The tools catalogue (MOD-128 M1, `R-LATER-7`, `R-AGT-10`): which coding tools htui offers per
//! project, the compiled `bundles.json` that names them, the pure seed plan both stores write,
//! and the pure rule that turns a project's switches into what is on.
//!
//! A **bundle entry** is one tool: its roles, version range, the languages it reads, and its
//! **parts**. Part kinds are a closed vocabulary in code ([`BundlePartKind`]); which tools exist,
//! and every name, command and argument they need, is the file's to say. No source under `src/`
//! names a tool (the `the_bundle_code_names_no_tool` sweep in `htui-agent`'s
//! `tests/extensibility.rs`); literal pins live in this file's test block.
//!
//! The store keeps desired state only (ANA-40 §5.1): entry revisions, the `mcp_server` row each
//! `mcp_server` part owns, and per-project switches. Definitions stay compiled.
//!
//! An entry's `ready` block (MOD-128 M2) says how its readiness is read: which binary part to
//! resolve, the one read-only command that asks its daemon for a state, and where an LLM
//! provider may be seen. It is data for [`crate::model::readiness`] and the runner, stored
//! nowhere, so the catalogue's revision does not move with it.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::ids::{McpServerId, ProjectId, UserId};
use crate::model::mcp::{
    EnvValue, McpServer, McpTransport, NewMcpServer, is_env_name, new_mcp_server_refusal,
    tools_refusal,
};
use crate::model::skill_language;
use crate::store::has_nul;

/// The shape of `bundles.json` this build reads. A file with a higher format needs a newer htui.
pub const BUNDLE_FORMAT: u32 = 1;

/// The placeholders a hygiene value may hold; the run substitutes htui's data and cache
/// directories for them.
pub const PLACEHOLDERS: [&str; 2] = ["{htui_data}", "{htui_cache}"];

/// The one placeholder an [`LlmFile::path`] holds, at its start: the user's home directory.
pub const HOME_PLACEHOLDER: &str = "{home}";

/// The bundled catalogue's text, compiled in.
const BUNDLED_TEXT: &str = include_str!("bundles.json");

/// The longest entry or part key, in bytes.
const KEY_MAX: usize = 32;

/// The deadline a daemon probe may ask for, in milliseconds.
const DEADLINE_MS: core::ops::RangeInclusive<u32> = 500..=30_000;

/// The parsed `bundles.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleCatalogue {
    /// The file's shape; at most [`BUNDLE_FORMAT`].
    pub format: u32,
    /// The catalogue's revision, stored per entry; a higher one rewrites owned rows at the next
    /// seed. At most `i32::MAX` (the column is an `INTEGER`).
    pub revision: u32,
    /// The entries by key, in key byte order.
    pub entries: BTreeMap<String, BundleEntry>,
}

str_enum!(
    /// What an entry is for (ANA-39 §7).
    BundleRole {
        /// Reads indexed source for the agent.
        Reader => "reader",
        /// Supplies a pre-run excerpt of the code relevant to a task.
        Excerpt => "excerpt",
        /// Answers architecture questions over a graph of the codebase.
        Architecture => "architecture",
        /// Compresses tool output.
        Compressor => "compressor",
    }
);

str_enum!(
    /// Whether an entry is on for a project with no switch of its own.
    BundleDefault {
        /// On for a project whose type is a coding type.
        Coding => "coding",
        /// Off everywhere.
        Off => "off",
    }
);

/// One tool of the catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleEntry {
    /// Display name.
    pub name: String,
    /// One-line description.
    pub description: String,
    /// What the entry is for; non-empty, no duplicates.
    pub roles: Vec<BundleRole>,
    /// The one reader a coding project gets by default; at most one entry holds it.
    pub mandatory_reader: bool,
    /// Whether the entry is on for a project with no switch.
    pub default: BundleDefault,
    /// The tool installer's seed key that installs the entry, if any.
    pub install: Option<String>,
    /// The languages the entry reads, from the skill language map.
    pub languages: Vec<String>,
    /// The releases the entry was verified against.
    pub version: VersionRange,
    /// The tool preset an `mcp_server` part starts with, as the tool spells it.
    pub preset: Option<String>,
    /// Tool names the entry's server is expected to publish under its preset.
    pub expected_tools: Vec<String>,
    /// Tool names that edit, which the preset leaves out; disjoint from `expected_tools`.
    pub edit_tools: Vec<String>,
    /// The command that prints a task excerpt, if the entry has the `excerpt` role.
    pub excerpt: Option<ExcerptCommand>,
    /// Environment and arguments that keep the tool offline and inside htui's directories.
    pub hygiene: Hygiene,
    /// The entry's parts, in file order; at least one.
    pub parts: Vec<BundlePart>,
    /// How the entry's readiness is read (MOD-128 M2). Required, so a new entry must say, even
    /// when it says nothing beyond its binary. Not stored, so it moves no seed plan.
    pub ready: ReadyProbe,
}

/// A release range: `min` inclusive, `below` exclusive (no ceiling when `None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionRange {
    /// The lowest verified release, dotted numerics.
    pub min: String,
    /// The first release not verified, dotted numerics above `min`.
    pub below: Option<String>,
}

impl VersionRange {
    /// Whether `version` is in the range: at least `min`, below `below` when there is one.
    /// Dotted numeric compare with a missing part read as 0 (`0.64` is `0.64.0`); `None` for a
    /// string that is not a dotted numeric release, which no range can judge.
    #[must_use]
    pub fn admits(&self, version: &str) -> Option<bool> {
        let version = release(version)?;
        let floor = release(&self.min)?;
        if release_cmp(&version, &floor).is_lt() {
            return Some(false);
        }
        let Some(below) = &self.below else {
            return Some(true);
        };
        let ceiling = release(below)?;
        Some(release_cmp(&version, &ceiling).is_lt())
    }
}

/// The command an excerpt runs; the run appends the task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExcerptCommand {
    /// The program.
    pub command: String,
    /// Its arguments.
    pub args: Vec<String>,
}

/// Environment and arguments a tool runs under. Values may hold [`PLACEHOLDERS`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hygiene {
    /// Environment variables, in order.
    pub env: Vec<(String, String)>,
    /// Arguments of the tool's build command.
    pub args: Vec<String>,
}

/// How one entry's readiness is read (MOD-128 M2 plan D2): presence and version from the entry's
/// binary part, plus an optional daemon state and an optional LLM-provider fact. No command name
/// lives in code; the probe runs the binary part's resolved tool with [`DaemonProbe::args`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadyProbe {
    /// The key of the entry's `binary` part; its probe key names the tool to resolve.
    pub binary: String,
    /// The read-only command that asks the tool's daemon for its state; set exactly when the
    /// entry has a `daemon` part.
    pub daemon: Option<DaemonProbe>,
    /// Where an LLM provider may be seen, for a tool that needs one.
    pub llm: Option<LlmProbe>,
}

/// The one command that reads a daemon's state, and how its answer is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonProbe {
    /// The arguments after the resolved binary; non-empty, no NUL, no `{`. Never a command that
    /// starts a daemon, and never one that recounts the store or never exits.
    pub args: Vec<String>,
    /// The longest the command may run, in milliseconds, `500..=30000`.
    pub deadline_ms: u32,
    /// The JSON field of the answer that says the daemon is ready (a boolean).
    pub ready_field: String,
    /// The JSON field of the answer that holds the daemon's version, as text.
    pub version_field: String,
    /// A regular expression with exactly one capture group, applied to the version text; the
    /// group is the dotted numeric release.
    pub version_pattern: String,
    /// The exit code that means the daemon is up but still loading, `1..=255`.
    pub warming_exit: u8,
    /// The release the command was shown read-only on; inside the entry's version range.
    pub verified_on: String,
}

/// Where an LLM provider may be seen from this process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmProbe {
    /// Environment variables whose being set names a provider.
    pub env: Vec<String>,
    /// Files one of whose lines names a provider, in order.
    pub files: Vec<LlmFile>,
}

/// One file an [`LlmProbe`] reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmFile {
    /// The path, starting with [`HOME_PLACEHOLDER`] and a slash; the reader expands it.
    pub path: String,
    /// A regular expression a line of the file matches when it names a provider.
    pub line: String,
}

/// One part of an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawPart", into = "RawPart")]
pub struct BundlePart {
    /// The part's key, unique in its entry.
    pub key: String,
    /// Whether a switchable part is on while its entry is (default `true`); always `true` for an
    /// observed part.
    pub default: bool,
    /// What the part is.
    pub kind: BundlePartKind,
}

/// The closed vocabulary of part kinds (serde tag `kind`). Only an `mcp_server` part becomes a
/// Toolbox row and is switchable; `daemon` and `binary` parts are observed and follow their
/// entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundlePartKind {
    /// An `mcp_server` row the seed creates and owns.
    McpServer {
        /// The row's definition.
        server: PartServer,
    },
    /// A background process the tool runs.
    Daemon,
    /// The tool's executable, found by a box probe.
    Binary {
        /// The box probe spec's tool key.
        probe: String,
    },
}

impl BundlePartKind {
    /// The serde tag.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::McpServer { .. } => "mcp_server",
            Self::Daemon => "daemon",
            Self::Binary { .. } => "binary",
        }
    }
}

impl BundlePart {
    /// Whether the part is a switch of its own (an `mcp_server` part).
    #[must_use]
    pub const fn switchable(&self) -> bool {
        matches!(self.kind, BundlePartKind::McpServer { .. })
    }

    /// The server of an `mcp_server` part.
    #[must_use]
    pub const fn server(&self) -> Option<&PartServer> {
        match &self.kind {
            BundlePartKind::McpServer { server } => Some(server),
            _ => None,
        }
    }
}

/// The file's spelling of a part, strict, before its kind is checked.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPart {
    key: String,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<PartServer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    probe: Option<String>,
}

impl TryFrom<RawPart> for BundlePart {
    type Error = String;

    fn try_from(raw: RawPart) -> Result<Self, String> {
        let RawPart {
            key,
            kind,
            default,
            server,
            probe,
        } = raw;
        let kind = match (kind.as_str(), server, probe) {
            ("mcp_server", Some(server), None) => {
                return Ok(Self {
                    key,
                    default: default.unwrap_or(true),
                    kind: BundlePartKind::McpServer { server },
                });
            }
            ("mcp_server", None, _) => {
                return Err(format!("the mcp_server part `{key}` needs a `server`"));
            }
            ("daemon", None, None) => BundlePartKind::Daemon,
            ("binary", None, Some(probe)) => BundlePartKind::Binary { probe },
            ("binary", None, None) => {
                return Err(format!("the binary part `{key}` needs a `probe`"));
            }
            (kind @ ("mcp_server" | "daemon" | "binary"), _, _) => {
                return Err(format!(
                    "the {kind} part `{key}` takes only the fields of its kind"
                ));
            }
            (other, _, _) => {
                return Err(format!(
                    "the part `{key}` has the unknown kind `{}` (known: mcp_server, daemon, \
                     binary)",
                    other.escape_debug()
                ));
            }
        };
        if default.is_some() {
            return Err(format!(
                "the {} part `{key}` follows its entry and takes no `default`",
                kind.as_str()
            ));
        }
        Ok(Self {
            key,
            default: true,
            kind,
        })
    }
}

impl From<BundlePart> for RawPart {
    fn from(part: BundlePart) -> Self {
        let tag = part.kind.as_str().to_owned();
        let (default, server, probe) = match part.kind {
            BundlePartKind::McpServer { server } => (Some(part.default), Some(server), None),
            BundlePartKind::Daemon => (None, None, None),
            BundlePartKind::Binary { probe } => (None, None, Some(probe)),
        };
        Self {
            key: part.key,
            kind: tag,
            default,
            server,
            probe,
        }
    }
}

/// The definition of an `mcp_server` part's row: a stdio server, literal env, no allow or deny.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartServer {
    /// `mcp_server.name`, unique across the catalogue.
    pub name: String,
    /// `mcp_server.description`.
    pub description: String,
    /// `mcp_server.command`.
    pub command: String,
    /// `mcp_server.args`.
    pub args: Vec<String>,
    /// `mcp_server.env`, literal values.
    pub env: Vec<(String, String)>,
}

impl PartServer {
    /// The row the seed creates: stdio, literal env, empty allow and deny.
    #[must_use]
    pub fn to_new(&self, id: McpServerId, created_by: UserId) -> NewMcpServer {
        NewMcpServer {
            id,
            name: self.name.clone(),
            description: self.description.clone(),
            transport: McpTransport::Stdio,
            command: self.command.clone(),
            args: self.args.clone(),
            url: None,
            headers: Vec::new(),
            env: self.literal_env(),
            allow: Vec::new(),
            deny: Vec::new(),
            created_by,
        }
    }

    /// `env` as the row spells it: every value a literal.
    #[must_use]
    pub fn literal_env(&self) -> Vec<(String, EnvValue)> {
        self.env
            .iter()
            .map(|(name, value)| (name.clone(), EnvValue::Literal(value.clone())))
            .collect()
    }

    /// Whether `row` differs from this definition in a column the seed rewrites: name,
    /// description, command, args or env.
    #[must_use]
    pub fn differs(&self, row: &McpServer) -> bool {
        row.name != self.name
            || row.description != self.description
            || row.command != self.command
            || row.args != self.args
            || row.env != self.literal_env()
    }
}

/// The catalogue compiled into this build.
///
/// # Panics
///
/// Never in a shipped build: the file is a compile-time constant and a unit test pins that it
/// parses and validates.
#[must_use]
pub fn bundled() -> &'static BundleCatalogue {
    static BUNDLED: LazyLock<BundleCatalogue> = LazyLock::new(|| match parse(BUNDLED_TEXT) {
        Ok(catalogue) => catalogue,
        Err(sentence) => panic!("the bundled tools catalogue is refused: {sentence}"),
    });
    &BUNDLED
}

/// Parses and validates a catalogue's text. The `format` is probed first, so a newer file is
/// refused for its format rather than for a field this build does not know.
///
/// # Errors
///
/// The first refusal, as one sentence naming its key.
pub fn parse(text: &str) -> Result<BundleCatalogue, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("the tools catalogue: {error}"))?;
    if let Some(format) = value.get("format").and_then(Value::as_u64)
        && format > u64::from(BUNDLE_FORMAT)
    {
        return Err(format!(
            "the tools catalogue is format {format}, and this htui reads format \
             {BUNDLE_FORMAT}: a newer htui is needed"
        ));
    }
    let catalogue = match serde_json::from_value::<BundleCatalogue>(value.clone()) {
        Ok(catalogue) => catalogue,
        Err(error) => return Err(shape_refusal(&value, &error)),
    };
    validate(&catalogue)?;
    Ok(catalogue)
}

/// A serde refusal, prefixed with the entry it comes from when one entry alone is refused.
fn shape_refusal(value: &Value, error: &serde_json::Error) -> String {
    let culprit = value
        .get("entries")
        .and_then(Value::as_object)
        .and_then(|entries| {
            entries.iter().find_map(|(key, entry)| {
                serde_json::from_value::<BundleEntry>(entry.clone())
                    .err()
                    .map(|error| format!("tools entry `{key}`: {error}"))
            })
        });
    culprit.unwrap_or_else(|| format!("the tools catalogue: {error}"))
}

/// The rules a catalogue obeys beyond its shape.
///
/// # Errors
///
/// The first refusal, as one sentence naming its key.
pub fn validate(catalogue: &BundleCatalogue) -> Result<(), String> {
    if catalogue.format > BUNDLE_FORMAT {
        return Err(format!(
            "the tools catalogue is format {}, and this htui reads format {BUNDLE_FORMAT}: a \
             newer htui is needed",
            catalogue.format
        ));
    }
    if catalogue.revision > i32::MAX.unsigned_abs() {
        return Err(format!(
            "the tools catalogue revision {} is above {}",
            catalogue.revision,
            i32::MAX
        ));
    }
    let mut mandatory: Option<&str> = None;
    let mut servers: BTreeMap<&str, &str> = BTreeMap::new();
    for (key, entry) in &catalogue.entries {
        let refuse = |sentence: String| format!("tools entry `{key}`: {sentence}");
        if !is_key(key) {
            return Err(refuse(format!(
                "the key must start with a-z and be 1-{KEY_MAX} of a-z, 0-9 and `-`"
            )));
        }
        entry_refusal(entry).map_or(Ok(()), |sentence| Err(refuse(sentence)))?;
        if entry.mandatory_reader {
            if let Some(first) = mandatory {
                return Err(refuse(format!(
                    "`{first}` is already the mandatory reader, and there is at most one"
                )));
            }
            mandatory = Some(key);
        }
        for part in &entry.parts {
            if let Some(server) = part.server()
                && let Some(owner) = servers.insert(&server.name, key)
            {
                return Err(refuse(format!(
                    "part `{}` names the server `{}`, which an mcp_server part of `{owner}` \
                     already names",
                    part.key, server.name
                )));
            }
        }
    }
    Ok(())
}

/// Whether `key` is an entry or part key: `^[a-z][a-z0-9-]{0,31}$`.
fn is_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && key.len() <= KEY_MAX
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A dotted numeric release (`1`, `0.64.11`) as its numbers.
fn release(text: &str) -> Option<Vec<u64>> {
    text.split('.')
        .map(|part| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect()
}

/// Two releases compared as numbers, the shorter padded with zeros (`0.65` is `0.65.0`).
fn release_cmp(left: &[u64], right: &[u64]) -> Ordering {
    let len = left.len().max(right.len());
    let at = |numbers: &[u64], index: usize| numbers.get(index).copied().unwrap_or(0);
    (0..len)
        .map(|index| at(left, index).cmp(&at(right, index)))
        .find(|order| order.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// Whether `text` holds a `{` or `}` beyond the [`PLACEHOLDERS`].
fn stray_brace(text: &str) -> bool {
    let mut rest = text.to_owned();
    for placeholder in PLACEHOLDERS {
        rest = rest.replace(placeholder, "");
    }
    rest.contains(['{', '}'])
}

/// Whether any of `texts` holds a NUL.
fn holds_nul<'a>(texts: impl IntoIterator<Item = &'a String>) -> bool {
    texts.into_iter().any(|text| text.contains('\0'))
}

/// The first field of `entry` with a string holding a NUL.
fn nul_field(entry: &BundleEntry) -> Option<&'static str> {
    let hygiene_env = entry
        .hygiene
        .env
        .iter()
        .flat_map(|(name, value)| [name, value]);
    let probes = entry.parts.iter().filter_map(|part| match &part.kind {
        BundlePartKind::Binary { probe } => Some(probe),
        _ => None,
    });
    let ready = &entry.ready;
    let daemon = ready.daemon.iter().flat_map(|daemon| {
        daemon.args.iter().chain([
            &daemon.ready_field,
            &daemon.version_field,
            &daemon.version_pattern,
            &daemon.verified_on,
        ])
    });
    let llm = ready.llm.iter().flat_map(|llm| {
        llm.env
            .iter()
            .chain(llm.files.iter().flat_map(|file| [&file.path, &file.line]))
    });
    let checks: [(&'static str, bool); 11] = [
        ("name", entry.name.contains('\0')),
        ("description", entry.description.contains('\0')),
        ("install", holds_nul(&entry.install)),
        ("preset", holds_nul(&entry.preset)),
        (
            "version",
            holds_nul([&entry.version.min].into_iter().chain(&entry.version.below)),
        ),
        (
            "excerpt",
            entry.excerpt.as_ref().is_some_and(|excerpt| {
                holds_nul([&excerpt.command].into_iter().chain(&excerpt.args))
            }),
        ),
        ("hygiene", holds_nul(hygiene_env.chain(&entry.hygiene.args))),
        ("languages", holds_nul(&entry.languages)),
        (
            "parts",
            holds_nul(entry.parts.iter().map(|part| &part.key).chain(probes)),
        ),
        (
            "tools",
            holds_nul(entry.expected_tools.iter().chain(&entry.edit_tools)),
        ),
        (
            "ready",
            holds_nul([&ready.binary].into_iter().chain(daemon).chain(llm)),
        ),
    ];
    checks
        .into_iter()
        .find_map(|(field, holds)| holds.then_some(field))
}

/// The rules one entry obeys alone, as a sentence without the entry's prefix.
fn entry_refusal(entry: &BundleEntry) -> Option<String> {
    if let Some(field) = nul_field(entry) {
        return Some(has_nul(field));
    }
    if entry.roles.is_empty() {
        return Some("an entry has at least one role".to_owned());
    }
    if let Some(role) = duplicate(&entry.roles) {
        return Some(format!("the role `{role}` is listed twice"));
    }
    if entry.mandatory_reader {
        if !entry.roles.contains(&BundleRole::Reader) {
            return Some("the mandatory reader needs the role `reader`".to_owned());
        }
        if entry.default != BundleDefault::Coding {
            return Some("the mandatory reader's default is `coding`".to_owned());
        }
    }
    if entry.install.as_deref().is_some_and(str::is_empty) {
        return Some("`install` names a tool seed key or is null".to_owned());
    }
    if let Some(language) = duplicate(&entry.languages) {
        return Some(format!("the language `{language}` is listed twice"));
    }
    if let Some(language) = entry
        .languages
        .iter()
        .find(|language| !skill_language::known().any(|known| known == language.as_str()))
    {
        return Some(format!(
            "unknown language `{}` (known: {})",
            language.escape_debug(),
            skill_language::known().collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(sentence) = version_refusal(&entry.version) {
        return Some(sentence);
    }
    if let Some(preset) = &entry.preset
        && (preset.is_empty() || preset.chars().any(char::is_whitespace))
    {
        return Some(format!(
            "the preset `{}` is empty or holds whitespace",
            preset.escape_debug()
        ));
    }
    if let Some(sentence) = tools_refusal("expected_tools", &entry.expected_tools)
        .or_else(|| tools_refusal("edit_tools", &entry.edit_tools))
    {
        return Some(sentence);
    }
    if let Some(tool) = entry
        .edit_tools
        .iter()
        .find(|tool| entry.expected_tools.contains(tool))
    {
        return Some(format!(
            "the tool `{tool}` is both an expected tool and an edit tool"
        ));
    }
    if entry
        .excerpt
        .as_ref()
        .is_some_and(|excerpt| excerpt.command.trim().is_empty())
    {
        return Some("the excerpt needs a command".to_owned());
    }
    hygiene_refusal(&entry.hygiene)
        .or_else(|| parts_refusal(entry))
        .or_else(|| ready_refusal(entry))
}

/// The first item of `items` listed twice.
fn duplicate<T: PartialEq>(items: &[T]) -> Option<&T> {
    items
        .iter()
        .enumerate()
        .find_map(|(at, item)| items[..at].contains(item).then_some(item))
}

/// `min` and `below` are dotted numerics, `min < below` with the shorter padded with zeros
/// (`0.65` is `0.65.0`).
fn version_refusal(version: &VersionRange) -> Option<String> {
    let Some(min) = release(&version.min) else {
        return Some(format!(
            "the version `{}` is not a dotted numeric release",
            version.min.escape_debug()
        ));
    };
    let below = version.below.as_ref()?;
    let Some(ceiling) = release(below) else {
        return Some(format!(
            "the version `{}` is not a dotted numeric release",
            below.escape_debug()
        ));
    };
    release_cmp(&min, &ceiling).is_ge().then(|| {
        format!(
            "the version range needs `min` {} below `below` {below}",
            version.min
        )
    })
}

/// Env names are names; values and args hold no placeholder beyond [`PLACEHOLDERS`].
fn hygiene_refusal(hygiene: &Hygiene) -> Option<String> {
    for (name, value) in &hygiene.env {
        if !is_env_name(name) {
            return Some(format!(
                "the hygiene env name `{}` is not a valid name",
                name.escape_debug()
            ));
        }
        if stray_brace(value) {
            return Some(format!(
                "the hygiene env `{name}` holds a placeholder other than {}",
                PLACEHOLDERS.join(" and ")
            ));
        }
    }
    hygiene.args.iter().find(|arg| stray_brace(arg)).map(|arg| {
        format!(
            "the hygiene arg `{}` holds a placeholder other than {}",
            arg.escape_debug(),
            PLACEHOLDERS.join(" and ")
        )
    })
}

/// The parts' rules: at least one, keys valid and unique, each server a valid `mcp_server`
/// holding no placeholder and every literal hygiene env, each probe named.
fn parts_refusal(entry: &BundleEntry) -> Option<String> {
    if entry.parts.is_empty() {
        return Some("an entry has at least one part".to_owned());
    }
    let mut keys = BTreeSet::new();
    for part in &entry.parts {
        let key = &part.key;
        if !is_key(key) {
            return Some(format!(
                "the part key `{}` must start with a-z and be 1-{KEY_MAX} of a-z, 0-9 and `-`",
                key.escape_debug()
            ));
        }
        if !keys.insert(key) {
            return Some(format!("the part key `{key}` is listed twice"));
        }
        match &part.kind {
            BundlePartKind::McpServer { server } => {
                let new = server.to_new(McpServerId::default(), UserId::default());
                if let Some(sentence) = new_mcp_server_refusal(&new) {
                    return Some(format!("part `{key}`: {sentence}"));
                }
                let texts = [&server.name, &server.description, &server.command];
                let braced = texts
                    .into_iter()
                    .chain(&server.args)
                    .chain(server.env.iter().flat_map(|(name, value)| [name, value]))
                    .any(|text| text.contains('{'));
                if braced {
                    return Some(format!(
                        "part `{key}`: an mcp_server part holds no placeholder; the run \
                         supplies those"
                    ));
                }
                if let Some((name, value)) = entry
                    .hygiene
                    .env
                    .iter()
                    .find(|pair| !pair.1.contains('{') && !server.env.contains(pair))
                {
                    return Some(format!(
                        "part `{key}`: the hygiene env `{name}={value}` is missing from the \
                         server's env"
                    ));
                }
            }
            BundlePartKind::Daemon => {}
            BundlePartKind::Binary { probe } => {
                if probe.trim().is_empty() {
                    return Some(format!("part `{key}`: a binary part names its probe"));
                }
            }
        }
    }
    None
}

/// The `ready` block's rules (MOD-128 M2 plan D2), as a sentence without the entry's prefix: the
/// binary names a binary part, the daemon probe exists exactly when the entry has a daemon part
/// and reads sanely, and the LLM probe names valid env names, home paths and line patterns.
fn ready_refusal(entry: &BundleEntry) -> Option<String> {
    let ready = &entry.ready;
    let binary_part = entry
        .parts
        .iter()
        .any(|part| part.key == ready.binary && matches!(part.kind, BundlePartKind::Binary { .. }));
    if !binary_part {
        return Some(format!(
            "`ready.binary` `{}` is not a binary part of the entry",
            ready.binary.escape_debug()
        ));
    }
    let daemon_part = entry
        .parts
        .iter()
        .any(|part| matches!(part.kind, BundlePartKind::Daemon));
    match (&ready.daemon, daemon_part) {
        (None, true) => {
            return Some("the entry has a daemon part, so `ready.daemon` is required".to_owned());
        }
        (Some(_), false) => {
            return Some("`ready.daemon` is set but the entry has no daemon part".to_owned());
        }
        (Some(daemon), true) => {
            if let Some(sentence) = daemon_refusal(daemon, &entry.version) {
                return Some(sentence);
            }
        }
        (None, false) => {}
    }
    ready.llm.as_ref().and_then(llm_refusal)
}

/// The rules of one [`DaemonProbe`] against its entry's version range.
fn daemon_refusal(daemon: &DaemonProbe, range: &VersionRange) -> Option<String> {
    if daemon.args.is_empty() {
        return Some("`ready.daemon.args` is empty".to_owned());
    }
    if daemon.args.iter().any(|arg| arg.contains('{')) {
        return Some(
            "`ready.daemon.args` holds a `{`, and the command takes no placeholder".to_owned(),
        );
    }
    if !DEADLINE_MS.contains(&daemon.deadline_ms) {
        return Some(format!(
            "`ready.daemon.deadline_ms` {} is outside {}..={}",
            daemon.deadline_ms,
            DEADLINE_MS.start(),
            DEADLINE_MS.end()
        ));
    }
    if daemon.ready_field.is_empty() {
        return Some("`ready.daemon.ready_field` is empty".to_owned());
    }
    if daemon.version_field.is_empty() {
        return Some("`ready.daemon.version_field` is empty".to_owned());
    }
    match Regex::new(&daemon.version_pattern) {
        Err(error) => {
            return Some(format!(
                "`ready.daemon.version_pattern` `{}` is not a regular expression: {error}",
                daemon.version_pattern.escape_debug()
            ));
        }
        // The whole match is group 0.
        Ok(pattern) if pattern.captures_len() != 2 => {
            return Some(format!(
                "`ready.daemon.version_pattern` `{}` needs exactly one capture group, and has {}",
                daemon.version_pattern.escape_debug(),
                pattern.captures_len() - 1
            ));
        }
        Ok(_) => {}
    }
    if daemon.warming_exit == 0 {
        return Some("`ready.daemon.warming_exit` is 1..=255".to_owned());
    }
    (range.admits(&daemon.verified_on) != Some(true)).then(|| {
        format!(
            "`ready.daemon.verified_on` `{}` is not a dotted numeric release the entry's version \
             range admits",
            daemon.verified_on.escape_debug()
        )
    })
}

/// The rules of one [`LlmProbe`]: env names are names, a file path is under `{home}/` (holds no
/// other placeholder, no `..` component, and no `\` or `:` that a reader's join would take for
/// another root), a line pattern compiles.
fn llm_refusal(llm: &LlmProbe) -> Option<String> {
    if let Some(name) = llm.env.iter().find(|name| !is_env_name(name)) {
        return Some(format!(
            "`ready.llm.env` `{}` is not a valid name",
            name.escape_debug()
        ));
    }
    for file in &llm.files {
        let rest = file
            .path
            .strip_prefix(HOME_PLACEHOLDER)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|rest| !rest.contains(['{', '}']));
        let Some(rest) = rest else {
            return Some(format!(
                "`ready.llm.files` path `{}` must start with `{HOME_PLACEHOLDER}/` and hold no \
                 other placeholder",
                file.path.escape_debug()
            ));
        };
        if rest.split('/').any(|part| part == "..") || rest.contains(['\\', ':']) {
            return Some(format!(
                "`ready.llm.files` path `{}` must stay under `{HOME_PLACEHOLDER}/`: no `..` \
                 component, no `\\` and no `:`",
                file.path.escape_debug()
            ));
        }
        if let Err(error) = Regex::new(&file.line) {
            return Some(format!(
                "`ready.llm.files` line `{}` is not a regular expression: {error}",
                file.line.escape_debug()
            ));
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// The seed plan
// ---------------------------------------------------------------------------------------------

/// A stored `bundle_entry` with its `bundle_part` links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBundle {
    /// `bundle_entry.key`.
    pub key: String,
    /// `bundle_entry.revision`.
    pub revision: u32,
    /// The entry's links.
    pub parts: Vec<StoredPart>,
}

/// A `bundle_part` row: an `mcp_server` part and the row it owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPart {
    /// `bundle_part.part`.
    pub part: String,
    /// `bundle_part.mcp_server_id`.
    pub server: McpServerId,
}

/// A part the seed could not link: a row it does not own holds its server name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedPart {
    /// The entry key.
    pub entry: String,
    /// The part key.
    pub part: String,
    /// The server name that is taken.
    pub server: String,
}

/// What a seed did, for the log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BundleSeedReport {
    /// Entry keys inserted.
    pub added: Vec<String>,
    /// Server names of owned rows rewritten to the catalogue's definition.
    pub updated: Vec<String>,
    /// Server names of rows created and linked.
    pub linked: Vec<String>,
    /// Parts left unlinked (or, for a rename, not rewritten) because a row that keeps the name
    /// holds it: a person's row, or an owned row the same seed does not rename away (an owned
    /// row whose rename frees the name never blocks); retried at every seed.
    pub blocked: Vec<BlockedPart>,
    /// Entry keys a newer htui stored at a higher revision, left as they are.
    pub newer: Vec<String>,
}

/// The writes a seed owes, which both stores execute in one write.
///
/// Order of application: `drop`, `insert_entries`, `update`, `create`, `raise_revisions`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedPlan {
    /// `(key, revision)` of each `bundle_entry` to insert.
    pub insert_entries: Vec<(String, u32)>,
    /// `(key, revision)` of each stored entry whose revision rises.
    pub raise_revisions: Vec<(String, u32)>,
    /// `(entry, part, server)`: a row to create (the store mints its id) and link.
    pub create: Vec<(String, String, PartServer)>,
    /// An owned row to rewrite to the definition, in an order whose every step keeps names
    /// unique: a rename after the rename that frees its name. A cycle of renames (two rows
    /// swapping names) first parks one of its rows under a name no row holds, so that row is
    /// listed twice, the definition last.
    pub update: Vec<(McpServerId, PartServer)>,
    /// `(entry, part, row)`: a link the catalogue no longer lists, unlinked and its row deleted.
    pub drop: Vec<(String, String, McpServerId)>,
    /// What the plan does, for the log.
    pub report: BundleSeedReport,
}

impl SeedPlan {
    /// Whether the plan writes nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.insert_entries.is_empty()
            && self.raise_revisions.is_empty()
            && self.create.is_empty()
            && self.update.is_empty()
            && self.drop.is_empty()
    }
}

/// The seed `catalogue` owes a store holding `stored` entries and `servers` rows.
///
/// Per entry: a stored revision above the catalogue's is left and reported `newer`; an absent
/// entry is inserted; per `mcp_server` part, a linked row is rewritten when the catalogue's
/// revision is higher and a column differs, an unlinked part is created and linked; either is
/// `blocked` while a row that keeps the name holds it (a name a planned rename gives up is
/// free); at a higher revision a link the catalogue no longer lists is dropped; the stored
/// revision then rises unless a rewrite is blocked. An entry the catalogue lacks is left as it
/// is. `catalogue` is one [`validate`] accepts: its server names are unique.
#[must_use]
pub fn seed_plan(
    catalogue: &BundleCatalogue,
    stored: &[StoredBundle],
    servers: &[McpServer],
) -> SeedPlan {
    let mut plan = SeedPlan::default();
    let stored_of = |key: &str| stored.iter().find(|entry| entry.key == key);

    // Drops first: a row the plan deletes frees its name for a part created in the same seed.
    for (key, entry) in &catalogue.entries {
        let Some(at) = stored_of(key) else { continue };
        if catalogue.revision <= at.revision {
            continue;
        }
        for link in &at.parts {
            let listed = entry
                .parts
                .iter()
                .any(|part| part.key == link.part && part.switchable());
            if !listed {
                plan.drop
                    .push((key.clone(), link.part.clone(), link.server));
            }
        }
    }
    let dropped: BTreeSet<McpServerId> = plan.drop.iter().map(|(_, _, id)| *id).collect();
    let holder = |name: &str| {
        servers
            .iter()
            .find(|row| row.name == name && !dropped.contains(&row.id))
    };

    // What each part wants, in catalogue order, before any name is judged: a name a planned
    // rename gives up is free, so names are judged once every rename is known.
    let mut wants: Vec<Want<'_>> = Vec::new();
    let mut raising: Vec<&str> = Vec::new();
    for (key, entry) in &catalogue.entries {
        let at = stored_of(key);
        if let Some(at) = at
            && at.revision > catalogue.revision
        {
            plan.report.newer.push(key.clone());
            continue;
        }
        let higher = at.is_some_and(|at| catalogue.revision > at.revision);
        if at.is_none() {
            plan.insert_entries.push((key.clone(), catalogue.revision));
            plan.report.added.push(key.clone());
        }
        if higher {
            raising.push(key);
        }
        for part in &entry.parts {
            let Some(server) = part.server() else {
                continue;
            };
            let row = match at.and_then(|at| at.parts.iter().find(|link| link.part == part.key)) {
                Some(link) => {
                    let Some(row) = servers.iter().find(|row| row.id == link.server) else {
                        continue;
                    };
                    if !higher || !server.differs(row) {
                        continue;
                    }
                    Some(row)
                }
                None => None,
            };
            wants.push(Want {
                entry: key,
                part: &part.key,
                server,
                row,
                fits: true,
            });
        }
    }

    // The largest set of renames that fit together: a rename waits while its name is held by a
    // row that keeps it (a person's, an owned row not renamed, or one whose own rename waits).
    let vacating = |wants: &[Want<'_>]| -> BTreeSet<McpServerId> {
        wants
            .iter()
            .filter(|want| want.fits)
            .filter_map(|want| want.row.filter(|row| row.name != want.server.name))
            .map(|row| row.id)
            .collect()
    };
    loop {
        let free = vacating(&wants);
        let mut changed = false;
        for want in &mut wants {
            let Some(row) = want.row else { continue };
            if want.fits
                && holder(&want.server.name)
                    .is_some_and(|other| other.id != row.id && !free.contains(&other.id))
            {
                want.fits = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let free = vacating(&wants);
    for want in wants.iter_mut().filter(|want| want.row.is_none()) {
        want.fits = holder(&want.server.name).is_none_or(|other| free.contains(&other.id));
    }

    let mut retry: BTreeSet<&str> = BTreeSet::new();
    for want in &wants {
        match (want.row, want.fits) {
            (_, false) => {
                plan.report.blocked.push(BlockedPart {
                    entry: want.entry.to_owned(),
                    part: want.part.to_owned(),
                    server: want.server.name.clone(),
                });
                if want.row.is_some() {
                    retry.insert(want.entry);
                }
            }
            (Some(_), true) => plan.report.updated.push(want.server.name.clone()),
            (None, true) => {
                plan.create.push((
                    want.entry.to_owned(),
                    want.part.to_owned(),
                    want.server.clone(),
                ));
                plan.report.linked.push(want.server.name.clone());
            }
        }
    }
    plan.update = update_order(&wants, holder);
    plan.raise_revisions = raising
        .into_iter()
        .filter(|key| !retry.contains(key))
        .map(|key| (key.to_owned(), catalogue.revision))
        .collect();
    plan
}

/// One `mcp_server` part's want in [`seed_plan`]: a rewrite of its linked `row`, or (`None`) a
/// row to create; `fits` once its name is judged free.
struct Want<'a> {
    entry: &'a str,
    part: &'a str,
    server: &'a PartServer,
    row: Option<&'a McpServer>,
    fits: bool,
}

/// The fitting rewrites of `wants` in an order a store can write one statement at a time under
/// a unique name: a rename after the rename of the row holding its name. Renames that pass
/// names round a cycle (two rows swapping) start with one row parked under a name no row holds,
/// its id beside its old name, so that row appears twice.
fn update_order<'a>(
    wants: &[Want<'a>],
    holder: impl Fn(&str) -> Option<&'a McpServer>,
) -> Vec<(McpServerId, PartServer)> {
    let rewrites: BTreeMap<McpServerId, usize> = wants
        .iter()
        .enumerate()
        .filter(|(_, want)| want.fits)
        .filter_map(|(at, want)| want.row.map(|row| (row.id, at)))
        .collect();
    // The rewrite that frees `at`'s name, if a row it does not own holds it. Names in a
    // catalogue `validate` accepts are unique, so at most one rewrite waits on each.
    let waits_on = |at: usize| {
        let want = &wants[at];
        let row = want.row?;
        holder(&want.server.name)
            .filter(|other| other.id != row.id)
            .and_then(|other| rewrites.get(&other.id).copied())
    };
    let mut order = Vec::new();
    let mut written: BTreeSet<usize> = BTreeSet::new();
    for &start in rewrites.values().collect::<BTreeSet<_>>() {
        if written.contains(&start) {
            continue;
        }
        let mut path = vec![start];
        let mut parked = None;
        let mut at = start;
        while let Some(next) = waits_on(at) {
            if written.contains(&next) {
                break;
            }
            if path.contains(&next) {
                parked = Some(next);
                break;
            }
            path.push(next);
            at = next;
        }
        if let Some(parked) = parked
            && let Some(row) = wants[parked].row
        {
            order.push((
                row.id,
                PartServer {
                    name: format!("{}~{}", row.name, row.id),
                    ..wants[parked].server.clone()
                },
            ));
        }
        for &at in path.iter().rev() {
            if let Some(row) = wants[at].row {
                order.push((row.id, wants[at].server.clone()));
            }
            written.insert(at);
        }
    }
    order
}

// ---------------------------------------------------------------------------------------------
// Switches
// ---------------------------------------------------------------------------------------------

/// A `bundle_switch` row: a project's deviation from an entry's (`part: None`) or a part's
/// default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleSwitch {
    /// `bundle_switch.project_id`.
    pub project: ProjectId,
    /// `bundle_switch.entry`.
    pub entry: String,
    /// `bundle_switch.part`; `None` switches the entry.
    pub part: Option<String>,
    /// `bundle_switch.enabled`.
    pub enabled: bool,
}

/// The switch to store when a person sets `desired` over `default`: `None` (delete the row)
/// when they agree, so returning to the default leaves no row.
#[must_use]
pub fn stored_switch(default: bool, desired: bool) -> Option<bool> {
    (default != desired).then_some(desired)
}

str_enum!(
    /// Why an entry or a part is on or off.
    StateSource {
        /// The project's own switch.
        Project => "project",
        /// The catalogue's default.
        Default => "default",
        /// Its entry (an entry that is off, or an observed part).
        Entry => "entry",
    }
);

/// An effective state and where it comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effective {
    /// Whether it is on.
    pub on: bool,
    /// Why.
    pub from: StateSource,
}

/// An entry's effective state for one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveEntry<'a> {
    /// The entry key.
    pub key: &'a str,
    /// The entry.
    pub entry: &'a BundleEntry,
    /// The entry's state.
    pub state: Effective,
    /// Its parts, in file order.
    pub parts: Vec<EffectivePart<'a>>,
}

/// A part's effective state for one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePart<'a> {
    /// The part.
    pub part: &'a BundlePart,
    /// The part's state.
    pub state: Effective,
    /// Whether the part takes a switch of its own.
    pub switchable: bool,
}

/// Whether `entry` is on by default for a project whose type is a coding type when `coding`:
/// only a `coding` entry, only on a coding project. A project's switch overrides it.
#[must_use]
pub fn entry_default(entry: &BundleEntry, coding: bool) -> bool {
    entry.default == BundleDefault::Coding && coding
}

/// What is on for `project` (whose type is a coding type when `coding`) under its `switches`.
///
/// An entry is the project's switch if stored, else on when its default is `coding` and the
/// project is. A switchable part is on when its entry is and (its switch, else its default) is;
/// an observed part follows its entry. Entries in key byte order, parts in file order.
#[must_use]
pub fn effective<'a>(
    catalogue: &'a BundleCatalogue,
    project: ProjectId,
    coding: bool,
    switches: &[BundleSwitch],
) -> Vec<EffectiveEntry<'a>> {
    let switch = |key: &str, part: Option<&str>| {
        switches
            .iter()
            .find(|row| row.project == project && row.entry == key && row.part.as_deref() == part)
            .map(|row| row.enabled)
    };
    catalogue
        .entries
        .iter()
        .map(|(key, entry)| {
            let state = switch(key, None).map_or(
                Effective {
                    on: entry_default(entry, coding),
                    from: StateSource::Default,
                },
                |on| Effective {
                    on,
                    from: StateSource::Project,
                },
            );
            let parts = entry
                .parts
                .iter()
                .map(|part| {
                    let switchable = part.switchable();
                    let state = if !switchable || !state.on {
                        Effective {
                            on: state.on,
                            from: StateSource::Entry,
                        }
                    } else {
                        switch(key, Some(&part.key)).map_or(
                            Effective {
                                on: part.default,
                                from: StateSource::Default,
                            },
                            |on| Effective {
                                on,
                                from: StateSource::Project,
                            },
                        )
                    };
                    EffectivePart {
                        part,
                        state,
                        switchable,
                    }
                })
                .collect();
            EffectiveEntry {
                key,
                entry,
                state,
                parts,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use serde_json::json;

    use super::*;

    // -----------------------------------------------------------------------------------------
    // Fixtures
    // -----------------------------------------------------------------------------------------

    /// The bundled catalogue as JSON, to mutate into a refused one.
    fn bundled_value() -> Value {
        serde_json::from_str(BUNDLED_TEXT).expect("the bundled file is JSON")
    }

    /// `parse` of `value`, which must refuse.
    fn refused(value: &Value) -> String {
        parse(&value.to_string()).expect_err("the catalogue is refused")
    }

    /// The `mcp_server` row `server` would be when created.
    fn row(server: &PartServer) -> McpServer {
        let at = Utc
            .timestamp_opt(1_700_000_000, 0)
            .single()
            .expect("an instant");
        let new = server.to_new(McpServerId::new(), UserId::new());
        McpServer {
            id: new.id,
            name: new.name,
            description: new.description,
            transport: new.transport,
            command: new.command,
            args: new.args,
            url: new.url,
            headers: new.headers,
            env: new.env,
            allow: new.allow,
            deny: new.deny,
            created_by: new.created_by,
            created_at: at,
            updated_at: at,
        }
    }

    /// A person's row holding `name`.
    fn foreign(name: &str) -> McpServer {
        let mut row = row(&server_of("gortex"));
        row.name = name.to_owned();
        row.command = "something-else".to_owned();
        row
    }

    fn server_of(entry: &str) -> PartServer {
        bundled().entries[entry].parts[0]
            .server()
            .expect("the first part is the mcp part")
            .clone()
    }

    /// The bundled catalogue fully seeded: every entry at its revision, every mcp part linked.
    fn seeded(catalogue: &BundleCatalogue) -> (Vec<StoredBundle>, Vec<McpServer>) {
        let mut stored = Vec::new();
        let mut servers = Vec::new();
        for (key, entry) in &catalogue.entries {
            let mut parts = Vec::new();
            for part in &entry.parts {
                if let Some(server) = part.server() {
                    let row = row(server);
                    parts.push(StoredPart {
                        part: part.key.clone(),
                        server: row.id,
                    });
                    servers.push(row);
                }
            }
            stored.push(StoredBundle {
                key: key.clone(),
                revision: catalogue.revision,
                parts,
            });
        }
        (stored, servers)
    }

    fn keys(entries: &[(String, u32)]) -> Vec<&str> {
        entries.iter().map(|(key, _)| key.as_str()).collect()
    }

    fn project() -> ProjectId {
        ProjectId::from_uuid(uuid::Uuid::from_u128(7))
    }

    fn switch(entry: &str, part: Option<&str>, enabled: bool) -> BundleSwitch {
        BundleSwitch {
            project: project(),
            entry: entry.to_owned(),
            part: part.map(str::to_owned),
            enabled,
        }
    }

    fn entry_of<'a>(states: &'a [EffectiveEntry<'a>], key: &str) -> &'a EffectiveEntry<'a> {
        states
            .iter()
            .find(|state| state.key == key)
            .expect("the entry")
    }

    fn part_of<'a>(entry: &'a EffectiveEntry<'a>, key: &str) -> &'a EffectivePart<'a> {
        entry
            .parts
            .iter()
            .find(|part| part.part.key == key)
            .expect("the part")
    }

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    // -----------------------------------------------------------------------------------------
    // The file
    // -----------------------------------------------------------------------------------------

    #[test]
    fn the_bundled_catalogue_parses_and_validates() {
        let catalogue = parse(BUNDLED_TEXT).expect("the bundled catalogue parses");
        assert_eq!(validate(&catalogue), Ok(()));
        assert_eq!(&catalogue, bundled());
        assert_eq!(catalogue.format, BUNDLE_FORMAT);
        // A parse of the serialised catalogue is the same catalogue: the part spelling
        // round-trips.
        let text = serde_json::to_string(&catalogue).expect("the catalogue serialises");
        assert_eq!(parse(&text), Ok(catalogue));
    }

    #[test]
    fn the_four_entries_pin_role_reader_flag_default_and_parts() {
        let entries = &bundled().entries;
        let keys: Vec<&str> = entries.keys().map(String::as_str).collect();
        assert_eq!(keys, ["gortex", "graphify", "headroom", "serena"]);

        let shape = |key: &str| {
            let entry = &entries[key];
            let parts: Vec<(&str, &str)> = entry
                .parts
                .iter()
                .map(|part| (part.key.as_str(), part.kind.as_str()))
                .collect();
            (
                entry.roles.clone(),
                entry.mandatory_reader,
                entry.default,
                entry.install.as_deref(),
                parts,
            )
        };
        assert_eq!(
            shape("gortex"),
            (
                vec![BundleRole::Reader, BundleRole::Excerpt],
                true,
                BundleDefault::Coding,
                Some("gortex"),
                vec![
                    ("mcp", "mcp_server"),
                    ("daemon", "daemon"),
                    ("binary", "binary")
                ],
            )
        );
        for (key, role) in [
            ("serena", BundleRole::Reader),
            ("graphify", BundleRole::Architecture),
            ("headroom", BundleRole::Compressor),
        ] {
            assert_eq!(
                shape(key),
                (
                    vec![role],
                    false,
                    BundleDefault::Off,
                    Some(key),
                    vec![("mcp", "mcp_server"), ("binary", "binary")],
                ),
                "{key}"
            );
        }

        // Every binary part probes the entry's own tool; every mcp part is on by default.
        for (key, entry) in entries {
            for part in &entry.parts {
                match &part.kind {
                    BundlePartKind::Binary { probe } => assert_eq!(probe, key),
                    BundlePartKind::McpServer { server } => {
                        assert!(part.default, "{key}");
                        assert_eq!(&server.name, key);
                    }
                    BundlePartKind::Daemon => assert_eq!(key, "gortex"),
                }
            }
        }

        let version = |key: &str| {
            let range = &entries[key].version;
            (range.min.as_str(), range.below.as_deref())
        };
        assert_eq!(version("gortex"), ("0.64.11", Some("0.65.0")));
        assert_eq!(version("serena"), ("2.1.0", None));
        assert_eq!(version("graphify"), ("0.9.119", None));
        assert_eq!(version("headroom"), ("0.44.0", None));

        let all: Vec<String> = skill_language::known().map(str::to_owned).collect();
        assert_eq!(all.len(), 14);
        assert_eq!(entries["gortex"].languages, all);
        let without = |drop: &[&str]| -> Vec<String> {
            all.iter()
                .filter(|name| !drop.contains(&name.as_str()))
                .cloned()
                .collect()
        };
        assert_eq!(entries["serena"].languages, without(&["sql"]));
        assert_eq!(
            entries["graphify"].languages,
            without(&["markdown", "toml"])
        );
        assert!(entries["headroom"].languages.is_empty());

        let gortex = &entries["gortex"];
        let excerpt = gortex.excerpt.as_ref().expect("the excerpt command");
        assert_eq!(excerpt.command, "gortex");
        assert_eq!(excerpt.args, strings(&["context", "-f", "json"]));
        assert_eq!(gortex.hygiene, Hygiene::default());
        assert!(
            entries
                .values()
                .filter(|entry| entry.excerpt.is_some())
                .count()
                == 1
        );

        assert_eq!(
            entries["serena"].hygiene.env,
            [("SERENA_HOME".to_owned(), "{htui_data}/serena".to_owned())]
        );
        assert_eq!(
            server_of("serena").args,
            strings(&["start-mcp-server", "--enable-web-dashboard", "False"])
        );
        assert!(entries["serena"].expected_tools.is_empty());
        assert!(entries["serena"].edit_tools.is_empty());

        let graphify = &entries["graphify"];
        assert_eq!(
            graphify.hygiene.args,
            strings(&["--code-only", "--out", "{htui_cache}/graphify"])
        );
        assert_eq!(server_of("graphify").command, "graphify-mcp");
        assert!(server_of("graphify").args.is_empty());
        assert_eq!(
            graphify.expected_tools,
            strings(&[
                "get_community",
                "get_neighbors",
                "get_node",
                "get_pr_impact",
                "get_section",
                "god_nodes",
                "graph_stats",
                "list_prs",
                "query_graph",
                "shortest_path",
                "triage_prs",
            ])
        );

        let headroom = &entries["headroom"];
        assert_eq!(server_of("headroom").args, strings(&["mcp", "serve"]));
        assert_eq!(
            headroom.expected_tools,
            strings(&["headroom_compress", "headroom_retrieve", "headroom_stats"])
        );
        let env: Vec<(&str, &str)> = headroom
            .hygiene
            .env
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        assert_eq!(
            env,
            [
                ("HEADROOM_OFFLINE", "1"),
                ("DO_NOT_TRACK", "1"),
                ("HEADROOM_UPDATE_CHECK", "off")
            ]
        );
        for entry in [graphify, headroom] {
            assert!(entry.edit_tools.is_empty());
            assert!(entry.preset.is_none());
        }
    }

    #[test]
    fn the_reader_mcp_part_is_the_readonly_preset() {
        let gortex = &bundled().entries["gortex"];
        let server = server_of("gortex");
        assert_eq!(server.name, "gortex");
        assert_eq!(server.command, "gortex");
        assert_eq!(server.args, strings(&["mcp", "--tools", "readonly,-ask"]));
        assert_eq!(gortex.preset.as_deref(), Some(server.args[2].as_str()));

        let id = McpServerId::new();
        let user = UserId::new();
        let new = server.to_new(id, user);
        assert_eq!(new.id, id);
        assert_eq!(new.created_by, user);
        assert_eq!(new.transport, McpTransport::Stdio);
        assert_eq!(new.url, None);
        assert!(new.headers.is_empty());
        assert!(new.allow.is_empty());
        assert!(new.deny.is_empty());
        assert_eq!(new_mcp_server_refusal(&new), None);
    }

    #[test]
    fn expected_tools_are_readonly_legacy_names_and_edit_tools_are_disjoint() {
        let gortex = &bundled().entries["gortex"];
        assert_eq!(
            gortex.expected_tools,
            strings(&[
                "batch_symbols",
                "explore",
                "find_files",
                "find_usages",
                "get_callers",
                "get_dependencies",
                "get_dependents",
                "get_file_summary",
                "get_symbol_source",
                "read_file",
                "search_symbols",
                "search_text",
            ])
        );
        assert_eq!(
            gortex.edit_tools,
            strings(&[
                "apply_code_action",
                "batch_edit",
                "edit_file",
                "edit_symbol",
                "fix_all_in_file",
                "inline_symbol",
                "move_symbol",
                "rename_symbol",
                "safe_delete_symbol",
                "write_file",
            ])
        );
        for (key, entry) in &bundled().entries {
            let expected: BTreeSet<&String> = entry.expected_tools.iter().collect();
            assert!(
                entry.edit_tools.iter().all(|tool| !expected.contains(tool)),
                "{key}"
            );
        }

        let mut value = bundled_value();
        value["entries"]["gortex"]["edit_tools"] = json!(["read_file"]);
        let error = refused(&value);
        assert!(
            error.contains("`gortex`") && error.contains("read_file"),
            "{error}"
        );
    }

    #[test]
    fn every_literal_hygiene_env_is_on_the_mcp_part() {
        for (key, entry) in &bundled().entries {
            for pair in &entry.hygiene.env {
                if pair.1.contains('{') {
                    continue;
                }
                for part in &entry.parts {
                    if let Some(server) = part.server() {
                        assert!(server.env.contains(pair), "{key}: {pair:?}");
                    }
                }
            }
        }
        assert_eq!(
            server_of("graphify").env,
            [("GRAPHIFY_BACKEND".to_owned(), "none".to_owned())]
        );

        let mut value = bundled_value();
        value["entries"]["graphify"]["parts"][0]["server"]["env"] = json!([]);
        let error = refused(&value);
        assert!(
            error.contains("`graphify`") && error.contains("GRAPHIFY_BACKEND"),
            "{error}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Refusals
    // -----------------------------------------------------------------------------------------

    #[test]
    fn an_unknown_field_is_refused() {
        let mut value = bundled_value();
        value["entries"]["serena"]["colour"] = json!("blue");
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("colour"),
            "{error}"
        );

        let mut value = bundled_value();
        value["entries"]["serena"]["parts"][1]["colour"] = json!("blue");
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("colour"),
            "{error}"
        );
    }

    #[test]
    fn an_unknown_part_kind_is_refused() {
        let mut value = bundled_value();
        value["entries"]["headroom"]["parts"][1] = json!({"key": "proxy", "kind": "proxy"});
        let error = refused(&value);
        assert!(
            error.contains("`headroom`") && error.contains("`proxy`"),
            "{error}"
        );
    }

    #[test]
    fn a_duplicate_part_key_is_refused() {
        let mut value = bundled_value();
        value["entries"]["serena"]["parts"][1]["key"] = json!("mcp");
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("`mcp`"),
            "{error}"
        );
    }

    #[test]
    fn two_mandatory_readers_are_refused() {
        let mut value = bundled_value();
        value["entries"]["serena"]["mandatory_reader"] = json!(true);
        value["entries"]["serena"]["default"] = json!("coding");
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("mandatory"),
            "{error}"
        );
    }

    #[test]
    fn a_mandatory_reader_that_is_no_reader_or_is_off_is_refused() {
        let mut value = bundled_value();
        value["entries"]["gortex"]["roles"] = json!(["excerpt"]);
        let error = refused(&value);
        assert!(
            error.contains("`gortex`") && error.contains("reader"),
            "{error}"
        );

        let mut value = bundled_value();
        value["entries"]["gortex"]["default"] = json!("off");
        let error = refused(&value);
        assert!(
            error.contains("`gortex`") && error.contains("coding"),
            "{error}"
        );
    }

    #[test]
    fn an_unknown_language_is_refused() {
        let mut value = bundled_value();
        value["entries"]["serena"]["languages"] = json!(["rust", "klingon"]);
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("klingon"),
            "{error}"
        );
    }

    #[test]
    fn a_minimum_at_or_above_the_ceiling_is_refused() {
        for below in ["0.64.11", "0.64.2"] {
            let mut value = bundled_value();
            value["entries"]["gortex"]["version"]["below"] = json!(below);
            let error = refused(&value);
            assert!(
                error.contains("`gortex`") && error.contains(below),
                "{error}"
            );
        }
        // Releases compare padded with zeros: `0.65` is `0.65.0`, `1` is `1.0`.
        for (min, below) in [("0.65", "0.65.0"), ("1", "1.0"), ("1.0.0", "1")] {
            let mut value = bundled_value();
            value["entries"]["gortex"]["version"]["min"] = json!(min);
            value["entries"]["gortex"]["version"]["below"] = json!(below);
            let error = refused(&value);
            assert!(
                error.contains("`gortex`") && error.contains(below),
                "{min} below {below}: {error}"
            );
        }
        for (min, below) in [("1.0", "1.0.1"), ("0.65", "0.65.0.1"), ("1.9", "1.10")] {
            let mut value = bundled_value();
            value["entries"]["gortex"]["version"]["min"] = json!(min);
            value["entries"]["gortex"]["version"]["below"] = json!(below);
            // The release the daemon command was verified on moves with the range.
            value["entries"]["gortex"]["ready"]["daemon"]["verified_on"] = json!(min);
            assert!(
                parse(&value.to_string()).is_ok(),
                "{min} below {below} is a range"
            );
        }
        let mut value = bundled_value();
        value["entries"]["gortex"]["version"]["min"] = json!("v1");
        let error = refused(&value);
        assert!(
            error.contains("`gortex`") && error.contains("v1"),
            "{error}"
        );
    }

    #[test]
    fn a_placeholder_outside_the_set_is_refused() {
        let mut value = bundled_value();
        value["entries"]["serena"]["hygiene"]["env"] = json!([["SERENA_HOME", "{home}/serena"]]);
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("SERENA_HOME"),
            "{error}"
        );

        let mut value = bundled_value();
        value["entries"]["graphify"]["hygiene"]["args"] = json!(["--out", "{tmp}/graphify"]);
        let error = refused(&value);
        assert!(error.contains("`graphify`"), "{error}");
    }

    #[test]
    fn a_placeholder_in_a_part_env_is_refused() {
        let mut value = bundled_value();
        value["entries"]["serena"]["parts"][0]["server"]["env"] =
            json!([["SERENA_HOME", "{htui_data}/serena"]]);
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("`mcp`"),
            "{error}"
        );
    }

    #[test]
    fn an_mcp_part_named_htui_is_refused() {
        let mut value = bundled_value();
        value["entries"]["headroom"]["parts"][0]["server"]["name"] = json!("htui");
        let error = refused(&value);
        assert!(
            error.contains("`headroom`") && error.contains("htui's own server"),
            "{error}"
        );
    }

    #[test]
    fn two_parts_with_one_server_name_are_refused() {
        let mut value = bundled_value();
        value["entries"]["serena"]["parts"][0]["server"]["name"] = json!("headroom");
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("`headroom`"),
            "{error}"
        );
    }

    #[test]
    fn a_newer_format_is_refused_for_its_format() {
        let mut value = bundled_value();
        value["format"] = json!(2);
        // A field this build does not know rides along; the format is what is refused.
        value["entries"]["serena"]["readiness"] = json!({});
        let error = refused(&value);
        assert!(
            error.contains("format 2") && error.contains("newer htui"),
            "{error}"
        );
    }

    #[test]
    fn a_revision_above_the_column_is_refused() {
        let mut value = bundled_value();
        value["revision"] = json!(u64::from(i32::MAX.unsigned_abs()) + 1);
        let error = refused(&value);
        assert!(error.contains("revision"), "{error}");

        let mut value = bundled_value();
        value["revision"] = json!(i32::MAX);
        assert!(parse(&value.to_string()).is_ok());
    }

    // -----------------------------------------------------------------------------------------
    // The ready block (MOD-128 M2 T1)
    // -----------------------------------------------------------------------------------------

    /// The sentence the bundled catalogue is refused with after `edit` changed `entry`'s `ready`
    /// block; it must name the entry.
    fn ready_refused(entry: &str, edit: impl FnOnce(&mut Value)) -> String {
        let mut value = bundled_value();
        edit(&mut value["entries"][entry]["ready"]);
        let error = refused(&value);
        assert!(error.contains(&format!("`{entry}`")), "{error}");
        error
    }

    /// Whether the bundled catalogue still parses after `edit` changed `entry`'s `ready` block.
    fn ready_parses(entry: &str, edit: impl FnOnce(&mut Value)) -> bool {
        let mut value = bundled_value();
        edit(&mut value["entries"][entry]["ready"]);
        parse(&value.to_string()).is_ok()
    }

    #[test]
    fn the_bundled_ready_blocks_pin_the_probe_data() {
        let entries = &bundled().entries;
        for (key, entry) in entries {
            assert_eq!(entry.ready.binary, "binary", "{key}");
        }
        for key in ["graphify", "headroom", "serena"] {
            assert_eq!(entries[key].ready.daemon, None, "{key}");
            assert_eq!(entries[key].ready.llm, None, "{key}");
        }
        let ready = &entries["gortex"].ready;
        assert_eq!(
            ready.daemon,
            Some(DaemonProbe {
                args: strings(&[
                    "daemon",
                    "status",
                    "--format",
                    "json",
                    "--loading-wait",
                    "0"
                ]),
                deadline_ms: 5000,
                ready_field: "ready".to_owned(),
                version_field: "version".to_owned(),
                version_pattern: "^v?([0-9][0-9.]*)".to_owned(),
                warming_exit: 75,
                verified_on: "0.64.11".to_owned(),
            })
        );
        assert_eq!(
            ready.llm,
            Some(LlmProbe {
                env: strings(&["GORTEX_LLM_PROVIDER"]),
                files: vec![LlmFile {
                    path: "{home}/.gortex/config.yaml".to_owned(),
                    line: "^llm:".to_owned(),
                }],
            })
        );
        // `--exact` recounts the store and `--watch` never exits: neither is a read.
        let args = &ready.daemon.as_ref().expect("the daemon probe").args;
        assert!(!args.iter().any(|arg| arg == "--exact" || arg == "--watch"));
    }

    #[test]
    fn a_ready_block_moves_no_seed_plan() {
        assert_eq!(
            bundled().revision,
            1,
            "`ready` is not stored: no revision moves"
        );
        let plan = seed_plan(bundled(), &[], &[]);
        assert_eq!(
            keys(&plan.insert_entries),
            ["gortex", "graphify", "headroom", "serena"]
        );
        assert!(
            plan.insert_entries
                .iter()
                .all(|(_, revision)| *revision == 1)
        );
        let created: Vec<(&str, &str)> = plan
            .create
            .iter()
            .map(|(entry, part, _)| (entry.as_str(), part.as_str()))
            .collect();
        assert_eq!(
            created,
            [
                ("gortex", "mcp"),
                ("graphify", "mcp"),
                ("headroom", "mcp"),
                ("serena", "mcp"),
            ]
        );

        // Whatever a `ready` block says, the plan is the same one.
        let mut other = bundled().clone();
        for entry in other.entries.values_mut() {
            entry.ready = ReadyProbe {
                binary: "elsewhere".to_owned(),
                daemon: None,
                llm: None,
            };
        }
        assert_eq!(seed_plan(&other, &[], &[]), plan);
        let (stored, servers) = seeded(bundled());
        assert_eq!(
            seed_plan(&other, &stored, &servers),
            seed_plan(bundled(), &stored, &servers)
        );
        assert_eq!(seed_plan(bundled(), &stored, &servers), SeedPlan::default());
    }

    #[test]
    fn a_version_range_admits_by_dotted_numeric_compare() {
        let gortex = &bundled().entries["gortex"].version;
        // `min` is inclusive, `below` exclusive.
        assert_eq!(gortex.admits("0.64.11"), Some(true));
        assert_eq!(gortex.admits("0.64.12"), Some(true));
        assert_eq!(gortex.admits("0.64.99"), Some(true));
        assert_eq!(gortex.admits("0.64.10"), Some(false));
        assert_eq!(gortex.admits("0.65.0"), Some(false));
        assert_eq!(gortex.admits("0.66"), Some(false));
        assert_eq!(gortex.admits("1"), Some(false));
        // A missing part is 0: `0.64` is `0.64.0`, below the floor; `0.65` is the ceiling.
        assert_eq!(gortex.admits("0.64"), Some(false));
        assert_eq!(gortex.admits("0.65"), Some(false));
        assert_eq!(gortex.admits("0.64.11.0"), Some(true));
        // Compared as numbers, not text.
        assert_eq!(gortex.admits("0.9.0"), Some(false));
        assert_eq!(gortex.admits("0.64.9"), Some(false));

        let open = VersionRange {
            min: "0.9.119".to_owned(),
            below: None,
        };
        assert_eq!(open.admits("0.9.63"), Some(false));
        assert_eq!(open.admits("0.9.119"), Some(true));
        assert_eq!(open.admits("0.10"), Some(true));
        assert_eq!(open.admits("12.0.0"), Some(true));

        let short = VersionRange {
            min: "0.64".to_owned(),
            below: Some("0.65".to_owned()),
        };
        assert_eq!(short.admits("0.64"), Some(true));
        assert_eq!(short.admits("0.64.0"), Some(true));
        assert_eq!(short.admits("0.64.7"), Some(true));
        assert_eq!(short.admits("0.65.0"), Some(false));
        assert_eq!(short.admits("0.63.99"), Some(false));

        // No range judges what is not a dotted numeric release.
        for text in [
            "x",
            "",
            "v0.64.11",
            "0.64.x",
            "0..1",
            "0.64.",
            ".64",
            "-1",
            "0.64.11-rc1",
        ] {
            assert_eq!(gortex.admits(text), None, "{text:?}");
            assert_eq!(open.admits(text), None, "{text:?}");
        }
        assert_eq!(gortex.admits("99999999999999999999999"), None);
    }

    #[test]
    fn a_ready_binary_must_name_a_binary_part() {
        for (name, fragment) in [
            ("mcp", "binary part"),
            ("daemon", "binary part"),
            ("nope", "binary part"),
        ] {
            let error = ready_refused("serena", |ready| ready["binary"] = json!(name));
            assert!(error.contains(&format!("`{name}`")), "{error}");
            assert!(error.contains(fragment), "{error}");
        }
    }

    #[test]
    fn a_daemon_probe_is_set_exactly_when_the_entry_has_a_daemon_part() {
        let error = ready_refused("gortex", |ready| ready["daemon"] = Value::Null);
        assert!(error.contains("`ready.daemon` is required"), "{error}");

        let mut value = bundled_value();
        value["entries"]["serena"]["ready"]["daemon"] =
            value["entries"]["gortex"]["ready"]["daemon"].clone();
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("no daemon part"),
            "{error}"
        );
    }

    #[test]
    fn a_daemon_command_is_a_clean_non_empty_argument_list() {
        let error = ready_refused("gortex", |ready| ready["daemon"]["args"] = json!([]));
        assert!(error.contains("ready.daemon.args"), "{error}");
        let error = ready_refused("gortex", |ready| {
            ready["daemon"]["args"] = json!(["daemon", "status\u{0}"]);
        });
        assert!(error.contains("NUL"), "{error}");
        let error = ready_refused("gortex", |ready| {
            ready["daemon"]["args"] = json!(["daemon", "{htui_data}"]);
        });
        assert!(error.contains("ready.daemon.args"), "{error}");
    }

    #[test]
    fn a_daemon_deadline_is_half_a_second_to_thirty() {
        for deadline in [0, 499, 30001, 3_600_000] {
            let error = ready_refused("gortex", |ready| {
                ready["daemon"]["deadline_ms"] = json!(deadline);
            });
            assert!(error.contains("deadline_ms"), "{deadline}: {error}");
        }
        for deadline in [500, 5000, 30000] {
            assert!(
                ready_parses("gortex", |ready| {
                    ready["daemon"]["deadline_ms"] = json!(deadline);
                }),
                "{deadline}"
            );
        }
    }

    #[test]
    fn a_daemon_answer_names_its_ready_and_version_fields() {
        let error = ready_refused("gortex", |ready| ready["daemon"]["ready_field"] = json!(""));
        assert!(error.contains("ready_field"), "{error}");
        let error = ready_refused("gortex", |ready| {
            ready["daemon"]["version_field"] = json!("")
        });
        assert!(error.contains("version_field"), "{error}");
    }

    #[test]
    fn a_version_pattern_compiles_with_exactly_one_group() {
        for (pattern, fragment) in [
            ("^v?[0-9.]+", "capture group"),
            ("^(v)?([0-9.]+)", "capture group"),
            ("([", "version_pattern"),
        ] {
            let error = ready_refused("gortex", |ready| {
                ready["daemon"]["version_pattern"] = json!(pattern);
            });
            assert!(
                error.contains("version_pattern") && error.contains(fragment),
                "{pattern}: {error}"
            );
        }
        // A group that does not take part in a match is still the one group.
        assert!(ready_parses("gortex", |ready| {
            ready["daemon"]["version_pattern"] = json!("^(?:v)?(\\d+\\.\\d+)");
        }));
    }

    #[test]
    fn a_warming_exit_is_a_non_zero_exit_code() {
        let error = ready_refused("gortex", |ready| ready["daemon"]["warming_exit"] = json!(0));
        assert!(error.contains("warming_exit"), "{error}");
        let error = ready_refused("gortex", |ready| {
            ready["daemon"]["warming_exit"] = json!(256)
        });
        assert!(error.contains("256"), "{error}");
        assert!(ready_parses("gortex", |ready| {
            ready["daemon"]["warming_exit"] = json!(255);
        }));
        assert!(ready_parses("gortex", |ready| {
            ready["daemon"]["warming_exit"] = json!(1);
        }));
    }

    #[test]
    fn the_release_a_command_was_verified_on_is_one_the_range_admits() {
        for verified in ["x", "", "0.64.10", "0.65.0", "v0.64.11"] {
            let error = ready_refused("gortex", |ready| {
                ready["daemon"]["verified_on"] = json!(verified);
            });
            assert!(error.contains("verified_on"), "{verified:?}: {error}");
        }
        assert!(ready_parses("gortex", |ready| {
            ready["daemon"]["verified_on"] = json!("0.64.99");
        }));
    }

    #[test]
    fn an_llm_probe_names_valid_env_names_home_paths_and_a_line_pattern() {
        for name in ["", "1BAD", "has space", "A=B"] {
            let error = ready_refused("gortex", |ready| ready["llm"]["env"] = json!([name]));
            assert!(error.contains("ready.llm.env"), "{name:?}: {error}");
        }
        for path in [
            "/etc/gortex.yaml",
            ".gortex/config.yaml",
            "{home}",
            "{home}/{htui_data}/x.yaml",
            "{home}/{other}",
            "{htui_data}/x.yaml",
        ] {
            let error = ready_refused("gortex", |ready| {
                ready["llm"]["files"][0]["path"] = json!(path);
            });
            assert!(
                error.contains("ready.llm.files") && error.contains("{home}/"),
                "{path:?}: {error}"
            );
        }
        let error = ready_refused("gortex", |ready| {
            ready["llm"]["files"][0]["line"] = json!("([")
        });
        assert!(error.contains("ready.llm.files"), "{error}");
        assert!(ready_parses("gortex", |ready| {
            ready["llm"]["files"][0]["path"] = json!("{home}/.config/gortex/llm.yaml");
        }));
        assert!(ready_parses("gortex", |ready| {
            ready["llm"] = json!({"env": [], "files": []});
        }));
    }

    #[test]
    fn an_llm_file_path_stays_under_home() {
        // A component that climbs out of the home directory, and a drive or separator the
        // reader's `join` would treat as another root, are refused where the catalogue loads.
        for path in [
            "{home}/..",
            "{home}/../../etc/x",
            "{home}/.gortex/../../x.yaml",
            "{home}/a/..",
            "{home}/C:/x",
            "{home}/C:x",
            "{home}/a\\b",
            "{home}/..\\x",
        ] {
            let error = ready_refused("gortex", |ready| {
                ready["llm"]["files"][0]["path"] = json!(path);
            });
            assert!(
                error.contains("ready.llm.files") && error.contains("stay under"),
                "{path:?}: {error}"
            );
        }
        // A dot inside a name is not a climb.
        for path in [
            "{home}/.gortex/config.yaml",
            "{home}/a..b/c.yaml",
            "{home}/...x",
        ] {
            assert!(
                ready_parses("gortex", |ready| {
                    ready["llm"]["files"][0]["path"] = json!(path);
                }),
                "{path:?}"
            );
        }
    }

    #[test]
    fn a_ready_block_is_required_and_strict() {
        let mut value = bundled_value();
        value["entries"]["serena"]
            .as_object_mut()
            .expect("an entry")
            .remove("ready");
        let error = refused(&value);
        assert!(
            error.contains("`serena`") && error.contains("ready"),
            "{error}"
        );
        let error = ready_refused("serena", |ready| ready["colour"] = json!("blue"));
        assert!(error.contains("colour"), "{error}");
        let error = ready_refused("gortex", |ready| ready["daemon"]["colour"] = json!("blue"));
        assert!(error.contains("colour"), "{error}");
        let error = ready_refused("gortex", |ready| ready["llm"]["colour"] = json!("blue"));
        assert!(error.contains("colour"), "{error}");
    }

    #[test]
    fn a_fifth_entry_with_a_ready_block_loads_without_a_line_of_src() {
        let mut value = bundled_value();
        let mut fifth = value["entries"]["gortex"].clone();
        fifth["name"] = json!("Fifth");
        fifth["mandatory_reader"] = json!(false);
        fifth["default"] = json!("off");
        fifth["install"] = Value::Null;
        fifth["parts"][0]["server"]["name"] = json!("fifth");
        fifth["parts"][2]["probe"] = json!("fifth");
        fifth["ready"]["daemon"]["args"] = json!(["state", "--json"]);
        fifth["ready"]["daemon"]["warming_exit"] = json!(7);
        fifth["ready"]["llm"]["env"] = json!(["FIFTH_PROVIDER"]);
        value["entries"]["fifth"] = fifth;
        let catalogue = parse(&value.to_string()).expect("a fifth entry loads");
        let ready = &catalogue.entries["fifth"].ready;
        assert_eq!(ready.binary, "binary");
        let daemon = ready.daemon.as_ref().expect("a daemon probe");
        assert_eq!(daemon.args, strings(&["state", "--json"]));
        assert_eq!(daemon.warming_exit, 7);
        assert_eq!(
            ready.llm.as_ref().map(|llm| llm.env.clone()),
            Some(strings(&["FIFTH_PROVIDER"]))
        );
        // The part spelling and the ready block round-trip.
        let text = serde_json::to_string(&catalogue).expect("the catalogue serialises");
        assert_eq!(parse(&text), Ok(catalogue));
    }

    // -----------------------------------------------------------------------------------------
    // The seed plan
    // -----------------------------------------------------------------------------------------

    #[test]
    fn a_fresh_store_inserts_every_entry_and_creates_every_mcp_part() {
        let plan = seed_plan(bundled(), &[], &[]);
        assert_eq!(
            keys(&plan.insert_entries),
            ["gortex", "graphify", "headroom", "serena"]
        );
        assert!(
            plan.insert_entries
                .iter()
                .all(|(_, revision)| *revision == bundled().revision)
        );
        let created: Vec<(&str, &str, &str)> = plan
            .create
            .iter()
            .map(|(entry, part, server)| (entry.as_str(), part.as_str(), server.name.as_str()))
            .collect();
        assert_eq!(
            created,
            [
                ("gortex", "mcp", "gortex"),
                ("graphify", "mcp", "graphify"),
                ("headroom", "mcp", "headroom"),
                ("serena", "mcp", "serena"),
            ]
        );
        assert!(plan.update.is_empty() && plan.drop.is_empty() && plan.raise_revisions.is_empty());
        assert_eq!(
            plan.report,
            BundleSeedReport {
                added: strings(&["gortex", "graphify", "headroom", "serena"]),
                linked: strings(&["gortex", "graphify", "headroom", "serena"]),
                ..BundleSeedReport::default()
            }
        );
    }

    #[test]
    fn a_store_at_the_revision_plans_nothing() {
        let (stored, servers) = seeded(bundled());
        let plan = seed_plan(bundled(), &stored, &servers);
        assert!(plan.is_empty(), "{plan:?}");
        assert_eq!(plan.report, BundleSeedReport::default());

        // An entry the catalogue lacks is left as it is.
        let mut more = stored.clone();
        more.push(StoredBundle {
            key: "retired".to_owned(),
            revision: 9,
            parts: Vec::new(),
        });
        assert!(seed_plan(bundled(), &more, &servers).is_empty());
    }

    #[test]
    fn a_higher_revision_updates_a_changed_owned_row_only() {
        let (stored, servers) = seeded(bundled());
        let mut next = bundled().clone();
        next.revision += 1;
        let BundlePartKind::McpServer { server } =
            &mut next.entries.get_mut("headroom").expect("the entry").parts[0].kind
        else {
            panic!("the mcp part");
        };
        server.args.push("--quiet".to_owned());
        let changed = server.clone();

        let plan = seed_plan(&next, &stored, &servers);
        let headroom = servers
            .iter()
            .find(|row| row.name == "headroom")
            .expect("the row");
        assert_eq!(plan.update, [(headroom.id, changed)]);
        assert!(plan.create.is_empty() && plan.drop.is_empty() && plan.insert_entries.is_empty());
        assert_eq!(
            keys(&plan.raise_revisions),
            ["gortex", "graphify", "headroom", "serena"]
        );
        assert_eq!(plan.report.updated, strings(&["headroom"]));

        // The same change at the stored revision is not applied: definitions move with the
        // revision.
        let mut same = next.clone();
        same.revision = bundled().revision;
        assert!(seed_plan(&same, &stored, &servers).is_empty());
    }

    #[test]
    fn a_stored_newer_revision_is_left_and_reported() {
        let (mut stored, servers) = seeded(bundled());
        let serena = stored
            .iter_mut()
            .find(|entry| entry.key == "serena")
            .expect("the entry");
        serena.revision = bundled().revision + 5;
        serena.parts.clear();
        let without_serena: Vec<McpServer> = servers
            .iter()
            .filter(|row| row.name != "serena")
            .cloned()
            .collect();

        // A catalogue newer than this store's other entries, older than serena's.
        let mut next = bundled().clone();
        next.revision += 1;
        let BundlePartKind::McpServer { server } =
            &mut next.entries.get_mut("serena").expect("the entry").parts[0].kind
        else {
            panic!("the mcp part");
        };
        server.description = "changed".to_owned();

        let plan = seed_plan(&next, &stored, &without_serena);
        // Nothing about serena is planned, not even its unlinked part.
        assert!(plan.create.is_empty() && plan.update.is_empty() && plan.drop.is_empty());
        assert_eq!(
            keys(&plan.raise_revisions),
            ["gortex", "graphify", "headroom"]
        );
        assert_eq!(plan.report.newer, strings(&["serena"]));
        assert!(plan.report.blocked.is_empty());
    }

    #[test]
    fn a_taken_name_blocks_that_part_only() {
        let servers = vec![foreign("gortex")];
        let plan = seed_plan(bundled(), &[], &servers);
        let created: Vec<&str> = plan
            .create
            .iter()
            .map(|(entry, _, _)| entry.as_str())
            .collect();
        assert_eq!(created, ["graphify", "headroom", "serena"]);
        assert_eq!(
            plan.report.blocked,
            [BlockedPart {
                entry: "gortex".to_owned(),
                part: "mcp".to_owned(),
                server: "gortex".to_owned(),
            }]
        );
        // The entry itself is still inserted, and the person's row is not touched.
        assert_eq!(
            keys(&plan.insert_entries),
            ["gortex", "graphify", "headroom", "serena"]
        );
        assert!(plan.update.is_empty() && plan.drop.is_empty());
    }

    #[test]
    fn a_blocked_part_links_once_the_name_is_free() {
        let (mut stored, mut servers) = seeded(bundled());
        let gortex = stored
            .iter_mut()
            .find(|entry| entry.key == "gortex")
            .expect("the entry");
        gortex.parts.clear();
        servers.retain(|row| row.name != "gortex");

        servers.push(foreign("gortex"));
        let plan = seed_plan(bundled(), &stored, &servers);
        assert!(plan.is_empty(), "{plan:?}");
        assert_eq!(plan.report.blocked.len(), 1);

        servers.pop();
        let plan = seed_plan(bundled(), &stored, &servers);
        assert_eq!(plan.create.len(), 1);
        assert_eq!(plan.create[0].0, "gortex");
        assert_eq!(plan.create[0].1, "mcp");
        assert!(plan.insert_entries.is_empty() && plan.raise_revisions.is_empty());
        assert_eq!(plan.report.linked, strings(&["gortex"]));
        assert!(plan.report.blocked.is_empty());
    }

    #[test]
    fn a_part_the_catalogue_dropped_is_unlinked_and_deleted() {
        let (stored, servers) = seeded(bundled());
        let mut next = bundled().clone();
        next.revision += 1;
        next.entries
            .get_mut("graphify")
            .expect("the entry")
            .parts
            .retain(|part| !part.switchable());

        let plan = seed_plan(&next, &stored, &servers);
        let graphify = servers
            .iter()
            .find(|row| row.name == "graphify")
            .expect("the row");
        assert_eq!(
            plan.drop,
            [("graphify".to_owned(), "mcp".to_owned(), graphify.id)]
        );
        assert!(plan.create.is_empty() && plan.update.is_empty());

        // At the stored revision a missing part is not dropped: only a newer catalogue drops.
        let mut same = next.clone();
        same.revision = bundled().revision;
        assert!(seed_plan(&same, &stored, &servers).is_empty());
    }

    #[test]
    fn a_rename_onto_a_taken_name_is_blocked_and_retried() {
        let (stored, mut servers) = seeded(bundled());
        servers.push(foreign("compress"));
        let mut next = bundled().clone();
        next.revision += 1;
        let BundlePartKind::McpServer { server } =
            &mut next.entries.get_mut("headroom").expect("the entry").parts[0].kind
        else {
            panic!("the mcp part");
        };
        server.name = "compress".to_owned();

        let plan = seed_plan(&next, &stored, &servers);
        assert!(plan.update.is_empty(), "{plan:?}");
        assert_eq!(
            plan.report.blocked,
            [BlockedPart {
                entry: "headroom".to_owned(),
                part: "mcp".to_owned(),
                server: "compress".to_owned(),
            }]
        );
        // The entry's revision stays, so the next seed tries again.
        assert_eq!(
            keys(&plan.raise_revisions),
            ["gortex", "graphify", "serena"]
        );
    }

    /// Renames `entry`'s mcp part in `catalogue` to `name`, returning the new definition.
    fn rename(catalogue: &mut BundleCatalogue, entry: &str, name: &str) -> PartServer {
        let BundlePartKind::McpServer { server } =
            &mut catalogue.entries.get_mut(entry).expect("the entry").parts[0].kind
        else {
            panic!("the mcp part");
        };
        name.clone_into(&mut server.name);
        server.clone()
    }

    /// `servers` after `plan`, applied in its order as `PgStore` does, asserting after every
    /// statement what `mcp_server_name_key` (a non-deferrable `UNIQUE`) asserts: no two rows
    /// share a name.
    fn applied(servers: &[McpServer], plan: &SeedPlan) -> Vec<McpServer> {
        let mut rows = servers.to_vec();
        let unique = |rows: &[McpServer], step: &str| {
            let names: BTreeSet<&str> = rows.iter().map(|row| row.name.as_str()).collect();
            assert_eq!(names.len(), rows.len(), "a name is held twice after {step}");
        };
        for (_, _, id) in &plan.drop {
            rows.retain(|row| row.id != *id);
        }
        for (id, server) in &plan.update {
            let row = rows
                .iter_mut()
                .find(|row| row.id == *id)
                .expect("an update names a listed row");
            row.name.clone_from(&server.name);
            row.description.clone_from(&server.description);
            row.command.clone_from(&server.command);
            row.args.clone_from(&server.args);
            row.env = server.literal_env();
            unique(&rows, &format!("updating to `{}`", server.name));
        }
        for (_, _, server) in &plan.create {
            rows.push(row(server));
            unique(&rows, &format!("creating `{}`", server.name));
        }
        rows
    }

    /// The name of the row `id` in `rows`.
    fn name_of(rows: &[McpServer], id: McpServerId) -> &str {
        &rows
            .iter()
            .find(|row| row.id == id)
            .expect("the row is listed")
            .name
    }

    /// The id of the row named `name` in `rows`.
    fn id_of(rows: &[McpServer], name: &str) -> McpServerId {
        rows.iter()
            .find(|row| row.name == name)
            .expect("the row is listed")
            .id
    }

    #[test]
    fn two_owned_rows_swapping_names_both_update() {
        let (stored, servers) = seeded(bundled());
        let mut next = bundled().clone();
        next.revision += 1;
        let to_headroom = rename(&mut next, "gortex", "headroom");
        let to_gortex = rename(&mut next, "headroom", "gortex");
        let (was_gortex, was_headroom) = (id_of(&servers, "gortex"), id_of(&servers, "headroom"));

        let plan = seed_plan(&next, &stored, &servers);
        assert!(plan.report.blocked.is_empty(), "{plan:?}");
        assert_eq!(plan.report.updated, strings(&["headroom", "gortex"]));
        assert_eq!(
            keys(&plan.raise_revisions),
            ["gortex", "graphify", "headroom", "serena"]
        );
        let after = applied(&servers, &plan);
        assert_eq!(name_of(&after, was_gortex), "headroom");
        assert_eq!(name_of(&after, was_headroom), "gortex");
        let row_of = |id| after.iter().find(|row| row.id == id).expect("the row");
        assert!(!to_headroom.differs(row_of(was_gortex)), "{after:?}");
        assert!(!to_gortex.differs(row_of(was_headroom)), "{after:?}");
        assert_eq!(after.len(), servers.len(), "no row is created or lost");
    }

    #[test]
    fn a_rename_onto_a_name_another_rename_gives_up_updates_both() {
        let (mut stored, mut servers) = seeded(bundled());
        // `serena`'s part is unlinked and its row gone, so the seed creates it, under a name
        // `graphify`'s row gives up.
        stored
            .iter_mut()
            .find(|entry| entry.key == "serena")
            .expect("the entry")
            .parts
            .clear();
        servers.retain(|row| row.name != "serena");
        let mut next = bundled().clone();
        next.revision += 1;
        // A chain, listed before the row it waits on: gortex takes graphify's name, graphify
        // takes headroom's, headroom takes a free one; serena is created under gortex's.
        rename(&mut next, "gortex", "graphify");
        rename(&mut next, "graphify", "headroom");
        rename(&mut next, "headroom", "headroom-next");
        rename(&mut next, "serena", "gortex");
        let ids: Vec<McpServerId> = ["gortex", "graphify", "headroom"]
            .iter()
            .map(|name| id_of(&servers, name))
            .collect();

        let plan = seed_plan(&next, &stored, &servers);
        assert!(plan.report.blocked.is_empty(), "{plan:?}");
        assert_eq!(
            plan.report.updated,
            strings(&["graphify", "headroom", "headroom-next"])
        );
        assert_eq!(plan.report.linked, strings(&["gortex"]));
        let after = applied(&servers, &plan);
        let names: Vec<&str> = ids.iter().map(|id| name_of(&after, *id)).collect();
        assert_eq!(names, ["graphify", "headroom", "headroom-next"]);
        assert!(after.iter().any(|row| row.name == "gortex"), "{after:?}");

        // The chain's end held by a person's row: every link of it waits, and nothing is
        // created under a name no rename gave up.
        servers.push(foreign("headroom-next"));
        let plan = seed_plan(&next, &stored, &servers);
        assert!(plan.update.is_empty() && plan.create.is_empty(), "{plan:?}");
        let blocked: Vec<(&str, &str)> = plan
            .report
            .blocked
            .iter()
            .map(|part| (part.entry.as_str(), part.server.as_str()))
            .collect();
        assert_eq!(
            blocked,
            [
                ("gortex", "graphify"),
                ("graphify", "headroom"),
                ("headroom", "headroom-next"),
                ("serena", "gortex"),
            ]
        );
        assert_eq!(keys(&plan.raise_revisions), ["serena"]);
    }

    // -----------------------------------------------------------------------------------------
    // Switches
    // -----------------------------------------------------------------------------------------

    #[test]
    fn entry_default_is_on_for_a_coding_entry_on_a_coding_project_only() {
        let mut entry = bundled().entries["gortex"].clone();
        entry.default = BundleDefault::Coding;
        assert!(entry_default(&entry, true));
        assert!(!entry_default(&entry, false));
        entry.default = BundleDefault::Off;
        assert!(!entry_default(&entry, true));
        assert!(!entry_default(&entry, false));
    }

    #[test]
    fn a_coding_project_gets_the_reader_on_and_the_rest_off() {
        let states = effective(bundled(), project(), true, &[]);
        let on: Vec<(&str, bool, StateSource)> = states
            .iter()
            .map(|state| (state.key, state.state.on, state.state.from))
            .collect();
        assert_eq!(
            on,
            [
                ("gortex", true, StateSource::Default),
                ("graphify", false, StateSource::Default),
                ("headroom", false, StateSource::Default),
                ("serena", false, StateSource::Default),
            ]
        );
        let gortex = entry_of(&states, "gortex");
        let parts: Vec<&str> = gortex
            .parts
            .iter()
            .map(|part| part.part.key.as_str())
            .collect();
        assert_eq!(parts, ["mcp", "daemon", "binary"]);
        assert_eq!(
            part_of(gortex, "mcp").state,
            Effective {
                on: true,
                from: StateSource::Default
            }
        );
        let serena = entry_of(&states, "serena");
        assert_eq!(
            part_of(serena, "mcp").state,
            Effective {
                on: false,
                from: StateSource::Entry
            }
        );
    }

    #[test]
    fn a_non_coding_project_gets_everything_off() {
        let states = effective(bundled(), project(), false, &[]);
        for state in &states {
            assert!(!state.state.on, "{}", state.key);
            assert_eq!(state.state.from, StateSource::Default);
            assert!(
                state.parts.iter().all(|part| !part.state.on),
                "{}",
                state.key
            );
        }
    }

    #[test]
    fn a_project_switch_beats_the_default() {
        let switches = [switch("gortex", None, false), switch("serena", None, true)];
        let states = effective(bundled(), project(), true, &switches);
        let gortex = entry_of(&states, "gortex");
        assert_eq!(
            gortex.state,
            Effective {
                on: false,
                from: StateSource::Project
            }
        );
        let serena = entry_of(&states, "serena");
        assert_eq!(
            serena.state,
            Effective {
                on: true,
                from: StateSource::Project
            }
        );
        assert_eq!(
            part_of(serena, "mcp").state,
            Effective {
                on: true,
                from: StateSource::Default
            }
        );

        // Another project's switch does not apply.
        let mut elsewhere = switch("serena", None, true);
        elsewhere.project = ProjectId::from_uuid(uuid::Uuid::from_u128(8));
        let states = effective(bundled(), project(), true, &[elsewhere]);
        assert!(!entry_of(&states, "serena").state.on);
    }

    #[test]
    fn an_entry_off_turns_its_parts_off_and_a_part_off_survives_an_entry_cycle() {
        let part_off = switch("gortex", Some("mcp"), false);

        let states = effective(bundled(), project(), true, std::slice::from_ref(&part_off));
        let gortex = entry_of(&states, "gortex");
        assert!(gortex.state.on);
        assert_eq!(
            part_of(gortex, "mcp").state,
            Effective {
                on: false,
                from: StateSource::Project
            }
        );

        let off = [part_off.clone(), switch("gortex", None, false)];
        let states = effective(bundled(), project(), true, &off);
        let gortex = entry_of(&states, "gortex");
        for part in &gortex.parts {
            assert_eq!(
                part.state,
                Effective {
                    on: false,
                    from: StateSource::Entry
                },
                "{}",
                part.part.key
            );
        }

        // The entry back on (its switch row deleted): the part's own off is still there.
        let states = effective(bundled(), project(), true, &[part_off]);
        assert!(!part_of(entry_of(&states, "gortex"), "mcp").state.on);
    }

    #[test]
    fn observed_parts_follow_the_entry_and_are_not_switchable() {
        // A switch row naming an observed part is ignored: such a part has no switch.
        let switches = [switch("gortex", Some("daemon"), false)];
        let states = effective(bundled(), project(), true, &switches);
        let gortex = entry_of(&states, "gortex");
        assert!(part_of(gortex, "mcp").switchable);
        for key in ["daemon", "binary"] {
            let part = part_of(gortex, key);
            assert!(!part.switchable, "{key}");
            assert_eq!(
                part.state,
                Effective {
                    on: true,
                    from: StateSource::Entry
                },
                "{key}"
            );
        }
        let states = effective(bundled(), project(), false, &switches);
        assert!(!part_of(entry_of(&states, "gortex"), "binary").state.on);
    }

    #[test]
    fn stored_switch_is_a_deviation_only() {
        assert_eq!(stored_switch(true, true), None);
        assert_eq!(stored_switch(false, false), None);
        assert_eq!(stored_switch(true, false), Some(false));
        assert_eq!(stored_switch(false, true), Some(true));
    }
}
