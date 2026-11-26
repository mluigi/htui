//! `Settings > Boxes` (MOD-7 milestone 2, PRD D4, `R-TUI-8`): every box of this user with its
//! profile, tools, probed and declared tags, quirks, executor and last probe; declared tags,
//! quirks and the executor (MOD-41 plan D10) edited as a compare-and-set a reconnect cannot
//! stale; the probe on this box only. `s` edits the app-wide probe spec overlay (MOD-51 D6) in
//! the body, box or no box. `v` cycles the box's worker log level and saves it at once, last
//! write wins, no token (MOD-122 M2 D11).
//!
//! On this box only, the detail's `code tools` row summarises the developer tools the seed knows
//! (MOD-179 M2-D1): `c` opens the **tools view** in the detail pane, one row per seed key with
//! what the box probe found, the latest release and a state word, and `i` pre-flights an install
//! or update whose plan is answered `y`/`n` under the rows (M2-D3, M2-D4). The latest versions
//! come from the agent runtime's cache ([`StoreRequest::ToolVersions`], M2-D2); the stream is
//! this section's alone, so an agent install's frames never touch it.
//!
//! Each row also has a `ready` cell (MOD-128 M2 T5): how ready the tools catalogue's entry that
//! installs the row's seed key is on this box (`ready`, `not running`, `warming`, ...), read from
//! the runtime beside the versions ([`StoreRequest::BundleReadiness`]). The catalogue ties row to
//! entry through its `install` key, so no tool is named here; a row no entry installs reads `-`.
//! A state that says more (a daemon's stderr, a version the catalogue was not verified on) puts
//! that line under the list while the cursor is on the row. Nothing is stored.
//!
//! Holds no store handle and mints no id (`R-NF-3`): every `BoxId` it sends came out of a
//! [`BoxesSnapshot`].
//!
//! What is on screen is always the last snapshot the worker assembled
//! ([`crate::box_settings::serve`]): no row is ever patched in locally, so there is exactly one
//! source of truth (the rule [`crate::prompt_settings`] states in its module doc).
//!
//! It draws through the kit (MOD-115 M3): the list is a `kit::list` (gutter, band), the detail a
//! `kit::form` whose open editor is its focused row (MOD-85: the marker, not an accented label),
//! the notice `kit::text` lines and the empty states `kit::empty` with a next step. Every hint and
//! every sentence that names a key reads it through the mode's stack, and acts resolve from
//! [`Ctx::pressed`] (MD-A).
//!
//! Known residue, the kinds section's H-9 (D56, R-29): a `Boxes` reply carries nothing that says
//! which request it answers, so `busy` is the whole of the attribution. A read that lands between
//! a save and its reply (a scope change or a tab re-activation) is taken for that reply and closes
//! the editor early; if the save then comes back `BoxesStale`, `CHANGED_ELSEWHERE_CLOSED` says
//! nothing was written and how to retry. For a probe spec save the early close also shows
//! `spec_saved`'s notice and loses the typed text, as for `edit_box`; the real reply's notice then
//! replaces it (`CHANGED_ELSEWHERE_CLOSED`, or the refusal's sentence), and nothing is written
//! wrongly (MOD-51 F-11, blueprint R-1). The same race can also land a tags or quirks save's
//! `BoxesStale` in the probe spec editor's branch (opened after the early close), refreshing the
//! spec token; nothing is written wrongly either (MOD-51 LOW-5).

use htui_core::model::{
    BoxId, BoxRecord, Executor, LogShipLevel, Scope, canonical_declared_tags,
    declared_tags_from_text,
};

use std::cell::Cell;
use std::collections::BTreeSet;

use super::agents::{CANCELLING, phase_cell};
use crate::app::{Ctx, Handled};
use crate::box_settings::{BoxesSnapshot, READ_NAME, REQUEST_NAMES, SpecView};
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::store_worker::{InstallFrame, StoreReply, StoreRequest, ToolLatest};
use crate::ui::cells::{self, cell_width};
use crate::ui::kit::empty::{self, NextStep};
use crate::ui::kit::form::{self, Form};
use crate::ui::kit::label;
use crate::ui::kit::list::{self, RowKind};
use crate::ui::kit::pane::ScrollSpan;
use crate::ui::kit::text::{Tone, notice, wrapped};
use crate::ui::kit::{chips::key_line, modal::modal_rest};
use crate::ui::tabs::settings::{
    CHANGED_ELSEWHERE_CLOSED, DELETED_ELSEWHERE, SectionId, SettingsSection, changed_elsewhere,
    is_error,
};
use crate::ui::{FieldOutcome, TextArea, TextField, Theme};
use chrono::{DateTime, Utc};
use crossterm::event::KeyEvent;
use htui_agent::install::tool::{ToolAction, ToolOutcome, ToolPlan, older};
use htui_agent::{InstallPhase, ManualSteps};
use htui_core::model::BoxEdit;
use htui_core::model::BoxTool;
use htui_core::model::bundle::bundled;
use htui_core::model::readiness::{EntryStatus, Readiness};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use serde_json::Value;

/// What the body says before any boxes have arrived; [`reads_them`] is its next step.
const NOT_READ: &str = "boxes not read yet";

/// The next step of [`NOT_READ`]: `reload`, the label of `common.reload` through the browse
/// stack, reads them; unbound, opening the section does.
fn reads_them(reload: Option<&str>) -> String {
    match reload {
        Some(reload) => format!("{reload} reads the boxes"),
        None => "the boxes are read when this section opens".to_owned(),
    }
}

/// The opening of the one line a refused read leaves (the prompt section's `UNAVAILABLE` style);
/// [`asks_again`] is its next step.
const UNAVAILABLE: &str = "boxes unavailable";

/// The next step of [`UNAVAILABLE`] (MOD-83): `reload` asks again; unbound, opening the section
/// does.
fn asks_again(reload: Option<&str>) -> String {
    match reload {
        Some(reload) => format!("{reload} asks again once the store answers"),
        None => "the store is asked again when this section opens".to_owned(),
    }
}

/// What the body says over a list with no box in it.
const NO_BOXES: &str = "no box is registered for this user yet";

/// The next step of [`NO_BOXES`]: a box registers itself when it connects.
const NO_BOXES_NEXT: &str = "a box is listed once htui connects from it";

/// The Browse keys (MOD-51 D6: `s` opens the probe spec editor; `p probe this box` became
/// `p probe` so the line fits an 80-column terminal, blueprint F-10, and [`THIS_BOX_ONLY`] still
/// explains `p` on another box). The worker log level (MOD-122 M2 D11) comes last: at 80 columns
/// it is the one the line's ellipsis takes, and its row's help still names the key. The code tools
/// key (MOD-179 M2-D3, R1a L4) comes before reload; since it joined, the ellipsis takes the level
/// at 100 columns too, and at 80 reload and the level.
const HINT_BROWSE: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::BoxesEditTags, "tags"),
    Hint::One(Act::BoxesEditQuirks, "quirks"),
    Hint::One(Act::BoxesExecutor, "executor"),
    Hint::One(Act::BoxesProbe, "probe"),
    Hint::One(Act::BoxesEditSpec, "spec"),
    Hint::One(Act::BoxesTools, "tools"),
    Hint::One(Act::Reload, "reload"),
    Hint::One(Act::BoxesLogLevel, "worker level"),
];

/// [`HINT_BROWSE`] while this section's code tool install is planned or runs (MOD-179 M2-D4,
/// R1a L4): the install outlives the tools view, and its cancel key still works here.
const HINT_BROWSE_INSTALLING: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::BoxesEditTags, "tags"),
    Hint::One(Act::BoxesEditQuirks, "quirks"),
    Hint::One(Act::BoxesExecutor, "executor"),
    Hint::One(Act::BoxesProbe, "probe"),
    Hint::One(Act::BoxesEditSpec, "spec"),
    Hint::One(Act::BoxesTools, "tools"),
    Hint::One(Act::BoxesCancel, "cancel install"),
    Hint::One(Act::Reload, "reload"),
    Hint::One(Act::BoxesLogLevel, "worker level"),
];

/// The Browse keys over a read list with no box in it: the spec is app-wide, so `s` still works
/// (MOD-51 D6).
const HINT_NO_LIST: HintSpec = &[
    Hint::One(Act::BoxesEditSpec, "spec"),
    Hint::One(Act::Reload, "reload"),
];

/// The Browse keys before the first read and over a refused one, where `s` does nothing
/// (MOD-51 F-3).
const HINT_RELOAD: HintSpec = &[Hint::One(Act::Reload, "reload")];

/// The tag editor's keys: the field's own (MOD-67 D13), `field.submit` and `field.cancel` through
/// [`views::CAPTURE`] (MOD-115 M3 C6): `Enter saves · Esc cancels` by default.
const HINT_TAGS: HintSpec = &[
    Hint::One(Act::FieldSubmit, "saves"),
    Hint::One(Act::FieldCancel, "cancels"),
    Hint::Text("comma-separated"),
];

/// The quirks editor's keys (OQ-16: `Enter` is a line break, so `form.save`, `Ctrl+s`, saves).
/// The way out and the line break are the field's (C6): `field.submit`'s chord reaches the
/// `TextArea` as `Enter`, so it is the key that breaks the line.
const HINT_QUIRKS: HintSpec = &[
    Hint::One(Act::FormSave, "saves"),
    Hint::One(Act::FieldCancel, "cancels"),
    Hint::One(Act::FieldSubmit, "breaks the line"),
];

/// The executor confirmation's keys (MOD-41 plan D10): `y write · n/Esc cancel` by default.
const HINT_EXECUTOR: HintSpec = &[
    Hint::One(Act::ConfirmYes, "write"),
    Hint::All(Act::ConfirmNo, "cancel"),
];

/// The probe spec editor's keys (MOD-51 D6; OQ-16: `Enter` is a line break, so `form.save`
/// saves).
const HINT_SPEC: HintSpec = &[
    Hint::One(Act::FormSave, "saves"),
    Hint::One(Act::FieldCancel, "cancels"),
    Hint::One(Act::FieldSubmit, "breaks the line"),
    Hint::Text("blank clears"),
];

/// The tools view's keys over a row the box probe did not find (MOD-179 M2-D3): one act installs
/// or updates, so its label follows the row.
const HINT_TOOLS_INSTALL: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::BoxesInstall, "install"),
    Hint::One(Act::Reload, "reload"),
    Hint::One(Act::Back, "back"),
];

/// The tools view's keys over a row the box probe found (MOD-179 M2-D3).
const HINT_TOOLS_UPDATE: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::BoxesInstall, "update"),
    Hint::One(Act::Reload, "reload"),
    Hint::One(Act::Back, "back"),
];

/// The tools view's keys while this section's install is planned or runs (MOD-179 M2-D4).
const HINT_TOOLS_RUNNING: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, "move"),
    Hint::One(Act::BoxesCancel, "cancel"),
    Hint::One(Act::Reload, "reload"),
    Hint::One(Act::Back, "back"),
];

/// The install question's keys (MOD-179 M2-D4): `y install · n/Esc cancel` by default.
const HINT_TOOL_CONSENT_INSTALL: HintSpec = &[
    Hint::One(Act::ConfirmYes, "install"),
    Hint::All(Act::ConfirmNo, "cancel"),
];

/// The update question's keys (MOD-179 M2-D4): `y update · n/Esc cancel` by default.
const HINT_TOOL_CONSENT_UPDATE: HintSpec = &[
    Hint::One(Act::ConfirmYes, "update"),
    Hint::All(Act::ConfirmNo, "cancel"),
];

/// What the install question swallows rather than passes (MOD-179 M2-D4, Agents'
/// `CONSENT_SWALLOWS`): the tools view's own keys, resolved through [`views::BOXES_TOOLS`] so a
/// rebound one is swallowed under its new chord, and kept out of [`views::BOXES_CONSENT`] so the
/// `?` box lists no dead key under the question.
const BOXES_CONSENT_SWALLOWS: &[Act] = &[
    Act::ListDown,
    Act::ListUp,
    Act::BoxesInstall,
    Act::BoxesCancel,
    Act::BoxesTools,
    Act::Reload,
];

/// [`StoreRequest::ToolVersions`]'s name: its refusal is this section's to say (M2-D2).
const VERSIONS_NAME: &str = "tool_versions";

/// [`StoreRequest::BundleReadiness`]'s name: its refusal is this section's to say (MOD-128 M2 T5).
const READY_NAME: &str = "bundle_readiness";

/// [`StoreRequest::ToolInstallPlan`]'s and [`StoreRequest::ToolInstallConfirm`]'s names: their
/// refusals are the shell's sentence, and this section returns to `Idle` (M2-D4).
const TOOL_INSTALL_NAMES: [&str; 2] = ["tool_install_plan", "tool_install_confirm"];

/// [`StoreRequest::InstallCancel`]'s name, shared with an agent install's cancel.
const CANCEL_NAME: &str = "install_cancel";

/// `c` on a box that is not this one (MOD-179 M2-D3).
const TOOLS_THIS_BOX_ONLY: &str = "code tools are listed for this box only";

/// `i` while a probe runs (MOD-179 M2-D4): the install ends by re-probing the box.
const INSTALL_WHILE_PROBING: &str = "a probe is running; install afterwards";

/// `i` while this section's install is planned or runs (MOD-179 M2-D4).
const INSTALL_RUNNING: &str = "an install is already running";

/// The `code tools` row over manual steps a failed plan left behind an editor (R1a M1).
const MANUAL_WAITS: &str = "manual steps wait";

/// The hint's sign of a plan that landed behind an open editor (R1a L2).
const QUESTION_WAITS: &str = "an install question waits";

/// The `code tools` row over a plan that waits for an answer (R1a L2): what it would do, and the
/// tools key (`settings.boxes.tools` through the browse stack) that shows the question; unbound,
/// the clause goes.
fn question_waits(plan: &ToolPlan, tools_key: Option<&str>) -> String {
    let waits = format!(
        "{} of {} waits for an answer",
        plan.action.as_str(),
        plan.key
    );
    match tools_key {
        Some(key) => format!("{waits} \u{b7} {key} shows it"),
        None => waits,
    }
}

