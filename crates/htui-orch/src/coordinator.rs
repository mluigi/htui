//! MOD-136 M3 T3: one coordinator turn, driven the same way on both hosts (the TUI's agent runtime
//! and the executor's), and the pure parts around it: the turn's working directory, its tool
//! exposure and whether it resumes the owner's last session or reseeds a new one (S3, S4, S5, S11).
//!
//! The host mints the turn under its own lease (`start_coordinator_turn`) and hands the rows to
//! [`drive_turn`], which opens the tool lease, starts the agent, relays its permission requests
//! and the follow-ups queued for the turn, beats the lease, and closes the turn with the fenced
//! `finish_coordinator_turn`. Every future on this path is boxed (S12, ANA-36 rule 15).

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use htui_agent::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverCaps, PermissionPolicy, SessionSpec,
    ToolExposure,
};
use htui_agent::error::DriverError;
use htui_agent::event::{DriverEnvelope, ToolKind};
use htui_agent::record::{
    Control, RELAY_GRACE, RELAY_POLL, RecordError, Recorder, Relay, RunCap, Signal,
    control_channel, drive,
};
use htui_core::model::{
    AgentId, AgentSummary, BoxId, CoordinatorOwner, CoordinatorRunSpec, ProjectId, RelaySessionId,
    RunStatus, TurnLease, UserId,
};
use htui_core::prompt::coordinator::{CoordinatorAsk, SeedPart, render};
use htui_core::prompt::render::HostnameLine;
use htui_core::prompt::scrub_section;
use htui_core::reads::ReadRefusal;
use htui_core::reads::coordinator::seed::seed_facts;
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{StepFence, StoreError, WorkerStore};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};
use uuid::Uuid;

use crate::promote::{OpeningKind, falls_back, opening_kind, resume_failed_notice};
use crate::tools::{ToolHost, ToolHostError, ToolLease, ToolScope, pre_approve};

/// What a turn that stopped because its run's per-run cap was reached writes as its failure.
const CAP_FAILURE: &str = "stopped: the per-run token cap was reached";

/// The turn's working directory: `root/coordinator/<owner project id>`, stable per owner and box
/// so a CLI agent's `--resume` finds its session (CLI sessions are keyed by their cwd, S4).
/// `drive_turn` creates it when it is missing.
#[must_use]
pub fn coordinator_dir(root: &Path, project: ProjectId) -> PathBuf {
    root.join("coordinator").join(project.to_string())
}

/// S11: what a coordinator's session may use. It does no item work, so no edit, delete, move or
/// command; reads, search and htui's own MCP tools stay.
#[must_use]
pub fn coordinator_exposure() -> ToolExposure {
    ToolExposure {
        deny_kinds: vec![
            ToolKind::Edit,
            ToolKind::Delete,
            ToolKind::Move,
            ToolKind::Execute,
        ],
        command_run: false,
        ..ToolExposure::default()
    }
}

/// S5: how a turn opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOpening {
    /// The owner's last session reopens on this box: `delta` is sent into it, and `fallback`
    /// (the full seed) when the resume fails on the wire.
    Resume {
        /// The agent-side session to reopen.
        session_ref: AgentSessionRef,
        /// The opening of a resumed session: the delta seed and the ask.
        delta: String,
        /// The opening of a fresh session, sent when the resume fails.
        fallback: String,
    },
    /// A fresh session opened with the full seed.
    Reseed(String),
}

/// Why [`plan_opening`] could not read what it plans from.
#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    /// A store read failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A seed read was refused.
    #[error(transparent)]
    Read(#[from] ReadRefusal),
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    /// The session ended its last turn; the run is `done`.
    Done,
    /// A cancel ended it; the run is `cancelled`.
    Cancelled,
    /// It failed, with this sentence; the run is `failed`.
    Failed(String),
    /// The lease was taken over (or a write was fenced): another process owns the turn, nothing
    /// more was written.
    Fenced,
    /// The per-run cap was reached; the run is `failed`.
    CapExceeded,
}

