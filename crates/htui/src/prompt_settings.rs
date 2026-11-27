//! The prompt settings behind `Settings > Prompt`: the fifteen `app_setting` keys of the registry
//! (`0002`'s ten plus MOD-163's unseeded `memory_capture`, MOD-141's unseeded `compete_fan_out`,
//! MOD-164's unseeded `light_model`, MOD-122's unseeded `log_retention_days` and MOD-166's unseeded
//! `memory_suspect_retire_days`), the agent
//! registry the `light_model` row picks from, and, per project of the scope, the keys the
//! `Project` rung accepts (MOD-15 milestone 5, D1/D3).
//!
//! One read per event and never one per keystroke (M3 D5's trade), one reply out, and every write
//! through milestone 1's compare-and-set seam. The section renders from the snapshot and never
//! patches a single row into it, so there is exactly one source of truth on the render side.
//!
//! Known residue, the same one [`crate::catalogue::serve`] carries and milestone 3 recorded: every
//! write arm answers `Failed` if the re-read *after* an applied write fails, so the section is told
//! nothing happened when the row has in fact changed — separating the two needs a seam method that
//! returns the write's own outcome without a read, and this milestone adds none.
//!
//! Nothing here resolves an identity: no row this module writes carries a `created_by` or a box, so
//! unlike [`crate::hierarchy`] there is no `this_user` and no `box_info` call in the file. Nothing
//! here reads the clock either — `updated_at` is the seam's to stamp, never this crate's.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use htui_core::model::{AgentSummary, Project, ProjectId, Scope};
use htui_core::prompt::{Rungs, SettingKey};
use htui_core::store::{CasOutcome, ReadStore, Result, SettingRung, StoreError, WriteStore};
use htui_store::{Backend, DATABASE_UNREACHABLE, Writer};
use serde_json::Value;

use crate::store_worker::{StoreReply, StoreRequest};

/// One read of the scope: the fifteen `App` rows, the agents, then every project of the scope that
/// still names a row, each with the keys the `Project` rung accepts.
///
/// `Eq` is absent for the reason [`CatalogueSnapshot`](crate::catalogue::CatalogueSnapshot) gives:
/// [`Project`] derives `PartialEq` only, and adding a derive to `htui-core` for this crate's
/// convenience is not this milestone's to do.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsSnapshot {
    /// The `App` rung, in [`SettingKey::app_keys`] order — always fifteen entries;
    /// `memory_capture` (MOD-163 D19), `compete_fan_out` (MOD-141 M2 D5) and `light_model`
    /// (MOD-164 D7) have no `0002` seed row, so each reads `value: None` until someone sets it.
    pub app: Vec<AppEntry>,
    /// The agent registry as `Backend::agents` lists it (MOD-164 D7): the `light_model` row names
    /// its agent from here and cycles through the enabled agents' models.
    pub agents: Vec<AgentSummary>,
    /// The scope's projects, in `scope.project_ids` order; an id that names no row is skipped
    /// (D3), exactly as [`crate::catalogue::snapshot`] skips one. After them, the workspace's scope
    /// row when it has one (MOD-136 M1 S11): it holds the one key a workspace shares with a
    /// project, `coordinator`, and is told apart by [`Project::owner_workspace_id`].
    pub projects: Vec<ProjectEntry>,
}

/// One key on the `App` rung.
///
/// `updated_at` is `None` exactly when no `app_setting` row exists — the state a set must pass
/// `expected: None` for (D4, F-2) — and `value` is `Some` exactly when `updated_at` is, on both
/// stores: the `App` rung has no "row without a value" state, unlike a project that holds the key
/// nowhere in its blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// Which key.
    pub key: SettingKey,
    /// The stored JSON, or `None` when the rung holds none.
    pub value: Option<Value>,
    /// The row's `updated_at`: the compare-and-set token, `None` when there is no row.
    pub updated_at: Option<DateTime<Utc>>,
}

