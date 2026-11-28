//! MOD-43 M3: is a run's agent still alive? The evidence one store read gathers
//! ([`LivenessRead`]), the windows that judge it ([`LivenessWindows`], two `app_setting` keys),
//! and the pure derivation of a step's label ([`step_liveness`]) and a run's ([`run_liveness`],
//! [`labels`]).
//!
//! Every stamp the derivation compares with [`LivenessRead::at`] is the store's own clock
//! (`clock_timestamp()`, the `step_permission` default, the lease writes), and `at` is read after
//! them, so no age depends on any box's clock. The one exception is `run_step.started_at`, the
//! walk's own stamp ([`StepEvidence::started_at`]): it is used only where the walk measures from
//! it ([`Liveness::Overdue`]) or as the last resort ([`Since::Started`]).
//!
//! Nothing here reads a clock or a store: the Runs pane recomputes [`Labels`] when a reply lands
//! and only looks them up when it draws (`R-NF-3`).

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;

use crate::model::box_::Executor;
use crate::model::ids::{BoxId, RunId, StepId};
use crate::model::queue_settings::QueueSetting;
use crate::model::relay::{PermissionStatus, StepPermission};
use crate::model::run::{RunKind, RunStatus, RunSummary, StepStatus};

/// P5: [`QueueSetting::LivenessQuietSeconds`] when unset or invalid: one lease TTL
/// (`DEFAULT_LEASE_TTL_SECONDS`). Within it the lease alone proves the walk alive; an agent that
/// stored nothing for a whole TTL is alive but quiet.
pub const DEFAULT_QUIET_SECONDS: u32 = 120;

/// P5: [`QueueSetting::LivenessNoWorkerSeconds`] when unset or invalid: two missed 60 s box beats
/// plus the 30 s slack `htui provision` waits.
pub const DEFAULT_NO_WORKER_SECONDS: u32 = 150;

/// One store read of an item's liveness evidence (`WriteStore::liveness`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivenessRead {
    /// `clock_timestamp()` read after the rows (Memory: its clock), so no stamp the rows show is
    /// later.
    pub at: DateTime<Utc>,
    /// The windows in force, read in the same snapshot.
    pub windows: LivenessWindows,
    /// The item's runs with status `queued` or `running`, `(queued_at, id)` order.
    pub runs: Vec<RunEvidence>,
}

/// The two windows (P5): how long a stored event counts as work, and how long an executor's
/// check-in counts as a worker being there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivenessWindows {
    /// [`QueueSetting::LivenessQuietSeconds`]: an event stored within it reads *working*.
    pub quiet: TimeDelta,
    /// [`QueueSetting::LivenessNoWorkerSeconds`]: an executor seen within it is there.
    pub no_worker: TimeDelta,
}

impl Default for LivenessWindows {
    /// [`DEFAULT_QUIET_SECONDS`] and [`DEFAULT_NO_WORKER_SECONDS`].
    fn default() -> Self {
        Self::from_app(None, None)
    }
}

impl LivenessWindows {
    /// The windows from the two stored `app_setting` values: a value its key's
    /// [`QueueSetting::validate`] passes is used; anything else (absent, out of range, not a whole
    /// number) is the default.
    #[must_use]
    pub fn from_app(quiet: Option<&Value>, no_worker: Option<&Value>) -> Self {
        Self {
            quiet: window(
                QueueSetting::LivenessQuietSeconds,
                quiet,
                DEFAULT_QUIET_SECONDS,
            ),
            no_worker: window(
                QueueSetting::LivenessNoWorkerSeconds,
                no_worker,
                DEFAULT_NO_WORKER_SECONDS,
            ),
        }
    }
}

/// One window: the stored value when its key accepts it, else `default`.
fn window(key: QueueSetting, stored: Option<&Value>, default: u32) -> TimeDelta {
    let seconds = stored
        .filter(|value| key.validate(value).is_ok())
        .and_then(Value::as_i64)
        .unwrap_or_else(|| i64::from(default));
    TimeDelta::seconds(seconds)
}

/// One `queued` or `running` run of the item, with what proves it alive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEvidence {
    /// `run.id`.
    pub run: RunId,
    /// `run.kind`.
    pub kind: RunKind,
    /// `run.status`.
    pub status: RunStatus,
    /// `run.lease_owner IS NOT NULL`.
    pub lease_held: bool,
    /// `run.lease_expires_at`.
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// `COALESCE(executing_box_id, target_box_id)`: the box the run waits for or runs on.
    pub waits_on: WaitBox,
    /// The run's `running` steps, `(position, attempt, fanout_index)` order; empty unless
    /// `running`.
    pub steps: Vec<StepEvidence>,
}

