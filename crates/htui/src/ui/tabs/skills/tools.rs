//! The Tools view of the Skills tab (MOD-128 M1 D11): the tools catalogue's entries and their
//! parts, and what each is for the chosen scope project.
//!
//! A browse-only view, the browse half of the Env presets view's shape: a list of the catalogue's
//! entries in key byte order, each with its parts indented beneath it, and the shown row's record
//! beside it. There is no form and no question. Definitions are compiled
//! ([`bundled`]); the store holds desired state only, which rides the tab's read
//! ([`SkillsSnapshot::bundles`]): the stored entries with their links, the scope projects'
//! switches, and each scope project's slug, type and whether that type is a coding one.
//!
//! `skills.tools_toggle` switches the cursor row for the chosen project, an entry or a linked
//! `mcp_server` part, storing only a deviation from the default
//! ([`stored_switch`](htui_core::model::bundle::stored_switch)), through
//! [`StoreRequest::SetBundleSwitch`]; the [`StoreReply::BundleSwitched`] answer replaces that
//! project's switches, or, when only its re-read failed, keeps the rows held and says so. An
//! observed part (a daemon, a binary) follows its entry and takes no
//! switch. `skills.tools_project` cycles the scope's projects.
//!
//! What each entry is worth on this box is read, not stored (MOD-128 M2 D5, D6, D8): when first
//! shown the view asks the agent runtime for [`StoreRequest::BundleReadiness`] (how ready every
//! entry is) and [`StoreRequest::ToolVersions`] (the latest release of each installable tool),
//! once; `skills.tools_probe` asks again with `refresh`. An entry row says its state word
//! (`ready: <word>`); the record sets the installed version against the latest by the install
//! plan's own comparison, words each part, shows the daemon's own version and the detail line,
//! and, for an entry with LLM data, where a provider was seen from this process (D7: `seen in
//! <name>` or `not seen here`, never `not configured`). Nothing here starts anything: the
//! runtime runs the one read-only command the catalogue names. The view holds no store handle
//! (`R-NF-3`).
//!
//! No tool is named here (D12, the `the_bundle_code_names_no_tool` sweep): every name, command
//! and argument shown comes from the catalogue or the reply.

use core::cell::Cell;

use htui_agent::install::tool::older;
use htui_core::model::bundle::{
    BundleCatalogue, BundleEntry, BundlePart, BundlePartKind, Effective, EffectiveEntry,
    StateSource, bundled, effective, entry_default, stored_switch,
};
use htui_core::model::readiness::{EntryStatus, LlmSeen, Readiness};
use htui_core::model::{BundleSwitch, ProjectId};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::library::{
    NOTICE_LINES, Notice, SAVING, SCROLL_HINT, in_flight, in_scope, landed_unread,
};
use super::{Detail, DetailPane, render_detail, view_chips};
use crate::app::{Ctx, Handled};
use crate::keys::{Act, Hint, HintSpec, Keys, Stack, views};
use crate::skills::{BUNDLE_REQUEST_NAMES, BundleProject, READ_NAME, SkillsSnapshot};
use crate::store_worker::{StoreReply, StoreRequest, ToolLatest};
use crate::ui::Theme;
use crate::ui::kit::chips::key_line;
use crate::ui::kit::list::{self, Row, RowKind};
use crate::ui::kit::pane::{Focus, Pane as KitPane};
use crate::ui::kit::scroll::{Scroll, Step};
use crate::ui::kit::text::{Tone, notice, wrapped};
use crate::ui::shell::PaneId;
use crossterm::event::KeyEvent;

/// This view's chip among [`VIEWS`](super::VIEWS).
const VIEW: usize = 5;

/// The pane before the first reply.
const NOT_READ: &str = "tools not read yet";

/// [`NOT_READ`]'s next step.
const NOT_READ_NEXT: &str = "they appear once the store answers";

/// The pane after a refused read, before the message.
const UNAVAILABLE: &str = "tools unavailable";

/// The scope has no project: the switches have nowhere to live.
const NO_PROJECT: &str = "no project in this workspace: switches are per project";

/// The record pane's title with no project chosen.
const NO_PROJECT_TITLE: &str = "no project";

/// `tools_toggle` on a daemon or binary part.
const OBSERVED: &str = "an observed part follows its entry";

/// `tools_toggle` on a part while its entry is off: the part's own switch would not show.
const ENTRY_OFF: &str = "its entry is off: switch the entry on first";

/// [`StoreRequest::BundleReadiness`]'s name: its refusal is this view's to say (MOD-128 M2 D5).
const READINESS_NAME: &str = "bundle_readiness";

/// [`StoreRequest::ToolVersions`]'s name: its refusal is this view's to say.
const VERSIONS_NAME: &str = "tool_versions";

/// A read in flight, or not yet answered.
const READING: &str = "reading\u{2026}";

/// [`READING`] without its ellipsis, for a list row that the clip ends in one of its own.
const READING_WORD: &str = "reading";

/// `tools_probe` while a read is still out: the runtime would join it, so nothing is sent.
const STILL_READING: &str = "the readiness read is still in flight";

/// The latest release could not be read.
const LATEST_UNKNOWN: &str = "latest unknown";

/// D7: where a provider was not seen. Never `not configured`: the daemon's own environment is
/// not readable from here.
const LLM_NOT_SEEN: &str = "not seen here (the daemon's own env is not readable)";

/// A fact the readiness read did not give.
const UNREAD: &str = "not read";

/// The readiness answer has no row for an entry the catalogue lists.
const NO_ROW: &str = "no row for this entry";

/// A switch that landed although its re-read failed, before the re-read's sentence.
const SWITCHED: &str = "switched";

/// A record field's label column: the label padded to 15 cells, then a space.
const LABEL_WIDTH: usize = 16;

/// The narrowest value column a field pre-wraps to; below it the value runs on one line and
/// the pane's own wrap takes it.
const MIN_VALUE_WIDTH: usize = 8;

/// Every Browse key, the shell's activity pane's hint.
const BROWSE_HINT: HintSpec = &[
    Hint::Pair(Act::ListDown, Act::ListUp, ""),
    Hint::One(Act::SkillsToolsToggle, "switch"),
    Hint::One(Act::SkillsToolsProject, "project"),
    Hint::One(Act::SkillsToolsProbe, "probe"),
];

/// The list pane's keys while browsing: the view's own acts, not the motion keys, so both fit
/// the 32-cell list pane. The readiness refresh is on the wider record pane's and the shell's
/// activity pane's.
const LIST_HINT: HintSpec = &[
    Hint::One(Act::SkillsToolsToggle, "switch"),
    Hint::One(Act::SkillsToolsProject, "project"),
];

/// The record pane's keys while browsing.
const DETAIL_HINT: HintSpec = &[
    Hint::One(Act::SkillsToolsToggle, "switch"),
    Hint::One(Act::SkillsToolsProject, "project"),
    Hint::One(Act::SkillsToolsProbe, "probe"),
];

/// The D6 sentence of an `mcp_server` part the seed could not link: a server of that name is a
/// person's own row.
fn not_linked(server: &str) -> String {
    format!("not linked: the server {server} is not this entry's")
}

/// The Tools view. Holds no store handle (`R-NF-3`); renders from the last snapshot.
#[derive(Debug, Default)]
pub(super) struct ToolsView {
    /// The last read, or `None` before the first reply.
    snapshot: Option<SkillsSnapshot>,
    /// `Some(message)` after a refused read.
    unavailable: Option<String>,
    /// The highlighted row, an index into [`rows`].
    cursor: usize,
    /// The chosen project, an index into the snapshot's `bundles.projects`.
    project: usize,
    /// The record pane's scroll.
    scroll: Scroll,
    /// The record pane's rows at the last draw.
    pane_rows: Cell<usize>,
    /// The write in flight, by [`StoreRequest::name`]: one at a time.
    busy: Option<&'static str>,
    /// The last outcome.
    notice: Option<Notice>,
    /// The readiness of every entry, as the agent runtime last read it (MOD-128 M2 D5).
    ready: Read<Vec<EntryStatus>>,
    /// The latest release of every installable tool (D6).
    latest: Read<Vec<ToolLatest>>,
    /// Whether the first show has asked for both reads (D10).
    asked: bool,
}

/// One read of this box: its last answer, why the last one was refused, and whether another is
/// out. A refresh keeps the rows until the answer replaces them.
#[derive(Debug)]
struct Read<T> {
    /// The last answer, `None` before the first one or after a refusal.
    rows: Option<T>,
    /// Why the last read was refused.
    refused: Option<String>,
    /// A request is in flight.
    reading: bool,
}

impl<T> Default for Read<T> {
    fn default() -> Self {
        Self {
            rows: None,
            refused: None,
            reading: false,
        }
    }
}

impl<T> Read<T> {
    /// The answer landed.
    fn answered(&mut self, rows: T) {
        self.rows = Some(rows);
        self.refused = None;
        self.reading = false;
    }

    /// The read was refused: the rows held are not what the box says now, so they go.
    fn refused(&mut self, why: &str) {
        self.rows = None;
        self.refused = Some(why.to_owned());
        self.reading = false;
    }
}

impl<'a> Look<'a> {
    /// The entry's row, when the read gave one.
    const fn status(self) -> Option<&'a EntryStatus> {
        match self {
            Self::Of(status) => Some(status),
            Self::Pending | Self::Refused(_) | Self::Missing => None,
        }
    }
}

/// What the readiness read holds for one entry.
#[derive(Debug, Clone, Copy)]
enum Look<'a> {
    /// No answer yet.
    Pending,
    /// The read was refused: why.
    Refused(&'a str),
    /// The answer has no row for the entry.
    Missing,
    /// The entry's row.
    Of(&'a EntryStatus),
}

/// One list row: an entry (`part: None`) or one of its parts, by key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowKey<'a> {
    /// The entry key.
    entry: &'a str,
    /// The part key, for a part row.
    part: Option<&'a str>,
}

/// The list's rows: each entry in key byte order, then its parts in file order.
fn rows(catalogue: &BundleCatalogue) -> Vec<RowKey<'_>> {
    catalogue
        .entries
        .iter()
        .flat_map(|(key, entry)| {
            core::iter::once(RowKey {
                entry: key.as_str(),
                part: None,
            })
            .chain(entry.parts.iter().map(move |part| RowKey {
                entry: key.as_str(),
                part: Some(part.key.as_str()),
            }))
        })
        .collect()
}

/// `on` or `off`.
const fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// An effective state and where it comes from, as a row says it.
fn state_text(state: Effective, entry: bool) -> String {
    let on = on_off(state.on);
    match state.from {
        StateSource::Project => format!("{on} \u{b7} switched for this project"),
        StateSource::Default if entry && state.on => format!("{on} \u{b7} default for coding"),
        StateSource::Default => format!("{on} \u{b7} default"),
        StateSource::Entry => format!("{on} \u{b7} follows its entry"),
    }
}

