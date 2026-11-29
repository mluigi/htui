//! The walk's transport-neutral conformance suite (plan D18), behind `test-support`.
//!
//! The shape is the one both existing suites already use
//! (`htui-agent`'s `conformance.rs` and `htui-core`'s `store/conformance.rs`, each with its
//! `CASES`, `run_case` and `run_all`): a `CASES` list that is the suite's API, a
//! `run_case` dispatcher whose `match` panics on a name it does not know, a `run_all` that walks
//! the list, and a unit test that runs every name through the dispatcher so the two cannot drift.
//!
//! T3 landed the list, the harness traits and the case stubs; T5 replaced every stub body with the
//! validation criterion it is named for. A case asserts the *shape* its criterion names — statuses
//! per step, document kinds and their `produced_by_step_id`, the item's derived state and its
//! `closed_at`, the run's `finished_at` — and never merely that the walk did not error.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use chrono::TimeDelta;
use futures::future::Either;
use htui_agent::driver::AgentSessionRef;
use htui_agent::driver::{PermissionMatch, PermissionPolicy, PermissionRule, SessionSpec};
use htui_agent::event::PermissionOptionKind;
use htui_core::fixtures::ids;
use htui_core::model::GraphScope;
use htui_core::model::kind::HEAVY_COMMAND_PREFIXES;
use htui_core::model::{
    AgentBox, AgentId, BatchId, Billing, CommandRun, CommandRunStatus, DocumentId, EdgeId,
    EdgeKind, EventKind, Gate, GateOutcome, Isolation, Item, ItemId, ItemPatch, ItemState,
    LinkKind, NewDocument, NewRepo, NewStepGraph, PhaseId, PhasePatch, RepoId, Resolution, Run,
    RunId, RunMode, RunStatus, RunStep, Status, StepGraphEdge, StepGraphId, StepGraphPhase, StepId,
    StepRole, StepStatus, Vcs, VerifyOutcome,
};
use htui_core::model::{
    BoxEdit, Claim, NewItem, OverlapRule, Quota, QuotaSource, RunKind, Scope, Spend, WorkspaceId,
};
use htui_core::model::{
    CommandQueue, GraphSnapshot, NewPersona, Persona, PersonaId, PersonaPatch, PersonaPermission,
    PersonaTools, SnapshotPersona,
};
use htui_core::model::{
    MemoryBody, MemoryEntry, MemoryEntryId, MemoryKind, MemoryPatch, MemorySubject,
    MemorySupersede, MemoryUpdate, NewMemoryEntry, ProjectId,
};
use htui_core::prompt::DiffBlock;
use htui_core::store::traits::close_out_needs_a_link;
use htui_core::store::{
    CasOutcome, MemStore, ReadStore as _, StepFence, StoreError, WriteStore as _,
};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::command::{
    Command, CommandOutcome, EngineError, GateAnswer, OpeningPath, Rest, UnblockCase,
};
use crate::engine::target::CollectReport;
use crate::engine::{Adopted, Next, Resume, SessionKey, Tails};
use crate::fake::{
    FakeIsolator, FakeOrchestrator, FakeTargets, FakeVerifier, HostCall, IsolatorCall, RESTART_GAP,
    ScriptedStep, SessionHold, TargetCall, TestClock, rewrite_as_v1,
};
use crate::isolate::{ChangedPaths, Clock as _, FolderSync};
use crate::promote;
use crate::status::RunFailure;
use crate::target::collect::CollectOutcome;
use htui_core::model::{
    COLLECT_KEY, COLLECT_POSITION, CollectConsent, CollectState, IntegrateMode, PREPARE_KEY,
    PREPARE_POSITION, RepoPatch, RunCollect,
};

/// What a case needs to be handed, and nothing more (plan D18).
///
/// One fresh orchestrator per case, because `claim_run` counts a box's live runs against
/// `max_concurrent_items` — 2 on the fixture box (`crates/htui-core/src/fixtures.rs:418-438`) — and
/// a suite that shared one store would start refusing claims at its third case for a reason no
/// criterion is about (blueprint H-15).
///
/// The trait names no concrete driver, isolator or store, which is the point: milestone 3's harness
/// swaps a real `Isolator` in behind the same eleven cases and adds none of its own.
pub trait CaseHarness: Sync {
    /// The thing a case drives.
    type Orch: Orchestrate;

    /// A new orchestrator, over a store nothing else has written to.
    fn fresh(&self) -> Self::Orch;
}

/// The surface a case drives.
///
/// `store()` is a `MemStore` rather than an `impl WorkerStore` because a case asserts over rows and
/// the suite's only store is the in-memory one. The *engine* is what stays generic over
/// `S: WorkerStore`; nothing here weakens that.
#[allow(async_fn_in_trait)]
pub trait Orchestrate {
    /// Send one command through the walk.
    ///
    /// # Errors
    /// Whatever the engine refuses with.
    async fn dispatch(&self, command: Command) -> Result<CommandOutcome, EngineError>;

    /// Re-resolve a run's graph and walk it on, or report that the topology moved under it.
    ///
    /// Not in the blueprint's §4.5 list either, and needed for the same reason the other two
    /// out-of-list methods are: `topology_mismatch_parks_on_resume` is ANA-2 §12 criterion 3 and
    /// criterion 3 *is* the resume path. Milestone 5's sweep drives the same entry point.
    ///
    /// # Errors
    /// Whatever the engine refuses with.
    async fn resume(&self, run: RunId) -> Result<Resume, EngineError>;

    /// The store every assertion reads.
    fn store(&self) -> &MemStore;

    /// Script one `(phase name, attempt)`.
    fn script(&self, phase: &str, attempt: i32, step: ScriptedStep);

    /// Script one session exactly (plan D68): candidate `fanout_index` of `(phase, attempt)`, or
    /// a judge's ordering `call` at `fanout_index = -1` with `phase` = `<phase>:judge`. Wins over
    /// [`script`](Orchestrate::script) for the same `(phase, attempt)`.
    fn script_candidate(
        &self,
        phase: &str,
        attempt: i32,
        fanout_index: i32,
        call: u32,
        step: ScriptedStep,
    );

    /// Name a phase's candidate agents, for the stage-1 interlock.
    ///
    /// Not in the blueprint's §4.5 list, and needed: `cli_agent_is_refused_at_a_gated_phase` is a
    /// [`CASES`] entry whose body is written against this trait and nothing else.
    fn with_candidates(&self, phase: &str, agents: Vec<(AgentId, &str)>);

    /// Elapse time between the driver's `done` and the settle, for the step-deadline case. Also not
    /// in §4.5's list, and needed for the same reason.
    fn advance_after_done(&self, by: TimeDelta);

    /// The isolator, for scripting `after_hash` values.
    fn isolator(&self) -> &FakeIsolator;

    /// The verifier, for scripting stage 5's `verify_command` outcome.
    ///
    /// Out of the blueprint's §4.5 list for the same reason [`isolator`](Orchestrate::isolator)
    /// and [`clock`](Orchestrate::clock) are (blueprint F-P): a case that pins what a `pass`, a
    /// `fail` or an `unavailable` does to the settle has to be able to say which one happened,
    /// and nothing else on this trait can.
    fn verifier(&self) -> &FakeVerifier;

    /// The clock, for reading the instants the walk stamped.
    fn clock(&self) -> &TestClock;

    /// `Engine::claim` (plan D84): re-attempt a run a refusal left `queued`.
    ///
    /// Out of the blueprint's §4.5 list, and needed (blueprint F-J): criterion 15's first half
    /// ends with the refused run claimed once its holder is gone, and nothing else re-attempts a
    /// `queued` run.
    ///
    /// # Errors
    /// Whatever the engine refuses with.
    async fn claim(&self, run: RunId) -> Result<CommandOutcome, EngineError>;

    /// `Engine::enqueue_in_batch` (MOD-12 M2): the only way a case makes a batch run, which
    /// `Command::StartRun` never does. Claim it with [`claim`](Orchestrate::claim).
    ///
    /// # Errors
    /// Whatever the engine refuses with.
    async fn enqueue_in_batch(
        &self,
        item: ItemId,
        batch: BatchId,
        workspace: Option<WorkspaceId>,
    ) -> Result<RunId, EngineError>;

    /// A second orchestrator over the same store, as a process started after this one died
    /// (plan D118): a new `owner`, fresh isolator and verifier, a clock past every lease.
    #[must_use]
    fn restarted(&self) -> Self
    where
        Self: Sized;

    /// MOD-44 R1 C-H1: a second server (`server_id`) with its own store and clock sharing this
    /// box id and underlying run host.
    #[must_use]
    fn other_server(&self) -> Self
    where
        Self: Sized;

    /// The lease owner this orchestrator writes (blueprint F-J), so a case can tell whose lease
    /// a run carries.
    fn owner(&self) -> Uuid;

    /// MOD-41 plan D12: who walks a command's tail from now on. [`Tails::HandBack`] is the TUI on
    /// a `worker` box: the window is written, the lease released, and the box's worker adopts.
    fn set_tails(&self, tails: Tails);

    /// `Engine::sweep` (plan D98): adopt every expired lease on the box, adjudicate, walk nothing.
    ///
    /// # Errors
    /// Whatever the adoption itself refuses with.
    async fn sweep(&self) -> Result<Vec<Adopted>, EngineError>;

    /// Make one session's `after_done` never return, after writing its document when
    /// `write_output` (plan D100, blueprint A-2, F-O): the crash every recovery case starts from.
    /// `slot` is `script_candidate`'s `(fanout_index, call)`, or `None` for any session of
    /// `(phase, attempt)`. Drive the walk with [`until_stalled`] and the returned signal.
    #[must_use]
    fn stall_after_done(
        &self,
        phase: &str,
        attempt: i32,
        slot: Option<(i32, u32)>,
        write_output: bool,
    ) -> Arc<Notify>;

    /// MOD-40 T2: [`stall_after_done`](Self::stall_after_done) with no document, as a
    /// **suspend** rather than a death — the session signals the first [`Notify`], then awaits
    /// the second and returns `Ok(None)`, and the walk settles on. A laptop lid, not a kill.
    #[must_use]
    fn suspend_after_done(
        &self,
        phase: &str,
        attempt: i32,
        slot: Option<(i32, u32)>,
    ) -> (Arc<Notify>, Arc<Notify>);

    /// Make stage 3 refuse `phase`'s own prompt (MOD-4 plan D162): its pinned template names a
    /// placeholder no role has, which is ANA-5 criterion 3's literal case.
    fn refuse_prompt(&self, phase: &str);

    /// Blueprint D203: write `step`'s output document of `kind`, as a promoted step's chat would.
    ///
    /// # Errors
    /// The store's own refusals.
    async fn author(
        &self,
        item: ItemId,
        step: &RunStep,
        kind: &str,
        body: &str,
    ) -> Result<(), StoreError>;

    /// MOD-11 D16, D17: the spec the session at `key` was started with — its exposure and its
    /// policy — or `None` before it started. Out of the blueprint's §4.5 list for the reason
    /// [`verifier`](Orchestrate::verifier) is: the exposure and the denials are not rows, and
    /// nothing else on this trait can say what the agent was handed.
    fn spec_for(&self, key: &SessionKey<'_>) -> Option<SessionSpec>;

    /// MOD-42 plan D9: `agent`'s own permission policy in every engine this orchestrator builds,
    /// so a case can tell the agent's rules from the ones the walk splices in (MOD-11 D17).
    fn set_policy(&self, agent: AgentId, policy: PermissionPolicy);

    /// MOD-11 R1 C: this orchestrator with a tool host lent to every engine it builds. Only a
    /// hosted engine offers `command_run`, so every case about the command queue's exposure starts
    /// here.
    #[must_use]
    fn hosted(self) -> Self;

    /// MOD-138 M3 T3 (F14): hold every session of the listed `(phase, attempt)`s before its first
    /// event until the hold is released or the session cancelled. A serial walk never has two
    /// held sessions live, so a case awaiting them runs under `tokio::time::timeout`.
    #[must_use]
    fn hold_sessions(&self, keys: &[(&str, i32)]) -> SessionHold;

    /// MOD-138 M3 T3: the most sessions live at once in this orchestrator's engines.
    fn live_sessions_high_water(&self) -> usize;

    /// MOD-138 M3 T3 (F14): every session yields once before its first event, so admitted node
    /// futures interleave.
    fn interleave_sessions(&self);

    /// MOD-139 M3 D11: [`Engine::enqueue`](crate::engine::Engine::enqueue) of `item` — `Manual`,
    /// the item's default scope, no workspace — so `start_enabled`, `missing_tags` and the
    /// production resolve run as for `StartRun`; claim the run with
    /// [`claim`](Orchestrate::claim).
    ///
    /// # Errors
    /// [`Engine::enqueue`](crate::engine::Engine::enqueue)'s.
    async fn enqueue(&self, item: ItemId) -> Result<RunId, EngineError>;

    /// MOD-42 plan D10: every walk of this orchestrator is asked to stop, `grace` given to each
    /// live session. Out of the blueprint's §4.5 list, and needed (MOD-139 M2 R1, F-7): a case
    /// that pins what a cancel does to a parts round has to send one while a part is live.
    fn cancel_walks(&self, grace: std::time::Duration);

    /// MOD-125 M2 D3: `Engine::settle_stop`, the executor's settlement after its walk of `run`
    /// was preempted (a case drops or cancels the walk first).
    ///
    /// # Errors
    /// As `Engine::settle_stop`.
    async fn settle_stop(&self, run: RunId) -> Result<bool, EngineError>;

    /// MOD-125 M3 D3: `Engine::resume_stopped`, the executor's resume of a `stopped` run of its
    /// box (a case stops it with M2's preempt and `settle_stop` first).
    ///
    /// # Errors
    /// As `Engine::resume_stopped`.
    async fn resume_stopped(&self, run: RunId) -> Result<Option<Rest>, EngineError>;

    /// MOD-125 M3 D9: the next session of `(phase, attempt)` (or of one session's `slot`) fails
    /// its first `start` on the wire with `reason`, and plays its script on the next.
    fn refuse_resume(&self, phase: &str, attempt: i32, slot: Option<(i32, u32)>, reason: &str);

    /// MOD-125 M3 F1 (review L4): the next session of `(phase, attempt)` (or of one session's
    /// `slot`) reports `id` in its banner, where the fake derives `fake-<step>`.
    fn rename_banner(&self, phase: &str, attempt: i32, slot: Option<(i32, u32)>, id: &str);

    /// MOD-132 M2 P3: the scripted targets a driven run is prepared on and collected from.
    fn targets(&self) -> &FakeTargets;

    /// MOD-132 M2 P2: the child box and the `docker` target a driven run runs on, seeded once.
    async fn driven(&self) -> (htui_core::model::BoxId, htui_core::model::TargetId);

    /// MOD-132 M2 P2: enqueues `item` on the [`driven`](Orchestrate::driven) target; claim it
    /// with [`claim`](Orchestrate::claim).
    ///
    /// # Errors
    /// [`Engine::enqueue`](crate::engine::Engine::enqueue)'s.
    async fn enqueue_driven(&self, item: ItemId) -> Result<RunId, EngineError>;

    /// MOD-132 M2 P10: `Engine::request_collect` as the harness's user.
    ///
    /// # Errors
    /// As `Engine::request_collect`.
    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
    ) -> Result<usize, EngineError>;

