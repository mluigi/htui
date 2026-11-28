//! MOD-136 M3 T4: the executor hosts the coordinator's checklist turns, and the production
//! [`RunStarter`] is built over the runtime (S7, S9, S12).
//!
//! A child of `runtime`, so it reads [`Kit`], [`TaskCtx`] and [`Shared`] without widening any of them.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use htui_agent::driver::AgentDriver;
use htui_agent::record::{CapBasis, RunCap};
use htui_core::model::{
    AgentId, BoxId, ChecklistDue, CoordinatorOwner, CoordinatorRunSpec, ItemId, ProjectCaps,
    ProjectId, RunMode, RunStatus, SnapshotCandidate, TurnLease, TurnStart, UserId, WorkspaceId,
};
use htui_core::prompt::coordinator::CoordinatorAsk;
use htui_core::prompt::render::HostnameLine;
use htui_core::prompt::settings::{LightModel, resolve_box_hostname, resolve_coordinator};
use htui_core::scrub::MinimalScrubber;
use htui_core::secret::{project_scope, resolve_project};
use htui_core::store::{StoreError, WorkerHost, WorkerStore};
use htui_orch::coordinator::{TurnHost, TurnOutcome, coordinator_dir, drive_turn, plan_opening};
use htui_orch::tools::{
    RelayFrom, RelayFuture, RelayedOpened, RunStarter, StartFuture, TurnRelayer,
    relay_has_no_agent, relay_target_busy,
};
use htui_orch::{LeaseTimes, SessionKey};
use serde_json::Value;

use super::{Kit, PREEMPTED, ReplySink, STARTER_SERVER_MOVED, Shared, TaskCtx, walked};

/// Why a due checklist was left alone this sweep. Each is one `debug` line naming the item.
#[derive(Debug)]
enum Skip {
    /// The runtime has no coordinator root (no working directory to give a session).
    NoRoot,
    /// A read failed (the parts, the setting, the start itself).
    Unread(String),
    /// The project's `coordinator` setting is unset or malformed.
    NoSetting,
    /// The setting's agent is not in the registry.
    NoAgent,
    /// The agent is disabled.
    Disabled,
    /// The agent is switched off on this box.
    SwitchedOff,
    /// The agent's driver would not build.
    NoDriver(String),
    /// The project's caps do not parse.
    BadCaps(String),
    /// A person's turn of the owner is live; the row waits for a later sweep.
    Live,
    /// A turn already names the graph run.
    Checklisted,
}

impl core::fmt::Display for Skip {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoRoot => f.write_str("the runtime has no coordinator directory"),
            Self::Unread(why) => write!(f, "a read failed: {why}"),
            Self::NoSetting => f.write_str("the project has no usable coordinator setting"),
            Self::NoAgent => f.write_str("the coordinator's agent is not in the registry"),
            Self::Disabled => f.write_str("the coordinator's agent is disabled"),
            Self::SwitchedOff => f.write_str("the coordinator's agent is switched off on this box"),
            Self::NoDriver(why) => write!(f, "the coordinator's driver would not build: {why}"),
            Self::BadCaps(why) => write!(f, "the project's caps do not parse: {why}"),
            Self::Live => f.write_str("a coordinator turn of the owner is live: left for later"),
            Self::Checklisted => f.write_str("a turn already names this run"),
        }
    }
}

/// Frees the one-checklist-task-at-a-time claim however the task ends, an abort before its first
/// poll included: it is built before the spawn and moved in.
struct Swept<P: ReplySink>(Arc<Shared<P>>);

impl<P: ReplySink> Drop for Swept<P> {
    fn drop(&mut self) {
        self.0.checklist_sweeping.store(false, Ordering::SeqCst);
    }
}

/// S7: the sweep's checklist arm, once per sweep of the box's executing process (I-1 is
/// `sweep_once`'s early return). Starts [`checklist_sweep_task`] on a tracked task of its own, so a
/// turn that runs for minutes holds neither the claims nor the next tick; none while one runs. The
/// task reaps the box's expired turns whatever the runtime holds, but opens no checklist turn
/// without a coordinator root or without a tool host (a turn without tools cannot propose).
pub(super) fn checklist_sweep<H: WorkerHost, P: ReplySink>(ctx: &TaskCtx<H, P>, box_id: BoxId) {
    let shared = &ctx.shared;
    if ctx.host.writer().is_none() || shared.walks.closed() {
        return;
    }
    if shared
        .checklist_sweeping
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let swept = Swept(Arc::clone(shared));
    let ctx = TaskCtx {
        shared: Arc::clone(shared),
        host: ctx.host.clone(),
        sink: ctx.sink.clone(),
        addr: None,
        name: "checklist sweep",
        tag: Arc::default(),
    };
    let tag = Arc::clone(&ctx.tag);
    let handle = tokio::spawn(async move {
        let _swept = swept;
        Box::pin(checklist_sweep_task(&ctx, box_id)).await;
    });
    shared.track(tag, handle);
}

