//! The run runtime (MOD-4 milestone 6, plan D153; MOD-41 plan D6, D7): every command on a task of
//! its own, serialised per run, supervised, swept.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, PoisonError};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use htui_agent::AgentSettings;
use htui_agent::docker::cli::DockerCli;
use htui_agent::driver::{AgentDriver, PermissionPolicy};
use htui_agent::error::DriverError;
use htui_agent::probe::ProbeEnv;
use htui_agent::record::{Control, Signal};
use htui_agent::registry::DriverFactory;
use htui_agent::ssh::cli::SshCli;
use htui_core::freshness::MEMORY_SWEEP_EVERY;
use htui_core::model::{
    AgentId, AgentSummary, BatchId, BatchStop, BoxId, BoxInfo, BoxProfile, CancelRequest, CapError,
    CollectConsent, ENROLLED_BUNDLE_CAP, Executor, ItemId, ProjectCaps, ProjectId, RepoId, Run,
    RunCommandId, RunCommandStatus, RunId, RunKind, RunStatus, SnapshotCandidate, StopMode, UserId,
    WorkspaceId, admission_limit, admission_order, batch_budget, free_slots, min_budget_micros,
};
use htui_core::prompt::settings::resolve_memory_suspect_retire_days;
use htui_core::scrub::MinimalScrubber;
use htui_core::secret::SecretSource;
use htui_core::store::{Result as StoreResult, StoreError};
use htui_orch::components::ComponentOps;
use htui_orch::freshness::{
    GitPinProbe, PinCheck, PinCheckout, PinFuture, PinMemo, PinProbe, ProjectSweep, SweepReport,
};
use htui_orch::isolate::git::Cli;
use htui_orch::kill_point::{KillPoint, Site};
use htui_orch::target::docker::{DockerProgram, ProductionTargets, production_targets};
use htui_orch::target::enrolled::{EnrolledParts, enrolled_targets};
use htui_orch::target::kinds::KindTargets;
use htui_orch::target::ops::TargetOps;
use htui_orch::target::ssh::{SshProductionHost, SshProductionTargets, SshProgram};
use htui_orch::tools::ToolHost;
use htui_orch::{
    Adopted, Clock, Command, CommandOutcome, DeadWalks, DriverFor, Engine, EngineError,
    EngineParts, FirstCandidate, GixIsolator, Isolator, IsolatorConfig, LeaseTimes, Next,
    OpeningPath, RepoCheckout, ResolveError, Rest, Resume, RunFence, RunSecrets, SessionKey,
    ShellVerifier, SystemClock, Tails, UnblockCase, Verifier, cleanup_enabled,
};
use htui_store::{DATABASE_UNREACHABLE, identity};
use serde_json::Value;
use tokio::sync::{Notify, OwnedMutexGuard, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::address::{
    ChatEnd, Promoted, Publish as _, Publisher, ReplySink, RunReply, RunRequest, RunServed,
};
use crate::graphs::HostGraphs;
use crate::views::{
    FrameKind, LiveChats, OrchReply, OrchRequest, ProgressSink, RefusedDriver, RunFrame,
    StepAuthor, Via, actions, chat_free, moves_the_run,
};

// ---------------------------------------------------------------------------------------------
// The runtime
// ---------------------------------------------------------------------------------------------

mod coordinator;

/// MOD-136 M3 S9: what the production run starter answers once the session moved to another
/// database (`SetDsn`): it enqueues nothing on the database the session left.
pub const STARTER_SERVER_MOVED: &str =
    "htui moved to another database since it started: restart htui to let a coordinator start runs";

/// Blueprint D202 (R-39): a `StartRun` found the repo map changed while a walk of this process
/// is live, so the isolator cannot be rebuilt under it.
pub const REPOS_MOVED: &str =
    "a repo was added or moved since the first run; wait for the live runs to rest (R-39)";

/// Which process a runtime is (MOD-41 I-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    /// The TUI's runtime.
    #[default]
    Tui,
    /// `htui worker`'s.
    Worker,
}

impl Role {
    /// I-1: whether this role claims, adopts and sweeps on a box whose executor is `executor`.
    /// [`Executor::Other`] is neither role's (fail closed, plan D9).
    #[must_use]
    pub const fn executes(self, executor: &Executor) -> bool {
        matches!(
            (self, executor),
            (Self::Tui, Executor::Tui) | (Self::Worker, Executor::Worker)
        )
    }

    /// Plan D12: the TUI hands a command's tail back on a `worker` box; everything else walks.
    #[must_use]
    pub const fn tails(self, executor: &Executor) -> Tails {
        if matches!((self, executor), (Self::Tui, Executor::Worker)) {
            Tails::HandBack
        } else {
            Tails::Walk
        }
    }
}

/// Plan D9: the refusal of `R` and the walking commands on a box whose executor this build does
/// not know.
#[must_use]
pub fn unknown_executor(executor: &Executor) -> String {
    format!(
        "box executor `{executor}` is not known to htui {}",
        htui_store::HTUI_VERSION
    )
}

/// MOD-42 plan D12 step 6: a cancel this process cannot apply now; the run's executor does.
pub const CANCEL_REQUESTED: &str = "cancel requested: the run's executor applies it";
/// The same, when a cancel of the run was already pending.
pub const CANCEL_ALREADY_REQUESTED: &str =
    "a cancel is already requested: the run's executor applies it";

/// MOD-125 M2 D7: a walking command on a run whose workspace is stopped.
#[must_use]
pub fn workspace_is_stopped(slug: &str) -> String {
    format!("workspace `{slug}` is stopped: resume it first")
}

/// MOD-125 M2 R1 (review L-3): a walking command whose run row could not be read, so whether its
/// workspace is stopped is unknown; the check fails closed.
pub const RUN_UNREADABLE: &str = "the run could not be read: try again";

/// MOD-42 OQ-3: `p` on a step the box's worker walks. Promotion hands a live session to this
/// TUI's chat, which cannot cross processes.
#[must_use]
pub fn promote_needs_the_walker(run: RunId) -> String {
    format!(
        "the worker on this box is walking run {run}; a live step is promoted only by the process that walks it"
    )
}

/// MOD-42 plan D11, B-19: the window a graceful preempt gives a session's cancel.
pub const CANCEL_GRACE: Duration = Duration::from_secs(2);

/// MOD-42 plan D11: how long past its grace a cancel's preempt waits for the walk to end.
const CANCEL_SLACK: Duration = Duration::from_secs(1);

/// MOD-125 M2 D2: how long past its grace a stop's preempt waits before the token drops the
/// walk. After the driver's grace the relay still kills and reaps the agent, settles its
/// permission rows, flushes its recorder, syncs the step and finishes; a drop mid-flush loses rows
/// whose `seq` was taken (`relay.rs:758-760`). The wait ends as soon as the walk does, so a quick
/// stop costs nothing.
pub const STOP_SLACK: Duration = Duration::from_secs(5);

/// OQ-6: the first delay before a run whose resume failed is resumed again.
const BACKOFF_FIRST: Duration = Duration::from_secs(5);
/// OQ-6: the delay stops doubling here.
const BACKOFF_MAX: Duration = Duration::from_secs(300);

/// OQ-6, blueprint B-10: when a run whose resume keeps failing may be resumed again, and the delay
/// that got it there.
#[derive(Debug, Clone, Copy)]
struct Backoff {
    due: tokio::time::Instant,
    delay: Duration,
}

/// OQ-6: a resume that failed to resolve the live graph for a reason other than the store
/// (`NoGraph`, `NoTemplate`, `NoAgentRow`, `EmptyScopeWithPrimary`, …; the refusals the resume
/// handles itself are `resume_window`'s) is retried later, not at every poll. So is one whose
/// components were out of reach (MOD-117 M3 R-D2: the docker daemon, the keyring, Infisical):
/// the run stays `running` and the back-off tries again.
fn backs_off(err: &EngineError) -> bool {
    match err {
        EngineError::Resolve(resolve) => !matches!(resolve, ResolveError::Store(_)),
        EngineError::ComponentsUnavailable { .. } => true,
        _ => false,
    }
}

/// The `copy_max_total_bytes` a box with no `app_setting` for it copies up to: 20 GiB.
const DEFAULT_COPY_MAX_TOTAL_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// MOD-44 P32: the directory under `identity::config_root()` the production targets keep their
/// scratch in (bundles, quarantines, snapshots, each run's own directory).
const TARGETS_DIR: &str = "targets";

/// This process's environment, where the production targets look for their CLIs.
fn this_env() -> ProbeEnv {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
    ProbeEnv::host(cwd).without_versions()
}

/// MOD-44 P32: `docker` on this process's `PATH`, the production docker targets' CLI unless
/// [`RunRuntime::with_docker_cli`] gave one.
fn on_path() -> DockerProgram {
    DockerProgram::OnPath(this_env())
}

/// MOD-131 P29: `ssh` on this process's `PATH`, the production ssh targets' client unless
/// [`RunRuntime::with_ssh_cli`] gave one.
fn ssh_on_path() -> SshProgram {
    SshProgram::OnPath(this_env())
}

/// The isolator and verifier every engine of this process borrows (D156): injected, or built at
/// the first command from the box's repos.
enum Parts {
    Injected {
        isolator: Arc<dyn Isolator>,
        verifier: Arc<dyn Verifier>,
    },
    Production {
        scratch_root: Option<PathBuf>,
        built: tokio::sync::Mutex<Built>,
    },
}

impl core::fmt::Debug for Parts {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Injected { isolator, .. } => f
                .debug_struct("Injected")
                .field("isolator", isolator)
                .finish_non_exhaustive(),
            Self::Production { scratch_root, .. } => f
                .debug_struct("Production")
                .field("scratch_root", scratch_root)
                .finish_non_exhaustive(),
        }
    }
}

/// What the production parts were built from, and the parts.
#[derive(Default)]
struct Built {
    /// The [`Shared::server`] generation they belong to.
    server: u64,
    /// MOD-44 R1 C-H1: the store's `server_id` they were built for.
    server_id: String,
    repos: Option<BTreeMap<RepoId, RepoCheckout>>,
    isolator: Option<Arc<dyn Isolator>>,
    verifier: Option<Arc<dyn Verifier>>,
    /// MOD-44 P32, MOD-131 P29, M3 P44: this box's targets, built beside [`Self::isolator`] from
    /// the same repos and box: [`KindTargets`] over the docker side ([`production_targets`]), the
    /// ssh side and the ssh_docker side (both [`Self::ssh`]'s); `None` while an injected
    /// [`Shared::targets`] stands.
    targets: Option<Arc<dyn TargetOps>>,
    /// MOD-131 review O-M1, O-M2: this server's ssh side, built at the first build of the parts
    /// and kept across repo-map rebuilds, so the runs its hosts (ssh and, M3 P44, ssh_docker)
    /// opened or found survive them and each host's helper is read once; a server switch, which
    /// resets [`Built`], drops it.
    ssh: Option<SshProductionHost>,
    /// MOD-76 D4 (R-55): the stored `command_limits` [`Self::verifier`] was built from (`None`
    /// inside: no key).
    limits: Option<Box<StoredLimits>>,
}

/// The raw `command_limits` layers: the box row's value, then the app setting's.
type StoredLimits = (Option<Value>, Option<Value>);