/// S5: resume the owner's last session when this box holds it, else reseed.
///
/// **Resume** when the owner's newest settled turn ran on `box_id`, with `agent`, and
/// [`opening_kind`] finds its session in that turn's rows (the agent must be able to resume,
/// `caps`): the opening is the delta seed and the ask, with the full seed as the fallback.
/// Otherwise **reseed** with the full seed, whose tail is the previous turn's lines.
///
/// # Errors
///
/// [`TurnError`] when a read fails.
pub async fn plan_opening<S: WorkerStore>(
    store: &S,
    reach: &htui_core::model::ReadReach,
    owner: CoordinatorOwner,
    box_id: BoxId,
    agent: AgentId,
    caps: DriverCaps,
    ask: &CoordinatorAsk,
) -> Result<TurnOpening, TurnError> {
    let last = store.last_coordinator_turn(owner.project()).await?;
    let events = match &last {
        Some(turn) => store.step_events(turn.step).await?.unwrap_or_default(),
        None => Vec::new(),
    };
    let facts = seed_facts(store, reach, owner, &events).await?;
    let full = render(&facts, ask, SeedPart::Full);
    let resumes = last
        .as_ref()
        .is_some_and(|turn| turn.executing_box == Some(box_id) && turn.agent_id == Some(agent));
    if resumes && let OpeningKind::Resume(session_ref) = opening_kind(caps, &events) {
        return Ok(TurnOpening::Resume {
            session_ref,
            delta: render(&facts, ask, SeedPart::Delta),
            fallback: full,
        });
    }
    Ok(TurnOpening::Reseed(full))
}

/// Everything a host hands [`drive_turn`] for one turn it minted under `lease`.
pub struct TurnHost<'a, S: WorkerStore> {
    /// The store the turn writes to.
    pub store: &'a S,
    /// The tool host that serves htui's tools to the session; `None` serves none.
    pub tools: Option<&'a dyn ToolHost>,
    /// The agent's driver.
    pub driver: Box<dyn AgentDriver>,
    /// The agent row (its transport scopes the tools).
    pub agent: &'a AgentSummary,
    /// The agent's own policy (`agent.settings.permission`); htui's tools are pre-approved on top.
    pub policy: PermissionPolicy,
    /// This box.
    pub box_id: BoxId,
    /// Who the turn's writes are attributed to.
    pub user: UserId,
    /// The lease the turn was minted under.
    pub lease: TurnLease,
    /// How often the lease is refreshed ([`LeaseTimes::refresh`](crate::recover::LeaseTimes)).
    pub heartbeat: Duration,
    /// The session's working directory ([`coordinator_dir`]).
    pub cwd: PathBuf,
    /// Masks every row, the opening and every failure sentence.
    pub scrubber: &'a MinimalScrubber,
    /// The owner project's per-run cap, when it has one.
    pub run_cap: Option<RunCap>,
    /// `Shown` or `Omitted`: the hostname line of the tools' scope.
    pub hostname: HostnameLine,
    /// Where the recorder sends what it records for a live view.
    pub ui: Option<mpsc::Sender<DriverEnvelope>>,
    /// A cancel of this turn.
    pub control: Control,
}

impl<S: WorkerStore> core::fmt::Debug for TurnHost<'_, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TurnHost")
            .field("driver", &self.driver)
            .field("box_id", &self.box_id)
            .field("lease", &self.lease)
            .field("heartbeat", &self.heartbeat)
            .field("cwd", &self.cwd)
            .finish_non_exhaustive()
    }
}