/// Reaps this box's expired turns (which needs neither tools nor a root), then opens one checklist
/// turn per due row, in order, each driven to its end before the next (S7); with no coordinator
/// root or no tool host it stops after the reap.
async fn checklist_sweep_task<H: WorkerHost, P: ReplySink>(ctx: &TaskCtx<H, P>, box_id: BoxId) {
    let Some(writer) = ctx.host.writer() else {
        return;
    };
    match writer
        .reap_coordinator_turns(box_id, ctx.shared.clock.now())
        .await
    {
        Ok(reaped) if !reaped.is_empty() => {
            tracing::info!(
                turns = reaped.len(),
                "coordinator turns of this box were interrupted"
            );
        }
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(%err, "this box's coordinator turns were not reaped");
            return;
        }
    }
    if ctx.shared.coordinator_root.is_none() || ctx.shared.tools.is_none() {
        tracing::debug!(
            "no checklist turns: this runtime has no coordinator directory or no tools"
        );
        return;
    }
    let due = match writer.checklist_turns_due(box_id).await {
        Ok(due) => due,
        Err(err) => {
            tracing::warn!(%err, "the due checklist turns were not read");
            return;
        }
    };
    for row in &due {
        if ctx.shared.walks.closed() {
            return;
        }
        Box::pin(open_checklist_turn(ctx, box_id, row)).await;
    }
}

/// One due row: its checklist turn, or one `debug` line saying why not.
async fn open_checklist_turn<H: WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    box_id: BoxId,
    due: &ChecklistDue,
) {
    if let Err(skip) = host_turn(ctx, box_id, due).await {
        tracing::debug!(item = %due.item_key, reason = %skip, "no checklist turn this sweep");
    }
}

/// Closes a minted turn that cannot be driven, `failed` with `why`.
async fn fail_turn<S: WorkerStore>(
    store: &S,
    spec: &CoordinatorRunSpec,
    lease: TurnLease,
    why: &str,
) {
    if let Err(err) = store
        .finish_coordinator_turn(spec.run_id, lease.owner, RunStatus::Failed, Some(why))
        .await
    {
        tracing::warn!(%err, run = %spec.run_id, "a coordinator turn was not closed");
    }
}

/// R-SEC-2: no project secret reaches the session, but the recorder masks the project's own. The
/// host's resolved scrubber for the owner project when it has a provider, else one over none.
async fn turn_scrubber<S: WorkerStore, P: ReplySink>(
    shared: &Shared<P>,
    store: &S,
    project: ProjectId,
) -> Result<MinimalScrubber, String> {
    let row = store
        .project(project)
        .await
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("project {project} is gone"))?;
    match project_scope(&row) {
        Ok(None) => Ok(MinimalScrubber::new(Vec::<String>::new())),
        Ok(Some(_)) => {
            let resolved = resolve_project(shared.secrets.as_deref(), &row)
                .await
                .map_err(|cause| cause.refusal())?;
            let map = resolved
                .as_ref()
                .map(|resolved| resolved.as_map().clone())
                .unwrap_or_default();
            Ok(MinimalScrubber::from_resolved(&map).0)
        }
        Err(cause) => Err(cause.refusal()),
    }
}

/// What a turn of a project's coordinator needs before its mint: the project's settings, the
/// coordinator it chose, the caps and the driver of its agent.
struct Resolved {
    settings: Value,
    chosen: LightModel,
    caps: ProjectCaps,
    driver: Box<dyn AgentDriver>,
}