/// A part's kind as its row says it: the server it owns, or what is observed of it.
fn kind_text(entry: &BundleEntry, part: &BundlePart) -> String {
    match &part.kind {
        BundlePartKind::McpServer { server } => format!("mcp server {}", server.name),
        BundlePartKind::Daemon => "daemon (observed)".to_owned(),
        BundlePartKind::Binary { .. } => match &entry.install {
            Some(install) => format!("binary (observed, install {install})"),
            None => "binary (observed)".to_owned(),
        },
    }
}

/// An entry's roles, comma-separated.
fn roles_text(entry: &BundleEntry) -> String {
    entry
        .roles
        .iter()
        .map(|role| role.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// An entry's version range.
fn version_text(entry: &BundleEntry) -> String {
    match &entry.version.below {
        Some(below) => format!("{} to below {below}", entry.version.min),
        None => format!("from {}", entry.version.min),
    }
}

/// A command and its arguments on one line.
fn command_line(command: &str, args: &[String]) -> String {
    core::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `NAME=value` pairs, space-separated.
fn pairs_text(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl ToolsView {
    /// The browse mode's stack, the view's only one.
    pub(super) const fn browse_stack() -> Stack<'static> {
        views::TOOLS_BROWSE
    }

    /// The current mode's stack, always the browse one: the view opens no prompt.
    pub(super) const fn key_stack(&self) -> Stack<'static> {
        views::TOOLS_BROWSE
    }

    /// Nothing here ever takes every key.
    pub(super) const fn captures_input(&self) -> bool {
        false
    }

    /// Nothing here takes text.
    pub(super) const fn on_paste(&mut self, _text: &str) -> bool {
        false
    }

    /// The scope changed: the entries, the switches and the write in flight belong to the
    /// workspace that was left. The notice survives, and so do the box's readings: they are not
    /// the workspace's, and their replies still land.
    pub(super) fn on_scope_change(&mut self) {
        let notice = self.notice.take();
        let ready = core::mem::take(&mut self.ready);
        let latest = core::mem::take(&mut self.latest);
        *self = Self {
            notice,
            ready,
            latest,
            asked: self.asked,
            ..Self::default()
        };
    }

    /// The view came to be shown (D10): the first time, both reads are asked, as a cached read
    /// is answered at once; nothing polls, and only `tools_probe` asks again.
    pub(super) fn on_shown(&mut self, ctx: &Ctx<'_>) {
        if !core::mem::replace(&mut self.asked, true) {
            self.ask(false, ctx);
        }
    }

    /// Whether this view says a refused `request` itself, so the shell keeps it off its status
    /// line.
    pub(super) fn absorbs_failure(request: &str) -> bool {
        request == READINESS_NAME || request == VERSIONS_NAME
    }

    /// A key the tab did not take for the view switch: each candidate act of the chord through
    /// `views::TOOLS_BROWSE`, the first this view uses taken; anything else passes for the shell.
    /// Motion follows the focus: the list focused moves the cursor, the pane focused scrolls it.
    pub(super) fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx<'_>) -> Handled {
        let chord = ctx.pressed(&key);
        let (focus, pane_rows) = (ctx.focus(), self.pane_rows.get());
        for act in ctx.keys().actions(views::TOOLS_BROWSE, chord) {
            if Step::by_focus(act, focus, |step| self.scroll.follow(step, pane_rows)) {
                return Handled::Consumed;
            }
            match act {
                Act::ListDown => self.move_cursor(true),
                Act::ListUp => self.move_cursor(false),
                Act::Reload => {
                    self.notice = None;
                    ctx.request(StoreRequest::Skills(ctx.scope.clone()));
                }
                Act::SkillsToolsToggle => self.toggle(ctx),
                Act::SkillsToolsProject => self.next_project(),
                Act::SkillsToolsProbe => self.probe(ctx),
                Act::PaneScrollDown | Act::PaneScrollUp | Act::PanePageDown | Act::PanePageUp => {
                    return self.scroll.apply(act, self.pane_rows.get());
                }
                _ => continue,
            }
            return Handled::Consumed;
        }
        Handled::Pass
    }

    // --- replies -------------------------------------------------------------------------------

    /// A reply addressed to the Skills tab: every one that carries a snapshot refreshes it, and
    /// the switch this view has in flight lands.
    pub(super) fn on_reply(&mut self, reply: &StoreReply, ctx: &mut Ctx<'_>) {
        match reply {
            StoreReply::Skills(snapshot) => self.take(snapshot, ctx),
            StoreReply::SkillImports(imports) => self.take(&imports.snapshot, ctx),
            StoreReply::SkillWritten {
                snapshot: Ok(snapshot),
                ..
            }
            | StoreReply::McpServerWritten {
                snapshot: Ok(snapshot),
                ..
            }
            | StoreReply::CommandWritten {
                snapshot: Ok(snapshot),
                ..
            }
            | StoreReply::EnvPresetWritten {
                snapshot: Ok(snapshot),
                ..
            }
            | StoreReply::SkillsStale { snapshot, .. } => self.take(snapshot, ctx),
            StoreReply::BundleSwitched { project, switches } => match switches {
                Ok(switches) => self.switched(*project, switches),
                Err(why) => self.switched_unread(why, ctx.keys()),
            },
            StoreReply::BundleReadiness(rows) => {
                self.ready.answered(rows.clone());
                self.read_ended();
            }
            StoreReply::ToolVersions(rows) => {
                self.latest.answered(rows.clone());
                self.read_ended();
            }
            StoreReply::Failed { request, message } if *request == READINESS_NAME => {
                self.ready.refused(message);
                self.read_ended();
            }
            StoreReply::Failed { request, message } if *request == VERSIONS_NAME => {
                self.latest.refused(message);
                self.read_ended();
            }
            StoreReply::Failed { request, message } if *request == READ_NAME => {
                self.unavailable = Some(message.clone());
            }
            StoreReply::Failed { request, message }
                if BUNDLE_REQUEST_NAMES.contains(request) && self.busy == Some(*request) =>
            {
                self.busy = None;
                self.notice = Some(Notice::Error(message.clone()));
            }
            _ => {}
        }
    }

    /// Takes `snapshot` as the view's own when it answers the scope in force, the chosen project
    /// kept where the scope still holds it.
    fn take(&mut self, snapshot: &SkillsSnapshot, ctx: &Ctx<'_>) {
        if !in_scope(snapshot, ctx) {
            return;
        }
        let chosen = self.chosen().map(|project| project.project);
        self.snapshot = Some(snapshot.clone());
        self.unavailable = None;
        let projects = &snapshot.bundles.projects;
        self.project = chosen
            .and_then(|chosen| projects.iter().position(|row| row.project == chosen))
            .unwrap_or(0);
        self.clamp();
    }

    /// The switch in flight landed: `project`'s switches, re-read, replace the ones held. A
    /// project the snapshot does not hold (the scope moved on) changes nothing.
    fn switched(&mut self, project: ProjectId, switches: &[BundleSwitch]) {
        if self.busy == Some(BUNDLE_REQUEST_NAMES[0]) {
            self.busy = None;
            self.notice = None;
        }
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        let bundles = &mut snapshot.bundles;
        if !bundles.projects.iter().any(|row| row.project == project) {
            return;
        }
        // The held rows are by project id (`BundleSnapshot::switches`): the project's go where
        // its rows were, before every later project's.
        bundles.switches.retain(|row| row.project != project);
        let at = bundles
            .switches
            .partition_point(|row| row.project < project);
        bundles.switches.splice(at..at, switches.iter().cloned());
    }

    /// The switch in flight landed but its re-read failed (MOD-59 D5): the rows held stay, and
    /// the notice says the switch landed, that the re-read failed and which key reloads.
    fn switched_unread(&mut self, why: &str, keys: &Keys) {
        if self.busy != Some(BUNDLE_REQUEST_NAMES[0]) {
            return;
        }
        self.busy = None;
        self.notice = Some(Notice::Error(landed_unread(
            SWITCHED,
            why,
            keys.label(views::TOOLS_BROWSE, Act::Reload).as_deref(),
        )));
    }

    // --- keys ----------------------------------------------------------------------------------

    /// `tools_toggle`: the cursor row's switch request, or the notice that says why there is
    /// none.
    fn toggle(&mut self, ctx: &Ctx<'_>) {
        if let Some(busy) = self.busy {
            self.notice = Some(Notice::Info(in_flight(busy)));
            return;
        }
        match self.toggle_request() {
            Ok(Some(request)) => {
                self.busy = Some(request.name());
                self.notice = Some(Notice::Info(SAVING.to_owned()));
                ctx.request(request);
            }
            Ok(None) => {}
            Err(why) => self.notice = Some(Notice::Info(why)),
        }
    }

    /// What `tools_toggle` sends on the cursor row: the opposite of what is on, stored as a
    /// deviation from the default (`None` clears the row). `Ok(None)` before the first read;
    /// `Err` with the notice on an observed part, an unlinked one, a part whose entry is off,
    /// or with no project.
    fn toggle_request(&self) -> Result<Option<StoreRequest>, String> {
        let Some(snapshot) = &self.snapshot else {
            return Ok(None);
        };
        let catalogue = bundled();
        let Some(row) = rows(catalogue).get(self.cursor).copied() else {
            return Ok(None);
        };
        let Some(project) = self.chosen() else {
            return Err(NO_PROJECT.to_owned());
        };
        let shown = effective(
            catalogue,
            project.project,
            project.coding,
            &snapshot.bundles.switches,
        );
        let Some(entry) = shown.iter().find(|entry| entry.key == row.entry) else {
            return Ok(None);
        };
        let (enabled, part) = match row.part {
            None => {
                let default = entry_default(entry.entry, project.coding);
                (stored_switch(default, !entry.state.on), None)
            }
            Some(key) => {
                let Some(part) = entry.parts.iter().find(|part| part.part.key == key) else {
                    return Ok(None);
                };
                let Some(server) = part.part.server() else {
                    return Err(OBSERVED.to_owned());
                };
                if !self.linked(row.entry, key) {
                    return Err(not_linked(&server.name));
                }
                if !entry.state.on {
                    return Err(ENTRY_OFF.to_owned());
                }
                (
                    stored_switch(part.part.default, !part.state.on),
                    Some(key.to_owned()),
                )
            }
        };
        Ok(Some(StoreRequest::SetBundleSwitch {
            project: project.project,
            entry: row.entry.to_owned(),
            part,
            enabled,
        }))
    }

    /// Asks for both reads, `refresh` bypassing the runtime's cache (D5, D10); the rows held stay
    /// until the answers replace them.
    fn ask(&mut self, refresh: bool, ctx: &Ctx<'_>) {
        self.ready.reading = true;
        self.latest.reading = true;
        ctx.request(StoreRequest::BundleReadiness { refresh });
        ctx.request(StoreRequest::ToolVersions { refresh });
    }

    /// A read ended, answered or refused: once neither is out, [`STILL_READING`] is no longer
    /// true, so it goes. Any other notice is left alone.
    fn read_ended(&mut self) {
        if !self.ready.reading
            && !self.latest.reading
            && self.notice == Some(Notice::Info(STILL_READING.to_owned()))
        {
            self.notice = None;
        }
    }

    /// `tools_probe`: both reads again, fresh; not while one is out.
    fn probe(&mut self, ctx: &Ctx<'_>) {
        if self.ready.reading || self.latest.reading {
            self.notice = Some(Notice::Info(STILL_READING.to_owned()));
            return;
        }
        self.notice = None;
        self.ask(true, ctx);
    }

    /// `tools_project`: the next scope project, wrapping.
    fn next_project(&mut self) {
        let count = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.bundles.projects.len());
        if count > 0 {
            self.project = (self.project + 1) % count;
        }
        self.scroll.reset();
        self.notice = None;
    }

    // --- state ---------------------------------------------------------------------------------

    /// The chosen project, `None` with no snapshot or no project in the scope.
    fn chosen(&self) -> Option<&BundleProject> {
        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.bundles.projects.get(self.project))
    }

    /// Whether the store links `entry`'s part `part` to its server.
    fn linked(&self, entry: &str, part: &str) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .bundles
                .entries
                .iter()
                .find(|stored| stored.key == entry)
                .is_some_and(|stored| stored.parts.iter().any(|link| link.part == part))
        })
    }

    /// What the readiness read holds for entry `key`.
    fn look(&self, key: &str) -> Look<'_> {
        match (&self.ready.rows, &self.ready.refused) {
            (Some(rows), _) => rows
                .iter()
                .find(|row| row.key == key)
                .map_or(Look::Missing, Look::Of),
            (None, Some(why)) => Look::Refused(why),
            (None, None) => Look::Pending,
        }
    }

    /// The state word an entry's list row shows: the reason of an `unknown` is the record's. The
    /// row's clip ends in an ellipsis of its own, so a read not answered yet is `reading`, not
    /// [`READING`].
    fn ready_word(&self, key: &str) -> String {
        match self.look(key) {
            Look::Pending => READING_WORD.to_owned(),
            Look::Refused(_) | Look::Missing => {
                Readiness::Unknown { why: String::new() }.word().to_owned()
            }
            Look::Of(status) => status.readiness.word().to_owned(),
        }
    }

    /// An entry's state as the record says it: the word and what it was seen as, `unknown (<why>)`
    /// for a read that could not be made, and `reading…` beside the rows held while another read
    /// is out.
    fn ready_text(&self, key: &str) -> String {
        let said = match self.look(key) {
            Look::Pending => return READING.to_owned(),
            Look::Refused(why) => unknown(why),
            Look::Missing => unknown(NO_ROW),
            Look::Of(status) => match &status.readiness {
                Readiness::WrongSurface { found, want } => {
                    format!("{} (found {found}, want {want})", status.readiness.word())
                }
                Readiness::Unknown { why } => unknown(why),
                other => other.word().to_owned(),
            },
        };
        if self.ready.reading || self.latest.reading {
            format!("{said} \u{b7} {READING}")
        } else {
            said
        }
    }

    /// The installed version: `not installed`, `installed` for a tool that has no version.
    fn installed_text(&self, key: &str) -> String {
        match self.look(key) {
            Look::Pending => READING.to_owned(),
            Look::Refused(_) | Look::Missing => "unknown".to_owned(),
            Look::Of(status) => match status.installed.as_deref() {
                None => "not installed".to_owned(),
                Some("") => "installed".to_owned(),
                Some(version) => version.to_owned(),
            },
        }
    }

    /// The latest release of the entry's install key, set against what is installed by the install
    /// plan's own comparison ([`older`], D6): `<latest> · update available`, `<latest> · current`,
    /// the bare release when nothing comparable is installed, or `latest unknown`.
    fn latest_text(&self, def: &BundleEntry, installed: Option<&str>) -> String {
        let (rows, refused) = (&self.latest.rows, &self.latest.refused);
        let Some(rows) = rows else {
            return match refused {
                Some(why) => format!("{LATEST_UNKNOWN}: {why}"),
                None => READING.to_owned(),
            };
        };
        let latest = def
            .install
            .as_deref()
            .and_then(|key| rows.iter().find(|row| row.key == key))
            .map(|row| &row.latest);
        match latest {
            None => LATEST_UNKNOWN.to_owned(),
            Some(Err(why)) => format!("{LATEST_UNKNOWN}: {why}"),
            Some(Ok(latest)) => match installed.filter(|version| !version.is_empty()) {
                Some(version) if older(version, latest) => {
                    format!("{latest} \u{b7} update available")
                }
                Some(_) => format!("{latest} \u{b7} current"),
                None => latest.clone(),
            },
        }
    }

    /// D7: where an LLM provider was seen from this process, as a sentence.
    fn llm_text(&self, key: &str) -> String {
        match self.look(key) {
            Look::Pending => READING.to_owned(),
            Look::Refused(_) | Look::Missing => UNREAD.to_owned(),
            Look::Of(status) => match &status.llm {
                LlmSeen::Env(name) => format!("seen in {name}"),
                LlmSeen::File(path) => format!("seen in {}", path.replace("{home}", "~")),
                LlmSeen::NotSeen => LLM_NOT_SEEN.to_owned(),
                LlmSeen::NotProbed => UNREAD.to_owned(),
            },
        }
    }

    /// What the chosen project has on, or the defaults when there is none (a coding project's,
    /// no switch).
    fn shown(&self) -> Vec<EffectiveEntry<'static>> {
        let empty: &[BundleSwitch] = &[];
        let switches = self
            .snapshot
            .as_ref()
            .map_or(empty, |snapshot| snapshot.bundles.switches.as_slice());
        match self.chosen() {
            Some(project) => effective(bundled(), project.project, project.coding, switches),
            None => effective(bundled(), ProjectId::default(), true, &[]),
        }
    }

    /// `j`/`k`: one row, no wrap.
    fn move_cursor(&mut self, down: bool) {
        let last = rows(bundled()).len().saturating_sub(1);
        self.cursor = if down {
            (self.cursor + 1).min(last)
        } else {
            self.cursor.saturating_sub(1)
        };
        self.scroll.reset();
        self.notice = None;
    }

    /// Keeps the cursor and the chosen project in range.
    fn clamp(&mut self) {
        self.cursor = self.cursor.min(rows(bundled()).len().saturating_sub(1));
        let projects = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.bundles.projects.len());
        if self.project >= projects {
            self.project = 0;
        }
    }

    /// The row under the cursor, for the tab's history location: `{index}:{entry}` or
    /// `{index}:{entry}/{part}`.
    pub(super) fn location_cursor(&self) -> String {
        match rows(bundled()).get(self.cursor) {
            Some(RowKey {
                entry,
                part: Some(part),
            }) => format!("{}:{entry}/{part}", self.cursor),
            Some(RowKey { entry, part: None }) => format!("{}:{entry}", self.cursor),
            None => self.cursor.to_string(),
        }
    }

    /// The cursor back on a [`location_cursor`](Self::location_cursor): onto its row wherever the
    /// list now holds it, else on its index (clamped).
    pub(super) fn restore_cursor(&mut self, cursor: &str) -> bool {
        let (index, key) = cursor
            .split_once(':')
            .map_or((cursor, None), |(index, key)| (index, Some(key)));
        let Ok(index) = index.parse::<usize>() else {
            return false;
        };
        let rows = rows(bundled());
        let found = key.and_then(|key| {
            let (entry, part) = key
                .split_once('/')
                .map_or((key, None), |(entry, part)| (entry, Some(part)));
            rows.iter()
                .position(|row| row.entry == entry && row.part == part)
        });
        self.cursor = found.unwrap_or_else(|| index.min(rows.len().saturating_sub(1)));
        self.scroll.reset();
        true
    }

    // --- frames --------------------------------------------------------------------------------

    /// The view over `area`: the list and the record, then the notice.
    pub(super) fn render(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let (notice_text, tone) = match &self.notice {
            Some(Notice::Info(text)) => (text.as_str(), Tone::Info),
            Some(Notice::Error(text)) => (text.as_str(), Tone::Error),
            None => ("", Tone::Info),
        };
        let mut lines = wrapped(
            notice_text,
            usize::from(area.width.saturating_sub(1)).max(1),
        );
        lines.truncate(NOTICE_LINES);
        let notice_height = u16::try_from(lines.len().max(1)).unwrap_or(1);
        let [content, notice_row] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(notice_height)]).areas(area);
        self.render_browse(frame, content, ctx);
        frame.render_widget(
            Paragraph::new(
                lines
                    .into_iter()
                    .map(|line| notice(&format!(" {line}"), tone, ctx.theme))
                    .collect::<Vec<_>>(),
            ),
            notice_row,
        );
    }

    /// The browse keys, through [`key_stack`](Self::key_stack).
    pub(super) fn key_hint(&self, keys: &Keys) -> String {
        keys.hint(views::TOOLS_BROWSE, BROWSE_HINT)
    }

    /// The list on the left, the record on the right, each a kit pane. The list leads the view,
    /// so it carries the view chips; with the list off screen the record does.
    fn render_browse(&self, frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
        let areas = ctx.split(area, super::library::LAYOUT);
        let list_area = areas.list.filter(|rect| !rect.is_empty());
        if let Some(list_area) = list_area {
            self.render_list(frame, list_area, ctx.pane_focus(PaneId::List), ctx);
        }
        if !areas.detail.is_empty() {
            let leads = list_area.is_none();
            self.render_pane(
                frame,
                areas.detail,
                ctx.pane_focus(PaneId::Detail),
                leads,
                ctx,
            );
        }
    }

    /// The entries and their parts as a kit list, the cursor in the gutter.
    fn render_list(&self, frame: &mut Frame<'_>, area: Rect, focus: Focus, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        let inner = KitPane::inner(area);
        let rows: Vec<Row<'static>> = if self.snapshot.is_some() {
            let shown = self.shown();
            shown
                .iter()
                .flat_map(|entry| {
                    core::iter::once(Row {
                        line: Line::styled(self.entry_row(entry), theme.base),
                        kind: RowKind::Item,
                    })
                    .chain(entry.parts.iter().map(|part| {
                        let linked = self.linked(entry.key, &part.part.key);
                        let style = if part.part.switchable() && !linked {
                            theme.warning
                        } else {
                            theme.dim
                        };
                        Row {
                            line: Line::styled(part_row(entry, part, linked), style),
                            kind: RowKind::Item,
                        }
                    }))
                })
                .collect()
        } else {
            Vec::new()
        };
        let selected = (!rows.is_empty()).then_some(self.cursor);
        let offset = list::scroll_into_view(self.cursor, 0, usize::from(inner.height), rows.len());
        list::render(frame, inner, &rows, selected, offset, ctx.accent(), theme);
        let hints = key_line(ctx.keys().hint(views::TOOLS_BROWSE, LIST_HINT), theme);
        super::framed(view_chips(KitPane::new(""), VIEW), focus, hints, ctx)
            .scrollbar(rows.len(), offset)
            .render(frame, area, theme);
    }

    /// The record pane through the views' shared [`render_detail`], titled with the chosen
    /// project.
    fn render_pane(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        focus: Focus,
        leads: bool,
        ctx: &Ctx<'_>,
    ) {
        let width = usize::from(KitPane::inner(area).width);
        let (title, detail) = self.detail(ctx.theme, width);
        let pane = DetailPane {
            title: &title,
            focus,
            leads: leads.then_some(VIEW),
            scroll: &self.scroll,
            rows: &self.pane_rows,
            stack: views::TOOLS_BROWSE,
            detail_hint: DETAIL_HINT,
            scroll_hint: SCROLL_HINT,
            prompt_hint: None,
        };
        render_detail(frame, area, pane, detail, ctx);
    }

    /// The record pane's title (the chosen project) and what it shows: a refusal, the empty
    /// state, or the cursor row's record, its fields wrapped to the pane's `width` cells.
    fn detail(&self, theme: &Theme, width: usize) -> (String, Detail<'_>) {
        if let Some(why) = &self.unavailable {
            return (
                String::new(),
                Detail::Unavailable(format!("{UNAVAILABLE}: {why}")),
            );
        }
        if self.snapshot.is_none() {
            return (
                String::new(),
                Detail::Empty(NOT_READ, NOT_READ_NEXT.to_owned()),
            );
        }
        let title = self.chosen().map_or_else(
            || NO_PROJECT_TITLE.to_owned(),
            |project| {
                if project.project_type.is_empty() {
                    format!("for {}", project.slug)
                } else {
                    format!("for {} ({})", project.slug, project.project_type)
                }
            },
        );
        let mut lines: Vec<Line<'static>> = Vec::new();
        if self.chosen().is_none() {
            lines.push(Line::styled(NO_PROJECT, theme.warning));
            lines.push(Line::default());
        }
        let shown = self.shown();
        let row = rows(bundled()).get(self.cursor).copied();
        let entry = row.and_then(|row| shown.iter().find(|entry| entry.key == row.entry));
        if let (Some(row), Some(entry)) = (row, entry) {
            match row
                .part
                .and_then(|key| entry.parts.iter().find(|part| part.part.key == key))
            {
                Some(part) => {
                    let linked = self.linked(entry.key, &part.part.key);
                    self.part_record(&mut lines, entry, part, linked, width, theme);
                }
                None => self.entry_record(&mut lines, entry, width, theme),
            }
        }
        (title, Detail::Lines(lines))
    }
}