    /// MOD-132 M2 P9: `Engine::collect_run`.
    ///
    /// # Errors
    /// As `Engine::collect_run`.
    async fn collect_run(&self, run: RunId) -> Result<CollectReport, EngineError>;

    /// MOD-44 P11: `Engine::sweep_run_hosts`.
    ///
    /// # Errors
    /// As `Engine::sweep_run_hosts`.
    async fn sweep_run_hosts(&self) -> Result<Vec<RunId>, EngineError>;

    /// MOD-44 M2 P28: this orchestrator with targets that answer `place` for every driven run
    /// with `place`, so the run's trees, verify and sessions are there.
    #[must_use]
    fn placed(self, place: crate::target::ops::RunPlace) -> Self;

    /// MOD-44 M2 P29a: this orchestrator with `host` lent to every engine it builds, so a case
    /// reads what the host was asked (its relayed specs, its placed shells).
    #[must_use]
    fn hosted_by(self, host: Arc<crate::fake::FakeToolHost>) -> Self;

    /// MOD-44 M3 P48: how many times the walk read a box's profile through its graph source, so
    /// a case can say a local run made no such read.
    fn box_profile_reads(&self) -> usize;
}

impl Orchestrate for FakeOrchestrator {
    async fn dispatch(&self, command: Command) -> Result<CommandOutcome, EngineError> {
        Self::dispatch(self, command).await
    }

    async fn resume(&self, run: RunId) -> Result<Resume, EngineError> {
        Self::resume(self, run).await
    }

    fn store(&self) -> &MemStore {
        &self.store
    }

    fn script(&self, phase: &str, attempt: i32, step: ScriptedStep) {
        Self::script(self, phase, attempt, step);
    }

    fn script_candidate(
        &self,
        phase: &str,
        attempt: i32,
        fanout_index: i32,
        call: u32,
        step: ScriptedStep,
    ) {
        Self::script_candidate(self, phase, attempt, fanout_index, call, step);
    }

    fn with_candidates(&self, phase: &str, agents: Vec<(AgentId, &str)>) {
        Self::with_candidates(self, phase, agents);
    }

    fn advance_after_done(&self, by: TimeDelta) {
        Self::advance_after_done(self, by);
    }

    fn isolator(&self) -> &FakeIsolator {
        &self.isolator
    }

    fn verifier(&self) -> &FakeVerifier {
        &self.verifier
    }

    fn clock(&self) -> &TestClock {
        &self.clock
    }

    async fn claim(&self, run: RunId) -> Result<CommandOutcome, EngineError> {
        Self::claim(self, run).await
    }

    async fn enqueue_in_batch(
        &self,
        item: ItemId,
        batch: BatchId,
        workspace: Option<WorkspaceId>,
    ) -> Result<RunId, EngineError> {
        Self::enqueue_in_batch(self, item, batch, workspace).await
    }

    fn restarted(&self) -> Self {
        Self::restarted(self)
    }

    fn other_server(&self) -> Self {
        Self::other_server(self)
    }

    fn owner(&self) -> Uuid {
        Self::owner(self)
    }

    fn set_tails(&self, tails: Tails) {
        Self::set_tails(self, tails);
    }

    async fn sweep(&self) -> Result<Vec<Adopted>, EngineError> {
        Self::sweep(self).await
    }

    fn stall_after_done(
        &self,
        phase: &str,
        attempt: i32,
        slot: Option<(i32, u32)>,
        write_output: bool,
    ) -> Arc<Notify> {
        Self::stall_after_done(self, phase, attempt, slot, write_output)
    }

    fn suspend_after_done(
        &self,
        phase: &str,
        attempt: i32,
        slot: Option<(i32, u32)>,
    ) -> (Arc<Notify>, Arc<Notify>) {
        Self::suspend_after_done(self, phase, attempt, slot)
    }

    fn refuse_prompt(&self, phase: &str) {
        Self::refuse_prompt(self, phase);
    }

    async fn author(
        &self,
        item: ItemId,
        step: &RunStep,
        kind: &str,
        body: &str,
    ) -> Result<(), StoreError> {
        Self::author(self, item, step, kind, body).await.map(drop)
    }

    fn spec_for(&self, key: &SessionKey<'_>) -> Option<SessionSpec> {
        Self::spec_for(self, key)
    }

    fn set_policy(&self, agent: AgentId, policy: PermissionPolicy) {
        Self::set_policy(self, agent, policy);
    }

    fn hosted(self) -> Self {
        self.with_tool_host(Arc::new(crate::fake::FakeToolHost::default()))
    }

    fn hold_sessions(&self, keys: &[(&str, i32)]) -> SessionHold {
        Self::hold_sessions(self, keys)
    }

    fn live_sessions_high_water(&self) -> usize {
        Self::live_sessions_high_water(self)
    }

    fn interleave_sessions(&self) {
        Self::interleave_sessions(self);
    }

    async fn enqueue(&self, item: ItemId) -> Result<RunId, EngineError> {
        Box::pin(crate::engine::enqueue_fake(self, item)).await
    }

    fn cancel_walks(&self, grace: std::time::Duration) {
        Self::cancel_walks(self, grace);
    }

    async fn settle_stop(&self, run: RunId) -> Result<bool, EngineError> {
        Box::pin(crate::engine::settle_stop_fake(self, run)).await
    }

    async fn resume_stopped(&self, run: RunId) -> Result<Option<Rest>, EngineError> {
        Box::pin(crate::engine::resume_stopped_fake(self, run)).await
    }

    fn refuse_resume(&self, phase: &str, attempt: i32, slot: Option<(i32, u32)>, reason: &str) {
        Self::refuse_resume(self, phase, attempt, slot, reason);
    }

    fn rename_banner(&self, phase: &str, attempt: i32, slot: Option<(i32, u32)>, id: &str) {
        Self::rename_banner(self, phase, attempt, slot, id);
    }

    fn targets(&self) -> &FakeTargets {
        &self.targets
    }

    async fn driven(&self) -> (htui_core::model::BoxId, htui_core::model::TargetId) {
        Self::driven(self).await
    }

    async fn enqueue_driven(&self, item: ItemId) -> Result<RunId, EngineError> {
        Box::pin(Self::enqueue_driven(self, item)).await
    }

    async fn request_collect(
        &self,
        run: RunId,
        consents: &[(RepoId, CollectConsent)],
    ) -> Result<usize, EngineError> {
        Box::pin(crate::engine::request_collect_fake(self, run, consents)).await
    }

    async fn collect_run(&self, run: RunId) -> Result<CollectReport, EngineError> {
        Box::pin(crate::engine::collect_run_fake(self, run)).await
    }

    async fn sweep_run_hosts(&self) -> Result<Vec<RunId>, EngineError> {
        Box::pin(crate::engine::target::sweep_run_hosts_fake(self)).await
    }

    fn placed(mut self, place: crate::target::ops::RunPlace) -> Self {
        self.targets = Arc::new(FakeTargets::for_server(self.store.server_id()).with_place(place));
        self
    }

    fn hosted_by(self, host: Arc<crate::fake::FakeToolHost>) -> Self {
        self.with_tool_host(host)
    }

    fn box_profile_reads(&self) -> usize {
        Self::box_profile_reads(self)
    }
}

/// Blueprint A-2: poll `fut` until `stalled` fires, then **drop it** where it stands — a process
/// killed mid-walk, leaving every row exactly as the walk last wrote it (plan D100).
///
/// Both futures are boxed so `select` sees `Unpin` and the dropped walk really goes (blueprint
/// H-11). `pub` so the real-git suite (`tests/gix_isolator.rs`) crashes its walks the same way.
///
/// # Panics
/// When `fut` finishes before the stall fires: the case scripted a stall the walk never reached.
pub async fn until_stalled<F: Future>(fut: F, stalled: &Notify) {
    match futures::future::select(Box::pin(fut), Box::pin(stalled.notified())).await {
        Either::Left(_) => panic!("the walk finished instead of stalling"),
        Either::Right(((), walk)) => drop(walk),
    }
}