/// What [`Shared::singletons`] answers: the isolator, the verifier, and the production
/// targets ([`Built::targets`]; `None` for injected parts, or while injected targets stand).
type Singletons = (
    Arc<dyn Isolator>,
    Arc<dyn Verifier>,
    Option<Arc<dyn TargetOps>>,
);

/// Everything the runtime's tasks share. `P` is where the runtime's answers go (MOD-41 plan D7).
struct Shared<P: ReplySink> {
    /// I-1: which process this runtime is.
    role: Role,
    /// Plan D14, OQ-5: whether a sweep claims the box's queued rows; off only through
    /// [`RunRuntime::without_claim_scan`].
    claim_scan: bool,
    parts: Parts,
    drivers: Arc<DriverFactory>,
    clock: Arc<dyn Clock>,
    author: Option<Arc<dyn StepAuthor>>,
    /// MOD-11 D11: htui's MCP host every engine of this runtime opens its leases on; closed by
    /// [`RunRuntime::shutdown`] (B-19).
    tools: Option<Arc<dyn ToolHost>>,
    /// MOD-132 M2 P3: the target operations every engine of this runtime prepares and collects a
    /// driven run through, injected ([`RunRuntime::with_targets`]); `None`, the production value,
    /// uses the targets the production parts build (MOD-44 P32, MOD-131 P29, [`Built::targets`]).
    targets: Option<Arc<dyn TargetOps>>,
    /// MOD-117 M3 D9: how every engine of this runtime brings a run's components up
    /// ([`RunRuntime::with_components`]); `None` refuses a run that has some.
    components: Option<Arc<dyn ComponentOps>>,
    /// MOD-44 P32: where the production docker targets find the docker CLI;
    /// `None`, the production value, looks for `docker` on this process's `PATH`.
    docker: Option<DockerProgram>,
    /// MOD-131 P29: where the production ssh and ssh_docker targets find the ssh client; `None`,
    /// the production value, looks for `ssh` on this process's `PATH`.
    ssh: Option<SshProgram>,
    /// MOD-131 P29: the helper the production ssh and ssh_docker targets upload to each target;
    /// `None`, the production value, is this process's own executable.
    ssh_helper: Option<PathBuf>,
    /// MOD-10 D15: the process's secret source, handed to every `Kit`'s `RunSecrets`; `None`
    /// refuses provider projects (`secrets_refused`) and leaves the rest untouched.
    secrets: Option<Arc<dyn SecretSource>>,
    owner: Uuid,
    dead_walks: Arc<DeadWalks>,
    publisher: Publisher<P>,
    events: mpsc::UnboundedSender<RunServed<P::Addr>>,
    tasks: StdMutex<Vec<Tracked>>,
    isolator_builds: AtomicUsize,
    /// MOD-76 review L-2: how many verifiers this process has built.
    verifier_builds: AtomicUsize,
    locks: RunLocks,
    walks: Walks,
    /// M5 D84: this process's runs a claim refused, by `queued_at`.
    queued: StdMutex<BTreeSet<(DateTime<Utc>, RunId)>>,
    /// How many tasks have ended: a refused `StartRun` compares it across its claim, so a walk
    /// that rested meanwhile and found the queue empty does not leave the run waiting (M5 D84).
    ended: AtomicU64,
    /// Which server the production parts are for; [`RunRuntime::forget_server`] moves it.
    server: AtomicU64,
    /// D190: the sweep period in milliseconds, the lease TTL until a test fixes it.
    sweep_every: AtomicU64,
    /// Whether [`RunRuntime::with_sweep_every`] fixed the period.
    sweep_fixed: bool,
    /// D190: one sweep at a time.
    sweeping: AtomicBool,
    /// MOD-12 D8: a sweep asked for while one ran; the running one sweeps once more before it ends.
    sweep_again: AtomicBool,
    /// MOD-12 review M2: the queue runner's last sweep failed at a store call
    /// ([`Shared::queue_read_failed`]).
    queue_failing: AtomicBool,
    /// MOD-12 M2 D4: the batch whose first spend stop was said at `info`; later stops of it are
    /// `debug` (M3's overlay surfaces them).
    batch_stop_noted: StdMutex<Option<BatchId>>,
    /// MOD-12 M2 D4: the batch under which a malformed project cap was warned; later ones of it
    /// are `debug`.
    bad_cap_noted: StdMutex<Option<BatchId>>,
    /// MOD-133 F2 L5: the integrate refusals noted on their items, `(batch, item, reason)`, of
    /// the current batch only ([`Shared::first_integrate_refusal`]).
    integrate_refused_noted: StdMutex<HashSet<(BatchId, ItemId, String)>>,
    /// I-1: the executor the last sweep read, so a change is logged once.
    last_executor: StdMutex<Option<Executor>>,
    /// OQ-6, blueprint B-10: the runs whose resume keeps failing (role [`Role::Worker`] only).
    backoff: StdMutex<HashMap<RunId, Backoff>>,
    /// MOD-42 plan D13: one command poll at a time.
    polling: AtomicBool,
    /// MOD-42 B-5: the run commands a task of this process is applying now, so the poll never
    /// applies a row the inline path (or an earlier tick) is still applying.
    applying: StdMutex<HashSet<RunCommandId>>,
    /// MOD-125 M2 D4: the runs a stop task of this process is settling, with the strongest mode
    /// asked so far. Not on `Walks::Parent`, which a preempt removes. Same or weaker mode: the
    /// poll does nothing; `forced` over `graceful`: the walk is dropped at once (escalation).
    stopping: StdMutex<HashMap<RunId, StopMode>>,
    /// MOD-125 M3 D8: the runs a resume task of this process walks, so a later poll that still
    /// lists one (its `stopped -> running` CAS not yet taken) spawns no second task of it.
    resuming: StdMutex<HashSet<RunId>>,
    /// MOD-143 S13: the runs a wake task of this process walks, [`Self::resuming`]'s twin for a
    /// `waiting` run whose `waiting -> running` CAS is not yet taken.
    waking: StdMutex<HashSet<RunId>>,
    /// MOD-24 D3 (B5): the live chats the last command poll was handed; the sweep's own cancels
    /// honour them as the poll does (D212). Always empty for the worker.
    last_live: StdMutex<LiveChats>,
    /// MOD-24 D3: notified whenever an `Applying` guard drops, so the sweep can await a row the
    /// poll is applying.
    applied: Notify,
    /// MOD-42 plan D11, B-19: the grace a graceful preempt gives a session's cancel.
    cancel_grace: Duration,
    /// MOD-166 D8: one memory freshness sweep at a time, on a task of its own, so a slow git
    /// never holds the next tick.
    memory_sweeping: AtomicBool,
    /// MOD-44 P33: one run-host sweep at a time ([`run_host_sweep`]), on a task of its own, so a
    /// slow docker never holds the next tick.
    run_host_sweeping: AtomicBool,
    /// MOD-44 R1 C-M2: the run-host arm's last `held()` failed ([`Shared::run_host_held_failed`]).
    run_host_failing: AtomicBool,
    /// MOD-166 D8: when the last memory sweep started, and the pins it found unchanged
    /// ([`PinMemo`]).
    memory_sweep: StdMutex<(Option<tokio::time::Instant>, PinMemo)>,
    /// MOD-166 D8: how often the memory sweep runs: [`MEMORY_SWEEP_EVERY`] unless
    /// [`RunRuntime::with_memory_sweep_every`] fixed it.
    memory_sweep_every: Duration,
    /// MOD-166 D8: the pin probe [`RunRuntime::with_pin_probe`] injected; `None`, the production
    /// value, builds a [`GitPinProbe`] over this box's checkouts at each memory sweep.
    pin_probe: Option<Arc<dyn PinProbe>>,
    /// MOD-136 M3 S4: htui's config root, under which each coordinator's working directory is
    /// (`htui_orch::coordinator::coordinator_dir`); `None` opens no checklist turn.
    coordinator_root: Option<PathBuf>,
    /// MOD-136 M3 S7: one checklist sweep at a time ([`coordinator::checklist_sweep`]), on a task
    /// of its own, so a turn that runs for minutes never holds the next tick.
    checklist_sweeping: AtomicBool,
}

/// MOD-12 M2 D4: whether `batch` is new to `noted`, recording it if so (once-per-batch logs).
fn first_of(noted: &StdMutex<Option<BatchId>>, batch: BatchId) -> bool {
    let mut noted = noted.lock().unwrap_or_else(PoisonError::into_inner);
    if *noted == Some(batch) {
        return false;
    }
    *noted = Some(batch);
    true
}

/// One task of the runtime, with the run it works on once it knows it.
#[derive(Debug)]
struct Tracked {
    tag: Arc<Tag>,
    handle: JoinHandle<()>,
}

/// The run (and item) a task works on, set as soon as the task knows them.
#[derive(Debug, Default)]
pub(crate) struct Tag {
    pub(crate) run: OnceLock<RunId>,
    pub(crate) item: OnceLock<ItemId>,
}

impl<P: ReplySink> Shared<P> {
    /// I-1: the box's executor as a sweep read it, logged once per change: at `info` for the
    /// worker, whose whole job it decides (OQ-2), at `debug` for the TUI.
    fn note_executor(&self, executor: &Executor) {
        let mut last = self
            .last_executor
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.as_ref() == Some(executor) {
            return;
        }
        *last = Some(executor.clone());
        let executes = self.role.executes(executor);
        match self.role {
            Role::Worker => {
                tracing::info!(%executor, executes, "this box's executor; the worker executes only on `worker`");
            }
            Role::Tui => {
                tracing::debug!(%executor, executes, "this box's executor; the TUI executes only on `tui`");
            }
        }
    }

    /// MOD-12 review M2: a store call of the queue runner (`admit`'s reads and prune, `drain`'s
    /// close) failed at `step`, so the sweep admits nothing. Warned on the first failure of a
    /// streak, at `debug` after it, so an outage neither hides at the default `info` filter nor
    /// warns every sweep. True when this failure started the streak.
    fn queue_read_failed(&self, step: &'static str, err: &StoreError) -> bool {
        let first = !self.queue_failing.swap(true, Ordering::SeqCst);
        if first {
            tracing::warn!(step, %err, "the queue runner's store call failed; the queue admits nothing until it succeeds");
        } else {
            tracing::debug!(step, %err, "the queue runner's store call failed again");
        }
        first
    }

    /// MOD-12 review M2: a sweep got past every store call of the queue runner; said once, at
    /// `info`, when it ends a streak of [`Shared::queue_read_failed`]. True when it did.
    fn queue_reads_ok(&self) -> bool {
        let ended = self.queue_failing.swap(false, Ordering::SeqCst);
        if ended {
            tracing::info!("the queue runner reads its store again");
        }
        ended
    }

    /// MOD-44 R1 C-M2: `targets.held()` failed, so a box with the docker CLI installed and no
    /// reachable daemon warns once per streak and logs later ticks at `debug`.
    fn run_host_held_failed(&self, why: &str) -> bool {
        let first = !self.run_host_failing.swap(true, Ordering::SeqCst);
        if first {
            tracing::warn!(%why, "listing the runs' places on this box's targets failed; nothing is released");
        } else {
            tracing::debug!(%why, "listing the runs' places on this box's targets failed again");
        }
        first
    }

