//! `htui-orch`: the step-graph orchestrator (`docs/ANA-2.md` §4.2), milestone 2 — a graph walks.
//!
//! Depends on `htui-core` and `htui-agent`, **never** on `htui-store` (ANA-2 invariant 10,
//! `docs/ANA-2.md:143-146`): the engine is generic over `S: WorkerStore` and holds no store handle
//! of its own, which is what keeps it headless (`R-ORCH-12`) and what keeps `htui-store` from
//! ever learning that an orchestrator exists.
//!
//! Milestone 2 lands [`graph`], [`status`], [`command`], [`isolate`], [`engine`] and [`gate`], plus
//! `fake` and `conformance` — those two are named in plain text, not linked, because they are
//! `#[cfg(feature = "test-support")]` and a doc link to them is a `broken_intra_doc_links` error
//! in any build without the feature. Milestone 3 adds [`verify`], ANA-2 §4.2's three outcomes
//! (`docs/ANA-2.md:508-515`), beside the real isolator. Milestone 4 adds [`select`], `R-AGT-8`'s
//! walk over a phase's candidates (plan D60), and [`fanout`], the pure half of fan-out: the
//! prefilter, the group's route, the judge's phase and inputs, and its verdict (plan D49, D52,
//! D53). Milestone 5 adds `overlap`, ANA-2 §4.7's scope resolution, and [`recover`], §4.9's lease
//! heartbeat and the sweep's pure half (plan D85, D86, D90, D91, D97). Milestone 6 adds
//! [`closeout`] and [`promote`], the pure halves of close-out and promotion, and the four verbs
//! the maintainer drives a run with — promote, accept, unblock and close-out — with one admission
//! function per verb in [`command`] (MOD-4 plan D184). MOD-7 milestone 4 adds [`infer`],
//! repo-path inference's pure half: remote-URL normalisation, a bounded checkout walk and the
//! remote-first, name-second choice (plan D111–D113). `queue.rs`, also named
//! by ANA-2 §8, remains MOD-12's and is deliberately not created, not even empty (plan D1).
//! MOD-24 adds [`kill_point`], the crash tests' hook at three seams of a walk and the command
//! poll; without `test-support` it compiles to nothing. MOD-11 adds [`tools`], the seam a session's
//! MCP tool host is opened through (plan D4). MOD-10 M3 adds [`secrets`], one walk's resolved
//! secrets as its sessions' env and its scrubber in one object (D11). MOD-138 M2 adds
//! [`walk`], the readiness walker: joins, derived skips, `if` and `asks_you` edges and loop
//! regions over the snapshot's nodes and edges (plan D2). MOD-139 M2 adds [`divide`], divided
//! fan-out's pure rules: names, base positions, the admission refusal, part widths and live
//! siblings. MOD-133 adds [`land`], landing's pure half: a finished run's landed commits and the
//! sentences a landing is refused or noted with. MOD-132 adds [`target`], preparing a target and
//! collecting its work as a git bundle; M1 lands the bundle header parser, the seed of a
//! target's clone and the collect of its run branch. MOD-166 adds [`freshness`], the memory
//! freshness sweep's runner: the pure judge's verdicts on each project's entries, written
//! compare-and-set, with git read through a [`freshness::PinProbe`]. MOD-143 adds [`subgraph`],
//! a subgraph node's pure rules: which child items it runs, the refusal it names, and the outcome
//! of its child runs. MOD-117 M3 adds [`components`], the compose seam a workspace's components
//! start and stop through, and the [`components::ComponentOps`] a run's components come up by.
//!
//! [`walk`]: mod@walk
#![warn(missing_docs)]

pub mod closeout;
pub mod command;
pub mod components;
#[cfg(feature = "test-support")]
pub mod conformance;
pub mod coordinator;
pub mod divide;
pub mod engine;
#[cfg(feature = "test-support")]
pub mod fake;
pub mod fanout;
pub mod freshness;
pub mod gate;
pub mod graph;
pub mod infer;
pub mod isolate;
pub mod kill_point;
pub mod land;
pub mod overlap;
pub mod promote;
pub mod recover;
mod schedule;
pub mod secrets;
pub mod select;
pub mod status;
pub mod subgraph;
pub mod target;
pub mod tools;
pub mod verify;
pub mod walk;

pub use command::{
    Command, CommandOutcome, EngineError, GateAnswer, HandoffText, Opening, OpeningPath, Rest,
    UnblockCase, accept_enabled, cleanup_enabled, close_out_enabled, collect_enabled, node_of,
    operator_row, phase_at, promote_enabled, retry_admitted, snapshot_of, start_enabled,
    unblock_enabled,
};
pub use engine::{
    Adopted, AgentSelector, ControlFor, DeadWalks, DriverFor, Engine, EngineParts, FirstCandidate,
    Next, NoSink, PolicyFor, Resume, RunFence, SessionKey, SessionSink, Tails, ask_policy,
    live_step_at, never_cancelled,
};
#[cfg(feature = "test-support")]
pub use engine::{claim_fake, dispatch_fake, enqueue_fake, land_fake, resume_fake, sweep_fake};
pub use fanout::{JudgeFailure, Route};
pub use gate::{
    Landing, LoopOutcome, LoopStop, Settle, SettleInput, StepFailure, Verdict, parse_verdict,
};
pub use graph::{
    GraphSource, NotRunnable, ResolveError, Resolved, override_graph, resolve, topology,
    topology_v2,
};
pub use isolate::{
    ChangedPaths, Clock, FanoutSlot, GixIsolator, IsolateError, Isolator, IsolatorConfig,
    IsolatorFuture, LandRequest, PartTip, Prepared, PreparedTree, RepoCheckout, ResetReport,
    SystemClock,
};
pub use recover::{Heartbeat, LeaseTimes};
pub use secrets::RunSecrets;
pub use select::{SkipCause, Walk, walk};
pub use status::{
    Cursor, PlanCap, RunFailure, cursor, latest_at, may_attempt, next_attempt, resumable_park,
};
pub use verify::{ShellVerifier, Verifier, VerifierFuture, VerifyReport, VerifyRequest};
pub use walk::required_inputs;

// Four of the blueprint's `engine::` names are exported from elsewhere, and the crate-root paths
// are unchanged by it: `Clock` and `SystemClock` are `isolate`'s (their only implementor this
// milestone is `fake::TestClock`, and T3 needed the trait before `engine.rs` existed), and
// `EngineError` and `Rest` are `command`'s (the enabling guards return the first and
// `CommandOutcome` carries the second). Milestone 6 reads all four from here either way.
//
// Three names the blueprint does not list are exported because they are part of the surface a
// caller has to match on: `gate::Landing` (what stage 6 decided), `engine::Resume` (whether a
// resumed run found its own topology) and `gate::LoopStop` (why the review loop stopped, which is
// `StopReason` in blueprint §5.6 and is renamed because this crate already re-exports
// `htui_agent::event::StopReason`'s vocabulary through `gate::settle`).
