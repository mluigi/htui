//! `htui worker`'s loop (MOD-41 plan D14): poll, command poll (MOD-42 plan D13), box heartbeat,
//! shutdown.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use htui_core::model::Executor;
use htui_store::PgStore;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::{LiveChats, RunRuntime, Unaddressed};

/// How often the worker sweeps and scans (plan D14): hand-back latency is bounded by this.
pub const WORKER_POLL: Duration = Duration::from_secs(5);

/// MOD-42 plan D13: how often pending run commands are read (a `const`, so `WorkerConfig`
/// literals stay as they are).
pub const COMMAND_POLL: Duration = Duration::from_secs(1);

/// A cancelled walk's graceful window on shutdown, as the TUI's `CANCEL_GRACE`.
pub const WALK_GRACE: Duration = Duration::from_secs(2);

/// The worker's periods (blueprint B-11: tests shorten them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerConfig {
    /// Sweep and claim scan.
    pub poll: Duration,
    /// `box.last_seen_at` and, on a `worker` box, `box.executor_seen_at`; the first beat is at
    /// start.
    pub box_beat: Duration,
    /// Walk grace on shutdown.
    pub grace: Duration,
}

impl WorkerConfig {
    /// Production: 5 s, `BOX_HEARTBEAT`, 2 s.
    pub const PRODUCTION: Self = Self {
        poll: WORKER_POLL,
        box_beat: htui_store::connect::BOX_HEARTBEAT,
        grace: WALK_GRACE,
    };
}

/// The loop until `shutdown` resolves, then the runtime's shutdown (walks cancelled, leases
/// given back). A store outage is logged by each arm and the loop carries on (plan D14).
///
/// Every ticker fires at once (blueprint B-11): the first sweep, the first command poll (MOD-42
/// plan D13, every [`COMMAND_POLL`]) and the first box beat are at start, not one period out.
/// One beat is in flight at a time, on its own task, so a slow server never delays a sweep; a
/// beat still in flight at shutdown is aborted.
pub async fn run(
    host: PgStore,
    runtime: RunRuntime<PgStore, Unaddressed>,
    config: WorkerConfig,
    shutdown: impl Future<Output = ()>,
) {
    run_with(host, runtime, config, None, shutdown).await;
}

/// Generic headless worker loop over any [`WorkerHost`](htui_core::store::WorkerHost) +
/// [`BoxHeartbeat`](htui_core::store::BoxHeartbeat), waking immediately when `wake` is notified
/// (MOD-47 M2).
pub async fn run_with<H>(
    host: H,
    mut runtime: RunRuntime<H, Unaddressed>,
    config: WorkerConfig,
    wake: Option<Arc<Notify>>,
    shutdown: impl Future<Output = ()>,
) where
    H: htui_core::store::WorkerHost + htui_core::store::BoxHeartbeat,
{
    let mut poll = tokio::time::interval(config.poll);
    poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut beat = tokio::time::interval(config.box_beat);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut commands = tokio::time::interval(COMMAND_POLL);
    commands.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut beating: Option<JoinHandle<()>> = None;
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        tokio::select! {
            biased;
            () = &mut shutdown => break,
            () = wait_wake(wake.as_deref()) => {
                runtime.sweep_with(&host, &Unaddressed);
                runtime.poll_commands_with(&host, &Unaddressed, LiveChats::default());
            }
            _ = poll.tick() => runtime.sweep_with(&host, &Unaddressed),
            // MOD-42 plan D13: the worker has no chat, so no live chat refuses a cancel.
            _ = commands.tick() => {
                runtime.poll_commands_with(&host, &Unaddressed, LiveChats::default());
            }
            _ = beat.tick(), if beating.is_none() => {
                beating = Some(tokio::spawn(beat_once(host.clone())));
            }
            () = in_flight(&mut beating), if beating.is_some() => beating = None,
        }
    }
    if let Some(beat) = beating {
        beat.abort();
    }
    runtime.shutdown(config.grace).await;
}

async fn wait_wake(wake: Option<&Notify>) {
    match wake {
        Some(notify) => notify.notified().await,
        None => std::future::pending().await,
    }
}

/// The box heartbeat in flight, to its end: pending when there is none. A beat that panicked or
/// was aborted ends it all the same (as `htui`'s store loop).
async fn in_flight(beat: &mut Option<JoinHandle<()>>) {
    match beat {
        Some(handle) => drop(handle.await),
        None => std::future::pending().await,
    }
}

/// One box heartbeat (MOD-40 plan D7), whatever the box's executor: `last_seen_at` always, and
/// `executor_seen_at` when the box's executor is `worker` (MOD-43 M3 P3), the stamp the Runs pane
/// reads to tell a queued run's live worker from a missing one. A failure is logged and nothing
/// else: the next sweep meets the same outage and the loop carries on.
async fn beat_once<H: htui_core::store::BoxHeartbeat>(host: H) {
    let id = host.box_id();
    match host.touch_box(&Executor::Worker).await {
        Ok(true) => {}
        Ok(false) => tracing::warn!(box_id = %id, "the box heartbeat found no box row to touch"),
        Err(err) => tracing::warn!(box_id = %id, %err, "the box heartbeat failed"),
    }
}

#[cfg(test)]
mod tests {
    use htui_core::fixtures::ids;
    use htui_core::store::{BoxHeartbeat as _, MemStore};
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn run_with_beats_and_wakes_over_mem_store() {
        let store = MemStore::demo();
        assert_eq!(store.box_id(), ids::BOX);
        store.set_box_setting(ids::BOX, "executor", json!("worker"));
        let runtime = RunRuntime::<MemStore, Unaddressed>::production().without_claim_scan();
        let wake = Arc::new(Notify::new());
        let shutdown = Arc::new(Notify::new());
        let config = WorkerConfig {
            poll: Duration::from_secs(3600),
            box_beat: Duration::from_secs(3600),
            grace: Duration::from_millis(50),
        };
        let task_store = store.clone();
        let task_wake = wake.clone();
        let task_shutdown = shutdown.clone();
        let handle = tokio::spawn(async move {
            run_with(
                task_store,
                runtime,
                config,
                Some(task_wake),
                task_shutdown.notified(),
            )
            .await;
        });

        tokio::time::sleep(Duration::from_millis(25)).await;
        wake.notify_one();
        tokio::time::sleep(Duration::from_millis(25)).await;
        shutdown.notify_one();
        handle.await.expect("worker loop finishes cleanly");

        let info = htui_core::store::WorkerHost::box_info(&store)
            .await
            .expect("box_info")
            .expect("demo box");
        assert_eq!(info.box_id, ids::BOX);
    }
}
