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
    /// MOD-136 M3 S8: a coordinator turn, whose commands take `Cancel` only: `ChatSend` and
    /// `ChatAnswer` for it are refused with a pointer to the requests that serve it.
    coordinator: bool,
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
    /// MOD-136 M3 S3: the lease owner every coordinator turn this process hosts is minted under:
    /// one id per process, so a turn's refresh and finish are fenced to the process that opened it.
    lease_owner: uuid::Uuid,
    /// MOD-136 M3 S4: htui's config root, under which a coordinator turn's directory lives
    /// (`htui_orch::coordinator::coordinator_dir`); `None` refuses a coordinator message.
    coordinator_root: Option<std::path::PathBuf>,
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
            lease_owner: uuid::Uuid::now_v7(),
            coordinator_root: None,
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
        let runtime =
            Self::new(DriverFactory::production()).with_installer(InstallConfig::default());
        // MOD-136 M3 S4: a config root that cannot be found leaves coordinator messages refused.
        match htui_store::identity::config_root() {
            Ok(root) => runtime.with_coordinator_root(root),
            Err(err) => {
                tracing::warn!(%err, "no config root: coordinator turns are not hosted");
                runtime
            }
        }
    }

    /// Where a coordinator turn's directory lives (MOD-136 M3 S4): `root/coordinator/<project>`.
    #[must_use]
    pub fn with_coordinator_root(mut self, root: std::path::PathBuf) -> Self {
        self.coordinator_root = Some(root);
        self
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
}

/// MOD-37 M5: what a promoted chat opens with when resuming the step's own session fails: the
/// session it tried, and the handoff prompt the engine built for this promotion.
#[derive(Debug, Clone)]
struct ResumeFallback {
    session_ref: AgentSessionRef,
    handoff: String,
}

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

/// The reply-channel side of one chat: one address, one sender, one place frames are shaped.
struct Frames {
    tx: mpsc::UnboundedSender<ReplyEnvelope>,
    stream: Stream,
}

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

mod chat;
mod coordinator;
mod delivery;
mod installs;
mod probes;
mod serve;
mod verbs;
pub use chat::*;
use delivery::*;
use installs::*;
pub use probes::*;

/// `tests/rust/write_executable.rs`: a fixture executable written without the `ETXTBSY` window
/// (TOOL-16), as `htui`'s `it` binary and `htui-agent`'s `docker::testkit` include it.
#[cfg(test)]
#[path = "../../../tests/rust/write_executable.rs"]
mod write_executable;

#[cfg(test)]
pub(crate) mod tests;