    /// MOD-44 R1 C-M2: `targets.held()` answered again, ending a [`Self::run_host_held_failed`]
    /// streak.
    fn run_host_held_ok(&self) -> bool {
        let ended = self.run_host_failing.swap(false, Ordering::SeqCst);
        if ended {
            tracing::info!("this box's targets answer again");
        }
        ended
    }

    /// MOD-12 M2 D4: `item` was not admitted under `batch` for `stop`, the cap reached or what is
    /// left of it below `min_budget_for_new_attempt`; the message covers both and `stop` names
    /// which (review R1). The first stop of a batch is `info`; every later one `debug`. True when
    /// this one was the first.
    fn note_batch_stop(&self, batch: BatchId, item: ItemId, stop: &BatchStop) -> bool {
        let first = first_of(&self.batch_stop_noted, batch);
        if first {
            tracing::info!(%batch, %item, %stop, "the queue's batch admits no more under its spend cap");
        } else {
            tracing::debug!(%batch, %item, %stop, "the queue's batch admits no further entry");
        }
        first
    }

    /// MOD-12 M2 D4: `project`'s `settings` hold a malformed cap, so its entries fail closed.
    /// Warned once per batch, `debug` after. True when this one warned.
    fn note_bad_cap(&self, batch: BatchId, project: ProjectId, err: &CapError) -> bool {
        let first = first_of(&self.bad_cap_noted, batch);
        if first {
            tracing::warn!(%batch, %project, %err, "a project's queue cap is malformed; its entries are not admitted");
        } else {
            tracing::debug!(%batch, %project, %err, "a project's queue cap is still malformed");
        }
        first
    }

    /// MOD-133 F2 L5: whether `item`'s integrate refusal for `reason` is new under `batch`,
    /// recording it if so; the refusals of any other batch are forgotten, so a pause and a resume
    /// note again. True when the item is to be noted.
    fn first_integrate_refusal(&self, batch: BatchId, item: ItemId, reason: &str) -> bool {
        let mut noted = self
            .integrate_refused_noted
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        noted.retain(|(noted_batch, _, _)| *noted_batch == batch);
        noted.insert((batch, item, reason.to_owned()))
    }

    /// MOD-133 F2 L5: the note [`Shared::first_integrate_refusal`] allowed was not written, so
    /// the next sweep tries again.
    fn forget_integrate_refusal(&self, batch: BatchId, item: ItemId, reason: &str) {
        self.integrate_refused_noted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(batch, item, reason.to_owned()));
    }

    /// OQ-6: `run`'s resume failed again; its next one waits, 5 s doubling to 5 min. Warned once
    /// per step up.
    fn step_backoff(&self, run: RunId) {
        let mut backoff = self.backoff.lock().unwrap_or_else(PoisonError::into_inner);
        let previous = backoff.get(&run).map(|entry| entry.delay);
        let delay = previous.map_or(BACKOFF_FIRST, |delay| (delay * 2).min(BACKOFF_MAX));
        if previous != Some(delay) {
            tracing::warn!(
                %run,
                delay_secs = delay.as_secs(),
                "a run's resume keeps failing; the worker waits before resuming it again"
            );
        }
        backoff.insert(
            run,
            Backoff {
                due: tokio::time::Instant::now() + delay,
                delay,
            },
        );
    }

    /// OQ-6: `run`'s resume answered; its backoff is over.
    fn clear_backoff(&self, run: RunId) {
        self.backoff
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&run);
    }

    /// OQ-6: when `run` may be resumed again, for the worker only; the TUI never backs off.
    fn backoff_due(&self, run: RunId) -> Option<tokio::time::Instant> {
        if self.role != Role::Worker {
            return None;
        }
        self.backoff
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&run)
            .map(|entry| entry.due)
    }

    /// M5 D84: a run a claim refused waits in `queued_at` order.
    fn queue(&self, queued_at: DateTime<Utc>, run: RunId) {
        self.queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((queued_at, run));
    }

    fn track(&self, tag: Arc<Tag>, handle: JoinHandle<()>) {
        self.tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Tracked { tag, handle });
    }

    /// Drops the handles of tasks that have ended: nothing reads a finished task's result.
    fn prune_tasks(&self) {
        self.tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|task| !task.handle.is_finished());
    }

    /// D214 (review L5): one lazy pass per sweep tick — the finished task handles, the stale
    /// backoff entries (MOD-41 review R-8), the parent tokens of runs no task works on, and the run
    /// locks nobody holds or waits for — so an idle session keeps none of them for the life of the
    /// process.
    fn prune(&self) {
        self.prune_tasks();
        self.prune_backoff();
        self.walks.prune();
        self.locks.prune();
    }

    /// MOD-41 review R-8: drops the backoff entry of every run no task of this process works on
    /// whose due is past by more than `max(BACKOFF_MAX, 2 x sweep period)`: a run that left the box
    /// (finished elsewhere, cancelled, its lease taken) is never resumed here again, so nothing
    /// would ever clear its entry. A run still failing is adopted within that grace and keeps its
    /// delay.
    fn prune_backoff(&self) {
        let every = Duration::from_millis(self.sweep_every.load(Ordering::SeqCst));
        let grace = BACKOFF_MAX.max(every.saturating_mul(2));
        let now = tokio::time::Instant::now();
        self.backoff
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|run, entry| {
                now.saturating_duration_since(entry.due) <= grace || self.walks.is_live(*run)
            });
    }

    /// The process's isolator and verifier (D156, D202). A `StartRun`, and each sweep of the
    /// worker (MOD-41 review R-1), re-reads the repo map and rebuilds the production isolator and
    /// verifier when it moved and no walk of this process is live, and is refused with
    /// [`REPOS_MOVED`] when one is (R-39). Each such call also re-reads the box's `command_limits`
    /// and rebuilds the verifier when they changed and no walk is live; while one is, the cached
    /// verifier stays and nothing is refused (MOD-76 D4, R-55). A repo-map rebuild reads
    /// `copy_max_total_bytes` afresh.
    ///
    /// MOD-44 P32, MOD-131 P29: a repo-map rebuild also builds this box's targets from the same
    /// repos and box, unless [`RunRuntime::with_targets`] injected some: [`KindTargets`] over the
    /// docker targets ([`production_targets`]), the ssh targets, the
    /// [`targets`](SshProductionHost::targets) of this server's [`SshProductionHost`] (this box's
    /// hostname naming it when a target cannot be reached from it), and (MOD-131 M3 P44) the
    /// ssh_docker targets, its [`docker_targets`](SshProductionHost::docker_targets), which run
    /// each run in a container on the remote's docker over the same ssh client. That host is
    /// built once per server and kept across rebuilds (review O-M2), and reads its helper only at
    /// the first open of an ssh or ssh_docker run (O-M1), never under this lock. Their scratch is
    /// `identity::config_root()/targets`, or `targets` beside the scratch root
    /// [`RunRuntime::with_scratch_root`] gave. A box that cannot run one kind gets, for that kind,
    /// targets that answer why ([`UnreachableTargets`](htui_orch::target::docker::UnreachableTargets)).
    async fn singletons<H: htui_core::store::WorkerHost>(
        &self,
        host: &H,
        writer: &H::Store,
        start_run: bool,
    ) -> Result<Singletons, String> {
        let (scratch_root, built) = match &self.parts {
            Parts::Injected { isolator, verifier } => {
                return Ok((Arc::clone(isolator), Arc::clone(verifier), None));
            }
            Parts::Production {
                scratch_root,
                built,
            } => (scratch_root, built),
        };
        let mut built = built.lock().await;
        // Parts built for a server the session has left are another server's repos and box.
        let server = self.server.load(Ordering::SeqCst);
        let server_id = htui_core::store::WorkerStore::server_id(writer);
        if built.server != server || built.server_id != server_id {
            *built = Built {
                server,
                server_id: server_id.to_owned(),
                ..Built::default()
            };
        }
        if !start_run && let (Some(isolator), Some(verifier)) = (&built.isolator, &built.verifier) {
            return Ok((
                Arc::clone(isolator),
                Arc::clone(verifier),
                built.targets.clone(),
            ));
        }
        let this_box = registered_box_info(host)
            .await
            .map_err(|err| err.to_string())?;
        let box_id = this_box.box_id;
        let repos = repo_map(host, writer, box_id)
            .await
            .map_err(|err| err.to_string())?;
        let rebuild = built.repos.as_ref() != Some(&repos);
        if rebuild {
            if built.isolator.is_some() && self.any_live() {
                return Err(REPOS_MOVED.to_owned());
            }
            let app = host.app_settings().await.map_err(|err| err.to_string())?;
            let (scratch_root, targets_scratch) = match scratch_root {
                Some(root) => (
                    root.clone(),
                    root.parent().unwrap_or(root).join(TARGETS_DIR),
                ),
                None => {
                    let config = identity::config_root().map_err(|err| err.to_string())?;
                    (config.join("trees"), config.join(TARGETS_DIR))
                }
            };
            let checkouts: BTreeMap<RepoId, PathBuf> = repos
                .iter()
                .map(|(id, repo)| (*id, repo.local_path.clone()))
                .collect();
            let config = IsolatorConfig {
                repos: repos.clone(),
                scratch_root,
                copy_exclude: Vec::new(),
                copy_max_total_bytes: app
                    .get("copy_max_total_bytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_COPY_MAX_TOTAL_BYTES),
                box_id,
            };
            // D213 (review L4): `GixIsolator::new` probes `git --version` for up to its bound and
            // creates the scratch root, so it runs on a blocking thread, never on a runtime worker
            // (`R-NF-3`). Nothing is assigned until it answers, so a task aborted meanwhile leaves
            // no half-built parts.
            let isolator = tokio::task::spawn_blocking(move || GixIsolator::new(config))
                .await
                .map_err(|err| format!("the isolator could not be built: {err}"))?
                .map_err(|err| err.to_string())?;
            // MOD-44 P32, MOD-131 P29: before anything is assigned too, for the same reason.
            let targets = match &self.targets {
                Some(_) => None,
                None => {
                    let docker = production_targets(ProductionTargets {
                        box_id,
                        server_id: server_id.to_owned(),
                        checkouts: checkouts.clone(),
                        scratch: targets_scratch.clone(),
                        tools: self.tools.clone(),
                        docker: self.docker.clone().unwrap_or_else(on_path),
                    })
                    .await;
                    // MOD-47 M3 T7a: every box gets the same enrolled side; which half works is
                    // decided by what the host's `collect_bundles` answers (a remote store: the
                    // upload half only; `PgStore`/`Backend`: both).
                    let enrolled = enrolled_targets(EnrolledParts {
                        box_id,
                        server_id: server_id.to_owned(),
                        checkouts: checkouts.clone(),
                        run_root: targets_scratch.join("enrolled"),
                        tools: self.tools.clone(),
                        bundles: host.collect_bundles(),
                        bundle_cap: ENROLLED_BUNDLE_CAP,
                        owner: self.owner,
                    });
                    let side = match &built.ssh {
                        Some(side) => side.clone(),
                        None => {
                            SshProductionHost::on_this_box(SshProductionTargets {
                                box_id,
                                server_id: server_id.to_owned(),
                                driver: this_box.hostname,
                                scratch: targets_scratch,
                                tools: self.tools.clone(),
                                ssh: self.ssh.clone().unwrap_or_else(ssh_on_path),
                                helper: self.ssh_helper.clone(),
                            })
                            .await
                        }
                    };
                    let ssh = side.targets(checkouts.clone());
                    let ssh_docker = side.docker_targets(checkouts);
                    Some((
                        Arc::new(
                            KindTargets::new(docker, ssh)
                                .with_ssh_docker(ssh_docker)
                                .with_enrolled(enrolled),
                        ) as Arc<dyn TargetOps>,
                        side,
                    ))
                }
            };
            built.isolator = Some(Arc::new(isolator));
            if let Some((_, side)) = &targets {
                built.ssh = Some(side.clone());
            }
            built.targets = targets.map(|(targets, _)| targets);
            built.repos = Some(repos);
            // MOD-41 review R-1: the verifier is rebuilt at the same point, from the
            // `command_limits` read below (MOD-76 D4).
            built.verifier = None;
            self.isolator_builds.fetch_add(1, Ordering::SeqCst);
        }
        // MOD-76 D4 (R-55): the limits are read wherever the repo map is, so an edit to them alone
        // rebuilds the verifier. Never under a live walk: two verifiers are two `verify` semaphores
        // (verify.rs `ShellVerifier`), so the swap waits for the next call with none live.
        let stored = stored_limits(host, box_id)
            .await
            .map_err(|err| err.to_string())?;
        if built.limits.as_deref() != Some(&stored) && !self.any_live() {
            built.verifier = None;
        }
        if built.verifier.is_none() {
            let limits = parse_limits(box_id, &stored);
            built.verifier = Some(Arc::new(ShellVerifier::new(
                &limits,
                Arc::new(MinimalScrubber::new(std::iter::empty::<String>())),
                Arc::clone(&self.clock),
            )));
            built.limits = Some(Box::new(stored));
            self.verifier_builds.fetch_add(1, Ordering::SeqCst);
        }
        match (&built.isolator, &built.verifier) {
            (Some(isolator), Some(verifier)) => Ok((
                Arc::clone(isolator),
                Arc::clone(verifier),
                built.targets.clone(),
            )),
            _ => Err("the run runtime has no isolator".to_owned()),
        }
    }

    /// MOD-44 P33: the target operations the run-host sweep lists: the injected ones, else the
    /// production targets this server's parts already built. Builds nothing: a process
    /// whose parts are not built yet holds no run's place from them.
    async fn swept_targets(&self, server_id: &str) -> Option<Arc<dyn TargetOps>> {
        if let Some(targets) = &self.targets {
            return Some(Arc::clone(targets));
        }
        let Parts::Production { built, .. } = &self.parts else {
            return None;
        };
        let built = built.lock().await;
        if built.server != self.server.load(Ordering::SeqCst) || built.server_id != server_id {
            return None;
        }
        built.targets.clone()
    }

    /// Whether a walk of this process is live.
    fn any_live(&self) -> bool {
        self.walks.any_live()
    }

    /// The run's lock, unless the task's token is cancelled first (H-6): a task cancelled while
    /// it waits walks nothing.
    ///
    /// MOD-42 plan D11: a graceful preempt's `Cancel` is a cancel here too. A task queued for the
    /// lock under the signalled parent would otherwise take it the moment the stopping walk
    /// rests, and walk a run its preemptor is waiting to own; it is refused instead, and its
    /// token's drop is what lets the preempt stop waiting.
    async fn lock_unless_cancelled(
        &self,
        run: RunId,
        walk: &WalkToken,
    ) -> Option<OwnedMutexGuard<()>> {
        self.lock_announcing(run, walk, || {}).await
    }

    /// [`Self::lock_unless_cancelled`], calling `waiting` once when the lock is held and the task
    /// has to queue (R-51). A cancelled task is refused first, as ever; a free lock is taken
    /// without announcing anything.
    async fn lock_announcing(
        &self,
        run: RunId,
        walk: &WalkToken,
        waiting: impl FnOnce(),
    ) -> Option<OwnedMutexGuard<()>> {
        let mut signal = walk.signal.clone();
        if walk.token.is_cancelled() || signal.borrow().is_cancel() {
            return None;
        }
        if let Some(guard) = self.locks.try_lock(run) {
            return Some(guard);
        }
        waiting();
        tokio::select! {
            biased;
            () = walk.token.cancelled() => None,
            () = cancel_signalled(&mut signal) => None,
            guard = self.locks.lock(run) => Some(guard),
        }
    }

    /// MOD-42 B-5: `id` claimed for this task until the guard drops; `None` while another task of
    /// this process applies it.
    ///
    /// The set's lock is released before any guard exists: a guard built under it (an eager
    /// `then_some`) and dropped on a refusal would lock the set again in its `Drop`, deadlocking
    /// the thread, and free the holder's id besides.
    fn applying(&self, id: RunCommandId) -> Option<Applying<'_>> {
        let inserted = self
            .applying
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id);
        inserted.then(|| Applying {
            set: &self.applying,
            done: &self.applied,
            id,
        })
    }

    /// MOD-42 B-5: whether a task of this process applies `id` now.
    fn is_applying(&self, id: RunCommandId) -> bool {
        self.applying
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&id)
    }

    /// MOD-24 D3: until no task of this process applies `id` (B-5's guard is free).
    async fn until_applied(&self, id: RunCommandId) {
        loop {
            let mut notified = std::pin::pin!(self.applied.notified());
            // Registered before the check, so a guard dropped in between is never missed.
            notified.as_mut().enable();
            if !self.is_applying(id) {
                return;
            }
            notified.await;
        }
    }
}