/// One coordinator turn, from its tool lease to its fenced finish (S3, S11).
///
/// The turn is already minted under `host.lease`. The opening is scrubbed fail-closed first (a
/// refusal ends the turn `failed` with `not sent: ...` and nothing starts), then the tool lease
/// opens, the session starts (a failed resume falls back to the reseed in the same turn, after a
/// `resume_failed` row) and `drive` runs it with the permission relay and the follow-up window,
/// raced against the lease heartbeat, which runs from the first line (the tool lease's open and the
/// session's start are raced against it as `drive` is, so a slow start is not reaped): a refused
/// refresh cancels the session and ends the turn `Fenced`, which writes nothing. Every other end
/// closes the run through `finish_coordinator_turn`.
pub async fn drive_turn<S: WorkerStore>(
    host: TurnHost<'_, S>,
    spec: &CoordinatorRunSpec,
    opening: TurnOpening,
) -> TurnOutcome {
    let TurnHost {
        store,
        tools,
        driver,
        agent,
        mut policy,
        box_id,
        user,
        lease,
        heartbeat,
        cwd,
        scrubber,
        run_cap,
        hostname,
        ui,
        control,
    } = host;
    let owner = lease.owner;
    let ttl = lease.ttl;
    let run = spec.run_id;
    // S3: the heartbeat from the first line, one ticker across the tool lease's open, the session's
    // start and `drive`, so the lease TTL runs only against work the beat covers.
    let beat = heartbeat.max(Duration::from_millis(1));
    let mut ticker = tokio::time::interval_at(Instant::now() + beat, beat);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

    // MOD-86 D7: what is sent is scrubbed before anything opens, as a chat's prompt is.
    let opening = match scrubbed(scrubber, opening) {
        Ok(opening) => opening,
        Err(message) => return conclude(store, run, owner, TurnOutcome::Failed(message)).await,
    };

    // S11: the scope. Declared ahead of the session so the lease drops after it (`drive_once`'s
    // order, MOD-11 B-17).
    let tool_lease = match tools {
        Some(tools) => {
            let scope = ToolScope {
                run_id: run,
                step_id: spec.step_id,
                project_id: spec.owner.project(),
                workspace_id: spec.owner.workspace(),
                item_id: None,
                box_id,
                work_box_id: box_id,
                user,
                fence: StepFence::Lease(owner),
                output_kind: None,
                hostname,
                command_queue: false,
                cwd: cwd.clone(),
                extra_dirs: Vec::new(),
                transport: agent.agent.transport,
                toolbox_writes: false,
                coordinator: Some(spec.owner),
            };
            let opened = Box::pin(beating(
                Box::pin(open_tools(tools, scope)),
                &mut ticker,
                store,
                run,
                owner,
                ttl,
            ))
            .await;
            match opened {
                None => return TurnOutcome::Fenced,
                Some(Ok(lease)) => Some(lease),
                Some(Err(err)) => {
                    return conclude(store, run, owner, TurnOutcome::Failed(err.to_string())).await;
                }
            }
        }
        None => None,
    };
    if let Some(tool_lease) = &tool_lease {
        pre_approve(&mut policy, tool_lease);
    }
    if let Err(err) = std::fs::create_dir_all(&cwd) {
        tracing::warn!(%err, cwd = %cwd.display(), "the coordinator's directory was not created");
    }

    let session_spec = SessionSpec {
        agent_id: spec.agent_id,
        step_id: spec.step_id,
        cwd,
        extra_dirs: Vec::new(),
        // R-SEC-2: a coordinator does no item work, so no project secret reaches its session.
        env: std::collections::BTreeMap::new(),
        model: Some(spec.model.clone()),
        tools: coordinator_exposure(),
        mcp: tool_lease.iter().map(|lease| lease.spec.clone()).collect(),
        permission: policy.clone(),
        retain_raw: false,
        resume: None,
        budget_micros: run_cap.map(|cap| cap.micros),
        prompt: tool_lease.as_ref().and_then(|lease| lease.prompt.clone()),
        place: None,
    };
    // One recorder for the whole turn, so a `resume_failed` row and what follows it share a `seq`
    // counter (MOD-37 M5).
    let mut recorder =
        Recorder::new(store, scrubber, spec.step_id, false, ui).with_fence(StepFence::Lease(owner));
    if let Some(cap) = run_cap {
        recorder = recorder.with_run_cap(cap);
    }

    let started = Box::pin(beating(
        Box::pin(start_session(
            driver.as_ref(),
            &session_spec,
            opening,
            &mut recorder,
        )),
        &mut ticker,
        store,
        run,
        owner,
        ttl,
    ))
    .await;
    let Some(started) = started else {
        return TurnOutcome::Fenced;
    };
    let (mut session, sent) = match started {
        Ok(started) => started,
        Err(DriverError::Store(StoreError::Fenced { .. })) => return TurnOutcome::Fenced,
        Err(err) => {
            let message = masked(scrubber, &err.to_string());
            return conclude(store, run, owner, TurnOutcome::Failed(message)).await;
        }
    };
    match recorder.record_prompt(&sent, json!([]), Utc::now()).await {
        Ok(()) => {}
        Err(RecordError::Store(StoreError::Fenced { .. })) => return TurnOutcome::Fenced,
        Err(err) => tracing::error!(%err, "the coordinator turn's prompt row could not be written"),
    }

    let clock = Utc::now;
    let relay = Relay {
        store,
        owner,
        run,
        step: spec.step_id,
        session: RelaySessionId::new(),
        policy: &policy,
        poll: RELAY_POLL,
        grace: RELAY_GRACE,
        now: &clock,
        follow_ups: true,
    };
    let (cancel, mut inner) = control_channel();
    let mut outer = control;
    if outer.signal().is_cancel() {
        cancel.send_replace(outer.signal());
    }
    let mut fenced = false;
    let driven = {
        // Boxed: `drive`'s state machine inline would grow every caller past the debug stack.
        let mut driving = Box::pin(drive(
            session.as_mut(),
            &mut recorder,
            Some(&relay),
            &mut inner,
        ));
        loop {
            tokio::select! {
                biased;
                out = &mut driving => break out,
                () = outer.changed() => {
                    cancel.send_replace(outer.signal());
                }
                _ = ticker.tick(), if !fenced => {
                    match store.refresh_lease(run, owner, ttl).await {
                        Ok(true) => {}
                        Ok(false) => {
                            fenced = true;
                            cancel.send_replace(Signal::Cancel { grace: RELAY_GRACE });
                        }
                        Err(err) => {
                            tracing::warn!(%err, %run, "a coordinator turn's lease was not refreshed");
                        }
                    }
                }
            }
        }
    };
    drop(session);

    let ended = match driven {
        _ if fenced => TurnOutcome::Fenced,
        Err(DriverError::Store(StoreError::Fenced { .. })) => TurnOutcome::Fenced,
        Err(DriverError::Cancelled) => TurnOutcome::Cancelled,
        Err(err) => TurnOutcome::Failed(masked(scrubber, &err.to_string())),
        Ok(_) => TurnOutcome::Done,
    };
    let outcome = match (ended, recorder.finish().await) {
        (TurnOutcome::Fenced, _) | (_, Err(RecordError::Store(StoreError::Fenced { .. }))) => {
            TurnOutcome::Fenced
        }
        (TurnOutcome::Done | TurnOutcome::Cancelled, Ok(summary))
            if summary.cap_breach.is_some() =>
        {
            TurnOutcome::CapExceeded
        }
        (TurnOutcome::Done, Err(err)) => TurnOutcome::Failed(masked(scrubber, &err.to_string())),
        (ended, _) => ended,
    };
    drop(tool_lease);
    conclude(store, run, owner, outcome).await
}