/// A part's list row, indented under its entry: its key, its state, then its kind (the state
/// first, so a 32-cell list still shows it), or the D6 sentence when its server is not linked.
fn part_row(
    entry: &EffectiveEntry<'_>,
    part: &htui_core::model::bundle::EffectivePart<'_>,
    linked: bool,
) -> String {
    match part.part.server() {
        Some(server) if !linked => {
            format!("    {} \u{b7} {}", part.part.key, not_linked(&server.name))
        }
        _ => format!(
            "    {} \u{b7} {} \u{b7} {}",
            part.part.key,
            state_text(part.state, false),
            kind_text(entry.entry, part.part)
        ),
    }
}

/// A label and its value, the label padded so the values line up. A value wider than what the
/// `width`-cell pane leaves beside the label wraps under its own column, not back to the
/// label's; a pane too narrow for a value column leaves it on one line, for the pane's wrap.
fn field(label: &str, value: String, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let label = Span::styled(format!("{label:<pad$} ", pad = LABEL_WIDTH - 1), theme.dim);
    let value_width = width.saturating_sub(LABEL_WIDTH);
    let rows = if value_width < MIN_VALUE_WIDTH {
        Vec::new()
    } else {
        wrapped(&value, value_width)
    };
    if rows.len() <= 1 {
        return vec![Line::from(vec![label, Span::styled(value, theme.base)])];
    }
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let lead = if index == 0 {
                label.clone()
            } else {
                Span::raw(" ".repeat(LABEL_WIDTH))
            };
            Line::from(vec![lead, Span::styled(row, theme.base)])
        })
        .collect()
}

