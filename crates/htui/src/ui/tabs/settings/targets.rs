//! The targets section of the Settings tab (MOD-44 M3, P37, P41, P43): every non-retired target
//! on the left, the selected one's detail on the right, and the keys that add a docker or an ssh
//! target, probe one from this box and retire one.
//!
//! A section like `Boxes`: the read is unscoped, every reply replaces the list whole and the
//! selection is kept by id. It holds no store handle (`R-NF-3`): the read, the add and the retire
//! are served by [`crate::target_settings`] in the store loop, the probe by the agent runtime
//! (P39). One write at a time (`busy`), one probe at a time (`probing`), and every write is
//! followed by a fresh read.
//!
//! A `local` target and a docker target another machine runs are read only (P37): `p` and `d`
//! refuse on them with the worker's own sentences, so the refusal reads the same from either side.
//! An ssh or ssh_docker target is any box's to probe and retire (MOD-131 D1). The add form opens
//! on its name, below a `kind` choice row (`docker`, `ssh`, `ssh_docker`) whose kind picks the
//! fields (MOD-131 P12, M3 P46).
//! Offline (no writer) the list is the mirror's and `n`, `p` and `d` refuse with the house
//! offline sentence. The login commands are derived on every read (P40) and drawn on lines of
//! their own below their `run:` label, across the whole detail pane and broken only at spaces,
//! so a word of one is never split and the lines copy back as the command (MOD-44 R1 S-M1).
//!
//! MOD-131 M4 P60: `a` on a bound ssh or ssh_docker target opens its agents list in place of the
//! detail: every enabled agent, the bound box's status, and whether it installs in-app. `i`
//! plans an install there, the plan's frame opens the install question, `y` sends the plan back
//! unchanged, and `x` cancels; the stream's frames act here only while this section owns one
//! (MOD-179 M2-D4), as Settings › Agents and Settings › Boxes do for theirs.

use core::cell::Cell;

use chrono::{DateTime, Utc};
use crossterm::event::KeyEvent;
use htui_agent::docker::container::DockerLocator;
use htui_agent::docker::{home_volume, not_linux};
use htui_agent::install::PlanError;
use htui_agent::install::target::{
    TargetInstallDone, TargetInstallPlan, target_install_kind_refused,
};
use htui_agent::shell::quote;
use htui_agent::ssh::docker::SshDockerLocator;
use htui_agent::ssh::{
    SshLocator, ssh_host_refused, ssh_not_linux, ssh_port_refused, ssh_user_refused,
};
use htui_agent::{InstallPhase, ManualSteps};
use htui_core::model::{AgentId, Scope, TargetId, TargetKind, target_not_bound};
use htui_core::store::StoreError;
use htui_store::DATABASE_UNREACHABLE;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use super::agents::{CANCELLING, phase_cell};
use crate::agent_worker::{
    PROBE_TARGET, TARGET_INSTALL_RUNNING, TARGET_PROBE_RUNNING, probe_kind_refused,
};
use crate::app::{Ctx, Handled};
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::store_worker::{InstallFrame, StoreReply, StoreRequest};
use crate::target_settings::{
    READ_NAME, REQUEST_NAMES, TargetAgent, TargetRow, TargetsSnapshot, check_add, check_add_ssh,
    check_add_ssh_docker, image_refused, target_elsewhere, why,
};
use crate::ui::cells;
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::form;
use crate::ui::kit::list::{self, RowKind};
use crate::ui::kit::pane::ScrollSpan;
use crate::ui::kit::text::{Tone, notice, wrapped};
use crate::ui::kit::{chips::key_line, modal::modal_rest};
use crate::ui::tabs::settings::{SectionId, SettingsSection, answers, asked, is_error};
use crate::ui::{FieldOutcome, TextField, Theme};

/// The Browse keys over a writable list: `j/k move · n new · p probe · d retire · r reload` with
/// the default keys.
pub const HINT_BROWSE: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::New, "new"),
    Hint::One(Act::TargetsProbe, "probe"),
    Hint::One(Act::TargetsRetire, "retire"),
    Hint::One(Act::Reload, "reload"),
];

/// The Browse keys over a bound ssh or ssh_docker target (MOD-131 M4 P60): `a` lists its agents.
pub const HINT_BROWSE_AGENTS: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::New, "new"),
    Hint::One(Act::TargetsProbe, "probe"),
    Hint::One(Act::TargetsRetire, "retire"),
    Hint::One(Act::TargetsAgents, "agents"),
    Hint::One(Act::Reload, "reload"),
];

/// [`HINT_BROWSE`] while this section's install is planned or runs (MOD-131 M4 P60): `x` still
/// stops it once the agents list is left.
pub const HINT_BROWSE_CANCEL: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::New, "new"),
    Hint::One(Act::TargetsProbe, "probe"),
    Hint::One(Act::TargetsRetire, "retire"),
    Hint::One(Act::TargetsCancel, "cancel install"),
    Hint::One(Act::Reload, "reload"),
];

/// [`HINT_BROWSE_AGENTS`] while this section's install is planned or runs (MOD-131 M4 P60).
pub const HINT_BROWSE_AGENTS_CANCEL: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::New, "new"),
    Hint::One(Act::TargetsProbe, "probe"),
    Hint::One(Act::TargetsRetire, "retire"),
    Hint::One(Act::TargetsAgents, "agents"),
    Hint::One(Act::TargetsCancel, "cancel install"),
    Hint::One(Act::Reload, "reload"),
];

/// The agents list's keys (MOD-131 M4 P60), with no install of this section's planned or running.
pub const HINT_AGENTS: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::TargetsInstall, "install"),
    Hint::One(Act::Reload, "reload"),
    Hint::One(Act::Back, "back"),
];

/// The agents list's keys while this section's install is planned or runs (MOD-131 M4 P60).
pub const HINT_AGENTS_RUNNING: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::TargetsCancel, "cancel"),
    Hint::One(Act::Reload, "reload"),
    Hint::One(Act::Back, "back"),
];

/// The install question's keys (MOD-131 M4 P60): `y install · n/Esc cancel` by default.
pub const HINT_CONSENT: HintSpec = &[
    Hint::One(Act::ConfirmYes, "install"),
    Hint::All(Act::ConfirmNo, "cancel"),
];

/// The Browse keys offline: the list moves and reloads; every write refuses.
pub const HINT_OFFLINE: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::Reload, "reload"),
];

/// The Browse keys before the first read and over a refused one.
pub const HINT_RELOAD: HintSpec = &[Hint::One(Act::Reload, "reload")];

/// The add form's keys: `Tab/Shift+Tab field · ←/→ choose · Enter add · Esc cancel` with the
/// compiled keys; `choose` cycles the kind row (MOD-131 P12).
pub const HINT_FORM: HintSpec = &[
    Hint::Pair(Act::FormNextField, Act::FormPrevField, "field"),
    Hint::Glyphs(Act::ChoicePrev, Act::ChoiceNext, "choose"),
    Hint::One(Act::FieldSubmit, "add"),
    Hint::One(Act::FieldCancel, "cancel"),
];

/// The retire question's keys: `y retire · n/Esc stop`.
pub const HINT_CONFIRM: HintSpec = &[
    Hint::One(Act::ConfirmYes, "retire"),
    Hint::All(Act::ConfirmNo, "stop"),
];

/// The section's title, in the strip.
pub const TITLE: &str = "Targets";

/// Before the first read answered.
pub const NOT_READ: &str = "targets not read yet";

/// The opening of a refused read, drawn `{UNAVAILABLE}: {message}`.
pub const UNAVAILABLE: &str = "targets unavailable";

/// A read with no target in it (the local one is seeded, so only a broken store shows this).
pub const NO_TARGETS: &str = "no target is listed";

/// A `local` target's detail (P37): it is this machine, probed with its box.
pub const LOCAL_NOTE: &str = "this machine's own target; probe it in Settings \u{203a} Boxes";

/// The detail of another box's `local` target (MOD-44 R1 S-L2): `host` is that box.
#[must_use]
pub fn local_elsewhere(host: &str) -> String {
    format!("{host}'s own target; probe it on that machine")
}

/// The detail's `collect asks` line (Q-1): where the paths a collect asks about are set.
pub const COLLECT_POINTER: &str = "per project: collect_confirm_paths in Settings \u{203a} Prompt";

/// The `logins` line when every agent the probe found is logged in (P40).
pub const ALL_LOGGED_IN: &str = "all logged in";

/// A target with no container box (P37).
pub const NO_CONTAINER: &str = "none yet";

/// A digest never recorded.
pub const NOT_PROBED: &str = "not probed";

/// The add form's header for a docker target.
pub const DOCKER_FORM_HEADER: &str = "new docker target, bound to a container of this box";

/// The add form's header for an ssh target (MOD-131 P12).
pub const SSH_FORM_HEADER: &str = "new ssh target, a machine this box reaches by ssh";

/// The add form's header for an ssh_docker target (MOD-131 M3 P46).
pub const SSH_DOCKER_FORM_HEADER: &str =
    "new ssh_docker target, a container on a machine this box reaches by ssh";

/// The add form's header for `kind`.
#[must_use]
pub fn form_header(kind: TargetKind) -> &'static str {
    match kind {
        TargetKind::Ssh => SSH_FORM_HEADER,
        TargetKind::SshDocker => SSH_DOCKER_FORM_HEADER,
        _ => DOCKER_FORM_HEADER,
    }
}

/// A probed target whose prober is not listed, or predates `probed_by` (MOD-131 P12).
pub const UNKNOWN_PROBER: &str = "an unknown box";

/// The status cell of a row whose probe runs.
pub const PROBING: &str = "probing\u{2026}";

/// The status cell of a docker row read offline: its status needs the server.
pub const OFFLINE_STATUS: &str = "offline";

/// The agents list's header word (MOD-131 M4 P60): ` agents on target <name>`.
pub const AGENTS_TITLE: &str = "agents";

/// An agents list row whose agent declares no in-app source (MOD-131 M4 P60, P62).
pub const NO_INSTALL_SOURCE: &str = "no in-app source";

/// An agents list row whose agent declares an in-app source (MOD-131 M4 P60).
pub const INSTALLABLE: &str = "installable";

/// An agents list with no enabled agent in it (MOD-131 M4 P60).
pub const NO_AGENTS: &str = "no agent is enabled";

/// What the section says of an install the user turned down (MOD-131 M4 P60).
pub const DECLINED: &str = "install declined";

/// What the section says of an install that was stopped (MOD-131 M4 P60).
pub const CANCELLED: &str = "install cancelled";

/// `i` while this section's install is planned or runs (MOD-131 M4 P60).
pub const INSTALL_RUNNING: &str = "an install is already running";

/// The hint's sign of an install question that waits behind another view (MOD-131 M4 P60).
const QUESTION_WAITS: &str = "an install question waits";

