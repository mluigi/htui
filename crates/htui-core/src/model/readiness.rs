//! Whether a catalogue entry works on a box (MOD-128 M2): the pure half of the
//! readiness read. The runner in `htui-agent` resolves each entry's binary and runs the one
//! read-only command the catalogue names; this module turns what it saw into a [`Readiness`]
//! ([`classify`]), reads the LLM-provider fact ([`llm_seen`]) and words a part's state
//! ([`EntryStatus::part_word`]). It runs nothing and names no tool: every command, field and
//! path comes from the entry's [`ReadyProbe`](crate::model::bundle::ReadyProbe).
//!
//! **Wrong surface means the version range only.** The expected tool names are not compared: the
//! only listing of a session's tools is a server start, which starts a daemon, and a tool's own
//! listing follows the daemon's preset, not a session's.

use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::Value;

use crate::model::bundle::{
    BundleEntry, BundlePart, BundlePartKind, DaemonProbe, LlmProbe, VersionRange,
};

/// The longest stderr tail [`classify`] keeps in [`Classified::detail`], in characters.
const TAIL_MAX: usize = 200;

/// How ready one entry is on a box. The words are the UI's ([`word`](Self::word)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    /// No executable of the entry's binary was found.
    NotInstalled,
    /// The executable is there and its daemon does not answer.
    NotRunning,
    /// The daemon answers and is still loading.
    Warming,
    /// The tool answers, but not as the catalogue's range was verified.
    WrongSurface {
        /// What was seen: a version, or what the status lacked.
        found: String,
        /// The entry's version range, as words.
        want: String,
    },
    /// The tool is installed, in range, and its daemon (when it has one) is ready.
    Ready,
    /// The read itself failed: the command did not run, did not answer in time or answered
    /// something unreadable.
    Unknown {
        /// What went wrong, in a sentence.
        why: String,
    },
}

impl Readiness {
    /// The state word: `not installed`, `not running`, `warming`, `wrong surface`, `ready` or
    /// `unknown`.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::NotInstalled => "not installed",
            Self::NotRunning => "not running",
            Self::Warming => "warming",
            Self::WrongSurface { .. } => "wrong surface",
            Self::Ready => "ready",
            Self::Unknown { .. } => "unknown",
        }
    }
}

/// Where an LLM provider was seen from this process (never what a daemon's own environment
/// holds, which cannot be read from outside). A view says `seen in <name>` or `not seen here`,
/// never `not configured`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmSeen {
    /// The entry has no LLM probe, or the read was not asked for.
    NotProbed,
    /// An environment variable of this process names a provider.
    Env(String),
    /// A line of a file names a provider; the path is the catalogue's, `{home}` unexpanded.
    File(String),
    /// Neither an environment variable nor a file line did.
    NotSeen,
}

/// What the runner found of an entry's binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The captured version, `None` for a tool that has no version pattern.
    pub version: Option<String>,
    /// The resolved executable's path.
    pub path: String,
}

/// What the daemon command did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonOutcome {
    /// The command ran to the end and exited.
    Answered {
        /// Its exit code.
        exit: i32,
        /// Its standard output.
        stdout: String,
        /// Its standard error.
        stderr: String,
    },
    /// The command did not answer: it did not spawn, ran past its deadline, was killed, or wrote
    /// what is not text.
    Unreadable(String),
}

/// What [`classify`] decided, with what a view shows beside the state word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classified {
    /// The state.
    pub readiness: Readiness,
    /// The running daemon's version, when its status said one.
    pub daemon_version: Option<String>,
    /// One line that explains the state (a stderr tail, why a read failed); empty when the state
    /// speaks for itself.
    pub detail: String,
}

/// One entry's readiness as the runner read it.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryStatus {
    /// The catalogue key.
    pub key: String,
    /// The state.
    pub readiness: Readiness,
    /// The resolved binary's version: `None` when absent, empty for a presence-only tool.
    pub installed: Option<String>,
    /// The resolved binary's path.
    pub path: Option<String>,
    /// The running daemon's version.
    pub daemon_version: Option<String>,
    /// Where an LLM provider was seen.
    pub llm: LlmSeen,
    /// One line that explains the state.
    pub detail: String,
    /// When this was read.
    pub read_at: DateTime<Utc>,
}