/// One project with the keys the `Project` rung accepts, or the workspace's scope row with the
/// one it holds (MOD-136 M1 S11).
///
/// `project.updated_at` is the rung's compare-and-set token, held once per project rather than per
/// key (D4): the write is a key-level merge into one JSONB column. `project.settings` is carried
/// whole because the raw blob is what the reader's own resolvers take (D5/D6).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectEntry {
    /// The project row.
    pub project: Project,
    /// Its settings, in [`row_keys`] order.
    pub values: Vec<ProjectValue>,
    /// Whether any repo of the project carries a non-blank remote URL (MOD-133 M2 E7): without
    /// one the `integrate` row refuses to step to `push`.
    pub has_remote: bool,
}

/// One key's value on the `Project` rung.
///
/// Read through `setting()` so [`SettingSpec::project_key`](htui_core::prompt::SettingSpec) is
/// applied (D2); `None` when the blob holds no such key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectValue {
    /// Which key.
    pub key: SettingKey,
    /// The stored JSON, or `None` when the project's blob holds none.
    pub value: Option<Value>,
}

impl SettingsSnapshot {
    /// The entries that carry a value, keyed by `spec().key`.
    ///
    /// The shape `Backend::app_settings()` hands the resolvers, so D6's effective numbers are
    /// computed over the reader's own input rather than over a second spelling of it.
    #[must_use]
    pub fn app_map(&self) -> BTreeMap<String, Value> {
        self.app
            .iter()
            .filter_map(|entry| {
                entry
                    .value
                    .clone()
                    .map(|value| (entry.key.key().to_owned(), value))
            })
            .collect()
    }

    /// The `App` entry for `key`; `None` only on a snapshot built by hand with fewer than fifteen.
    #[must_use]
    pub fn app_entry(&self, key: SettingKey) -> Option<&AppEntry> {
        self.app.iter().find(|entry| entry.key == key)
    }
}

/// The keys whose spec admits the `Project` rung, in [`SettingKey::ALL`] order.
///
/// One iterator for the snapshot and for the section's rows (B-4): the section indexes
/// `ProjectEntry.values` by position, so the two cannot disagree on which keys are there or in
/// what order.
pub fn project_keys() -> impl Iterator<Item = SettingKey> {
    SettingKey::ALL
        .into_iter()
        .filter(|key| key.spec().rungs.contains(Rungs::PROJECT))
}

/// The one key a workspace's scope row holds (MOD-136 M1 S11): the workspace's coordinator is the
/// same setting a project's is, kept in the scope row's `project.settings`. Every other
/// project-rung key is about a repo, a run or a prompt of a project, and a scope row has none.
pub const SCOPE_ROW_KEYS: [SettingKey; 1] = [SettingKey::Coordinator];

/// The keys `project` holds on the `Project` rung, in [`SettingKey::ALL`] order: [`project_keys`]
/// for a project, [`SCOPE_ROW_KEYS`] for a workspace's scope row. The one place that says which, for
/// the snapshot and so for the section's rows (B-4).
#[must_use]
pub fn row_keys(project: &Project) -> Vec<SettingKey> {
    if project.owner_workspace_id.is_some() {
        SCOPE_ROW_KEYS.to_vec()
    } else {
        project_keys().collect()
    }
}