/// [`StoreRequest::TargetInstallPlan`]'s and [`StoreRequest::TargetInstallConfirm`]'s names:
/// their refusals are the shell's sentence, and this section returns to `Idle` (MOD-131 M4 P60).
const TARGET_INSTALL_NAMES: [&str; 2] = ["target_install_plan", "target_install_confirm"];

/// [`StoreRequest::InstallCancel`]'s name, shared with an agent's and a code tool's cancel.
const CANCEL_NAME: &str = "install_cancel";

/// What the install acts of [`views::TARGETS_AGENTS`] the install question swallows rather than
/// passes (Boxes' `BOXES_CONSENT_SWALLOWS`): the row under the question cannot move.
const CONSENT_SWALLOWS: &[Act] = &[
    Act::ListDown,
    Act::ListUp,
    Act::TargetsInstall,
    Act::TargetsCancel,
    Act::Reload,
];

/// Why `a` does not open `row`'s agents list (MOD-131 M4 P52, P60), in the worker's own words:
/// a kind the in-app install does not reach, a build that drives no ssh, or a target no probe
/// has bound yet.
fn agents_refusal(row: &TargetRow) -> Option<String> {
    if !matches!(row.target.kind, TargetKind::Ssh | TargetKind::SshDocker) {
        return Some(target_install_kind_refused(
            &row.target.name,
            row.target.kind,
        ));
    }
    if !cfg!(target_os = "linux") {
        return Some(ssh_not_linux());
    }
    if row.target.box_id.is_none() {
        return Some(target_not_bound(&row.target.name));
    }
    None
}

/// The one line a finished target install leaves (MOD-131 M4 P59), and whether it is a failure:
/// the remote pipeline's or the re-probe's.
fn done_notice(done: &TargetInstallDone) -> (String, bool) {
    let failed = matches!(
        done.remote,
        htui_agent::install::target::RemoteInstallOutcome::Failed { .. }
    ) || done.verdict.is_err();
    (done.notice(), failed)
}

/// The add form's text fields for `kind`, in focus order below the `kind` row (MOD-131 P12): a
/// docker target's name and image; an ssh target's name, host, user and port (the last two
/// optional); an ssh_docker target's those four and its image (MOD-131 M3 P46).
#[must_use]
pub fn field_labels(kind: TargetKind) -> &'static [&'static str] {
    match kind {
        TargetKind::Ssh => &["name", "host", "user", "port"],
        TargetKind::SshDocker => &["name", "host", "user", "port", "image"],
        _ => &["name", "image"],
    }
}

/// The kinds the add form offers on this build: only what runs here, so none off Linux.
fn add_kinds() -> Vec<TargetKind> {
    let mut kinds = Vec::new();
    if TargetKind::Docker.runnable() {
        kinds.push(TargetKind::Docker);
    }
    if cfg!(target_os = "linux") {
        kinds.push(TargetKind::Ssh);
        kinds.push(TargetKind::SshDocker);
    }
    kinds
}

/// The list pane's width: the kit's one-cell gutter, 27 cells of label and the one-column gap to
/// the detail pane (Boxes' width).
const LIST_WIDTH: u16 = 29;

/// The detail form's label column (Boxes').
const LABEL_WIDTH: u16 = 14;

/// How many hex digits of the image digest the detail shows.
const DIGEST_SHOWN: usize = 12;

/// `d` on a `local` target (P37): it is never retired.
#[must_use]
pub fn local_not_retired(name: &str) -> String {
    format!("target {name} is this machine's own target; it is not retired")
}

/// `d` on another box's `local` target (MOD-44 R1 S-L2): `host` is that box.
#[must_use]
pub fn local_elsewhere_not_retired(name: &str, host: &str) -> String {
    format!("target {name} is {host}'s own target; it is not retired")
}

/// The retire question of a target with no volume, bound to a box (MOD-131 P12), before its
/// answers.
#[must_use]
pub fn retire_remote_question(name: &str) -> String {
    format!("retire target {name}? Its remote box stays listed in Settings \u{203a} Boxes.")
}

/// The retire question of a target with no volume and no box yet (an ssh target no probe has
/// bound, MOD-131 R1), before its answers.
#[must_use]
pub fn retire_unbound_question(name: &str) -> String {
    format!(
        "retire target {name}? It has no box yet; nothing stays listed in Settings \u{203a} Boxes."
    )
}

/// The retire question (P41), before its answers.
#[must_use]
pub fn retire_question(name: &str, id: TargetId) -> String {
    format!(
        "retire target {name}? Its container box stays listed in Settings \u{203a} Boxes; the \
         logins volume {} is kept.",
        home_volume(id)
    )
}

/// A retire that applied (P41): the volume is the person's to remove.
#[must_use]
pub fn retired(name: &str, id: TargetId) -> String {
    retired_with(name, &format!("docker volume rm {}", home_volume(id)))
}

/// The retire question of a bound ssh_docker target (MOD-131 M3 F3), before its answers: its
/// boxes stay listed, and its logins volume is kept on the remote's docker.
#[must_use]
pub fn retire_remote_container_question(name: &str, id: TargetId) -> String {
    format!(
        "retire target {name}? Its container box and its remote machine stay listed in Settings \
         \u{203a} Boxes; the logins volume {} is kept on the remote.",
        home_volume(id)
    )
}

/// The command a person runs to remove target `id`'s logins volume on `locator`'s remote
/// (MOD-131 M3 F3): `ssh [-p <port>] [-l <user>] -- <host> docker volume rm htui-home-<id>`,
/// each word quoted as the login command's are, as `docs/htui-ssh.md` gives it.
#[must_use]
pub fn remote_volume_removal(locator: &SshLocator, id: TargetId) -> String {
    let mut words = vec!["ssh".to_owned()];
    if let Some(port) = locator.port {
        words.extend(["-p".to_owned(), port.to_string()]);
    }
    if let Some(user) = &locator.user {
        words.extend(["-l".to_owned(), quote(user)]);
    }
    words.extend(["--".to_owned(), quote(&locator.host)]);
    format!("{} docker volume rm {}", words.join(" "), home_volume(id))
}

/// A retire of a bound ssh_docker target that applied (MOD-131 M3 F3): `command`
/// ([`remote_volume_removal`]) removes its logins volume on the remote.
#[must_use]
pub fn retired_remote_container(name: &str, command: &str) -> String {
    retired_with(name, command)
}

/// A retire that applied, with the command that removes the logins it kept.
fn retired_with(name: &str, command: &str) -> String {
    format!("retired target {name} \u{b7} {command} removes its logins")
}

/// A retire of a target with no volume that applied (MOD-131 P12): nothing is the person's to
/// remove here.
#[must_use]
pub fn retired_remote(name: &str) -> String {
    format!("retired target {name}")
}

/// `n` on a build that offers no kind (off Linux, MOD-131 R1): docker's refusal and ssh's, so
/// neither kind reads as offered.
#[must_use]
pub fn no_add_kind() -> String {
    format!("{}; {}", not_linux(), ssh_not_linux())
}

/// A retire whose token was spent under the question (P41, M1 P12): nothing was written, the
/// list is fresh, and `retire` (the label of `settings.targets.retire`) asks again. Starts
/// `changed elsewhere`, so `is_error` draws it in `theme.error`.
#[must_use]
pub fn retire_stale(retire: Option<&str>) -> String {
    match retire {
        Some(key) => {
            format!("changed elsewhere; nothing was retired \u{2014} reloaded; {key} asks again")
        }
        None => "changed elsewhere; nothing was retired \u{2014} reloaded".to_owned(),
    }
}

/// An add that applied (P38): the new row is selected, and `probe` (the label of
/// `settings.targets.probe`) probes it.
#[must_use]
pub fn added(name: &str, probe: Option<&str>) -> String {
    match probe {
        Some(key) => format!("added target {name} \u{b7} {key} probes it"),
        None => format!("added target {name}"),
    }
}

/// What a second write is told while the first is still out, in words.
fn in_flight(busy: &str) -> String {
    let doing = match busy {
        "add_docker_target" | "add_ssh_target" | "add_ssh_docker_target" => "adding the target",
        "retire_target" => "retiring the target",
        _ => "writing",
    };
    format!("still {doing} \u{2014} wait for the store's answer")
}

/// The add request's name, `busy` while it is out.
const ADD_NAME: &str = REQUEST_NAMES[1];

/// The retire request's name, `busy` while it is out.
const RETIRE_NAME: &str = REQUEST_NAMES[2];

/// The ssh add request's name, `busy` while it is out (MOD-131 P12).
const ADD_SSH_NAME: &str = REQUEST_NAMES[3];

/// The ssh_docker add request's name, `busy` while it is out (MOD-131 M3 P46).
const ADD_SSH_DOCKER_NAME: &str = REQUEST_NAMES[4];

/// Whether `busy` is one of the adds.
fn is_add(busy: Option<&str>) -> bool {
    matches!(busy, Some(ADD_NAME | ADD_SSH_NAME | ADD_SSH_DOCKER_NAME))
}

/// `Settings › Targets` (MOD-44 M3, P37).
#[derive(Debug, Default)]
pub struct TargetsSection {
    /// The last `Targets` or `TargetsStale`; `None` before the first.
    snapshot: Option<TargetsSnapshot>,
    /// Why the read was refused; cleared by the next snapshot.
    unavailable: Option<String>,
    /// The selected target, by id, so a reload that inserts a row does not move it.
    selected: Option<TargetId>,
    /// Browse, the add form, or the retire question.
    mode: Mode,
    /// The write in flight, by request name; one at a time.
    busy: Option<&'static str>,
    /// The target whose probe runs (P39): its row says [`PROBING`]. Cleared by `TargetProbed`
    /// or the probe's `Failed`.
    probing: Option<TargetId>,
    /// How far the target install this section asked for has got (MOD-131 M4 P60).
    install: Install,
    /// The one notice line; drawn in `theme.error` when `is_error` says so or it is a refusal.
    notice: Option<Notice>,
    /// The list's scroll as of the last render, for the Settings pane's scrollbar.
    scroll: Cell<Option<ScrollSpan>>,
}

/// What the section is doing.
#[derive(Debug, Default)]
enum Mode {
    /// The list and the detail; captures nothing.
    #[default]
    Browse,
    /// `n`: the add form.
    Add(Form),
    /// `d`: the retire question, then the retire in flight.
    Retire(Question),
    /// `a` (MOD-131 M4 P60): a target's agents list in place of the detail, and the install
    /// question over it while a plan for that target waits.
    Agents {
        /// The target listed.
        target: TargetId,
        /// The highlighted row of its agents.
        cursor: usize,
    },
}

