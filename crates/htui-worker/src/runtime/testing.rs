//! The `testing` module of `runtime`.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use chrono::{DateTime, Utc};
use htui_core::model::{BoxId, ItemId, RunId};
use htui_core::store::Result as StoreResult;
use tokio::sync::OwnedMutexGuard;

use super::{ReplySink, RunRuntime, Shared};
pub use super::{TaskCtx, WalkToken};
use crate::views::ItemActions;

/// A handle on a runtime's shared state (MOD-41 plan D8).
pub struct Probe<P: ReplySink>(Arc<Shared<P>>);

/// B-5's guard held by a case ([`Probe::hold_applying`]); dropping it frees the row and wakes
/// whoever awaits it.
#[must_use = "the guard frees the row when dropped"]
pub struct Held<'a> {
    _guard: super::Applying<'a>,
}

impl core::fmt::Debug for Held<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Held").finish_non_exhaustive()
    }
}

/// MOD-41 blueprint F-12: hand-written, so no `P: Debug` is asked of a sink.
impl<P: ReplySink> core::fmt::Debug for Probe<P> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Probe")
            .field("owner", &self.0.owner)
            .finish_non_exhaustive()
    }
}

/// A probe on `runtime`'s shared state.
#[must_use]
pub fn probe<H: htui_core::store::WorkerHost, P: ReplySink>(
    runtime: &RunRuntime<H, P>,
) -> Probe<P> {
    Probe(Arc::clone(&runtime.shared))
}

impl<P: ReplySink> Probe<P> {
    /// This process's lease owner (MOD-42: a case hands it a run's lease).
    #[must_use]
    pub fn owner(&self) -> uuid::Uuid {
        self.0.owner
    }

    /// Whether a task of this process is applying the run command `id` (MOD-42 B-5).
    #[must_use]
    pub fn is_applying(&self, id: htui_core::model::RunCommandId) -> bool {
        self.0
            .applying
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&id)
    }

    /// B-5's guard on the run command `id`, as a task applying it holds it (MOD-24 H-16);
    /// `None` while a task of this process applies it already.
    #[must_use]
    pub fn hold_applying(&self, id: htui_core::model::RunCommandId) -> Option<Held<'_>> {
        self.0.applying(id).map(|guard| Held { _guard: guard })
    }

    /// `run`'s lock when nobody holds it.
    #[must_use]
    pub fn try_lock(&self, run: RunId) -> Option<OwnedMutexGuard<()>> {
        self.0.locks.try_lock(run)
    }

    /// Whether the run-lock map holds an entry for `run` (D214's pruning).
    #[must_use]
    pub fn has_lock_entry(&self, run: RunId) -> bool {
        self.0
            .locks
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&run)
    }

    /// Whether `run` has a parent token (D187, D214).
    #[must_use]
    pub fn has_parent(&self, run: RunId) -> bool {
        self.0.walks.lock().contains_key(&run)
    }

    /// A task's child token on `run`: the run is live while it is held.
    #[must_use]
    pub fn walk_child(&self, run: RunId) -> WalkToken {
        self.0.walks.child(run)
    }

    /// How many tasks hold a child token on `run`'s parent; 0 with no parent.
    #[must_use]
    pub fn live_walks(&self, run: RunId) -> usize {
        self.0
            .walks
            .lock()
            .get(&run)
            .map_or(0, |parent| parent.live.load(Ordering::SeqCst))
    }

    /// Whether `run` is one of this process's dead walks (D158).
    #[must_use]
    pub fn is_dead_walk(&self, run: RunId) -> bool {
        self.0.dead_walks.contains(run)
    }

    /// `run` joins the claim queue at `queued_at` (M5 D84).
    pub fn queue(&self, queued_at: DateTime<Utc>, run: RunId) {
        self.0.queue(queued_at, run);
    }

    /// The claim queue, in `queued_at` order (M5 D84).
    #[must_use]
    pub fn queued(&self) -> Vec<(DateTime<Utc>, RunId)> {
        self.0
            .queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .copied()
            .collect()
    }

    /// How many tracked tasks working on `run` have not finished (MOD-125 M2: a walk and its
    /// stop task).
    #[must_use]
    pub fn tasks_on(&self, run: RunId) -> usize {
        self.0
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|task| task.tag.run.get() == Some(&run) && !task.handle.is_finished())
            .count()
    }

    /// Whether every tracked task has finished.
    #[must_use]
    pub fn all_tasks_finished(&self) -> bool {
        self.0
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .all(|task| task.handle.is_finished())
    }

    /// How many tracked tasks have not finished yet.
    #[must_use]
    pub fn unfinished_tasks(&self) -> usize {
        self.0
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|task| !task.handle.is_finished())
            .count()
    }

    /// The sink frames go out on.
    pub fn wire(&self, sink: &P) {
        self.0.publisher.wire(sink);
    }

    /// `addr`'s subscriber now follows `item`, at `addr`.
    pub fn subscribe(&self, addr: P::Addr, item: ItemId) {
        self.0.publisher.subscribe(addr, item);
    }

    /// A context for a task of this runtime that answers nobody, over `host` and `sink`.
    #[must_use]
    pub fn task_ctx<H: htui_core::store::WorkerHost>(
        &self,
        host: H,
        sink: P,
        name: &'static str,
    ) -> TaskCtx<H, P> {
        TaskCtx {
            shared: Arc::clone(&self.0),
            host,
            sink,
            addr: None,
            name,
            tag: Arc::default(),
        }
    }
}

/// Tags `ctx` with the run it works on.
pub fn set_task_run<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    run: RunId,
) {
    let _ = ctx.tag.run.set(run);
}

/// `TaskCtx::unaddressed`: a context for a task of the runtime's own.
#[must_use]
pub fn unaddressed<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    name: &'static str,
) -> TaskCtx<H, P> {
    ctx.unaddressed(name)
}

/// `spawn_supervised`: `work` on a supervised, tracked task.
pub fn spawn_supervised<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    work: impl Future<Output = ()> + Send + 'static,
) {
    super::spawn_supervised(ctx, work);
}

/// Whether a graceful preempt (MOD-42 plan D11) reached the task holding `walk`.
#[must_use]
pub fn signalled(walk: &WalkToken) -> bool {
    walk.signal.borrow().is_cancel()
}

/// `resumed`: an adopted run's walk, resumed under its lock.
pub async fn resumed<H: htui_core::store::WorkerHost, P: ReplySink>(
    ctx: TaskCtx<H, P>,
    run: RunId,
) {
    super::resumed(ctx, run).await;
}

/// `retry_claims`: the claim retry once `ctx`'s run rests.
pub async fn retry_claims<H: htui_core::store::WorkerHost, P: ReplySink>(ctx: &TaskCtx<H, P>) {
    super::retry_claims(ctx).await;
}

/// `command_limits`: the box row's `settings.command_limits` over the app setting (MOD-11
/// D15).
///
/// # Errors
/// The store's own read failure.
pub async fn command_limits<H: htui_core::store::WorkerHost>(
    host: &H,
    box_id: BoxId,
) -> StoreResult<BTreeMap<String, u32>> {
    Ok(super::parse_limits(
        box_id,
        &super::stored_limits(host, box_id).await?,
    ))
}

/// The verdicts of an item the mirror does not hold, off the server: nothing is enabled.
#[must_use]
pub fn unreachable_actions(item: ItemId, key: String) -> ItemActions {
    crate::views::unreachable_actions(item, key)
}
