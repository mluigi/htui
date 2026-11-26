//! Live chat sessions, owned by the store worker's task (MOD-2 plan D27, D28).
//!
//! One [`AgentRuntime`] lives inside the store worker loop, because a chat needs two things only
//! that loop has: the [`Backend`] (for the writer, the box, the user and the registry row) and the
//! reply channel every view is answered through. The chat tab holds neither — it asks for a chat
//! with [`StoreRequest::ChatStart`] and is answered
//! in `on_reply`, exactly as it is for a list of items (`R-NF-3`).
//!
//! **The stream is one request, many replies.** Every frame a session produces is sent as a
//! [`ReplyEnvelope`] carrying the `ChatStart` request's own `seq` and origin, so `App::is_fresh`
//! passes all of them for as long as that chat is the tab's newest `ChatStart`
//! (`docs/ANA-4.md` §8: the stream gets its own discriminant and nothing else uses it).
//!
//! **`run_chat` is a plain `async fn`, not a spawned task.** Production spawns it; the test
//! harness awaits it inline, which is what keeps chat-tab snapshots byte-stable with no sleeps —
//! the same trade `Harness::settle` makes for store requests.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use htui_agent::acp::SESSION_STARTED;
use htui_agent::auth::loopback::{
    self, Advertised, DELIVERY_IN_FLIGHT, DeliverError, DeliverLimits, ListenerReply,
    NO_LOOPBACK_REDIRECT, RedirectUrl,
};
use htui_agent::auth::{
    AUTH_IDLE_CAP, AuthChoice, AuthEvent, AuthFlow, AuthOutcome, BrowserPolicy, OpenerCommand,
    open_url,
};
use htui_agent::box_probe;
use htui_agent::box_probe::hardware::{HardwareSource, SystemHardware};
use htui_agent::driver::{
    AgentDriver, AgentSession, AgentSessionRef, DriverCaps, PermissionAnswer, PermissionDefault,
    PermissionPolicy, PermissionRequestId, SessionSpec, ToolExposure,
};
use htui_agent::error::DriverError;
use htui_agent::event::{
    DriverEnvelope, DriverEvent, OtherEvent, StopReason, ToolCallEvent, ToolKind,
};
use htui_agent::install::tool::{ToolEntry, ToolPlanRequest};
use htui_agent::install::{
    InstallConfig, InstallError, InstallJob, InstallOutcome, InstallPlan, InstallProgress,
    Installer, PlanError, install, plan as plan_install,
};
use htui_agent::launch::{AgentLaunch, AgentSettings};
use htui_agent::probe::{
    ProbeContext, ProbeEnv, ProbeOutcome, ProbeSnapshot, ProbeStatus, SpawnTier2, agent_box_row,
    probe_agent, probe_snapshot,
};
use htui_agent::record::{
    AnsweredBy, CapBasis, CapBreach, QuotaLatch, RecordError, Recorder, RunCap,
    enforce_breach as enforce_cap_breach,
};
use htui_agent::registry::{DriverFactory, caps_for};
use htui_agent::{ToolJob, ToolOutcome, ToolPlan, ToolSeed, install_tool, plan_tool_install};
use htui_core::model::{
    Agent, AgentBox, AgentId, BoxId, ChatRunSpec, EntryStatus, ItemId, PER_TOKEN_CAP_BATCH,
    Project, ProjectCaps, ProjectId, QuotaSource, RunStatus, Scope, SessionEvent, StepId,
    StepOpening, Transport,
};
use htui_core::prompt::edit_help::{self, HelpPrompt};
use htui_core::prompt::requirement_rewrite::{self, RewritePrompt};
use htui_core::prompt::settings::resolve_light_model;
use htui_core::prompt::{SectionRefused, scrub_section};
use htui_core::scrub::MinimalScrubber;
use htui_core::secret::{SecretError, SecretSource, project_scope, resolve_project};
use htui_core::store::{ReadStore as _, StoreError, WriteStore};
use htui_orch::OpeningPath;
use htui_orch::promote::{falls_back, record_opening, resume_failed_notice};
use htui_orch::tools::{ToolHost, ToolLease, ToolScope};
use htui_store::{Backend, Writer};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::agent_settings::{AgentWrite, LITERAL_LAUNCH, SET_TOOL_PATHS, parse_tool_path};
use crate::component_host::ComponentHost;
use crate::component_kind_settings;
use crate::secrets_settings::{
    CHECK_SECRET_PROVIDER, CHECK_SECRET_SCOPE, NO_PROVIDER_TO_CHECK, NO_SOURCE_TO_CHECK,
    SecretCheck,
};
use crate::store_worker::{
    AuthFrame, ChatFrame, EDIT_HELP, InstallFrame, NO_LIGHT_MODEL, Origin, REQUIREMENT_REWRITE,
    ReplyEnvelope, RequestEnvelope, Seq, StoreReply, StoreRequest, ToolLatest, UNSOLICITED,
};

/// How long a cancelled session may take the graceful path before its tree is killed.
pub const CANCEL_GRACE: Duration = Duration::from_secs(2);

/// How long a latest version read as `Ok` stays fresh in the runtime's cache (MOD-179 M2-D2).
pub const TOOL_LATEST_TTL: Duration = Duration::from_secs(3600);

/// How long a failed latest read stays fresh (MOD-179 M2-D2): short, so a transient outage does
/// not stick for [`TOOL_LATEST_TTL`], and long enough that a rate-limited read is not retried on
/// every activation of the view.
pub const TOOL_LATEST_RETRY: Duration = Duration::from_secs(300);

/// How long a bundle readiness read stays fresh in the runtime's cache (MOD-128 M2 D5).
///
/// Short on purpose: a daemon warms up and stops within a minute, and a read costs a child per
/// versioned tool and one status command per daemon. A `refresh` bypasses it.
pub const READY_TTL: Duration = Duration::from_secs(30);

/// The runtime's latest-version cache, keyed on the tool seed key (MOD-179 M2-D2): shared with
/// the tasks that fill it, each lock taken briefly and never across an await.
type ToolLatestCache = Arc<Mutex<BTreeMap<String, ToolLatest>>>;

/// The runtime's latest-version reads in flight (MOD-179 review L1): shared with the tasks that
/// make them, as the cache is, each lock taken briefly and never across an await. Whenever both
/// are held, this one is locked first.
type ToolReadsShared = Arc<Mutex<ToolReads>>;

/// The latest-version reads in flight and the requests waiting on them (MOD-179 review L1).
///
/// So a request whose stale keys are all being read already joins those reads instead of sending
/// its own GETs against GitHub's unauthenticated limit: the Settings view asks twice at start,
/// and offline every activation inside the client timeout asks again.
#[derive(Debug, Default)]
struct ToolReads {
    /// Every key a task is reading right now.
    reading: BTreeSet<String>,
    /// Every request waiting on a read, answered from the cache when the last key it waits on
    /// lands.
    waiting: Vec<ToolWaiter>,
}

/// One [`StoreRequest::ToolVersions`] waiting on reads in flight.
#[derive(Debug)]
struct ToolWaiter {
    addr: ReplyAddr,
    /// Every seed key with its entry, in seed order: the rows its answer carries.
    entries: Vec<(String, ToolEntry)>,
    /// The keys whose reads it still waits on.
    keys: BTreeSet<String>,
}

/// What a [`StoreRequest::ToolVersions`] is owed, as [`ask_tool_versions`] finds it.
#[derive(Debug)]
enum ToolAsk {
    /// Every key is fresh: the rows, answered at once.
    Cached(Vec<ToolLatest>),
    /// Every stale key is being read already: the request waits on those reads.
    Joined,
    /// Some stale key is being read by nobody: the read of those keys, for a task to make.
    Read(ToolRead),
}

/// One latest-version read's keys and the right to land them (MOD-179 review L1).
///
/// Landed with [`land`](Self::land). Dropped without landing, it frees its keys, and the
/// requests that wait on any of them are taken off the list: answered with
/// [`tool_versions_failed`] when the drop is a panic unwinding (the task's last word, to every
/// joined address), and not at all when it is an abort, as an aborted task answers nothing.
#[derive(Debug)]
struct ToolRead {
    keys: BTreeSet<String>,
    reads: ToolReadsShared,
    cache: ToolLatestCache,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    landed: bool,
}

/// [`StoreRequest::ToolVersions`]'s name, which its refusals and its panic last word carry.
const TOOL_VERSIONS: &str = "tool_versions";

/// [`StoreRequest::BundleReadiness`]'s name, which its panic last word and its refusals carry.
const BUNDLE_READINESS: &str = "bundle_readiness";

/// Depth of the recorder's render channel.
///
/// Drained by the same task after every `record`, so a full channel is structurally impossible
/// here; the bound exists so a bug cannot buffer a turn without limit.
pub const UI_FRAMES: usize = 256;

/// How old an `agent_box` row may be before a chat starting on it triggers a re-probe.
///
/// `docs/ANA-4.md`:791-793 splits the probe's triggers three ways, and this is the lazy one:
/// "before the first session of the day", because `agy` self-updates in place and a row written
/// yesterday may describe a binary that no longer exists. 24 hours (MOD-2 plan D55).
pub const PROBE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// `HTUI_KEEP_RAW_EVENTS=1` keeps the verbatim wire message on every row (plan D29).
///
/// `project.settings.keep_raw_events` is the real source and has no reader until MOD-15; this is
/// the stand-in, and the default is `false`.
pub const KEEP_RAW_ENV: &str = "HTUI_KEEP_RAW_EVENTS";

/// What `claim_is_free`, `probe` and `ProbeBox` refuse with while a box probe holds the slot
/// (MOD-7 blueprint D27).
pub const BOX_PROBE_RUNNING: &str =
    "a box probe is running on this box; try again once it has finished";

/// What `claim_is_free` refuses with while a probe or a chat's staleness re-probe writes this
/// box. Verb-neutral, because every claim-taking request reads it: an install, a login, a
/// `ProbeBox` and a `SetToolPaths` (MOD-66 review L4).
const BOX_WRITE_RUNNING: &str =
    "a probe or a re-probe is already writing this box; try again once it has finished";

/// [`StoreRequest::ProbeTarget`]'s name (MOD-44 M3, P39): what its refusals and a panicked
/// probe's last word answer as.
pub const PROBE_TARGET: &str = "probe_target";

/// What a second [`StoreRequest::ProbeTarget`] is refused with while one runs (MOD-44 M3, P39):
/// one target probe per process, apart from the box probe's slot.
pub const TARGET_PROBE_RUNNING: &str =
    "a target probe is running on this box; try again once it has finished";

/// What a [`StoreRequest::ProbeTarget`] is refused with while a target install holds the install
/// claim (MOD-131 M4 P58, P62): the install ends with the target's whole re-probe, and a second
/// probe beside it would race it on the target's rows.
pub const TARGET_INSTALL_RUNNING: &str =
    "an agent install on a target is running on this box; probe once it has finished";

/// P39, MOD-131 P12, M3 P43: only a docker, an ssh or an ssh_docker target is probed through
/// [`StoreRequest::ProbeTarget`]; a machine's own (`local`) target is probed with its box.
#[must_use]
pub fn probe_kind_refused(name: &str) -> String {
    format!(
        "target {name}: only a docker, ssh or ssh_docker target is probed here; a machine's own \
         target is probed in Settings \u{203a} Boxes"
    )
}

/// What one box probe did (MOD-7 D13, blueprint D25): the only thing the box probe task ever
/// sends.
///
/// A failure is a field here rather than a [`StoreReply::Failed`], because the registration probe
/// answers at [`UNSOLICITED`] and the shell surfaces a `Failed` only below its freshness gate,
/// which drops that address (blueprint F-D). `observe_reply` sits above the gate and renders
/// [`status_line`](Self::status_line) whatever the address.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoxProbeReport {
    /// `box_tool` rows written.
    pub tools: usize,
    /// `box.probed_tags` written.
    pub probed_tags: Vec<String>,
    /// Enabled agents whose fresh row is `missing` and whose launch declares `discovery.install`.
    pub installable: Vec<String>,
    /// The agent half's failure, when it had one.
    pub agents_failed: Option<String>,
    /// `EffectiveSpec::error`: why a stored `box_probe_spec` was ignored.
    pub spec_error: Option<String>,
    /// The box half's failure (no box, a read or the write); nothing was written.
    pub box_failed: Option<String>,
    /// This box was left alone, already probed by this `htui` under this spec, and the report
    /// exists only to say [`spec_error`](Self::spec_error): every other field is empty.
    pub unchanged: bool,
}

impl BoxProbeReport {
    /// The status-line sentence (blueprint D25): the head, then the install offer, the agent
    /// half's failure and the ignored spec, each only when there is one. An
    /// [`unchanged`](Self::unchanged) report probed nothing, so it says only that and the
    /// ignored spec.
    #[must_use]
    pub fn status_line(&self) -> String {
        use core::fmt::Write as _;

        if self.unchanged {
            return match &self.spec_error {
                Some(error) => format!("box probe unchanged · {error}"),
                None => "box probe unchanged".to_owned(),
            };
        }
        let mut line = match &self.box_failed {
            Some(message) => format!("box probe failed: {message}"),
            None if self.probed_tags.is_empty() => {
                format!("box probed: {} tools · no tags", self.tools)
            }
            None => format!(
                "box probed: {} tools · tags {}",
                self.tools,
                self.probed_tags.join(", ")
            ),
        };
        if !self.installable.is_empty() {
            let verb = if self.installable.len() == 1 {
                "is"
            } else {
                "are"
            };
            let _ = write!(
                line,
                " · {} {verb} missing and can be installed: Settings > Agents, i",
                self.installable.join(", ")
            );
        }
        if let Some(message) = &self.agents_failed {
            let _ = write!(line, " · agent probe failed: {message}");
        }
        if let Some(error) = &self.spec_error {
            let _ = write!(line, " · {error}");
        }
        line
    }
}

/// What one target probe did (MOD-44 M3, P39): the only thing a target probe's task sends.
///
/// A failure is the `outcome`'s `Err` rather than a [`StoreReply::Failed`]: from the spawn on the
/// probe answers exactly once with this, whatever happened, and a probe that failed has still
/// recorded its error on the target when it could.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetProbeReport {
    /// The target probed.
    pub target: htui_core::model::TargetId,
    /// Its name, for the status line; the id's text when the target could not be read.
    pub name: String,
    /// What the target reads after the probe, or why the probe failed.
    pub outcome: Result<ProbedTarget, String>,
    /// The agents to log in, from the rows the probe wrote (P40).
    pub login: Vec<htui_agent::docker::probe::LoginHint>,
}

/// A target probe that answered and was recorded (MOD-44 M3, P39).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbedTarget {
    /// The target's status as written, over its container box and host.
    pub status: htui_core::model::TargetStatus,
    /// How many `agent_box` rows the probe wrote on the container box.
    pub agents_written: usize,
}

impl TargetProbeReport {
    /// The status-line sentence (P39): `target <name> probed: <status> · <n> agent rows`, then
    /// the agents to log in when there are any; or `target <name> probe failed: <why>`, with the
    /// why's first non-blank line.
    #[must_use]
    pub fn status_line(&self) -> String {
        match &self.outcome {
            Ok(probed) => {
                let mut line = format!(
                    "target {} probed: {} \u{b7} {}",
                    self.name,
                    probed.status,
                    crate::ui::kit::label::plural(probed.agents_written, "agent row", "agent rows")
                );
                if !self.login.is_empty() {
                    let names: Vec<&str> = self
                        .login
                        .iter()
                        .map(|hint| hint.agent_name.as_str())
                        .collect();
                    line.push_str(" \u{b7} log in: ");
                    line.push_str(&names.join(", "));
                }
                line
            }
            Err(why) => format!(
                "target {} probe failed: {}",
                self.name,
                why.lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .unwrap_or_default()
            ),
        }
    }
}

/// Where a reply goes: the request that asked, by `seq` and origin.
#[derive(Debug, Clone)]
pub struct ReplyAddr {
    /// The `seq` of the request being answered.
    pub seq: Seq,
    /// Who asked.
    pub origin: Origin,
}

/// What the worker asks a live chat to do. Each carries the address of the request that asked, so
/// exactly one reply goes back for it.
#[derive(Debug)]
pub enum ChatCommand {
    /// A follow-up turn.
    Send {
        /// The user's text.
        text: String,
        /// Who to answer.
        reply: ReplyAddr,
    },
    /// An answer to a parked permission request.
    Answer {
        /// Which request.
        request_id: PermissionRequestId,
        /// The chosen option, or a cancellation.
        answer: PermissionAnswer,
        /// Who to answer.
        reply: ReplyAddr,
    },
    /// End the session.
    Cancel {
        /// Who to answer; `None` when the runtime is shutting every chat down.
        reply: Option<ReplyAddr>,
    },
}

/// One live chat, as the worker sees it.
pub struct LiveChat {
    /// The command channel into [`run_chat`].
    commands: mpsc::UnboundedSender<ChatCommand>,
    /// What the driver can do, for the tab's capability banner.
    caps: DriverCaps,
    /// The spawned task, when production spawned one.
    task: Option<JoinHandle<()>>,
    /// Where the chat's frames go, for [`StoreRequest::ChatFollow`] and a refused promotion to
    /// move (blueprint D185). The address alone, not a sender: a runtime holding a reply sender
    /// per chat would keep the reply channel open after every session had ended.
    stream: Stream,
}

impl core::fmt::Debug for LiveChat {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LiveChat")
            .field("caps", &self.caps)
            .field("closed", &self.commands.is_closed())
            .field("spawned", &self.task.is_some())
            .finish()
    }
}

/// Which half of an install is running (MOD-20 D18).
///
/// One claim covers both, because they are one action from the user's side and because two of
/// them for the same registry id would race each other on `.staging/` (blueprint H-10). The
/// distinction is kept anyway: what a stuck runtime is doing is the first question asked of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LivePhase {
    /// A pre-flight is reading the registry.
    Planning,
    /// A confirmed plan is being fetched, unpacked and probed.
    Installing,
}

/// The one install this runtime allows at a time (MOD-20 D18).
///
/// The token, not the handle, is how this is stopped: `abort()` drops a future at its next await
/// and can neither sweep the staging entry nor send the frame the section is waiting on — and it
/// does not stop the blocking thread an unpack runs on at all (blueprint P-3, hazard H-8).
/// `AgentRuntime::shutdown` therefore cancels **before** it aborts.
pub struct LiveInstall {
    /// What this install is for: a registry row or a tool seed key (MOD-179 D11).
    subject: InstallSubject,
    /// Planning or installing; both hold the claim.
    phase: LivePhase,
    /// Tripped by [`StoreRequest::InstallCancel`] and by shutdown.
    cancel: CancellationToken,
    /// The task that answers the request.
    task: JoinHandle<()>,
}

impl core::fmt::Debug for LiveInstall {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LiveInstall")
            .field("subject", &self.subject)
            .field("phase", &self.phase)
            .field("finished", &self.task.is_finished())
            .finish()
    }
}

/// What the one install claim is held for (MOD-179 D11).
///
/// One claim for both targets: an agent install's re-probe writes `agent_box` and a tool install's
/// writes `box_tool`, and the box probe writes both, so each excludes the other and the probe
/// exactly as two agent installs do. Displayed as the tail of every refusal that names the holder.
#[derive(Debug, Clone, PartialEq, Eq)]
enum InstallSubject {
    /// An adapter install for this registry row.
    Agent(AgentId),
    /// A developer tool install for this tool seed key.
    Tool(String),
    /// An adapter install for this registry row on an ssh or ssh_docker target (MOD-131 M4
    /// P58). It ends with the target's whole re-probe, so it also excludes a target probe.
    Target {
        /// The target installed on.
        target: htui_core::model::TargetId,
        /// The registry row installed for.
        agent: AgentId,
    },
}

impl core::fmt::Display for InstallSubject {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Agent(agent_id) => write!(f, "agent {agent_id}"),
            Self::Tool(key) => write!(f, "tool `{key}`"),
            Self::Target { target, agent } => write!(f, "agent {agent} on target {target}"),
        }
    }
}

/// The one refusal of an `auth_choose` that leaves the login **running** (review L-4).
///
/// `run_auth` takes the choice sender exactly once, so a second choice is refused rather than
/// dropped — the pane hears back for every request it spends. But the other two refusals of that
/// request ("no login is running", "this login has ended") mean the flow is *gone* and this one
/// means it is very much there, and a section that treated them alike would clear its pane and
/// leave a live adapter with no `x` to cancel it.
///
/// A constant rather than a literal at each end because both ends are in this crate: the settings
/// section matches on this exact value, and a sentence the compiler links is not a sentence one
/// side can reword without the other.
pub const AUTH_ALREADY_CHOSEN: &str = "a method was already chosen";

/// What a request into a login is told when no login is held at all (`auth_command`,
/// `auth_cancel`).
///
/// Public for [`LOGIN_ENDED`]'s reason (review L-3): the settings section reads a refused
/// `auth_deliver` carrying either as "the flow is gone", and a sentence the compiler links is not
/// one either side can reword alone. The tests still pin the literal text.
pub const NO_LOGIN_RUNNING: &str = "no login is running";

/// What every request a finished login can no longer serve is told (MOD-22 D287): a command
/// `auth_command` could not send, one still queued when the flow ended, and a delivery the flow's
/// end overtook.
///
/// Public for [`AUTH_ALREADY_CHOSEN`]'s reason: the settings section matches on this exact value
/// (a refused `auth_deliver` carrying it means the flow is gone, not that one delivery was
/// answered no), and a sentence the compiler links is not one either side can reword alone.
pub const LOGIN_ENDED: &str = "this login has ended";

/// What the worker asks a live login to do (MOD-21 D18).
///
/// The [`ChatCommand`] shape, and for the same reason: there are two things a running flow can be
/// told, each answered at the address of the request that asked. A `oneshot` on the runtime would
/// carry one of them, and the opener has to run somewhere the runtime can name — `background`
/// would trip `AgentRuntime::claim_is_free`'s "a probe is running", and a bare `tokio::spawn`
/// would be a task nobody owns.
#[derive(Debug)]
pub enum AuthCommand {
    /// The user picked from the live method list.
    Choose {
        /// The method, or a logout.
        choice: AuthChoice,
        /// Who to answer, and whose `seq` every later frame of the flow carries.
        reply: ReplyAddr,
    },
    /// Open the link the pane is showing.
    Open {
        /// The link, as the adapter printed it.
        url: String,
        /// Who to answer, once.
        reply: ReplyAddr,
    },
    /// Relay a pasted redirect to the flow's own loopback listener (MOD-22 D269).
    ///
    /// Validated again here against the flow's own record of the advertised redirect, never the
    /// pane's. The address is a credential for the length of the one `GET` (the credential rule
    /// of `htui_agent::auth::loopback`), and [`RedirectUrl`]'s `Debug` keeps this enum's derive
    /// safe.
    Deliver {
        /// The pasted address.
        url: RedirectUrl,
        /// Who to answer, once.
        reply: ReplyAddr,
    },
}

/// The one login this runtime allows at a time (MOD-21 D18, D19).
///
/// Cancelled through the token rather than aborted, for [`LiveInstall`]'s reason: the task owes
/// its stream a last frame, and it owns the child that has to be killed and reaped before it can
/// send one.
pub struct LiveAuth {
    /// Which registry row this login is for.
    agent_id: AgentId,
    /// Tripped by [`StoreRequest::AuthCancel`], by shutdown, and (as its child, inside
    /// `htui-agent`) by the idle clock.
    cancel: CancellationToken,
    /// Into [`run_auth`]. Closed means the flow has ended.
    commands: mpsc::UnboundedSender<AuthCommand>,
    /// The task that answers the request.
    task: JoinHandle<()>,
    /// MOD-21 D19: the row's `(agent_id, box_id)` re-probe claim, held for the flow's **whole**
    /// life so a chat started during the browser round trip cannot re-probe the row under it and
    /// record `unauthenticated` seconds before the flow's own probe records `ready` (blueprint
    /// H-16). Released by `Drop` when the runtime lets go of this value.
    _claim: ReprobeClaim,
}

impl core::fmt::Debug for LiveAuth {
    /// Ids and finishedness, never a line, a link or an environment (`R-SEC-2`, blueprint H-5).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LiveAuth")
            .field("agent_id", &self.agent_id)
            .field("finished", &self.task.is_finished())
            .field("closed", &self.commands.is_closed())
            .finish()
    }
}

/// A chat's session future: production spawns it, the harness polls it inline (plan D30).
pub type ChatTask = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// What [`AgentRuntime::serve`] decided about one request.
pub enum Served {
    /// Answer with this reply, now.
    Reply(StoreReply),
    /// A task the runtime owns answers this request itself, exactly once — the session task for a
    /// chat command, the probe task for [`StoreRequest::ProbeAgents`], the tool-paths task for
    /// [`StoreRequest::SetToolPaths`] (MOD-66 D7).
    Deferred,
    /// A chat is starting; the caller spawns (or polls) the future and attaches the handle.
    Start {
        /// The step the chat records against.
        step_id: StepId,
        /// The session future.
        task: ChatTask,
    },
}

impl core::fmt::Debug for Served {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Reply(reply) => f.debug_tuple("Reply").field(reply).finish(),
            Self::Deferred => f.write_str("Deferred"),
            Self::Start { step_id, .. } => {
                f.debug_struct("Start").field("step_id", step_id).finish()
            }
        }
    }
}

/// Every live chat this process owns.
pub struct AgentRuntime {
    factory: DriverFactory,
    live: HashMap<StepId, LiveChat>,
    /// A [`StoreRequest::ChatFollow`] served before the bind opened its chat (T7): the Chat tab
    /// follows when its promotion answers, which can be before `bind_promoted` has run. One slot,
    /// so memory is bounded; `bind_promoted` takes it on every path, so none outlives a promotion.
    pending_follow: Option<(StepId, ReplyAddr)>,
    started: Vec<StepId>,
    grace: Duration,
    /// Tasks this runtime spawned that answer a request of their own: today the probe's (MOD-2
    /// D53), a chat's staleness re-probe's (plan D55), the prompt preview's (plan D102) and a
    /// `SetToolPaths` write's (MOD-66 D8, tagged [`Writes::ToolPaths`]). Swept
    /// when finished, awaited by [`finish_background`](Self::finish_background), aborted by
    /// [`shutdown`](Self::shutdown).
    ///
    /// The runtime owns the handle for the same reason it owns a chat's: a bare `tokio::spawn`
    /// inside the worker loop would leave a probe with a 60-second handshake running after the UI
    /// is gone, with nobody able to name it.
    ///
    /// One collection of two kinds of task: some **write `agent_box`**, some only read. The split
    /// is [`Background`]'s tag, stated once at each push site, and
    /// [`claim_is_free`](Self::claim_is_free) consults the writing half — a preview holds no claim,
    /// so holding `j` in the Backlog detail no longer refuses `i` in Settings (MOD-31 D5).
    /// [`background_len`](Self::background_len) counts them all; the half is
    /// [`writing_background_len`](Self::writing_background_len).
    background: Vec<Background>,
    /// The rows a `ChatStart` re-probe is running for, so two overlapping chats do not each start
    /// one for the same `(agent_id, box_id)` (blueprint H-9).
    ///
    /// On the runtime because that is the only thing both triggers outlive: the staleness re-probe
    /// is a task this struct owns, the D60 one runs inside a chat task, and neither can see the
    /// other from where it lives.
    reprobe_claims: ReprobeClaims,
    /// The in-flight [`StoreRequest::PromptPreview`] task per asking [`Origin`], so the next one
    /// from that origin can cancel it (review finding M3).
    ///
    /// Keyed on the origin rather than held one deep, because two origins can each be waiting on a
    /// preview of their own and neither supersedes the other. An entry names a task that is also in
    /// [`background`](Self::background) — this map owns the *right to cancel*, not the task.
    ///
    /// Without it, holding `j` across thirty rows spawned thirty tasks, each doing eight store
    /// reads against an eight-connection pool and assembling to the token budget. The shell's
    /// staleness index dropped twenty-nine of the replies, but only *after* their reads were paid
    /// for, and the worker's own `Item`/`Runs` reads queued behind them on `acquire`. Nothing was
    /// ever blocked (`R-NF-3` held throughout); the UI simply waited on Postgres for work whose
    /// answer was already known to be unwanted.
    previews: HashMap<Origin, AbortHandle>,
    /// Where an install would read the registry from and write its tree to (MOD-20 D18).
    ///
    /// `None` until [`with_installer`](Self::with_installer) or [`production`](Self::production):
    /// a runtime built by [`new`](Self::new) refuses `i` by saying it has no installer, so no test
    /// can reach the real registry by forgetting to inject one.
    ///
    /// The **config**, not an [`Installer`]: the clients are built inside the task that uses them
    /// (blueprint P-13), which is what keeps a client that cannot be built from panicking on the
    /// loop and keeps `production()` from opening a socket nobody asked for.
    installer: Option<InstallConfig>,
    /// The tool seed a tool install reads (MOD-179): `None` is the compiled
    /// [`seed`](htui_agent::install::tool::seed), and a test injects its own through
    /// [`with_tool_seed`](Self::with_tool_seed).
    tool_seed: Option<Arc<ToolSeed>>,
    /// Every seed key's latest version as last read (MOD-179 M2-D2): by a
    /// [`StoreRequest::ToolVersions`] task, or by a tool plan's own read. An `Ok` is fresh for
    /// [`TOOL_LATEST_TTL`], an `Err` for [`TOOL_LATEST_RETRY`].
    tool_latest: ToolLatestCache,
    /// The latest-version reads in flight and the requests joined to them (MOD-179 review L1).
    tool_reads: ToolReadsShared,
    /// The last bundle readiness read, the read in flight and the requests joined to it (MOD-128
    /// M2 D5). In memory only: nothing about readiness is stored (D8).
    bundle_ready: ReadyShared,
    /// The install running right now, if any: an agent's or a tool's (MOD-179 D11).
    install: Option<LiveInstall>,
    /// The login running right now, if any (MOD-21 D18).
    ///
    /// One deep, and it shares [`claim_is_free`](Self::claim_is_free) with the install and the
    /// probe: all three end by writing `agent_box`, and two of them at once are a last-write-wins
    /// on one row (MOD-21 D19).
    auth: Option<LiveAuth>,
    /// What [`StoreRequest::AuthOpen`] spawns (MOD-21 D17, blueprint P-5).
    ///
    /// [`OpenerCommand::Platform`] in production. The injected seam a login case needs: `set_var`
    /// is forbidden here, so a test that must not launch the maintainer's browser says so as data.
    opener: OpenerCommand,
    /// What a delivered paste may wait for (MOD-22 D267, D278).
    ///
    /// [`DeliverLimits::default`] in production; a login case injects milliseconds through
    /// [`with_deliver_limits`](Self::with_deliver_limits).
    deliver_limits: DeliverLimits,
    /// The box probe running right now, if any (MOD-7 D11, blueprint D27).
    ///
    /// One deep, and it holds the same claim as the install, the login and the agent probe: it
    /// ends by probing every agent row on this box, which writes `agent_box`. Swept when finished,
    /// awaited by [`finish_background`](Self::finish_background), aborted by
    /// [`shutdown`](Self::shutdown); its version children die with their `ChildGuard`s.
    box_probe: Option<JoinHandle<()>>,
    /// Whether [`on_online`](Self::on_online) probes at all (MOD-7 D11). Only the binary's entry
    /// point opts in, through [`with_registration_probe`](Self::with_registration_probe): a test
    /// or harness that drives an `Online` swap never probes the maintainer's box by accident.
    registration_probe: bool,
    /// A registration probe [`on_online`](Self::on_online) found the claim held for, waiting for
    /// the claim to come free (MOD-179 M1 R1b).
    ///
    /// Skipping it outright was only safe while every holder left the box row unstamped: a tool
    /// install records a whole box probe, so the next launch's decision reads "probed" and the
    /// agent probe the registration ends with never runs. [`serve`](Self::serve) starts it after
    /// the first request it answers with the claim free, and
    /// [`finish_background`](Self::finish_background) once it has awaited every holder.
    deferred_registration: Option<DeferredRegistration>,
    /// The env every box probe and `ProbeAgents` resolve through when a test injected one
    /// (blueprint D35); `None` is [`ProbeEnv::host`] over the working directory.
    probe_env: Option<ProbeEnv>,
    /// The hardware seam the box probe reads when a test injected one; `None` is
    /// [`SystemHardware::host`].
    hardware: Option<Arc<dyn HardwareSource>>,
    /// MOD-11 D11: htui's MCP host, which every chat opens one lease on (OQ-8); `None` keeps
    /// every chat's `mcp` empty.
    tools: Option<Arc<dyn ToolHost>>,
    /// MOD-55 review M2: what [`with_session_env`](Self::with_session_env) seeded. Test-only.
    #[cfg(test)]
    session_env: BTreeMap<String, String>,
    /// MOD-10 D15: the process's secret source, which every chat on a provider project resolves
    /// through in its own task; `None` refuses those chats (`secrets_refused`) and leaves the rest
    /// untouched.
    secrets: Option<Arc<dyn SecretSource>>,
    /// MOD-117 M1 D12: raised while a [`StoreRequest::UpdateComponentCatalogue`] task runs, so a
    /// second is refused with [`CATALOGUE_UPDATE_RUNNING`]. The task holds a
    /// [`CatalogueUpdateRunning`] that lowers it when the task ends, panics or is aborted, before
    /// any answer goes out.
    catalogue_update: Arc<AtomicBool>,
    /// The target probe running right now, if any (MOD-44 M3, P39): one per process, apart from
    /// [`box_probe`](Self::box_probe). It writes the container box's rows, not this box's, so it
    /// holds no claim. Swept when finished, awaited by
    /// [`finish_background`](Self::finish_background), aborted by [`shutdown`](Self::shutdown);
    /// its docker calls die with their children and the probe container is removed from a task
    /// of its own.
    target_probe: Option<JoinHandle<()>>,
    /// The docker CLI a target probe drives when a test injected one (P50); `None` is `docker`
    /// on the probe env's `PATH`.
    docker_cli: Option<htui_agent::docker::cli::DockerCli>,
    /// The ssh client an ssh target's probe drives when a test injected one (MOD-131 P12); `None`
    /// is `ssh` on the probe env's `PATH`.
    ssh_cli: Option<htui_agent::ssh::cli::SshCli>,
    /// The helper an ssh target's probe uploads when a test named one (MOD-131 P12); `None` is
    /// this process's own executable.
    ssh_helper: Option<std::path::PathBuf>,
    /// MOD-117 M3 D10: the process's component host, which the component requests are served
    /// through, each in a task of its own; `None` (`--demo`, a harness without one) answers them
    /// [`COMPONENTS_OFF`].
    components: Option<Arc<ComponentHost>>,
}

impl core::fmt::Debug for AgentRuntime {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AgentRuntime")
            .field("adapters", &self.factory.adapter_ids())
            .field("live", &self.live.len())
            .field("box_probe", &self.box_probe.is_some())
            .field("target_probe", &self.target_probe.is_some())
            .field(
                "deferred_registration",
                &self.deferred_registration.is_some(),
            )
            .finish()
    }
}

/// A registration probe waiting for the claim (MOD-179 M1 R1b), with what
/// [`finish_background`](AgentRuntime::finish_background) starts it through; `serve` uses its own
/// backend instead, which is the one the loop holds now.
struct DeferredRegistration {
    /// The backend of the `Online` swap that asked.
    backend: Backend,
    /// Where the probe's one report goes.
    replies: mpsc::UnboundedSender<ReplyEnvelope>,
    /// Whether the probe still decides by the box row's stamp. Cleared once a tool install is
    /// seen holding the claim: it records a box probe of its own, so the stamp would read
    /// "probed" and skip the agent probe the registration exists to run.
    decide: bool,
}

/// One task this runtime owns in [`background`](AgentRuntime::background), and what it writes (MOD-31 D1).
///
/// The collection mixes two kinds of work and the guard consults only one of them: a probe and a
/// chat's staleness re-probe both end by writing `agent_box`, and a prompt preview **reaches no
/// write method** (plan D102) — it reads a dozen tables, walks the filesystem and records nothing.
/// So a preview held in the Backlog detail used to refuse an install, a login, a `ProbeBox` and a
/// connect's registration probe, with a sentence about a probe that was not running.
///
/// The tag is a promise and the constructor is where it is made. There is no bool field and no
/// other way in, so a fifth push site has to name what its task does rather than pass a guess —
/// and a reviewer greps for `Background::reading` and checks each against the task it names.
struct Background {
    /// The task. Reached only through [`task`](Self::task) and [`into_task`](Self::into_task), so
    /// nothing outside this module can take the handle and drop the tag.
    task: JoinHandle<()>,
    /// What the task writes, decided once, at the push site that knows the spawned future.
    writes: Writes,
}

/// What a background task writes, and therefore whether it holds the install claim (MOD-31 D1).
///
/// An enum rather than a bool for [`LivePhase`](LivePhase)'s reason: the name is the claim, and
/// `reads: true` at a push site would be a maintainer's guess with nothing to grep for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writes {
    /// The task ends by writing `agent_box` for at least one row.
    AgentBox,
    /// The task reaches no write method: it reads, and answers on the reply channel.
    Nothing,
    /// A `SetToolPaths` task for this agent (MOD-66 D8): it writes `agent_box`, so it holds the
    /// claim exactly as [`Writes::AgentBox`] does, **and** `ProbeAgents` refuses beside it. The
    /// agent is named so the refusal can say whose write to wait for.
    ToolPaths(AgentId),
}

impl Background {
    /// A task that **writes `agent_box`** for at least one row, so
    /// [`claim_is_free`](AgentRuntime::claim_is_free) must see it.
    ///
    /// The promise: a task pushed here is one an install's re-probe would race on the same row
    /// (hazard H-10, MOD-21 D19), and the guard is entitled to refuse the install beside it. A task
    /// that writes nothing, or that writes some other table, does not belong here.
    fn writing(task: JoinHandle<()>) -> Self {
        Self {
            task,
            writes: Writes::AgentBox,
        }
    }

    /// A task that **reaches no write method** (plan D102's "the preview writes nothing").
    ///
    /// The promise: the task records nothing, so it holds no claim and leaves no row for an
    /// install to race. Promoting the preview to [`writing`](Self::writing) the day `run_preview`
    /// grows a write is one word at one call site — which is the whole reason the tag lives here
    /// and not in the guard.
    fn reading(task: JoinHandle<()>) -> Self {
        Self {
            task,
            writes: Writes::Nothing,
        }
    }

    /// A `SetToolPaths` task (MOD-66 D8, B4). In `background`, not in a slot of its own, so the
    /// sweep, [`finish_background`](AgentRuntime::finish_background),
    /// [`shutdown`](AgentRuntime::shutdown) and `writing_background_len` all cover it unchanged.
    fn writing_tool_paths(task: JoinHandle<()>, agent_id: AgentId) -> Self {
        Self {
            task,
            writes: Writes::ToolPaths(agent_id),
        }
    }

    /// The agent of a running `SetToolPaths`, or `None` for every other task.
    fn tool_paths(&self) -> Option<AgentId> {
        match self.writes {
            Writes::ToolPaths(agent_id) => Some(agent_id),
            Writes::AgentBox | Writes::Nothing => None,
        }
    }

