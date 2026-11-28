//! The `bounds` topic of `graph`.

use super::*;

/// `project.settings` as ANA-2 §4.7 reads it; a blob that does not decode is read as defaults
/// rather than as a failure, which is [`ProjectSettings`]'s own rule (every field defaults, so
/// `'{}'` decodes).
///
/// A decode failure is warned about, because it silently defaults every non-cap key; the caps are
/// read separately and strictly (`ProjectCaps::from_settings`), so they are not among them. The
/// warning is said once per `(project, updated_at)` and at `debug` after (CLEAN-11), so a resolve
/// per run does not repeat it but an edit that is still malformed is heard.
pub(super) fn project_settings(project: &Project) -> ProjectSettings {
    match serde_json::from_value(project.settings.clone()) {
        Ok(settings) => settings,
        Err(err) => {
            let empty = match &project.settings {
                // `resolve` refuses a `null` before it gets here (`ProjectCaps::from_settings`);
                // kept so this function stays quiet on its own, without that read.
                Value::Null => true,
                Value::Object(map) => map.is_empty(),
                _ => false,
            };
            if !empty {
                static WARNED: OnceLock<Mutex<HashMap<ProjectId, i64>>> = OnceLock::new();
                let edit = project.updated_at.timestamp_micros();
                if first_decode_failure(WARNED.get_or_init(Mutex::default), project.id, edit) {
                    tracing::warn!(
                        project = %project.id,
                        %err,
                        "project.settings does not fully decode; its non-cap keys read as defaults"
                    );
                } else {
                    tracing::debug!(
                        project = %project.id,
                        %err,
                        "project.settings still does not fully decode"
                    );
                }
            }
            ProjectSettings::default()
        }
    }
}

/// True when `project`'s document at `edit` (`updated_at` in micros) is not the one last noted.
/// Only the last edit of each project is remembered, so the map holds one entry per project, as
/// `first_of` holds one batch. The map is a parameter so a test can use its own.
pub(super) fn first_decode_failure(
    seen: &Mutex<HashMap<ProjectId, i64>>,
    project: ProjectId,
    edit: i64,
) -> bool {
    seen.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(project, edit)
        != Some(edit)
}

/// One `app_setting` value as a positive `i64`.
///
/// "Positive or it did not answer" is `htui_core::prompt::settings`'s rule for the same table
/// (`crates/htui-core/src/prompt/settings.rs:621-625`): absent, `null`, a string, a bool, zero and
/// negative all mean the rung is silent, so a planted `0` falls through to the next rung rather
/// than pinning a budget of nothing.
pub(super) fn app_positive(app: &BTreeMap<String, Value>, key: &str) -> Option<i64> {
    app.get(key).and_then(Value::as_i64).filter(|n| *n > 0)
}

/// [`app_positive`] narrowed to `u32`; a value too large for the column is read as silence.
pub(super) fn app_u32(app: &BTreeMap<String, Value>, key: &str) -> Option<u32> {
    app_positive(app, key).and_then(|n| u32::try_from(n).ok())
}

/// [`app_positive`] narrowed to `i32`.
pub(super) fn app_i32(app: &BTreeMap<String, Value>, key: &str) -> Option<i32> {
    app_positive(app, key).and_then(|n| i32::try_from(n).ok())
}

/// MOD-141 M2 D4: [`RunBounds`] over `app`, each key under `app_u32`'s "positive or silent"
/// rule; `runtime_changes` a known word or `ask`.
#[must_use]
pub fn run_bounds(app: &BTreeMap<String, Value>) -> RunBounds {
    RunBounds {
        max_fan_out: app_u32(app, "max_fan_out").unwrap_or(DEFAULT_MAX_FAN_OUT),
        max_agents_per_run: app_u32(app, "max_agents_per_run")
            .unwrap_or(DEFAULT_MAX_AGENTS_PER_RUN),
        max_parallel_sessions: app_u32(app, "max_parallel_sessions")
            .unwrap_or(SnapshotSettings::DEFAULT_MAX_PARALLEL_SESSIONS),
        max_plan_revisions: app_u32(app, "max_plan_revisions")
            .unwrap_or(SnapshotSettings::DEFAULT_MAX_PLAN_REVISIONS),
        max_child_runs: app_u32(app, "max_child_runs")
            .unwrap_or(SnapshotSettings::DEFAULT_MAX_CHILD_RUNS),
        runtime_changes: app
            .get("runtime_changes")
            .and_then(Value::as_str)
            .and_then(|value| value.parse().ok())
            .unwrap_or_default(),
    }
}

/// ANA-2 §4.10's one line (`R-ORCH-6`, `R-ORCH-2`): in auto mode a phase whose gate is not hard is
/// snapshotted `never`, so its steps land `done` with `gate_outcome = skipped`; a hard gate, and
/// every gate of a manual run, is kept. Applied **only** here, at snapshot time (MOD-12 D10):
/// `run.mode` is fixed at insert, so no later edit can skip a gate a run has not reached.
#[must_use]
pub(crate) const fn effective_gate(mode: RunMode, gate: Gate, gate_hard: bool) -> Gate {
    if matches!(mode, RunMode::Auto) && !gate_hard {
        Gate::Never
    } else {
        gate
    }
}