/// Resolves `project`'s coordinator on this box, shared by the checklist sweep's `host_turn` and the
/// relayer: the setting, its agent (in the registry, enabled, not switched off here), the caps and
/// the driver, refused in that order.
async fn resolve_turn<H: WorkerHost>(
    kit: &Kit<H>,
    host: &H,
    project: ProjectId,
) -> Result<Resolved, Skip> {
    let settings: Value = host
        .project_settings(project)
        .await
        .map_err(|err| Skip::Unread(err.to_string()))?
        .ok_or(Skip::NoSetting)?;
    let chosen = resolve_coordinator(Some(&settings)).ok_or(Skip::NoSetting)?;
    let summary = kit.agents.get(&chosen.agent_id).ok_or(Skip::NoAgent)?;
    if !summary.agent.enabled {
        return Err(Skip::Disabled);
    }
    if summary.user_off {
        return Err(Skip::SwitchedOff);
    }
    let caps =
        ProjectCaps::from_settings(&settings).map_err(|err| Skip::BadCaps(err.to_string()))?;
    let driver = kit
        .drivers
        .driver_for(&summary.agent, summary.on_box.as_ref())
        .map_err(|err| Skip::NoDriver(err.to_string()))?;
    Ok(Resolved {
        settings,
        chosen,
        caps,
        driver,
    })
}

/// The lease a turn minted by this process holds on `box_id`.
fn turn_lease<H: WorkerHost>(kit: &Kit<H>, box_id: BoxId) -> TurnLease {
    TurnLease {
        owner: kit.owner,
        box_id,
        ttl: LeaseTimes::from_app(&kit.app).ttl,
    }
}

/// S7: resolves the owner's coordinator, mints the turn under this process's lease and drives it.
async fn host_turn<H: WorkerHost, P: ReplySink>(
    ctx: &TaskCtx<H, P>,
    box_id: BoxId,
    due: &ChecklistDue,
) -> Result<(), Skip> {
    let shared = &ctx.shared;
    if shared.coordinator_root.is_none() {
        return Err(Skip::NoRoot);
    }
    let kit = Kit::read(shared, &ctx.host, false)
        .await
        .map_err(Skip::Unread)?;
    let Resolved {
        settings,
        chosen,
        caps,
        driver,
    } = resolve_turn(&kit, &ctx.host, due.owner.project()).await?;

    let spec = CoordinatorRunSpec::mint(
        due.owner,
        box_id,
        due.started_by,
        chosen.agent_id,
        chosen.model.clone(),
    );
    let lease = turn_lease(&kit, box_id);
    match kit
        .writer
        .start_coordinator_turn(&spec, lease, Some(due.run))
        .await
    {
        Ok(TurnStart::Started) => {}
        Ok(TurnStart::Live { .. }) => return Err(Skip::Live),
        Ok(TurnStart::Checklisted { .. }) => return Err(Skip::Checklisted),
        Err(err) => return Err(Skip::Unread(err.to_string())),
    }

    // Minted: from here on every way out closes the turn.
    let ask = CoordinatorAsk::Checklist {
        item: due.item,
        key: due.item_key.clone(),
    };
    Box::pin(drive_minted(
        shared,
        kit,
        box_id,
        chosen.agent_id,
        driver,
        &chosen,
        &caps,
        &settings,
        &spec,
        lease,
        due.owner,
        &ask,
        due.started_by,
        &due.item_key,
    ))
    .await;
    Ok(())
}

