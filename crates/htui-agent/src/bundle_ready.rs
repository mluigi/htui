//! The readiness runner (MOD-128 M2 plan D3-D5): whether each tools-catalogue entry works on this
//! box, read on demand and never started.
//!
//! [`probe_entries`] walks a [`BundleCatalogue`] on [`probe`](crate::probe)'s resolver, the same
//! one the box probe uses: each entry's binary resolves through its box-probe spec key (with the
//! install root's `tools/bin` appended to `PATH`, as [`probe_box`](crate::box_probe::probe_box)
//! does), and an entry with a daemon probe then runs `<resolved binary> <daemon.args>` **once**
//! through the same bounded runner, under the entry's own deadline. Nothing else is ever run: no
//! server start, no daemon start, nothing spawned from a tool's own help (plan D4). The pure half,
//! [`classify`], turns what was seen into a [`Readiness`]; the LLM-provider fact is read from this
//! process's environment and from the files the catalogue names (plan D7).
//!
//! The runner names no tool: every command, field, path and key it uses comes from the catalogue
//! or the spec, and `the_bundle_code_names_no_tool` sweeps this file for the vocabulary.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use htui_core::model::bundle::{
    BundleCatalogue, BundleEntry, BundlePartKind, DaemonProbe, HOME_PLACEHOLDER,
};
use htui_core::model::{
    Classified, DaemonOutcome, EntryStatus, Found, LlmSeen, Readiness, classify, llm_seen,
};
use tokio::task::JoinSet;
use tracing::warn;

use crate::box_probe::append_to_path;
use crate::box_probe::spec::EffectiveSpec;
use crate::install::tool::bin_dir;
use crate::launch::{ResolvedLaunch, ToolProbe};
use crate::probe::{ProbeEnv, ToolResolution, install_root, resolve_tool, run_bounded};

/// The most of a file the LLM-provider read looks at, in bytes. Enough for any configuration file
/// a person edits; a larger one is read to this point and no further.
const FILE_LIMIT: u64 = 64 * 1024;

/// The longest the read of one file is waited for. A file that does not open by then is not read,
/// so [`LlmSeen::NotSeen`] for it, rather than a readiness read that never returns.
const FILE_DEADLINE: Duration = Duration::from_secs(2);

/// Reads every entry of `catalogue` on this box and answers one [`EntryStatus`] per entry, in key
/// order, each stamped `now`. Never fails: a failure is the entry's [`Readiness::Unknown`].
///
/// `env` is copied with versions forced on and `<install root>/tools/bin` appended to its `PATH`
/// (so a copy the user installed earlier on `PATH` still wins). A binary whose spec key is not in
/// `spec` is not installed. One task per entry on a [`JoinSet`]; the catalogue is a handful of
/// entries, so no permit bounds them. Dropping the future aborts every task, and each child dies
/// with its guard.
pub async fn probe_entries(
    catalogue: &BundleCatalogue,
    spec: &EffectiveSpec,
    env: &ProbeEnv,
    now: DateTime<Utc>,
) -> Vec<EntryStatus> {
    let mut env = ProbeEnv {
        versions: true,
        ..env.clone()
    };
    if let Some(root) = install_root(&env) {
        append_to_path(&mut env, bin_dir(&root));
    }
    let env = Arc::new(env);

    let mut set = JoinSet::new();
    let mut keys = BTreeMap::new();
    for (key, entry) in &catalogue.entries {
        let tool = tool_key(entry)
            .and_then(|name| spec.spec.tools.get(name))
            .cloned();
        let (task_key, entry) = (key.clone(), entry.clone());
        let env = Arc::clone(&env);
        let task = crate::contained::spawn_in(&mut set, async move {
            read_entry(task_key, entry, tool, &env, now).await
        });
        keys.insert(task.id(), key.clone());
    }

    let mut rows = BTreeMap::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(row) => {
                rows.insert(row.key.clone(), row);
            }
            Err(error) => {
                warn!(%error, "a readiness read did not finish");
                if let Some(key) = keys.get(&error.id()) {
                    let why = "the read did not finish".to_owned();
                    rows.insert(
                        key.clone(),
                        status(key.clone(), now, LlmSeen::NotProbed, unknown(why), None),
                    );
                }
            }
        }
    }
    rows.into_values().collect()
}

/// The box-probe spec key of the entry's binary part: the tool its readiness read resolves.
fn tool_key(entry: &BundleEntry) -> Option<&str> {
    entry.parts.iter().find_map(|part| match &part.kind {
        BundlePartKind::Binary { probe } if part.key == entry.ready.binary => Some(probe.as_str()),
        _ => None,
    })
}