/// The box a run waits for or runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitBox {
    /// `box.id`.
    pub box_id: BoxId,
    /// `box.hostname`.
    pub hostname: String,
    /// `Executor::of(&box.settings)` (I-1's reading).
    pub executor: Executor,
    /// `box.executor_seen_at`: the last beat of the process that is this box's executor; `None`
    /// = never seen.
    pub executor_seen_at: Option<DateTime<Utc>>,
}

/// One `running` step of a `running` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepEvidence {
    /// `run_step.id`.
    pub step: StepId,
    /// `run_step.started_at`: the walk's stamp, on the executing box's clock (P6).
    pub started_at: Option<DateTime<Utc>>,
    /// The newest `session_event.stored_at` among the step's 64 highest `seq`s; `None` = none
    /// stored.
    pub last_stored_at: Option<DateTime<Utc>>,
    /// The run snapshot's `phases[position == step.position].deadline_seconds`
    /// ([`deadline_of`]).
    pub deadline_seconds: Option<u32>,
    /// `run_step.promoted_at IS NOT NULL`: a chat continues it with no lease
    /// (`StepFence::Unleased`).
    pub promoted: bool,
}

/// What the Runs pane holds; the `RelayView` reply carries it (P9).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LiveView {
    /// Nothing read yet: no label.
    #[default]
    Unread,
    /// No writer (offline): every running step reads *unknown*, every queued run *offline*.
    Offline,
    /// One read's evidence.
    Read(Box<LivenessRead>),
}

/// A running step's label (P6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Liveness {
    /// An event was stored within the quiet window.
    Working {
        /// Since the newest stored event.
        ago: TimeDelta,
    },
    /// Alive as far as the lease shows, but nothing stored within the quiet window.
    Quiet(Since),
    /// The step's agent asked for permission and waits for an answer.
    WaitingOnYou {
        /// Open requests of the step.
        count: usize,
        /// The oldest request's tool ([`tool_of`]), as stored.
        tool: Option<String>,
        /// Since the oldest request was parked.
        ago: TimeDelta,
    },
    /// Past the phase's deadline. Display only: the walk cuts the session at its deadline, so a
    /// live walk shows this only in the moments before it settles. Measured from
    /// `run_step.started_at`, the walk's own stamp, as the walk measures it.
    Overdue {
        /// How far past.
        past: TimeDelta,
        /// The deadline, seconds.
        deadline: u32,
    },
    /// Nothing proves the walk alive.
    Unknown(Why),
}

/// Why a step or a run reads *unknown*.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// The lease was released (not held, an expiry stamped).
    GivenBack {
        /// Since the release's stamp.
        ago: TimeDelta,
    },
    /// The lease is held but its expiry has passed.
    Lapsed {
        /// Since it expired.
        ago: TimeDelta,
    },
    /// No lease expiry at all.
    NoLease,
    /// No writer: nothing was read.
    Offline,
}

/// What a quiet step last did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Since {
    /// Its newest stored event.
    LastEvent {
        /// Since that event.
        ago: TimeDelta,
    },
    /// No stored event yet: since `run_step.started_at`, the walk's own stamp (the last
    /// resort).
    Started {
        /// Since the step started.
        ago: TimeDelta,
    },
    /// Neither an event nor a start stamp.
    Nothing,
}

/// A run's own label (P7): a queued run's executor, or a running run between steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunLiveness {
    /// Queued, and the box's executor checked in within the no-worker window.
    Waiting {
        /// The box's hostname.
        host: String,
        /// The box's executor.
        executor: Executor,
        /// Since the executor's last check-in.
        ago: TimeDelta,
    },
    /// Queued, and the box's executor is not checking in.
    NoWorker {
        /// The box's hostname.
        host: String,
        /// The box's executor.
        executor: Executor,
        /// Since the last check-in; `None` = never seen.
        ago: Option<TimeDelta>,
    },
    /// Queued on a box whose executor this build does not know: nothing will take it.
    UnknownExecutor {
        /// The box's hostname.
        host: String,
        /// The executor as stored.
        executor: String,
    },
    /// Running with no running step and no live graph lease: a walk that died between steps.
    Unknown(Why),
    /// No writer: a queued run's executor cannot be read.
    Offline,
}

/// Every label one view yields, by id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Labels {
    /// Each running step's label.
    pub steps: BTreeMap<StepId, Liveness>,
    /// Each run that has a label of its own.
    pub runs: BTreeMap<RunId, RunLiveness>,
}