/// The record's first line: what is shown and its state.
fn header(text: String, theme: &Theme) -> Line<'static> {
    Line::styled(
        text,
        Style::default()
            .patch(theme.base)
            .add_modifier(Modifier::BOLD),
    )
}

/// `unknown (<why>)`: a read that could not be made, with what went wrong.
fn unknown(why: &str) -> String {
    format!(
        "{} ({why})",
        Readiness::Unknown { why: String::new() }.word()
    )
}

impl ToolsView {
    /// An entry's list row: its name, how ready it is, its state with a marker in front (`\u{25cf}` on,
    /// `\u{25cb}` off) and where it comes from, its roles, and whether it is the mandatory reader.
    ///
    /// The order is what the 32-cell list keeps: it shows 28 cells of text and then the clip's
    /// ellipsis, and the worst pair, an 8-letter name beside `wrong surface` or `not installed`,
    /// takes 26 of them. So the name and the whole word come first, bare of a label, then the
    /// marker, the first thing kept after the word, then what may clip.
    fn entry_row(&self, entry: &EffectiveEntry<'_>) -> String {
        let marker = if entry.state.on {
            '\u{25cf}'
        } else {
            '\u{25cb}'
        };
        let mut row = format!(
            "  {} \u{b7} {} {marker} {} \u{b7} {}",
            entry.entry.name,
            self.ready_word(entry.key),
            state_text(entry.state, true),
            roles_text(entry.entry)
        );
        if entry.entry.mandatory_reader {
            row.push_str(" \u{b7} mandatory reader");
        }
        row
    }

    /// An entry's record: its description, how ready it is, installed against latest, the
    /// daemon's version, the LLM fact and each part's word, then its install key, languages,
    /// version range, preset, excerpt command and hygiene, its tool counts, then the tools by
    /// name (they scroll).
    fn entry_record(
        &self,
        lines: &mut Vec<Line<'static>>,
        entry: &EffectiveEntry<'_>,
        width: usize,
        theme: &Theme,
    ) {
        let def = entry.entry;
        lines.push(header(
            format!("{} \u{b7} {}", def.name, state_text(entry.state, true)),
            theme,
        ));
        if !def.description.is_empty() {
            lines.push(Line::styled(def.description.clone(), theme.dim));
        }
        lines.push(Line::default());
        self.entry_facts(lines, entry, width, theme);
        let mut roles = roles_text(def);
        if def.mandatory_reader {
            roles.push_str(" \u{b7} mandatory reader");
        }
        lines.extend(field("roles", roles, width, theme));
        let none = || "none".to_owned();
        lines.extend(field(
            "install",
            def.install.clone().unwrap_or_else(none),
            width,
            theme,
        ));
        let languages = if def.languages.is_empty() {
            none()
        } else {
            def.languages.join(", ")
        };
        lines.extend(field("languages", languages, width, theme));
        lines.extend(field("version", version_text(def), width, theme));
        lines.extend(field(
            "preset",
            def.preset.clone().unwrap_or_else(none),
            width,
            theme,
        ));
        lines.extend(field(
            "excerpt",
            def.excerpt.as_ref().map_or_else(none, |excerpt| {
                command_line(&excerpt.command, &excerpt.args)
            }),
            width,
            theme,
        ));
        let mut hygiene = Vec::new();
        if !def.hygiene.env.is_empty() {
            hygiene.push(format!("env {}", pairs_text(&def.hygiene.env)));
        }
        if !def.hygiene.args.is_empty() {
            hygiene.push(format!("args {}", def.hygiene.args.join(" ")));
        }
        let hygiene = if hygiene.is_empty() {
            none()
        } else {
            hygiene.join(" \u{b7} ")
        };
        lines.extend(field("hygiene", hygiene, width, theme));
        lines.extend(field(
            "expected tools",
            def.expected_tools.len().to_string(),
            width,
            theme,
        ));
        lines.extend(field(
            "edit tools",
            def.edit_tools.len().to_string(),
            width,
            theme,
        ));
        for (label, names) in [
            ("expected tools", &def.expected_tools),
            ("edit tools", &def.edit_tools),
        ] {
            if names.is_empty() {
                continue;
            }
            lines.push(Line::default());
            lines.push(Line::styled(label, theme.dim));
            lines.extend(
                names
                    .iter()
                    .map(|name| Line::styled(format!("  {name}"), theme.base)),
            );
        }
    }

    /// What the reads say of an entry (MOD-128 M2 D6, D7), then a blank line: its state, the
    /// installed version against the latest, the daemon's own version, the detail line, the LLM
    /// fact (for an entry with LLM data) and each part's word.
    fn entry_facts(
        &self,
        lines: &mut Vec<Line<'static>>,
        entry: &EffectiveEntry<'_>,
        width: usize,
        theme: &Theme,
    ) {
        let (def, key) = (entry.entry, entry.key);
        let status = self.look(key).status();
        lines.extend(field("ready", self.ready_text(key), width, theme));
        lines.extend(field("installed", self.installed_text(key), width, theme));
        lines.extend(field(
            "latest",
            self.latest_text(def, status.and_then(|status| status.installed.as_deref())),
            width,
            theme,
        ));
        if let Some(version) = status.and_then(|status| status.daemon_version.as_deref()) {
            lines.extend(field("daemon version", version.to_owned(), width, theme));
        }
        if def.ready.llm.is_some() {
            lines.extend(field("llm provider", self.llm_text(key), width, theme));
        }
        if let Some(status) = status {
            if let Some(detail) = extra_detail(status) {
                lines.extend(field("detail", detail.to_owned(), width, theme));
            }
            let parts = def
                .parts
                .iter()
                .map(|part| format!("{} {}", part.key, status.part_word(part)))
                .collect::<Vec<_>>()
                .join(" \u{b7} ");
            lines.extend(field("parts", parts, width, theme));
        }
        lines.push(Line::default());
    }