/// One entry: its binary, then its daemon, then where an LLM provider was seen.
async fn read_entry(
    key: String,
    entry: BundleEntry,
    tool: Option<ToolProbe>,
    env: &ProbeEnv,
    now: DateTime<Utc>,
) -> EntryStatus {
    let llm = read_llm(&entry, env).await;
    let Some(tool) = tool else {
        return status(key, now, llm, classify(&entry, None, None), None);
    };
    let found = match resolve_tool(&tool, env).await {
        Ok(Some(found)) => found,
        Ok(None) => return status(key, now, llm, classify(&entry, None, None), None),
        Err(error) => {
            let why = format!("could not look for the tool: {error}");
            return status(key, now, llm, unknown(why), None);
        }
    };

    // A tool that declares a version is read by it. One whose version did not come out is not
    // judged as presence-only, which would read it ready whatever it is, and its daemon is not
    // asked: the catalogue's `verified_on` attests that command inside the version range only.
    // `classify` never sees this case.
    let versioned = matches!(
        tool,
        ToolProbe::Path {
            version: Some(_),
            ..
        }
    );
    if versioned && found.version.is_none() {
        let why = format!(
            "found at {}, but its version could not be read",
            found.path.display()
        );
        return status(key, now, llm, unknown(why), Some(&found));
    }

    let seen = Found {
        version: found.version.clone(),
        path: found.path.to_string_lossy().into_owned(),
    };
    let daemon = match &entry.ready.daemon {
        Some(probe) => Some(read_daemon(&found.path, probe, env).await),
        None => None,
    };
    let classified = classify(&entry, Some(&seen), daemon.as_ref());
    status(key, now, llm, classified, Some(&found))
}

/// Runs `<path> <probe.args>` once, bounded by the probe's deadline, and says what happened.
///
/// The deadline is the probe's, set on a copy of `env` because the bounded runner takes its
/// timeout from there. A child that did not start, ran past it or was killed did not answer; one
/// whose output is not text is unreadable too.
async fn read_daemon(path: &Path, probe: &DaemonProbe, env: &ProbeEnv) -> DaemonOutcome {
    let env = ProbeEnv {
        version_timeout: Duration::from_millis(u64::from(probe.deadline_ms)),
        ..env.clone()
    };
    let launch = ResolvedLaunch {
        command: path.to_string_lossy().into_owned(),
        args: probe.args.clone(),
        env: BTreeMap::new(),
        env_remove: Vec::new(),
    };
    let Some(out) = run_bounded("readiness daemon read", &launch, &env).await else {
        return DaemonOutcome::Unreadable(format!(
            "did not answer within {} ms",
            probe.deadline_ms
        ));
    };
    let Some(exit) = out.status.code() else {
        return DaemonOutcome::Unreadable("ended without an exit code".to_owned());
    };
    // The runner reads output lossily: a replacement character is what a byte that is not UTF-8
    // leaves behind.
    if out.stdout.contains('\u{FFFD}') {
        return DaemonOutcome::Unreadable("its answer was not UTF-8 text".to_owned());
    }
    DaemonOutcome::Answered {
        exit,
        stdout: out.stdout,
        stderr: out.stderr.join("\n"),
    }
}

/// Where an LLM provider is seen for `entry`, or [`LlmSeen::NotProbed`] when the entry has no
/// such data. The files are read first (each bounded), so the pure read stays synchronous.
async fn read_llm(entry: &BundleEntry, env: &ProbeEnv) -> LlmSeen {
    let Some(probe) = &entry.ready.llm else {
        return LlmSeen::NotProbed;
    };
    let mut texts = BTreeMap::new();
    for source in &probe.files {
        let Some(path) = expand_home(&source.path, env) else {
            continue;
        };
        if let Some(text) = read_bounded(path).await {
            texts.insert(source.path.clone(), text);
        }
    }
    llm_seen(probe, &|name| env.var(name).map(str::to_owned), &|path| {
        texts.get(path).cloned()
    })
}

/// `path` with its leading home placeholder replaced by `HOME`, else `USERPROFILE`, of `env`;
/// `None` when neither is set, so nothing outside the user's home is ever guessed at.
fn expand_home(path: &str, env: &ProbeEnv) -> Option<PathBuf> {
    let rest = path.strip_prefix(HOME_PLACEHOLDER)?;
    let home = ["HOME", "USERPROFILE"]
        .into_iter()
        .find_map(|name| env.var(name).filter(|value| !value.is_empty()))?;
    Some(Path::new(home).join(rest.trim_start_matches(['/', '\\'])))
}

/// The first [`FILE_LIMIT`] bytes of the file at `path`, lossily as text; `None` when it cannot be
/// read, or was not read within [`FILE_DEADLINE`].
///
/// The read is blocking and a blocking call cannot be cancelled, so the deadline is on the wait for
/// it: a file that never opens (a stalled network home, a FIFO with no writer) leaves its thread
/// parked until the system lets it go, and the read goes on without that file.
async fn read_bounded(path: PathBuf) -> Option<String> {
    let read = crate::contained::spawn_blocking(move || {
        let file = std::fs::File::open(path).ok()?;
        let mut bytes = Vec::new();
        file.take(FILE_LIMIT).read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    });
    tokio::time::timeout(FILE_DEADLINE, read)
        .await
        .ok()?
        .ok()
        .flatten()
}

/// [`Readiness::Unknown`] with `why` also as the detail.
fn unknown(why: String) -> Classified {
    Classified {
        detail: why.clone(),
        readiness: Readiness::Unknown { why },
        daemon_version: None,
    }
}

/// The row of an entry: the classification, plus what was resolved of its binary. A binary with no
/// version of its own (a presence-only tool) has an empty `installed`.
fn status(
    key: String,
    now: DateTime<Utc>,
    llm: LlmSeen,
    classified: Classified,
    found: Option<&ToolResolution>,
) -> EntryStatus {
    EntryStatus {
        key,
        readiness: classified.readiness,
        installed: found.map(|found| found.version.clone().unwrap_or_default()),
        path: found.map(|found| found.path.to_string_lossy().into_owned()),
        daemon_version: classified.daemon_version,
        llm,
        detail: classified.detail,
        read_at: now,
    }
}