/// The notice a plan that failed on the network leaves behind an open editor (R1a M1): the plan's
/// sentence, and the tools key that shows the steps once the editor is closed; unbound, the
/// sentence alone.
fn manual_waits(message: &str, tools_key: Option<&str>) -> String {
    match tools_key {
        Some(key) => format!("{message}; {key} shows the manual steps"),
        None => message.to_owned(),
    }
}

/// `p` while this section's install is planned or runs (MOD-179 M2-D4, Agents' `r`).
const PROBE_WHILE_INSTALLING: &str = "an install is running; probe afterwards";

/// What the section says of an install the user turned down.
const DECLINED: &str = "install declined";

/// What the section says of an install that was stopped.
const CANCELLED: &str = "install cancelled";

/// What a versions read in flight reads as, in the summary and in a row's state.
const READING: &str = "reading\u{2026}";

/// A version the tools view has none of: not installed, presence-only, or no latest read.
const ABSENT: &str = "\u{2014}";

/// The `ready` cell of a row no catalogue entry installs (MOD-128 M2 T5).
const NO_ENTRY: &str = "-";

/// The catalogue key of the entry that installs seed key `install`, if any. The catalogue says
/// which row is which entry, so no tool is named here.
fn entry_installing(install: &str) -> Option<&'static str> {
    bundled()
        .entries
        .iter()
        .find(|(_, entry)| entry.install.as_deref() == Some(install))
        .map(|(key, _)| key.as_str())
}

/// The dim line above the probe spec editor: what the text is, and what blank does (MOD-51 D6).
/// It names no setting key (MOD-115 M3: no internal value on screen) and wraps in a narrow body.
const SPEC_TITLE: &str = "stored overlay, merged into the seed by tool name; blank clears it";

/// A probe spec save applied (MOD-51 D6, D8): nothing re-probes now; the next probe or connect
/// does. `probe` is the label of `settings.boxes.probe` through the browse stack (MOD-115 M3 C5),
/// `p` by default; unbound, the sentence names the probe and no key.
fn spec_saved(probe: Option<&str>) -> String {
    let next = probe.unwrap_or("probe");
    format!("probe spec saved \u{2014} the next {next} (or the next connect) re-probes under it")
}

/// The opening of a probe spec that does not parse; `serde_json`'s own sentence follows.
const SPEC_NOT_JSON: &str = "the overlay is not JSON";

/// How many lines `PageUp`/`PageDown` move in the probe spec editor: its drawn height follows
/// the frame, which `on_key` cannot see.
const SPEC_PAGE: u16 = 10;

/// The list pane's width: the kit's one-cell gutter, 27 cells of label and the one-column gap to
/// the detail pane (MOD-115 M3: one more than before, for the gutter, so a label keeps its room).
const LIST_WIDTH: u16 = 29;

/// The detail form's label column (the kit form adds its gutter before it and two cells after).
const LABEL_WIDTH: u16 = 14;

/// How many lines the quirks editor shows at most.
const QUIRKS_HEIGHT: u16 = 6;

/// How many hex digits of the spec digest the spec line shows (D51).
const DIGEST_SHOWN: usize = 12;

/// How many hex digits of a box id tell two same-named boxes apart (PRD `:262`).
const ID_SUFFIX: usize = 8;

/// What a second write is told while the first is still out (D56, MOD-51 F-5), in words
/// (MOD-115 M3: no request name on screen).
fn in_flight(busy: &str) -> String {
    format!("still {} \u{2014} wait for the store's answer", doing(busy))
}

/// A request in flight in words, by [`StoreRequest::name`] ([`REQUEST_NAMES`]).
fn doing(busy: &str) -> &'static str {
    match busy {
        "boxes" => "reading the boxes",
        "edit_box" => "saving the box",
        "set_probe_spec" => "saving the probe spec",
        "set_box_log_level" => "saving the worker level",
        _ => "writing",
    }
}

/// [`changed_elsewhere`] for the executor confirmation, where `yes`, `ConfirmYes`'s label through
/// `BOXES_EXECUTOR` (MOD-67 M6 D4), is the write that retries (MOD-41 plan D10); with none bound
/// the clause goes. Starts `changed elsewhere`, so `is_error` draws it in `theme.error`.
fn changed_elsewhere_executor(yes: Option<&str>) -> String {
    match yes {
        Some(yes) => format!(
            "changed elsewhere since you opened it \u{2014} reloaded; {yes} retries against the \
             current row"
        ),
        None => "changed elsewhere since you opened it \u{2014} reloaded".to_owned(),
    }
}

/// `p` on a box that is not this one (PRD D4).
const THIS_BOX_ONLY: &str = "the probe runs on this box only";

/// The name `busy` carries while an `EditBox` is in flight: the request's own name.
const EDIT_NAME: &str = REQUEST_NAMES[1];

/// The name `busy` carries while a `SetProbeSpec` is in flight (MOD-51 D6).
const SPEC_NAME: &str = REQUEST_NAMES[2];
/// The name `busy` carries while a `SetBoxLogLevel` is in flight (MOD-122 M2 D11).
const LEVEL_NAME: &str = REQUEST_NAMES[3];

/// The worker log level row's help on a box that is not a headless worker (MOD-122 M2 D11): the
/// level is stored, but only `htui worker` reads it.
const LEVEL_ELSEWHERE: &str = "applies to `htui worker` on this box";

/// The worker log level row's help (MOD-122 M2 D11): where the level applies on a box that is not
/// a headless worker, and the key that cycles it, `settings.boxes.log_level` through the browse
/// stack; unbound, the key clause goes, and a worker box with no key has no help.
fn level_help(worker: bool, cycle: Option<&str>) -> Option<String> {
    let cycles = cycle.map(|key| format!("{key} cycles"));
    match (worker, cycles) {
        (true, cycles) => cycles,
        (false, Some(cycles)) => Some(format!("{LEVEL_ELSEWHERE} \u{b7} {cycles}")),
        (false, None) => Some(LEVEL_ELSEWHERE.to_owned()),
    }
}

/// The level after `level` in `off → error → warn → info → debug → off` (MOD-122 M2 F8).
fn next_level(level: LogShipLevel) -> LogShipLevel {
    let all = LogShipLevel::ALL;
    let at = all.iter().position(|each| *each == level).unwrap_or(0);
    all[(at + 1) % all.len()]
}

/// The section.
#[derive(Debug, Default)]
pub struct BoxesSection {
    /// The last `Boxes` or `BoxesStale`; `None` before the first.
    snapshot: Option<BoxesSnapshot>,
    /// Why the read was refused (`Failed { request: "boxes" }`); cleared by the next snapshot.
    unavailable: Option<String>,
    /// The selected box, by id so a reload that inserts a box does not move the selection (D62).
    selected: Option<BoxId>,
    /// Browse, or one editor.
    mode: Mode,
    /// The write in flight (D56): `Some("edit_box")` between an `EditBox` and its reply,
    /// `Some("set_probe_spec")` between a `SetProbeSpec` and its reply (MOD-51 D6),
    /// `Some("set_box_log_level")` between a `SetBoxLogLevel` and its reply (MOD-122 M2 D11).
    busy: Option<&'static str>,
    /// A `ProbeBox` is in flight: the hint says so. Cleared by `BoxProbed` or its `Failed`.
    probing: bool,
    /// The one notice line; drawn in `theme.error` when `is_error` says so.
    notice: Option<String>,
    /// The list's scroll as of the last render, for the Settings pane's scrollbar (MOD-115 M3
    /// D-11, RV2): beside the list's rows; `None` while no list is drawn.
    scroll: Cell<Option<ScrollSpan>>,
    /// The code tools' latest versions as the runtime last answered (MOD-179 M2-D2).
    versions: Versions,
    /// A `ToolVersions` is in flight over rows already read: every row's state says `reading…`
    /// until it answers.
    rereading: bool,
    /// How ready the catalogue's entries are, as the runtime last answered (MOD-128 M2 T5).
    ready: Ready,
    /// A `BundleReadiness` is in flight over rows already read: every row with an entry says
    /// `reading…` until it answers.
    ready_rereading: bool,
    /// This section's code tool install (MOD-179 M2-D4): on the section, not the mode, so it
    /// outlives leaving the tools view.
    tool_install: ToolInstall,
    /// The last notice the install set (R1a L3): a save's reply clears the notice line only when
    /// what it shows is not this, so "installed …" outlives a save that was in flight beside it.
    install_said: Option<String>,
}

/// The code tools' latest versions (MOD-179 M2-D2): one row per seed key, in seed order.
#[derive(Debug, Default)]
enum Versions {
    /// Nothing answered yet.
    #[default]
    NotRead,
    /// The last `ToolVersions`.
    Read(Vec<ToolLatest>),
    /// The read was refused (`Failed { request: "tool_versions" }`): why.
    Unavailable(String),
}

/// How ready the catalogue's entries are (MOD-128 M2 T5): one status per entry, in key order.
#[derive(Debug, Default)]
enum Ready {
    /// Nothing answered yet.
    #[default]
    NotRead,
    /// The last `BundleReadiness`.
    Read(Vec<EntryStatus>),
    /// The read was refused (`Failed { request: "bundle_readiness" }`): why.
    Unavailable(String),
}

/// What the `ready` cell of one code tools row has to say.
#[derive(Debug)]
enum ReadyLook<'a> {
    /// No catalogue entry installs the row's key, or the answer holds none for it.
    NoEntry,
    /// The read is still out.
    Reading,
    /// The read was refused: why.
    Refused(&'a str),
    /// The entry's status.
    Of(&'a EntryStatus),
}

impl ReadyLook<'_> {
    /// The cell: the state word, `reading…`, `unavailable`, or `-` for a row with no entry.
    fn cell(&self) -> String {
        match self {
            Self::NoEntry => NO_ENTRY.to_owned(),
            Self::Reading => READING.to_owned(),
            Self::Refused(_) => "unavailable".to_owned(),
            Self::Of(status) => status.readiness.word().to_owned(),
        }
    }

    /// The line under the list while the cursor is on the row, when the cell says less than there
    /// is to say: why a read was refused, the stderr of a daemon that is not running, the version
    /// found and the range wanted. A ready, warming or not installed row has nothing to add.
    fn line(&self) -> Option<String> {
        match self {
            Self::NoEntry | Self::Reading => None,
            Self::Refused(why) => Some(format!("unavailable: {why}")),
            Self::Of(status) => match &status.readiness {
                Readiness::WrongSurface { found, want } => Some(format!(
                    "{}: found {found}, want {want}",
                    status.readiness.word()
                )),
                _ if status.detail.is_empty() => None,
                other => Some(format!("{}: {}", other.word(), status.detail)),
            },
        }
    }
}

/// How far a code tool install this section asked for has got (MOD-179 M2-D4; Agents'
/// `InstallState`, keyed on the seed key).
#[derive(Debug, Default)]
enum ToolInstall {
    /// Nothing is planned, running or waiting to be read.
    #[default]
    Idle,
    /// `i` was pressed and the pre-flight has not answered yet.
    Planning {
        /// The seed key it was pressed on.
        key: String,
    },
    /// A plan is on screen, waiting for `y`, `n` or `Esc`. Held whole: `y` sends it back
    /// unchanged (MOD-179 D10).
    Pending {
        /// Exactly what `y` accepts.
        plan: Box<ToolPlan>,
    },
    /// The user consented and the stream is running.
    Running {
        /// Whose row the progress cell belongs to.
        key: String,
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
        /// The steps.
        steps: Box<ManualSteps>,
        /// Why the plan stopped.
        message: String,
    },
}

impl ToolInstall {
    /// Whether a stream of this section's is planned or running: the frames it accepts.
    fn owns_a_stream(&self) -> bool {
        matches!(self, Self::Planning { .. } | Self::Running { .. })
    }
}

/// What a code tool row says of itself (MOD-179 M2-D1).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ToolState {
    /// Its latest version is being read.
    Reading,
    /// The box probe did not find it; and why the latest could not be read, when it could not
    /// (R1a M2).
    NotInstalled(Option<String>),
    /// The box probe found it but reports no version (a presence-only probe); and why the latest
    /// could not be read, when it could not.
    Installed(Option<String>),
    /// The installed version is the latest.
    Current,
    /// A newer release is out, by the plan's own comparison.
    UpdateAvailable,
    /// The latest version could not be read: why.
    LatestUnknown(String),
}

impl ToolState {
    /// The state word a row shows.
    fn word(&self) -> String {
        match self {
            Self::Reading => READING.to_owned(),
            Self::NotInstalled(why) => with_unknown("not installed", why.as_deref()),
            Self::Installed(why) => with_unknown("installed", why.as_deref()),
            Self::Current => "current".to_owned(),
            Self::UpdateAvailable => "update available".to_owned(),
            Self::LatestUnknown(why) => latest_unknown(why),
        }
    }
}

/// What a row says of a latest read that was refused.
fn latest_unknown(why: &str) -> String {
    format!("latest unknown: {why}")
}

/// `fact`, then the refused latest read's reason when there is one (R1a M2): the installed fact
/// stays first, so the row still says it under a read that failed.
fn with_unknown(fact: &str, why: Option<&str>) -> String {
    match why {
        Some(why) => format!("{fact} \u{b7} {}", latest_unknown(why)),
        None => fact.to_owned(),
    }
}

/// A row's state from what the box probe found (`installed`) and the latest read (`latest`,
/// `None` while it is being read). An installed version older than the latest, by
/// [`older`] (the plan's own comparison, so the row never says "update" where the plan would
/// refuse one), is an update; a presence-only probe cannot be compared.
fn tool_state(installed: Option<&BoxTool>, latest: Option<&Result<String, String>>) -> ToolState {
    let Some(latest) = latest else {
        return ToolState::Reading;
    };
    let unknown = latest.as_ref().err().cloned();
    let Some(tool) = installed else {
        return ToolState::NotInstalled(unknown);
    };
    if tool.version.is_empty() {
        return ToolState::Installed(unknown);
    }
    match latest {
        Err(why) => ToolState::LatestUnknown(why.clone()),
        Ok(latest) if older(&tool.version, latest) => ToolState::UpdateAvailable,
        Ok(_) => ToolState::Current,
    }
}

/// The box probe's row for a latest row: matched by the seed entry's probe key.
fn probed<'a>(record: &'a BoxRecord, row: &ToolLatest) -> Option<&'a BoxTool> {
    record.tools.iter().find(|tool| tool.name == row.probe)
}