/// The part of a turn after its mint (S5, S12), shared by the checklist sweep's `host_turn` and the
/// relayer's task: the owner's scrubber, the opening `ask` planned, the turn driven as a task of
/// this process under `walked`, and a turn the runtime's end cut short closed `cancelled`. Every
/// way out closes the turn the caller minted. It takes the shared state and not a `TaskCtx` because
/// it uses only `shared` and `kit`, so `kit` can move into a spawned task; the summary agent is
/// looked up in `kit` by `summary_agent`. `label` names the turn in the debug lines.
#[expect(
    clippy::too_many_arguments,
    reason = "the two callers hold these apart: the sweep's row and the relayer's task share no struct"
)]
async fn drive_minted<H: WorkerHost, P: ReplySink>(
    shared: &Arc<Shared<P>>,
    kit: Kit<H>,
    box_id: BoxId,
    summary_agent: AgentId,
    driver: Box<dyn AgentDriver>,
    chosen: &LightModel,
    caps: &ProjectCaps,
    settings: &Value,
    spec: &CoordinatorRunSpec,
    lease: TurnLease,
    owner: CoordinatorOwner,
    ask: &CoordinatorAsk,
    user: UserId,
    label: &str,
) {
    let project = owner.project();
    let times = LeaseTimes::from_app(&kit.app);
    // An invariant guard: both callers checked the root and the agent before the mint.
    let (Some(root), Some(summary)) = (
        shared.coordinator_root.as_deref(),
        kit.agents.get(&summary_agent),
    ) else {
        fail_turn(
            &kit.writer,
            spec,
            lease,
            "this process lost the coordinator's directory or agent",
        )
        .await;
        return;
    };
    let scrubber = match turn_scrubber(shared, &kit.writer, project).await {
        Ok(scrubber) => scrubber,
        Err(why) => {
            fail_turn(&kit.writer, spec, lease, &why).await;
            return;
        }
    };
    let opening = async {
        let reach = kit
            .writer
            .read_reach(project, owner.workspace())
            .await
            .map_err(|err| err.to_string())?;
        plan_opening(
            &kit.writer,
            &reach,
            owner,
            box_id,
            chosen.agent_id,
            driver.caps(),
            ask,
        )
        .await
        .map_err(|err| err.to_string())
    }
    .await;
    let opening = match opening {
        Ok(opening) => opening,
        Err(why) => {
            fail_turn(&kit.writer, spec, lease, &why).await;
            return;
        }
    };

    // The turn is a task of this process like a walk: shutdown and a server swap cancel it.
    let walk = shared.walks.child(spec.run_id);
    let host = TurnHost {
        store: &kit.writer,
        tools: kit.tools.as_deref(),
        driver,
        agent: summary,
        policy: (kit.policy)(summary_agent),
        box_id,
        user,
        lease,
        heartbeat: times.refresh,
        cwd: coordinator_dir(root, project),
        scrubber: &scrubber,
        run_cap: caps.run_micros.map(|micros| RunCap {
            micros,
            grace: shared.cancel_grace,
            basis: CapBasis::Run,
        }),
        hostname: if resolve_box_hostname(Some(settings)) {
            HostnameLine::Shown
        } else {
            HostnameLine::Omitted
        },
        ui: None,
        control: shared.walks.control(spec.run_id),
    };
    // Boxed (S12): `drive_turn`'s state machine inline would grow this task past the debug stack.
    match walked(&walk, Box::pin(drive_turn(host, spec, opening))).await {
        Some(TurnOutcome::Failed(why)) => {
            tracing::debug!(%label, %why, "a coordinator turn failed");
        }
        Some(outcome) => {
            tracing::debug!(%label, ?outcome, "a coordinator turn ended");
        }
        None => {
            // The runtime closed (or the server moved) under the turn: its session is dropped, and
            // the run is closed here rather than left for the sweep's reaping.
            if let Err(err) = kit
                .writer
                .finish_coordinator_turn(spec.run_id, lease.owner, RunStatus::Cancelled, None)
                .await
            {
                tracing::warn!(%err, run = %spec.run_id, "a cancelled coordinator turn was not closed");
            }
        }
    }
}

/// S9: the production [`RunStarter`] over a run runtime: `item_enqueue` enqueues a `manual` run through
/// the engine's own checks and walks nothing; the queued run is claimed by its driver box's claim
/// scan like any queued run.
pub(super) struct RuntimeStarter<H: WorkerHost, P: ReplySink> {
    pub(super) shared: Arc<Shared<P>>,
    pub(super) host: H,
    /// The server generation this starter was made at ([`Shared::server`]).
    pub(super) generation: u64,
}

impl<H: WorkerHost, P: ReplySink> RuntimeStarter<H, P> {
    fn moved(&self) -> bool {
        self.shared.server.load(Ordering::SeqCst) != self.generation
    }
}

impl<H: WorkerHost, P: ReplySink> RunStarter for RuntimeStarter<H, P> {
    fn start_run(&self, item: ItemId, workspace: Option<WorkspaceId>) -> StartFuture<'_> {
        Box::pin(async move {
            if self.moved() {
                return Err(STARTER_SERVER_MOVED.to_owned());
            }
            let kit = Kit::read(&self.shared, &self.host, false).await?;
            if let Some(refusal) = kit.walking_refusal() {
                return Err(refusal);
            }
            let driver =
                |candidate: &SnapshotCandidate, _key: &SessionKey<'_>| kit.driver(candidate);
            let engine = kit.engine(&driver);
            if self.shared.walks.closed() {
                return Err(PREEMPTED.to_owned());
            }
            // The session may have left this database while the parts were read.
            if self.moved() {
                return Err(STARTER_SERVER_MOVED.to_owned());
            }
            Box::pin(engine.enqueue_on(item, RunMode::Manual, None, workspace, None))
                .await
                .map(|row| row.id)
                .map_err(|err| err.to_string())
        })
    }
}