/// One read of the whole scope: the fifteen `App` rows with their tokens, `agents` as the caller
/// read them in the same request, then every project of `scope.project_ids` that still names a
/// row, with the keys the `Project` rung accepts.
///
/// `agents` is a parameter rather than a read here because the registry is an inherent
/// `Backend`/`PgStore` read that the [`Writer`] this runs over does not carry (MOD-164 D7).
///
/// N+1 reads on purpose (D3, M3 D5's trade, same words): fifteen `setting(App, _)` plus, per
/// project, one `project()`, one `setting(Project(id), _)` per project key and one `repos()` for
/// [`ProjectEntry::has_remote`]. They happen per
/// event — activation, a scope change, after a write — never per keystroke.
///
/// A project that vanishes between its `project()` and its `setting()` calls yields `value: None`
/// rather than an error: a torn read is not a state to render, and the write that follows answers
/// the seam's own `NotFound` (H-2).
///
/// The bound is `ReadStore + WriteStore` rather than `ReadStore` alone because `setting` lives on
/// [`WriteStore`] (which extends [`ReadStore`]); only `project` is on the read half. Same shape as
/// [`crate::catalogue::snapshot`]'s bound.
///
/// # Errors
/// Whatever the store reports.
pub async fn snapshot<S: ReadStore + WriteStore + ?Sized>(
    store: &S,
    agents: Vec<AgentSummary>,
    scope: &Scope,
) -> Result<SettingsSnapshot> {
    let mut app = Vec::with_capacity(SettingKey::app_keys().count());
    // `app_keys`, never `ALL`: a project-only key is a rung refusal on `App`, on both stores, and
    // would fail the whole read (MOD-33 D276).
    for key in SettingKey::app_keys() {
        let stored = store.setting(SettingRung::App, key).await?;
        app.push(AppEntry {
            key,
            value: stored.as_ref().and_then(|row| row.value.clone()),
            updated_at: stored.map(|row| row.updated_at),
        });
    }

    let mut projects = Vec::with_capacity(scope.project_ids.len() + 1);
    for id in &scope.project_ids {
        if let Some(entry) = project_entry(store, *id).await? {
            projects.push(entry);
        }
    }
    // MOD-136 M1 S11: the workspace's scope row, after the real projects, so a project's index is
    // the one it has in `scope.project_ids`. A workspace with no scope row adds nothing.
    if let Some(row) = store.scope_project(scope.workspace_id).await?
        && !projects.iter().any(|entry| entry.project.id == row)
        && let Some(entry) = project_entry(store, row).await?
    {
        projects.push(entry);
    }

    Ok(SettingsSnapshot {
        app,
        agents,
        projects,
    })
}

/// One project or scope row of the snapshot: its row, one `setting()` per key of [`row_keys`] and,
/// for a project, whether any repo carries a remote URL. `None` when the id names no row.
async fn project_entry<S: ReadStore + WriteStore + ?Sized>(
    store: &S,
    id: ProjectId,
) -> Result<Option<ProjectEntry>> {
    let Some(project) = store.project(id).await? else {
        return Ok(None);
    };
    let mut values = Vec::new();
    for key in row_keys(&project) {
        let stored = store.setting(SettingRung::Project(id), key).await?;
        values.push(ProjectValue {
            key,
            value: stored.and_then(|row| row.value),
        });
    }
    // A scope row has no repo, so there is no remote to read and no `integrate` row to refuse.
    let has_remote = project.owner_workspace_id.is_none()
        && store.repos(id).await?.iter().any(|repo| {
            repo.remote_url
                .as_deref()
                .is_some_and(|url| !url.trim().is_empty())
        });
    Ok(Some(ProjectEntry {
        project,
        values,
        has_remote,
    }))
}

/// Serves one prompt settings request, off the UI task.
///
/// `Err(StoreError::Unreachable)` on [`Backend::Offline`], whose [`writer`](Backend::writer) is
/// `None` — including for the read, so the section's `unavailable` path is the same sentence every
/// other request gets there.
///
/// The module doc records the residue every write arm here shares with
/// [`crate::catalogue::serve`]: a re-read that fails after an applied write answers `Failed`.
///
/// # Errors
/// Whatever the seam reports, plus [`StoreError::Unreachable`] offline and
/// [`StoreError::Backend`] for a request that is not one of this module's three.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    let writer = backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))?;

    match request {
        StoreRequest::PromptSettings(scope) => reread(backend, &writer, scope).await,
        // `set` and `clear` are separate operations because clearing lets the rung below — and in
        // the end the compiled default — answer, rather than the editor guessing at a constant
        // (PRD D7, D10). `expected` keeps the seam's own asymmetry: `Option` on the set, where
        // `None` means "I expect no row" and is accepted on `App` alone (F-2), plain on the clear.
        StoreRequest::SetSetting {
            scope,
            rung,
            key,
            value,
            expected,
        } => {
            let outcome = writer
                .set_setting(*rung, *key, value.clone(), *expected)
                .await?;
            cas(backend, &writer, scope, &outcome).await
        }
        StoreRequest::ClearSetting {
            scope,
            rung,
            key,
            expected,
        } => {
            let outcome = writer.clear_setting(*rung, *key, *expected).await?;
            cas(backend, &writer, scope, &outcome).await
        }
        // `try_serve` routes exactly this module's three variants here, so the last arm is
        // unreachable from the shell; a caller that reached it anyway is better told which request
        // it sent than killed.
        other => Err(StoreError::Backend(format!(
            "not a prompt settings request: {}",
            other.name()
        ))),
    }
}