    /// A part's record: its kind and state, an `mcp_server` part's command line and env and the
    /// entry it is part of (or the D6 sentence), an observed part's probe, then the part's word
    /// from the readiness read and, for a daemon, its own version and the detail line, for a
    /// binary, where it was found.
    fn part_record(
        &self,
        lines: &mut Vec<Line<'static>>,
        entry: &EffectiveEntry<'_>,
        part: &htui_core::model::bundle::EffectivePart<'_>,
        linked: bool,
        width: usize,
        theme: &Theme,
    ) {
        lines.push(header(
            format!(
                "{} \u{203a} {} \u{b7} {}",
                entry.entry.name,
                part.part.key,
                state_text(part.state, false)
            ),
            theme,
        ));
        lines.push(Line::styled(kind_text(entry.entry, part.part), theme.dim));
        lines.push(Line::default());
        match &part.part.kind {
            BundlePartKind::McpServer { server } => {
                if !server.description.is_empty() {
                    lines.extend(field(
                        "description",
                        server.description.clone(),
                        width,
                        theme,
                    ));
                }
                lines.extend(field(
                    "command",
                    command_line(&server.command, &server.args),
                    width,
                    theme,
                ));
                if !server.env.is_empty() {
                    lines.extend(field("env", pairs_text(&server.env), width, theme));
                }
                lines.extend(field("part of", entry.key.to_owned(), width, theme));
            }
            BundlePartKind::Daemon => {}
            BundlePartKind::Binary { probe } => {
                lines.extend(field("probe", probe.clone(), width, theme));
            }
        }
        let look = self.look(entry.key);
        let word = match look {
            Look::Pending => READING.to_owned(),
            Look::Refused(why) => unknown(why),
            Look::Missing => unknown(NO_ROW),
            Look::Of(status) => status.part_word(part.part),
        };
        lines.extend(field("status", word, width, theme));
        if let Some(status) = look.status() {
            match &part.part.kind {
                BundlePartKind::Daemon => {
                    if let Some(version) = &status.daemon_version {
                        lines.extend(field("version", version.clone(), width, theme));
                    }
                    if let Some(detail) = extra_detail(status) {
                        lines.extend(field("detail", detail.to_owned(), width, theme));
                    }
                }
                BundlePartKind::Binary { .. } => {
                    if let Some(path) = &status.path {
                        lines.extend(field("path", path.clone(), width, theme));
                    }
                }
                BundlePartKind::McpServer { .. } => {}
            }
        }
        match &part.part.kind {
            BundlePartKind::McpServer { server } if !linked => {
                lines.push(Line::default());
                lines.push(Line::styled(not_linked(&server.name), theme.warning));
            }
            BundlePartKind::McpServer { .. } => {}
            BundlePartKind::Daemon | BundlePartKind::Binary { .. } => {
                lines.push(Line::default());
                lines.push(Line::styled(OBSERVED, theme.dim));
            }
        }
    }
}