/// Case names in run order. A name never changes: every binding reports per case.
///
/// One hundred, and the count is pinned in two places on purpose — here by
/// `cases_are_unique_and_counted` and out of crate by `tests/fake_conformance.rs` —
/// because a binding that silently ran one fewer of them would still be green.
///
/// Recounted, not appended: 18 + 5 + 13 + 6 + 10 + 18 + 2 + 1 + 1 + 1 + 11 + 1 + 5 + 1 + 1 + 6.
///
/// **Eighteen before milestone 4.** Six are `docs/ANA-2.md` §12's validation criteria (1, 2, 3,
/// 5, 6 and 7); four are contract lines §12 does not number but §4.2 states outright; one is the
/// `finish_run` seam T1 shipped for this walk to use; three are the cells of §4.2's gate table
/// nothing else reaches — plan D4's automatic loop entry and both halves of `on_failure` — which
/// D4 predicted would go unexecuted in a manual-mode milestone and did; one is plan D5's
/// intermediate position, which had a topology digest pinning it and no walk executing it; and
/// three are milestone 3's — the settle's two readings of a `verify_command` that ran (`fail`) and
/// one that could not (`unavailable`), and `CancelRun`, which is criterion 13's command half
/// (plan D45).
///
/// **Five for milestone 4's stage 1**: `R-AGT-8`'s walk selecting an `allowed_warning` row and
/// falling through a skipped one (plan D60, D61), both halves of the empty-candidate refusal (plan
/// D62), and the loop's forwarded `verify_failure` and `previous_diff` (plan D67).
///
/// **Thirteen for milestone 4's fan-out**: criterion 8 once, 9 twice and 10 twice (plan D49-D53,
/// D65); the gated and judgeless routes to a human (D49, D50); a failed candidate (D48); a group
/// with no survivor (D49(1)); the review loop over a group (D66); the two caps refused at
/// `StartRun` (D63); and a `shared_serialized` sibling's deadline, which counts from its own
/// `prepare` (D48).
///
/// **Six for milestone 5's lease and overlap**: criterion 15's three halves (plan D83, D84);
/// criterion 16, where overlap and the slot reach the walk; and the lease's two cross-process
/// answers — a park releases it for another process's answer, and a live one refuses that answer
/// before anything is written (plan D87, D108).
///
/// **Ten for milestone 5's recovery sweep**, every one a crash the stall harness makes (blueprint
/// A-2) and a second process's sweep: criterion 18's two halves, a finished step through its gate
/// and an unfinished one reset and retried (plan D90-D92); the out-of-budget park a human may
/// still retry (D92, blueprint A-8); criterion 12's dirty tree, never reset (D93); two lost
/// merges re-reconciled once, the second after a review rejection (D97, C129); an interrupted
/// candidate and an interrupted judge (D95); a half-written park (D96); and the runs no sweep
/// adopts — a parked one, a live lease, and this process's own (D88).
///
/// **Eighteen for milestone 6** (MOD-4 plan D159-D167, D179, D211): ANA-5 criterion 3's refused
/// prompt at `walk_step` and at `drive_group`; criterion 3's running run that parks on a topology
/// mismatch; a cancel that meets a live lease; four promotions (criterion 17's first half, a
/// failed step of a parked run, a finished run refused, a dropped running step parked); five
/// accepts (criterion 17's second half, the promotion and the document it needs, a failed
/// verify, a verify on a deadline measured from the accept, an `unavailable` verify noted);
/// `Unblock`'s three cases (rung 4's reopen, R-4's escalated run, R-7's refused reconcile); and
/// criterion 20's close-out and its refusal while a run is live.
///
/// **Two for MOD-7 milestone 3** (plan D86, D87): criterion 14's capability half, a refusal at
/// `StartRun` that writes no run and that `Unblock` reopens, and ANA-2 §4.10's claim-time half, a
/// run failed by name when its tag was withdrawn after enqueue.
///
/// **One for MOD-40 milestone 1** (plan D1, D2): a suspended walk, woken after another process
/// adopted its run, writes nothing to the step.
///
/// **One for CLEAN-4** (plan D4): criterion 7's review half, which a reader that saw only the
/// latest version per kind had left unreachable: two identical reviews stop the loop on
/// `no_progress_review` with no repo in scope.
///
/// **One for MOD-41 T1** (plan D1, D2): a walk woken after its session's `Done`, whose run
/// another process adopted, records no commits.
///
/// **Eleven for MOD-41 T9** (plan D12, OQ-1, OQ-6): each walking command handed back on a
/// `worker` box — approve, reject (loopable and terminal), select, retry of a failed step, resume,
/// accept, retry of an awaiting step, group retry, retry past the budget — adopted and walked by
/// the box's worker to the in-process rest; the changed-graph park the crash path's topology gate
/// makes; and the hand-back's window, which writes no step past itself.
///
/// **Five for MOD-26 milestone 1** (plan D9, D12, D13, OQ-2): the persona frame of a bound
/// phase, a persona edit that does not reach a started run, the judge without a persona, a
/// persona without `command_run` dropping the `command_queue` section, and the agent row a
/// persona-bound run leaves untouched.
///
/// **One for MOD-37 milestone 4** (R-49, closed by admission): a promoted `shared_serialized`
/// step's parked run refuses another run's claim on its repo with rule I.
///
/// **One for MOD-73** (plan D1, D2): a version of the parked step's output kind written by hand
/// at the gate, then approved, is what the next phase's prompt carries.
///
/// **Six for MOD-11 T8** (plan D16, D17, OQ-6): `fan_out_only` without a fan-out or a
/// `heavy_build` item exposes nothing, a fan-out of two and a `heavy_build` item do; an exposed
/// step's policy opens with the R-MCP-4 denials with and without a persona; a judge never gets
/// `command_run`.
///
/// **Three for MOD-12 M1** (plan D10; ANA-2 criteria 23, 24): an auto run snapshots every phase
/// whose gate is not hard `never` and walks it to `done` with no human, an auto run still parks at
/// a hard gate, and a manual snapshot keeps every gate.
///
/// **Four for MOD-12 M2** (plan D5, D6; PRD metric "batch spend overshoot"): a batch at its cap
/// starts no attempt, a batch run's session is cut at the batch's remainder, a manual run reads no
/// batch figure, and the run cap spans steps.
///
/// **Six for MOD-138 M1** (plan D5, blueprint A6): a v2 run is pinned, so a live edit parks it on
/// none of the three resume paths (mid-walk, adopted `running`, handed back); a v2 snapshot that
/// no longer hashes to its own `topology` parks with both digests; a v1 run whose live graph
/// gained a non-default edge walks on; and a v1 run on a refused live graph whose phases changed
/// parks with the topology note.
///
/// **Three for MOD-144** (ANA-35 §7.1): a queued cancel writes no item, a stopped run holds its
/// item, and a rework run on a finished item is admitted.
///
/// **Nine for MOD-138 M2 T4** (plan D7, D10, Q-D; blueprint A3, A6, F8): loops follow edges, not
/// names. A `changes_requested` edge loops a node not called `review`, and a `review` with no
/// such edge passes its verdict unread; a `fails` edge loops on the node's own failure retiring
/// its region, on a human's reject, and in `settle_failed`'s replay of a loop a crash cut short,
/// and escalates once spent; a loop on a diamond retires only the nodes on a path from its
/// target to its source; no progress stops an edge loop before its `loop_limit`; and a graph
/// with authored edges resolves (D6(c) lifted).
///
/// **Thirteen for MOD-138 M2 T5** (plan D6, D7, D8, Q-A, Q-B; blueprint A2, A3, A5, A9; the
/// thirteenth, past blueprint §6's twelve, came with T5's first repair): `if` edges
/// and `asks_you` edges. Each predicate of the closed set decides as specified and the decision
/// is stored once on the source's `branch`; a declined branch is skipped and the join after it
/// runs; an isolator error parks the branch undecided and `Unblock` resumes it; a node with an
/// `asks_you` edge always stops (auto mode included), approve takes its edges and reject or
/// accept artifact declines them with the work landed; a back `asks_you` approved loops, a crash
/// between the approve and its loop is replayed, and a spent one escalates without blocking the
/// item and walks on when approved; a decision is read from its row after a restart; a reject on
/// a node that also reads its verdict loops over `changes_requested`; and a reject of a failed
/// settle's park on an `asks_you` node is that gate's own and ends the run (D8).
///
/// **Seventeen for MOD-138 M3 T3** (plan D1-D5; blueprint A2-A6, A11; the T1 verify's owed
/// selection): concurrent nodes. A chain's isolator calls are unchanged; incomparable branches
/// are live at once up to `max_parallel_sessions`, a heavier node alone; a join waits for both
/// landings; worktree branches both land, in-place ones never overlap anything, and an owed
/// selection lands before an in-place node; a park drains its siblings, a sibling's park on the
/// parked run parks its step only, and one answer of two parks re-parks; a node ending the run
/// cuts its live sibling, an end after a park cancels the parked step, and the cleanup waits for
/// the drain; a loop on one branch retires only
/// its region; and an owed loop runs before its comparable successor.
///
/// **Fourteen for MOD-138 M3 T4** (plan D6; blueprint A7-A10, the hand-back twin of T3's
/// repair 2, T4 repair 1's two and T4 repair 2's one): recovery among concurrent landings. Every done winner that may not have landed is
/// re-landed, in topological order, by the sweep, by a crash-cut unpark's resume and, before its
/// own step, by an answer (A10): two unlanded branches, two answered parks, the node a reordered
/// chain walked last, a done branch beside a still running one, an already landed branch
/// (reconciled again), only the later of two in-place landings, and a loop's re-run target beside
/// its side successor's older row. Every running row is adjudicated, and running branches
/// recovered into parks park each without `StaleWrite`. A rejection handed back beside another
/// parked step ends the run and cancels that step, as the in-process answer does. And T4
/// repair 1's two: a looping rejection, answered or resumed, lands a crashed answer's winner
/// first. And T4 repair 2's one: a looping rejection handed back walks its loop as the in-process
/// answer does.
///
/// **Six for MOD-138 M3 R1** (the review's findings, maintainer 2026-11-08). Five for finding 1's
/// input order ("order by inputs"): a node listing a kind an incomparable node produces waits for
/// that producer to finish, whichever position is lower; a two-way pair runs the lower position
/// first, a cycle of waits its lowest once nothing else can run, and a skipped producer leaves the
/// kind optional. And finding 6's one: a rejection handed back beside an A7 recovery's
/// interrupted park ends the run as the in-process answer does.
///
/// **Six for MOD-163 M2** (plan D11, D12, D18): the project memory frozen at `StartRun` reaches
/// every phase step of its project and no other project's; retired and superseded entries never
/// reach a prompt; an amend and a retire after `StartRun` do not reach the run (the next step
/// and a retry render the run-start bytes); fan-out siblings carry byte-identical memory and the
/// judge none; a pre-MOD-163 snapshot resumes with no memory section; and a project without
/// memory writes no `memory` row.
///
/// **Thirteen for MOD-139 M2 T3** (plan D1-D5, D7, D8, D10, D13, D15-D17): divided nodes. A
/// divided node admits its default parts as plan revision 0 from the primary's `base_refs`; each
/// part runs in its own tree from those refs with its own prompt section, agent and session, and
/// never lands; part documents stay out of input resolution; the integrate node is offered only
/// once every part is done, and then runs; the parts share the session cap, run one at a time
/// under a cap of one or under `shared_serialized` (which resets to the refs), and a lone `local`
/// part prepares with no slot; `command_run` reaches a part beside a live sibling and a parallel
/// branch beside a live one; the operator verbs refuse a part row; stage rows are invisible to
/// the walk; and `start_run_refuses_a_planner_agent_and_what_admission_would` pins, at resolve and
/// before any run exists, D17's planner agent first and then what admission would refuse (MOD-139
/// M3 T4 folded M2's five admission-refusal cases into it).
///
/// **Nine for MOD-139 M2 T4** (plan D6, D11, D14): a part that fails is retried alone from the
/// plan's `base_refs`; a part out of attempts fails the run `part_exhausted`, or takes the divided
/// node's `fails` edge, which retires the planner's parts, abandons its plan and admits the next
/// revision; and recovery per role: a crash before admission admits on the same planner row, one
/// after it re-plans nothing and lands no part, a crashed part with its output is `done`, one
/// without is reset and retried alone, one in a dirty `local` tree parks, and a `local` divided
/// node lands no part.
///
/// **Six for MOD-139 M2 R1** (F-7, F-8, blueprint §T4.3): one part at a time, a cancel or a lost
/// lease while the first part is live leaves the second `pending`, never prepared and with no
/// session, and a refusal of the first ends the run with the second `cancelled`; a `failed`
/// planner on recovery (an admission refusal a crash cut short) is neither retried nor looped,
/// whatever its budget: the run ends on `retry_budget_spent`; and a `fails` loop's retirement of
/// a planner slot cut short (by a store error at a part, or before the planner row) replays on
/// the resumed walk.
///
/// **Fourteen for MOD-139 M3 T3** (plan D1-D9, Confirm 2(a), 3; ruling R-1; T3 repair 2): integrate runs. A
/// two-part run lands one integrate merge, its third reconcile; a conflicted pre-merge reaches the
/// agent as its prompt section and the item note, and the run lands; a part the post-check finds
/// unmerged fails `integrate_incomplete` and retries, or takes the divided node's `fails` edge and
/// re-plans to revision 1; a `verify_command` failure retries integrate; recovery re-prepares a
/// crash mid-pre-merge, fails an unmerged session rather than landing it, lands a `done`
/// integrate through the frontier once, prepares a `shared_serialized` integrate from the base
/// refs after a cut round, and parks a dirty in-place one; approve, skip and promote are refused
/// on an `integrate_incomplete` park, and approve and skip on any integrate park whose re-run
/// post-check still finds a part unmerged; a refused pre-merge fails the run; and no integrate row
/// is promoted.
///
/// **Two for MOD-139 M3 R1** (rulings R-5, R-6): an `integrate_incomplete` park with no retry
/// left refuses retry (`RetryExhausted`, the budget is not exempted) and approve, skip and promote
/// (naming retry or reject), and a reject takes the `fails` edge to revision 1 or ends the run
/// `rejected`; and an isolator error in integrate's recovery post-check fails the step and the run
/// as the walk's `fail_hard` does, so no later sweep adopts it again.
pub const CASES: &[&str] = &[
    // ANA-2 §12 criterion 1 (`docs/ANA-2.md:2085`): a FEAT graph walks its four phases.
    "feat_walks_end_to_end",
    // Criterion 2 (`:2088`): invariant 2 — a live run reads its snapshot, never the graph.
    "live_run_ignores_a_gate_edit",
    // Criterion 3 (`:2090`): a graph edited under a parked run is a topology mismatch on resume.
    "topology_mismatch_parks_on_resume",
    // Criterion 5 (`:2096`): approving a step that produced no output document is refused.
    "approve_needs_the_output_document",
    // Criterion 6 (`:2098`): the review loop runs its budget out and escalates to a human.
    "review_rejection_loops_then_escalates",
    // Criterion 7 (`:2103`): two identical `after_hash` values mean the loop stopped making
    // progress, and it is stopped before its retry budget says so.
    "identical_after_hash_stops_the_loop",
    // CLEAN-4 plan D4: criterion 7's other half, two identical review bodies with no repo in
    // scope, stop the loop on `no_progress_review` before its budget does.
    "identical_reviews_stop_the_loop",
    // `docs/ANA-2.md:414`: a missing required input fails the run before a token is spent.
    "missing_input_fails_before_a_token",
    // `:430`: a step that produced no document of its `output_kind` settles `failed`.
    "missing_output_settles_failed",
    // `:482`: a gated phase whose only candidate cannot answer a permission request is refused
    // with `missing_capability: inline_approval`.
    "cli_agent_is_refused_at_a_gated_phase",
    // `:439` and plan D8: a step that outlives its deadline settles `failed`.
    "step_deadline_settles_failed",
    // Plan D7: the last write of a finished walk is `finish_run`, and the item reads it (MOD-144).
    "finish_run_is_the_last_write",
    // Plan D4's *other* entry point (`:450`, the `never` × `rejected` cell): the walk itself
    // rejects a review and runs the loop, with no human in it.
    "a_never_gate_rejection_loops_the_review",
    // The same entry point out of budget: `:746`'s escalation, reached without a human.
    "a_never_gate_rejection_escalates_when_the_budget_is_out",
    // `:449`, both halves: `on_failure` passes a settle `ok` and parks a settle `failed`.
    "on_failure_passes_ok_and_parks_failed",
    // Plan D5's intermediate position (`:721-722`): a phase between `implement` and `review` is
    // retired with the chain and re-run at its own `attempt + 1`.
    "an_intermediate_position_is_retired_by_the_loop",
    // `:437-443` and plan D30: a `verify_command` that exits non-zero settles the step `failed`,
    // and the `command_run` row it is recorded in is `done` — the command ran.
    "verify_fail_settles_failed",
    // `:443`: `unavailable` never fails a step, and its `command_run` row is `failed` — the
    // command did not run. Both facts are one report and they disagree on purpose.
    "verify_unavailable_never_fails",
    // Criterion 13 (`:2120`) as far as the fake reaches it (the trees are `tests/gix_isolator.rs`'s
    // half): cancelling a run cancels every live step and cleans up exactly once.
    "cancel_cleans_up_once",
    // Milestone 4, plan D60/D61: stage 1 is `R-AGT-8`'s walk, and PRD D3's `allowed_warning` is a
    // quota status it selects.
    "allowed_warning_candidate_is_selected",
    // Plan D60: a skipped candidate falls through to the next, and the substitution is a note.
    "a_skipped_candidate_falls_through_to_the_next",
    // Plan D62, rung 4 at `StartRun`: no run row, the item `blocked`, a note naming the phase.
    "no_candidate_agent_blocks_the_item",
    // ANA-2 §12 criterion 14 (`:2121-2122`, MOD-7 milestone 3 D86): a capability refusal writes
    // no run, blocks the item with a note naming exactly the missing tags, and `Unblock` reopens
    // it.
    "a_capability_refusal_writes_no_run_and_unblock_reopens",
    // ANA-2 §4.10's claim-time half (MOD-7 milestone 3 D87): a tag withdrawn between enqueue and
    // claim fails the run by name, before the overlap.
    "a_capability_refusal_at_claim_fails_the_run_by_name",
    // Plan D62, stage 1: a walk that skips every candidate fails the run `no_candidate_agent`.
    "every_candidate_skipped_refuses_the_run",
    // Plan D67: a second attempt's prompt carries `verify_failure` and `previous_diff`.
    "a_second_attempt_carries_verify_failure_and_previous_diff",
    // Criterion 8 (`:2106`): three candidates and a judge, one winner, the losers superseded.
    "fan_out_three_with_a_judge_selects_one_winner",
    // Criterion 9 (`:2109`): a verify failure is eliminated before the judge when two pass.
    "a_failing_verify_is_eliminated_before_the_judge",
    // Criterion 9 (`:2110`): exactly one passing candidate wins with no judge step.
    "one_passing_candidate_wins_without_a_judge",
    // Criterion 10 (`:2112`): the judge's two orderings disagree, and the group parks.
    "judge_orderings_that_disagree_park_for_selection",
    // Criterion 10 (`:2113`): an unparseable verdict parks, and `SelectFanout` completes it.
    "an_unparseable_verdict_parks_and_select_fanout_completes",
    // Plan D49(2): an `always` group parks for a human with no judge.
    "a_gated_fan_out_parks_for_human_selection",
    // Plan D49(3): no judge configured means a human selects.
    "no_judge_means_human_selection",
    // Plan D48: a failed candidate fails alone.
    "a_failed_candidate_does_not_fail_its_siblings",
    // Plan D49(1): a `never` group with no survivor retries whole, then fails the run.
    "a_group_with_no_survivor_retries_then_fails",
    // Plan D66: the review loop retires a fanned-out slot whole and judges the next group.
    "the_review_loop_reruns_a_fanned_out_implement",
    // Plan D63: `max_fan_out` is refused at `StartRun`.
    "fan_out_above_max_fan_out_is_refused_at_start",
    // CLEAN-9 T2: a malformed cap key refuses the start rather than running uncapped.
    "a_malformed_cap_is_refused_at_start",
    // Plan D63 (OQ-1): `max_agents_per_run` is refused at `StartRun`.
    "max_agents_per_run_is_refused_at_start",
    // Plan D48 under `shared_serialized`: a candidate's deadline counts from its own `prepare`,
    // not from the siblings it queued behind.
    "a_serialized_sibling_is_not_charged_for_the_ones_before_it",
    // Milestone 5, criterion 15 (`:2125`, plan D83, D84): two runs declaring `src/**` on one
    // repo serialise, and `Engine::claim` walks the second once the first is gone.
    "overlapping_touched_paths_serialise",
    // Criterion 15 (`:2125-2126`): the same paths in two repos run concurrently.
    "the_same_paths_in_two_repos_run_concurrently",
    // Criterion 15 (`:2126-2127`): an undeclared item holds its whole primary repo.
    "an_undeclared_item_holds_its_whole_primary_repo",
    // Criterion 16 (`:2128-2129`): a parked run holds no slot but still blocks an overlap, and a
    // full box refuses before any overlap is read.
    "a_third_run_waits_for_a_slot_and_a_parked_run_still_blocks_overlap",
    // Plan D87: a park releases the lease, and another process's answer takes it.
    "a_parked_run_releases_its_lease_and_an_answer_takes_it",
    // Plan D87, D108: a live lease refuses another process's answer before its first write.
    "a_live_lease_blocks_an_answer_from_another_process",
    // Milestone 5, criterion 18 (`:2135-2136`, plan D90, D91): a finished step is adopted through
    // the gate it would have met.
    "a_finished_step_is_adopted_through_its_gate",
    // Criterion 18 (`:2136-2137`, plan D92): an unfinished step is reset and retried.
    "an_unfinished_step_is_reset_and_retried",
    // Plan D92 out of budget and blueprint A-8: the run parks, and `RetryStep` still admits.
    "an_interrupted_step_out_of_budget_parks",
    // Criterion 12 (`:2118-2119`, plan D93), the fake's half: a dirty tree is never reset.
    "a_dirty_tree_is_never_reset",
    // Plan D97 (blueprint F-A, A-3): a winner whose merge was lost is reconciled once.
    "a_crash_before_reconcile_is_reconciled_on_adoption",
    // Plan D97 as redefined (C129): the frontier ignores a review rejection's retired rows.
    "a_crash_between_done_and_reconcile_after_a_review_rejection_is_reconciled",
    // Plan D95: an interrupted candidate fails alone.
    "an_interrupted_candidate_fails_alone",
    // Plan D95: an interrupted judge parks the slot for a human.
    "an_interrupted_judge_parks_for_selection",
    // Plan D96: a half-written park is completed.
    "a_half_written_park_is_completed",
    // `:1306` and plan D88: a parked run, a live lease and this process's own are never adopted.
    "the_sweep_never_touches_a_parked_run_or_a_live_lease",
    // MOD-4 milestone 6, ANA-5 criterion 3 (`docs/ANA-5.md:2271-2273`, plan D162) at `walk_step`:
    // a refused prompt fails the step, blocks the item and starts no session.
    "a_prompt_refusal_blocks_the_item_and_starts_no_session",
    // The same at `drive_group` (blueprint D195): every candidate fails, and the item is blocked.
    "a_prompt_refusal_in_a_fan_out_blocks_the_item",
    // Criterion 3 (`:2090-2091`, plan D159): a `running` run whose graph moved parks on resume.
    "a_topology_mismatch_parks_a_running_run",
    // R-28 (plan D179): a cancel meets a live lease elsewhere and writes nothing.
    "cancel_meets_a_live_lease_and_writes_nothing",
    // MOD-24 D3: a cancel pending when the lease lapses is applied by the adoption, not retried.
    "a_pending_cancel_ends_an_adopted_run_before_its_recovery",
    // Criterion 17, first half (`:2131-2134`, plan D163): a promotion keeps the step's row and
    // writes no chat run.
    "promote_keeps_the_step_and_writes_no_chat_run",
    // `:1563`: a failed step under a parked run is promotable.
    "promote_a_failed_step_of_a_parked_run",
    // `:1563`: a finished run has nothing to promote, and nothing is written.
    "promote_refuses_a_terminal_run",
    // Plan D163's engine half: a step a dropped walk left `running` is parked by the promotion.
    "promote_moves_a_dropped_running_step_to_awaiting",
    // Criterion 17, second half (`:2131-2134`, plan D166): accept verifies, captures, approves
    // and walks on at `position + 1`.
    "accept_artifact_verifies_captures_and_resumes_at_the_next_position",
    // `:1229-1231`: accept needs the promotion, the document and no live chat on the step.
    "accept_artifact_needs_the_document_and_the_promotion",
    // Blueprint D194: a failed verify refuses the accept and keeps the step promoted.
    "accept_artifact_refuses_a_failed_verify",
    // MOD-4 plan D211 (review H2): the accept's verify runs on a fresh phase deadline measured
    // from the accept, even past the step's own.
    "accept_artifact_verifies_on_a_deadline_from_the_accept",
    // MOD-4 plan D211: an `unavailable` verify is recorded and noted, not refused.
    "accept_artifact_notes_an_unavailable_verify",
    // Rung 4's `Unblock` round trip (plan D161): its blocked item reopens. Criterion 14 itself is
    // MOD-7 milestone 3's case above.
    "unblock_opens_a_blocked_item_with_no_run",
    // R-4 (plan D161 case 2): an escalated item follows its parked run, which is then promoted
    // and approved.
    "unblock_lets_an_escalated_run_be_promoted_and_approved",
    // R-7 (plan D161 case 3): a run parked by a refused reconcile is resumed.
    "unblock_resumes_a_reconcile_refused_park",
    // Criterion 20 (`:2141-2143`, plan D167): close-out writes one summary and closes the item.
    "close_out_writes_one_summary_and_closes_the_item",
    // Criterion 20: close-out is refused while a run of the item is live, and writes nothing.
    "close_out_is_refused_while_a_run_is_live",
    // MOD-150 M2 D7 (R-ENT-9): a `duplicate` close-out names its canonical by key, and records it.
    "close_out_records_the_named_canonical",
    // MOD-40 plan D1, D2: a walk that wakes after another process adopted its run writes nothing
    // to the step.
    "a_suspended_walk_cannot_write_after_adoption",
    // MOD-41 plan D1, D2: a walk woken after its session's `Done`, whose run another process
    // adopted, records no commits: its capture is fenced.
    "a_walk_woken_after_done_records_no_commits",
    // MOD-41 plan D12, OQ-1, R-1: each walking command handed back on a `worker` box, adopted and
    // walked by the box's worker, rests the run where the in-process tail did.
    "an_approval_handed_back_is_walked_by_the_adopter",
    "a_rejection_handed_back_is_walked_by_the_adopter",
    "a_selection_handed_back_is_walked_by_the_adopter",
    "a_retry_of_a_failed_step_handed_back_is_walked_by_the_adopter",
    "a_resume_handed_back_is_walked_by_the_adopter",
    // MOD-37 R-31 (review L1): `u` handed back over a rejection a crash left parked unparks it,
    // and the adopter owes the rejection (plan D131).
    "a_crashed_rejection_handed_back_is_failed_by_the_adopter",
    "an_accept_handed_back_is_walked_by_the_adopter",
    "a_retry_of_an_awaiting_step_handed_back_is_walked_by_the_adopter",
    "a_group_retry_handed_back_is_walked_by_the_adopter",
    "a_retry_past_the_budget_handed_back_is_walked_not_reparked",
    // MOD-41 OQ-6 (blueprint F-24): the adopter's tail is the crash path, topology gate and all.
    "a_handed_back_run_on_a_changed_graph_parks_with_the_topology_note",
    // MOD-41 plan D12: a hand-back writes its window and nothing past it.
    "a_hand_back_writes_no_step_past_the_window",
    // MOD-26 D13: a persona-bound phase's prompt opens with the persona frame, `sections[1]`.
    "a_persona_bound_phase_prompt_carries_the_persona_section",
    // MOD-26 I-3 (D9): a persona edited after `StartRun` does not reach the run.
    "a_persona_edit_after_start_run_does_not_reach_the_run",
    // MOD-26 OQ-2: the judge runs without a persona; its task replays the candidates' frame.
    "the_judge_step_runs_without_a_persona",
    // MOD-26 D13: a persona without `command_run` drops the `command_queue` section.
    "a_persona_without_command_run_drops_the_command_queue_section",
    // MOD-26 PRD metric: a persona-bound run leaves the agent row untouched.
    "a_persona_run_leaves_the_agent_row_untouched",
    // MOD-37 M4 (R-49, closed by admission): a promoted `shared_serialized` step's parked run keeps
    // every other run off its repo through `claim_run`'s rule I.
    "a_promoted_shared_serialized_step_keeps_other_runs_off_its_repo",
    // MOD-73 plan D1, D2 (ANA-2 §4.2 as amended): a version written by hand at a gate, then
    // approved, is the next phase's stage-3 input.
    "a_gate_edit_is_what_the_next_phase_reads",
    // MOD-11 D16, OQ-6: `fan_out_only` exposes `command_run` (and renders its section) only to a
    // fanned-out step or a `heavy_build` item.
    "a_single_fan_out_fan_out_only_step_has_no_command_queue_section",
    "a_fan_out_two_step_has_it",
    "a_heavy_build_item_has_it",
    // MOD-11 D17: an exposed step's policy opens with the R-MCP-4 denials, persona or not.
    "a_persona_less_exposed_step_gets_the_denials_first",
    "a_persona_step_gets_the_denials_first_too",
    // MOD-11 D16: the judge's phase is `off`; a judge never gets `command_run`.
    "judges_never_get_command_run",
    // MOD-12 M1 (plan D10; ANA-2 criteria 23, 24): an auto run skips soft gates, parks at hard ones,
    // and a manual snapshot keeps every gate.
    "auto_mode_skips_soft_gates",
    "auto_mode_parks_at_a_hard_gate",
    "a_manual_snapshot_keeps_its_gates",
    // MOD-135 M1 (S9): an auto run that ends `done` leaves its item open at the close-out row.
    "auto_mode_stops_at_the_close_out_row",
    // MOD-12 M2 (plan D5, D6; PRD metric "batch spend overshoot"): a batch at its cap starts no
    // attempt, a batch run's session is cut at the batch's remainder, a manual run reads no batch
    // figure, and the run cap spans steps.
    "a_batch_at_its_cap_starts_no_attempt",
    "a_batch_run_session_is_capped_at_the_batch_remainder",
    "a_manual_run_ignores_batch_figures",
    "the_run_cap_spans_steps",
    // MOD-12 M2 R1 (review M1): the session's run term is the snapshot's cap, as the walk's is.
    "a_lowered_live_run_cap_does_not_cut_a_snapshotted_run",
    // MOD-138 M1 (plan D5): a v2 run is pinned, so a live edit parks none of the three resume
    // paths; a tampered v2 snapshot parks. A v1 run whose live graph M1 refuses is compared on
    // its phases alone (blueprint A6): an added edge walks on, an edited phase parks.
    "a_v2_run_walks_on_after_a_live_edit",
    "a_running_v2_run_walks_on_after_a_live_edit",
    "a_handed_back_v2_run_on_a_changed_graph_walks_on",
    "a_tampered_v2_snapshot_parks_with_both_digests",
    "a_v1_run_whose_live_graph_gained_a_non_default_edge_walks_on",
    "a_v1_run_on_a_refused_graph_whose_phases_changed_parks",
    // MOD-144 (ANA-35 §7.1): the item's state is derived from its latest graph run. A queued
    // cancel writes no item; a stopped run holds its item against every verb; a finished item
    // admits a rework run, and cancelling it leaves the item finished.
    "a_queued_cancel_writes_no_item",
    "a_stopped_run_holds_its_item",
    "a_rework_run_on_a_finished_item_is_admitted",
    // MOD-138 M2 T4 (plan D7, D10, Q-D; blueprint A3, A6, F8): loops follow edges, not names. A
    // `changes_requested` edge loops a node not called `review`, and a `review` without one
    // passes unread; a `fails` edge loops on a failure, on a human's reject and in a crash's
    // replay, and escalates out of budget; a loop on a diamond retires only its region; no
    // progress stops an edge loop; and a graph with authored edges resolves.
    "a_changes_requested_edge_loops_a_node_not_named_review",
    "a_review_with_no_changes_requested_edge_passes_unread",
    "a_fails_edge_loops_and_retires_its_region",
    "a_human_reject_of_a_fails_node_loops",
    "a_fails_loop_cut_short_is_replayed_by_settle_failed",
    "a_spent_fails_loop_escalates",
    "a_loop_on_a_diamond_retires_only_its_region",
    "an_edge_loop_without_progress_escalates",
    "a_graph_with_authored_edges_resolves",
    // MOD-138 M2 T5 (plan D6, D7, D8, Q-A, Q-B; blueprint A2, A3, A5, A9): `if` edges are decided
    // once from their facts and stored, a declined branch is skipped and its join still runs, an
    // undecided branch parks and resumes; an `asks_you` node always stops, approve takes its
    // edges and reject or accept declines them with the work landed, auto mode keeps the stop; a
    // back `asks_you` loops on approve, is replayed after a crash and escalates once spent; a
    // decision is read from its row after a restart; a verdict-reading `asks_you` node's reject
    // loops; and a reject of a failed settle's park on an `asks_you` node is the ordinary one.
    "each_if_predicate_decides_from_its_facts",
    "a_declined_if_branch_is_skipped_and_the_join_runs",
    "an_undecided_branch_parks_on_an_isolator_error_and_unblock_resumes_it",
    "a_forward_asks_you_approved_runs_its_target",
    "a_forward_asks_you_rejected_skips_its_target_and_lands_the_work",
    "auto_mode_never_downgrades_an_asks_you_stop",
    "a_back_asks_you_approved_loops",
    "a_crash_between_an_asks_you_approve_and_its_loop_is_replayed",
    "a_spent_back_asks_you_escalates_and_approve_walks_on",
    "a_branch_decision_is_read_from_its_row_after_a_restart",
    "accepting_an_artifact_on_an_asks_you_node_declines_its_edges",
    "a_reject_on_a_verdict_reading_asks_you_node_loops",
    "a_reject_of_a_failed_park_on_an_asks_you_node_ends_the_run",
    // MOD-138 M3 T3 (plan D1, D3, D4; blueprint A2-A6, A11): concurrent nodes.
    "a_linear_graph_keeps_its_call_order",
    "two_independent_branches_are_live_at_once",
    "three_branches_under_a_cap_of_two_never_run_three",
    "a_fan_out_heavier_than_the_cap_runs_alone",
    "a_join_waits_for_both_predecessors_to_land",
    "two_worktree_landings_into_one_repository_both_land",
    "shared_serialized_branches_never_overlap",
    "an_in_place_node_never_overlaps_a_worktree_node",
    "an_owed_selection_lands_before_an_in_place_node",
    "a_park_on_one_branch_drains_the_other",
    "a_sibling_parking_on_a_parked_run_parks_its_step_only",
    "one_answer_of_two_parks_re_parks_without_walking_on",
    "a_node_ending_the_run_cuts_its_live_sibling",
    "a_park_then_an_end_cancels_the_parked_step",
    "a_terminal_branch_defers_cleanup_until_its_sibling_settles",
    "a_loop_on_one_branch_retires_only_its_region",
    "a_loop_owed_beside_its_successor_runs_first",
    // MOD-138 M3 T3 repair 1 (blueprint §3.6 step 4, §3.10, A4).
    "a_terminal_branch_defers_cleanup_until_its_sibling_is_cut",
    "a_terminal_end_cancels_a_sibling_row_created_beside_it",
    // MOD-138 M3 T3 repair 2 (blueprint §3.6 step 4 on the answer path).
    "a_rejection_ending_the_run_cancels_the_other_parked_step",
    // MOD-138 M3 T4 (plan D6; blueprint A7, A8, A9): recovery among concurrent landings.
    "a_crash_with_two_unlanded_branches_lands_both_in_order",
    "a_crash_on_a_reordered_chain_lands_the_node_walked_last",
    "a_crash_beside_a_running_branch_lands_the_done_one",
    "a_landed_branch_without_a_successor_row_is_re_landed",
    "of_two_shared_serialized_landings_only_the_later_is_re_landed",
    "a_crash_with_two_running_branches_adjudicates_both",
    "running_branches_recovered_into_parks_park_each",
    "a_re_run_loop_target_is_re_landed_beside_an_older_side_successor",
    "a_crash_cut_unpark_on_a_branching_run_lands_every_frontier",
    "answering_one_of_two_parks_lands_a_crashed_answers_winner",
    "a_rejection_handed_back_cancels_the_other_parked_step",
    "a_looping_rejection_lands_a_crashed_answers_winner_first",
    "a_resumed_looping_rejection_lands_a_crashed_answers_winner_first",
    // MOD-138 M3 T4 repair 2: the looping twin of the hand-back above.
    "a_looping_rejection_handed_back_walks_its_loop_as_in_process",
    // MOD-138 M3 R1 (review finding 1, "order by inputs"): a node listing a kind an incomparable
    // node produces waits for it, either way round; a two-way pair runs the lower position first,
    // a cycle of waits its lowest, and a skipped producer leaves the kind optional.
    "a_consumer_waits_for_an_incomparable_producer_of_its_input",
    "a_lower_position_waits_for_a_higher_siblings_input",
    "a_two_way_input_pair_runs_the_lower_position_first",
    "a_cycle_of_input_waits_runs_its_lowest_position_first",
    "a_skipped_producer_leaves_its_kind_optional",
    // MOD-138 M3 R1 (review finding 6, T4's leftover): the hand-back twin of a rejection beside
    // an A7 recovery park ends the run as the in-process answer does.
    "a_rejection_handed_back_beside_an_interrupted_park_ends_the_run_as_in_process",
    // MOD-163 M2 (plan D11, D12, D18): the project's active memory, frozen at `StartRun`, reaches
    // every phase step of its project and only them; closed entries stay out; an edit after
    // `StartRun` does not reach the run; fan-out siblings carry the same bytes; a pre-MOD-163
    // snapshot resumes with none; and a project without memory writes no row.
    "a_memory_entry_reaches_every_phase_prompt_of_its_project",
    "closed_memory_entries_never_reach_a_prompt",
    "a_memory_edit_after_start_run_does_not_reach_the_run",
    "fan_out_siblings_carry_byte_identical_memory_sections",
    "a_snapshot_without_memory_resumes_with_no_memory_section",
    "a_project_without_memory_writes_no_memory_row",
    // MOD-139 M2 T3 (plan D1-D5, D7, D8, D10, D13, D15-D17): divided nodes, admission and parts.
    "a_divided_node_admits_its_default_parts_as_revision_zero",
    "each_part_runs_in_its_own_tree_with_its_own_prompt_and_agent",
    "part_documents_stay_out_of_input_resolution",
    "integrate_is_offered_only_once_every_part_is_done",
    "two_parts_are_live_at_once_under_the_cap",
    "max_parallel_sessions_one_runs_the_parts_one_at_a_time",
    "shared_serialized_parts_reset_to_the_base_refs",
    "a_single_local_part_prepares_with_no_slot",
    "a_part_with_a_live_sibling_gets_command_run",
    "a_fan_out_only_branch_beside_a_live_sibling_gets_command_run",
    "the_operator_verbs_refuse_a_part_row",
    "stage_rows_are_ignored_by_the_walk",
    "start_run_refuses_a_planner_agent_and_what_admission_would",
    // MOD-139 M2 T4 (plan D6, D11, D14): part retries, the exhausted divided step, loops over a
    // divided node, and recovery per role.
    "a_failed_part_retries_alone_from_the_base_refs",
    "an_exhausted_part_fails_the_run_with_part_exhausted",
    "an_exhausted_part_takes_the_fails_edge_and_re_plans",
    "a_crash_before_admission_re_admits_on_the_same_planner_row",
    "a_crash_after_admission_re_plans_nothing_and_lands_no_part",
    "a_crashed_part_with_its_output_is_done_on_recovery",
    "a_crashed_part_without_output_retries_alone",
    "a_crashed_part_in_a_dirty_local_tree_parks",
    "a_local_divided_node_lands_no_part_on_recovery",
    // MOD-139 M2 R1 (F-7, blueprint §T4.3): a parts round stops pulling queued parts after a
    // cancel, a lost fence or a refusal, and a `failed` planner on recovery repeats nothing.
    "a_cancel_during_a_part_leaves_the_queued_part_pending",
    "a_lost_lease_during_a_part_leaves_the_queued_part_pending",
    "a_part_refusal_cancels_the_queued_parts",
    "a_failed_planner_on_recovery_ends_on_the_retry_budget",
    // MOD-139 M2 R1 (F-8, blueprint A6): a `fails` loop's retirement a store error or a crash
    // cut short replays on the resumed walk.
    "a_cut_short_part_retirement_replays_the_loop",
    "a_planner_left_done_replays_the_loop",
    // MOD-139 M3 T3 (plan D1-D9, Confirm 2(a), 3): integrate runs, fails and recovers.
    "a_divided_run_lands_one_integrate_merge",
    "a_conflicted_premerge_reaches_the_agent_and_the_run_lands",
    "an_unmerged_part_fails_integrate_incomplete_and_retries",
    "an_unmerged_part_with_a_fails_edge_re_plans_to_revision_one",
    "an_integrate_verify_fail_retries_the_integrate",
    "a_crash_mid_premerge_re_prepares_and_re_runs",
    "a_crash_after_an_unmerged_session_fails_rather_than_lands",
    "a_crash_after_integrate_done_lands_through_the_frontier",
    "a_shared_serialized_integrate_prepares_from_the_base_refs",
    "a_dirty_in_place_integrate_parks_on_recovery",
    "approving_an_integrate_incomplete_park_is_refused",
    "a_premerge_refusal_fails_the_integrate_and_the_run",
    // MOD-139 M3 ruling R-1: no integrate row is promoted.
    "promoting_an_integrate_step_is_refused",
    // MOD-139 M3 T3 repair 2 (Confirm 3): a park outranking the post-check still refuses a skip.
    "skipping_an_integrate_park_with_an_unmerged_part_is_refused",
    // MOD-139 M3 R1 (rulings R-5, R-6): an exhausted park is rejected, not retried; a read error
    // in integrate's recovery fails the run as the walk does.
    "an_exhausted_integrate_park_is_rejected_not_retried",
    "an_integrate_read_error_on_recovery_fails_the_run",
    // MOD-125 M2: a stop of a divided step (plan D6): the live row stops, a queued part stays
    // `pending`, and nothing is cleaned up.
    "a_stop_during_the_planner_stops_the_planner",
    "a_stop_during_a_part_stops_it_and_leaves_the_queued_part_pending",
    "a_stop_during_the_pre_merge_stops_the_integrate_step",
    "a_stop_during_integrate_stops_the_integrate_step",
    // MOD-125 M3 T3: a stopped run resumed on its own rows (plan D3, D4, D5, D7, D9): the saved
    // session reopened, its failure's fallback, no caps, no rows, no banner, the planner, the
    // pre-merge and integrate; and a stopped run's cancel on this box and on none (D6).
    "a_stopped_step_resumes_its_own_session_on_its_row",
    "a_failed_resume_opens_a_fresh_session_on_the_same_row",
    "a_stopped_step_without_session_caps_opens_fresh_with_the_handoff",
    "a_stopped_step_with_no_session_rows_is_walked_again",
    "a_stopped_step_with_no_banner_opens_fresh_on_its_rows",
    "a_stopped_planner_resumes_into_admission",
    "a_stop_during_the_pre_merge_resumes_by_walking_integrate_again",
    "a_stopped_integrate_step_resumes_its_session",
    "a_cancel_of_a_stopped_run_on_this_box_cancels_and_cleans_up",
    "a_cancel_of_a_box_less_stopped_run_cancels_with_no_cleanup",
    // MOD-125 M3 T4: a stopped member resumed inside its round (plan D4, D9): a part before its
    // queued sibling, a `shared_serialized` candidate before its sibling's prepare, and the judge
    // re-run fresh.
    "a_stopped_part_resumes_before_its_queued_sibling",
    "a_stopped_shared_serialized_candidate_is_reacquired_not_reset",
    "a_stopped_judge_reruns_fresh_and_reads_the_reruns_verdict",
    // MOD-125 M3 F1 (review L3): a stopped step beside a parked sibling resumes before the run
    // parks again.
    "a_stopped_step_beside_a_park_resumes_before_the_run_parks_again",
    // MOD-125 M3 F1 (review L6): a group whose every member reopens its session assembles no
    // prompt, so a prompt that can no longer be built fails none of them.
    "a_group_of_reopened_members_assembles_no_prompt",
    // MOD-164 T6: the run-end capture step (plan D8, D9, D11): no trigger, a capture with
    // provenance, no light model, the switch off, a failed capture, a failed run, a cancelled
    // run, a cancel during the capture, an uncited quote, a person's entry kept, a crash during
    // the capture, and a pre-MOD-164 snapshot.
    "a_clean_run_writes_no_capture_row",
    "a_retried_run_captures_an_entry_with_provenance",
    "a_capture_without_a_light_model_is_skipped_on_its_row",
    "capture_off_writes_no_row",
    "a_failed_capture_leaves_the_run_done",
    "a_failed_run_still_captures_and_stays_failed",
    "a_cancelled_run_never_captures",
    "a_cancel_during_capture_cancels_the_capture_row",
    "a_capture_citing_text_not_in_the_pack_writes_nothing",
    "a_person_entry_on_the_subject_is_kept_and_noted",
    "a_crash_during_capture_interrupts_it_and_finishes_the_run",
    "an_older_snapshot_without_capture_never_captures",
    "a_capture_after_a_walk_cut_still_finishes_the_run",
    "a_sibling_ending_during_a_live_capture_leaves_it_be",
    "a_live_capture_admits_nothing_new",
    // MOD-132 M2 T3: a driven run's prepare and collect stages (plan P6, P8, P9): no stage row on
    // a local run, prepare before the first node, the park at collect, collect's outcomes (every
    // repo, consent asked and given, a refusal retried, one refused repo of two), a refused
    // prepare, a stop and a crash during prepare, a stopped collect re-parked, a cancel, the
    // collect verb's refusals, the refused gate answer, and capture after collect.
    "a_local_run_writes_no_prepare_or_collect_row",
    "a_driven_run_prepares_each_repo_before_its_first_step",
    "a_driven_run_parks_at_collect_and_is_not_done",
    "collecting_every_repo_ends_the_driven_run_done",
    "a_collect_needing_consent_leaves_the_run_parked",
    "a_second_collect_with_consent_ends_the_run",
    "a_refused_collect_leaves_the_run_parked_and_a_retry_collects",
    "one_refused_repo_of_two_keeps_the_run_parked",
    "a_refused_prepare_fails_the_driven_run",
    "a_stop_during_prepare_resumes_without_seeding_twice",
    "a_crashed_prepare_is_rerun_on_recovery",
    "a_stopped_run_at_collect_re_parks_on_resume",
    "cancelling_a_parked_driven_run_cancels_its_collect_row",
    "collect_run_refuses_a_local_run_and_a_run_not_parked",
    "approving_the_collect_row_is_refused",
    "capture_runs_after_collect_not_at_the_park",
    // MOD-132 M2 T3 repair: a repo collect brought nothing gets no record, and a collect that
    // died between its unpark and the run's end is finished or re-parked by recovery.
    "a_repo_that_collected_nothing_gets_no_integration_record",
    "a_collect_that_died_before_the_run_ended_ends_it_on_recovery",
    "a_running_run_over_a_parked_collect_row_re_parks_on_recovery",
    // MOD-132 M2 R1: a collect that died before its unpark finished by a request (F2), a running
    // run over a settled prepare row ended on recovery (F3), a driven `pull_request` run's walk
    // making no run branch (F4), and a prepared repo's checkout path registered again (F5).
    "a_collect_that_died_before_the_unpark_is_finished_by_a_request",
    "a_running_run_over_a_settled_prepare_row_ends_on_recovery",
    "a_driven_pull_request_run_makes_no_run_branches_call",
    "a_prepared_repo_without_its_checkout_path_is_registered_again",
    // MOD-44 M1 T6 (plan P10, P11): a driven run's place on its target opened before its first
    // prepare and its first collect, released at every end (done, a refused open, a refused
    // prepare, a cancel, a step's failure), never for a local run, a refused open at collect
    // keeping the run parked, the sweep of held places, and a refused release logged.
    "a_driven_run_opens_its_target_before_its_first_prepare",
    "collecting_every_repo_releases_the_driven_run_once",
    "a_refused_open_fails_the_driven_run_at_prepare",
    "a_refused_prepare_releases_the_driven_run",
    "cancelling_a_parked_driven_run_releases_it",
    "a_driven_run_failed_by_a_step_releases_it",
    "a_refused_open_at_collect_keeps_the_run_parked",
    "a_local_run_never_opens_or_releases",
    "the_run_host_sweep_releases_ended_and_unknown_runs",
    "a_refused_release_leaves_the_rest_unchanged",
    // MOD-44 M2 T8 (plan P28, P29, P31): a driven run's tree calls reach its place and a local
    // run's stay here, its verify runs there, its session is placed with the child's recorded
    // launch (or none) and htui's server relayed, the place opened before each session and a
    // refused open failing the step, a refused place failing the step as a refused isolation,
    // its tools opened with the place's shell, its excerpts read from snapshots, its env-file
    // check and capture pins in the place, and a `copy` phase noted once.
    "a_driven_runs_tree_calls_reach_its_place_only",
    "a_local_run_beside_a_placed_one_keeps_this_boxs_isolator",
    "a_driven_runs_verify_runs_on_its_place",
    "a_placed_session_starts_from_the_childs_recorded_launch_relayed",
    "a_placed_session_without_a_recorded_launch_has_none",
    "a_placed_run_opens_before_each_session_and_a_refused_open_fails_the_step",
    "a_refused_place_fails_the_step_as_a_refused_isolation",
    "a_placed_sessions_tools_are_opened_with_its_shell",
    "a_placed_runs_excerpts_read_snapshots",
    "a_placed_runs_env_files_and_capture_pins_go_through_its_place",
    "a_copy_phase_on_a_placed_run_notes_it_once",
    // MOD-44 R1 O-H1: a driven run whose scope holds no repo works on its place once its prepare
    // is done, never on this box.
    "a_driven_run_with_no_repos_works_on_its_place",
    // MOD-44 R1 C-H1: two stores sharing one box id never release each other's held runs while
    // each still sweeps its own ended and missing runs.
    "the_run_host_sweep_ignores_another_servers_runs",
    // MOD-44 M3 T8 (plan P47, P48): a driven run's walk reads its target box: selection on the
    // child's `agent_box` rows (a local run beside it on this box's), a v1 resume re-resolved
    // there, the prompt's box section and the tools' `box_profile` naming the child, while its
    // notes, its lease and its `command_run` box stay this box's.
    "a_driven_runs_selection_reads_the_child_boxs_agent_rows",
    "a_local_runs_selection_reads_this_box_beside_a_driven_one",
    "a_driven_runs_resume_resolves_against_the_childs_rows",
    "a_driven_runs_prompt_describes_the_child_box",
    "a_driven_sessions_tools_describe_the_child_box",
    "a_driven_runs_notes_and_lease_name_this_box",
    // MOD-166 M1 T5: a capture's pin and stamps (blueprint D6, D7): paths pinned at the run's
    // newest commit, missing paths dropped and no pin when none survive, only the item's cited
    // keys stamped, and no pin without a commit.
    "a_capture_pins_paths_at_the_runs_newest_commit",
    "a_capture_drops_missing_paths_and_pins_none_when_none_survive",
    "a_capture_stamps_only_requirements_the_item_cites",
    "a_capture_without_commits_writes_no_pin",
    // MOD-166 M1 F2: a pin in the repo that keeps the most paths (review M1), an isolator error
    // meaning no pin (L12), and a pin the store refuses retried unpinned (store M1, L7).
    "a_capture_pins_the_repo_that_keeps_the_most_paths",
    "a_capture_whose_paths_lookup_fails_writes_no_pin",
    "a_capture_whose_pin_is_refused_writes_the_entry_unpinned",
    // MOD-166 M2 T4: the run-end re-validation step (plan D1-D10): a pin-suspect entry re-confirmed
    // and a run's entry retired, a requirement-suspect entry amended, a person's and a trusted
    // entry kept suspect with the note, no row without a suspect entry, no light model, a malformed
    // answer, a cancelled run, a cancel during the turn, a crash, a diverged write, and a declined
    // entry not offered again.
    "a_pin_suspect_entry_is_reconfirmed_and_a_run_entry_retired",
    "a_requirement_suspect_entry_is_amended_and_the_old_one_superseded",
    "a_persons_suspect_entry_answered_retire_stays_suspect_with_the_note",
    "a_trusted_run_entry_answered_retire_or_amend_stays_suspect",
    "no_suspect_entry_writes_no_revalidate_row",
    "revalidation_without_a_light_model_is_skipped_on_its_row",
    "a_malformed_revalidation_answer_fails_the_row_and_the_run_ends_done",
    "a_cancelled_run_never_revalidates",
    "a_cancel_during_revalidation_cancels_the_revalidate_row",
    "a_crash_during_revalidation_interrupts_it_and_finishes_the_run",
    "an_amend_over_an_entry_a_person_moved_is_skipped",
    "a_declined_entry_is_not_offered_at_the_next_run_end",
    // MOD-166 M2 R1b: a pin moves only to a head whose whole diff the model saw and where every
    // pinned path still exists (E1, E6); an amend is compare-and-set on the version read at the
    // row's start (E2); an entry left unanswered or too large is declined with a note (E3).
    "a_reconfirm_keeps_the_pin_unless_the_model_saw_its_whole_diff",
    "a_pin_diff_the_pack_cut_keeps_the_pin",
    "a_pinned_path_gone_at_the_head_keeps_the_pin_and_a_whole_diff_moves_it",
    "an_amend_over_an_entry_a_person_retired_is_not_recreated",
    "an_amend_over_an_entry_another_run_reconfirmed_does_not_supersede_it",
    "an_entry_the_turn_left_unanswered_is_declined_and_not_offered_again",
    "an_entry_too_large_to_revalidate_is_declined_and_the_others_judged",
    // MOD-145 T6 (P15-P17, P19): a folder-only run copied back after each done step, a folder
    // conflict parked, a repo-less run's session folder and its promotion, a folder-only step
    // finished on recovery, and a driven run over a folder refused before its target opens.
    "a_folder_only_run_copies_back_after_each_done_step",
    "a_folder_conflict_parks_the_run_with_the_refusal",
    "a_repo_less_run_records_each_steps_session_folder",
    "promoting_a_repo_less_step_opens_in_its_session_folder",
    "a_folder_only_step_with_its_output_is_finished_on_recovery",
    "a_driven_run_over_a_folder_is_refused_before_its_target_opens",
];