/// MOD-136 M4 S5: the production [`TurnRelayer`] over a run runtime: `coordinator_relay` opens a turn
/// of a member project's coordinator under this process's lease and drives it on a tracked task
/// (`drive_minted`, `ui: None`). It holds no sink, so no [`TaskCtx`] is built. Hosting an agent
/// session on demand is not an executor claim: every role hosts one, as a chat does in the TUI.
pub(super) struct RuntimeRelayer<H: WorkerHost, P: ReplySink> {
    pub(super) shared: Arc<Shared<P>>,
    pub(super) host: H,
    /// The server generation this relayer was made at ([`Shared::server`]).
    pub(super) generation: u64,
}

/// A relayed turn's refusal in words: the setting, agent or driver a relay cannot use is "no agent"
/// (the relayer's sentence names the project), a read or caps failure is its own sentence.
fn relay_refusal(skip: Skip, slug: &str) -> String {
    match skip {
        Skip::Unread(why) | Skip::BadCaps(why) => why,
        Skip::NoSetting
        | Skip::NoAgent
        | Skip::Disabled
        | Skip::SwitchedOff
        | Skip::NoDriver(_) => relay_has_no_agent(slug),
        // Not answered by `resolve_turn`.
        Skip::NoRoot | Skip::Live | Skip::Checklisted => skip.to_string(),
    }
}

impl<H: WorkerHost, P: ReplySink> RuntimeRelayer<H, P> {
    fn moved(&self) -> bool {
        self.shared.server.load(Ordering::SeqCst) != self.generation
    }

    /// After the mint: when the server moved or the runtime closed, the minted turn is closed
    /// `cancelled` here and the refusal is the sentence for why, so no turn is left `running` under
    /// this process's lease with no task to end it.
    async fn close_if_stale<S: WorkerStore>(
        &self,
        store: &S,
        spec: &CoordinatorRunSpec,
        lease: TurnLease,
    ) -> Result<(), String> {
        let why = if self.moved() {
            STARTER_SERVER_MOVED
        } else if self.shared.walks.closed() {
            PREEMPTED
        } else {
            return Ok(());
        };
        if let Err(err) = store
            .finish_coordinator_turn(spec.run_id, lease.owner, RunStatus::Cancelled, None)
            .await
        {
            tracing::warn!(%err, run = %spec.run_id, "a stale relayed turn was not closed");
        }
        Err(why.to_owned())
    }

    /// The refusals before the mint write nothing; the turn is driven after it, on its own task.
    async fn open(
        &self,
        from: RelayFrom,
        project: ProjectId,
        text: String,
    ) -> Result<RelayedOpened, String> {
        let shared = &self.shared;
        if self.moved() {
            return Err(STARTER_SERVER_MOVED.to_owned());
        }
        if shared.walks.closed() {
            return Err(PREEMPTED.to_owned());
        }
        if shared.coordinator_root.is_none() {
            return Err("this process has no coordinator directory".to_owned());
        }
        // A turn without tools cannot propose (as the checklist sweep opens none).
        if shared.tools.is_none() {
            return Err("this process has no tool host".to_owned());
        }
        let kit = Kit::read(shared, &self.host, false).await?;
        let row = kit
            .writer
            .project(project)
            .await
            .map_err(|err| err.to_string())?
            .ok_or_else(|| format!("project {project} is gone"))?;
        let Resolved {
            settings,
            chosen,
            caps,
            driver,
        } = resolve_turn(&kit, &self.host, project)
            .await
            .map_err(|skip| relay_refusal(skip, &row.slug))?;
        let from_key = kit
            .writer
            .project(from.owner.project())
            .await
            .map_err(|err| err.to_string())?
            .map_or_else(
                || "workspace coordinator".to_owned(),
                |origin| format!("{} coordinator", origin.slug),
            );
        // The session may have left this database while the parts were read.
        if self.moved() {
            return Err(STARTER_SERVER_MOVED.to_owned());
        }

        let owner = CoordinatorOwner::Project(project);
        let spec = CoordinatorRunSpec::mint(
            owner,
            kit.box_id,
            from.user,
            chosen.agent_id,
            chosen.model.clone(),
        )
        .relayed_by(from.run);
        let lease = turn_lease(&kit, kit.box_id);
        match kit.writer.start_coordinator_turn(&spec, lease, None).await {
            Ok(TurnStart::Started) => {}
            Ok(TurnStart::Live { .. }) => return Err(relay_target_busy(&row.slug)),
            // Only a checklist start names a graph run: a relay start is never answered with one.
            Ok(TurnStart::Checklisted { .. }) => {
                return Err("a relayed turn was answered as a checklist turn".to_owned());
            }
            // A relay refusal is the store's sentence as it is (S2).
            Err(StoreError::Constraint(sentence)) => return Err(sentence),
            Err(err) => return Err(err.to_string()),
        }
        // Minted: from here on every way out closes the turn. The runtime may have closed or the
        // server moved while the parts were written; a task spawned now could be missed by
        // shutdown's drain, so the turn is closed here instead of driven (review F1).
        self.close_if_stale(&kit.writer, &spec, lease).await?;

        let opened = RelayedOpened {
            run: spec.run_id,
            step: spec.step_id,
        };
        let shared = Arc::clone(&self.shared);
        let label = row.slug;
        let box_id = kit.box_id;
        let user = from.user;
        let handle = tokio::spawn(async move {
            let ask = CoordinatorAsk::Relayed {
                from: from_key,
                text,
            };
            // Boxed (S8): the turn's state machine inline would grow this task past the debug stack.
            Box::pin(drive_minted(
                &shared,
                kit,
                box_id,
                chosen.agent_id,
                driver,
                &chosen,
                &caps,
                &settings,
                &spec,
                lease,
                owner,
                &ask,
                user,
                &label,
            ))
            .await;
        });
        self.shared.track(Arc::default(), handle);
        Ok(opened)
    }
}