/// The `deadline_seconds` of the first `phases[]` element of a run snapshot whose `position` is
/// the JSON number `position`; the same reading as the Postgres `jsonb_path_query_first`.
///
/// Total: a missing snapshot, a non-object one, a `phases` that is not an array, no such phase,
/// and a deadline that is not a whole number in `0..=u32::MAX` (`1.5`, `-1`, `1e20`, a string)
/// all answer `None`, never rounded.
#[must_use]
pub fn deadline_of(snapshot: Option<&Value>, position: i32) -> Option<u32> {
    let phase = snapshot?.get("phases")?.as_array()?.iter().find(|phase| {
        phase
            .get("position")
            .and_then(Value::as_f64)
            .is_some_and(|at| at == f64::from(position))
    })?;
    whole_u32(phase.get("deadline_seconds")?)
}

/// A JSON number that is a whole number in `0..=u32::MAX` (`90` and `90.0` alike, as Postgres's
/// `numeric` reads them); anything else, never rounded, is `None`.
fn whole_u32(value: &Value) -> Option<u32> {
    if let Some(whole) = value.as_u64() {
        return u32::try_from(whole).ok();
    }
    let float = value.as_f64()?;
    // `as` is exact here: the value is whole and within `u32`.
    (float.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&float)).then_some(float as u32)
}

/// The tool of a `StepPermission::summary` (`"<tool_kind>: <title>"`): the text before the first
/// `": "`. `None` for no summary, no separator, or nothing before it.
#[must_use]
pub fn tool_of(summary: Option<&str>) -> Option<&str> {
    summary?
        .split_once(": ")
        .map(|(tool, _)| tool)
        .filter(|tool| !tool.is_empty())
}

/// `at - stamp`, never below zero.
fn age(at: DateTime<Utc>, stamp: DateTime<Utc>) -> TimeDelta {
    (at - stamp).max(TimeDelta::zero())
}

/// P6 rule 1's test: why a run's lease is not live (not held, or its expiry `<= at`, the store's
/// own lapsed predicate), or `None` while it is.
fn lease_down(read: &LivenessRead, run: &RunEvidence) -> Option<Why> {
    match (run.lease_held, run.lease_expires_at) {
        (true, Some(expires)) if expires > read.at => None,
        (_, None) => Some(Why::NoLease),
        (false, Some(expires)) => Some(Why::GivenBack {
            ago: age(read.at, expires),
        }),
        (true, Some(expires)) => Some(Why::Lapsed {
            ago: age(read.at, expires),
        }),
    }
}

/// A step's label (P6), first hit wins:
///
/// 1. a graph run's unpromoted step whose lease is not live (not held, or its expiry `<= at`)
///    is [`Liveness::Unknown`];
/// 2. an open request is [`Liveness::WaitingOnYou`];
/// 3. past `started_at + deadline_seconds` (strictly) is [`Liveness::Overdue`];
/// 4. an event stored within the quiet window is [`Liveness::Working`];
/// 5. otherwise [`Liveness::Quiet`].
///
/// `open` is the step's open requests, any order. Every age is clamped at zero.
#[must_use]
pub fn step_liveness(
    read: &LivenessRead,
    run: &RunEvidence,
    step: &StepEvidence,
    open: &[&StepPermission],
) -> Liveness {
    let at = read.at;
    if run.kind == RunKind::Graph
        && !step.promoted
        && let Some(why) = lease_down(read, run)
    {
        return Liveness::Unknown(why);
    }
    if let Some(oldest) = open.iter().min_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    }) {
        return Liveness::WaitingOnYou {
            count: open.len(),
            tool: tool_of(oldest.summary.as_deref()).map(str::to_owned),
            ago: age(at, oldest.created_at),
        };
    }
    if let (Some(deadline), Some(started)) = (step.deadline_seconds, step.started_at)
        && let Some(due) = started.checked_add_signed(TimeDelta::seconds(i64::from(deadline)))
        && at > due
    {
        return Liveness::Overdue {
            past: at - due,
            deadline,
        };
    }
    match (step.last_stored_at, step.started_at) {
        (Some(last), _) if age(at, last) <= read.windows.quiet => {
            Liveness::Working { ago: age(at, last) }
        }
        (Some(last), _) => Liveness::Quiet(Since::LastEvent { ago: age(at, last) }),
        (None, Some(started)) => Liveness::Quiet(Since::Started {
            ago: age(at, started),
        }),
        (None, None) => Liveness::Quiet(Since::Nothing),
    }
}