/// What a polled stop of a run does (MOD-125 M2 D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopTurn {
    /// No stop task of this process settles the run: spawn one.
    First,
    /// `forced` over a `graceful` stop in flight: drop the walk now.
    Escalate,
    /// A stop task settles it already, in this mode or a stronger one: nothing.
    InFlight,
}

impl<P: ReplySink> Shared<P> {
    /// MOD-125 M2 D4: records `mode` for `run` and says what the poll does with it.
    fn stop_turn(&self, run: RunId, mode: StopMode) -> StopTurn {
        let mut map = self.stopping.lock().unwrap_or_else(PoisonError::into_inner);
        match map.get(&run).copied() {
            None => {
                map.insert(run, mode);
                StopTurn::First
            }
            Some(StopMode::Graceful) if mode == StopMode::Forced => {
                map.insert(run, StopMode::Forced);
                StopTurn::Escalate
            }
            Some(_) => StopTurn::InFlight,
        }
    }

    /// MOD-125 M2 D3: the strongest mode asked of `run`'s stop in flight, an escalation's
    /// included; `None` with no stop task of the run.
    fn stop_mode(&self, run: RunId) -> Option<StopMode> {
        self.stopping
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&run)
            .copied()
    }
}

/// MOD-125 M2 D4: removes `run` from [`Shared::stopping`] however its stop task ends.
struct StopInFlight<P: ReplySink> {
    shared: Arc<Shared<P>>,
    run: RunId,
}

impl<P: ReplySink> Drop for StopInFlight<P> {
    fn drop(&mut self) {
        self.shared
            .stopping
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.run);
    }
}

impl<P: ReplySink> Shared<P> {
    /// MOD-125 M3 D8: `run` claimed for one resume task until the guard drops; `None` while a
    /// resume task of this process has it. The set's lock is released before the guard exists
    /// ([`Self::applying`]'s rule: a guard dropped under it would lock the set again).
    fn resume_turn(self: &Arc<Self>, run: RunId) -> Option<ResumeInFlight<P>> {
        let inserted = self
            .resuming
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(run);
        inserted.then(|| ResumeInFlight {
            shared: Arc::clone(self),
            run,
        })
    }
}

impl<P: ReplySink> Shared<P> {
    /// MOD-143 S13: `run` claimed for one wake task until the guard drops; `None` while a wake
    /// task of this process has it ([`Self::resume_turn`]'s shape).
    fn wake_turn(self: &Arc<Self>, run: RunId) -> Option<WakeInFlight<P>> {
        let inserted = self
            .waking
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(run);
        inserted.then(|| WakeInFlight {
            shared: Arc::clone(self),
            run,
        })
    }
}

/// MOD-143 S13: removes `run` from [`Shared::waking`] however its wake task ends.
struct WakeInFlight<P: ReplySink> {
    shared: Arc<Shared<P>>,
    run: RunId,
}

impl<P: ReplySink> Drop for WakeInFlight<P> {
    fn drop(&mut self) {
        self.shared
            .waking
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.run);
    }
}

/// MOD-125 M3 D8: removes `run` from [`Shared::resuming`] however its resume task ends
/// ([`StopInFlight`]'s shape).
struct ResumeInFlight<P: ReplySink> {
    shared: Arc<Shared<P>>,
    run: RunId,
}

impl<P: ReplySink> Drop for ResumeInFlight<P> {
    fn drop(&mut self) {
        self.shared
            .resuming
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.run);
    }
}

/// MOD-42 B-5: one run command a task is applying; dropping it frees the id for the next poll
/// and wakes whoever awaits it (MOD-24 D3).
struct Applying<'a> {
    set: &'a StdMutex<HashSet<RunCommandId>>,
    done: &'a Notify,
    id: RunCommandId,
}

impl Drop for Applying<'_> {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
        self.done.notify_waiters();
    }
}

/// Resolves once `signal` reads [`Signal::Cancel`]; pending for ever once its sender is gone (a
/// dropped parent is not a cancel: its token says so).
async fn cancel_signalled(signal: &mut watch::Receiver<Signal>) {
    if signal.wait_for(|signal| signal.is_cancel()).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// R-27: one async mutex per run, minted on first use. Held by every command, resume, claim and
/// sweep-driven recovery of that run for its whole duration (plan D157). An entry nobody holds or
/// waits for is pruned at the next sweep tick (D214), and minted again when next used.
#[derive(Debug, Clone, Default)]
pub struct RunLocks(Arc<StdMutex<HashMap<RunId, Arc<tokio::sync::Mutex<()>>>>>);

impl RunLocks {
    fn entry(&self, run: RunId) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(run)
                .or_default(),
        )
    }

    /// Waits for `run`'s lock.
    pub async fn lock(&self, run: RunId) -> OwnedMutexGuard<()> {
        self.entry(run).lock_owned().await
    }

    /// `run`'s lock when nobody holds it.
    #[must_use]
    pub fn try_lock(&self, run: RunId) -> Option<OwnedMutexGuard<()>> {
        self.entry(run).try_lock_owned().ok()
    }

    /// D214: drops every entry nobody holds or waits for. A guard and a waiter each own a clone
    /// of the entry, which [`Self::entry`] hands out under this same map lock, so a count of one
    /// that is also free means no task can be serialised by it: removing it keeps the exclusion.
    fn prune(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, lock| Arc::strong_count(lock) > 1 || lock.try_lock().is_err());
    }
}

/// Blueprint D189: a sweep leaves a run a command of this process holds alone.
impl RunFence for RunLocks {
    type Guard = OwnedMutexGuard<()>;

    fn hold(&self, run: RunId) -> Option<Self::Guard> {
        self.try_lock(run)
    }
}

/// D187: one parent token per run; every task of the run works under a child. The std mutex is
/// never held across an `.await`.
///
/// Every parent is a child of one root, which `close` cancels when the UI is gone: a parent minted
/// after that is born cancelled, so a task that reaches its run after the shutdown walks nothing.
#[derive(Debug, Clone, Default)]
struct Walks {
    parents: Arc<StdMutex<HashMap<RunId, Parent>>>,
    root: CancellationToken,
}