/// The `code tools` row's one line (MOD-179 M2-D1): how many rows the box probe found, how many
/// have an update, and the key that lists them (`tools_key`, `settings.boxes.tools` through the
/// browse stack; unbound, the clause goes); `reading…` before the first read, or why it was
/// refused.
fn tool_summary(versions: &Versions, record: &BoxRecord, tools_key: Option<&str>) -> String {
    let rows = match versions {
        Versions::NotRead => return READING.to_owned(),
        Versions::Unavailable(why) => return format!("unavailable: {why}"),
        Versions::Read(rows) => rows,
    };
    let states: Vec<ToolState> = rows
        .iter()
        .map(|row| tool_state(probed(record, row), Some(&row.latest)))
        .collect();
    let found = states
        .iter()
        .filter(|state| !matches!(state, ToolState::NotInstalled(_)))
        .count();
    let updates = states
        .iter()
        .filter(|state| **state == ToolState::UpdateAvailable)
        .count();
    let mut summary = format!("{found} of {} installed", rows.len());
    if updates > 0 {
        summary.push_str(&format!(
            " \u{b7} {}",
            label::plural(updates, "update", "updates")
        ));
    }
    if let Some(key) = tools_key {
        summary.push_str(&format!(" \u{b7} {key} lists them"));
    }
    summary
}

/// The one line a finished code tool install leaves (MOD-179 M2-D4): what the box probe now
/// finds, and a copy earlier on `PATH` when one wins; or what failed and what a rollback restored.
fn tool_notice(outcome: &ToolOutcome) -> String {
    match outcome {
        ToolOutcome::Installed {
            key,
            action,
            version,
            shadowed_by,
            ..
        } => {
            let done = match action {
                ToolAction::Install => "installed",
                ToolAction::Update => "updated",
            };
            let mut notice = format!("{done} {key} {version}");
            if let Some(path) = shadowed_by {
                notice.push_str(&format!("; another copy comes first on PATH: {path}"));
            }
            notice
        }
        ToolOutcome::Failed {
            key,
            action,
            reason,
            restored,
            ..
        } => {
            let mut notice = format!("{} of {key} failed: {reason}", action.as_str());
            if let Some(version) = restored {
                notice.push_str(&format!("; {version} restored"));
            }
            notice
        }
    }
}

/// Browse, or one editor open: over one box, or over the app-wide probe spec (MOD-51 D6).
#[derive(Debug, Default)]
enum Mode {
    /// No editor open.
    #[default]
    Browse,
    /// The declared-tags editor: a comma list in one line.
    Tags(Editor<TextField, Vec<String>>),
    /// The quirks editor: free text over several lines.
    Quirks(Editor<TextArea, String>),
    /// The executor flip, awaiting y/n (MOD-41 plan D10).
    Executor(ExecutorFlip),
    /// The probe spec editor (MOD-51 D6): app-wide, over no box.
    Spec(SpecEditor),
    /// This box's code tools list in the detail pane (MOD-179 M2-D3), the highlighted row at
    /// `cursor` in the versions' reply order.
    Tools {
        /// The highlighted row.
        cursor: usize,
    },
}

/// An open probe spec editor: the token it holds, and the widget.
///
/// `TextArea` redacts its `Debug`, so the derived one prints no typed text.
#[derive(Debug)]
struct SpecEditor {
    /// `SpecView.stored`'s `updated_at` at open, `None` for no row; replaced only by a
    /// `BoxesStale` (D48), never by a plain `Boxes`. The blank rule reads it (D6, F-4; amended
    /// at review (MOD-51 LOW-1): the live token decides).
    expected: Option<DateTime<Utc>>,
    /// The overlay pretty-printed (`serde_json::to_string_pretty`), or empty; the cursor at the
    /// end, as the quirks editor's.
    input: TextArea,
}

/// An open executor confirmation: the box, the token it opened on, and the flip it proposes.
#[derive(Debug)]
struct ExecutorFlip {
    /// From the snapshot row the confirmation opened on.
    box_id: BoxId,
    /// That row's hostname, kept for the question: a plain read that drops the box moves the
    /// selection, and the question must still name the box `y` writes to (D48).
    hostname: String,
    /// `edit_version` at open; replaced only by a `BoxesStale` (D48).
    expected: i32,
    /// `Executor::of(&row.settings)` at open.
    from: Executor,
    /// What `y` writes: always `Tui` or `Worker`, since `edit_box` refuses `Other(_)` (F-35).
    to: Executor,
}

impl ExecutorFlip {
    /// The flip `w` proposes over `record`: `tui` to `worker`, and anything else back to `tui`,
    /// the default (F-35: an unknown value cannot be written, so it cannot be kept either).
    fn over(record: &BoxRecord) -> Self {
        let from = Executor::of(&record.row.settings);
        let to = match from {
            Executor::Tui => Executor::Worker,
            Executor::Worker | Executor::Other(_) => Executor::Tui,
        };
        Self {
            box_id: record.row.id,
            hostname: record.row.hostname.clone(),
            expected: record.row.edit_version,
            from,
            to,
        }
    }

    /// The confirmation line over the flip's own box: the flip, then what it changes.
    fn question(&self) -> String {
        let consequence = match self.to {
            Executor::Worker => {
                "The TUI stops walking runs here; `htui worker` must run on this box."
            }
            Executor::Tui | Executor::Other(_) => "The TUI walks this box's runs again.",
        };
        format!(
            "executor of `{}`: `{}` \u{2192} `{}`? {consequence}",
            self.hostname, self.from, self.to
        )
    }
}

/// An open editor: the box, the token it opened on, the value it opened on, the widget.
///
/// `TextField` and `TextArea` both redact their `Debug`, so the derived one prints no typed text;
/// `opened_on` is stored data, not typed text.
#[derive(Debug)]
struct Editor<W, O> {
    /// From the snapshot row the editor opened on.
    box_id: BoxId,
    /// `edit_version` at open; replaced only by a `BoxesStale` (D48).
    expected: i32,
    /// Tags: `canonical_declared_tags(opened list)`; quirks: the normalised opening text. Never
    /// refreshed (D59, the kinds section's `stored_budget` rule).
    opened_on: O,
    /// The widget.
    input: W,
}

impl BoxesSection {
    /// Stable identity (plan D47, OQ-19).
    pub const ID: SectionId = SectionId("boxes");

    /// A section with nothing read yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The listed boxes, empty before the first snapshot.
    fn boxes(&self) -> &[BoxRecord] {
        self.snapshot
            .as_ref()
            .map_or(&[][..], |snapshot| snapshot.boxes.as_slice())
    }

    /// The selected box's record, when it is listed.
    fn selected_record(&self) -> Option<&BoxRecord> {
        let id = self.selected?;
        self.boxes().iter().find(|record| record.row.id == id)
    }

    /// The box an open editor is over; the probe spec editor is over none.
    fn editor_box(&self) -> Option<BoxId> {
        match &self.mode {
            Mode::Browse | Mode::Spec(_) | Mode::Tools { .. } => None,
            Mode::Tags(editor) => Some(editor.box_id),
            Mode::Quirks(editor) => Some(editor.box_id),
            Mode::Executor(flip) => Some(flip.box_id),
        }
    }

    /// `j`/`k`: one row down or up, stopping at the ends (D62: by id, so the move is relative to
    /// wherever the selected box is in the current list).
    fn move_selection(&mut self, down: bool) {
        let boxes = self.boxes();
        let Some(at) = self
            .selected
            .and_then(|id| boxes.iter().position(|record| record.row.id == id))
        else {
            self.selected = boxes.first().map(|record| record.row.id);
            return;
        };
        let next = if down {
            (at + 1).min(boxes.len().saturating_sub(1))
        } else {
            at.saturating_sub(1)
        };
        self.selected = boxes.get(next).map(|record| record.row.id);
    }

    /// A snapshot arrived: it replaces the list whole, and the selection is kept when its box is
    /// still listed, else the first box (this box on the first snapshot).
    fn replace(&mut self, snapshot: &BoxesSnapshot) {
        let first = self.snapshot.is_none();
        self.unavailable = None;
        let listed = |id: BoxId| snapshot.boxes.iter().any(|record| record.row.id == id);
        self.selected = match self.selected {
            Some(id) if listed(id) => Some(id),
            _ => match snapshot.this_box {
                Some(this) if first && listed(this) => Some(this),
                _ => snapshot.boxes.first().map(|record| record.row.id),
            },
        };
        self.snapshot = Some(snapshot.clone());
    }

    /// `Boxes` (D48, D56): only the reply to this section's own save closes an editor; a plain
    /// read (`r`, activation, the re-read after a probe or a reconnect) leaves the editor, its
    /// text and its token alone. A probe spec save that applied says the next `p` re-probes
    /// (MOD-51 D6, D8).
    fn on_boxes(&mut self, snapshot: &BoxesSnapshot, keys: &Keys) {
        self.replace(snapshot);
        if let Some(name) = self.busy.take() {
            // The save's editor closes; the tools view is no editor (a level write cycled from
            // Browse may answer after `c` opened it), so it stays.
            if !matches!(self.mode, Mode::Tools { .. }) {
                self.mode = Mode::Browse;
            }
            // R1a L3: the notice the save owns goes (its editor's, its own in-flight one); one
            // the install set meanwhile is not the save's to erase.
            let install_notice = self.notice.is_some() && self.notice == self.install_said;
            if name == SPEC_NAME {
                self.notice = Some(spec_saved(
                    keys.label(views::BOXES_BROWSE, Act::BoxesProbe).as_deref(),
                ));
            } else if !install_notice {
                self.notice = None;
            }
        }
    }

    /// A notice the install sets (R1a L3): remembered, so a save's reply does not take it for
    /// its own.
    fn say_install(&mut self, notice: String) {
        self.install_said = Some(notice.clone());
        self.notice = Some(notice);
    }

    /// `BoxesStale` (D48): the list is replaced, the editor keeps its text and takes the current
    /// row's token, and the retry is a second save rather than an automatic write. The sentence
    /// names the retry key `keys` binds there (MOD-67 M6 D4): `form.save` in the quirks and spec
    /// editors, where `Enter` breaks the line, `field.submit` in the tag editor (MOD-115 M3 D-5).
    fn on_stale(&mut self, snapshot: &BoxesSnapshot, keys: &Keys) {
        let save = keys.label(views::BOXES_EDITOR, Act::FormSave);
        let submit = keys.label(views::CAPTURE, Act::FieldSubmit);
        let was = self.busy.take();
        self.replace(snapshot);
        // MOD-51 F-6(a): the probe spec editor is over no box, so it is settled before
        // `editor_box` would take it for no editor at all. Its token is the overlay row's, `None`
        // when the row is gone (the retry is then an insert).
        if let Mode::Spec(editor) = &mut self.mode {
            editor.expected = snapshot.spec.stored.as_ref().map(|row| row.updated_at);
            self.notice = Some(changed_elsewhere(save.as_deref()));
            return;
        }
        let Some(box_id) = self.editor_box() else {
            // A level write has no token to spend, so its only miss is a box gone (MOD-122 M2
            // F9). Otherwise nothing is open to retry from, so the sentence has to say the write
            // did not apply.
            self.notice = Some(if was == Some(LEVEL_NAME) {
                DELETED_ELSEWHERE.to_owned()
            } else {
                CHANGED_ELSEWHERE_CLOSED.to_owned()
            });
            return;
        };
        let now = snapshot
            .boxes
            .iter()
            .find(|record| record.row.id == box_id)
            .map(|record| record.row.edit_version);
        let notice = match (now, &mut self.mode) {
            (Some(token), Mode::Tags(editor)) => {
                editor.expected = token;
                changed_elsewhere(submit.as_deref())
            }
            (Some(token), Mode::Quirks(editor)) => {
                editor.expected = token;
                changed_elsewhere(save.as_deref())
            }
            (Some(token), Mode::Executor(flip)) => {
                flip.expected = token;
                changed_elsewhere_executor(
                    keys.label(views::BOXES_EXECUTOR, Act::ConfirmYes)
                        .as_deref(),
                )
            }
            (Some(_), Mode::Browse | Mode::Spec(_) | Mode::Tools { .. }) => {
                changed_elsewhere(submit.as_deref())
            }
            (None, _) => {
                self.mode = Mode::Browse;
                DELETED_ELSEWHERE.to_owned()
            }
        };
        self.notice = Some(notice);
    }

    /// Whether `t`/`e`/`w`/`s` must do nothing: a list the read could not confirm (the body shows
    /// the refusal, not the rows), or a save in flight (D56, the kinds section's `blocked`): its
    /// reply closes whatever editor is open, so a second one would lose its text to the first's
    /// reply. The notice names the write in flight (MOD-51 F-5).
    fn blocked(&mut self) -> bool {
        if self.unavailable.is_some() {
            return true;
        }
        if let Some(name) = self.busy {
            self.notice = Some(in_flight(name));
            return true;
        }
        false
    }

    /// `t`: the tag editor over the selected row, prefilled with its list. A stored list the rule
    /// refuses (hand-written SQL) opens anyway; its refusal comes on save (R-31).
    fn open_tags(&mut self) {
        if self.blocked() {
            return;
        }
        let Some(record) = self.selected_record() else {
            return;
        };
        let row = &record.row;
        let editor = Editor {
            box_id: row.id,
            expected: row.edit_version,
            opened_on: canonical_declared_tags(&row.declared_tags)
                .unwrap_or_else(|_| row.declared_tags.clone()),
            input: TextField::with_text(&row.declared_tags.join(", ")),
        };
        self.mode = Mode::Tags(editor);
        self.notice = None;
    }

    /// `e`: the quirks editor over the selected row. "Unchanged" is measured against what the
    /// widget made of the stored text, which normalises line endings (D59).
    fn open_quirks(&mut self) {
        if self.blocked() {
            return;
        }
        let Some(record) = self.selected_record() else {
            return;
        };
        let row = &record.row;
        // Cursor at the end of the note, where a new quirk is appended.
        let mut input = TextArea::with_text(&row.quirks);
        input.set_cursor(usize::MAX);
        let editor = Editor {
            box_id: row.id,
            expected: row.edit_version,
            opened_on: input.text().to_owned(),
            input,
        };
        self.mode = Mode::Quirks(editor);
        self.notice = None;
    }