/// Run one case by name.
///
/// # Panics
/// On a name [`CASES`] holds and this `match` does not — the drift `every_case_name_dispatches`
/// exists to catch — and on any assertion the case itself makes.
pub async fn run_case<H: CaseHarness>(name: &str, harness: &H) {
    case(name, harness).await;
}

/// The named case's future, boxed.
///
/// A plain function rather than a `match` inside [`run_case`]'s own body, and that is about the
/// stack, not style: an unoptimised build gives every arm's case future its own stack slot, so a
/// seventy-four-arm `match` in an `async fn` puts all seventy-four in the one frame every case is
/// then polled beneath, and the recovery cases' walks overflowed a test thread's 2 MiB. Here the
/// slots are gone before the first poll.
///
/// # Panics
/// On a name [`CASES`] holds and this `match` does not.
fn case<'a, H: CaseHarness>(name: &str, harness: &'a H) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
    hand_back_case(name, harness)
        .or_else(|| driven_case(name, harness))
        .or_else(|| placed_case(name, harness))
        .or_else(|| target_box_case(name, harness))
        .or_else(|| persona_case(name, harness))
        .or_else(|| memory_case(name, harness))
        .or_else(|| capture_case(name, harness))
        .or_else(|| revalidate_case(name, harness))
        .or_else(|| hardening_case(name, harness))
        .or_else(|| input_case(name, harness))
        .or_else(|| command_queue_case(name, harness))
        .or_else(|| auto_mode_case(name, harness))
        .or_else(|| spend_guard_case(name, harness))
        .or_else(|| pinned_resume_case(name, harness))
        .or_else(|| item_state_case(name, harness))
        .or_else(|| graph_walker_case(name, harness))
        .or_else(|| branch_case(name, harness))
        .or_else(|| concurrency_case(name, harness))
        .or_else(|| concurrent_recovery_case(name, harness))
        .or_else(|| review_fix_case(name, harness))
        .or_else(|| divided_case(name, harness))
        .or_else(|| divided_recovery_case(name, harness))
        .or_else(|| integrate_case(name, harness))
        .or_else(|| stop_case(name, harness))
        .or_else(|| resume_case(name, harness))
        .or_else(|| folder_case(name, harness))
        .unwrap_or_else(|| earlier_case(name, harness))
}