    /// The task, borrowed: for the sweep, which looks at every entry and keeps most of them.
    fn task(&self) -> &JoinHandle<()> {
        &self.task
    }

    /// The task, by move: for the wait and the abort, which consume the entry.
    fn into_task(self) -> JoinHandle<()> {
        self.task
    }

    /// Whether this task writes `agent_box`, which is the one question
    /// [`claim_is_free`](AgentRuntime::claim_is_free) asks of the collection.
    fn writes_agent_box(&self) -> bool {
        matches!(self.writes, Writes::AgentBox | Writes::ToolPaths(_))
    }
}

/// What a second [`StoreRequest::UpdateComponentCatalogue`] is refused with while one runs
/// (MOD-117 M1 D12).
pub const CATALOGUE_UPDATE_RUNNING: &str = "an update is already running";

/// What every component request is answered with by a runtime that has no component host
/// (MOD-117 M3 D10): `--demo`, where nothing may start a container.
pub const COMPONENTS_OFF: &str = "start and stop are off under --demo";

/// The component request `name` refused with [`COMPONENTS_OFF`].
fn components_off(name: &'static str) -> Served {
    Served::Reply(StoreReply::Failed {
        request: name,
        message: COMPONENTS_OFF.to_owned(),
    })
}

/// What `claim_is_free` and `ProbeAgents` refuse with while a `SetToolPaths` write runs (MOD-66
/// B5): its own sentence, naming the write and the row, where the generic
/// [`BOX_WRITE_RUNNING`] names a probe (F-7).
fn tool_paths_running(agent_id: AgentId) -> String {
    format!("a tool-paths write is running for agent {agent_id}; try again once it has finished")
}

impl AgentRuntime {
    /// A runtime over a transport registry.
    #[must_use]
    pub fn new(factory: DriverFactory) -> Self {
        Self {
            factory,
            live: HashMap::new(),
            pending_follow: None,
            started: Vec::new(),
            grace: CANCEL_GRACE,
            background: Vec::new(),
            reprobe_claims: ReprobeClaims::default(),
            previews: HashMap::new(),
            installer: None,
            tool_seed: None,
            tool_latest: ToolLatestCache::default(),
            tool_reads: ToolReadsShared::default(),
            bundle_ready: ReadyShared::default(),
            install: None,
            auth: None,
            opener: OpenerCommand::Platform,
            deliver_limits: DeliverLimits::default(),
            box_probe: None,
            registration_probe: false,
            deferred_registration: None,
            probe_env: None,
            hardware: None,
            tools: None,
            #[cfg(test)]
            session_env: BTreeMap::new(),
            secrets: None,
            catalogue_update: Arc::new(AtomicBool::new(false)),
            target_probe: None,
            docker_cli: None,
            ssh_cli: None,
            ssh_helper: None,
            components: None,
        }
    }

    /// MOD-11 D11: every chat this runtime starts or binds opens a lease on `tools` (the TUI's
    /// `McpHost<Backend>`, shared with its run runtime).
    #[must_use]
    pub fn with_tool_host(mut self, tools: Arc<dyn ToolHost>) -> Self {
        self.tools = Some(tools);
        self
    }

    /// MOD-10 D15: every chat this runtime starts or binds on a provider project resolves its
    /// secrets through `source` (the TUI's `KeyringInfisical`, shared with its run runtime).
    #[must_use]
    pub fn with_secret_source(mut self, source: Arc<dyn SecretSource>) -> Self {
        self.secrets = Some(source);
        self
    }

    /// MOD-117 M3 D10: the component requests are served through `host` (the process's one,
    /// shared with the run runtime's `LocalComponents`, so both take its compose lock).
    #[must_use]
    pub fn with_components(mut self, host: Arc<ComponentHost>) -> Self {
        self.components = Some(host);
        self
    }

    /// Opts in to the registration probe (MOD-7 D11): only the binary's entry point does.
    #[must_use]
    pub fn with_registration_probe(mut self) -> Self {
        self.registration_probe = true;
        self
    }

    /// The env and hardware every box probe and `ProbeAgents` use (MOD-7 D11, blueprint D35).
    ///
    /// The injected seam H-7 needs: a test hands in a fake `PATH` and fixed facts, so no case
    /// spawns a real host tool or reads this box's hardware.
    #[must_use]
    pub fn with_probe_env(mut self, env: ProbeEnv, hardware: Arc<dyn HardwareSource>) -> Self {
        self.probe_env = Some(env);
        self.hardware = Some(hardware);
        self
    }

    /// Whether a box probe is still running.
    #[must_use]
    pub fn box_probe_running(&self) -> bool {
        self.box_probe
            .as_ref()
            .is_some_and(|task| !task.is_finished())
    }

    /// The docker CLI every target probe drives (MOD-44 M3, P50): a test's fake. Without it a
    /// probe finds `docker` on the probe env's `PATH`.
    #[must_use]
    pub fn with_docker_cli(mut self, cli: htui_agent::docker::cli::DockerCli) -> Self {
        self.docker_cli = Some(cli);
        self
    }

    /// The ssh client every ssh target's probe drives (MOD-131 P12): a test's fake. Without it a
    /// probe finds `ssh` on the probe env's `PATH`.
    #[must_use]
    pub fn with_ssh_cli(mut self, cli: htui_agent::ssh::cli::SshCli) -> Self {
        self.ssh_cli = Some(cli);
        self
    }

    /// The helper an ssh target's probe uploads (MOD-131 P12): a test's, since under `cargo test`
    /// this process's executable is the test binary. Without it the helper is this process's
    /// executable.
    #[must_use]
    pub fn with_ssh_helper(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.ssh_helper = Some(path.into());
        self
    }

    /// Whether a target probe is still running (MOD-44 M3, P39).
    #[must_use]
    pub fn target_probe_running(&self) -> bool {
        self.target_probe
            .as_ref()
            .is_some_and(|task| !task.is_finished())
    }

    /// Whether a target install holds the install claim (MOD-131 M4 P58): its re-probe is the
    /// target's whole probe, so a `ProbeTarget` waits for it.
    fn target_install_running(&self) -> bool {
        self.install.as_ref().is_some_and(|live| {
            matches!(live.subject, InstallSubject::Target { .. }) && !live.task.is_finished()
        })
    }

    /// Called by the store loop right after each `go_online` (MOD-7 D11, blueprint D26). Awaits
    /// nothing: at most it spawns the registration probe into the box probe slot, whose task
    /// decides whether this box needs one.
    ///
    /// It checks no backend kind, and neither call site guards it: the store loop's
    /// `ConnEvent::Online` arm and its `ApplyMigrations` arm each call it right after a
    /// `go_online`, and `--demo` and the harness run on [`Backend::Memory`], which never reaches
    /// one. Opting in is the other half: only the binary turns
    /// [`with_registration_probe`](Self::with_registration_probe) on. A claim held elsewhere (a
    /// box probe, a login, an install or a background probe) defers the probe, silently (R-12),
    /// until the claim comes free: [`serve`](Self::serve) starts it after the first request it
    /// answers with the claim free, and [`finish_background`](Self::finish_background) after it
    /// has awaited every holder. A later swap replaces a deferred probe with its own, keeping a
    /// deferred `decide: false`.
    ///
    /// Deferred rather than skipped (MOD-179 M1 R1b): a tool install records a whole box probe,
    /// stamping the box with this `htui` and this spec, so a probe skipped beside one would be
    /// skipped for good — the next launch's decision reads "probed" and the agent probe the
    /// registration ends with never runs. A probe deferred past a tool install therefore runs
    /// without that decision.
    pub fn on_online(&mut self, backend: &Backend, replies: &mpsc::UnboundedSender<ReplyEnvelope>) {
        if !self.registration_probe {
            return;
        }
        self.sweep_finished();
        // A swap keeps a deferred probe's `decide: false`: the tool install that deferred it may
        // already have stamped the box, and deciding now would skip the agent probe for good.
        let decide = self
            .deferred_registration
            .take()
            .is_none_or(|deferred| deferred.decide);
        self.start_registration(backend, replies, decide);
    }

    /// Starts the registration probe, or defers it while the claim is held (MOD-179 M1 R1b).
    fn start_registration(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        decide: bool,
    ) {
        if let Err(err) = self.claim_is_free() {
            tracing::info!(reason = %err, "the registration probe waits for the claim");
            self.deferred_registration = Some(DeferredRegistration {
                backend: backend.clone(),
                replies: replies.clone(),
                decide: decide && !self.tool_install_holds_the_claim(),
            });
            return;
        }
        let Some(writer) = backend.writer() else {
            return;
        };
        let (env, hardware) = match self.probe_env() {
            Ok(found) => found,
            Err(err) => {
                tracing::warn!(%err, "the registration probe has no env to probe through");
                return;
            }
        };
        let frames = Frames::new(
            replies.clone(),
            ReplyAddr {
                seq: UNSOLICITED,
                origin: Origin::App,
            },
        );
        let answer = frames.answer(registration_probe_failed);
        self.box_probe = Some(tokio::spawn(answering(
            "box probe",
            run_box_probe(BoxProbeArgs {
                backend: backend.clone(),
                writer,
                env,
                hardware,
                decide,
                frames,
            }),
            Some(answer),
        )));
    }

    /// Starts a deferred registration probe through `backend` once the claim is free, or keeps it
    /// waiting (MOD-179 M1 R1b).
    ///
    /// `backend` and `replies` are the caller's, so a probe resumed from [`serve`](Self::serve)
    /// reads and writes through the backend the loop holds now rather than the one it held at
    /// the swap; an offline one has no writer, and the next `Online` swap asks again.
    fn resume_registration(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
    ) {
        let Some(deferred) = self.deferred_registration.take() else {
            return;
        };
        self.sweep_finished();
        self.start_registration(backend, replies, deferred.decide);
    }

    /// Whether the install claim is held by a tool install past its pre-flight (MOD-179 D11): the
    /// install ends by recording a box probe, which stamps the box row the registration probe
    /// decides by. Every install starts in [`serve`](Self::serve), and a deferred probe is
    /// looked at again after every request, so none starts unseen.
    fn tool_install_holds_the_claim(&self) -> bool {
        self.install.as_ref().is_some_and(|live| {
            matches!(live.subject, InstallSubject::Tool(_))
                && matches!(live.phase, LivePhase::Installing)
        })
    }

    /// The production runtime: every transport this build ships, which is whatever
    /// [`DriverFactory::production`] registers — the ACP one and, since milestone 8, the headless
    /// CLI stream. The list lives there and is named nowhere here, so a third transport reaches
    /// the worker without touching this file (`R-AGT-5`).
    ///
    /// It carries an installer, and carrying one costs nothing until the user presses `i`: the
    /// value is where the registry is and where a tree may be written, and the HTTP clients it
    /// implies are built inside the install task (blueprint P-13).
    #[must_use]
    pub fn production() -> Self {
        Self::new(DriverFactory::production()).with_installer(InstallConfig::default())
    }

    /// A runtime that installs from this registry, into this root (MOD-20 D18).
    ///
    /// The injected seam the item is built on: `set_var` is forbidden here, so a test that must
    /// keep off the real registry and the maintainer's real install root says so as data.
    #[must_use]
    pub fn with_installer(mut self, config: InstallConfig) -> Self {
        self.installer = Some(config);
        self
    }

    /// A runtime whose tool installs read this seed rather than the compiled one (MOD-179).
    ///
    /// The seam a test needs to install a made-up tool from a fixture release: the worker never
    /// learns which tools the compiled seed lists (`R-AGT-5`).
    #[must_use]
    pub fn with_tool_seed(mut self, seed: ToolSeed) -> Self {
        self.tool_seed = Some(Arc::new(seed));
        self
    }

    /// Whether an install — a pre-flight or a confirmed one — is running.
    ///
    /// One claim for both, because they are one action and two of them for the same registry id
    /// would race on `.staging/` (blueprint H-10).
    #[must_use]
    pub fn install_running(&self) -> bool {
        self.install
            .as_ref()
            .is_some_and(|live| !live.task.is_finished())
    }

    /// A runtime that opens links with this command (MOD-21 D17, blueprint P-5).
    ///
    /// Production leaves it at [`OpenerCommand::Platform`]. A test injects a script that records
    /// what it was handed, which is the only way `o` is provable without a browser.
    #[must_use]
    pub fn with_opener(mut self, opener: OpenerCommand) -> Self {
        self.opener = opener;
        self
    }

    /// The deadlines a delivered paste runs under (MOD-22 D278).
    ///
    /// Production leaves it at [`DeliverLimits::default`]. The seam a case needs to reach
    /// `DeliverError::Timeout` without waiting fifteen seconds.
    #[must_use]
    pub fn with_deliver_limits(mut self, limits: DeliverLimits) -> Self {
        self.deliver_limits = limits;
        self
    }

    /// Whether a login is running.
    ///
    /// The same shape as [`install_running`](Self::install_running) and for the same reason: a
    /// flow that has answered still occupies the slot until the next [`serve`](Self::serve)
    /// sweeps it (blueprint H-25), and what a case asks about is the *task*.
    #[must_use]
    pub fn auth_running(&self) -> bool {
        self.auth
            .as_ref()
            .is_some_and(|live| !live.task.is_finished())
    }