    /// `w` (MOD-41 plan D10): the executor confirmation over the selected row. Nothing is
    /// written until `y`.
    fn open_executor(&mut self) {
        if self.blocked() {
            return;
        }
        let Some(record) = self.selected_record() else {
            return;
        };
        self.mode = Mode::Executor(ExecutorFlip::over(record));
        self.notice = None;
    }

    /// `v` (MOD-122 M2 D11, F8): the selected box's worker log level moves one step along
    /// `off → error → warn → info → debug → off` and is saved at once; no editor opens. The level
    /// on screen is the snapshot's until the reply's read shows the new one.
    fn cycle_level(&mut self, ctx: &Ctx<'_>) {
        if self.blocked() {
            return;
        }
        let Some(record) = self.selected_record() else {
            return;
        };
        let request = StoreRequest::SetBoxLogLevel {
            box_id: record.row.id,
            level: next_level(LogShipLevel::of(&record.row.settings)),
        };
        self.busy = Some(LEVEL_NAME);
        self.notice = None;
        ctx.request(request);
    }

    /// `s` (MOD-51 D6): the probe spec editor over the stored overlay, with or without a listed
    /// box, whenever a snapshot is present and the read was not refused. An overlay the probe
    /// ignores opens as stored (plan R-6): saving it unchanged is refused, clearing it is not.
    fn open_spec(&mut self) {
        if self.blocked() {
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let stored = snapshot.spec.stored.as_ref();
        let text = stored
            .and_then(|row| row.value.as_ref())
            .map(|value| serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()))
            .unwrap_or_default();
        let mut input = TextArea::with_text(&text);
        input.set_cursor(usize::MAX);
        self.mode = Mode::Spec(SpecEditor {
            expected: stored.map(|row| row.updated_at),
            input,
        });
        self.notice = None;
    }

    /// `p` (D49, PRD D4): milestone 1's probe, on this box only.
    ///
    /// One `ProbeBox` in flight per section, a deviation from D63: a second one would supersede
    /// the first's seq in the shell's freshness gate, so the runtime's instant `BOX_PROBE_RUNNING`
    /// refusal would clear `probing` while the first probe still runs, and the first's
    /// `BoxProbed` would be dropped before the section could re-read. The runtime's own sentence
    /// is shown instead, so there is still no second local sentence.
    fn probe(&mut self, ctx: &Ctx<'_>) {
        if self.unavailable.is_some() {
            return;
        }
        // MOD-179 M2-D4, Agents' rule: the install ends by re-probing this box, and a probe
        // beside it would race it for the same rows.
        if self.tool_install.owns_a_stream() {
            self.notice = Some(PROBE_WHILE_INSTALLING.to_owned());
            return;
        }
        if self.probing {
            self.notice = Some(crate::agent_worker::BOX_PROBE_RUNNING.to_owned());
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let Some(selected) = self.selected else {
            return;
        };
        if snapshot.this_box == Some(selected) {
            ctx.request(StoreRequest::ProbeBox);
            self.probing = true;
            self.notice = None;
        } else {
            self.notice = Some(THIS_BOX_ONLY.to_owned());
        }
    }

    /// This box's record, when it is listed: the one the code tools are probed on.
    fn this_record(&self) -> Option<&BoxRecord> {
        let this = self.snapshot.as_ref()?.this_box?;
        self.boxes().iter().find(|record| record.row.id == this)
    }

    /// The code tools' rows as last read; empty before a read and over a refused one.
    fn tool_rows(&self) -> &[ToolLatest] {
        match &self.versions {
            Versions::Read(rows) => rows,
            Versions::NotRead | Versions::Unavailable(_) => &[],
        }
    }

    /// The tools view's row of seed key `key`; the first row when it is not listed.
    fn tool_row(&self, key: &str) -> usize {
        self.tool_rows()
            .iter()
            .position(|row| row.key == key)
            .unwrap_or(0)
    }

    /// The seed key and progress cell of this section's install while it is planned or runs.
    fn stream_cell(&self) -> Option<(&str, String)> {
        match &self.tool_install {
            ToolInstall::Planning { key } => {
                Some((key, phase_cell(InstallPhase::Planning, 0, None)))
            }
            ToolInstall::Running {
                key,
                cancelling: true,
                ..
            } => Some((key, CANCELLING.to_owned())),
            ToolInstall::Running {
                key,
                phase,
                done,
                total,
                ..
            } => Some((key, phase_cell(*phase, *done, *total))),
            ToolInstall::Idle | ToolInstall::Pending { .. } | ToolInstall::Manual { .. } => None,
        }
    }

    /// How the `ready` cell of the row for seed key `key` reads: no entry installs it, the
    /// answer is out, the read was refused, or the entry's status.
    fn ready_look(&self, key: &str) -> ReadyLook<'_> {
        let Some(entry) = entry_installing(key) else {
            return ReadyLook::NoEntry;
        };
        match &self.ready {
            Ready::NotRead => ReadyLook::Reading,
            _ if self.ready_rereading => ReadyLook::Reading,
            Ready::Unavailable(why) => ReadyLook::Refused(why),
            Ready::Read(rows) => rows
                .iter()
                .find(|status| status.key == entry)
                .map_or(ReadyLook::NoEntry, ReadyLook::Of),
        }
    }

    /// `r` (M2-D2b): the boxes and the code tools' versions, `refresh` reading every key again
    /// (the tools view) rather than serving a fresh cache (Browse, how a lost reply is
    /// recovered). Rows already read say `reading…` until the answer. The readiness is read
    /// beside them (MOD-128 M2 T5), under the same `refresh`.
    fn read_versions(&mut self, refresh: bool, ctx: &Ctx<'_>) {
        self.read_tools(refresh, refresh, ctx);
    }

    /// The reads of [`read_versions`](Self::read_versions), the latest versions and the readiness
    /// each with its own `refresh`: a finished install asks for the versions from the cache it
    /// seeded, but for the readiness read again, because what the box holds just changed.
    fn read_tools(&mut self, versions_refresh: bool, ready_refresh: bool, ctx: &Ctx<'_>) {
        ctx.request(StoreRequest::Boxes);
        ctx.request(StoreRequest::ToolVersions {
            refresh: versions_refresh,
        });
        ctx.request(StoreRequest::BundleReadiness {
            refresh: ready_refresh,
        });
        self.rereading = matches!(self.versions, Versions::Read(_));
        self.ready_rereading = matches!(self.ready, Ready::Read(_));
    }

    /// `c` (MOD-179 M2-D3): the tools view over this box; on another box, why not.
    fn open_tools(&mut self) {
        if self.unavailable.is_some() {
            return;
        }
        let (Some(snapshot), Some(selected)) = (&self.snapshot, self.selected) else {
            return;
        };
        if snapshot.this_box == Some(selected) {
            // R1a L2: a question that waited opens over the row it was planned for.
            let cursor = match &self.tool_install {
                ToolInstall::Pending { plan } => self.tool_row(&plan.key),
                _ => 0,
            };
            self.mode = Mode::Tools { cursor };
            self.notice = None;
        } else {
            self.notice = Some(TOOLS_THIS_BOX_ONLY.to_owned());
        }
    }