/// [`case`] for every name before MOD-41 T9's.
///
/// # Panics
/// On a name [`CASES`] holds and neither this `match` nor any of the frames [`case`] tries first
/// does.
fn earlier_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
    match name {
        "feat_walks_end_to_end" => Box::pin(feat_walks_end_to_end(harness)),
        "live_run_ignores_a_gate_edit" => Box::pin(live_run_ignores_a_gate_edit(harness)),
        "topology_mismatch_parks_on_resume" => Box::pin(topology_mismatch_parks_on_resume(harness)),
        "approve_needs_the_output_document" => Box::pin(approve_needs_the_output_document(harness)),
        "review_rejection_loops_then_escalates" => {
            Box::pin(review_rejection_loops_then_escalates(harness))
        }
        "identical_after_hash_stops_the_loop" => {
            Box::pin(identical_after_hash_stops_the_loop(harness))
        }
        "identical_reviews_stop_the_loop" => Box::pin(identical_reviews_stop_the_loop(harness)),
        "missing_input_fails_before_a_token" => {
            Box::pin(missing_input_fails_before_a_token(harness))
        }
        "missing_output_settles_failed" => Box::pin(missing_output_settles_failed(harness)),
        "cli_agent_is_refused_at_a_gated_phase" => {
            Box::pin(cli_agent_is_refused_at_a_gated_phase(harness))
        }
        "step_deadline_settles_failed" => Box::pin(step_deadline_settles_failed(harness)),
        "finish_run_is_the_last_write" => Box::pin(finish_run_is_the_last_write(harness)),
        "a_never_gate_rejection_loops_the_review" => {
            Box::pin(a_never_gate_rejection_loops_the_review(harness))
        }
        "a_never_gate_rejection_escalates_when_the_budget_is_out" => Box::pin(
            a_never_gate_rejection_escalates_when_the_budget_is_out(harness),
        ),
        "on_failure_passes_ok_and_parks_failed" => {
            Box::pin(on_failure_passes_ok_and_parks_failed(harness))
        }
        "an_intermediate_position_is_retired_by_the_loop" => {
            Box::pin(an_intermediate_position_is_retired_by_the_loop(harness))
        }
        "verify_fail_settles_failed" => Box::pin(verify_fail_settles_failed(harness)),
        "verify_unavailable_never_fails" => Box::pin(verify_unavailable_never_fails(harness)),
        "cancel_cleans_up_once" => Box::pin(cancel_cleans_up_once(harness)),
        "allowed_warning_candidate_is_selected" => {
            Box::pin(allowed_warning_candidate_is_selected(harness))
        }
        "a_skipped_candidate_falls_through_to_the_next" => {
            Box::pin(a_skipped_candidate_falls_through_to_the_next(harness))
        }
        "no_candidate_agent_blocks_the_item" => {
            Box::pin(no_candidate_agent_blocks_the_item(harness))
        }
        "a_capability_refusal_writes_no_run_and_unblock_reopens" => Box::pin(
            a_capability_refusal_writes_no_run_and_unblock_reopens(harness),
        ),
        "a_capability_refusal_at_claim_fails_the_run_by_name" => {
            Box::pin(a_capability_refusal_at_claim_fails_the_run_by_name(harness))
        }
        "every_candidate_skipped_refuses_the_run" => {
            Box::pin(every_candidate_skipped_refuses_the_run(harness))
        }
        "a_second_attempt_carries_verify_failure_and_previous_diff" => Box::pin(
            a_second_attempt_carries_verify_failure_and_previous_diff(harness),
        ),
        "fan_out_three_with_a_judge_selects_one_winner" => {
            Box::pin(fan_out_three_with_a_judge_selects_one_winner(harness))
        }
        "a_failing_verify_is_eliminated_before_the_judge" => {
            Box::pin(a_failing_verify_is_eliminated_before_the_judge(harness))
        }
        "one_passing_candidate_wins_without_a_judge" => {
            Box::pin(one_passing_candidate_wins_without_a_judge(harness))
        }
        "judge_orderings_that_disagree_park_for_selection" => {
            Box::pin(judge_orderings_that_disagree_park_for_selection(harness))
        }
        "an_unparseable_verdict_parks_and_select_fanout_completes" => Box::pin(
            an_unparseable_verdict_parks_and_select_fanout_completes(harness),
        ),
        "a_gated_fan_out_parks_for_human_selection" => {
            Box::pin(a_gated_fan_out_parks_for_human_selection(harness))
        }
        "no_judge_means_human_selection" => Box::pin(no_judge_means_human_selection(harness)),
        "a_failed_candidate_does_not_fail_its_siblings" => {
            Box::pin(a_failed_candidate_does_not_fail_its_siblings(harness))
        }
        "a_group_with_no_survivor_retries_then_fails" => {
            Box::pin(a_group_with_no_survivor_retries_then_fails(harness))
        }
        "the_review_loop_reruns_a_fanned_out_implement" => {
            Box::pin(the_review_loop_reruns_a_fanned_out_implement(harness))
        }
        "fan_out_above_max_fan_out_is_refused_at_start" => {
            Box::pin(fan_out_above_max_fan_out_is_refused_at_start(harness))
        }
        "a_malformed_cap_is_refused_at_start" => {
            Box::pin(a_malformed_cap_is_refused_at_start(harness))
        }
        "max_agents_per_run_is_refused_at_start" => {
            Box::pin(max_agents_per_run_is_refused_at_start(harness))
        }
        "a_serialized_sibling_is_not_charged_for_the_ones_before_it" => Box::pin(
            a_serialized_sibling_is_not_charged_for_the_ones_before_it(harness),
        ),
        "overlapping_touched_paths_serialise" => {
            Box::pin(overlapping_touched_paths_serialise(harness))
        }
        "the_same_paths_in_two_repos_run_concurrently" => {
            Box::pin(the_same_paths_in_two_repos_run_concurrently(harness))
        }
        "an_undeclared_item_holds_its_whole_primary_repo" => {
            Box::pin(an_undeclared_item_holds_its_whole_primary_repo(harness))
        }
        "a_third_run_waits_for_a_slot_and_a_parked_run_still_blocks_overlap" => {
            Box::pin(a_third_run_waits_for_a_slot_and_a_parked_run_still_blocks_overlap(harness))
        }
        "a_parked_run_releases_its_lease_and_an_answer_takes_it" => Box::pin(
            a_parked_run_releases_its_lease_and_an_answer_takes_it(harness),
        ),
        "a_live_lease_blocks_an_answer_from_another_process" => {
            Box::pin(a_live_lease_blocks_an_answer_from_another_process(harness))
        }
        "a_finished_step_is_adopted_through_its_gate" => {
            Box::pin(a_finished_step_is_adopted_through_its_gate(harness))
        }
        "an_unfinished_step_is_reset_and_retried" => {
            Box::pin(an_unfinished_step_is_reset_and_retried(harness))
        }
        "an_interrupted_step_out_of_budget_parks" => {
            Box::pin(an_interrupted_step_out_of_budget_parks(harness))
        }
        "a_dirty_tree_is_never_reset" => Box::pin(a_dirty_tree_is_never_reset(harness)),
        "a_crash_before_reconcile_is_reconciled_on_adoption" => {
            Box::pin(a_crash_before_reconcile_is_reconciled_on_adoption(harness))
        }
        "a_crash_between_done_and_reconcile_after_a_review_rejection_is_reconciled" => Box::pin(
            a_crash_between_done_and_reconcile_after_a_review_rejection_is_reconciled(harness),
        ),
        "an_interrupted_candidate_fails_alone" => {
            Box::pin(an_interrupted_candidate_fails_alone(harness))
        }
        "an_interrupted_judge_parks_for_selection" => {
            Box::pin(an_interrupted_judge_parks_for_selection(harness))
        }
        "a_half_written_park_is_completed" => Box::pin(a_half_written_park_is_completed(harness)),
        "the_sweep_never_touches_a_parked_run_or_a_live_lease" => Box::pin(
            the_sweep_never_touches_a_parked_run_or_a_live_lease(harness),
        ),
        "a_prompt_refusal_blocks_the_item_and_starts_no_session" => Box::pin(
            a_prompt_refusal_blocks_the_item_and_starts_no_session(harness),
        ),
        "a_prompt_refusal_in_a_fan_out_blocks_the_item" => {
            Box::pin(a_prompt_refusal_in_a_fan_out_blocks_the_item(harness))
        }
        "a_topology_mismatch_parks_a_running_run" => {
            Box::pin(a_topology_mismatch_parks_a_running_run(harness))
        }
        "cancel_meets_a_live_lease_and_writes_nothing" => {
            Box::pin(cancel_meets_a_live_lease_and_writes_nothing(harness))
        }
        "a_pending_cancel_ends_an_adopted_run_before_its_recovery" => Box::pin(
            a_pending_cancel_ends_an_adopted_run_before_its_recovery(harness),
        ),
        "promote_keeps_the_step_and_writes_no_chat_run" => {
            Box::pin(promote_keeps_the_step_and_writes_no_chat_run(harness))
        }
        "promote_a_failed_step_of_a_parked_run" => {
            Box::pin(promote_a_failed_step_of_a_parked_run(harness))
        }
        "promote_refuses_a_terminal_run" => Box::pin(promote_refuses_a_terminal_run(harness)),
        "promote_moves_a_dropped_running_step_to_awaiting" => {
            Box::pin(promote_moves_a_dropped_running_step_to_awaiting(harness))
        }
        "accept_artifact_verifies_captures_and_resumes_at_the_next_position" => {
            Box::pin(accept_artifact_verifies_captures_and_resumes_at_the_next_position(harness))
        }
        "accept_artifact_needs_the_document_and_the_promotion" => Box::pin(
            accept_artifact_needs_the_document_and_the_promotion(harness),
        ),
        "accept_artifact_refuses_a_failed_verify" => {
            Box::pin(accept_artifact_refuses_a_failed_verify(harness))
        }
        "accept_artifact_verifies_on_a_deadline_from_the_accept" => Box::pin(
            accept_artifact_verifies_on_a_deadline_from_the_accept(harness),
        ),
        "accept_artifact_notes_an_unavailable_verify" => {
            Box::pin(accept_artifact_notes_an_unavailable_verify(harness))
        }
        "unblock_opens_a_blocked_item_with_no_run" => {
            Box::pin(unblock_opens_a_blocked_item_with_no_run(harness))
        }
        "unblock_lets_an_escalated_run_be_promoted_and_approved" => Box::pin(
            unblock_lets_an_escalated_run_be_promoted_and_approved(harness),
        ),
        "unblock_resumes_a_reconcile_refused_park" => {
            Box::pin(unblock_resumes_a_reconcile_refused_park(harness))
        }
        "close_out_writes_one_summary_and_closes_the_item" => {
            Box::pin(close_out_writes_one_summary_and_closes_the_item(harness))
        }
        "close_out_is_refused_while_a_run_is_live" => {
            Box::pin(close_out_is_refused_while_a_run_is_live(harness))
        }
        "close_out_records_the_named_canonical" => {
            Box::pin(close_out_records_the_named_canonical(harness))
        }
        "a_suspended_walk_cannot_write_after_adoption" => {
            Box::pin(a_suspended_walk_cannot_write_after_adoption(harness))
        }
        "a_walk_woken_after_done_records_no_commits" => {
            Box::pin(a_walk_woken_after_done_records_no_commits(harness))
        }
        other => panic!("unknown conformance case `{other}`; CASES and run_case disagree"),
    }
}