/// A run's parent token, how many tasks work under it, and its signal (MOD-42 plan D11).
#[derive(Debug, Clone)]
struct Parent {
    token: CancellationToken,
    live: Arc<AtomicUsize>,
    /// D11: `Cancel` asks every walk of the run to stop gracefully before the token drops it.
    signal: Arc<watch::Sender<Signal>>,
    /// The channel's own receiver; the control lookup hands out clones (F-17).
    control: watch::Receiver<Signal>,
}

/// One task's child token; dropping it is the task no longer working on the run.
#[derive(Debug)]
pub struct WalkToken {
    token: CancellationToken,
    live: Arc<AtomicUsize>,
    /// MOD-42 plan D11: the run's signal, which a task queued for the run's lock honours.
    signal: watch::Receiver<Signal>,
}

impl Drop for WalkToken {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Walks {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<RunId, Parent>> {
        self.parents.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A child of `run`'s parent, minting the parent on first use; cancelled from birth once the
    /// runtime is closed.
    fn child(&self, run: RunId) -> WalkToken {
        let mut walks = self.lock();
        let parent = walks.entry(run).or_insert_with(|| {
            let (signal, control) = watch::channel(Signal::Run);
            Parent {
                token: self.root.child_token(),
                live: Arc::new(AtomicUsize::new(0)),
                signal: Arc::new(signal),
                control,
            }
        });
        parent.live.fetch_add(1, Ordering::SeqCst);
        WalkToken {
            token: parent.token.child_token(),
            live: Arc::clone(&parent.live),
            signal: parent.control.clone(),
        }
    }

    /// MOD-42 plan D10: the run's control: its live parent's receiver, else one no signal reaches.
    fn control(&self, run: RunId) -> Control {
        self.lock().get(&run).map_or_else(Control::never, |parent| {
            Control::new(parent.control.clone())
        })
    }

    /// MOD-42 plan D11 (R-38): `Cancel { grace }` to every walk of `run`; wait until none is live
    /// or `grace + slack` ([`CANCEL_SLACK`] for a cancel or a promotion, [`STOP_SLACK`] for a
    /// workspace stop, MOD-125 M2 D2); then [`Self::preempt`]'s removal and cancel as before (a
    /// walk still live is dropped hard), but only of the parent it signalled (MOD-125 M2 R1): a
    /// parent minted after another preempt removed that one belongs to a later task. The parent
    /// stays in the map while this waits, so a walk that looks its control up meanwhile reads the
    /// cancel, and a task queued for the run's lock is refused. Whether it removed its parent.
    async fn preempt_gracefully(&self, run: RunId, grace: Duration, slack: Duration) -> bool {
        let live = {
            let walks = self.lock();
            let Some(parent) = walks.get(&run) else {
                return false;
            };
            parent.signal.send_replace(Signal::Cancel { grace });
            Arc::clone(&parent.live)
        };
        let deadline = tokio::time::Instant::now() + grace + slack;
        while live.load(Ordering::SeqCst) > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // MOD-125 M2 R1 (review M-2): only the parent this call signalled. Another preempt of the
        // run (a cancel's, during a stop's longer wait) may have removed it already and its task
        // minted a fresh one for its own lock wait; cancelling that would answer the later
        // command `PREEMPTED`. One map lock decides and removes.
        let parent = {
            let mut walks = self.lock();
            match walks.get(&run) {
                Some(parent) if Arc::ptr_eq(&parent.live, &live) => walks.remove(&run),
                _ => None,
            }
        };
        parent.is_some_and(|parent| {
            parent.token.cancel();
            true
        })
    }

    /// Whether a task of this process works on `run`.
    fn is_live(&self, run: RunId) -> bool {
        self.lock()
            .get(&run)
            .is_some_and(|parent| parent.live.load(Ordering::SeqCst) > 0)
    }

    /// Whether any task of this process works on any run.
    fn any_live(&self) -> bool {
        self.lock()
            .values()
            .any(|parent| parent.live.load(Ordering::SeqCst) > 0)
    }

    /// D187: removes and cancels `run`'s parent, so every task under it stops and the preempting
    /// task's own child comes from a fresh one. Whether there was one.
    fn preempt(&self, run: RunId) -> bool {
        let parent = self.lock().remove(&run);
        parent.is_some_and(|parent| {
            parent.token.cancel();
            true
        })
    }

    /// Every run's parent removed and cancelled; the root stays, so later tasks walk again.
    fn preempt_all(&self) {
        for (_, parent) in self.lock().drain() {
            parent.token.cancel();
        }
    }

    /// The UI is gone: the root is cancelled, and with it every run's parent, now and later.
    fn close(&self) {
        self.root.cancel();
        self.lock().clear();
    }

    /// Whether [`Self::close`] ran.
    fn closed(&self) -> bool {
        self.root.is_cancelled()
    }

    /// D214: drops the parent of every run no task works on. [`Self::child`] counts a task in under
    /// this same lock, so none is minted meanwhile, and [`Self::is_live`] and [`Self::any_live`]
    /// already read a parent with no task as absent; the next task of the run mints a fresh one,
    /// a child of the root like the one dropped.
    fn prune(&self) {
        self.lock()
            .retain(|_, parent| parent.live.load(Ordering::SeqCst) > 0);
    }
}

/// The engine every task builds, per step of work, over [`Kit`]'s parts: over the host's store
/// (MOD-41 plan D7).
type WorkerEngine<'a, H> = Engine<
    'a,
    <H as htui_core::store::WorkerHost>::Store,
    HostGraphs<H>,
    dyn Isolator,
    dyn Verifier,
    dyn Clock,
    FirstCandidate,
    ProgressSink<<H as htui_core::store::WorkerHost>::Store>,
>;

/// The one sentence for an agent switched off on this box (MOD-23 review L-3, re-review Low-1):
/// `Kit::driver`'s for a step admitted before the switch, and the agent worker's for a chat. The
/// name is only quoted, never branched on (`R-AGT-5`).
#[must_use]
pub fn switched_off(name: &str) -> String {
    format!("agent `{name}` is switched off on this box; Settings > Agents, t switches it on")
}

/// Everything one task's engine borrows, owned (D156): the writer, the graph source, the two
/// singletons, the clock, the sink, the identities, and the agent registry read once per task.
struct Kit<H: htui_core::store::WorkerHost> {
    writer: H::Store,
    graphs: HostGraphs<H>,
    isolator: Arc<dyn Isolator>,
    verifier: Arc<dyn Verifier>,
    clock: Arc<dyn Clock>,
    sink: ProgressSink<H::Store>,
    /// MOD-10 D11: this task's walk's secrets: the engine's scrubber and its env, one object.
    secrets: RunSecrets,
    app: BTreeMap<String, Value>,
    box_profile: BoxProfile,
    box_id: BoxId,
    user: UserId,
    owner: Uuid,
    dead_walks: Arc<DeadWalks>,
    agents: HashMap<AgentId, AgentSummary>,
    drivers: Arc<DriverFactory>,
    /// I-1: which process this is.
    role: Role,
    /// I-1: the box's `settings.executor`, read by [`Executor::of`] alone (plan D9).
    executor: Executor,
    /// Plan D12: [`Role::tails`] over [`Self::executor`].
    tails: Tails,
    /// MOD-42 plan D9: each agent's `agent.settings.permission`, parsed once per task as chat
    /// parses it (`agent_worker.rs:968-969`: a row that does not parse asks).
    policy: Box<dyn Fn(AgentId) -> PermissionPolicy + Send + Sync>,
    /// MOD-42 plan D10: each run's control: its live `Walks` parent's, else never signalled.
    control: Box<dyn Fn(RunId) -> Control + Send + Sync>,
    /// MOD-11 D11: the runtime's tool host, handed to every engine.
    tools: Option<Arc<dyn ToolHost>>,
    /// MOD-132 M2 P3: the runtime's target operations, lent to every engine.
    targets: Option<Arc<dyn TargetOps>>,
    /// MOD-117 M3 D9: the runtime's component operations, lent to every engine.
    components: Option<Arc<dyn ComponentOps>>,
}

impl<H: htui_core::store::WorkerHost> Kit<H> {
    /// Reads the parts. `start_run` asks the singletons to re-check the repo map (D202).
    async fn read<P: ReplySink>(
        shared: &Shared<P>,
        host: &H,
        start_run: bool,
    ) -> Result<Self, String> {
        let writer = host
            .writer()
            .ok_or_else(|| DATABASE_UNREACHABLE.to_owned())?;
        let sentence = |err: StoreError| err.to_string();
        let box_id = registered_box(host).await.map_err(sentence)?;
        // I-1 (plan D12): per command and per sweep, the executor key alone (plan D9).
        let executor = host
            .box_row(box_id)
            .await
            .map_err(sentence)?
            .map(|row| Executor::of(&row.settings))
            .ok_or_else(|| "this box has no row".to_owned())?;
        let tails = shared.role.tails(&executor);
        // MOD-41 review R-6: a command whose tail is handed back walks nothing here, so it never
        // rebuilds the isolator (nor is refused with `REPOS_MOVED`).
        let (isolator, verifier, built_targets) = shared
            .singletons(host, &writer, start_run && tails == Tails::Walk)
            .await?;
        let user = host.this_user().await.map_err(sentence)?;
        let app = host.app_settings().await.map_err(sentence)?;
        let box_profile = host
            .box_profile(box_id)
            .await
            .map_err(sentence)?
            .ok_or_else(|| "this box has no profile row".to_owned())?;
        let agents: HashMap<AgentId, AgentSummary> = host
            .agents()
            .await
            .map_err(sentence)?
            .into_iter()
            .map(|summary| (summary.agent.id, summary))
            .collect();
        let policy = policy_lookup(&agents);
        let walks = shared.walks.clone();
        Ok(Self {
            sink: ProgressSink {
                publisher: Arc::new(shared.publisher.clone()),
                writer: writer.clone(),
                author: shared.author.clone(),
                owner: shared.owner,
            },
            writer,
            graphs: HostGraphs(host.clone()),
            isolator,
            verifier,
            clock: Arc::clone(&shared.clock),
            // MOD-10 D11, D14: one per task, so one per walk. Building it does no I/O; it
            // resolves at the walk's first live path, so a task that walks nothing pays nothing.
            secrets: RunSecrets::new(shared.secrets.clone()),
            app,
            box_profile,
            box_id,
            user,
            owner: shared.owner,
            dead_walks: Arc::clone(&shared.dead_walks),
            agents,
            drivers: Arc::clone(&shared.drivers),
            role: shared.role,
            executor,
            tails,
            policy,
            control: Box::new(move |run| walks.control(run)),
            tools: shared.tools.clone(),
            // MOD-44 P32: injected targets win over the production docker ones.
            targets: shared.targets.clone().or(built_targets),
            components: shared.components.clone(),
        })
    }

    /// Plan D9: the TUI refuses to start or walk on a box whose executor this build does not
    /// know. `None` for every other role and executor.
    fn walking_refusal(&self) -> Option<String> {
        (self.role == Role::Tui && matches!(self.executor, Executor::Other(_)))
            .then(|| unknown_executor(&self.executor))
    }