    /// One key in the tools view (MOD-179 M2-D3): the install question answers first while a
    /// plan is pending; otherwise the first candidate of [`views::BOXES_TOOLS`] this state
    /// accepts, and a global act or a declined one is the shell's.
    fn on_tools_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        if matches!(self.tool_install, ToolInstall::Pending { .. }) {
            return self.answer_tool_consent(key, ctx);
        }
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(views::BOXES_TOOLS, chord) {
            match act {
                Act::ListDown | Act::ListUp => {
                    let last = self.tool_rows().len().saturating_sub(1);
                    if let Mode::Tools { cursor } = &mut self.mode {
                        *cursor = if act == Act::ListDown {
                            (*cursor + 1).min(last)
                        } else {
                            cursor.saturating_sub(1)
                        };
                    }
                }
                Act::BoxesInstall => self.begin_tool_install(ctx),
                Act::BoxesCancel if self.tool_install.owns_a_stream() => {
                    self.cancel_tool_install(ctx);
                }
                Act::Reload => self.read_versions(true, ctx),
                // A manual-steps pane was read once the view is left.
                Act::Back => {
                    if matches!(self.tool_install, ToolInstall::Manual { .. }) {
                        self.tool_install = ToolInstall::Idle;
                    }
                    self.mode = Mode::Browse;
                }
                _ => continue,
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    /// `i` (MOD-179 M2-D3, M2-D4): pre-flight the highlighted row's key, or say why not. Every
    /// refusal is local and sends nothing: a probe would race the install's own re-probe, a save
    /// in flight is still answered, and the runtime holds one install at a time.
    fn begin_tool_install(&mut self, ctx: &Ctx<'_>) {
        if self.probing {
            self.notice = Some(INSTALL_WHILE_PROBING.to_owned());
            return;
        }
        if let Some(name) = self.busy {
            self.notice = Some(in_flight(name));
            return;
        }
        if self.tool_install.owns_a_stream() {
            self.notice = Some(INSTALL_RUNNING.to_owned());
            return;
        }
        let Mode::Tools { cursor } = self.mode else {
            return;
        };
        let Some(row) = self.tool_rows().get(cursor) else {
            return;
        };
        let key = row.key.clone();
        self.tool_install = ToolInstall::Planning { key: key.clone() };
        self.notice = None;
        ctx.request(StoreRequest::ToolInstallPlan { key });
    }

    /// `x` (MOD-179 M2-D4): cancel the install this section planned or runs. A plan task that
    /// ended without a frame would otherwise leave `Planning` with no way out (Agents' reason);
    /// the runtime answers a cancel with nothing to stop with `Failed { "install_cancel" }`.
    fn cancel_tool_install(&mut self, ctx: &Ctx<'_>) {
        if let ToolInstall::Running { cancelling, .. } = &mut self.tool_install {
            *cancelling = true;
        }
        ctx.request(StoreRequest::InstallCancel);
    }

    /// The install question (MOD-179 M2-D4) through [`views::BOXES_CONSENT`]: `y` sends the plan
    /// back unchanged, `n`/`Esc` decline. The tools view's own keys are swallowed so the row
    /// under the question cannot move; anything else goes to the shell, so `q` still quits.
    fn answer_tool_consent(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(views::BOXES_CONSENT, chord) {
            match act {
                Act::ConfirmYes => {
                    if let ToolInstall::Pending { plan } =
                        core::mem::replace(&mut self.tool_install, ToolInstall::Idle)
                    {
                        self.tool_install = ToolInstall::Running {
                            key: plan.key.clone(),
                            phase: InstallPhase::Planning,
                            done: 0,
                            total: None,
                            cancelling: false,
                        };
                        self.notice = None;
                        ctx.request(StoreRequest::ToolInstallConfirm { plan });
                    }
                }
                Act::ConfirmNo => {
                    self.tool_install = ToolInstall::Idle;
                    self.say_install(DECLINED.to_owned());
                }
                _ => continue,
            }
            return Handled::Consumed;
        }
        let swallowed = ctx
            .keys()
            .actions(views::BOXES_TOOLS, chord)
            .iter()
            .any(|act| BOXES_CONSENT_SWALLOWS.contains(act));
        if swallowed {
            Handled::Consumed
        } else {
            Handled::Pass
        }
    }

    /// One install frame (MOD-179 M2-D4). Every install frame reaches every Settings section,
    /// and an agent install sends the same `Progress`, `Cancelling`, `Cancelled` and `Failed`, so
    /// those act here only while this section owns a stream (M1 R1b in reverse): the runtime's
    /// one install claim means no other install streams then. A tool plan is taken only in answer
    /// to this section's own `Planning` for its key, and opens the tools view over it (from
    /// Browse or the view; an open editor is not closed under the user's typing).
    fn on_tool_frame(&mut self, frame: &InstallFrame, ctx: &Ctx<'_>) {
        let owns_a_stream = self.tool_install.owns_a_stream();
        match frame {
            // Settings > Agents' own frames.
            InstallFrame::Plan(_) | InstallFrame::Done(_) => {}
            // MOD-131 M4 P60: a target install's own frames; Settings › Targets owns them.
            InstallFrame::TargetPlan(_) | InstallFrame::TargetDone(_) => {}
            InstallFrame::Progress { .. }
            | InstallFrame::Cancelling
            | InstallFrame::Cancelled
            | InstallFrame::Failed { .. }
                if !owns_a_stream => {}
            InstallFrame::ToolPlan(plan) => {
                let asked =
                    matches!(&self.tool_install, ToolInstall::Planning { key } if *key == plan.key);
                if asked {
                    let cursor = self.tool_row(&plan.key);
                    self.tool_install = ToolInstall::Pending { plan: plan.clone() };
                    // An editor opened while the plan was read keeps its text: the question
                    // waits behind it, and `c` shows it once the editor closes.
                    if matches!(self.mode, Mode::Browse | Mode::Tools { .. }) {
                        self.mode = Mode::Tools { cursor };
                    }
                    self.notice = None;
                }
            }
            // The box probe was recorded before this frame was sent: the re-read lists the box
            // as it is now, and the versions come from the cache the plan seeded.
            InstallFrame::ToolDone(outcome) => {
                if matches!(self.tool_install, ToolInstall::Running { .. }) {
                    self.tool_install = ToolInstall::Idle;
                    self.say_install(tool_notice(outcome));
                    self.read_tools(false, true, ctx);
                }
            }
            InstallFrame::Progress { phase, done, total } => {
                if let ToolInstall::Running {
                    phase: at,
                    done: reached,
                    total: of,
                    ..
                } = &mut self.tool_install
                {
                    *at = *phase;
                    *reached = *done;
                    *of = *total;
                }
            }
            InstallFrame::Cancelling => {
                if let ToolInstall::Running { cancelling, .. } = &mut self.tool_install {
                    *cancelling = true;
                }
            }
            InstallFrame::Cancelled => {
                self.tool_install = ToolInstall::Idle;
                self.say_install(CANCELLED.to_owned());
            }
            // R1a M1: as a plan does, the steps open the tools view over their row from Browse
            // or the view; behind an open editor the notice says which key shows them.
            InstallFrame::Failed {
                message,
                manual: Some(steps),
            } => {
                let key = match &self.tool_install {
                    ToolInstall::Planning { key } | ToolInstall::Running { key, .. } => {
                        Some(key.clone())
                    }
                    _ => None,
                };
                self.tool_install = ToolInstall::Manual {
                    steps: steps.clone(),
                    message: message.clone(),
                };
                if matches!(self.mode, Mode::Browse | Mode::Tools { .. }) {
                    let cursor = key.map_or(0, |key| self.tool_row(&key));
                    self.mode = Mode::Tools { cursor };
                    self.notice = None;
                } else {
                    let tools = ctx.keys().label(views::BOXES_BROWSE, Act::BoxesTools);
                    self.say_install(manual_waits(message, tools.as_deref()));
                }
            }
            // Also a plan task's: `Installer::new` failed, or the task panicked.
            InstallFrame::Failed { message, .. } => {
                self.tool_install = ToolInstall::Idle;
                self.say_install(message.clone());
            }
        }
    }

    /// One key while an editor is open: the widget answers first, so every letter is text
    /// (MOD-67 D6, skeleton (a)).
    ///
    /// The quirks and spec editors then take `form.save` from the resolver: a `TextArea` passes
    /// every chord, `ctrl-s` included (MOD-67 M4 D6), so this is their only save. Everything else
    /// the widget passes on is swallowed rather than offered to the shell, except the chords the
    /// mode's stack passes (CONTROL, ALT, function keys: D5), so `ctrl-c` still quits and `F1`
    /// opens help.
    fn on_editor_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let outcome = match &mut self.mode {
            Mode::Browse => return Handled::Pass,
            Mode::Executor(_) => return self.on_executor_key(key, ctx),
            Mode::Tools { .. } => return self.on_tools_key(key, ctx),
            Mode::Tags(editor) => editor.input.on_key(key),
            // `PageUp`/`PageDown` move by the editor's drawn height.
            Mode::Quirks(editor) => editor.input.on_key(key, QUIRKS_HEIGHT),
            Mode::Spec(editor) => editor.input.on_key(key, SPEC_PAGE),
        };
        match outcome {
            FieldOutcome::Consumed => return Handled::Consumed,
            // `Enter` (tags); a `TextArea` (quirks, spec) never submits since MOD-67 M4 D6.
            FieldOutcome::Submit => {
                self.submit(ctx);
                return Handled::Consumed;
            }
            FieldOutcome::Cancel => {
                // `busy` stays: a save already sent is still answered, and its reply is what
                // clears it.
                self.mode = Mode::Browse;
                self.notice = None;
                return Handled::Consumed;
            }
            FieldOutcome::Pass => {}
        }
        let stack = self.stack();
        let chord = ctx.pressed(&key);
        // `form.save` is the first layer below the view's, so the first candidate decides; only
        // the quirks and spec editors' stack offers it.
        if ctx.keys().actions(stack, chord).first() == Some(&Act::FormSave) {
            self.submit(ctx);
            return Handled::Consumed;
        }
        modal_rest(stack, chord)
    }

    /// One key over the executor confirmation (MOD-41 plan D10; MOD-67 D6, skeleton (b)): `y`
    /// (`yes`) writes, `n`/`Esc` (`no`) cancel, the chords [`views::BOXES_EXECUTOR`] passes
    /// (CONTROL, ALT, function keys) go to the shell, so `ctrl-c` still quits, and every other
    /// key is swallowed. `alt-y` is not `y`.
    fn on_executor_key(&mut self, key: KeyEvent, ctx: &Ctx<'_>) -> Handled {
        let stack = views::BOXES_EXECUTOR;
        let chord = ctx.pressed(&key);
        // The answers' layer comes before the global one, so the first candidate decides.
        match ctx.keys().actions(stack, chord).first() {
            Some(Act::ConfirmYes) => self.submit(ctx),
            Some(Act::ConfirmNo) => {
                // `busy` stays, as in `on_editor_key`: a write already sent is still answered.
                self.mode = Mode::Browse;
                self.notice = None;
            }
            _ => return modal_rest(stack, chord),
        }
        Handled::Consumed
    }

    /// `Enter` (tags), `ctrl-s` (quirks) or `y` (executor): one `EditBox` with only the edited
    /// field, when the value differs from what the editor opened on (D48, D59); a flip always
    /// differs. `ctrl-s` (probe spec, MOD-51 D6): one `SetProbeSpec` with the parsed overlay,
    /// or a clear when the text is blank. The editor stays open until the reply.
    fn submit(&mut self, ctx: &Ctx<'_>) {
        if let Some(name) = self.busy {
            self.notice = Some(in_flight(name));
            return;
        }
        let request = match &self.mode {
            Mode::Browse | Mode::Tools { .. } => return,
            Mode::Tags(editor) => {
                let text = editor.input.text().unwrap_or_default();
                match declared_tags_from_text(text) {
                    Err(sentence) => {
                        self.notice = Some(sentence);
                        return;
                    }
                    Ok(list) if list == editor.opened_on => None,
                    Ok(list) => Some(StoreRequest::EditBox {
                        box_id: editor.box_id,
                        expected: editor.expected,
                        edit: BoxEdit {
                            declared_tags: Some(list),
                            quirks: None,
                            executor: None,
                        },
                    }),
                }
            }
            Mode::Quirks(editor) => {
                let text = editor.input.text();
                (text != editor.opened_on).then(|| StoreRequest::EditBox {
                    box_id: editor.box_id,
                    expected: editor.expected,
                    edit: BoxEdit {
                        declared_tags: None,
                        quirks: Some(text.to_owned()),
                        executor: None,
                    },
                })
            }
            Mode::Executor(flip) => Some(StoreRequest::EditBox {
                box_id: flip.box_id,
                expected: flip.expected,
                edit: BoxEdit {
                    executor: Some(flip.to.clone()),
                    ..BoxEdit::default()
                },
            }),
            Mode::Spec(editor) => {
                let text = editor.input.text();
                if text.trim().is_empty() {
                    // D6, F-4, amended at review (MOD-51 LOW-1): the live token decides. With
                    // no token (no row at open, or the row vanished under the editor) there is
                    // nothing to clear and the editor just closes; under a token, the row it
                    // names is cleared, including one a `BoxesStale` brought in after an open
                    // over no row.
                    editor.expected.map(|token| StoreRequest::SetProbeSpec {
                        overlay: None,
                        expected: Some(token),
                    })
                } else {
                    match serde_json::from_str::<Value>(text) {
                        // Parsed on the render side; nothing is sent until it parses.
                        Err(error) => {
                            self.notice = Some(format!("{SPEC_NOT_JSON}: {error}"));
                            return;
                        }
                        // No unchanged short-circuit (F-15): R-6 needs an unchanged save sent.
                        Ok(overlay) => Some(StoreRequest::SetProbeSpec {
                            overlay: Some(overlay),
                            expected: editor.expected,
                        }),
                    }
                }
            }
        };
        match request {
            // Only a user who typed writes it: unchanged text (or, for the probe spec, blank
            // text with nothing to clear) closes the editor.
            None => {
                self.mode = Mode::Browse;
                self.notice = None;
            }
            Some(request) => {
                // `edit_box` or `set_probe_spec`: the name its `Failed` comes back under.
                self.busy = Some(request.name());
                ctx.request(request);
            }
        }
    }
}

impl SettingsSection for BoxesSection {
    fn id(&self) -> SectionId {
        Self::ID
    }

    fn title(&self) -> &str {
        "Boxes"
    }

    fn wants_requests(&self, _scope: &Scope) -> Vec<StoreRequest> {
        // Boxes are the user's, not the workspace's: the same read whatever the scope. The code
        // tools' versions come from the runtime's cache, network-free inside its lifetime
        // (MOD-179 M2-D2b).
        vec![
            StoreRequest::Boxes,
            StoreRequest::ToolVersions { refresh: false },
            StoreRequest::BundleReadiness { refresh: false },
        ]
    }

    fn on_scope_change(&mut self, _scope: &Scope) {
        // Nothing here belongs to a workspace.
    }

    /// The tools view (MOD-179 M2-D3) types no text: the tab keeps its section keys, and a paste
    /// is not offered.
    fn captures_input(&self) -> bool {
        !matches!(self.mode, Mode::Browse | Mode::Tools { .. })
    }

    /// MOD-22 review M-1: a bracketed paste into the open tags field, quirks editor or probe
    /// spec editor (MOD-51 D6).
    fn on_paste(&mut self, text: &str, _ctx: &mut Ctx<'_>) -> Handled {
        match &mut self.mode {
            Mode::Browse | Mode::Executor(_) | Mode::Tools { .. } => return Handled::Pass,
            Mode::Tags(editor) => {
                editor.input.on_paste(text);
            }
            Mode::Quirks(editor) => editor.input.on_paste(text),
            Mode::Spec(editor) => editor.input.on_paste(text),
        }
        Handled::Consumed
    }

    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        if !matches!(self.mode, Mode::Browse) {
            return self.on_editor_key(key, ctx);
        }
        // Browse (MOD-67 D6, skeleton (c)): the first candidate this state accepts; a global act
        // or a declined one is the shell's. `executor` (MOD-41 plan D10) shadows the global
        // workspace switcher only while a box is listed to act on; over no list it declines, so
        // the switcher is still one key away (`STATE_GUARDED`). `Ctrl+W` is another chord: the
        // global waiting list (MOD-69 D7). Resolved from the chord pressed (MOD-115 M3 MD-A).
        let chord = ctx.pressed(&key);
        for act in ctx.keys().actions(views::BOXES_BROWSE, chord) {
            match act {
                Act::ListDown => self.move_selection(true),
                Act::ListUp => self.move_selection(false),
                Act::BoxesEditTags => self.open_tags(),
                Act::BoxesEditQuirks => self.open_quirks(),
                Act::BoxesExecutor
                    if self.unavailable.is_none() && self.selected_record().is_some() =>
                {
                    self.open_executor();
                }
                // MOD-122 M2 D11: like `executor`, only over a listed box.
                Act::BoxesLogLevel
                    if self.unavailable.is_none() && self.selected_record().is_some() =>
                {
                    self.cycle_level(ctx);
                }
                // MOD-51 D6: the probe spec is app-wide, so `s` needs no listed box.
                Act::BoxesEditSpec => self.open_spec(),
                Act::BoxesProbe => self.probe(ctx),
                // MOD-179 M2-D3: this box's code tools.
                Act::BoxesTools => self.open_tools(),
                // MOD-179 M2-D4: an install outlives leaving the tools view, and `x` still stops
                // it; otherwise the key is not this state's.
                Act::BoxesCancel if self.tool_install.owns_a_stream() => {
                    self.cancel_tool_install(ctx);
                }
                // Always allowed (the kinds section's reason): re-reading is how a section that
                // lost a reply recovers, and a read never touches an open editor's token. The
                // versions come from the cache (MOD-179 M2-D2b).
                Act::Reload => self.read_versions(false, ctx),
                // Only when there is something to clear: a section that swallowed every `Esc`
                // would take the one the shell uses to close an overlay over it.
                Act::Dismiss if self.notice.is_some() => self.notice = None,
                _ => continue, // a global act, or one this state declines
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    fn key_stack(&self) -> Option<Stack<'static>> {
        Some(self.stack())
    }

    fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        match reply {
            StoreReply::Boxes(snapshot) => self.on_boxes(snapshot, ctx.keys()),
            StoreReply::BoxesStale(snapshot) => self.on_stale(snapshot, ctx.keys()),
            // The report carries counts, not rows (D49): the list is read again.
            StoreReply::BoxProbed(_) => {
                self.probing = false;
                ctx.request(StoreRequest::Boxes);
            }
            // The read itself was refused: saying so beats an empty list that reads as "no box".
            StoreReply::Failed { request, message } if *request == READ_NAME => {
                self.unavailable = Some(message.clone());
            }
            // A refused write: the editor stays open over its text, and a second save retries.
            // For a probe spec save (MOD-51 D6) the sentence is the probe's own when the overlay
            // was refused (D3), the store's when the write was. A refused level write (MOD-122 M2
            // D11) leaves the snapshot's level on screen, and a second `v` retries.
            StoreReply::Failed { request, message }
                if *request == EDIT_NAME || *request == SPEC_NAME || *request == LEVEL_NAME =>
            {
                self.busy = None;
                self.notice = Some(message.clone());
            }
            StoreReply::Failed { request, message }
                if *request == StoreRequest::ProbeBox.name() =>
            {
                self.probing = false;
                self.notice = Some(message.clone());
            }
            // MOD-179 M2-D2: the code tools' latest versions, or why there are none; the row
            // says the refusal, so the shell keeps it off the status line.
            StoreReply::ToolVersions(rows) => {
                self.versions = Versions::Read(rows.clone());
                self.rereading = false;
                if let Mode::Tools { cursor } = &mut self.mode {
                    *cursor = (*cursor).min(rows.len().saturating_sub(1));
                }
            }
            StoreReply::Failed { request, message } if *request == VERSIONS_NAME => {
                self.versions = Versions::Unavailable(message.clone());
                self.rereading = false;
            }
            // MOD-128 M2 T5: how ready the catalogue's tools are, or why that is not known; the
            // `ready` cell says the refusal, so the shell keeps it off the status line.
            StoreReply::BundleReadiness(rows) => {
                self.ready = Ready::Read(rows.clone());
                self.ready_rereading = false;
            }
            StoreReply::Failed { request, message } if *request == READY_NAME => {
                self.ready = Ready::Unavailable(message.clone());
                self.ready_rereading = false;
            }
            StoreReply::Install(frame) => self.on_tool_frame(frame, ctx),
            // MOD-179 M2-D4: a refused pre-flight or confirm (the claim held by an agent install,
            // no runtime) is the shell's sentence; all this section owes is a state a second `i`
            // starts from.
            StoreReply::Failed { request, .. } if TOOL_INSTALL_NAMES.contains(request) => {
                self.tool_install = ToolInstall::Idle;
            }
            // A cancel with nothing left to stop; an agent install's cancel shares the name, so
            // only while this section owns a stream.
            StoreReply::Failed { request, .. }
                if *request == CANCEL_NAME && self.tool_install.owns_a_stream() =>
            {
                self.tool_install = ToolInstall::Idle;
            }
            _ => {}
        }
    }