/// Awaits `work` while the turn's lease is refreshed on every beat of `ticker`: `Some(out)` when it
/// finishes, `None` when a refresh is refused (the lease is another process's: the turn is fenced
/// and `work` dropped). A refresh that errs is logged and ridden out, as in the drive loop.
async fn beating<S: WorkerStore, T>(
    mut work: std::pin::Pin<Box<impl Future<Output = T>>>,
    ticker: &mut tokio::time::Interval,
    store: &S,
    run: htui_core::model::RunId,
    owner: Uuid,
    ttl: chrono::TimeDelta,
) -> Option<T> {
    loop {
        tokio::select! {
            biased;
            out = &mut work => return Some(out),
            _ = ticker.tick() => {
                match store.refresh_lease(run, owner, ttl).await {
                    Ok(true) => {}
                    Ok(false) => return None,
                    Err(err) => {
                        tracing::warn!(%err, %run, "a coordinator turn's lease was not refreshed");
                    }
                }
            }
        }
    }
}

/// Opens the turn's tool lease. Async only so the caller can box it (S12).
async fn open_tools(tools: &dyn ToolHost, scope: ToolScope) -> Result<ToolLease, ToolHostError> {
    tools.open(scope)
}

/// The opening scrubbed fail-closed: `not sent: ...` names the section and the rule, never the text.
fn scrubbed(scrubber: &MinimalScrubber, opening: TurnOpening) -> Result<TurnOpening, String> {
    let refused = |refused| format!("not sent: {refused}");
    match opening {
        TurnOpening::Reseed(text) => scrub_section(scrubber, &text, "opening")
            .map(TurnOpening::Reseed)
            .map_err(refused),
        TurnOpening::Resume {
            session_ref,
            delta,
            fallback,
        } => Ok(TurnOpening::Resume {
            session_ref,
            delta: scrub_section(scrubber, &delta, "opening").map_err(refused)?,
            fallback: scrub_section(scrubber, &fallback, "handoff").map_err(refused)?,
        }),
    }
}