    /// [`Self::walking_refusal`] for `command` when it walks: `R`, `a`/`x`, `r`, `s` and `A`.
    /// `u` is refused in its resume case only ([`unblock`]); `c`, `p`, `C` and `T` walk nothing.
    fn refusal(&self, command: &Command) -> Option<String> {
        match command {
            Command::StartRun { .. }
            | Command::AnswerGate { .. }
            | Command::RetryStep { .. }
            | Command::SelectFanout { .. }
            | Command::AcceptArtifact { .. } => self.walking_refusal(),
            _ => None,
        }
    }

    /// The driver for one candidate: the registry row's, else the refusal (D156).
    ///
    /// MOD-23 re-review Low-1: a row switched off on this box is refused here too. Selection
    /// already skips it (its `agent_box.enabled` is false), but a step admitted before the switch —
    /// a pending fan-out member, or one a dead walk admitted and the sweep adopted — is driven from
    /// its own `agent_id`, so this is the one place every drive passes. The refusal fails the step
    /// and the run like any driver that will not start. Offline there is no writer and no walk.
    fn driver(&self, candidate: &SnapshotCandidate) -> Box<dyn AgentDriver> {
        let Some(summary) = self.agents.get(&candidate.agent_id) else {
            return Box::new(RefusedDriver(DriverError::Transport(format!(
                "agent {} is not in the registry",
                candidate.agent_id
            ))));
        };
        if summary.user_off {
            return Box::new(RefusedDriver(DriverError::Spawn(switched_off(
                &summary.agent.name,
            ))));
        }
        match self
            .drivers
            .driver_for(&summary.agent, summary.on_box.as_ref())
        {
            Ok(driver) => driver,
            Err(refusal) => Box::new(RefusedDriver(refusal)),
        }
    }

    /// One engine over these parts.
    fn engine<'a>(&'a self, driver: DriverFor<'a>) -> WorkerEngine<'a, H> {
        Engine::new(EngineParts {
            store: &self.writer,
            graphs: &self.graphs,
            isolator: &*self.isolator,
            verifier: &*self.verifier,
            clock: &*self.clock,
            selector: &FirstCandidate,
            sink: &self.sink,
            driver,
            policy: &*self.policy,
            control: &*self.control,
            scrubber: &self.secrets,
            secrets: &self.secrets,
            app: self.app.clone(),
            box_profile: self.box_profile.clone(),
            box_id: self.box_id,
            owner: self.owner,
            dead_walks: &self.dead_walks,
            user: self.user,
            tails: self.tails,
            tools: self.tools.clone(),
            targets: self.targets.as_deref(),
            components: self.components.as_deref(),
        })
    }
}

/// What a command preempted by a later one (D187), or cancelled while it waited for the run's
/// lock (H-6), is answered with.
pub const PREEMPTED: &str = "the walk was stopped by a later command on its run";

/// Blueprint §8.6: an `Unblock` whose case moved while it waited for the run's lock.
pub const UNBLOCK_MOVED: &str = "the item changed; press `u` again";

/// D158: what a task that panicked is answered and published with.
pub const WALK_PANICKED: &str = "the walk task panicked; the next sweep adopts it";

/// A period as the millisecond count the runtime stores.
fn millis(every: Duration) -> u64 {
    u64::try_from(every.as_millis()).unwrap_or(u64::MAX).max(1)
}

/// The sweep period a runtime starts with: `LeaseTimes::from_app` over no settings, 120 s (D190).
fn lease_period(app: &BTreeMap<String, Value>) -> Duration {
    LeaseTimes::from_app(app)
        .ttl
        .to_std()
        .unwrap_or(Duration::from_secs(120))
}

/// The orchestrator's runtime, inside the store worker's loop beside `AgentRuntime` (plan D153).
///
/// Every `Orch` command runs on a task this runtime owns and answers its request once, at the
/// request's `seq` (`R-NF-3`, R-41); the loop never awaits a walk. A run's commands are serialised
/// by [`RunLocks`] (R-27), and `CancelRun` and `PromoteStep` preempt a live walk through its token
/// (D157, D187) — gracefully since MOD-42 (plan D11): the walk's control is signalled first and
/// its session cancelled with grace, and a cancel is a durable `run_command` row its executor
/// applies (D12), which [`Self::poll_commands_with`] picks up (D13).
///
/// MOD-41 plan D7: generic over its host `H` (every store read and write goes through it) and its
/// sink `P` (every answer and frame goes to it). The TUI's is `htui::run_worker::RunRuntime`: over
/// its `Backend` and the store loop's channel, driven through its `TuiRuns`.
pub struct RunRuntime<H, P>
where
    H: htui_core::store::WorkerHost,
    P: ReplySink,
{
    shared: Arc<Shared<P>>,
    events: Option<mpsc::UnboundedReceiver<RunServed<P::Addr>>>,
    host: PhantomData<fn() -> H>,
}

impl<H: htui_core::store::WorkerHost, P: ReplySink> core::fmt::Debug for RunRuntime<H, P> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RunRuntime")
            .field("parts", &self.shared.parts)
            .field("adapters", &self.shared.drivers.adapter_ids())
            .field("owner", &self.shared.owner)
            .field("tasks", &self.tasks_len())
            .finish_non_exhaustive()
    }
}

impl<H: htui_core::store::WorkerHost, P: ReplySink> RunRuntime<H, P> {
    /// A runtime over this transport registry, whose isolator and verifier are the production
    /// ones, built at the first command (D156).
    #[must_use]
    pub fn new(drivers: DriverFactory) -> Self {
        Self::assemble(
            Parts::Production {
                scratch_root: None,
                built: tokio::sync::Mutex::default(),
            },
            drivers,
        )
    }

    /// The production runtime: [`DriverFactory::production`] and the production parts.
    #[must_use]
    pub fn production() -> Self {
        Self::new(DriverFactory::production())
    }

    /// A runtime over injected parts, for tests.
    #[must_use]
    pub fn with_parts(
        isolator: Arc<dyn Isolator>,
        verifier: Arc<dyn Verifier>,
        drivers: DriverFactory,
    ) -> Self {
        Self::assemble(Parts::Injected { isolator, verifier }, drivers)
    }

    fn assemble(parts: Parts, drivers: DriverFactory) -> Self {
        let (events, receiver) = mpsc::unbounded_channel();
        Self {
            shared: Arc::new(Shared {
                role: Role::Tui,
                claim_scan: true,
                parts,
                drivers: Arc::new(drivers),
                clock: Arc::new(SystemClock),
                author: None,
                tools: None,
                targets: None,
                components: None,
                docker: None,
                ssh: None,
                ssh_helper: None,
                secrets: None,
                owner: Uuid::now_v7(),
                dead_walks: Arc::new(DeadWalks::new()),
                publisher: Publisher::default(),
                events,
                tasks: StdMutex::default(),
                isolator_builds: AtomicUsize::new(0),
                verifier_builds: AtomicUsize::new(0),
                locks: RunLocks::default(),
                walks: Walks::default(),
                queued: StdMutex::default(),
                ended: AtomicU64::new(0),
                server: AtomicU64::new(0),
                sweep_every: AtomicU64::new(millis(lease_period(&BTreeMap::new()))),
                sweep_fixed: false,
                sweeping: AtomicBool::new(false),
                sweep_again: AtomicBool::new(false),
                queue_failing: AtomicBool::new(false),
                batch_stop_noted: StdMutex::new(None),
                bad_cap_noted: StdMutex::new(None),
                integrate_refused_noted: StdMutex::new(HashSet::new()),
                last_executor: StdMutex::default(),
                backoff: StdMutex::default(),
                polling: AtomicBool::new(false),
                applying: StdMutex::default(),
                stopping: StdMutex::default(),
                resuming: StdMutex::default(),
                waking: StdMutex::default(),
                last_live: StdMutex::default(),
                applied: Notify::new(),
                cancel_grace: CANCEL_GRACE,
                memory_sweeping: AtomicBool::new(false),
                run_host_sweeping: AtomicBool::new(false),
                run_host_failing: AtomicBool::new(false),
                memory_sweep: StdMutex::new((None, PinMemo::new())),
                memory_sweep_every: MEMORY_SWEEP_EVERY,
                pin_probe: None,
                coordinator_root: None,
                checklist_sweeping: AtomicBool::new(false),
            }),
            events: Some(receiver),
            host: PhantomData,
        }
    }