/// Run every case in [`CASES`] order, each against its own fresh orchestrator.
pub async fn run_all<H: CaseHarness>(harness: &H) {
    for name in CASES {
        run_case(name, harness).await;
    }
}

/// MOD-41 T9's cases, in a frame of their own. An unoptimised build gives every arm of a `match`
/// a stack slot for its case future before the future is boxed, and eighty-five of them in one
/// frame overflowed a test thread's 2 MiB before the first poll. [`case`] calls this and
/// [`earlier_case`] in turn and holds no slot itself, so neither frame is live under the other.
fn hand_back_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "an_approval_handed_back_is_walked_by_the_adopter" => {
            Box::pin(an_approval_handed_back_is_walked_by_the_adopter(harness))
        }
        "a_rejection_handed_back_is_walked_by_the_adopter" => {
            Box::pin(a_rejection_handed_back_is_walked_by_the_adopter(harness))
        }
        "a_selection_handed_back_is_walked_by_the_adopter" => {
            Box::pin(a_selection_handed_back_is_walked_by_the_adopter(harness))
        }
        "a_retry_of_a_failed_step_handed_back_is_walked_by_the_adopter" => {
            Box::pin(a_retry_of_a_failed_step_handed_back_is_walked_by_the_adopter(harness))
        }
        "a_resume_handed_back_is_walked_by_the_adopter" => {
            Box::pin(a_resume_handed_back_is_walked_by_the_adopter(harness))
        }
        "a_crashed_rejection_handed_back_is_failed_by_the_adopter" => Box::pin(
            a_crashed_rejection_handed_back_is_failed_by_the_adopter(harness),
        ),
        "an_accept_handed_back_is_walked_by_the_adopter" => {
            Box::pin(an_accept_handed_back_is_walked_by_the_adopter(harness))
        }
        "a_retry_of_an_awaiting_step_handed_back_is_walked_by_the_adopter" => {
            Box::pin(a_retry_of_an_awaiting_step_handed_back_is_walked_by_the_adopter(harness))
        }
        "a_group_retry_handed_back_is_walked_by_the_adopter" => {
            Box::pin(a_group_retry_handed_back_is_walked_by_the_adopter(harness))
        }
        "a_retry_past_the_budget_handed_back_is_walked_not_reparked" => Box::pin(
            a_retry_past_the_budget_handed_back_is_walked_not_reparked(harness),
        ),
        "a_handed_back_run_on_a_changed_graph_parks_with_the_topology_note" => {
            Box::pin(a_handed_back_run_on_a_changed_graph_parks_with_the_topology_note(harness))
        }
        "a_hand_back_writes_no_step_past_the_window" => {
            Box::pin(a_hand_back_writes_no_step_past_the_window(harness))
        }
        _ => return None,
    })
}