/// The detail line of a status when it says more than its state already does: an `unknown`
/// carries its reason in the state's own words.
fn extra_detail(status: &EntryStatus) -> Option<&str> {
    let detail = status.detail.as_str();
    let said = matches!(&status.readiness, Readiness::Unknown { why } if why == detail);
    (!detail.is_empty() && !said).then_some(detail)
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use crossterm::event::{KeyCode, KeyModifiers};
    use htui_core::fixtures::ids;
    use htui_core::model::readiness::{EntryStatus, LlmSeen, Readiness};
    use htui_core::model::{McpServerId, Scope, StoredBundle, StoredPart};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::app::{Action, Emit, TopBarState};
    use crate::skills::{BundleSnapshot, ProjectSkills};
    use crate::store_worker::{Origin, ToolLatest};
    use crate::ui::tabs::skills::SkillsTab;

    /// What a `Ctx` borrows, held by the test.
    struct Bench {
        scope: Scope,
        top_bar: TopBarState,
        theme: Theme,
        emit: Emit,
    }

    impl Bench {
        fn new(projects: Vec<ProjectId>) -> Self {
            Self {
                scope: Scope {
                    workspace_id: ids::WORKSPACE_PLATFORM,
                    project_ids: projects,
                },
                top_bar: TopBarState::default(),
                theme: Theme::default(),
                emit: Emit::default(),
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx::new(
                &self.scope,
                &[],
                &self.top_bar,
                Keys::compiled(),
                &self.theme,
                Origin::Tab(SkillsTab::ID),
                &self.emit,
            )
        }

        /// The switch requests sent since the last call; any other request but the two reads
        /// (see [`probes`](Self::probes)) panics.
        fn sent(&self) -> Vec<Sent> {
            self.emit
                .take()
                .into_iter()
                .filter_map(|action| match action {
                    Action::Store(StoreRequest::SetBundleSwitch {
                        project,
                        entry,
                        part,
                        enabled,
                    }) => Some((project, entry, part, enabled)),
                    Action::Store(
                        StoreRequest::BundleReadiness { .. } | StoreRequest::ToolVersions { .. },
                    ) => None,
                    Action::Store(other) => panic!("only switches are sent, not {other:?}"),
                    _ => None,
                })
                .collect()
        }

        /// The readiness and latest-version reads sent since the last call, as `(request name,
        /// refresh)` in the order sent; any other request panics.
        fn probes(&self) -> Vec<(&'static str, bool)> {
            self.emit
                .take()
                .into_iter()
                .filter_map(|action| {
                    let Action::Store(request) = action else {
                        return None;
                    };
                    let name = request.name();
                    match request {
                        StoreRequest::BundleReadiness { refresh }
                        | StoreRequest::ToolVersions { refresh } => Some((name, refresh)),
                        other => panic!("only the two reads are sent, not {other:?}"),
                    }
                })
                .collect()
        }
    }

    fn project(id: ProjectId, slug: &str, coding: bool) -> BundleProject {
        BundleProject {
            project: id,
            slug: slug.to_owned(),
            project_type: if coding { "software" } else { "research" }.to_owned(),
            coding,
        }
    }

    /// Every catalogue entry stored, each `mcp_server` part linked.
    fn stored() -> Vec<StoredBundle> {
        bundled()
            .entries
            .iter()
            .map(|(key, entry)| StoredBundle {
                key: key.clone(),
                revision: bundled().revision,
                parts: entry
                    .parts
                    .iter()
                    .filter(|part| part.switchable())
                    .map(|part| StoredPart {
                        part: part.key.clone(),
                        server: McpServerId::new(),
                    })
                    .collect(),
            })
            .collect()
    }

    /// A snapshot of `projects` with `switches`, every entry stored and linked.
    fn snapshot(projects: Vec<BundleProject>, switches: Vec<BundleSwitch>) -> SkillsSnapshot {
        SkillsSnapshot {
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            commands: Vec::new(),
            env_presets: Vec::new(),
            global: Vec::new(),
            workspaces: Vec::new(),
            projects: projects
                .iter()
                .map(|row| ProjectSkills {
                    project: row.project,
                    bindings: Vec::new(),
                    item_kinds: Vec::new(),
                    graphs: Vec::new(),
                    repos: Vec::new(),
                    unrooted: Vec::new(),
                })
                .collect(),
            bundles: BundleSnapshot {
                entries: stored(),
                switches,
                projects,
            },
        }
    }

    /// A view over `snapshot`, taken as a reply would be.
    fn view(snapshot: SkillsSnapshot, bench: &Bench) -> ToolsView {
        let mut view = ToolsView::default();
        view.on_reply(&StoreReply::Skills(Box::new(snapshot)), &mut bench.ctx());
        view
    }

    fn press(view: &mut ToolsView, bench: &Bench, key: KeyCode) -> Handled {
        view.on_key(KeyEvent::new(key, KeyModifiers::NONE), &mut bench.ctx())
    }

    /// The list's rows as drawn, text only.
    fn row_texts(view: &ToolsView) -> Vec<String> {
        let shown = view.shown();
        shown
            .iter()
            .flat_map(|entry| {
                core::iter::once(view.entry_row(entry)).chain(
                    entry
                        .parts
                        .iter()
                        .map(|part| part_row(entry, part, view.linked(entry.key, &part.part.key))),
                )
            })
            .collect()
    }

    fn switch(project: ProjectId, entry: &str, part: Option<&str>, enabled: bool) -> BundleSwitch {
        BundleSwitch {
            project,
            entry: entry.to_owned(),
            part: part.map(str::to_owned),
            enabled,
        }
    }

    /// A `SetBundleSwitch` request's fields.
    type Sent = (ProjectId, String, Option<String>, Option<bool>);

    fn set(project: ProjectId, entry: &str, part: Option<&str>, enabled: Option<bool>) -> Sent {
        (project, entry.to_owned(), part.map(str::to_owned), enabled)
    }

    /// Plan D11: one row per entry in key byte order, each part indented beneath it in file
    /// order, the mandatory reader marked.
    #[test]
    fn rows_follow_the_catalogue_with_parts_indented() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let view = view(
            snapshot(vec![project(ids::PROJECT_HTUI, "htui", true)], Vec::new()),
            &bench,
        );
        let keys: Vec<(&str, Option<&str>)> = rows(bundled())
            .into_iter()
            .map(|row| (row.entry, row.part))
            .collect();
        assert_eq!(
            keys,
            [
                ("gortex", None),
                ("gortex", Some("mcp")),
                ("gortex", Some("daemon")),
                ("gortex", Some("binary")),
                ("graphify", None),
                ("graphify", Some("mcp")),
                ("graphify", Some("binary")),
                ("headroom", None),
                ("headroom", Some("mcp")),
                ("headroom", Some("binary")),
                ("serena", None),
                ("serena", Some("mcp")),
                ("serena", Some("binary")),
            ]
        );
        let texts = row_texts(&view);
        assert_eq!(
            texts[0],
            "  Gortex \u{b7} reading \u{25cf} on \u{b7} default for coding \u{b7} \
             reader, excerpt \u{b7} mandatory reader"
        );
        assert_eq!(
            texts[1],
            "    mcp \u{b7} on \u{b7} default \u{b7} mcp server gortex"
        );
        assert_eq!(
            texts[2],
            "    daemon \u{b7} on \u{b7} follows its entry \u{b7} daemon (observed)"
        );
        assert_eq!(
            texts[3],
            "    binary \u{b7} on \u{b7} follows its entry \u{b7} binary (observed, install \
             gortex)"
        );
        assert_eq!(
            texts[4],
            "  Graphify \u{b7} reading \u{25cb} off \u{b7} default \u{b7} architecture"
        );
        assert_eq!(
            texts[5],
            "    mcp \u{b7} off \u{b7} follows its entry \u{b7} mcp server graphify"
        );
    }

    /// Plan D8: a project whose type is not a coding one has every entry off by default, the
    /// mandatory reader too, and every part following.
    #[test]
    fn a_non_coding_project_shows_every_entry_off_by_default() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let view = view(
            snapshot(vec![project(ids::PROJECT_HTUI, "notes", false)], Vec::new()),
            &bench,
        );
        let shown = view.shown();
        assert_eq!(shown.len(), 4);
        for entry in &shown {
            assert_eq!(
                entry.state,
                Effective {
                    on: false,
                    from: StateSource::Default
                },
                "{}",
                entry.key
            );
            assert!(
                entry.parts.iter().all(|part| !part.state.on),
                "{}",
                entry.key
            );
        }
        assert!(
            row_texts(&view)[0]
                .starts_with("  Gortex \u{b7} reading \u{25cb} off \u{b7} default \u{b7}")
        );
        let (title, _) = view.detail(&bench.theme, 80);
        assert_eq!(title, "for notes (research)");
    }

    /// Plan D8, D11: `tools_toggle` stores the opposite of what is on as a deviation, and at the
    /// default it clears the row; the reply replaces the project's switches.
    #[test]
    fn toggle_sends_a_deviation_and_clears_at_the_default() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let mut view = view(
            snapshot(vec![project(ids::PROJECT_HTUI, "htui", true)], Vec::new()),
            &bench,
        );
        assert_eq!(
            press(&mut view, &bench, KeyCode::Char(' ')),
            Handled::Consumed
        );
        assert_eq!(
            bench.sent(),
            [set(ids::PROJECT_HTUI, "gortex", None, Some(false))]
        );
        // One write at a time.
        press(&mut view, &bench, KeyCode::Char(' '));
        assert!(bench.sent().is_empty());
        view.on_reply(
            &StoreReply::BundleSwitched {
                project: ids::PROJECT_HTUI,
                switches: Ok(vec![switch(ids::PROJECT_HTUI, "gortex", None, false)]),
            },
            &mut bench.ctx(),
        );
        assert!(row_texts(&view)[0].contains("off \u{b7} switched for this project"));
        press(&mut view, &bench, KeyCode::Char(' '));
        assert_eq!(
            bench.sent(),
            [set(ids::PROJECT_HTUI, "gortex", None, None)],
            "back at the default: the row is cleared"
        );
        view.on_reply(
            &StoreReply::BundleSwitched {
                project: ids::PROJECT_HTUI,
                switches: Ok(Vec::new()),
            },
            &mut bench.ctx(),
        );
        // An entry off by default is switched on as a deviation; its part off as one.
        for _ in 0..4 {
            press(&mut view, &bench, KeyCode::Char('j'));
        }
        press(&mut view, &bench, KeyCode::Char(' '));
        assert_eq!(
            bench.sent(),
            [set(ids::PROJECT_HTUI, "graphify", None, Some(true))]
        );
        view.on_reply(
            &StoreReply::BundleSwitched {
                project: ids::PROJECT_HTUI,
                switches: Ok(vec![switch(ids::PROJECT_HTUI, "graphify", None, true)]),
            },
            &mut bench.ctx(),
        );
        press(&mut view, &bench, KeyCode::Char('j'));
        press(&mut view, &bench, KeyCode::Char(' '));
        assert_eq!(
            bench.sent(),
            [set(ids::PROJECT_HTUI, "graphify", Some("mcp"), Some(false))]
        );
    }

    /// Plan D4, D6: a daemon or binary part takes no switch and says so; an `mcp_server` part
    /// the store has not linked says the D6 sentence; a part whose entry is off says to switch
    /// the entry first. Nothing is sent.
    #[test]
    fn an_observed_part_does_not_toggle() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let mut unlinked = snapshot(vec![project(ids::PROJECT_HTUI, "htui", true)], Vec::new());
        unlinked
            .bundles
            .entries
            .iter_mut()
            .filter(|entry| entry.key == "headroom")
            .for_each(|entry| entry.parts.clear());
        let mut view = view(unlinked, &bench);
        let notice = |view: &ToolsView| match &view.notice {
            Some(Notice::Info(text)) => text.clone(),
            other => panic!("an info notice, not {other:?}"),
        };
        for down in [2, 1] {
            for _ in 0..down {
                press(&mut view, &bench, KeyCode::Char('j'));
            }
            press(&mut view, &bench, KeyCode::Char(' '));
            assert_eq!(notice(&view), OBSERVED);
            assert!(bench.sent().is_empty());
        }
        // graphify's mcp: its entry is off by default.
        for _ in 0..2 {
            press(&mut view, &bench, KeyCode::Char('j'));
        }
        press(&mut view, &bench, KeyCode::Char(' '));
        assert_eq!(notice(&view), ENTRY_OFF);
        assert!(bench.sent().is_empty());
        // headroom's mcp: not linked.
        for _ in 0..3 {
            press(&mut view, &bench, KeyCode::Char('j'));
        }
        press(&mut view, &bench, KeyCode::Char(' '));
        assert_eq!(
            notice(&view),
            "not linked: the server headroom is not this entry's"
        );
        assert!(bench.sent().is_empty());
        assert!(
            row_texts(&view)[8].ends_with("not linked: the server headroom is not this entry's")
        );
    }

    /// Plan D11: `tools_project` cycles the scope's projects, wrapping, and the switch follows
    /// the chosen one; with no project the view says so and sends nothing.
    #[test]
    fn the_project_key_cycles_scope_projects() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        let mut view = view(
            snapshot(
                vec![
                    project(ids::PROJECT_HTUI, "htui", true),
                    project(ids::PROJECT_AGY, "agy", true),
                ],
                vec![switch(ids::PROJECT_HTUI, "gortex", None, false)],
            ),
            &bench,
        );
        assert_eq!(view.detail(&bench.theme, 80).0, "for htui (software)");
        assert!(row_texts(&view)[0].contains("off \u{b7} switched"));
        assert_eq!(
            press(&mut view, &bench, KeyCode::Char('p')),
            Handled::Consumed
        );
        assert_eq!(view.detail(&bench.theme, 80).0, "for agy (software)");
        assert!(row_texts(&view)[0].contains("on \u{b7} default for coding"));
        press(&mut view, &bench, KeyCode::Char(' '));
        assert_eq!(
            bench.sent(),
            [set(ids::PROJECT_AGY, "gortex", None, Some(false))]
        );
        view.busy = None;
        press(&mut view, &bench, KeyCode::Char('p'));
        assert_eq!(view.detail(&bench.theme, 80).0, "for htui (software)");
    }

    /// MOD-59 D5 for a switch (MOD-128 M1 R1c): a switch that landed although its re-read failed
    /// frees the write, keeps the rows the view held, and says the switch landed and the re-read
    /// failed, with the key that reloads.
    #[test]
    fn a_switch_whose_reread_failed_keeps_the_rows_and_says_so() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let held = vec![switch(ids::PROJECT_HTUI, "serena", None, true)];
        let mut view = view(
            snapshot(vec![project(ids::PROJECT_HTUI, "htui", true)], held.clone()),
            &bench,
        );
        press(&mut view, &bench, KeyCode::Char(' '));
        assert_eq!(
            bench.sent(),
            [set(ids::PROJECT_HTUI, "gortex", None, Some(false))]
        );
        let before = row_texts(&view);
        view.on_reply(
            &StoreReply::BundleSwitched {
                project: ids::PROJECT_HTUI,
                switches: Err("store unreachable: gone".to_owned()),
            },
            &mut bench.ctx(),
        );
        assert_eq!(view.busy, None, "the write is no longer in flight");
        assert_eq!(
            view.snapshot.as_ref().map(|s| s.bundles.switches.clone()),
            Some(held),
            "the rows held are kept"
        );
        assert_eq!(row_texts(&view), before);
        assert_eq!(
            view.notice,
            Some(Notice::Error(
                "switched \u{2014} the re-read failed, r reloads: store unreachable: gone"
                    .to_owned()
            ))
        );
        // The next switch goes out.
        press(&mut view, &bench, KeyCode::Char(' '));
        assert_eq!(bench.sent().len(), 1);
    }

    /// `BundleSnapshot::switches`' order (by project id, entry, then part) holds after a reply:
    /// the project's re-read rows go where that project's rows were, not at the end.
    #[test]
    fn a_switch_reply_keeps_the_switches_in_project_order() {
        let (low, high) = if ids::PROJECT_HTUI < ids::PROJECT_AGY {
            (ids::PROJECT_HTUI, ids::PROJECT_AGY)
        } else {
            (ids::PROJECT_AGY, ids::PROJECT_HTUI)
        };
        let bench = Bench::new(vec![ids::PROJECT_HTUI, ids::PROJECT_AGY]);
        let mut view = view(
            snapshot(
                vec![
                    project(ids::PROJECT_HTUI, "htui", true),
                    project(ids::PROJECT_AGY, "agy", true),
                ],
                vec![
                    switch(low, "gortex", None, false),
                    switch(high, "serena", None, true),
                ],
            ),
            &bench,
        );
        let switches = |view: &ToolsView| {
            view.snapshot
                .as_ref()
                .map(|s| s.bundles.switches.clone())
                .unwrap_or_default()
        };
        view.on_reply(
            &StoreReply::BundleSwitched {
                project: low,
                switches: Ok(vec![
                    switch(low, "gortex", None, false),
                    switch(low, "graphify", None, true),
                ]),
            },
            &mut bench.ctx(),
        );
        assert_eq!(
            switches(&view),
            [
                switch(low, "gortex", None, false),
                switch(low, "graphify", None, true),
                switch(high, "serena", None, true),
            ]
        );
        view.on_reply(
            &StoreReply::BundleSwitched {
                project: high,
                switches: Ok(vec![switch(high, "headroom", None, true)]),
            },
            &mut bench.ctx(),
        );
        view.on_reply(
            &StoreReply::BundleSwitched {
                project: low,
                switches: Ok(Vec::new()),
            },
            &mut bench.ctx(),
        );
        assert_eq!(switches(&view), [switch(high, "headroom", None, true)]);
        view.on_reply(
            &StoreReply::BundleSwitched {
                project: low,
                switches: Ok(vec![switch(low, "serena", None, true)]),
            },
            &mut bench.ctx(),
        );
        assert_eq!(
            switches(&view),
            [
                switch(low, "serena", None, true),
                switch(high, "headroom", None, true),
            ]
        );
    }

    /// Plan D8: a part's own off survives its entry switched off and on again, so a part toggle
    /// under an entry switched off is refused rather than stored where it would not show.
    #[test]
    fn a_part_under_an_entry_switched_off_is_refused() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let mut view = view(
            snapshot(
                vec![project(ids::PROJECT_HTUI, "htui", true)],
                vec![switch(ids::PROJECT_HTUI, "gortex", None, false)],
            ),
            &bench,
        );
        press(&mut view, &bench, KeyCode::Char('j'));
        press(&mut view, &bench, KeyCode::Char(' '));
        assert_eq!(view.notice, Some(Notice::Info(ENTRY_OFF.to_owned())));
        assert!(bench.sent().is_empty());
    }

    /// A long value wraps under its own column, not back to the label's.
    #[test]
    fn a_long_field_wraps_under_its_value() {
        let theme = Theme::default();
        let text =
            |lines: &[Line<'_>]| -> Vec<String> { lines.iter().map(ToString::to_string).collect() };
        let lines = field(
            "languages",
            "c, cpp, csharp, go, java, javascript".to_owned(),
            32,
            &theme,
        );
        assert_eq!(
            text(&lines),
            [
                "languages       c, cpp, csharp,",
                "                go, java,",
                "                javascript",
            ]
        );
        assert!(lines.iter().all(|line| line.width() <= 32));
        assert_eq!(
            text(&field("install", "gortex".to_owned(), 32, &theme)),
            ["install         gortex"]
        );
        assert_eq!(
            text(&field("install", String::new(), 32, &theme)),
            ["install         "]
        );
        // Too narrow for a value column: one line, the pane's wrap takes it.
        assert_eq!(
            text(&field("install", "gortex binary".to_owned(), 18, &theme)),
            ["install         gortex binary"]
        );
    }

    /// Plan D11: with no project in the scope the view says the switches are per project, shows
    /// the defaults, and sends nothing.
    #[test]
    fn with_no_project_the_defaults_show_and_nothing_toggles() {
        let bench = Bench::new(Vec::new());
        let mut view = view(snapshot(Vec::new(), Vec::new()), &bench);
        assert_eq!(view.detail(&bench.theme, 80).0, NO_PROJECT_TITLE);
        press(&mut view, &bench, KeyCode::Char('p'));
        press(&mut view, &bench, KeyCode::Char(' '));
        assert!(bench.sent().is_empty());
        assert_eq!(view.notice, Some(Notice::Info(NO_PROJECT.to_owned())));
        assert!(row_texts(&view)[0].contains("on \u{b7} default for coding"));
    }

    // --- readiness, installed against latest and the LLM fact (MOD-128 M2 T4) ------------------

    /// A status for `key`: how ready it is and the version installed (`None`: not installed).
    fn status(key: &str, readiness: Readiness, installed: Option<&str>) -> EntryStatus {
        EntryStatus {
            key: key.to_owned(),
            readiness,
            installed: installed.map(str::to_owned),
            path: installed.map(|_| format!("/opt/bin/{key}")),
            daemon_version: None,
            llm: LlmSeen::NotProbed,
            detail: String::new(),
            read_at: DateTime::<Utc>::UNIX_EPOCH,
        }
    }

    /// A `BundleReadiness` reply: one status per catalogue entry in key order, the first entry's
    /// as given and every other one ready.
    fn statuses_with(first: EntryStatus) -> StoreReply {
        StoreReply::BundleReadiness(
            bundled()
                .entries
                .keys()
                .map(|key| {
                    if *key == first.key {
                        first.clone()
                    } else {
                        status(key, Readiness::Ready, Some("1.0.0"))
                    }
                })
                .collect(),
        )
    }

    /// A latest-version row for the seed key `key`.
    fn latest(key: &str, version: Result<&str, &str>) -> ToolLatest {
        ToolLatest {
            key: key.to_owned(),
            probe: key.to_owned(),
            latest: version.map(str::to_owned).map_err(str::to_owned),
            read_at: DateTime::<Utc>::UNIX_EPOCH,
        }
    }

    /// A view over one coding project that has been shown: both reads asked, nothing answered.
    fn shown_view(bench: &Bench) -> ToolsView {
        let mut view = view(
            snapshot(vec![project(ids::PROJECT_HTUI, "htui", true)], Vec::new()),
            bench,
        );
        view.on_shown(&bench.ctx());
        assert_eq!(bench.probes().len(), 2);
        view
    }

    /// The record pane's lines for the cursor row at `width` cells, one string.
    fn record(view: &ToolsView, bench: &Bench, width: usize) -> String {
        match view.detail(&bench.theme, width).1 {
            Detail::Lines(lines) => lines
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
            _ => panic!("the record's lines"),
        }
    }

    /// The whole view drawn at `width` x `height`, one string of rows.
    fn drawn(view: &ToolsView, bench: &Bench, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a terminal");
        terminal
            .draw(|frame| view.render(frame, frame.area(), &bench.ctx()))
            .expect("the frame draws");
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// D10: the view asks for the readiness and the latest versions once, when first shown, and
    /// never again by itself; a scope change keeps what it read and asks nothing.
    #[test]
    fn the_first_show_asks_for_both_reads_once() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let mut view = view(
            snapshot(vec![project(ids::PROJECT_HTUI, "htui", true)], Vec::new()),
            &bench,
        );
        assert!(bench.probes().is_empty(), "a snapshot asks for nothing");
        view.on_shown(&bench.ctx());
        assert_eq!(
            bench.probes(),
            [("bundle_readiness", false), ("tool_versions", false)]
        );
        view.on_shown(&bench.ctx());
        assert!(bench.probes().is_empty(), "once");
        view.on_reply(
            &statuses_with(status("gortex", Readiness::Warming, Some("0.64.11"))),
            &mut bench.ctx(),
        );
        view.on_scope_change();
        view.on_reply(
            &StoreReply::Skills(Box::new(snapshot(
                vec![project(ids::PROJECT_HTUI, "htui", true)],
                Vec::new(),
            ))),
            &mut bench.ctx(),
        );
        view.on_shown(&bench.ctx());
        assert!(bench.probes().is_empty(), "a scope change asks nothing");
        assert!(
            row_texts(&view)[0].starts_with("  Gortex \u{b7} warming \u{25cf} on"),
            "{:?}",
            row_texts(&view)
        );
    }

    /// D10: `tools_probe` asks for both reads again with `refresh: true`, once while they are in
    /// flight, and again after the answers.
    #[test]
    fn the_probe_key_reads_both_again_fresh() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let mut view = shown_view(&bench);
        view.on_reply(
            &statuses_with(status("gortex", Readiness::Ready, Some("0.64.11"))),
            &mut bench.ctx(),
        );
        view.on_reply(
            &StoreReply::ToolVersions(vec![latest("gortex", Ok("0.64.11"))]),
            &mut bench.ctx(),
        );
        assert_eq!(
            press(&mut view, &bench, KeyCode::Char('t')),
            Handled::Consumed
        );
        assert_eq!(
            bench.probes(),
            [("bundle_readiness", true), ("tool_versions", true)]
        );
        // The previous rows stay, and the record says it is reading again.
        assert!(
            row_texts(&view)[0].starts_with("  Gortex \u{b7} ready \u{25cf} on"),
            "{:?}",
            row_texts(&view)
        );
        assert!(
            record(&view, &bench, 100).contains("ready \u{b7} reading\u{2026}"),
            "{}",
            record(&view, &bench, 100)
        );
        // Not twice while the answer is out.
        press(&mut view, &bench, KeyCode::Char('t'));
        assert!(bench.probes().is_empty());
        assert_eq!(
            view.notice,
            Some(Notice::Info(STILL_READING.to_owned())),
            "and it says why nothing went"
        );
        view.on_reply(
            &statuses_with(status("gortex", Readiness::Warming, Some("0.64.11"))),
            &mut bench.ctx(),
        );
        view.on_reply(
            &StoreReply::ToolVersions(vec![latest("gortex", Ok("0.64.11"))]),
            &mut bench.ctx(),
        );
        assert!(row_texts(&view)[0].starts_with("  Gortex \u{b7} warming \u{25cf} on"));
        assert!(!record(&view, &bench, 100).contains("reading"));
        assert_eq!(
            view.notice, None,
            "the answers landed: nothing is in flight"
        );
        press(&mut view, &bench, KeyCode::Char('t'));
        assert_eq!(
            bench.probes(),
            [("bundle_readiness", true), ("tool_versions", true)]
        );
    }

    /// MOD-128 M2 F2: the `still in flight` notice is true while a read is out and no longer: it
    /// goes with the last answer (a refusal is an answer too), and another notice is left alone.
    #[test]
    fn the_still_in_flight_notice_goes_when_the_answers_land() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let mut view = shown_view(&bench);
        let ready = || statuses_with(status("gortex", Readiness::Ready, Some("0.64.11")));
        let versions = || StoreReply::ToolVersions(vec![latest("gortex", Ok("0.64.11"))]);
        view.on_reply(&ready(), &mut bench.ctx());
        view.on_reply(&versions(), &mut bench.ctx());

        press(&mut view, &bench, KeyCode::Char('t'));
        press(&mut view, &bench, KeyCode::Char('t'));
        assert_eq!(view.notice, Some(Notice::Info(STILL_READING.to_owned())));
        view.on_reply(&ready(), &mut bench.ctx());
        assert_eq!(
            view.notice,
            Some(Notice::Info(STILL_READING.to_owned())),
            "the latest versions are still out"
        );
        view.on_reply(&versions(), &mut bench.ctx());
        assert_eq!(view.notice, None, "both answered: nothing is in flight");

        // A refusal ends a read as well.
        press(&mut view, &bench, KeyCode::Char('t'));
        press(&mut view, &bench, KeyCode::Char('t'));
        assert_eq!(view.notice, Some(Notice::Info(STILL_READING.to_owned())));
        for request in [READINESS_NAME, VERSIONS_NAME] {
            view.on_reply(
                &StoreReply::Failed {
                    request,
                    message: "no agent runtime in this build".to_owned(),
                },
                &mut bench.ctx(),
            );
        }
        assert_eq!(view.notice, None, "both refused: nothing is in flight");

        // Another notice is not this one's to clear.
        press(&mut view, &bench, KeyCode::Char('t'));
        press(&mut view, &bench, KeyCode::Char('t'));
        press(&mut view, &bench, KeyCode::Char(' '));
        let saving = Some(Notice::Info(SAVING.to_owned()));
        assert_eq!(view.notice, saving);
        view.on_reply(&ready(), &mut bench.ctx());
        view.on_reply(&versions(), &mut bench.ctx());
        assert_eq!(view.notice, saving, "the write's notice stays");
    }

    /// MOD-128 M2 F2: at the list's 32 cells (30 inside the border) the row keeps the entry's name
    /// and the whole readiness word for the worst pair, the longest name beside each of the six
    /// words, and the state's marker straight after the word; what follows is the clip's.
    #[test]
    fn the_list_row_keeps_the_name_and_the_whole_word_at_the_list_width() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let (key, name) = bundled()
            .entries
            .iter()
            .map(|(key, entry)| (key.as_str(), entry.name.as_str()))
            .max_by_key(|(_, name)| name.chars().count())
            .expect("the catalogue has entries");
        assert!(name.chars().count() >= 8, "the longest name is {name}");
        let cases = [
            (Readiness::NotInstalled, None),
            (Readiness::NotRunning, Some("0.64.11")),
            (Readiness::Warming, Some("0.64.11")),
            (
                Readiness::WrongSurface {
                    found: "0.63.0".to_owned(),
                    want: ">=0.64.11, <0.65.0".to_owned(),
                },
                Some("0.63.0"),
            ),
            (Readiness::Ready, Some("0.64.11")),
            (
                Readiness::Unknown {
                    why: "the daemon did not answer in 5000 ms".to_owned(),
                },
                Some("0.64.11"),
            ),
        ];
        for (readiness, installed) in cases {
            let word = readiness.word();
            let mut view = shown_view(&bench);
            view.on_reply(
                &statuses_with(status(key, readiness, installed)),
                &mut bench.ctx(),
            );
            let on = view
                .shown()
                .iter()
                .find(|entry| entry.key == key)
                .is_some_and(|entry| entry.state.on);
            let marker = if on { '\u{25cf}' } else { '\u{25cb}' };
            let frame = drawn(&view, &bench, 100, 30);
            let lists: Vec<String> = frame
                .lines()
                .map(|line| line.chars().take(32).collect::<String>())
                .filter(|list| list.contains(&format!("  {name} ")))
                .collect();
            let [list] = lists.as_slice() else {
                panic!("one list row for {name}: {lists:?}\n{frame}");
            };
            assert_eq!(
                (list.chars().next(), list.chars().nth(31)),
                (Some('\u{2502}'), Some('\u{2502}')),
                "the list is 32 cells wide: {list}"
            );
            assert!(
                list.contains(&format!("  {name} \u{b7} {word} {marker}")),
                "{word}: the name, the whole word and the marker show: {list}"
            );
        }
    }

    /// Before the first answer the rows and the record say `reading…`, and no version is
    /// invented.
    #[test]
    fn before_the_answer_everything_reads_reading() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let view = shown_view(&bench);
        assert!(
            row_texts(&view)[0].starts_with("  Gortex \u{b7} reading \u{25cf} on"),
            "{:?}",
            row_texts(&view)
        );
        assert!(
            !row_texts(&view)[0].contains('\u{2026}'),
            "the row's own clip ellipsis must not follow another: {:?}",
            row_texts(&view)
        );
        let record = record(&view, &bench, 100);
        for label in ["ready", "installed", "latest"] {
            assert!(
                record.contains(&format!("{label:<15} reading\u{2026}")),
                "{label}: {record}"
            );
        }
    }

    /// All six states, in the row and in the record; `unknown` and `wrong surface` carry their
    /// reason in the record, and no state says anything about starting a daemon.
    #[test]
    fn the_six_states_are_worded() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let cases = [
            (
                Readiness::NotInstalled,
                None,
                "not installed",
                "not installed",
            ),
            (
                Readiness::NotRunning,
                Some("0.64.11"),
                "not running",
                "not running",
            ),
            (Readiness::Warming, Some("0.64.11"), "warming", "warming"),
            (
                Readiness::WrongSurface {
                    found: "0.63.0".to_owned(),
                    want: ">=0.64.11, <0.65.0".to_owned(),
                },
                Some("0.63.0"),
                "wrong surface",
                "wrong surface (found 0.63.0, want >=0.64.11, <0.65.0)",
            ),
            (Readiness::Ready, Some("0.64.11"), "ready", "ready"),
            (
                Readiness::Unknown {
                    why: "the daemon did not answer in 5000 ms".to_owned(),
                },
                Some("0.64.11"),
                "unknown",
                "unknown (the daemon did not answer in 5000 ms)",
            ),
        ];
        for (readiness, installed, word, said) in cases {
            let mut view = shown_view(&bench);
            view.on_reply(
                &statuses_with(status("gortex", readiness, installed)),
                &mut bench.ctx(),
            );
            let row = row_texts(&view).swap_remove(0);
            assert!(
                row.starts_with(&format!(
                    "  Gortex \u{b7} {word} \u{25cf} on \u{b7} default for coding"
                )),
                "{row}"
            );
            let record = record(&view, &bench, 100);
            assert!(
                record.contains(&format!("{:<15} {said}", "ready")),
                "{word}: {record}"
            );
            let frame = drawn(&view, &bench, 120, 36).to_lowercase();
            for banned in ["start", "launch", "not configured"] {
                assert!(!frame.contains(banned), "{word} says {banned}: {frame}");
            }
        }
    }

    /// A refused read is `unknown (<why>)` for readiness and `latest unknown: <why>` for the
    /// latest, the refusal ends the read, and the shell's status line is left out of it.
    #[test]
    fn a_refused_read_says_unknown_with_its_reason() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let mut view = shown_view(&bench);
        view.on_reply(
            &StoreReply::Failed {
                request: StoreRequest::BundleReadiness { refresh: false }.name(),
                message: "no agent runtime in this build".to_owned(),
            },
            &mut bench.ctx(),
        );
        view.on_reply(
            &StoreReply::Failed {
                request: StoreRequest::ToolVersions { refresh: false }.name(),
                message: "rate limited".to_owned(),
            },
            &mut bench.ctx(),
        );
        assert!(
            row_texts(&view)[0].starts_with("  Gortex \u{b7} unknown \u{25cf} on"),
            "{:?}",
            row_texts(&view)
        );
        let record = record(&view, &bench, 100);
        assert!(
            record.contains("unknown (no agent runtime in this build)"),
            "{record}"
        );
        assert!(record.contains("latest unknown: rate limited"), "{record}");
        assert!(ToolsView::absorbs_failure("bundle_readiness"));
        assert!(ToolsView::absorbs_failure("tool_versions"));
        assert!(!ToolsView::absorbs_failure("skills"));
        press(&mut view, &bench, KeyCode::Char('t'));
        assert_eq!(bench.probes().len(), 2, "a refusal ends the read");
    }

    /// D6: installed against latest by the install plan's own comparison: `update available`,
    /// `current`, `latest unknown`, and not installed with a release out.
    #[test]
    fn installed_is_set_against_latest() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let cases = [
            (
                Some("0.64.11"),
                Some(Ok("0.64.12")),
                "0.64.11",
                "0.64.12 \u{b7} update available",
            ),
            (
                Some("0.64.11"),
                Some(Ok("v0.64.11")),
                "0.64.11",
                "v0.64.11 \u{b7} current",
            ),
            (
                Some("0.65.0"),
                Some(Ok("0.64.12")),
                "0.65.0",
                "0.64.12 \u{b7} current",
            ),
            (
                Some("0.64.11"),
                Some(Err("rate limited")),
                "0.64.11",
                "latest unknown: rate limited",
            ),
            (Some("0.64.11"), None, "0.64.11", "latest unknown"),
            (None, Some(Ok("0.64.12")), "not installed", "0.64.12"),
            (Some(""), Some(Ok("0.64.12")), "installed", "0.64.12"),
        ];
        for (installed, latest_row, installed_said, latest_said) in cases {
            let mut view = shown_view(&bench);
            let readiness = if installed.is_some() {
                Readiness::Ready
            } else {
                Readiness::NotInstalled
            };
            view.on_reply(
                &statuses_with(status("gortex", readiness, installed)),
                &mut bench.ctx(),
            );
            view.on_reply(
                &StoreReply::ToolVersions(
                    latest_row
                        .map(|row| latest("gortex", row))
                        .into_iter()
                        .collect(),
                ),
                &mut bench.ctx(),
            );
            let record = record(&view, &bench, 100);
            assert!(
                record.contains(&format!("{:<15} {installed_said}\n", "installed")),
                "{installed:?}: {record}"
            );
            assert!(
                record.contains(&format!("{:<15} {latest_said}\n", "latest")),
                "{installed:?} {latest_row:?}: {record}"
            );
        }
    }

    /// D7: the LLM line says where a provider was seen or that it was not seen here, never
    /// `not configured`, and only for an entry whose catalogue data has an LLM probe.
    #[test]
    fn the_llm_line_says_seen_or_not_seen_here() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let cases = [
            (
                LlmSeen::Env("PROVIDER_VAR".to_owned()),
                "seen in PROVIDER_VAR",
            ),
            (
                LlmSeen::File("{home}/.tool/config.yaml".to_owned()),
                "seen in ~/.tool/config.yaml",
            ),
            (
                LlmSeen::NotSeen,
                "not seen here (the daemon's own env is not readable)",
            ),
            (LlmSeen::NotProbed, "not read"),
        ];
        for (seen, said) in cases {
            let mut view = shown_view(&bench);
            let mut gortex = status("gortex", Readiness::Ready, Some("0.64.11"));
            gortex.llm = seen;
            view.on_reply(&statuses_with(gortex), &mut bench.ctx());
            let record = record(&view, &bench, 100);
            assert!(
                record.contains(&format!("{:<15} {said}", "llm provider")),
                "{said}: {record}"
            );
            assert!(!record.to_lowercase().contains("not configured"));
        }
        // An entry with no LLM data has no line, whatever the status holds.
        let mut view = shown_view(&bench);
        let mut graphify = status("graphify", Readiness::Ready, Some("0.9.119"));
        graphify.llm = LlmSeen::NotSeen;
        view.on_reply(&statuses_with(graphify), &mut bench.ctx());
        for _ in 0..4 {
            press(&mut view, &bench, KeyCode::Char('j'));
        }
        let record = record(&view, &bench, 100);
        assert!(record.starts_with("Graphify"), "{record}");
        assert!(!record.contains("llm provider"), "{record}");
        // Before the answer the line reads `reading…`, for the entry that has one.
        let view = shown_view(&bench);
        assert!(
            record_of(&view, &bench).contains(&format!("{:<15} reading\u{2026}", "llm provider"))
        );
    }

    /// The record of the cursor row, as [`record`] at 100 cells.
    fn record_of(view: &ToolsView, bench: &Bench) -> String {
        record(view, bench, 100)
    }

    /// An entry's record carries the daemon's version, the detail line and each part's word; a
    /// part's record carries its own word, and a daemon part its version.
    #[test]
    fn the_records_carry_the_part_words_the_daemon_version_and_the_detail() {
        let bench = Bench::new(vec![ids::PROJECT_HTUI]);
        let mut view = shown_view(&bench);
        let mut gortex = status("gortex", Readiness::NotRunning, Some("0.64.11"));
        gortex.detail = "daemon not reachable".to_owned();
        view.on_reply(&statuses_with(gortex), &mut bench.ctx());
        let entry = record_of(&view, &bench);
        for line in [
            "detail          daemon not reachable",
            "parts           mcp not running \u{b7} daemon not running \u{b7} binary 0.64.11",
        ] {
            assert!(entry.contains(line), "{line}: {entry}");
        }
        assert!(!entry.contains("daemon version"), "{entry}");

        let mut gortex = status("gortex", Readiness::Ready, Some("0.64.11"));
        gortex.daemon_version = Some("0.64.12".to_owned());
        view.on_reply(&statuses_with(gortex), &mut bench.ctx());
        let entry = record_of(&view, &bench);
        assert!(entry.contains("daemon version  0.64.12"), "{entry}");
        assert!(
            entry.contains("parts           mcp ready \u{b7} daemon running \u{b7} binary 0.64.11"),
            "{entry}"
        );
        // mcp, daemon, binary.
        press(&mut view, &bench, KeyCode::Char('j'));
        assert!(
            record_of(&view, &bench).contains(&format!("{:<15} ready", "status")),
            "{}",
            record_of(&view, &bench)
        );
        press(&mut view, &bench, KeyCode::Char('j'));
        let daemon = record_of(&view, &bench);
        assert!(
            daemon.contains(&format!("{:<15} running", "status")),
            "{daemon}"
        );
        assert!(daemon.contains("version         0.64.12"), "{daemon}");
        press(&mut view, &bench, KeyCode::Char('j'));
        let binary = record_of(&view, &bench);
        assert!(
            binary.contains(&format!("{:<15} 0.64.11", "status")),
            "{binary}"
        );
        assert!(
            binary.contains("path            /opt/bin/gortex"),
            "{binary}"
        );
        // A part's switch is as it was: an observed part still takes none.
        press(&mut view, &bench, KeyCode::Char(' '));
        assert!(bench.sent().is_empty());
        assert_eq!(view.notice, Some(Notice::Info(OBSERVED.to_owned())));
    }
}