    /// D190: a runtime that sweeps every `every`, whatever `lease_ttl_seconds` says.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_sweep_every(mut self, every: Duration) -> Self {
        let shared = self.configure();
        shared.sweep_every = AtomicU64::new(millis(every));
        shared.sweep_fixed = true;
        self
    }

    /// D190: how often the loop's ticker asks for a sweep.
    #[must_use]
    pub fn sweep_every(&self) -> Duration {
        Duration::from_millis(self.shared.sweep_every.load(Ordering::SeqCst))
    }

    /// MOD-43 M2 P6: a hint the store worker heard, as one frame to every subscriber of its item,
    /// at each one's address, through the same publisher the walks use. Writes and reads nothing.
    pub fn publish_hint(&self, frame: &RunFrame) {
        self.shared.publisher.publish(frame);
    }

    /// MOD-43 M2 P6: the catch-up after the hint listener (re)connects, when any item may have
    /// moved unheard: every subscriber a `Hinted` frame of its own item, with no run. Writes and
    /// reads nothing.
    pub fn hint_every_subscriber(&self) {
        self.shared.publisher.publish_each(&FrameKind::Hinted);
    }

    /// D158, D189, D190: one recovery sweep on a task of its own. Returns at once: the tick is
    /// skipped while a sweep is still running, and nothing happens without a server.
    ///
    /// Every tick first prunes what nothing uses any longer (D214): finished task handles, idle
    /// run parents and free run locks.
    ///
    /// MOD-41 blueprint B-3: named `sweep_with`, so it never shadows the TUI's `TuiRuns::sweep`.
    pub fn sweep_with(&mut self, host: &H, sink: &P) {
        self.shared.prune();
        spawn_sweep(&self.shared, host, sink);
    }

    /// MOD-42 plan D13 (B-1, B-10): one command poll, the `sweep_with` shape: sync, one tracked
    /// task under an in-flight flag so ticks never overlap; nothing without a writer or after
    /// close. Each pending row this process may apply (`pending_commands(owner, box)`), not
    /// already being applied (B-5), runs as an internal cancel (D12 steps 3-5, no second row).
    /// `live` is the loop's [`LiveChats`]: a cancel a live chat refuses stays pending, silently.
    pub fn poll_commands_with(&mut self, host: &H, sink: &P, live: LiveChats) {
        // H-17: the worker runs no chats, so its loop hands an empty set (`worker.rs`), and the
        // sweep's cancels it stores below refuse nothing there.
        debug_assert!(
            self.shared.role != Role::Worker || live.is_empty(),
            "a worker runtime is polled with live chats"
        );
        // MOD-24 D3 (B5): every tick, even one the in-flight check skips, so the sweep's cancels
        // refuse what this poll would.
        *self
            .shared
            .last_live
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = live.clone();
        // Every tick, like a sweep's: the poll's own finished handles never pile up between the
        // sweeps (the TUI's sweep period is the lease TTL).
        self.shared.prune_tasks();
        if host.writer().is_none() || self.shared.walks.closed() {
            return;
        }
        if self
            .shared
            .polling
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        self.shared.publisher.wire(sink);
        let ctx = TaskCtx {
            shared: Arc::clone(&self.shared),
            host: host.clone(),
            sink: sink.clone(),
            addr: None,
            name: "cancel_run",
            tag: Arc::default(),
        };
        let shared = Arc::clone(&self.shared);
        let tag = Arc::clone(&ctx.tag);
        let handle = tokio::spawn(async move {
            /// Frees the one-poll-at-a-time claim however the poll ends.
            struct Polled<P: ReplySink>(Arc<Shared<P>>);
            impl<P: ReplySink> Drop for Polled<P> {
                fn drop(&mut self) {
                    self.0.polling.store(false, Ordering::SeqCst);
                }
            }
            let _polled = Polled(Arc::clone(&ctx.shared));
            poll_once(ctx, live).await;
        });
        shared.track(tag, handle);
    }

    /// B-19: the grace [`CANCEL_GRACE`] stands for, fixed by a test.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_cancel_grace(mut self, grace: Duration) -> Self {
        self.configure().cancel_grace = grace;
        self
    }

    /// The shared state, while nothing else holds it: configuration happens before the first
    /// request.
    fn configure(&mut self) -> &mut Shared<P> {
        Arc::get_mut(&mut self.shared).expect("a run runtime is configured before it serves")
    }

    /// MOD-41 I-1: a runtime that is `role`'s. A new runtime is [`Role::Tui`].
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_role(mut self, role: Role) -> Self {
        self.configure().role = role;
        self
    }

    /// A runtime whose sweeps never claim the box's queued rows (plan D14 and OQ-5 off); it still
    /// adopts. For `htui --demo` (MOD-41 finding T9-V1): the demo's seeded `queued` run is a
    /// showcase, and claiming it would walk it with the production parts.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn without_claim_scan(mut self) -> Self {
        self.configure().claim_scan = false;
        self
    }

    /// A runtime whose engines read this clock; tests use a tokio-time one (H-2).
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.configure().clock = clock;
        self
    }

    /// MOD-166 D8: a runtime whose sweep runs the memory freshness arm at most once per `every`
    /// instead of [`MEMORY_SWEEP_EVERY`]; zero runs it at every sweep.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_memory_sweep_every(mut self, every: Duration) -> Self {
        self.configure().memory_sweep_every = every;
        self
    }

    /// MOD-166 D8: a runtime whose memory freshness arm reads pins through `probe` instead of a
    /// [`GitPinProbe`] over the box's checkouts.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_pin_probe(mut self, probe: Arc<dyn PinProbe>) -> Self {
        self.configure().pin_probe = Some(probe);
        self
    }

    /// D203: a runtime whose progress sink writes each step's output document through `author`.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_author(mut self, author: Arc<dyn StepAuthor>) -> Self {
        self.configure().author = Some(author);
        self
    }

    /// MOD-136 M3 S4: a runtime whose checklist turns run in `root/coordinator/<project>` (htui's
    /// config root). Without one no checklist turn opens.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_coordinator_root(mut self, root: PathBuf) -> Self {
        self.configure().coordinator_root = Some(root);
        self
    }

    /// MOD-136 M3 S9: the production [`RunStarter`](htui_orch::tools::RunStarter) over this runtime
    /// and `host`: `item_enqueue` enqueues a `manual` run through the engine's own checks and
    /// walks nothing; the run is claimed by its driver box's claim scan. Once the session moves to
    /// another server ([`forget_server`](Self::forget_server)) it answers [`STARTER_SERVER_MOVED`].
    ///
    /// Call it after every builder: it holds the shared state, which `configure` needs alone.
    #[must_use]
    pub fn run_starter(&self, host: H) -> Arc<dyn htui_orch::tools::RunStarter> {
        Arc::new(coordinator::RuntimeStarter {
            shared: Arc::clone(&self.shared),
            host,
            generation: self.shared.server.load(Ordering::SeqCst),
        })
    }

    /// MOD-136 M4 S5: the production [`TurnRelayer`](htui_orch::tools::TurnRelayer) over this
    /// runtime and `host`: `coordinator_relay` opens a turn of a member project's coordinator under
    /// this process's lease and drives it on a task of this runtime, whatever its role (hosting a
    /// session on demand is not an executor claim). Once the session moves to another server
    /// ([`forget_server`](Self::forget_server)) it answers [`STARTER_SERVER_MOVED`].
    ///
    /// Call it after every builder: it holds the shared state, which `configure` needs alone.
    #[must_use]
    pub fn turn_relayer(&self, host: H) -> Arc<dyn htui_orch::tools::TurnRelayer> {
        Arc::new(coordinator::RuntimeRelayer {
            shared: Arc::clone(&self.shared),
            host,
            generation: self.shared.server.load(Ordering::SeqCst),
        })
    }

    /// MOD-11 D11: a runtime whose engines open one tool lease per session on `tools` (the
    /// worker's `McpHost<PgStore>`, the TUI's `McpHost<Backend>`). [`shutdown`](Self::shutdown)
    /// closes it.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_tool_host(mut self, tools: Arc<dyn ToolHost>) -> Self {
        self.configure().tools = Some(tools);
        self
    }

    /// MOD-132 M2 P3: a runtime whose engines prepare and collect a driven run through `targets`
    /// (a test's `FakeTargets`), instead of the docker targets the production parts build
    /// (MOD-44 P32), which are then never built.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_targets(mut self, targets: Arc<dyn TargetOps>) -> Self {
        self.configure().targets = Some(targets);
        self
    }

    /// MOD-117 M3 D9: a runtime whose engines bring a run's components up through `components`
    /// (`htui`'s `LocalComponents`, a test's fake) before its first step. Without it a run whose
    /// project uses components is refused.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_components(mut self, components: Arc<dyn ComponentOps>) -> Self {
        self.configure().components = Some(components);
        self
    }

    /// MOD-44 P32: a runtime whose production docker targets run `cli` (a test's fake, or a
    /// docker that is not on the `PATH`) instead of looking for `docker` on the `PATH`.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_docker_cli(self, cli: DockerCli) -> Self {
        self.with_docker_program(DockerProgram::At(cli))
    }

    /// MOD-44 P32: a runtime whose production docker targets find the docker CLI as `program`
    /// says: [`with_docker_cli`](Self::with_docker_cli)'s, or a lookup on another environment's
    /// `PATH` (a test's box with no docker).
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_docker_program(mut self, program: DockerProgram) -> Self {
        self.configure().docker = Some(program);
        self
    }

    /// MOD-131 P29: a runtime whose production ssh and ssh_docker targets run `cli` (a test's
    /// fake, or an ssh that is not on the `PATH`) instead of looking for `ssh` on the `PATH`.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_ssh_cli(self, cli: SshCli) -> Self {
        self.with_ssh_program(SshProgram::At(cli))
    }

    /// MOD-131 P29: a runtime whose production ssh targets find the ssh client as `program`
    /// says: [`with_ssh_cli`](Self::with_ssh_cli)'s, or a lookup on another environment's `PATH`
    /// (a test's box with no ssh).
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_ssh_program(mut self, program: SshProgram) -> Self {
        self.configure().ssh = Some(program);
        self
    }

    /// MOD-131 P29: a runtime whose production ssh and ssh_docker targets upload `helper` to each
    /// target (a test's fake helper) instead of this process's own executable.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_ssh_helper(mut self, helper: PathBuf) -> Self {
        self.configure().ssh_helper = Some(helper);
        self
    }

    /// MOD-10 D15: a runtime whose walks resolve provider projects' secrets through `source`
    /// (`htui`'s `KeyringInfisical`, one per process, shared with the agent runtime).
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_secret_source(mut self, source: Arc<dyn SecretSource>) -> Self {
        self.configure().secrets = Some(source);
        self
    }

    /// D202: the production isolator's scratch root, instead of `identity::config_root()/trees`.
    ///
    /// # Panics
    /// When called after the runtime has served.
    #[must_use]
    pub fn with_scratch_root(mut self, root: PathBuf) -> Self {
        if let Parts::Production { scratch_root, .. } = &mut self.configure().parts {
            *scratch_root = Some(root);
        }
        self
    }

    /// D181: the receiver of the runtime's events — today only `RunServed::Attach` — which the
    /// loop owns. Called once, before the loop; a second call hands out a fresh channel.
    pub fn take_events(&mut self) -> mpsc::UnboundedReceiver<RunServed<P::Addr>> {
        self.events.take().unwrap_or_else(|| {
            let (events, receiver) = mpsc::unbounded_channel();
            self.configure().events = events;
            receiver
        })
    }

    /// The session moved to another server (`SetDsn`, MOD-15 D11 step 6).
    ///
    /// A walk belongs to the server it was claimed on: every walk of this process is preempted,
    /// giving its lease back to that server through `abandoned` (whose next sweep, in any
    /// process, adopts the run), so no walk keeps writing to a database the session has left or
    /// keeps its pool open. The production isolator and verifier, built from the old server's
    /// repo map and box, and the claim queue, the old server's runs, are forgotten: the new
    /// server's first command builds its own parts, with no `REPOS_MOVED` refusal on the way.
    pub fn forget_server(&mut self) {
        self.shared.server.fetch_add(1, Ordering::SeqCst);
        self.shared.walks.preempt_all();
        self.shared
            .queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// MOD-37 M4 D3 (R-46): every live walk of this process preempted at once, without
    /// forgetting the server: the isolator, the verifier and the claim queue stay (unlike
    /// [`Self::forget_server`]). The TUI's store loop calls it when its refresher notices the
    /// backend drop `Online → Offline`. Each walk ends through `walked`'s `None` → `abandoned` → a
    /// release that fails offline → the dead-walk set, and the next `Online` sweep adopts the run
    /// (D175, D190).
    pub fn preempt_walks(&self) {
        self.shared.walks.preempt_all();
    }

    /// How many isolators this process has built (D156's test hook).
    #[must_use]
    pub fn isolator_builds(&self) -> usize {
        self.shared.isolator_builds.load(Ordering::SeqCst)
    }

    /// How many times the production ssh side of this server read and hashed its helper (MOD-131
    /// review O-M1's test hook): 0 until the first open of a run on an ssh target, then 1, across
    /// repo-map rebuilds; its ssh_docker host counts apart (M3 P44), so 2 once both kinds opened
    /// a run.
    pub async fn ssh_helper_hashes(&self) -> usize {
        let Parts::Production { built, .. } = &self.shared.parts else {
            return 0;
        };
        built
            .lock()
            .await
            .ssh
            .as_ref()
            .map_or(0, SshProductionHost::helper_hashes)
    }

    /// How many verifiers this process has built (MOD-76 review L-2's test hook): one per build
    /// of the parts, and one more per `command_limits` edit applied (D4).
    #[must_use]
    pub fn verifier_builds(&self) -> usize {
        self.shared.verifier_builds.load(Ordering::SeqCst)
    }

    /// How many tasks this runtime still owns, finished ones included until the next `serve` or
    /// sweep tick prunes them (D214).
    #[must_use]
    pub fn tasks_len(&self) -> usize {
        self.shared
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Serves one `Orch`, `RunStream` or `RunActions` request (§8.5), answered at `addr`. Awaits
    /// nothing: every command, and every verdict read (D215), is a task that answers at `addr`.
    ///
    /// MOD-41 blueprint B-3: named `serve_request`, so it never shadows the TUI's `TuiRuns::serve`.
    pub async fn serve_request(
        &mut self,
        host: &H,
        sink: &P,
        addr: P::Addr,
        request: RunRequest,
        live: &LiveChats,
    ) -> RunServed<P::Addr> {
        self.shared.prune_tasks();
        self.shared.publisher.wire(sink);
        let name = request.name();
        match request {
            RunRequest::Stream { item } => {
                self.shared.publisher.subscribe(addr, item);
                RunServed::Reply(RunReply::Frame(RunFrame::subscribed(item)))
            }
            // D215: the verdicts read the item, its documents, its runs and each run's row and
            // steps, so they are a tracked task like a command and answer at the request's own
            // `seq`; `App::is_fresh` drops a reply a later one overtook.
            RunRequest::Actions(item) => {
                let (host, sink, live) = (host.clone(), sink.clone(), live.clone());
                let handle = tokio::spawn(async move {
                    let reply = match actions(&host, item, &live).await {
                        Ok(actions) => RunReply::Actions(Box::new(actions)),
                        Err(err) => RunReply::Failed {
                            request: name,
                            message: err.to_string(),
                        },
                    };
                    sink.send(&addr, reply);
                });
                self.shared.track(Arc::default(), handle);
                RunServed::Deferred
            }
            RunRequest::Orch(mut request) => {
                // D174: nothing is built and nothing is spawned without a server.
                if host.writer().is_none() {
                    return RunServed::Reply(RunReply::Failed {
                        request: name,
                        message: DATABASE_UNREACHABLE.to_owned(),
                    });
                }
                // D185: the facts only this process knows, whatever the view sent.
                if let OrchRequest::Command(command) = &mut request {
                    match command {
                        Command::PromoteStep { chat_open, .. } => *chat_open = !live.is_empty(),
                        Command::AcceptArtifact {
                            step, chat_live, ..
                        } => *chat_live = live.contains(*step),
                        _ => {}
                    }
                }
                let ctx = TaskCtx {
                    shared: Arc::clone(&self.shared),
                    host: host.clone(),
                    sink: sink.clone(),
                    addr: Some(addr),
                    name,
                    tag: Arc::default(),
                };
                spawn_task(ctx, request, live.clone());
                RunServed::Deferred
            }
        }
    }

    /// Harness only: awaits every task, each under `limit`, and answers the runs whose task did
    /// not finish (they are aborted).
    pub async fn settle(&mut self, limit: Duration) -> Vec<RunId> {
        let mut stuck = Vec::new();
        loop {
            let tasks = std::mem::take(
                &mut *self
                    .shared
                    .tasks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            if tasks.is_empty() {
                return stuck;
            }
            for Tracked { tag, handle } in tasks {
                let abort = handle.abort_handle();
                if tokio::time::timeout(limit, handle).await.is_err() {
                    abort.abort();
                    if let Some(run) = tag.run.get() {
                        stuck.push(*run);
                    }
                }
            }
        }
    }

    /// The UI is gone: the runtime closes, so no walk, task or sweep starts after this; every
    /// walk is cancelled — its lease given back through `abandoned` — and every task, including
    /// one spawned while this waits, is awaited within **one** shared window of `2 × grace`, then
    /// aborted. The loop cancels the chats beside this, inside the same bounded quit. Then the
    /// tool host is closed (MOD-11 B-19): its listener and socket go, and every session ends. A
    /// host shared with the chat runtime (the TUI) is handed in behind a view whose `close` is a
    /// no-op, and its owner closes it after both shutdowns (T6 ADV-2).
    pub async fn shutdown(&mut self, grace: Duration) {
        self.shared.walks.close();
        let deadline = tokio::time::Instant::now() + grace * 2;
        loop {
            let tasks = std::mem::take(
                &mut *self
                    .shared
                    .tasks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            if tasks.is_empty() {
                break;
            }
            for Tracked { tag, handle } in tasks {
                let abort = handle.abort_handle();
                if tokio::time::timeout_at(deadline, handle).await.is_err() {
                    abort.abort();
                    tracing::warn!(run = ?tag.run.get(), "a run task did not end within the grace window");
                }
            }
        }
        if let Some(tools) = &self.shared.tools {
            tools.close();
        }
    }
}

/// One task's context: what it answers through and what it works on (MOD-41 plan D7: its host
/// and its sink).
#[derive(Clone)]
pub struct TaskCtx<H: htui_core::store::WorkerHost, P: ReplySink> {
    shared: Arc<Shared<P>>,
    host: H,
    sink: P,
    /// The request the task answers; `None` for a sweep's resume or a claim retry, which answer
    /// nobody and only publish.
    addr: Option<P::Addr>,
    name: &'static str,
    tag: Arc<Tag>,
}

/// MOD-41 blueprint F-12: hand-written, so no `H: Debug` or `P: Debug` is asked; `testing` makes
/// the type reachable, and `missing_debug_implementations` then asks for one.
impl<H: htui_core::store::WorkerHost, P: ReplySink> core::fmt::Debug for TaskCtx<H, P> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TaskCtx")
            .field("addr", &self.addr)
            .field("name", &self.name)
            .field("tag", &self.tag)
            .finish_non_exhaustive()
    }
}

impl<H: htui_core::store::WorkerHost, P: ReplySink> TaskCtx<H, P> {
    /// The one answer to the request.
    fn answer(&self, reply: RunReply) {
        if let Some(addr) = &self.addr {
            self.sink.send(addr, reply);
        }
    }

    /// A context for a task of this runtime's own: it answers nobody.
    fn unaddressed(&self, name: &'static str) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            host: self.host.clone(),
            sink: self.sink.clone(),
            addr: None,
            name,
            tag: Arc::default(),
        }
    }

    /// The request refused with `message`, and the refusal published for the item (D200).
    fn refuse(&self, message: String) {
        self.publish(
            self.tag.run.get().copied(),
            FrameKind::Error(message.clone()),
        );
        self.answer(RunReply::Failed {
            request: self.name,
            message,
        });
    }

    /// MOD-42 B-12 (D12 step 6): a cancel left for the run's executor. A `Changed` frame for the
    /// run, so every watching pane re-reads its pending cancels, and a `Failed` answer, so the
    /// sentence reaches the status line.
    fn requested(&self, already: bool) {
        self.publish(self.tag.run.get().copied(), FrameKind::Changed);
        let message = if already {
            CANCEL_ALREADY_REQUESTED
        } else {
            CANCEL_REQUESTED
        };
        self.answer(RunReply::Failed {
            request: self.name,
            message: message.to_owned(),
        });
    }

    /// A frame for the task's item, when it knows one.
    fn publish(&self, run: Option<RunId>, kind: FrameKind) {
        if let Some(item) = self.tag.item.get() {
            self.shared.publisher.publish(&RunFrame {
                item: *item,
                run,
                kind,
            });
        }
    }

    /// A command's outcome: the answer, then a `Rested` frame when the walk rested, and a
    /// `Changed` one when nothing walked (D200).
    fn done(&self, outcome: CommandOutcome) {
        let kind = rest_of(&outcome).map_or(FrameKind::Changed, FrameKind::Rested);
        self.publish(self.tag.run.get().copied(), kind);
        self.answer(RunReply::Orch(OrchReply::Done(Box::new(outcome))));
    }

    /// Records the run (and, from its row, the item) the task works on.
    async fn tag_run(&self, writer: &H::Store, run: RunId) -> Option<Run> {
        let _ = self.tag.run.set(run);
        let row = htui_core::store::WorkerStore::run(writer, run)
            .await
            .ok()
            .flatten();
        self.tag_item(row.as_ref());
        row
    }

    /// [`Self::tag_run`] through the task's host, before the task waits for its lock or reads
    /// its parts, so a refusal that comes before either still reaches the item's subscribers
    /// (D200).
    async fn tag(&self, run: RunId) -> Option<Run> {
        let _ = self.tag.run.set(run);
        let row = self.host.run(run).await.ok().flatten();
        self.tag_item(row.as_ref());
        row
    }

    fn tag_item(&self, row: Option<&Run>) {
        if let Some(item) = row.and_then(|row| row.item_id) {
            let _ = self.tag.item.set(item);
        }
    }
}