/// MOD-26 milestone 1's cases, in a frame of their own for [`hand_back_case`]'s reason (blueprint
/// F-23): each arm's future is boxed before it is polled, so none of them adds a slot to the
/// frames the other cases run beneath.
fn persona_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_persona_bound_phase_prompt_carries_the_persona_section" => Box::pin(
            a_persona_bound_phase_prompt_carries_the_persona_section(harness),
        ),
        "a_persona_edit_after_start_run_does_not_reach_the_run" => Box::pin(
            a_persona_edit_after_start_run_does_not_reach_the_run(harness),
        ),
        "the_judge_step_runs_without_a_persona" => {
            Box::pin(the_judge_step_runs_without_a_persona(harness))
        }
        "a_persona_without_command_run_drops_the_command_queue_section" => {
            Box::pin(a_persona_without_command_run_drops_the_command_queue_section(harness))
        }
        "a_persona_run_leaves_the_agent_row_untouched" => {
            Box::pin(a_persona_run_leaves_the_agent_row_untouched(harness))
        }
        _ => return None,
    })
}

/// MOD-163 M2's cases, in a frame of their own for [`hand_back_case`]'s reason.
fn memory_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_memory_entry_reaches_every_phase_prompt_of_its_project" => Box::pin(
            a_memory_entry_reaches_every_phase_prompt_of_its_project(harness),
        ),
        "closed_memory_entries_never_reach_a_prompt" => {
            Box::pin(closed_memory_entries_never_reach_a_prompt(harness))
        }
        "a_memory_edit_after_start_run_does_not_reach_the_run" => Box::pin(
            a_memory_edit_after_start_run_does_not_reach_the_run(harness),
        ),
        "fan_out_siblings_carry_byte_identical_memory_sections" => Box::pin(
            fan_out_siblings_carry_byte_identical_memory_sections(harness),
        ),
        "a_snapshot_without_memory_resumes_with_no_memory_section" => Box::pin(
            a_snapshot_without_memory_resumes_with_no_memory_section(harness),
        ),
        "a_project_without_memory_writes_no_memory_row" => {
            Box::pin(a_project_without_memory_writes_no_memory_row(harness))
        }
        _ => return None,
    })
}

/// MOD-164 T6's cases, in a frame of their own for [`hand_back_case`]'s reason.
fn capture_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_clean_run_writes_no_capture_row" => Box::pin(a_clean_run_writes_no_capture_row(harness)),
        "a_retried_run_captures_an_entry_with_provenance" => {
            Box::pin(a_retried_run_captures_an_entry_with_provenance(harness))
        }
        "a_capture_without_a_light_model_is_skipped_on_its_row" => Box::pin(
            a_capture_without_a_light_model_is_skipped_on_its_row(harness),
        ),
        "capture_off_writes_no_row" => Box::pin(capture_off_writes_no_row(harness)),
        "a_failed_capture_leaves_the_run_done" => {
            Box::pin(a_failed_capture_leaves_the_run_done(harness))
        }
        "a_failed_run_still_captures_and_stays_failed" => {
            Box::pin(a_failed_run_still_captures_and_stays_failed(harness))
        }
        "a_cancelled_run_never_captures" => Box::pin(a_cancelled_run_never_captures(harness)),
        "a_cancel_during_capture_cancels_the_capture_row" => {
            Box::pin(a_cancel_during_capture_cancels_the_capture_row(harness))
        }
        "a_capture_citing_text_not_in_the_pack_writes_nothing" => Box::pin(
            a_capture_citing_text_not_in_the_pack_writes_nothing(harness),
        ),
        "a_person_entry_on_the_subject_is_kept_and_noted" => {
            Box::pin(a_person_entry_on_the_subject_is_kept_and_noted(harness))
        }
        "a_crash_during_capture_interrupts_it_and_finishes_the_run" => Box::pin(
            a_crash_during_capture_interrupts_it_and_finishes_the_run(harness),
        ),
        "an_older_snapshot_without_capture_never_captures" => {
            Box::pin(an_older_snapshot_without_capture_never_captures(harness))
        }
        "a_capture_after_a_walk_cut_still_finishes_the_run" => {
            Box::pin(a_capture_after_a_walk_cut_still_finishes_the_run(harness))
        }
        "a_sibling_ending_during_a_live_capture_leaves_it_be" => {
            Box::pin(a_sibling_ending_during_a_live_capture_leaves_it_be(harness))
        }
        "a_live_capture_admits_nothing_new" => Box::pin(a_live_capture_admits_nothing_new(harness)),
        "a_capture_pins_paths_at_the_runs_newest_commit" => {
            Box::pin(a_capture_pins_paths_at_the_runs_newest_commit(harness))
        }
        "a_capture_drops_missing_paths_and_pins_none_when_none_survive" => {
            Box::pin(a_capture_drops_missing_paths_and_pins_none_when_none_survive(harness))
        }
        "a_capture_stamps_only_requirements_the_item_cites" => {
            Box::pin(a_capture_stamps_only_requirements_the_item_cites(harness))
        }
        "a_capture_without_commits_writes_no_pin" => {
            Box::pin(a_capture_without_commits_writes_no_pin(harness))
        }
        "a_capture_pins_the_repo_that_keeps_the_most_paths" => {
            Box::pin(a_capture_pins_the_repo_that_keeps_the_most_paths(harness))
        }
        "a_capture_whose_paths_lookup_fails_writes_no_pin" => {
            Box::pin(a_capture_whose_paths_lookup_fails_writes_no_pin(harness))
        }
        "a_capture_whose_pin_is_refused_writes_the_entry_unpinned" => Box::pin(
            a_capture_whose_pin_is_refused_writes_the_entry_unpinned(harness),
        ),
        _ => return None,
    })
}

/// MOD-166 M2 T4's cases, in a frame of their own for [`hand_back_case`]'s reason.
fn revalidate_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_pin_suspect_entry_is_reconfirmed_and_a_run_entry_retired" => Box::pin(
            a_pin_suspect_entry_is_reconfirmed_and_a_run_entry_retired(harness),
        ),
        "a_requirement_suspect_entry_is_amended_and_the_old_one_superseded" => {
            Box::pin(a_requirement_suspect_entry_is_amended_and_the_old_one_superseded(harness))
        }
        "a_persons_suspect_entry_answered_retire_stays_suspect_with_the_note" => {
            Box::pin(a_persons_suspect_entry_answered_retire_stays_suspect_with_the_note(harness))
        }
        "a_trusted_run_entry_answered_retire_or_amend_stays_suspect" => Box::pin(
            a_trusted_run_entry_answered_retire_or_amend_stays_suspect(harness),
        ),
        "no_suspect_entry_writes_no_revalidate_row" => {
            Box::pin(no_suspect_entry_writes_no_revalidate_row(harness))
        }
        "revalidation_without_a_light_model_is_skipped_on_its_row" => Box::pin(
            revalidation_without_a_light_model_is_skipped_on_its_row(harness),
        ),
        "a_malformed_revalidation_answer_fails_the_row_and_the_run_ends_done" => {
            Box::pin(a_malformed_revalidation_answer_fails_the_row_and_the_run_ends_done(harness))
        }
        "a_cancelled_run_never_revalidates" => Box::pin(a_cancelled_run_never_revalidates(harness)),
        "a_cancel_during_revalidation_cancels_the_revalidate_row" => Box::pin(
            a_cancel_during_revalidation_cancels_the_revalidate_row(harness),
        ),
        "a_crash_during_revalidation_interrupts_it_and_finishes_the_run" => {
            Box::pin(a_crash_during_revalidation_interrupts_it_and_finishes_the_run(harness))
        }
        "an_amend_over_an_entry_a_person_moved_is_skipped" => {
            Box::pin(an_amend_over_an_entry_a_person_moved_is_skipped(harness))
        }
        "a_declined_entry_is_not_offered_at_the_next_run_end" => {
            Box::pin(a_declined_entry_is_not_offered_at_the_next_run_end(harness))
        }
        "a_reconfirm_keeps_the_pin_unless_the_model_saw_its_whole_diff" => {
            Box::pin(a_reconfirm_keeps_the_pin_unless_the_model_saw_its_whole_diff(harness))
        }
        "a_pin_diff_the_pack_cut_keeps_the_pin" => {
            Box::pin(a_pin_diff_the_pack_cut_keeps_the_pin(harness))
        }
        "a_pinned_path_gone_at_the_head_keeps_the_pin_and_a_whole_diff_moves_it" => Box::pin(
            a_pinned_path_gone_at_the_head_keeps_the_pin_and_a_whole_diff_moves_it(harness),
        ),
        "an_amend_over_an_entry_a_person_retired_is_not_recreated" => Box::pin(
            an_amend_over_an_entry_a_person_retired_is_not_recreated(harness),
        ),
        "an_amend_over_an_entry_another_run_reconfirmed_does_not_supersede_it" => {
            Box::pin(an_amend_over_an_entry_another_run_reconfirmed_does_not_supersede_it(harness))
        }
        "an_entry_the_turn_left_unanswered_is_declined_and_not_offered_again" => {
            Box::pin(an_entry_the_turn_left_unanswered_is_declined_and_not_offered_again(harness))
        }
        "an_entry_too_large_to_revalidate_is_declined_and_the_others_judged" => {
            Box::pin(an_entry_too_large_to_revalidate_is_declined_and_the_others_judged(harness))
        }
        _ => return None,
    })
}

/// MOD-37's cases, in a frame of their own for [`hand_back_case`]'s reason.
fn hardening_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_promoted_shared_serialized_step_keeps_other_runs_off_its_repo" => {
            Box::pin(a_promoted_shared_serialized_step_keeps_other_runs_off_its_repo(harness))
        }
        _ => return None,
    })
}

/// MOD-73's case, in a frame of its own for [`hand_back_case`]'s reason.
fn input_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_gate_edit_is_what_the_next_phase_reads" => {
            Box::pin(a_gate_edit_is_what_the_next_phase_reads(harness))
        }
        _ => return None,
    })
}

/// [`case`] for MOD-11 T8's six (plan D16, D17), boxed for [`case`]'s reason.
fn command_queue_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_single_fan_out_fan_out_only_step_has_no_command_queue_section" => {
            Box::pin(a_single_fan_out_fan_out_only_step_has_no_command_queue_section(harness))
        }
        "a_fan_out_two_step_has_it" => Box::pin(a_fan_out_two_step_has_it(harness)),
        "a_heavy_build_item_has_it" => Box::pin(a_heavy_build_item_has_it(harness)),
        "a_persona_less_exposed_step_gets_the_denials_first" => {
            Box::pin(a_persona_less_exposed_step_gets_the_denials_first(harness))
        }
        "a_persona_step_gets_the_denials_first_too" => {
            Box::pin(a_persona_step_gets_the_denials_first_too(harness))
        }
        "judges_never_get_command_run" => Box::pin(judges_never_get_command_run(harness)),
        _ => return None,
    })
}

/// MOD-12 M1's three (ANA-2 criteria 23, 24), boxed for [`case`]'s reason.
fn auto_mode_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "auto_mode_skips_soft_gates" => Box::pin(auto_mode_skips_soft_gates(harness)),
        "auto_mode_parks_at_a_hard_gate" => Box::pin(auto_mode_parks_at_a_hard_gate(harness)),
        "a_manual_snapshot_keeps_its_gates" => Box::pin(a_manual_snapshot_keeps_its_gates(harness)),
        "auto_mode_stops_at_the_close_out_row" => {
            Box::pin(auto_mode_stops_at_the_close_out_row(harness))
        }
        _ => return None,
    })
}