    fn absorbs_failure(&self, request: &str) -> bool {
        request == VERSIONS_NAME || request == READY_NAME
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
        let width = usize::from(area.width).max(1);
        let notices: Vec<Line<'static>> = self
            .notice
            .as_deref()
            .map(|text| {
                let tone = if is_error(text) {
                    Tone::Error
                } else {
                    Tone::Info
                };
                wrapped(text, width)
                    .into_iter()
                    .map(|line| notice(&line, tone, theme))
                    .collect()
            })
            .unwrap_or_default();
        // MOD-67 M6 T2: the keys row went to the shell's hint row; the body gains it.
        let [body, notice_area] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(u16::try_from(notices.len()).unwrap_or(u16::MAX)),
        ])
        .areas(area);
        let reload = ctx.keys().label(views::BOXES_BROWSE, Act::Reload);
        // An editor that still takes keys stays on screen under a refused read: the refusal takes
        // the body's first line and the editor keeps the rest.
        let under_refusal = |frame: &mut Frame<'_>, why: &str| -> Rect {
            let [refusal, rest] =
                Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(body);
            frame.render_widget(
                Paragraph::new(notice(&format!("{UNAVAILABLE}: {why}"), Tone::Error, theme)),
                refusal,
            );
            rest
        };

        if let (Mode::Spec(editor), Some(snapshot)) = (&self.mode, &self.snapshot) {
            // MOD-51 F-6(b): an editor that takes keys stays on screen (the rule above), box or
            // no box.
            let area = match &self.unavailable {
                Some(why) => under_refusal(frame, why),
                None => body,
            };
            render_spec(frame, area, snapshot, editor, theme);
        } else {
            match (&self.unavailable, &self.snapshot) {
                // An open editor survives a refused read (the re-read after a probe, a reconnect):
                // the refusal takes the body's first line and the editor stays on screen under it,
                // because an editor that still takes keys has to be one the user can see.
                (Some(why), Some(snapshot))
                    if !matches!(self.mode, Mode::Browse) && !snapshot.boxes.is_empty() =>
                {
                    let rest = under_refusal(frame, why);
                    self.render_body(frame, rest, snapshot, ctx);
                }
                // The refusal wins the body even with a list behind it: what is on screen
                // would otherwise be boxes nothing has confirmed since the outage started (the
                // kinds rule). Its next step follows in the empty state's own role.
                (Some(why), _) => {
                    let next = asks_again(reload.as_deref());
                    let mut lines: Vec<Line<'static>> =
                        wrapped(&format!("{UNAVAILABLE}: {why}"), width)
                            .into_iter()
                            .map(|line| notice(&line, Tone::Error, theme))
                            .collect();
                    lines.extend(empty::lines("", NextStep(&next), theme).pop());
                    frame.render_widget(Paragraph::new(lines), body);
                }
                (None, None) => empty::render(
                    frame,
                    body,
                    NOT_READ,
                    NextStep(&reads_them(reload.as_deref())),
                    theme,
                ),
                // MOD-51 LOW-6: the spec is app-wide, so it is drawn with no box listed too: a
                // save over an empty list shows the new source and digest, and an ignored
                // overlay says why.
                (None, Some(snapshot)) if snapshot.boxes.is_empty() => {
                    let mut lines: Vec<Line<'static>> = wrapped(NO_BOXES, width)
                        .into_iter()
                        .map(|line| Line::styled(line, theme.dim))
                        .collect();
                    lines.extend(empty::lines("", NextStep(NO_BOXES_NEXT), theme).pop());
                    lines.push(Line::default());
                    lines.extend(spec_lines(&snapshot.spec, width, theme));
                    frame.render_widget(Paragraph::new(lines), body);
                }
                (None, Some(snapshot)) => self.render_body(frame, body, snapshot, ctx),
            }
        }

        frame.render_widget(Paragraph::new(notices), notice_area);
    }
}

impl BoxesSection {
    /// The list and the detail pane side by side.
    fn render_body(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        snapshot: &BoxesSnapshot,
        ctx: &Ctx<'_>,
    ) {
        let [list, detail] =
            Layout::horizontal([Constraint::Length(LIST_WIDTH), Constraint::Min(0)]).areas(area);
        self.render_list(frame, list, snapshot, ctx);
        // MOD-179 M2-D1: the tools view replaces the detail, as the spec editor replaces the body.
        if let Mode::Tools { cursor } = self.mode {
            self.render_tools(frame, detail, cursor, ctx);
        } else if let Some(record) = self.selected_record() {
            frame.render_widget(
                Paragraph::new(self.detail(record, snapshot, detail.width, detail.height, ctx)),
                detail,
            );
        }
    }

    /// The tools view (MOD-179 M2-D1, M2-D4): a dim header naming this box, one `kit::list` row
    /// per seed key (key, installed, latest, ready, state; a running row's state is its progress
    /// cell), then the highlighted row's readiness line when its `ready` cell has more to say, then
    /// the install question's lines or a failed plan's manual steps under a blank line.
    fn render_tools(&self, frame: &mut Frame<'_>, area: Rect, cursor: usize, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let host = self
            .this_record()
            .map_or_else(String::new, |record| record.row.hostname.clone());
        // Behind the list's gutter cell, so the header lines up with the rows under it.
        let mut header = vec![Line::styled(
            format!(" code tools on {host} (this box)"),
            theme.dim,
        )];
        let rows = self.tool_rows();
        if rows.is_empty() {
            let why = match &self.versions {
                Versions::Unavailable(why) => format!("unavailable: {why}"),
                Versions::NotRead | Versions::Read(_) => READING.to_owned(),
            };
            header.push(Line::styled(format!(" {why}"), theme.dim));
        }
        let header_height = u16::try_from(header.len()).unwrap_or(u16::MAX);
        let list_height = u16::try_from(rows.len()).unwrap_or(u16::MAX);
        let [header_area, list_area, pane_area] = Layout::vertical([
            Constraint::Length(header_height),
            Constraint::Length(list_height),
            Constraint::Min(0),
        ])
        .areas(area);
        frame.render_widget(Paragraph::new(header), header_area);

        let record = self.this_record();
        let running = self.stream_cell();
        let cells: Vec<[String; 5]> = rows
            .iter()
            .map(|row| {
                let found = record.and_then(|record| probed(record, row));
                let installed = found
                    .filter(|tool| !tool.version.is_empty())
                    .map_or_else(|| ABSENT.to_owned(), |tool| tool.version.clone());
                let latest = row
                    .latest
                    .as_ref()
                    .map_or_else(|_| ABSENT.to_owned(), Clone::clone);
                let state = match &running {
                    Some((key, cell)) if *key == row.key => cell.clone(),
                    _ => tool_state(found, (!self.rereading).then_some(&row.latest)).word(),
                };
                let ready = self.ready_look(&row.key).cell();
                [row.key.clone(), installed, latest, ready, state]
            })
            .collect();
        // The state is the last cell and is free text, so it is the one left to clip: the `ready`
        // cell, a short word, comes before it and keeps its place on a narrow pane.
        let widths: [usize; 4] = core::array::from_fn(|column| {
            cells
                .iter()
                .map(|row| cell_width(&row[column]))
                .max()
                .unwrap_or(0)
        });
        let lines: Vec<list::Row<'static>> = cells
            .into_iter()
            .map(|[key, installed, latest, ready, state]| {
                let pad = |text: String, width: usize| {
                    let gap = width.saturating_sub(cell_width(&text));
                    format!("{text}{}", " ".repeat(gap))
                };
                list::Row {
                    line: Line::styled(
                        format!(
                            "{}  {}  {}  {}  {state}",
                            pad(key, widths[0]),
                            pad(installed, widths[1]),
                            pad(latest, widths[2]),
                            pad(ready, widths[3]),
                        ),
                        theme.base,
                    ),
                    kind: RowKind::Item,
                }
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

        // Behind the list's gutter, as the plan composed them: the column spacing is the plan's,
        // so a long line wraps without its spaces collapsed.
        let behind_gutter = |text: &str, style: Style| Line::styled(format!(" {text}"), style);
        let mut pane: Vec<Line<'static>> = Vec::new();
        // MOD-128 M2 T5: what the highlighted row's `ready` cell has no room for.
        if let Some(line) = rows
            .get(cursor)
            .and_then(|row| self.ready_look(&row.key).line())
        {
            pane.push(behind_gutter(&line, theme.dim));
        }
        match &self.tool_install {
            ToolInstall::Pending { plan } => {
                pane.push(Line::default());
                pane.extend(
                    plan.consent_lines()
                        .iter()
                        .map(|line| behind_gutter(line, theme.base)),
                );
            }
            ToolInstall::Manual { steps, message } => {
                pane.push(Line::default());
                pane.push(behind_gutter(message, theme.error));
                pane.extend(
                    steps
                        .lines()
                        .iter()
                        .map(|line| behind_gutter(line, theme.base)),
                );
            }
            ToolInstall::Idle | ToolInstall::Planning { .. } | ToolInstall::Running { .. } => {}
        }
        frame.render_widget(Paragraph::new(pane).wrap(Wrap { trim: false }), pane_area);
    }

    /// The list pane: one `kit::list` row per box, the selected one behind the gutter in the
    /// tab's accent and in the band, scrolled so the selection stays on screen.
    fn render_list(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        snapshot: &BoxesSnapshot,
        ctx: &Ctx<'_>,
    ) {
        // One column is the gap between the two panes, and one more the list's gutter.
        let area = Rect {
            width: area.width.saturating_sub(1),
            ..area
        };
        let room = usize::from(area.width.saturating_sub(1));
        let rows: Vec<list::Row<'static>> = snapshot
            .boxes
            .iter()
            .map(|record| list::Row {
                line: Line::styled(list_label(record, snapshot, room), ctx.theme.base),
                kind: RowKind::Item,
            })
            .collect();
        let at = self
            .selected
            .and_then(|id| snapshot.boxes.iter().position(|record| record.row.id == id));
        let offset =
            list::scroll_into_view(at.unwrap_or(0), 0, usize::from(area.height), rows.len());
        list::render(frame, area, &rows, at, offset, ctx.accent(), ctx.theme);
        // Beside the list's rows (RV1 M2's span): the detail pane beside them does not scroll.
        self.scroll
            .set(Some(ScrollSpan::new(rows.len(), offset).rows(area)));
    }

    /// The detail pane for one box: a `kit::form` with a 14-wide label column, one read-only row
    /// per field; an open editor is its row's value and the form's focus, whichever box is
    /// selected, so a reload that moved the selection never leaves someone typing into a field
    /// they cannot see. The spec the next probe runs under follows the form.
    ///
    /// On this box the form ends in the `code tools` row (MOD-179 M2-D1), one line clipped to the
    /// value width. The pane does not scroll, so when the form and the spec lines exceed `height`
    /// the blank spacer between them goes first.
    fn detail(
        &self,
        record: &BoxRecord,
        snapshot: &BoxesSnapshot,
        width: u16,
        height: u16,
        ctx: &Ctx<'_>,
    ) -> Vec<Line<'static>> {
        let theme = ctx.theme;
        let row = &record.row;
        let value_width = Form::new()
            .label_width(LABEL_WIDTH)
            .value_width(width)
            .max(1);
        let read = |name: &'static str, value: String| {
            form::Field::new(name, form::Value::ReadOnly(value.into()))
        };
        let this_box = snapshot.this_box == Some(row.id);
        let mut fields = vec![
            read(
                "host",
                format!(
                    "{}{}",
                    row.hostname,
                    if this_box { " (this box)" } else { "" }
                ),
            ),
            read(
                "os",
                // MOD-130 M1 (blueprint B12): a container box not yet probed has no version or
                // arch either, so its row reads `not probed` alone.
                if row.os_family.is_some() {
                    format!(
                        "{} {} \u{b7} {}",
                        label::os_family(row.os_family),
                        row.os_version,
                        row.arch
                    )
                } else {
                    label::os_family(None).to_owned()
                },
            ),
            read("cpu", row.cpu.clone()),
            read(
                "ram",
                row.ram_mb
                    .map_or_else(|| "unknown".to_owned(), |mb| format!("{mb} MB")),
            ),
            read("gpu", gpu(row.gpu_present, row.gpu_vendor.as_deref())),
            read("htui", row.htui_version.clone()),
            read(
                "last probe",
                row.last_probed_at.map_or_else(
                    || "never probed".to_owned(),
                    |at| at.format("%Y-%m-%d %H:%M UTC").to_string(),
                ),
            ),
            read(
                "spec",
                format!(
                    "probed under the current spec: {}",
                    if record.probe_spec_digest.as_deref() == Some(snapshot.spec.digest.as_str()) {
                        "yes"
                    } else {
                        "no"
                    }
                ),
            ),
            read("probed tags", tag_list(&row.probed_tags)),
        ];
        // MOD-130 M4 P4: `kind` follows `host`, and a container names the machine it runs on;
        // MOD-131 P12: a remote box names its ssh target.
        let mut placement = vec![read("kind", kind_value(row, snapshot))];
        if let Some(parent) = row.parent_box_id {
            placement.push(read(
                "parent",
                snapshot
                    .boxes
                    .iter()
                    .find(|other| other.row.id == parent)
                    .map_or_else(|| "(not listed)".to_owned(), |p| p.row.hostname.clone()),
            ));
        }
        fields.splice(1..1, placement);
        let mut focus = None;

        match &self.mode {
            // D50: every tag seen on a listed box, as the field's help under it.
            Mode::Tags(editor) => {
                focus = Some(fields.len());
                fields.push(
                    form::Field::new("declared tags", form::Value::Text(&editor.input))
                        .help(format!("seen: {}", seen(snapshot))),
                );
            }
            _ => fields.push(read("declared tags", tag_list(&row.declared_tags))),
        }

        match &self.mode {
            Mode::Quirks(editor) => {
                focus = Some(fields.len());
                fields.push(form::Field::new(
                    "quirks",
                    form::Value::Lines(editor.input.lines(value_width, QUIRKS_HEIGHT, true, theme)),
                ));
            }
            _ if row.quirks.is_empty() => fields.push(read("quirks", "(none)".to_owned())),
            _ => fields.push(form::Field::new(
                "quirks",
                form::Value::Lines(
                    row.quirks
                        .lines()
                        .map(|line| Line::styled(line.to_owned(), theme.base))
                        .collect(),
                ),
            )),
        }

        match &self.mode {
            // The flip names its own box, kept from open: after a reload that dropped it the
            // selection is another box, and `y` still writes to the flip's.
            Mode::Executor(flip) => {
                focus = Some(fields.len());
                fields.push(read("executor", flip.question()));
            }
            _ => fields.push(read("executor", Executor::of(&row.settings).to_string())),
        }

        // MOD-122 M2 D7, D11: read through `LogShipLevel::of`, so a bad sibling key cannot move
        // it; `v` cycles it from browse. The form shows help only under a focused row, and this
        // one is never focused, so its help is dim lines of the value, as the quirks are lines.
        // R1 L6: `v` cycles from Browse only, so an open editor or the executor confirm drops
        // the key clause.
        let worker = Executor::of(&row.settings) == Executor::Worker;
        let cycle = matches!(self.mode, Mode::Browse)
            .then(|| ctx.keys().label(views::BOXES_BROWSE, Act::BoxesLogLevel))
            .flatten();
        let mut level = vec![Line::styled(
            LogShipLevel::of(&row.settings).to_string(),
            theme.base,
        )];
        if let Some(help) = level_help(worker, cycle.as_deref()) {
            level.extend(
                wrapped(&help, usize::from(value_width))
                    .into_iter()
                    .map(|line| Line::styled(line, theme.dim)),
            );
        }
        fields.push(form::Field::new("worker level", form::Value::Lines(level)));

        let tools: Vec<String> = record
            .tools
            .iter()
            .map(|tool| {
                if tool.version.is_empty() {
                    tool.name.clone()
                } else {
                    format!("{} {}", tool.name, tool.version)
                }
            })
            .collect();
        if tools.is_empty() {
            fields.push(read("tools", "(none)".to_owned()));
        } else {
            fields.push(read("tools", tools.join(", ")));
        }

        // MOD-179 M2-D1: this box only, never wrapped. While an install runs the row shows its
        // progress cell instead, so leaving the tools view does not hide it.
        if this_box {
            let lists = ctx.keys().label(views::BOXES_BROWSE, Act::BoxesTools);
            let summary = match (self.stream_cell(), &self.tool_install) {
                (Some((key, cell)), _) => match &lists {
                    Some(lists) => format!("{key} {cell} \u{b7} {lists} lists them"),
                    None => format!("{key} {cell}"),
                },
                // R1a L2: a question that landed behind an editor says it waits.
                (None, ToolInstall::Pending { plan }) => question_waits(plan, lists.as_deref()),
                // R1a M1: so do steps that failed behind one, once its notice is gone.
                (None, ToolInstall::Manual { .. }) => match &lists {
                    Some(lists) => format!("{MANUAL_WAITS} \u{b7} {lists} shows them"),
                    None => MANUAL_WAITS.to_owned(),
                },
                (None, _) => tool_summary(&self.versions, record, lists.as_deref()),
            };
            fields.push(read(
                "code tools",
                cells::clip(&summary, usize::from(value_width)),
            ));
        }

        let form = fields
            .into_iter()
            .fold(Form::new().label_width(LABEL_WIDTH), Form::field);
        // An open editor is the focused row: its label is marked and its value takes the keys.
        let form = match focus {
            Some(item) => form.focus(item).editing(true),
            None => form,
        };
        let mut lines = form.lines(width, ctx.accent(), theme);
        // Behind the form's gutter cell, so the spec lines up with the labels above it.
        let room = usize::from(width.saturating_sub(1)).max(1);
        let spec = spec_lines(&snapshot.spec, room, theme);
        if lines.len() + 1 + spec.len() <= usize::from(height) {
            lines.push(Line::default());
        }
        lines.extend(spec.into_iter().map(|line| {
            let mut spans = vec![Span::raw(" ")];
            spans.extend(line.spans);
            Line::from(spans).style(line.style)
        }));
        lines
    }