/// A failure sentence masked with the turn's scrubber, or a fixed one when it will not mask.
fn masked(scrubber: &MinimalScrubber, text: &str) -> String {
    scrub_section(scrubber, text, "failure").unwrap_or_else(|_| {
        "the failure's text matched a credential rule and is withheld".to_owned()
    })
}

/// Starts the turn's session as `opening` says; answers it and the text it was opened with. A
/// resume that fails on the wire writes `resume_failed` and starts again with the fallback.
async fn start_session<S: WorkerStore>(
    driver: &dyn AgentDriver,
    spec: &SessionSpec,
    opening: TurnOpening,
    recorder: &mut Recorder<'_, S>,
) -> Result<(Box<dyn AgentSession>, String), DriverError> {
    match opening {
        TurnOpening::Reseed(text) => driver
            .start(spec.clone(), text.clone())
            .await
            .map(|session| (session, text)),
        TurnOpening::Resume {
            session_ref,
            delta,
            fallback,
        } => {
            let resumed = SessionSpec {
                resume: Some(session_ref.clone()),
                ..spec.clone()
            };
            match driver.start(resumed, delta.clone()).await {
                Ok(session) => Ok((session, delta)),
                Err(err) if falls_back(&err) => {
                    let notice = resume_failed_notice(&session_ref, &err.to_string());
                    match recorder.record_notice(&notice, Utc::now()).await {
                        Ok(_) => {}
                        Err(RecordError::Store(fenced @ StoreError::Fenced { .. })) => {
                            return Err(DriverError::Store(fenced));
                        }
                        Err(record_err) => {
                            tracing::error!(%record_err, "the resume_failed row was not written");
                        }
                    }
                    driver
                        .start(spec.clone(), fallback.clone())
                        .await
                        .map(|session| (session, fallback))
                }
                Err(err) => Err(err),
            }
        }
    }
}

/// Closes the turn's run for `outcome`: `Fenced` writes nothing, and a finish the lease refuses
/// makes the outcome `Fenced`.
async fn conclude<S: WorkerStore>(
    store: &S,
    run: htui_core::model::RunId,
    owner: Uuid,
    outcome: TurnOutcome,
) -> TurnOutcome {
    let (status, failure) = match &outcome {
        TurnOutcome::Done => (RunStatus::Done, None),
        TurnOutcome::Cancelled => (RunStatus::Cancelled, None),
        TurnOutcome::Failed(why) => (RunStatus::Failed, Some(why.as_str())),
        TurnOutcome::CapExceeded => (RunStatus::Failed, Some(CAP_FAILURE)),
        TurnOutcome::Fenced => return outcome,
    };
    match store
        .finish_coordinator_turn(run, owner, status, failure)
        .await
    {
        Ok(true) => outcome,
        Ok(false) | Err(StoreError::Fenced { .. }) => TurnOutcome::Fenced,
        Err(err) => {
            tracing::warn!(%err, %run, "a coordinator turn was not closed");
            outcome
        }
    }
}

#[cfg(test)]
mod tests;