/// MOD-12 M2's five (plan D5, D6, and review R1's M1), boxed for [`case`]'s reason.
fn spend_guard_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_batch_at_its_cap_starts_no_attempt" => {
            Box::pin(a_batch_at_its_cap_starts_no_attempt(harness))
        }
        "a_batch_run_session_is_capped_at_the_batch_remainder" => Box::pin(
            a_batch_run_session_is_capped_at_the_batch_remainder(harness),
        ),
        "a_manual_run_ignores_batch_figures" => {
            Box::pin(a_manual_run_ignores_batch_figures(harness))
        }
        "the_run_cap_spans_steps" => Box::pin(the_run_cap_spans_steps(harness)),
        "a_lowered_live_run_cap_does_not_cut_a_snapshotted_run" => Box::pin(
            a_lowered_live_run_cap_does_not_cut_a_snapshotted_run(harness),
        ),
        _ => return None,
    })
}

/// MOD-138 M1's six pinned-resume cases (plan D5), boxed for [`case`]'s reason.
fn pinned_resume_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_v2_run_walks_on_after_a_live_edit" => {
            Box::pin(a_v2_run_walks_on_after_a_live_edit(harness))
        }
        "a_running_v2_run_walks_on_after_a_live_edit" => {
            Box::pin(a_running_v2_run_walks_on_after_a_live_edit(harness))
        }
        "a_handed_back_v2_run_on_a_changed_graph_walks_on" => {
            Box::pin(a_handed_back_v2_run_on_a_changed_graph_walks_on(harness))
        }
        "a_tampered_v2_snapshot_parks_with_both_digests" => {
            Box::pin(a_tampered_v2_snapshot_parks_with_both_digests(harness))
        }
        "a_v1_run_whose_live_graph_gained_a_non_default_edge_walks_on" => {
            Box::pin(a_v1_run_whose_live_graph_gained_a_non_default_edge_walks_on(harness))
        }
        "a_v1_run_on_a_refused_graph_whose_phases_changed_parks" => Box::pin(
            a_v1_run_on_a_refused_graph_whose_phases_changed_parks(harness),
        ),
        _ => return None,
    })
}

/// MOD-144's three, boxed for [`case`]'s reason.
fn item_state_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_queued_cancel_writes_no_item" => Box::pin(a_queued_cancel_writes_no_item(harness)),
        "a_stopped_run_holds_its_item" => Box::pin(a_stopped_run_holds_its_item(harness)),
        "a_rework_run_on_a_finished_item_is_admitted" => {
            Box::pin(a_rework_run_on_a_finished_item_is_admitted(harness))
        }
        _ => return None,
    })
}

/// MOD-138 M2 T4's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
fn graph_walker_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "a_changes_requested_edge_loops_a_node_not_named_review" => Box::pin(
            a_changes_requested_edge_loops_a_node_not_named_review(harness),
        ),
        "a_review_with_no_changes_requested_edge_passes_unread" => Box::pin(
            a_review_with_no_changes_requested_edge_passes_unread(harness),
        ),
        "a_fails_edge_loops_and_retires_its_region" => {
            Box::pin(a_fails_edge_loops_and_retires_its_region(harness))
        }
        "a_human_reject_of_a_fails_node_loops" => {
            Box::pin(a_human_reject_of_a_fails_node_loops(harness))
        }
        "a_fails_loop_cut_short_is_replayed_by_settle_failed" => {
            Box::pin(a_fails_loop_cut_short_is_replayed_by_settle_failed(harness))
        }
        "a_spent_fails_loop_escalates" => Box::pin(a_spent_fails_loop_escalates(harness)),
        "a_loop_on_a_diamond_retires_only_its_region" => {
            Box::pin(a_loop_on_a_diamond_retires_only_its_region(harness))
        }
        "an_edge_loop_without_progress_escalates" => {
            Box::pin(an_edge_loop_without_progress_escalates(harness))
        }
        "a_graph_with_authored_edges_resolves" => {
            Box::pin(a_graph_with_authored_edges_resolves(harness))
        }
        _ => return None,
    })
}

/// MOD-138 M2 T5's cases, in a frame of their own (each arm boxed, the stack rule of [`case`]).
fn branch_case<'a, H: CaseHarness>(
    name: &str,
    harness: &'a H,
) -> Option<Pin<Box<dyn Future<Output = ()> + 'a>>> {
    Some(match name {
        "each_if_predicate_decides_from_its_facts" => {
            Box::pin(each_if_predicate_decides_from_its_facts(harness))
        }
        "a_declined_if_branch_is_skipped_and_the_join_runs" => {
            Box::pin(a_declined_if_branch_is_skipped_and_the_join_runs(harness))
        }
        "an_undecided_branch_parks_on_an_isolator_error_and_unblock_resumes_it" => {
            Box::pin(an_undecided_branch_parks_on_an_isolator_error_and_unblock_resumes_it(harness))
        }
        "a_forward_asks_you_approved_runs_its_target" => {
            Box::pin(a_forward_asks_you_approved_runs_its_target(harness))
        }
        "a_forward_asks_you_rejected_skips_its_target_and_lands_the_work" => {
            Box::pin(a_forward_asks_you_rejected_skips_its_target_and_lands_the_work(harness))
        }
        "auto_mode_never_downgrades_an_asks_you_stop" => {
            Box::pin(auto_mode_never_downgrades_an_asks_you_stop(harness))
        }
        "a_back_asks_you_approved_loops" => Box::pin(a_back_asks_you_approved_loops(harness)),
        "a_crash_between_an_asks_you_approve_and_its_loop_is_replayed" => {
            Box::pin(a_crash_between_an_asks_you_approve_and_its_loop_is_replayed(harness))
        }
        "a_spent_back_asks_you_escalates_and_approve_walks_on" => Box::pin(
            a_spent_back_asks_you_escalates_and_approve_walks_on(harness),
        ),
        "a_branch_decision_is_read_from_its_row_after_a_restart" => Box::pin(
            a_branch_decision_is_read_from_its_row_after_a_restart(harness),
        ),
        "accepting_an_artifact_on_an_asks_you_node_declines_its_edges" => {
            Box::pin(accepting_an_artifact_on_an_asks_you_node_declines_its_edges(harness))
        }
        "a_reject_on_a_verdict_reading_asks_you_node_loops" => {
            Box::pin(a_reject_on_a_verdict_reading_asks_you_node_loops(harness))
        }
        "a_reject_of_a_failed_park_on_an_asks_you_node_ends_the_run" => Box::pin(
            a_reject_of_a_failed_park_on_an_asks_you_node_ends_the_run(harness),
        ),
        _ => return None,
    })
}

/// MOD-144 (ANA-35 §7.1): cancelling the seeded `queued` `RUN_2` writes no item row. The item was
/// stored `open` all along and read `queued` from its run; the cancelled run is skipped by the
/// latest-run rule, so it reads `open` again and a new `StartRun` is admitted.
async fn a_queued_cancel_writes_no_item<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    let before = item_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        before.status,
        Status::Open,
        "the fixture stores `FEAT-3` open"
    );
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::Queued,
        "and it reads its queued `RUN_2`"
    );

    let outcome = orch
        .dispatch(Command::CancelRun { run: ids::RUN_2 })
        .await
        .expect("a queued run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { ref rest } if rest.run == RunStatus::Cancelled),
        "{outcome:?}"
    );
    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await,
        before,
        "the cancel wrote no item row"
    );
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::Open,
        "the cancelled run is skipped"
    );

    let (_, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval, "the item is free");
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::NeedsYou);
}

/// MOD-144 (Δ1, Δ2; MOD-125): a `stopped` run is live. Its item reads `stopped`, and every verb
/// that needs the item free refuses: `StartRun` with `startable`'s sentence and no note, `Unblock`
/// naming the walking run, `CloseOut` naming the live run. Nothing blocks the item.
async fn a_stopped_run_holds_its_item<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (run, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    // MOD-125's stop, by hand: the parked run back to `running`, then `stopped`.
    let now = orch.clock().now();
    for (from, to) in [
        (RunStatus::AwaitingApproval, RunStatus::Running),
        (RunStatus::Running, RunStatus::Stopped),
    ] {
        assert!(
            orch.store()
                .transition_run(run, from, to, now)
                .await
                .expect("MemStore takes the move"),
            "the run was `{from}`"
        );
    }
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Stopped);
    let notes = notes_of(&orch, ids::HTUI_FEAT_3).await.len();

    let refused = orch
        .dispatch(Command::StartRun {
            item: ids::HTUI_FEAT_3,
            mode: RunMode::Manual,
            repo_scope: None,
            workspace: None,
            on: None,
        })
        .await
        .expect_err("a stopped run is live");
    assert!(
        matches!(&refused, EngineError::Store(StoreError::Constraint(sentence))
            if *sentence == htui_core::store::not_startable("FEAT-3", ItemState::Stopped)),
        "{refused}"
    );

    let refused = orch
        .dispatch(Command::Unblock {
            item: ids::HTUI_FEAT_3,
        })
        .await
        .expect_err("a stopped run is resumed, not unblocked");
    assert!(
        matches!(&refused, EngineError::NotBlocked { state: ItemState::Stopped, why, .. }
            if *why == crate::command::run_is_walking(run, RunStatus::Stopped)),
        "{refused}"
    );

    let refused = orch
        .dispatch(Command::CloseOut {
            item: ids::HTUI_FEAT_3,
            resolution: Resolution::Withdrawn,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await
        .expect_err("a live run");
    assert!(
        matches!(
            refused,
            EngineError::RunStatus {
                run: live,
                status: RunStatus::Stopped,
                ..
            } if live == run
        ),
        "{refused}"
    );

    assert_eq!(
        item_of(&orch, ids::HTUI_FEAT_3).await.status,
        Status::Open,
        "no refusal blocked the item"
    );
    assert_eq!(
        notes_of(&orch, ids::HTUI_FEAT_3).await.len(),
        notes,
        "no refusal wrote a note (D98)"
    );
    assert_eq!(run_of(&orch, run).await.status, RunStatus::Stopped);
}

/// MOD-144 (ANA-35 §7.1): a finished item admits a rework run, which is then the latest graph run
/// (`needs you` at its first gate). Cancelling it leaves the item finished — the cancelled run is
/// skipped — and close-out takes `done`.
async fn a_rework_run_on_a_finished_item_is_admitted<H: CaseHarness>(harness: &H) {
    let orch = harness.fresh();
    free_feat_3(&orch).await;
    let (first, _) = start(&orch, ids::HTUI_FEAT_3).await;
    approve(&orch, first, 4).await;
    assert_eq!(run_of(&orch, first).await.status, RunStatus::Done);
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Done);

    orch.clock().advance(TimeDelta::seconds(1));
    let (rework, rest) = start(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(rest.run, RunStatus::AwaitingApproval);
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::NeedsYou,
        "the rework run is the latest graph run"
    );

    let outcome = orch
        .dispatch(Command::CancelRun { run: rework })
        .await
        .expect("a parked run is cancellable");
    assert!(
        matches!(outcome, CommandOutcome::Cancelled { ref rest } if rest.run == RunStatus::Cancelled),
        "{outcome:?}"
    );
    assert_eq!(
        state_of(&orch, ids::HTUI_FEAT_3).await,
        ItemState::Done,
        "the cancelled rework is skipped: the item reads its finished run"
    );

    let outcome = orch
        .dispatch(Command::CloseOut {
            item: ids::HTUI_FEAT_3,
            resolution: Resolution::Done,
            names: None,
            reconfirm: Vec::new(),
            follow_ups: Vec::new(),
        })
        .await
        .expect("a finished item closes `done`");
    assert!(
        matches!(outcome, CommandOutcome::ClosedOut { item, .. } if item == ids::HTUI_FEAT_3),
        "{outcome:?}"
    );
    let item = item_of(&orch, ids::HTUI_FEAT_3).await;
    assert_eq!(
        (item.status, item.resolution),
        (Status::Closed, Some(Resolution::Done))
    );
    assert!(item.closed_at.is_some(), "close-out stamps `closed_at`");
    assert_eq!(state_of(&orch, ids::HTUI_FEAT_3).await, ItemState::Closed);
}

/// One entry [`seed_entries`] writes as an earlier run's capture.
struct Seed<'a> {
    subject: &'a str,
    /// The pin the entry is written with: the repo and its paths, at [`REVALIDATE_PINNED`].
    pin: Option<(RepoId, &'a [&'a str])>,
    /// The requirement keys the entry is stamped with (the seed run's item cites `R-STO-1`).
    keys: &'a [&'a str],
}

/// One round of [`each_if_predicate_decides_from_its_facts`]: the facts, then each of `prd`'s
/// three `if` edges with the decision it must get.
struct Round {
    why: &'static str,
    /// The changed paths in the primary repo `htui`; `None` leaves the isolator unscripted.
    paths: Option<(&'static [&'static str], bool)>,
    /// `prd` runs a `verify_command` that passes; else it has none (`verify_outcome` `NULL`).
    verify: bool,
    edges: [(&'static str, serde_json::Value, bool); 3],
}

/// The decorator a placed session is given; nothing in these cases spawns through it.
#[derive(Debug)]
struct PlaceDecorator;

/// The snapshots double: every request logged, a refusal for a directory ending in one of
/// [`PlaceSnapshots::refuse`]'s suffixes, else a path under [`SNAPSHOT_ROOT`].
#[derive(Debug, Default)]
struct PlaceSnapshots {
    asked: std::sync::Mutex<Vec<String>>,
    refused: std::sync::Mutex<Vec<String>>,
}

/// A driven run's place for these cases (P35): a **second** isolator and verifier, the snapshots
/// double, and a session over [`PlaceDecorator`] with a relay and a mounted directory.
struct PlaceParts {
    isolator: Arc<FakeIsolator>,
    verifier: Arc<FakeVerifier>,
    snapshots: Arc<PlaceSnapshots>,
    decorator: Arc<dyn htui_agent::placement::LaunchDecorator>,
    mcp_dir: htui_agent::placement::MountedDir,
}

#[cfg(test)]
mod tests;

/// Fan-out paths no [`CASES`] entry reaches: a candidate's own errors once live (plan D48, D78),
/// a group whose one prompt is missing an input (D76), the judge prompt's dropped candidate (D53),
/// the crash leftovers `Select` and `Fan` resume from (D59), the judge failures criteria 8-10 do
/// not name (D51, D52), the winner's siblings (D54(d)) and the `shared_serialized` park note.
///
/// Unit tests rather than cases: several seed a crash's rows straight into the store, which is a
/// `MemStore` write no transport-neutral binding promises.
#[cfg(test)]
mod fanout_paths;

/// Recovery paths no [`CASES`] entry reaches: an isolator that refuses the reset of a clean tree
/// (plan D93, D99, blueprint A-6), a candidate whose artefacts all landed (plan D95, M4 D48) and
/// an exhausted part whose pending sibling recovery cuts.
///
/// Unit tests rather than cases: each seeds rows or scripts the fake isolator's answer, which no
/// transport-neutral binding promises.
#[cfg(test)]
mod recovery_paths;

/// MOD-138 M3 T3: engine paths around concurrency no [`CASES`] entry reaches.
#[cfg(test)]
mod concurrency_paths;

mod basics;
mod candidates;
mod concurrency;
mod divided;
mod driven;
mod folders;
mod graph_walker;
mod guards;
mod hand_back;
mod integrate;
mod memory_capture;
mod placement;
mod recovery;
mod revalidate;
mod stops;
use basics::*;
use candidates::*;
use concurrency::*;
use divided::*;
use driven::*;
use folders::*;
use graph_walker::*;
use guards::*;
use hand_back::*;
use integrate::*;
use memory_capture::*;
use placement::*;
use recovery::*;
use revalidate::*;
use stops::*;