    /// A runtime whose cancels use this grace window. Tests use zero.
    #[must_use]
    pub fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// MOD-55 review M2: the environment every session this runtime starts is handed, so a test
    /// can put a known value in the scrubber's set. Test-only: until MOD-10's secret provider a
    /// session carries none.
    #[cfg(test)]
    #[must_use]
    fn with_session_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.session_env = env;
        self
    }

    /// Every step this runtime has started, oldest first.
    #[must_use]
    pub fn steps(&self) -> Vec<StepId> {
        self.started.clone()
    }

    /// How many background tasks this runtime still owns.
    ///
    /// The one fact a test needs to prove D52: a refused probe spawned **nothing**, rather than
    /// spawning and then discarding.
    #[must_use]
    pub fn background_len(&self) -> usize {
        self.background.len()
    }

    /// How many of those background tasks write `agent_box` — the set `claim_is_free` consults.
    ///
    /// The narrow half of [`background_len`](Self::background_len), and the one a test that says
    /// "a preview holds no claim" needs: a total cannot say whether the entry inside it is one the
    /// guard would refuse on (MOD-31 D4).
    ///
    /// The predicate is named through a closure rather than as `Background::writes_agent_box`,
    /// because `filter` hands it `&&Background` and a method on `&self` is a `fn(&Background)`:
    /// the same path spelled as a function item is a trait-bound error, not a clippy lint.
    /// `claim_is_free` asks the same question of the same collection and
    /// spells it `any(Background::writes_agent_box)` instead, because `any` hands it
    /// `&Background` and so takes the function item directly — `any` takes `FnMut(Self::Item)`
    /// where `filter` takes `FnMut(&Self::Item)`. Neither spelling is the other's mistake.
    #[must_use]
    pub fn writing_background_len(&self) -> usize {
        self.background
            .iter()
            .filter(|entry| entry.writes_agent_box())
            .count()
    }

    /// Awaits every background task, each under `limit`; one past it is aborted and named.
    ///
    /// The deterministic end the test harness needs: a probe answers through the reply channel
    /// from its own task, so a harness that rendered before this returned would photograph a probe
    /// that had not finished. A live install is one of those tasks and is awaited here too
    /// (blueprint P-2) — it is *not* in `background`, because the runtime has to be able to name
    /// it and cancel it by itself.
    ///
    /// The token is tripped before the abort for the reason
    /// [`shutdown`](Self::shutdown) does it: an abort cannot stop a blocking unpack.
    pub async fn finish_background(&mut self, limit: Duration) {
        // Every preview named here is one of the tasks about to be awaited, so the right to cancel
        // it dies with the handle (review finding M3).
        self.previews.clear();
        for entry in std::mem::take(&mut self.background) {
            let handle = entry.into_task();
            let abort = handle.abort_handle();
            if tokio::time::timeout(limit, handle).await.is_err() {
                abort.abort();
                tracing::warn!(?limit, "a background task did not finish and was aborted");
            }
        }
        // MOD-7 D27: the box probe answers from a task of its own too, and a harness frame taken
        // after this call has its report in it.
        if let Some(task) = self.box_probe.take() {
            let abort = task.abort_handle();
            if tokio::time::timeout(limit, task).await.is_err() {
                abort.abort();
                tracing::warn!(?limit, "a box probe did not finish and was aborted");
            }
        }
        // MOD-44 M3 P39: a target probe answers from its own task as well.
        if let Some(task) = self.target_probe.take() {
            let abort = task.abort_handle();
            if tokio::time::timeout(limit, task).await.is_err() {
                abort.abort();
                tracing::warn!(?limit, "a target probe did not finish and was aborted");
            }
        }
        if let Some(LiveInstall { cancel, task, .. }) = self.install.take() {
            let abort = task.abort_handle();
            if tokio::time::timeout(limit, task).await.is_err() {
                cancel.cancel();
                abort.abort();
                tracing::warn!(?limit, "an install did not finish and was aborted");
            }
        }
        // The identical arm for a login (blueprint P-2): awaited first, cancelled and aborted only
        // when it overruns. A flow parked on a human therefore costs a caller the whole `limit`,
        // which is why a harness case watching a live login drives and sleeps rather than calling
        // this.
        if let Some(LiveAuth { cancel, task, .. }) = self.auth.take() {
            let abort = task.abort_handle();
            if tokio::time::timeout(limit, task).await.is_err() {
                cancel.cancel();
                abort.abort();
                tracing::warn!(?limit, "a login did not finish and was aborted");
            }
        }
        // MOD-179 M1 R1b: every holder is down, so a registration probe deferred by one starts
        // now, through the backend of the swap that asked, and is awaited like any box probe.
        if let Some(DeferredRegistration {
            backend,
            replies,
            decide,
        }) = self.deferred_registration.take()
        {
            self.start_registration(&backend, &replies, decide);
            if let Some(task) = self.box_probe.take() {
                let abort = task.abort_handle();
                if tokio::time::timeout(limit, task).await.is_err() {
                    abort.abort();
                    tracing::warn!(?limit, "a box probe did not finish and was aborted");
                }
            }
        }
    }

    /// Records the task handle of a chat the caller spawned.
    pub fn attach(&mut self, step_id: StepId, task: JoinHandle<()>) {
        if let Some(chat) = self.live.get_mut(&step_id) {
            chat.task = Some(task);
        }
    }

    /// What a tab may ask about a chat that is running.
    #[must_use]
    pub fn caps(&self, step_id: StepId) -> Option<DriverCaps> {
        self.live.get(&step_id).map(|chat| chat.caps)
    }

    /// Blueprint D206: the steps whose chat task is still running — its command channel is open.
    ///
    /// Not [`caps`](Self::caps): an ended chat keeps its entry until the next
    /// [`serve`](Self::serve) sweeps it (F-H), and a promotion or an accept judged against that
    /// entry would be refused over a chat that is already over. The receiver lives in
    /// [`run_chat`], so a closed channel is exactly a session task that has returned.
    #[must_use]
    pub fn live_steps(&self) -> Vec<StepId> {
        let mut steps: Vec<StepId> = self
            .live
            .iter()
            .filter(|(_, chat)| !chat.commands.is_closed())
            .map(|(step, _)| *step)
            .collect();
        steps.sort_unstable();
        steps
    }

    /// MOD-4 plan D165: `RunServed::Attach`'s other half, binding a chat to a promoted graph step.
    ///
    /// `start`'s checks minus the mint, plus the tail: the writer (refused off the
    /// server), the box, the opening agent's row (enabled), `driver_for`, its settings, the
    /// project's caps and the quota latch, then the step's log read **through the writer**
    /// (blueprint H-9), whose absence is "the step's log is not on this box". The spec is the
    /// promoted step's: its id, `cwd` and `extra_dirs` from the opening, and `resume` on
    /// [`OpeningPath::Resume`], whose handoff the session falls back to (MOD-37 M5). No re-probe
    /// rides on it: the walk that ran the step already started this agent here.
    ///
    /// Answers [`Served::Start`], whose session answers `addr` with `ChatAccepted` and every frame
    /// after it, or a `Failed` for `promote_step`. While a chat is live it answers
    /// [`Served::Deferred`], having refused at `addr` itself and moved the live chat's stream there
    /// (blueprint D185).
    pub async fn attach_promoted(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        promoted: crate::run_worker::Promoted,
    ) -> Served {
        match self.bind_promoted(backend, replies, addr, promoted).await {
            Ok(served) => served,
            Err(err) => Served::Reply(failed(PROMOTE_STEP, &err)),
        }
    }

    /// [`attach_promoted`](Self::attach_promoted)'s body, with `?` for the store's refusals.
    async fn bind_promoted(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        promoted: crate::run_worker::Promoted,
    ) -> Result<Served, StoreError> {
        // A follow served ahead of this bind (T7) is this promotion's only if it names its step;
        // taken on every path, so a refusal leaves no stale slot.
        let follow = self
            .pending_follow
            .take()
            .filter(|(step, _)| *step == promoted.step)
            .map(|(_, follow)| follow);
        // A chat that ended on this step before must not make the new one a second entry.
        self.live.retain(|_, chat| !chat.commands.is_closed());
        // Blueprint D185, for the race the run runtime's guard cannot see: two promotions served
        // before either was bound both found no chat live, so both passed `chat_open`. A chat this
        // runtime already holds is the only one — a second session on the same step would be two
        // agents writing one log, and on another step a chat the tab cannot hold — so this one is
        // refused with `ChatLive(None)`'s sentence.
        //
        // The tab reset its view when it read this promotion's `Promoted`, and this address is now
        // the newest `Orch` one from it, which leaves the live chat's own address stale. So the
        // live chat's stream moves here and its acceptance is sent again, after the refusal: the
        // tab is left driving the one session rather than beside a chat it can neither see nor end.
        if let Some(chat) = self.live.values().find(|chat| !chat.commands.is_closed()) {
            chat.stream.hand_over(
                replies,
                addr,
                StoreReply::Failed {
                    request: PROMOTE_STEP,
                    message: htui_orch::EngineError::ChatLive { step: None }.to_string(),
                },
            );
            return Ok(Served::Deferred);
        }
        let crate::run_worker::Promoted {
            run,
            step: step_id,
            project: project_id,
            opening,
        } = promoted;

        let writer = backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(htui_store::DATABASE_UNREACHABLE.to_owned()))?;
        let box_id = registered_box(backend).await?;
        let summary = backend
            .agents()
            .await?
            .into_iter()
            .find(|summary| summary.agent.id == opening.agent_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "agent",
                id: opening.agent_id.to_string(),
            })?;
        if !summary.agent.enabled {
            return Err(StoreError::Constraint(format!(
                "agent `{}` is disabled",
                summary.agent.name
            )));
        }
        // MOD-23 review L-3: a promotion is a chat on this box, so the per-box switch gates it the
        // way it gates `ChatStart`. Offline, `CacheStore::agents` answers `user_off: false`
        // because `agent_box` is not mirrored — but an offline backend has no writer and was
        // refused above.
        refuse_switched_off(&summary)?;
        let driver = self
            .factory
            .driver_for(&summary.agent, summary.on_box.as_ref())
            .map_err(|err| StoreError::Backend(err.to_string()))?;
        let settings: AgentSettings =
            serde_json::from_value(summary.agent.settings.clone()).unwrap_or_default();
        let project_settings = backend.project_settings(project_id).await?;
        let project_caps = project_caps_for(project_id, project_settings.clone())?;
        // MOD-10 D12: a column fault refuses here, before the log is read or a lease opened.
        let secrets = match self.chat_secrets(backend, project_id).await? {
            Ok(secrets) => secrets,
            Err(refusal) => {
                return Ok(Served::Reply(StoreReply::Failed {
                    request: PROMOTE_STEP,
                    message: refusal,
                }));
            }
        };
        let quota_latch = quota_latch_for(&summary.agent, box_id, settings.quota.source);
        let Some(tail) = writer.step_events(step_id).await? else {
            return Ok(Served::Reply(StoreReply::Failed {
                request: PROMOTE_STEP,
                message: "the step's log is not on this box".to_owned(),
            }));
        };

        // MOD-11 D11, OQ-8: the step's own item and the kind its run's snapshot names, unleased
        // (a promoted step's park released the walk's lease).
        let lease = match &self.tools {
            Some(tools) => {
                let (item_id, output_kind) = promoted_output(&writer, run, step_id).await;
                Some(open_chat_lease(
                    tools.as_ref(),
                    ToolScope {
                        run_id: run,
                        step_id,
                        project_id,
                        // MOD-112 M1 D1: chats read every workspace of their project (PRD).
                        workspace_id: None,
                        item_id,
                        box_id,
                        work_box_id: box_id,
                        user: backend.this_user().await?,
                        fence: htui_core::store::StepFence::Unleased,
                        output_kind,
                        hostname: hostname_line(project_settings.as_ref()),
                        command_queue: false,
                        cwd: opening.cwd.clone(),
                        extra_dirs: Vec::new(),
                        transport: summary.agent.transport,
                        toolbox_writes: false,
                    },
                )?)
            }
            None => None,
        };
        let policy = chat_policy(settings.permission, lease.as_ref());
        let (resume, opening_text, fallback) = match opening.path {
            // Review M-1: a resume whose handoff could not be built has no fallback.
            OpeningPath::Resume {
                session_ref,
                text,
                fallback,
            } => (
                Some(session_ref.clone()),
                text,
                fallback.map(|handoff| ResumeFallback {
                    session_ref,
                    handoff: handoff.text,
                }),
            ),
            OpeningPath::Handoff { text, .. } => (None, text, None),
        };
        let spec = SessionSpec {
            agent_id: opening.agent_id,
            step_id,
            cwd: opening.cwd,
            extra_dirs: opening.extra_dirs,
            env: BTreeMap::new(),
            model: opening
                .model
                .or_else(|| summary.agent.default_model.clone()),
            tools: ToolExposure::default(),
            mcp: lease.iter().map(|lease| lease.spec.clone()).collect(),
            permission: policy.clone(),
            retain_raw: std::env::var(KEEP_RAW_ENV).is_ok_and(|value| value == "1"),
            resume,
            budget_micros: project_caps.run_micros,
            prompt: lease.as_ref().and_then(|lease| lease.prompt.clone()),
            place: None,
        };

        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let caps = driver.caps();
        // The stream opens at the follow's address when one arrived first: the promotion's own
        // is an `Orch` one, which any later `Orch` request from the tab supersedes.
        let frames = Frames::new(replies.clone(), follow.unwrap_or(addr));
        self.live.insert(
            step_id,
            LiveChat {
                commands: commands_tx,
                caps,
                task: None,
                stream: frames.stream.clone(),
            },
        );
        self.started.push(step_id);

        let answer = frames.answer(chat_failed);
        let args = ChatArgs {
            driver,
            writer,
            binding: ChatBinding::Promoted {
                step_id,
                tail,
                fallback,
            },
            spec,
            prompt: opening_text,
            policy,
            caps,
            commands: commands_rx,
            frames,
            grace: self.grace,
            reprobe: None,
            project_caps,
            quota_latch,
            lease,
            mode: ChatMode::Conversation,
            secrets,
        };
        Ok(Served::Start {
            step_id,
            task: Box::pin(answering("chat", run_chat(args), Some(answer))),
        })
    }

    /// MOD-10 D12 (blueprint B.10): `project_id`'s secret columns, checked on the serve arm. The
    /// inner `Ok` is `None` for a provider-less project and the chat task's [`ChatSecrets`] for a
    /// provider one; the inner `Err` is a column fault's `secrets_refused: …` sentence. No I/O
    /// beyond the project row: the resolution itself is the chat task's (blueprint A-12, `R-NF-3`).
    async fn chat_secrets(
        &self,
        backend: &Backend,
        project_id: ProjectId,
    ) -> Result<Result<Option<ChatSecrets>, String>, StoreError> {
        let project = backend
            .project(project_id)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "project",
                id: project_id.to_string(),
            })?;
        Ok(match project_scope(&project) {
            Ok(None) => Ok(None),
            Ok(Some(_)) => Ok(Some(ChatSecrets {
                source: self.secrets.clone(),
                project,
            })),
            Err(cause) => Err(cause.refusal()),
        })
    }

    /// Serves one request the agent runtime owns: the four chat variants, `ProbeAgents`, and
    /// MOD-20's three install variants.
    ///
    /// # Panics
    ///
    /// Never: a request this runtime does not own is answered with a `Failed` naming it rather
    /// than by panicking, because the worker's match is the only caller and a widened enum should
    /// not become a crash.
    ///
    /// A registration probe deferred by a held claim starts **after** the request is answered
    /// (MOD-179 M1 R1b), so the request that would have taken the claim — a confirm the user
    /// just pressed `y` for — is not refused by a probe that started a moment earlier.
    pub async fn serve(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        envelope: &RequestEnvelope,
    ) -> Served {
        let served = self.serve_request(backend, replies, envelope).await;
        self.resume_registration(backend, replies);
        served
    }

    /// [`serve`](Self::serve)'s answer, before a deferred registration probe is looked at.
    async fn serve_request(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        envelope: &RequestEnvelope,
    ) -> Served {
        self.sweep_finished();

        let addr = ReplyAddr {
            seq: envelope.seq,
            origin: envelope.origin.clone(),
        };
        match &envelope.request {
            StoreRequest::ChatStart {
                project_id,
                agent_id,
                model,
                prompt,
            } => {
                match self
                    .start(
                        backend,
                        replies,
                        addr,
                        *project_id,
                        *agent_id,
                        model.clone(),
                        Opening::Chat(prompt.clone()),
                    )
                    .await
                {
                    Ok(started) => started,
                    Err(err) => Served::Reply(failed("chat_start", &err)),
                }
            }
            // MOD-55 P1: a help turn is a chat `start` in help mode, with the row's default model
            // (PRD D1). Every refusal a chat has is a help's too, answered under its own name.
            StoreRequest::EditHelp {
                project_id,
                agent_id,
                prompt,
            } => {
                match self
                    .start(
                        backend,
                        replies,
                        addr,
                        *project_id,
                        *agent_id,
                        None,
                        Opening::Help(prompt.clone()),
                    )
                    .await
                {
                    Ok(started) => started,
                    Err(err) => Served::Reply(failed(EDIT_HELP, &err)),
                }
            }
            // MOD-118 M3 D4: a rewrite is a help turn on the light model's agent and model. No
            // light model answers `Failed` with nothing started; every refusal `start` has is the
            // rewrite's too, answered under its own name.
            StoreRequest::RequirementRewrite { project_id, prompt } => {
                let light = match backend.app_settings().await {
                    Ok(app) => resolve_light_model(&app),
                    Err(err) => return Served::Reply(failed(REQUIREMENT_REWRITE, &err)),
                };
                let Some(light) = light else {
                    return Served::Reply(StoreReply::Failed {
                        request: REQUIREMENT_REWRITE,
                        message: NO_LIGHT_MODEL.to_owned(),
                    });
                };
                match self
                    .start(
                        backend,
                        replies,
                        addr,
                        *project_id,
                        light.agent_id,
                        Some(light.model),
                        Opening::Rewrite(prompt.clone()),
                    )
                    .await
                {
                    Ok(started) => started,
                    Err(err) => Served::Reply(failed(REQUIREMENT_REWRITE, &err)),
                }
            }
            StoreRequest::ChatSend { step_id, text } => self.command(
                *step_id,
                "chat_send",
                ChatCommand::Send {
                    text: text.clone(),
                    reply: addr,
                },
            ),
            StoreRequest::ChatAnswer {
                step_id,
                request_id,
                answer,
            } => self.command(
                *step_id,
                "chat_answer",
                ChatCommand::Answer {
                    request_id: request_id.clone(),
                    answer: answer.clone(),
                    reply: addr,
                },
            ),
            StoreRequest::ChatCancel { step_id } => self.command(
                *step_id,
                "chat_cancel",
                ChatCommand::Cancel { reply: Some(addr) },
            ),
            StoreRequest::ChatFollow { step_id } => {
                self.follow(*step_id, addr);
                Served::Deferred
            }
            StoreRequest::ProbeAgents => match self.probe(backend, replies, addr).await {
                Ok(served) => served,
                Err(err) => Served::Reply(failed("probe_agents", &err)),
            },
            StoreRequest::ProbeBox => match self.probe_box(backend, replies, addr).await {
                Ok(served) => served,
                Err(err) => Served::Reply(failed("probe_box", &err)),
            },
            StoreRequest::ProbeTarget(id) => {
                match self.probe_target(backend, replies, addr, *id).await {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(PROBE_TARGET, &err)),
                }
            }
            StoreRequest::SetToolPaths { agent_id, paths } => {
                match self
                    .set_tool_paths(backend, replies, addr, *agent_id, paths)
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(SET_TOOL_PATHS, &err)),
                }
            }
            StoreRequest::PromptPreview {
                item,
                template_name,
                scope,
            } => self.preview(
                backend,
                replies,
                addr,
                *item,
                template_name.clone(),
                scope.clone(),
            ),
            StoreRequest::InstallPlan { agent_id } => {
                match self.install_plan(backend, replies, addr, *agent_id).await {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("install_plan", &err)),
                }
            }
            StoreRequest::InstallConfirm { plan } => {
                match self
                    .install_confirm(backend, replies, addr, plan.clone())
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("install_confirm", &err)),
                }
            }
            StoreRequest::InstallCancel => self.install_cancel(),
            // MOD-131 M4 P58: an install on a target, under the same claim and cancel.
            StoreRequest::TargetInstallPlan { target, agent_id } => {
                match self
                    .target_install_plan(backend, replies, addr, *target, *agent_id)
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("target_install_plan", &err)),
                }
            }
            StoreRequest::TargetInstallConfirm { plan } => {
                match self
                    .target_install_confirm(backend, replies, addr, plan.clone())
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("target_install_confirm", &err)),
                }
            }
            StoreRequest::ToolInstallPlan { key } => {
                match self
                    .tool_install_plan(backend, replies, addr, key.clone())
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("tool_install_plan", &err)),
                }
            }
            StoreRequest::ToolInstallConfirm { plan } => {
                match self
                    .tool_install_confirm(backend, replies, addr, plan.clone())
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("tool_install_confirm", &err)),
                }
            }
            StoreRequest::ToolVersions { refresh } => {
                match self.tool_versions(replies, addr, *refresh) {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(TOOL_VERSIONS, &err)),
                }
            }
            StoreRequest::BundleReadiness { refresh } => {
                match self.bundle_readiness(backend, replies, addr, *refresh) {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(BUNDLE_READINESS, &err)),
                }
            }
            StoreRequest::UpdateComponentCatalogue => {
                match self.catalogue_update(backend, replies, addr) {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(component_kind_settings::UPDATE_NAME, &err)),
                }
            }
            // MOD-117 M3 D10: the component host's five, each in a task of its own.
            StoreRequest::ComponentStatus(workspace) => {
                let workspace = *workspace;
                self.component_task::<0, _>(
                    backend,
                    replies,
                    addr,
                    move |host, writer, this_box| {
                        Box::pin(async move {
                            host.status(&writer, workspace, this_box)
                                .await
                                .map(|read| StoreReply::ComponentStatus(Box::new(read)))
                        })
                    },
                )
                .await
            }
            StoreRequest::StartComponent { component, project } => {
                let (component, project) = (*component, *project);
                self.component_task::<1, _>(
                    backend,
                    replies,
                    addr,
                    move |host, writer, this_box| {
                        Box::pin(async move {
                            host.start(&writer, component, project, this_box)
                                .await
                                .map(|toggled| StoreReply::ComponentToggled(Box::new(toggled)))
                        })
                    },
                )
                .await
            }
            StoreRequest::StopComponent { component, project } => {
                let (component, project) = (*component, *project);
                self.component_task::<2, _>(
                    backend,
                    replies,
                    addr,
                    move |host, writer, this_box| {
                        Box::pin(async move {
                            host.stop(&writer, component, project, this_box)
                                .await
                                .map(|toggled| StoreReply::ComponentToggled(Box::new(toggled)))
                        })
                    },
                )
                .await
            }
            // D12: by label, so no database is needed and it is served offline too.
            StoreRequest::RetireComponents(retire) => {
                let retire = *retire;
                self.offline_component_task::<3, _>(replies, addr, move |host| {
                    Box::pin(async move {
                        Ok(StoreReply::ComponentsRetired(Box::new(
                            host.retire(&retire).await,
                        )))
                    })
                })
            }
            StoreRequest::SyncComponentSecrets(sync) => {
                let sync = *sync;
                self.component_task::<4, _>(backend, replies, addr, move |host, writer, _| {
                    Box::pin(async move {
                        host.sync_secrets(&writer, &sync)
                            .await
                            .map(|report| StoreReply::ComponentSecretsSynced(Box::new(report)))
                    })
                })
                .await
            }
            StoreRequest::AuthStart { agent_id } => {
                match self.auth_start(backend, replies, addr, *agent_id).await {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("auth_start", &err)),
                }
            }
            StoreRequest::AuthChoose { choice } => self.auth_command(
                "auth_choose",
                AuthCommand::Choose {
                    choice: choice.clone(),
                    reply: addr,
                },
            ),
            StoreRequest::AuthOpen { url } => self.auth_command(
                "auth_open",
                AuthCommand::Open {
                    url: url.clone(),
                    reply: addr,
                },
            ),
            // A wiped copy: the envelope's own is wiped when the loop drops the envelope.
            StoreRequest::AuthDeliver { url } => self.auth_command(
                "auth_deliver",
                AuthCommand::Deliver {
                    url: url.clone(),
                    reply: addr,
                },
            ),
            StoreRequest::AuthCancel => self.auth_cancel(),
            StoreRequest::CheckSecretProvider => self.check_provider(replies, addr),
            StoreRequest::CheckSecretScope { project } => {
                match self.check_scope(backend, replies, addr, *project).await {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(CHECK_SECRET_SCOPE, &err)),
                }
            }
            other => Served::Reply(StoreReply::Failed {
                request: other.name(),
                message: "not a chat request".to_owned(),
            }),
        }
    }

    /// Forgets every task that has finished, so a finished one holds no claim (blueprint D27).
    ///
    /// Run before [`serve`](Self::serve) looks anything up and before
    /// [`on_online`](Self::on_online) asks for the claim.
    fn sweep_finished(&mut self) {
        // A finished chat leaves its entry behind; sweep before anything looks one up, so a second
        // chat on a finished step is a start and not a "no live chat".
        self.live.retain(|_, chat| !chat.commands.is_closed());
        // The same sweep for the tasks that answer their own request: a probe that has answered is
        // not a probe still running, and `background_len` is what a test reads.
        self.background.retain(|entry| !entry.task().is_finished());
        // And for the right to cancel a preview, which must not outlive the task it names: an
        // origin whose preview has answered has nothing left to supersede (review finding M3).
        self.previews.retain(|_, preview| !preview.is_finished());
        // And for the install claim, which is one deep: an install that has answered must not go
        // on refusing the next `i` (blueprint H-10).
        self.install.take_if(|live| live.task.is_finished());
        // And for the login claim, which is one deep for the same reason. Dropping the value here
        // is also what releases its `ReprobeClaim`: a finished flow must not go on excluding the
        // chat re-probe of its own row (blueprint H-25).
        self.auth.take_if(|live| live.task.is_finished());
        // And for the box probe, one deep too (MOD-7 D27): a probe that has answered must not go on
        // refusing an install, a login or the next registration probe.
        self.box_probe.take_if(|task| task.is_finished());
        // And for the target probe's slot (MOD-44 M3, P39).
        self.target_probe.take_if(|task| task.is_finished());
    }

    /// The env and hardware a probe resolves through: the injected ones when a test gave them
    /// (blueprint D35), else [`ProbeEnv::host`] over the working directory and
    /// [`SystemHardware::host`].
    fn probe_env(&self) -> Result<(ProbeEnv, Arc<dyn HardwareSource>), StoreError> {
        if let (Some(env), Some(hardware)) = (&self.probe_env, &self.hardware) {
            return Ok((env.clone(), Arc::clone(hardware)));
        }
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;
        Ok((ProbeEnv::host(cwd), Arc::new(SystemHardware::host())))
    }

    /// Cancels every live chat and waits for it, then gives up on stragglers.
    ///
    /// Called when the UI is gone. Without it the runtime drops every session task at its first
    /// await and the agent processes are orphaned (`docs/ANA-4.md` §11 criterion 11).
    ///
    /// Background tasks are aborted rather than awaited, after the chats are down: a probe's child
    /// dies with the guard the handshake holds it in, and reaping it at process exit buys nothing
    /// but a wait on a handshake nobody will read.
    ///
    /// **The install is cancelled before it is aborted**, and it is the one place shutdown does
    /// more than `abort()` (blueprint P-3). `JoinHandle::abort` drops a future at its next await
    /// and does nothing at all to the `spawn_blocking` thread an unpack runs on, so a shutdown
    /// mid-unpack would leave a thread writing into `.staging/` after the runtime is gone. The
    /// token is what that thread checks between entries (hazard H-8); the abort is what stops the
    /// async half from waiting on it.
    pub async fn shutdown(&mut self, grace: Duration) {
        for (step, chat) in self.live.drain() {
            let _ = chat.commands.send(ChatCommand::Cancel { reply: None });
            let Some(task) = chat.task else { continue };
            if tokio::time::timeout(grace * 2, task).await.is_err() {
                tracing::warn!(%step, "a chat did not end within the grace window");
            }
        }
        if let Some(live) = self.install.take() {
            // Cancelled, then given the same bounded window a chat gets, and only then aborted.
            // The task's own cleanup is what removes a partial `.staging/` entry (blueprint H-6),
            // and `abort()` cannot run it — nor can it stop the `spawn_blocking` unpack at all
            // (P-3), so an immediate abort leaves residue for the next install's hourly sweep.
            live.cancel.cancel();
            if tokio::time::timeout(grace * 2, live.task).await.is_err() {
                tracing::warn!(
                    subject = %live.subject,
                    "an install did not end within the grace window; its staging entry waits for the next sweep"
                );
            }
        }
        if let Some(live) = self.auth.take() {
            // The same arm, for the same reason and one more: the flow's child is an adapter with
            // an open loopback listener waiting for an OAuth redirect, and only the task's own
            // exit runs `ChildGuard::kill_and_reap` (MOD-21 D12). The token is what gets it there.
            live.cancel.cancel();
            if tokio::time::timeout(grace * 2, live.task).await.is_err() {
                tracing::warn!(
                    agent = %live.agent_id,
                    "a login did not end within the grace window"
                );
            }
        }
        self.previews.clear();
        for entry in std::mem::take(&mut self.background) {
            entry.into_task().abort();
        }
        // MOD-7 D27: the box probe is aborted like the agent probe; each version child dies with
        // its `ChildGuard`, and a probe cut short recorded nothing, so the next launch retries.
        if let Some(task) = self.box_probe.take() {
            task.abort();
        }
        // MOD-44 M3 P39: an aborted target probe's docker children die with their guards, and its
        // probe container is removed from a task of its own (`probe_target_within` step 8).
        if let Some(task) = self.target_probe.take() {
            task.abort();
        }
    }

    /// The [`StoreRequest::ProbeAgents`] path (MOD-2 D52, D53).
    ///
    /// In this order, and **before anything is spawned**: the writer, because probing costs
    /// process spawns and a probe with nowhere to write its result would pay them to throw the
    /// answer away; then the box, because `agent_box` has no primary key without one; then the
    /// registry and the working directory the probe resolves relative to. Only then does the task
    /// start, and from that point on it answers the request itself.
    async fn probe(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
    ) -> Result<Served, StoreError> {
        // MOD-21 D19, the third holder of one claim: a login ends by re-probing its row, and a
        // probe writes one for every row — including that one. The sentence names the row so the
        // status line says what to wait for.
        if let Some(live) = &self.auth {
            return Err(StoreError::Backend(format!(
                "a login is running for agent {}; probe once it has finished",
                live.agent_id
            )));
        }
        // The other half of `claim_is_free`'s rule: an install's re-probe writes `agent_box` for
        // its row, and a probe writes one for every row. Whichever started first, running them
        // together races on the same row, so each refuses while the other holds the box.
        if let Some(live) = &self.install {
            return Err(StoreError::Backend(format!(
                "an install is running for {}; probe once it has finished",
                live.subject
            )));
        }
        // MOD-66 D8: a tool-paths write is probing and writing one row, and this probe writes
        // every row. It is the one background writer consulted here: `r` beside a chat's
        // staleness re-probe stays allowed, as before.
        if let Some(agent_id) = self.background.iter().find_map(Background::tool_paths) {
            return Err(StoreError::Backend(tool_paths_running(agent_id)));
        }
        // MOD-7 D27: a box probe is already probing every row on this box.
        if self.box_probe_running() {
            return Err(StoreError::Backend(BOX_PROBE_RUNNING.to_owned()));
        }
        // An offline backend hands out no writer (MOD-25), so a probe off the server is refused
        // with plan D52's sentence. It is checked here rather than discovered on the write,
        // because by then the spawns have happened.
        let writer = backend.writer().ok_or_else(|| {
            StoreError::Unreachable(htui_store::REGISTRY_ON_SERVER_ONLY.to_owned())
        })?;
        let box_id = backend
            .box_info()
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: "this box is not registered".to_owned(),
            })?
            .box_id;
        let agents = backend.agents().await?;
        // Blueprint D35: the injected env when a test gave one, else this process's own.
        let (env, _) = self.probe_env()?;

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(probe_agents_failed);
        self.background
            .push(Background::writing(tokio::spawn(answering(
                "agent probe",
                run_probe(ProbeArgs {
                    writer,
                    box_id,
                    agents,
                    env,
                    frames,
                }),
                Some(answer),
            ))));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::SetToolPaths`] path (MOD-66 D7–D9). Every refusal but one comes
    /// **before anything is spawned**, in `auth_start`'s order (B6): writer (offline:
    /// `REGISTRY_ON_SERVER_ONLY`), registered box, the box claim, this row's re-probe claim, the
    /// row exists, it is `enabled`, its `launch` parses and declares a tool ([`LITERAL_LAUNCH`],
    /// the form's sentence), every key is a tool its `discovery.tools` declares, and every value
    /// passes [`parse_tool_path`]. A store refusal is
    /// an `Err`. A refused field is `Ok(Served::Reply(Failed))` carrying its own sentence, never
    /// behind a `StoreError` prefix (MOD-23 D250's precedent).
    ///
    /// Awaited on the loop's arm: `box_info()` and `agents()`, the same class of cost the probe's
    /// and the login's arms already pay (`R-NF-3`). The one refusal that is not here is `is_file`:
    /// it is filesystem I/O that a hung mount can stall, so [`run_tool_paths`] makes it, with the
    /// claims already held, and answers the same `Failed` (review L1). The probe runs in that
    /// task too, which holds the row's re-probe claim to its end (D8, H-10).
    async fn set_tool_paths(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        agent_id: AgentId,
        paths: &BTreeMap<String, String>,
    ) -> Result<Served, StoreError> {
        let writer = recording_writer(backend)?;
        let box_id = registered_box(backend).await?;
        self.claim_is_free()?;
        // D8: `claim_is_free` cannot see a chat's D60 re-probe, which runs inside the chat task.
        // The row's claim can, and it is moved into the task so it is held until the write lands.
        let claim = self
            .reprobe_claims
            .claim((agent_id, box_id))
            .ok_or_else(|| {
                StoreError::Backend(format!(
                    "a re-probe is running for agent {agent_id}; try again in a moment"
                ))
            })?;
        let agent = row_for(backend, agent_id).await?.agent;
        if !agent.enabled {
            return refuse_tool_paths(format!(
                "`{}` is disabled in the registry; nothing to set a path for",
                agent.name
            ));
        }
        // No serde text: it can quote an `env` value (`R-SEC-2`, the `checked_launch` rule).
        let Ok(launch) = AgentLaunch::deserialize(&agent.launch) else {
            return refuse_tool_paths(format!(
                "`{}`'s launch does not parse; nothing declares a tool",
                agent.name
            ));
        };
        let declared = launch
            .discovery
            .map(|discovery| discovery.tools)
            .unwrap_or_default();
        // D10: no `${tool}` to give a path, so not even an empty map is written (review N4).
        if declared.is_empty() {
            return refuse_tool_paths(LITERAL_LAUNCH.to_owned());
        }
        // `BTreeMap` order, so the first refusal is the same one every time.
        let mut checked = BTreeMap::new();
        for (tool, text) in paths {
            if !declared.contains_key(tool) {
                return refuse_tool_paths(format!(
                    "`{tool}` is not a tool `{}` declares",
                    agent.name
                ));
            }
            let path = match parse_tool_path(tool, text) {
                Ok(path) => path,
                Err(sentence) => return refuse_tool_paths(sentence),
            };
            checked.insert(tool.clone(), path);
        }
        // Blueprint D35: the injected env when a test gave one, else this process's own.
        let (env, _) = self.probe_env()?;

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(tool_paths_failed);
        self.background.push(Background::writing_tool_paths(
            tokio::spawn(answering(
                "tool paths",
                run_tool_paths(ToolPathsArgs {
                    backend: backend.clone(),
                    writer,
                    box_id,
                    agent,
                    paths: checked,
                    env,
                    frames,
                    claim,
                }),
                Some(answer),
            )),
            agent_id,
        ));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::ProbeBox`] path (MOD-7 D11): the registration probe without the
    /// "needs a probe" decision.
    ///
    /// Every refusal is here, **before anything is spawned**, and answered as a `Failed` at the
    /// requester's own address (blueprint D25): no writer (offline), no box row, a claim held, no
    /// env. From the spawn on, the task answers once with [`StoreReply::BoxProbed`].
    async fn probe_box(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
    ) -> Result<Served, StoreError> {
        // Since MOD-25 an offline backend answers `None` here: the registry is on the server.
        let writer = backend.writer().ok_or_else(|| {
            StoreError::Unreachable(htui_store::REGISTRY_ON_SERVER_ONLY.to_owned())
        })?;
        registered_box(backend).await?;
        self.claim_is_free()?;
        let (env, hardware) = self.probe_env()?;

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(box_probe_failed);
        self.box_probe = Some(tokio::spawn(answering(
            "box probe",
            run_box_probe(BoxProbeArgs {
                backend: backend.clone(),
                writer,
                env,
                hardware,
                decide: false,
                frames,
            }),
            Some(answer),
        )));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::ProbeTarget`] path (MOD-44 M3, P39).
    ///
    /// Every refusal is here, **before anything is spawned**, in this order: no writer (offline,
    /// `REGISTRY_ON_SERVER_ONLY`), an unregistered box, another target probe running
    /// ([`TARGET_PROBE_RUNNING`]), an unknown or retired target (the store's sentence), a kind
    /// other than docker, ssh or ssh_docker ([`probe_kind_refused`]), a docker target whose
    /// machine is another box ([`target_elsewhere`](crate::target_settings::target_elsewhere)).
    /// An ssh or ssh_docker target is probed from any box (MOD-131 D1). From the spawn on, the
    /// task answers once with [`StoreReply::TargetProbed`].
    async fn probe_target(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        id: htui_core::model::TargetId,
    ) -> Result<Served, StoreError> {
        use htui_agent::docker::container::DockerProgram;
        use htui_core::model::TargetKind;

        let writer = backend.writer().ok_or_else(|| {
            StoreError::Unreachable(htui_store::REGISTRY_ON_SERVER_ONLY.to_owned())
        })?;
        let here = registered_box(backend).await?;
        if self.target_probe_running() {
            return Err(StoreError::Backend(TARGET_PROBE_RUNNING.to_owned()));
        }
        // MOD-131 M4 P58: a target install ends with this very probe of its target.
        if self.target_install_running() {
            return Err(StoreError::Backend(TARGET_INSTALL_RUNNING.to_owned()));
        }
        let target = writer.target(id).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(
                htui_core::store::traits::target_retired(&target.name),
            ));
        }
        let program = match target.kind {
            TargetKind::Docker => {
                let boxes = box_rows(&writer).await?;
                if let Some(host) = target_place(&target, &boxes)
                    .1
                    .filter(|host| host.id != here)
                {
                    return Err(StoreError::Constraint(
                        crate::target_settings::target_elsewhere(&target.name, &host.hostname),
                    ));
                }
                TargetProgram::Docker(match &self.docker_cli {
                    Some(cli) => DockerProgram::At(cli.clone()),
                    None => DockerProgram::OnPath(self.probe_env()?.0),
                })
            }
            // MOD-131 D1: any box drives an ssh or ssh_docker target, so its binding is not
            // asked.
            TargetKind::Ssh | TargetKind::SshDocker => self.ssh_target_program(target.kind)?,
            TargetKind::Local | TargetKind::Enrolled => {
                return Err(StoreError::Constraint(probe_kind_refused(&target.name)));
            }
        };

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(target_probe_failed);
        self.target_probe = Some(tokio::spawn(answering(
            "target probe",
            run_target_probe(TargetProbeArgs {
                backend: backend.clone(),
                writer,
                here,
                target: id,
                program,
                frames,
            }),
            Some(answer),
        )));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::PromptPreview`] path (MOD-2 D102, D103, D109).
    ///
    /// The probe's shape with one refusal instead of four, and **before anything is spawned**: an
    /// offline backend has no `prompt_template` row to render — `prompt_template`, `skill*` and
    /// `box_tool` are all outside the mirror — so the task could only fail on its first read
    /// (blueprint H-16). Plan D109 makes that the product's direction rather than a milestone
    /// expedient: `htui` is an online-only program, and the sentence names the real reason.
    ///
    /// **One preview per origin runs at a time** (review finding M3). A selection change issues six
    /// reads and this is the expensive one, so holding `j` used to leave a task per row alive to the
    /// end — eight store reads and an assembly each, against an eight-connection pool — for replies
    /// the shell's staleness index had already decided to drop. The newest request from an origin
    /// aborts that origin's previous one instead. Keyed per origin because two origins can each be
    /// waiting on a preview and neither supersedes the other.
    ///
    /// Not `async` and not fallible: the two things it does are a `match` and a `tokio::spawn`, so
    /// the worker's `select!` arm returns having awaited nothing at all (`R-NF-3`). The clone is a
    /// snapshot of the backend, not the backend: it cannot perform the swap the worker owns
    /// (blueprint E-10), and one that outlives a swap fails on its own arm and exits (H-17).
    fn preview(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        item: ItemId,
        template_name: Option<String>,
        scope: Scope,
    ) -> Served {
        if matches!(backend, Backend::Offline { .. }) {
            return Served::Reply(failed(
                crate::store_worker::PROMPT_PREVIEW,
                &StoreError::Unreachable(crate::preview::offline_refusal().to_owned()),
            ));
        }
        let origin = addr.origin.clone();
        let answer = Answer::at(replies.clone(), addr.clone(), preview_failed);
        let task = tokio::spawn(answering(
            "prompt preview",
            crate::preview::run_preview(
                backend.clone(),
                item,
                template_name,
                scope,
                replies.clone(),
                addr,
            ),
            Some(answer),
        ));
        // The previous preview for this origin, if it is still running, is work whose answer the
        // staleness index is already committed to dropping (review finding M3). Aborting is safe at
        // any await point the task is parked on: `run_preview` only reads — plan D102's "the preview
        // writes nothing" — so there is no half-finished row to leave behind, and the reply it would
        // have sent is one nobody would have rendered.
        if let Some(superseded) = self.previews.insert(origin, task.abort_handle()) {
            superseded.abort();
        }
        self.background.push(Background::reading(task));
        Served::Deferred
    }

    /// The [`StoreRequest::CheckSecretProvider`] path (MOD-10 M4 D5): the preview's shape.
    ///
    /// With no source (`--demo`, blueprint A-5; a runtime never given one) it answers `Failed`
    /// with [`NO_SOURCE_TO_CHECK`] at once. Otherwise a spawned task asks the shared source for its
    /// provider and the provider for its health — a status GET and a **fresh login**, which can
    /// latch the shared provider exactly as a refused walk does (M2 D5) — and answers once with
    /// [`SecretCheck::Provider`], carrying the keyring-write generation that provider was built at
    /// (R1 L-1). The task writes no `agent_box` row, so it is a
    /// [`Background::reading`]: swept, awaited by `finish_background`, aborted by `shutdown`.
    fn check_provider(
        &mut self,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
    ) -> Served {
        let Some(source) = self.secrets.clone() else {
            return Served::Reply(StoreReply::Failed {
                request: CHECK_SECRET_PROVIDER,
                message: NO_SOURCE_TO_CHECK.to_owned(),
            });
        };
        let answer = Answer::at(replies.clone(), addr.clone(), provider_check_failed);
        let tx = replies.clone();
        let task = tokio::spawn(answering(
            "secret provider check",
            async move {
                let (generation, provider) =
                    crate::secrets::provider_with_generation(source.as_ref()).await;
                let outcome = match provider {
                    Ok(provider) => provider.health().await,
                    Err(err) => Err(err),
                };
                // A UI that has gone away is not an error, as in `Frames::send`.
                let _ = tx.send(ReplyEnvelope {
                    seq: addr.seq,
                    origin: addr.origin,
                    reply: StoreReply::SecretCheck(SecretCheck::Provider {
                        at: Utc::now(),
                        generation,
                        outcome,
                    }),
                });
            },
            Some(answer),
        ));
        self.background.push(Background::reading(task));
        Served::Deferred
    }

    /// The [`StoreRequest::CheckSecretScope`] path (MOD-10 M4 D8): [`Self::check_provider`]'s
    /// shape, answering a **count** of the keys `project`'s scope shows and never a name.
    ///
    /// In this order: no source answers `Failed` with [`NO_SOURCE_TO_CHECK`]; the project row is
    /// read (`chat_secrets`'s read); a project with no provider, or with a column
    /// [`project_scope`] refuses, is answered at once with [`SecretCheck::Scope`] carrying
    /// [`NO_PROVIDER_TO_CHECK`] or the column's refusal, **without asking the source**. Otherwise
    /// a spawned task asks the source for its provider and the provider for the scope's key list,
    /// and answers with its length; the list is dropped inside the task. A [`Background::reading`]
    /// like the provider check.
    ///
    /// # Errors
    ///
    /// The project read's [`StoreError`], or [`StoreError::NotFound`] when there is no such
    /// project; the caller answers either as `check_secret_scope`'s `Failed`.
    async fn check_scope(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        project: ProjectId,
    ) -> Result<Served, StoreError> {
        let Some(source) = self.secrets.clone() else {
            return Ok(Served::Reply(StoreReply::Failed {
                request: CHECK_SECRET_SCOPE,
                message: NO_SOURCE_TO_CHECK.to_owned(),
            }));
        };
        let row = backend
            .project(project)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            })?;
        let refused = |outcome: SecretError| {
            Served::Reply(StoreReply::SecretCheck(SecretCheck::Scope {
                project,
                at: Utc::now(),
                outcome: Err(outcome),
            }))
        };
        let scope = match project_scope(&row) {
            Ok(Some(scope)) => scope,
            Ok(None) => {
                return Ok(refused(SecretError::Config(
                    NO_PROVIDER_TO_CHECK.to_owned(),
                )));
            }
            Err(err) => return Ok(refused(err)),
        };
        let answer = Answer::at(replies.clone(), addr.clone(), scope_check_failed);
        let tx = replies.clone();
        let task = tokio::spawn(answering(
            "secret scope check",
            async move {
                let outcome = match source.provider().await {
                    // Only the length leaves this block: the names are dropped here.
                    Ok(provider) => provider.list_keys(&scope).await.map(|keys| keys.len()),
                    Err(err) => Err(err),
                };
                // A UI that has gone away is not an error, as in `Frames::send`.
                let _ = tx.send(ReplyEnvelope {
                    seq: addr.seq,
                    origin: addr.origin,
                    reply: StoreReply::SecretCheck(SecretCheck::Scope {
                        project,
                        at: Utc::now(),
                        outcome,
                    }),
                });
            },
            Some(answer),
        ));
        self.background.push(Background::reading(task));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::InstallPlan`] path (MOD-20 D13, D18).
    ///
    /// Every refusal is here, **before anything is spawned**, in the probe's own order and for the
    /// probe's own reasons: no installer, because a runtime that was never given one must not
    /// reach the network by accident; no writer, or one that refuses `agent_box`, because a plan
    /// is the last free moment to notice that the install it leads to could never be recorded — a
    /// registry read spent on it would be spent for nothing; no box row, because `agent_box` has
    /// no primary key without one; an install already running, because two of them for one id
    /// race on `.staging/` (hazard H-10); no such row; and a row that declares no source, which is
    /// a fact about a document the loop is already holding.
    ///
    /// What is **awaited** here is the whole of `R-NF-3` for this request: `box_info()` and
    /// `agents()`, the same two the probe awaits on this arm. The registry read, the `HEAD` and
    /// even the construction of the HTTP client happen in the task (blueprint P-13, hazard H-9).
    async fn install_plan(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        agent_id: AgentId,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        // Taken and dropped: planning writes nothing, but the install it exists to authorise
        // does, and refusing costs nothing only while nothing has been fetched.
        drop(recording_writer(backend)?);
        registered_box(backend).await?;
        self.claim_is_free()?;
        let agent = row_for(backend, agent_id).await?.agent;
        declares_a_source(&agent)?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "install plan",
            run_plan(
                PlanArgs {
                    config,
                    agent,
                    cwd,
                    frames,
                },
                cancel.clone(),
            ),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Agent(agent_id),
            phase: LivePhase::Planning,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::InstallConfirm`] path (MOD-20 D12, D18).
    ///
    /// [`install_plan`](Self::install_plan)'s refusals minus the last: the plan in hand is the
    /// evidence that a source was declared, and the pipeline re-checks every path in it at run
    /// time anyway (hazard H-16). The [`Writer`] is **taken** here rather than checked, because
    /// the task is what writes the row the probe produces and the loop replaces its own `Backend`
    /// wholesale whenever the server comes or goes.
    async fn install_confirm(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        plan: Box<InstallPlan>,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        let writer = recording_writer(backend)?;
        let box_id = registered_box(backend).await?;
        self.claim_is_free()?;
        let summary = row_for(backend, plan.agent_id).await?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let agent_id = summary.agent.id;
        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "install",
            run_install(InstallArgs {
                config,
                plan,
                writer,
                box_id,
                agent: summary.agent,
                existing: summary.on_box,
                cwd,
                cancel: cancel.clone(),
                frames,
            }),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Agent(agent_id),
            phase: LivePhase::Installing,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::InstallCancel`] path (MOD-20 D18).
    ///
    /// Answered at once, and the claim is **not** released here: the task is still running, still
    /// owns the staging entry it has to sweep, and still owes its stream a last frame. It ends
    /// itself, and the sweep at the top of [`serve`](Self::serve) is what forgets it.
    fn install_cancel(&mut self) -> Served {
        let Some(live) = self.install.as_ref() else {
            return Served::Reply(StoreReply::Failed {
                request: "install_cancel",
                message: "no install is running".to_owned(),
            });
        };
        live.cancel.cancel();
        Served::Reply(StoreReply::Install(InstallFrame::Cancelling))
    }

    /// The [`StoreRequest::ToolInstallPlan`] path (MOD-179 D7–D9, D11).
    ///
    /// [`install_plan`](Self::install_plan)'s refusals in its order, for its reasons: no
    /// installer; no writer that could record the re-probe the install ends with; no box row; the
    /// claim held (a tool install writes `box_tool`, so it excludes the box probe exactly as an
    /// agent install does); then the key, read off the seed this runtime holds. Nothing is
    /// spawned before the last of them.
    ///
    /// The effective probe spec is read **in the task**, as the box probe reads it: the arm awaits
    /// only `box_info()` (`R-NF-3`).
    async fn tool_install_plan(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        key: String,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        // Taken and dropped, for `install_plan`'s reason: planning writes nothing, the install
        // it authorises does.
        drop(recording_writer(backend)?);
        registered_box(backend).await?;
        self.claim_is_free()?;
        let entry = self.tool_entry(&key)?;
        let (env, _hardware) = self.probe_env()?;

        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "tool install plan",
            run_tool_plan(
                ToolPlanArgs {
                    config,
                    backend: backend.clone(),
                    key: key.clone(),
                    entry,
                    env,
                    cache: Arc::clone(&self.tool_latest),
                    frames,
                },
                cancel.clone(),
            ),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Tool(key),
            phase: LivePhase::Planning,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::ToolInstallConfirm`] path (MOD-179 D10, D11).
    ///
    /// [`tool_install_plan`](Self::tool_install_plan)'s refusals, the [`Writer`] **taken** as
    /// [`install_confirm`](Self::install_confirm) takes it: the task records the box probe the
    /// install ends with. The seed entry is the one this runtime reads now, not the one the plan
    /// was built from; the run re-checks the plan against it (hazard H-16).
    async fn tool_install_confirm(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        plan: Box<ToolPlan>,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        let writer = recording_writer(backend)?;
        let box_id = registered_box(backend).await?;
        self.claim_is_free()?;
        let entry = self.tool_entry(&plan.key)?;
        let (env, hardware) = self.probe_env()?;

        let key = plan.key.clone();
        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "tool install",
            run_tool_install(ToolInstallArgs {
                config,
                backend: backend.clone(),
                plan,
                entry,
                writer,
                box_id,
                env,
                hardware,
                cancel: cancel.clone(),
                frames,
            }),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Tool(key),
            phase: LivePhase::Installing,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// How this runtime reaches an ssh or ssh_docker target (MOD-131 P12, M3 P43): its ssh
    /// client (the injected one, else `ssh` on the probe env's `PATH`) and the helper to upload.
    /// A target probe and a target install build it alike (M4 A9).
    fn ssh_target_program(
        &self,
        kind: htui_core::model::TargetKind,
    ) -> Result<TargetProgram, StoreError> {
        use htui_agent::ssh::host::SshProgram;

        let program = match &self.ssh_cli {
            Some(cli) => SshProgram::At(cli.clone()),
            None => SshProgram::OnPath(self.probe_env()?.0),
        };
        let helper = self.ssh_helper.clone();
        Ok(if kind == htui_core::model::TargetKind::SshDocker {
            TargetProgram::SshDocker { program, helper }
        } else {
            TargetProgram::Ssh { program, helper }
        })
    }

    /// The refusals a target install's two requests share (MOD-131 M4 P58, P52), in this order
    /// and **before anything is spawned**: no installer; no writer, or one that refuses
    /// `agent_box` (`recording_writer`: the install ends by recording the re-probe); an
    /// unregistered box; the install claim held ([`claim_is_free`](Self::claim_is_free)); a
    /// target probe running ([`TARGET_PROBE_RUNNING`]); then the target as stored: retired
    /// ([`target_retired`](htui_core::store::traits::target_retired)), of a kind other than ssh
    /// and ssh_docker
    /// ([`target_install_kind_refused`](htui_agent::install::target::target_install_kind_refused)),
    /// unbound ([`target_not_bound`](htui_core::model::target_not_bound): probe it first). Any
    /// box installs on an ssh or ssh_docker target (D1): its binding's box is not asked.
    async fn target_install_start(
        &self,
        backend: &Backend,
        id: htui_core::model::TargetId,
    ) -> Result<TargetInstallStart, StoreError> {
        use htui_core::model::TargetKind;

        let config = self.install_config()?;
        let writer = recording_writer(backend)?;
        let here = registered_box(backend).await?;
        self.claim_is_free()?;
        if self.target_probe_running() {
            return Err(StoreError::Backend(TARGET_PROBE_RUNNING.to_owned()));
        }
        let target = writer.target(id).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(
                htui_core::store::traits::target_retired(&target.name),
            ));
        }
        if !matches!(target.kind, TargetKind::Ssh | TargetKind::SshDocker) {
            return Err(StoreError::Constraint(
                htui_agent::install::target::target_install_kind_refused(&target.name, target.kind),
            ));
        }
        if target.box_id.is_none() {
            return Err(StoreError::Constraint(htui_core::model::target_not_bound(
                &target.name,
            )));
        }
        Ok(TargetInstallStart {
            config,
            writer,
            here,
            target,
        })
    }

    /// The [`StoreRequest::TargetInstallPlan`] path (MOD-131 M4 P58).
    ///
    /// [`target_install_start`](Self::target_install_start)'s refusals, then the row: no such
    /// row, or one that declares no source. Nothing is spawned before the last of them; the
    /// host, the install site, the facts and the registry are the task's
    /// ([`run_target_install_plan`]).
    async fn target_install_plan(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        target: htui_core::model::TargetId,
        agent_id: AgentId,
    ) -> Result<Served, StoreError> {
        let start = self.target_install_start(backend, target).await?;
        let agent = row_for(backend, agent_id).await?.agent;
        declares_a_source(&agent)?;
        let program = self.ssh_target_program(start.target.kind)?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "target install plan",
            run_target_install_plan(
                TargetPlanArgs {
                    start,
                    agent,
                    program,
                    cwd,
                    frames,
                },
                cancel.clone(),
            ),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Target {
                target,
                agent: agent_id,
            },
            phase: LivePhase::Planning,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::TargetInstallConfirm`] path (MOD-131 M4 P58).
    ///
    /// [`target_install_start`](Self::target_install_start)'s refusals for the plan's target, then
    /// the plan's row; as [`install_confirm`](Self::install_confirm), the plan in hand is the
    /// evidence of a source, and the verb re-checks its paths (MOD-20 H-16). The [`Writer`] is
    /// **taken**: the task records the target's re-probe (P59).
    async fn target_install_confirm(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        plan: Box<htui_agent::install::target::TargetInstallPlan>,
    ) -> Result<Served, StoreError> {
        let target = plan.target;
        let start = self.target_install_start(backend, target).await?;
        let summary = row_for(backend, plan.plan.agent_id).await?;
        let program = self.ssh_target_program(start.target.kind)?;

        let agent_id = summary.agent.id;
        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "target install",
            run_target_install(TargetInstallArgs {
                backend: backend.clone(),
                start,
                plan,
                agent: summary.agent,
                program,
                cancel: cancel.clone(),
                frames,
            }),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Target {
                target,
                agent: agent_id,
            },
            phase: LivePhase::Installing,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::AuthStart`] path (MOD-21 D18, D19).
    ///
    /// Every refusal is here, **before anything is spawned**, in the probe's and the install's own
    /// order and for their own reasons. No writer, or one that refuses `agent_box`: the flow ends
    /// by re-probing the row, and a login whose verdict could never be recorded would cost a
    /// process spawn and a human's minutes to throw the answer away. No box row: `agent_box` has
    /// no primary key without one. The claim held: a login, an install and a probe all write that
    /// row (D19). The row's own re-probe claim held: a chat's staleness probe is already asking
    /// the same question of the same box. No such row. Then two facts read off documents the loop
    /// is already holding — the transport has no `authenticate` call at all (D10), or the stored
    /// snapshot says the agent advertises no method to choose from.
    ///
    /// The [`Writer`] is **taken** rather than checked, as [`install_confirm`](Self::install_confirm)
    /// takes it: the task is what writes the row the re-probe produces, and the loop replaces its
    /// own `Backend` wholesale whenever the server comes or goes.
    ///
    /// What is **awaited** here is the whole of `R-NF-3` for this request: `box_info()` and
    /// `agents()`, the same two the probe and the pre-flight await on their arms. The spawn, the
    /// handshake, the human and the re-probe all happen in the task.
    async fn auth_start(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        agent_id: AgentId,
    ) -> Result<Served, StoreError> {
        let writer = recording_writer(backend)?;
        let box_id = registered_box(backend).await?;
        self.claim_is_free()?;
        let claim = self
            .reprobe_claims
            .claim((agent_id, box_id))
            .ok_or_else(|| {
                StoreError::Backend(format!(
                    "a re-probe is running for agent {agent_id}; try again in a moment"
                ))
            })?;
        let summary = row_for(backend, agent_id).await?;
        if !caps_for(&summary.agent).authenticate {
            return Err(StoreError::Backend(
                DriverError::Unsupported("authenticate").to_string(),
            ));
        }
        // The snapshot decides whether a login is *offered*; the chooser is fed by the live
        // `initialize` answer the flow itself gets (MOD-21 D7). A row nobody has probed and a row
        // whose agent demands nothing are the same refusal: there is no method to choose.
        let advertises = summary
            .on_box
            .as_ref()
            .and_then(ProbeSnapshot::from_row)
            .and_then(|snapshot| snapshot.handshake)
            .is_some_and(|handshake| !handshake.auth_methods.is_empty());
        if !advertises {
            return Err(StoreError::Backend(format!(
                "`{}` advertises no authentication methods",
                summary.agent.name
            )));
        }
        let driver = self
            .factory
            .driver_for(&summary.agent, summary.on_box.as_ref())
            .map_err(|err| StoreError::Backend(err.to_string()))?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let cancel = CancellationToken::new();
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(auth_failed);
        let task = tokio::spawn(answering(
            "login",
            run_auth(AuthArgs {
                driver,
                agent: summary.agent,
                existing: summary.on_box,
                box_id,
                writer,
                cwd,
                cancel: cancel.clone(),
                commands: commands_rx,
                opener: self.opener.clone(),
                deliver_limits: self.deliver_limits,
                frames,
            }),
            Some(answer),
        ));
        self.auth = Some(LiveAuth {
            agent_id,
            cancel,
            commands: commands_tx,
            task,
            _claim: claim,
        });
        Ok(Served::Deferred)
    }

    /// Forwards a command to the live login (MOD-21 D18).
    ///
    /// [`command`](Self::command)'s shape, and its two refusals: nothing running, and a channel
    /// the task has closed on its way out or already dropped. Both are refusals *of the request*
    /// ([`StoreReply::Failed`]), never frames of a stream that has ended — the section keeps its
    /// pane on the second one for `auth_open` and clears it on the flow's own terminal frame
    /// (blueprint H-22).
    ///
    /// A closed channel is **not** on its own a finished task (review L-1: [`run_auth`] closes it
    /// before its re-probe), so the value is let go of only once the task is, exactly as the sweep
    /// at the top of [`serve`](Self::serve) does it. Dropping it any earlier would release the
    /// re-probe claim while the flow's own probe is still writing the row (blueprint H-16).
    fn auth_command(&mut self, request: &'static str, command: AuthCommand) -> Served {
        let Some(live) = self.auth.as_ref() else {
            return Served::Reply(StoreReply::Failed {
                request,
                message: NO_LOGIN_RUNNING.to_owned(),
            });
        };
        if live.commands.send(command).is_err() {
            self.auth.take_if(|live| live.task.is_finished());
            return Served::Reply(StoreReply::Failed {
                request,
                message: LOGIN_ENDED.to_owned(),
            });
        }
        Served::Deferred
    }

    /// The [`StoreRequest::AuthCancel`] path (MOD-21 D3, D18).
    ///
    /// [`install_cancel`](Self::install_cancel)'s shape: answered at once, and the claim is **not**
    /// released here. The task still owns a child with an open loopback listener that it has to
    /// kill and reap, and still owes its stream a last frame; it ends itself, and the sweep at the
    /// top of [`serve`](Self::serve) is what forgets it.
    fn auth_cancel(&mut self) -> Served {
        let Some(live) = self.auth.as_ref() else {
            return Served::Reply(StoreReply::Failed {
                request: "auth_cancel",
                message: NO_LOGIN_RUNNING.to_owned(),
            });
        };
        live.cancel.cancel();
        Served::Reply(StoreReply::Auth(AuthFrame::Cancelling))
    }

    /// The [`StoreRequest::ToolVersions`] path (MOD-179 M2-D2): every seed key's latest version.
    ///
    /// Refused only when the runtime has no installer (the bases the read goes to). When
    /// `refresh` is false and every key has a [`fresh`] cache entry, the rows are answered at once.
    /// Otherwise the request waits on a read of every stale key: one already in flight is joined
    /// (review L1, `refresh` too), and the rest are read by a task of its own, concurrently. Each
    /// waiting request is answered once, from the cache, when the last read it waits on lands.
    ///
    /// No claim is taken and none is consulted: the task writes nothing but this runtime's cache,
    /// so it is a [`Background::reading`] beside an install, a probe or a login. Its panic last
    /// word is [`tool_versions_failed`] at every request joined to it (see [`ToolRead`]), so a view
    /// waiting on it is never left reading for ever.
    fn tool_versions(
        &mut self,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        refresh: bool,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        let entries: Vec<(String, ToolEntry)> = self
            .tool_seed()
            .tools
            .iter()
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect();
        let read = match ask_tool_versions(
            &self.tool_reads,
            &self.tool_latest,
            replies,
            addr,
            &entries,
            refresh,
            Utc::now(),
        ) {
            ToolAsk::Cached(rows) => return Ok(Served::Reply(StoreReply::ToolVersions(rows))),
            ToolAsk::Joined => return Ok(Served::Deferred),
            ToolAsk::Read(read) => read,
        };

        // The last word goes out through `read`, which knows every joined address.
        let task = tokio::spawn(answering(
            "tool versions",
            run_tool_versions(ToolVersionsArgs {
                config,
                entries,
                read,
            }),
            None,
        ));
        self.background.push(Background::reading(task));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::BundleReadiness`] path (MOD-128 M2 D5): whether each tools-catalogue
    /// entry works on this box.
    ///
    /// Needs no installer and no backend table: the read runs [`probe_entries`] over the bundled
    /// catalogue and the box's effective probe spec, locally, on demand. When `refresh` is false
    /// and the last read is younger than [`READY_TTL`], the rows are answered at once. Otherwise
    /// the request waits on a read: one already in flight is joined, else a task of its own makes
    /// it. A `refresh` that finds one in flight is not answered by it, for it may predate what
    /// the refresh follows: the same task reads again when the first lands, and every refresh
    /// that asked meanwhile is answered from that second read. Each waiting request is answered
    /// once, when its read lands.
    ///
    /// No claim is taken and none is consulted: the task runs one read-only command per entry and
    /// writes nothing but this runtime's cache, so it is a [`Background::reading`] beside an
    /// install, a probe or a login. Its panic last word is [`bundle_readiness_failed`] at every
    /// request joined to it (see [`ReadyRead`]), so a view waiting on it is never left reading
    /// for ever.
    ///
    /// [`probe_entries`]: htui_agent::bundle_ready::probe_entries
    fn bundle_readiness(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        refresh: bool,
    ) -> Result<Served, StoreError> {
        let (env, _) = self.probe_env()?;
        let read =
            match ask_bundle_readiness(&self.bundle_ready, replies, addr, refresh, Utc::now()) {
                ReadyAsk::Cached(rows) => {
                    return Ok(Served::Reply(StoreReply::BundleReadiness(rows)));
                }
                ReadyAsk::Joined => return Ok(Served::Deferred),
                ReadyAsk::Read(read) => read,
            };

        // The last word goes out through `read`, which knows every joined address.
        let task = tokio::spawn(answering(
            "bundle readiness",
            run_bundle_readiness(BundleReadinessArgs {
                backend: backend.clone(),
                env,
                read,
            }),
            None,
        ));
        self.background.push(Background::reading(task));
        Ok(Served::Deferred)
    }

    /// Moves the cached readiness read `by` into the past, so a case can cross [`READY_TTL`]
    /// without waiting for it.
    #[cfg(test)]
    fn backdate_bundle_ready(&self, by: chrono::Duration) {
        if let Some(cached) = lock_ready(&self.bundle_ready).cached.as_mut() {
            cached.read_at -= by;
        }
    }

    /// Moves every cached latest read `by` into the past, so a case can cross a TTL without
    /// waiting for it.
    #[cfg(test)]
    fn backdate_tool_latest(&self, by: chrono::Duration) {
        for row in lock_tool_latest(&self.tool_latest).values_mut() {
            row.read_at -= by;
        }
    }

    /// The [`StoreRequest::UpdateComponentCatalogue`] path (MOD-117 M1 D12): `htui_agent`'s
    /// update over the writer, in a task of its own, one at a time.
    ///
    /// Refused, before anything is spawned, without an installer (the registries the tags are
    /// read from), offline (neither table is mirrored), and while another update runs. The task
    /// is a [`Background::reading`]: it reads the network and writes the component catalogue,
    /// never `agent_box`, so it neither takes nor consults the install claim. It answers once:
    /// its report, the store's sentence, or [`catalogue_update_failed`] if it panics.
    fn catalogue_update(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        let writer = backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(htui_store::DATABASE_UNREACHABLE.to_owned()))?;
        if self.catalogue_update.swap(true, Ordering::AcqRel) {
            return Ok(Served::Reply(StoreReply::Failed {
                request: component_kind_settings::UPDATE_NAME,
                message: CATALOGUE_UPDATE_RUNNING.to_owned(),
            }));
        }
        let running = CatalogueUpdateRunning(Arc::clone(&self.catalogue_update));

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(catalogue_update_failed);
        self.background
            .push(Background::reading(tokio::spawn(answering(
                "catalogue update",
                run_catalogue_update(config, writer, frames, running),
                Some(answer),
            ))));
        Ok(Served::Deferred)
    }

    /// The component request `component_host::REQUEST_NAMES[N]` (MOD-117 M3 D10) that reads the
    /// store, served as the catalogue update is. Refused before anything is spawned without a
    /// host ([`COMPONENTS_OFF`]) and offline (`components_need_database`, before any docker or
    /// keyring call). Else `work` runs over the host, the writer and this box in a task of its
    /// own ([`Self::spawn_component`]). What is awaited here is `box_info()` alone (`R-NF-3`).
    async fn component_task<const N: usize, F>(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        work: F,
    ) -> Served
    where
        F: FnOnce(Arc<ComponentHost>, Writer, Option<BoxId>) -> ComponentWork,
    {
        let name = crate::component_host::REQUEST_NAMES[N];
        let Some(host) = self.components.clone() else {
            return components_off(name);
        };
        let Some(writer) = backend.writer() else {
            return Served::Reply(failed(
                name,
                &StoreError::Unreachable(htui_orch::components::components_need_database()),
            ));
        };
        let this_box = match backend.box_info().await {
            Ok(info) => info.map(|info| info.box_id),
            Err(err) => return Served::Reply(failed(name, &err)),
        };
        self.spawn_component::<N>(replies, addr, work(host, writer, this_box))
    }

    /// The component request `component_host::REQUEST_NAMES[N]` that needs no store (a retire,
    /// by label: served offline too). Refused without a host ([`COMPONENTS_OFF`]); else `work`
    /// runs over the host in a task of its own ([`Self::spawn_component`]).
    fn offline_component_task<const N: usize, F>(
        &mut self,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        work: F,
    ) -> Served
    where
        F: FnOnce(Arc<ComponentHost>) -> ComponentWork,
    {
        let Some(host) = self.components.clone() else {
            return components_off(crate::component_host::REQUEST_NAMES[N]);
        };
        self.spawn_component::<N>(replies, addr, work(host))
    }

    /// Runs `work` in a [`Background::reading`] task that answers once: its reply, a refusal's
    /// sentence bare (B-11), the store's error, or [`component_failed`] if it panics.
    fn spawn_component<const N: usize>(
        &mut self,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        work: ComponentWork,
    ) -> Served {
        let name = crate::component_host::REQUEST_NAMES[N];
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(component_failed::<N>);
        self.background
            .push(Background::reading(tokio::spawn(answering(
                "component request",
                async move {
                    let reply = match work.await {
                        Ok(reply) => reply,
                        Err(StoreError::Constraint(sentence)) => StoreReply::Failed {
                            request: name,
                            message: sentence,
                        },
                        Err(err) => failed(name, &err),
                    };
                    frames.to_stream(reply);
                },
                Some(answer),
            ))));
        Served::Deferred
    }

    /// Where this runtime would install from, or the refusal that says it cannot.
    fn install_config(&self) -> Result<InstallConfig, StoreError> {
        self.installer
            .clone()
            .ok_or_else(|| StoreError::Backend("this runtime has no installer".to_owned()))
    }

    /// The tool seed this runtime offers: the injected one, else the compiled
    /// [`seed`](htui_agent::install::tool::seed) (MOD-179).
    fn tool_seed(&self) -> &ToolSeed {
        self.tool_seed
            .as_deref()
            .unwrap_or_else(|| htui_agent::install::tool::seed())
    }

    /// The seed entry for `key`, or the pre-flight's own refusal naming it (MOD-179).
    fn tool_entry(&self, key: &str) -> Result<ToolEntry, StoreError> {
        self.tool_seed().tools.get(key).cloned().ok_or_else(|| {
            StoreError::Backend(
                PlanError::UnknownTool {
                    key: key.to_owned(),
                }
                .to_string(),
            )
        })
    }

    /// `Ok` when no box probe, install, probe, login or tool-paths write holds the claim (hazard
    /// H-10, MOD-21 D19, MOD-7 D27, MOD-66 D8).
    fn claim_is_free(&self) -> Result<(), StoreError> {
        // MOD-7 D27, the fourth holder: a box probe ends by probing every agent row on this box,
        // so it writes `agent_box` for every row, exactly as `ProbeAgents` does.
        if self.box_probe_running() {
            return Err(StoreError::Backend(BOX_PROBE_RUNNING.to_owned()));
        }
        // MOD-21 D19: one claim, three holders. A login writes `agent_box` for its row at the end
        // of the flow, exactly as an install does, so the two exclude each other in both
        // directions and a second login is refused by the same line.
        if let Some(live) = &self.auth {
            return Err(StoreError::Backend(format!(
                "a login is already running for agent {}",
                live.agent_id
            )));
        }
        if let Some(live) = &self.install {
            return Err(StoreError::Backend(format!(
                "an install is already running for {}",
                live.subject
            )));
        }
        // A probe writes `agent_box` for every enabled row, and an install's re-probe writes one of
        // them — and so does a chat's staleness re-probe, which is why the sentence names both.
        // Run together, they race on the same row and the last write wins, so the claim covers a
        // writing background task while it is in flight.
        //
        // A prompt preview is in the same collection and holds **no** claim: `run_preview` reaches
        // no write method (plan D102), so there is no row for an install to race. Before the split
        // this arm tested the whole collection, and holding `j` in the Backlog detail refused `i`
        // here — plus a login, a `ProbeBox` and a connect's registration probe — with a sentence
        // about a probe that was not running (MOD-31 D5).
        //
        // The Settings section's own `probing` flag is not enough either way: **any**
        // `StoreReply::Agents` clears it (`ui/tabs/settings/agents.rs`, module doc), and
        // `wants_requests` re-issues `Agents` on every activation, so `r` → switch tab → back → `i`
        // reaches here with `run_probe` still running.
        //
        // MOD-66 D8, the fifth holder: a `SetToolPaths` task writes its row and is a writing
        // background entry, so the check below would refuse beside it too, but with a sentence
        // about a probe and an install. It names itself first (B5).
        if let Some(agent_id) = self.background.iter().find_map(Background::tool_paths) {
            return Err(StoreError::Backend(tool_paths_running(agent_id)));
        }
        if self.background.iter().any(Background::writes_agent_box) {
            return Err(StoreError::Backend(BOX_WRITE_RUNNING.to_owned()));
        }
        Ok(())
    }

    /// [`StoreRequest::ChatFollow`]: the live chat on `step_id` streams at `addr` from now on
    /// (blueprint D185).
    ///
    /// Nothing is answered: the stream is the answer, and a chat that is already over has sent its
    /// last frame to the address it had. A follow for a step with no entry yet is kept for the
    /// bind that is about to open it (T7), in the runtime's one slot.
    fn follow(&mut self, step_id: StepId, addr: ReplyAddr) {
        match self.live.get(&step_id) {
            Some(chat) if !chat.commands.is_closed() => chat.stream.follow(addr),
            Some(_) => {}
            None => self.pending_follow = Some((step_id, addr)),
        }
    }

    /// Forwards a command to a live chat.
    fn command(&mut self, step_id: StepId, request: &'static str, command: ChatCommand) -> Served {
        let Some(chat) = self.live.get(&step_id) else {
            return Served::Reply(StoreReply::Failed {
                request,
                message: format!("no live chat for step {step_id}"),
            });
        };
        if chat.commands.send(command).is_err() {
            self.live.remove(&step_id);
            return Served::Reply(StoreReply::Failed {
                request,
                message: "this chat has ended".to_owned(),
            });
        }
        Served::Deferred
    }

    /// The `ChatStart` path: identity, registry row, driver, the two rows, the session future.
    /// MOD-55: `EditHelp` takes it too, as [`Opening::Help`]; where help differs is spelled at
    /// each point (plan P2-P4). MOD-118 M3: `RequirementRewrite` is a help turn too, as
    /// [`Opening::Rewrite`].
    #[expect(
        clippy::too_many_arguments,
        reason = "the request's own fields plus the three the worker supplies; a struct would \
                  rename the arity"
    )]
    async fn start(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        project_id: ProjectId,
        agent_id: AgentId,
        model: Option<String>,
        opening: Opening,
    ) -> Result<Served, StoreError> {
        // `htui` is online-only since MOD-25: an offline backend hands out no writer, and a chat
        // it cannot record is refused here. This is the one place the unreachable-database
        // sentence is answered — `R-STO-4`'s "No item creation, no runs", rendered by the status
        // line as `chat_start: <sentence>` and by the Chat body.
        // The milestone-4 behaviour it replaced (`Writer::Buffered` into `<cache_dir>/pending/`,
        // plan D34) has since been removed.
        let writer = backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(htui_store::DATABASE_UNREACHABLE.to_owned()))?;
        // MOD-10 fills this from the secret provider; until then a session carries none, and the
        // scrubber built over it therefore masks the credential prefixes only. Read here, ahead
        // of everything else, because a help's prompt (MOD-55 P2) and a chat's opening (MOD-86
        // D6) are scrubbed with it before anything exists; a provider project's values are only
        // known in `run_chat`, which scrubs the opening again (D7). A test seeds it (MOD-55
        // review M2) to give the scrub a value to mask.
        #[cfg(not(test))]
        let env: BTreeMap<String, String> = BTreeMap::new();
        #[cfg(test)]
        let env = self.session_env.clone();
        let (prompt, mode) = match opening {
            Opening::Chat(text) => {
                // MOD-86 D6: help's MOD-55 P2 shape for a chat's opening, before the box, the
                // registry row, the lease and the run: a refusal leaves nothing and reaches no
                // driver. The chat's own construction (`run_chat`), so its second pass over the
                // same env is deterministic; the short keys are `run_chat`'s to log.
                let (scrubber, _short) = MinimalScrubber::from_resolved(&env);
                match scrub_section(&scrubber, &text, "prompt") {
                    Ok(masked) => (masked, ChatMode::Conversation),
                    Err(refused) => {
                        return Ok(Served::Reply(StoreReply::Failed {
                            request: "chat_start",
                            message: format!("not sent: {refused}"),
                        }));
                    }
                }
            }
            Opening::Help(help) => {
                // MOD-55 P2: the session's own scrubber, before the box, the registry row, the
                // lease or the run: a refusal leaves nothing behind and reaches no driver. It is a
                // reply, not a `StoreError` (A-9): every error's `Display` carries a prefix that
                // would misdescribe it. The refusal names the section and the rule, never the text.
                let scrubber = MinimalScrubber::new(env.values().cloned());
                match help.scrubbed(&scrubber) {
                    Ok(clean) => (
                        edit_help::assemble(&clean),
                        ChatMode::Help {
                            sections: edit_help::sections(&clean.target),
                            purpose: HelpPurpose::EditHelp,
                        },
                    ),
                    Err(refused) => {
                        return Ok(Served::Reply(StoreReply::Failed {
                            request: HelpPurpose::EditHelp.request(),
                            message: format!("not sent: {refused}"),
                        }));
                    }
                }
            }
            Opening::Rewrite(rewrite) => {
                // MOD-118 M3 D8: help's P2 shape, scrubbed as one prompt before anything exists.
                let scrubber = MinimalScrubber::new(env.values().cloned());
                match rewrite.scrubbed(&scrubber) {
                    Ok(clean) => (
                        requirement_rewrite::assemble(&clean),
                        ChatMode::Help {
                            sections: requirement_rewrite::sections(),
                            purpose: HelpPurpose::RequirementRewrite,
                        },
                    ),
                    Err(refused) => {
                        return Ok(Served::Reply(StoreReply::Failed {
                            request: HelpPurpose::RequirementRewrite.request(),
                            message: format!("not sent: {refused}"),
                        }));
                    }
                }
            }
        };
        let box_id = backend
            .box_info()
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: "this box is not registered".to_owned(),
            })?
            .box_id;
        let user = backend.this_user().await?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let summary = backend
            .agents()
            .await?
            .into_iter()
            .find(|summary| summary.agent.id == agent_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "agent",
                id: agent_id.to_string(),
            })?;
        if !summary.agent.enabled {
            return Err(StoreError::Constraint(format!(
                "agent `{}` is disabled",
                summary.agent.name
            )));
        }
        // MOD-23 review L-3: the per-box switch gates a chat started on this box. Offline,
        // `CacheStore::agents` answers `user_off: false` because `agent_box` is not mirrored — but
        // an offline backend has no writer and was refused above.
        refuse_switched_off(&summary)?;
        let driver = self
            .factory
            .driver_for(&summary.agent, summary.on_box.as_ref())
            .map_err(|err| StoreError::Backend(err.to_string()))?;
        // The registry's own rule: settings that do not parse are settings that are not set
        // (`htui_agent::registry`), because the column is `JSONB NOT NULL DEFAULT '{}'` and
        // hand-editable.
        let settings: AgentSettings =
            serde_json::from_value(summary.agent.settings.clone()).unwrap_or_default();
        let model = model.or_else(|| summary.agent.default_model.clone());

        // Plan D70: the caps are the **project's**, read once here — beside the three registry
        // reads above, on the worker's task and not the UI's (`R-NF-3`) — and carried into the
        // chat's own task on `ChatArgs`. `run_chat` holds a `Writer`, not the `Backend`, so this
        // is the last place that can ask.
        //
        // A cap that does not parse **refuses the chat**, which is the opposite of `AgentSettings`
        // above and deliberately so: settings that do not parse are settings that are not set, but
        // a cap an operator wrote and `htui` ignored is the risk table's "wrong by a factor of a
        // million" pointing the other way — a run that was supposed to be bounded and was not. An
        // absent *row* is [`project_caps_for`]'s question.
        let project_settings = backend.project_settings(project_id).await?;
        let project_caps = project_caps_for(project_id, project_settings.clone())?;
        if project_caps.batch_micros.is_some() {
            // Plan D71: read and reported, never compared. A batch spans runs MOD-4 does not yet
            // create, so enforcing it here would mean inventing the batch identity
            // (`docs/ANA-4.md`:1283 assigns it to MOD-12).
            tracing::info!(
                project = %project_id,
                key = PER_TOKEN_CAP_BATCH,
                "a batch cap is set; a chat does not enforce it (ANA-4 §9: MOD-12 does)"
            );
        }
        let quota_latch = quota_latch_for(&summary.agent, box_id, settings.quota.source);
        // MOD-10 D12: a column fault refuses here, before anything is written or opened.
        let secrets = match self.chat_secrets(backend, project_id).await? {
            Ok(secrets) => secrets,
            Err(refusal) => {
                return Ok(Served::Reply(StoreReply::Failed {
                    request: match mode {
                        ChatMode::Help { purpose, .. } => purpose.request(),
                        ChatMode::Conversation => "chat_start",
                    },
                    message: refusal,
                }));
            }
        };

        let chat = ChatRunSpec::mint(project_id, box_id, user, Some(agent_id), model.clone());
        // MOD-55 P5: a help run is still `kind = 'chat'`; its step says what it was for.
        let chat = match mode {
            ChatMode::Help { purpose, .. } => purpose.mark(chat),
            ChatMode::Conversation => chat,
        };
        // MOD-11 D11, OQ-8: a fresh chat has no item, so no item tool is advertised; opened
        // before the run is written, so a host that refuses leaves no run behind. MOD-55 P3: a
        // help turn proposes text and never acts, so it opens none: no server, no prompt port.
        let lease = match &self.tools {
            Some(_) if mode.is_help() => None,
            Some(tools) => Some(open_chat_lease(
                tools.as_ref(),
                ToolScope {
                    run_id: chat.run_id,
                    step_id: chat.step_id,
                    project_id,
                    // MOD-112 M1 D1: chats read every workspace of their project (PRD).
                    workspace_id: None,
                    item_id: None,
                    box_id,
                    work_box_id: box_id,
                    user,
                    fence: htui_core::store::StepFence::Unleased,
                    output_kind: None,
                    hostname: hostname_line(project_settings.as_ref()),
                    command_queue: false,
                    cwd: cwd.clone(),
                    extra_dirs: Vec::new(),
                    transport: summary.agent.transport,
                    toolbox_writes: false,
                },
            )?),
            None => None,
        };
        // MOD-55 P3: the row's own policy defaults to `ask`, which would park a request on a user
        // who is looking at an editor, not at a permission prompt.
        let policy = if mode.is_help() {
            help_policy()
        } else {
            chat_policy(settings.permission, lease.as_ref())
        };
        // MOD-10 D13 (blueprint A-12): a provider project's run is written by the chat task, once
        // its secrets resolved, so a refusal leaves no run behind; any other chat's is written
        // here, as before MOD-10.
        if secrets.is_none() {
            writer.start_chat_run(&chat).await?;
        }
        #[cfg(test)]
        tests::minted(&chat);

        let spec = SessionSpec {
            agent_id,
            step_id: chat.step_id,
            // The chat's working directory is this process's own until MOD-13 and MOD-7 give a
            // project a repo path per box (`docs/ANA-2.md` §4.7); the header shows the project's
            // name, never a path it does not have.
            //
            // A failure here **refuses the chat**: the path guard admits a file only under an
            // absolute session directory, and `"."` as a fallback would be a session with no scope
            // at all rather than a session scoped to somewhere unexpected.
            cwd,
            extra_dirs: Vec::new(),
            // Read above, before the help's scrub (MOD-55 P2). MOD-10 D12: a provider project's
            // chat task fills this with the resolved map (`run_chat`'s prelude); any other chat
            // carries none (or `session_env` under test).
            env,
            model: model.clone(),
            // MOD-55 P3, A-6: a help turn uses no tool at all.
            tools: if mode.is_help() {
                help_exposure()
            } else {
                ToolExposure::default()
            },
            mcp: lease.iter().map(|lease| lease.spec.clone()).collect(),
            permission: policy.clone(),
            retain_raw: std::env::var(KEEP_RAW_ENV).is_ok_and(|value| value == "1"),
            resume: None,
            // Plan D83/D90: the per-run cap the recorder enforces client-side, handed to the
            // transport as well so one that has a server-side budget knob bounds the same run by
            // the same number. `project_caps` is read once, above, and both readers take it from
            // there — two reads of the setting would be two chances to convert it differently.
            budget_micros: project_caps.run_micros,
            prompt: lease.as_ref().and_then(|lease| lease.prompt.clone()),
            place: None,
        };

        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let caps = driver.caps();
        let frames = Frames::new(replies.clone(), addr);
        self.live.insert(
            chat.step_id,
            LiveChat {
                commands: commands_tx,
                caps,
                task: None,
                stream: frames.stream.clone(),
            },
        );
        self.started.push(chat.step_id);

        // Plan D55, and everything about it is in what this is *not*: the chat is already
        // started, the future below is already decided, and the re-probe shares no channel with
        // either. It refreshes the row for the next chat; this one proceeds on what
        // `tools::resolve` gave it, because coupling a chat's start to a 60-second handshake
        // timeout would make a stale row a minute of waiting.
        //
        // Two conditions, each for its own reason. `acp`, because tier 2 *is* `initialize` and a
        // `cli` row has none (milestone 8's problem). And stale, or there is nothing to learn.
        //
        // The first is a property of the *row* and holds for D60's trigger too, so it is what
        // builds the arguments; staleness is the third trigger's own condition and is applied to
        // the spawn alone.
        let reprobe = (summary.agent.transport == Transport::Acp).then(|| ReprobeArgs {
            writer: writer.clone(),
            box_id,
            agent: summary.agent.clone(),
            existing: summary.on_box.clone(),
            cwd: spec.cwd.clone(),
            claims: self.reprobe_claims.clone(),
        });
        // A chat whose row is already being re-probed carries none: two re-probes for one
        // `(agent_id, box_id)` would race each other for the same row (blueprint H-9). The
        // arguments **move** into whichever trigger gets them — the staleness one consumes them
        // here, and D60's arm below is the only other place they can go, so neither path clones
        // what the other threw away.
        //
        // MOD-7 blueprint D27: nor while a box probe runs, which ends by re-probing every agent
        // row on this box anyway; a staleness re-probe beside it would race it for this row.
        let stale = needs_reprobe(&summary.agent, summary.on_box.as_ref(), Utc::now())
            && !self.box_probe_running();
        let reprobe = match (stale, reprobe) {
            (true, Some(args)) => {
                self.background
                    .push(Background::writing(tokio::spawn(answering(
                        "re-probe",
                        run_reprobe(args),
                        None,
                    ))));
                None
            }
            (_, held) => held,
        };

        let step_id = chat.step_id;
        // MOD-24 D4: copies of the pair and the writer, because the panicked task is dropped with
        // the originals before its answer is sent. Review L3: one closed flag between the two, so
        // a panic after the session's own close never closes the run a second time.
        //
        // MOD-10 (blueprint H-11): raised from the start while the run is not written yet, so
        // neither the session's close nor the panic answer touches a run that does not exist;
        // `run_chat` lowers it once its deferred `start_chat_run` landed.
        let closed = Arc::new(AtomicBool::new(secrets.is_some()));
        let answer =
            frames
                .answer(chat_failed)
                .closing(writer.clone(), chat.clone(), Arc::clone(&closed));
        let args = ChatArgs {
            driver,
            writer,
            binding: ChatBinding::Fresh(chat, closed),
            spec,
            prompt,
            policy,
            caps,
            commands: commands_rx,
            frames,
            grace: self.grace,
            reprobe,
            project_caps,
            quota_latch,
            lease,
            mode,
            secrets,
        };
        Ok(Served::Start {
            step_id,
            task: Box::pin(answering(mode.label(), run_chat(args), Some(answer))),
        })
    }
}

/// MOD-11 R1 M2: the agent row's policy with htui's own advertised tools pre-approved after its
/// rules, as the engine's `drive_once` does (`htui_orch::tools::pre_approve`); unchanged without a
/// lease.
fn chat_policy(mut policy: PermissionPolicy, lease: Option<&ToolLease>) -> PermissionPolicy {
    if let Some(lease) = lease {
        htui_orch::tools::pre_approve(&mut policy, lease);
    }
    policy
}

/// MOD-55 P3: a help session answers every permission request "no" by policy (stage 3 is
/// never reached, so nothing parks on a user who is not looking at a permission prompt).
fn help_policy() -> PermissionPolicy {
    PermissionPolicy {
        default: PermissionDefault::Deny,
        rules: Vec::new(),
        remembered: Vec::new(),
    }
}

/// MOD-55 P3, A-6: every tool kind denied. `claude-cli` inverts it to `--disallowedTools`; the ACP
/// `fs/*` handlers refuse `read` and `edit`. `read` and `search` would read under the process cwd
/// into a transcript that goes to the provider, `fetch` is egress, and `switch_mode` could leave
/// the deny-all policy behind.
///
/// MOD-55 review M1: and `no_tools`, because the kinds do not reach every tool on `claude-cli`
/// (`Task`, `TodoWrite`, the operator's MCP servers) and with no lease the deny-all policy is
/// never asked there. The driver turns it into its own flags (`R-AGT-5`).
fn help_exposure() -> ToolExposure {
    ToolExposure {
        deny_kinds: ToolKind::ALL.to_vec(),
        no_tools: true,
        ..ToolExposure::default()
    }
}

/// The `sections[]` of a help turn's `prompt` row: [`prompt_sections`]' shape, one entry per name
/// (MOD-55 P6).
fn help_sections(names: &[&str]) -> Value {
    Value::Array(
        names
            .iter()
            .map(|name| json!({ "name": name, "tokens": Value::Null, "trimmed": false }))
            .collect(),
    )
}

/// MOD-11 D11: `scope`'s lease on `tools`. A host that cannot serve refuses the chat, as the
/// engine fails a step (never a session silently without its server).
fn open_chat_lease(tools: &dyn ToolHost, scope: ToolScope) -> Result<ToolLease, StoreError> {
    tools
        .open(scope)
        .map_err(|err| StoreError::Backend(err.to_string()))
}

/// PRD OQ-3: the project's `box_hostname` switch, as the tool scope carries it.
fn hostname_line(project_settings: Option<&Value>) -> htui_core::prompt::render::HostnameLine {
    if htui_core::prompt::settings::resolve_box_hostname(project_settings) {
        htui_core::prompt::render::HostnameLine::Shown
    } else {
        htui_core::prompt::render::HostnameLine::Omitted
    }
}

/// MOD-11 D11, OQ-8: a promoted step's item and the output kind its run's snapshot names at the
/// step's position, as `Engine::promote` resolves the phase. Any read that fails, or a snapshot
/// that does not decode, withholds the kind (and so `document_write`) with a `debug!` — it never
/// fails the chat.
async fn promoted_output(
    writer: &Writer,
    run: htui_core::model::RunId,
    step: StepId,
) -> (Option<ItemId>, Option<String>) {
    let row = match writer.run(run).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            tracing::debug!(%run, "a promoted chat's run is gone; no item tools");
            return (None, None);
        }
        Err(err) => {
            tracing::debug!(%run, %err, "a promoted chat's run did not read; no item tools");
            return (None, None);
        }
    };
    let snapshot = match htui_orch::snapshot_of(&row) {
        Ok(snapshot) => snapshot,
        Err(err) => {
            tracing::debug!(%run, %err, "a promoted chat withholds `document_write`");
            return (row.item_id, None);
        }
    };
    let position = match writer.run_steps(run).await {
        Ok(steps) => steps
            .iter()
            .find(|row| row.id == step)
            .map(|row| row.position),
        Err(err) => {
            tracing::debug!(%run, %err, "a promoted chat's steps did not read");
            None
        }
    };
    let kind = position
        .and_then(
            |position| match htui_orch::phase_at(run, &snapshot, position) {
                Ok(phase) => Some(phase.output_kind),
                Err(err) => {
                    tracing::debug!(%run, %err, "a promoted chat withholds `document_write`");
                    None
                }
            },
        )
        .filter(|kind| !kind.is_empty());
    (row.item_id, kind)
}

/// Blueprint D205: what a chat session records against.
#[derive(Debug)]
enum ChatBinding {
    /// MOD-2's own chat: a `run(kind='chat')` minted at start, closed at the end. The flag is
    /// raised once that close has landed, and shared with the task's panic answer (MOD-24 review
    /// L3), which then leaves the run alone.
    Fresh(ChatRunSpec, Arc<AtomicBool>),
    /// MOD-4 plan D165: a promoted graph step. No run is minted and none is closed: the step's
    /// status is the engine's (`awaiting_approval`, promoted) and stays so when the session ends.
    Promoted {
        /// The promoted step, which keeps its id.
        step_id: StepId,
        /// The step's persisted rows, read through the writer (blueprint H-9): where the
        /// continuing recorder starts (plan D164).
        tail: Vec<SessionEvent>,
        /// MOD-37 M5: what the chat opens with if resuming the step's session fails. `Some`
        /// exactly when the opening is [`OpeningPath::Resume`] and the engine built its handoff
        /// (review M-1); `None` on a resume makes a failed start fail the chat, as before M5.
        fallback: Option<ResumeFallback>,
    },
}

/// MOD-37 M5: what a promoted chat opens with when resuming the step's own session fails: the
/// session it tried, and the handoff prompt the engine built for this promotion.
#[derive(Debug, Clone)]
struct ResumeFallback {
    session_ref: AgentSessionRef,
    handoff: String,
}

impl ChatBinding {
    /// The step every row of the session is recorded against.
    const fn step_id(&self) -> StepId {
        match self {
            Self::Fresh(chat, _) => chat.step_id,
            Self::Promoted { step_id, .. } => *step_id,
        }
    }

    /// The request a failed start is answered as: the one that opened the session.
    const fn request(&self) -> &'static str {
        match self {
            Self::Fresh(..) => "chat_start",
            Self::Promoted { .. } => PROMOTE_STEP,
        }
    }

    /// Closes what the session opened when it ends with `status`. A promoted step's session
    /// opened nothing: `finish_chat_run` is never called for a graph step. A fresh chat's close
    /// that landed raises its closed flag (MOD-24 review L3); one that failed leaves it down, so a
    /// later panic's answer still tries.
    async fn close(&self, writer: &Writer, status: RunStatus) {
        match self {
            Self::Fresh(chat, closed) => {
                if close_run(writer, chat, status).await {
                    closed.store(true, Ordering::Release);
                }
            }
            Self::Promoted { .. } => {}
        }
    }

    /// MOD-10 D6: writes `failure` onto a fresh chat's run **before** [`Self::close`].
    /// `fail_run` refuses a terminal run, and `finish_chat_run` neither guards the status nor
    /// touches `failure`, so this order is the one in which both writes land. A promoted step's
    /// run is the engine's (blueprint D205) and is never failed from here. A refused write is
    /// logged and the close still lands `failed` with no text, which is the behaviour before
    /// MOD-10.
    async fn record_failure(&self, writer: &Writer, failure: &str) {
        if let Self::Fresh(chat, _) = self
            && let Err(err) = writer.fail_run(chat.run_id, failure, Utc::now()).await
        {
            tracing::error!(%err, run = %chat.run_id, "the chat run's failure could not be written");
        }
    }
}

/// MOD-55 P1: what `start` sends first.
#[derive(Debug)]
enum Opening {
    /// `ChatStart`'s text, scrubbed in `start` before anything is minted, then again with the
    /// resolved scrubber in `run_chat` before the driver starts (MOD-86 D6, D7).
    Chat(String),
    /// `EditHelp`'s prompt: assembled and scrubbed before anything is minted (P2).
    Help(HelpPrompt),
    /// `RequirementRewrite`'s prompt (MOD-118 M3 D4): a help turn, assembled and scrubbed the
    /// same way.
    Rewrite(RewritePrompt),
}

/// MOD-118 M3 D4: what a help turn is for. Picks the request name its refusals are answered as
/// and its step's phase; everything else of help mode is shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelpPurpose {
    /// MOD-55: an editor's help.
    EditHelp,
    /// MOD-118 M3: the new-requirement modal's rewrite.
    RequirementRewrite,
}

impl HelpPurpose {
    /// The request a refusal is answered as: [`EDIT_HELP`] or [`REQUIREMENT_REWRITE`].
    const fn request(self) -> &'static str {
        match self {
            Self::EditHelp => EDIT_HELP,
            Self::RequirementRewrite => REQUIREMENT_REWRITE,
        }
    }

    /// `chat` marked with this purpose's phase.
    fn mark(self, chat: ChatRunSpec) -> ChatRunSpec {
        match self {
            Self::EditHelp => chat.for_edit_help(),
            Self::RequirementRewrite => chat.for_requirement_rewrite(),
        }
    }
}

/// MOD-55 P1: what a session `start` opened is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatMode {
    /// MOD-2's chat: turns until the user ends it.
    Conversation,
    /// A help turn (an editor's, or MOD-118's rewrite): one turn, then the session ends itself
    /// (P4).
    Help {
        /// The `prompt` row's section names ([`edit_help::sections`],
        /// [`requirement_rewrite::sections`]).
        sections: &'static [&'static str],
        /// What the turn is for.
        purpose: HelpPurpose,
    },
}

impl ChatMode {
    /// Whether this is a help turn.
    const fn is_help(self) -> bool {
        matches!(self, Self::Help { .. })
    }

    /// The request a failed start is answered as: the purpose's for help, else the binding's.
    const fn request(self, binding: &ChatBinding) -> &'static str {
        match self {
            Self::Help { purpose, .. } => purpose.request(),
            Self::Conversation => binding.request(),
        }
    }

    /// [`answering`]'s label: the help purpose's request name, or `"chat"`.
    const fn label(self) -> &'static str {
        match self {
            Self::Help { purpose, .. } => purpose.request(),
            Self::Conversation => "chat",
        }
    }
}

/// [`StoreRequest::name`] of a promotion (blueprint D209): what a promoted chat's refusals are
/// answered as, since the promotion is the request that opened it.
const PROMOTE_STEP: &str = crate::run_worker::ORCH_NAMES[5];

/// Everything one chat session needs.
pub struct ChatArgs {
    driver: Box<dyn AgentDriver>,
    writer: Writer,
    /// What the session records against (blueprint D205).
    binding: ChatBinding,
    spec: SessionSpec,
    prompt: String,
    policy: PermissionPolicy,
    caps: DriverCaps,
    commands: mpsc::UnboundedReceiver<ChatCommand>,
    frames: Frames,
    grace: Duration,
    /// Plan D60: `Some` when a spawn failure should refresh this box's row for this agent. `None`
    /// for a `cli` row (tier 2 is `initialize`, which a `cli` row has none of), and for a chat
    /// whose staleness re-probe is already running — a second one would race it for the same row.
    reprobe: Option<ReprobeArgs>,
    /// Plan D70: `project.settings`'s two token caps, read at `ChatStart`.
    ///
    /// Not named `caps`: that field above is [`DriverCaps`], which is what the *transport* can do.
    /// These are what the **project** allows it to spend, and two fields called `caps` in one
    /// struct would be one bug away from each other.
    project_caps: ProjectCaps,
    /// Plan D66-D68: the `agent_box` row this chat latches its allowance into
    /// ([`quota_latch_for`]). Always one: `Backend::writer` answers `None` offline, so a chat that
    /// gets this far has a store with an `agent_box` table. `Recorder`'s own latch stays an
    /// `Option` for the recorders that have none.
    quota_latch: QuotaLatch,
    /// MOD-11 D11: the chat's tool lease, held by the chat task until it returns; dropping it
    /// ends the session's token (I-6). `None` without a tool host.
    lease: Option<ToolLease>,
    /// MOD-55 P1: a chat, or a help turn.
    mode: ChatMode,
    /// MOD-10 D12: `Some` only for a provider project, whose secrets the task resolves first.
    secrets: Option<ChatSecrets>,
}

/// MOD-10 D12/D13 (blueprint A-12): what the chat task resolves before it writes or starts
/// anything: off the store loop's arm (`R-NF-3`). Holds no value: the source and the project row.
#[derive(Debug)]
struct ChatSecrets {
    /// The runtime's source; `None` refuses the chat with `resolve_project`'s own sentence.
    source: Option<Arc<dyn SecretSource>>,
    project: Project,
}

impl core::fmt::Debug for ChatArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ChatArgs")
            .field("driver", &self.driver.name())
            .field("step", &self.binding.step_id())
            .field("spec", &self.spec)
            .field("project_caps", &self.project_caps)
            .field("lease", &self.lease)
            .field("mode", &self.mode)
            .field("secrets", &self.secrets.is_some())
            .finish()
    }
}

/// The caps a chat enforces, out of `project.settings` (plan D70) — and what an **absent** row
/// means.
///
/// A `None` is a chat whose project is not in the database the chat is about to write to: the id
/// came from the tab's own scope, read from that same database, so the row went away under the
/// chat and refusing is the honest answer. Before MOD-25 an offline chat read the row from the
/// mirror and took an unmirrored project as `{}` (review M-3); a chat now starts only online.
///
/// A document that does not parse refuses too — that is `start_chat`'s own comment.
fn project_caps_for(
    project_id: ProjectId,
    settings: Option<Value>,
) -> Result<ProjectCaps, StoreError> {
    let settings = match settings {
        Some(settings) => settings,
        None => {
            return Err(StoreError::NotFound {
                entity: "project",
                id: project_id.to_string(),
            });
        }
    };
    ProjectCaps::from_settings(&settings).map_err(|err| StoreError::Constraint(err.to_string()))
}

/// The `agent_box` row a chat latches its allowance into (plan D66-D68).
///
/// The decision is made **here**, at chat start, rather than discovered on the first `usage` row.
/// Every chat gets one: `Backend::writer` answers `None` offline (MOD-25), so a chat that gets this
/// far has a store with an `agent_box` table. The `None` an offline chat once got (the mirror has
/// none, plan D52) left with the offline path (CLEAN-7).
///
/// `source` is `agent.settings.quota.source` and `billing` is `agent.billing`, both read off the
/// row. Nothing here looks at `agent.name` (`R-AGT-5`) — the name is logged, and a log line is not
/// a dispatch.
fn quota_latch_for(agent: &Agent, box_id: BoxId, source: QuotaSource) -> QuotaLatch {
    QuotaLatch {
        agent_id: agent.id,
        box_id,
        source,
        billing: agent.billing,
    }
}

/// Everything the probe task owns (MOD-2 D53).
///
/// A [`Writer`] and not a [`Backend`]: the loop owns the one `Backend` and replaces it wholesale
/// when the server comes or goes, so a task holding a copy would keep writing to a server the loop
/// has already declared gone. `Writer` is the owned handle built for exactly this.
struct ProbeArgs {
    writer: Writer,
    box_id: BoxId,
    agents: Vec<htui_core::model::AgentSummary>,
    env: ProbeEnv,
    frames: Frames,
}

impl core::fmt::Debug for ProbeArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ProbeArgs")
            .field("writer", &self.writer.label())
            .field("box_id", &self.box_id)
            .field("agents", &self.agents.len())
            .finish()
    }
}

/// One probe of every enabled registry row on this box, start to finish.
///
/// **One agent at a time**: two adapters spawning at once on a laptop buys nothing and blurs whose
/// stderr belongs to whom. A disabled registry row is skipped and its `on_box` left as it was
/// read — the probe answers what the box can run, and a row the user has turned off is not a
/// question about the box.
///
/// The reply is assembled from what this task itself wrote rather than re-read from the store, so
/// it states exactly what this probe did. Exactly one goes back, at the request's own address: the
/// row writes that fail end the run with a `Failed` at that same address, which is what clears the
/// section's in-flight state.
async fn run_probe(args: ProbeArgs) {
    let ProbeArgs {
        writer,
        box_id,
        agents,
        env,
        frames,
    } = args;
    let reply = match probe_agents_on(&writer, box_id, agents, &env).await {
        Ok(agents) => StoreReply::Agents(agents),
        Err(err) => StoreReply::Failed {
            request: "probe_agents",
            message: err.to_string(),
        },
    };
    frames.reply(&frames.addr(), reply);
}

/// The per-box switch at a chat's start (MOD-23 review L-3): a row the human switched off on this
/// box (`agent_box.user_off`) is refused whatever the probe's verdict, by `ChatStart` and by a
/// promotion alike, with this one sentence.
///
/// Read off the [`AgentSummary`](htui_core::model::AgentSummary) both paths already hold, so it
/// costs no read. A row with no `agent_box` row is `user_off: false` and passes. Reads the switch,
/// never the name (`R-AGT-5`).
///
/// What a refusal leaves differs by path (MOD-23 re-review Low-3). For `ChatStart` it refuses
/// before this runtime writes any row. For a promotion it does **not**: the engine has already
/// written the promotion by the time `bind_promoted` runs, so a refused promotion leaves the step
/// `awaiting_approval` with `promoted_at` set and no chat, exactly as the `agent is disabled`
/// refusal beside it does. Promoting again once the switch is on opens the chat.
fn refuse_switched_off(summary: &htui_core::model::AgentSummary) -> Result<(), StoreError> {
    if summary.user_off {
        return Err(StoreError::Constraint(switched_off(&summary.agent.name)));
    }
    Ok(())
}

/// The one sentence for an agent switched off on this box (MOD-23 review L-3, re-review Low-1):
/// [`refuse_switched_off`]'s, and `htui_worker`'s `Kit::driver`'s for a step admitted before the
/// switch. The name is only quoted, never branched on (`R-AGT-5`).
pub(crate) fn switched_off(name: &str) -> String {
    htui_worker::switched_off(name)
}

/// [`run_probe`]'s loop, shared with the box probe (MOD-7 D11): every enabled row of `agents`
/// probed on `box_id` through `env`, one at a time, each fresh row written through `writer`.
///
/// The rows come back as this probe left them: `on_box` replaced by what was written, with
/// `enabled` as the store kept it under the per-box switch (MOD-23 D243), and left as read for a
/// disabled row or a hand-written one the probe kept (plan D51). The first write that fails ends
/// the walk with its error.
async fn probe_agents_on(
    writer: &Writer,
    box_id: BoxId,
    mut agents: Vec<htui_core::model::AgentSummary>,
    env: &ProbeEnv,
) -> Result<Vec<htui_core::model::AgentSummary>, StoreError> {
    let tier2 = SpawnTier2::default();

    for summary in &mut agents {
        if !summary.agent.enabled {
            continue;
        }
        let ctx = ProbeContext {
            env: env.clone(),
            now: Utc::now(),
        };
        match probe_agent(
            &summary.agent,
            box_id,
            summary.on_box.as_ref(),
            &ctx,
            &tier2,
        )
        .await
        {
            ProbeOutcome::Row(mut row) => {
                writer.upsert_agent_box(&row).await?;
                // MOD-23 D243: the store kept `enabled AND NOT user_off`; the reply says the same.
                //
                // Review L-1: `user_off` is the start-of-walk read's, so a switch flipped while
                // this walk runs shows on the next read, not in this reply. The store row is right
                // regardless (`upsert_agent_box` applies the rule against the row it writes), and
                // the section's `on this box` cell checks `user_off` before `enabled`.
                row.enabled &= !summary.user_off;
                summary.on_box = Some(row);
            }
            // Plan D51: a hand-written row the probe could not confirm is left exactly as it is,
            // `probed_at` included.
            ProbeOutcome::Kept { reason } => {
                tracing::info!(agent = %summary.agent.name, reason, "the probe left a row alone");
            }
        }
    }

    Ok(agents)
}

/// Everything the box probe task owns (MOD-7 D11, blueprint D26).
///
/// The reads go through a [`Backend`] clone — `box_info`, `app_settings` and `agents` are not
/// `WriteStore` methods — and the writes through the [`Writer`] taken at spawn, so a swap the
/// loop makes meanwhile cannot redirect them.
struct BoxProbeArgs {
    backend: Backend,
    writer: Writer,
    env: ProbeEnv,
    hardware: Arc<dyn HardwareSource>,
    /// The registration probe's "needs a probe" decision (plan D5, D18); `ProbeBox` skips it.
    decide: bool,
    frames: Frames,
}

impl core::fmt::Debug for BoxProbeArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BoxProbeArgs")
            .field("writer", &self.writer.label())
            .field("decide", &self.decide)
            .field("env", &self.env)
            .finish_non_exhaustive()
    }
}

/// One box probe, then one probe of this box's agents (MOD-7 D11–D13, blueprint D25).
///
/// One [`EffectiveSpec`](box_probe::spec::EffectiveSpec) is computed from the stored
/// `box_probe_spec` and used for both the decision and the probe, so the digest compared and the
/// digest recorded cannot differ. With `decide`, a box probed by this `htui` under this spec is
/// left alone and a reconnect costs three reads; **nothing is sent** unless the stored spec was
/// ignored, which one [`unchanged`](BoxProbeReport::unchanged) report names at every reconnect
/// (plan D17). Otherwise exactly one [`StoreReply::BoxProbed`] goes back, failures included —
/// never a `Failed`, which the shell would drop at [`UNSOLICITED`] (blueprint F-D).
async fn run_box_probe(args: BoxProbeArgs) {
    let BoxProbeArgs {
        backend,
        writer,
        env,
        hardware,
        decide,
        frames,
    } = args;
    let mut report = BoxProbeReport::default();
    let send = |report: BoxProbeReport| {
        frames.reply(&frames.addr(), StoreReply::BoxProbed(report));
    };

    let box_id = match backend.box_info().await {
        Ok(Some(info)) => info.box_id,
        Ok(None) => {
            report.box_failed = Some("this box is not registered".to_owned());
            return send(report);
        }
        Err(err) => {
            report.box_failed = Some(err.to_string());
            return send(report);
        }
    };
    let settings = match backend.app_settings().await {
        Ok(settings) => settings,
        Err(err) => {
            report.box_failed = Some(err.to_string());
            return send(report);
        }
    };
    let effective = box_probe::spec::effective(
        box_probe::spec::seed(),
        settings.get(box_probe::spec::SETTING_KEY),
    );
    report.spec_error.clone_from(&effective.error);

    if decide {
        match writer.boxes().await {
            Ok(records) => match records.iter().find(|record| record.row.id == box_id) {
                Some(record) if record.needs_probe(htui_store::HTUI_VERSION, &effective.digest) => {
                }
                // Probed already, but an ignored overlay is still worth saying: the maintainer
                // who stored it would otherwise never hear that it did not merge.
                Some(_) => {
                    if effective.error.is_some() {
                        report.unchanged = true;
                        send(report);
                    }
                    return;
                }
                None => {
                    tracing::warn!(%box_id, "this box is not among the user's boxes; no probe");
                    return;
                }
            },
            Err(err) => {
                tracing::warn!(%err, "the registration probe could not read the boxes");
                return;
            }
        }
    }

    let probe = box_probe::probe_box(
        box_id,
        &env,
        hardware.as_ref(),
        &effective,
        htui_store::HTUI_VERSION,
        Utc::now(),
    )
    .await;
    if let Err(err) = writer.record_box_probe(&probe).await {
        report.box_failed = Some(err.to_string());
        return send(report);
    }
    report.tools = probe.tools.len();
    report.probed_tags = probe.probed_tags;

    match backend.agents().await {
        Ok(agents) => match probe_agents_on(&writer, box_id, agents, &env).await {
            Ok(agents) => report.installable = installable(&agents),
            Err(err) => report.agents_failed = Some(err.to_string()),
        },
        Err(err) => report.agents_failed = Some(err.to_string()),
    }
    send(report);
}

/// Everything a target probe's task owns (MOD-44 M3, P39): the reads go through a [`Backend`]
/// clone and the writes through the [`Writer`] taken at spawn, as [`BoxProbeArgs`]'s do.
struct TargetProbeArgs {
    backend: Backend,
    writer: Writer,
    /// This box: the parent a repaired target is attached under, and the probe's host.
    here: BoxId,
    target: htui_core::model::TargetId,
    program: TargetProgram,
    frames: Frames,
}

/// How a target probe finds the program it drives, per kind (MOD-131 P12).
enum TargetProgram {
    /// A docker target's: the docker CLI.
    Docker(htui_agent::docker::container::DockerProgram),
    /// An ssh target's: the ssh client, and the helper to upload (`None` is this process's
    /// executable).
    Ssh {
        program: htui_agent::ssh::host::SshProgram,
        helper: Option<std::path::PathBuf>,
    },
    /// An ssh_docker target's (MOD-131 M3 P43): an ssh target's, since every docker call goes
    /// through the ssh client to the remote's docker CLI.
    SshDocker {
        program: htui_agent::ssh::host::SshProgram,
        helper: Option<std::path::PathBuf>,
    },
}

/// Every `box` row of this user.
async fn box_rows(writer: &Writer) -> Result<Vec<htui_core::model::BoxRow>, StoreError> {
    Ok(writer
        .boxes()
        .await?
        .into_iter()
        .map(|record| record.row)
        .collect())
}

/// `target`'s bound box among `boxes`, and the machine it runs on: its parent for a container,
/// else the bound row itself (`TargetBinding`'s rule).
fn target_place(
    target: &htui_core::model::Target,
    boxes: &[htui_core::model::BoxRow],
) -> (
    Option<htui_core::model::BoxRow>,
    Option<htui_core::model::BoxRow>,
) {
    let find = |id: BoxId| boxes.iter().find(|row| row.id == id);
    let bound = target.box_id.and_then(find);
    let host = bound.and_then(|row| match row.parent_box_id {
        Some(parent) => find(parent),
        None => Some(row),
    });
    (bound.cloned(), host.cloned())
}

/// One target probe (MOD-44 M3, P39): exactly one [`StoreReply::TargetProbed`] goes back,
/// failures included.
async fn run_target_probe(args: TargetProbeArgs) {
    let mut report = TargetProbeReport {
        target: args.target,
        name: args.target.to_string(),
        outcome: Err(String::new()),
        login: Vec::new(),
    };
    report.outcome = match &args.program {
        TargetProgram::Docker(docker) => {
            probe_one_target(&args, docker, &mut report.name, &mut report.login).await
        }
        TargetProgram::Ssh { program, helper } => {
            probe_one_ssh_target(
                &args,
                program,
                helper.as_deref(),
                &mut report.name,
                &mut report.login,
            )
            .await
        }
        TargetProgram::SshDocker { program, helper } => {
            probe_one_ssh_docker_target(
                &args,
                program,
                helper.as_deref(),
                &mut report.name,
                &mut report.login,
            )
            .await
        }
    };
    let frames = &args.frames;
    frames.reply(&frames.addr(), StoreReply::TargetProbed(Box::new(report)));
}

/// P39 steps 1 to 7: read, repair, bind, find the host, probe, record. `name` is set once the
/// target is read and `login` once the probe is recorded; the answer is the target as written,
/// or why the probe failed. A docker host that cannot be found (no CLI, not Linux) is recorded on
/// the target as its probe error, as a failed probe is.
async fn probe_one_target(
    args: &TargetProbeArgs,
    docker: &htui_agent::docker::container::DockerProgram,
    name: &mut String,
    login: &mut Vec<htui_agent::docker::probe::LoginHint>,
) -> Result<ProbedTarget, String> {
    use htui_agent::docker::container::DockerHost;
    use htui_agent::docker::probe::{ProbeRequest, login_hints, probe_target, record_probe};
    use htui_core::model::{NewChildBox, TargetBinding, TargetProbe, TargetProbeOutcome};

    let TargetProbeArgs {
        backend,
        writer,
        here,
        target: id,
        ..
    } = args;
    let text = |err: StoreError| err.to_string();
    // 1. The target and the boxes.
    let mut target = writer.target(*id).await.map_err(text)?;
    name.clone_from(&target.name);
    let mut boxes = box_rows(writer).await.map_err(text)?;
    // 2. Repair: an unbound docker target is attached under this box first, as an add does.
    if target.box_id.is_none() {
        let parent = boxes
            .iter()
            .find(|row| row.id == *here)
            .ok_or_else(|| "this box is not registered".to_owned())?;
        let attached = writer
            .attach_child_box(NewChildBox {
                id: BoxId::new(),
                parent: *here,
                hostname: crate::target_settings::child_hostname(&target.name, &parent.hostname),
                target: *id,
            })
            .await
            .map_err(text)?;
        target = attached.target;
        boxes = box_rows(writer).await.map_err(text)?;
    }
    // 3. The binding.
    let (bound, host_row) = target_place(&target, &boxes);
    let child = bound
        .as_ref()
        .map(|row| row.id)
        .ok_or_else(|| htui_core::model::target_not_bound(&target.name))?;
    let binding = TargetBinding {
        target,
        bound,
        host: host_row,
    };
    // 4. The host: this box's user, docker CLI and helper.
    let host = DockerHost::on_this_box(*here, writer.server_id(), docker.clone()).await;
    // 5. The request.
    let settings = backend.app_settings().await.map_err(text)?;
    let agents: Vec<Agent> = backend
        .agents()
        .await
        .map_err(text)?
        .into_iter()
        .map(|summary| summary.agent)
        .filter(|agent| agent.enabled)
        .collect();
    let existing = backend.agent_boxes(child).await.map_err(text)?;
    let scratch = tempfile::tempdir()
        .map_err(|err| format!("the probe's scratch directory could not be made: {err}"))?;
    let request = ProbeRequest {
        binding: &binding,
        spec_overlay: settings.get(box_probe::spec::SETTING_KEY).cloned(),
        agents: agents.clone(),
        existing,
        scratch: scratch.path().to_path_buf(),
        now: Utc::now(),
    };
    // 6. The probe; a host that could not be found is the probe's failure.
    let outcome = match &host {
        Ok(host) => probe_target(host, &request).await,
        Err(why) => Err(why.clone()),
    };
    // 7. The record; a probe that failed keeps its own reason when the record fails too.
    let recorded = match &host {
        Ok(host) => record_probe(
            writer,
            host.box_id(),
            &binding,
            &outcome,
            Utc::now(),
            |rows| login_hints(host, &binding, rows, &agents),
        )
        .await
        .map(|summary| {
            *login = summary.login;
            (summary.target, summary.agents_written)
        }),
        Err(why) => writer
            .record_target_probe(&TargetProbe {
                target: *id,
                at: Utc::now(),
                by: *here,
                outcome: TargetProbeOutcome::Failed { error: why.clone() },
            })
            .await
            .map(|written| (written, 0)),
    };
    let (written, agents_written) =
        recorded.map_err(|err| unrecorded(outcome.as_ref().err(), &text(err)))?;
    outcome?;
    let boxes = box_rows(writer).await.map_err(text)?;
    let (bound, host_row) = target_place(&written, &boxes);
    Ok(ProbedTarget {
        status: written.status(bound.as_ref(), host_row.as_ref()),
        agents_written,
    })
}

/// The probe of an ssh target from this box (MOD-131 P12, D1): one probe answers once, whichever
/// box bound the target.
///
/// 1. The host: this box's ssh client and helper ([`SshHost::on_this_box`]). Its failure (no
///    ssh client, not Linux, no helper) is this box's, not the remote's, so it is answered and
///    **never** written: under D1 it would mark the shared target unreachable for every box.
/// 2. An unbound target's remote is asked what it is ([`platform`]), then bound to a new machine
///    box owned by this box's user and named by its `uname -n` (`bind_remote_box`). A refused
///    locator or platform is answered and **not** written while the target is unbound: there is
///    no box to record it against; on a bound target it is recorded as the probe's failure, by
///    this box. A bind refused because another box bound the target meanwhile goes on against
///    that box ([`bound_meanwhile`]).
/// 3. The probe ([`probe_target`]), then the record by this box ([`record_probe`]), its login
///    hints the ssh command a person types ([`login_hints_for`]).
///
/// [`SshHost::on_this_box`]: htui_agent::ssh::host::SshHost::on_this_box
/// [`platform`]: htui_agent::ssh::probe::platform
/// [`probe_target`]: htui_agent::ssh::probe::probe_target
/// [`record_probe`]: htui_agent::docker::probe::record_probe
/// [`login_hints_for`]: htui_agent::ssh::probe::login_hints_for
async fn probe_one_ssh_target(
    args: &TargetProbeArgs,
    program: &htui_agent::ssh::host::SshProgram,
    helper: Option<&std::path::Path>,
    name: &mut String,
    login: &mut Vec<htui_agent::docker::probe::LoginHint>,
) -> Result<ProbedTarget, String> {
    use htui_agent::docker::probe::record_probe;
    use htui_agent::ssh::SshLocator;
    use htui_agent::ssh::host::SshHost;
    use htui_agent::ssh::probe::{login_hints_for, platform, probe_target};
    use htui_core::model::{
        NewRemoteBox, OsFamily, TargetBinding, TargetProbe, TargetProbeOutcome,
    };

    let TargetProbeArgs {
        backend,
        writer,
        here,
        target: id,
        ..
    } = args;
    let text = |err: StoreError| err.to_string();
    let mut target = writer.target(*id).await.map_err(text)?;
    name.clone_from(&target.name);
    // A failure reaching the remote before the probe ran: recorded on a bound target, only
    // answered on an unbound one.
    let failed = |target: htui_core::model::Target, why: String| async move {
        if target.box_id.is_none() {
            return Err(why);
        }
        writer
            .record_target_probe(&TargetProbe {
                target: target.id,
                at: Utc::now(),
                by: *here,
                outcome: TargetProbeOutcome::Failed { error: why.clone() },
            })
            .await
            .map_err(|err| unrecorded(Some(&why), &text(err)))?;
        Err(why)
    };
    // 1. The host: its failure is this box's, never recorded on the shared target.
    let host = SshHost::on_this_box(
        *here,
        writer.server_id(),
        program.clone(),
        helper.map(std::path::Path::to_path_buf),
    )
    .await?;
    let locator = match SshLocator::of(&target) {
        Ok(locator) => locator,
        Err(why) => return failed(target, why).await,
    };
    // 2. Bind an unbound target to a new remote box, named by the remote.
    let mut boxes = box_rows(writer).await.map_err(text)?;
    if target.box_id.is_none() {
        let unbound = TargetBinding {
            target: target.clone(),
            bound: None,
            host: None,
        };
        let remote = platform(&host, &unbound).await?;
        let attached = writer
            .bind_remote_box(NewRemoteBox {
                id: BoxId::new(),
                owner: *here,
                hostname: remote.hostname,
                os_family: OsFamily::Linux,
                target: *id,
            })
            .await;
        target = match attached {
            Ok(attached) => attached.target,
            Err(refused) => match writer.target(*id).await {
                Ok(reread) => bound_meanwhile(refused, reread).map_err(text)?,
                Err(_) => return Err(text(refused)),
            },
        };
        boxes = box_rows(writer).await.map_err(text)?;
    }
    // 3. The binding, the request, the probe and the record.
    let (bound, host_row) = target_place(&target, &boxes);
    let remote = bound
        .as_ref()
        .map(|row| row.id)
        .ok_or_else(|| htui_core::model::target_not_bound(&target.name))?;
    let binding = TargetBinding {
        target,
        bound,
        host: host_row,
    };
    let inputs = ProbeInputs::read(backend, remote).await?;
    let request = inputs.request(&binding);
    let outcome = probe_target(&host, &request).await;
    let (written, agents_written) =
        record_probe(writer, *here, &binding, &outcome, Utc::now(), |rows| {
            login_hints_for(std::path::Path::new("ssh"), &locator, rows, &inputs.agents)
        })
        .await
        .map(|summary| {
            *login = summary.login;
            (summary.target, summary.agents_written)
        })
        .map_err(|err| unrecorded(outcome.as_ref().err(), &text(err)))?;
    outcome?;
    let boxes = box_rows(writer).await.map_err(text)?;
    let (bound, host_row) = target_place(&written, &boxes);
    Ok(ProbedTarget {
        status: written.status(bound.as_ref(), host_row.as_ref()),
        agents_written,
    })
}

/// What a probe of an ssh or ssh_docker target reads before it runs (MOD-131 P12, M3 P43): the
/// stored spec overlay, the enabled registry rows, the bound box's rows, and a scratch directory
/// that lives as long as this does.
struct ProbeInputs {
    spec_overlay: Option<Value>,
    agents: Vec<Agent>,
    existing: Vec<AgentBox>,
    scratch: tempfile::TempDir,
}

impl ProbeInputs {
    /// The inputs of a probe of `bound`, the box the probe's rows name.
    async fn read(backend: &Backend, bound: BoxId) -> Result<Self, String> {
        let text = |err: StoreError| err.to_string();
        let settings = backend.app_settings().await.map_err(text)?;
        let agents = backend
            .agents()
            .await
            .map_err(text)?
            .into_iter()
            .map(|summary| summary.agent)
            .filter(|agent| agent.enabled)
            .collect();
        let existing = backend.agent_boxes(bound).await.map_err(text)?;
        let scratch = tempfile::tempdir()
            .map_err(|err| format!("the probe's scratch directory could not be made: {err}"))?;
        Ok(Self {
            spec_overlay: settings.get(box_probe::spec::SETTING_KEY).cloned(),
            agents,
            existing,
            scratch,
        })
    }

    /// The request of a probe of `binding`'s target, stamped now.
    fn request<'a>(
        &self,
        binding: &'a htui_core::model::TargetBinding,
    ) -> htui_agent::docker::probe::ProbeRequest<'a> {
        htui_agent::docker::probe::ProbeRequest {
            binding,
            spec_overlay: self.spec_overlay.clone(),
            agents: self.agents.clone(),
            existing: self.existing.clone(),
            scratch: self.scratch.path().to_path_buf(),
            now: Utc::now(),
        }
    }
}

/// The probe of an ssh_docker target from this box (MOD-131 M3 P43, D1): one probe answers once,
/// whichever box bound the target.
///
/// 1. The host: this box's ssh client and helper ([`SshHost::on_this_box`]). Its failure is this
///    box's, so it is answered and **never** written (M1 P12).
/// 2. An unbound target's remote is asked what it is ([`platform`]), then bound to a new machine
///    box named by its `uname -n` and a container box under it named by the target
///    ([`child_hostname`](crate::target_settings::child_hostname)), both owned by this box's
///    user (`bind_remote_container`). A refused locator or platform is answered and **not**
///    written while the target is unbound; on a bound target it is recorded as the probe's
///    failure, by this box. A bind refused because another box bound the target meanwhile goes
///    on against that box ([`bound_meanwhile`]).
/// 3. The probe ([`probe_target`]) of the container's image, with the machine under it.
/// 4. The record: the machine step's box probe first (`record_box_probe`: its tags, `docker`
///    among them, and tools), then the image step's with [`record_probe`] by this box, its login
///    hints the command a person types ([`login_hints_for`]). A failed probe is recorded as the
///    target's `Failed`, and the machine is not written.
///
/// [`SshHost::on_this_box`]: htui_agent::ssh::host::SshHost::on_this_box
/// [`platform`]: htui_agent::ssh::probe::platform
/// [`probe_target`]: htui_agent::ssh::docker_probe::probe_target
/// [`record_probe`]: htui_agent::docker::probe::record_probe
/// [`login_hints_for`]: htui_agent::ssh::docker_probe::login_hints_for
async fn probe_one_ssh_docker_target(
    args: &TargetProbeArgs,
    program: &htui_agent::ssh::host::SshProgram,
    helper: Option<&std::path::Path>,
    name: &mut String,
    login: &mut Vec<htui_agent::docker::probe::LoginHint>,
) -> Result<ProbedTarget, String> {
    use htui_agent::docker::probe::{ChildProbe, record_probe};
    use htui_agent::ssh::docker::SshDockerLocator;
    use htui_agent::ssh::docker_probe::{login_hints_for, probe_target};
    use htui_agent::ssh::host::SshHost;
    use htui_agent::ssh::probe::platform;
    use htui_core::model::{
        NewRemoteContainer, OsFamily, TargetBinding, TargetProbe, TargetProbeOutcome,
    };

    let TargetProbeArgs {
        backend,
        writer,
        here,
        target: id,
        ..
    } = args;
    let text = |err: StoreError| err.to_string();
    let mut target = writer.target(*id).await.map_err(text)?;
    name.clone_from(&target.name);
    // A failure reaching the remote before the probe ran: recorded on a bound target, only
    // answered on an unbound one.
    let failed = |target: htui_core::model::Target, why: String| async move {
        if target.box_id.is_none() {
            return Err(why);
        }
        writer
            .record_target_probe(&TargetProbe {
                target: target.id,
                at: Utc::now(),
                by: *here,
                outcome: TargetProbeOutcome::Failed { error: why.clone() },
            })
            .await
            .map_err(|err| unrecorded(Some(&why), &text(err)))?;
        Err(why)
    };
    // 1. The host: its failure is this box's, never recorded on the shared target.
    let host = SshHost::on_this_box(
        *here,
        writer.server_id(),
        program.clone(),
        helper.map(std::path::Path::to_path_buf),
    )
    .await?;
    let locator = match SshDockerLocator::of(&target) {
        Ok(locator) => locator,
        Err(why) => return failed(target, why).await,
    };
    // 2. Bind an unbound target to a new machine, named by the remote, and its container.
    let mut boxes = box_rows(writer).await.map_err(text)?;
    if target.box_id.is_none() {
        let unbound = TargetBinding {
            target: target.clone(),
            bound: None,
            host: None,
        };
        let remote = platform(&host, &unbound).await?;
        let attached = writer
            .bind_remote_container(NewRemoteContainer {
                machine: BoxId::new(),
                container: BoxId::new(),
                owner: *here,
                container_hostname: crate::target_settings::child_hostname(
                    &target.name,
                    &remote.hostname,
                ),
                hostname: remote.hostname,
                os_family: OsFamily::Linux,
                arch: remote.arch,
                target: *id,
            })
            .await;
        target = match attached {
            Ok(attached) => attached.target,
            Err(refused) => match writer.target(*id).await {
                Ok(reread) => bound_meanwhile(refused, reread).map_err(text)?,
                Err(_) => return Err(text(refused)),
            },
        };
        boxes = box_rows(writer).await.map_err(text)?;
    }
    // 3. The binding: the container, and the machine it runs on.
    let (bound, host_row) = target_place(&target, &boxes);
    let container = bound
        .as_ref()
        .map(|row| row.id)
        .ok_or_else(|| htui_core::model::target_not_bound(&target.name))?;
    let Some(machine) = bound.as_ref().and_then(|row| row.parent_box_id) else {
        let why = container_has_no_machine(&target.name);
        return failed(target, why).await;
    };
    let binding = TargetBinding {
        target,
        bound,
        host: host_row,
    };
    let inputs = ProbeInputs::read(backend, container).await?;
    let request = inputs.request(&binding);
    let outcome = probe_target(&host, &request, machine).await;
    // 4. The machine's box probe, then the image's record.
    if let Ok(probe) = &outcome {
        let probed = &probe.machine.report.probe;
        if probed.box_id == machine {
            writer
                .record_box_probe(probed)
                .await
                .map_err(|err| unrecorded(None, &text(err)))?;
        } else {
            tracing::warn!(
                target = %binding.target.name,
                box_id = %probed.box_id,
                "the machine step reported another box; its probe is not written"
            );
        }
    }
    let image: Result<ChildProbe, String> = outcome.map(|probe| probe.container);
    let (written, agents_written) =
        record_probe(writer, *here, &binding, &image, Utc::now(), |rows| {
            login_hints_for(
                std::path::Path::new("ssh"),
                &locator,
                binding.target.id,
                rows,
                &inputs.agents,
            )
        })
        .await
        .map(|summary| {
            *login = summary.login;
            (summary.target, summary.agents_written)
        })
        .map_err(|err| unrecorded(image.as_ref().err(), &text(err)))?;
    image?;
    let boxes = box_rows(writer).await.map_err(text)?;
    let (bound, host_row) = target_place(&written, &boxes);
    Ok(ProbedTarget {
        status: written.status(bound.as_ref(), host_row.as_ref()),
        agents_written,
    })
}

/// MOD-131 M3 P43: an ssh_docker target bound to a box that names no machine as its parent (a
/// row no `bind_remote_container` wrote).
fn container_has_no_machine(name: &str) -> String {
    format!(
        "target {name}: its container box names no machine it runs on; retire it and add it again"
    )
}

/// MOD-131 R1 (F3): a bind of an unbound ssh target was `refused`, and `reread` is the target
/// read again after it. Two boxes probing one unbound target at once both ask the remote and both
/// bind; the second is refused (`target_bound_elsewhere`). When the target is now bound, and not
/// retired, the probe goes on against that box: the target as read again. Otherwise the refusal.
fn bound_meanwhile(
    refused: StoreError,
    reread: htui_core::model::Target,
) -> Result<htui_core::model::Target, StoreError> {
    if reread.box_id.is_some() && reread.retired_at.is_none() {
        Ok(reread)
    } else {
        Err(refused)
    }
}

/// What a target probe answers when its record failed (MOD-44 R1 S-L5): the probe's own error
/// first when it failed (`probe`), the record's after it, so the real reason is not lost; the
/// record's alone when the probe answered.
fn unrecorded(probe: Option<&String>, record: &str) -> String {
    match probe {
        Some(probe) => format!("{probe} \u{b7} the probe was not recorded: {record}"),
        None => record.to_owned(),
    }
}

/// The enabled agents a probe just found `missing` whose launch declares where to install them
/// from (PRD D7): named on the status line, never installed.
fn installable(agents: &[htui_core::model::AgentSummary]) -> Vec<String> {
    agents
        .iter()
        .filter(|summary| summary.agent.enabled)
        .filter(|summary| {
            summary
                .on_box
                .as_ref()
                .and_then(ProbeSnapshot::from_row)
                .is_some_and(|snapshot| matches!(snapshot.status, ProbeStatus::Missing))
        })
        .filter(|summary| htui_agent::launch::declares_install(&summary.agent.launch))
        .map(|summary| summary.agent.name.clone())
        .collect()
}

/// Whether this box's row for an agent is worth re-probing (plan D55).
///
/// Four ways to be stale and one way to be fresh: no row at all, a row no probe ever stamped, a
/// stamp further back than [`PROBE_TTL`], or a registry row **edited since** the probe read it. A
/// stamp in the *future* — a clock that stepped backwards under an NTP correction or a suspended
/// laptop — is not stale: `to_std` refuses a negative age, and treating one as "very old" would
/// re-probe on every chat until the clock caught up.
///
/// The fourth is age's blind spot and D58 is what opened it. Since the driver spawns
/// `probe.resolved` whenever its rules pass, the recording is no longer a hint the chat may
/// improve on — it *is* the launch. A hand-edited `agent.launch` (different args, a new
/// `HTUI_TOOL_*`, another binary entirely) would then be ignored for up to a day while every chat
/// kept spawning what was recorded from the row as it used to be. The store stamps that edit in
/// `agent.updated_at`, and a probe never writes `agents`, so the comparison has no way to see its
/// own work: the two stamps meeting is the steady state, and only `agents` moving past
/// `agent_box` is an edit. Nothing is compared *inside* the two documents — a byte-for-byte
/// launch comparison would re-probe on a whitespace change and still miss a `PATH` that moved.
///
/// A re-probe is cheap and asynchronous (D55 spawns it beside the chat, never in front of it), so
/// the failure this errs towards is one extra tier-2 handshake, not a delayed conversation.
#[must_use]
pub fn needs_reprobe(agent: &Agent, on_box: Option<&AgentBox>, now: DateTime<Utc>) -> bool {
    let Some(probed_at) = on_box.and_then(|row| row.probed_at) else {
        return true;
    };
    if agent.updated_at > probed_at {
        return true;
    }
    now.signed_duration_since(probed_at)
        .to_std()
        .is_ok_and(|age| age > PROBE_TTL)
}

/// Which `(agent_id, box_id)` rows a re-probe is running for right now (blueprint H-9).
///
/// **One per [`AgentRuntime`], not one per chat**, which is the whole of the widening. The
/// per-chat guard — `ChatArgs.reprobe = None` when the staleness trigger already fired — stops one
/// chat asking twice, and two chats can still overlap: a second `ChatStart` arriving while the
/// first chat's re-probe is in flight sees a `probed_at` that has not moved yet, calls the row
/// fresh, spawns the same recording, fails the same way, and starts a second `probe_agent` for the
/// same row. Two tier-2 children and a last-write-wins on one `agent_box` row, bounded only by how
/// fast the user can click.
///
/// Benign — both writes carry the same verdict — but two adapters spawned to answer one question
/// is a cost with no reader, and the exclusion is cheaper than the second handshake. Held by value
/// so both triggers get the same set: the staleness one spawns into the runtime's `background`,
/// the D60 one runs inside a chat task that outlives the arm that built it.
#[derive(Clone, Default)]
struct ReprobeClaims(Arc<Mutex<HashSet<(AgentId, BoxId)>>>);

impl ReprobeClaims {
    /// Claims `key` for the caller, or `None` when a re-probe already holds it.
    fn claim(&self, key: (AgentId, BoxId)) -> Option<ReprobeClaim> {
        let claimed = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key);
        claimed.then(|| ReprobeClaim {
            claims: self.clone(),
            key,
        })
    }
}

/// A held [`ReprobeClaims`] entry, released by its `Drop`.
///
/// RAII rather than a release call at the end of `run_reprobe`, because the re-probe has an exit
/// that runs none of its own code: `AgentRuntime::shutdown` aborts the background tasks, and an
/// aborted task drops its future mid-await. A claim released only on the normal path would leak on
/// that one, and the leak would outlive the process's next chat rather than the process.
struct ReprobeClaim {
    claims: ReprobeClaims,
    key: (AgentId, BoxId),
}

impl Drop for ReprobeClaim {
    fn drop(&mut self) {
        self.claims
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

/// What a re-probe needs, whichever trigger asks for it.
///
/// Two triggers, one argument set: the staleness check at `AgentRuntime::start` (plan D55) and a
/// spawn failure inside [`run_chat`] (plan D60). They differ in *when* they fire and in nothing
/// else, so the struct is what keeps them from drifting into two slightly different re-probes.
///
/// A [`Writer`] and not a [`Backend`], for `ProbeArgs`'s reason: the loop replaces its `Backend`
/// wholesale when the server comes or goes, and this outlives the arm that built it.
/// The `Agent` and the `Option<AgentBox>` are cloned once per ACP chat start, whether or not a
/// re-probe ever runs: both triggers need them and neither knows at build time which will fire.
/// Two rows with a `JSONB` column each, on the arm that is already building a `SessionSpec` and a
/// driver — the loop is not what makes a chat start feel slow, and a lazier shape would mean
/// keeping the `Backend` alive to re-read the rows later, which is what `ProbeArgs`'s doc explains
/// this type exists to avoid.
#[derive(Clone)]
struct ReprobeArgs {
    writer: Writer,
    box_id: BoxId,
    agent: Agent,
    existing: Option<AgentBox>,
    cwd: std::path::PathBuf,
    /// Whose turn it is to probe this row (blueprint H-9): the runtime's set, not this chat's.
    claims: ReprobeClaims,
}

impl core::fmt::Debug for ReprobeArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ReprobeArgs")
            .field("writer", &self.writer.label())
            .field("agent", &self.agent.name)
            .field("existing", &self.existing.is_some())
            .finish()
    }
}

/// The `ChatStart` re-probe: tier 2 over one row, answering nobody (plan D55, plan D60).
///
/// **Tier 2 only.** Resolution is unavoidable — tier 2 has nothing to spawn without it — but the
/// `--version` children are skipped ([`ProbeEnv::without_versions`]), because what a lazy
/// re-probe is checking is whether the launch still *runs*, and three extra processes per chat to
/// re-read version strings that only the Settings tab renders is a cost with no reader.
///
/// Nothing here can fail the chat: it holds no chat channel, sends no reply, and a write that
/// fails is a `warn!` and nothing else. A `failed` verdict writes `enabled = false` and the
/// running conversation is untouched — the row it wrote is for the *next* chat.
///
/// **Not a task of its own.** The staleness trigger spawns it into the runtime's `background`
/// because the chat it belongs to is still going; the D60 trigger awaits it inline, because by
/// then the chat is over and its task has nothing left to do (blueprint P-7).
///
/// **One at a time per row** ([`ReprobeClaims`]). Both triggers arrive here, so this is the one
/// place that can see the overlap two chats create, and refusing is right for either of them: the
/// re-probe already in flight is asking the same question of the same box and will write the same
/// answer.
async fn run_reprobe(args: ReprobeArgs) {
    let ReprobeArgs {
        writer,
        box_id,
        agent,
        existing,
        cwd,
        claims,
    } = args;
    // Held for the whole probe and dropped with this future, aborted or not.
    let Some(_claim) = claims.claim((agent.id, box_id)) else {
        tracing::debug!(
            agent = %agent.name,
            "a re-probe for this row is already running; leaving it to that one"
        );
        return;
    };
    let ctx = ProbeContext {
        env: ProbeEnv::host(cwd).without_versions(),
        now: Utc::now(),
    };
    match probe_agent(
        &agent,
        box_id,
        existing.as_ref(),
        &ctx,
        &SpawnTier2::default(),
    )
    .await
    {
        ProbeOutcome::Row(row) => {
            if let Err(err) = writer.upsert_agent_box(&row).await {
                tracing::warn!(
                    agent = %agent.name,
                    %err,
                    "a stale agent_box row could not be refreshed"
                );
            }
        }
        // Plan D51 again, from the other trigger: a hand-written row the probe could not confirm
        // is left exactly as it is. `debug!`, not `info!` — nobody asked for this probe.
        ProbeOutcome::Kept { reason } => {
            tracing::debug!(agent = %agent.name, reason, "the re-probe left a row alone");
        }
    }
}

/// A `SetToolPaths` field refusal (MOD-66 D9): `Failed` with its own sentence, answered on the
/// arm.
fn refuse_tool_paths(message: String) -> Result<Served, StoreError> {
    Ok(Served::Reply(StoreReply::Failed {
        request: SET_TOOL_PATHS,
        message,
    }))
}

/// Everything a `SetToolPaths` task owns (MOD-66 D7). Reads go through a [`Backend`] clone
/// (`BoxProbeArgs`'s precedent: the reply carries the registry re-read), and the write through
/// the [`Writer`] taken at spawn. `claim` is the row's re-probe claim, **held to the end** and
/// released by its `Drop`, aborted or not (D8, H-10).
struct ToolPathsArgs {
    backend: Backend,
    writer: Writer,
    box_id: BoxId,
    agent: Agent,
    paths: BTreeMap<String, String>,
    env: ProbeEnv,
    frames: Frames,
    claim: ReprobeClaim,
}

impl core::fmt::Debug for ToolPathsArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ToolPathsArgs")
            .field("writer", &self.writer.label())
            .field("agent", &self.agent.name)
            .field("paths", &self.paths.len())
            .finish_non_exhaustive()
    }
}

/// First D9's `is_file` check of every path: a path that is not a file is the task's one answer,
/// `Failed` with the tool-naming sentence the arm's refusals use, and nothing is written.
///
/// Then one probe of one row over the requested map, written whatever it found (MOD-66 D9):
/// [`probe_snapshot`], never `probe_agent`, so D51's `Kept` cannot swallow the edit (B1). Exactly
/// one reply at the request's address: `AgentWritten { agents, ToolPaths { id, name, status } }`,
/// or `Failed { "set_tool_paths" }` when the write fails. A re-read that fails after an applied
/// write also answers `Failed` (`agent_settings::serve`'s known residue, B15).
///
/// `upsert_agent_box` applies `enabled AND NOT user_off`, so a row switched off on this box stays
/// off with no code here (MOD-23 D243).
async fn run_tool_paths(args: ToolPathsArgs) {
    let ToolPathsArgs {
        backend,
        writer,
        box_id,
        agent,
        paths,
        env,
        frames,
        claim,
    } = args;
    // D9's last check, here rather than on the arm: `metadata` on a hung mount would stall every
    // tab's store requests (review L1). `BTreeMap` order, so the first refusal is the same one
    // every time.
    for (tool, path) in &paths {
        if !htui_agent::probe::is_file(std::path::Path::new(path)).await {
            drop(claim);
            frames.reply(
                &frames.addr(),
                StoreReply::Failed {
                    request: SET_TOOL_PATHS,
                    message: format!("`{tool}`: `{path}` is not a file on this box"),
                },
            );
            return;
        }
    }
    let ctx = ProbeContext {
        env,
        now: Utc::now(),
    };
    let snapshot = probe_snapshot(&agent, &paths, &ctx, &SpawnTier2::default()).await;
    let row = agent_box_row(&agent, box_id, &snapshot, ctx.now);
    let reply = match writer.upsert_agent_box(&row).await {
        Err(err) => failed(SET_TOOL_PATHS, &err),
        Ok(_) => match backend.agents().await {
            Ok(agents) => {
                let name = agents
                    .iter()
                    .find(|summary| summary.agent.id == agent.id)
                    .map_or_else(|| agent.name.clone(), |summary| summary.agent.name.clone());
                StoreReply::AgentWritten {
                    agents,
                    outcome: AgentWrite::ToolPaths {
                        id: agent.id,
                        name,
                        status: snapshot.status,
                    },
                }
            }
            Err(err) => failed(SET_TOOL_PATHS, &err),
        },
    };
    // Before the answer: a request the reply prompts finds the row's claim free.
    drop(claim);
    frames.reply(&frames.addr(), reply);
}

/// The writer of a backend that can hold an `agent_box` row, or the refusal that names why not.
///
/// An offline backend hands out no writer (MOD-25), which this answers with
/// `REGISTRY_ON_SERVER_ONLY` (plan D52): the whole point of asking here is to hear that sentence
/// before the work rather than after it.
fn recording_writer(backend: &Backend) -> Result<Writer, StoreError> {
    let writer = backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(htui_store::REGISTRY_ON_SERVER_ONLY.to_owned()))?;
    Ok(writer)
}

/// This box's id, or the refusal that says it has never been registered.
async fn registered_box(backend: &Backend) -> Result<BoxId, StoreError> {
    Ok(backend
        .box_info()
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "box",
            id: "this box is not registered".to_owned(),
        })?
        .box_id)
}

/// One registry row with this box's `agent_box` for it, or a `NotFound` naming the id.
async fn row_for(
    backend: &Backend,
    agent_id: AgentId,
) -> Result<htui_core::model::AgentSummary, StoreError> {
    backend
        .agents()
        .await?
        .into_iter()
        .find(|summary| summary.agent.id == agent_id)
        .ok_or_else(|| StoreError::NotFound {
            entity: "agent",
            id: agent_id.to_string(),
        })
}

/// `Ok` when the row says where its adapter comes from (MOD-20 D12).
///
/// Read off the document the loop already holds, so `Settings > i` on a `NodePackage`-served row
/// costs no request at all. A `launch` that does not parse declares nothing, source included —
/// the pre-flight reaches the same conclusion from the same document, and this is its sentence.
fn declares_a_source(agent: &Agent) -> Result<(), StoreError> {
    // MOD-7 blueprint F-E: the one reading the Settings section and the box probe share.
    if htui_agent::launch::declares_install(&agent.launch) {
        return Ok(());
    }
    Err(StoreError::Backend(
        PlanError::NoSource {
            agent: agent.name.clone(),
        }
        .to_string(),
    ))
}

/// Everything the pre-flight task owns (MOD-20 D18).
///
/// The [`InstallConfig`] rather than an [`Installer`]: the clients are built inside
/// [`run_plan`], so a client that cannot be built is a frame at this request's address rather
/// than a panic on the worker loop (blueprint P-13).
struct PlanArgs {
    config: InstallConfig,
    agent: Agent,
    cwd: std::path::PathBuf,
    frames: Frames,
}

impl core::fmt::Debug for PlanArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PlanArgs")
            .field("registry_base", &self.config.registry_base)
            .field("agent", &self.agent.name)
            .finish_non_exhaustive()
    }
}

/// Everything the install task owns (MOD-20 D18).
///
/// A [`Writer`] and not a [`Backend`], for [`ProbeArgs`]'s reason: the loop replaces its one
/// `Backend` wholesale when the server comes or goes, and this outlives the arm that built it.
struct InstallArgs {
    config: InstallConfig,
    plan: Box<InstallPlan>,
    writer: Writer,
    box_id: BoxId,
    agent: Agent,
    existing: Option<AgentBox>,
    cwd: std::path::PathBuf,
    cancel: CancellationToken,
    frames: Frames,
}

impl core::fmt::Debug for InstallArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("InstallArgs")
            .field("writer", &self.writer.label())
            .field("agent", &self.agent.name)
            .field("registry_id", &self.plan.registry_id)
            .field("version", &self.plan.version)
            .finish_non_exhaustive()
    }
}

/// The pre-flight, in its own task: one registry read, one `HEAD`, no archive byte (MOD-20 D13).
///
/// A plain `async fn` over an owned argument struct, like [`run_chat`]: production spawns it and a
/// harness can poll it, and neither has to know which.
///
/// Three shapes of answer, because the section renders three things. A plan is a consent pane. A
/// network failure is the by-hand steps, which is the one failure the user can route around
/// (MOD-20 D20). Everything else is a sentence on the status line, addressed as an ordinary
/// request failure — a refusal is not an install stream that has begun.
async fn run_plan(args: PlanArgs, cancel: CancellationToken) {
    let PlanArgs {
        config,
        agent,
        cwd,
        frames,
    } = args;
    let addr = frames.addr();

    // Here and not on the loop: `Client::build` can fail, and a failure inside a `select!` arm
    // would be a panic that takes the worker with it (blueprint P-13).
    let installer = match Installer::new(config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let env = config.apply_to(ProbeEnv::host(cwd));

    let planned = tokio::select! {
        // The pre-flight has no cancellation of its own — it is one `GET` and one `HEAD`, both
        // already bounded by the registry timeout — so `x` during it is served here, by dropping
        // the future.
        () = cancel.cancelled() => {
            frames.reply(&addr, StoreReply::Install(InstallFrame::Cancelled));
            return;
        }
        planned = plan_install(&installer, &agent, &env, Utc::now()) => planned,
    };

    let reply = match planned {
        Ok(plan) => StoreReply::Install(InstallFrame::Plan(Box::new(plan))),
        Err(PlanError::Network { message, manual }) => StoreReply::Install(InstallFrame::Failed {
            message,
            manual: Some(manual),
        }),
        Err(err) => StoreReply::Failed {
            request: "install_plan",
            message: err.to_string(),
        },
    };
    frames.reply(&addr, reply);
}

/// The confirmed install, in its own task: fetch, verify, unpack, promote, re-probe (MOD-20 D16).
///
/// Every frame goes to the `InstallConfirm`'s own address, which is what makes one request many
/// replies (plan D18) and what `App::is_fresh` passes until the section confirms another install.
///
/// **The row is written before the terminal frame.** The section issues a
/// [`StoreRequest::Agents`] the moment it sees [`InstallFrame::Done`], and a read that overtook
/// the write would show the box as it was before the install — the one ordering this task is
/// responsible for. A write that fails is a failure *of the install*: the tree is on disk and
/// nothing records it, which is exactly what the user needs to be told.
///
/// The status is never this task's. `R-AGT-6`: whatever the pipeline achieved, what the row says
/// is what `probe_agent` decided, and the outcome carries it through unread.
async fn run_install(args: InstallArgs) {
    let InstallArgs {
        config,
        plan,
        writer,
        box_id,
        agent,
        existing,
        cwd,
        cancel,
        frames,
    } = args;
    let addr = frames.addr();

    let installer = match Installer::new(config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let ctx = ProbeContext {
        env: config.apply_to(ProbeEnv::host(cwd)),
        now: Utc::now(),
    };
    let tier2 = SpawnTier2::default();
    let job = InstallJob {
        plan: &plan,
        agent: &agent,
        box_id,
        existing: existing.as_ref(),
        ctx: &ctx,
        tier2: &tier2,
    };
    let mut progress = |frame: InstallProgress| {
        frames.reply(
            &addr,
            StoreReply::Install(InstallFrame::Progress {
                phase: frame.phase,
                done: frame.done,
                total: frame.total,
            }),
        );
    };

    let reply = match install(&installer, job, &mut progress, &cancel).await {
        Ok(outcome) => {
            // Plan D51 travels through untouched: a `Kept` is a hand-written row the probe could
            // not confirm, and writing anything for it would be the installer overruling the user.
            let row = match &outcome {
                InstallOutcome::Installed { row, .. } => Some(row.clone()),
                InstallOutcome::Failed {
                    probe: ProbeOutcome::Row(row),
                    ..
                } => Some(row.clone()),
                InstallOutcome::Failed { .. } => None,
            };
            match row {
                Some(row) => match writer.upsert_agent_box(&row).await {
                    Ok(()) => StoreReply::Install(InstallFrame::Done(Box::new(outcome))),
                    Err(err) => StoreReply::Install(InstallFrame::Failed {
                        message: err.to_string(),
                        manual: None,
                    }),
                },
                None => StoreReply::Install(InstallFrame::Done(Box::new(outcome))),
            }
        }
        Err(InstallError::Cancelled) => StoreReply::Install(InstallFrame::Cancelled),
        Err(InstallError::Network { message, manual }) => {
            StoreReply::Install(InstallFrame::Failed {
                message,
                manual: Some(manual),
            })
        }
        Err(err) => StoreReply::Install(InstallFrame::Failed {
            message: err.to_string(),
            manual: None,
        }),
    };
    frames.reply(&addr, reply);
}

/// What a target install's arm has checked and the task goes on with (MOD-131 M4 P58).
struct TargetInstallStart {
    config: InstallConfig,
    /// Taken at the arm: the plan task reads the target and the boxes through it, the install
    /// task also records the re-probe.
    writer: Writer,
    /// This box: the re-probe's prober and the host the install runs from.
    here: BoxId,
    /// The target as the arm read it: ssh or ssh_docker, bound, not retired.
    target: htui_core::model::Target,
}

/// Everything a target pre-flight's task owns (MOD-131 M4 P58).
struct TargetPlanArgs {
    start: TargetInstallStart,
    agent: Agent,
    program: TargetProgram,
    /// This box's working directory: the registry cache's root is this box's (A1).
    cwd: std::path::PathBuf,
    frames: Frames,
}

/// Everything a target install's task owns (MOD-131 M4 P58, P59).
struct TargetInstallArgs {
    /// Read by the re-probe, as a `ProbeTarget`'s is.
    backend: Backend,
    start: TargetInstallStart,
    plan: Box<htui_agent::install::target::TargetInstallPlan>,
    agent: Agent,
    program: TargetProgram,
    cancel: CancellationToken,
    frames: Frames,
}

/// The ssh client and the helper of an ssh or ssh_docker target's program.
fn ssh_parts(
    program: &TargetProgram,
) -> Option<(&htui_agent::ssh::host::SshProgram, Option<&std::path::Path>)> {
    match program {
        TargetProgram::Ssh { program, helper } | TargetProgram::SshDocker { program, helper } => {
            Some((program, helper.as_deref()))
        }
        TargetProgram::Docker(_) => None,
    }
}

/// `target`'s binding as stored now: its bound box and the machine that box runs on.
async fn target_binding(
    writer: &Writer,
    id: htui_core::model::TargetId,
) -> Result<htui_core::model::TargetBinding, String> {
    let text = |err: StoreError| err.to_string();
    let target = writer.target(id).await.map_err(text)?;
    let boxes = box_rows(writer).await.map_err(text)?;
    let (bound, host) = target_place(&target, &boxes);
    Ok(htui_core::model::TargetBinding {
        target,
        bound,
        host,
    })
}

/// The registry entry a row installs from (`discovery.install.id`), or MOD-20's `NoSource`.
fn registry_entry(agent: &Agent) -> Result<String, PlanError> {
    serde_json::from_value::<AgentLaunch>(agent.launch.clone())
        .ok()
        .and_then(|launch| launch.discovery)
        .and_then(|discovery| discovery.install)
        .map(|install| install.id)
        .ok_or_else(|| PlanError::NoSource {
            agent: agent.name.clone(),
        })
}

/// This box's ssh host for an install on a target: its failure (no ssh client, not Linux, no
/// helper) is this box's, never the target's, so it is never written (MOD-131 P12).
async fn install_host(
    start: &TargetInstallStart,
    program: &TargetProgram,
) -> Result<htui_agent::ssh::host::SshHost, String> {
    let (program, helper) = ssh_parts(program).ok_or_else(|| {
        htui_agent::install::target::target_install_kind_refused(
            &start.target.name,
            start.target.kind,
        )
    })?;
    htui_agent::ssh::host::SshHost::on_this_box(
        start.here,
        start.writer.server_id(),
        program.clone(),
        helper.map(std::path::Path::to_path_buf),
    )
    .await
}

/// A target pre-flight, in its own task (MOD-131 M4 P58): this box's ssh host, the target's
/// install site and its root's facts (the verb's `Facts`), then MOD-20's steps 2–7 over them
/// ([`plan_from`](htui_agent::install::plan_from)) with the registry cache under this box's
/// root (A1). No archive byte.
///
/// [`run_plan`]'s three shapes of answer: a plan is a consent pane
/// ([`InstallFrame::TargetPlan`]), a network failure carries the by-hand steps, and every other
/// failure (the host's, the site's, the plan's) is an ordinary request failure. `x` drops the
/// future; a site dropped open removes its install container from a spawned task.
async fn run_target_install_plan(args: TargetPlanArgs, cancel: CancellationToken) {
    let TargetPlanArgs {
        start,
        agent,
        program,
        cwd,
        frames,
    } = args;
    let addr = frames.addr();

    let installer = match Installer::new(start.config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let planned = tokio::select! {
        () = cancel.cancelled() => {
            frames.reply(&addr, StoreReply::Install(InstallFrame::Cancelled));
            return;
        }
        planned = plan_on_target(&installer, &start, &agent, &program, cwd) => planned,
    };
    let reply = match planned {
        Ok(plan) => StoreReply::Install(InstallFrame::TargetPlan(Box::new(plan))),
        Err(reply) => *reply,
    };
    frames.reply(&addr, reply);
}

/// [`run_target_install_plan`]'s work: the plan, or the reply that says why there is none.
async fn plan_on_target(
    installer: &Installer,
    start: &TargetInstallStart,
    agent: &Agent,
    program: &TargetProgram,
    cwd: std::path::PathBuf,
) -> Result<htui_agent::install::target::TargetInstallPlan, Box<StoreReply>> {
    let refused = |message: String| {
        Box::new(StoreReply::Failed {
            request: "target_install_plan",
            message,
        })
    };
    // A1: the registry cache is this box's, under this box's root.
    let cache_root = htui_agent::probe::install_root(&start.config.apply_to(ProbeEnv::host(cwd)))
        .ok_or_else(|| {
        refused(
            PlanError::NoRoot {
                var: htui_agent::probe::INSTALL_ROOT_VAR,
            }
            .to_string(),
        )
    })?;
    let id = registry_entry(agent).map_err(|err| refused(err.to_string()))?;
    let binding = target_binding(&start.writer, start.target.id)
        .await
        .map_err(refused)?;
    let host = install_host(start, program).await.map_err(refused)?;
    let scratch = tempfile::tempdir().map_err(|err| {
        refused(format!(
            "the install's scratch directory could not be made: {err}"
        ))
    })?;
    let site = htui_agent::ssh::install::open(&host, &binding, &id, scratch.path())
        .await
        .map_err(refused)?;
    // The site's part is done once its facts are read: an ssh_docker site's install container
    // is removed before the registry is read, never kept alive through the registry calls.
    let place = site.place().to_owned();
    let facts = site.facts().clone();
    site.close().await;
    let planned =
        htui_agent::install::plan_from(installer, agent, &facts, &cache_root, Utc::now()).await;
    match planned {
        Ok(plan) => Ok(htui_agent::install::target::TargetInstallPlan {
            target: binding.target.id,
            target_name: binding.target.name,
            place,
            home: facts.home,
            plan,
        }),
        Err(PlanError::Network { message, manual }) => {
            Err(Box::new(StoreReply::Install(InstallFrame::Failed {
                message,
                manual: Some(manual),
            })))
        }
        Err(err) => Err(refused(err.to_string())),
    }
}

/// A confirmed target install, in its own task (MOD-131 M4 P58, P59): this box's host, the
/// install site, P51's steps ([`install_through`](htui_agent::install::target::install_through):
/// download and verify here, upload, the verb there), the site closed, then the target's
/// **whole** re-probe, exactly `ProbeTarget`'s body, whose rows and record (by this box) are the
/// only writes. The verdict is the agent's row on the bound box read back (`R-AGT-6`); the
/// remote pipeline's own probe only decided keep or roll back.
///
/// Every frame goes to the request's own address, and every [`InstallFrame::Failed`] names the
/// target (`on <target>: …`). Cancel is observed through the download and the upload; once the
/// verb runs it finishes. A failure before the verb started (the host, the site, the download,
/// the upload) re-probes nothing: nothing reached the target's install root. Once the verb
/// started, the target may have changed whatever it answered (a `Failed` answer, a timeout, a
/// lost connection or report), so the re-probe runs as after a success, and the request ends
/// after it was recorded: [`InstallFrame::TargetDone`] with the verb's report, or
/// [`InstallFrame::Failed`] with the failure and the re-probe's verdict ([`after_the_verb`]),
/// since there is no report for `TargetDone` to carry.
async fn run_target_install(args: TargetInstallArgs) {
    use htui_agent::install::target::{
        TargetInstallDone, TargetInstallFailure, TargetInstallJob, install_through,
    };

    let TargetInstallArgs {
        backend,
        start,
        plan,
        agent,
        program,
        cancel,
        frames,
    } = args;
    let addr = frames.addr();
    let failed = |message: String| {
        StoreReply::Install(InstallFrame::Failed {
            message: on_target(&start.target.name, &message),
            manual: None,
        })
    };

    let installer = match Installer::new(start.config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(&addr, failed(err.to_string()));
            return;
        }
    };
    let mut progress = |frame: InstallProgress| {
        frames.reply(
            &addr,
            StoreReply::Install(InstallFrame::Progress {
                phase: frame.phase,
                done: frame.done,
                total: frame.total,
            }),
        );
    };

    let not_started = |error| TargetInstallFailure {
        verb_started: false,
        error,
    };
    let remote = tokio::select! {
        () = cancel.cancelled() => Err(not_started(InstallError::Cancelled)),
        prepared = prepare_target_install(&backend, &start, &plan, &agent, &program) => {
            match prepared {
                Err(message) => Err(not_started(InstallError::Transport { message })),
                Ok((site, scratch, existing)) => {
                    let job = TargetInstallJob {
                        plan: &plan,
                        agent: &agent,
                        box_id: existing.0,
                        existing: existing.1.as_ref(),
                    };
                    let outcome = install_through(
                        site.site(),
                        &installer,
                        job,
                        scratch.path(),
                        &mut progress,
                        &cancel,
                    )
                    .await;
                    site.close().await;
                    outcome
                }
            }
        }
    };
    // Once the verb started, its failure waits for the re-probe; before, it ends the request.
    let remote = match remote {
        Ok(remote) => Ok(remote),
        Err(TargetInstallFailure {
            verb_started: true,
            error,
        }) => Err(error.to_string()),
        Err(TargetInstallFailure {
            error: InstallError::Cancelled,
            ..
        }) => {
            frames.reply(&addr, StoreReply::Install(InstallFrame::Cancelled));
            return;
        }
        Err(TargetInstallFailure {
            error: InstallError::Network { message, manual },
            ..
        }) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: on_target(&start.target.name, &message),
                    manual: Some(manual),
                }),
            );
            return;
        }
        Err(TargetInstallFailure { error, .. }) => {
            frames.reply(&addr, failed(error.to_string()));
            return;
        }
    };

    // P59: the whole target probe, as `ProbeTarget` runs it, its frames this request's.
    progress(InstallProgress {
        phase: htui_agent::install::InstallPhase::Probing,
        done: 0,
        total: None,
    });
    let probe = TargetProbeArgs {
        backend: backend.clone(),
        writer: start.writer.clone(),
        here: start.here,
        target: start.target.id,
        program,
        frames: Frames::new(frames.tx.clone(), addr.clone()),
    };
    let mut name = start.target.name.clone();
    let mut login = Vec::new();
    let probed = match ssh_parts(&probe.program) {
        Some((ssh, helper)) if matches!(probe.program, TargetProgram::SshDocker { .. }) => {
            probe_one_ssh_docker_target(&probe, ssh, helper, &mut name, &mut login).await
        }
        Some((ssh, helper)) => {
            probe_one_ssh_target(&probe, ssh, helper, &mut name, &mut login).await
        }
        None => Err(htui_agent::install::target::target_install_kind_refused(
            &start.target.name,
            start.target.kind,
        )),
    };
    let verdict = match probed {
        Ok(_) => installed_status(&backend, &start.writer, start.target.id, agent.id).await,
        Err(why) => Err(why),
    };
    let reply = match remote {
        Ok(remote) => InstallFrame::TargetDone(Box::new(TargetInstallDone {
            target: start.target.id,
            target_name: name,
            agent_name: agent.name.clone(),
            remote,
            verdict,
        })),
        Err(why) => InstallFrame::Failed {
            message: after_the_verb(&on_target(&name, &why), &agent.name, &verdict),
            manual: None,
        },
    };
    frames.reply(&addr, StoreReply::Install(reply));
}

/// A target install's failure as its request's [`InstallFrame::Failed`] says it (MOD-131 M4
/// P59): `on <target>: <why>`.
fn on_target(target: &str, why: &str) -> String {
    format!("on {}: {why}", htui_agent::docker::escape_controls(target))
}

/// A failure once the verb had started, followed by the re-probe's verdict on `agent` (R-AGT-6):
/// what the target holds now is the probe's to say, never the failure's.
fn after_the_verb(
    failure: &str,
    agent: &str,
    verdict: &Result<Option<ProbeStatus>, String>,
) -> String {
    let escape = htui_agent::docker::escape_controls;
    match verdict {
        Ok(Some(status)) => format!(
            "{failure} \u{b7} the re-probe reads {} {}",
            escape(agent),
            status.as_str()
        ),
        Ok(None) => format!("{failure} \u{b7} the re-probe wrote no row for it"),
        Err(why) => format!("{failure} \u{b7} the re-probe failed: {}", escape(why)),
    }
}

/// The install site of a confirmed target install, the scratch directory its files go through,
/// and the bound box with its stored row for the agent (the verb's probe honours a `manual`
/// source). A failure is the sentence: nothing was sent.
async fn prepare_target_install(
    backend: &Backend,
    start: &TargetInstallStart,
    plan: &htui_agent::install::target::TargetInstallPlan,
    agent: &Agent,
    program: &TargetProgram,
) -> Result<
    (
        htui_agent::ssh::install::InstallSite,
        tempfile::TempDir,
        (BoxId, Option<AgentBox>),
    ),
    String,
> {
    let text = |err: StoreError| err.to_string();
    let binding = target_binding(&start.writer, start.target.id).await?;
    let bound = binding
        .target
        .box_id
        .ok_or_else(|| htui_core::model::target_not_bound(&binding.target.name))?;
    let existing = backend
        .agent_boxes(bound)
        .await
        .map_err(text)?
        .into_iter()
        .find(|row| row.agent_id == agent.id);
    let host = install_host(start, program).await?;
    let scratch = tempfile::tempdir()
        .map_err(|err| format!("the install's scratch directory could not be made: {err}"))?;
    let site =
        htui_agent::ssh::install::open(&host, &binding, &plan.plan.registry_id, scratch.path())
            .await?;
    Ok((site, scratch, (bound, existing)))
}

/// The agent's status on `target`'s bound box as the re-probe recorded it: `None` when it wrote
/// no row (or one with no status) for the agent (MOD-131 M4 P59).
async fn installed_status(
    backend: &Backend,
    writer: &Writer,
    target: htui_core::model::TargetId,
    agent: AgentId,
) -> Result<Option<ProbeStatus>, String> {
    let text = |err: StoreError| err.to_string();
    let target = writer.target(target).await.map_err(text)?;
    let Some(bound) = target.box_id else {
        return Err(htui_core::model::target_not_bound(&target.name));
    };
    Ok(backend
        .agent_boxes(bound)
        .await
        .map_err(text)?
        .into_iter()
        .find(|row| row.agent_id == agent)
        .and_then(|row| row.probe?.get("status").cloned())
        .and_then(|status| serde_json::from_value::<ProbeStatus>(status).ok()))
}

/// Everything the tool pre-flight task owns (MOD-179 D11).
///
/// A [`Backend`] clone, for [`BoxProbeArgs`]'s reason: the effective spec is read from the stored
/// `box_probe_spec` in the task, not on the loop.
struct ToolPlanArgs {
    config: InstallConfig,
    backend: Backend,
    key: String,
    entry: ToolEntry,
    env: ProbeEnv,
    /// The runtime's latest-version cache, which a plan's own read seeds (MOD-179 M2-D2).
    cache: ToolLatestCache,
    frames: Frames,
}

impl core::fmt::Debug for ToolPlanArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ToolPlanArgs")
            .field("key", &self.key)
            .field("env", &self.env)
            .finish_non_exhaustive()
    }
}

/// Everything the tool install task owns (MOD-179 D11).
///
/// The [`Writer`] taken at spawn records the re-probe; the [`Backend`] clone only reads the
/// stored spec, as [`BoxProbeArgs`]'s does.
struct ToolInstallArgs {
    config: InstallConfig,
    backend: Backend,
    plan: Box<ToolPlan>,
    entry: ToolEntry,
    writer: Writer,
    box_id: BoxId,
    env: ProbeEnv,
    hardware: Arc<dyn HardwareSource>,
    cancel: CancellationToken,
    frames: Frames,
}

impl core::fmt::Debug for ToolInstallArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ToolInstallArgs")
            .field("writer", &self.writer.label())
            .field("key", &self.plan.key)
            .field("latest", &self.plan.latest)
            .field("env", &self.env)
            .finish_non_exhaustive()
    }
}

/// The box's effective probe spec, as [`run_box_probe`] computes it (MOD-179 D4): the seed under
/// the stored `box_probe_spec` overlay.
async fn effective_spec(backend: &Backend) -> Result<box_probe::spec::EffectiveSpec, StoreError> {
    let settings = backend.app_settings().await?;
    Ok(box_probe::spec::effective(
        box_probe::spec::seed(),
        settings.get(box_probe::spec::SETTING_KEY),
    ))
}

/// The tool pre-flight, in its own task (MOD-179 D7–D9): the latest read and, on an archive
/// route, one checksums `GET` and one `HEAD`.
///
/// [`run_plan`]'s three shapes of answer: a plan is a consent pane, a network failure carries
/// the by-hand steps, and every other refusal is an ordinary request failure.
async fn run_tool_plan(args: ToolPlanArgs, cancel: CancellationToken) {
    let ToolPlanArgs {
        config,
        backend,
        key,
        entry,
        env,
        cache,
        frames,
    } = args;
    let addr = frames.addr();

    let installer = match Installer::new(config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let spec = match effective_spec(&backend).await {
        Ok(spec) => spec,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Failed {
                    request: "tool_install_plan",
                    message: err.to_string(),
                },
            );
            return;
        }
    };
    let env = config.apply_to(env);
    let request = ToolPlanRequest {
        key: &key,
        entry: &entry,
        spec: &spec,
        env: &env,
        now: Utc::now(),
    };

    let planned = tokio::select! {
        // As in `run_plan`: the pre-flight's requests are bounded by the short client, and `x`
        // during them is served by dropping the future.
        () = cancel.cancelled() => {
            frames.reply(&addr, StoreReply::Install(InstallFrame::Cancelled));
            return;
        }
        planned = plan_tool_install(&installer, request) => planned,
    };

    let reply = match planned {
        Ok(plan) => {
            // The same read, at the same moment, as a `ToolVersions` would make (M2-D2): the
            // re-read after the install's `ToolDone` is answered from here.
            lock_tool_latest(&cache).insert(
                plan.key.clone(),
                ToolLatest {
                    key: plan.key.clone(),
                    probe: plan.probe.clone(),
                    latest: Ok(plan.latest.clone()),
                    read_at: Utc::now(),
                },
            );
            StoreReply::Install(InstallFrame::ToolPlan(Box::new(plan)))
        }
        Err(PlanError::Network { message, manual }) => StoreReply::Install(InstallFrame::Failed {
            message,
            manual: Some(manual),
        }),
        Err(err) => StoreReply::Failed {
            request: "tool_install_plan",
            message: err.to_string(),
        },
    };
    frames.reply(&addr, reply);
}

/// Everything a [`StoreRequest::ToolVersions`] task owns (MOD-179 M2-D2).
struct ToolVersionsArgs {
    config: InstallConfig,
    /// Every seed key with its entry, in seed order: where each read key's probe comes from.
    entries: Vec<(String, ToolEntry)>,
    /// The keys to read, and the right to land them.
    read: ToolRead,
}

impl core::fmt::Debug for ToolVersionsArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ToolVersionsArgs")
            .field("keys", &self.read.keys)
            .finish_non_exhaustive()
    }
}

/// Lowers [`AgentRuntime`]'s catalogue update flag when dropped (MOD-117 M1 D12): when the task
/// that holds it ends, panics (`answering` drops the task before its last word) or is aborted.
struct CatalogueUpdateRunning(Arc<AtomicBool>);

impl Drop for CatalogueUpdateRunning {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The catalogue update, in its own task (MOD-117 M1 D12): T3's
/// [`update_component_catalogue`](htui_agent::install::component_catalogue::update_component_catalogue)
/// over `writer`, answered once at the request's address. A store `Constraint` is its sentence,
/// bare (B-11). The flag is lowered before the answer, so an update the answer prompts is
/// accepted.
async fn run_catalogue_update(
    config: InstallConfig,
    writer: Writer,
    frames: Frames,
    running: CatalogueUpdateRunning,
) {
    let reply = match Installer::new(config) {
        Ok(installer) => {
            match htui_agent::install::component_catalogue::update_component_catalogue(
                &installer, &writer,
            )
            .await
            {
                Ok(report) => StoreReply::ComponentCatalogueUpdated(Box::new(report)),
                Err(StoreError::Constraint(sentence)) => StoreReply::Failed {
                    request: component_kind_settings::UPDATE_NAME,
                    message: sentence,
                },
                Err(err) => failed(component_kind_settings::UPDATE_NAME, &err),
            }
        }
        Err(err) => StoreReply::Failed {
            request: component_kind_settings::UPDATE_NAME,
            message: err.to_string(),
        },
    };
    drop(running);
    frames.to_stream(reply);
}

/// The latest-version read, in its own task (MOD-179 M2-D2): one read per key of `read`,
/// concurrently, each stored in the cache, then one [`StoreReply::ToolVersions`] for every
/// request that no longer waits on any read (review L1).
///
/// A read that fails is an `Err` row, never a failed request: the view says which tool and why.
/// An installer that cannot be built fails every row read with its own message.
async fn run_tool_versions(args: ToolVersionsArgs) {
    let ToolVersionsArgs {
        config,
        entries,
        mut read,
    } = args;
    let stale = &read.keys;

    let latest: Vec<(String, Result<String, String>)> = match Installer::new(config) {
        Ok(installer) => {
            let installer = &installer;
            futures::future::join_all(entries.iter().filter(|(key, _)| stale.contains(key)).map(
                |(key, entry)| async move {
                    let latest = htui_agent::install::tool::latest::read(installer, &entry.latest)
                        .await
                        .map(|latest| latest.version);
                    (key.clone(), latest)
                },
            ))
            .await
        }
        Err(err) => {
            let message = err.to_string();
            stale
                .iter()
                .map(|key| (key.clone(), Err(message.clone())))
                .collect()
        }
    };

    let read_at = Utc::now();
    let rows = latest
        .into_iter()
        .map(|(key, latest)| {
            let probe = entries
                .iter()
                .find(|(entry_key, _)| *entry_key == key)
                .map_or_else(|| key.clone(), |(_, entry)| entry.probe.clone());
            ToolLatest {
                key,
                probe,
                latest,
                read_at,
            }
        })
        .collect();
    read.land(rows, read_at);
}

/// Where a [`StoreRequest::ToolVersions`] at `addr` stands (MOD-179 M2-D2, review L1), decided
/// under one lock of `reads` (and, inside it, of `cache`), so a read cannot land between the
/// look at the cache and the look at what is in flight.
///
/// A key is stale when `refresh` is set or its cache entry is not [`fresh`] at `now`. No stale
/// key: the rows, at once. Otherwise the request waits on every stale key; the ones nobody reads
/// yet are marked in flight and handed back as a [`ToolRead`], the rest are joined.
fn ask_tool_versions(
    reads: &ToolReadsShared,
    cache: &ToolLatestCache,
    replies: &mpsc::UnboundedSender<ReplyEnvelope>,
    addr: ReplyAddr,
    entries: &[(String, ToolEntry)],
    refresh: bool,
    now: DateTime<Utc>,
) -> ToolAsk {
    let mut in_flight = lock_tool_reads(reads);
    let stale: BTreeSet<String> = {
        let cached = lock_tool_latest(cache);
        let stale: BTreeSet<String> = entries
            .iter()
            .filter(|(key, _)| refresh || !cached.get(key).is_some_and(|row| fresh(row, now)))
            .map(|(key, _)| key.clone())
            .collect();
        if stale.is_empty() {
            return ToolAsk::Cached(tool_rows(entries, &cached, now));
        }
        stale
    };
    let unread: BTreeSet<String> = stale.difference(&in_flight.reading).cloned().collect();
    in_flight.waiting.push(ToolWaiter {
        addr,
        entries: entries.to_vec(),
        keys: stale,
    });
    if unread.is_empty() {
        return ToolAsk::Joined;
    }
    in_flight.reading.extend(unread.iter().cloned());
    ToolAsk::Read(ToolRead {
        keys: unread,
        reads: Arc::clone(reads),
        cache: Arc::clone(cache),
        tx: replies.clone(),
        landed: false,
    })
}

impl ToolRead {
    /// Stores `rows` (one per key of this read) in the cache, frees the keys, and answers every
    /// request that waits on no read any more with its rows off the cache.
    ///
    /// `&mut self`, not `self`: a panic in here unwinds through this frame's locks first, so the
    /// drop that follows finds them free.
    fn land(&mut self, rows: Vec<ToolLatest>, read_at: DateTime<Utc>) {
        let answers: Vec<(ReplyAddr, Vec<ToolLatest>)> = {
            let mut in_flight = lock_tool_reads(&self.reads);
            let mut cached = lock_tool_latest(&self.cache);
            for row in rows {
                cached.insert(row.key.clone(), row);
            }
            let keys = &self.keys;
            in_flight.reading.retain(|key| !keys.contains(key));
            let mut answers = Vec::new();
            in_flight.waiting.retain_mut(|waiter| {
                waiter.keys.retain(|key| !keys.contains(key));
                if !waiter.keys.is_empty() {
                    return true;
                }
                answers.push((
                    waiter.addr.clone(),
                    tool_rows(&waiter.entries, &cached, read_at),
                ));
                false
            });
            answers
        };
        self.landed = true;
        for (addr, rows) in answers {
            self.send(addr, StoreReply::ToolVersions(rows));
        }
    }

    fn send(&self, addr: ReplyAddr, reply: StoreReply) {
        // A UI that has gone away is not an error, as in `Frames::send`.
        let _ = self.tx.send(ReplyEnvelope {
            seq: addr.seq,
            origin: addr.origin,
            reply,
        });
    }
}

impl Drop for ToolRead {
    fn drop(&mut self) {
        if self.landed {
            return;
        }
        let orphans: Vec<ReplyAddr> = {
            let mut in_flight = lock_tool_reads(&self.reads);
            let keys = &self.keys;
            in_flight.reading.retain(|key| !keys.contains(key));
            let mut orphans = Vec::new();
            in_flight.waiting.retain(|waiter| {
                if waiter.keys.is_disjoint(keys) {
                    return true;
                }
                orphans.push(waiter.addr.clone());
                false
            });
            orphans
        };
        // The task's own panic text is logged by `answering`; a drop cannot see the payload.
        if std::thread::panicking() {
            for addr in orphans {
                for reply in tool_versions_failed("the tool versions task panicked".to_owned()) {
                    self.send(addr.clone(), reply);
                }
            }
        }
    }
}

/// The reads in flight, locked. A poisoned lock is taken over: every write is one `retain`, one
/// `push` or one `extend` of whole entries, so no panic can leave the list half-written.
fn lock_tool_reads(reads: &Mutex<ToolReads>) -> std::sync::MutexGuard<'_, ToolReads> {
    reads.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a cached read still answers a request (MOD-179 M2-D2): an `Ok` for
/// [`TOOL_LATEST_TTL`], an `Err` for [`TOOL_LATEST_RETRY`]. A read stamped after `now` is fresh.
fn fresh(row: &ToolLatest, now: DateTime<Utc>) -> bool {
    let ttl = if row.latest.is_ok() {
        TOOL_LATEST_TTL
    } else {
        TOOL_LATEST_RETRY
    };
    match (now - row.read_at).to_std() {
        Ok(age) => age < ttl,
        Err(_) => true,
    }
}

/// One row per seed key, in seed order, off `cache`. The probe key is the entry's own, so the
/// rows follow the seed the runtime holds. A key with no entry yet (none is left unread by the
/// paths that call this) is an `Err` row stamped `now`.
fn tool_rows(
    entries: &[(String, ToolEntry)],
    cache: &BTreeMap<String, ToolLatest>,
    now: DateTime<Utc>,
) -> Vec<ToolLatest> {
    entries
        .iter()
        .map(|(key, entry)| {
            let (latest, read_at) = cache.get(key).map_or_else(
                || (Err("the latest version was not read".to_owned()), now),
                |row| (row.latest.clone(), row.read_at),
            );
            ToolLatest {
                key: key.clone(),
                probe: entry.probe.clone(),
                latest,
                read_at,
            }
        })
        .collect()
}

/// The cache, locked. A poisoned lock is taken over: every write is one `insert` or one field
/// assignment, so no panic can leave a row half-written.
fn lock_tool_latest(
    cache: &Mutex<BTreeMap<String, ToolLatest>>,
) -> std::sync::MutexGuard<'_, BTreeMap<String, ToolLatest>> {
    cache.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The runtime's readiness state (MOD-128 M2 D5): shared with the task that reads, as the latest
/// cache is, the lock taken briefly and never across an await.
type ReadyShared = Arc<Mutex<ReadyState>>;

/// The last readiness read, whether a task reads now, and the requests waiting on that read.
///
/// One read covers the whole catalogue, so where [`ToolReads`] keeps a set of keys this keeps one
/// flag: a request is answered from the cache, joins the read in flight, or is the one that
/// reads. A plain request joins a read in flight; a `refresh` asks for state newer than the
/// event it follows, which a read already under way may predate, so it waits for the read that
/// follows that one ([`after`](Self::after)). Two views that ask in the same second still share
/// one run of the daemon command.
#[derive(Debug, Default)]
struct ReadyState {
    /// The last read that landed: failures are never cached.
    cached: Option<ReadyCached>,
    /// Whether a task is reading right now.
    reading: bool,
    /// Every request waiting on that read, answered when it lands.
    waiting: Vec<ReplyAddr>,
    /// Every `refresh` that asked while the read was in flight: owed a read that starts after
    /// this one lands, which the same task makes, and answered from that one alone.
    after: Vec<ReplyAddr>,
}

/// One landed readiness read: the rows, and when it landed.
#[derive(Debug)]
struct ReadyCached {
    rows: Vec<EntryStatus>,
    read_at: DateTime<Utc>,
}

/// What a [`StoreRequest::BundleReadiness`] is owed, as [`ask_bundle_readiness`] finds it.
#[derive(Debug)]
enum ReadyAsk {
    /// The last read is fresh and no `refresh` was asked: the rows, answered at once.
    Cached(Vec<EntryStatus>),
    /// A read is in flight already: the request waits on it, or, for a `refresh`, on the one that
    /// follows it.
    Joined,
    /// Nobody reads: the right to read, for a task to make.
    Read(ReadyRead),
}

/// The right to make one readiness read, and to land it (as [`ToolRead`] is for the latest read).
///
/// Landed with [`land`](Self::land) or failed with [`fail`](Self::fail). Dropped without either,
/// it frees the read and takes every waiting request off the list: answered with
/// [`bundle_readiness_failed`] when the drop is a panic unwinding (the task's last word, to every
/// joined address), and not at all when it is an abort, as an aborted task answers nothing.
#[derive(Debug)]
struct ReadyRead {
    state: ReadyShared,
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    landed: bool,
}

/// Where a [`StoreRequest::BundleReadiness`] at `addr` stands, decided under one lock of `state`,
/// so a read cannot land between the look at the cache and the look at what is in flight.
///
/// A fresh cache answers unless `refresh` is set. Otherwise the request waits: it joins the read
/// in flight (a `refresh` the read after it, see [`ReadyState::after`]), or, when there is none,
/// marks one in flight and is handed the right to make it.
fn ask_bundle_readiness(
    state: &ReadyShared,
    replies: &mpsc::UnboundedSender<ReplyEnvelope>,
    addr: ReplyAddr,
    refresh: bool,
    now: DateTime<Utc>,
) -> ReadyAsk {
    let mut shared = lock_ready(state);
    let fresh = shared
        .cached
        .as_ref()
        .filter(|cached| !refresh && ready_fresh(cached.read_at, now));
    if let Some(cached) = fresh {
        return ReadyAsk::Cached(cached.rows.clone());
    }
    if shared.reading {
        if refresh {
            shared.after.push(addr);
        } else {
            shared.waiting.push(addr);
        }
        return ReadyAsk::Joined;
    }
    shared.waiting.push(addr);
    shared.reading = true;
    ReadyAsk::Read(ReadyRead {
        state: Arc::clone(state),
        tx: replies.clone(),
        landed: false,
    })
}

impl ReadyRead {
    /// Answers every waiting request with `rows`. With no `refresh` owed a later read it stores
    /// the rows and frees the read, and answers `false`. With one, the read stays this task's:
    /// the refreshes become the waiting requests of the next read, `rows` are not cached (the
    /// next read replaces them), and the answer is `true`: read again, then land again.
    ///
    /// `&mut self`, not `self`: a panic in here unwinds through this frame's lock first, so the
    /// drop that follows finds it free.
    fn land(&mut self, rows: Vec<EntryStatus>, read_at: DateTime<Utc>) -> bool {
        let (answers, again) = {
            let mut shared = lock_ready(&self.state);
            let answers = std::mem::take(&mut shared.waiting);
            let again = !shared.after.is_empty();
            if again {
                shared.waiting = std::mem::take(&mut shared.after);
            } else {
                shared.reading = false;
                shared.cached = Some(ReadyCached {
                    rows: rows.clone(),
                    read_at,
                });
            }
            (answers, again)
        };
        self.landed = !again;
        for addr in answers {
            self.send(addr, StoreReply::BundleReadiness(rows.clone()));
        }
        again
    }

    /// Frees the read without a result and answers every waiting request with `message`, as the
    /// request's own failure. Nothing is cached.
    fn fail(&mut self, message: &str) {
        let answers = self.release();
        self.landed = true;
        for addr in answers {
            self.send(
                addr,
                StoreReply::Failed {
                    request: BUNDLE_READINESS,
                    message: message.to_owned(),
                },
            );
        }
    }

    /// Marks no read in flight and takes every waiting request, and every `refresh` owed a later
    /// read, off the lists.
    fn release(&self) -> Vec<ReplyAddr> {
        let mut shared = lock_ready(&self.state);
        shared.reading = false;
        let mut orphans = std::mem::take(&mut shared.waiting);
        orphans.append(&mut shared.after);
        orphans
    }

    fn send(&self, addr: ReplyAddr, reply: StoreReply) {
        // A UI that has gone away is not an error, as in `Frames::send`.
        let _ = self.tx.send(ReplyEnvelope {
            seq: addr.seq,
            origin: addr.origin,
            reply,
        });
    }
}

impl Drop for ReadyRead {
    fn drop(&mut self) {
        if self.landed {
            return;
        }
        let orphans = self.release();
        // The task's own panic text is logged by `answering`; a drop cannot see the payload.
        if std::thread::panicking() {
            for addr in orphans {
                for reply in
                    bundle_readiness_failed("the bundle readiness task panicked".to_owned())
                {
                    self.send(addr.clone(), reply);
                }
            }
        }
    }
}

/// The readiness state, locked. A poisoned lock is taken over: every write is a field assignment,
/// a `take` or a `push` of whole values, so no panic can leave the state half-written.
fn lock_ready(state: &Mutex<ReadyState>) -> std::sync::MutexGuard<'_, ReadyState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a read that landed at `read_at` still answers a request at `now`: for [`READY_TTL`].
/// A read stamped after `now` is fresh.
fn ready_fresh(read_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    match (now - read_at).to_std() {
        Ok(age) => age < READY_TTL,
        Err(_) => true,
    }
}

/// A panicked readiness read's last word (MOD-128 M2 D5): the `bundle_readiness` failure a view
/// shows, so it is never left reading.
fn bundle_readiness_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: BUNDLE_READINESS,
        message,
    }]
}

/// Everything a [`StoreRequest::BundleReadiness`] task owns (MOD-128 M2 D5).
struct BundleReadinessArgs {
    /// Where the box's stored probe spec is read from.
    backend: Backend,
    /// The env the box probe resolves through: the injected one, else this process's.
    env: ProbeEnv,
    /// The right to land the read.
    read: ReadyRead,
}

impl core::fmt::Debug for BundleReadinessArgs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BundleReadinessArgs")
            .field("env", &self.env)
            .finish_non_exhaustive()
    }
}

/// The readiness read, in its own task (MOD-128 M2 D5): the bundled catalogue through
/// [`probe_entries`](htui_agent::bundle_ready::probe_entries) over the box's effective probe spec
/// (the seed under the stored overlay, as the box probe computes it), then one
/// [`StoreReply::BundleReadiness`] for every request waiting on it. A `refresh` that asked while
/// it ran waits for a second read, which this task makes when the first lands, and so on while
/// refreshes keep asking during one.
///
/// A tool that cannot be read is an `Unknown` row, never a failed request. Only a spec that
/// cannot be read fails the request, with the store's own sentence.
async fn run_bundle_readiness(args: BundleReadinessArgs) {
    let BundleReadinessArgs {
        backend,
        env,
        mut read,
    } = args;
    loop {
        let spec = match effective_spec(&backend).await {
            Ok(spec) => spec,
            Err(err) => {
                read.fail(&err.to_string());
                return;
            }
        };
        let rows = htui_agent::bundle_ready::probe_entries(
            htui_core::model::bundle::bundled(),
            &spec,
            &env,
            Utc::now(),
        )
        .await;
        if !read.land(rows, Utc::now()) {
            return;
        }
    }
}

/// The confirmed tool install, in its own task (MOD-179 D2, D4, D10).
///
/// **The box probe is recorded before the terminal frame**, on both arms of the outcome:
/// `record_box_probe` replaces this box's tool set, so a read issued on
/// [`InstallFrame::ToolDone`] lists the box as the re-probe found it. A record that fails is a
/// failure of the install, as in [`run_install`]. The verdict is the probe's (`R-AGT-6`); this
/// task sets no status.
async fn run_tool_install(args: ToolInstallArgs) {
    let ToolInstallArgs {
        config,
        backend,
        plan,
        entry,
        writer,
        box_id,
        env,
        hardware,
        cancel,
        frames,
    } = args;
    let addr = frames.addr();

    let installer = match Installer::new(config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let spec = match effective_spec(&backend).await {
        Ok(spec) => spec,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let env = config.apply_to(env);
    let job = ToolJob {
        plan: &plan,
        entry: &entry,
        box_id,
        env: &env,
        spec: &spec,
        hardware: hardware.as_ref(),
        htui_version: htui_store::HTUI_VERSION,
        now: Utc::now(),
    };
    let mut progress = |frame: InstallProgress| {
        frames.reply(
            &addr,
            StoreReply::Install(InstallFrame::Progress {
                phase: frame.phase,
                done: frame.done,
                total: frame.total,
            }),
        );
    };

    let reply = match install_tool(&installer, job, &mut progress, &cancel).await {
        Ok(outcome) => {
            let probe = match &outcome {
                ToolOutcome::Installed { probe, .. } | ToolOutcome::Failed { probe, .. } => probe,
            };
            match writer.record_box_probe(probe).await {
                Ok(()) => StoreReply::Install(InstallFrame::ToolDone(Box::new(outcome))),
                Err(err) => StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            }
        }
        Err(InstallError::Cancelled) => StoreReply::Install(InstallFrame::Cancelled),
        Err(InstallError::Network { message, manual }) => {
            StoreReply::Install(InstallFrame::Failed {
                message,
                manual: Some(manual),
            })
        }
        Err(err) => StoreReply::Install(InstallFrame::Failed {
            message: err.to_string(),
            manual: None,
        }),
    };
    frames.reply(&addr, reply);
}

/// Everything the login task owns (MOD-21 D18).
///
/// A [`Writer`] and not a [`Backend`], for [`ProbeArgs`]'s reason: the loop replaces its one
/// `Backend` wholesale when the server comes or goes, and this outlives the arm that built it by
/// however long a human takes in a browser — the longest-lived of the three.
struct AuthArgs {
    driver: Box<dyn AgentDriver>,
    agent: Agent,
    existing: Option<AgentBox>,
    box_id: BoxId,
    writer: Writer,
    cwd: std::path::PathBuf,
    cancel: CancellationToken,
    commands: mpsc::UnboundedReceiver<AuthCommand>,
    opener: OpenerCommand,
    deliver_limits: DeliverLimits,
    frames: Frames,
}

impl core::fmt::Debug for AuthArgs {
    /// The writer's label and the row's name; never the launch environment (`R-SEC-2`).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AuthArgs")
            .field("writer", &self.writer.label())
            .field("agent", &self.agent.name)
            .finish_non_exhaustive()
    }
}

/// One login, in its own task: the method list, the user's choice, the stream, and the re-probe
/// that decides what any of it meant (MOD-21 D18, D6).
///
/// **Two addresses, one stream.** Frames before the choice answer the `AuthStart`; from the
/// choice onwards they answer the `AuthChoose`, because `App::is_fresh` keys on the request kind
/// and a stale start must not out-rank the answer the user just gave (blueprint P-3: a local
/// `addr`, since `Frames` owns its own).
///
/// **The probe is the sole authority** (`R-AGT-6`, D6). On [`AuthOutcome::Completed`] — and only
/// there — the row is re-probed through `probe_agent` and **written before** the terminal frame,
/// exactly as [`run_install`] documents: the section issues a [`StoreRequest::Agents`] the moment
/// it sees [`AuthFrame::Done`], and a read that overtook the write would show the box as it was
/// before the login. Tier 2 only ([`ProbeEnv::without_versions`]) because a login changes no
/// version string. Every other outcome writes **nothing at all**, `probed_at` included: a refusal,
/// a cancel and an abandoned flow each leave `agent_box` exactly as they found it.
///
/// **The command channel is the caller's last word.** A `None` from it cancels the flow (review
/// M-1): the only thing that closes it is the runtime letting go of this login, and a login nobody
/// can choose for, open a link for or cancel is one that has to end itself. In the other direction,
/// the channel is closed and drained the instant the loop breaks (review L-1), so a command that
/// arrives during the re-probe is refused rather than carried down with the task.
///
/// **A pasted redirect is delivered from here** (MOD-22 D269). It is validated against the flow's
/// own record of the advertised redirect, never the pane's, and its one `GET` runs beside the
/// flow, so the wire, stderr and `x` are served while it is in flight. Every `AuthDeliver` is
/// answered once, before the flow's own last frame. The address is a credential for the length
/// of that `GET`: the credential rule of `htui_agent::auth::loopback` binds everything here, and
/// nothing on this path is logged.
///
/// Nothing here touches `agent`. A login is a fact about a box (`R-AGT-9`).
async fn run_auth(args: AuthArgs) {
    let AuthArgs {
        driver,
        agent,
        existing,
        box_id,
        writer,
        cwd,
        cancel,
        mut commands,
        opener,
        deliver_limits,
        frames,
    } = args;
    // The `AuthStart`'s address until the choice arrives, and the `AuthChoose`'s afterwards.
    let mut addr = frames.addr();

    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let (choice_tx, choice_rx) = oneshot::channel();
    // Taken by the first choice; a second one is refused rather than dropped, so the pane hears
    // back exactly once for every request it spent.
    let mut choice_tx = Some(choice_tx);

    let running = driver.authenticate(AuthFlow {
        cwd: cwd.clone(),
        events: events_tx,
        choice: choice_rx,
        // Cloned, not moved: the arm below needs a way to end a flow no caller can reach any more.
        cancel: cancel.clone(),
        idle: AUTH_IDLE_CAP,
        browser: BrowserPolicy::Neutralised,
    });
    tokio::pin!(running);

    let mut listening = true;
    let mut serving = true;
    // The loopback redirect the newest link advertised, if any, and the one delivery allowed in
    // flight (MOD-22 D269).
    let mut advertised: Option<Advertised> = None;
    let mut delivering: Option<Delivering> = None;
    let outcome = loop {
        tokio::select! {
            // Biased towards the flow: the moment it has answered there is nothing left to
            // forward that the drain below will not pick up.
            biased;
            outcome = &mut running => break outcome,
            event = events_rx.recv(), if listening => match event {
                Some(event) => {
                    // Read before `auth_frame` consumes it. Newest wins; a link that advertises
                    // no loopback redirect leaves the previous one standing.
                    if let AuthEvent::Url(link) = &event
                        && let Some(found) = Advertised::from_auth_url(link)
                    {
                        advertised = Some(found);
                    }
                    frames.reply(&addr, StoreReply::Auth(auth_frame(event)));
                }
                None => listening = false,
            },
            command = commands.recv(), if serving => match command {
                Some(AuthCommand::Choose { choice, reply }) => match choice_tx.take() {
                    Some(sender) => {
                        addr = reply;
                        let _ = sender.send(choice);
                    }
                    None => frames.reply(
                        &reply,
                        StoreReply::Failed {
                            request: "auth_choose",
                            message: AUTH_ALREADY_CHOSEN.to_owned(),
                        },
                    ),
                },
                Some(AuthCommand::Open { url, reply }) => {
                    // The opener is spawned and never waited on, so this arm costs the flow one
                    // `fork`/`exec` and not a browser's lifetime (MOD-21 D17).
                    let answer = match open_url(&url, &opener).await {
                        Ok(()) => StoreReply::Auth(AuthFrame::Opened),
                        Err(err) => StoreReply::Failed {
                            request: "auth_open",
                            message: err.to_string(),
                        },
                    };
                    frames.reply(&reply, answer);
                }
                Some(AuthCommand::Deliver { url, reply }) => {
                    let refusal = accept_delivery(
                        url,
                        &reply,
                        advertised.as_ref(),
                        &mut delivering,
                        deliver_limits,
                    );
                    if let Some(message) = refusal {
                        frames.reply(
                            &reply,
                            StoreReply::Failed {
                                request: "auth_deliver",
                                message,
                            },
                        );
                    }
                }
                // The runtime let go of this login **without** cancelling it: a panic on the worker
                // loop, or any drop of `AgentRuntime` that never reached `shutdown`, closes this
                // channel and drops the token clone rather than tripping it. A closed channel means
                // no caller can ever reach this flow again — its `AuthCancel` has nowhere to go —
                // so cancelling is the only correct reading. Without it the child, and the OAuth
                // loopback listener it is holding open, would wait on a human nobody can answer for
                // until the idle cap; and since every stderr line restarts that clock
                // (`htui-agent`'s `auth/run.rs`), an adapter that prints anything periodically
                // would never reach it at all.
                None => {
                    serving = false;
                    cancel.cancel();
                }
            },
            Some((reply, answer)) = settle(&mut delivering), if delivering.is_some() => {
                frames.reply(&reply, delivered(answer));
            }
        }
    };

    // Closed **before** the drain, the re-probe and the row write, which are seconds a caller could
    // otherwise spend a request into: from here on `auth_command` fails to send and refuses the
    // request itself, which is the answer it already has words for.
    commands.close();
    // A delivery still in flight is answered before the queue, the re-probe and the last frame
    // (MOD-22 D269(d), D277), so its answer never trails the login's result (R-10). A flow that
    // ended — `x`, a shutdown, the idle clock, a declined chooser — drops it at once: by now the
    // child is reaped (`acp::auth::run`), so its own listener's socket has already ended, and a
    // listener that is not the child's would otherwise hold `Cancelled` for the whole response
    // deadline. Any other end waits for it, and `x` still cuts that wait short.
    if let Some(pending) = delivering.take() {
        let ended = cancel.is_cancelled()
            || matches!(
                outcome,
                Ok(AuthOutcome::Cancelled | AuthOutcome::Declined | AuthOutcome::Idle { .. })
            );
        let answer = if ended {
            ended_reply("auth_deliver")
        } else {
            tokio::select! {
                biased;
                () = cancel.cancelled() => ended_reply("auth_deliver"),
                answer = pending.answer => delivered(answer),
            }
        };
        frames.reply(&pending.reply, answer);
    }
    // What was already in the queue when the loop broke is answered at its own address rather than
    // dropped with the task: a `Served::Deferred` the pane never hears back from is the shape
    // MOD-20's review rejected, and this flow has nothing left to do for any of them.
    while let Ok(command) = commands.try_recv() {
        let (request, reply) = match command {
            AuthCommand::Choose { reply, .. } => ("auth_choose", reply),
            AuthCommand::Open { reply, .. } => ("auth_open", reply),
            AuthCommand::Deliver { reply, .. } => ("auth_deliver", reply),
        };
        frames.reply(&reply, ended_reply(request));
    }

    // The events sender lived inside the future that has just returned, so this drains what it
    // wrote on its way out and then ends — the last stderr line an adapter prints is often the
    // one that says why.
    while let Some(event) = events_rx.recv().await {
        frames.reply(&addr, StoreReply::Auth(auth_frame(event)));
    }

    let frame = match outcome {
        Ok(AuthOutcome::Completed { call }) => {
            let ctx = ProbeContext {
                env: ProbeEnv::host(cwd).without_versions(),
                now: Utc::now(),
            };
            match probe_agent(
                &agent,
                box_id,
                existing.as_ref(),
                &ctx,
                &SpawnTier2::default(),
            )
            .await
            {
                ProbeOutcome::Row(row) => match writer.upsert_agent_box(&row).await {
                    Ok(()) => AuthFrame::Done {
                        call,
                        // Read back off the row this task just wrote, never decided here.
                        status: ProbeSnapshot::from_row(&row)
                            .map_or(ProbeStatus::Failed, |snapshot| snapshot.status),
                    },
                    Err(err) => AuthFrame::Failed {
                        message: err.to_string(),
                    },
                },
                // Plan D51: a hand-written row the probe could not confirm is left exactly as it
                // is, and what the box says about itself is still what it said before.
                ProbeOutcome::Kept { reason } => {
                    tracing::info!(agent = %agent.name, reason, "the login left a row alone");
                    AuthFrame::Done {
                        call,
                        status: existing
                            .as_ref()
                            .and_then(ProbeSnapshot::from_row)
                            .map_or(ProbeStatus::Unauthenticated, |snapshot| snapshot.status),
                    }
                }
            }
        }
        Ok(AuthOutcome::Refused { message, .. }) => AuthFrame::Refused { message },
        // Blueprint H-23: a `Declined` is this task's own exit — the sender dropped by a shutdown
        // mid-chooser — and reads to a user as exactly what a cancel does.
        Ok(AuthOutcome::Cancelled | AuthOutcome::Declined) => AuthFrame::Cancelled,
        Ok(AuthOutcome::Idle { after }) => AuthFrame::Idle { after },
        Err(err) => AuthFrame::Failed {
            message: err.to_string(),
        },
    };
    frames.reply(&addr, StoreReply::Auth(frame));
}

/// One `AuthCommand::Deliver` inside the running login (MOD-22 D269): the paste checked against
/// the newest advertised redirect and, when it passes and no delivery is in flight, its `GET` put
/// in `slot`. `Some` is the refusal the request is owed; `None` means the slot's answer is.
///
/// The `GET` is not awaited here, as `Open` is: a response deadline of seconds would stop the wire
/// and `x` for all of them. The pasted text ends in this function; the delivery holds only what
/// its `GET` needs.
fn accept_delivery(
    url: RedirectUrl,
    reply: &ReplyAddr,
    advertised: Option<&Advertised>,
    slot: &mut Option<Delivering>,
    limits: DeliverLimits,
) -> Option<String> {
    let Some(found) = advertised else {
        return Some(NO_LOOPBACK_REDIRECT.to_owned());
    };
    if slot.is_some() {
        return Some(DELIVERY_IN_FLIGHT.to_owned());
    }
    match loopback::validate(&url, found) {
        Ok(delivery) => {
            *slot = Some(Delivering {
                reply: reply.clone(),
                answer: Box::pin(loopback::deliver(delivery, limits)),
            });
            None
        }
        Err(err) => Some(err.to_string()),
    }
}

/// A delivery in flight (MOD-22 D269): who asked, and the one `GET`.
struct Delivering {
    reply: ReplyAddr,
    answer: BoxFuture<'static, Result<ListenerReply, DeliverError>>,
}

impl core::fmt::Debug for Delivering {
    /// The address only: the future holds the request line, which carries the pasted code.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Delivering")
            .field("reply", &self.reply)
            .finish_non_exhaustive()
    }
}

/// The in-flight delivery's answer, or never.
///
/// `tokio::select!` evaluates a branch's expression even while its precondition is false, so this
/// is an `async fn` that touches the slot only when polled. It takes the slot **after** the answer,
/// never before: when another arm wins, this future is dropped, and the delivery must still be
/// there. `None` only if the slot emptied under the await, which nothing can do while this future
/// holds it; the arm's pattern then disables itself instead of the worker panicking (review L-4).
async fn settle(
    slot: &mut Option<Delivering>,
) -> Option<(ReplyAddr, Result<ListenerReply, DeliverError>)> {
    let Some(delivering) = slot.as_mut() else {
        return std::future::pending().await;
    };
    let answer = delivering.answer.as_mut().await;
    slot.take().map(|delivering| (delivering.reply, answer))
}

/// A delivery's answer as the reply its request is owed (D268): what the listener said, or why
/// nothing usable came back. Neither carries a byte of the pasted address.
fn delivered(answer: Result<ListenerReply, DeliverError>) -> StoreReply {
    match answer {
        Ok(reply) => StoreReply::Auth(AuthFrame::Delivered(reply)),
        Err(err) => StoreReply::Failed {
            request: "auth_deliver",
            message: err.to_string(),
        },
    }
}

/// The refusal of a request this login can no longer serve ([`LOGIN_ENDED`]).
fn ended_reply(request: &'static str) -> StoreReply {
    StoreReply::Failed {
        request,
        message: LOGIN_ENDED.to_owned(),
    }
}

/// One flow event as the frame the section renders. A total map, and deliberately dull: the two
/// enums are the same vocabulary either side of the crate boundary.
fn auth_frame(event: AuthEvent) -> AuthFrame {
    match event {
        AuthEvent::Methods {
            methods,
            logout,
            hidden,
        } => AuthFrame::Methods {
            methods,
            logout,
            hidden,
        },
        AuthEvent::Line(line) => AuthFrame::Line(line),
        AuthEvent::Url(url) => AuthFrame::Url(url),
    }
}

/// Where a task's frames go: the address of the request that opened it, until a chat's is moved.
///
/// A chat is the one task whose address can move (MOD-4 plan D165, blueprint D185). A promoted
/// chat opens at an `Orch` request's address, and the shell's staleness index is keyed by request
/// kind (`App::is_fresh`), so any later `Orch` request from the Chat tab — a second promotion the
/// run runtime refuses included — would supersede it, and every frame after it would be dropped
/// as stale while the store went on recording. [`StoreRequest::ChatFollow`] moves the stream to a
/// chat request's address that nothing else from the tab supersedes, and a promotion refused at
/// the bind moves it to that promotion's (`AgentRuntime::attach_promoted`).
///
/// Shared, because the mover is the runtime and the sender is the session task. One lock around
/// both the address and the send, so no frame is sent to an address a move has already left, and
/// the acceptance a move re-sends reaches the new address before any frame that follows it.
#[derive(Debug, Clone)]
struct Stream(Arc<Mutex<StreamState>>);

/// [`Stream`]'s state.
#[derive(Debug)]
struct StreamState {
    /// Where the next frame goes.
    addr: ReplyAddr,
    /// The chat's `ChatAccepted`, once sent: what a move re-sends to an asker that has not seen it.
    accepted: Option<StoreReply>,
}

impl Stream {
    fn lock(&self) -> std::sync::MutexGuard<'_, StreamState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// [`StoreRequest::ChatFollow`]: every frame from now on goes to `addr`.
    fn follow(&self, addr: ReplyAddr) {
        self.lock().addr = addr;
    }

    /// A refused promotion (blueprint D185): `refusal` answers `addr`, then the stream moves there
    /// and the acceptance, once there is one, is sent again, because the asker's view of the chat
    /// was reset since it was first sent. One lock for all three, so no frame lands between them.
    fn hand_over(
        &self,
        tx: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        refusal: StoreReply,
    ) {
        let send = |reply: StoreReply| {
            // A UI that has gone away is not an error, as in `Frames::send`.
            let _ = tx.send(ReplyEnvelope {
                seq: addr.seq,
                origin: addr.origin.clone(),
                reply,
            });
        };
        let mut state = self.lock();
        send(refusal);
        if let Some(accepted) = state.accepted.clone() {
            send(accepted);
        }
        state.addr = addr.clone();
    }
}

/// The reply-channel side of one chat: one address, one sender, one place frames are shaped.
struct Frames {
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    stream: Stream,
}

impl Frames {
    /// Frames answering at `addr`, the address of the request that opened the task.
    fn new(tx: mpsc::UnboundedSender<ReplyEnvelope>, addr: ReplyAddr) -> Self {
        Self {
            tx,
            stream: Stream(Arc::new(Mutex::new(StreamState {
                addr,
                accepted: None,
            }))),
        }
    }

    /// Where the stream goes now.
    fn addr(&self) -> ReplyAddr {
        self.stream.lock().addr.clone()
    }

    /// Sends `reply` at the stream's address, under the lock a move takes.
    fn to_stream(&self, reply: StoreReply) {
        let state = self.stream.lock();
        self.send(state.addr.clone(), reply);
    }

    /// The chat's acceptance, at the stream's address, kept for a move to re-send.
    fn accept(&self, reply: StoreReply) {
        let mut state = self.stream.lock();
        state.accepted = Some(reply.clone());
        self.send(state.addr.clone(), reply);
    }

    /// One recorded, scrubbed envelope.
    fn event(&self, envelope: DriverEnvelope) {
        self.to_stream(StoreReply::Chat(ChatFrame::Event(Box::new(envelope))));
    }

    /// One of the three rows `htui` authors itself, shaped as an `other` event for transport only.
    ///
    /// The recorder has already written the real row with its real kind; this is the copy the tab
    /// renders, and shaping it as `other` is what keeps [`ChatFrame`] one type instead of four.
    fn local(&self, update: &str, body: Value, at: DateTime<Utc>) {
        self.event(DriverEnvelope {
            event: DriverEvent::Other(OtherEvent {
                update: update.to_owned(),
                body,
            }),
            raw: None,
            at,
        });
    }

    /// The session is over.
    fn ended(&self, stop_reason: StopReason) {
        self.to_stream(StoreReply::Chat(ChatFrame::Ended { stop_reason }));
    }

    /// The session died.
    fn failed(&self, message: String) {
        self.to_stream(StoreReply::Chat(ChatFrame::Failed { message }));
    }

    /// Answers one request by its own address.
    fn reply(&self, addr: &ReplyAddr, reply: StoreReply) {
        self.send(addr.clone(), reply);
    }

    fn send(&self, addr: ReplyAddr, reply: StoreReply) {
        // A UI that has gone away is not an error: the rows still matter, the frames do not.
        let _ = self.tx.send(ReplyEnvelope {
            seq: addr.seq,
            origin: addr.origin,
            reply,
        });
    }
}

/// The replies a task owes its request if it panics: the ones that end the request (MOD-53).
///
/// A plain `fn` so every spawn site names its own, and so the answer carries no state of the task
/// it outlives; a fresh chat's answer carries copies of the run's ids and a writer (MOD-24 D4).
/// More than one because a chat's stream ends the way its own failures end it: `Failed`, then
/// `Ended`.
type LastWord = fn(String) -> Vec<StoreReply>;

/// Where a panicked task's [`LastWord`] goes: the task's reply channel and its stream (MOD-53).
///
/// The [`Stream`] rather than a copied [`ReplyAddr`], so a chat that has moved to a later request's
/// address is answered where its frames were going, not where they started.
struct Answer {
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    stream: Stream,
    last_word: LastWord,
    /// MOD-24 D4: a fresh chat's `run(kind='chat')` pair, closed `failed` before the last word is
    /// sent, so a tab that re-reads runs on `Ended` finds it closed. `None` for every other task,
    /// and for a promoted step's chat, which opened no run (MOD-4 D165). The flag is the
    /// binding's (review L3): raised, the session closed the run itself and it is left alone.
    closes: Option<(Writer, ChatRunSpec, Arc<AtomicBool>)>,
}

/// MOD-24 review L2: how long a panicked chat's answer waits for its run's close before its last
/// word goes out anyway. A stalled store must not leave the tab's pending start set for ever.
const PANICKED_CHAT_CLOSE: Duration = Duration::from_secs(5);

impl Answer {
    /// An answer at a fixed `addr`, for a task that sends through something other than [`Frames`].
    fn at(tx: mpsc::UnboundedSender<ReplyEnvelope>, addr: ReplyAddr, last_word: LastWord) -> Self {
        Frames::new(tx, addr).answer(last_word)
    }

    /// MOD-24 D4: this answer closes `chat`'s run first, unless `closed` says the session already
    /// did (review L3). Copies, not the task's state: the task is dropped before the answer is
    /// sent.
    fn closing(mut self, writer: Writer, chat: ChatRunSpec, closed: Arc<AtomicBool>) -> Self {
        self.closes = Some((writer, chat, closed));
        self
    }

    /// Closes the run this answer owns, if any and if the session has not, within
    /// [`PANICKED_CHAT_CLOSE`]; then sends the last word for `message` at the stream's address as
    /// it is now.
    async fn send(self, message: String) {
        // Awaited before the frames go out: a tab that re-reads runs on `Ended` must find the run
        // closed. Bounded, so a stalled store delays the last word but never withholds it (review
        // L2). `close_run` logs its own failure.
        if let Some((writer, chat, closed)) = &self.closes {
            if closed.load(Ordering::Acquire) {
                tracing::debug!(
                    run = %chat.run_id,
                    "a chat panicked after its run was closed; the close stands"
                );
            } else if tokio::time::timeout(
                PANICKED_CHAT_CLOSE,
                close_run(writer, chat, RunStatus::Failed),
            )
            .await
            .is_err()
            {
                tracing::warn!(
                    run = %chat.run_id,
                    limit_secs = PANICKED_CHAT_CLOSE.as_secs(),
                    "closing a panicked chat's run timed out; its last word goes out regardless"
                );
            }
        }
        let addr = self.stream.lock().addr.clone();
        for reply in (self.last_word)(message) {
            // A UI that has gone away is not an error, as in `Frames::send`.
            let _ = self.tx.send(ReplyEnvelope {
                seq: addr.seq,
                origin: addr.origin.clone(),
                reply,
            });
        }
    }
}

impl Frames {
    /// What a panic in the task that owns these frames answers with, at their stream (MOD-53).
    fn answer(&self, last_word: LastWord) -> Answer {
        Answer {
            tx: self.tx.clone(),
            stream: self.stream.clone(),
            last_word,
            closes: None,
        }
    }
}

/// A panicked agent probe's last word: the `probe_agents` failure that clears the Agents
/// section's `probing` (MOD-53).
fn probe_agents_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: "probe_agents",
        message,
    }]
}

/// A panicked `SetToolPaths`'s last word: the failure that clears the Agents section's `busy`
/// (MOD-53's shape, MOD-66 D10).
fn tool_paths_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: SET_TOOL_PATHS,
        message,
    }]
}

/// A panicked `ProbeBox`'s last word: the `probe_box` failure its refusals already use, which
/// clears the Boxes section's `probing` and puts the sentence on its notice line (MOD-53).
fn box_probe_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: "probe_box",
        message,
    }]
}

/// A panicked target probe's last word (MOD-44 M3, P39): the `probe_target` failure that clears
/// the Targets section's `probing`.
fn target_probe_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: PROBE_TARGET,
        message,
    }]
}

/// A panicked registration probe's last word: a report with `box_failed` set. It answers at
/// `UNSOLICITED`, where the freshness gate drops a `Failed` unread; a `BoxProbed` is rendered above
/// the gate (`App::observe_reply`).
fn registration_probe_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::BoxProbed(BoxProbeReport {
        box_failed: Some(message),
        ..BoxProbeReport::default()
    })]
}

/// A panicked prompt preview's last word.
fn preview_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: crate::store_worker::PROMPT_PREVIEW,
        message,
    }]
}

/// A panicked secret provider check's last word: the `check_secret_provider` failure that ends
/// the section's `checking` (MOD-10 M4 D5).
fn provider_check_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: CHECK_SECRET_PROVIDER,
        message,
    }]
}

/// A panicked latest-version read's last word (MOD-179 M2-D2): the `tool_versions` failure the
/// Boxes section absorbs into its row, so the row is never left reading.
fn tool_versions_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: TOOL_VERSIONS,
        message,
    }]
}

/// A panicked catalogue update's last word (MOD-117 M1 D12): the `update_component_catalogue`
/// failure that ends the Catalogue section's `busy`.
fn catalogue_update_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: component_kind_settings::UPDATE_NAME,
        message,
    }]
}

/// What one component request's task does (MOD-117 M3 D10): its reply, or the store's error.
type ComponentWork = Pin<Box<dyn Future<Output = Result<StoreReply, StoreError>> + Send>>;

/// A panicked component request's last word (MOD-117 M3 D10): the failure of
/// `component_host::REQUEST_NAMES[N]`, the request it served, so the view that asked is never
/// left waiting.
fn component_failed<const N: usize>(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: crate::component_host::REQUEST_NAMES[N],
        message,
    }]
}

/// A panicked secret scope check's last word: the `check_secret_scope` failure that ends the
/// project row's `checking` (MOD-10 M4 D8).
fn scope_check_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: CHECK_SECRET_SCOPE,
        message,
    }]
}

/// A panicked plan's or install's last word: the terminal frame that closes the section's pane.
fn install_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Install(InstallFrame::Failed {
        message,
        manual: None,
    })]
}

/// A panicked login's last word: the terminal frame that returns the section to idle. Sent at the
/// `AuthStart`'s address: `run_auth` moves its stream to an `AuthChoose`'s in a local, not in
/// `Frames`, and the start's `seq` stays fresh for the whole flow because a choose is another
/// request kind.
fn auth_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Auth(AuthFrame::Failed { message })]
}

/// A panicked chat's last words, as its transport failures end it: `Failed`, which clears a
/// pending start, then `Ended`, which tells an accepted session it is over so the tab stops
/// sending to a chat the runtime has already swept. `Cancelled`, because the last turn was cut.
/// Sent after the chat's run is closed `failed` (MOD-24 D4).
fn chat_failed(message: String) -> Vec<StoreReply> {
    vec![
        StoreReply::Chat(ChatFrame::Failed { message }),
        StoreReply::Chat(ChatFrame::Ended {
            stop_reason: StopReason::Cancelled,
        }),
    ]
}

/// `task`, polled so that a panic inside it ends the request instead of the terminal (MOD-53).
///
/// Every task the runtime spawns goes through here. A panic used to be dropped twice over: tokio
/// kept it in a `JoinHandle` that [`sweep_finished`](AgentRuntime::sweep_finished) forgets
/// unread, so the flag the UI raised for the request (`probing`, a running install or login, a
/// chat's pending start) stayed set for the rest of the session; and the process hook
/// (`terminal::install_panic_hook`) ran first and gave the terminal back under a live event loop,
/// because nothing marked the panic as one the process survives.
///
/// So each poll runs inside [`contain`](htui_agent::excerpt::contain) and `catch_unwind`. On an
/// unwind the task is dropped, which runs whatever guards it still held (a `ChildGuard` kills its
/// child, a `ReprobeClaim` releases its row), the panic is logged, a fresh chat's run is closed
/// unless its session already closed it (MOD-24 D4, review L3), and `answer`, when the task owes
/// one, is sent. The reply goes out as soon as that close has answered, or after
/// [`PANICKED_CHAT_CLOSE`] at the latest (review L2), and not at the next sweep, because the
/// sweep only runs when another request arrives. Cancelling is untouched: an aborted task is
/// dropped at an await and never reaches the catch, so a superseded preview or a shutdown still
/// answers nothing.
///
/// A panic on a thread the task starts (a blocking thread, a spawned task, a provider thread) is
/// not caught here; it comes back to the task as an error, as it always did. It does not reach the
/// terminal either: every blocking thread and task `htui_agent` starts opens its own window
/// through [`htui_agent::contained`] (MOD-65), and a provider thread opens one in `run_providers`.
async fn answering<F>(name: &'static str, task: F, answer: Option<Answer>)
where
    F: Future<Output = ()>,
{
    let mut task = Box::pin(task);
    let caught = std::future::poll_fn(|cx| {
        htui_agent::excerpt::contain(|| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task.as_mut().poll(cx)))
        })
        .map_or_else(
            |payload| std::task::Poll::Ready(Err(payload)),
            |poll| poll.map(Ok),
        )
    })
    .await;
    // Before the answer: whatever the task still held is let go of first, so a request the answer
    // prompts finds the child reaped and the claim free.
    drop(task);
    let Err(payload) = caught else {
        return;
    };
    let message = format!("the {name} task panicked: {}", panic_text(payload.as_ref()));
    tracing::error!(task = name, %message, "a runtime task panicked; its request is answered as failed");
    if let Some(answer) = answer {
        answer.send(message).await;
    }
}

/// A panic payload as text: the `&str` or `String` `panic!` builds, else a placeholder.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a non-text payload")
}

/// How one turn ended.
enum TurnEnd {
    /// The agent finished it.
    Done(StopReason),
    /// The user cancelled it, and the session is over.
    Cancelled,
    /// The per-run token cap was reached: the session is cancelled and the run **fails**
    /// (`docs/ANA-4.md` §7 `:1143-1150`, §11 criterion 8).
    ///
    /// Distinct from [`TurnEnd::Cancelled`] because the two close the run differently — a user's
    /// cancel is `RunStatus::Cancelled` and a breached cap is `Failed`, which is §7's own word for
    /// it ("marks the step failed"). The rows are already written by then: the `error` row the cap
    /// authored is what the chat tab shows (plan D73).
    CapExceeded,
}

/// MOD-86 D7: why a chat's session did not start: the transport refused it, or the text it was to
/// open with did not scrub clean and was never sent.
///
/// An enum rather than a `DriverError`. `DriverError::Scrub(Unmasked)` carries the rule but no
/// section name, so its message could not say "not sent: the handoff matches …" (D9); and a
/// `Transport("not sent …")` would claim a wire fault where nothing reached a wire, while
/// `falls_back` and D60's `Spawn` re-probe both read the error.
enum StartFailure {
    Driver(DriverError),
    Refused(SectionRefused),
}

impl StartFailure {
    /// The sentence the `Failed` reply and the stream's `Failed` carry.
    fn message(&self) -> String {
        match self {
            Self::Driver(err) => err.to_string(),
            Self::Refused(refused) => format!("not sent: {refused}"),
        }
    }
}

/// One chat session, start to finish.
///
/// Owns the driver, the writer, the recorder and the session handle; answers the `ChatStart`
/// request once the handshake is through (a spawn plus `initialize` plus `session/new` takes
/// seconds, and the store worker must not be blocked behind them).
pub async fn run_chat(args: ChatArgs) {
    let ChatArgs {
        driver,
        writer,
        binding,
        mut spec,
        prompt,
        policy,
        caps,
        mut commands,
        frames,
        grace,
        reprobe,
        project_caps,
        quota_latch,
        // Bound, not `_`: the lease lives until this task returns (MOD-11 D11, I-6).
        lease: _lease,
        mode,
        secrets,
    } = args;

    // MOD-10 D12/D13 (blueprint A-12): a provider project's secrets resolve here, in the chat's
    // own task, and a fresh chat's run is written only once they did. MOD-86 D7: read before
    // `secrets` is consumed, and the run is written only once the opening scrubbed clean too.
    let run_deferred = secrets.is_some() && matches!(binding, ChatBinding::Fresh(..));
    if let Some(ChatSecrets { source, project }) = secrets {
        match resolve_project(source.as_deref(), &project).await {
            Ok(resolved) => {
                // The `ResolvedSecrets` drops (zeroized) at the end of this arm; the copy in the
                // spec is OQ-C's documented residual.
                spec.env = resolved
                    .as_ref()
                    .map(|resolved| resolved.as_map().clone())
                    .unwrap_or_default();
            }
            Err(cause) => {
                // D13: the sentence a run fails with; nothing was written, nothing started. The
                // frames are the start-failure arm's below, with no run to close.
                let message = cause.refusal();
                frames.to_stream(StoreReply::Failed {
                    request: mode.request(&binding),
                    message: message.clone(),
                });
                frames.failed(message);
                return;
            }
        }
    }
    // MOD-10 D11 for chats: the scrubber is built from the very map the env holds.
    let (scrubber, short) = MinimalScrubber::from_resolved(&spec.env);
    if !short.is_empty() {
        tracing::warn!(
            step = %binding.step_id(),
            keys = ?short,
            "these secrets are shorter than the masking floor: injected, not masked"
        );
    }
    // MOD-86 D7, D9: the text the driver opens with, scrubbed with the resolved scrubber before
    // anything starts: a provider project's values are known only here. Every mode (blueprint
    // A-4): a help on a provider project was scrubbed in `start` without them. Idempotent over a
    // masked text, but masking can expose a credential prefix glued to a value (H-9), so this pass
    // can refuse what `start`'s accepted. A refusal precedes `frames.accept`: the tab holds no
    // session to send on, and the receiver drops with nothing in it.
    let section = match &binding {
        ChatBinding::Fresh(..) => "prompt",
        ChatBinding::Promoted { .. } => "opening",
    };
    let prompt = match scrub_section(&scrubber, &prompt, section) {
        Ok(masked) => masked,
        Err(refused) => {
            let message = format!("not sent: {refused}");
            frames.to_stream(StoreReply::Failed {
                request: mode.request(&binding),
                message: message.clone(),
            });
            // A provider chat's run is not written yet (D13's shape); any other fresh chat's is,
            // and closes `failed` as a start failure's does; a promoted step's is the engine's
            // (`close` is a no-op, D205).
            if !run_deferred {
                binding.close(&writer, RunStatus::Failed).await;
            }
            frames.failed(message);
            return;
        }
    };
    if run_deferred && let ChatBinding::Fresh(chat, closed) = &binding {
        if let Err(err) = writer.start_chat_run(chat).await {
            let message = err.to_string();
            frames.to_stream(StoreReply::Failed {
                request: mode.request(&binding),
                message: message.clone(),
            });
            frames.failed(message);
            return;
        }
        closed.store(false, Ordering::Release);
    }
    let step_id = binding.step_id();
    // Read before the spec moves into the driver: the tab's banner needs it (MOD-11 D18).
    let prompts = spec.prompt.is_some();

    // MOD-37 M5 (blueprint D5, H-6): one recorder, built before the first start, so a
    // `resume_failed` row and the handoff's `follow_up` after it come from the same continuing
    // recorder: a second one over the stale tail would reuse its `seq`. A start that fails drops a
    // recorder that wrote nothing (`Recorder` has no `Drop` side effect).
    let (ui_tx, mut ui_rx) = mpsc::channel(UI_FRAMES);
    let retain_raw = std::env::var(KEEP_RAW_ENV).is_ok_and(|value| value == "1");
    let mut recorder = match &binding {
        ChatBinding::Fresh(..) => {
            Recorder::new(&writer, &scrubber, step_id, retain_raw, Some(ui_tx))
        }
        // Plan D164: the step's log goes on past its last row, at its next turn, with its
        // pre-promotion spend in the running total and its prompt digest left alone.
        ChatBinding::Promoted { tail, .. } => {
            Recorder::continuing(&writer, &scrubber, step_id, retain_raw, Some(ui_tx), tail)
        }
    };
    // Two opt-in builders rather than two more `new` parameters, because most recorders in this
    // tree have neither (plan D66-D68, D70). The grace the cap's cancel takes is this runtime's
    // own `CANCEL_GRACE`, riding on `RunCap` so `htui_agent::record::pump` keeps its signature.
    recorder = recorder.with_quota_latch(quota_latch);
    if let Some(micros) = project_caps.run_micros {
        recorder = recorder.with_run_cap(RunCap {
            micros,
            grace,
            basis: CapBasis::Run,
        });
    }

    // The opening is a resume exactly when the spec resumes; a fallback is optional (review M-1).
    let resuming = spec.resume.is_some();
    let first = driver.start(spec.clone(), prompt.clone()).await;
    let fallback = match &binding {
        ChatBinding::Promoted { fallback, .. } => fallback.clone(),
        ChatBinding::Fresh(..) => None,
    };
    // MOD-37 M5: a promoted resume that fails is reported, then the chat opens with the handoff
    // in the same bind. `Ok` carries the session, the text recorded as its opening, how it opened
    // and the notice owed the tab; `Err` the refusal (the transport's, or MOD-86's scrub of the
    // handoff) and that notice.
    let started = match (first, fallback) {
        (Ok(session), _) => {
            let opening = if resuming {
                StepOpening::Resumed
            } else {
                StepOpening::Handoff
            };
            Ok((session, prompt, opening, None))
        }
        (Err(err), Some(fallback)) if falls_back(&err) => {
            let at = Utc::now();
            let notice = resume_failed_notice(&fallback.session_ref, &err.to_string());
            // The column first, so the Runs pane is truthful even if the row write fails.
            record_opening(&writer, step_id, StepOpening::ResumeFailed).await;
            // The row, at the step's current turn, before a second session can write. The tab is
            // sent what was written, scrubbed (review L-1); a row that could not be written has
            // no frame either, so the live view and a replay agree.
            let envelope = match recorder.record_notice(&notice, at).await {
                Ok(written) => Some(written),
                Err(record_err) => {
                    tracing::error!(%record_err, "the resume_failed row could not be written");
                    None
                }
            };
            // The second start: no resume, the handoff text.
            let handoff_spec = SessionSpec {
                resume: None,
                ..spec
            };
            // MOD-86 D7, D9: the handoff is scrubbed at its point of use, after the notice
            // (H-7: the resume did fail), before the second start.
            match scrub_section(&scrubber, &fallback.handoff, "handoff") {
                Err(refused) => Err((StartFailure::Refused(refused), envelope)),
                Ok(handoff) => match driver.start(handoff_spec, handoff.clone()).await {
                    Ok(session) => Ok((session, handoff, StepOpening::ResumeFailed, envelope)),
                    Err(err) => Err((StartFailure::Driver(err), envelope)),
                },
            }
        }
        (Err(err), _) => Err((StartFailure::Driver(err), None)),
    };

    let (mut session, opening_text, opening, notice) = match started {
        Ok(started) => started,
        Err((failure, notice)) => {
            // MOD-37 M5 (H-7): the report reaches the tab before the refusal.
            if let Some(notice) = notice {
                frames.event(notice);
            }
            let message = failure.message();
            frames.to_stream(StoreReply::Failed {
                request: mode.request(&binding),
                message: message.clone(),
            });
            binding.close(&writer, RunStatus::Failed).await;
            frames.failed(message);
            // Plan D60. A failure to *spawn* is a fact about this box's row, not about the
            // conversation: the adapter it names is gone, moved by a self-update, or no longer
            // executable, and the row still says otherwise. It is refreshed here, in what is left
            // of this task's life — `run_chat` is spawned in production and awaited inline by the
            // harness, so this is off the worker's `select!` arm either way (`R-NF-3`) and
            // deterministic in a test. The command receiver goes first, so a command that arrives
            // meanwhile is refused as "this chat has ended" rather than queued for nobody.
            //
            // `Spawn` alone (blueprint H-8): `Unresolved` names the tool in its own message and
            // `Transport` is about the wire, not the row. And no transport fallback of any kind —
            // a CLI agent is its own registry row, never a degraded mode of an ACP one.
            if let (StartFailure::Driver(DriverError::Spawn(_)), Some(reprobe)) =
                (&failure, reprobe)
            {
                drop(commands);
                run_reprobe(reprobe).await;
            }
            return;
        }
    };

    frames.accept(StoreReply::ChatAccepted {
        step_id,
        session_ref: session.session_ref().cloned(),
        caps,
        prompts,
    });
    // MOD-37 M5 (H-8): a promoted chat's opening, written only once its start succeeded.
    // `resume_failed` was written before the fallback start; a fresh chat records none.
    if matches!(binding, ChatBinding::Promoted { .. }) && opening != StepOpening::ResumeFailed {
        record_opening(&writer, step_id, opening).await;
    }
    // H-7: after the acceptance, before the opening.
    if let Some(envelope) = notice {
        frames.event(envelope);
    }

    let now = Utc::now();
    match &binding {
        ChatBinding::Fresh(..) => {
            let sections = match mode {
                ChatMode::Help { sections, .. } => help_sections(sections),
                ChatMode::Conversation => prompt_sections(),
            };
            if let Err(err) = recorder.record_prompt(&opening_text, sections, now).await {
                tracing::error!(%err, "the prompt row could not be written");
            }
            frames.local("prompt", json!({ "text": opening_text }), now);
        }
        // ANA-5 criterion 18: the opening — the handoff prompt, or the resume sentence — is the
        // step's next `follow_up`, never a second `prompt` (which would rewrite the digest).
        ChatBinding::Promoted { .. } => {
            if let Err(err) = recorder.record_follow_up(&opening_text, now).await {
                tracing::error!(%err, "the opening's follow-up row could not be written");
            }
            frames.event(follow_up_frame(&opening_text, now));
        }
    }

    // Every call this session has seen, so a permission request can be evaluated against the tool
    // call it gates (`htui_agent::permission`).
    let mut calls: HashMap<String, ToolCallEvent> = HashMap::new();
    let mut status = RunStatus::Done;
    let mut last_stop = StopReason::EndTurn;
    // MOD-87 D1: the follow-ups a conversation was sent mid-turn, served between turns in order.
    let mut deferred: VecDeque<ChatCommand> = VecDeque::new();

    'chat: loop {
        match run_turn(
            session.as_mut(),
            &mut recorder,
            &mut ui_rx,
            &mut commands,
            &mut deferred,
            &policy,
            &mut calls,
            &frames,
            grace,
            mode.is_help(),
        )
        .await
        {
            Ok(TurnEnd::Done(stop)) => last_stop = stop,
            Ok(TurnEnd::Cancelled) => {
                status = RunStatus::Cancelled;
                last_stop = StopReason::Cancelled;
                break;
            }
            // The cap: the session is already cancelled and its two closing rows are already
            // written, so all that is left is how the *run* closes. `Failed` is §7's own word
            // ("marks the step failed"), and no `frames.failed` goes with it — plan D73 rules that
            // the `error` row the cap authored is the visibility, and it reached the tab through
            // the recorder's channel a moment ago.
            Ok(TurnEnd::CapExceeded) => {
                status = RunStatus::Failed;
                last_stop = StopReason::Cancelled;
                break;
            }
            Err(err) => {
                tracing::warn!(%err, "the chat session ended with a transport error");
                status = RunStatus::Failed;
                // The stop reason follows the **log**, not the error (review L-1). A turn that
                // failed *after* the cap fired has `error{cap_exceeded}` and `done{cancelled}` as
                // its last two rows — the H-2 path writes them from `finish` even when the flush
                // that was supposed to fails — so `Ended{EndTurn}` here would leave the tab's
                // closing frame contradicting the row underneath it. Every other failure keeps the
                // last turn's own reason, which is what it always was.
                if recorder.cap_breach().is_some() {
                    last_stop = StopReason::Cancelled;
                }
                frames.failed(err.to_string());
                break;
            }
        }

        // MOD-55 P4: a help session is one turn, ended exactly as a cancel between turns ends a
        // chat: nothing was cut, so the run closes `done` with the turn's own stop reason, and the
        // `Ended` below is the stream's last frame. A `ChatCancel` that raced the turn's end is
        // answered after the loop (MOD-55 review H1).
        if mode.is_help() {
            if let Err(err) = session.cancel(grace).await {
                tracing::debug!(%err, "the help session did not close gracefully");
            }
            drain(session.as_mut(), &mut recorder, &mut ui_rx, &frames).await;
            break;
        }

        // Between turns the session idles on the user, not on the wire: a closed transport is
        // noticed by the next command rather than here (a `next_event` here would end every chat
        // the moment its first turn closed). MOD-87 blueprint A-1: the wait leaves only to start
        // a turn or to end the chat. A refused command keeps it waiting; falling through to the
        // next turn with nothing sent would pull an idle session (`Closed` on the fake, a wedge
        // on a real transport). D2: the follow-ups deferred mid-turn go first, in order.
        let (text, reply) = loop {
            let command = match deferred.pop_front() {
                Some(command) => Some(command),
                None => commands.recv().await,
            };
            match command {
                // MOD-86 D8: scrubbed before it is sent. D5: a refusal is answered at the send's
                // own address, naming the section and the rule; nothing is sent, recorded or
                // framed, and the chat goes on waiting on the user.
                Some(ChatCommand::Send { text, reply }) => {
                    match scrub_section(&scrubber, &text, "follow-up") {
                        Ok(masked) => break (masked, reply),
                        Err(refused) => frames.reply(
                            &reply,
                            StoreReply::Failed {
                                request: "chat_send",
                                message: format!("not sent: {refused}"),
                            },
                        ),
                    }
                }
                Some(ChatCommand::Answer { reply, .. }) => {
                    frames.reply(
                        &reply,
                        StoreReply::Failed {
                            request: "chat_answer",
                            message: "no permission request is waiting".to_owned(),
                        },
                    );
                }
                // Ending a chat **between** turns is not a cancellation: nothing was cut, the user
                // is simply finished, and the run closes `done` with the last turn's own stop
                // reason (a turn cut mid-flight is the `TurnEnd::Cancelled` arm above, which
                // closes `cancelled`).
                Some(ChatCommand::Cancel { reply }) => {
                    let _ = session.cancel(grace).await;
                    drain(session.as_mut(), &mut recorder, &mut ui_rx, &frames).await;
                    if let Some(reply) = reply {
                        frames.reply(
                            &reply,
                            StoreReply::Chat(ChatFrame::Ended {
                                stop_reason: last_stop,
                            }),
                        );
                    }
                    break 'chat;
                }
                // The runtime is gone: end the session rather than leave a child running. Same
                // rule — no turn was open, so the run is done rather than cancelled.
                None => {
                    let _ = session.cancel(grace).await;
                    drain(session.as_mut(), &mut recorder, &mut ui_rx, &frames).await;
                    break 'chat;
                }
            }
        };
        if let Err(err) = session.send_follow_up(text.clone()).await {
            frames.reply(
                &reply,
                StoreReply::Failed {
                    request: "chat_send",
                    message: err.to_string(),
                },
            );
            status = RunStatus::Failed;
            frames.failed(err.to_string());
            break;
        }
        let at = Utc::now();
        if let Err(err) = recorder.record_follow_up(&text, at).await {
            tracing::error!(%err, "the follow-up row could not be written");
        }
        // **Once**, at the request's own address: the frame passes `App::is_fresh` from either
        // address, so sending it to the stream as well would render the same follow-up twice.
        // Every request is answered exactly once, including the ones that succeed
        // (`ChatCommand`'s contract).
        frames.reply(
            &reply,
            StoreReply::Chat(ChatFrame::Event(Box::new(follow_up_frame(&text, at)))),
        );
    }

    // MOD-55 review H1: every command is answered exactly once, so a help answers what is still
    // queued as it ends rather than dropping it with the receiver, and before its recorder closes
    // (its pinned frame order). A conversation answers its own at the very end (MOD-87 D3).
    if mode.is_help() {
        answer_queued(&mut deferred, &mut commands, &frames, last_stop).await;
    }

    if let Err(err) = recorder.finish().await {
        tracing::error!(%err, "the recorder did not close cleanly");
        status = RunStatus::Failed;
        let failure = chat_failure(&err);
        if let Some(failure) = &failure {
            binding.record_failure(&writer, failure).await;
        }
        // MOD-55 A-7: a refused row reached the tab as no frame (`Recorder::refuse` tells the UI
        // nothing), so a help's reply as the tab assembled it may be missing text. Saying so
        // before the `Ended` is what keeps a partial reply from being offered as a proposal. A
        // chat keeps its behaviour: its transcript shows the `scrub_residue` row on replay.
        if mode.is_help() {
            frames.failed(failure.unwrap_or_else(|| "the reply could not be recorded".to_owned()));
        }
    }
    binding.close(&writer, status).await;
    frames.ended(last_stop);
    // MOD-87 D3: a conversation answers what is still queued **last**. Blueprint D206 reads a
    // closed receiver as a returned task (`live_steps`, `bind_promoted`'s guard and sweep), so it
    // may close only once the run is closed and the stream has ended: closing earlier would let a
    // promotion bind this step while this chat still writes rows.
    if !mode.is_help() {
        answer_queued(&mut deferred, &mut commands, &frames, last_stop).await;
    }
}

/// Drives one turn: pulls events, records them, and serves commands throughout: while a request
/// is parked, and ahead of every pull.
///
/// This is [`htui_agent::record::pump`]'s shape with one difference the plan's D28 did not have:
/// `pump` cannot cross a parked permission request — `next_event` refuses while one is
/// outstanding, on every transport — so the pull and the command channel have to be served by the
/// same loop.
///
/// Commands are served **while pulling** too, ahead of the pull, in every mode (MOD-55 review H1
/// for a help, MOD-87 D1 for a chat), so an `Esc` mid-reply cancels the session at once rather
/// than after the agent's `Done`. Both transports' `next_event` is cancel-safe (an mpsc `recv`),
/// so a command that wins drops no event. `help` only decides what a mid-turn `Send` gets: a help
/// refuses it, a chat pushes it onto `deferred` for `run_chat` to send after the turn (the tab's
/// type-ahead).
#[expect(
    clippy::too_many_arguments,
    reason = "one turn's collaborators; a struct would rename the arity without reducing it"
)]
async fn run_turn(
    session: &mut dyn AgentSession,
    recorder: &mut Recorder<'_, Writer>,
    ui: &mut mpsc::Receiver<DriverEnvelope>,
    commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
    deferred: &mut VecDeque<ChatCommand>,
    policy: &PermissionPolicy,
    calls: &mut HashMap<String, ToolCallEvent>,
    frames: &Frames,
    grace: Duration,
    help: bool,
) -> Result<TurnEnd, DriverError> {
    let mut parked: Option<PermissionRequestId> = None;

    loop {
        if parked.is_some() {
            // Nothing may be pulled until the agent has its answer.
            match commands.recv().await {
                Some(ChatCommand::Answer {
                    request_id,
                    answer,
                    reply,
                }) => {
                    // A second tap on the same digit, or an answer that raced the frame saying it
                    // was already answered, is a stale request — **not** a reason to end the
                    // conversation. It is refused at its own address and the turn goes on.
                    if parked.as_ref() != Some(&request_id) {
                        frames.reply(
                            &reply,
                            StoreReply::Failed {
                                request: "chat_answer",
                                message: format!("no permission request `{request_id}` is waiting"),
                            },
                        );
                        continue;
                    }
                    session
                        .answer_permission(request_id.clone(), answer.clone())
                        .await?;
                    // **One** frame, addressed to the request that caused it: it passes
                    // `App::is_fresh` either way, and a second copy at the stream's address would
                    // render the same answer twice.
                    record_answer(
                        recorder,
                        &request_id,
                        &answer,
                        AnsweredBy::User,
                        frames,
                        Some(&reply),
                    )
                    .await;
                    parked = None;
                }
                Some(ChatCommand::Cancel { reply }) => {
                    session.cancel(grace).await?;
                    if let Some(request_id) = parked.take() {
                        record_answer(
                            recorder,
                            &request_id,
                            &PermissionAnswer::Cancelled,
                            AnsweredBy::Policy,
                            frames,
                            None,
                        )
                        .await;
                    }
                    drain(session, recorder, ui, frames).await;
                    if let Some(reply) = reply {
                        frames.reply(
                            &reply,
                            StoreReply::Chat(ChatFrame::Ended {
                                stop_reason: StopReason::Cancelled,
                            }),
                        );
                    }
                    return Ok(TurnEnd::Cancelled);
                }
                Some(ChatCommand::Send { reply, .. }) => {
                    frames.reply(
                        &reply,
                        StoreReply::Failed {
                            request: "chat_send",
                            message: "answer the permission request first".to_owned(),
                        },
                    );
                }
                None => return Ok(TurnEnd::Cancelled),
            }
            continue;
        }

        // The branches' futures are dropped before a handler runs, so the command arm may use
        // the session the pull borrowed.
        let pulled = tokio::select! {
            biased;
            command = commands.recv() => {
                match turn_command(help, deferred, session, recorder, ui, frames, grace, command)
                    .await
                {
                    Some(end) => return Ok(end),
                    None => continue,
                }
            }
            pulled = session.next_event() => pulled,
        };
        let Some(envelope) = pulled? else {
            // The stream ended without a `done`. That is a transport that died mid-turn, not a
            // turn that finished: reporting it as `EndTurn` would close the run `done`, leave no
            // `done` row in the log, and tell the tab nothing.
            return Err(DriverError::Closed);
        };
        let event = envelope.event.clone();
        // Plan D69 as amended (blueprint P-1): the recorder **detects** the per-run cap and this
        // loop — the one that holds the session in production — performs the cancel, through the
        // same `enforce_breach` `htui_agent::record::pump` calls. `pump` cannot be reused here
        // (`next_event` refuses while a permission request is parked, which is this function's
        // whole reason for existing), so the sequence is shared and the loops are not.
        if let Some(breach) = record(recorder, envelope, ui, frames).await {
            enforce_cap_breach(session, recorder, breach).await?;
            // The two closing rows the sequence just wrote, as frames: `enforce_breach` records
            // through the recorder's channel like everything else, and nothing else drains it.
            forward(ui, frames);
            return Ok(TurnEnd::CapExceeded);
        }

        match event {
            DriverEvent::ToolCall(call) => {
                calls.insert(call.tool_call_id.clone(), call);
            }
            DriverEvent::PermissionRequest(request) => {
                let call = request.tool_call_id.as_ref().and_then(|id| calls.get(id));
                // Stages 1 and 2 of ANA-4 §4.3 decide here, where the recorder is; stage 3 parks
                // the request and the user decides.
                match htui_agent::permission::evaluate(policy, call, &request.options) {
                    Some(answered) => {
                        let answer = PermissionAnswer::Selected(answered.option_id.clone());
                        session
                            .answer_permission(request.request_id.clone(), answer.clone())
                            .await?;
                        tracing::info!(
                            stage = ?answered.stage,
                            reason = %answered.reason,
                            "a permission request was answered by policy"
                        );
                        record_answer(
                            recorder,
                            &request.request_id,
                            &answer,
                            AnsweredBy::Policy,
                            frames,
                            None,
                        )
                        .await;
                    }
                    None => parked = Some(request.request_id.clone()),
                }
            }
            DriverEvent::Done(done) => return Ok(TurnEnd::Done(done.stop_reason)),
            _ => {}
        }
    }
}

/// A command a turn read while pulling, nothing parked: a help's (MOD-55 review H1) or a chat's
/// (MOD-87 D1). `Some` ends the turn; every command is answered at its own address, once.
///
/// A cancel ends the session now, as the parked path's does: the run closes `cancelled` and the
/// cancel is answered `Ended{Cancelled}`. A runtime that let go of the channel ends it the same
/// way, with nobody to answer. Nothing is parked, so `Answer` is refused and the turn goes on. A
/// help has no follow-up, so its `Send` is refused too; a chat's is pushed onto `deferred` and
/// sent once the turn is done, in order (the tab's type-ahead, `chat/mod.rs`'s `submit`).
#[expect(
    clippy::too_many_arguments,
    reason = "one turn's collaborators plus the command"
)]
async fn turn_command(
    help: bool,
    deferred: &mut VecDeque<ChatCommand>,
    session: &mut dyn AgentSession,
    recorder: &mut Recorder<'_, Writer>,
    ui: &mut mpsc::Receiver<DriverEnvelope>,
    frames: &Frames,
    grace: Duration,
    command: Option<ChatCommand>,
) -> Option<TurnEnd> {
    let reply = match command {
        Some(ChatCommand::Cancel { reply }) => reply,
        None => None,
        Some(ChatCommand::Send { reply, .. }) if help => {
            frames.reply(
                &reply,
                StoreReply::Failed {
                    request: "chat_send",
                    message: "a help turn takes no follow-up".to_owned(),
                },
            );
            return None;
        }
        Some(command @ ChatCommand::Send { .. }) => {
            deferred.push_back(command);
            return None;
        }
        Some(ChatCommand::Answer {
            request_id, reply, ..
        }) => {
            frames.reply(
                &reply,
                StoreReply::Failed {
                    request: "chat_answer",
                    message: format!("no permission request `{request_id}` is waiting"),
                },
            );
            return None;
        }
    };
    // Logged and not returned: the kill that follows a failed graceful cancel still ends the
    // session, and the cancel is owed its answer either way.
    if let Err(err) = session.cancel(grace).await {
        tracing::debug!(%err, "the session did not cancel gracefully");
    }
    drain(session, recorder, ui, frames).await;
    if let Some(reply) = reply {
        frames.reply(
            &reply,
            StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled,
            }),
        );
    }
    Some(TurnEnd::Cancelled)
}

/// What is still queued when a chat ends, each answered once at its own address: a help's
/// (MOD-55 review H1) and a conversation's (MOD-87 D3).
///
/// The receiver is closed first, so a command sent from now on is refused by the runtime as "this
/// chat has ended" and none can slip in behind this drain. The follow-ups deferred mid-turn go
/// first: they arrived before anything still in the channel. A cancel is answered as a chat
/// answers a cancel between turns — `Ended` with the last stop reason, which is the stream's own
/// closing frame too, so the tab's `Cancelling` closes on either; a send or an answer has nothing
/// left to reach and is refused with the runtime's sentence.
///
/// Placement: a help calls this before its recorder closes; a conversation as the very last thing
/// it does, because closing the receiver is what tells `live_steps` and `bind_promoted` the task
/// has returned (blueprint D206).
async fn answer_queued(
    deferred: &mut VecDeque<ChatCommand>,
    commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
    frames: &Frames,
    last_stop: StopReason,
) {
    commands.close();
    for command in deferred.drain(..) {
        answer_ended(frames, command, last_stop);
    }
    while let Some(command) = commands.recv().await {
        answer_ended(frames, command, last_stop);
    }
}

/// One command [`answer_queued`] found, answered as an ended chat answers it.
fn answer_ended(frames: &Frames, command: ChatCommand, last_stop: StopReason) {
    let (reply, answer) = match command {
        ChatCommand::Cancel { reply: None } => return,
        ChatCommand::Cancel { reply: Some(reply) } => (
            reply,
            StoreReply::Chat(ChatFrame::Ended {
                stop_reason: last_stop,
            }),
        ),
        ChatCommand::Send { reply, .. } => (reply, ended("chat_send")),
        ChatCommand::Answer { reply, .. } => (reply, ended("chat_answer")),
    };
    frames.reply(&reply, answer);
}

/// The runtime's "this chat has ended" refusal, as `request`.
fn ended(request: &'static str) -> StoreReply {
    StoreReply::Failed {
        request,
        message: "this chat has ended".to_owned(),
    }
}

/// Records one envelope, forwards the scrubbed copy the recorder made of it, and hands back the
/// per-run cap verdict.
///
/// The frame comes from the recorder's own channel, never from the envelope this function was
/// handed: what reaches the screen must be masked exactly as what reached the store (`R-SEC-3`).
///
/// A recording failure is logged and **not** returned, as it always was: the turn goes on and
/// `finish` reports it, and there is no verdict to answer because the call that failed produced
/// none.
///
/// That last clause is the whole of it, and it used to read "a row the store never took spent
/// nothing" — which was wrong on one path (review M-1). A `usage` row is summed and compared
/// **before** the flush that persists it, so a store that refuses that flush leaves a session
/// whose spend is counted and whose cap is spent. The recorder therefore hands the verdict back on
/// that path rather than the error (`Recorder::record_unreadable`), and this arm's `None` means
/// only what it says: nothing to cancel over.
async fn record(
    recorder: &mut Recorder<'_, Writer>,
    envelope: DriverEnvelope,
    ui: &mut mpsc::Receiver<DriverEnvelope>,
    frames: &Frames,
) -> Option<CapBreach> {
    let breach = match recorder.record(envelope).await {
        Ok(breach) => breach,
        Err(err) => {
            tracing::error!(%err, "an event could not be recorded");
            None
        }
    };
    forward(ui, frames);
    breach
}

/// Drains the recorder's render channel into the reply stream.
///
/// Extracted from [`record`] because the cap's closing sequence writes two rows without going
/// through it, and their frames have to reach the tab the same way every other row's does.
fn forward(ui: &mut mpsc::Receiver<DriverEnvelope>, frames: &Frames) {
    while let Ok(frame) = ui.try_recv() {
        frames.event(frame);
    }
}

/// Pulls what is left of a cancelled session into the log.
async fn drain(
    session: &mut dyn AgentSession,
    recorder: &mut Recorder<'_, Writer>,
    ui: &mut mpsc::Receiver<DriverEnvelope>,
    frames: &Frames,
) {
    while let Ok(Some(envelope)) = session.next_event().await {
        let done = matches!(envelope.event, DriverEvent::Done(_));
        // The cap verdict is discarded here on purpose: this session is already being cancelled,
        // and a second cancel over a row pulled *by* the first would be a cancel of a cancel.
        record(recorder, envelope, ui, frames).await;
        if done {
            break;
        }
    }
}

/// Writes the `permission_answer` row and its frame.
async fn record_answer(
    recorder: &mut Recorder<'_, Writer>,
    request_id: &PermissionRequestId,
    answer: &PermissionAnswer,
    by: AnsweredBy,
    frames: &Frames,
    // Where the frame goes: the request that asked, when a user's answer caused it, else the
    // stream's own address (a policy answer nobody asked for).
    to: Option<&ReplyAddr>,
) {
    let (option_id, cancelled) = match answer {
        PermissionAnswer::Selected(option_id) => (Some(option_id.clone()), false),
        PermissionAnswer::Cancelled => (None, true),
    };
    let at = Utc::now();
    if let Err(err) = recorder
        .record_permission_answer(request_id, option_id.as_deref(), by, cancelled, at)
        .await
    {
        tracing::error!(%err, "the permission answer row could not be written");
    }
    let frame = DriverEnvelope {
        event: DriverEvent::Other(OtherEvent {
            update: "permission_answer".to_owned(),
            // The **same** key set the recorder writes, `denied` included (D94). A live frame and
            // the row it replays as are read by one function
            // (`chat/transcript.rs::resolve_permission`), so a key present in one and absent in the
            // other is a transcript that renders differently depending on whether you are watching
            // it or reopening it — which is the asymmetry D94 was raised to close, in its other
            // direction.
            //
            // The expression is `record_permission_answer`'s own: `htui` authors exactly two
            // answers, a picked option and a cancellation, so neither is ever a refusal. It is
            // written out rather than defaulted so that the day a third kind of answer exists, this
            // reads as a claim to re-check instead of as a `false` nobody chose.
            body: json!({
                "request_id": request_id.as_str(),
                "option_id": option_id,
                "by": by.as_str(),
                "cancelled": cancelled,
                "denied": option_id.is_none() && !cancelled,
            }),
        }),
        raw: None,
        at,
    };
    match to {
        Some(addr) => frames.reply(addr, StoreReply::Chat(ChatFrame::Event(Box::new(frame)))),
        None => frames.event(frame),
    }
}

/// The frame a follow-up produces, shaped as the `other` row the tab renders.
fn follow_up_frame(text: &str, at: DateTime<Utc>) -> DriverEnvelope {
    DriverEnvelope {
        event: DriverEvent::Other(OtherEvent {
            update: "follow_up".to_owned(),
            body: json!({ "text": text }),
        }),
        raw: None,
        at,
    }
}

/// The `sections[]` of the `prompt` row.
///
/// A chat's prompt is what the user typed, so it is one section. ANA-5's assembler fills this with
/// the real section list in milestone 9, and the row's shape does not change when it does.
fn prompt_sections() -> Value {
    json!([{ "name": "chat", "tokens": Value::Null, "trimmed": false }])
}

/// MOD-10 D6: the `run.failure` a chat records when its recorder refused a payload, or `None`
/// for any other recorder error (which closes `failed` with no text, as before). Names the rule,
/// never the text or the JSON pointer.
fn chat_failure(err: &RecordError) -> Option<String> {
    match err {
        RecordError::Unmasked(unmasked) => {
            Some(htui_orch::RunFailure::scrub_refused("chat", unmasked).to_string())
        }
        RecordError::Store(_) | RecordError::Encode(_) => None,
    }
}

/// Closes the chat's `run` / `run_step` pair, so it stops counting as an active run. Whether the
/// close landed; a failure is logged here.
async fn close_run(writer: &Writer, chat: &ChatRunSpec, status: RunStatus) -> bool {
    match writer
        .finish_chat_run(chat.run_id, chat.step_id, status, Utc::now())
        .await
    {
        Ok(()) => true,
        Err(err) => {
            tracing::error!(%err, "the chat run could not be closed");
            false
        }
    }
}

/// The `session_started` banner body, for a caller that wants the agent-side id out of a frame.
#[must_use]
pub fn session_ref_of(envelope: &DriverEnvelope) -> Option<&str> {
    match &envelope.event {
        DriverEvent::Other(other) if other.update == SESSION_STARTED => {
            other.body.get("session_id").and_then(Value::as_str)
        }
        _ => None,
    }
}

/// Renders a store error into the reply the asking view receives.
fn failed(request: &'static str, err: &StoreError) -> StoreReply {
    StoreReply::Failed {
        request,
        message: err.to_string(),
    }
}

/// `tests/rust/write_executable.rs`: a fixture executable written without the `ETXTBSY` window
/// (TOOL-16), as `htui`'s `it` binary and `htui-agent`'s `docker::testkit` include it.
#[cfg(test)]
#[path = "../../../tests/rust/write_executable.rs"]
mod write_executable;

#[cfg(test)]
pub(crate) mod tests;