/// A run's own label (P7): a queued run's executor ([`RunLiveness::Waiting`],
/// [`RunLiveness::NoWorker`], [`RunLiveness::UnknownExecutor`]); a running graph run with no
/// running step and no live lease ([`RunLiveness::Unknown`]); otherwise `None`.
#[must_use]
pub fn run_liveness(read: &LivenessRead, run: &RunEvidence) -> Option<RunLiveness> {
    match run.status {
        RunStatus::Queued => {
            let host = run.waits_on.hostname.clone();
            let executor = run.waits_on.executor.clone();
            Some(match (&executor, run.waits_on.executor_seen_at) {
                (Executor::Other(text), _) => RunLiveness::UnknownExecutor {
                    host,
                    executor: text.clone(),
                },
                (_, None) => RunLiveness::NoWorker {
                    host,
                    executor,
                    ago: None,
                },
                (_, Some(seen)) => {
                    let ago = age(read.at, seen);
                    if ago > read.windows.no_worker {
                        RunLiveness::NoWorker {
                            host,
                            executor,
                            ago: Some(ago),
                        }
                    } else {
                        RunLiveness::Waiting {
                            host,
                            executor,
                            ago,
                        }
                    }
                }
            })
        }
        RunStatus::Running if run.kind == RunKind::Graph && run.steps.is_empty() => {
            lease_down(read, run).map(RunLiveness::Unknown)
        }
        _ => None,
    }
}