impl<H: WorkerHost, P: ReplySink> TurnRelayer for RuntimeRelayer<H, P> {
    fn relay(&self, from: RelayFrom, project: ProjectId, text: String) -> RelayFuture<'_> {
        Box::pin(self.open(from, project, text))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use chrono::TimeDelta;
    use htui_agent::registry::DriverFactory;
    use htui_core::fixtures::ids;
    use htui_core::model::{
        CoordinatorOwner, CoordinatorRunSpec, ProjectId, RunId, RunStatus, TurnLease, TurnStart,
    };
    use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
    use htui_orch::fake::{FakeIsolator, FakeToolHost, FakeVerifier};
    use htui_orch::tools::{RelayFrom, ToolHost};
    use htui_store::Backend;

    use super::{RuntimeRelayer, Skip, checklist_sweep, relay_refusal};
    use crate::runtime::{RunRuntime, TaskCtx};
    use crate::{PREEMPTED, ReplySink, RunReply, STARTER_SERVER_MOVED};

    /// The answers nobody reads.
    #[derive(Debug, Clone, Default)]
    struct Quiet;

    impl ReplySink for Quiet {
        type Addr = u64;
        type Subscriber = u64;

        fn subscriber(addr: &u64) -> u64 {
            *addr
        }

        fn send(&self, _to: &u64, _reply: RunReply) {}
    }

    fn runtime() -> RunRuntime<Backend, Quiet> {
        RunRuntime::with_parts(
            Arc::new(FakeIsolator::new()) as Arc<dyn htui_orch::Isolator>,
            Arc::new(FakeVerifier::new()),
            DriverFactory::new(),
        )
    }

    fn ctx(runtime: &RunRuntime<Backend, Quiet>) -> TaskCtx<Backend, Quiet> {
        TaskCtx {
            shared: Arc::clone(&runtime.shared),
            host: Backend::memory(MemStore::demo()),
            sink: Quiet,
            addr: None,
            name: "sweep",
            tag: Arc::default(),
        }
    }

