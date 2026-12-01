//! The enrolled worker's own probe (MOD-47 M3 T7b, D5).
//!
//! The TUI cannot reach an enrolled box, so the worker on it probes itself: the box probe and one
//! agent probe per enabled agent, at start, every [`ENROLLED_PROBE_EVERY`], and again after each
//! reconnect. [`probe_once`] builds one [`EnrolledProbeReport`]; [`spawn_probe_loop`] sends it
//! through the [`EnrolledProbeSink`] of the worker's `RemoteWorkerStore`, where the server's
//! `apply_enrolled_probe` records the box, its agents and its target in one call.
//!
//! `agent_worker/probes.rs` keeps its box-probe walk private, so this is the short loop over the
//! public `probe_box` and `probe_agent`, as `probe_agents_on` does, with nothing written to a
//! store here: a worker holds no writer, only the report.

use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use htui_agent::box_probe::hardware::{HardwareSource, SystemHardware};
use htui_agent::box_probe::{self, spec};
use htui_agent::probe::{ProbeContext, ProbeEnv, ProbeOutcome, SpawnTier2, probe_agent};
use htui_core::model::EnrolledProbeReport;
use htui_core::store::{EnrolledProbeSink, WorkerHost};
use htui_server::RemoteWorkerStore;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// How often a healthy worker probes its box again.
pub const ENROLLED_PROBE_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// How often the loop looks at the link: a probe follows a reconnect within this long, however
/// short the drop was.
pub const CONNECT_POLL: Duration = Duration::from_secs(5);

/// The wait after a first failed probe; it doubles per failure up to [`RETRY_MAX`].
pub const RETRY_FIRST: Duration = Duration::from_secs(30);

/// The longest wait between retries of a failing probe.
pub const RETRY_MAX: Duration = Duration::from_secs(600);

/// Why a probe or its report failed: only the sentence the loop logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeFailure(pub String);

impl std::fmt::Display for ProbeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProbeFailure {}

/// One probe of this box, as the report an enrolled worker sends (D5).
///
/// The effective spec is the seed merged with the stored `box_probe_spec`, as the TUI's probe
/// reads it; `env` and `hardware` are injected so a test resolves nothing on the real box. One
/// `probe_agent` per enabled agent, one at a time. A row the probe keeps (a hand-written one it
/// could not confirm) is left out of the report, so the server leaves it as it is.
///
/// # Errors
///
/// A [`ProbeFailure`] when the box is unknown to the store or the store cannot answer.
pub async fn probe_once<H: WorkerHost>(
    host: &H,
    env: &ProbeEnv,
    hardware: &dyn HardwareSource,
) -> Result<EnrolledProbeReport, ProbeFailure> {
    let info = host
        .box_info()
        .await
        .map_err(|err| ProbeFailure(format!("the box could not be read: {err}")))?
        .ok_or_else(|| ProbeFailure("this box is not registered".to_owned()))?;
    let settings = host
        .app_settings()
        .await
        .map_err(|err| ProbeFailure(format!("the settings could not be read: {err}")))?;
    let effective = spec::effective(spec::seed(), settings.get(spec::SETTING_KEY));

    let probe = box_probe::probe_box(
        info.box_id,
        env,
        hardware,
        &effective,
        htui_store::HTUI_VERSION,
        Utc::now(),
    )
    .await;

    let agents = host
        .agents()
        .await
        .map_err(|err| ProbeFailure(format!("the agents could not be read: {err}")))?;
    let tier2 = SpawnTier2::default();
    let mut rows = Vec::new();
    for summary in &agents {
        if !summary.agent.enabled {
            continue;
        }
        let ctx = ProbeContext {
            env: env.clone(),
            now: Utc::now(),
        };
        match probe_agent(
            &summary.agent,
            info.box_id,
            summary.on_box.as_ref(),
            &ctx,
            &tier2,
        )
        .await
        {
            ProbeOutcome::Row(row) => rows.push(row),
            ProbeOutcome::Kept { reason } => {
                tracing::info!(agent = %summary.agent.name, reason, "the probe left a row alone");
            }
        }
    }

    Ok(EnrolledProbeReport {
        probe,
        agents: rows,
        os_family: info.os_family,
        arch: std::env::consts::ARCH.to_owned(),
    })
}

/// The probe loop, apart from what it probes and what it reports through (so a test runs it on
/// paused time).
///
/// `link` answers whether the link is up and how many times it has been reopened. A probe runs
/// when the link is up and either it is due or the link just came up, or was reopened since the
/// last look (a drop and reconnect between two looks shows in the count, not in `up`; the first
/// look counts as that edge, so the first probe is right after connect). `probe` succeeding schedules
/// the next one `every` later; failing schedules a retry after [`RETRY_FIRST`], doubling to
/// [`RETRY_MAX`]. Nothing is reported for a failed probe, so the target stays unprepared until one
/// succeeds. Ends when `stop` is cancelled, also while a probe runs (a probe of a slow box does not
/// hold the worker's stop).
pub async fn probe_loop<P, Fut>(
    every: Duration,
    stop: CancellationToken,
    link: impl Fn() -> (bool, u64) + Send,
    mut probe: P,
) where
    P: FnMut() -> Fut + Send,
    Fut: Future<Output = Result<(), ProbeFailure>> + Send,
{
    let mut was_up = false;
    let mut seen_reconnects = 0_u64;
    let mut due = Instant::now();
    let mut backoff = RETRY_FIRST;
    loop {
        let (up, reconnects) = link();
        let edge = up && (!was_up || reconnects != seen_reconnects);
        was_up = up;
        seen_reconnects = reconnects;
        if up && (edge || Instant::now() >= due) {
            let answer = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                answer = probe() => answer,
            };
            match answer {
                Ok(()) => {
                    tracing::info!("this box's probe was reported to the server");
                    due = Instant::now() + every;
                    backoff = RETRY_FIRST;
                }
                Err(err) => {
                    tracing::warn!(%err, retry_in = ?backoff, "this box's probe was not reported");
                    due = Instant::now() + backoff;
                    backoff = (backoff * 2).min(RETRY_MAX);
                }
            }
        }
        tokio::select! {
            biased;
            () = stop.cancelled() => return,
            () = tokio::time::sleep(CONNECT_POLL) => {}
        }
    }
}

/// Probes this box now and every `every` after, and after each reconnect of `remote`, reporting
/// to the server through it. Stops with `stop`.
///
/// The link is polled: a false to true edge, or a changed
/// [`RemoteWorkerStore::reconnect_count`], is the reconnect.
#[must_use]
pub fn spawn_probe_loop(
    remote: RemoteWorkerStore,
    every: Duration,
    stop: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let link = remote.clone();
        probe_loop(
            every,
            stop,
            move || (link.is_connected(), link.reconnect_count()),
            move || {
                let remote = remote.clone();
                async move {
                    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                    // Snapshotted on every probe: a `PATH` changed since the last one counts.
                    let env = ProbeEnv::host(cwd);
                    let report = probe_once(&remote, &env, &SystemHardware::host()).await?;
                    remote
                        .report_probe(&report)
                        .await
                        .map_err(|err| ProbeFailure(err.to_string()))
                }
            },
        )
        .await;
    })
}