    /// The stack of the current mode (MOD-67 D3, D4): the one place a mode maps to its keys, read
    /// by `key_stack`, the key handlers and the hint.
    fn stack(&self) -> Stack<'static> {
        match self.mode {
            Mode::Browse => views::BOXES_BROWSE,
            Mode::Tags(_) => views::CAPTURE,
            Mode::Quirks(_) | Mode::Spec(_) => views::BOXES_EDITOR,
            Mode::Executor(_) => views::BOXES_EXECUTOR,
            Mode::Tools { .. } if matches!(self.tool_install, ToolInstall::Pending { .. }) => {
                views::BOXES_CONSENT
            }
            Mode::Tools { .. } => views::BOXES_TOOLS,
        }
    }

    /// The tools view's keys (MOD-179 M2-D3, M2-D4): the question's while a plan is pending,
    /// `cancel` while the install runs, else `install` or `update` by the highlighted row.
    fn tools_hint(&self, cursor: usize) -> HintSpec {
        match &self.tool_install {
            ToolInstall::Pending { plan } => match plan.action {
                ToolAction::Install => HINT_TOOL_CONSENT_INSTALL,
                ToolAction::Update => HINT_TOOL_CONSENT_UPDATE,
            },
            ToolInstall::Planning { .. } | ToolInstall::Running { .. } => HINT_TOOLS_RUNNING,
            ToolInstall::Idle | ToolInstall::Manual { .. } => {
                let found = self.tool_rows().get(cursor).is_some_and(|row| {
                    self.this_record()
                        .is_some_and(|record| probed(record, row).is_some())
                });
                if found {
                    HINT_TOOLS_UPDATE
                } else {
                    HINT_TOOLS_INSTALL
                }
            }
        }
    }

    /// The keys this mode binds, through its stack (MOD-67 D9), plus what is in flight.
    fn hint_text(&self, keys: &Keys) -> String {
        // MOD-51 F-3: `s` is offered exactly where it works, a read that was not refused.
        let readable = self.unavailable.is_none() && self.snapshot.is_some();
        let listed = readable && !self.boxes().is_empty();
        let spec = match self.mode {
            Mode::Browse if listed && self.tool_install.owns_a_stream() => HINT_BROWSE_INSTALLING,
            Mode::Browse if listed => HINT_BROWSE,
            Mode::Browse if readable => HINT_NO_LIST,
            Mode::Browse => HINT_RELOAD,
            Mode::Tags(_) => HINT_TAGS,
            Mode::Quirks(_) => HINT_QUIRKS,
            Mode::Executor(_) => HINT_EXECUTOR,
            Mode::Spec(_) => HINT_SPEC,
            Mode::Tools { cursor } => self.tools_hint(cursor),
        };
        let mut hint = keys.hint(self.stack(), spec);
        if self.probing {
            hint.push_str(" \u{b7} probing\u{2026}");
        }
        if self.tool_install.owns_a_stream() && !matches!(self.mode, Mode::Tools { .. }) {
            hint.push_str(" \u{b7} installing\u{2026}");
        }
        // R1a L2: a plan that landed behind an editor waits with a sign; the `code tools` row
        // names the key that shows it.
        if matches!(self.tool_install, ToolInstall::Pending { .. })
            && !matches!(self.mode, Mode::Tools { .. })
        {
            hint.push_str(&format!(" \u{b7} {QUESTION_WAITS}"));
        }
        if self.busy.is_some() {
            hint.push_str(" \u{b7} saving\u{2026}");
        }
        hint
    }
}

/// A list row: the hostname, the last eight hex digits of the id only when another listed box has
/// the same hostname (PRD `:262`), and ` (this box)` on this box, in `room` cells.
///
/// Only the hostname is clipped: the suffix and the marker are what tell two same-named boxes
/// apart, so they survive a long hostname.
fn list_label(record: &BoxRecord, snapshot: &BoxesSnapshot, room: usize) -> String {
    let row = &record.row;
    let mut tail = String::new();
    let shared = snapshot
        .boxes
        .iter()
        .any(|other| other.row.id != row.id && other.row.hostname == row.hostname);
    if shared {
        let simple = row.id.as_uuid().simple().to_string();
        let suffix = &simple[simple.len().saturating_sub(ID_SUFFIX)..];
        tail.push_str(&format!(" \u{2026}{suffix}"));
    }
    if snapshot.this_box == Some(row.id) {
        tail.push_str(" (this box)");
    }
    // MOD-130 M4 P4: a container hangs under its machine; the branch is part of what survives.
    let branch = if row.parent_box_id.is_some() {
        "\u{2514} "
    } else {
        ""
    };
    let host_room = room
        .saturating_sub(cell_width(&tail) + cell_width(branch))
        .max(1);
    let mut label = format!("{branch}{}", cells::clip(&row.hostname, host_room));
    label.push_str(&tail);
    cells::clip(&label, room)
}

/// The detail's `kind` (MOD-131 P12): the box's kind, and for a remote box (one an ssh target is
/// bound to, or the machine an ssh_docker target's container runs on, M3 P46)
/// `remote · <ssh|ssh_docker> target <name>` after it.
fn kind_value(row: &htui_core::model::BoxRow, snapshot: &BoxesSnapshot) -> String {
    match snapshot.remote.iter().find(|(id, _, _)| *id == row.id) {
        Some((_, kind, name)) => format!(
            "{} \u{b7} remote \u{b7} {kind} target {name}",
            row.kind.as_str()
        ),
        None => row.kind.as_str().to_owned(),
    }
}

/// The `gpu` row: the vendor when there is one, `present` without, `none` without a GPU.
fn gpu(present: bool, vendor: Option<&str>) -> String {
    match (present, vendor) {
        (true, Some(vendor)) => vendor.to_owned(),
        (true, None) => "present".to_owned(),
        (false, _) => "none".to_owned(),
    }
}

/// A stored tag list in stored order, or `(none)`.
fn tag_list(tags: &[String]) -> String {
    if tags.is_empty() {
        "(none)".to_owned()
    } else {
        tags.join(", ")
    }
}

/// D50: every probed and declared tag on a listed box, sorted and deduplicated.
fn seen(snapshot: &BoxesSnapshot) -> String {
    let tags: BTreeSet<&str> = snapshot
        .boxes
        .iter()
        .flat_map(|record| {
            record
                .row
                .probed_tags
                .iter()
                .chain(&record.row.declared_tags)
        })
        .map(String::as_str)
        .collect();
    tags.into_iter().collect::<Vec<_>>().join(", ")
}

/// The probe spec editor in the body (MOD-51 D6, F-6(c)): the spec in force as it stands (D51's
/// lines, the ignored-overlay sentence included), the dim title, then the editor over every line
/// left. The spec line does not follow the typing: it says what the next probe runs under, and the
/// `Boxes` that answers a save carries the new digest.
fn render_spec(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &BoxesSnapshot,
    editor: &SpecEditor,
    theme: &Theme,
) {
    let width = usize::from(area.width).max(1);
    let mut lines = spec_lines(&snapshot.spec, width, theme);
    lines.extend(
        wrapped(SPEC_TITLE, width)
            .into_iter()
            .map(|line| Line::styled(line, theme.dim)),
    );
    let used = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    lines.extend(
        editor
            .input
            .lines(area.width, area.height.saturating_sub(used), true, theme),
    );
    frame.render_widget(Paragraph::new(lines), area);
}

