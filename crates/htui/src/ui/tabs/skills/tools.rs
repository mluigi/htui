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
//! switch. `skills.tools_project` cycles the scope's projects. Probe and install status are the
//! next milestone's; this view names none. The view holds no store handle (`R-NF-3`).
//!
//! No tool is named here (D12, the `the_bundle_code_names_no_tool` sweep): every name, command
//! and argument shown comes from the catalogue.

use core::cell::Cell;

use htui_core::model::bundle::{
    BundleCatalogue, BundleEntry, BundlePart, BundlePartKind, Effective, EffectiveEntry,
    StateSource, bundled, effective, entry_default, stored_switch,
};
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
use crate::store_worker::{StoreReply, StoreRequest};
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

/// What the record says in place of the next milestone's probe and install status.
const NEXT_MILESTONE: &str = "install and readiness: next milestone";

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
];

/// The list pane's keys while browsing: the view's own acts, not the motion keys, so both fit
/// the 32-cell list pane.
const LIST_HINT: HintSpec = DETAIL_HINT;

/// The record pane's keys while browsing.
const DETAIL_HINT: HintSpec = &[
    Hint::One(Act::SkillsToolsToggle, "switch"),
    Hint::One(Act::SkillsToolsProject, "project"),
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
    /// workspace that was left. The notice survives.
    pub(super) fn on_scope_change(&mut self) {
        let notice = self.notice.take();
        *self = Self {
            notice,
            ..Self::default()
        };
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
                        line: Line::styled(entry_row(entry), theme.base),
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
                    part_record(&mut lines, entry, part, linked, width, theme);
                }
                None => entry_record(&mut lines, entry, width, theme),
            }
        }
        (title, Detail::Lines(lines))
    }
}

/// An entry's list row: its name, its state and where it comes from, its roles, and whether it is
/// the mandatory reader.
fn entry_row(entry: &EffectiveEntry<'_>) -> String {
    let mut row = format!(
        "  {} \u{b7} {} \u{b7} {}",
        entry.entry.name,
        state_text(entry.state, true),
        roles_text(entry.entry)
    );
    if entry.entry.mandatory_reader {
        row.push_str(" \u{b7} mandatory reader");
    }
    row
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

/// An entry's record: its description, install key, languages, version range, preset, excerpt
/// command and hygiene, its tool counts, then the tools by name (they scroll).
fn entry_record(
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
    lines.push(Line::default());
    lines.push(Line::styled(NEXT_MILESTONE, theme.dim));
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

/// A part's record: its kind and state, an `mcp_server` part's command line and env and the entry
/// it is part of (or the D6 sentence), an observed part's probe.
fn part_record(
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
            if !linked {
                lines.push(Line::default());
                lines.push(Line::styled(not_linked(&server.name), theme.warning));
            }
        }
        BundlePartKind::Daemon => {
            lines.push(Line::styled(OBSERVED, theme.dim));
        }
        BundlePartKind::Binary { probe } => {
            lines.extend(field("probe", probe.clone(), width, theme));
            lines.push(Line::styled(OBSERVED, theme.dim));
        }
    }
    lines.push(Line::default());
    lines.push(Line::styled(NEXT_MILESTONE, theme.dim));
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyModifiers};
    use htui_core::fixtures::ids;
    use htui_core::model::{McpServerId, Scope, StoredBundle, StoredPart};

    use super::*;
    use crate::app::{Action, Emit, TopBarState};
    use crate::skills::{BundleSnapshot, ProjectSkills};
    use crate::store_worker::Origin;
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

        /// The switch requests sent since the last call; any other request panics.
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
                    Action::Store(other) => panic!("only switches are sent, not {other:?}"),
                    _ => None,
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
                core::iter::once(entry_row(entry)).chain(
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
            "  Gortex \u{b7} on \u{b7} default for coding \u{b7} reader, excerpt \u{b7} \
             mandatory reader"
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
            "  Graphify \u{b7} off \u{b7} default \u{b7} architecture"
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
        assert!(row_texts(&view)[0].starts_with("  Gortex \u{b7} off \u{b7} default \u{b7}"));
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
}