/// How far a target install this section asked for has got (MOD-131 M4 P60; Boxes'
/// `ToolInstall`, keyed on the target and the agent).
#[derive(Debug, Default)]
enum Install {
    /// Nothing is planned, running or waiting to be read.
    #[default]
    Idle,
    /// `i` was pressed and the pre-flight has not answered yet.
    Planning {
        /// The target it plans on.
        target: TargetId,
        /// The agent it plans.
        agent: AgentId,
    },
    /// A plan waits for `y`, `n` or `Esc`. Held whole: `y` sends it back unchanged.
    Pending {
        /// Exactly what `y` accepts.
        plan: Box<TargetInstallPlan>,
    },
    /// The user consented and the stream runs.
    Running {
        /// The target it installs on.
        target: TargetId,
        /// Whose row the progress cell belongs to.
        agent: AgentId,
        /// The phase of the last frame.
        phase: InstallPhase,
        /// How far into that phase.
        done: u64,
        /// The denominator, when the phase has one.
        total: Option<u64>,
        /// `x` was pressed, or the runtime acknowledged one.
        cancelling: bool,
    },
    /// The plan failed on the network: the steps to route around it by hand.
    Manual {
        /// The target it planned on.
        target: TargetId,
        /// The steps.
        steps: Box<ManualSteps>,
        /// Why the plan stopped.
        message: String,
    },
}

impl Install {
    /// Whether a stream of this section's is planned or runs: the frames it accepts.
    fn owns_a_stream(&self) -> bool {
        matches!(self, Self::Planning { .. } | Self::Running { .. })
    }

    /// The target and agent of a planned or running install.
    fn subject(&self) -> Option<(TargetId, AgentId)> {
        match self {
            Self::Planning { target, agent } | Self::Running { target, agent, .. } => {
                Some((*target, *agent))
            }
            Self::Pending { plan } => Some((plan.target, plan.plan.agent_id)),
            Self::Idle | Self::Manual { .. } => None,
        }
    }

    /// The progress cell of `agent`'s row on `target` while this install plans or runs it.
    fn cell(&self, target: TargetId, agent: AgentId) -> Option<String> {
        match self {
            Self::Planning {
                target: on,
                agent: of,
            } if *on == target && *of == agent => Some(phase_cell(InstallPhase::Planning, 0, None)),
            Self::Running {
                target: on,
                agent: of,
                cancelling: true,
                ..
            } if *on == target && *of == agent => Some(CANCELLING.to_owned()),
            Self::Running {
                target: on,
                agent: of,
                phase,
                done,
                total,
                ..
            } if *on == target && *of == agent => Some(phase_cell(*phase, *done, *total)),
            _ => None,
        }
    }
}

/// One line on the notice row.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Notice {
    /// Read and move on.
    Info(String),
    /// Has to be acted on, drawn in `theme.error`.
    Error(String),
}

impl Notice {
    /// The sentence.
    fn text(&self) -> &str {
        match self {
            Self::Info(text) | Self::Error(text) => text,
        }
    }
}

/// The form's `kind` row (MOD-131 P12).
const KIND_ROW: usize = 0;

/// The text fields every kind's form draws from, by what they hold; [`Form::slots`] picks a
/// kind's.
const NAME: usize = 0;
const IMAGE: usize = 1;
const HOST: usize = 2;
const USER: usize = 3;
const PORT: usize = 4;

/// The add form (P38, MOD-131 P12): the `kind` row, then the kind's text fields
/// ([`field_labels`]). Text typed in a field is kept when the kind changes. `Debug`
/// hand-written: the kind and the focus only, never typed text.
struct Form {
    /// The kinds offered ([`add_kinds`]), never empty.
    kinds: Vec<TargetKind>,
    /// The chosen kind, one of `kinds`.
    kind: TargetKind,
    /// Name, image, host, user and port, whatever the kind.
    fields: [TextField; 5],
    /// The focused row: [`KIND_ROW`], or a kind's text field one below its slot.
    focus: usize,
}

impl core::fmt::Debug for Form {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Form")
            .field("kind", &self.kind)
            .field("focus", &self.focus)
            .finish_non_exhaustive()
    }
}

impl Form {
    /// Every field empty, the first of `kinds` chosen, the name focused.
    fn new(kinds: Vec<TargetKind>) -> Self {
        Self {
            kind: kinds.first().copied().unwrap_or(TargetKind::Docker),
            kinds,
            fields: core::array::from_fn(|_| TextField::with_text("")),
            // The name is every kind's first field.
            focus: 1,
        }
    }

    /// The `fields` the chosen kind shows, in [`field_labels`] order.
    fn slots(&self) -> &'static [usize] {
        match self.kind {
            TargetKind::Ssh => &[NAME, HOST, USER, PORT],
            TargetKind::SshDocker => &[NAME, HOST, USER, PORT, IMAGE],
            _ => &[NAME, IMAGE],
        }
    }

    /// The row of the field `slot` holds in the chosen kind's form: one below the kind row, so
    /// an ssh_docker form's image is row 5 and a docker form's row 2 (MOD-131 M3 P46).
    fn row_of(&self, slot: usize) -> usize {
        1 + self
            .slots()
            .iter()
            .position(|held| *held == slot)
            .unwrap_or(0)
    }

    /// How many rows the form has: the kind row and the kind's fields.
    fn rows(&self) -> usize {
        1 + self.slots().len()
    }

    /// The focused text field, `None` on the kind row.
    fn focused(&mut self) -> Option<&mut TextField> {
        let slot = *self.slots().get(self.focus.checked_sub(1)?)?;
        Some(&mut self.fields[slot])
    }

    /// What was typed in the field `slot` holds.
    fn text(&self, slot: usize) -> &str {
        self.fields[slot].text().unwrap_or_default()
    }

    /// The next (`forward`) or previous offered kind, wrapping.
    fn cycle(&mut self, forward: bool) {
        let len = self.kinds.len().max(1);
        let at = self
            .kinds
            .iter()
            .position(|kind| *kind == self.kind)
            .unwrap_or(0);
        let next = if forward {
            (at + 1) % len
        } else {
            (at + len - 1) % len
        };
        if let Some(kind) = self.kinds.get(next) {
            self.kind = *kind;
        }
    }
}

/// The retire question (P41).
#[derive(Debug)]
struct Question {
    /// The target it names.
    id: TargetId,
    /// Its name, for the notice.
    name: String,
    /// The token the question was asked on.
    expected: DateTime<Utc>,
    /// The command that removes the logins volume the target keeps, which the notice names: a
    /// docker target's here, a bound ssh_docker target's on its remote (MOD-131 M3 F3).
    removal: Option<String>,
    /// Whether `y` was pressed.
    sent: bool,
}

impl TargetsSection {
    /// Stable identity.
    pub const ID: SectionId = SectionId("targets");

    /// A section with nothing read yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The listed targets, empty before the first snapshot.
    fn rows(&self) -> &[TargetRow] {
        self.snapshot
            .as_ref()
            .map_or(&[][..], |snapshot| snapshot.rows.as_slice())
    }

    /// The selected row, when it is listed.
    fn selected_row(&self) -> Option<&TargetRow> {
        let id = self.selected?;
        self.rows().iter().find(|row| row.target.id == id)
    }