/// D51: the spec the next probe runs under, and why a stored overlay was ignored when it was.
fn spec_lines(spec: &SpecView, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let source = if spec.overlay {
        "seed + stored overlay"
    } else {
        "seed"
    };
    let digest: String = spec.digest.chars().take(DIGEST_SHOWN).collect();
    let mut lines = vec![Line::styled(
        format!("probe spec: {source} \u{b7} {digest}"),
        theme.dim,
    )];
    if let Some(error) = &spec.error {
        let style: Style = theme.error;
        lines.extend(
            wrapped(error, width)
                .into_iter()
                .map(|line| Line::styled(line, style)),
        );
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    use htui_core::model::{BoxKind, BoxRow, OsFamily, TargetKind, UserId};

    /// MOD-67 M6 D4: the stale notices name the retry key, and say a save (or nothing) unbound.
    /// The save-key editors' sentence is the shared one (MOD-115 M3 D-5).
    #[test]
    fn the_stale_notices_name_the_retry_key_or_none() {
        assert_eq!(
            changed_elsewhere(Some("Ctrl+s")),
            "changed elsewhere since you opened it \u{2014} reloaded; Ctrl+s retries against the \
             current row"
        );
        assert_eq!(
            changed_elsewhere(None),
            "changed elsewhere since you opened it \u{2014} reloaded; save again to retry against \
             the current row"
        );
        assert_eq!(
            changed_elsewhere_executor(Some("y")),
            "changed elsewhere since you opened it \u{2014} reloaded; y retries against the current \
             row"
        );
        assert_eq!(
            changed_elsewhere_executor(None),
            "changed elsewhere since you opened it \u{2014} reloaded"
        );
    }

    /// MOD-115 M3: a write in flight reads in words. Every request name has its own phrase, and
    /// no refusal prints the name itself.
    #[test]
    fn a_write_in_flight_reads_in_words() {
        for name in REQUEST_NAMES {
            assert_ne!(doing(name), doing("unknown"), "`{name}` has its own phrase");
            assert!(!in_flight(name).contains('_'), "{}", in_flight(name));
        }
        assert_eq!(
            in_flight(EDIT_NAME),
            "still saving the box \u{2014} wait for the store's answer"
        );
    }

    /// MOD-115 M3 C6: the editors' hints read as before under the compiled keys.
    #[test]
    fn the_editor_hints_read_as_before_under_the_compiled_keys() {
        let keys = Keys::compiled();
        assert_eq!(
            keys.hint(views::CAPTURE, HINT_TAGS),
            "Enter saves \u{b7} Esc cancels \u{b7} comma-separated"
        );
        assert_eq!(
            keys.hint(views::BOXES_EDITOR, HINT_QUIRKS),
            "Ctrl+s saves \u{b7} Esc cancels \u{b7} Enter breaks the line"
        );
        assert_eq!(
            keys.hint(views::BOXES_EDITOR, HINT_SPEC),
            "Ctrl+s saves \u{b7} Esc cancels \u{b7} Enter breaks the line \u{b7} blank clears"
        );
    }

    /// A box called `hostname`, every other field a placeholder.
    fn record(hostname: &str) -> BoxRecord {
        let at = DateTime::<Utc>::UNIX_EPOCH;
        BoxRecord {
            row: BoxRow {
                id: BoxId::new(),
                user_id: UserId::from_uuid(uuid::Uuid::nil()),
                hostname: hostname.to_owned(),
                os_family: Some(OsFamily::Linux),
                os_version: "6.8".to_owned(),
                arch: "x86_64".to_owned(),
                cpu: String::new(),
                ram_mb: None,
                gpu_present: false,
                gpu_vendor: None,
                htui_version: "0.1.0".to_owned(),
                probed_tags: Vec::new(),
                declared_tags: Vec::new(),
                quirks: String::new(),
                settings: serde_json::json!({}),
                registered_at: at,
                last_seen_at: at,
                last_probed_at: None,
                updated_at: at,
                edit_version: 0,
                kind: BoxKind::Machine,
                parent_box_id: None,
            },
            tools: Vec::new(),
            probe_spec_digest: None,
        }
    }

    /// MOD-60: a CJK hostname is clipped in cells, so the row stays inside its room and the
    /// ` (this box)` marker that tells boxes apart still shows.
    #[test]
    fn a_wide_hostname_keeps_the_suffix_and_the_marker() {
        let room = 24;
        let record = record(&"\u{6f22}".repeat(20));
        let snapshot = BoxesSnapshot {
            this_box: Some(record.row.id),
            boxes: vec![record.clone()],
            spec: SpecView {
                digest: String::new(),
                overlay: false,
                error: None,
                stored: None,
            },
            remote: Vec::new(),
        };

        let out = list_label(&record, &snapshot, room);

        assert!(cell_width(&out) <= room, "{out:?} against {room}");
        // ` (this box)` takes 11 cells and leaves the hostname 13: six two-cell clusters and `…`.
        assert_eq!(out, format!("{}\u{2026} (this box)", "\u{6f22}".repeat(6)));
    }

    /// MOD-131 P12: a remote box's kind names its ssh target, M3 P46: or its ssh_docker
    /// target; any other box's is its kind.
    #[test]
    fn a_remote_box_names_its_ssh_target() {
        let remote = record("dev-remote");
        let machine = record("dev-machine");
        let other = record("host");
        let snapshot = BoxesSnapshot {
            this_box: None,
            boxes: vec![remote.clone(), machine.clone(), other.clone()],
            spec: SpecView {
                digest: String::new(),
                overlay: false,
                error: None,
                stored: None,
            },
            remote: vec![
                (remote.row.id, TargetKind::Ssh, "devbox".to_owned()),
                (
                    machine.row.id,
                    TargetKind::SshDocker,
                    "remote-dev".to_owned(),
                ),
            ],
        };
        assert_eq!(
            kind_value(&remote.row, &snapshot),
            "machine \u{b7} remote \u{b7} ssh target devbox"
        );
        assert_eq!(
            kind_value(&machine.row, &snapshot),
            "machine \u{b7} remote \u{b7} ssh_docker target remote-dev"
        );
        assert_eq!(kind_value(&other.row, &snapshot), "machine");
    }

    /// MOD-130 M4 P4: a container's row is prefixed `\u{2514} `, and the prefix, like the
    /// marker, survives a long hostname.
    #[test]
    fn a_child_row_carries_the_branch_prefix() {
        let parent = record("host");
        let mut child = record("box-in-docker");
        child.row.parent_box_id = Some(parent.row.id);
        let snapshot = BoxesSnapshot {
            this_box: None,
            boxes: vec![parent.clone(), child.clone()],
            spec: SpecView {
                digest: String::new(),
                overlay: false,
                error: None,
                stored: None,
            },
            remote: Vec::new(),
        };

        assert_eq!(list_label(&parent, &snapshot, 30), "host");
        assert_eq!(list_label(&child, &snapshot, 30), "\u{2514} box-in-docker");
        let tight = list_label(&child, &snapshot, 8);
        assert!(tight.starts_with("\u{2514} "), "{tight:?}");
        assert!(cell_width(&tight) <= 8, "{tight:?}");
    }

    /// The prefix, the id suffix and the marker all survive a hostname too long for the room.
    #[test]
    fn a_child_keeps_prefix_and_marker_beside_a_long_hostname() {
        let room = 24;
        let parent = record("host");
        let mut child = record(&"x".repeat(40));
        child.row.parent_box_id = Some(parent.row.id);
        let snapshot = BoxesSnapshot {
            this_box: Some(child.row.id),
            boxes: vec![parent, child.clone()],
            spec: SpecView {
                digest: String::new(),
                overlay: false,
                error: None,
                stored: None,
            },
            remote: Vec::new(),
        };

        let out = list_label(&child, &snapshot, room);

        assert!(cell_width(&out) <= room, "{out:?} against {room}");
        assert!(out.starts_with("\u{2514} x"), "{out:?}");
        assert!(out.ends_with(" (this box)"), "{out:?}");
        assert!(out.contains('\u{2026}'), "{out:?}");
    }

    /// A probed tool row for `name` at `version` (empty: presence-only).
    fn tool(name: &str, version: &str) -> BoxTool {
        BoxTool {
            box_id: BoxId::new(),
            name: name.to_owned(),
            version: version.to_owned(),
            path: format!("/usr/local/bin/{name}"),
            probed_at: DateTime::<Utc>::UNIX_EPOCH,
        }
    }

    /// A latest row for `key`, probed as `probe`.
    fn latest(key: &str, probe: &str, latest: Result<&str, &str>) -> ToolLatest {
        ToolLatest {
            key: key.to_owned(),
            probe: probe.to_owned(),
            latest: latest.map(str::to_owned).map_err(str::to_owned),
            read_at: DateTime::<Utc>::UNIX_EPOCH,
        }
    }

    /// MOD-179 M2-D1: every state word, from the probe's row and the latest read.
    #[test]
    fn a_tool_state_follows_the_probe_and_the_latest_read() {
        let ok = |version: &str| Ok::<String, String>(version.to_owned());
        let current = tool("faketool", "1.2.0");
        let behind = tool("faketool", "1.0.0");
        let presence = tool("faketool", "");

        assert_eq!(tool_state(Some(&behind), None), ToolState::Reading);
        assert_eq!(tool_state(None, None), ToolState::Reading);
        assert_eq!(
            tool_state(None, Some(&ok("1.2.0"))),
            ToolState::NotInstalled(None)
        );
        assert_eq!(tool_state(None, Some(&ok("1.2.0"))).word(), "not installed");
        // R1a M2: the installed fact stays, and the read's refusal follows it.
        assert_eq!(
            tool_state(None, Some(&Err("offline".to_owned()))).word(),
            "not installed \u{b7} latest unknown: offline"
        );
        assert_eq!(
            tool_state(Some(&presence), Some(&ok("1.2.0"))),
            ToolState::Installed(None)
        );
        assert_eq!(
            tool_state(Some(&presence), Some(&Err("offline".to_owned()))).word(),
            "installed \u{b7} latest unknown: offline"
        );
        assert_eq!(
            tool_state(Some(&current), Some(&ok("1.2.0"))),
            ToolState::Current
        );
        // The plan's own comparison: a leading `v` is the same version, a newer one is current.
        assert_eq!(
            tool_state(Some(&current), Some(&ok("v1.2.0"))),
            ToolState::Current
        );
        assert_eq!(
            tool_state(Some(&current), Some(&ok("1.1.0"))),
            ToolState::Current
        );
        assert_eq!(
            tool_state(Some(&behind), Some(&ok("1.2.0"))),
            ToolState::UpdateAvailable
        );
        assert_eq!(
            tool_state(Some(&behind), Some(&Err("rate limited".to_owned()))),
            ToolState::LatestUnknown("rate limited".to_owned())
        );
        assert_eq!(
            ToolState::LatestUnknown("rate limited".to_owned()).word(),
            "latest unknown: rate limited"
        );
        assert_eq!(ToolState::Reading.word(), "reading\u{2026}");
    }

    /// MOD-179 M2-D1: the summary counts by the probe key, names the listing key only when one is
    /// bound, and says `reading…` or the refusal before rows.
    #[test]
    fn the_tool_summary_counts_by_probe_key() {
        let mut box_record = record("host");
        box_record.tools = vec![tool("fake-probe", "1.0.0"), tool("plaintool", "")];
        let rows = vec![
            latest("faketool", "fake-probe", Ok("1.2.0")),
            latest("plaintool", "plaintool", Ok("3.0.0")),
            // Probed under another name than its key: not found as `othertool`.
            latest("othertool", "other-probe", Ok("2.0.0")),
        ];
        assert_eq!(
            tool_summary(&Versions::Read(rows.clone()), &box_record, Some("c")),
            "2 of 3 installed \u{b7} 1 update \u{b7} c lists them"
        );
        assert_eq!(
            tool_summary(&Versions::Read(rows), &box_record, None),
            "2 of 3 installed \u{b7} 1 update"
        );
        assert_eq!(
            tool_summary(&Versions::Read(Vec::new()), &box_record, Some("c")),
            "0 of 0 installed \u{b7} c lists them"
        );
        assert_eq!(
            tool_summary(&Versions::NotRead, &box_record, Some("c")),
            "reading\u{2026}"
        );
        assert_eq!(
            tool_summary(
                &Versions::Unavailable("no runtime".to_owned()),
                &box_record,
                None
            ),
            "unavailable: no runtime"
        );
    }

    /// MOD-179 M2-D4: the notice a finished install leaves, by verb, with the shadowing copy and
    /// the restored version when there is one.
    #[test]
    fn a_tool_notice_names_the_verb_the_copy_and_the_rollback() {
        use htui_core::model::{BoxProbe, ProbedTool};
        let probe = BoxProbe {
            box_id: BoxId::new(),
            os_version: String::new(),
            cpu: String::new(),
            ram_mb: None,
            gpu_present: false,
            gpu_vendor: None,
            tools: Vec::new(),
            probed_tags: Vec::new(),
            htui_version: String::new(),
            spec_digest: String::new(),
            probed_at: DateTime::<Utc>::UNIX_EPOCH,
        };
        let installed = |action, shadowed_by: Option<&str>| ToolOutcome::Installed {
            key: "faketool".to_owned(),
            action,
            version: "1.2.0".to_owned(),
            tool: ProbedTool {
                name: "faketool".to_owned(),
                version: "1.2.0".to_owned(),
                path: String::new(),
            },
            probe: probe.clone(),
            record: None,
            removed_versions: Vec::new(),
            shadowed_by: shadowed_by.map(str::to_owned),
        };
        let failed = |action, restored: Option<&str>| ToolOutcome::Failed {
            key: "faketool".to_owned(),
            action,
            reason: "not found".to_owned(),
            probe: probe.clone(),
            restored: restored.map(str::to_owned),
            record: None,
        };

        assert_eq!(
            tool_notice(&installed(ToolAction::Install, None)),
            "installed faketool 1.2.0"
        );
        assert_eq!(
            tool_notice(&installed(ToolAction::Update, Some("/usr/bin/faketool"))),
            "updated faketool 1.2.0; another copy comes first on PATH: /usr/bin/faketool"
        );
        assert_eq!(
            tool_notice(&failed(ToolAction::Install, None)),
            "install of faketool failed: not found"
        );
        assert_eq!(
            tool_notice(&failed(ToolAction::Update, Some("1.0.0"))),
            "update of faketool failed: not found; 1.0.0 restored"
        );
    }

    /// The request names the section matches its refusals on are the requests' own.
    #[test]
    fn the_tool_request_names_are_the_requests_own() {
        assert_eq!(
            StoreRequest::ToolVersions { refresh: false }.name(),
            VERSIONS_NAME
        );
        assert_eq!(
            StoreRequest::BundleReadiness { refresh: false }.name(),
            READY_NAME
        );
        assert_eq!(
            StoreRequest::ToolInstallPlan { key: String::new() }.name(),
            TOOL_INSTALL_NAMES[0]
        );
        assert_eq!(StoreRequest::InstallCancel.name(), CANCEL_NAME);
    }

    /// MOD-179 M2-D3: the tools view's hints under the compiled keys.
    #[test]
    fn the_tools_hints_read_under_the_compiled_keys() {
        let keys = Keys::compiled();
        assert_eq!(
            keys.hint(views::BOXES_TOOLS, HINT_TOOLS_INSTALL),
            "j/k move \u{b7} i install \u{b7} r reload \u{b7} Esc back"
        );
        assert_eq!(
            keys.hint(views::BOXES_TOOLS, HINT_TOOLS_RUNNING),
            "j/k move \u{b7} x cancel \u{b7} r reload \u{b7} Esc back"
        );
        // R1a L4: the Browse hints name the tools key, and the cancel key while an install runs.
        assert!(
            keys.hint(views::BOXES_BROWSE, HINT_BROWSE)
                .contains("c tools"),
        );
        assert!(
            keys.hint(views::BOXES_BROWSE, HINT_BROWSE_INSTALLING)
                .contains("x cancel install"),
        );
        assert_eq!(
            keys.hint(views::BOXES_CONSENT, HINT_TOOL_CONSENT_INSTALL),
            "y install \u{b7} n/Esc cancel"
        );
    }

    /// MOD-69 D7 (blueprint H-14): `Ctrl+W` is the global waiting list, so over a listed box it
    /// passes on to the shell; a plain `w` still opens the executor confirmation.
    #[cfg(feature = "testkit")]
    #[tokio::test]
    async fn ctrl_w_over_a_listed_box_passes_and_w_still_opens_the_executor() {
        use crate::store_worker::serve;
        use crate::testkit::SectionBench;
        use htui_core::store::MemStore;
        use htui_store::Backend;

        let reply = serve(&Backend::memory(MemStore::demo()), &StoreRequest::Boxes).await;
        assert!(matches!(reply, StoreReply::Boxes(_)), "{reply:?}");
        let bench = SectionBench::new().await;
        let mut section = BoxesSection::new();
        bench.reply(&mut section, &reply);
        let _ = bench.drained();

        assert_eq!(bench.key(&mut section, "ctrl-w"), Handled::Pass);
        assert!(!section.captures_input(), "Ctrl+W opens no confirmation");
        assert_eq!(bench.key(&mut section, "w"), Handled::Consumed);
        assert!(
            section.captures_input(),
            "w opens the executor confirmation"
        );
    }
}
