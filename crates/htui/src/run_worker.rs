//! The TUI's adapter over `htui-worker`'s run runtime (MOD-4 milestone 6, plan D153; MOD-41 plan
//! D6, D7).
//!
//! The runtime itself — the request and reply shapes the views speak, the verdicts, the graph
//! source, the supervised tasks, the locks and the sweep — lives in [`htui_worker`], which links
//! no terminal crate so `htui worker` can run it headless. What stays here joins it to the store
//! worker's loop:
//!
//! - [`TuiReplies`], the reply sink over the loop's channel: a reply goes out as a
//!   [`ReplyEnvelope`] at its request's `seq` and origin, and a `RunStream` subscription is keyed
//!   on the origin;
//! - [`RunRuntime`] and [`RunServed`], the library's types over the TUI's [`Backend`] and
//!   [`ReplyAddr`];
//! - [`TuiRuns`], the loop's `serve` and `sweep` with the signatures they always had, over the
//!   library's `serve_request` and `sweep_with`, and its `poll_commands` (MOD-42 plan D13) over
//!   `poll_commands_with`;
//! - the re-exports, so every `crate::run_worker::X` path the views and tests name still resolves.
//!
//! The test module stays too: it drives the runtime through the TUI's store loop, and its
//! white-box cases reach the library's private state through `htui_worker::testing` (MOD-41 plan
//! D8).

use std::future::Future;

use htui_store::Backend;
use htui_worker::ReplySink;
pub use htui_worker::{
    ChatEnd, Enabled, FrameKind, HostGraphs, ItemActions, LiveChats, ORCH_NAMES, OrchReply,
    OrchRequest, PREEMPTED, ProgressSink, Promoted, REPOS_MOVED, RunActions, RunFrame, RunLocks,
    RunReply, RunRequest, StepActions, StepAuthor, UNBLOCK_MOVED, Via, WALK_PANICKED, actions,
};
use tokio::sync::mpsc;

use crate::agent_worker::ReplyAddr;
use crate::store_worker::{Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest};

/// The TUI's run runtime (MOD-41 plan D7): the library's, over the [`Backend`] and the store
/// loop's channel.
pub type RunRuntime = htui_worker::RunRuntime<Backend, TuiReplies>;

/// What the TUI's runtime decided about one request, at a [`ReplyAddr`] (MOD-41 plan D7).
pub type RunServed = htui_worker::RunServed<ReplyAddr>;

/// The production run runtime the store loop serves `backend` with.
///
/// Outside tests a memory backend is only ever `htui --demo`, whose seeded `queued` run (`RUN_2`
/// on `FEAT-3`) is a showcase: its runtime never claim-scans, so no sweep walks that run with the
/// production isolator and drivers (MOD-41 finding T9-V1). Every other backend gets
/// [`htui_worker::RunRuntime::production`], whose sweep claims the box's queued rows (plan D14,
/// OQ-5).
#[must_use]
pub fn production_for(backend: &Backend) -> RunRuntime {
    match backend {
        Backend::Memory(_) => RunRuntime::production().without_claim_scan(),
        _ => RunRuntime::production(),
    }
}

impl From<RunReply> for StoreReply {
    fn from(reply: RunReply) -> Self {
        match reply {
            RunReply::Orch(reply) => Self::Orch(reply),
            RunReply::Frame(frame) => Self::RunStream(frame),
            RunReply::Actions(actions) => Self::RunActions(actions),
            RunReply::Failed { request, message } => Self::Failed { request, message },
        }
    }
}

/// The TUI's reply sink: the store loop's reply channel (MOD-41 plan D7). A reply goes out as a
/// [`ReplyEnvelope`] at its address's `seq` and origin; a subscription is keyed on the origin, so
/// a later `RunStream` from the same origin replaces the earlier one.
#[derive(Debug, Clone)]
pub struct TuiReplies(pub mpsc::UnboundedSender<ReplyEnvelope>);

impl ReplySink for TuiReplies {
    type Addr = ReplyAddr;
    type Subscriber = Origin;

    fn subscriber(addr: &ReplyAddr) -> Origin {
        addr.origin.clone()
    }

    fn send(&self, to: &ReplyAddr, reply: RunReply) {
        let _ = self.0.send(ReplyEnvelope {
            seq: to.seq,
            origin: to.origin.clone(),
            reply: reply.into(),
        });
    }
}

/// The store loop's `serve` and `sweep` over the TUI's runtime (MOD-41 blueprint B-3): today's
/// signatures, over [`RunRuntime::serve_request`] and [`RunRuntime::sweep_with`].
pub trait TuiRuns {
    /// One `Orch`, `RunStream` or `RunActions` envelope, answered at its `seq` and origin; any
    /// other request is refused with `not an orchestrator request`.
    fn serve(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        envelope: &RequestEnvelope,
        live: &LiveChats,
    ) -> impl Future<Output = RunServed> + Send;

    /// One sweep tick.
    fn sweep(&mut self, backend: &Backend, replies: &mpsc::UnboundedSender<ReplyEnvelope>);

    /// MOD-42 plan D13: one command-poll tick over [`RunRuntime::poll_commands_with`].
    fn poll_commands(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        live: &LiveChats,
    );
}

impl TuiRuns for RunRuntime {
    async fn serve(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        envelope: &RequestEnvelope,
        live: &LiveChats,
    ) -> RunServed {
        let request = match &envelope.request {
            StoreRequest::Orch(request) => RunRequest::Orch(request.clone()),
            StoreRequest::RunStream { item } => RunRequest::Stream { item: *item },
            StoreRequest::RunActions(item) => RunRequest::Actions(*item),
            other => {
                return RunServed::Reply(RunReply::Failed {
                    request: other.name(),
                    message: "not an orchestrator request".to_owned(),
                });
            }
        };
        let addr = ReplyAddr {
            seq: envelope.seq,
            origin: envelope.origin.clone(),
        };
        self.serve_request(backend, &TuiReplies(replies.clone()), addr, request, live)
            .await
    }

    fn sweep(&mut self, backend: &Backend, replies: &mpsc::UnboundedSender<ReplyEnvelope>) {
        self.sweep_with(backend, &TuiReplies(replies.clone()));
    }

    fn poll_commands(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        live: &LiveChats,
    ) {
        self.poll_commands_with(backend, &TuiReplies(replies.clone()), live.clone());
    }
}

/// The walk fixture is shared with `store_worker`'s promotion case (blueprint §8.10).
#[cfg(test)]
pub(crate) mod tests;