    fn tracked(runtime: &RunRuntime<Backend, Quiet>) -> usize {
        runtime
            .shared
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    #[tokio::test]
    async fn the_checklist_sweep_starts_one_task_at_a_time_and_a_bare_runtime_only_reaps() {
        let root = tempfile::tempdir().expect("a root");
        let tools = Arc::new(FakeToolHost::default()) as Arc<dyn ToolHost>;

        // No root, or no tool host: a task still starts, for the reap alone (it opens no turn: the
        // worker's `coordinator_turns` cases pin that).
        let mut bare = runtime().with_tool_host(Arc::clone(&tools));
        checklist_sweep(&ctx(&bare), ids::BOX);
        assert_eq!(tracked(&bare), 1, "no coordinator root: the reap task");
        assert!(bare.settle(Duration::from_secs(20)).await.is_empty());
        let mut toolless = runtime().with_coordinator_root(root.path().to_owned());
        checklist_sweep(&ctx(&toolless), ids::BOX);
        assert_eq!(tracked(&toolless), 1, "no tool host: the reap task");
        assert!(toolless.settle(Duration::from_secs(20)).await.is_empty());

        let mut runtime = runtime()
            .with_tool_host(tools)
            .with_coordinator_root(root.path().to_owned());
        // One is running: a second starts nothing.
        runtime
            .shared
            .checklist_sweeping
            .store(true, Ordering::SeqCst);
        checklist_sweep(&ctx(&runtime), ids::BOX);
        assert_eq!(tracked(&runtime), 0, "a task is already running");

        // None running: one starts, and frees the claim when it ends.
        runtime
            .shared
            .checklist_sweeping
            .store(false, Ordering::SeqCst);
        checklist_sweep(&ctx(&runtime), ids::BOX);
        assert_eq!(tracked(&runtime), 1);
        assert!(runtime.settle(Duration::from_secs(20)).await.is_empty());
        assert!(!runtime.shared.checklist_sweeping.load(Ordering::SeqCst));
    }

    /// The relayer's first refusals read nothing and write nothing: no coordinator directory, and a
    /// runtime that has shut down (S5).
    #[tokio::test]
    async fn a_relayer_refuses_without_a_root_and_after_shutdown_before_reading_anything() {
        let from = RelayFrom {
            run: RunId::new(),
            owner: CoordinatorOwner::Workspace {
                workspace: ids::WORKSPACE_PLATFORM,
                scope_row: ids::PROJECT_SCOPE_PLATFORM,
            },
            user: ids::USER,
        };
        let host = Backend::memory(MemStore::demo());

        let bare = runtime();
        let relayer = bare.turn_relayer(host.clone());
        assert_eq!(
            relayer
                .relay(from, ids::PROJECT_HTUI, "hi".to_owned())
                .await,
            Err("this process has no coordinator directory".to_owned())
        );
        assert_eq!(tracked(&bare), 0, "no task was started");

        let root = tempfile::tempdir().expect("a root");
        let mut closed = runtime().with_coordinator_root(root.path().to_owned());
        let relayer = closed.turn_relayer(host);
        closed.shutdown(Duration::from_secs(1)).await;
        assert_eq!(
            relayer
                .relay(from, ids::PROJECT_HTUI, "hi".to_owned())
                .await,
            Err(PREEMPTED.to_owned())
        );
        assert_eq!(tracked(&closed), 0, "no task was started");
    }

    /// Review F11: a runtime with a coordinator directory but no tool host opens no relayed turn
    /// (it could not propose), and refuses before it reads or writes anything.
    #[tokio::test]
    async fn a_relayer_without_a_tool_host_refuses_before_minting() {
        let root = tempfile::tempdir().expect("a root");
        let toolless = runtime().with_coordinator_root(root.path().to_owned());
        let store = MemStore::demo();
        let relayer = toolless.turn_relayer(Backend::memory(store.clone()));
        let from = RelayFrom {
            run: RunId::new(),
            owner: CoordinatorOwner::Workspace {
                workspace: ids::WORKSPACE_PLATFORM,
                scope_row: ids::PROJECT_SCOPE_PLATFORM,
            },
            user: ids::USER,
        };
        assert_eq!(
            relayer
                .relay(from, ids::PROJECT_HTUI, "hi".to_owned())
                .await,
            Err("this process has no tool host".to_owned())
        );
        assert_eq!(tracked(&toolless), 0, "no task was started");
        assert!(
            store
                .relayed_turns(ids::PROJECT_SCOPE_PLATFORM, 5)
                .await
                .expect("the read answers")
                .is_empty(),
            "nothing was minted"
        );
    }

    /// Review F1: the check after the mint. A runtime that closed, or a server that moved, between
    /// the refusals and the mint leaves no turn `running`: it is closed `cancelled` and the
    /// refusal says why. (The window is between two store awaits of `open`, which a test cannot
    /// force; this pins what the check does when it fires.)
    #[tokio::test]
    async fn a_turn_minted_into_a_closed_runtime_or_a_moved_server_is_closed_cancelled() {
        async fn minted(store: &MemStore, project: ProjectId) -> (CoordinatorRunSpec, TurnLease) {
            let spec = CoordinatorRunSpec::mint(
                CoordinatorOwner::Project(project),
                ids::BOX,
                ids::USER,
                ids::AGENT_CLAUDE,
                "sonnet".to_owned(),
            );
            let lease = TurnLease {
                owner: uuid::Uuid::now_v7(),
                box_id: ids::BOX,
                ttl: TimeDelta::minutes(10),
            };
            assert_eq!(
                store
                    .start_coordinator_turn(&spec, lease, None)
                    .await
                    .expect("the turn starts"),
                TurnStart::Started
            );
            (spec, lease)
        }
        async fn status(store: &MemStore, spec: &CoordinatorRunSpec) -> RunStatus {
            store
                .run(spec.run_id)
                .await
                .expect("the read answers")
                .expect("the run")
                .status
        }
        let store = MemStore::demo();
        let host = Backend::memory(store.clone());

        // Nothing stale: the turn stays running.
        let live = runtime();
        let relayer = RuntimeRelayer {
            shared: Arc::clone(&live.shared),
            host: host.clone(),
            generation: live.shared.server.load(Ordering::SeqCst),
        };
        let (spec, lease) = minted(&store, ids::PROJECT_HTUI).await;
        assert_eq!(relayer.close_if_stale(&store, &spec, lease).await, Ok(()));
        assert_eq!(status(&store, &spec).await, RunStatus::Running);

        // The server moved.
        let mut moved = runtime();
        let relayer = RuntimeRelayer {
            shared: Arc::clone(&moved.shared),
            host: host.clone(),
            generation: moved.shared.server.load(Ordering::SeqCst),
        };
        moved.forget_server();
        let (spec, lease) = minted(&store, ids::PROJECT_AGY).await;
        assert_eq!(
            relayer.close_if_stale(&store, &spec, lease).await,
            Err(STARTER_SERVER_MOVED.to_owned())
        );
        assert_eq!(status(&store, &spec).await, RunStatus::Cancelled);

        // The runtime closed.
        let mut closed = runtime();
        let relayer = RuntimeRelayer {
            shared: Arc::clone(&closed.shared),
            host,
            generation: closed.shared.server.load(Ordering::SeqCst),
        };
        closed.shutdown(Duration::from_secs(1)).await;
        let (spec, lease) = minted(&store, ids::PROJECT_VULKAN).await;
        assert_eq!(
            relayer.close_if_stale(&store, &spec, lease).await,
            Err(PREEMPTED.to_owned())
        );
        assert_eq!(status(&store, &spec).await, RunStatus::Cancelled);
    }

    /// Review F2, F9: a relayed turn's refusal for each reason `resolve_turn` gives.
    #[test]
    fn a_relay_refusal_names_the_project_for_an_unusable_agent_and_passes_a_read_through() {
        let no_agent = htui_orch::tools::relay_has_no_agent("api");
        for skip in [
            Skip::NoSetting,
            Skip::NoAgent,
            Skip::Disabled,
            Skip::SwitchedOff,
            Skip::NoDriver("no adapter".to_owned()),
        ] {
            assert_eq!(relay_refusal(skip, "api"), no_agent);
        }
        assert_eq!(
            relay_refusal(Skip::Unread("down".to_owned()), "api"),
            "down"
        );
        assert_eq!(
            relay_refusal(Skip::BadCaps("a cap".to_owned()), "api"),
            "a cap"
        );
    }

    #[test]
    fn a_skip_says_why_in_words() {
        let words = [
            (Skip::NoRoot, "the runtime has no coordinator directory"),
            (Skip::Unread("down".to_owned()), "a read failed: down"),
            (
                Skip::NoSetting,
                "the project has no usable coordinator setting",
            ),
            (
                Skip::NoAgent,
                "the coordinator's agent is not in the registry",
            ),
            (Skip::Disabled, "the coordinator's agent is disabled"),
            (
                Skip::SwitchedOff,
                "the coordinator's agent is switched off on this box",
            ),
            (
                Skip::NoDriver("no adapter".to_owned()),
                "the coordinator's driver would not build: no adapter",
            ),
            (
                Skip::BadCaps("a cap".to_owned()),
                "the project's caps do not parse: a cap",
            ),
            (
                Skip::Live,
                "a coordinator turn of the owner is live: left for later",
            ),
            (Skip::Checklisted, "a turn already names this run"),
        ];
        for (skip, said) in words {
            assert_eq!(skip.to_string(), said);
        }
    }
}