/// MOD-166 D8: the pin probe of a box with no usable `git`: no head, so no pin is checked and
/// the sweep judges the database facts alone.
struct NoCheckouts;

impl PinProbe for NoCheckouts {
    fn head<'a>(&'a self, _repo: RepoId) -> PinFuture<'a, Option<String>> {
        Box::pin(async { None })
    }

    fn check<'a>(
        &'a self,
        _repo: RepoId,
        _pinned: &'a str,
        _head: &'a str,
        _paths: &'a [String],
    ) -> PinFuture<'a, PinCheck> {
        Box::pin(async { PinCheck::Unknown })
    }
}

mod admission;
mod claims;
mod lookups;
mod polling;
mod sweeps;
mod tasks;
/// MOD-41 plan D8: the run runtime's white-box surface, for the TUI's `run_worker` tests. Its cases
/// drive the runtime through the TUI's store loop, so they stay in `htui`, and reach what this
/// crate keeps private only through here: a [`TaskCtx`] constructor, the task functions they call
/// directly, and read accessors on the runtime's shared state.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod testing;
mod walking;
use admission::*;
use claims::*;
use lookups::*;
use polling::*;
use sweeps::*;
use tasks::*;
use walking::*;

/// MOD-42 plan D9: [`Kit`]'s policy lookup over `agents`, each agent's
/// `agent.settings.permission` parsed once per task as chat parses it
/// (`agent_worker.rs:968-969`): a row that does not parse, and an agent the task did not read,
/// ask.
fn policy_lookup(
    agents: &HashMap<AgentId, AgentSummary>,
) -> Box<dyn Fn(AgentId) -> PermissionPolicy + Send + Sync> {
    let policies: HashMap<AgentId, PermissionPolicy> = agents
        .values()
        .map(|summary| {
            let settings: AgentSettings =
                serde_json::from_value(summary.agent.settings.clone()).unwrap_or_default();
            (summary.agent.id, settings.permission)
        })
        .collect();
    Box::new(move |agent| policies.get(&agent).cloned().unwrap_or_default())
}

/// MOD-41 plan D8: the parts only the library owns, over `Backend::memory(MemStore::demo())`. The
/// runtime is reached through its generic API alone, so no case imports `WorkerHost` beside the
/// `ReadStore` that `Backend` also implements (blueprint F-33).
#[cfg(test)]
mod tests;

/// MOD-12 review M2, G2: every store call of the queue runner that fails (`admit`'s reads and
/// prune, `drain`'s close) starts a streak the next success ends, and nothing ends a streak before
/// the call that fails. Over a host that fails one named call and passes the rest to
/// `Backend::memory`.
#[cfg(test)]
mod queue_store_errors;

/// MOD-41 I-1, OQ-2, OQ-5, OQ-6: the role gate over `Backend::memory`, role [`Role::Worker`]. The
/// runtime is reached through its generic API alone (blueprint F-33).
#[cfg(test)]
mod role_gate;

/// MOD-42 plan D9: the production policy lookup `Kit::read` builds.
#[cfg(test)]
mod kit_policy;