/// The settings as they are now, with the agents read in the same request (MOD-164 D7).
async fn read(backend: &Backend, writer: &Writer, scope: &Scope) -> Result<SettingsSnapshot> {
    snapshot(writer, backend.agents().await?, scope).await
}

/// The settings as they are now, for a read or for a write that applied.
async fn reread(backend: &Backend, writer: &Writer, scope: &Scope) -> Result<StoreReply> {
    Ok(StoreReply::PromptSettings(Box::new(
        read(backend, writer, scope).await?,
    )))
}

/// A compare-and-set outcome as a reply: `Applied` answers the fresh settings, `Stale` answers the
/// same settings under [`StoreReply::PromptSettingsStale`] so the editor reloads and retries by
/// hand (D14, PRD D8).
///
/// The worker re-reads rather than handing the section the single row `Stale` carries: the section
/// renders a tree of rungs, and a row patched in locally would be a second source of truth (D3).
async fn cas<T>(
    backend: &Backend,
    writer: &Writer,
    scope: &Scope,
    outcome: &CasOutcome<T>,
) -> Result<StoreReply> {
    let fresh = Box::new(read(backend, writer, scope).await?);
    Ok(match outcome {
        CasOutcome::Applied(_) => StoreReply::PromptSettings(fresh),
        CasOutcome::Stale(_) => StoreReply::PromptSettingsStale(fresh),
    })
}

/// The three request names, in [`StoreRequest`] order.
///
/// [`StoreRequest::name`]'s arms and the section's `Failed` match both read from here, so a fourth
/// request cannot be named in one place and matched in the other.
pub const REQUEST_NAMES: [&str; 3] = ["prompt_settings", "set_setting", "clear_setting"];

/// The **read**'s name, the one of the three a `Failed` is treated differently for: a refused read
/// leaves the section with no tree at all, where a refused write leaves the editor over its text.
///
/// Named rather than reached for as `REQUEST_NAMES[0]`, so the section's `Failed` arms say which
/// request they mean instead of relying on the order of the array above.
pub const READ_NAME: &str = REQUEST_NAMES[0];

#[cfg(test)]
mod tests {
    use htui_core::prompt::{DEFAULTS, SettingKey};
    use serde_json::Value;

    use crate::worker_log::ship::{DEFAULT_RETENTION_DAYS, RETENTION_KEY};

    /// MOD-122 M3 F13: the row `Settings > Prompt` writes is the key, range and default the
    /// shipper's `retention_days` reads, so a day count the editor accepts is the one the sweep
    /// uses and the editor refuses exactly what the sweep would ignore.
    #[test]
    fn log_retention_days_is_the_shippers_key() {
        let key = SettingKey::LogRetentionDays;
        let spec = key.spec();
        assert_eq!(key.key(), RETENTION_KEY);
        assert_eq!(spec.min..=spec.max, 1..=365);
        assert_eq!(
            DEFAULTS.value_of(key),
            Value::from(DEFAULT_RETENTION_DAYS),
            "the compiled default is the shipper's fallback"
        );
    }
}