impl EntryStatus {
    /// The word the Tools view shows for one of the entry's observed parts. A daemon part reads
    /// `running` (the daemon answered, whether or not it is the surface the range was verified
    /// on), `warming`, `not running`, `unknown`, or `-` when the tool is not installed; a binary
    /// part reads the installed version, `installed` for a presence-only tool, or
    /// `not installed`. An `mcp_server` part is a switch, not an observed part, and reads the
    /// entry's state word.
    #[must_use]
    pub fn part_word(&self, part: &BundlePart) -> String {
        match &part.kind {
            BundlePartKind::Daemon => match self.readiness {
                Readiness::NotInstalled => "-",
                Readiness::Ready | Readiness::WrongSurface { .. } => "running",
                Readiness::Warming => "warming",
                Readiness::NotRunning => "not running",
                Readiness::Unknown { .. } => "unknown",
            }
            .to_owned(),
            BundlePartKind::Binary { .. } => match self.installed.as_deref() {
                None => "not installed".to_owned(),
                Some("") => "installed".to_owned(),
                Some(version) => version.to_owned(),
            },
            BundlePartKind::McpServer { .. } => self.readiness.word().to_owned(),
        }
    }
}

/// Decides how ready an entry is from what the runner saw (plan D3; the first match wins):
///
/// 1. no `found` binary: [`Readiness::NotInstalled`];
/// 2. an entry with no daemon probe: a known version its range does not admit is
///    [`Readiness::WrongSurface`], else [`Readiness::Ready`] (a presence-only tool with no
///    version reads ready);
/// 3. a daemon read that is [`DaemonOutcome::Unreadable`], or was not made: [`Readiness::Unknown`];
/// 4. the probe's warming exit code: [`Readiness::Warming`];
/// 5. any other non-zero exit: [`Readiness::NotRunning`], the stderr tail in the detail;
/// 6. exit 0: a status that is no JSON object holding the ready field as a boolean is
///    [`Readiness::WrongSurface`]; ready false is [`Readiness::Warming`]; ready true reads the
///    version field through the version pattern, and a version the range does not admit, or one
///    that cannot be read as a release, is [`Readiness::WrongSurface`], else
///    [`Readiness::Ready`].
///
/// A version counts as admitted only when it is a dotted numeric release inside the range: the
/// catalogue lists the releases it was verified on, and nothing else is one of them.
///
/// A binary with no version in `found` reads [`Readiness::Ready`] at step 2 only because the
/// caller says it is presence-only. The runner (`htui_agent::bundle_ready`) does not hand
/// `classify` a tool that declares a version but whose version could not be read: it answers
/// [`Readiness::Unknown`] itself, before this runs and before any daemon command, because the
/// daemon probe is verified inside the version range only and an unknown release is not in it.
///
/// Pure: the caller ran the command.
#[must_use]
pub fn classify(
    entry: &BundleEntry,
    found: Option<&Found>,
    daemon: Option<&DaemonOutcome>,
) -> Classified {
    let Some(found) = found else {
        return Classified::of(Readiness::NotInstalled);
    };
    let range = &entry.version;
    let Some(probe) = &entry.ready.daemon else {
        let version = found
            .version
            .as_deref()
            .filter(|version| !version.is_empty());
        return Classified::of(version.map_or(Readiness::Ready, |version| judge(range, version)));
    };
    match daemon {
        None => Classified::unknown("the daemon state was not read".to_owned()),
        Some(DaemonOutcome::Unreadable(why)) => Classified::unknown(why.clone()),
        Some(DaemonOutcome::Answered {
            exit,
            stdout,
            stderr,
        }) => {
            if *exit == i32::from(probe.warming_exit) {
                return Classified::of(Readiness::Warming);
            }
            if *exit != 0 {
                return Classified {
                    readiness: Readiness::NotRunning,
                    daemon_version: None,
                    detail: tail(stderr),
                };
            }
            answered_ok(probe, range, stdout)
        }
    }
}