    /// Whether the list is the mirror's: every write refuses.
    fn offline(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.offline)
    }

    /// This box, as the last snapshot named it.
    fn here(&self) -> Option<htui_core::model::BoxId> {
        self.snapshot.as_ref().and_then(|snapshot| snapshot.here)
    }

    /// The stack of the current mode: the only place a mode maps to its keys.
    fn stack(&self) -> Stack<'static> {
        match self.mode {
            Mode::Browse => views::TARGETS_BROWSE,
            Mode::Add(_) => views::TARGETS_FORM,
            Mode::Retire(_) => views::TARGETS_CONFIRM,
            Mode::Agents { .. } if self.question_open() => views::TARGETS_CONSENT,
            Mode::Agents { .. } => views::TARGETS_AGENTS,
        }
    }

    /// The enabled agents of target `id`, empty when it is not listed.
    fn agents_of(&self, id: TargetId) -> &[TargetAgent] {
        self.rows()
            .iter()
            .find(|row| row.target.id == id)
            .map_or(&[][..], |row| row.agents.as_slice())
    }

    /// The row of `agent` in target `id`'s agents list; the first row when it is not listed.
    fn agent_row(&self, id: TargetId, agent: AgentId) -> usize {
        self.agents_of(id)
            .iter()
            .position(|row| row.id == agent)
            .unwrap_or(0)
    }

    /// Whether the install question is on screen: a plan waits for the target whose agents list
    /// is open (MOD-131 M4 P60).
    fn question_open(&self) -> bool {
        match (&self.mode, &self.install) {
            (Mode::Agents { target, .. }, Install::Pending { plan }) => plan.target == *target,
            _ => false,
        }
    }

    /// `a` (MOD-131 M4 P60): the selected target's agents list, or why not in the worker's
    /// words ([`agents_refusal`]); a question or a stream of that target's opens over its row.
    fn open_agents(&mut self) {
        if let Some(refusal) = self.write_refusal() {
            self.notice = refusal.map(Notice::Error);
            return;
        }
        let Some(row) = self.selected_row() else {
            return;
        };
        if let Some(refusal) = agents_refusal(row) {
            self.notice = Some(Notice::Error(refusal));
            return;
        }
        let target = row.target.id;
        let cursor = match self.install.subject() {
            Some((on, agent)) if on == target => self.agent_row(target, agent),
            _ => 0,
        };
        self.mode = Mode::Agents { target, cursor };
        self.notice = None;
    }

    /// One key in the agents list (MOD-131 M4 P60): the install question answers first while it
    /// is open; otherwise the first candidate of [`views::TARGETS_AGENTS`] this state accepts,
    /// and a global act or a declined one is the shell's.
    fn on_agents_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        if self.question_open() {
            return self.answer_consent(key, ctx);
        }
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(views::TARGETS_AGENTS, chord) {
            match act {
                Act::ListDown | Act::ListUp => {
                    if let Mode::Agents { target, cursor } = self.mode {
                        let last = self.agents_of(target).len().saturating_sub(1);
                        let next = if act == Act::ListDown {
                            (cursor + 1).min(last)
                        } else {
                            cursor.saturating_sub(1)
                        };
                        self.mode = Mode::Agents {
                            target,
                            cursor: next,
                        };
                    }
                }
                Act::TargetsInstall => self.begin_install(ctx),
                Act::TargetsCancel if self.install.owns_a_stream() => self.cancel_install(ctx),
                Act::Reload => ctx.request(StoreRequest::Targets),
                // The manual steps were read once the list is left.
                Act::Back => {
                    if matches!(self.install, Install::Manual { .. }) {
                        self.install = Install::Idle;
                    }
                    self.mode = Mode::Browse;
                }
                _ => continue,
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// `i` (MOD-131 M4 P60): plan the highlighted agent on the listed target, or say why not.
    /// Every refusal is local and sends nothing: the install ends with the target's re-probe, so
    /// a probe beside it would race it, and the runtime holds one install at a time.
    fn begin_install(&mut self, ctx: &Ctx<'_>) {
        let Mode::Agents { target, cursor } = self.mode else {
            return;
        };
        if let Some(refusal) = self.write_refusal() {
            self.notice = refusal.map(Notice::Error);
            return;
        }
        let refusal = if self.probing.is_some() {
            Some(TARGET_PROBE_RUNNING.to_owned())
        } else if self.install.owns_a_stream() {
            Some(INSTALL_RUNNING.to_owned())
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.notice = Some(Notice::Error(refusal));
            return;
        }
        let Some(agent) = self.agents_of(target).get(cursor) else {
            return;
        };
        if !agent.installable {
            let said = PlanError::NoSource {
                agent: agent.name.clone(),
            }
            .to_string();
            self.notice = Some(Notice::Error(said));
            return;
        }
        let agent_id = agent.id;
        self.install = Install::Planning {
            target,
            agent: agent_id,
        };
        self.notice = None;
        ctx.request(StoreRequest::TargetInstallPlan { target, agent_id });
    }

    /// `x` (MOD-131 M4 P60): cancel the install this section planned or runs. The runtime
    /// answers a cancel with nothing to stop with `Failed { "install_cancel" }`.
    fn cancel_install(&mut self, ctx: &Ctx<'_>) {
        if let Install::Running { cancelling, .. } = &mut self.install {
            *cancelling = true;
        }
        ctx.request(StoreRequest::InstallCancel);
    }

    /// The install question (MOD-131 M4 P60) through [`views::TARGETS_CONSENT`]: `y` sends the
    /// plan back unchanged, `n`/`Esc` decline. The list's own keys are swallowed so the row under
    /// the question cannot move; anything else goes to the shell, so `q` still quits.
    fn answer_consent(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(views::TARGETS_CONSENT, chord) {
            match act {
                Act::ConfirmYes => {
                    if let Install::Pending { plan } =
                        core::mem::replace(&mut self.install, Install::Idle)
                    {
                        self.install = Install::Running {
                            target: plan.target,
                            agent: plan.plan.agent_id,
                            phase: InstallPhase::Planning,
                            done: 0,
                            total: None,
                            cancelling: false,
                        };
                        self.notice = None;
                        ctx.request(StoreRequest::TargetInstallConfirm { plan });
                    }
                }
                Act::ConfirmNo => {
                    self.install = Install::Idle;
                    self.notice = Some(Notice::Info(DECLINED.to_owned()));
                }
                _ => continue,
            }
            return Handled::Consumed;
        }
        let swallowed = ctx
            .keys()
            .actions(views::TARGETS_AGENTS, chord)
            .iter()
            .any(|act| CONSENT_SWALLOWS.contains(act));
        if swallowed {
            Handled::Consumed
        } else {
            Handled::Pass
        }
    }

    /// One install frame (MOD-131 M4 P60, MOD-179 M2-D4). Every install frame reaches every
    /// Settings section, and an agent's or a code tool's install sends the same `Progress`,
    /// `Cancelling`, `Cancelled` and `Failed`, so those act here only while this section owns a
    /// stream: the runtime's one install claim means no other install streams then. A target plan
    /// is taken only in answer to this section's own `Planning` for its target and agent, and
    /// opens that target's agents list (from Browse or the list; an open form or question is not
    /// closed under the user).
    fn on_install_frame(&mut self, frame: &InstallFrame, ctx: &Ctx<'_>) {
        let owns_a_stream = self.install.owns_a_stream();
        match frame {
            // Settings › Agents' and Settings › Boxes' own frames.
            InstallFrame::Plan(_)
            | InstallFrame::Done(_)
            | InstallFrame::ToolPlan(_)
            | InstallFrame::ToolDone(_) => {}
            InstallFrame::Progress { .. }
            | InstallFrame::Cancelling
            | InstallFrame::Cancelled
            | InstallFrame::Failed { .. }
                if !owns_a_stream => {}
            InstallFrame::TargetPlan(plan) => {
                let asked = matches!(
                    &self.install,
                    Install::Planning { target, agent }
                        if *target == plan.target && *agent == plan.plan.agent_id
                );
                if asked {
                    let target = plan.target;
                    let cursor = self.agent_row(target, plan.plan.agent_id);
                    self.install = Install::Pending { plan: plan.clone() };
                    if matches!(self.mode, Mode::Browse | Mode::Agents { .. }) {
                        self.mode = Mode::Agents { target, cursor };
                        self.notice = None;
                    }
                }
            }
            // The re-probe was recorded before this frame was sent: the re-read lists the target
            // as it is now.
            InstallFrame::TargetDone(done) => {
                if matches!(self.install, Install::Running { .. }) {
                    self.install = Install::Idle;
                    let (said, failed) = done_notice(done);
                    self.probe_said(if failed {
                        Notice::Error(said)
                    } else {
                        Notice::Info(said)
                    });
                    ctx.request(StoreRequest::Targets);
                }
            }
            InstallFrame::Progress { phase, done, total } => {
                if let Install::Running {
                    phase: at,
                    done: reached,
                    total: of,
                    ..
                } = &mut self.install
                {
                    *at = *phase;
                    *reached = *done;
                    *of = *total;
                }
            }
            InstallFrame::Cancelling => {
                if let Install::Running { cancelling, .. } = &mut self.install {
                    *cancelling = true;
                }
            }
            InstallFrame::Cancelled => {
                self.install = Install::Idle;
                self.probe_said(Notice::Info(CANCELLED.to_owned()));
            }
            // As a plan does, the steps open the target's agents list from Browse or the list.
            InstallFrame::Failed {
                message,
                manual: Some(steps),
            } => {
                let subject = self.install.subject();
                match subject {
                    Some((target, agent)) => {
                        self.install = Install::Manual {
                            target,
                            steps: steps.clone(),
                            message: message.clone(),
                        };
                        if matches!(self.mode, Mode::Browse | Mode::Agents { .. }) {
                            let cursor = self.agent_row(target, agent);
                            self.mode = Mode::Agents { target, cursor };
                            self.notice = None;
                        } else {
                            self.probe_said(Notice::Error(message.clone()));
                        }
                    }
                    None => {
                        self.install = Install::Idle;
                        self.probe_said(Notice::Error(message.clone()));
                    }
                }
            }
            // Also a plan task's: the installer could not be built, or the task panicked. One that
            // ends a running install may follow the target's re-probe (its verb had started, and
            // the re-probe was recorded before this frame was sent), so the targets are read again.
            InstallFrame::Failed { message, .. } => {
                if matches!(self.install, Install::Running { .. }) {
                    ctx.request(StoreRequest::Targets);
                }
                self.install = Install::Idle;
                self.probe_said(Notice::Error(message.clone()));
            }
        }
    }

    /// `j`/`k`: one row down or up, stopping at the ends, by id.
    fn move_selection(&mut self, down: bool) {
        let rows = self.rows();
        let Some(at) = self
            .selected
            .and_then(|id| rows.iter().position(|row| row.target.id == id))
        else {
            self.selected = rows.first().map(|row| row.target.id);
            return;
        };
        let next = if down {
            (at + 1).min(rows.len().saturating_sub(1))
        } else {
            at.saturating_sub(1)
        };
        self.selected = rows.get(next).map(|row| row.target.id);
    }

    /// A snapshot arrived: it replaces the list whole; the selection is the added row, else kept
    /// while listed, else the first row.
    fn replace(&mut self, snapshot: &TargetsSnapshot) {
        self.unavailable = None;
        let listed = |id: TargetId| snapshot.rows.iter().any(|row| row.target.id == id);
        self.selected = match (snapshot.added, self.selected) {
            (Some(id), _) if listed(id) => Some(id),
            (_, Some(id)) if listed(id) => Some(id),
            _ => snapshot.rows.first().map(|row| row.target.id),
        };
        self.snapshot = Some(snapshot.clone());
    }

    /// A write's answer: [`replace`](Self::replace) by it, or, when the read after the write
    /// failed (MOD-44 R1 S-L1), keep the list, select the row added, and read again.
    fn take(&mut self, snapshot: &TargetsSnapshot, ctx: &Ctx<'_>) {
        if snapshot.read_failed.is_none() {
            self.replace(snapshot);
            return;
        }
        if let Some(id) = snapshot.added {
            self.selected = Some(id);
        }
        ctx.request(StoreRequest::Targets);
    }

    /// The refusal every write key gives before it acts, if any: no list, offline, or another
    /// write still out.
    fn write_refusal(&self) -> Option<Option<String>> {
        if self.snapshot.is_none() || self.unavailable.is_some() {
            return Some(None);
        }
        if self.offline() {
            return Some(Some(DATABASE_UNREACHABLE.to_owned()));
        }
        None
    }

    /// `n`: the add form; refused offline, when this build offers no kind (off Linux), and while
    /// a write is out.
    fn open_add(&mut self) {
        if let Some(refusal) = self.write_refusal() {
            self.notice = refusal.map(Notice::Error);
            return;
        }
        let kinds = add_kinds();
        if kinds.is_empty() {
            self.notice = Some(Notice::Error(no_add_kind()));
            return;
        }
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        self.mode = Mode::Add(Form::new(kinds));
        self.notice = None;
    }

    /// `p`: probe the selected docker target of this box, or the selected ssh target (P39,
    /// MOD-131 D1).
    fn probe(&mut self, ctx: &Ctx<'_>) {
        if let Some(refusal) = self.write_refusal() {
            self.notice = refusal.map(Notice::Error);
            return;
        }
        let here = self.here();
        let Some(row) = self.selected_row() else {
            return;
        };
        let refusal = if row.target.kind == TargetKind::Enrolled {
            // MOD-47 M3 D5: its own worker probes it, from its own box.
            Some(htui_core::model::target::enrolled_probes_itself(
                &row.target.name,
            ))
        } else if !matches!(
            row.target.kind,
            TargetKind::Docker | TargetKind::Ssh | TargetKind::SshDocker
        ) {
            Some(probe_kind_refused(&row.target.name))
        } else if let Some(host) = row.elsewhere(here) {
            Some(target_elsewhere(&row.target.name, host))
        } else if row.target.kind == TargetKind::Docker && !TargetKind::Docker.runnable() {
            Some(not_linux())
        } else if matches!(row.target.kind, TargetKind::Ssh | TargetKind::SshDocker)
            && !cfg!(target_os = "linux")
        {
            Some(ssh_not_linux())
        } else if self.probing.is_some() {
            Some(TARGET_PROBE_RUNNING.to_owned())
        } else if self.install.owns_a_stream() {
            // MOD-131 M4 P58: the install ends with the target's whole re-probe.
            Some(TARGET_INSTALL_RUNNING.to_owned())
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.notice = Some(Notice::Error(refusal));
            return;
        }
        let id = row.target.id;
        ctx.request(StoreRequest::ProbeTarget(id));
        self.probing = Some(id);
        self.notice = None;
    }

    /// `d`: ask before retiring the selected target (P41).
    fn ask_retire(&mut self, keys: &Keys) {
        if let Some(refusal) = self.write_refusal() {
            self.notice = refusal.map(Notice::Error);
            return;
        }
        let here = self.here();
        let Some(row) = self.selected_row() else {
            return;
        };
        let refusal = if row.target.kind == TargetKind::Local {
            Some(local_box_elsewhere(row, here).map_or_else(
                || local_not_retired(&row.target.name),
                |host| local_elsewhere_not_retired(&row.target.name, &host),
            ))
        } else {
            row.elsewhere_sentence(here)
                .or_else(|| self.busy.map(in_flight))
        };
        if let Some(refusal) = refusal {
            self.notice = Some(Notice::Error(refusal));
            return;
        }
        let id = row.target.id;
        let (words, removal) = match (row.target.kind, row.bound.is_some()) {
            (TargetKind::Docker, _) => (
                retire_question(&row.target.name, id),
                Some(format!("docker volume rm {}", home_volume(id))),
            ),
            // Only a probe binds an ssh_docker target, before its image step makes the volume.
            (TargetKind::SshDocker, true) => (
                retire_remote_container_question(&row.target.name, id),
                Some(SshDockerLocator::of(&row.target).map_or_else(
                    |_| format!("docker volume rm {} on its remote", home_volume(id)),
                    |locator| remote_volume_removal(&locator.ssh, id),
                )),
            ),
            (_, true) => (retire_remote_question(&row.target.name), None),
            (_, false) => (retire_unbound_question(&row.target.name), None),
        };
        let question = asked(&words, &answers(keys, views::TARGETS_CONFIRM));
        self.mode = Mode::Retire(Question {
            id: row.target.id,
            name: row.target.name.clone(),
            expected: row.target.updated_at,
            removal,
            sent: false,
        });
        self.notice = Some(Notice::Info(question));
    }

    /// One key in Browse, through `TARGETS_BROWSE`.
    fn on_browse_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(views::TARGETS_BROWSE, chord) {
            match act {
                Act::ListDown => self.move_selection(true),
                Act::ListUp => self.move_selection(false),
                Act::New => self.open_add(),
                Act::TargetsProbe => self.probe(ctx),
                Act::TargetsRetire => self.ask_retire(ctx.keys()),
                Act::TargetsAgents => self.open_agents(),
                // MOD-131 M4 P60: an install outlives leaving the agents list, and `x` still stops
                // it; otherwise the key is not this state's.
                Act::TargetsCancel if self.install.owns_a_stream() => self.cancel_install(ctx),
                // Always allowed: a read never touches a write in flight.
                Act::Reload => ctx.request(StoreRequest::Targets),
                // Only when there is something to clear (Boxes' rule).
                Act::Dismiss if self.notice.is_some() => self.notice = None,
                _ => continue, // a global act, or one this state declines
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// One key while the add form is open: the focused field first, then the form's navigation
    /// through `TARGETS_FORM`; on the kind row (MOD-131 P12) the choice keys cycle the kind, and
    /// the field's submit and cancel keys act as they do on a field (`MEMORY_EDIT`'s rule).
    fn on_form_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let Mode::Add(form) = &mut self.mode else {
            return Handled::Pass;
        };
        let outcome = form
            .focused()
            .map_or(FieldOutcome::Pass, |field| field.on_key(key));
        let outcome = match outcome {
            FieldOutcome::Pass => {
                let stack = views::TARGETS_FORM;
                let chord = ctx.pressed(&key);
                let len = form.rows();
                let on_kind = form.focus == KIND_ROW;
                let mut step = None;
                for act in ctx.keys().actions(stack, chord) {
                    match act {
                        Act::FormNextField => form.focus = (form.focus + 1) % len,
                        Act::FormPrevField => form.focus = (form.focus + len - 1) % len,
                        Act::ChoicePrev if on_kind => form.cycle(false),
                        Act::ChoiceNext if on_kind => form.cycle(true),
                        Act::FieldSubmit if on_kind => {
                            step = Some(FieldOutcome::Submit);
                            break;
                        }
                        Act::FieldCancel if on_kind => {
                            step = Some(FieldOutcome::Cancel);
                            break;
                        }
                        _ => continue,
                    }
                    step = Some(FieldOutcome::Consumed);
                    break;
                }
                match step {
                    Some(step) => step,
                    None => return modal_rest(stack, chord),
                }
            }
            other => other,
        };
        match outcome {
            FieldOutcome::Consumed | FieldOutcome::Pass => Handled::Consumed,
            FieldOutcome::Submit => {
                self.submit(ctx);
                Handled::Consumed
            }
            FieldOutcome::Cancel => {
                self.mode = Mode::Browse;
                self.notice = None;
                Handled::Consumed
            }
        }
    }

    /// `Enter` in the form: the worker's own check first ([`check_add`], [`check_add_ssh`],
    /// [`check_add_ssh_docker`]), so a refused add is never sent and reads as the worker would
    /// say it; then the add. The focus goes to the field refused.
    fn submit(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Error(in_flight(busy)));
            return;
        }
        let Mode::Add(form) = &mut self.mode else {
            return;
        };
        let request = match form.kind {
            TargetKind::Ssh => ssh_request(form),
            TargetKind::SshDocker => ssh_docker_request(form),
            _ => docker_request(form),
        };
        match request {
            Ok(request) => {
                self.busy = Some(request.name());
                self.notice = None;
                ctx.request(request);
            }
            Err((slot, message)) => {
                if let Some(slot) = slot {
                    form.focus = form.row_of(slot);
                }
                self.notice = Some(Notice::Error(message));
            }
        }
    }

    /// One key in the retire question, through `TARGETS_CONFIRM`.
    fn on_question_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let stack = views::TARGETS_CONFIRM;
        let chord = ctx.pressed(&key);
        let Mode::Retire(question) = &mut self.mode else {
            return Handled::Pass;
        };
        match ctx.keys().actions(stack, chord).first() {
            Some(Act::ConfirmYes | Act::ConfirmNo) if question.sent => Handled::Consumed,
            Some(Act::ConfirmYes) => {
                question.sent = true;
                let request = StoreRequest::RetireTarget {
                    id: question.id,
                    expected: question.expected,
                };
                self.busy = Some(request.name());
                self.notice = None;
                ctx.request(request);
                Handled::Consumed
            }
            Some(Act::ConfirmNo) => {
                self.mode = Mode::Browse;
                self.notice = None;
                Handled::Consumed
            }
            _ => modal_rest(stack, chord),
        }
    }

    /// `Targets`: the list is replaced. Only the add's own answer (it names the row it added)
    /// closes the form, and only a list without the question's row answers the retire; a plain
    /// read in between leaves both alone. A write whose read after it failed (`read_failed`,
    /// MOD-44 R1 S-L1) applied all the same: the list is kept and read again.
    fn on_targets(&mut self, snapshot: &TargetsSnapshot, ctx: &Ctx<'_>) {
        let keys = ctx.keys();
        self.take(snapshot, ctx);
        // MOD-131 M4 P60: the agents list follows its target; one gone from the list closes it.
        if let Mode::Agents { target, cursor } = self.mode
            && snapshot.read_failed.is_none()
        {
            match snapshot.rows.iter().find(|row| row.target.id == target) {
                Some(row) => {
                    let cursor = cursor.min(row.agents.len().saturating_sub(1));
                    self.mode = Mode::Agents { target, cursor };
                }
                None => self.mode = Mode::Browse,
            }
        }
        match (self.busy, &self.mode) {
            (busy, Mode::Add(form)) if is_add(busy) && snapshot.added.is_some() => {
                let name = form.text(NAME).to_owned();
                self.busy = None;
                self.mode = Mode::Browse;
                let probe = keys.label(views::TARGETS_BROWSE, Act::TargetsProbe);
                self.notice = Some(Notice::Info(added(&name, probe.as_deref())));
            }
            (busy, Mode::Browse | Mode::Retire(_)) if is_add(busy) && snapshot.added.is_some() => {
                self.busy = None;
            }
            (Some(RETIRE_NAME), Mode::Retire(question))
                if !snapshot.rows.iter().any(|row| row.target.id == question.id) =>
            {
                let notice = question.removal.as_deref().map_or_else(
                    || retired_remote(&question.name),
                    |command| retired_with(&question.name, command),
                );
                self.busy = None;
                self.mode = Mode::Browse;
                self.notice = Some(Notice::Info(notice));
            }
            _ => {}
        }
    }

    /// `TargetsStale` (P41): the token was spent under the question; the list is fresh, the
    /// question closes, and `d` asks again.
    fn on_stale(&mut self, snapshot: &TargetsSnapshot, ctx: &Ctx<'_>) {
        let keys = ctx.keys();
        self.take(snapshot, ctx);
        if self.busy == Some(RETIRE_NAME) {
            self.busy = None;
        }
        if matches!(self.mode, Mode::Retire(_)) {
            self.mode = Mode::Browse;
        }
        let retire = keys.label(views::TARGETS_BROWSE, Act::TargetsRetire);
        self.notice = Some(Notice::Error(retire_stale(retire.as_deref())));
    }

    /// A probe's outcome as the notice, unless the retire question is open: the notice is where
    /// the question is drawn, and `y` must still read as its answer. A recorded outcome still
    /// shows in the row, which is read again.
    fn probe_said(&mut self, said: Notice) {
        if !matches!(self.mode, Mode::Retire(_)) {
            self.notice = Some(said);
        }
    }

    /// The hint spec for the mode.
    fn hint_spec(&self) -> HintSpec {
        let owns = self.install.owns_a_stream();
        match &self.mode {
            Mode::Browse if self.snapshot.is_none() || self.unavailable.is_some() => HINT_RELOAD,
            Mode::Browse if self.offline() => HINT_OFFLINE,
            Mode::Browse => {
                // MOD-131 M4 P60: `a` is offered exactly where it opens a list.
                let agents = self
                    .selected_row()
                    .is_some_and(|row| agents_refusal(row).is_none());
                match (agents, owns) {
                    (true, true) => HINT_BROWSE_AGENTS_CANCEL,
                    (true, false) => HINT_BROWSE_AGENTS,
                    (false, true) => HINT_BROWSE_CANCEL,
                    (false, false) => HINT_BROWSE,
                }
            }
            Mode::Add(_) => HINT_FORM,
            Mode::Retire(_) => HINT_CONFIRM,
            Mode::Agents { .. } if self.question_open() => HINT_CONSENT,
            Mode::Agents { .. } if owns => HINT_AGENTS_RUNNING,
            Mode::Agents { .. } => HINT_AGENTS,
        }
    }

    /// The keys this mode binds, through its stack, plus what is in flight (Boxes' `hint_text`).
    fn hint_text(&self, keys: &Keys) -> String {
        let mut hint = keys.hint(self.stack(), self.hint_spec());
        if self.probing.is_some() {
            hint.push_str(" \u{b7} ");
            hint.push_str(PROBING);
        }
        let listing = matches!(self.mode, Mode::Agents { .. });
        if self.install.owns_a_stream() && !listing {
            hint.push_str(" \u{b7} installing\u{2026}");
        }
        if matches!(self.install, Install::Pending { .. }) && !self.question_open() {
            hint.push_str(&format!(" \u{b7} {QUESTION_WAITS}"));
        }
        if self.busy.is_some() {
            hint.push_str(" \u{b7} saving\u{2026}");
        }
        hint
    }

    /// The notice row's lines, wrapped.
    fn notice_lines(&self, width: u16, theme: &Theme) -> Vec<Line<'static>> {
        let Some(said) = &self.notice else {
            return Vec::new();
        };
        let tone = match said {
            Notice::Error(_) => Tone::Error,
            Notice::Info(text) if is_error(text) => Tone::Error,
            Notice::Info(_) => Tone::Info,
        };
        wrapped(said.text(), usize::from(width).max(1))
            .into_iter()
            .map(|line| notice(&line, tone, theme))
            .collect()
    }

    /// The list and the detail side by side.
    fn render_body(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let [list_area, detail] =
            Layout::horizontal([Constraint::Length(LIST_WIDTH), Constraint::Min(0)]).areas(area);
        self.render_list(frame, list_area, ctx);
        // MOD-131 M4 P60: the agents list replaces the detail, as Boxes' tools view does.
        if let Mode::Agents { target, cursor } = self.mode {
            self.render_agents(frame, detail, target, cursor, ctx);
        } else if let Some(row) = self.selected_row() {
            let lines = self.detail(row, detail.width, ctx);
            frame.render_widget(Paragraph::new(lines), detail);
        }
    }

    /// The agents list (MOD-131 M4 P60): a dim header naming the target, one `kit::list` row per
    /// enabled agent (name, status, and `installable`, [`NO_INSTALL_SOURCE`] or the progress
    /// cell of a running install), then the install question's lines or a failed plan's manual
    /// steps under a blank line.
    fn render_agents(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        target: TargetId,
        cursor: usize,
        ctx: &Ctx<'_>,
    ) {
        let theme = ctx.theme;
        let Some(row) = self.rows().iter().find(|row| row.target.id == target) else {
            return;
        };
        // Behind the list's gutter cell, so the header lines up with the rows under it.
        let mut header = vec![Line::styled(
            format!(" {AGENTS_TITLE} on target {}", row.target.name),
            theme.dim,
        )];
        if row.agents.is_empty() {
            header.push(Line::styled(format!(" {NO_AGENTS}"), theme.dim));
        }
        let header_height = u16::try_from(header.len()).unwrap_or(u16::MAX);
        let list_height = u16::try_from(row.agents.len()).unwrap_or(u16::MAX);
        let [header_area, list_area, pane_area] = Layout::vertical([
            Constraint::Length(header_height),
            Constraint::Length(list_height),
            Constraint::Min(0),
        ])
        .areas(area);
        frame.render_widget(Paragraph::new(header), header_area);

        let cells: Vec<[String; 3]> = row
            .agents
            .iter()
            .map(|agent| {
                let status = agent.status.map_or_else(
                    || "\u{2014}".to_owned(),
                    |status| status.as_str().to_owned(),
                );
                let source = self.install.cell(target, agent.id).unwrap_or_else(|| {
                    if agent.installable {
                        INSTALLABLE.to_owned()
                    } else {
                        NO_INSTALL_SOURCE.to_owned()
                    }
                });
                [agent.name.clone(), status, source]
            })
            .collect();
        let widths: [usize; 2] = core::array::from_fn(|column| {
            cells
                .iter()
                .map(|cell| cells::cell_width(&cell[column]))
                .max()
                .unwrap_or(0)
        });
        let pad = |text: &str, width: usize| {
            let gap = width.saturating_sub(cells::cell_width(text));
            format!("{text}{}", " ".repeat(gap))
        };
        let lines: Vec<list::Row<'static>> = cells
            .iter()
            .map(|[name, status, source]| list::Row {
                line: Line::styled(
                    format!(
                        "{}  {}  {source}",
                        pad(name, widths[0]),
                        pad(status, widths[1])
                    ),
                    theme.base,
                ),
                kind: RowKind::Item,
            })
            .collect();
        let offset = list::scroll_into_view(cursor, 0, usize::from(list_area.height), lines.len());
        list::render(
            frame,
            list_area,
            &lines,
            Some(cursor),
            offset,
            ctx.accent(),
            theme,
        );

        let mut pane: Vec<Line<'static>> = Vec::new();
        match &self.install {
            Install::Pending { plan } if plan.target == target => {
                pane.push(Line::default());
                pane.extend(
                    plan.consent_lines()
                        .into_iter()
                        .map(|line| Line::styled(line, theme.base)),
                );
            }
            Install::Manual {
                target: on,
                steps,
                message,
            } if *on == target => {
                pane.push(Line::default());
                pane.push(Line::styled(message.clone(), theme.error));
                // MOD-20's `or: set HTUI_TOOL_…` names this box's environment, which the target's
                // own runs never read: a target's steps stop at the tree.
                let override_line = format!("or: set {} ", steps.override_key);
                pane.extend(
                    steps
                        .lines()
                        .into_iter()
                        .filter(|line| !line.starts_with(&override_line))
                        .map(|line| Line::styled(line, theme.base)),
                );
            }
            _ => {}
        }
        // Behind the list's gutter cell, wrapped lines included: the pane starts one column in.
        let pane_area = Rect {
            x: pane_area.x.saturating_add(1),
            width: pane_area.width.saturating_sub(1),
            ..pane_area
        };
        frame.render_widget(Paragraph::new(pane).wrap(Wrap { trim: false }), pane_area);
    }

    /// The list: `<name>  <kind>  <status>`, the status [`PROBING`] while that row's probe runs.
    fn render_list(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        // One column is the gap between the two panes, and one more the list's gutter.
        let area = Rect {
            width: area.width.saturating_sub(1),
            ..area
        };
        let room = usize::from(area.width.saturating_sub(1));
        let offline = self.offline();
        let rows: Vec<list::Row<'static>> = self
            .rows()
            .iter()
            .map(|row| list::Row {
                line: Line::styled(list_label(row, self.probing, offline, room), ctx.theme.base),
                kind: RowKind::Item,
            })
            .collect();
        let at = self
            .selected
            .and_then(|id| self.rows().iter().position(|row| row.target.id == id));
        let offset =
            list::scroll_into_view(at.unwrap_or(0), 0, usize::from(area.height), rows.len());
        list::render(frame, area, &rows, at, offset, ctx.accent(), ctx.theme);
        self.scroll
            .set(Some(ScrollSpan::new(rows.len(), offset).rows(area)));
    }

    /// The detail of one target (P37): a read-only `kit::form` with a 14-wide label column, and
    /// each login command on full-width lines of its own ([`command_lines`]).
    fn detail(&self, row: &TargetRow, width: u16, ctx: &Ctx<'_>) -> Vec<Line<'static>> {
        let probe_key = ctx.keys().label(views::TARGETS_BROWSE, Act::TargetsProbe);
        let offline = self.offline();
        let here = self.here();
        let form_lines = |fields: &[(&str, String)]| {
            fields
                .iter()
                .fold(
                    form::Form::new().label_width(LABEL_WIDTH),
                    |form, (label, value)| {
                        form.field(form::Field::new(
                            label,
                            form::Value::ReadOnly(value.as_str().into()),
                        ))
                    },
                )
                .lines(width, ctx.accent(), ctx.theme)
        };
        let mut lines = Vec::new();
        let mut fields = Vec::new();
        for item in detail_rows(row, here, offline, probe_key.as_deref(), Utc::now()) {
            match item {
                Detail::Field(label, value) => fields.push((label, value)),
                Detail::Command(command) => {
                    lines.extend(form_lines(&fields));
                    fields.clear();
                    // The form's one-cell gutter, then the pane's whole width.
                    let room = usize::from(width.saturating_sub(1)).max(1);
                    lines.extend(command_lines(&command, room).into_iter().map(|text| {
                        Line::from(vec![Span::raw(" "), Span::styled(text, ctx.theme.base)])
                    }));
                }
            }
        }
        lines.extend(form_lines(&fields));
        lines
    }

    /// The add form, in place of the list and the detail.
    fn form_lines(&self, width: u16, ctx: &Ctx<'_>) -> Vec<Line<'static>> {
        let Mode::Add(add) = &self.mode else {
            return Vec::new();
        };
        let theme = ctx.theme;
        let kind = add.kind.to_string();
        let form = field_labels(add.kind)
            .iter()
            .zip(add.slots())
            .fold(
                form::Form::new().field(form::Field::new("kind", form::Value::Choice(&kind))),
                |form, (label, slot)| {
                    form.field(form::Field::new(
                        label,
                        form::Value::Text(&add.fields[*slot]),
                    ))
                },
            )
            .focus(add.focus)
            .editing(add.focus != KIND_ROW);
        let mut lines = vec![
            Line::styled(form_header(add.kind), theme.base),
            Line::default(),
        ];
        lines.extend(form.lines(width, ctx.accent(), theme));
        lines
    }
}

/// What a refused add says, and the field it refused (`None` when it is no field's).
type Refused = (Option<usize>, String);

/// The store's refusal as its sentence.
fn sentence(err: StoreError) -> String {
    match err {
        StoreError::Constraint(message) => message,
        other => other.to_string(),
    }
}

/// The docker add `form` asks for, or why [`check_add`] refuses it: the image is checked before
/// the name.
fn docker_request(form: &Form) -> Result<StoreRequest, Refused> {
    let name = form.text(NAME).to_owned();
    let image = form.text(IMAGE).to_owned();
    if let Err(err) = check_add(&name, &image) {
        let message = sentence(err);
        let slot = if message == image_refused(&name) {
            Some(IMAGE)
        } else if htui_core::model::target_name_refusal(&name).as_ref() == Some(&message) {
            Some(NAME)
        } else {
            None
        };
        return Err((slot, message));
    }
    Ok(StoreRequest::AddDockerTarget { name, image })
}

/// The ssh add `form` asks for (MOD-131 P12), or why it is refused: a port that is not a number
/// from 1 to 65535 here ([`ssh_port_refused`]), then [`check_add_ssh`]: the host, the user, the
/// port and the name in that order. A blank user or port is left to ssh's configuration.
fn ssh_request(form: &Form) -> Result<StoreRequest, Refused> {
    let SshFields {
        name,
        host,
        user,
        port,
    } = ssh_fields(form)?;
    if let Err(err) = check_add_ssh(&name, &host, user.as_deref(), port) {
        let message = sentence(err);
        return Err((ssh_slot(&message, &name, &host, user.as_deref()), message));
    }
    Ok(StoreRequest::AddSshTarget {
        name,
        host,
        user,
        port,
    })
}

/// The ssh_docker add `form` asks for (MOD-131 M3 P46), or why it is refused: the port as
/// [`ssh_request`] reads it, then [`check_add_ssh_docker`]: the host, the user, the port, the
/// image and the name in that order.
fn ssh_docker_request(form: &Form) -> Result<StoreRequest, Refused> {
    let SshFields {
        name,
        host,
        user,
        port,
    } = ssh_fields(form)?;
    let image = form.text(IMAGE).to_owned();
    if let Err(err) = check_add_ssh_docker(&name, &host, user.as_deref(), port, &image) {
        let message = sentence(err);
        let slot = if message == image_refused(&name) {
            Some(IMAGE)
        } else {
            ssh_slot(&message, &name, &host, user.as_deref())
        };
        return Err((slot, message));
    }
    Ok(StoreRequest::AddSshDockerTarget {
        name,
        host,
        user,
        port,
        image,
    })
}

/// What an ssh or ssh_docker form holds for the ssh half of its locator.
struct SshFields {
    name: String,
    host: String,
    user: Option<String>,
    port: Option<u16>,
}

/// The name, host, user and port of `form`, or a port that is not a number from 1 to 65535 here
/// ([`ssh_port_refused`]). A blank user or port is left to ssh's configuration.
fn ssh_fields(form: &Form) -> Result<SshFields, Refused> {
    let user = Some(form.text(USER).trim())
        .filter(|user| !user.is_empty())
        .map(str::to_owned);
    let port_text = form.text(PORT).trim();
    let port = if port_text.is_empty() {
        None
    } else {
        Some(
            port_text
                .parse::<u16>()
                .map_err(|_| (Some(PORT), ssh_port_refused(port_text)))?,
        )
    };
    Ok(SshFields {
        name: form.text(NAME).to_owned(),
        host: form.text(HOST).to_owned(),
        user,
        port,
    })
}

/// The field an ssh refusal `message` names: the host, the user, the port or the name.
fn ssh_slot(message: &str, name: &str, host: &str, user: Option<&str>) -> Option<usize> {
    if message == ssh_host_refused(host.trim()) {
        Some(HOST)
    } else if user.map(ssh_user_refused).as_deref() == Some(message) {
        Some(USER)
    } else if message == ssh_port_refused("0") {
        Some(PORT)
    } else if htui_core::model::target_name_refusal(name).as_deref() == Some(message) {
        Some(NAME)
    } else {
        None
    }
}

/// A list row in `room` cells: the name, the kind and the status, or [`PROBING`] while that
/// row's probe runs and [`OFFLINE_STATUS`] for a docker row read offline. Only the name is
/// clipped.
fn list_label(row: &TargetRow, probing: Option<TargetId>, offline: bool, room: usize) -> String {
    let status = if probing == Some(row.target.id) {
        PROBING.to_owned()
    } else if offline && row.target.kind != TargetKind::Local {
        OFFLINE_STATUS.to_owned()
    } else {
        row.status.to_string()
    };
    let tail = format!("  {}  {status}", row.target.kind);
    let name_room = room.saturating_sub(cells::cell_width(&tail)).max(1);
    cells::clip(
        &format!("{}{tail}", cells::clip(&row.target.name, name_room)),
        room,
    )
}

/// One item of a target's detail.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Detail {
    /// A labelled value, wrapped in the value column; a continuation has an empty label.
    Field(&'static str, String),
    /// A command a person copies (P40): lines of its own, broken only at spaces.
    Command(String),
}

impl Detail {
    /// A `(label, value)` pair as a field.
    fn field((label, value): (&'static str, String)) -> Self {
        Self::Field(label, value)
    }
}

/// The hostname of the box whose own (`local`) target `row` is, when that is not `here`
/// (MOD-44 R1 S-L2); `another box` when the row carries no boxes (offline).
fn local_box_elsewhere(row: &TargetRow, here: Option<htui_core::model::BoxId>) -> Option<String> {
    if row.target.kind != TargetKind::Local {
        return None;
    }
    let here = here?;
    match &row.host {
        Some(host) => (host.id != here).then(|| host.hostname.clone()),
        None => row
            .target
            .box_id
            .filter(|id| *id != here)
            .map(|_| "another box".to_owned()),
    }
}

/// `command` in rows of at most `width` cells, broken only at its spaces (MOD-44 R1 S-M1): a
/// word is never split, and one wider than `width` stays whole on a row of its own for the pane
/// to clip. The rows joined by single spaces are the command.
fn command_lines(command: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in command.split(' ').filter(|word| !word.is_empty()) {
        if !line.is_empty() && cells::cell_width(&line) + 1 + cells::cell_width(word) > width {
            lines.push(core::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The detail's items (P37), in order: the `(label, value)` fields, and each login hint as its
/// `<agent> run:` field, its command, and the line after it.
fn detail_rows(
    row: &TargetRow,
    here: Option<htui_core::model::BoxId>,
    offline: bool,
    probe_key: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<Detail> {
    let target = &row.target;
    let why = if offline {
        row.why.clone()
    } else {
        why(
            target,
            row.bound.as_ref(),
            row.host.as_ref(),
            probe_key,
            now,
        )
    };
    let status = if offline && target.kind != TargetKind::Local {
        OFFLINE_STATUS.to_owned()
    } else {
        row.status.to_string()
    };
    let parent = |host: &htui_core::model::BoxRow| {
        if Some(host.id) == here {
            format!("{} (this box)", host.hostname)
        } else {
            host.hostname.clone()
        }
    };
    let mut rows = vec![("kind", target.kind.to_string())];
    if target.kind == TargetKind::Local {
        rows.push(("status", status));
        rows.push(("why", why));
        if let Some(host) = &row.host {
            rows.push(("parent", parent(host)));
        }
        let note = local_box_elsewhere(row, here)
            .map_or_else(|| LOCAL_NOTE.to_owned(), |host| local_elsewhere(&host));
        rows.push(("", note));
        return rows.into_iter().map(Detail::field).collect();
    }
    if target.kind == TargetKind::Ssh {
        rows.extend(ssh_rows(row, status, why));
    } else if target.kind == TargetKind::SshDocker {
        rows.extend(ssh_docker_rows(row, status, why));
    } else {
        rows.push((
            "image",
            DockerLocator::of(target)
                .map_or_else(|_| "\u{2014}".to_owned(), |locator| locator.image),
        ));
        rows.push((
            "digest",
            target
                .image_digest
                .as_deref()
                .map_or_else(|| NOT_PROBED.to_owned(), short_digest),
        ));
        rows.push(("status", status));
        rows.push(("why", why));
        rows.push((
            "container",
            row.bound
                .as_ref()
                .map_or_else(|| NO_CONTAINER.to_owned(), |bound| bound.hostname.clone()),
        ));
        rows.push((
            "parent",
            row.host
                .as_ref()
                .map_or_else(|| "\u{2014}".to_owned(), parent),
        ));
    }
    if let Some(sentence) = row.elsewhere_sentence(here) {
        rows.push(("", sentence));
    }
    rows.push((
        "last probe",
        target.probed_at.map_or_else(
            || "never".to_owned(),
            |at| at.format("%Y-%m-%d %H:%M UTC").to_string(),
        ),
    ));
    // MOD-131 P12: every probed target names the box that probed it.
    if target.probed_at.is_some() {
        let prober = match &row.probed_from {
            Some(hostname) if here.is_some() && target.probed_by == here => {
                format!("{hostname} (this box)")
            }
            Some(hostname) => hostname.clone(),
            None => UNKNOWN_PROBER.to_owned(),
        };
        rows.push(("probed from", prober));
    }
    // MOD-131 M4 P60: the card lists every enabled agent; the detail, the probed ones as before.
    let probed: Vec<(&str, _)> = row.probed_agents().collect();
    if probed.is_empty() {
        rows.push(("agents", "\u{2014}".to_owned()));
    } else {
        for (at, (name, status)) in probed.iter().enumerate() {
            let label = if at == 0 { "agents" } else { "" };
            rows.push((label, format!("{name}  {}", status.as_str())));
        }
    }
    let mut items: Vec<Detail> = rows.into_iter().map(Detail::field).collect();
    if row.login.is_empty() {
        let value = if probed.is_empty() {
            "\u{2014}".to_owned()
        } else {
            ALL_LOGGED_IN.to_owned()
        };
        items.push(Detail::Field("logins", value));
    } else {
        for (at, hint) in row.login.iter().enumerate() {
            let label = if at == 0 { "logins" } else { "" };
            items.push(Detail::Field(label, format!("{} run:", hint.agent_name)));
            items.push(Detail::Command(hint.command.clone()));
            items.push(Detail::Field(
                "",
                format!(
                    "then log in to {} there as its vendor documents",
                    hint.agent_name
                ),
            ));
        }
    }
    items.push(Detail::Field("collect asks", COLLECT_POINTER.to_owned()));
    items
}

/// An ssh target's own detail rows (MOD-131 P12): where it reaches (`host`, `user`, `port`, a
/// dash for what is left to ssh's configuration), its status and why, the remote box it is bound
/// to, and, off Linux, the last probe's error, which `why` does not show while the kind reads
/// `planned`. On Linux `ssh` runs (MOD-131 M2 P30): a probe error reads `unreachable`, and its
/// first line is the why.
fn ssh_rows(row: &TargetRow, status: String, why: String) -> Vec<(&'static str, String)> {
    let dash = || "\u{2014}".to_owned();
    let locator = SshLocator::of(&row.target);
    let mut rows = match &locator {
        Ok(locator) => vec![
            ("host", locator.host.clone()),
            ("user", locator.user.clone().unwrap_or_else(dash)),
            (
                "port",
                locator.port.map_or_else(dash, |port| port.to_string()),
            ),
        ],
        Err(why) => vec![("host", why.clone())],
    };
    rows.push(("status", status));
    rows.push(("why", why));
    rows.push((
        "box",
        row.bound
            .as_ref()
            .map_or_else(|| NO_CONTAINER.to_owned(), |bound| bound.hostname.clone()),
    ));
    rows.extend(planned_probe_error(row));
    rows
}

/// The `probe error` row of an ssh or ssh_docker target whose kind reads `planned` (off Linux),
/// where `why` does not show the last probe's error: its first non-blank line.
fn planned_probe_error(row: &TargetRow) -> Option<(&'static str, String)> {
    let error = row.target.probe_error.as_ref()?;
    if row.status != htui_core::model::TargetStatus::Planned {
        return None;
    }
    let line = error
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    Some(("probe error", line.to_owned()))
}

/// An ssh_docker target's own detail rows (MOD-131 M3 P46): where it reaches (`host`, `user`,
/// `port`, a dash for what is left to ssh's configuration) and its `image`, the image's
/// `digest`, its status and why, the `container` box it is bound to and the remote `machine`
/// that box runs on, and, off Linux, the last probe's error, as an ssh target's (F3).
fn ssh_docker_rows(row: &TargetRow, status: String, why: String) -> Vec<(&'static str, String)> {
    let dash = || "\u{2014}".to_owned();
    let mut rows = match SshDockerLocator::of(&row.target) {
        Ok(locator) => vec![
            ("host", locator.ssh.host.clone()),
            ("user", locator.ssh.user.clone().unwrap_or_else(dash)),
            (
                "port",
                locator.ssh.port.map_or_else(dash, |port| port.to_string()),
            ),
            ("image", locator.image),
        ],
        Err(why) => vec![("host", why)],
    };
    rows.push((
        "digest",
        row.target
            .image_digest
            .as_deref()
            .map_or_else(|| NOT_PROBED.to_owned(), short_digest),
    ));
    rows.push(("status", status));
    rows.push(("why", why));
    rows.push((
        "container",
        row.bound
            .as_ref()
            .map_or_else(|| NO_CONTAINER.to_owned(), |bound| bound.hostname.clone()),
    ));
    rows.push((
        "machine",
        row.host
            .as_ref()
            .filter(|_| row.bound.is_some())
            .map_or_else(dash, |host| host.hostname.clone()),
    ));
    rows.extend(planned_probe_error(row));
    rows
}

/// `sha256:` and the first [`DIGEST_SHOWN`] hex digits of `digest`.
fn short_digest(digest: &str) -> String {
    let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
    let end = hex
        .char_indices()
        .nth(DIGEST_SHOWN)
        .map_or(hex.len(), |(at, _)| at);
    format!("sha256:{}", &hex[..end])
}

impl SettingsSection for TargetsSection {
    fn id(&self) -> SectionId {
        Self::ID
    }

    fn title(&self) -> &str {
        TITLE
    }

    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        // Unscoped: targets are the user's, not the workspace's.
        vec![StoreRequest::Targets]
    }

    fn on_scope_change(&mut self, _scope: &Scope) {}

    /// The add form: `h` and `l` are letters there.
    fn captures_input(&self) -> bool {
        matches!(self.mode, Mode::Add(_))
    }

    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(self.stack())
    }

    fn on_paste(&mut self, text: &str, _ctx: &mut Ctx<'_>) -> Handled {
        match &mut self.mode {
            Mode::Add(form) => {
                if let Some(field) = form.focused() {
                    field.on_paste(text);
                }
                Handled::Consumed
            }
            Mode::Browse | Mode::Retire(_) | Mode::Agents { .. } => Handled::Pass,
        }
    }

    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        match self.mode {
            Mode::Browse => self.on_browse_key(key, ctx),
            Mode::Add(_) => self.on_form_key(key, ctx),
            Mode::Retire(_) => self.on_question_key(key, ctx),
            Mode::Agents { .. } => self.on_agents_key(key, ctx),
        }
    }

    fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        match reply {
            StoreReply::Targets(snapshot) => self.on_targets(snapshot, ctx),
            StoreReply::TargetsStale(snapshot) => self.on_stale(snapshot, ctx),
            // The report's outcome is the notice (P39): what the status line says; the list is
            // read again.
            StoreReply::TargetProbed(report) => {
                self.probing = None;
                let said = report.status_line();
                self.probe_said(if report.outcome.is_ok() {
                    Notice::Info(said)
                } else {
                    Notice::Error(said)
                });
                ctx.request(StoreRequest::Targets);
            }
            StoreReply::Failed { request, message } if *request == READ_NAME => {
                self.unavailable = Some(message.clone());
            }
            // A refused add keeps the form and its text, with the store's sentence.
            StoreReply::Failed { request, message }
                if is_add(Some(request)) && self.busy == Some(*request) =>
            {
                self.busy = None;
                self.notice = Some(Notice::Error(message.clone()));
            }
            // A refused retire (`target_in_use` names the levels to change) closes the question.
            StoreReply::Failed { request, message }
                if *request == RETIRE_NAME && self.busy == Some(RETIRE_NAME) =>
            {
                self.busy = None;
                if matches!(self.mode, Mode::Retire(_)) {
                    self.mode = Mode::Browse;
                }
                self.notice = Some(Notice::Error(message.clone()));
            }
            StoreReply::Failed { request, message }
                if *request == PROBE_TARGET && self.probing.is_some() =>
            {
                self.probing = None;
                self.probe_said(Notice::Error(message.clone()));
            }
            StoreReply::Install(frame) => self.on_install_frame(frame, ctx),
            // MOD-131 M4 P60: a refused pre-flight or confirm (the claim held, a probe running, a
            // kind or a row refused) is the shell's sentence; all this section owes is a state a
            // second `i` starts from.
            StoreReply::Failed { request, .. } if TARGET_INSTALL_NAMES.contains(request) => {
                self.install = Install::Idle;
            }
            // A cancel with nothing left to stop; an agent's or a tool's cancel shares the name,
            // so only while this section owns a stream.
            StoreReply::Failed { request, .. }
                if *request == CANCEL_NAME && self.install.owns_a_stream() =>
            {
                self.install = Install::Idle;
            }
            _ => {}
        }
    }

    /// Its own read: the pane already says "unavailable".
    fn absorbs_failure(&self, request: &str) -> bool {
        request == READ_NAME
    }

    fn key_hint(&self, keys: &Keys, theme: &Theme) -> Option<Line<'static>> {
        key_line(self.hint_text(keys), theme)
    }

    fn scroll(&self) -> Option<ScrollSpan> {
        self.scroll.get()
    }

    fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        self.scroll.set(None);
        let notices = self.notice_lines(area.width, theme);
        let [body, notice_area] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(u16::try_from(notices.len()).unwrap_or(u16::MAX)),
        ])
        .areas(area);
        let reload = ctx.keys().label(views::TARGETS_BROWSE, Act::Reload);
        if matches!(self.mode, Mode::Add(_)) {
            frame.render_widget(Paragraph::new(self.form_lines(body.width, ctx)), body);
        } else {
            match (&self.unavailable, &self.snapshot) {
                (Some(why), _) => {
                    let width = usize::from(body.width).max(1);
                    let lines: Vec<Line<'static>> =
                        wrapped(&format!("{UNAVAILABLE}: {why}"), width)
                            .into_iter()
                            .map(|line| notice(&line, Tone::Error, theme))
                            .collect();
                    frame.render_widget(Paragraph::new(lines), body);
                }
                (None, None) => {
                    let next = match reload.as_deref() {
                        Some(key) => format!("{key} reads the targets"),
                        None => "the targets are read when this section opens".to_owned(),
                    };
                    empty::render(frame, body, NOT_READ, NextStep(&next), theme);
                }
                (None, Some(snapshot)) if snapshot.rows.is_empty() => {
                    frame.render_widget(
                        Paragraph::new(vec![Line::styled(NO_TARGETS, theme.dim)]),
                        body,
                    );
                }
                (None, Some(_)) => self.render_body(frame, body, ctx),
            }
        }
        if !notices.is_empty() {
            frame.render_widget(Paragraph::new(notices), notice_area);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::Harness;

    #[test]
    fn the_sentences_name_the_target() {
        let id = TargetId::new();
        assert!(retire_question("dev", id).starts_with("retire target dev? "));
        assert!(retire_question("dev", id).contains(&home_volume(id)));
        assert!(retired("dev", id).contains(&format!("docker volume rm {}", home_volume(id))));
        assert!(local_not_retired("local").starts_with("target local "));
        assert_eq!(
            added("dev", Some("p")),
            "added target dev \u{b7} p probes it"
        );
        assert_eq!(added("dev", None), "added target dev");
        assert!(is_error(&retire_stale(Some("d"))));
        assert!(retire_stale(Some("d")).ends_with("d asks again"));
        assert!(!retire_stale(None).contains("asks again"));
    }

    /// MOD-44 R1 S-M1: a command breaks only at its spaces; a word wider than the row stays
    /// whole on a row of its own.
    #[test]
    fn a_command_breaks_only_at_spaces() {
        assert_eq!(command_lines("ab cd ef", 5), ["ab cd", "ef"]);
        assert_eq!(command_lines("ab cd ef", 80), ["ab cd ef"]);
        assert_eq!(
            command_lines("run -v a-very-long-volume:/home/x sh", 10),
            ["run -v", "a-very-long-volume:/home/x", "sh"]
        );
        assert!(command_lines("", 10).is_empty());
    }

    #[test]
    fn the_digest_is_cut_to_twelve_hex() {
        assert_eq!(
            short_digest(&format!("sha256:{}", "ab".repeat(32))),
            "sha256:abababababab"
        );
        assert_eq!(short_digest("sha256:abc"), "sha256:abc");
    }

    #[test]
    fn a_write_in_flight_reads_in_words() {
        assert_eq!(
            in_flight(ADD_NAME),
            "still adding the target \u{2014} wait for the store's answer"
        );
        assert_eq!(
            in_flight(RETIRE_NAME),
            "still retiring the target \u{2014} wait for the store's answer"
        );
        assert_eq!(in_flight(ADD_SSH_DOCKER_NAME), in_flight(ADD_NAME));
        assert!(is_add(Some(ADD_SSH_DOCKER_NAME)));
    }

    /// MOD-131 M3 P46: a field's row is its place in the chosen kind's form, below the kind row:
    /// an ssh_docker form's image is row 5, a docker form's row 2.
    #[test]
    fn a_fields_row_follows_its_kind() {
        let mut form = Form::new(vec![
            TargetKind::Docker,
            TargetKind::Ssh,
            TargetKind::SshDocker,
        ]);
        assert_eq!(form.focus, form.row_of(NAME));
        assert_eq!(form.row_of(IMAGE), 2);
        form.cycle(true);
        assert_eq!(form.kind, TargetKind::Ssh);
        assert_eq!([HOST, USER, PORT].map(|slot| form.row_of(slot)), [2, 3, 4]);
        form.cycle(true);
        assert_eq!(form.kind, TargetKind::SshDocker);
        assert_eq!(
            [NAME, HOST, USER, PORT, IMAGE].map(|slot| form.row_of(slot)),
            [1, 2, 3, 4, 5]
        );
        assert_eq!(form.rows(), 6);
        form.cycle(true);
        assert_eq!(form.kind, TargetKind::Docker);
    }

    /// MOD-44 M3 P37: the product registers `Targets` last, so thirteen `l` reach it from
    /// Agents.
    #[tokio::test]
    async fn the_product_registers_targets_last() {
        let mut harness = Harness::demo();
        crate::app::register_all(harness.app());
        harness.settle().await;
        // Settings is the fourth tab (MOD-118 M1 D14 removed the Requirements tab).
        harness.key("4");
        harness.settle().await;
        for _ in 0..13 {
            harness.key("l");
        }
        harness.settle().await;

        let frame = harness.render();
        assert!(
            frame.contains(" Catalogue  Targets "),
            "Targets follows Catalogue: {frame}"
        );
        assert!(
            frame.contains("d retire"),
            "the active section is Targets: {frame}"
        );
        assert!(frame.contains("local"), "{frame}");
    }
}