/// Every label of one view (P7). [`LiveView::Unread`] is empty; [`LiveView::Offline`] labels
/// every `running` step of a `running` run in `runs` [`Why::Offline`] and every `queued` run
/// [`RunLiveness::Offline`]; [`LiveView::Read`] derives over the evidence alone, so a run or step
/// it does not hold gets nothing. `open` is the relay's open requests (`RelayView::permissions`).
#[must_use]
pub fn labels(view: &LiveView, runs: &[RunSummary], open: &[StepPermission]) -> Labels {
    let mut labels = Labels::default();
    match view {
        LiveView::Unread => {}
        LiveView::Offline => {
            for run in runs {
                match run.status {
                    RunStatus::Running => {
                        for step in run.steps.iter().filter(|s| s.status == StepStatus::Running) {
                            labels
                                .steps
                                .insert(step.id, Liveness::Unknown(Why::Offline));
                        }
                    }
                    RunStatus::Queued => {
                        labels.runs.insert(run.id, RunLiveness::Offline);
                    }
                    _ => {}
                }
            }
        }
        LiveView::Read(read) => {
            for run in &read.runs {
                if let Some(label) = run_liveness(read, run) {
                    labels.runs.insert(run.run, label);
                }
                for step in &run.steps {
                    let mine: Vec<&StepPermission> = open
                        .iter()
                        .filter(|permission| {
                            permission.run_step_id == step.step
                                && permission.status == PermissionStatus::Pending
                        })
                        .collect();
                    labels
                        .steps
                        .insert(step.step, step_liveness(read, run, step, &mine));
                }
            }
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{PermissionId, ProjectId, RelaySessionId};
    use crate::model::run::{RunMode, RunStepSummary};
    use chrono::TimeZone;
    use serde_json::json;

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).unwrap()
    }

    fn secs(n: i64) -> TimeDelta {
        TimeDelta::seconds(n)
    }

    fn read(runs: Vec<RunEvidence>) -> LivenessRead {
        LivenessRead {
            at: at(),
            windows: LivenessWindows::default(),
            runs,
        }
    }

    /// A graph run holding a lease live for another minute, on a `worker` box seen 10 s ago.
    fn run(status: RunStatus) -> RunEvidence {
        RunEvidence {
            run: RunId::new(),
            kind: RunKind::Graph,
            status,
            lease_held: true,
            lease_expires_at: Some(at() + secs(60)),
            waits_on: WaitBox {
                box_id: BoxId::new(),
                hostname: "build-1".to_owned(),
                executor: Executor::Worker,
                executor_seen_at: Some(at() - secs(10)),
            },
            steps: Vec::new(),
        }
    }

    /// A step started 10 min ago, last event 30 s ago, no deadline.
    fn step() -> StepEvidence {
        StepEvidence {
            step: StepId::new(),
            started_at: Some(at() - secs(600)),
            last_stored_at: Some(at() - secs(30)),
            deadline_seconds: None,
            promoted: false,
        }
    }

    fn permission(step: StepId, created_at: DateTime<Utc>, summary: &str) -> StepPermission {
        StepPermission {
            id: PermissionId::new(),
            run_id: RunId::new(),
            run_step_id: step,
            session: RelaySessionId::new(),
            request_id: "r".to_owned(),
            tool_call_id: None,
            summary: Some(summary.to_owned()),
            options: Vec::new(),
            status: PermissionStatus::Pending,
            option_id: None,
            answered_by: None,
            answered_box: None,
            created_at,
            answered_at: None,
            resolved_at: None,
        }
    }

    fn label(run: &RunEvidence, step: &StepEvidence) -> Liveness {
        step_liveness(&read(vec![run.clone()]), run, step, &[])
    }

    // -- P6 rules --------------------------------------------------------------------------

    #[test]
    fn a_recent_event_under_a_live_lease_is_working() {
        assert_eq!(
            label(&run(RunStatus::Running), &step()),
            Liveness::Working { ago: secs(30) }
        );
    }

    #[test]
    fn the_quiet_window_is_inclusive() {
        let run = run(RunStatus::Running);
        let mut step = step();
        step.last_stored_at = Some(at() - secs(120));
        assert_eq!(label(&run, &step), Liveness::Working { ago: secs(120) });
        step.last_stored_at = Some(at() - secs(121));
        assert_eq!(
            label(&run, &step),
            Liveness::Quiet(Since::LastEvent { ago: secs(121) })
        );
    }

    #[test]
    fn a_quiet_step_says_what_it_last_did() {
        let run = run(RunStatus::Running);
        let mut step = step();
        step.last_stored_at = None;
        assert_eq!(
            label(&run, &step),
            Liveness::Quiet(Since::Started { ago: secs(600) })
        );
        step.started_at = None;
        assert_eq!(label(&run, &step), Liveness::Quiet(Since::Nothing));
    }

    #[test]
    fn a_lapsed_lease_is_unknown() {
        let mut run = run(RunStatus::Running);
        run.lease_expires_at = Some(at() - secs(360));
        assert_eq!(
            label(&run, &step()),
            Liveness::Unknown(Why::Lapsed { ago: secs(360) })
        );
    }

    #[test]
    fn a_lease_expiring_now_is_not_live() {
        let mut run = run(RunStatus::Running);
        run.lease_expires_at = Some(at());
        assert_eq!(
            label(&run, &step()),
            Liveness::Unknown(Why::Lapsed { ago: secs(0) })
        );
        run.lease_expires_at = Some(at() + secs(1));
        assert_eq!(label(&run, &step()), Liveness::Working { ago: secs(30) });
    }

    #[test]
    fn a_released_lease_reads_given_back() {
        let mut run = run(RunStatus::Running);
        run.lease_held = false;
        run.lease_expires_at = Some(at() - secs(120));
        assert_eq!(
            label(&run, &step()),
            Liveness::Unknown(Why::GivenBack { ago: secs(120) })
        );
        // Not held is not live even before the stamped expiry.
        run.lease_expires_at = Some(at() + secs(30));
        assert_eq!(
            label(&run, &step()),
            Liveness::Unknown(Why::GivenBack { ago: secs(0) })
        );
    }

    #[test]
    fn no_lease_expiry_is_no_lease_held_or_not() {
        let mut run = run(RunStatus::Running);
        run.lease_expires_at = None;
        assert_eq!(label(&run, &step()), Liveness::Unknown(Why::NoLease));
        run.lease_held = false;
        assert_eq!(label(&run, &step()), Liveness::Unknown(Why::NoLease));
    }

    #[test]
    fn a_chat_run_and_a_promoted_step_skip_the_lease_rule() {
        let mut chat = run(RunStatus::Running);
        chat.kind = RunKind::Chat;
        chat.lease_held = false;
        chat.lease_expires_at = None;
        assert_eq!(label(&chat, &step()), Liveness::Working { ago: secs(30) });

        let mut graph = run(RunStatus::Running);
        graph.lease_held = false;
        graph.lease_expires_at = None;
        let mut promoted = step();
        promoted.promoted = true;
        assert_eq!(
            label(&graph, &promoted),
            Liveness::Working { ago: secs(30) }
        );
    }

    /// MOD-136 M3 S3: a coordinator turn holds a lease, but the lease rule is a graph run's (claim 7):
    /// a running turn whose lease has expired is labelled as a chat is, never `Unknown`. A turn's
    /// health is its run status and the reaping of its expired lease.
    #[test]
    fn a_coordinator_turn_skips_the_lease_rule() {
        let mut turn = run(RunStatus::Running);
        turn.kind = RunKind::Coordinator;
        turn.lease_held = false;
        turn.lease_expires_at = None;
        assert_eq!(label(&turn, &step()), Liveness::Working { ago: secs(30) });
        assert_eq!(
            run_liveness(&read(vec![turn.clone()]), &turn),
            None,
            "a turn with no running step and no lease is not labelled either"
        );
    }

    #[test]
    fn open_requests_name_the_oldest_and_count_them_all() {
        let run = run(RunStatus::Running);
        let step = step();
        let newer = permission(step.step, at() - secs(60), "read: notes.md");
        let oldest = permission(step.step, at() - secs(180), "execute: cargo test");
        let read = read(vec![run.clone()]);
        assert_eq!(
            step_liveness(&read, &run, &step, &[&newer, &oldest]),
            Liveness::WaitingOnYou {
                count: 2,
                tool: Some("execute".to_owned()),
                ago: secs(180),
            }
        );
    }

    #[test]
    fn past_the_deadline_is_overdue_strictly() {
        let run = run(RunStatus::Running);
        let mut step = step();
        step.deadline_seconds = Some(600);
        assert_eq!(label(&run, &step), Liveness::Working { ago: secs(30) });
        step.deadline_seconds = Some(599);
        assert_eq!(
            label(&run, &step),
            Liveness::Overdue {
                past: secs(1),
                deadline: 599,
            }
        );
        step.started_at = None;
        assert_eq!(label(&run, &step), Liveness::Working { ago: secs(30) });
    }

    #[test]
    fn the_rules_apply_in_order() {
        let mut run = run(RunStatus::Running);
        let mut step = step();
        step.deadline_seconds = Some(60);
        let open = permission(step.step, at() - secs(5), "edit: a");

        // Overdue beats working.
        assert!(matches!(label(&run, &step), Liveness::Overdue { .. }));
        // An open request beats overdue.
        let read_now = read(vec![run.clone()]);
        assert!(matches!(
            step_liveness(&read_now, &run, &step, &[&open]),
            Liveness::WaitingOnYou { .. }
        ));
        // A lapsed lease beats an open request.
        run.lease_expires_at = Some(at() - secs(1));
        let read_now = read(vec![run.clone()]);
        assert!(matches!(
            step_liveness(&read_now, &run, &step, &[&open]),
            Liveness::Unknown(Why::Lapsed { .. })
        ));
    }

    #[test]
    fn every_age_is_clamped_at_zero() {
        let mut run = run(RunStatus::Running);
        let mut step = step();
        step.last_stored_at = Some(at() + secs(5));
        assert_eq!(label(&run, &step), Liveness::Working { ago: secs(0) });

        step.last_stored_at = None;
        step.started_at = Some(at() + secs(5));
        assert_eq!(
            label(&run, &step),
            Liveness::Quiet(Since::Started { ago: secs(0) })
        );

        let later = permission(step.step, at() + secs(5), "read: x");
        let read_now = read(vec![run.clone()]);
        assert_eq!(
            step_liveness(&read_now, &run, &step, &[&later]),
            Liveness::WaitingOnYou {
                count: 1,
                tool: Some("read".to_owned()),
                ago: secs(0),
            }
        );

        let mut queued = self::run(RunStatus::Queued);
        queued.waits_on.executor_seen_at = Some(at() + secs(5));
        assert_eq!(
            run_liveness(&read(vec![queued.clone()]), &queued),
            Some(RunLiveness::Waiting {
                host: "build-1".to_owned(),
                executor: Executor::Worker,
                ago: secs(0),
            })
        );

        run.lease_held = false;
        run.lease_expires_at = Some(at() + secs(5));
        assert_eq!(
            label(&run, &self::step()),
            Liveness::Unknown(Why::GivenBack { ago: secs(0) })
        );
    }

    // -- P7 --------------------------------------------------------------------------------

    #[test]
    fn a_queued_run_reads_its_executor_check_in() {
        let mut queued = run(RunStatus::Queued);
        queued.waits_on.executor_seen_at = Some(at() - secs(150));
        let r = read(vec![queued.clone()]);
        assert_eq!(
            run_liveness(&r, &queued),
            Some(RunLiveness::Waiting {
                host: "build-1".to_owned(),
                executor: Executor::Worker,
                ago: secs(150),
            })
        );

        queued.waits_on.executor_seen_at = Some(at() - secs(151));
        assert_eq!(
            run_liveness(&r, &queued),
            Some(RunLiveness::NoWorker {
                host: "build-1".to_owned(),
                executor: Executor::Worker,
                ago: Some(secs(151)),
            })
        );

        queued.waits_on.executor_seen_at = None;
        queued.waits_on.executor = Executor::Tui;
        assert_eq!(
            run_liveness(&r, &queued),
            Some(RunLiveness::NoWorker {
                host: "build-1".to_owned(),
                executor: Executor::Tui,
                ago: None,
            })
        );

        queued.waits_on.executor = Executor::Other("container".to_owned());
        queued.waits_on.executor_seen_at = Some(at());
        assert_eq!(
            run_liveness(&r, &queued),
            Some(RunLiveness::UnknownExecutor {
                host: "build-1".to_owned(),
                executor: "container".to_owned(),
            })
        );
    }

    #[test]
    fn the_no_worker_window_comes_from_the_read() {
        let mut queued = run(RunStatus::Queued);
        queued.waits_on.executor_seen_at = Some(at() - secs(100));
        let mut r = read(vec![queued.clone()]);
        r.windows.no_worker = secs(90);
        assert!(matches!(
            run_liveness(&r, &queued),
            Some(RunLiveness::NoWorker { .. })
        ));
    }

    #[test]
    fn a_running_run_between_steps_with_no_live_lease_is_unknown() {
        let mut between = run(RunStatus::Running);
        let r = read(vec![between.clone()]);
        assert_eq!(run_liveness(&r, &between), None, "a live lease");

        between.lease_expires_at = Some(at() - secs(60));
        assert_eq!(
            run_liveness(&r, &between),
            Some(RunLiveness::Unknown(Why::Lapsed { ago: secs(60) }))
        );
        between.lease_expires_at = None;
        assert_eq!(
            run_liveness(&r, &between),
            Some(RunLiveness::Unknown(Why::NoLease))
        );

        let mut with_step = between.clone();
        with_step.steps.push(step());
        assert_eq!(run_liveness(&r, &with_step), None, "its step says it");

        let mut chat = between;
        chat.kind = RunKind::Chat;
        assert_eq!(run_liveness(&r, &chat), None, "a chat holds no lease");
    }

    // -- labels ----------------------------------------------------------------------------

    fn summary_step(status: StepStatus) -> RunStepSummary {
        RunStepSummary {
            id: StepId::new(),
            position: 1,
            attempt: 1,
            fanout_index: 0,
            phase_name: "implement".to_owned(),
            agent_id: None,
            model: None,
            status,
            gate_outcome: None,
            started_at: None,
            finished_at: None,
            prompt_tokens: None,
            trimmed: false,
            usage: None,
            selected: None,
            exit_code: None,
            verify_outcome: None,
            promoted_at: None,
            agent_name: None,
            gate_note: None,
            opening: None,
        }
    }

    fn summary(status: RunStatus, steps: Vec<RunStepSummary>) -> RunSummary {
        RunSummary {
            id: RunId::new(),
            item_id: None,
            project_id: ProjectId::new(),
            kind: RunKind::Graph,
            mode: RunMode::Auto,
            status,
            target_box_id: BoxId::new(),
            target_id: None,
            target_name: None,
            target_source: None,
            executing_box_id: None,
            box_hostname: "build-1".to_owned(),
            queued_at: at(),
            started_at: None,
            finished_at: None,
            failure: None,
            steps,
            parent_run_id: None,
            parent_step_id: None,
        }
    }

    #[test]
    fn unread_labels_nothing() {
        let runs = [summary(
            RunStatus::Running,
            vec![summary_step(StepStatus::Running)],
        )];
        assert_eq!(labels(&LiveView::Unread, &runs, &[]), Labels::default());
    }

    #[test]
    fn offline_labels_running_steps_of_running_runs_and_queued_runs_only() {
        let running = summary(
            RunStatus::Running,
            vec![
                summary_step(StepStatus::Done),
                summary_step(StepStatus::Running),
                summary_step(StepStatus::Pending),
            ],
        );
        let queued = summary(RunStatus::Queued, Vec::new());
        let gated = summary(
            RunStatus::AwaitingApproval,
            vec![summary_step(StepStatus::Running)],
        );
        let stopped = summary(RunStatus::Stopped, vec![summary_step(StepStatus::Running)]);
        let done = summary(RunStatus::Done, Vec::new());
        let runs = [running.clone(), queued.clone(), gated, stopped, done];

        let got = labels(&LiveView::Offline, &runs, &[]);

        assert_eq!(
            got.steps,
            BTreeMap::from([(running.steps[1].id, Liveness::Unknown(Why::Offline))])
        );
        assert_eq!(
            got.runs,
            BTreeMap::from([(queued.id, RunLiveness::Offline)])
        );
    }

    #[test]
    fn a_read_labels_its_evidence_and_nothing_else() {
        let mut running = run(RunStatus::Running);
        let busy = step();
        let mut asking = step();
        asking.last_stored_at = None;
        running.steps = vec![busy.clone(), asking.clone()];
        let mut queued = run(RunStatus::Queued);
        queued.waits_on.executor_seen_at = None;
        let r = read(vec![running.clone(), queued.clone()]);

        let open = permission(asking.step, at() - secs(30), "execute: ls");
        let mut answered = permission(busy.step, at() - secs(30), "read: x");
        answered.status = PermissionStatus::Answered;
        let elsewhere = permission(StepId::new(), at() - secs(30), "read: y");
        // A run of the summaries the evidence does not hold gets nothing.
        let absent = summary(RunStatus::Running, vec![summary_step(StepStatus::Running)]);

        let got = labels(
            &LiveView::Read(Box::new(r)),
            &[absent],
            &[open, answered, elsewhere],
        );

        assert_eq!(
            got.steps,
            BTreeMap::from([
                (busy.step, Liveness::Working { ago: secs(30) }),
                (
                    asking.step,
                    Liveness::WaitingOnYou {
                        count: 1,
                        tool: Some("execute".to_owned()),
                        ago: secs(30),
                    }
                ),
            ])
        );
        assert_eq!(
            got.runs,
            BTreeMap::from([(
                queued.run,
                RunLiveness::NoWorker {
                    host: "build-1".to_owned(),
                    executor: Executor::Worker,
                    ago: None,
                }
            )])
        );
    }

    // -- helpers ---------------------------------------------------------------------------

    #[test]
    fn deadline_of_reads_the_phase_at_the_position() {
        let snapshot = json!({"phases": [
            {"position": 0, "deadline_seconds": 60},
            {"position": 1, "deadline_seconds": 7200},
            {"position": 2},
            {"position": 3, "deadline_seconds": null},
            {"position": 4, "deadline_seconds": "60"},
            {"position": 5, "deadline_seconds": 1.5},
            {"position": 6, "deadline_seconds": -1},
            {"position": 7, "deadline_seconds": 1e20},
            {"position": 8, "deadline_seconds": 4_294_967_295_u64},
            {"position": 9, "deadline_seconds": 4_294_967_296_u64},
            {"position": 10, "deadline_seconds": 0},
            {"position": 11.0, "deadline_seconds": 90.0},
            {"position": "12", "deadline_seconds": 30},
            {"position": 13, "deadline_seconds": 1},
            {"position": 13, "deadline_seconds": 2},
        ]});
        let at = |position| deadline_of(Some(&snapshot), position);
        assert_eq!(at(0), Some(60));
        assert_eq!(at(1), Some(7200));
        assert_eq!(at(2), None, "no deadline");
        assert_eq!(at(3), None, "null");
        assert_eq!(at(4), None, "a string");
        assert_eq!(at(5), None, "1.5 is never rounded");
        assert_eq!(at(6), None, "-1");
        assert_eq!(at(7), None, "1e20");
        assert_eq!(at(8), Some(u32::MAX));
        assert_eq!(at(9), None, "past u32");
        assert_eq!(at(10), Some(0));
        assert_eq!(
            at(11),
            Some(90),
            "whole numbers, as Postgres's numeric compares them"
        );
        assert_eq!(at(12), None, "a string position is not the number");
        assert_eq!(at(13), Some(1), "the first match");
        assert_eq!(at(14), None, "no such phase");

        assert_eq!(deadline_of(None, 0), None);
        assert_eq!(deadline_of(Some(&Value::Null), 0), None);
        assert_eq!(deadline_of(Some(&json!(7)), 0), None);
        assert_eq!(deadline_of(Some(&json!([1, 2])), 0), None);
        assert_eq!(deadline_of(Some(&json!({})), 0), None);
        assert_eq!(
            deadline_of(
                Some(&json!({"phases": {"position": 0, "deadline_seconds": 5}})),
                0
            ),
            None,
            "phases not an array"
        );
        assert_eq!(
            deadline_of(Some(&json!({"phases": [7, null, "x"]})), 0),
            None,
            "phases not objects"
        );
    }

    #[test]
    fn tool_of_is_the_text_before_the_first_separator() {
        assert_eq!(tool_of(Some("execute: cargo test")), Some("execute"));
        assert_eq!(tool_of(Some("edit: a: b")), Some("edit"));
        assert_eq!(tool_of(Some("no separator")), None);
        assert_eq!(tool_of(Some("execute:x")), None);
        assert_eq!(tool_of(Some(": title")), None);
        assert_eq!(tool_of(Some("")), None);
        assert_eq!(tool_of(None), None);
    }

    #[test]
    fn from_app_uses_valid_values_and_defaults_the_rest() {
        let defaults = LivenessWindows {
            quiet: secs(120),
            no_worker: secs(150),
        };
        assert_eq!(LivenessWindows::from_app(None, None), defaults);
        assert_eq!(LivenessWindows::default(), defaults);
        assert_eq!(
            LivenessWindows::from_app(Some(&json!(10)), Some(&json!(86_400))),
            LivenessWindows {
                quiet: secs(10),
                no_worker: secs(86_400),
            }
        );
        for (quiet, no_worker) in [
            (json!(9), json!(89)),
            (json!(86_401), json!(86_401)),
            (json!(60.5), json!(120.5)),
            (json!("60"), json!("120")),
            (json!(-30), json!(-30)),
            (Value::Null, Value::Null),
            (json!({}), json!([])),
        ] {
            assert_eq!(
                LivenessWindows::from_app(Some(&quiet), Some(&no_worker)),
                defaults,
                "{quiet} / {no_worker}"
            );
        }
        // Each key is judged by its own bounds.
        assert_eq!(
            LivenessWindows::from_app(Some(&json!(60)), Some(&json!(60))),
            LivenessWindows {
                quiet: secs(60),
                no_worker: secs(150),
            }
        );
    }
}