/// The classification of a daemon command that exited 0 with `stdout`.
fn answered_ok(probe: &DaemonProbe, range: &VersionRange, stdout: &str) -> Classified {
    let status: Option<Value> = serde_json::from_str(stdout).ok();
    let field = |name: &str| status.as_ref().and_then(|status| status.get(name));
    let version = read_version(probe, field(&probe.version_field));
    let Some(ready) = field(&probe.ready_field).and_then(Value::as_bool) else {
        return Classified::of(Readiness::WrongSurface {
            found: format!("status without `{}`", probe.ready_field),
            want: range_words(range),
        });
    };
    if !ready {
        return Classified {
            readiness: Readiness::Warming,
            daemon_version: version.ok(),
            detail: String::new(),
        };
    }
    match version {
        Ok(version) => Classified {
            readiness: judge(range, &version),
            daemon_version: Some(version),
            detail: String::new(),
        },
        Err(found) => Classified::of(Readiness::WrongSurface {
            found,
            want: range_words(range),
        }),
    }
}

/// The release a status holds in `field`, through the probe's pattern; `Err` is what the surface
/// lacked, as the wrong-surface words.
fn read_version(probe: &DaemonProbe, field: Option<&Value>) -> Result<String, String> {
    let Some(text) = field.and_then(Value::as_str) else {
        return Err(format!("status without `{}`", probe.version_field));
    };
    Regex::new(&probe.version_pattern)
        .ok()
        .and_then(|pattern| {
            pattern
                .captures(text)
                .and_then(|captures| captures.get(1))
                .map(|release| release.as_str().to_owned())
        })
        .ok_or_else(|| format!("version `{}`", bounded(text)))
}

/// [`Readiness::Ready`] for a release `range` admits, else the wrong surface it was found on.
fn judge(range: &VersionRange, version: &str) -> Readiness {
    if range.admits(version) == Some(true) {
        Readiness::Ready
    } else {
        Readiness::WrongSurface {
            found: bounded(version),
            want: range_words(range),
        }
    }
}

/// A range as words: `>=0.64.11, <0.65.0`, or `>=2.1.0` with no ceiling.
fn range_words(range: &VersionRange) -> String {
    match &range.below {
        Some(below) => format!(">={}, <{below}", range.min),
        None => format!(">={}", range.min),
    }
}

/// `text` cut to [`TAIL_MAX`] characters and with its control characters escaped, so a tool's
/// output cannot break a one-line cell.
fn bounded(text: &str) -> String {
    text.chars()
        .take(TAIL_MAX)
        .flat_map(char::escape_debug)
        .collect()
}

/// The last line of `text` that says something, trimmed and kept to its last [`TAIL_MAX`]
/// characters.
fn tail(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("");
    let skip = line.chars().count().saturating_sub(TAIL_MAX);
    line.chars().skip(skip).collect()
}

impl Classified {
    /// A state that needs nothing said beside it.
    const fn of(readiness: Readiness) -> Self {
        Self {
            readiness,
            daemon_version: None,
            detail: String::new(),
        }
    }

    /// [`Readiness::Unknown`], `why` also the detail.
    fn unknown(why: String) -> Self {
        Self {
            detail: why.clone(),
            readiness: Readiness::Unknown { why },
            daemon_version: None,
        }
    }
}

/// Where an LLM provider is seen: the probe's environment names first, in order, then its files
/// in order. `env` answers a variable's value; `file` is handed a path with `{home}` unexpanded
/// (the caller expands it) and answers the file's text. A variable that is empty, a file that is
/// not there and a file with no matching line are all unseen.
#[must_use]
pub fn llm_seen(
    probe: &LlmProbe,
    env: &dyn Fn(&str) -> Option<String>,
    file: &dyn Fn(&str) -> Option<String>,
) -> LlmSeen {
    if let Some(name) = probe
        .env
        .iter()
        .find(|name| env(name).is_some_and(|value| !value.trim().is_empty()))
    {
        return LlmSeen::Env(name.clone());
    }
    for source in &probe.files {
        let Ok(pattern) = Regex::new(&source.line) else {
            continue;
        };
        let named =
            file(&source.path).is_some_and(|text| text.lines().any(|line| pattern.is_match(line)));
        if named {
            return LlmSeen::File(source.path.clone());
        }
    }
    LlmSeen::NotSeen
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;

    use super::*;
    use crate::model::bundle::{bundled, parse};

    // -----------------------------------------------------------------------------------------
    // Fixtures
    // -----------------------------------------------------------------------------------------

    fn entry(key: &str) -> &'static BundleEntry {
        &bundled().entries[key]
    }

    fn found(version: Option<&str>) -> Found {
        Found {
            version: version.map(str::to_owned),
            path: "/opt/tool/bin/tool".to_owned(),
        }
    }

    fn answered(exit: i32, stdout: &str, stderr: &str) -> DaemonOutcome {
        DaemonOutcome::Answered {
            exit,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
        }
    }

    /// The bundled gortex entry, classified as found at `0.64.11` with `daemon` answering.
    fn gortex(daemon: &DaemonOutcome) -> Classified {
        classify(entry("gortex"), Some(&found(Some("0.64.11"))), Some(daemon))
    }

    fn status(json: &Value) -> DaemonOutcome {
        answered(0, &json.to_string(), "")
    }

    fn wrong(found: &str, want: &str) -> Readiness {
        Readiness::WrongSurface {
            found: found.to_owned(),
            want: want.to_owned(),
        }
    }

    const GORTEX_RANGE: &str = ">=0.64.11, <0.65.0";

    // -----------------------------------------------------------------------------------------
    // Words
    // -----------------------------------------------------------------------------------------

    #[test]
    fn every_state_has_its_word() {
        let words = [
            (Readiness::NotInstalled, "not installed"),
            (Readiness::NotRunning, "not running"),
            (Readiness::Warming, "warming"),
            (wrong("a", "b"), "wrong surface"),
            (Readiness::Ready, "ready"),
            (
                Readiness::Unknown {
                    why: "x".to_owned(),
                },
                "unknown",
            ),
        ];
        for (readiness, word) in words {
            assert_eq!(readiness.word(), word);
        }
    }

    // -----------------------------------------------------------------------------------------
    // classify: D3, branch by branch
    // -----------------------------------------------------------------------------------------

    #[test]
    fn no_binary_is_not_installed_whatever_else_was_seen() {
        for key in ["gortex", "graphify", "headroom", "serena"] {
            let classified = classify(entry(key), None, None);
            assert_eq!(classified.readiness, Readiness::NotInstalled, "{key}");
            assert_eq!(classified.daemon_version, None);
            assert_eq!(classified.detail, "");
        }
        // A daemon answer without a binary to have given it is not believed.
        let daemon = status(&json!({"ready": true, "version": "v0.64.11"}));
        let classified = classify(entry("gortex"), None, Some(&daemon));
        assert_eq!(classified.readiness, Readiness::NotInstalled);
    }

    #[test]
    fn a_tool_without_a_daemon_probe_is_judged_by_its_version_alone() {
        let graphify = entry("graphify");
        let ready = |version: Option<&str>| classify(graphify, Some(&found(version)), None);

        assert_eq!(ready(Some("0.9.119")).readiness, Readiness::Ready);
        assert_eq!(ready(Some("0.9.200")).readiness, Readiness::Ready);
        assert_eq!(ready(Some("0.10")).readiness, Readiness::Ready);
        assert_eq!(ready(Some("1.0.0")).readiness, Readiness::Ready);
        assert_eq!(
            ready(Some("0.9.63")).readiness,
            wrong("0.9.63", ">=0.9.119")
        );
        assert_eq!(
            ready(Some("0.9.118")).readiness,
            wrong("0.9.118", ">=0.9.119")
        );
        // A presence-only tool, with no version, reads ready.
        assert_eq!(ready(None).readiness, Readiness::Ready);
        assert_eq!(ready(Some("")).readiness, Readiness::Ready);
        // A version no range can judge is not one the catalogue was verified on.
        assert_eq!(
            ready(Some("nightly")).readiness,
            wrong("nightly", ">=0.9.119")
        );
        // Nothing of a daemon rides along.
        let classified = ready(Some("0.9.200"));
        assert_eq!(classified.daemon_version, None);
        assert_eq!(classified.detail, "");
    }

    #[test]
    fn a_ceiling_reads_in_the_words_of_the_wrong_surface() {
        let classified = classify(entry("gortex"), Some(&found(Some("0.65.0"))), None);
        // Without a daemon answer the gortex entry is unknown, not judged by its binary.
        assert!(matches!(classified.readiness, Readiness::Unknown { .. }));

        let mut value = serde_json::to_value(bundled()).expect("the catalogue is JSON");
        value["entries"]["gortex"]["parts"]
            .as_array_mut()
            .expect("parts")
            .retain(|part| part["kind"] != "daemon");
        value["entries"]["gortex"]["ready"]["daemon"] = Value::Null;
        let catalogue = parse(&value.to_string()).expect("gortex without a daemon part");
        let entry = &catalogue.entries["gortex"];
        for (version, readiness) in [
            ("0.64.11", Readiness::Ready),
            ("0.64.99", Readiness::Ready),
            ("0.64.10", wrong("0.64.10", GORTEX_RANGE)),
            ("0.65.0", wrong("0.65.0", GORTEX_RANGE)),
            ("0.65", wrong("0.65", GORTEX_RANGE)),
            ("0.66.1", wrong("0.66.1", GORTEX_RANGE)),
        ] {
            let classified = classify(entry, Some(&found(Some(version))), None);
            assert_eq!(classified.readiness, readiness, "{version}");
        }
    }

    #[test]
    fn an_unreadable_daemon_is_unknown_with_its_reason() {
        for why in [
            "could not run it: no such file",
            "no answer in 5 s",
            "not UTF-8",
        ] {
            let classified = gortex(&DaemonOutcome::Unreadable(why.to_owned()));
            assert_eq!(
                classified.readiness,
                Readiness::Unknown {
                    why: why.to_owned()
                }
            );
            assert_eq!(classified.detail, why);
            assert_eq!(classified.daemon_version, None);
        }
        // An entry with a daemon probe whose daemon was never asked is unknown, not ready.
        let classified = classify(entry("gortex"), Some(&found(Some("0.64.11"))), None);
        assert!(matches!(classified.readiness, Readiness::Unknown { .. }));
        assert!(!classified.detail.is_empty());
    }

    #[test]
    fn the_warming_exit_is_warming_before_any_other_non_zero_exit() {
        let classified = gortex(&answered(75, "", "loading the graph"));
        assert_eq!(classified.readiness, Readiness::Warming);
        assert_eq!(classified.daemon_version, None);
        // The exit decides: whatever it wrote beside it does not.
        let classified = gortex(&answered(75, r#"{"ready": true}"#, "daemon not reachable"));
        assert_eq!(classified.readiness, Readiness::Warming);
    }

    #[test]
    fn any_other_non_zero_exit_is_not_running_with_the_stderr_tail() {
        for exit in [1, 2, 74, 76, 127, 255, -1] {
            let classified = gortex(&answered(exit, "", "daemon not reachable\n"));
            assert_eq!(classified.readiness, Readiness::NotRunning, "{exit}");
            assert_eq!(classified.detail, "daemon not reachable", "{exit}");
        }
        // The tail is the last line that says something, bounded.
        let stderr = "warming\nconnecting to the socket\n\n  connection refused  \n\n";
        let classified = gortex(&answered(1, "", stderr));
        assert_eq!(classified.detail, "connection refused");
        let classified = gortex(&answered(1, "", &"é".repeat(500)));
        assert_eq!(classified.detail.chars().count(), TAIL_MAX);
        let classified = gortex(&answered(1, "", ""));
        assert_eq!(classified.readiness, Readiness::NotRunning);
        assert_eq!(classified.detail, "");
    }

    #[test]
    fn a_status_that_is_not_ready_yet_is_warming() {
        let classified = gortex(&status(
            &json!({"ready": false, "version": "v0.64.11+c7abb9b9"}),
        ));
        assert_eq!(classified.readiness, Readiness::Warming);
        assert_eq!(classified.daemon_version.as_deref(), Some("0.64.11"));
        let classified = gortex(&status(&json!({"ready": false})));
        assert_eq!(classified.readiness, Readiness::Warming);
        assert_eq!(classified.daemon_version, None);
    }

    #[test]
    fn a_ready_status_in_the_range_is_ready_and_reports_the_daemon_version() {
        for text in ["v0.64.11+c7abb9b9", "0.64.11", "v0.64.99", "0.64.12-rc1"] {
            let classified = gortex(&status(&json!({
                "ready": true,
                "version": text,
                "warmup_seconds": 186,
                "tool_preset": "core",
            })));
            assert_eq!(classified.readiness, Readiness::Ready, "{text}");
            assert_eq!(classified.detail, "", "{text}");
            assert!(classified.daemon_version.is_some(), "{text}");
        }
        let classified = gortex(&status(
            &json!({"ready": true, "version": "v0.64.11+c7abb9b9"}),
        ));
        assert_eq!(classified.daemon_version.as_deref(), Some("0.64.11"));
    }

    #[test]
    fn a_ready_status_outside_the_range_is_the_wrong_surface() {
        for text in ["v0.65.0+deadbeef", "0.64.10", "v1.0.0", "0.66"] {
            let classified = gortex(&status(&json!({"ready": true, "version": text})));
            let number = text
                .trim_start_matches('v')
                .split('+')
                .next()
                .expect("a number");
            assert_eq!(classified.readiness, wrong(number, GORTEX_RANGE), "{text}");
            assert_eq!(classified.daemon_version.as_deref(), Some(number), "{text}");
        }
    }

    #[test]
    fn a_status_that_is_not_the_expected_shape_is_the_wrong_surface() {
        let lacking = wrong("status without `ready`", GORTEX_RANGE);
        for stdout in [
            "daemon not reachable",
            "",
            "[true]",
            "true",
            "null",
            r#"{"version": "v0.64.11"}"#,
            r#"{"ready": "true", "version": "v0.64.11"}"#,
            r#"{"ready": 1}"#,
            r#"{"ready": null}"#,
            r#"{"status": {"ready": true}}"#,
        ] {
            let classified = gortex(&answered(0, stdout, ""));
            assert_eq!(classified.readiness, lacking, "{stdout:?}");
            assert_eq!(classified.daemon_version, None, "{stdout:?}");
        }
    }

    #[test]
    fn a_ready_status_whose_version_cannot_be_read_is_the_wrong_surface() {
        // The field is absent or not text.
        for body in [
            json!({"ready": true}),
            json!({"ready": true, "version": 64}),
        ] {
            let classified = gortex(&status(&body));
            assert_eq!(
                classified.readiness,
                wrong("status without `version`", GORTEX_RANGE),
                "{body}"
            );
        }
        // The pattern does not match the text.
        for text in ["dev-abc123", "", "next"] {
            let classified = gortex(&status(&json!({"ready": true, "version": text})));
            assert_eq!(
                classified.readiness,
                wrong(&format!("version `{text}`"), GORTEX_RANGE),
                "{text:?}"
            );
            assert_eq!(classified.daemon_version, None, "{text:?}");
        }
        // The pattern matches and what it captures is no release.
        let classified = gortex(&status(&json!({"ready": true, "version": "v0.64."})));
        assert_eq!(classified.readiness, wrong("0.64.", GORTEX_RANGE));
    }

    #[test]
    fn a_fifth_tools_probe_is_classified_with_no_code_of_its_own() {
        let mut value = serde_json::to_value(bundled()).expect("the catalogue is JSON");
        let mut fifth = value["entries"]["gortex"].clone();
        fifth["name"] = json!("Fifth");
        fifth["mandatory_reader"] = json!(false);
        fifth["default"] = json!("off");
        fifth["install"] = Value::Null;
        fifth["parts"][0]["server"]["name"] = json!("fifth");
        fifth["parts"][2]["probe"] = json!("fifth");
        fifth["version"] = json!({"min": "2.0", "below": "3"});
        fifth["ready"]["daemon"] = json!({
            "args": ["state"],
            "deadline_ms": 1000,
            "ready_field": "up",
            "version_field": "build",
            "version_pattern": "^fifth-(\\d+\\.\\d+)",
            "warming_exit": 7,
            "verified_on": "2.1",
        });
        value["entries"]["fifth"] = fifth;
        let catalogue = parse(&value.to_string()).expect("a fifth entry loads");
        let entry = &catalogue.entries["fifth"];
        let found = found(Some("2.1"));
        let classify = |daemon: &DaemonOutcome| classify(entry, Some(&found), Some(daemon));

        assert_eq!(classify(&answered(7, "", "")).readiness, Readiness::Warming);
        // 75 is gortex's warming exit, not this tool's.
        assert_eq!(
            classify(&answered(75, "", "")).readiness,
            Readiness::NotRunning
        );
        assert_eq!(
            classify(&status(&json!({"up": false, "build": "fifth-2.1"}))).readiness,
            Readiness::Warming
        );
        let ready = classify(&status(&json!({"up": true, "build": "fifth-2.4"})));
        assert_eq!(ready.readiness, Readiness::Ready);
        assert_eq!(ready.daemon_version.as_deref(), Some("2.4"));
        assert_eq!(
            classify(&status(&json!({"up": true, "build": "fifth-3.0"}))).readiness,
            wrong("3.0", ">=2.0, <3")
        );
        assert_eq!(
            classify(&status(&json!({"ready": true, "version": "2.1"}))).readiness,
            wrong("status without `up`", ">=2.0, <3")
        );
    }

    // -----------------------------------------------------------------------------------------
    // llm_seen
    // -----------------------------------------------------------------------------------------

    fn gortex_llm() -> &'static LlmProbe {
        entry("gortex").ready.llm.as_ref().expect("an llm probe")
    }

    const CONFIG_PATH: &str = "{home}/.gortex/config.yaml";

    #[test]
    fn a_set_environment_variable_is_seen_first() {
        let probe = gortex_llm();
        let env = |name: &str| (name == "GORTEX_LLM_PROVIDER").then(|| "anthropic".to_owned());
        // The file would also answer, and is never asked.
        let file = |_: &str| -> Option<String> { panic!("the file is read after the environment") };
        assert_eq!(
            llm_seen(probe, &env, &file),
            LlmSeen::Env("GORTEX_LLM_PROVIDER".to_owned())
        );
    }

    #[test]
    fn a_line_of_a_file_is_seen_when_no_variable_is() {
        let probe = gortex_llm();
        let env = |_: &str| None;
        let asked = std::cell::RefCell::new(Vec::new());
        let file = |path: &str| {
            asked.borrow_mut().push(path.to_owned());
            Some("repos:\n  - path: /x\nllm:\n  provider: ollama\n".to_owned())
        };
        assert_eq!(
            llm_seen(probe, &env, &file),
            LlmSeen::File(CONFIG_PATH.to_owned())
        );
        // The path goes out as the catalogue spells it; the caller expands `{home}`.
        assert_eq!(*asked.borrow(), [CONFIG_PATH]);
    }

    #[test]
    fn nothing_that_says_a_provider_is_not_seen() {
        let probe = gortex_llm();
        let empty = |name: &str| (name == "GORTEX_LLM_PROVIDER").then(String::new);
        let blank = |name: &str| (name == "GORTEX_LLM_PROVIDER").then(|| "  ".to_owned());
        let no_file = |_: &str| None;
        assert_eq!(llm_seen(probe, &empty, &no_file), LlmSeen::NotSeen);
        assert_eq!(llm_seen(probe, &blank, &no_file), LlmSeen::NotSeen);

        let env = |_: &str| None;
        for text in [
            "repos:\n  - path: /x\n",
            "  llm:\n    provider: x\n",
            "# llm: later\n",
            "xllm: no\n",
            "",
        ] {
            let file = |_: &str| Some(text.to_owned());
            assert_eq!(llm_seen(probe, &env, &file), LlmSeen::NotSeen, "{text:?}");
        }
    }

    #[test]
    fn variables_are_tried_in_order_then_files_in_order() {
        let probe = LlmProbe {
            env: vec!["FIRST".to_owned(), "SECOND".to_owned()],
            files: vec![
                crate::model::bundle::LlmFile {
                    path: "{home}/one.yaml".to_owned(),
                    line: "^provider:".to_owned(),
                },
                crate::model::bundle::LlmFile {
                    path: "{home}/two.yaml".to_owned(),
                    line: "^provider:".to_owned(),
                },
            ],
        };
        let both = |name: &str| Some(format!("{name}-value"));
        let second = |name: &str| (name == "SECOND").then(|| "x".to_owned());
        let nothing = |_: &str| None;
        let file = |_: &str| -> Option<String> { None };
        assert_eq!(
            llm_seen(&probe, &both, &file),
            LlmSeen::Env("FIRST".to_owned())
        );
        assert_eq!(
            llm_seen(&probe, &second, &file),
            LlmSeen::Env("SECOND".to_owned())
        );
        let only_second_file =
            |path: &str| (path == "{home}/two.yaml").then(|| "provider: x".to_owned());
        assert_eq!(
            llm_seen(&probe, &nothing, &only_second_file),
            LlmSeen::File("{home}/two.yaml".to_owned())
        );
        let both_files = |_: &str| Some("provider: x".to_owned());
        assert_eq!(
            llm_seen(&probe, &nothing, &both_files),
            LlmSeen::File("{home}/one.yaml".to_owned())
        );
        // An entry that reads nothing sees nothing.
        let empty = LlmProbe {
            env: Vec::new(),
            files: Vec::new(),
        };
        assert_eq!(llm_seen(&empty, &both, &both_files), LlmSeen::NotSeen);
    }

    // -----------------------------------------------------------------------------------------
    // EntryStatus::part_word
    // -----------------------------------------------------------------------------------------

    fn part(entry: &str, key: &str) -> &'static BundlePart {
        self::entry(entry)
            .parts
            .iter()
            .find(|part| part.key == key)
            .expect("the part")
    }

    fn status_of(readiness: Readiness, installed: Option<&str>) -> EntryStatus {
        EntryStatus {
            key: "gortex".to_owned(),
            readiness,
            installed: installed.map(str::to_owned),
            path: installed.map(|_| "/opt/tool/bin/tool".to_owned()),
            daemon_version: None,
            llm: LlmSeen::NotProbed,
            detail: String::new(),
            read_at: Utc
                .timestamp_opt(1_700_000_000, 0)
                .single()
                .expect("an instant"),
        }
    }

    #[test]
    fn the_daemon_part_says_whether_the_daemon_answers() {
        let daemon = part("gortex", "daemon");
        let word = |readiness: Readiness, installed: Option<&str>| {
            status_of(readiness, installed).part_word(daemon)
        };
        assert_eq!(word(Readiness::Ready, Some("0.64.11")), "running");
        assert_eq!(
            word(wrong("0.65.0", GORTEX_RANGE), Some("0.65.0")),
            "running"
        );
        assert_eq!(word(Readiness::Warming, Some("0.64.11")), "warming");
        assert_eq!(word(Readiness::NotRunning, Some("0.64.11")), "not running");
        assert_eq!(
            word(
                Readiness::Unknown {
                    why: "no answer".to_owned()
                },
                Some("0.64.11")
            ),
            "unknown"
        );
        assert_eq!(word(Readiness::NotInstalled, None), "-");
    }

    #[test]
    fn the_binary_part_says_what_is_installed() {
        let binary = part("gortex", "binary");
        let word =
            |installed: Option<&str>| status_of(Readiness::Ready, installed).part_word(binary);
        assert_eq!(word(Some("0.64.11")), "0.64.11");
        assert_eq!(word(Some("")), "installed");
        assert_eq!(word(None), "not installed");
        assert_eq!(
            status_of(Readiness::NotInstalled, None).part_word(binary),
            "not installed"
        );
    }

    #[test]
    fn a_switch_part_reads_the_entrys_state_word() {
        let mcp = part("gortex", "mcp");
        assert_eq!(
            status_of(Readiness::Warming, Some("0.64.11")).part_word(mcp),
            "warming"
        );
        assert_eq!(
            status_of(Readiness::NotInstalled, None).part_word(mcp),
            "not installed"
        );
    }
}
